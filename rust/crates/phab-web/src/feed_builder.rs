//! `PhabricatorFeedBuilder` in the Phabricator style: stories as
//! `PHUIFeedStoryView` draws them, under a header per day, in a box, from
//! the rows `PhabricatorFeedQuery` loads.
//!
//! Only the stories whose rendering Rust reproduces exactly render; any
//! other makes the page go to PHP (`421`):
//!
//! - the creation stories of projects (`core:create` and the
//!   transactions of a new project, which show no body), whose title PHP
//!   renders once, without project tags;
//! - revision stories whose primary transaction is an inline comment, a
//!   comment, a new diff, a review action, a status change, the creation
//!   or a subscriber change, with the comments of the story as bodies and
//!   the revision's projects as tags. `DifferentialTransaction` renders
//!   the author and the revision before it knows whether its own title
//!   applies, and PHP numbers the metadata of those discarded links too.
//!
//! PHP renders the comments of every story it loads, shown or not (the
//! extra row of a pager, stories hidden from feed), when it loads them:
//! their mentions take the first metadata IDs of the page
//! ([`Feed::render_markup()`]).

use std::collections::HashMap;

use phab_app_differential::title::Part;
use phab_app_feed::story::{self, Column, Order, Page, StoryError, Unported, VisibleStory};
use phab_core::{Phid, PhidType};
use serde_json::json;

use crate::error::PageError;
use crate::hovercard::Handle;
use crate::phui::page::Chrome;
use crate::phui::views::{Header, Icon, ObjectBox};
use crate::phui::{Attrs, Resources, TagView, div, phutil_tag};
use crate::state::WebState;
use crate::viewer::WebUser;

/// The transactions of a new project, which have no body in feed.
const PROJECT_CREATION: [&str; 8] = [
    "core:create",
    "project:name",
    "project:icon",
    "project:color",
    "project:slugs",
    "core:view-policy",
    "core:edit-policy",
    "core:join-policy",
];

/// The primary transactions of revision stories whose title Rust renders
/// like PHP: their modular type (or `PhabricatorApplicationTransaction`)
/// renders the author and the revision, in that order, after
/// `DifferentialTransaction::getTitleForFeed()` rendered and discarded
/// them.
const REVISION_TITLES: [&str; 15] = [
    "differential:update",
    "differential.revision.abandon",
    "differential.revision.accept",
    "differential.revision.close",
    "differential.revision.commandeer",
    "differential.revision.plan",
    "differential.revision.reclaim",
    "differential.revision.reject",
    "differential.revision.reopen",
    "differential.revision.request",
    "differential.revision.resign",
    "differential.revision.status",
    "core:create",
    "core:comment",
    "core:subscribers",
];

/// The most rows `PhabricatorPolicyAwareQuery` loads at once.
const MAX_RAW_ROWS: usize = 1024;

/// A story, ready to render.
pub(crate) struct Story {
    chronological_key: u64,
    epoch: i64,
    /// The handles PHP renders, then throws away, before the title.
    discarded: Vec<Phid>,
    /// The title's handles and texts, in order.
    title: Vec<Part>,
    /// The rendered comments of the story (`getBodyForFeed()`), as
    /// indexes into [`Feed::markup`].
    bodies: Vec<usize>,
    /// The projects of the story's object (`setTags()`).
    tags: Vec<Phid>,
    actor_uri: String,
    actor_image: String,
    app_icon: &'static str,
}

/// The stories of a feed query, with what they show.
pub(crate) struct Feed {
    stories: Vec<Story>,
    handles: HashMap<Phid, Handle>,
    /// The comments of every story PHP loads, rendered, in the order PHP
    /// renders them: their mentions' hovercards are numbered marks until
    /// [`Feed::render_markup()`].
    markup: Vec<String>,
    /// Whether the query found more stories than it shows.
    pub(crate) has_more: bool,
}

/// What a feed query asks for.
pub(crate) struct Query<'a> {
    /// `withFilterPHIDs()`.
    pub(crate) references: Option<&'a [Phid]>,
    /// Only stories older than this chronological key (`?after=`).
    pub(crate) after: Option<u64>,
    /// How many stories the page shows.
    pub(crate) limit: usize,
    /// Whether a pager pages the results, which loads one more story to
    /// know whether there are more.
    pub(crate) pager: bool,
}

/// `PhabricatorPolicyAwareQuery::execute()` on `PhabricatorFeedQuery`:
/// the stories PHP loads, in order (each of which renders its comments),
/// the visible ones among them, and whether there are more.
async fn query<S: WebState>(
    state: &S,
    viewer: &WebUser,
    query: &Query<'_>,
) -> Result<(Vec<VisibleStory>, Vec<VisibleStory>), PageError> {
    let database = state.database();
    let need = query.limit + usize::from(query.pager);
    let mut loaded = Vec::new();
    let mut visible = Vec::new();
    let mut after = query.after;
    let mut seen = 0;
    loop {
        let raw = (need - visible.len()).min(MAX_RAW_ROWS);
        let rows = story::load_page(
            database,
            Page {
                after,
                order: Order::Newest,
                limit: Some(raw),
                column: Column::ChronologicalKey,
                references: query.references,
                ..Page::default()
            },
        )
        .await?;
        seen += rows.len();
        let exhausted = rows.len() < raw;
        after = rows.last().map(|row| row.chronological_key);
        let stories = story::load_visible(
            database,
            state.config(),
            &viewer.user.viewer(),
            rows,
            state.now(),
            Unported::Fail,
        )
        .await
        .map_err(|error| match error {
            StoryError::Unsupported(_) => PageError::Fallback("feed stories Rust can't load"),
            other => crate::feed::page_error(other),
        })?;
        let mut round: Vec<(bool, VisibleStory)> = stories
            .visible
            .into_iter()
            .map(|story| (true, story))
            .chain(stories.hidden.into_iter().map(|story| (false, story)))
            .collect();
        round.sort_by_key(|(_, story)| std::cmp::Reverse(story.row.chronological_key));
        for (shown, story) in round {
            if shown && visible.len() < need {
                visible.push(story.clone());
            }
            loaded.push(story);
        }
        if visible.len() >= need || exhausted || after.is_none() {
            break;
        }
        if seen >= need * 10 {
            return Err(PageError::Fallback("an overheated feed query"));
        }
    }
    Ok((loaded, visible))
}

/// `getMarkupTextForFeed()`: `PhabricatorMarkupEngine::summarize()`, the
/// first paragraph with words in it which isn't a header or an embed.
fn summarize(corpus: &str) -> &str {
    let mut best: Option<&str> = None;
    for block in split_blocks(corpus) {
        let bytes = block.as_bytes();
        let has_space = bytes.windows(3).any(|window| {
            is_word(window[0]) && window[1].is_ascii_whitespace() && is_word(window[2])
        });
        let has_embed = matches!(bytes.first(), Some(b'{' | b'='));
        if has_space && !has_embed {
            return block;
        }
        if !best.is_some_and(phab_core::php::is_truthy_str) {
            best = Some(block);
        }
    }
    best.unwrap_or_default()
}

/// `\w` of a PCRE pattern without `/u`.
fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// `preg_split("/\n *\n\s*/", $corpus)`.
fn split_blocks(corpus: &str) -> Vec<&str> {
    let bytes = corpus.as_bytes();
    let mut blocks = Vec::new();
    let mut start = 0;
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'\n' {
            let mut next = at + 1;
            while next < bytes.len() && bytes[next] == b' ' {
                next += 1;
            }
            if next < bytes.len() && bytes[next] == b'\n' {
                let mut end = next + 1;
                while end < bytes.len() && bytes[end].is_ascii_whitespace() {
                    end += 1;
                }
                blocks.push(&corpus[start..at]);
                start = end;
                at = end;
                continue;
            }
        }
        at += 1;
    }
    blocks.push(&corpus[start..]);
    blocks
}

/// The handles discarded before the title of a story about `object`
/// whose primary transaction is `primary`, or `None` when Rust can't
/// render its title like PHP.
fn discarded_handles(
    story: &VisibleStory,
    primary: &phab_app_differential::storage::Transaction,
) -> Option<Vec<Phid>> {
    match story.object.phid_type() {
        PhidType::PROJECT => {
            let creation = story.transactions.iter().all(|(transaction, _)| {
                PROJECT_CREATION.contains(&transaction.transaction_type.as_str())
            }) && story
                .transactions
                .first()
                .is_some_and(|(transaction, hidden)| {
                    !hidden && transaction.transaction_type == "core:create"
                });
            creation.then(Vec::new)
        }
        PhidType::REVISION => match primary.transaction_type.as_str() {
            "differential:inline" => Some(Vec::new()),
            // The default title of `PhabricatorCustomField`, which the
            // Bugzilla bug field keeps.
            "core:customfield"
                if primary
                    .metadata_value("customfield:key")
                    .and_then(serde_json::Value::as_str)
                    == Some("differential:bugzilla-bug-id") =>
            {
                Some(vec![
                    primary.author_phid.clone(),
                    primary.object_phid.clone(),
                ])
            }
            kind if REVISION_TITLES.contains(&kind) => Some(vec![
                primary.author_phid.clone(),
                primary.object_phid.clone(),
            ]),
            _ => None,
        },
        _ => None,
    }
}

/// The title of `primary`, as `getTitleForFeed()` builds it.
fn title(
    story: &VisibleStory,
    primary: &phab_app_differential::storage::Transaction,
) -> Option<Vec<Part>> {
    let title = match story.object.phid_type() {
        PhidType::PROJECT => phab_app_differential::title::project_feed_title(primary),
        _ => phab_app_differential::title::feed_title(primary),
    };
    let title = title.ok()??;
    title
        .0
        .iter()
        .all(|part| matches!(part, Part::Text(_) | Part::Handle(_)))
        .then_some(title.0)
}

/// Loads the stories of `query`, or a fallback for the stories Rust can't
/// render like PHP.
#[expect(
    clippy::too_many_lines,
    reason = "the query, the markup, then the stories, in PHP's order"
)]
pub(crate) async fn load<S: WebState>(
    state: &S,
    viewer: &WebUser,
    feed_query: Query<'_>,
) -> Result<Feed, PageError> {
    let unsupported = || PageError::Fallback("feed stories Rust can't render");
    let database = state.database();
    let (loaded, mut visible) = query(state, viewer, &feed_query).await?;
    let has_more = visible.len() > feed_query.limit;
    visible.truncate(feed_query.limit);

    // `loadAllFromRows()`: the comments of every loaded story.
    let texts: Vec<&str> = loaded
        .iter()
        .flat_map(|story| story.comments.iter().map(|text| summarize(text)))
        .collect();
    let markup = crate::remarkup::render_phui(state, &viewer.user.viewer(), &texts).await?;
    let mut first_comment: HashMap<u64, usize> = HashMap::new();
    let mut index = 0;
    for story in &loaded {
        first_comment.insert(story.row.chronological_key, index);
        index += story.comments.len();
    }

    let mut phids: Vec<Phid> = Vec::new();
    let mut authors: Vec<Phid> = Vec::new();
    let mut revisions: Vec<Phid> = Vec::new();
    let mut drafts = Vec::new();
    for story in &visible {
        if story.row.story_type != "PhabricatorApplicationTransactionFeedStory" {
            return Err(unsupported());
        }
        let primary = story.primary_transaction().ok_or_else(unsupported)?;
        let discarded = discarded_handles(story, primary).ok_or_else(unsupported)?;
        let title = title(story, primary).ok_or_else(unsupported)?;
        // `getBodyForFeed()`: the comments, in order.
        let comment_count = story
            .transactions
            .iter()
            .filter(|(transaction, _)| transaction.transaction_type == "core:comment")
            .count();
        if comment_count != story.comments.len() {
            return Err(unsupported());
        }
        let first = first_comment
            .get(&story.row.chronological_key)
            .copied()
            .ok_or_else(unsupported)?;
        let bodies: Vec<usize> = (first..first + story.comments.len()).collect();
        if bodies.iter().any(|body| markup[*body].is_empty()) {
            return Err(unsupported());
        }
        for part in &title {
            if let Part::Handle(phid) = part {
                phids.push(phid.clone());
            }
        }
        phids.extend(discarded.iter().cloned());
        if story.object.phid_type() == PhidType::REVISION {
            revisions.push(story.object.clone());
        }
        authors.push(primary.author_phid.clone());
        let epoch = i64::try_from(story.row.epoch()).map_err(|_| PageError::Fallback("dates"))?;
        drafts.push((
            story,
            primary.author_phid.clone(),
            discarded,
            title,
            bodies,
            epoch,
        ));
    }

    // `setProjectPHIDs()`: the projects of revisions, newest edge first.
    revisions.sort();
    revisions.dedup();
    let edges = phab_db::edges::load_edges(
        database,
        &revisions,
        &[phab_db::edges::OBJECT_HAS_PROJECT],
        None,
    )
    .await?;
    let mut projects: HashMap<Phid, Vec<Phid>> = HashMap::new();
    for edge in edges {
        let list = projects.entry(edge.src).or_default();
        if !list.contains(&edge.dst) {
            list.push(edge.dst.clone());
        }
        phids.push(edge.dst);
    }

    // The actors: users with a profile image PHP cached.
    authors.sort();
    authors.dedup();
    let users = phab_auth::user::load_users_by_phid(database, &authors).await?;
    let mut actors: HashMap<Phid, (String, String)> = HashMap::new();
    for user in &users {
        let image = phab_app_people::profile_image::cached_uri(database, state.config(), user)
            .await?
            .ok_or(PageError::Fallback("profile images PHP must cache"))?;
        actors.insert(
            user.phid.clone(),
            (format!("/p/{}/", user.user_name), image),
        );
    }
    phids.extend(authors.iter().cloned());
    phids.sort();
    phids.dedup();
    let handles = load_handles(state, viewer, &phids).await?;
    if phids.iter().any(|phid| !handles.contains_key(phid)) {
        return Err(PageError::Fallback("handles Rust can't render"));
    }

    let mut stories = Vec::with_capacity(drafts.len());
    for (story, author, discarded, title, bodies, epoch) in drafts {
        let (actor_uri, actor_image) = actors.get(&author).cloned().ok_or_else(unsupported)?;
        let (app_icon, tags) = match story.object.phid_type() {
            PhidType::PROJECT => ("fa-briefcase", Vec::new()),
            _ => (
                "fa-cog",
                projects.get(&story.object).cloned().unwrap_or_default(),
            ),
        };
        stories.push(Story {
            chronological_key: story.row.chronological_key,
            epoch,
            discarded,
            title,
            bodies,
            tags,
            actor_uri,
            actor_image,
            app_icon,
        });
    }
    Ok(Feed {
        stories,
        handles,
        markup,
        has_more,
    })
}

/// The handles of the stories: users and projects as
/// [`crate::hovercard::load_handles()`] loads them, and the revisions the
/// viewer can see.
async fn load_handles<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phids: &[Phid],
) -> Result<HashMap<Phid, Handle>, PageError> {
    let mut handles = crate::hovercard::load_handles(state, viewer, phids).await?;
    let revisions: Vec<Phid> = phids
        .iter()
        .filter(|phid| phid.phid_type() == PhidType::REVISION)
        .cloned()
        .collect();
    if revisions.is_empty() {
        return Ok(handles);
    }
    let revisions =
        phab_app_differential::storage::load_revisions(state.database(), &revisions).await?;
    let revisions = phab_app_differential::storage::visible_revisions(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        revisions,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    for revision in revisions {
        handles.insert(
            revision.phid.clone(),
            Handle {
                phid: revision.phid.clone(),
                name: format!("D{}: {}", revision.id, revision.title),
                uri: format!("/D{}", revision.id),
                closed: revision.is_closed(),
                is_user: false,
            },
        );
    }
    Ok(handles)
}

impl Feed {
    /// The chronological keys of the first and the last stories shown,
    /// where the previous and the next pages start.
    pub(crate) fn keys(&self) -> Option<(u64, u64)> {
        Some((
            self.stories.first()?.chronological_key,
            self.stories.last()?.chronological_key,
        ))
    }

    /// What `loadAllFromRows()` renders as it loads the stories: the
    /// mentions of their comments, each a `PHUITagView` with a hovercard.
    pub(crate) fn render_markup(&mut self, resources: &mut Resources) {
        for output in &mut self.markup {
            if !output.contains('\x02') {
                continue;
            }
            let mut marks: Vec<(usize, String, String)> = Vec::new();
            let mut rest = output.as_str();
            while let Some(start) = rest.find('\x02') {
                let after = &rest[start + 1..];
                let Some(end) = after.find('\x02') else {
                    break;
                };
                let mark = &after[..end];
                if let Some((number, phid)) = mark.split_once(':')
                    && let Ok(number) = number.parse()
                {
                    marks.push((number, phid.to_owned(), format!("\x02{mark}\x02")));
                }
                rest = &after[end + 1..];
            }
            marks.sort_by_key(|(number, _, _)| *number);
            for (_, phid, mark) in marks {
                // `PHUITagView::getTagAttributes()`.
                resources.require("phui-tag-view-css");
                resources.init_behavior("phui-hovercards");
                let id = resources.add_metadata(json!({"hovercardSpec": {"objectPHID": phid}}));
                *output = output.replacen(&mark, &id, 1);
            }
        }
    }

    /// `buildView()`: the stories render now; the box with the headers of
    /// the days renders when the page does, through the returned closure.
    pub(crate) fn build_view<'a>(
        &self,
        resources: &mut Resources,
        chrome: &'a Chrome,
        no_data: &'static str,
    ) -> ObjectBox<'a> {
        resources.require("phabricator-feed-css");
        let mut pieces: Vec<(Option<String>, String)> = Vec::new();
        let mut last_date: Option<String> = None;
        for story in &self.stories {
            let date = ucfirst(&chrome.relative_date(story.epoch));
            let header = if last_date.as_deref() == Some(date.as_str()) {
                None
            } else {
                last_date = Some(date.clone());
                Some(date)
            };
            pieces.push((header, self.render_story(resources, chrome, story)));
        }
        let empty = self.stories.is_empty();
        let mut feed_box = ObjectBox::new();
        feed_box.children = Box::new(move |resources: &mut Resources| {
            let mut html = String::new();
            for (index, (header, story)) in pieces.into_iter().enumerate() {
                if let Some(header) = header {
                    if index > 0 {
                        html.push_str(&div("phabricator-feed-story-date-separator", ""));
                    }
                    html.push_str(
                        &Header {
                            icon: Some("fa-calendar msr".to_owned()),
                            ..Header::new(header)
                        }
                        .render(resources),
                    );
                }
                html.push_str(&story);
            }
            if empty {
                resources.require("phui-box-css");
                html.push_str(
                    &TagView {
                        classes: vec!["mlt mlb msr msl".to_owned()],
                        ..TagView::default()
                    }
                    .render(
                        resources,
                        "div",
                        Attrs::new().with("class", "phui-box"),
                        Some(&crate::diff_html::escape(no_data)),
                    ),
                );
            }
            html
        });
        feed_box
    }

    /// `PhabricatorApplicationTransactionFeedStory::renderView()` and
    /// `PHUIFeedStoryView::render()`.
    fn render_story(&self, resources: &mut Resources, chrome: &Chrome, story: &Story) -> String {
        let handle_link = |resources: &mut Resources, phid: &Phid, hovercard: bool| {
            self.handles
                .get(phid)
                .map(|handle| crate::hovercard::handle_link(resources, handle, hovercard))
                .unwrap_or_default()
        };
        // `newStoryView()`: the tags, plain links.
        let tags: Vec<String> = story
            .tags
            .iter()
            .map(|phid| handle_link(resources, phid, false))
            .collect();
        // `getTitleForFeed()`.
        for phid in &story.discarded {
            handle_link(resources, phid, true);
        }
        let title: String = story
            .title
            .iter()
            .map(|part| match part {
                Part::Text(text) => crate::diff_html::escape(text),
                Part::Handle(phid) => handle_link(resources, phid, true),
                _ => String::new(),
            })
            .collect();
        let body: String = story
            .bodies
            .iter()
            .map(|index| self.markup[*index].as_str())
            .collect();

        resources.require("phui-feed-story-css");
        resources.init_behavior("phui-hovercards");
        let actor = Icon {
            image: Some((story.actor_image.clone(), None)),
            href: Some(story.actor_uri.clone()),
            ..Icon::default()
        }
        .class("phui-feed-story-actor")
        .class("phui-feed-story-actor-image")
        .render(resources);
        let head = div("phui-feed-story-head", &format!("{actor}{title}"));
        let body = if body.is_empty() {
            String::new()
        } else {
            div("phui-feed-story-body phabricator-remarkup", &body)
        };
        let icon = Icon::new(story.app_icon).render(resources);
        let date = phutil_tag(
            "a",
            &Attrs::new().with("href", format!("/feed/{}/", story.chronological_key)),
            Some(&crate::diff_html::escape(&chrome.datetime(story.epoch))),
        );
        let tags = if tags.is_empty() {
            String::new()
        } else {
            format!(" \u{b7} {}", tags.join(", "))
        };
        let foot = div("phui-feed-story-foot", &format!("{icon}{date}{tags}"));
        // `PHUIBoxView`.
        resources.require("phui-box-css");
        TagView {
            classes: vec!["phui-feed-story".to_owned()],
            ..TagView::default()
        }
        .render(
            resources,
            "div",
            Attrs::new().with("class", "phui-box phui-box-border mmb"),
            Some(&format!("{head}{body}{foot}")),
        )
    }
}

/// `ucfirst()`.
fn ucfirst(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case("One paragraph. Two.", "One paragraph. Two.")]
    #[case("= Header =\n\nThe text here.", "The text here.")]
    #[case("{F1}\n\nSome words.", "Some words.")]
    #[case("x\n\ny z", "y z")]
    #[case("x\n  \n\n  y", "x")]
    #[case("first line\nsecond line\n\nthird", "first line\nsecond line")]
    #[case("", "")]
    fn summaries_pick_the_first_paragraph(#[case] corpus: &str, #[case] expected: &str) {
        assert_eq!(summarize(corpus), expected);
    }
}
