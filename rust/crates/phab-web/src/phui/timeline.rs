//! `PhabricatorApplicationTransactionView` of an object whose transactions
//! have no comments (`PHUITimelineView` of minor `PHUITimelineEventView`s),
//! like a Herald rule's: each event is a group of transactions with their
//! titles, which the caller renders first, as `buildEvents()` does.
//!
//! The revision page's timeline, with comments and inline comments, is
//! `crate::revision_view::timeline`.

use serde_json::{Value, json};

use super::page::Chrome;
use super::views::Icon;
use super::{Attrs, Resources, div, javelin_tag, phutil_tag};

/// A transaction's line of an event: its rendered title, icon and color.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Title {
    pub(crate) html: String,
    pub(crate) icon: &'static str,
    pub(crate) color: Option<&'static str>,
}

/// An event: a group of transactions by the same author
/// (`groupDisplayTransactions()`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Event {
    /// The ID and PHID of the group's first transaction.
    pub(crate) anchor: i64,
    pub(crate) phid: String,
    /// The earliest date of the group.
    pub(crate) date: i64,
    /// `getSourceName()` of its content source: "Web".
    pub(crate) source: &'static str,
    /// The author's username and profile image, when a user.
    pub(crate) author: Option<(String, String)>,
    pub(crate) titles: Vec<Title>,
}

/// `getSourceName()` of a content source's key, for the sources an
/// object's transactions come from.
pub(crate) fn source_name(source: &str) -> Option<&'static str> {
    Some(match source {
        "conduit" => "Conduit",
        "web" => "Web",
        "herald" => "Herald",
        "daemon" => "Daemon",
        "email" => "Email",
        "console" => "Console",
        _ => return None,
    })
}

/// `render()`, with the page's `viewData`, `shouldTerminate()` adding
/// the end marker.
pub(crate) fn render(
    resources: &mut Resources,
    chrome: &Chrome,
    events: &[Event],
    view_data: &Value,
    terminate: bool,
) -> String {
    render_lazy(resources, view_data, terminate, |resources| {
        events
            .iter()
            .map(|event| render_event(resources, chrome, event))
            .collect()
    })
}

/// [`render()`] of a page of a longer timeline: `older`, when older
/// transactions remain, is the link to the next page ([`older_href()`]).
pub(crate) fn render_paged(
    resources: &mut Resources,
    chrome: &Chrome,
    (events, older): (&[Event], Option<&str>),
    view_data: &Value,
    terminate: bool,
) -> String {
    render_lazy_paged(resources, view_data, (terminate, older), |resources| {
        events
            .iter()
            .map(|event| render_event(resources, chrome, event))
            .collect()
    })
}

/// [`render()`] of the events `events` renders, once the timeline has
/// set up its behaviors.
pub(crate) fn render_lazy(
    resources: &mut Resources,
    view_data: &Value,
    terminate: bool,
    events: impl FnOnce(&mut Resources) -> Vec<String>,
) -> String {
    render_lazy_paged(resources, view_data, (terminate, None), events)
}

/// The pager's next page (`getNextPageURI()` of
/// `/transactions/showolder/<phid>/`), with the quote target and
/// reference the timeline has (`PHUITimelineView::buildEvents()`).
pub(crate) fn older_href(object: &str, after: i64, quote: (Option<&str>, Option<&str>)) -> String {
    let mut href = format!("/transactions/showolder/{object}/?after={after}");
    for (key, value) in [("quoteTargetID", quote.0), ("quoteRef", quote.1)] {
        if let Some(value) = value {
            href.push('&');
            href.push_str(key);
            href.push('=');
            href.push_str(&String::from_utf8_lossy(&phab_remarkup::uri::rawurlencode(
                value.as_bytes(),
            )));
        }
    }
    href
}

/// The "Show Older Changes" block of a page which doesn't hold the oldest
/// transactions (`getHasMoreResults()`, the "limit" reason).
fn older_block(resources: &mut Resources, href: &str) -> String {
    let link = javelin_tag(
        resources,
        "a",
        Attrs::new()
            .with("href", href)
            .with("mustcapture", true)
            .with("sigil", "show-older-link"),
        Some("Show Older Changes"),
    );
    javelin_tag(
        resources,
        "div",
        Attrs::new()
            .with("sigil", "show-older-block")
            .with("class", "phui-timeline-older-transactions-are-hidden"),
        Some(&format!(
            "There are a very large number of changes, so older changes are hidden. {link}"
        )),
    )
}

/// [`render_lazy()`] with the link to older transactions.
fn render_lazy_paged(
    resources: &mut Resources,
    view_data: &Value,
    (terminate, older): (bool, Option<&str>),
    events: impl FnOnce(&mut Resources) -> Vec<String>,
) -> String {
    resources.init_behavior("phabricator-transaction-list");
    let timeline_id = resources.unique_id();
    resources.init_behavior_with(
        "phabricator-show-older-transactions",
        json!({ "timelineID": timeline_id, "viewData": view_data }),
    );
    resources.require("phui-timeline-view-css");
    let spacer = div("phui-timeline-event-view phui-timeline-spacer", "");
    let rendered = events(resources);
    let mut body = phutil_tag(
        "h3",
        &Attrs::new().with("class", "aural-only"),
        Some("Event Timeline"),
    );
    body.push_str(&spacer);
    if let Some(href) = older {
        body.push_str(&older_block(resources, href));
        body.push_str(&spacer);
    }
    if !rendered.is_empty() {
        body.push_str(&rendered.join(&spacer));
        body.push_str(&spacer);
    }
    if terminate {
        body.push_str(&div("phui-timeline-event-view the-worlds-end", ""));
    }
    phutil_tag(
        "div",
        &Attrs::new()
            .with("class", "phui-timeline-view")
            .with("id", timeline_id),
        Some(&body),
    )
}

/// `buildEvents()` without spacers around the events nor an end marker,
/// as `/transactions/showolder/` answers them: the events between
/// spacers, or a lone spacer when there are none. A page which doesn't
/// hold the oldest transactions has the "Show Older Changes" block first
/// (`older`, from [`older_href()`]), then a spacer when events follow.
pub(crate) fn render_older(
    resources: &mut Resources,
    chrome: &Chrome,
    (events, older): (&[Event], Option<&str>),
) -> String {
    resources.require("phui-timeline-view-css");
    let spacer = div("phui-timeline-event-view phui-timeline-spacer", "");
    let rendered: Vec<String> = events
        .iter()
        .map(|event| render_event(resources, chrome, event))
        .collect();
    let mut html = older
        .map(|href| older_block(resources, href))
        .unwrap_or_default();
    if rendered.is_empty() {
        return if html.is_empty() { spacer } else { html };
    }
    if !html.is_empty() {
        html.push_str(&spacer);
    }
    html.push_str(&rendered.join(&spacer));
    html
}

/// `PHUITimelineEventView::render()` of a minor event.
fn render_event(resources: &mut Resources, chrome: &Chrome, event: &Event) -> String {
    let anchor = event.anchor.to_string();
    // `renderExtra()`.
    let dual = chrome.dual_datetime(resources, event.date);
    resources.init_behavior("phabricator-watch-anchor");
    resources.init_behavior("phabricator-tooltips");
    let date = javelin_tag(
        resources,
        "a",
        Attrs::new()
            .with("href", format!("#{anchor}"))
            .with("sigil", "has-tooltip")
            .with("meta", json!({ "tip": format!("Via {}", event.source) })),
        Some(&dual),
    );
    let mut extra = Some(javelin_tag(
        resources,
        "span",
        Attrs::new().with("class", "phui-timeline-extra"),
        Some(&date),
    ));
    let mut titles = String::new();
    for title in &event.titles {
        if extra.is_some() {
            titles.push_str(&super::layout::anchor(resources, &anchor, false));
        }
        let mut fill = vec!["phui-timeline-icon-fill".to_owned()];
        if let Some(color) = title.color {
            fill.push("fill-has-color".to_owned());
            fill.push(format!("phui-timeline-icon-fill-{color}"));
        }
        let icon = Icon::new(title.icon)
            .class("phui-timeline-icon")
            .render(resources);
        let icon = phutil_tag(
            "span",
            &Attrs::new().with("class", fill.join(" ")),
            Some(&icon),
        );
        titles.push_str(&phutil_tag(
            "div",
            &Attrs::new().with("class", "phui-timeline-title phui-timeline-title-with-icon"),
            Some(&format!(
                "{icon}{}{}",
                title.html,
                extra.take().unwrap_or_default()
            )),
        ));
    }
    let wedge = phutil_tag(
        "div",
        &Attrs::new().with("class", "phui-timeline-wedge").with(
            "style",
            if event.author.is_some() {
                ""
            } else {
                "display: none;"
            },
        ),
        Some(""),
    );
    let image = match &event.author {
        Some((user_name, image)) => javelin_tag(
            resources,
            "a",
            Attrs::new()
                .with("style", format!("background-image: url({image})"))
                .with("class", "phui-timeline-image")
                .with("href", format!("/p/{user_name}/"))
                .with("aural", false),
            Some(""),
        ),
        None => String::new(),
    };
    let content = div("phui-timeline-group", &titles);
    let content = div("phui-timeline-content", &format!("{image}{wedge}{content}"));
    let mut outer = vec!["phui-timeline-shell".to_owned()];
    if let Some(color) = event.titles.iter().find_map(|title| title.color) {
        outer.push(format!("phui-timeline-{color}"));
    }
    javelin_tag(
        resources,
        "div",
        Attrs::new()
            .with("class", outer.join(" "))
            .with("sigil", "transaction anchor-container")
            .with("meta", json!({ "phid": event.phid, "anchor": anchor })),
        Some(&div(
            "phui-timeline-event-view phui-timeline-minor-event",
            &content,
        )),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_links_carry_the_quote_target() {
        assert_eq!(
            older_href("PHID-HRUL-x", 38, (None, None)),
            "/transactions/showolder/PHID-HRUL-x/?after=38"
        );
        assert_eq!(
            older_href("PHID-HRUL-x", 38, (Some("UQ0_9"), Some("H 28"))),
            "/transactions/showolder/PHID-HRUL-x/?after=38&quoteTargetID=UQ0_9&quoteRef=H%2028"
        );
        // An empty target is kept, as `replaceQueryParam()` keeps it.
        assert_eq!(
            older_href("PHID-HRUL-x", 1, (Some(""), None)),
            "/transactions/showolder/PHID-HRUL-x/?after=1&quoteTargetID="
        );
    }

    #[test]
    fn older_pages_start_with_the_link() {
        let mut resources = Resources::new(0);
        let html = render_lazy_paged(&mut resources, &json!([]), (true, Some("/x")), |_| {
            vec!["<e/>".to_owned()]
        });
        let block = html.find("phui-timeline-older-transactions-are-hidden");
        let event = html.find("<e/>");
        assert!(block.is_some() && block < event);
        assert!(html.contains("There are a very large number of changes"));
    }
}
