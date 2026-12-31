//! `/herald/edit/[{id}/]` (`HeraldRuleController`): the rule editor, for
//! global and personal revision rules (`differential`) whose fields and
//! actions the Rust Herald engine implements, and in the Phabricator style
//! (`wip/herald-tail-4`) for global and personal rules of every other
//! adapter (commits, diffs, projects, outbound mail, calendar events,
//! Herald rules), whose fields and actions the rule pages render: saving
//! them writes what PHP writes; their evaluation stays where it was (the
//! Rust editors and workers leave writes with enabled rules of those
//! adapters to PHP, or evaluate diff rules themselves).
//!
//! PHP's form is built by the `herald-rule-editor` script, which posts the
//! conditions and actions as JSON (`rule`: `{"conditions": [[field,
//! condition, value], ...], "actions": [[action, target], ...]}`, a
//! tokenizer's value being a map keyed by PHID). The Rust pages don't use
//! PHP's scripts: the Rust form is plain HTML posting the same fields
//! (`name`, `must_match`, `repetition_policy`, `rule`, `content_type`,
//! `rule_type`, `save`), with the JSON in a text area. The post is
//! `saveRule()`'s: the same validation errors, then the Rust rule editor
//! ([`phab_app_herald::editor`]).
//!
//! Left to PHP (`421`): object rules, other adapters in the modern style,
//! rules whose fields, conditions or actions aren't ported (revision rules
//! the engine would leave to PHP; spaces and project subtypes), rules of a newer Herald, bit conditions, regular
//! expressions Rust can't decide on, posts PHP answers with an exception
//! (rule data which doesn't decode, without conditions or actions, unknown
//! actions, targets which aren't lists), and what the editor leaves to PHP
//! (rules about Herald rules). Saves without effect are saved all the same.

use std::collections::HashMap;
use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_herald::editor::{ActionValue, Change, Components, ConditionValue, Target};
use phab_app_herald::web::{self as herald, RuleFilter};
use phab_core::Phid;
use serde_json::{Map, Value, json};

use super::create::{ADAPTERS, can_manage_global};
use super::edit::{Refusal, apply_validated};
use super::rule::{can_edit, hidden_rule_error, visible_rules};
use super::{APPLICATION, Kind, REVISIONS, field, load_handles, rule_form};
use crate::error::PageError;
use crate::harbormaster::{self, Handle, Scope};
use crate::login::request::LoginRequest;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::{UsersOnly, WebUser};
use crate::{project_edit, web_edit};

/// The fields of the revision adapter the Rust engine computes: all of
/// them but the spaces and custom fields Mozilla's install doesn't have.
const FIELDS: &[&str] = &[
    "differential.revision.title",
    "differential.revision.summary",
    "differential.revision.test-plan",
    "differential.revision.author",
    "differential.revision.author.projects",
    "differential.revision.reviewers",
    "differential.revision.repository",
    "differential.revision.repository.projects",
    "revision.status",
    "differential.revision.diff.affected",
    "differential.revision.diff.content",
    "differential.revision.diff.new",
    "differential.revision.diff.old",
    "cc",
    "projects",
    "herald.acting-user",
    "contentsource",
    "always",
    "new-object",
    // "Another Herald rule" (a select of the rules this one may depend
    // upon) and the fields of the applied transactions.
    "rule",
    "projects.added",
    "projects.removed",
    "comment.content",
];

/// The actions of the revision adapter the Rust engine applies, and
/// whether their targets are PHID lists (`STANDARD_PHID_LIST`, whose
/// `willSaveActionValue()` keeps the keys of the tokenizer's map).
const ACTIONS: &[(&str, bool)] = &[
    ("subscribers.add", true),
    ("subscribers.remove", true),
    ("subscribers.self.add", false),
    ("subscribers.self.remove", false),
    ("projects.add", true),
    ("projects.remove", true),
    ("email.other", true),
    ("email.self", false),
    ("email.must-encrypt", false),
    ("differential.reviewers.add", true),
    ("differential.reviewers.blocking", true),
    ("differential.reviewers.self.add", false),
    ("differential.reviewers.self.blocking", false),
    ("nothing", false),
    // Flags: personal rules' actions, which PHP saves on any rule
    // (`willSaveActionValue()` keeps the color as posted).
    ("flag", false),
    ("unflag", false),
    // Global rules' actions: webhooks and build plans are PHID lists,
    // Review Helper's request has no target.
    ("webhook", true),
    ("harbormaster.build", true),
    ("reviewhelper.request", false),
];

/// The conditions `willSaveCondition()` knows, but the bit tests.
const CONDITIONS: &[&str] = &[
    "contains",
    "!contains",
    "is",
    "!is",
    "isany",
    "!isany",
    "all",
    "any",
    "none",
    "me",
    "!me",
    "conditions",
    "!conditions",
    "exists",
    "!exists",
    "unconditionally",
    "never",
    "true",
    "false",
    "regexp",
    "!regexp",
    "regexp-pair",
];

/// The other adapters' actions (commits, outbound mail, diffs, calendar
/// events), saved as PHP saves them: their rules aren't evaluated by the
/// Rust engine, whose editors and workers leave the writes with enabled
/// rules of these adapters to PHP.
const OTHER_ACTIONS: &[(&str, bool)] = &[
    ("diffusion.auditors.add", true),
    ("diffusion.auditors.self.add", false),
    // `STANDARD_REMARKUP`, `STANDARD_TEXT`: the target as posted.
    ("comment", false),
    ("differential.block", false),
    ("routing.self.email", false),
    ("routing.self.notification", false),
];

/// What the editor saves of an adapter's rules: its fields, its actions
/// (and whether their targets are PHID lists) and its repetition
/// policies, the first being `head_key()`'s.
struct Support {
    fields: Vec<&'static str>,
    actions: Vec<(&'static str, bool)>,
    repetition: Vec<String>,
}

/// The revision adapter's: what the Rust engine evaluates. The others':
/// the fields and actions their catalog offers either rule type which the
/// rule pages render ([`super::field()`], [`super::action()`]), and their
/// repetition policies.
fn support(content_type: &str) -> Option<Support> {
    if content_type == REVISIONS {
        return Some(Support {
            fields: FIELDS.to_vec(),
            actions: ACTIONS.to_vec(),
            repetition: REPETITION
                .iter()
                .map(|(key, _)| (*key).to_owned())
                .collect(),
        });
    }
    let adapter = rule_form::catalog()?.get(content_type)?;
    let mut fields: Vec<&'static str> = Vec::new();
    let mut actions: Vec<(&'static str, bool)> = Vec::new();
    for editor in adapter["rule_types"].as_object()?.values() {
        let info = &editor["info"];
        for key in info["conditionMap"].as_object()?.keys() {
            let known = FIELDS
                .iter()
                .chain(&["rule"])
                .copied()
                .find(|field| field == key)
                .or_else(|| super::field_key(key));
            if let Some(known) = known
                && !fields.contains(&known)
            {
                fields.push(known);
            }
        }
        for key in info["targets"].as_object()?.keys() {
            if let Some(found) = ACTIONS
                .iter()
                .chain(OTHER_ACTIONS)
                .find(|(action, _)| action == key)
                && !actions.contains(found)
            {
                actions.push(*found);
            }
        }
    }
    // `getRepetitionOptionMap()`'s order.
    let offered = adapter["repetition"].as_object()?;
    let repetition = REPETITION
        .iter()
        .filter(|(key, _)| offered.contains_key(*key))
        .map(|(key, _)| (*key).to_owned())
        .collect();
    Some(Support {
        fields,
        actions,
        repetition,
    })
}

/// `getRepetitionOptionMap()` of the revision adapter.
const REPETITION: &[(&str, &str)] = &[
    ("every", "every time this rule matches:"),
    ("first", "only the first time this rule matches:"),
    ("change", "if this rule did not match the last time:"),
];

#[derive(Template)]
#[template(path = "herald_rule_edit.html")]
pub(crate) struct EditPage {
    shell: Shell,
    title: String,
    action: String,
    errors: Vec<String>,
    name_error: Option<&'static str>,
    name: String,
    content_type: String,
    rule_type: String,
    /// "This Global rule triggers for Differential Revisions."
    rule_type_name: &'static str,
    content_type_name: &'static str,
    match_all: bool,
    /// The options and whether each is selected.
    repetition: Vec<(&'static str, &'static str, bool)>,
    rule_json: String,
    fields: &'static [&'static str],
    actions: Vec<&'static str>,
    cancel: String,
}

/// The rule the form edits.
struct Edited {
    target: Target,
    id: Option<i64>,
    name: String,
    content_type: String,
    rule_type: String,
    match_all: bool,
    repetition_policy: String,
    rule_json: String,
    /// The author: the viewer's for a new rule.
    author: Phid,
    conditions: Vec<ConditionValue>,
    actions: Vec<ActionValue>,
    /// The object of an object rule.
    trigger: Option<Phid>,
}

/// Whether an action the Rust engine applies takes a PHID list
/// (`STANDARD_PHID_LIST`), or `None` for an action not ported.
pub(super) fn is_phid_list_action(key: &str) -> Option<bool> {
    ACTIONS
        .iter()
        .chain(OTHER_ACTIONS)
        .find(|(known, _)| *known == key)
        .map(|(_, list)| *list)
}

/// `getEditorValue()` of a stored value: tokenizers get a map of the
/// values to their names, which saving turns back into the list; `kind`
/// is the field's, whose value map names values which aren't PHIDs.
fn editor_value(value: &Value, tokens: Option<Kind>, handles: &HashMap<Phid, Handle>) -> Value {
    let Some(kind) = tokens else {
        return value.clone();
    };
    let mut map = Map::new();
    if let Some(entries) = entries(value) {
        for entry in entries {
            let key = phab_core::php::string_cast(entry).into_owned();
            let name = if key.starts_with("PHID-") {
                harbormaster::handle(handles, &Phid::new(key.as_str()))
                    .full_name
                    .clone()
            } else {
                kind.mapped_name(&key).unwrap_or(&key).to_owned()
            };
            map.insert(key, json!(name));
        }
    }
    Value::Object(map)
}

/// The kind of a field whose values are a tokenizer's.
fn token_field(key: &str, condition: &str) -> Option<Kind> {
    field(key)
        .map(|(_, kind)| kind)
        .filter(|kind| kind.is_tokens() && !matches!(condition, "exists" | "!exists"))
}

/// The existing rule, as its form shows it.
async fn existing<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
    phabricator: bool,
) -> Result<Edited, PageError> {
    let rule = herald::load_rules(
        state.database(),
        &RuleFilter {
            ids: Some(&[id]),
            ..RuleFilter::default()
        },
    )
    .await?
    .pop()
    .ok_or(PageError::NotFound)?;
    // The modern style's form has no object rules.
    if rule.is_object_rule() && !phabricator {
        return Err(PageError::Fallback("an object Herald rule"));
    }
    let scope = Scope::new(state, viewer);
    let object_rule = rule.is_object_rule();
    let rule = visible_rules(state, &scope, vec![rule])
        .await?
        .pop()
        .ok_or_else(|| hidden_rule_error(object_rule))?;
    if !can_edit(state, &scope, &rule).await? {
        return Err(super::rule::edit_rejection(state, viewer, &rule).await);
    }
    // The modern style's form draws revision rules only.
    let support = support(&rule.content_type)
        .filter(|_| phabricator || rule.content_type == REVISIONS)
        .ok_or(PageError::Fallback(
            "a Herald rule of an adapter not ported",
        ))?;
    if phab_app_herald::editor::config_version(state.database(), id)
        .await?
        .is_some_and(|version| version > phab_app_herald::editor::CONFIG_VERSION)
    {
        return Err(PageError::Fallback("Herald rules of a newer version"));
    }
    let (conditions, actions) = phab_app_herald::editor::load_components(state.database(), id)
        .await
        .map_err(|_| PageError::Fallback("rules whose conditions don't load"))?;
    let phids_in = |value: &Value| -> Vec<Phid> {
        entries(value)
            .unwrap_or_default()
            .into_iter()
            .filter_map(Value::as_str)
            .filter(|text| text.starts_with("PHID-"))
            .map(Phid::new)
            .collect()
    };
    let mut phids: Vec<Phid> = Vec::new();
    for condition in &conditions {
        if !support.fields.contains(&condition.field.as_str())
            || !CONDITIONS.contains(&condition.condition.as_str())
        {
            return Err(PageError::Fallback("a Herald condition not ported"));
        }
        if token_field(&condition.field, &condition.condition).is_some() {
            phids.extend(phids_in(&condition.value));
        }
    }
    for action in &actions {
        let Some((_, list)) = support
            .actions
            .iter()
            .find(|(key, _)| *key == action.action)
        else {
            return Err(PageError::Fallback("a Herald action not ported"));
        };
        if *list {
            phids.extend(phids_in(&action.target));
        }
    }
    let handles = load_handles(state, &scope, &phids).await?;
    let trigger = rule
        .trigger_object_phid
        .clone()
        .filter(|_| rule.is_object_rule());
    Ok(Edited {
        target: Target::Rule(id),
        id: Some(id),
        name: rule.name,
        content_type: rule.content_type,
        rule_type: rule.rule_type,
        match_all: rule.must_match_all,
        repetition_policy: rule.repetition_policy,
        rule_json: editor_json(&conditions, &actions, &handles),
        author: rule.author_phid,
        conditions,
        actions,
        trigger,
    })
}

/// The `rule` the form starts with, as `setupEditorBehavior()` gives the
/// script the conditions and actions.
fn editor_json(
    conditions: &[ConditionValue],
    actions: &[ActionValue],
    handles: &HashMap<Phid, Handle>,
) -> String {
    let conditions: Vec<Value> = conditions
        .iter()
        .map(|condition| {
            let tokens = token_field(&condition.field, &condition.condition);
            json!([
                condition.field,
                condition.condition,
                editor_value(&condition.value, tokens, handles)
            ])
        })
        .collect();
    let actions: Vec<Value> = actions
        .iter()
        .map(|action| {
            let tokens = is_phid_list_action(&action.action)
                .unwrap_or(false)
                .then_some(Kind::PhidList);
            json!([action.action, editor_value(&action.target, tokens, handles)])
        })
        .collect();
    serde_json::to_string_pretty(&json!({
        "conditions": conditions,
        "actions": actions,
    }))
    .unwrap_or_default()
}

/// A dialog explaining why the rule can't be created.
async fn refusal<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (uri, headers, phabricator): (&Uri, &HeaderMap, bool),
    title: &'static str,
    paragraph: String,
) -> Result<Response, PageError> {
    if phabricator {
        // `newDialog()` as a page, its form posting to the request's path.
        let dialog = crate::phui::views::Dialog {
            title: title.to_owned(),
            submit_uri: Some(uri.path().to_owned()),
            paragraphs: vec![crate::diff_html::escape(&paragraph)],
            cancel_uri: "/herald/new/".to_owned(),
            cancel_text: "Cancel".to_owned(),
            ..crate::phui::views::Dialog::default()
        };
        return super::forms::phabricator_dialog(state, viewer, headers, &dialog).await;
    }
    Ok(project_edit::dialog_page(
        state,
        viewer,
        uri,
        (title, vec![paragraph], None),
        Vec::new(),
        "/herald/new/".to_owned(),
    )
    .into_response())
}

/// `array_keys()` of a decoded JSON array or object: indexes, and keys
/// which are canonical integers, are integers.
fn array_keys(value: &Value) -> Option<Vec<Value>> {
    match value {
        Value::Array(items) => Some((0..items.len()).map(|index| json!(index)).collect()),
        Value::Object(map) => Some(
            map.keys()
                .map(|key| match key.parse::<i64>() {
                    Ok(number) if number.to_string() == *key => json!(number),
                    _ => json!(key),
                })
                .collect(),
        ),
        _ => None,
    }
}

/// The entries of a decoded JSON list or object, in order.
fn entries(value: &Value) -> Option<Vec<&Value>> {
    match value {
        Value::Array(items) => Some(items.iter().collect()),
        Value::Object(map) => Some(map.values().collect()),
        _ => None,
    }
}

/// `@preg_match($pattern, '')` fails: `Some(true)` when PHP fails,
/// `Some(false)` when it compiles, `None` when Rust can't tell.
fn regexp_fails(pattern: &str) -> Option<bool> {
    if phab_remarkup::preg::compile_php(pattern.as_bytes()).is_some() {
        return Some(false);
    }
    let first = pattern.chars().next();
    match first {
        None => Some(true),
        Some(first) if first.is_ascii_alphanumeric() || first == '\\' => Some(true),
        _ => None,
    }
}

/// `willSaveCondition()`: its error, if any.
fn condition_error(condition: &str, value: &Value) -> Result<Option<String>, PageError> {
    let undecided = || PageError::Fallback("regular expressions Rust can't validate");
    match condition {
        "regexp" | "!regexp" => {
            let Value::String(pattern) = value else {
                return Err(undecided());
            };
            Ok(regexp_fails(pattern).ok_or_else(undecided)?.then(|| {
                format!(
                    "The regular expression \"{pattern}\" is not valid. Regular expressions must \
                     have enclosing characters (e.g. \"@/path/to/file@\", not \"/path/to/file\") \
                     and be syntactically correct."
                )
            }))
        }
        "regexp-pair" => {
            let Value::String(text) = value else {
                return Err(undecided());
            };
            let Some(pair) = serde_json::from_str::<Value>(text)
                .ok()
                .filter(|json| json.is_array() || json.is_object())
            else {
                return Ok(Some(format!(
                    "The regular expression pair \"{text}\" is not valid JSON. Enter a valid JSON \
                     array with two elements."
                )));
            };
            let items = entries(&pair).unwrap_or_default();
            if items.len() != 2 {
                return Ok(Some(format!(
                    "The regular expression pair \"{text}\" must have exactly two elements."
                )));
            }
            let (Value::String(key), Value::String(val)) = (items[0], items[1]) else {
                return Err(undecided());
            };
            if regexp_fails(key).ok_or_else(undecided)? {
                return Ok(Some(format!(
                    "The first regexp in the regexp pair, \"{key}\", is not a valid regexp."
                )));
            }
            if regexp_fails(val).ok_or_else(undecided)? {
                return Ok(Some(format!(
                    "The second regexp in the regexp pair, \"{val}\", is not a valid regexp."
                )));
            }
            Ok(None)
        }
        "bit" | "!bit" => Err(PageError::Fallback("bit conditions")),
        known if CONDITIONS.contains(&known) => Ok(None),
        other => Ok(Some(format!("Unknown condition \"{other}\"!"))),
    }
}

/// The conditions and actions of a post, and its errors.
type PostedRule = (Vec<ConditionValue>, Vec<ActionValue>, Vec<String>);

/// `saveRule()`'s reading of the posted `rule`: the conditions and
/// actions, and the errors of `willSaveCondition()`.
fn posted_rule(json: Option<&str>, support: &Support) -> Result<PostedRule, PageError> {
    let exception = || PageError::Fallback("rule data PHP fails to decode");
    let data: Value = serde_json::from_str(json.ok_or_else(exception)?).map_err(|_| exception())?;
    let Value::Object(data) = data else {
        return Err(exception());
    };
    let truthy = |key: &str| data.get(key).is_some_and(phab_core::php::is_truthy);
    if !truthy("conditions") || !truthy("actions") {
        return Err(exception());
    }
    let mut errors = Vec::new();
    let mut conditions = Vec::new();
    for condition in entries(&data["conditions"]).ok_or_else(exception)? {
        if condition.is_null() {
            continue;
        }
        let Some([Value::String(key), Value::String(test), value, ..]) =
            condition.as_array().map(Vec::as_slice)
        else {
            return Err(PageError::Fallback("unusual Herald conditions"));
        };
        if !support.fields.contains(&key.as_str()) {
            return Err(PageError::Fallback("a Herald field not ported"));
        }
        let value = match array_keys(value) {
            Some(keys) => Value::Array(keys),
            None => value.clone(),
        };
        errors.extend(condition_error(test, &value)?);
        conditions.push(ConditionValue {
            field: key.clone(),
            condition: test.clone(),
            value,
        });
    }
    let mut actions = Vec::new();
    for action in entries(&data["actions"]).ok_or_else(exception)? {
        if action.is_null() {
            continue;
        }
        let Some(items) = action.as_array() else {
            return Err(PageError::Fallback("unusual Herald actions"));
        };
        let Some(Value::String(key)) = items.first() else {
            return Err(PageError::Fallback("unusual Herald actions"));
        };
        let Some((_, list)) = support.actions.iter().find(|(known, _)| known == key) else {
            return Err(PageError::Fallback("a Herald action not ported"));
        };
        let target = items.get(1).cloned().unwrap_or(Value::Null);
        let target = if *list {
            Value::Array(array_keys(&target).ok_or(PageError::Fallback(
                "Herald action targets which aren't lists",
            ))?)
        } else {
            target
        };
        actions.push(ActionValue {
            action: key.clone(),
            target,
        });
    }
    Ok((conditions, actions, errors))
}

/// `GET|POST /herald/edit/`: a new rule.
pub(crate) async fn create<S: WebState>(
    State(state): State<Arc<S>>,
    UsersOnly(viewer): UsersOnly,
    style: Style,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let is_get = method == Method::GET && body.is_empty();
    let result = handle(
        state.as_ref(),
        viewer,
        (None, style),
        (method, uri, headers, body),
    )
    .await;
    raised_before_token(result, is_get)
}

/// The exception of an object rule without an object: PHP raises it
/// before any token check (`isFormPost()`), so for a GET without a body
/// its page is drawn whatever the token. Other exceptions keep the check.
fn raised_before_token(
    result: Result<Response, PageError>,
    is_get: bool,
) -> Result<Response, PageError> {
    match result {
        Err(PageError::Unhandled(exception)) if is_get && exception.message == NO_VALID_OBJECT => {
            let mut response = PageError::Unhandled(exception).into_response();
            response
                .extensions_mut()
                .insert(crate::error_pages::RaisedOnPage);
            Ok(response)
        }
        other => other,
    }
}

/// PHP's exception for an object rule form without an object, which
/// `HeraldRuleController` raises before any token check.
const NO_VALID_OBJECT: &str = "No valid object provided for object rule!";

/// `GET|POST /herald/edit/{id}/`.
#[expect(clippy::too_many_arguments, reason = "the request's extractors")]
pub(crate) async fn edit<S: WebState>(
    State(state): State<Arc<S>>,
    UsersOnly(viewer): UsersOnly,
    style: Style,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    // `(?:(?P<id>[1-9]\d*)/)?`.
    let id: i64 = Some(id.as_str())
        .filter(|id| {
            id.starts_with(|first: char| ('1'..='9').contains(&first))
                && id.bytes().all(|byte| byte.is_ascii_digit())
        })
        .and_then(|id| id.parse().ok())
        .ok_or(PageError::NotFound)?;
    handle(
        state.as_ref(),
        viewer,
        (Some(id), style),
        (method, uri, headers, body),
    )
    .await
}

/// A new rule (`content_type` and `rule_type`), or the dialog PHP
/// explains a bad choice with. Rules of adapters other than revisions are
/// shown only in the Phabricator style (`phabricator`), whose form draws
/// any adapter of the catalog; their saves go to PHP ([`handle()`]).
async fn new_rule<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    (uri, phabricator): (&Uri, bool),
) -> Result<Result<Edited, Response>, PageError> {
    let shown = (uri, request.headers(), phabricator);
    let content_type = request.str("content_type").unwrap_or_default().to_owned();
    let rule_type = request.str("rule_type").unwrap_or_default().to_owned();
    if super::rule_type_name(&rule_type).is_none() {
        let paragraph =
            format!("The selected rule type (\"{rule_type}\") is not recognized by Herald.");
        return Ok(Err(refusal(
            state,
            viewer,
            shown,
            "Invalid Rule Type",
            paragraph,
        )
        .await?));
    }
    // `getEnabledAdapterMap($viewer)`: PHP fails on an adapter whose
    // application the viewer can't use.
    let Some(adapter) = ADAPTERS
        .iter()
        .find(|adapter| adapter.content_type == content_type)
    else {
        let paragraph =
            format!("The selected content type (\"{content_type}\") is not recognized by Herald.");
        return Ok(Err(refusal(
            state,
            viewer,
            shown,
            "Invalid Content Type",
            paragraph,
        )
        .await?));
    };
    if !crate::harbormaster::can_use(state, viewer, adapter.application).await? {
        return Err(PageError::Fallback(
            "Herald rules of an adapter the viewer can't use",
        ));
    }
    if !adapter.supports(&rule_type) {
        let paragraph = format!(
            "The selected rule type (\"{rule_type}\") is not supported by the selected \
             content type (\"{content_type}\")."
        );
        return Ok(Err(refusal(
            state,
            viewer,
            shown,
            "Rule/Content Mismatch",
            paragraph,
        )
        .await?));
    }
    if rule_type == "object" {
        // Without `targetPHID`, the object query finds nothing and PHP
        // raises its exception; the forms of objects are PHP's.
        if phabricator && !request.is_post() && !request.exists("targetPHID") {
            return Err(crate::error_pages::Unhandled::raised(
                "Exception",
                NO_VALID_OBJECT,
                crate::error_pages::Controller::new(&super::search::HERALD_DIALOG, "/herald/"),
            ));
        }
        return Err(PageError::Fallback("an object Herald rule"));
    }
    if content_type != REVISIONS && !phabricator {
        return Err(PageError::Fallback(
            "a Herald rule of an adapter not ported",
        ));
    }
    Ok(Ok(Edited {
        target: Target::New {
            content_type: content_type.clone(),
            rule_type: rule_type.clone(),
        },
        id: None,
        name: String::new(),
        content_type,
        rule_type,
        match_all: true,
        repetition_policy: "every".to_owned(),
        rule_json: "{\"conditions\": [], \"actions\": []}".to_owned(),
        author: viewer.user.phid.clone(),
        conditions: Vec::new(),
        actions: Vec::new(),
        trigger: None,
    }))
}

/// The rule as the Phabricator style's form shows it.
fn shown<'a>(edited: &'a Edited, errors: &'a [String]) -> rule_form::Shown<'a> {
    rule_form::Shown {
        id: edited.id,
        author: &edited.author,
        name: (edited.id.is_some() || !edited.name.is_empty()).then_some(edited.name.as_str()),
        content_type: &edited.content_type,
        rule_type: &edited.rule_type,
        match_all: edited.match_all,
        // A new rule has no policy yet (`getRepetitionPolicyStringConstant()`
        // of a null one): no option is selected.
        repetition_policy: if edited.id.is_some() {
            &edited.repetition_policy
        } else {
            ""
        },
        conditions: &edited.conditions,
        actions: &edited.actions,
        errors,
        name_error: None,
        trigger: edited.trigger.as_ref(),
    }
}

/// The Phabricator style draws the editor as a plain page: Quicksand,
/// Ajax, printable and aural requests go to PHP.
fn require_plain_page(request: &LoginRequest) -> Result<(), PageError> {
    let keys = [
        "__quicksand__",
        "__ajax__",
        "__wflow__",
        "__print__",
        "__aural__",
    ];
    if keys.iter().any(|key| request.exists(key)) {
        return Err(PageError::Fallback(
            "Quicksand, Ajax, printable and aural pages",
        ));
    }
    Ok(())
}

/// The modern style's editor saves rules of revisions only: the others go
/// to PHP.
fn require_revision_rule(edited: &Edited) -> Result<(), PageError> {
    if edited.content_type != REVISIONS {
        return Err(PageError::Fallback(
            "a Herald rule of an adapter not ported",
        ));
    }
    Ok(())
}

/// `requireApplicationCapability()` of "Can Manage Global Rules": PHP's
/// policy exception.
async fn global_rules_rejection<S: WebState>(state: &S, viewer: &WebUser) -> PageError {
    crate::error_pages::application_rejection(
        state,
        viewer,
        (APPLICATION, "Herald"),
        (herald::MANAGE_GLOBAL_RULES, phab_policy::POLICY_ADMIN),
        (
            "Can Manage Global Rules",
            "You do not have permission to manage global Herald rules.",
        ),
        crate::error_pages::Controller::new(&super::search::HERALD_DIALOG, "/herald/"),
    )
    .await
}

#[expect(
    clippy::too_many_lines,
    reason = "the controller's checks and saveRule()'s steps, in PHP's order"
)]
async fn handle<S: WebState>(
    state: &S,
    viewer: WebUser,
    (id, style): (Option<i64>, Style),
    (method, uri, headers, body): (Method, Uri, HeaderMap, Bytes),
) -> Result<Response, PageError> {
    viewer.require_application(state, APPLICATION).await?;
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    let phabricator = style == Style::Phabricator;
    if phabricator {
        require_plain_page(&request)?;
    }
    let edited = if let Some(id) = id {
        existing(state, &viewer, id, phabricator).await?
    } else {
        match new_rule(state, &viewer, &request, (&uri, phabricator)).await? {
            Ok(edited) => edited,
            Err(dialog) => return Ok(dialog),
        }
    };
    if edited.rule_type == "global" && !can_manage_global(state, &viewer).await? {
        if !phabricator {
            return Err(PageError::PolicyDenied);
        }
        return Err(global_rules_rejection(state, &viewer).await);
    }
    // The Rust editor writes global and personal rules: object rules'
    // posts are PHP's, their form Rust's.
    if edited.rule_type == "object" && request.is_post() {
        return Err(PageError::Fallback("writes of object Herald rules"));
    }
    let mut page = form_page(state, &viewer, &uri, &edited);
    if request.is_post() {
        web_edit::check_form_post(state, &viewer, &request)?;
    }
    if !request.is_post()
        || !request
            .str("save")
            .is_some_and(phab_core::php::is_truthy_str)
    {
        if phabricator {
            return rule_form::render(state, &viewer, request.headers(), &shown(&edited, &[]))
                .await;
        }
        return Ok(Page(page).into_response());
    }

    // The modern style saves revision rules only.
    if !phabricator {
        require_revision_rule(&edited)?;
    }
    let support = support(&edited.content_type).ok_or(PageError::Fallback(
        "a Herald rule of an adapter not ported",
    ))?;
    // saveRule(): a policy the adapter doesn't offer is its first.
    let name = request.str("name").unwrap_or_default().to_owned();
    let match_all = request.str("must_match") == Some("all");
    let repetition = request
        .str("repetition_policy")
        .filter(|policy| support.repetition.iter().any(|key| key == policy))
        .or(support.repetition.first().map(String::as_str))
        .unwrap_or("every")
        .to_owned();
    let mut errors = Vec::new();
    let mut name_error = None;
    if name.is_empty() {
        name_error = Some("Required");
        errors.push("Rule must have a name.".to_owned());
    }
    let rule_json = request.str("rule");
    let (conditions, actions, condition_errors) = posted_rule(rule_json, &support)?;
    errors.extend(condition_errors);
    // `saveRule()` mutates the rule shown again after errors.
    let mut posted = Edited {
        name: name.clone(),
        match_all,
        repetition_policy: repetition.clone(),
        conditions: conditions.clone(),
        actions: actions.clone(),
        ..edited
    };
    if errors.is_empty() {
        let change = Change::Save {
            name: name.clone(),
            components: Components {
                match_all,
                conditions,
                actions,
                repetition_policy: repetition.clone(),
            },
        };
        match apply_validated(state, &viewer, posted.target.clone(), change).await {
            Ok(outcome) => {
                return Ok(request.redirect(state.config(), &format!("/H{}", outcome.id)));
            }
            Err(Refusal::Page(error)) => return Err(error),
            Err(Refusal::Invalid(message)) => errors.push(message),
        }
    }
    // The form again, as posted.
    if phabricator {
        posted.rule_json = String::new();
        let mut shown = shown(&posted, &errors);
        shown.name = Some(&posted.name);
        shown.repetition_policy = &posted.repetition_policy;
        shown.name_error = name_error;
        return rule_form::render(state, &viewer, request.headers(), &shown).await;
    }
    page.errors = errors;
    page.name_error = name_error;
    page.name = name;
    page.match_all = match_all;
    for option in &mut page.repetition {
        option.2 = option.0 == repetition;
    }
    page.rule_json = rule_json.unwrap_or_default().to_owned();
    Ok(Page(page).into_response())
}

fn form_page<S: WebState>(state: &S, viewer: &WebUser, uri: &Uri, edited: &Edited) -> EditPage {
    let content_type_name = super::adapter_name(&edited.content_type).unwrap_or("");
    let title = match edited.id {
        Some(_) => format!("Edit Herald Rule: {}", edited.name),
        None => format!("Create Herald Rule: {content_type_name}"),
    };
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    let actions = ACTIONS
        .iter()
        .map(|(key, _)| *key)
        .filter(|key| {
            // `getActions($rule_type)`: the self actions only in personal
            // rules, tags only in global ones.
            let personal = edited.rule_type == "personal";
            if key.contains(".self") || key.ends_with("flag") {
                personal
            } else if key.starts_with("projects.")
                || matches!(
                    *key,
                    "webhook" | "harbormaster.build" | "reviewhelper.request"
                )
            {
                !personal
            } else {
                true
            }
        })
        .collect();
    EditPage {
        shell: Shell::for_user(state.config(), viewer, &title, current),
        title,
        action: current.to_owned(),
        errors: Vec::new(),
        name_error: None,
        name: edited.name.clone(),
        content_type: edited.content_type.clone(),
        rule_type: edited.rule_type.clone(),
        rule_type_name: super::rule_type_name(&edited.rule_type).unwrap_or(""),
        content_type_name,
        match_all: edited.match_all,
        repetition: REPETITION
            .iter()
            .map(|(key, label)| (*key, *label, *key == edited.repetition_policy))
            .collect(),
        rule_json: edited.rule_json.clone(),
        fields: FIELDS,
        actions,
        cancel: edited
            .id
            .map_or_else(|| "/herald/".to_owned(), |id| format!("/H{id}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_posted_rules_like_php() {
        let revisions = support(REVISIONS).unwrap();
        let (conditions, actions, errors) = posted_rule(
            Some(
                r#"{"conditions": [null, ["cc", "any", {"PHID-USER-a": "a", "7": "x"}],
                ["differential.revision.title", "regexp", "nope"]],
               "actions": {"3": ["subscribers.add", {"PHID-USER-b": "b"}], "4": ["nothing"]}}"#,
            ),
            &revisions,
        )
        .unwrap();
        assert_eq!(conditions[0].value, json!(["PHID-USER-a", 7]));
        assert_eq!(actions[0].target, json!(["PHID-USER-b"]));
        assert_eq!(actions[1].target, Value::Null);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].starts_with("The regular expression \"nope\" is not valid."));
        for invalid in [
            "x",
            "[]",
            r#"{"conditions": [], "actions": [["nothing"]]}"#,
            r#"{"conditions": [["space", "is", "x"]], "actions": [["nothing"]]}"#,
            r#"{"conditions": [["cc", "exists", null]], "actions": [["nope", 1]]}"#,
            r#"{"conditions": [["cc", "exists", null]], "actions": [["email.other", null]]}"#,
        ] {
            assert!(posted_rule(Some(invalid), &revisions).is_err(), "{invalid}");
        }
        assert_eq!(
            condition_error("regexp-pair", &json!("[\"@a@\"]")).unwrap(),
            Some(
                "The regular expression pair \"[\"@a@\"]\" must have exactly two elements."
                    .to_owned()
            )
        );
        assert_eq!(condition_error("regexp", &json!("@^a@")).unwrap(), None);
        assert_eq!(
            condition_error("wat", &json!(null)).unwrap(),
            Some("Unknown condition \"wat\"!".to_owned())
        );
    }
}

#[cfg(test)]
mod raised_tests {
    use super::*;

    fn raised(message: &'static str) -> Result<Response, PageError> {
        Err(crate::error_pages::Unhandled::raised(
            "Exception",
            message,
            crate::error_pages::Controller::new(&super::super::search::HERALD_DIALOG, "/herald/"),
        ))
    }

    #[test]
    fn only_the_missing_object_exception_skips_the_token_check() {
        let response = raised_before_token(raised(NO_VALID_OBJECT), true).unwrap();
        assert!(
            response
                .extensions()
                .get::<crate::error_pages::RaisedOnPage>()
                .is_some()
        );
        assert!(matches!(
            raised_before_token(raised(NO_VALID_OBJECT), false),
            Err(PageError::Unhandled(_))
        ));
        assert!(matches!(
            raised_before_token(raised("Another exception."), true),
            Err(PageError::Unhandled(_))
        ));
    }
}
