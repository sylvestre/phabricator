//! `/policy/edit/{object/<phid>|type/<type>|template/<type>}/[<phid>/]`
//! (`PhabricatorPolicyEditController`): the custom policy dialog of the
//! policy controls, and its post, which saves a new custom policy (a
//! `PHID-PLCY` row; policies are immutable, so editing one makes another)
//! and answers its PHID and name as an `AphrontAjaxResponse`.
//!
//! The dialog is a page of the modern style, whose form posts the rules as
//! PHP's rule editor does (a JSON list in `rules`, and `default`); to the
//! workflow requests of PHP's policy controls ("Custom Policy"), it is
//! PHP's dialog, from the default policy. The
//! post is answered as PHP answers it, for the Rust page and for the
//! workflow requests of PHP's policy controls alike: the answer is the same
//! JSON.
//!
//! Ported: policies for revisions, projects, Git commits and build plans
//! (an existing object the viewer sees, or the type), users (an existing
//! one, or the type), with the rules Mozilla uses
//! ([`create::rule_classes()`]), and repositories and dashboards (the
//! type). The
//! project selection (`select:project`) saves the project as the viewer's
//! favorite and answers its entry. Left to PHP (`421`, before writing):
//! other objects and types, the project selection's dialog, policies
//! to start from which aren't custom ones, unknown rule types (the lunar
//! phase), what PHP refuses (rules which aren't JSON, unknown rule
//! classes: exceptions; no rule with an effect: the dialog with its
//! error), the dialog of workflow requests which starts from a custom
//! policy (its values as tokens), posts with
//! an invalid CSRF token and read-only installs. An invalid action is
//! PHP's exception (`Invalid action '...'!`), which Rust draws in the
//! Phabricator style, nothing written.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Router, routing};
use phab_app_differential::storage;
use phab_app_policy::create;
use phab_core::{Phid, PhidType};
use serde_json::{Map, Value, json};

use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::{datasource, web_edit};

/// `PhabricatorPolicyApplication`.
const APPLICATION: &str = "PhabricatorPolicyApplication";

/// `AphrontFormPolicyControl::getSelectCustomKey()`.
const SELECT_CUSTOM: &str = "select:custom";

#[derive(Template)]
#[template(path = "policy_edit.html")]
pub(crate) struct PolicyEditPage {
    shell: Shell,
    title: String,
    action: String,
    /// The rules to start from, as the form posts them.
    rules_json: String,
    default_allow: bool,
    rules: Vec<(&'static str, &'static str, &'static str)>,
    cancel: String,
}

/// The object type the policy is for: an existing object the viewer sees
/// (`object/<phid>`) or a type (`type/<type>`, `template/<type>`).
async fn object_type<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (kind, target): (&str, &str),
) -> Result<&'static str, PageError> {
    let object_type = match kind {
        "object" => {
            let phid = Phid::new(target);
            if phid.phid_type() == PhidType::PROJECT {
                return project_type(state, viewer, &phid).await;
            }
            if phid.phid_type() == PhidType::COMMIT {
                return commit_type(state, viewer, &phid).await;
            }
            if phid.phid_type() == BUILD_PLAN {
                return build_plan_type(state, viewer, &phid).await;
            }
            if phid.phid_type() == PhidType::USER {
                // Users are public: the object query finds every user,
                // when the viewer can use People (PHP's 404 otherwise, as
                // for users which don't exist).
                let found = phab_auth::user::load_users_by_phid(
                    state.database(),
                    std::slice::from_ref(&phid),
                )
                .await?;
                if found.is_empty()
                    || !crate::harbormaster::can_use(state, viewer, "PhabricatorPeopleApplication")
                        .await?
                {
                    return Err(PageError::NotFound);
                }
                "USER"
            } else {
                if phid.phid_type() != PhidType::REVISION {
                    return Err(PageError::Fallback("policies of other objects"));
                }
                let found = storage::load_revisions(state.database(), std::slice::from_ref(&phid))
                    .await?
                    .pop();
                // PHP answers 404 for objects which don't exist.
                let found = found.ok_or(PageError::NotFound)?;
                // `executeOne()`'s policy exception for a revision the viewer
                // can't see, raised by the revision query.
                crate::revision::visible_or_rejected(
                    state,
                    viewer,
                    found,
                    crate::system::policy::controller,
                )
                .await?;
                "DREV"
            }
        }
        "type" | "template" => target,
        _ => return Err(PageError::NotFound),
    };
    let Some((object_type, application)) = create::OBJECT_TYPES
        .iter()
        .find(|(known, _)| *known == object_type)
    else {
        return Err(PageError::Fallback("policies of other object types"));
    };
    // `getAllInstalledTypes()`: types of applications the viewer can't see
    // are unknown (404).
    if !viewer.can_see_applications(state, &[application]).await?[0] {
        return Err(PageError::NotFound);
    }
    Ok(object_type)
}

/// The PHID type of build plans.
const BUILD_PLAN: PhidType = PhidType::new(*b"HMCP");

/// The type of an existing commit (`object/PHID-CMIT-…`, the curtain's
/// policy controls): PHP's 404 when it doesn't exist; a commit the viewer
/// can't see (the object query's policy exception) or whose application
/// they can't use goes to PHP.
async fn commit_type<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &Phid,
) -> Result<&'static str, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} WHERE phid = ?",
        database.table("repository", "repository_commit")
    );
    let exists = phab_db::sqlx::query(&sql)
        .bind(phid.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some();
    if !exists {
        return Err(PageError::NotFound);
    }
    if !crate::harbormaster::can_use(state, viewer, "PhabricatorDiffusionApplication").await? {
        return Err(PageError::Fallback(
            "policies of objects of applications the viewer can't use",
        ));
    }
    let visible = phab_app_differential::commit::load_visible_by_phids(
        database,
        state.config(),
        &viewer.user.viewer(),
        std::slice::from_ref(phid),
        state.now(),
    )
    .await
    .map_err(crate::project_edit::internal)?;
    if visible.is_empty() {
        return Err(PageError::Fallback(
            "policies of objects the viewer can't see",
        ));
    }
    Ok("CMIT")
}

/// The type of an existing build plan (`object/PHID-HMCP-…`): PHP's 404
/// when it doesn't exist; a plan the viewer can't see or whose
/// application they can't use goes to PHP.
async fn build_plan_type<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &Phid,
) -> Result<&'static str, PageError> {
    use phab_app_harbormaster::web::Lookup;

    if !crate::harbormaster::can_use(state, viewer, "PhabricatorHarbormasterApplication").await? {
        return Err(PageError::Fallback(
            "policies of objects of applications the viewer can't use",
        ));
    }
    let scope = crate::harbormaster::Scope::new(state, viewer);
    match phab_app_harbormaster::web::plan_by_phid(&scope.request(), phid)
        .await
        .map_err(crate::harbormaster::method_error)?
    {
        Lookup::Missing => Err(PageError::NotFound),
        Lookup::Denied => Err(PageError::Fallback(
            "policies of objects the viewer can't see",
        )),
        Lookup::Visible(_) => Ok("HMCP"),
    }
}

/// The type of an existing project (`object/PHID-PROJ-…`, the edit forms'
/// policy controls): PHP's 404 when it doesn't exist; a project the viewer
/// can't see (the object query's policy exception) or whose application
/// they can't use goes to PHP.
async fn project_type<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &Phid,
) -> Result<&'static str, PageError> {
    let database = state.database();
    let projects =
        phab_app_project::storage::load_by_phid(database, std::slice::from_ref(phid)).await?;
    if projects.is_empty() {
        return Err(PageError::NotFound);
    }
    if !crate::harbormaster::can_use(state, viewer, "PhabricatorProjectApplication").await? {
        return Err(PageError::Fallback(
            "policies of objects of applications the viewer can't use",
        ));
    }
    let (visible, _) = phab_app_project::policy::visible_projects(
        database,
        state.config(),
        &viewer.user.viewer(),
        projects,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    if visible.is_empty() {
        return Err(PageError::Fallback(
            "policies of objects the viewer can't see",
        ));
    }
    Ok("PROJ")
}

/// The rules and default action the dialog starts from: those of the
/// custom policy `phid`, or one rule allowing users.
async fn starting_policy<S: WebState>(
    state: &S,
    phid: Option<&str>,
    rules: &[(&'static str, &'static str, &'static str)],
) -> Result<(Value, String), PageError> {
    match phid {
        Some(phid) if phid.starts_with("PHID-PLCY-") => {
            crate::system::policy::load_custom(state, phid)
                .await?
                .ok_or(PageError::Fallback("policies which don't exist"))
        }
        Some(_) => Err(PageError::Fallback("policies other than custom ones")),
        None => {
            let first = rules.first().map_or("", |(class, ..)| *class);
            Ok((
                json!([{"action": "allow", "rule": first, "value": null}]),
                "deny".to_owned(),
            ))
        }
    }
}

/// `PhabricatorPolicyCapability::getCapabilityName()` of the capabilities
/// the policy controls of the ported objects ask for.
fn capability_name(key: &str) -> Option<&'static str> {
    match key {
        "view" => Some("Can View"),
        "edit" => Some("Can Edit"),
        "join" => Some("Can Join"),
        _ => None,
    }
}

/// The posted rules, which PHP decodes and walks (`foreach`): a JSON list,
/// or the values of an object.
fn posted_rules(text: &str) -> Result<Vec<Value>, PageError> {
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Array(rules)) => Ok(rules),
        Ok(Value::Object(rules)) => Ok(rules.into_iter().map(|(_, rule)| rule).collect()),
        _ => Err(PageError::Fallback("rules PHP fails to read")),
    }
}

/// The dialog's title, for the `capability` parameter.
fn dialog_title(capability: Option<&str>) -> Result<String, PageError> {
    Ok(match capability.filter(|key| !key.is_empty()) {
        None => "Custom Policy".to_owned(),
        Some(key) => {
            let name =
                capability_name(key).ok_or(PageError::Fallback("capabilities not ported"))?;
            format!("Custom \"{name}\" Policy")
        }
    })
}

/// Whether PHP finds that none of the posted rules has an effect
/// (`ruleHasEffect()`, which only the tokenizer rules' empty values
/// lack), once it read them all: every rule is a tokenizer rule of the
/// object type whose value is an empty list, and its action is valid.
/// Rules PHP would throw on are left to the other checks.
fn has_no_effect(given: &[Value], rules: &[(&'static str, &'static str, &'static str)]) -> bool {
    given.iter().all(|rule| {
        let action = rule.get("action").and_then(Value::as_str);
        let class = rule.get("rule").and_then(Value::as_str).unwrap_or_default();
        let is_tokenizer = rules
            .iter()
            .any(|(known, _, kind)| *known == class && *kind == "tokenizer");
        matches!(action, Some("allow" | "deny"))
            && is_tokenizer
            && rule
                .get("value")
                .is_some_and(|value| value.as_array().is_some_and(Vec::is_empty))
    })
}

/// What the dialog of a refused post shows.
struct Shown<'a> {
    title: String,
    /// The object type's rules, in `getRuleOrder()`.
    rules: &'a [(&'static str, &'static str, &'static str)],
    /// The posted rules, none of which has an effect.
    given: &'a [Value],
    /// The default action of the policy the dialog started from (PHP keeps
    /// it: the posted one is only saved).
    default: &'a str,
    /// Whether the dialog shows its error (after a post): none when it
    /// opens.
    error: bool,
}

/// `PhabricatorLunarPhasePolicyRule`, which applies to every object and
/// comes last (`getRuleOrder()` 1000).
const LUNAR: (&str, &str, &str) = ("PhabricatorLunarPhasePolicyRule", "when the moon", "select");

/// `getValueControlTemplate()` of a rule class.
fn template(resources: &mut crate::phui::Resources, class: &str, kind: &str) -> Value {
    let mut datasource = |class: &str, placeholder: &str, query: &str| {
        json!({
            "markup": crate::herald::rule_form::tokenizer_template(resources),
            "uri": format!("/typeahead/class/{class}/{query}"),
            "placeholder": placeholder,
            "browseURI": format!("/typeahead/browse/{class}/{query}"),
        })
    };
    match (class, kind) {
        ("PhabricatorUsersPolicyRule", _) => {
            datasource("PhabricatorPeopleDatasource", "Type a username...", "")
        }
        (_, "tokenizer") => datasource(
            "PhabricatorProjectDatasource",
            "Type a project name...",
            "?parameters=%7B%22policy%22%3A1%7D",
        ),
        (_, "select") => json!({"options": {
            "full": "is full",
            "new": "is new",
            "waxing": "is waxing",
            "waning": "is waning",
        }}),
        _ => Value::Null,
    }
}

/// `PhabricatorPolicyEditController`'s dialog to a workflow request (PHP's
/// JSON), when it opens or after a post with "None of these policy rules
/// have any effect.": the rule editor's root (its ID made first) around
/// the error, the rules' table and the default action, and the
/// `policy-rule-editor` behavior with the rules (their values for
/// display: none).
async fn error_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    shown: Shown<'_>,
) -> Result<Response, PageError> {
    use crate::diff_html::escape;
    use crate::phui::form::Control;
    use crate::phui::views::{Dialog, LazyHtml};
    use crate::phui::{Attrs, div, javelin_tag};

    let mut resources = crate::workflow::resources(state, viewer, request).await?;
    let root_id = resources.unique_id();
    let errors = if shown.error {
        crate::phui::layout::info_errors(
            &mut resources,
            &["None of these policy rules have any effect.".to_owned()],
        )
    } else {
        String::new()
    };
    let hidden = javelin_tag(
        &mut resources,
        "input",
        Attrs::new()
            .with("type", "hidden")
            .with("name", "rules")
            .with("sigil", "rules"),
        None,
    );
    let inset = crate::herald::rule_form::inset(
        &mut resources,
        "Rules",
        ("create-rule", "New Rule"),
        "These rules are processed in order.",
        ("rules", "policy-rules-table"),
    );
    let select = crate::herald::rule_form::select_tag(
        "default",
        shown.default,
        &[
            ("allow".to_owned(), "Allow".to_owned()),
            ("deny".to_owned(), "Deny".to_owned()),
        ],
    );
    let control = Control::Markup {
        label: "If No Rules Match".to_owned(),
        html: format!("{select} all other users."),
    }
    .render(&mut resources, &viewer.user.user_name);
    let form = div(
        "phui-form-view",
        &format!("{errors}{hidden}{inset}{control}"),
    );
    let root = format!("<div id=\"{}\">{form}</div>", escape(&root_id));
    resources.require("policy-edit-css");
    // Initialized here; its configuration (the templates' views) is
    // rendered when PHP encodes it, after the dialog.
    resources.init_behavior("policy-rule-editor");
    let dialog = Dialog {
        title: shown.title,
        children: Some(LazyHtml(Arc::new(move |_| root.clone()))),
        submit: Some("Save Policy".to_owned()),
        width_full: true,
        cancel_uri: "#".to_owned(),
        cancel_text: "Cancel".to_owned(),
        ..Dialog::default()
    };
    let classes: Vec<(&str, &str, &str)> = shown.rules.to_vec();
    let given = shown.given;
    let after = move |resources: &mut crate::phui::Resources| {
        let mut classes = classes;
        classes.push(LUNAR);
        let mut descriptions = Map::new();
        let mut types = Map::new();
        let mut templates = Map::new();
        resources.with_lost_metadata(|resources| {
            for (class, description, kind) in &classes {
                descriptions.insert((*class).to_owned(), json!(description));
                types.insert((*class).to_owned(), json!(kind));
                templates.insert((*class).to_owned(), template(resources, class, kind));
            }
        });
        // `getValueForDisplay()` of the empty values.
        let data: Vec<Value> = given
            .iter()
            .map(|rule| json!({"action": rule["action"], "rule": rule["rule"], "value": []}))
            .collect();
        let first = classes.first().map(|(class, ..)| *class);
        resources.init_behavior_with(
            "policy-rule-editor",
            json!({
                    "rootID": root_id,
                    "actions": {"allow": "Allow", "deny": "Deny"},
                    "rules": descriptions,
                    "types": types,
                    "templates": templates,
                    "data": data,
                    "defaultRule": {"action": "allow", "rule": first, "value": null},
            }),
        );
    };
    crate::workflow::dialog_then(state, viewer, request, resources, (&dialog, after))
}

/// PHP walks the posted rules in order, and throws on the first invalid
/// action (an exception it doesn't handle), then on an unknown class.
fn check_rules(
    given: &[Value],
    rules: &[(&'static str, &'static str, &'static str)],
) -> Result<(), PageError> {
    for rule in given {
        match rule.get("action") {
            Some(Value::String(action)) if action == "allow" || action == "deny" => {}
            Some(Value::String(action)) if rule.is_object() => {
                return Err(PageError::Unhandled(Box::new(
                    crate::error_pages::Unhandled {
                        class: "Exception",
                        message: format!("Invalid action '{action}'!"),
                        controller: crate::system::policy::controller(),
                        // The dialog's root ID, made first.
                        node_ids: 1,
                        metadata: Vec::new(),
                    },
                )));
            }
            // PHP's loose comparisons and warnings.
            _ => return Err(PageError::Fallback("unusual rule actions")),
        }
        let Some(class) = rule.get("rule").and_then(Value::as_str) else {
            return Err(PageError::Fallback("unusual rule classes"));
        };
        if class != LUNAR.0 && !rules.iter().any(|(known, ..)| *known == class) {
            // A rule of another object type, or no rule.
            return Err(PageError::Unhandled(Box::new(
                crate::error_pages::Unhandled {
                    class: "Exception",
                    message: format!("Invalid rule class '{class}'!"),
                    controller: crate::system::policy::controller(),
                    node_ids: 1,
                    metadata: Vec::new(),
                },
            )));
        }
    }
    Ok(())
}

/// `handleProjectRequest()`: a form post naming a project the viewer sees
/// saves it as the viewer's last favorite project (the preferences editor,
/// continuing on no effect) and answers its policy entry as
/// `AphrontAjaxResponse`. The dialog, other objects and posts without a
/// project the viewer sees (the dialog's error) are left to PHP.
async fn select_project<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    headers: &HeaderMap,
) -> Result<Response, PageError> {
    let unsupported = PageError::Fallback("the project selection");
    if !(request.is_post() && request.exists("__form__") && !request.exists("__hisec__")) {
        return Err(unsupported);
    }
    if !crate::workflow::has_valid_csrf(state, viewer, request)? {
        return Err(PageError::Fallback("invalid CSRF tokens"));
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let Some((_, first)) = request.array("projectPHIDs").into_iter().next() else {
        return Err(unsupported);
    };
    let phid = Phid::new(first.as_str());
    if phid.phid_type() != PhidType::PROJECT {
        return Err(unsupported);
    }
    let database = state.database();
    let found =
        phab_app_project::storage::load_by_phid(database, std::slice::from_ref(&phid)).await?;
    let (mut visible, _) = phab_app_project::policy::visible_projects(
        database,
        state.config(),
        &viewer.user.viewer(),
        found,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    let Some(project) = visible.pop() else {
        return Err(unsupported);
    };
    let icons = phab_app_project::typeahead::Icons::load(state.config());
    let Some(Value::String(icon)) = icons.display_icon(&project) else {
        return Err(PageError::Fallback("unusual project icons"));
    };
    // `getUserSetting()`: the viewer's value, the global default's, or
    // the setting's (an empty array); anything but an array is one.
    let settings_error = |error: phab_app_settings::Error| match error {
        phab_app_settings::Error::Unsupported(reason) => PageError::Fallback(reason),
        phab_app_settings::Error::Db(error) => error.into(),
    };
    let key = phab_app_settings::setting::POLICY_FAVORITES;
    let own = phab_app_settings::preferences::load(database, &viewer.user.phid)
        .await
        .map_err(settings_error)?;
    let stored = match own.values.get(key) {
        Some(value) => Some(value.clone()),
        None => phab_app_settings::preferences::load_global(database)
            .await
            .map_err(settings_error)?
            .and_then(|global| global.get(key).cloned()),
    };
    let mut favorites = match stored {
        Some(Value::Object(map)) => map,
        Some(Value::Array(list)) if !list.is_empty() => {
            return Err(PageError::Fallback("favorite projects stored as lists"));
        }
        _ => Map::new(),
    };
    // Added, or moved to the end of the list.
    favorites.shift_remove(phid.as_str());
    favorites.insert(phid.as_str().to_owned(), Value::Bool(true));
    let context = phab_app_settings::setting::Context {
        config: state.config(),
        viewer_name: &viewer.user.user_name,
        now: state.now(),
        search_scopes: &[],
    };
    let user = &viewer.user.phid;
    let change = phab_app_settings::editor::Change {
        key,
        value: Value::Object(favorites),
        is_default: false,
    };
    let saved = phab_app_settings::editor::apply(
        database,
        &context,
        (user, user),
        vec![change],
        state.now(),
    )
    .await
    .map_err(settings_error)?;
    if saved.is_err() {
        return Err(PageError::Fallback("settings PHP refuses"));
    }
    let payload = json!({
        "phid": project.phid.as_str(),
        "info": {"name": project.name, "full": project.name, "icon": icon},
    });
    let body = format!(
        "for (;;);{}",
        phab_conduit::json::encode(&json!({"error": null, "payload": payload}))
    );
    Ok(datasource::ajax_response(state, headers, body))
}

/// `GET|POST /policy/edit/<kind>/<target>/[<phid>/]`.
async fn edit<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (kind, target, phid): (&str, &str, Option<&str>),
    (method, uri, headers, body): (Method, Uri, HeaderMap, Bytes),
) -> Result<Response, PageError> {
    viewer.require_application(state, APPLICATION).await?;
    let object_type = object_type(state, viewer, (kind, target)).await?;
    let phid = match phid {
        Some("select:project") => {
            let request = LoginRequest::new(method, uri, headers.clone(), &body);
            return select_project(state, viewer, &request, &headers).await;
        }
        Some(SELECT_CUSTOM) | None => None,
        Some(phid) => Some(phid),
    };
    let rules = create::rule_classes(object_type);
    let (rule_data, default) = starting_policy(state, phid, &rules).await?;
    let request = LoginRequest::new(method, uri.clone(), headers.clone(), &body);
    let is_workflow = request.exists("__ajax__") || request.exists("__wflow__");
    let is_form_post =
        request.is_post() && request.exists("__form__") && !request.exists("__hisec__");
    if !is_form_post {
        if is_workflow {
            // The dialog of the policy controls' "Custom Policy", from the
            // default policy: its rule's value is empty (`getValueForDisplay()`
            // of `null`). A custom policy to start from shows its values,
            // which PHP renders as tokens.
            let (Some(given), None) = (rule_data.as_array(), phid) else {
                return Err(PageError::Fallback("the dialog of a workflow request"));
            };
            let title = dialog_title(request.str("capability"))?;
            let shown = Shown {
                title,
                rules: &rules,
                given,
                default: &default,
                error: false,
            };
            return error_dialog(state, viewer, &request, shown).await;
        }
        let title = dialog_title(request.str("capability"))?;
        let current = uri.path_and_query().map_or("/", |path| path.as_str());
        return Ok(Page(PolicyEditPage {
            shell: Shell::for_user(state.config(), viewer, &title, current),
            title,
            action: uri.path().to_owned(),
            rules_json: rule_data.to_string(),
            default_allow: default == "allow",
            rules,
            cancel: "/".to_owned(),
        })
        .into_response());
    }
    if !crate::workflow::has_valid_csrf(state, viewer, &request)? {
        return Err(PageError::Fallback("invalid CSRF tokens"));
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let given = posted_rules(request.str("rules").unwrap_or_default())?;
    if has_no_effect(&given, &rules) {
        // "None of these policy rules have any effect.": PHP's dialog
        // again, nothing written.
        if !is_workflow {
            // As a page, PHP's dialog fails while the page renders.
            return Ok(crate::error_pages::standalone_exception(
                state.config(),
                &headers,
                state.now(),
                (
                    "Exception",
                    "Attempting to add more metadata after metadata has been locked.",
                ),
            ));
        }
        let title = dialog_title(request.str("capability"))?;
        let shown = Shown {
            title,
            rules: &rules,
            given: &given,
            default: &default,
            error: true,
        };
        return error_dialog(state, viewer, &request, shown).await;
    }
    check_rules(&given, &rules)?;
    let default = request.str("default").map(|text| json!(text));
    let context = web_edit::context(state);
    let create_request = web_edit::request(state, &context, viewer, Map::new());
    let phid = create::create(&create_request, object_type, &given, default.as_ref())
        .await
        .map_err(web_edit::editor_error)?;
    let payload = json!({
        "phid": phid,
        "info": {
            "name": "Custom Policy",
            "full": "Custom Policy",
            "icon": "fa-certificate",
        },
    });
    let body = format!(
        "for (;;);{}",
        phab_conduit::json::encode(&json!({"error": null, "payload": payload}))
    );
    Ok(datasource::ajax_response(state, &headers, body))
}

/// `/policy/edit/<kind>/<target>/`.
async fn edit_new<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((kind, target)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let request = (method, uri, headers, body);
    edit(state.as_ref(), &viewer, (&kind, &target, None), request).await
}

/// `/policy/edit/<kind>/<target>/<phid>/`.
async fn edit_from<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((kind, target, phid)): Path<(String, String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let request = (method, uri, headers, body);
    edit(
        state.as_ref(),
        &viewer,
        (&kind, &target, Some(&phid)),
        request,
    )
    .await
}

/// PHP's routes of the custom policy dialog.
pub(crate) fn routes<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route(
            "/policy/edit/{kind}/{target}/",
            routing::get(edit_new::<S>).post(edit_new::<S>),
        )
        .route(
            "/policy/edit/{kind}/{target}/{phid}/",
            routing::get(edit_from::<S>).post(edit_from::<S>),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_are_read_as_php_walks_them() {
        let rule = json!({"action": "allow", "rule": "PhabricatorUsersPolicyRule"});
        assert_eq!(
            posted_rules(&json!([rule]).to_string()).ok(),
            Some(vec![rule.clone()])
        );
        assert_eq!(
            posted_rules(&json!({"a": rule}).to_string()).ok(),
            Some(vec![rule])
        );
        assert!(posted_rules("nope").is_err());
        assert!(posted_rules("\"text\"").is_err());
    }
}
