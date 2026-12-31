//! `/herald/transcript/<id>/`: what Herald did to an object
//! (`HeraldTranscriptController`), as its rules, field values, transactions
//! or profile.
//!
//! In the Phabricator style, every view is PHP's page, and the transcripts
//! whose details were garbage collected. PHP renders some handle lists as
//! it builds the page, before the page renders: the effects' descriptions
//! (`renderEffectDescription()`) and the transactions' titles
//! (`getTitle()`) number their metadata first, while the field values'
//! lists render with the property list. Left to PHP: adapters other than
//! revisions, handles of other objects than users, projects and
//! repositories, and transaction titles the revision page leaves to PHP.

use std::collections::HashMap;
use std::sync::Arc;

use askama::Template;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_herald::web::{self as herald, ResultMap, Transcript};
use phab_core::Phid;
use phab_db::phpser::{Key, Value as Php};

use super::{
    APPLICATION, PROJECTS, REVISIONS, RULES, as_list, condition_name, effect, effect_phids,
    field_name, load_handles, phids_of, text, transcript_value_html, transcript_value_phids,
};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::{self, Handle, Scope};
use crate::page_handles::PageHandles;
use crate::phui::Resources;
use crate::phui::layout::{StatusItem as StatusItemView, Table};
use crate::phui::views::{Header, ListItem, ObjectBox, Tag};
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;

/// A line of a status list (`PHUIStatusItemView`).
pub(crate) struct StatusItem {
    icon: Option<&'static str>,
    color: Option<&'static str>,
    /// The target, as HTML.
    target_html: String,
    /// The note, as HTML.
    note_html: String,
}

/// An action box of a rule.
pub(crate) struct ActionBox {
    name: String,
    items: Vec<StatusItem>,
}

/// A rule of the rule transcript.
pub(crate) struct RuleBox {
    id: String,
    name: String,
    applied: bool,
    conditions: Vec<StatusItem>,
    result: StatusItem,
    actions: Vec<ActionBox>,
}

/// A row of the profile.
pub(crate) struct ProfileRow {
    kind: String,
    what_html: String,
    cost: String,
    count: String,
}

/// What the page shows under its header.
pub(crate) enum Content {
    /// The details were garbage collected.
    Old,
    Rules(Vec<RuleBox>),
    /// Names and values, as HTML.
    Fields(Vec<(String, String)>),
    /// `None` for older transcripts without profile.
    Profile(Option<Vec<ProfileRow>>),
    /// The transactions the edit applied.
    Transactions(Vec<crate::timeline::TranscriptRow>),
}

#[derive(Template)]
#[template(path = "herald_transcript.html")]
pub(crate) struct TranscriptPage {
    shell: Shell,
    id: i64,
    dry_run: bool,
    view: &'static str,
    has_transactions: bool,
    content: Content,
}

/// `HeraldConditionResult`: icon, color and name of a code.
fn condition_result(code: &str) -> Result<(&'static str, &'static str, &'static str), PageError> {
    Ok(match code {
        "matched" => ("fa-check", "green", "Passed"),
        "failed" => ("fa-times", "red", "Failed"),
        "object-state" => ("fa-ban", "indigo", "Forbidden"),
        "invalid" => ("fa-exclamation-triangle", "yellow", "Invalid"),
        "recursion" => ("fa-exclamation-triangle", "red", "Recursion"),
        "exception" => ("fa-exclamation-triangle", "red", "Exception"),
        "unknown" => ("fa-question", "grey", "Unknown"),
        _ => return Err(PageError::Fallback("a Herald result code not ported")),
    })
}

/// `HeraldRuleResult`: icon, color, name and description of a code, and
/// whether it applies the actions.
#[allow(clippy::too_many_lines, reason = "the table of `HeraldRuleResult`")]
fn rule_result(
    code: &str,
) -> Result<(&'static str, &'static str, &'static str, &'static str, bool), PageError> {
    let failed = ("fa-times-circle", "red");
    Ok(match code {
        "any-match" => (
            "fa-check-circle",
            "green",
            "Matched",
            "Any condition matched.",
            true,
        ),
        "all-match" => (
            "fa-check-circle",
            "green",
            "Matched",
            "All conditions matched.",
            true,
        ),
        "any-failed" => (
            failed.0,
            failed.1,
            "Failed",
            "Not all conditions matched.",
            false,
        ),
        "all-failed" => (
            failed.0,
            failed.1,
            "Failed",
            "No conditions matched.",
            false,
        ),
        "last-match" => (
            failed.0,
            failed.1,
            "Failed",
            "This rule matched, but did not take any actions because it is configured to act \
             only if it did not match the last time.",
            false,
        ),
        "version" => (
            failed.0,
            failed.1,
            "Version Issue",
            "Rule could not be processed because it was created with a newer version of Herald.",
            false,
        ),
        "empty" => (
            failed.0,
            failed.1,
            "Empty",
            "Rule failed automatically because it has no conditions.",
            false,
        ),
        "owner" => (
            failed.0,
            failed.1,
            "Rule Owner",
            "Rule failed automatically because it is a personal rule and its owner is invalid \
             or disabled.",
            false,
        ),
        "view-policy" => (
            failed.0,
            failed.1,
            "View Policy",
            "Rule failed automatically because it is a personal rule and its owner does not \
             have permission to view the object.",
            false,
        ),
        "object-rule" => (
            failed.0,
            failed.1,
            "Object Rule",
            "Rule failed automatically because it is an object rule which is not relevant for \
             this object.",
            false,
        ),
        "exception" => (
            failed.0,
            failed.1,
            "Exception",
            "Rule failed because an exception occurred.",
            false,
        ),
        "evaluation-exception" => (
            failed.0,
            failed.1,
            "Exception",
            "Rule failed because an exception occurred while evaluating it.",
            false,
        ),
        "unknown" => (
            failed.0,
            failed.1,
            "Unknown",
            "Rule evaluation result is unknown.",
            false,
        ),
        "already-applied" => (
            failed.0,
            failed.1,
            "Already Applied",
            "This rule is only supposed to be repeated a single time, and it has already been \
             applied.",
            false,
        ),
        "object-state" => (
            "fa-ban",
            "indigo",
            "Forbidden",
            "Object state prevented rule evaluation.",
            false,
        ),
        "recursion" => (
            failed.0,
            failed.1,
            "Recursion",
            "This rule has a recursive dependency on itself and can not be evaluated.",
            false,
        ),
        _ => return Err(PageError::Fallback("a Herald result code not ported")),
    })
}

fn data_string(result: &ResultMap, key: &str) -> String {
    result
        .data
        .get(&Key::from(key))
        .map(text)
        .unwrap_or_default()
}

/// `phutil_escape_html_newlines()`.
fn escape_newlines(value: &str) -> String {
    escape(value).replace('\n', "<br />")
}

/// `newErrorView()`.
fn error_html(class: &str, message: &str) -> String {
    format!(
        "<strong>{}</strong>: {}",
        escape(class),
        escape_newlines(message)
    )
}

const UNKNOWN_ERROR: &str = "An unknown error occurred while evaluating this condition. No \
                             additional information is available.";

/// `HeraldConditionResult::newDetailsView()`.
fn condition_details(result: &ResultMap) -> Option<String> {
    match result.code.as_str() {
        "object-state" => Some(super::state_reason_html(&data_string(result, "reason"))),
        "invalid" | "exception" => {
            let mut class = data_string(result, "exception.class");
            let mut message = data_string(result, "exception.message");
            if class.is_empty() {
                "Unknown Error".clone_into(&mut class);
            }
            if class == "HeraldInvalidConditionException" {
                "Invalid Condition".clone_into(&mut class);
            }
            if message.is_empty() {
                UNKNOWN_ERROR.clone_into(&mut message);
            }
            Some(error_html(&class, &message))
        }
        _ => None,
    }
}

/// The rule PHIDs of a recursion result's cycle.
fn cycle_phids(result: &ResultMap) -> Vec<String> {
    if result.code != "recursion" {
        return Vec::new();
    }
    result
        .data
        .get(&Key::from("cyclePHIDs"))
        .map(as_list)
        .unwrap_or_default()
}

/// `HeraldRuleResult::newDetailsView()`.
fn rule_details(result: &ResultMap, handles: &HashMap<Phid, Handle>) -> Option<String> {
    match result.code.as_str() {
        "exception" => {
            let mut class = data_string(result, "exception.class");
            let mut message = data_string(result, "exception.message");
            if class.is_empty() {
                "Unknown Error".clone_into(&mut class);
            }
            if message.is_empty() {
                UNKNOWN_ERROR.clone_into(&mut message);
            }
            Some(error_html(&class, &message))
        }
        "recursion" => {
            let links: Vec<String> = cycle_phids(result)
                .iter()
                .map(|phid| harbormaster::handle(handles, &Phid::new(phid.as_str())).link_html())
                .collect();
            Some(format!(
                "This rule has a dependency cycle and can not be evaluated: {}",
                links.join(" &gt; ")
            ))
        }
        _ => None,
    }
}

/// `renderConditionTestValue()`: values naming objects show their
/// handle's name, sorted.
fn test_value_html(field: &str, value: &Php, handles: &HashMap<Phid, Handle>) -> String {
    let value = if field == "rule" {
        Php::list([value.clone()])
    } else {
        value.clone()
    };
    let shown = match &value {
        Php::Array(_) | Php::Object { .. } => {
            let mut names: Vec<String> = as_list(&value)
                .into_iter()
                .map(|value| {
                    match handles.get(&Phid::new(value.as_str())) {
                        Some(handle) if handle.uri.is_some() => handle.name.clone(),
                        // Restricted objects, task priorities, statuses...
                        _ => value,
                    }
                })
                .collect();
            names.sort();
            names.join(", ")
        }
        other => text(other),
    };
    format!(
        "<span class=\"condition-test-value\">{}</span>",
        escape(&shown)
    )
}

/// `getTranscriptPHIDs()`, and the PHIDs the effects and results name.
fn transcript_phids(transcript: &Transcript) -> Vec<Phid> {
    let mut values: Vec<String> = Vec::new();
    if let Some(object) = &transcript.object {
        values.push(object.phid.clone());
        for (key, value) in &object.fields {
            values.extend(
                transcript_value_phids(key, value)
                    .into_iter()
                    .map(|phid| phid.as_str().to_owned()),
            );
        }
        for frame in object.profile.iter().flatten() {
            if frame.kind == "rule" {
                values.push(frame.key.clone());
            }
        }
    }
    for applied in &transcript.applied {
        values.extend(as_list(&applied.target));
        if let Php::Array(entries) = &applied.applied_reason {
            for (_, entry) in entries {
                if let Some(data) = entry.get(&Key::from("data")) {
                    values.extend(
                        effect_phids(data)
                            .into_iter()
                            .map(|phid| phid.as_str().to_owned()),
                    );
                }
            }
        }
    }
    for rule in &transcript.rules {
        values.push(rule.owner.clone());
        values.extend(cycle_phids(&rule.result));
    }
    for (_, conditions) in &transcript.conditions {
        for condition in conditions {
            if condition.field == "rule" {
                values.push(text(&condition.test_value));
            } else if let Php::Array(_) = condition.test_value {
                values.extend(as_list(&condition.test_value));
            }
        }
    }
    let mut phids = phids_of(&values);
    phids.sort();
    phids.dedup();
    phids
}

/// The rule transcript (`buildActionTranscriptPanel()`).
fn rules_view(
    transcript: &Transcript,
    handles: &HashMap<Phid, Handle>,
) -> Result<Vec<RuleBox>, PageError> {
    let mut rules: Vec<_> = transcript.rules.iter().collect();
    rules.sort_by_key(|rule| rule.rule_id.parse::<i64>().unwrap_or_default());
    let mut boxes = Vec::new();
    for rule in rules {
        let (icon, color, name, description, applied) = rule_result(&rule.result.code)?;
        let mut conditions = Vec::new();
        for condition in transcript.conditions_of(&rule.rule_id) {
            let (icon, color, name) = condition_result(&condition.result.code)?;
            let explanation = format!(
                "{} {} {}",
                escape(transcript_field_name(&condition.field)?),
                escape(condition_name(&condition.condition).unwrap_or("Unknown")),
                test_value_html(&condition.field, &condition.test_value, handles)
            );
            let details = condition_details(&condition.result)
                .map(|details| format!("<div class=\"herald-condition-note\">{details}</div>"))
                .unwrap_or_default();
            conditions.push(StatusItem {
                icon: Some(icon),
                color: Some(color),
                target_html: escape(name),
                note_html: format!("{explanation}{details}"),
            });
        }
        let details = rule_details(&rule.result, handles)
            .map(|details| format!("<div class=\"herald-condition-note\">{details}</div>"))
            .unwrap_or_default();
        let result = StatusItem {
            icon: Some(icon),
            color: Some(color),
            target_html: format!("<strong>{}</strong>", escape(name)),
            note_html: format!("{}{details}", escape(description)),
        };
        let mut actions = Vec::new();
        for applied in transcript
            .applied
            .iter()
            .filter(|applied| applied.rule_id == rule.rule_id)
        {
            let name = format!("Action: {}", super::action_name(&applied.action)?);
            let mut items = Vec::new();
            if transcript.row.dry_run {
                items.push(StatusItem {
                    icon: Some("fa-ban"),
                    color: Some("grey"),
                    target_html: "Dry Run".to_owned(),
                    note_html: "This was a dry run, so no actions were taken.".to_owned(),
                });
            } else if let Php::Array(entries) = &applied.applied_reason {
                for (_, entry) in entries {
                    let kind = entry.get(&Key::from("type")).map(text).unwrap_or_default();
                    let data = entry.get(&Key::from("data")).cloned().unwrap_or(Php::Null);
                    let view = effect(&applied.action, &kind, &data, &mut |values| {
                        Ok(super::handle_list(handles, values, true))
                    })?;
                    items.push(StatusItem {
                        icon: view.icon,
                        color: view.color,
                        target_html: view.name.map(escape).unwrap_or_default(),
                        note_html: view.description_html.unwrap_or_default(),
                    });
                }
            } else {
                items.push(StatusItem {
                    icon: Some("fa-clock-o"),
                    color: Some("grey"),
                    target_html: "Old Transcript".to_owned(),
                    note_html: "This is an old transcript which uses an obsolete log format. \
                                Detailed action information is not available."
                        .to_owned(),
                });
            }
            actions.push(ActionBox { name, items });
        }
        boxes.push(RuleBox {
            id: rule.rule_id.clone(),
            name: rule.name.clone(),
            applied,
            conditions,
            result,
            actions,
        });
    }
    Ok(boxes)
}

/// The object transcript (`buildObjectTranscriptPanel()`).
fn fields_view(
    transcript: &Transcript,
    handles: &HashMap<Phid, Handle>,
) -> Result<Vec<(String, String)>, PageError> {
    let Some(object) = &transcript.object else {
        return Ok(Vec::new());
    };
    let row = &transcript.row;
    #[allow(clippy::cast_possible_truncation)]
    let duration = (1000.0 * row.duration) as i64;
    let mut rows = vec![
        ("Object Name".to_owned(), escape(&object.name)),
        ("Object Type".to_owned(), escape(&object.content_type)),
        ("Object PHID".to_owned(), escape(&object.phid)),
        (
            "Object Link".to_owned(),
            harbormaster::handle(handles, &Phid::new(object.phid.as_str())).link_html(),
        ),
        (
            "Run At Epoch".to_owned(),
            escape(&crate::time::format_long_utc(row.time)),
        ),
        ("Run On Host".to_owned(), escape(&row.host)),
        ("Run Duration".to_owned(), format!("{duration} ms")),
    ];
    for (key, value) in &object.fields {
        rows.push((
            format!("Field: {}", transcript_field_name(key)?),
            transcript_value_html(key, value, &mut |values| {
                Ok(super::handle_list(handles, values, false))
            })?,
        ));
    }
    Ok(rows)
}

/// The profile (`buildProfilerTranscriptPanel()`): the costliest first.
fn profile_view(
    transcript: &Transcript,
    handles: &HashMap<Phid, Handle>,
) -> Result<Option<Vec<ProfileRow>>, PageError> {
    let Some(frames) = transcript
        .object
        .as_ref()
        .and_then(|object| object.profile.as_ref())
    else {
        return Ok(None);
    };
    // `isort()` then `array_reverse()`.
    let mut frames: Vec<_> = frames.iter().collect();
    frames.sort_by(|left, right| left.elapsed.total_cmp(&right.elapsed));
    frames.reverse();
    frames
        .into_iter()
        .map(|frame| {
            let (kind, what_html) = match frame.kind.as_str() {
                "rule" => (
                    "Rule".to_owned(),
                    harbormaster::handle(handles, &Phid::new(frame.key.as_str())).link_html(),
                ),
                "field" => ("Field".to_owned(), escape(field_name(&frame.key)?)),
                other => (other.to_owned(), escape(&frame.key)),
            };
            #[allow(clippy::cast_possible_truncation)]
            let cost = (1_000_000.0 * frame.elapsed).round() as i64;
            Ok(ProfileRow {
                kind,
                what_html,
                cost: format!("{}us", super::lists::thousands(cost)),
                count: super::lists::thousands(frame.count),
            })
        })
        .collect::<Result<Vec<_>, PageError>>()
        .map(Some)
}

/// The object of a transcript.
fn object_phid_of(transcript: &herald::Transcript) -> Phid {
    Phid::new(transcript.row.object_phid.as_str())
}

async fn render<S: WebState>(
    state: Arc<S>,
    viewer: WebUser,
    id: &str,
    view: Option<&str>,
    uri: &Uri,
) -> Result<Page<TranscriptPage>, PageError> {
    viewer.require_application(&*state, APPLICATION).await?;
    let state = state.as_ref();
    let id: i64 =
        (!id.is_empty() && !id.starts_with('0') && id.bytes().all(|b| b.is_ascii_digit()))
            .then(|| id.parse().ok())
            .flatten()
            .ok_or(PageError::NotFound)?;
    let transcript = herald::load_transcript(state.database(), id)
        .await
        .map_err(harbormaster::internal)?
        .ok_or(PageError::NotFound)?;
    if transcript.row.object_phid.is_empty() {
        return Err(PageError::Fallback("a transcript without object"));
    }
    let scope = Scope::new(state, &viewer);
    let object = Phid::new(transcript.row.object_phid.as_str());
    let object_handle = load_handles(state, &scope, std::slice::from_ref(&object)).await?;
    // The object query rejects the transcript, which raises a policy
    // exception.
    if harbormaster::handle(&object_handle, &object).uri.is_none() {
        return Err(view_rejection(state, transcript_controller()).await);
    }
    let view: &'static str = match view {
        None => "rules",
        Some("fields") => "fields",
        Some("profile") => "profile",
        Some("xactions") => "xactions",
        Some(_) => return Err(PageError::NotFound),
    };
    let has_transactions = transcript
        .object
        .as_ref()
        .and_then(|object| object.applied_transaction_phids.as_ref())
        .is_some_and(|phids| !phids.is_empty());
    let content = match &transcript.object {
        None => Content::Old,
        Some(object) => {
            // PHP refuses transcripts of adapters the viewer can't use.
            let rule = herald::RuleRow {
                id: 0,
                phid: Phid::new("PHID-HRUL-transcript"),
                name: String::new(),
                author_phid: viewer.user.phid.clone(),
                content_type: object.content_type.clone(),
                must_match_all: false,
                repetition_policy: String::new(),
                rule_type: "global".to_owned(),
                is_disabled: false,
                trigger_object_phid: None,
            };
            if super::rule::visible_rules(state, &scope, vec![rule])
                .await?
                .is_empty()
            {
                return Err(PageError::Fallback(
                    "a transcript of an adapter the viewer can't use",
                ));
            }
            if object.content_type != REVISIONS {
                return Err(PageError::Fallback("a transcript of an adapter not ported"));
            }
            let handles = load_handles(state, &scope, &transcript_phids(&transcript)).await?;
            match view {
                "fields" => Content::Fields(fields_view(&transcript, &handles)?),
                "profile" => Content::Profile(profile_view(&transcript, &handles)?),
                "xactions" => {
                    let phids = object.applied_transaction_phids.clone().unwrap_or_default();
                    Content::Transactions(
                        crate::timeline::transcript_rows(
                            state,
                            &viewer.user.viewer(),
                            &object_phid_of(&transcript),
                            &phids,
                        )
                        .await?,
                    )
                }
                _ => Content::Rules(rules_view(&transcript, &handles)?),
            }
        }
    };
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(TranscriptPage {
        shell: Shell::for_user(
            state.config(),
            &viewer,
            &format!("Herald Transcript {id}"),
            current,
        ),
        id,
        dry_run: transcript.row.dry_run,
        view,
        has_transactions,
        content,
    }))
}

/// `GET /herald/transcript/{id}/`.
pub(crate) async fn show<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<String>,
    style: Style,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, PageError> {
    if style == Style::Phabricator {
        return phabricator(state.as_ref(), &viewer, &headers, &id, None, uri.query()).await;
    }
    Ok(render(state, viewer, &id, None, &uri)
        .await?
        .into_response())
}

/// `GET /herald/transcript/{id}/{view}/`.
pub(crate) async fn show_view<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((id, view)): Path<(String, String)>,
    style: Style,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, PageError> {
    if style == Style::Phabricator {
        return phabricator(
            state.as_ref(),
            &viewer,
            &headers,
            &id,
            Some(&view),
            uri.query(),
        )
        .await;
    }
    Ok(render(state, viewer, &id, Some(&view), &uri)
        .await?
        .into_response())
}

/// `newSideNavView()`: the views, with `view` selected.
fn side_nav(id: i64, view: &str, has_transactions: bool) -> Vec<ListItem> {
    let base = format!("/herald/transcript/{id}/");
    [
        ("rules", "Rules", "fa-list-ul", base.clone()),
        (
            "fields",
            "Field Values",
            "fa-file-text-o",
            format!("{base}fields/"),
        ),
        (
            "xactions",
            "Transactions",
            "fa-forward",
            format!("{base}xactions/"),
        ),
        (
            "profile",
            "Profiler",
            "fa-tachometer",
            format!("{base}profile/"),
        ),
    ]
    .into_iter()
    .map(|(key, name, icon, href)| {
        let mut item = ListItem {
            icon: Some(icon.to_owned()),
            disabled: key == "xactions" && !has_transactions,
            ..ListItem::link(name, href)
        };
        if key == view {
            item.view.classes.push("phui-list-item-selected".to_owned());
        }
        item
    })
    .collect()
}

/// `getHeraldFieldName()` of the fields a profile names: the revision
/// adapter's, and the diff adapter's, whose rules run on revisions' diffs.
fn profile_field_name(key: &str) -> Result<&'static str, PageError> {
    Ok(match key {
        "differential.diff.affected" => "Affected files",
        "differential.diff.author" => "Author",
        "differential.diff.author.projects" => "Author's projects",
        "differential.diff.new" => "Added file content",
        "differential.diff.content" => "Changed file content",
        "differential.diff.old" => "Removed file content",
        "differential.diff.repository" => "Repository",
        "differential.diff.repository.projects" => "Repository projects",
        "rule" => "Another Herald rule",
        _ => return field_name(key),
    })
}

/// `getFieldNameMap()` of the revision adapter, with "Another Herald rule"
/// (`HeraldAnotherRuleField`, whose transcript value is always `null`).
fn transcript_field_name(key: &str) -> Result<&'static str, PageError> {
    match key {
        "rule" => Ok("Another Herald rule"),
        _ => field_name(key),
    }
}

/// `buildProfilerTranscriptPanel()` in the Phabricator style: the
/// costliest first, the rules as their handles' links.
fn profile_table(
    resources: &mut Resources,
    transcript: &Transcript,
    handles: &HashMap<Phid, Handle>,
) -> Result<Option<String>, PageError> {
    let Some(frames) = transcript
        .object
        .as_ref()
        .and_then(|object| object.profile.as_ref())
    else {
        return Ok(None);
    };
    // `isort()` then `array_reverse()`.
    let mut frames: Vec<_> = frames.iter().collect();
    frames.sort_by(|left, right| left.elapsed.total_cmp(&right.elapsed));
    frames.reverse();
    let mut rows = Vec::new();
    for frame in frames {
        let (kind, what_html) = match frame.kind.as_str() {
            "rule" => (
                "Rule".to_owned(),
                super::search::handle_link(harbormaster::handle(
                    handles,
                    &Phid::new(frame.key.as_str()),
                )),
            ),
            "field" => ("Field".to_owned(), escape(profile_field_name(&frame.key)?)),
            other => (escape(other), escape(&frame.key)),
        };
        #[expect(
            clippy::cast_possible_truncation,
            reason = "`PhutilNumber` of the microseconds, rounded"
        )]
        let cost = (1_000_000.0 * frame.elapsed).round() as i64;
        rows.push(vec![
            Some(kind),
            Some(what_html),
            Some(format!("{}us", super::lists::thousands(cost))),
            Some(super::lists::thousands(frame.count)),
        ]);
    }
    let table = Table {
        headers: ["Type", "What", "Cost", "Count"]
            .map(str::to_owned)
            .to_vec(),
        column_classes: vec!["", "wide", "right", "right"],
        rows,
        zebra: true,
        ..Table::default()
    };
    let mut view = ObjectBox::new();
    view.header = Some(Header::new("Profile"));
    view.collapsed = true;
    view.children = Box::new(move |resources: &mut Resources| table.render(resources));
    Ok(Some(view.render(resources)))
}

/// Renders a panel's lists of handles, with the page's resources.
type PanelList<'a> = dyn FnMut(&mut Resources, &[String]) -> Result<String, PageError> + 'a;

/// `PHUIBoxView` with margins, around a `PHUIStatusListView` of `items`.
fn status_box(resources: &mut Resources, margins: &str, items: &[StatusItemView]) -> String {
    // `getTagAttributes()`, before the list renders.
    resources.require("phui-box-css");
    let list = crate::phui::layout::status_list(resources, items);
    crate::phui::TagView::default().render(
        resources,
        "div",
        crate::phui::Attrs::new().with("class", format!("phui-box {margins}")),
        Some(&list),
    )
}

/// A `PHUIStatusItemView` with an icon and its color.
fn status_item(icon: Option<(&str, &str)>, target: String, note: String) -> StatusItemView {
    StatusItemView {
        icon: icon.map(|(icon, color)| (format!("{icon} {color}"), None)),
        target,
        note: Some(note),
        highlighted: false,
    }
}

/// `buildActionTranscriptPanel()` in the Phabricator style. The effects'
/// descriptions render their handle lists (`list`, inline) as the
/// controller builds the panel, before the page renders.
#[expect(
    clippy::too_many_lines,
    reason = "the panel's rules, conditions and actions, in the order PHP builds them"
)]
fn rules_panel(
    resources: &mut Resources,
    transcript: &Transcript,
    handles: &HashMap<Phid, Handle>,
    list: &mut PanelList<'_>,
) -> Result<String, PageError> {
    use crate::phui::views::{LazyHtml, ObjectItem, ObjectList};

    let mut rules: Vec<_> = transcript.rules.iter().collect();
    rules.sort_by_key(|rule| rule.rule_id.parse::<i64>().unwrap_or_default());
    let mut items = Vec::new();
    for rule in rules {
        let (icon, color, name, description, applied) = rule_result(&rule.result.code)?;
        let mut conditions = vec![StatusItemView {
            icon: None,
            target: "<strong>Conditions</strong>".to_owned(),
            note: None,
            highlighted: false,
        }];
        for condition in transcript.conditions_of(&rule.rule_id) {
            let (icon, color, name) = condition_result(&condition.result.code)?;
            let explanation = format!(
                "{} {} {}",
                escape(transcript_field_name(&condition.field)?),
                escape(condition_name(&condition.condition).unwrap_or("Unknown")),
                test_value_html(&condition.field, &condition.test_value, handles)
            );
            let details = condition_details(&condition.result)
                .map(|details| format!("<div class=\"herald-condition-note\">{details}</div>"))
                .unwrap_or_default();
            conditions.push(status_item(
                Some((icon, color)),
                escape(name),
                format!("{explanation}{details}"),
            ));
        }
        let details = rule_details_phabricator(&rule.result, handles)
            .map(|details| format!("<div class=\"herald-condition-note\">{details}</div>"))
            .unwrap_or_default();
        conditions.push(status_item(
            Some((icon, color)),
            format!("<strong>{}</strong>", escape(name)),
            format!("{}{details}", escape(description)),
        ));
        let mut boxes = vec![("mll mmb", conditions)];
        for applied in transcript
            .applied
            .iter()
            .filter(|applied| applied.rule_id == rule.rule_id)
        {
            let name = format!("Action: {}", super::action_name(&applied.action)?);
            let mut items = vec![StatusItemView {
                icon: None,
                target: format!("<strong>{}</strong>", escape(&name)),
                note: None,
                highlighted: false,
            }];
            if transcript.row.dry_run {
                items.push(status_item(
                    Some(("fa-ban", "grey")),
                    "Dry Run".to_owned(),
                    "This was a dry run, so no actions were taken.".to_owned(),
                ));
            } else if let Php::Array(entries) = &applied.applied_reason {
                for (_, entry) in entries {
                    let kind = entry.get(&Key::from("type")).map(text).unwrap_or_default();
                    let data = entry.get(&Key::from("data")).cloned().unwrap_or(Php::Null);
                    let view = effect(&applied.action, &kind, &data, &mut |values| {
                        list(resources, values)
                    })?;
                    items.push(StatusItemView {
                        icon: view.icon.map(|icon| {
                            (format!("{icon} {}", view.color.unwrap_or_default()), None)
                        }),
                        target: view.name.map(escape).unwrap_or_default(),
                        note: view.description_html,
                        highlighted: false,
                    });
                }
            } else {
                items.push(status_item(
                    Some(("fa-clock-o", "grey")),
                    "Old Transcript".to_owned(),
                    "This is an old transcript which uses an obsolete log format. Detailed \
                     action information is not available."
                        .to_owned(),
                ));
            }
            boxes.push(("mll", items));
        }
        let children = boxes
            .into_iter()
            .map(|(margins, items)| {
                LazyHtml(std::sync::Arc::new(move |resources: &mut Resources| {
                    status_box(resources, margins, &items)
                }))
            })
            .collect();
        items.push(ObjectItem {
            object_name: Some(format!("H{}", rule.rule_id)),
            header: rule.name.clone(),
            href: Some(format!("/H{}", rule.rule_id)),
            disabled: !applied,
            children,
            ..ObjectItem::default()
        });
    }
    let rule_list = ObjectList {
        items,
        flush: true,
        no_data: Some("No Herald rules applied to this object.".to_owned()),
        ..ObjectList::default()
    };
    let mut html = String::new();
    if transcript.row.dry_run {
        html.push_str(&crate::phui::layout::info_view_icon(
            resources,
            "notice",
            Some("Dry Run"),
            Some("This was a dry run to test Herald rules, no actions were executed."),
        ));
    }
    let mut view = ObjectBox::new();
    view.header_text = Some("Rule Transcript".to_owned());
    view.children = Box::new(move |resources: &mut Resources| rule_list.render(resources));
    html.push_str(&view.render(resources));
    Ok(html)
}

/// `HeraldRuleResult::newDetailsView()` with PHP's `renderLink()` of the
/// rules of a cycle.
fn rule_details_phabricator(result: &ResultMap, handles: &HashMap<Phid, Handle>) -> Option<String> {
    if result.code != "recursion" {
        return rule_details(result, handles);
    }
    let links: Vec<String> = cycle_phids(result)
        .iter()
        .map(|phid| {
            super::search::handle_link(harbormaster::handle(handles, &Phid::new(phid.as_str())))
        })
        .collect();
    Some(format!(
        "This rule has a dependency cycle and can not be evaluated: {}",
        links.join(" &gt; ")
    ))
}

/// `buildObjectTranscriptPanel()` in the Phabricator style: the values'
/// handle lists (`list`, one per line) render with the property list.
fn fields_panel(
    resources: &mut Resources,
    transcript: &Transcript,
    handles: &HashMap<Phid, Handle>,
    list: &mut PanelList<'_>,
) -> Result<String, PageError> {
    let Some(object) = &transcript.object else {
        return Err(PageError::Fallback("a transcript without object"));
    };
    let row = &transcript.row;
    #[expect(
        clippy::cast_possible_truncation,
        reason = "`(int)(1000 * $this->duration)`"
    )]
    let duration = (1000.0 * row.duration) as i64;
    let mut failure = None;
    let mut view = ObjectBox::new();
    view.header_text = Some("Object Transcript".to_owned());
    view.children = Box::new(|resources: &mut Resources| {
        // The list requires its CSS before its values render.
        resources.require("phui-property-list-view-css");
        let mut rows = vec![
            ("Object Name".to_owned(), escape(&object.name)),
            ("Object Type".to_owned(), escape(&object.content_type)),
            ("Object PHID".to_owned(), escape(&object.phid)),
            (
                "Object Link".to_owned(),
                super::search::handle_link(harbormaster::handle(
                    handles,
                    &Phid::new(object.phid.as_str()),
                )),
            ),
            (
                "Run At Epoch".to_owned(),
                escape(&crate::time::format_long_utc(row.time)),
            ),
            ("Run On Host".to_owned(), escape(&row.host)),
            ("Run Duration".to_owned(), format!("{duration} ms")),
        ];
        for (key, value) in &object.fields {
            let field = transcript_field_name(key).map(|name| format!("Field: {name}"));
            match field.and_then(|field| {
                Ok((
                    field,
                    transcript_value_html(key, value, &mut |values| list(resources, values))?,
                ))
            }) {
                Ok(row) => rows.push(row),
                Err(error) => {
                    failure = Some(error);
                    return String::new();
                }
            }
        }
        let rows: Vec<(&str, String)> = rows
            .iter()
            .map(|(key, value)| (key.as_str(), value.clone()))
            .collect();
        crate::phui::views::property_list_view(resources, &rows, true)
    });
    let html = view.render(resources);
    match failure {
        Some(error) => Err(error),
        None => Ok(html),
    }
}

/// `buildTransactionsTranscriptPanel()` in the Phabricator style: the
/// titles render as the controller builds the rows, before the page; the
/// transactions the viewer can't load show their PHID.
fn xactions_panel(
    resources: &mut Resources,
    chrome: &crate::phui::page::Chrome,
    phids: &[Phid],
    titled: &HashMap<Phid, crate::revision_view::timeline::TitledTransaction>,
    handles: &crate::revision_view::Handles,
) -> Result<String, PageError> {
    let mut rows = Vec::new();
    for phid in phids {
        rows.push(match titled.get(phid) {
            Some(transaction) => vec![
                Some(transaction.id.to_string()),
                Some(transaction.render(resources, handles)?),
                Some(escape(&chrome.datetime(transaction.date))),
            ],
            None => vec![Some(escape(phid.as_str())), None, None],
        });
    }
    let table = Table {
        headers: ["ID", "Transaction", "Date"].map(str::to_owned).to_vec(),
        column_classes: vec!["", "wide", ""],
        rows,
        zebra: true,
        ..Table::default()
    };
    let mut view = ObjectBox::new();
    view.header = Some(Header::new("Transactions"));
    view.collapsed = true;
    view.children = Box::new(move |resources: &mut Resources| table.render(resources));
    Ok(view.render(resources))
}

/// The handles a panel's lists render, loaded as the viewer: `render`
/// draws the panel once with a list renderer which collects them.
async fn list_handles<S: WebState>(
    state: &S,
    viewer: &WebUser,
    render: impl FnOnce(&mut Resources, &mut PanelList<'_>) -> Result<String, PageError>,
) -> Result<PageHandles, PageError> {
    let mut phids = Vec::new();
    render(
        &mut Resources::new(0),
        &mut |_: &mut Resources, values: &[String]| {
            phids.extend(values.iter().cloned());
            Ok(String::new())
        },
    )?;
    if phids.iter().any(|phid| !phid.starts_with("PHID-")) {
        return Err(PageError::Fallback(
            "handle lists of values which aren't PHIDs",
        ));
    }
    let phids: Vec<Phid> = phids.iter().map(|phid| Phid::new(phid.as_str())).collect();
    super::page_handles(state, viewer, &phids).await
}

/// `PHUIHandleListView` of `values` through the page's handles.
fn page_list(
    resources: &mut Resources,
    handles: &PageHandles,
    values: &[String],
    inline: bool,
) -> Result<String, PageError> {
    let phids: Vec<Phid> = values
        .iter()
        .map(|value| Phid::new(value.as_str()))
        .collect();
    handles.list(resources, &phids, inline)
}

/// `HeraldTranscriptController` in the Phabricator style: the rules, field
/// values and profile views, and the transcripts whose details were
/// garbage collected.
#[expect(
    clippy::too_many_lines,
    reason = "the controller's checks and page, in the order PHP renders them"
)]
async fn phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    id: &str,
    view: Option<&str>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    use crate::phui::page::{self, Chrome, SideNav};
    use crate::phui::views::Crumb;

    if let Some(reason) = page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("query parameters"));
    }
    viewer.require_application(state, APPLICATION).await?;
    let id: i64 =
        (!id.is_empty() && !id.starts_with('0') && id.bytes().all(|b| b.is_ascii_digit()))
            .then(|| id.parse().ok())
            .flatten()
            .ok_or(PageError::Fallback("transcripts which don't exist"))?;
    let view: &'static str = match view {
        None => "rules",
        Some("fields") => "fields",
        Some("profile") => "profile",
        Some("xactions") => "xactions",
        Some(_) => return Err(PageError::Fallback("transcript views which don't exist")),
    };
    let transcript = herald::load_transcript(state.database(), id)
        .await
        .map_err(harbormaster::internal)?
        .ok_or(PageError::Fallback("transcripts which don't exist"))?;
    if transcript.row.object_phid.is_empty() {
        return Err(PageError::Fallback("a transcript without object"));
    }
    let scope = Scope::new(state, viewer);
    let object = Phid::new(transcript.row.object_phid.as_str());
    let object_handle = load_handles(state, &scope, std::slice::from_ref(&object)).await?;
    if harbormaster::handle(&object_handle, &object).uri.is_none() {
        // `willFilterPage()` rejects the transcript.
        return Err(view_rejection(state, transcript_controller()).await);
    }
    let has_transactions = transcript
        .object
        .as_ref()
        .and_then(|object| object.applied_transaction_phids.as_ref())
        .is_some_and(|phids| !phids.is_empty());
    let handles = match &transcript.object {
        None => None,
        Some(object) => {
            // Other adapters' transcripts only when no rule ran: their
            // fields and transactions aren't ported, but for projects' and
            // empty lists of transactions (a rule saved without effect).
            // The transactions of rules render whatever ran: the view
            // shows nothing else of the transcript.
            let no_rules = transcript.rules.is_empty()
                && transcript.conditions.is_empty()
                && transcript.applied.is_empty()
                && object.fields.is_empty();
            let generic = (view == "xactions" && object.content_type == RULES)
                || (no_rules
                    && (view != "xactions"
                        || object.content_type == PROJECTS
                        || !has_transactions));
            // Rules about rules render too: their fields ("Content type",
            // "Rule type") and actions are the rule pages' (`wip/herald-tail-5`).
            if object.content_type != REVISIONS && object.content_type != RULES && !generic {
                return Err(PageError::Fallback("a transcript of an adapter not ported"));
            }
            let application = super::search::adapter_application(&object.content_type)
                .ok_or(PageError::Fallback("a transcript of an adapter not ported"))?;
            let usable = viewer.can_see_applications(state, &[application]).await?;
            if usable.first() != Some(&true) {
                return Err(PageError::Fallback(
                    "a transcript of an adapter the viewer can't use",
                ));
            }
            Some(load_handles(state, &scope, &transcript_phids(&transcript)).await?)
        }
    };
    let page_handles = match (&handles, view) {
        (Some(handles), "rules") => Some(
            list_handles(state, viewer, |resources, list| {
                rules_panel(resources, &transcript, handles, list)
            })
            .await?,
        ),
        (Some(handles), "fields") => Some(
            list_handles(state, viewer, |resources, list| {
                fields_panel(resources, &transcript, handles, list)
            })
            .await?,
        ),
        _ => None,
    };
    // `getTranscriptTransactionPHIDs()`: the revision's transactions.
    let xaction_phids: Vec<Phid> = transcript
        .object
        .as_ref()
        .and_then(|object| object.applied_transaction_phids.as_ref())
        .map(|phids| phids.iter().map(|phid| Phid::new(phid.as_str())).collect())
        .unwrap_or_default();
    let titles = if handles.is_some() && view == "xactions" {
        let content_type = transcript
            .object
            .as_ref()
            .map(|object| object.content_type.as_str());
        Some(if content_type == Some(PROJECTS) {
            crate::revision_view::timeline::load_project_titles(
                state,
                viewer,
                &object,
                &xaction_phids,
            )
            .await?
        } else if content_type == Some(RULES) {
            super::rule_page::load_rule_titles(state, viewer, &object, &xaction_phids).await?
        } else {
            crate::revision_view::timeline::load_titles(state, viewer, &object, &xaction_phids)
                .await?
        })
    } else {
        None
    };
    let chrome = Chrome::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    // `require_celerity_resource('herald-test-css')`, before the content.
    resources.require("herald-test-css");
    let footer = match &handles {
        None => crate::phui::layout::info_view_icon(
            &mut resources,
            "notice",
            Some("Old Transcript"),
            Some("<p>Details of this transcript have been garbage collected.</p>"),
        ),
        Some(handles) => match (view, &page_handles) {
            ("rules", Some(page_handles)) => rules_panel(
                &mut resources,
                &transcript,
                handles,
                &mut |resources, values| page_list(resources, page_handles, values, true),
            )?,
            ("fields", Some(page_handles)) => fields_panel(
                &mut resources,
                &transcript,
                handles,
                &mut |resources, values| page_list(resources, page_handles, values, false),
            )?,
            _ => match &titles {
                Some((transactions, title_handles)) => xactions_panel(
                    &mut resources,
                    &chrome,
                    &xaction_phids,
                    transactions,
                    title_handles,
                )?,
                None => profile_table(&mut resources, &transcript, handles)?.unwrap_or_default(),
            },
        },
    };
    let title = format!("Herald Transcript {id}");
    let mut header = Header {
        icon: Some("fa-list-ul".to_owned()),
        ..Header::new(title.clone())
    };
    if transcript.row.dry_run {
        header.tags.push(Tag {
            name: "Dry Run".to_owned(),
            color: Some("violet".to_owned()),
            icon: Some("fa-exclamation-triangle".to_owned()),
            ..Tag::default()
        });
    }
    let header = header.render(&mut resources);
    let body = crate::phui::views::two_column_footer(&mut resources, &header, &footer);
    let page = page::Page {
        title,
        application: &super::search::HERALD,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: "Herald".to_owned(),
                href: Some("/herald/".to_owned()),
                icon: Some("fa-bullhorn".to_owned()),
            },
            Crumb {
                name: "Transcripts".to_owned(),
                href: Some("/herald/transcript/".to_owned()),
                icon: None,
            },
            Crumb {
                name: format!("Transcript {id}"),
                href: None,
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: Some(SideNav {
            items: side_nav(id, view, has_transactions),
            profile_menu: false,
        }),
        // `setNavigation()`: the navigation is the application menu.
        application_menu: side_nav(id, view, has_transactions),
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

/// The controller of a transcript's page.
fn transcript_controller() -> crate::error_pages::Controller {
    crate::error_pages::Controller::new(&super::search::HERALD_DIALOG, "/herald/")
}

/// The policy exception of a transcript whose object the viewer can't
/// see: `HeraldTranscriptQuery::willFilterPage()` rejects it.
pub(crate) async fn view_rejection<S: WebState>(
    state: &S,
    controller: crate::error_pages::Controller,
) -> PageError {
    crate::error_pages::view_rejection(
        state,
        "Herald Transcript",
        "users",
        &["To view a transcript, you must be able to view the object the transcript is about."],
        controller,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_values_show_names_of_visible_objects() {
        let mut handles = HashMap::new();
        handles.insert(
            Phid::new("PHID-USER-b"),
            Handle {
                name: "zed".to_owned(),
                full_name: "zed".to_owned(),
                uri: Some("/p/zed/".to_owned()),
                closed: false,
            },
        );
        handles.insert(
            Phid::new("PHID-PROJ-x"),
            Handle {
                name: "Restricted Project".to_owned(),
                full_name: "Restricted Project".to_owned(),
                uri: None,
                closed: false,
            },
        );
        let value = Php::list([Php::str("PHID-USER-b"), Php::str("PHID-PROJ-x")]);
        assert_eq!(
            test_value_html("cc", &value, &handles),
            "<span class=\"condition-test-value\">PHID-PROJ-x, zed</span>"
        );
        assert_eq!(
            test_value_html("differential.revision.title", &Php::str("a<b"), &handles),
            "<span class=\"condition-test-value\">a&lt;b</span>"
        );
    }
}
