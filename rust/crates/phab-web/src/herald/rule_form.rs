//! The rule editor of `/herald/edit/[{id}/]` (`HeraldRuleController`) in
//! the Phabricator style: PHP's page byte for byte, CSRF tokens and the
//! brand aside. The form is empty but for the name; PHP's
//! `herald-rule-editor` script draws the conditions and actions from its
//! configuration (`setupEditorBehavior()`):
//!
//! - `info`, what the adapter offers a rule of its type (fields,
//!   conditions, actions and their value controls), which depends on
//!   neither the viewer nor the rule: it comes from
//!   `catalog/herald.json`, which `rust/scripts/generate-catalogs.php
//!   herald` writes from PHP's adapters;
//! - the rule's conditions and actions, their tokenizer values as
//!   `getWireTokens()` gives them (users, projects and repositories from
//!   their handles, revision statuses from their datasource);
//! - the rules it may depend on, and the tokenizer template.
//!
//! Left to PHP (`421`): adapters, fields and actions the catalog doesn't
//! have (PHP names them `<Unknown Field "...">`), value controls and
//! tokens Rust can't render, and what the editor's post leaves to PHP.

use std::sync::OnceLock;

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_herald::editor::{ActionValue, ConditionValue};
use phab_app_herald::web::{self as herald, RuleFilter, RuleRow};
use phab_core::Phid;
use serde_json::{Map, Value, json};

use super::rule::visible_rules;
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::Scope;
use crate::phui::form::{Control, Token};
use crate::phui::views::{Button, Crumb, Icon, ObjectBox, two_column_without_header};
use crate::phui::{A, Attrs, Resources, javelin_tag, phutil_tag};
use crate::state::WebState;
use crate::viewer::WebUser;

/// What `setupEditorBehavior()` gives the script for a new rule of each
/// adapter and rule type.
pub(super) fn catalog() -> Option<&'static Value> {
    static CATALOG: OnceLock<Option<Value>> = OnceLock::new();
    CATALOG
        .get_or_init(|| serde_json::from_str(include_str!("../../catalog/herald.json")).ok())
        .as_ref()
}

/// The rule the form shows: as stored, or as posted when saving it
/// failed (`saveRule()` mutates the rule so).
pub(crate) struct Shown<'a> {
    pub(crate) id: Option<i64>,
    pub(crate) author: &'a Phid,
    /// The name: `None` for a new rule's, which PHP leaves null.
    pub(crate) name: Option<&'a str>,
    pub(crate) content_type: &'a str,
    pub(crate) rule_type: &'a str,
    pub(crate) match_all: bool,
    pub(crate) repetition_policy: &'a str,
    pub(crate) conditions: &'a [ConditionValue],
    pub(crate) actions: &'a [ActionValue],
    /// The form's errors (`setFormErrors()`).
    pub(crate) errors: &'a [String],
    /// The name's error: `None` for `true` ("Required", the required
    /// style), else its text.
    pub(crate) name_error: Option<&'a str>,
    /// The object of an object rule.
    pub(crate) trigger: Option<&'a Phid>,
}

/// `DifferentialRevisionStatus` icons, by key.
fn status_icon(key: &str) -> Option<&'static str> {
    Some(match key {
        "needs-review" => "fa-code",
        "needs-revision" => "fa-refresh",
        "changes-planned" => "fa-headphones",
        "accepted" => "fa-check",
        "published" => "fa-check-square-o",
        "abandoned" => "fa-plane",
        "draft" => "fa-spinner",
        _ => return None,
    })
}

/// `getWireFormat()` of the `PhabricatorTypeaheadResult` which
/// `getWireTokens()` makes of a rendered token: its PHID, display name,
/// icon, color and type, trailing nulls dropped.
fn wire_token(key: &str, name: &str, icon: Option<&str>, color: Option<&str>, kind: &str) -> Value {
    let text = |value: Option<&str>| value.map_or(Value::Null, |text| json!(text));
    let mut data = vec![
        Value::Null,
        Value::Null,
        json!(key),
        Value::Null,
        json!(name),
        Value::Null,
        Value::Null,
        Value::Null,
        text(icon),
        Value::Null,
        Value::Null,
        text(color),
        if kind.is_empty() {
            Value::Null
        } else {
            json!(kind)
        },
    ];
    while data.last() == Some(&Value::Null) {
        data.pop();
    }
    Value::Array(data)
}

/// `getWireTokens()`: the tokens keyed by value, an empty list for none.
async fn wire_tokens<S: WebState>(
    state: &S,
    viewer: &WebUser,
    datasource: &str,
    values: &[String],
) -> Result<Value, PageError> {
    if values.is_empty() {
        return Ok(json!([]));
    }
    let mut map = Map::new();
    if datasource == "DifferentialRevisionStatusDatasource" {
        // `renderTokensFromResults()`: unknown statuses have no token.
        for value in values {
            let (Some(name), Some(icon)) = (super::status_name(value), status_icon(value)) else {
                return Err(PageError::Fallback("unknown revision statuses"));
            };
            map.insert(value.clone(), wire_token(value, name, Some(icon), None, ""));
        }
        return Ok(Value::Object(map));
    }
    // `HeraldAdapterDatasource`, `HeraldRuleTypeDatasource`: results of
    // the adapters' content types and the rule types, named; values
    // without a result have no token (`renderTokensFromResults()`).
    let named: Option<fn(&str) -> Option<&'static str>> = match datasource {
        "HeraldAdapterDatasource" => Some(super::adapter_name),
        "HeraldRuleTypeDatasource" => Some(super::rule_type_name),
        _ => None,
    };
    if let Some(named) = named {
        for value in values {
            if let Some(name) = named(value) {
                map.insert(value.clone(), wire_token(value, name, None, None, ""));
            }
        }
        if map.is_empty() {
            return Ok(json!([]));
        }
        return Ok(Value::Object(map));
    }
    if values.iter().any(|value| !value.starts_with("PHID-")) {
        return Err(PageError::Fallback("tokens which aren't PHIDs"));
    }
    let hook_or_plan = |value: &String| matches!(value.get(5..9), Some("HWBH" | "HMCP"));
    if values.iter().any(hook_or_plan) {
        if !values.iter().all(hook_or_plan) {
            return Err(PageError::Fallback("tokens of several kinds of objects"));
        }
        return hook_and_plan_tokens(state, viewer, values).await;
    }
    let tokens: Vec<Token> = crate::revision_edit_page::tokens(state, viewer, values).await?;
    for token in tokens {
        let wire = wire_token(
            &token.key,
            &token.value,
            token.icon.as_deref(),
            token.color.as_deref(),
            token.kind,
        );
        map.insert(token.key, wire);
    }
    Ok(Value::Object(map))
}

/// `getWireTokens()` of webhooks (`HeraldWebhookDatasource`) and build
/// plans (`HarbormasterBuildPlanDatasource`), from their handles: "Webhook
/// N name" (disabled ones without a color, of the disabled type), "Plan N
/// name" (disabled plans aren't closed handles), or the handle of an
/// object which doesn't exist; objects the viewer can't see go to PHP.
async fn hook_and_plan_tokens<S: WebState>(
    state: &S,
    viewer: &WebUser,
    values: &[String],
) -> Result<Value, PageError> {
    let phids: Vec<Phid> = values
        .iter()
        .map(|value| Phid::new(value.as_str()))
        .collect();
    let scope = Scope::new(state, viewer);
    let handles = super::load_handles(state, &scope, &phids).await?;
    let mut map = Map::new();
    for (value, phid) in values.iter().zip(&phids) {
        let handle = handles
            .get(phid)
            .ok_or(PageError::Fallback("tokens of objects Rust can't describe"))?;
        if handle.uri.is_none() && handle.name.starts_with("Restricted ") {
            return Err(PageError::Fallback(
                "tokens of objects the viewer can't see",
            ));
        }
        let is_hook = value.get(5..9) == Some("HWBH");
        let icon = if is_hook { "fa-bullhorn" } else { "fa-cubes" };
        let wire = if is_hook && handle.uri.is_some() && handle.closed {
            wire_token(value, &handle.full_name, Some(icon), None, "disabled")
        } else {
            wire_token(value, &handle.full_name, Some(icon), Some("blue"), "object")
        };
        map.insert(value.clone(), wire);
    }
    Ok(Value::Object(map))
}

/// The values of a stored condition value or action target, as
/// `(array)` makes a list of them.
fn value_list(value: &Value) -> Result<Vec<String>, PageError> {
    let items: Vec<&Value> = match value {
        Value::Null => Vec::new(),
        Value::Array(items) => items.iter().collect(),
        Value::Object(map) => map.values().collect(),
        Value::String(_) => vec![value],
        _ => return Err(PageError::Fallback("unusual Herald values")),
    };
    items
        .into_iter()
        .map(|item| match item {
            Value::String(text) => Ok(text.clone()),
            _ => Err(PageError::Fallback("unusual Herald values")),
        })
        .collect()
}

/// `getEditorValueForCondition()`: what the value control of the
/// condition's field and test renders (`renderEditorValue()`).
async fn condition_value<S: WebState>(
    state: &S,
    viewer: &WebUser,
    info: &Value,
    condition: &ConditionValue,
) -> Result<Value, PageError> {
    let key = info
        .pointer(&format!(
            "/values/{}/{}",
            pointer_escape(&condition.field),
            pointer_escape(&condition.condition)
        ))
        .and_then(Value::as_str)
        .ok_or(PageError::Fallback("a test the Herald field doesn't offer"))?;
    let spec = info
        .get("valueMap")
        .and_then(|map| map.get(key))
        .ok_or(PageError::Fallback("a Herald value Rust doesn't know"))?;
    match spec.get("control").and_then(Value::as_str) {
        Some("herald.control.none") => Ok(Value::Null),
        Some("herald.control.text" | "herald.control.select" | "herald.control.remarkup") => {
            Ok(condition.value.clone())
        }
        Some("herald.control.tokenizer") => {
            let datasource = spec
                .pointer("/template/tokenizer/datasourceURI")
                .and_then(Value::as_str)
                .and_then(|uri| uri.strip_prefix("/typeahead/class/"))
                .map(|class| class.trim_end_matches('/'))
                .ok_or(PageError::Fallback("tokenizers without a datasource"))?;
            let values = value_list(&condition.value)?;
            wire_tokens(state, viewer, datasource, &values).await
        }
        _ => Err(PageError::Fallback(
            "a Herald value control Rust doesn't know",
        )),
    }
}

/// A JSON pointer's segment.
fn pointer_escape(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

/// `loadRulesThisRuleMayDependUpon()`: the global rules of the adapter and,
/// for a personal rule, its author's other personal rules, for an object
/// rule the other object rules of its object, the rule itself aside, sorted as `getEditorSortVector()` sorts them and named
/// as `getEditorDisplayName()` names them.
async fn dependable_rules<S: WebState>(
    state: &S,
    viewer: &WebUser,
    shown: &Shown<'_>,
) -> Result<Value, PageError> {
    // The queries' order: newest first.
    let all = herald::load_rules(state.database(), &RuleFilter::default()).await?;
    let of_type = |rule: &RuleRow, kind: &str| {
        rule.content_type == shown.content_type && rule.rule_type == kind
    };
    let mut rules: Vec<RuleRow> = Vec::new();
    for rule in &all {
        if of_type(rule, "global") {
            rules.push(rule.clone());
        }
    }
    if shown.rule_type == "object" {
        for rule in &all {
            if of_type(rule, "object") && rule.trigger_object_phid.as_ref() == shown.trigger {
                rules.push(rule.clone());
            }
        }
    }
    if shown.rule_type == "personal" {
        for rule in &all {
            if of_type(rule, "personal") && rule.author_phid == *shown.author {
                rules.push(rule.clone());
            }
        }
    }
    let scope = Scope::new(state, viewer);
    let mut rules = visible_rules(state, &scope, rules).await?;
    rules.retain(|rule| Some(rule.id) != shown.id);
    // `msortv()`: stable, on the disabled flag then the name's bytes.
    rules.sort_by(|a, b| {
        (a.is_disabled, a.name.as_bytes()).cmp(&(b.is_disabled, b.name.as_bytes()))
    });
    if rules.is_empty() {
        return Ok(json!([]));
    }
    Ok(Value::Object(
        rules
            .iter()
            .map(|rule| {
                let mut name = format!("H{} {}", rule.id, rule.name);
                if rule.is_disabled {
                    name.push_str(" (Disabled)");
                }
                (rule.phid.as_str().to_owned(), json!(name))
            })
            .collect(),
    ))
}

/// `AphrontTokenizerTemplateView::render()` without a name, ID or value.
pub(crate) fn tokenizer_template(resources: &mut Resources) -> String {
    resources.require("aphront-tokenizer-control-css");
    let input = javelin_tag(
        resources,
        "input",
        Attrs::new()
            .with("mustcapture", true)
            .with("name", A::Null)
            .with("class", "jx-tokenizer-input")
            .with("sigil", "tokenizer-input")
            .with("style", "width: 0px;")
            .with("disabled", "disabled")
            .with("type", "text"),
        None,
    );
    let clear = phutil_tag("div", &Attrs::new().with("style", "clear: both;"), Some(""));
    let container = javelin_tag(
        resources,
        "div",
        Attrs::new()
            .with("id", A::Null)
            .with("class", "jx-tokenizer-container")
            .with("sigil", "tokenizer-container"),
        Some(&format!("{input}{clear}")),
    );
    let mut button = Button {
        icon: Some(Icon::new("fa-search")),
        color: Some("grey"),
        ..Button::default()
    };
    button.tag = "a";
    button
        .view
        .classes
        .push("tokenizer-browse-button".to_owned());
    button.view.sigils.push("tokenizer-browse".to_owned());
    let browse = button.render(resources);
    javelin_tag(
        resources,
        "div",
        Attrs::new()
            .with("class", "jx-tokenizer-frame")
            .with("sigil", "tokenizer-frame"),
        Some(&format!("{container}{browse}")),
    )
}

/// `AphrontFormSelectControl::renderSelectTag()` of a map: the first
/// option equal to `selected` is selected.
pub(crate) fn select_tag(name: &str, selected: &str, options: &[(String, String)]) -> String {
    let mut done = false;
    let options: String = options
        .iter()
        .map(|(value, label)| {
            let is_selected = !done && value == selected;
            done |= is_selected;
            phutil_tag(
                "option",
                &Attrs::new()
                    .with("selected", is_selected.then_some("selected"))
                    .with("value", value.as_str()),
                Some(&escape(label)),
            )
        })
        .collect();
    phutil_tag("select", &Attrs::new().with("name", name), Some(&options))
}

/// `PHUIFormInsetView` with a title, a right button and a description,
/// over an empty table the script fills.
pub(crate) fn inset(
    resources: &mut Resources,
    title: &str,
    (sigil, text): (&str, &str),
    description: &str,
    table: (&str, &str),
) -> String {
    let button = javelin_tag(
        resources,
        "a",
        Attrs::new()
            .with("href", "#")
            .with("class", "button button-green")
            .with("sigil", sigil)
            .with("mustcapture", true),
        Some(&escape(text)),
    );
    let right = crate::phui::div(
        "grouped",
        &phutil_tag(
            "div",
            &Attrs::new().with("style", "float: right;"),
            Some(&button),
        ),
    );
    let table = javelin_tag(
        resources,
        "table",
        Attrs::new().with("sigil", table.0).with("class", table.1),
        Some(""),
    );
    format!(
        "<div class=\"phui-form-inset\"><h1>{}</h1>{right}<p>{description}</p>{table}</div>",
        escape(title)
    )
}

/// The page of the editor.
#[expect(
    clippy::too_many_lines,
    reason = "the controller's page, in the order PHP renders it"
)]
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    shown: &Shown<'_>,
) -> Result<Response, PageError> {
    use crate::phui::page::{self, Chrome};

    let adapter = catalog()
        .and_then(|catalog| catalog.get(shown.content_type))
        .ok_or(PageError::Fallback(
            "an adapter the Herald catalog doesn't have",
        ))?;
    let editor = adapter
        .pointer(&format!("/rule_types/{}", pointer_escape(shown.rule_type)))
        .ok_or(PageError::Fallback(
            "a rule type the Herald catalog doesn't have",
        ))?;
    let info = &editor["info"];
    let default = &editor["default"];
    let content_type_name = adapter["name"].as_str().unwrap_or_default();
    let rule_type_name = super::rule_type_name(shown.rule_type)
        .ok_or(PageError::Fallback("unknown Herald rule types"))?;
    let repetition: Vec<(String, String)> = adapter["repetition"]
        .as_object()
        .map(|map| {
            map.iter()
                .map(|(key, label)| (key.clone(), label.as_str().unwrap_or_default().to_owned()))
                .collect()
        })
        .unwrap_or_default();
    // Fields and actions PHP would name `<Unknown ...>`.
    for condition in shown.conditions {
        if info
            .pointer(&format!(
                "/conditionMap/{}",
                pointer_escape(&condition.field)
            ))
            .is_none()
        {
            return Err(PageError::Fallback(
                "a field the Herald adapter doesn't have",
            ));
        }
    }
    for action in shown.actions {
        if info
            .pointer(&format!("/targets/{}", pointer_escape(&action.action)))
            .is_none()
        {
            return Err(PageError::Fallback(
                "an action the Herald adapter doesn't have",
            ));
        }
    }

    // The serialized conditions and actions, or the default row.
    let mut conditions = Map::new();
    for (index, condition) in shown.conditions.iter().enumerate() {
        let value = condition_value(state, viewer, info, condition).await?;
        conditions.insert(
            index.to_string(),
            json!([condition.field, condition.condition, value]),
        );
    }
    if conditions.is_empty() {
        conditions.insert(
            "0".to_owned(),
            json!([default["field"], default["condition"], null]),
        );
    }
    let mut actions = Map::new();
    for (index, action) in shown.actions.iter().enumerate() {
        // `getEditorValue()`: the tokens of PHID lists, else the target.
        let is_list = super::rule_edit::is_phid_list_action(&action.action)
            .ok_or(PageError::Fallback("a Herald action not ported"))?;
        let value = if is_list {
            let values = value_list(&action.target)?;
            wire_tokens(state, viewer, "", &values).await?
        } else {
            action.target.clone()
        };
        actions.insert(index.to_string(), json!([action.action, value]));
    }
    if actions.is_empty() {
        actions.insert("0".to_owned(), json!([default["action"], null]));
    }
    let rules = dependable_rules(state, viewer, shown).await?;
    // `loadHandlesForRule()`: the object of an object rule, which the
    // rule query showed the viewer.
    let trigger = match (shown.rule_type, shown.trigger) {
        ("object", Some(trigger)) => Some((
            trigger.clone(),
            crate::page_handles::PageHandles::load(state, viewer, std::slice::from_ref(trigger))
                .await?,
        )),
        ("object", None) => return Err(PageError::Fallback("object rules without an object")),
        _ => None,
    };
    if let Some((phid, handles)) = &trigger {
        handles.link(&mut Resources::new(0), phid, false)?;
    }

    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    resources.require("herald-css");
    let markup = tokenizer_template(&mut resources);
    resources.init_behavior_with(
        "herald-rule-editor",
        json!({
            "root": "herald-rule-edit-form",
            "default": default,
            "conditions": conditions,
            "actions": actions,
            "template": {"markup": markup, "rules": rules},
            "info": info,
        }),
    );

    let title = match shown.id {
        Some(_) => format!("Edit Herald Rule: {}", shown.name.unwrap_or_default()),
        None => format!("Create Herald Rule: {content_type_name}"),
    };
    let cancel_uri = shown
        .id
        .map_or_else(|| "/herald/".to_owned(), |id| format!("/H{id}"));
    let must_match = select_tag(
        "must_match",
        if shown.match_all { "all" } else { "any" },
        &[
            ("all".to_owned(), "all of".to_owned()),
            ("any".to_owned(), "any of".to_owned()),
        ],
    );
    let repetition_html = if repetition.len() < 2 {
        repetition
            .first()
            .map(|(_, label)| escape(label))
            .unwrap_or_default()
    } else {
        select_tag("repetition_policy", shown.repetition_policy, &repetition)
    };
    let hidden: String = [
        ("content_type", shown.content_type),
        ("rule_type", shown.rule_type),
        ("save", "1"),
    ]
    .iter()
    .map(|(name, value)| {
        phutil_tag(
            "input",
            &Attrs::new()
                .with("type", "hidden")
                .with("name", *name)
                .with("value", *value),
            None,
        )
    })
    .collect();
    let csrf_token = viewer.csrf_token.clone();
    let user_name = viewer.user.user_name.clone();
    let name = shown.name.map(str::to_owned);
    let name_error = shown.name_error.map(str::to_owned);
    let errors = shown.errors.to_vec();
    let markup_html = format!(
        "This <strong>{}</strong> rule triggers for <strong>{}</strong>.",
        escape(rule_type_name),
        escape(content_type_name)
    );
    let mut content_box = ObjectBox::new();
    content_box.header_text = Some(title.clone());
    content_box.background = Some("phui-box-white-config".to_owned());
    content_box.children = Box::new(move |resources: &mut Resources| {
        let mut html = String::new();
        if !errors.is_empty() {
            html.push_str(&error_view(resources, &errors));
        }
        // `AphrontFormTextControl` of the name, with its error.
        let id = resources.unique_id();
        let error = match &name_error {
            None => "<span class=\"aphront-form-error aphront-form-required\">Required</span>"
                .to_owned(),
            Some(text) => format!("<span class=\"aphront-form-error\">{}</span>", escape(text)),
        };
        let input = phutil_tag(
            "input",
            &Attrs::new()
                .with("type", "text")
                .with("name", "name")
                .with("value", name.clone())
                .with("id", id.as_str()),
            None,
        );
        let name_control = format!(
            "<div class=\"aphront-form-control grouped aphront-form-control-text\"><label \
             class=\"aphront-form-label\" for=\"{id}\">Rule Name{error}</label>{error}<div \
             class=\"aphront-form-input\">{input}</div></div>"
        );
        let rule_input = javelin_tag(
            resources,
            "input",
            Attrs::new()
                .with("type", "hidden")
                .with("name", "rule")
                .with("sigil", "rule"),
            None,
        );
        let conditions = inset(
            resources,
            "Conditions",
            ("create-condition", "New Condition"),
            &format!("When {must_match} these conditions are met:"),
            ("rule-conditions", "herald-condition-table"),
        );
        let actions = inset(
            resources,
            "Action",
            ("create-action", "New Action"),
            &format!("Take these actions {repetition_html}"),
            ("rule-actions", "herald-action-table"),
        );
        let mut controls = vec![
            Control::Html(format!("{hidden}{rule_input}{name_control}")),
            Control::Markup {
                label: String::new(),
                html: markup_html,
            },
        ];
        // `AphrontFormStaticControl` of an object rule's object.
        // (Its handle was checked before: `link()` can't fail here.)
        if let Some((phid, handles)) = &trigger {
            let link = handles.link(resources, phid, false).unwrap_or_default();
            controls.push(Control::Static {
                label: String::new(),
                html: format!("This rule triggers for {link}."),
            });
        }
        controls.extend([
            Control::Html(format!("{conditions}{actions}")),
            Control::SubmitCancel {
                value: "Save Rule".to_owned(),
                cancel_uri,
            },
        ]);
        resources.require("phui-form-view-css");
        let layout = crate::phui::form::layout_view(resources, &user_name, &controls);
        html.push_str(&page::form(
            resources,
            &csrf_token,
            Attrs::new()
                .with("class", "")
                .with("action", A::Null)
                .with("method", "POST")
                .with("enctype", A::Null)
                .with("sigil", A::Null)
                .with("meta", A::Null)
                .with("id", "herald-rule-edit-form"),
            &layout,
        ));
        html
    });
    let footer = content_box.render(&mut resources);
    let body = two_column_without_header(&mut resources, &footer);
    let page = page::Page {
        title: title.clone(),
        application: &super::search::HERALD,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: "Herald".to_owned(),
                href: Some("/herald/".to_owned()),
                icon: Some(super::search::HERALD.icon.to_owned()),
            },
            Crumb {
                name: title,
                href: None,
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: None,
        // `HeraldController` builds Herald's menu.
        application_menu: super::search::ENGINE.navigation(None),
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

fn error_view(resources: &mut Resources, errors: &[String]) -> String {
    crate::phui::layout::info_errors(resources, errors)
}
