//! `PhabricatorFeedBuilder` in the Phabricator style: stories as
//! `PHUIFeedStoryView` draws them, under a header per day, in a box.
//!
//! Only the stories whose rendering Rust reproduces exactly render; any
//! other makes the page go to PHP (`421`): so far the creation stories of
//! projects (`PhabricatorApplicationTransactionFeedStory` with
//! `core:create` and the transactions of a new project, which show no
//! body), whose title PHP renders once, without project tags.

use std::collections::HashMap;

use phab_app_differential::title::Part;
use phab_app_feed::listing::{Entry, Listing};
use phab_core::{Phid, PhidType};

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

/// A story, ready to render.
pub(crate) struct Story {
    chronological_key: u64,
    epoch: i64,
    /// The title's handles and texts, in order.
    title: Vec<Part>,
    actor_uri: String,
    actor_image: String,
    app_icon: &'static str,
}

/// The stories of a listing, with what they show, or a fallback for the
/// stories Rust can't render like PHP.
pub(crate) async fn stories<S: WebState>(
    state: &S,
    viewer: &WebUser,
    listing: &Listing,
) -> Result<(Vec<Story>, HashMap<Phid, Handle>), PageError> {
    if listing.skipped > 0 {
        return Err(PageError::Fallback("feed stories Rust can't render"));
    }
    let mut phids = Vec::new();
    let mut stories = Vec::new();
    for Entry { story, title } in &listing.entries {
        if story.row.story_type != "PhabricatorApplicationTransactionFeedStory"
            || story.object.phid_type() != PhidType::PROJECT
            || story.transactions.iter().any(|(transaction, _)| {
                !PROJECT_CREATION.contains(&transaction.transaction_type.as_str())
            })
            || !story
                .transactions
                .first()
                .is_some_and(|(transaction, hidden)| {
                    !hidden && transaction.transaction_type == "core:create"
                })
        {
            return Err(PageError::Fallback("feed stories Rust can't render"));
        }
        if title
            .0
            .iter()
            .any(|part| !matches!(part, Part::Text(_) | Part::Handle(_)))
        {
            return Err(PageError::Fallback("feed stories Rust can't render"));
        }
        let author = story
            .transactions
            .first()
            .map(|(transaction, _)| transaction.author_phid.clone())
            .ok_or(PageError::Fallback("feed stories Rust can't render"))?;
        phids.extend(title.handles());
        phids.push(author.clone());
        let epoch = i64::try_from(story.row.epoch()).map_err(|_| PageError::Fallback("dates"))?;
        let users =
            phab_auth::user::load_users_by_phid(state.database(), std::slice::from_ref(&author))
                .await?;
        let user = users
            .first()
            .ok_or(PageError::Fallback("feed stories Rust can't render"))?;
        let actor_image =
            phab_app_people::profile_image::cached_uri(state.database(), state.config(), user)
                .await?
                .ok_or(PageError::Fallback("profile images PHP must cache"))?;
        stories.push(Story {
            chronological_key: story.row.chronological_key,
            epoch,
            title: title.0.clone(),
            actor_uri: format!("/p/{}/", user.user_name),
            actor_image,
            app_icon: "fa-briefcase",
        });
    }
    let handles = crate::hovercard::load_handles(state, viewer, &phids).await?;
    if phids.iter().any(|phid| !handles.contains_key(phid)) {
        return Err(PageError::Fallback("handles Rust can't render"));
    }
    Ok((stories, handles))
}

/// `PhabricatorFeedStory::renderView()` and `PHUIFeedStoryView::render()`.
fn render_story(
    resources: &mut Resources,
    chrome: &Chrome,
    handles: &HashMap<Phid, Handle>,
    story: &Story,
) -> String {
    resources.require("phui-feed-story-css");
    resources.init_behavior("phui-hovercards");
    // `getTitleForFeed()`.
    let title: String = story
        .title
        .iter()
        .map(|part| match part {
            Part::Text(text) => crate::diff_html::escape(text),
            Part::Handle(phid) => handles
                .get(phid)
                .map(|handle| crate::hovercard::handle_link(resources, handle, true))
                .unwrap_or_default(),
            _ => String::new(),
        })
        .collect();
    let actor = Icon {
        image: Some((story.actor_image.clone(), None)),
        href: Some(story.actor_uri.clone()),
        ..Icon::default()
    }
    .class("phui-feed-story-actor")
    .class("phui-feed-story-actor-image")
    .render(resources);
    let head = div("phui-feed-story-head", &format!("{actor}{title}"));
    let icon = Icon::new(story.app_icon).render(resources);
    let date = phutil_tag(
        "a",
        &Attrs::new().with("href", format!("/feed/{}/", story.chronological_key)),
        Some(&crate::diff_html::escape(&chrome.datetime(story.epoch))),
    );
    let foot = div("phui-feed-story-foot", &format!("{icon}{date}"));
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
        Some(&format!("{head}{foot}")),
    )
}

/// `buildView()`: the stories render now; the box with the headers of
/// the days renders when the page does, through the returned closure.
pub(crate) fn build_view<'a>(
    resources: &mut Resources,
    chrome: &'a Chrome,
    handles: &HashMap<Phid, Handle>,
    stories: &[Story],
) -> ObjectBox<'a> {
    resources.require("phabricator-feed-css");
    let mut pieces: Vec<(Option<String>, String)> = Vec::new();
    let mut last_date: Option<String> = None;
    for story in stories {
        let date = ucfirst(&chrome.relative_date(story.epoch));
        let header = if last_date.as_deref() == Some(date.as_str()) {
            None
        } else {
            last_date = Some(date.clone());
            Some(date)
        };
        pieces.push((header, render_story(resources, chrome, handles, story)));
    }
    let empty = stories.is_empty();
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
                    Some("No Stories."),
                ),
            );
        }
        html
    });
    feed_box
}

/// `ucfirst()`.
fn ucfirst(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}
