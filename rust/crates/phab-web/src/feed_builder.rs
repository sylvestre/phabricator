//! `PhabricatorFeedBuilder` in the Phabricator style: stories as
//! `PHUIFeedStoryView` draws them, under a header per day, in a box, from
//! the rows `PhabricatorFeedQuery` loads.
//!
//! Only the stories whose rendering Rust reproduces exactly render; any
//! other makes the page go to PHP (`421`):
//!
//! - project stories whose primary transaction has a title Rust renders
//!   (the creation, a rename, policies, members and other edges), which
//!   `PhabricatorProjectTransaction` renders without discarded links and
//!   PHP shows without body or tags;
//! - revision stories whose primary transaction is an inline comment, a
//!   comment, a new diff, a review action, a status change, the creation,
//!   a subscriber change, the Bugzilla bug field or a failed buildable
//!   (whose buildable `renderHandle()` draws without a hovercard), with
//!   the comments of the story as bodies and the revision's projects as
//!   tags. `DifferentialTransaction` renders the author and the revision
//!   before it knows whether its own title applies, and PHP numbers the
//!   metadata of those discarded links too;
//! - commit stories of the import (`audit:commit`): "committed", with the
//!   commit's summary as body and its projects as tags.
//!   `PhabricatorAuditTransaction` renders the author's link (thrown
//!   away) and the commit's, then the committer's and the author's, which
//!   the title shows in another order;
//! - application stories (`application.policy`): the capability's label
//!   and the policies as `PhabricatorPolicyRef::newTransactionLink()`
//!   draws them;
//! - user stories of the administrators' renames and (de)promotions
//!   (`PhabricatorUserTransaction`): the usernames as values;
//! - file stories (`PhabricatorFileTransaction`: names, alternate texts,
//!   deletions, visibility, subscribers, comments), about files the
//!   viewer sees by their own policy (files shown only through what they
//!   are attached to, and thumbnails, are PHP's).
//!
//! Actors are users (their profile image), repository identities (the
//! default avatar, linking to the identity) and applications (their icon).
//!
//! PHP renders the comments of every story it loads, shown or not (the
//! extra row of a pager, stories hidden from feed), when it loads them:
//! their mentions take the first metadata IDs of the page
//! ([`Feed::render_markup()`]).

use std::collections::HashMap;

use phab_app_differential::storage::Transaction;
use phab_app_differential::title::Part;
use phab_app_feed::story::{self, Column, Order, Page, StoryError, Unported, VisibleStory};
use phab_core::{Phid, PhidType};
use phab_db::rows;
use serde_json::Value;

use crate::error::PageError;
use crate::hovercard::Handle;
use crate::phui::page::Chrome;
use crate::phui::views::{Header, Icon, ObjectBox};
use crate::phui::{Attrs, Resources, TagView, div, phutil_tag};
use crate::state::WebState;
use crate::viewer::WebUser;

/// The primary transactions of revision stories whose title Rust renders
/// like PHP: their modular type (or `PhabricatorApplicationTransaction`)
/// renders the author and the revision, in that order, after
/// `DifferentialTransaction::getTitleForFeed()` rendered and discarded
/// them. A retitle's values, an edge's handle list
/// (`PhabricatorApplicationTransaction::renderHandleList()`) and the
/// reviewers' lists (a `PHUIHandleListView`, which `pht()` renders as it
/// formats the title, after the links before it) render after the author
/// and the revision too, in argument order.
const REVISION_TITLES: [&str; 26] = [
    "differential:update",
    "differential.revision.summary",
    "differential.revision.testplan",
    "draft",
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
    "harbormaster:buildable",
    "differential.revision.title",
    "differential.revision.reviewers",
    "core:edge",
    "core:view-policy",
    "core:edit-policy",
    "differential.revision.author",
    "differential.revision.repository",
];

/// `PhabricatorRepositoryIdentityPHIDType`.
const IDENTITY: PhidType = PhidType::new(*b"RIDT");

/// `HarbormasterBuildablePHIDType`.
const BUILDABLE: PhidType = PhidType::new(*b"HMBB");

/// `PhabricatorRepositoryIdentityPHIDType`'s handles show this image.
const IDENTITY_AVATAR: &str = "rsrc/image/avatar.png";

/// The most rows `PhabricatorPolicyAwareQuery` loads at once.
const MAX_RAW_ROWS: usize = 1024;

/// Who a story shows next to its title: `getImageURI()` of the primary
/// transaction's author's handle and where it links, or its icon.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Actor {
    Image { uri: String, href: String },
    Icon(String),
}

/// A body of a story's transaction (`getBodyForFeed()`), in their order.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Body {
    /// A rendered comment, as an index into [`Feed::markup`].
    Comment(usize),
    /// HTML: a commit's summary (`renderSummary()`).
    Html(String),
}

/// How PHP renders a story's title (`getTitleForFeed()`): the links it
/// renders and throws away first, then the title, whose hovercard links
/// render in their own order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TitlePlan {
    /// The handles PHP renders, then throws away, before the title.
    discarded: Vec<Phid>,
    /// The title's handles and texts, in order.
    title: Vec<Part>,
    /// Handles the title renders with `renderHandle()` (a `PHUIHandleView`
    /// which renders as a plain link when the page does).
    plain: Vec<Phid>,
    /// The order the title's hovercard links (handles and handle lists)
    /// render in, as positions among them; empty for their order.
    order: Vec<usize>,
    /// Whether the handle lists are `PHUIHandleListView`s (modular types'
    /// `renderHandleList()`), inline: a `<span>` with an empty class around
    /// the links.
    list_views: bool,
}

/// A story, ready to render.
pub(crate) struct Story {
    chronological_key: u64,
    epoch: i64,
    title: TitlePlan,
    bodies: Vec<Body>,
    /// The projects of the story's object (`setTags()`).
    tags: Vec<Phid>,
    actor: Actor,
    app_icon: &'static str,
}

/// The handles stories name, as the viewer sees them.
#[derive(Debug, Default)]
pub(crate) struct StoryHandles {
    handles: HashMap<Phid, Handle>,
    /// `getFullName()` of the users which policies name: "username (Real
    /// Name)".
    full_names: HashMap<Phid, String>,
    /// The actors which aren't users: identities' avatars and links, and
    /// applications' icons.
    actors: HashMap<Phid, Actor>,
}

/// The stories of a feed query, with what they show.
pub(crate) struct Feed {
    stories: Vec<Story>,
    handles: StoryHandles,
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
    /// `withChronologicalKeys()`.
    pub(crate) keys: Option<&'a [u64]>,
    /// Only stories older than this chronological key (`?after=`).
    pub(crate) after: Option<u64>,
    /// Only stories newer than this chronological key (`?before=`, the
    /// closest ones), when `after` is `None`.
    pub(crate) before: Option<u64>,
    /// How many stories the page shows.
    pub(crate) limit: usize,
    /// Whether a pager pages the results, which loads one more story to
    /// know whether there are more.
    pub(crate) pager: bool,
}

/// What [`query()`] loads.
struct Loaded {
    /// The stories PHP loads, in order (each of which renders its
    /// comments).
    stories: Vec<VisibleStory>,
    /// The ones it shows, one more with a pager.
    visible: Vec<VisibleStory>,
    /// Each round of raw rows PHP loads (`loadPage()`): the objects of
    /// its stories which the viewer can see, and its stories' keys.
    rounds: Vec<(Vec<Phid>, Vec<u64>)>,
}

/// `PhabricatorPolicyAwareQuery::execute()` on `PhabricatorFeedQuery`:
/// the stories PHP loads, the visible ones among them, and the objects
/// they are about.
async fn query<S: WebState>(
    state: &S,
    viewer: &WebUser,
    query: &Query<'_>,
) -> Result<Loaded, PageError> {
    let database = state.database();
    let need = query.limit + usize::from(query.pager);
    let mut loaded = Vec::new();
    let mut visible = Vec::new();
    let mut rounds = Vec::new();
    let backward = query.after.is_none() && query.before.is_some();
    let mut after = query.after.or(query.before);
    let mut seen = 0;
    loop {
        let raw = (need - visible.len()).min(MAX_RAW_ROWS);
        let rows = story::load_page(
            database,
            Page {
                after,
                order: if backward {
                    Order::Oldest
                } else {
                    Order::Newest
                },
                limit: Some(raw),
                column: Column::ChronologicalKey,
                references: query.references,
                keys: query.keys,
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
        let objects = stories.objects;
        let mut round: Vec<(bool, VisibleStory)> = stories
            .visible
            .into_iter()
            .map(|story| (true, story))
            .chain(stories.hidden.into_iter().map(|story| (false, story)))
            .collect();
        round.sort_by_key(|(_, story)| story.row.chronological_key);
        if !backward {
            round.reverse();
        }
        let mut keys = Vec::with_capacity(round.len());
        for (shown, story) in round {
            if shown && visible.len() < need {
                visible.push(story.clone());
            }
            keys.push(story.row.chronological_key);
            loaded.push(story);
        }
        rounds.push((objects, keys));
        if visible.len() >= need || exhausted || after.is_none() {
            break;
        }
        if seen >= need * 10 {
            return Err(PageError::Fallback("an overheated feed query"));
        }
    }
    if backward {
        visible.reverse();
    }
    Ok(Loaded {
        stories: loaded,
        visible,
        rounds,
    })
}

/// `getMarkupTextForFeed()`: `PhabricatorMarkupEngine::summarize()`, the
/// first paragraph with words in it which isn't a header or an embed.
pub(crate) fn summarize(corpus: &str) -> &str {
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

impl TitlePlan {
    /// How PHP renders the title of a story about `object` whose primary
    /// transaction is `primary`, or `None` when Rust can't render it like
    /// PHP.
    #[expect(
        clippy::too_many_lines,
        reason = "one match per kind of object, as PHP's transaction classes"
    )]
    pub(crate) fn new(
        config: &phab_core::Config,
        object: &Phid,
        primary: &Transaction,
    ) -> Option<Self> {
        use phab_app_differential::title;
        // Stories about objects of an application the viewer may not see
        // (a configured view policy) are PHP's: it drops them.
        if !story::application_view_is_default(config, object.phid_type()) {
            return None;
        }
        let both = || vec![primary.author_phid.clone(), primary.object_phid.clone()];
        let (discarded, title, order) = match object.phid_type() {
            PhidType::PROJECT => (
                Vec::new(),
                title::project_feed_title_with_icons(primary, |key| {
                    phab_app_project::web::icon_label(config, key)
                }),
                Vec::new(),
            ),
            PhidType::REVISION => {
                let discarded = match primary.transaction_type.as_str() {
                    // Returned from `DifferentialTransaction`'s own switch.
                    "differential:inline" => Vec::new(),
                    "differential:action"
                        if matches!(
                            primary.new_value.as_str(),
                            Some(
                                "accept"
                                    | "reject"
                                    | "rethink"
                                    | "abandon"
                                    | "commit"
                                    | "request_review"
                                    | "reclaim"
                                    | "resign"
                                    | "claim"
                                    | "reopen"
                            )
                        ) =>
                    {
                        Vec::new()
                    }
                    // The default title of `PhabricatorCustomField`, which
                    // the Bugzilla bug field keeps.
                    // Mozilla's uplift request field and the auditors
                    // field (which can't be disabled) have titles of their
                    // own, or keep the default one.
                    "core:customfield"
                        if matches!(
                            primary
                                .metadata_value("customfield:key")
                                .and_then(Value::as_str),
                            Some(
                                "differential:bugzilla-bug-id"
                                    | "differential:uplift-request"
                                    | "phabricator:auditors"
                            )
                        ) =>
                    {
                        both()
                    }
                    // Mozilla's AI change: `idx()` of the request's map.
                    "mozilla.ai-change.request" if primary.new_value.is_object() => both(),
                    "mozilla.ai-change.approve" => both(),
                    kind if REVISION_TITLES.contains(&kind) => both(),
                    _ => return None,
                };
                (discarded, title::feed_title(primary), Vec::new())
            }
            // `PhabricatorAuditTransaction::getTitleForFeed()` renders the
            // author's and the commit's links first: its own titles use
            // them (the commit's alone for `audit:commit`, whose author is
            // the commit's); the modular and core types' titles, which its
            // parent renders, throw them away.
            PhidType::COMMIT => {
                let (discarded, order) = match primary.transaction_type.as_str() {
                    "audit:commit" => (
                        vec![primary.author_phid.clone()],
                        commit_order(&primary.new_value),
                    ),
                    "audit:inline" => (Vec::new(), Vec::new()),
                    "audit:action"
                        if matches!(
                            primary.new_value.as_str(),
                            Some("accept" | "concern" | "resign" | "close")
                        ) =>
                    {
                        (Vec::new(), Vec::new())
                    }
                    _ => (both(), Vec::new()),
                };
                (discarded, title::audit_feed_title(primary), order)
            }
            PhidType::APPLICATION => (
                Vec::new(),
                title::application_feed_title(primary),
                Vec::new(),
            ),
            PhidType::USER => (Vec::new(), title::user_feed_title(primary), Vec::new()),
            PhidType::FILE => (Vec::new(), title::file_feed_title(primary), Vec::new()),
            _ => return None,
        };
        let title = title.ok()??.0;
        let supported = title.iter().all(|part| match part {
            Part::Text(_)
            | Part::Literal(_)
            | Part::Handle(_)
            | Part::HandleList(_)
            | Part::Value(_) => true,
            Part::Capability(capability) => crate::feed::capability_label(capability).is_some(),
            Part::Policy { policy, .. } => {
                matches!(policy.as_str(), "public" | "users" | "admin" | "no-one")
                    || matches!(
                        policy.get(..10),
                        Some("PHID-USER-" | "PHID-PROJ-" | "PHID-PLCY-")
                    )
            }
        });
        // `DifferentialRevisionBuildableTransaction` renders the buildable
        // with `renderHandle()`, and so do the author and repository types
        // their old and new values.
        let plain = match primary.transaction_type.as_str() {
            "harbormaster:buildable" => primary
                .metadata_value("harbormaster:buildablePHID")
                .and_then(Value::as_str)
                .map(|phid| vec![Phid::new(phid)])?,
            "differential.revision.author" if object.phid_type() == PhidType::REVISION => {
                revision_value_handles(primary, "PHID-USER-")?
            }
            // Repositories are Diffusion's objects.
            "differential.revision.repository"
                if object.phid_type() == PhidType::REVISION
                    && story::application_view_is_default(config, PhidType::REPOSITORY) =>
            {
                revision_value_handles(primary, "PHID-REPO-")?
            }
            "differential.revision.repository" => return None,
            _ => Vec::new(),
        };
        let list_views = matches!(
            primary.transaction_type.as_str(),
            "differential.revision.reviewers" | "diffusion.commit.auditors"
        );
        let title_plan = Self {
            discarded,
            title,
            plain,
            order,
            list_views,
        };
        let ordered =
            title_plan.order.is_empty() || title_plan.order.len() == title_plan.linked().len();
        (supported && ordered).then_some(title_plan)
    }

    /// The positions of the title's parts which render hovercard links, in
    /// the title's order.
    fn linked(&self) -> Vec<usize> {
        self.title
            .iter()
            .enumerate()
            .filter(|(_, part)| match part {
                Part::Handle(phid) => !self.plain.contains(phid),
                Part::HandleList(_) => true,
                _ => false,
            })
            .map(|(index, _)| index)
            .collect()
    }

    /// Every handle the title and the discarded links need, and the users
    /// whose full names policies show.
    pub(crate) fn phids(&self) -> (Vec<Phid>, Vec<Phid>) {
        let mut phids = self.discarded.clone();
        let mut users = Vec::new();
        for part in &self.title {
            match part {
                Part::Handle(phid) => phids.push(phid.clone()),
                Part::HandleList(list) => phids.extend(list.iter().cloned()),
                Part::Policy { policy, .. } if policy.starts_with("PHID-PROJ-") => {
                    phids.push(Phid::new(policy.as_str()));
                }
                Part::Policy { policy, .. } if policy.starts_with("PHID-USER-") => {
                    phids.push(Phid::new(policy.as_str()));
                    users.push(Phid::new(policy.as_str()));
                }
                _ => {}
            }
        }
        (phids, users)
    }
}

/// The old and new values of a revision's author or repository change,
/// which its title renders with `renderHandle()` (a plain link): PHIDs of
/// `prefix` or nothing (a repository only), which differ; `None` for the
/// values PHP would render otherwise. The transaction's author is never
/// one of them (a commandeer shows the old author, a foist the new one,
/// and the author's own link keeps its hovercard).
fn revision_value_handles(primary: &Transaction, prefix: &str) -> Option<Vec<Phid>> {
    let value = |value: &Value| match value {
        Value::String(phid) if phid.starts_with(prefix) => Some(Some(Phid::new(phid.as_str()))),
        Value::Null if prefix == "PHID-REPO-" => Some(None),
        _ => None,
    };
    let old = value(&primary.old_value)?;
    let new = value(&primary.new_value)?;
    if old == new {
        return None;
    }
    Some(
        old.into_iter()
            .chain(new)
            .filter(|phid| *phid != primary.author_phid)
            .collect(),
    )
}

/// The order `PhabricatorAuditTransaction` renders the links of a commit's
/// title in, as positions among them: the commit, then the author when it
/// is a user, then the committer when it is one. The title shows the
/// committer (or the author, when no one else committed), the commit and
/// the author when someone else committed.
fn commit_order(new: &Value) -> Vec<usize> {
    let set = |key: &str| new.get(key).is_some_and(phab_core::php::is_truthy);
    match (set("authorPHID"), set("committerPHID")) {
        // The committer, the commit, the author.
        (true, true) => vec![1, 2, 0],
        // The commit and the author (the committer is a name).
        (true, false) if set("committerName") => vec![0, 1],
        // The author as the committer, the commit; the committer and the
        // commit when the author is a name.
        (true, false) | (false, true) => vec![1, 0],
        (false, false) => vec![0],
    }
}

/// `getBodyForFeed()` of the story's transactions, in order: their
/// comments which aren't empty (`first` is the index of the story's first
/// in [`Feed::markup`]) and the summaries of commits.
fn bodies(story: &VisibleStory, first: usize) -> Vec<Body> {
    let mut bodies = Vec::new();
    for (transaction, _) in &story.transactions {
        match transaction.transaction_type.as_str() {
            "core:comment" => {
                if let Some(at) = story
                    .commented
                    .iter()
                    .position(|phid| *phid == transaction.phid)
                {
                    bodies.push(Body::Comment(first + at));
                }
            }
            "audit:commit" => {
                // `renderSummary()`: 128 glyphs, newlines as breaks.
                let summary = transaction.new_value.get("summary").unwrap_or(&Value::Null);
                let summary = phab_core::php::string_cast(summary);
                let summary = phab_core::text::truncate(&summary, None, Some(128));
                if phab_core::php::is_truthy_str(&summary) {
                    bodies.push(Body::Html(
                        crate::diff_html::escape(&summary).replace('\n', "<br />"),
                    ));
                }
            }
            _ => {}
        }
    }
    bodies
}

/// `getIcon()` of the application of the object's PHID type.
fn app_icon(object: &Phid) -> Option<&'static str> {
    Some(match object.phid_type() {
        PhidType::PROJECT => "fa-briefcase",
        PhidType::REVISION => "fa-cog",
        PhidType::COMMIT => "fa-code",
        PhidType::APPLICATION => "fa-globe",
        PhidType::USER => "fa-users",
        PhidType::FILE => "fa-file",
        _ => return None,
    })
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
    let Loaded {
        stories: loaded,
        mut visible,
        rounds,
    } = query(state, viewer, &feed_query).await?;
    let has_more = visible.len() > feed_query.limit;
    if has_more && feed_query.after.is_none() && feed_query.before.is_some() {
        // `sliceResults()` keeps the stories closest to a `before` cursor.
        visible.drain(..visible.len() - feed_query.limit);
    }
    visible.truncate(feed_query.limit);

    // The cursor of a next page: PHP loads its story first, with a query
    // of its own (`newInternalCursorFromExternalCursor()`), which renders
    // its comments.
    let cursor = match feed_query.after.or(feed_query.before) {
        Some(key) => cursor_story(state, viewer, key).await?,
        None => None,
    };
    // `loadAllFromRows()`: the comments of every loaded story.
    let texts: Vec<&str> = cursor
        .iter()
        .chain(&loaded)
        .flat_map(|story| story.comments.iter().map(|text| summarize(text)))
        .collect();
    let markup = crate::remarkup::render_phui(state, &viewer.user.viewer(), &texts).await?;
    let mut first_comment: HashMap<u64, usize> = HashMap::new();
    let mut index = cursor.as_ref().map_or(0, |story| story.comments.len());
    for story in &loaded {
        first_comment.insert(story.row.chronological_key, index);
        index += story.comments.len();
    }

    let mut phids: Vec<Phid> = Vec::new();
    let mut users: Vec<Phid> = Vec::new();
    let mut drafts = Vec::new();
    for story in &visible {
        if story.row.story_type != "PhabricatorApplicationTransactionFeedStory" {
            return Err(unsupported());
        }
        let primary = story.primary_transaction().ok_or_else(unsupported)?;
        let plan =
            TitlePlan::new(state.config(), &story.object, primary).ok_or_else(unsupported)?;
        let first = first_comment
            .get(&story.row.chronological_key)
            .copied()
            .ok_or_else(unsupported)?;
        let bodies = bodies(story, first);
        if bodies
            .iter()
            .any(|body| matches!(body, Body::Comment(index) if markup[*index].is_empty()))
        {
            return Err(unsupported());
        }
        let app_icon = app_icon(&story.object).ok_or_else(unsupported)?;
        let (title_phids, policy_users) = plan.phids();
        phids.extend(title_phids);
        phids.extend(plan.plain.iter().cloned());
        users.extend(policy_users);
        phids.push(primary.author_phid.clone());
        let epoch = i64::try_from(story.row.epoch()).map_err(|_| PageError::Fallback("dates"))?;
        drafts.push((
            story,
            primary.author_phid.clone(),
            plan,
            bodies,
            app_icon,
            epoch,
        ));
    }

    // `setProjectPHIDs()`: the projects of revisions and commits
    // (`PhabricatorProjectInterface`), newest edge first. PHP loads the
    // edges of every round of stories it loads, shown or not, with a query
    // per round, whose plan orders the edges of the same second.
    let mut round_of: HashMap<u64, usize> = HashMap::new();
    let mut projects: Vec<HashMap<Phid, Vec<Phid>>> = Vec::with_capacity(rounds.len());
    for (objects, keys) in rounds {
        let mut tagged: Vec<Phid> = objects
            .into_iter()
            .filter(|object| matches!(object.phid_type(), PhidType::REVISION | PhidType::COMMIT))
            .collect();
        tagged.sort();
        tagged.dedup();
        let edges = phab_db::edges::load_edges(
            database,
            &tagged,
            &[phab_db::edges::OBJECT_HAS_PROJECT],
            None,
        )
        .await?;
        let mut round: HashMap<Phid, Vec<Phid>> = HashMap::new();
        for edge in edges {
            let list = round.entry(edge.src).or_default();
            if !list.contains(&edge.dst) {
                list.push(edge.dst.clone());
            }
            phids.push(edge.dst);
        }
        round_of.extend(keys.into_iter().map(|key| (key, projects.len())));
        projects.push(round);
    }

    let authors: Vec<Phid> = drafts
        .iter()
        .map(|(_, author, ..)| author.clone())
        .collect();
    let handles = StoryHandles::load(state, viewer, &phids, &users, &authors).await?;

    let mut stories = Vec::with_capacity(drafts.len());
    for (story, author, title, bodies, app_icon, epoch) in drafts {
        let actor = handles
            .actors
            .get(&author)
            .cloned()
            .ok_or_else(unsupported)?;
        stories.push(Story {
            chronological_key: story.row.chronological_key,
            epoch,
            title,
            bodies,
            tags: round_of
                .get(&story.row.chronological_key)
                .and_then(|&round| projects[round].get(&story.object))
                .cloned()
                .unwrap_or_default(),
            actor,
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

/// What [`cursor_story()`] answers for a cursor the viewer can't load.
const CURSOR_NOT_LOADED: &str = "a cursor the viewer can't load";

/// Whether the viewer loads the story of the cursor `key`: PHP's invalid
/// cursor error when they don't.
pub(crate) async fn cursor_is_visible<S: WebState>(
    state: &S,
    viewer: &WebUser,
    key: u64,
) -> Result<bool, PageError> {
    match cursor_story(state, viewer, key).await {
        Ok(_) => Ok(true),
        Err(PageError::Fallback(reason)) if reason == CURSOR_NOT_LOADED => Ok(false),
        Err(error) => Err(error),
    }
}

/// The story of the cursor `key` (`?after=`), as the viewer loads it:
/// `None` when it has no comments to render, a fallback when the viewer
/// can't load it (PHP's invalid cursor).
async fn cursor_story<S: WebState>(
    state: &S,
    viewer: &WebUser,
    key: u64,
) -> Result<Option<VisibleStory>, PageError> {
    let database = state.database();
    let rows = story::load_page(
        database,
        Page {
            keys: Some(&[key]),
            limit: Some(1),
            column: Column::ChronologicalKey,
            ..Page::default()
        },
    )
    .await?;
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
    stories
        .visible
        .into_iter()
        .chain(stories.hidden)
        .next()
        .map(Some)
        .ok_or(PageError::Fallback(CURSOR_NOT_LOADED))
}

/// A `repository_identity` as its handle shows it.
struct Identity {
    id: i64,
    phid: Phid,
    name: String,
}

/// The identities among `phids`, which everyone can see.
async fn load_identities(
    database: &phab_db::Database,
    phids: &[Phid],
) -> Result<Vec<Identity>, PageError> {
    if phids.is_empty() {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT id, phid, identityNameRaw, identityNameEncoding FROM {} WHERE phid IN ({})",
        database.table("repository", "repository_identity"),
        phab_db::placeholders(phids.len()),
    );
    let found = phab_db::bind_all(phab_db::sqlx::query(&sql), phids.iter().map(Phid::as_str))
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let mut identities = Vec::new();
    for row in &found {
        // `getUTF8StringFromStorage()` converts other encodings.
        if rows::opt_text(row, "identityNameEncoding")?.is_some_and(|encoding| encoding != "utf8") {
            return Err(PageError::Fallback("an identity in another encoding"));
        }
        identities.push(Identity {
            id: rows::int(row, "id")?,
            phid: Phid::new(rows::text(row, "phid")?),
            name: rows::text(row, "identityNameRaw")?,
        });
    }
    Ok(identities)
}

impl StoryHandles {
    /// `PhabricatorHandleQuery` of `phids`: users and projects as
    /// [`crate::hovercard::load_handles()`] loads them, and the revisions,
    /// commits, identities, applications and buildables the viewer can
    /// see; the full names of `users`; the actors of `authors`. Objects
    /// the viewer can't see, or of other types, go to PHP.
    #[expect(
        clippy::too_many_lines,
        reason = "one PHID type after the other, as PhabricatorHandleQuery loads them"
    )]
    pub(crate) async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        phids: &[Phid],
        users: &[Phid],
        authors: &[Phid],
    ) -> Result<Self, PageError> {
        let database = state.database();
        let config = state.config();
        let missing = || PageError::Fallback("handles Rust can't render");
        let mut phids: Vec<Phid> = phids.iter().chain(authors).cloned().collect();
        phids.sort();
        phids.dedup();
        let of_type = |kind: PhidType| -> Vec<Phid> {
            phids
                .iter()
                .filter(|phid| phid.phid_type() == kind)
                .cloned()
                .collect()
        };
        let mut handles = crate::hovercard::load_handles(state, viewer, &phids).await?;

        let revisions =
            phab_app_differential::storage::load_revisions(database, &of_type(PhidType::REVISION))
                .await?;
        let revisions = phab_app_differential::storage::visible_revisions(
            database,
            config,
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
                    availability: crate::hovercard::Availability::Full,
                },
            );
        }

        // `PhabricatorRepositoryCommitPHIDType`: the full name, struck
        // when the commit is unreachable.
        let commits = phab_app_differential::commit::load_visible_by_phids(
            database,
            config,
            &viewer.user.viewer(),
            &of_type(PhidType::COMMIT),
            state.now(),
        )
        .await
        .map_err(|error| PageError::Internal(Box::new(error)))?;
        let rewritten =
            phab_app_differential::commit::rewritten_to(database, commits.values()).await?;
        for (phid, commit) in commits {
            let (_, full_name) = commit.handle_names(rewritten.get(&phid).map(String::as_str));
            handles.insert(
                phid.clone(),
                Handle {
                    phid,
                    name: full_name,
                    uri: commit.uri(),
                    closed: commit.is_unreachable,
                    is_user: false,
                    availability: crate::hovercard::Availability::Full,
                },
            );
        }

        let mut actors: HashMap<Phid, Actor> = HashMap::new();
        let identities = load_identities(database, &of_type(IDENTITY)).await?;
        if !identities.is_empty() {
            let map = crate::celerity::load()
                .ok_or(PageError::Fallback("a Celerity map Rust can't read"))?;
            let avatar = map
                .uri_for_name(IDENTITY_AVATAR)
                .ok_or(PageError::Fallback(
                    "resources missing from the Celerity map",
                ))?;
            let avatar = config
                .cdn_uri(&avatar)
                .map_err(|error| PageError::Internal(Box::new(error)))?;
            for identity in identities {
                let uri = format!("/diffusion/identity/view/{}/", identity.id);
                actors.insert(
                    identity.phid.clone(),
                    Actor::Image {
                        uri: avatar.clone(),
                        href: uri.clone(),
                    },
                );
                handles.insert(
                    identity.phid.clone(),
                    Handle {
                        phid: identity.phid,
                        name: identity.name,
                        uri,
                        closed: false,
                        is_user: false,
                        availability: crate::hovercard::Availability::Full,
                    },
                );
            }
        }

        // `PhabricatorApplicationApplicationPHIDType`: the applications the
        // viewer can use, with a URI.
        let applications = of_type(PhidType::APPLICATION);
        if !applications.is_empty() {
            let scope = crate::harbormaster::Scope::new(state, viewer);
            let loaded = crate::harbormaster::load_handles(state, &scope, &applications).await?;
            for phid in applications {
                let class = phid.as_str().strip_prefix("PHID-APPS-").unwrap_or_default();
                let application = crate::system::catalog::application(class).ok_or_else(missing)?;
                let handle = loaded.get(&phid).ok_or_else(missing)?;
                let (Some(uri), Some(icon)) = (&handle.uri, &application.icon) else {
                    return Err(missing());
                };
                if handle.name != application.name {
                    return Err(missing());
                }
                actors.insert(phid.clone(), Actor::Icon(icon.clone()));
                handles.insert(
                    phid.clone(),
                    Handle {
                        phid,
                        name: application.name.clone(),
                        uri: uri.clone(),
                        closed: false,
                        is_user: false,
                        availability: crate::hovercard::Availability::Full,
                    },
                );
            }
        }

        // `PhabricatorFileFilePHIDType`: "F<id>: <name>", linking to the
        // file's page.
        let files = phab_app_feed::story::visible_files(
            database,
            config,
            &viewer.user.viewer(),
            &of_type(PhidType::FILE),
            state.now(),
        )
        .await
        .map_err(|error| match error {
            StoryError::Unsupported(reason) => PageError::Fallback(reason),
            other => crate::feed::page_error(other),
        })?;
        for file in files {
            handles.insert(
                file.phid.clone(),
                Handle {
                    phid: file.phid,
                    name: format!("F{}: {}", file.id, file.name),
                    uri: format!("/F{}", file.id),
                    closed: false,
                    is_user: false,
                    availability: crate::hovercard::Availability::Full,
                },
            );
        }

        // `HarbormasterBuildablePHIDType`: the buildable and what it builds.
        let buildables = of_type(BUILDABLE);
        if !buildables.is_empty() {
            let scope = crate::harbormaster::Scope::new(state, viewer);
            let loaded = crate::harbormaster::load_handles(state, &scope, &buildables).await?;
            for phid in buildables {
                let handle = loaded.get(&phid).ok_or_else(missing)?;
                let uri = handle.uri.clone().ok_or_else(missing)?;
                handles.insert(
                    phid.clone(),
                    Handle {
                        phid,
                        name: handle.full_name.clone(),
                        uri,
                        closed: handle.closed,
                        is_user: false,
                        availability: crate::hovercard::Availability::Full,
                    },
                );
            }
        }

        // `PhabricatorRepositoryRepositoryPHIDType`: "<monogram> <name>"
        // (`getLinkName()`, the full name), struck when the repository
        // isn't active; hidden repositories go to PHP.
        let repositories = of_type(PhidType::REPOSITORY);
        if !repositories.is_empty() {
            let scope = crate::harbormaster::Scope::new(state, viewer);
            let loaded = crate::harbormaster::load_handles(state, &scope, &repositories).await?;
            for phid in repositories {
                let handle = loaded.get(&phid).ok_or_else(missing)?;
                let uri = handle.uri.clone().ok_or_else(missing)?;
                handles.insert(
                    phid.clone(),
                    Handle {
                        phid,
                        name: handle.full_name.clone(),
                        uri,
                        closed: handle.closed,
                        is_user: false,
                        availability: crate::hovercard::Availability::Full,
                    },
                );
            }
        }

        if phids.iter().any(|phid| !handles.contains_key(phid)) {
            return Err(missing());
        }

        // The actors which are users: those with a profile image PHP
        // cached.
        let user_authors: Vec<Phid> = authors
            .iter()
            .filter(|phid| phid.phid_type() == PhidType::USER)
            .cloned()
            .collect();
        for user in phab_auth::user::load_users_by_phid(database, &user_authors).await? {
            let image = crate::profile_images::uri(database, config, &user)
                .await?
                .ok_or(PageError::Fallback("profile images PHP must cache"))?;
            actors.insert(
                user.phid.clone(),
                Actor::Image {
                    uri: image,
                    href: format!("/p/{}/", user.user_name),
                },
            );
        }

        let mut full_names = HashMap::new();
        for user in phab_auth::user::load_users_by_phid(database, users).await? {
            let full_name = if user.real_name.is_empty() {
                user.user_name
            } else {
                format!("{} ({})", user.user_name, user.real_name)
            };
            full_names.insert(user.phid, full_name);
        }
        Ok(Self {
            handles,
            full_names,
            actors,
        })
    }

    /// Handles a caller already has, for tests.
    #[cfg(test)]
    pub(crate) fn from_handles(handles: HashMap<Phid, Handle>) -> Self {
        Self {
            handles,
            ..Self::default()
        }
    }

    /// The handle of `phid`.
    pub(crate) fn get(&self, phid: &Phid) -> Result<&Handle, PageError> {
        self.handles
            .get(phid)
            .ok_or(PageError::Fallback("handles Rust can't render"))
    }

    /// `renderHandleLink()` (with a hovercard) or `renderLink()`.
    fn link(
        &self,
        resources: &mut Resources,
        phid: &Phid,
        hovercard: bool,
    ) -> Result<String, PageError> {
        Ok(crate::hovercard::handle_link(
            resources,
            self.get(phid)?,
            hovercard,
        ))
    }

    /// `PhabricatorPolicyRef::newTransactionLink()` in a
    /// `phui-timeline-value`: a global policy's name, a link to a user or
    /// a project (with its hint), or to the dialog of a custom policy.
    fn policy(&self, policy: &str, transaction: &Phid, mode: &str) -> Result<String, PageError> {
        let escape = crate::diff_html::escape;
        let link =
            |uri: &str, name: &str| format!("<a href=\"{}\">{}</a>", escape(uri), escape(name));
        let html = match policy {
            "public" => escape("Public (No Login Required)"),
            "users" => escape("All Users"),
            "admin" => escape("Administrators"),
            "no-one" => escape("No One"),
            _ if policy.starts_with("PHID-PLCY-") => format!(
                "<a href=\"/transactions/{mode}/{}/\" data-sigil=\"workflow\">Custom Policy</a>",
                escape(transaction.as_str())
            ),
            _ if policy.starts_with("PHID-PROJ-") => {
                let handle = self.get(&Phid::new(policy))?;
                format!("{} (Project)", link(&handle.uri, &handle.name))
            }
            _ if policy.starts_with("PHID-USER-") => {
                let phid = Phid::new(policy);
                let handle = self.get(&phid)?;
                let name = self
                    .full_names
                    .get(&phid)
                    .ok_or(PageError::Fallback("handles Rust can't render"))?;
                link(&handle.uri, name)
            }
            _ => return Err(PageError::Fallback("policies Rust can't render")),
        };
        Ok(format!("<span class=\"phui-timeline-value\">{html}</span>"))
    }

    /// One part of a title, as PHP renders it in HTML.
    fn part(
        &self,
        resources: &mut Resources,
        part: &Part,
        (plain, list_views): (&[Phid], bool),
    ) -> Result<String, PageError> {
        let value = |text: &str| {
            format!(
                "<span class=\"phui-timeline-value\">{}</span>",
                crate::diff_html::escape(text)
            )
        };
        Ok(match part {
            // PHP's titles write their quotes raw; anything else a literal
            // might ever carry is escaped.
            Part::Literal(text) if text == "\"" => text.clone(),
            Part::Text(text) | Part::Literal(text) => crate::diff_html::escape(text),
            Part::Handle(phid) => self.link(resources, phid, !plain.contains(phid))?,
            // `renderHandleList()`: links separated by commas, in an inline
            // `PHUIHandleListView` for modular types.
            Part::HandleList(list) => {
                let mut links = Vec::with_capacity(list.len());
                for phid in list {
                    links.push(self.link(resources, phid, true)?);
                }
                if list_views {
                    format!("<span class=\"\">{}</span>", links.join(", "))
                } else {
                    links.join(", ")
                }
            }
            Part::Value(text) => value(text),
            Part::Capability(capability) => value(
                crate::feed::capability_label(capability)
                    .ok_or(PageError::Fallback("capabilities Rust can't name"))?,
            ),
            Part::Policy {
                policy,
                transaction,
                mode,
            } => self.policy(policy, transaction, mode)?,
        })
    }

    /// `getTitleForFeed()`: the discarded links, then the title's, in the
    /// order PHP renders them.
    pub(crate) fn render_title(
        &self,
        resources: &mut Resources,
        plan: &TitlePlan,
    ) -> Result<String, PageError> {
        for phid in &plan.discarded {
            self.link(resources, phid, true)?;
        }
        let linked = plan.linked();
        let order: Vec<usize> = if plan.order.is_empty() {
            (0..linked.len()).collect()
        } else {
            plan.order.clone()
        };
        let mut rendered: Vec<Option<String>> = vec![None; plan.title.len()];
        for slot in order {
            let index = linked[slot];
            rendered[index] = Some(self.part(
                resources,
                &plan.title[index],
                (&plan.plain, plan.list_views),
            )?);
        }
        let mut html = String::new();
        for (part, done) in plan.title.iter().zip(rendered) {
            match done {
                Some(done) => html.push_str(&done),
                None => {
                    html.push_str(&self.part(resources, part, (&plan.plain, plan.list_views))?);
                }
            }
        }
        Ok(html)
    }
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
        crate::remarkup::number_all_marks(resources, &mut self.markup, None);
    }

    /// `buildView()`: the stories render now; the box with the headers of
    /// the days renders when the page does, through the returned closure.
    pub(crate) fn build_view<'a>(
        &self,
        resources: &mut Resources,
        chrome: &'a Chrome,
        no_data: &'static str,
    ) -> Result<ObjectBox<'a>, PageError> {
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
            pieces.push((header, self.render_story(resources, chrome, story)?));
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
        Ok(feed_box)
    }

    /// `PhabricatorApplicationTransactionFeedStory::renderView()` and
    /// `PHUIFeedStoryView::render()`.
    fn render_story(
        &self,
        resources: &mut Resources,
        chrome: &Chrome,
        story: &Story,
    ) -> Result<String, PageError> {
        // `newStoryView()`: the tags, plain links.
        let mut tags = Vec::with_capacity(story.tags.len());
        for phid in &story.tags {
            tags.push(self.handles.link(resources, phid, false)?);
        }
        let title = self.handles.render_title(resources, &story.title)?;
        let body: String = story
            .bodies
            .iter()
            .map(|body| match body {
                Body::Comment(index) => self.markup[*index].as_str(),
                Body::Html(html) => html.as_str(),
            })
            .collect();

        resources.require("phui-feed-story-css");
        resources.init_behavior("phui-hovercards");
        let actor = match &story.actor {
            Actor::Image { uri, href } => Icon {
                image: Some((uri.clone(), None)),
                href: Some(href.clone()),
                ..Icon::default()
            }
            .class("phui-feed-story-actor")
            .class("phui-feed-story-actor-image"),
            Actor::Icon(icon) => Icon::new(icon.clone())
                .class("phui-feed-story-actor")
                .class("phui-feed-story-actor-icon"),
        }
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
        Ok(TagView {
            classes: vec!["phui-feed-story".to_owned()],
            ..TagView::default()
        }
        .render(
            resources,
            "div",
            Attrs::new().with("class", "phui-box phui-box-border mmb"),
            Some(&format!("{head}{body}{foot}")),
        ))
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

    fn transaction(object: &str, kind: &str, new: Value, metadata: Value) -> Transaction {
        Transaction {
            phid: Phid::new("PHID-XACT-CMIT-000000000001"),
            author_phid: Phid::new("PHID-USER-bob000000000001"),
            object_phid: Phid::new(object),
            view_policy: "public".to_owned(),
            edit_policy: "public".to_owned(),
            comment_phid: None,
            transaction_type: kind.to_owned(),
            old_value: Value::Null,
            new_value: new,
            metadata,
        }
    }

    fn handle(phid: &str, name: &str, uri: &str, is_user: bool) -> (Phid, Handle) {
        let phid = Phid::new(phid);
        let handle = Handle {
            phid: phid.clone(),
            name: name.to_owned(),
            uri: uri.to_owned(),
            closed: false,
            is_user,
            availability: crate::hovercard::Availability::Full,
        };
        (phid, handle)
    }

    /// The metadata IDs of the links, in the order they show.
    fn metas(html: &str) -> Vec<usize> {
        html.split("data-meta=\"0_")
            .skip(1)
            .map(|rest| rest.split('"').next().unwrap().parse().unwrap())
            .collect()
    }

    #[rstest]
    // The committer, the commit, the author: rendered commit, author,
    // committer.
    #[case(
        serde_json::json!({"authorPHID": "PHID-USER-alice00000000001",
            "committerPHID": "PHID-USER-bob000000000001"}),
        "bob committed R1:abc: Fix (authored by alice).",
        vec![3, 1, 2]
    )]
    // The author committed: the commit, then the author.
    #[case(
        serde_json::json!({"authorPHID": "PHID-USER-alice00000000001"}),
        "alice committed R1:abc: Fix.",
        vec![2, 1]
    )]
    // Someone without an account committed alice's commit.
    #[case(
        serde_json::json!({"authorPHID": "PHID-USER-alice00000000001",
            "committerName": "Someone"}),
        "Someone committed R1:abc: Fix (authored by alice).",
        vec![1, 2]
    )]
    // Names only.
    #[case(
        serde_json::json!({"authorName": "Someone <s@x>"}),
        "Someone <s@x> committed R1:abc: Fix.",
        vec![1]
    )]
    fn commit_titles_render_their_links_in_phps_order(
        #[case] new: Value,
        #[case] text: &str,
        #[case] expected: Vec<usize>,
    ) {
        let primary = transaction(
            "PHID-CMIT-abc000000000001",
            "audit:commit",
            new,
            Value::Null,
        );
        let plan = TitlePlan::new(
            &phab_core::Config::default(),
            &primary.object_phid,
            &primary,
        )
        .unwrap();
        assert_eq!(plan.discarded, vec![primary.author_phid.clone()]);
        let handles = StoryHandles::from_handles(HashMap::from([
            handle("PHID-USER-alice00000000001", "alice", "/p/alice/", true),
            handle("PHID-USER-bob000000000001", "bob", "/p/bob/", true),
            handle("PHID-CMIT-abc000000000001", "R1:abc: Fix", "/R1:abc", false),
        ]));
        let mut resources = Resources::new(0);
        let html = handles.render_title(&mut resources, &plan).unwrap();
        assert_eq!(metas(&html), expected, "{html}");
        let words = html
            .split('<')
            .map(|piece| piece.split_once('>').map_or(piece, |(_, text)| text))
            .collect::<String>();
        assert_eq!(words, crate::diff_html::escape(text));
    }

    #[test]
    fn buildables_render_without_hovercards() {
        let primary = transaction(
            "PHID-DREV-one000000000001",
            "harbormaster:buildable",
            serde_json::json!("failed"),
            serde_json::json!({"harbormaster:buildablePHID": "PHID-HMBB-one000000000001"}),
        );
        let plan = TitlePlan::new(
            &phab_core::Config::default(),
            &primary.object_phid,
            &primary,
        )
        .unwrap();
        let handles = StoryHandles::from_handles(HashMap::from([
            handle("PHID-USER-bob000000000001", "bob", "/p/bob/", true),
            handle("PHID-DREV-one000000000001", "D1: One", "/D1", false),
            handle("PHID-HMBB-one000000000001", "B1: Diff 1", "/B1", false),
        ]));
        let mut resources = Resources::new(0);
        let html = handles.render_title(&mut resources, &plan).unwrap();
        // The author and the revision render twice: thrown away, then in
        // the title.
        assert!(
            html.contains(r#" failed remote builds in <a href="/B1" class="phui-handle">B1: Diff 1</a> for <a href="/D1" class="phui-handle" data-sigil="hovercard" data-meta="0_3">"#),
            "{html}"
        );
    }

    #[test]
    fn policies_render_as_transaction_links() {
        let mut primary = transaction(
            "PHID-APPS-PhabricatorDifferentialApplication",
            "application.policy",
            serde_json::json!("PHID-PLCY-custom000000001"),
            serde_json::json!({"capability.name": "differential.default.view"}),
        );
        primary.old_value = serde_json::json!("admin");
        let plan = TitlePlan::new(
            &phab_core::Config::default(),
            &primary.object_phid,
            &primary,
        )
        .unwrap();
        assert_eq!(plan.discarded, Vec::<Phid>::new());
        let handles = StoryHandles::from_handles(HashMap::from([
            handle("PHID-USER-bob000000000001", "bob", "/p/bob/", true),
            handle(
                "PHID-APPS-PhabricatorDifferentialApplication",
                "Differential",
                "/differential/",
                false,
            ),
        ]));
        let mut resources = Resources::new(0);
        let html = handles.render_title(&mut resources, &plan).unwrap();
        assert!(
            html.ends_with(concat!(
                r#" from <span class="phui-timeline-value">Administrators</span> to "#,
                r#"<span class="phui-timeline-value"><a href="/transactions/new/PHID-XACT-CMIT-000000000001/" "#,
                r#"data-sigil="workflow">Custom Policy</a></span>."#
            )),
            "{html}"
        );
        // Other transactions of applications aren't ported.
        primary.transaction_type = "core:edit-policy".to_owned();
        assert_eq!(
            TitlePlan::new(
                &phab_core::Config::default(),
                &primary.object_phid,
                &primary
            ),
            None
        );
    }

    #[test]
    fn retitles_and_project_edges_render_after_the_discarded_links() {
        let handles = StoryHandles::from_handles(HashMap::from([
            handle("PHID-USER-bob000000000001", "bob", "/p/bob/", true),
            handle("PHID-DREV-one000000000001", "D1: One", "/D1", false),
            handle("PHID-PROJ-one000000000001", "One", "/tag/one/", false),
        ]));
        let mut primary = transaction(
            "PHID-DREV-one000000000001",
            "differential.revision.title",
            serde_json::json!("New"),
            serde_json::json!({}),
        );
        primary.old_value = serde_json::json!("Old <b>");
        let plan = TitlePlan::new(
            &phab_core::Config::default(),
            &primary.object_phid,
            &primary,
        )
        .unwrap();
        let mut resources = Resources::new(0);
        let html = handles.render_title(&mut resources, &plan).unwrap();
        assert_eq!(metas(&html), vec![2, 3], "{html}");
        assert!(
            html.ends_with(concat!(
                r#"</a> from <span class="phui-timeline-value">Old &lt;b&gt;</span> to "#,
                r#"<span class="phui-timeline-value">New</span>."#
            )),
            "{html}"
        );

        let mut primary = transaction(
            "PHID-DREV-one000000000001",
            "core:edge",
            serde_json::json!(["PHID-PROJ-one000000000001"]),
            serde_json::json!({"edge:type": 41, "core.groupID": "x"}),
        );
        primary.old_value = serde_json::json!([]);
        let plan = TitlePlan::new(
            &phab_core::Config::default(),
            &primary.object_phid,
            &primary,
        )
        .unwrap();
        let mut resources = Resources::new(0);
        let html = handles.render_title(&mut resources, &plan).unwrap();
        assert_eq!(metas(&html), vec![2, 3, 4], "{html}");
        assert!(
            html.contains("</a> added a project to <a href=\"/D1\""),
            "{html}"
        );
        // PHP reads the edge type from the first metadata value.
        primary.metadata = serde_json::json!({"core.groupID": "x", "edge:type": 41});
        assert_eq!(
            TitlePlan::new(
                &phab_core::Config::default(),
                &primary.object_phid,
                &primary
            ),
            None
        );
    }

    /// `wip/feed-tail-4`: the titles of commit stories beyond
    /// `audit:commit`, revision author and repository changes, AI changes
    /// and project icons and colors.
    #[test]
    #[expect(clippy::too_many_lines, reason = "one case per title")]
    fn commit_revision_and_project_titles_of_feed_tail_4() {
        let handles = StoryHandles::from_handles(HashMap::from([
            handle("PHID-USER-alice00000000001", "alice", "/p/alice/", true),
            handle("PHID-USER-bob000000000001", "bob", "/p/bob/", true),
            handle("PHID-CMIT-abc000000000001", "R1:abc: Fix", "/R1:abc", false),
            handle("PHID-DREV-one000000000001", "D1: One", "/D1", false),
            handle("PHID-REPO-one000000000001", "R1 One", "/source/one/", false),
            handle("PHID-PROJ-one000000000001", "One", "/tag/one/", false),
        ]));
        let config = phab_core::Config::default();
        let render = |primary: &Transaction| {
            let plan = TitlePlan::new(&config, &primary.object_phid, primary)?;
            let mut resources = Resources::new(0);
            Some((
                plan.clone(),
                handles.render_title(&mut resources, &plan).unwrap(),
            ))
        };
        let commit = "PHID-CMIT-abc000000000001";

        // A comment on a commit: the audit transaction's links thrown away,
        // then the core title's.
        let (plan, html) = render(&transaction(
            commit,
            "core:comment",
            Value::Null,
            Value::Null,
        ))
        .unwrap();
        assert_eq!(plan.discarded.len(), 2);
        assert_eq!(metas(&html), vec![2, 3], "{html}");
        assert!(
            html.contains("</a> added a comment to <a href=\"/R1:abc\""),
            "{html}"
        );
        let (_, html) = render(&transaction(
            commit,
            "diffusion.commit.concern",
            Value::Bool(true),
            Value::Null,
        ))
        .unwrap();
        assert!(html.contains("</a> raised a concern with <a"), "{html}");
        // Auditors: untranslated formats with counts, the list inline.
        let mut auditors = transaction(
            commit,
            "diffusion.commit.auditors",
            serde_json::json!({"PHID-USER-alice00000000001": "audit-required"}),
            Value::Null,
        );
        auditors.old_value = serde_json::json!([]);
        let (plan, html) = render(&auditors).unwrap();
        assert!(plan.list_views);
        assert_eq!(metas(&html), vec![2, 3, 4], "{html}");
        assert!(
            html.contains(concat!(
                r#"</a> added 1 auditor(s) for <a href="/R1:abc" class="phui-handle" "#,
                r#"data-sigil="hovercard" data-meta="0_3">R1:abc: Fix</a>: <span class="">"#
            )),
            "{html}"
        );
        // The legacy inline type uses the links it rendered.
        let (plan, _) = render(&transaction(
            commit,
            "audit:inline",
            Value::Null,
            Value::Null,
        ))
        .unwrap();
        assert_eq!(plan.discarded, Vec::<Phid>::new());
        // Auditor values PHP's `array_diff_key()` refuses are PHP's.
        auditors.old_value = Value::Null;
        assert!(render(&auditors).is_none());

        // A foist: the new author as a plain link, after the discarded
        // links and the title's own.
        let mut author = transaction(
            "PHID-DREV-one000000000001",
            "differential.revision.author",
            serde_json::json!("PHID-USER-alice00000000001"),
            Value::Null,
        );
        author.old_value = serde_json::json!("PHID-USER-bob000000000001");
        let (plan, html) = render(&author).unwrap();
        assert_eq!(plan.plain, vec![Phid::new("PHID-USER-alice00000000001")]);
        assert_eq!(metas(&html), vec![2, 3], "{html}");
        assert!(
            html.ends_with(
                r#"</a> upon <a href="/p/alice/" class="phui-handle phui-link-person">alice</a>."#
            ),
            "{html}"
        );
        // A commandeer shows the old author; an author which isn't a user
        // is PHP's.
        author.author_phid = Phid::new("PHID-USER-alice00000000001");
        let (plan, html) = render(&author).unwrap();
        assert_eq!(plan.plain, vec![Phid::new("PHID-USER-bob000000000001")]);
        assert!(html.contains("</a> commandeered <a"), "{html}");
        author.old_value = Value::Null;
        assert!(render(&author).is_none());

        let mut repository = transaction(
            "PHID-DREV-one000000000001",
            "differential.revision.repository",
            serde_json::json!("PHID-REPO-one000000000001"),
            Value::Null,
        );
        let (_, html) = render(&repository).unwrap();
        assert!(
            html.ends_with(r#"</a> to <a href="/source/one/" class="phui-handle">R1 One</a>."#),
            "{html}"
        );
        repository.new_value = serde_json::json!("PHID-DIFF-1");
        assert!(render(&repository).is_none());

        let (_, html) = render(&transaction(
            "PHID-DREV-one000000000001",
            "mozilla.ai-change.request",
            serde_json::json!({"kind": "merge-conflict"}),
            Value::Null,
        ))
        .unwrap();
        assert!(
            html.contains("</a> requested approval of an AI merge conflict resolution in <a"),
            "{html}"
        );
        assert!(
            render(&transaction(
                "PHID-DREV-one000000000001",
                "mozilla.ai-change.request",
                serde_json::json!("merge-conflict"),
                Value::Null,
            ))
            .is_none()
        );

        // Mozilla's uplift request and the auditors field, after the
        // discarded links; other fields are PHP's.
        for (key, words) in [
            (
                "differential:uplift-request",
                "</a> updated the uplift request field for <a",
            ),
            ("phabricator:auditors", "</a> updated <a"),
        ] {
            let (plan, html) = render(&transaction(
                "PHID-DREV-one000000000001",
                "core:customfield",
                serde_json::json!("x"),
                serde_json::json!({"customfield:key": key}),
            ))
            .unwrap();
            assert_eq!(plan.discarded.len(), 2);
            assert!(html.contains(words), "{html}");
        }
        assert!(
            render(&transaction(
                "PHID-DREV-one000000000001",
                "core:customfield",
                serde_json::json!("x"),
                serde_json::json!({"customfield:key": "std:differential:other"}),
            ))
            .is_none()
        );

        // Icons by `projects.icons`' label, colors by their shade's name.
        let project = "PHID-PROJ-one000000000001";
        let (_, html) = render(&transaction(
            project,
            "project:icon",
            serde_json::json!("tag"),
            Value::Null,
        ))
        .unwrap();
        assert!(
            html.ends_with(r#"</a> to <span class="phui-timeline-value">Tag</span>."#),
            "{html}"
        );
        let (_, html) = render(&transaction(
            project,
            "project:color",
            serde_json::json!("green"),
            Value::Null,
        ))
        .unwrap();
        assert!(
            html.ends_with(r#"</a> to <span class="phui-timeline-value">Green</span>."#),
            "{html}"
        );
        assert!(
            render(&transaction(
                project,
                "project:icon",
                Value::Null,
                Value::Null
            ))
            .is_none()
        );

        // A configured icon's label is text: its markup is escaped.
        let mut configured = phab_core::Config::default();
        configured.push_layer(
            "test",
            serde_json::Map::from_iter([(
                "projects.icons".to_owned(),
                serde_json::json!([
                    {"key": "bold", "name": "<b>Bold</b> & co", "icon": "fa-bold"}
                ]),
            )]),
        );
        let icon = transaction(
            project,
            "project:icon",
            serde_json::json!("bold"),
            Value::Null,
        );
        let plan = TitlePlan::new(&configured, &icon.object_phid, &icon).unwrap();
        let html = handles.render_title(&mut Resources::new(0), &plan).unwrap();
        assert!(
            html.ends_with(
                r#"</a> to <span class="phui-timeline-value">&lt;b&gt;Bold&lt;/b&gt; &amp; co</span>."#
            ),
            "{html}"
        );

        // Diffusion's view policy configured: commit stories and
        // repository handles are PHP's; revisions' other stories aren't.
        let mut restricted = phab_core::Config::default();
        restricted.push_layer(
            "test",
            serde_json::Map::from_iter([(
                "phabricator.application-settings".to_owned(),
                serde_json::json!({
                    "PHID-APPS-PhabricatorDiffusionApplication": {"policy": {"view": "admin"}}
                }),
            )]),
        );
        let comment = transaction(commit, "core:comment", Value::Null, Value::Null);
        assert!(TitlePlan::new(&restricted, &comment.object_phid, &comment).is_none());
        let moved = transaction(
            "PHID-DREV-one000000000001",
            "differential.revision.repository",
            serde_json::json!("PHID-REPO-one000000000001"),
            Value::Null,
        );
        assert!(TitlePlan::new(&restricted, &moved.object_phid, &moved).is_none());
        assert!(TitlePlan::new(&config, &moved.object_phid, &moved).is_some());
    }
}
