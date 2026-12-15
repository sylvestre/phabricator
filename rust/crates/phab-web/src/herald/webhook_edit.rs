//! `/herald/webhook/edit/<id>/` (`HeraldWebhookEditController`): the
//! `HeraldWebhookEditEngine` form of an existing webhook (name, URI and
//! status), and its post, applied as `HeraldWebhookEditor` does with
//! `setContinueOnNoEffect(true)` and a web content source: the webhook row
//! saved, the transactions with an effect, and the publish task (the
//! editor sends no mail, publishes no feed story and runs no Herald
//! rules).
//!
//! Left to PHP (`421`, before writing): creating webhooks
//! (`/herald/webhook/edit/`), edit actions, posts which change the
//! policies or the tags, or don't post one of the fields (PHP reads a
//! missing field as empty: a validation error, a null policy it fails to
//! save, no tags), what PHP's validation refuses (an empty or too long
//! name or URI, a URI `requireValidRemoteURIForFetch()` refuses, an
//! unknown status), edits without effect (PHP saves the webhook anyway),
//! posts which aren't the form's (no `editEngine`), workflow requests,
//! invalid CSRF tokens and read-only installs. Webhooks the viewer can't
//! edit raise PHP's policy exception, as on the webhook's other forms.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_herald::webhook::Webhook;
use phab_conduit::MethodError;
use phab_conduit::edit::{Planned, Publication};
use phab_core::{Phid, PhidType};
use phab_db::editor::WEB_SOURCE;
use serde_json::json;

use super::webhook_view::load_hook;
use crate::error::PageError;
use crate::harbormaster::method_error;
use crate::login::request::LoginRequest;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::web_edit;

/// `HeraldWebhookPHIDType::TYPECONST`.
const WEBHOOK: PhidType = PhidType::new(*b"HWBH");

/// `getStatusDisplayNameMap()`, in order.
const STATUSES: [(&str, &str); 3] = [
    ("firehose", "Firehose"),
    ("enabled", "Enabled"),
    ("disabled", "Disabled"),
];

/// The byte lengths of `name` (`text128`) and `webhookURI` (`text255`).
const NAME_LENGTH: usize = 128;
const URI_LENGTH: usize = 255;

fn current(uri: &Uri) -> &str {
    uri.path_and_query().map_or("/", |path| path.as_str())
}

#[derive(Template)]
#[template(path = "herald_webhook_edit.html")]
pub(crate) struct EditPage {
    shell: Shell,
    id: i64,
    hook_name: String,
    name: String,
    webhook_uri: String,
    status: String,
    statuses: &'static [(&'static str, &'static str)],
    /// The fields the form keeps: the policies and the tags.
    view_policy: String,
    edit_policy: String,
    tags: Vec<Phid>,
}

/// `GET|POST /herald/webhook/edit/<id>/`.
pub(crate) async fn edit<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let hook = load_hook(state, &viewer, &id, true).await?;
    let tags = phab_db::edges::load_destination_phids(
        state.database(),
        std::slice::from_ref(&hook.phid),
        &[phab_db::edges::OBJECT_HAS_PROJECT],
        None,
    )
    .await?;
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    if request.exists("__ajax__") || request.exists("__wflow__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    if !request.is_post() {
        return Ok(Page(EditPage {
            shell: Shell::for_user(state.config(), &viewer, "Edit Webhook", current(&uri)),
            id: hook.id,
            hook_name: hook.name.clone(),
            name: hook.name.clone(),
            webhook_uri: hook.webhook_uri.clone(),
            status: hook.status.clone(),
            statuses: &STATUSES,
            view_policy: hook.view_policy.clone(),
            edit_policy: hook.edit_policy.clone(),
            tags,
        })
        .into_response());
    }
    if !request.bool("editEngine") {
        // PHP shows the form again.
        return Err(PageError::Fallback("posts which aren't the edit form's"));
    }
    web_edit::check_form_post(state, &viewer, &request)?;
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }

    // Fields Rust doesn't edit must keep their values.
    web_edit::check_kept_fields(
        &request,
        &[
            ("policy.view", &hook.view_policy),
            ("policy.edit", &hook.edit_policy),
        ],
        &[("projectPHIDs", &tags)],
    )?;

    // `readValueFromSubmit()`: a field missing from the post is null,
    // which PHP's validation refuses.
    let field = |key: &str| {
        request
            .str(key)
            .map(str::to_owned)
            .ok_or(PageError::Fallback("a form post without one of its fields"))
    };
    let name = field("name")?;
    let webhook_uri = field("uri")?;
    let status = field("status")?;
    if [&name, &webhook_uri, &status]
        .iter()
        .any(|value| value.contains('\r'))
    {
        return Err(PageError::Fallback("values with carriage returns"));
    }
    // The validation of every transaction, with or without effect.
    if name.is_empty()
        || name.len() > NAME_LENGTH
        || webhook_uri.is_empty()
        || webhook_uri.len() > URI_LENGTH
        || !STATUSES.iter().any(|(key, _)| *key == status)
    {
        return Err(PageError::Fallback("values PHP refuses"));
    }
    let fetchable = phab_app_harbormaster::engine::safe_remote_uri(state.config(), &webhook_uri)
        .await
        .map_err(|_| PageError::Fallback("URIs Rust doesn't parse"))?;
    if fetchable.is_none() {
        return Err(PageError::Fallback("URIs PHP refuses"));
    }

    let mut planned = Vec::new();
    for (kind, old, new) in [
        ("name", &hook.name, &name),
        ("uri", &hook.webhook_uri, &webhook_uri),
        ("status", &hook.status, &status),
    ] {
        if old != new {
            planned.push(Planned::new(WEBHOOK, kind, (json!(old), json!(new))));
        }
    }
    if planned.is_empty() {
        return Err(PageError::Fallback("edits without effect"));
    }
    save(
        state,
        &viewer,
        &hook,
        planned,
        [&name, &webhook_uri, &status],
    )
    .await
    .map_err(method_error)?;
    Ok(done(state, request, hook.id))
}

/// `newEditResponse()`: the webhook's page, with the submit cookie.
fn done<S: WebState>(state: &S, mut request: LoginRequest, id: i64) -> Response {
    request.set_submit_cookie(state.config(), "herald.webhook", state.now());
    request.redirect(state.config(), &format!("/herald/webhook/view/{id}/"))
}

/// Saves the webhook with its new name, URI and status (Lisk saves every
/// column), the transactions and the publish task.
async fn save<S: WebState>(
    state: &S,
    viewer: &WebUser,
    hook: &Webhook,
    planned: Vec<Planned>,
    [name, webhook_uri, status]: [&str; 3],
) -> Result<(), MethodError> {
    let database = state.database();
    let now = state.now();
    let mut publication = Publication::new(
        database,
        viewer.user.phid.as_str().to_owned(),
        hook.phid.as_str().to_owned(),
        planned,
    )
    .await?;
    publication.content_source = WEB_SOURCE;
    let mut transaction = database.pool().begin().await?;
    let update = format!(
        "UPDATE {} SET name = ?, webhookURI = ?, status = ?, dateModified = ? WHERE id = ?",
        database.table("herald", "herald_webhook")
    );
    phab_db::sqlx::query(&update)
        .bind(name)
        .bind(webhook_uri)
        .bind(status)
        .bind(now)
        .bind(hook.id)
        .execute(&mut *transaction)
        .await
        .map_err(phab_db::DbError::from)?;
    let table = database.table("herald", "herald_webhooktransaction");
    publication
        .write_transactions(&mut transaction, &table, now)
        .await?;
    publication
        .schedule(&mut transaction, database, now)
        .await?;
    transaction.commit().await.map_err(phab_db::DbError::from)?;
    Ok(())
}
