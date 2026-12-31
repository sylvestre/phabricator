//! A webhook (`/herald/webhook/view/<id>/[request/<requestID>/]`,
//! `HeraldWebhookViewController`), and its small forms: a test request
//! (`/herald/webhook/test/<id>/`, `HeraldWebhookTestController`) and its
//! HMAC key (`/herald/webhook/key/{view,cycle}/<id>/`,
//! `HeraldWebhookKeyController`). The webhook's timeline links to PHP;
//! the edit form is in `webhook_edit.rs`.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_herald::web::{self as herald, RuleFilter};
use phab_app_herald::webhook::{self, Webhook};
use phab_core::Phid;
use phab_policy::loader::NoExtendedObjects;
use phab_policy::{Capability, ObjectKind, PolicySubject};

use super::APPLICATION;
use super::rule::visible_rules;
use super::search::HERALD_DIALOG;
use crate::error::PageError;
use crate::harbormaster::{self, Action, Scope, internal};
use crate::login::request::LoginRequest;
use crate::phui::form::{self, Control};
use crate::phui::views::{Crumb, Dialog, LazyHtml};
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::{PublicPostViewer, PublicViewer, WebUser};
use crate::{project_edit, web_edit};

/// A row of "Recent Requests" (`HeraldWebhookRequestListView`).
pub(crate) struct RequestRow {
    id: i64,
    highlighted: bool,
    /// The status icon, its color and tooltip (`newStatusIcon()`).
    icon: (&'static str, &'static str, &'static str),
    object_html: String,
    error_type: String,
    error_code: String,
    requested_at: Option<String>,
}

#[derive(Template)]
#[template(path = "herald_webhook.html")]
pub(crate) struct WebhookPage {
    shell: Shell,
    id: i64,
    name: String,
    /// Icon, color and label of the header's status.
    status: (&'static str, &'static str, &'static str),
    uri: String,
    backoff: bool,
    silent: bool,
    actions: Vec<Action>,
    /// Links to the rules calling the webhook.
    rules_html: Vec<String>,
    phid: String,
    requests: Vec<RequestRow>,
}

/// `getStatusSpecifications()`: icon, color, name.
fn status_spec(status: &str) -> (&'static str, &'static str, &'static str) {
    match status {
        "firehose" => ("fa-star-o", "orange", "Firehose"),
        "enabled" => ("fa-check", "bluegrey", "Enabled"),
        "disabled" => ("fa-ban", "grey", "Disabled"),
        _ => ("fa-question-circle", "red", "Unknown"),
    }
}

/// Whether the viewer has `capability` on the webhook, whose policies
/// are its columns.
async fn has_capability<S: WebState>(
    state: &S,
    viewer: &WebUser,
    hook: &Webhook,
    capability: Capability,
) -> Result<bool, PageError> {
    let subject = PolicySubject::new(Some(hook.phid.clone()), ObjectKind::Other)
        .with_policy(Capability::VIEW, hook.view_policy.clone())
        .with_policy(Capability::EDIT, hook.edit_policy.clone());
    let as_viewer = viewer.user.viewer();
    let facts = phab_policy::loader::load_facts(
        state.database(),
        state.config(),
        &as_viewer,
        &[&subject],
        &NoExtendedObjects,
        state.now(),
    )
    .await
    .map_err(internal)?;
    phab_policy::has_capability(&as_viewer, &subject, capability, &facts).map_err(internal)
}

/// `(?P<id>[1-9]\d*)`.
fn parse_id(id: &str) -> Result<i64, PageError> {
    Some(id)
        .filter(|id| {
            id.starts_with(|first: char| ('1'..='9').contains(&first))
                && id.bytes().all(|byte| byte.is_ascii_digit())
        })
        .and_then(|id| id.parse().ok())
        .ok_or(PageError::NotFound)
}

/// The webhook the viewer sees; with `edit`, also edits
/// (`requireCapabilities()` raises the policy exception).
pub(super) async fn load_hook<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: &str,
    edit: bool,
) -> Result<Webhook, PageError> {
    let id = parse_id(id)?;
    viewer.require_application(state, APPLICATION).await?;
    let hook = webhook::load(state.database(), id)
        .await?
        .ok_or(PageError::NotFound)?;
    // `executeOne()` raises the policy exception for hidden webhooks.
    if !has_capability(state, viewer, &hook, Capability::VIEW).await? {
        return Err(PageError::PolicyDenied);
    }
    if edit && !has_capability(state, viewer, &hook, Capability::EDIT).await? {
        return Err(PageError::PolicyDenied);
    }
    Ok(hook)
}

fn current(uri: &Uri) -> &str {
    uri.path_and_query().map_or("/", |path| path.as_str())
}

/// `buildCurtain()`: the forms, which need `CAN_EDIT`.
fn curtain(id: i64, can_edit: bool) -> Vec<Action> {
    [
        (
            "Edit Webhook",
            "fa-pencil",
            format!("/herald/webhook/edit/{id}/"),
        ),
        (
            "New Test Request",
            "fa-cloud-upload",
            format!("/herald/webhook/test/{id}/"),
        ),
        (
            "View HMAC Key",
            "fa-key",
            format!("/herald/webhook/key/view/{id}/"),
        ),
        (
            "Regenerate HMAC Key",
            "fa-refresh",
            format!("/herald/webhook/key/cycle/{id}/"),
        ),
    ]
    .into_iter()
    .map(|(name, icon, uri)| Action {
        name,
        icon,
        uri,
        enabled: can_edit,
    })
    .collect()
}

/// The webhook's own handle (`HeraldWebhookPHIDType`), which its test
/// requests name.
pub(super) fn own_handle(hook: &Webhook) -> harbormaster::Handle {
    harbormaster::Handle {
        name: hook.name.clone(),
        full_name: format!("Webhook {} {}", hook.id, hook.name),
        uri: Some(format!("/herald/webhook/view/{}/", hook.id)),
        closed: hook.status == "disabled",
    }
}

/// `GET /herald/webhook/view/{id}/`: public (`shouldAllowPublic()`),
/// logged-out visitors get the Phabricator style's page.
pub(crate) async fn view<S: WebState>(
    State(state): State<Arc<S>>,
    PublicViewer(viewer): PublicViewer,
    style: Style,
    headers: HeaderMap,
    Path(id): Path<String>,
    uri: Uri,
) -> Result<Response, PageError> {
    if style == Style::Phabricator {
        return phabricator(state.as_ref(), &viewer, &headers, &id, None, &uri).await;
    }
    viewer.require_logged_in()?;
    Ok(show(state.as_ref(), viewer, &id, None, &uri)
        .await?
        .into_response())
}

/// `GET /herald/webhook/view/{id}/request/{requestID}/`: the same, with
/// the request highlighted.
pub(crate) async fn view_request<S: WebState>(
    State(state): State<Arc<S>>,
    PublicViewer(viewer): PublicViewer,
    style: Style,
    headers: HeaderMap,
    Path((id, request_id)): Path<(String, String)>,
    uri: Uri,
) -> Result<Response, PageError> {
    // PHP compares the highlighted ID loosely (`[^/]+`), so only the IDs
    // nginx routes are shown.
    let request_id = parse_id(&request_id)?;
    if style == Style::Phabricator {
        return phabricator(
            state.as_ref(),
            &viewer,
            &headers,
            &id,
            Some(request_id),
            &uri,
        )
        .await;
    }
    viewer.require_logged_in()?;
    Ok(show(state.as_ref(), viewer, &id, Some(request_id), &uri)
        .await?
        .into_response())
}

/// The page in the Phabricator style ([`super::webhook_page`]).
async fn phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    id: &str,
    highlight: Option<i64>,
    uri: &Uri,
) -> Result<Response, PageError> {
    let hook = load_hook(state, viewer, id, false).await?;
    let can_edit = has_capability(state, viewer, &hook, Capability::EDIT).await?;
    super::webhook_page::render(
        state,
        viewer,
        headers,
        (&hook, can_edit),
        highlight,
        uri.query(),
    )
    .await
}

async fn show<S: WebState>(
    state: &S,
    viewer: WebUser,
    id: &str,
    highlight: Option<i64>,
    uri: &Uri,
) -> Result<Page<WebhookPage>, PageError> {
    let hook = load_hook(state, &viewer, id, false).await?;
    let database = state.database();
    let can_edit = has_capability(state, &viewer, &hook, Capability::EDIT).await?;
    let backoff = webhook::is_in_error_backoff(database, &hook.phid, state.now()).await?;
    let scope = Scope::new(state, &viewer);

    let rule_ids = webhook::calling_rules(database, &hook.phid, 10).await?;
    let rules = herald::load_rules(
        database,
        &RuleFilter {
            ids: Some(&rule_ids),
            ..RuleFilter::default()
        },
    )
    .await?;
    if rules.iter().any(herald::RuleRow::is_object_rule) {
        return Err(PageError::Fallback("webhooks called by object rules"));
    }
    let rules_html = visible_rules(state, &scope, rules)
        .await?
        .iter()
        .map(|rule| {
            harbormaster::link_html(
                &format!("{} {}", rule.monogram(), rule.name),
                Some(&format!("/{}", rule.monogram())),
                false,
            )
        })
        .collect();

    let requests = webhook::requests(database, &hook.phid, 20).await?;
    let objects: Vec<Phid> = requests
        .iter()
        .map(|request| request.object_phid.clone())
        .filter(|object| *object != hook.phid)
        .collect();
    let mut handles = super::load_handles(state, &scope, &objects).await?;
    handles.insert(hook.phid.clone(), own_handle(&hook));
    let requests = requests
        .into_iter()
        .map(|request| {
            let error_type = request.error_type.clone().unwrap_or_default();
            let error_code = request.error_code.clone().unwrap_or_default();
            let error_type_name = match error_type.as_str() {
                "hook" => "Hook Error".to_owned(),
                "http" => "HTTP Status Code".to_owned(),
                "timeout" => "Request Timeout".to_owned(),
                _ => error_type.clone(),
            };
            let error_code_name = if error_type == "hook" {
                match error_code.as_str() {
                    "silent" => "In Silent Mode".to_owned(),
                    "disabled" => "Hook Disabled".to_owned(),
                    "uri" => "Invalid URI".to_owned(),
                    "object" => "Invalid Object".to_owned(),
                    _ => error_code,
                }
            } else {
                error_code
            };
            RequestRow {
                id: request.id,
                highlighted: highlight == Some(request.id),
                icon: match request.status.as_str() {
                    "queued" => ("fa-refresh", "blue", "Queued"),
                    "sent" => ("fa-check", "green", "Sent"),
                    _ => ("fa-times", "red", "Failed"),
                },
                object_html: harbormaster::handle(&handles, &request.object_phid).link_html(),
                error_type: error_type_name,
                error_code: error_code_name,
                requested_at: (request.last_request_epoch != 0)
                    .then(|| crate::time::format_utc(request.last_request_epoch)),
            }
        })
        .collect();

    let actions = curtain(hook.id, can_edit);
    let silent = state
        .config()
        .value("phabricator.silent")
        .is_some_and(phab_core::php::is_truthy);
    let title = format!("Webhook {}", hook.id);
    Ok(Page(WebhookPage {
        shell: Shell::for_user(state.config(), &viewer, &title, current(uri)),
        id: hook.id,
        status: status_spec(&hook.status),
        uri: hook.webhook_uri,
        backoff,
        silent,
        actions,
        rules_html,
        phid: hook.phid.to_string(),
        requests,
        name: hook.name,
    }))
}

/// The crumbs of the webhook controllers (`HeraldWebhookController`),
/// before a dialog's title.
fn webhook_crumbs() -> Vec<Crumb> {
    vec![
        Crumb {
            name: "Herald".to_owned(),
            href: Some("/herald/".to_owned()),
            icon: Some(HERALD_DIALOG.icon.to_owned()),
        },
        Crumb {
            name: "Webhooks".to_owned(),
            href: Some("/herald/webhook/".to_owned()),
            icon: None,
        },
    ]
}

/// The webhook the viewer may edit, in the Phabricator style: PHP's
/// policy exception when they can't.
pub(super) async fn load_editable<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: &str,
) -> Result<Webhook, PageError> {
    let hook = load_hook(state, viewer, id, false).await?;
    if !has_capability(state, viewer, &hook, Capability::EDIT).await? {
        return Err(crate::error_pages::edit_rejection(
            state,
            viewer,
            (&hook.name, &hook.edit_policy),
            &[],
            crate::error_pages::Controller::new(&HERALD_DIALOG, "/herald/")
                .with_crumb("Webhooks", Some("/herald/webhook/")),
        )
        .await);
    }
    Ok(hook)
}

/// A dialog of the webhook controllers in the Phabricator style: PHP's
/// JSON to a workflow request, else its page under the webhook crumbs.
async fn phabricator_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    dialog: &Dialog,
) -> Result<Response, PageError> {
    if crate::workflow::is_workflow(request) {
        return crate::workflow::dialog(state, viewer, request, dialog).await;
    }
    if request.uri.query().is_some() {
        return Err(PageError::Fallback("query parameters"));
    }
    crate::revision_edit_page::application_dialog_page(
        state,
        viewer,
        request.headers(),
        dialog,
        (&HERALD_DIALOG, webhook_crumbs()),
    )
    .await
}

/// `GET|POST /herald/webhook/test/{id}/`: the dialog asking for an
/// object, and the post queueing the request. Objects other than
/// revisions (`D123`) are left to PHP.
pub(crate) async fn test<S: WebState>(
    State(state): State<Arc<S>>,
    PublicPostViewer(viewer): PublicPostViewer,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    // The route's pattern, then the login page of a logged-out visitor
    // (`shouldAllowPublic()` false), whatever the method.
    parse_id(&id)?;
    viewer.require_login()?;
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri, headers, &body);
    let result = answer_test(state, &viewer, &request, &id).await;
    crate::project_edit_page::workflow_result(&request, result)
}

/// The instructions of the test dialog, as `PHUIRemarkupView` renders
/// them.
const TEST_INSTRUCTIONS: &str = "<div class=\"phabricator-remarkup\"><p>Optionally, choose an \
     object to generate test data for (like <tt class=\"remarkup-monospaced\">D123</tt> or <tt \
     class=\"remarkup-monospaced\">T234</tt>).</p>\n\n<p>The 10 most recent transactions for the \
     object will be submitted to the webhook.</p></div>";

/// [`test()`], errors not yet turned into PHP's workflow answers.
async fn answer_test<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    id: &str,
) -> Result<Response, PageError> {
    let workflow = crate::workflow::is_workflow(request);
    let phabricator = workflow || Style::from_headers(request.headers()) == Style::Phabricator;
    let hook = if phabricator {
        load_editable(state, viewer, id).await?
    } else {
        load_hook(state, viewer, id, true).await?
    };
    let view = format!("/herald/webhook/view/{}/", hook.id);
    // `isFormPost()`: other posts show the dialog.
    let is_form_post = if workflow {
        crate::project_edit_page::is_form_post(state, viewer, request).await?
    } else if request.is_post() && request.exists("__form__") {
        web_edit::check_form_post(state, viewer, request)?;
        true
    } else {
        false
    };
    if is_form_post {
        if state.config().is_read_only() {
            return Err(PageError::Fallback("writes on a read-only install"));
        }
        let name = request.str("object").unwrap_or_default();
        let database = state.database();
        let (object, transactions) = if name.is_empty() {
            let transactions = webhook::transaction_phids(database, &hook.phid, 10).await?;
            (hook.phid.to_string(), transactions)
        } else {
            test_revision(state, viewer, name).await?
        };
        let request_id = webhook::queue_test_request(
            database,
            &hook.phid,
            (object.as_str(), viewer.user.phid.as_str(), &transactions),
            state.now(),
        )
        .await?;
        let next = format!("{view}request/{request_id}/");
        return crate::project_edit_page::redirect(state, viewer, request, &next).await;
    }
    if phabricator {
        let user_name = viewer.user.user_name.clone();
        let dialog = Dialog {
            title: "New Test Request".to_owned(),
            submit_uri: Some(request.uri.path().to_owned()),
            paragraphs: vec![TEST_INSTRUCTIONS.to_owned()],
            children: Some(LazyHtml(Arc::new(move |resources| {
                form::layout_view(
                    resources,
                    &user_name,
                    &[Control::Text {
                        label: "Object".to_owned(),
                        name: "object".to_owned(),
                        value: None,
                        placeholder: None,
                    }],
                )
            }))),
            submit: Some("Test Webhook".to_owned()),
            width_form: true,
            cancel_uri: view,
            cancel_text: "Cancel".to_owned(),
            ..Dialog::default()
        };
        return phabricator_dialog(state, viewer, request, &dialog).await;
    }
    let paragraphs = vec![
        "Optionally, choose an object to generate test data for (like D123 or T234). The 10 most \
         recent transactions for the object will be submitted to the webhook."
            .to_owned(),
    ];
    Ok(project_edit::dialog_page(
        state,
        viewer,
        &request.uri,
        ("New Test Request", paragraphs, Some("Test Webhook")),
        vec![("object", String::new())],
        view,
    )
    .into_response())
}

/// The object of a test request named `name` (`PhabricatorObjectQuery`'s
/// `withNames()`) and its 10 most recent transactions the viewer may see:
/// revisions (`D123`) the viewer sees, whose recent transactions are
/// visible to every user. Other names, and revisions PHP doesn't load
/// (its form's error), are left to PHP.
async fn test_revision<S: WebState>(
    state: &S,
    viewer: &WebUser,
    name: &str,
) -> Result<(String, Vec<(i64, String)>), PageError> {
    let other = PageError::Fallback("test requests about other objects");
    let id = crate::system::search::revision_id(name).ok_or(other)?;
    let database = state.database();
    let revisions = phab_app_differential::storage::load_revisions_by_id(database, &[id]).await?;
    let visible = phab_app_differential::storage::visible_revisions(
        database,
        state.config(),
        &viewer.user.viewer(),
        revisions,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    let revision = visible.into_iter().next().ok_or(PageError::Fallback(
        "test requests about objects PHP doesn't load",
    ))?;
    // `PhabricatorApplicationTransactionQuery`, newest first, each
    // transaction filtered by its own view policy.
    let sql = format!(
        "SELECT id, phid, viewPolicy FROM {} WHERE objectPHID = ? ORDER BY id DESC LIMIT 10",
        database.table("differential", "differential_transaction"),
    );
    let rows = phab_db::sqlx::query(&sql)
        .bind(revision.phid.as_str())
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let mut transactions = Vec::new();
    for row in &rows {
        let policy = phab_db::rows::text(row, "viewPolicy")?;
        if policy != phab_policy::POLICY_PUBLIC && policy != phab_policy::POLICY_USER {
            return Err(PageError::Fallback(
                "test requests about objects with transactions of other policies",
            ));
        }
        transactions.push((
            phab_db::rows::int(row, "id")?,
            phab_db::rows::text(row, "phid")?,
        ));
    }
    Ok((revision.phid.to_string(), transactions))
}

#[derive(Template)]
#[template(path = "herald_webhook_key.html")]
pub(crate) struct KeyPage {
    shell: Shell,
    key: String,
    done: String,
}

/// `GET|POST /herald/webhook/key/{view|cycle}/{id}/`: the key, and for
/// `cycle` the confirmation whose post regenerates it first.
pub(crate) async fn key<S: WebState>(
    State(state): State<Arc<S>>,
    PublicPostViewer(viewer): PublicPostViewer,
    Path((action, id)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    if !matches!(action.as_str(), "view" | "cycle") {
        return Err(PageError::NotFound);
    }
    parse_id(&id)?;
    viewer.require_login()?;
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri, headers, &body);
    let result = answer_key(state, &viewer, &request, &id, action == "cycle").await;
    crate::project_edit_page::workflow_result(&request, result)
}

/// The dialog showing the key.
fn key_dialog(viewer: &WebUser, hook: &Webhook, path: String, view: String) -> Dialog {
    let user_name = viewer.user.user_name.clone();
    let key = hook.hmac_key.clone();
    Dialog {
        title: "Webhook HMAC Key".to_owned(),
        submit_uri: Some(path),
        children: Some(LazyHtml(Arc::new(move |resources| {
            form::layout_view(
                resources,
                &user_name,
                &[Control::Text {
                    label: "HMAC Key".to_owned(),
                    name: String::new(),
                    value: Some(key.clone()),
                    placeholder: None,
                }],
            )
        }))),
        cancel_uri: view,
        cancel_text: "Done".to_owned(),
        ..Dialog::default()
    }
}

/// [`key()`], errors not yet turned into PHP's workflow answers.
async fn answer_key<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    id: &str,
    cycle: bool,
) -> Result<Response, PageError> {
    let workflow = crate::workflow::is_workflow(request);
    let phabricator = workflow || Style::from_headers(request.headers()) == Style::Phabricator;
    let mut hook = if phabricator {
        load_editable(state, viewer, id).await?
    } else {
        load_hook(state, viewer, id, true).await?
    };
    let view = format!("/herald/webhook/view/{}/", hook.id);
    let path = request.uri.path().to_owned();
    if cycle {
        let is_form_post = if workflow {
            crate::project_edit_page::is_form_post(state, viewer, request).await?
        } else if request.is_post() {
            web_edit::check_form_post(state, viewer, request)?;
            true
        } else {
            false
        };
        if !is_form_post {
            if phabricator {
                let dialog = Dialog {
                    title: "Regenerate HMAC Key".to_owned(),
                    submit_uri: Some(path),
                    paragraphs: vec![
                        "Regenerate the HMAC key used to sign requests made by this webhook?"
                            .to_owned(),
                        "Requests which are currently authenticated with the old key may fail."
                            .to_owned(),
                    ],
                    submit: Some("Regnerate Key".to_owned()),
                    cancel_uri: view,
                    cancel_text: "Cancel".to_owned(),
                    ..Dialog::default()
                };
                return phabricator_dialog(state, viewer, request, &dialog).await;
            }
            return Ok(project_edit::dialog(
                state,
                viewer,
                &request.uri,
                (
                    "Regenerate HMAC Key",
                    vec![
                        "Regenerate the HMAC key used to sign requests made by this webhook?",
                        "Requests which are currently authenticated with the old key may fail.",
                    ],
                    Some("Regnerate Key"),
                ),
                Vec::new(),
                view,
            ));
        }
        if state.config().is_read_only() {
            return Err(PageError::Fallback("writes on a read-only install"));
        }
        hook.hmac_key = webhook::regenerate_key(state.database(), hook.id, state.now()).await?;
    }
    if phabricator {
        let dialog = key_dialog(viewer, &hook, path, view);
        // The page after a regeneration was written: it can't go to PHP.
        if cycle && !workflow && request.uri.query().is_some() {
            return crate::revision_edit_page::application_dialog_page(
                state,
                viewer,
                request.headers(),
                &dialog,
                (&HERALD_DIALOG, webhook_crumbs()),
            )
            .await;
        }
        return phabricator_dialog(state, viewer, request, &dialog).await;
    }
    let current = request
        .uri
        .path_and_query()
        .map_or("/", |path| path.as_str());
    Ok(Page(KeyPage {
        shell: Shell::for_user(state.config(), viewer, "Webhook HMAC Key", current),
        key: hook.hmac_key,
        done: view,
    })
    .into_response())
}
