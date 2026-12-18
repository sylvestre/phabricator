//! `/policy/edit/{object/<phid>|type/<type>|template/<type>}/[<phid>/]`
//! (`PhabricatorPolicyEditController`): the custom policy dialog of the
//! policy controls, and its post, which saves a new custom policy (a
//! `PHID-PLCY` row; policies are immutable, so editing one makes another)
//! and answers its PHID and name as an `AphrontAjaxResponse`.
//!
//! The dialog is a page of the modern style, whose form posts the rules as
//! PHP's rule editor does (a JSON list in `rules`, and `default`). The
//! post is answered as PHP answers it, for the Rust page and for the
//! workflow requests of PHP's policy controls alike: the answer is the same
//! JSON.
//!
//! Ported: policies for revisions (an existing revision the viewer sees,
//! or the type), projects and users (the types), with the rules Mozilla
//! uses ([`create::rule_classes()`]). Left to PHP (`421`, before
//! writing): other objects and types, the project selection
//! (`select:project`, which saves the viewer's favorite projects), policies
//! to start from which aren't custom ones, unknown rule types (the lunar
//! phase), what PHP refuses (rules which aren't JSON, unknown rule
//! classes: exceptions; no rule with an effect: the dialog with its
//! error), the dialog of workflow requests (PHP's Ajax markup), posts with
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
        Some("select:project") => return Err(PageError::Fallback("the project selection")),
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
            return Err(PageError::Fallback("the dialog of a workflow request"));
        }
        let title = match request.str("capability").filter(|key| !key.is_empty()) {
            None => "Custom Policy".to_owned(),
            Some(key) => {
                let name =
                    capability_name(key).ok_or(PageError::Fallback("capabilities not ported"))?;
                format!("Custom \"{name}\" Policy")
            }
        };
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
    let token = request.str("__csrf__").unwrap_or_default();
    if !viewer.is_valid_csrf_token(token, state.now())? {
        return Err(PageError::Fallback("invalid CSRF tokens"));
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let given = posted_rules(request.str("rules").unwrap_or_default())?;
    // PHP walks the rules in order, and throws on the first invalid
    // action (an exception it doesn't handle), then on an unknown class.
    for rule in &given {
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
                    },
                )));
            }
            // PHP's loose comparisons and warnings.
            _ => return Err(PageError::Fallback("unusual rule actions")),
        }
        let class = rule.get("rule").and_then(Value::as_str).unwrap_or_default();
        if !rules.iter().any(|(known, ..)| *known == class) {
            return Err(PageError::Fallback("rule types not ported"));
        }
    }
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
    viewer: WebUser,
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
    viewer: WebUser,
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
