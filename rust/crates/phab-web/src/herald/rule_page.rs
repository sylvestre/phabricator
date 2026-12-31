//! `/H<id>` in the Phabricator style: `HeraldRuleViewController` as PHP
//! renders it, in its order. The description (`renderRuleAsText()`)
//! renders in the controller, with the conditions' values and the actions'
//! targets as handle lists (`PHUIHandleListView`, with hovercards and the
//! lock of restricted objects); the timeline's titles render with the main
//! column, then the curtain (the rule's actions, then subscriptions, mute
//! and flag, "Referenced Files" and "Subscribers") and the header.
//!
//! Rules of every adapter render (`wip/herald-tail-4`), their fields and
//! actions from the tables of every adapter's ([`super::field()`],
//! [`super::action()`]).
//!
//! Object rules render too (`wip/herald-tail-5`), with their "Trigger
//! Object" and their object's edit policy ([`super::rule::edit_policy()`]).
//!
//! Left to PHP (`421`), on top of what the modern page leaves it (unknown
//! adapters, fields and actions not ported: spaces and project subtypes;
//! object rules of projects)
//! and what the chrome can't draw ([`crate::phui::page::Chrome`]): query
//! strings, handles [`PageHandles`] doesn't render, what
//! [`ObjectCurtain`] doesn't draw, transactions other than the rule's own
//! (subscribers, policies), silent, MFA or lock override transactions,
//! and comments. A timeline longer than a page shows its newest page and
//! the "Show Older Changes" link ([`page_of()`]).

use std::collections::{HashMap, HashSet};

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_harbormaster::web::{Transaction, TransactionTable};
use phab_app_herald::engine::{ActionRecord, Condition};
use phab_app_herald::web::{self as herald, RuleFilter, RuleRow};
use phab_core::{Phid, PhidType};
use phab_db::edges;
use phab_db::phpser::Value as Php;
use serde_json::{Value, json};

use super::rule::{can_edit, has_valid_author, hidden_rule_error, visible_rules};
use super::search::{ENGINE, HERALD};
use super::{
    APPLICATION, Description, Kind, action, adapter_name, as_list, condition_name,
    content_source_name, field, rule_type_name, text,
};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::Scope;
use crate::object_curtain::ObjectCurtain;
use crate::page_handles::PageHandles;
use crate::phui::page::{self, Chrome, Page};
use crate::phui::timeline::{self, Event, Title};
use crate::phui::views::{Action, Crumb, Header, Icon, ObjectBox, Tag, property_list};
use crate::phui::{Attrs, Resources, TagView, div, phutil_tag};
use crate::state::WebState;
use crate::viewer::WebUser;

/// The most transactions the timeline shows (`AphrontCursorPagerView`).
const TRANSACTION_PAGE: usize = 100;

/// The PHIDs of a list value, or a fallback when it names something else.
fn phid_list(values: &[String]) -> Result<Vec<Phid>, PageError> {
    values
        .iter()
        .map(|value| {
            if value.starts_with("PHID-") {
                Ok(Phid::new(value.as_str()))
            } else {
                Err(PageError::Fallback("a Herald value Rust can't render"))
            }
        })
        .collect()
}

/// The PHIDs the description names: the conditions' values and the
/// actions' targets.
fn description_phids(conditions: &[Condition], actions: &[ActionRecord]) -> Vec<Phid> {
    let mut phids = Vec::new();
    for condition in conditions {
        if condition.field == ANOTHER_RULE {
            phids.extend(super::phids_of(&as_list(&condition.value)));
        } else if let Some((_, Kind::Phid | Kind::PhidList)) = field(&condition.field)
            && !matches!(condition.condition.as_str(), "exists" | "!exists")
        {
            phids.extend(super::phids_of(&as_list(&condition.value)));
        }
    }
    for record in actions {
        if let (Some((_, Description::Targets(_), _)), Php::Array(_)) =
            (action(&record.action), &record.target)
        {
            phids.extend(super::phids_of(&as_list(&record.target)));
        }
    }
    phids
}

/// `HeraldField::renderConditionValue()`: a handle list renders with the
/// item, after its icon.
enum ConditionValue {
    Html(String),
    /// The handles, inline or one per line.
    Handles(Vec<Phid>, bool),
}

/// `HeraldAnotherRuleField`, whose value is a rule's PHID.
const ANOTHER_RULE: &str = "rule";

/// `getHeraldFieldName()`, with "Another Herald rule".
fn field_name(key: &str) -> Result<&'static str, PageError> {
    if key == ANOTHER_RULE {
        return Ok("Another Herald rule");
    }
    super::field_name(key)
}

fn condition_value(condition: &Condition) -> Result<ConditionValue, PageError> {
    if condition.field == ANOTHER_RULE {
        // `renderHandleList()` of `(array)$value`, not inline.
        return Ok(ConditionValue::Handles(
            phid_list(&as_list(&condition.value))?,
            false,
        ));
    }
    let (_, kind) =
        field(&condition.field).ok_or(PageError::Fallback("a Herald field not ported"))?;
    let empty = matches!(condition.condition.as_str(), "exists" | "!exists");
    let value = &condition.value;
    Ok(ConditionValue::Html(match kind {
        Kind::Bool | Kind::Always => String::new(),
        Kind::Text | Kind::TextList | Kind::TextMap => {
            if empty {
                String::new()
            } else {
                escape(&text(value))
            }
        }
        Kind::Phid | Kind::PhidList | Kind::Status | Kind::Adapter | Kind::RuleType => {
            if empty {
                return Ok(ConditionValue::Html(String::new()));
            }
            let values = as_list(value);
            if values.is_empty() {
                "<em>None</em>".to_owned()
            } else if kind.is_mapped() {
                escape(
                    &values
                        .iter()
                        .map(|value| kind.mapped_name(value).unwrap_or(value).to_owned())
                        .collect::<Vec<_>>()
                        .join(", "),
                )
            } else {
                return Ok(ConditionValue::Handles(phid_list(&values)?, true));
            }
        }
        Kind::ContentSource => {
            let value = text(value);
            escape(content_source_name(&value).unwrap_or(&value))
        }
    }))
}

/// `renderRuleAsText()`, as the controller renders it.
fn description(
    resources: &mut Resources,
    handles: &PageHandles,
    rule: &RuleRow,
    conditions: &[Condition],
    actions: &[ActionRecord],
) -> Result<String, PageError> {
    resources.require("herald-css");
    let icon = Icon::new("fa-chevron-circle-right lightgreytext").class("herald-list-icon");
    let item = |content: String| div("herald-list-item", &content);
    let title = |text: &str| {
        phutil_tag(
            "p",
            &Attrs::new().with("class", "herald-list-description"),
            Some(text),
        )
    };
    let mut html = title(if rule.must_match_all {
        "When all of these conditions are met:"
    } else {
        "When any of these conditions are met:"
    });
    for condition in conditions {
        let name = field_name(&condition.field)?;
        let condition_text = condition_name(&condition.condition)
            .ok_or(PageError::Fallback("a Herald condition not ported"))?;
        let value = condition_value(condition)?;
        // The value is a view, which renders after the icon.
        let icon = icon.render(resources);
        let value = match value {
            ConditionValue::Html(html) => html,
            ConditionValue::Handles(phids, inline) => handles.list(resources, &phids, inline)?,
        };
        html.push_str(&item(format!(
            "{icon}{} {} {value}",
            escape(name),
            escape(condition_text)
        )));
    }
    html.push_str(&title(match rule.repetition_policy.as_str() {
        "first" => "Take these actions the first time this rule matches:",
        "change" => "Take these actions if this rule did not match the last time:",
        _ => "Take these actions every time this rule matches:",
    }));
    for record in actions {
        let (_, description, _) =
            action(&record.action).ok_or(PageError::Fallback("a Herald action not ported"))?;
        // `renderActionDescription()` renders its handle list at once,
        // before the item's icon.
        let text = match description {
            Description::Fixed(sentence) => escape(sentence),
            Description::Targets(prefix) => {
                let list = match &record.target {
                    Php::Array(_) => {
                        handles.list(resources, &phid_list(&as_list(&record.target))?, true)?
                    }
                    _ => "(Invalid List)".to_owned(),
                };
                format!("{}: {list}.", escape(prefix))
            }
            Description::Flag(prefix, suffix) => {
                format!("{prefix} {} {suffix}", super::flag_color(&record.target))
            }
            Description::Text(_) | Description::Summary(_) => escape(
                &super::description_text(description, &record.target)
                    .ok_or(PageError::Fallback("unusual Herald action targets"))?,
            ),
        };
        let icon = icon.render(resources);
        html.push_str(&item(format!("{icon}{text}")));
    }
    Ok(html)
}

/// A piece of a transaction's title, rendered when PHP renders it.
pub(crate) enum Piece {
    /// HTML.
    Html(String),
    /// A handle's hovercard link.
    Link(Phid),
    /// A hovercard link PHP renders and throws away (`renderObject()` of
    /// "created this object.").
    Discard(Phid),
}

/// `shouldHide()` of the rule's transactions (the default of
/// `PhabricatorApplicationTransaction`).
pub(crate) fn should_hide(transaction: &Transaction) -> bool {
    let is_create = transaction.metadata_flag("core.create");
    if !is_create {
        return hidden_edge(transaction);
    }
    if transaction.transaction_type != "core:create" {
        let empty = match &transaction.old_value {
            Value::Null => true,
            Value::String(text) => text.is_empty(),
            Value::Array(items) => items.is_empty(),
            Value::Object(map) => map.is_empty(),
            Value::Number(number) => number.as_i64() == Some(0),
            Value::Bool(_) => false,
        };
        if empty {
            return true;
        }
    }
    transaction.metadata_flag("core.default") || hidden_edge(transaction)
}

/// The edges `shouldHide()` always hides: mentions of other objects and
/// mutes (`PhabricatorMutedEdgeType`, `PhabricatorMutedByEdgeType`).
/// "Mentioned by" depends on the viewer's handle of the mentioning
/// object: it isn't hidden here, and the titles leave it to PHP.
pub(crate) fn hidden_edge(transaction: &Transaction) -> bool {
    if transaction.transaction_type != "core:edge" || transaction.comment_phid.is_some() {
        return false;
    }
    // `switch` compares loosely: digits match the constants too.
    let edge_type = match transaction.metadata.get("edge:type") {
        Some(Value::Number(number)) => number.as_i64(),
        Some(Value::String(text))
            if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) =>
        {
            text.parse().ok()
        }
        _ => None,
    };
    matches!(
        edge_type,
        Some(edges::OBJECT_MENTIONS_OBJECT | edges::MUTED | edges::MUTED_BY)
    )
}

/// The PHIDs of a list value (`core:subscribers`): a list of strings, or
/// `None`.
pub(crate) fn value_phids(value: &Value) -> Option<Vec<Phid>> {
    value
        .as_array()?
        .iter()
        .map(|item| item.as_str().map(Phid::new))
        .collect()
}

/// `getTitle()` and `getIcon()` of `core:subscribers`
/// (`PhabricatorApplicationTransaction`): the author, then the subscribers
/// added and removed as `SubscriptionListStringBuilder` lists them (every
/// one when there are at most four, which is all Rust renders).
pub(crate) fn subscribers_title(
    transaction: &Transaction,
) -> Result<(&'static str, Vec<Piece>), PageError> {
    let unusual = || PageError::Fallback("an unusual subscribers transaction");
    let old = value_phids(&transaction.old_value).ok_or_else(unusual)?;
    let new = value_phids(&transaction.new_value).ok_or_else(unusual)?;
    let added: Vec<Phid> = new
        .iter()
        .filter(|phid| !old.contains(phid))
        .cloned()
        .collect();
    let removed: Vec<Phid> = old
        .iter()
        .filter(|phid| !new.contains(phid))
        .cloned()
        .collect();
    if added.len() > 4 || removed.len() > 4 {
        return Err(PageError::Fallback("more than four subscribers in a title"));
    }
    let text = |html: &str| Piece::Html(html.to_owned());
    let plural = |count: usize, one: &'static str, many: &'static str| {
        text(if count == 1 { one } else { many })
    };
    let links = |phids: &[Phid]| {
        let mut pieces = Vec::new();
        for (at, phid) in phids.iter().enumerate() {
            if at > 0 {
                pieces.push(text(", "));
            }
            pieces.push(Piece::Link(phid.clone()));
        }
        pieces
    };
    let mut pieces = vec![Piece::Link(transaction.author_phid.clone())];
    let icon = match (added.is_empty(), removed.is_empty()) {
        (false, false) => {
            pieces.push(text(" edited subscribers, added: "));
            pieces.extend(links(&added));
            pieces.push(text("; removed: "));
            pieces.extend(links(&removed));
            pieces.push(text("."));
            "fa-user"
        }
        (false, true) => {
            pieces.push(plural(
                added.len(),
                " added a subscriber: ",
                " added subscribers: ",
            ));
            pieces.extend(links(&added));
            pieces.push(text("."));
            "fa-user-plus"
        }
        (true, false) => {
            pieces.push(plural(
                removed.len(),
                " removed a subscriber: ",
                " removed subscribers: ",
            ));
            pieces.extend(links(&removed));
            pieces.push(text("."));
            "fa-user-times"
        }
        // "updated subscribers...", which only previews show.
        (true, true) => return Err(unusual()),
    };
    Ok((icon, pieces))
}

/// The handles a timeline's titles link to.
pub(crate) fn linked_phids(groups: &[Vec<Shown<'_>>]) -> Vec<Phid> {
    groups
        .iter()
        .flatten()
        .flat_map(|item| &item.pieces)
        .filter_map(|piece| match piece {
            Piece::Link(phid) => Some(phid.clone()),
            _ => None,
        })
        .collect()
}

/// `getTitle()` of the rule's transactions (`HeraldRuleTransactionType`
/// and `PhabricatorCoreCreateTransaction`), with the "(Show Details)" link
/// of edits.
fn title(
    transaction: &Transaction,
    object: &Phid,
) -> Result<(&'static str, Vec<Piece>), PageError> {
    let author = Piece::Link(transaction.author_phid.clone());
    let text = |html: &str| Piece::Html(html.to_owned());
    // `renderValue()`: `null` renders as an empty value.
    let value = |value: &Value| match value {
        Value::Null => Ok(Piece::Html(
            "<span class=\"phui-timeline-value\"></span>".to_owned(),
        )),
        Value::String(text) => Ok(Piece::Html(format!(
            "<span class=\"phui-timeline-value\">{}</span>",
            escape(text)
        ))),
        _ => Err(PageError::Fallback("an unusual Herald rule transaction")),
    };
    Ok((
        "fa-pencil",
        match transaction.transaction_type.as_str() {
            "core:create" => vec![
                author,
                Piece::Discard(object.clone()),
                text(" created this object."),
            ],
            "herald:name" => vec![
                author,
                text(" renamed this rule from "),
                value(&transaction.old_value)?,
                text(" to "),
                value(&transaction.new_value)?,
                text("."),
            ],
            "herald:disable" => vec![
                author,
                text(if phab_core::php::is_truthy(&transaction.new_value) {
                    " disabled this rule."
                } else {
                    " enabled this rule."
                }),
            ],
            "herald:edit" => vec![
                author,
                text(" edited this rule."),
                Piece::Html(format!(
                    " <a href=\"/transactions/detail/{}/\" data-sigil=\"workflow\">(Show Details)</a>",
                    escape(transaction.phid.as_str())
                )),
            ],
            "core:subscribers" => return subscribers_title(transaction),
            _ => return Err(PageError::Fallback("a Herald rule transaction not ported")),
        },
    ))
}

/// The transactions among `phids` of the rule `rule`, which the Herald
/// transcripts of `HeraldRuleAdapter` list (`buildTransactionsTranscriptPanel()`),
/// with their `getTitle()` (the timeline's titles without the "(Show
/// Details)" link `PHUITimelineEventView` adds to edits) and the handles
/// they render. The transaction query loads them as the viewer: those they
/// can't see are left out, and the panel shows their PHID, as PHP's.
pub(crate) async fn load_rule_titles<S: WebState>(
    state: &S,
    viewer: &WebUser,
    rule: &Phid,
    phids: &[Phid],
) -> Result<
    (
        HashMap<Phid, crate::revision_view::timeline::TitledTransaction>,
        crate::revision_view::Handles,
    ),
    PageError,
> {
    use crate::revision_view::timeline::{TitlePiece, TitledTransaction};
    let mut titled = HashMap::new();
    let mut handle_phids = Vec::new();
    let mut rule_handle = None;
    if !phids.is_empty() {
        let scope = Scope::new(state, viewer);
        let rules = herald::load_rules(
            state.database(),
            &RuleFilter {
                phids: Some(std::slice::from_ref(rule)),
                ..RuleFilter::default()
            },
        )
        .await?;
        // `willFilterPage()` drops the transactions of objects the viewer
        // can't load.
        if let Some(row) = visible_rules(state, &scope, rules).await?.first() {
            // The rule's handle, which "created this object." loads
            // without showing it.
            rule_handle = Some(crate::hovercard::Handle {
                phid: rule.clone(),
                name: format!("H{}", row.id),
                uri: format!("/H{}", row.id),
                closed: row.is_disabled,
                is_user: false,
                availability: crate::hovercard::Availability::Full,
            });
            let transactions = phab_app_harbormaster::web::transactions(
                state.database(),
                TransactionTable::HeraldRule,
                rule,
            )
            .await?;
            let listed: Vec<&Transaction> = transactions
                .iter()
                .filter(|transaction| phids.contains(&transaction.phid))
                .collect();
            let subjects: Vec<_> = listed
                .iter()
                .map(|transaction| transaction.subject())
                .collect();
            let visible = phab_app_differential::storage::visible_subjects(
                state.database(),
                state.config(),
                &scope.viewer(),
                &subjects,
                state.now(),
            )
            .await
            .map_err(|error| PageError::Internal(Box::new(error)))?;
            for (transaction, visible) in listed.into_iter().zip(visible) {
                if !visible {
                    continue;
                }
                let (_, pieces) = title(transaction, rule)?;
                let mut converted = Vec::new();
                for piece in pieces {
                    converted.push(match piece {
                        // The edit's "(Show Details)" link isn't the title's.
                        Piece::Html(html)
                            if html.starts_with(" <a href=\"/transactions/detail/") =>
                        {
                            continue;
                        }
                        Piece::Html(html) => TitlePiece::Html(html),
                        Piece::Link(phid) => TitlePiece::Link(phid),
                        Piece::Discard(phid) => TitlePiece::Discard(phid),
                    });
                }
                let shown =
                    TitledTransaction::new(transaction.id, transaction.date_created, converted);
                handle_phids.extend(shown.handle_phids());
                titled.insert(transaction.phid.clone(), shown);
            }
        }
    }
    handle_phids.retain(|phid| phid != rule);
    let mut handles = crate::revision_view::load_handles(state, viewer, &handle_phids).await?;
    if let Some(handle) = rule_handle {
        handles.links.insert(rule.clone(), handle);
    }
    Ok((titled, handles))
}

/// A transaction of the timeline with its title and icon.
pub(crate) struct Shown<'a> {
    pub(crate) transaction: &'a Transaction,
    pub(crate) icon: &'static str,
    /// `getColor()`, when the transaction has one.
    pub(crate) color: Option<&'static str>,
    pub(crate) pieces: Vec<Piece>,
}

/// `getActionStrength()` of the transactions these timelines show:
/// subscriber changes are weaker than the others, one's own subscription
/// weaker still (`isSelfSubscription()`).
fn action_strength(transaction: &Transaction) -> u32 {
    match transaction.transaction_type.as_str() {
        "core:comment" => 50,
        "core:subscribers" => {
            let list = |value: &Value| -> Vec<String> {
                value
                    .as_array()
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|item| item.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let (old, new) = (list(&transaction.old_value), list(&transaction.new_value));
            let mut affected: Vec<&String> = old
                .iter()
                .filter(|phid| !new.contains(phid))
                .chain(new.iter().filter(|phid| !old.contains(phid)))
                .collect();
            if affected.len() == 1
                && affected.pop().map(String::as_str) == Some(transaction.author_phid.as_str())
            {
                25
            } else {
                75
            }
        }
        _ => 100,
    }
}

/// `groupDisplayTransactions()` of the shown transactions: by author and
/// content source, within two minutes of each other; each group sorted by
/// strength, strongest first, then by ID.
fn group(shown: Vec<Shown<'_>>) -> Vec<Vec<Shown<'_>>> {
    let mut groups: Vec<Vec<Shown<'_>>> = Vec::new();
    for item in shown {
        let joins = groups.last().is_some_and(|group| {
            group.iter().all(|other| {
                other.transaction.author_phid == item.transaction.author_phid
                    && other.transaction.content_source == item.transaction.content_source
                    && (other.transaction.date_created - item.transaction.date_created).abs() <= 120
            })
        });
        match groups.last_mut() {
            Some(last) if joins => last.push(item),
            _ => groups.push(vec![item]),
        }
    }
    for group in &mut groups {
        group.sort_by_key(|item| {
            (
                std::cmp::Reverse(action_strength(item.transaction)),
                item.transaction.id,
            )
        });
    }
    groups
}

/// A page of the rule's transactions the viewer can see, oldest first,
/// with their titles, in display groups: the newest page before `after`
/// (all of them without it), and the next page's cursor when older ones
/// remain ([`page_of()`]).
async fn load_timeline<'a, S: WebState>(
    state: &S,
    scope: &Scope,
    object: &Phid,
    (transactions, cursor): (&'a [Transaction], Option<TimelineCursor>),
) -> Result<(Vec<Vec<Shown<'a>>>, Option<i64>), PageError> {
    let subjects: Vec<_> = transactions.iter().map(Transaction::subject).collect();
    let visible = phab_app_differential::storage::visible_subjects(
        state.database(),
        state.config(),
        &scope.viewer(),
        &subjects,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    let visible: Vec<&Transaction> = transactions
        .iter()
        .zip(visible)
        .filter_map(|(transaction, visible)| visible.then_some(transaction))
        .collect();
    // The pager loads its cursor as the viewer
    // (`newInternalCursorFromExternalCursor()`): PHP fails when it
    // doesn't load; the links' cursors are transactions of the rule.
    if let Some(cursor) = cursor
        && !visible
            .iter()
            .any(|transaction| transaction.id == cursor.id())
    {
        return Err(PageError::Fallback("a cursor outside the timeline"));
    }
    let (page, next) = page_at(visible, cursor);
    let groups = shown_groups(page, should_hide, |transaction| {
        let (icon, pieces) = title(transaction, object)?;
        Ok((icon, None, pieces))
    })?;
    Ok((groups, next))
}

/// A timeline whose titles are [`Piece`]s, as [`crate::harbormaster::PhuiTimeline`]
/// loads and renders its own: the transactions the viewer sees, a page of
/// them at the cursor, titled, grouped, with the handles their titles link
/// to and their authors' images.
pub(crate) struct PieceTimeline<'a> {
    groups: Vec<Vec<Shown<'a>>>,
    handles: PageHandles,
    images: HashMap<Phid, (String, String)>,
    /// The next page's cursor, when the timeline is longer than a page.
    next_page: Option<i64>,
}

impl<'a> PieceTimeline<'a> {
    /// The page the cursor names (the newest without one), as
    /// `/transactions/showolder/` loads it: the cursor must be a
    /// transaction of the object the viewer sees (PHP fails otherwise).
    pub(crate) async fn load_page<S: WebState>(
        state: &S,
        (scope, viewer): (&Scope, &WebUser),
        (transactions, cursor): (&'a [Transaction], Option<TimelineCursor>),
        hide: fn(&Transaction) -> bool,
        title: impl Fn(
            &Transaction,
        ) -> Result<(&'static str, Option<&'static str>, Vec<Piece>), PageError>,
    ) -> Result<Self, PageError> {
        if state.config().truthy("phabricator.developer-mode") {
            return Err(PageError::Fallback("developer mode's titles"));
        }
        let subjects: Vec<_> = transactions.iter().map(Transaction::subject).collect();
        let visible = phab_app_differential::storage::visible_subjects(
            state.database(),
            state.config(),
            &scope.viewer(),
            &subjects,
            state.now(),
        )
        .await
        .map_err(|error| PageError::Internal(Box::new(error)))?;
        let visible: Vec<&Transaction> = transactions
            .iter()
            .zip(visible)
            .filter_map(|(transaction, visible)| visible.then_some(transaction))
            .collect();
        if let Some(cursor) = cursor
            && !visible
                .iter()
                .any(|transaction| transaction.id == cursor.id())
        {
            return Err(PageError::Fallback("a cursor outside the timeline"));
        }
        let (page, next_page) = page_at(visible, cursor);
        let groups = shown_groups(page, hide, title)?;
        let mut authors: Vec<Phid> = groups
            .iter()
            .flatten()
            .map(|item| item.transaction.author_phid.clone())
            .collect();
        authors.sort();
        authors.dedup();
        let mut phids = authors.clone();
        phids.extend(linked_phids(&groups));
        let handles = PageHandles::load(state, viewer, &phids).await?;
        let images = author_images(state, &authors).await?;
        Ok(Self {
            groups,
            handles,
            images,
            next_page,
        })
    }

    /// The timeline, with `setShouldTerminate()` as given; a page with a
    /// comment form (which doesn't terminate) quotes into it, which this
    /// doesn't name: such a long timeline is PHP's.
    pub(crate) fn render_terminated(
        &self,
        resources: &mut Resources,
        chrome: &Chrome,
        object: &Phid,
        terminate: bool,
    ) -> Result<String, PageError> {
        let older = match self.next_page {
            Some(_) if !terminate => {
                return Err(PageError::Fallback("a long timeline with a comment form"));
            }
            Some(next) => Some(timeline::older_href(object.as_str(), next, (None, None))),
            None => None,
        };
        let events = build_events(resources, &self.handles, &self.groups, &self.images)?;
        Ok(timeline::render_paged(
            resources,
            chrome,
            (&events, older.as_deref()),
            &json!([]),
            terminate,
        ))
    }

    /// The timeline of a page with a comment form (which doesn't
    /// terminate), whose link to older transactions names the form's
    /// quote target and the object's monogram.
    pub(crate) fn render_quoted(
        &self,
        resources: &mut Resources,
        chrome: &Chrome,
        object: &Phid,
        quote: (&str, &str),
    ) -> Result<String, PageError> {
        let older = self.next_page.map(|next| {
            timeline::older_href(object.as_str(), next, (Some(quote.0), Some(quote.1)))
        });
        let events = build_events(resources, &self.handles, &self.groups, &self.images)?;
        Ok(timeline::render_paged(
            resources,
            chrome,
            (&events, older.as_deref()),
            &json!([]),
            false,
        ))
    }

    /// The events as `/transactions/showolder/` answers them, with the
    /// link to the next page, which keeps the request's quote target.
    pub(crate) fn render_older(
        &self,
        resources: &mut Resources,
        chrome: &Chrome,
        object: &Phid,
        quote: (Option<&str>, Option<&str>),
    ) -> Result<String, PageError> {
        let older = self
            .next_page
            .map(|next| timeline::older_href(object.as_str(), next, quote));
        let events = build_events(resources, &self.handles, &self.groups, &self.images)?;
        Ok(timeline::render_older(
            resources,
            chrome,
            (&events, older.as_deref()),
        ))
    }
}

/// `executeWithCursorPager()` of a timeline (`buildTransactionTimeline()`,
/// `AphrontCursorPagerView` of 100): of the visible transactions, oldest
/// first, the newest page of those before `after` (by ID), and when older
/// ones remain, the next page's cursor, the page's oldest transaction.
/// The cursor of a timeline's page: `after` names older transactions,
/// `before` newer ones (a link nobody draws, which PHP answers all the
/// same).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TimelineCursor {
    After(i64),
    Before(i64),
}

impl TimelineCursor {
    /// The transaction the cursor names.
    pub(crate) fn id(self) -> i64 {
        match self {
            Self::After(id) | Self::Before(id) => id,
        }
    }
}

/// [`page_of()`] of a cursor either way: before a cursor
/// (`setIsQueryOrderReversed()`), the 100 transactions just newer than it,
/// and when more remain (`getHasMoreResults()`), the cursor of the "Show
/// Older Changes" link, the page's oldest transaction (`setNextPageID()`
/// of the last result).
pub(crate) fn page_at(
    visible: Vec<&Transaction>,
    cursor: Option<TimelineCursor>,
) -> (Vec<&Transaction>, Option<i64>) {
    match cursor {
        None => page_of(visible, None),
        Some(TimelineCursor::After(after)) => page_of(visible, Some(after)),
        Some(TimelineCursor::Before(before)) => {
            let mut newer: Vec<&Transaction> = visible
                .into_iter()
                .filter(|transaction| transaction.id > before)
                .collect();
            if newer.len() <= TRANSACTION_PAGE {
                return (newer, None);
            }
            newer.truncate(TRANSACTION_PAGE);
            let next = newer.first().map(|transaction| transaction.id);
            (newer, next)
        }
    }
}

pub(crate) fn page_of(
    visible: Vec<&Transaction>,
    after: Option<i64>,
) -> (Vec<&Transaction>, Option<i64>) {
    let mut before: Vec<&Transaction> = visible
        .into_iter()
        .filter(|transaction| after.is_none_or(|after| transaction.id < after))
        .collect();
    if before.len() <= TRANSACTION_PAGE {
        return (before, None);
    }
    let page = before.split_off(before.len() - TRANSACTION_PAGE);
    let next = page.first().map(|transaction| transaction.id);
    (page, next)
}

/// The transactions the viewer can see, oldest first, with the titles and
/// icons of `title`, but those `hide` hides, in display groups.
pub(crate) async fn load_titled_timeline<'a, S: WebState>(
    state: &S,
    scope: &Scope,
    transactions: &'a [Transaction],
    hide: fn(&Transaction) -> bool,
    title: impl Fn(&Transaction) -> Result<(&'static str, Vec<Piece>), PageError>,
) -> Result<Vec<Vec<Shown<'a>>>, PageError> {
    load_colored_timeline(state, scope, transactions, hide, |transaction| {
        let (icon, pieces) = title(transaction)?;
        Ok((icon, None, pieces))
    })
    .await
}

/// [`load_titled_timeline()`] whose titles have colors (`getColor()`).
pub(crate) async fn load_colored_timeline<'a, S: WebState>(
    state: &S,
    scope: &Scope,
    transactions: &'a [Transaction],
    hide: fn(&Transaction) -> bool,
    title: impl Fn(&Transaction) -> Result<(&'static str, Option<&'static str>, Vec<Piece>), PageError>,
) -> Result<Vec<Vec<Shown<'a>>>, PageError> {
    let visible = visible_flags(state, scope, transactions).await?;
    let visible: Vec<&Transaction> = transactions
        .iter()
        .zip(visible)
        .filter_map(|(transaction, visible)| visible.then_some(transaction))
        .collect();
    shown_groups(visible, hide, title)
}

/// Whether the viewer sees each of `transactions`, which must fit in a
/// page of the timeline.
async fn visible_flags<S: WebState>(
    state: &S,
    scope: &Scope,
    transactions: &[Transaction],
) -> Result<Vec<bool>, PageError> {
    let subjects: Vec<_> = transactions.iter().map(Transaction::subject).collect();
    let visible = phab_app_differential::storage::visible_subjects(
        state.database(),
        state.config(),
        &scope.viewer(),
        &subjects,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    if visible.iter().filter(|visible| **visible).count() > TRANSACTION_PAGE {
        return Err(PageError::Fallback("a long timeline"));
    }
    Ok(visible)
}

/// The transactions of `transactions` the viewer sees, as
/// [`load_colored_timeline()`] filters them, for [`group_shown()`].
pub(crate) async fn visible_transactions<S: WebState>(
    state: &S,
    scope: &Scope,
    transactions: &[Transaction],
) -> Result<Vec<Transaction>, PageError> {
    let visible = visible_flags(state, scope, transactions).await?;
    Ok(transactions
        .iter()
        .zip(visible)
        .filter(|(_, visible)| *visible)
        .map(|(transaction, _)| transaction.clone())
        .collect())
}

/// [`load_colored_timeline()`] of transactions the viewer sees.
pub(crate) fn group_shown(
    visible: &[Transaction],
    hide: fn(&Transaction) -> bool,
    title: impl Fn(&Transaction) -> Result<(&'static str, Option<&'static str>, Vec<Piece>), PageError>,
) -> Result<Vec<Vec<Shown<'_>>>, PageError> {
    shown_groups(visible.iter().collect(), hide, title)
}

/// The checks, titles and groups of the visible transactions.
fn shown_groups(
    visible: Vec<&Transaction>,
    hide: fn(&Transaction) -> bool,
    title: impl Fn(&Transaction) -> Result<(&'static str, Option<&'static str>, Vec<Piece>), PageError>,
) -> Result<Vec<Vec<Shown<'_>>>, PageError> {
    let mut shown = Vec::new();
    for transaction in visible {
        if transaction.comment_phid.is_some() {
            return Err(PageError::Fallback("a comment in a timeline"));
        }
        if ["core.silent", "core.mfa", "core.lock-override"]
            .iter()
            .any(|key| transaction.metadata_flag(key))
        {
            return Err(PageError::Fallback(
                "silent, MFA or lock override transactions",
            ));
        }
        if transaction.author_phid.phid_type() != PhidType::USER {
            return Err(PageError::Fallback("a transaction by an application"));
        }
        if timeline::source_name(&transaction.content_source).is_none() {
            return Err(PageError::Fallback("unusual content sources"));
        }
        if hide(transaction) {
            continue;
        }
        let (icon, color, pieces) = title(transaction)?;
        shown.push(Shown {
            transaction,
            icon,
            color,
            pieces,
        });
    }
    Ok(group(shown))
}

/// Renders a title's pieces, links in order.
fn render_title(
    resources: &mut Resources,
    handles: &PageHandles,
    pieces: &[Piece],
) -> Result<String, PageError> {
    let mut html = String::new();
    for piece in pieces {
        match piece {
            Piece::Html(text) => html.push_str(text),
            Piece::Link(phid) => html.push_str(&handles.link(resources, phid, true)?),
            Piece::Discard(phid) => {
                resources.init_behavior("phui-hovercards");
                resources.add_metadata(json!({"hovercardSpec": {"objectPHID": phid.as_str()}}));
            }
        }
    }
    Ok(html)
}

/// The profile images of the authors of `groups`, by PHID.
pub(crate) async fn author_images<S: WebState>(
    state: &S,
    authors: &[Phid],
) -> Result<HashMap<Phid, (String, String)>, PageError> {
    let database = state.database();
    let mut images = HashMap::new();
    for user in phab_auth::user::load_users_by_phid(database, authors).await? {
        let image = crate::profile_images::uri(database, state.config(), &user)
            .await?
            .ok_or(PageError::Fallback("profile images PHP must cache"))?;
        images.insert(user.phid.clone(), (user.user_name.clone(), image));
    }
    Ok(images)
}

/// `buildEvents()`: the titles, group by group.
pub(crate) fn build_events(
    resources: &mut Resources,
    handles: &PageHandles,
    groups: &[Vec<Shown<'_>>],
    author_images: &HashMap<Phid, (String, String)>,
) -> Result<Vec<Event>, PageError> {
    let mut events = Vec::new();
    for group in groups {
        let mut titles = Vec::new();
        for item in group {
            titles.push(Title {
                html: render_title(resources, handles, &item.pieces)?,
                icon: item.icon,
                color: item.color,
            });
        }
        let first = group[0].transaction;
        events.push(Event {
            anchor: first.id,
            phid: first.phid.as_str().to_owned(),
            date: group
                .iter()
                .map(|item| item.transaction.date_created)
                .min()
                .unwrap_or_default(),
            source: timeline::source_name(&first.content_source).unwrap_or_default(),
            author: author_images.get(&first.author_phid).cloned(),
            titles,
        });
    }
    Ok(events)
}

/// The rule with this PHID, as the viewer sees it, if it is one the rule
/// page draws: 404 for rules which don't exist, a fallback for the
/// others (PHP's object query and its refusals).
async fn visible_rule<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &Phid,
) -> Result<(Scope, RuleRow), PageError> {
    viewer.require_application(state, APPLICATION).await?;
    let rule = herald::load_rules(
        state.database(),
        &RuleFilter {
            phids: Some(std::slice::from_ref(phid)),
            ..RuleFilter::default()
        },
    )
    .await?
    .pop()
    .ok_or(PageError::NotFound)?;
    // Object rules of repositories only, as the page.
    if rule.is_object_rule()
        && rule
            .trigger_object_phid
            .as_ref()
            .is_none_or(|phid| phid.phid_type() != PhidType::REPOSITORY)
    {
        return Err(PageError::Fallback(
            "object Herald rules of objects other than repositories",
        ));
    }
    let scope = Scope::new(state, viewer);
    let rule = visible_rules(state, &scope, vec![rule])
        .await?
        .pop()
        .ok_or(PageError::Fallback("Herald rules the viewer can't see"))?;
    if adapter_name(&rule.content_type).is_none() {
        return Err(PageError::Fallback(
            "a Herald rule of an adapter not ported",
        ));
    }
    Ok((scope, rule))
}

/// The edit transaction `phid` of a Herald rule the viewer sees, with the
/// rule's ID, for its change details (`HeraldRuleEditTransaction`).
pub(crate) async fn edit_transaction<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &str,
) -> Result<(Transaction, i64), PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT objectPHID FROM {} WHERE phid = ?",
        database.table("herald", "herald_ruletransaction")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(phid)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .ok_or(PageError::NotFound)?;
    let object = phab_db::rows::text(&row, "objectPHID")?;
    let (scope, rule) = visible_rule(state, viewer, &Phid::new(object)).await?;
    let transaction = phab_app_harbormaster::web::transactions(
        database,
        TransactionTable::HeraldRule,
        &rule.phid,
    )
    .await?
    .into_iter()
    .find(|transaction| transaction.phid.as_str() == phid)
    .ok_or(PageError::NotFound)?;
    let visible = phab_app_differential::storage::visible_subjects(
        database,
        state.config(),
        &scope.viewer(),
        &[transaction.subject()],
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    if visible.first() != Some(&true) {
        return Err(PageError::Fallback("transactions the viewer can't see"));
    }
    if transaction.transaction_type != "herald:edit" {
        return Err(PageError::Fallback("change details not ported"));
    }
    Ok((transaction, rule.id))
}

/// The events of a rule's timeline as `/transactions/showolder/` answers
/// them (`buildEvents()` without spacers): the page before `after` (the
/// newest without it), with the link to the next one, and the request's
/// quote target and reference in it.
pub(crate) async fn older_events<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (phid, cursor, quote): (&Phid, Option<TimelineCursor>, (Option<&str>, Option<&str>)),
    resources: &mut Resources,
) -> Result<String, PageError> {
    let (scope, rule) = visible_rule(state, viewer, phid).await?;
    let transactions = phab_app_harbormaster::web::transactions(
        state.database(),
        TransactionTable::HeraldRule,
        &rule.phid,
    )
    .await?;
    let (groups, next) = load_timeline(state, &scope, &rule.phid, (&transactions, cursor)).await?;
    let authors: Vec<Phid> = groups
        .iter()
        .flatten()
        .map(|item| item.transaction.author_phid.clone())
        .collect::<HashSet<Phid>>()
        .into_iter()
        .collect();
    let mut phids = authors.clone();
    phids.extend(linked_phids(&groups));
    let handles = PageHandles::load(state, viewer, &phids).await?;
    let author_images = author_images(state, &authors).await?;
    let chrome = Chrome::load(state, viewer, headers).await?;
    let events = build_events(resources, &handles, &groups, &author_images)?;
    let older = next.map(|next| timeline::older_href(rule.phid.as_str(), next, quote));
    Ok(timeline::render_older(
        resources,
        &chrome,
        (&events, older.as_deref()),
    ))
}

/// `GET /H<id>` in the Phabricator style.
#[expect(
    clippy::too_many_lines,
    reason = "PHP renders it in one method, whose order the metadata follows"
)]
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    id: i64,
    query: Option<&str>,
) -> Result<Response, PageError> {
    // The controller reads no parameter.
    page::ignored_parameters(query, "query parameters")?;
    viewer.require_application(state, APPLICATION).await?;
    let database = state.database();
    let rule = herald::load_rules(
        database,
        &RuleFilter {
            ids: Some(&[id]),
            ..RuleFilter::default()
        },
    )
    .await?
    .pop()
    .ok_or(PageError::NotFound)?;
    let scope = Scope::new(state, viewer);
    let object_rule = rule.is_object_rule();
    let rule = visible_rules(state, &scope, vec![rule])
        .await?
        .pop()
        .ok_or_else(|| hidden_rule_error(object_rule))?;
    if adapter_name(&rule.content_type).is_none() {
        return Err(PageError::Fallback(
            "a Herald rule of an adapter not ported",
        ));
    }
    let valid_author = has_valid_author(state, &rule).await?;
    let (conditions, actions) = herald::load_conditions_and_actions(database, rule.id).await?;
    let is_personal = rule.rule_type == "personal";
    let can_edit = can_edit(state, &scope, &rule).await?;
    let curtain = ObjectCurtain::load(
        state,
        viewer,
        &rule.phid,
        is_personal && rule.author_phid == viewer.user.phid,
    )
    .await?;
    let transactions = phab_app_harbormaster::web::transactions(
        database,
        TransactionTable::HeraldRule,
        &rule.phid,
    )
    .await?;
    let (groups, next) = load_timeline(state, &scope, &rule.phid, (&transactions, None)).await?;
    let mut phids = description_phids(&conditions, &actions);
    if is_personal {
        phids.push(rule.author_phid.clone());
    }
    let trigger = rule
        .trigger_object_phid
        .clone()
        .filter(|_| rule.is_object_rule());
    phids.extend(trigger.iter().cloned());
    let authors: HashSet<Phid> = groups
        .iter()
        .flatten()
        .map(|item| item.transaction.author_phid.clone())
        .collect();
    phids.extend(authors.iter().cloned());
    phids.extend(linked_phids(&groups));
    let handles = super::page_handles(state, viewer, &phids).await?;
    let author_list: Vec<Phid> = authors.into_iter().collect();
    let author_images = author_images(state, &author_list).await?;
    let chrome = Chrome::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    // `newCurtainView()` gives the action list its ID.
    let action_list_id = resources.unique_id();
    let description = description(&mut resources, &handles, &rule, &conditions, &actions)?;
    let events = build_events(&mut resources, &handles, &groups, &author_images)?;

    // `PHUITwoColumnView`: the property sections and the timeline, the
    // curtain, then the header.
    let mut details = vec![(
        "Rule Type",
        escape(rule_type_name(&rule.rule_type).unwrap_or_default()),
    )];
    if is_personal {
        details.push((
            "Author",
            handles.link(&mut resources, &rule.author_phid, false)?,
        ));
    }
    details.push((
        "Applies To",
        escape(adapter_name(&rule.content_type).unwrap_or_default()),
    ));
    if let Some(trigger) = &trigger {
        details.push((
            "Trigger Object",
            handles.link(&mut resources, trigger, false)?,
        ));
    }
    let mut details_box = ObjectBox::new();
    details_box.header = Some(Header::new("Details"));
    details_box.background = Some("phui-box-blue-property".to_owned());
    details_box.children =
        Box::new(move |resources: &mut Resources| property_list(resources, &details));
    let mut main = details_box.render(&mut resources);
    let mut description_box = ObjectBox::new();
    description_box.header = Some(Header::new("Description"));
    description_box.background = Some("phui-box-blue-property".to_owned());
    description_box.children = Box::new(move |resources: &mut Resources| {
        resources.require("phui-property-list-view-css");
        div(
            "phui-property-list-section",
            &div("phui-property-list-text-content", &description),
        )
    });
    main.push_str(&description_box.render(&mut resources));
    // The rule page has no comment form: no quote target.
    let older = next.map(|next| timeline::older_href(rule.phid.as_str(), next, (None, None)));
    main.push_str(&timeline::render_paged(
        &mut resources,
        &chrome,
        (&events, older.as_deref()),
        &json!([]),
        true,
    ));
    // `buildCurtain()`, then the actions of the event listeners.
    let (disable_uri, disable_icon, disable_name) = if rule.is_disabled {
        (
            format!("/herald/disable/{id}/enable/"),
            "fa-check",
            "Enable Rule",
        )
    } else {
        (
            format!("/herald/disable/{id}/disable/"),
            "fa-ban",
            "Disable Rule",
        )
    };
    let mut curtain_actions = vec![
        Action {
            icon: Some("fa-pencil".to_owned()),
            disabled: !can_edit,
            workflow: !can_edit,
            ..Action::link("Edit Rule", format!("/herald/edit/{id}/"))
        },
        Action {
            icon: Some(disable_icon.to_owned()),
            disabled: !can_edit,
            workflow: true,
            ..Action::link(disable_name, disable_uri)
        },
    ];
    curtain_actions.extend(curtain.actions());
    let side = curtain.render(
        &mut resources,
        &action_list_id,
        &curtain_actions,
        Vec::new(),
    );
    let (status_icon, status_color, status_name) = if rule.is_disabled {
        ("fa-ban", "red", "Disabled")
    } else if !valid_author {
        ("fa-user", "red", "Author Not Active")
    } else {
        ("fa-check", "bluegrey", "Active")
    };
    let (policy_icon, policy_name) = if state.config().allow_public() {
        ("fa-globe", "Public")
    } else {
        ("fa-users", "All Users")
    };
    let header = Header {
        icon: Some("fa-bullhorn".to_owned()),
        action_list_id: Some(action_list_id),
        status: Some(Tag {
            name: status_name.to_owned(),
            icon: Some(status_icon.to_owned()),
            color: Some(status_color.to_owned()),
            view: TagView::default(),
            ..Tag::default()
        }),
        policy: Some((
            rule.phid.as_str().to_owned(),
            policy_icon.to_owned(),
            policy_name.to_owned(),
        )),
        ..Header::new(rule.name.clone())
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column(&mut resources, &[], &main, &side, &header);
    let page = Page {
        title: rule.name.clone(),
        application: &HERALD,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: HERALD.name.to_owned(),
                href: Some("/herald/".to_owned()),
                icon: Some(HERALD.icon.to_owned()),
            },
            Crumb {
                name: format!("H{id}"),
                href: None,
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: None,
        application_menu: ENGINE.navigation_for(viewer, None),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, state.config(), &page, &body, headers)?;
    Ok(page::html_response(
        state.config(),
        headers,
        state.now(),
        html,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transaction(kind: &str, old: Value, new: Value, metadata: Value) -> Transaction {
        Transaction {
            id: 1,
            phid: Phid::new("PHID-XACT-HRUL-test000000001"),
            author_phid: Phid::new("PHID-USER-test000000000001"),
            view_policy: "public".to_owned(),
            edit_policy: "PHID-USER-test000000000001".to_owned(),
            comment_phid: None,
            transaction_type: kind.to_owned(),
            old_value: old,
            new_value: new,
            metadata: match metadata {
                Value::Object(map) => map,
                _ => serde_json::Map::new(),
            },
            content_source: "web".to_owned(),
            date_created: 0,
        }
    }

    #[test]
    fn pages_hold_the_newest_transactions() {
        let all: Vec<Transaction> = (1..=230)
            .map(|id| Transaction {
                id,
                ..transaction("herald:name", Value::Null, json!("Rule"), Value::Null)
            })
            .collect();
        let visible: Vec<&Transaction> = all.iter().collect();
        // The newest 100, oldest first, and the cursor of the next page.
        let (page, next) = page_of(visible.clone(), None);
        assert_eq!(page.len(), 100);
        assert_eq!(page.first().map(|transaction| transaction.id), Some(131));
        assert_eq!(page.last().map(|transaction| transaction.id), Some(230));
        assert_eq!(next, Some(131));
        let (page, next) = page_of(visible.clone(), Some(131));
        assert_eq!(page.first().map(|transaction| transaction.id), Some(31));
        assert_eq!(next, Some(31));
        // The last page has no next one.
        let (page, next) = page_of(visible.clone(), Some(31));
        assert_eq!(page.len(), 30);
        assert_eq!(next, None);
        // Exactly a page: no link.
        let (page, next) = page_of(visible[..100].to_vec(), None);
        assert_eq!((page.len(), next), (100, None));
    }

    #[test]
    fn creation_values_are_hidden() {
        let create = json!({"core.create": true});
        assert!(should_hide(&transaction(
            "herald:name",
            Value::Null,
            json!("Rule"),
            create.clone()
        )));
        assert!(!should_hide(&transaction(
            "herald:edit",
            json!({"conditions": []}),
            json!({"conditions": []}),
            create.clone()
        )));
        assert!(!should_hide(&transaction(
            "core:create",
            Value::Null,
            Value::Null,
            create
        )));
        assert!(!should_hide(&transaction(
            "herald:name",
            json!("A"),
            json!("B"),
            json!({})
        )));
    }

    #[test]
    fn titles_render_values() {
        let object = Phid::new("PHID-HRUL-test000000000001");
        let (_, pieces) = title(
            &transaction("herald:name", json!("<a>"), json!("b"), json!({})),
            &object,
        )
        .unwrap();
        let html: String = pieces
            .iter()
            .filter_map(|piece| match piece {
                Piece::Html(html) => Some(html.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            html,
            " renamed this rule from <span class=\"phui-timeline-value\">&lt;a&gt;</span> to \
             <span class=\"phui-timeline-value\">b</span>."
        );
        assert!(
            title(
                &transaction("core:subscribers", json!([]), json!([]), json!({})),
                &object
            )
            .is_err()
        );
    }

    #[test]
    fn groups_split_by_author_and_time() {
        let mut first = transaction("core:create", Value::Null, Value::Null, json!({}));
        let mut second = first.clone();
        second.id = 2;
        second.date_created = 100;
        let mut third = first.clone();
        third.id = 3;
        third.date_created = 400;
        first.id = 1;
        let shown = [&first, &second, &third]
            .into_iter()
            .map(|transaction| Shown {
                transaction,
                icon: "fa-pencil",
                color: None,
                pieces: Vec::new(),
            })
            .collect();
        let groups = group(shown);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].len(), 2);
    }
}
