//! `/herald/webhook/edit/<id>/` (`HeraldWebhookEditController`): the
//! `HeraldWebhookEditEngine` form of an existing webhook (name, URI and
//! status), and its post, applied as `HeraldWebhookEditor` does with
//! `setContinueOnNoEffect(true)` and a web content source: the webhook row
//! saved, the transactions with an effect, and the publish task (the
//! editor sends no mail, publishes no feed story and runs no Herald
//! rules).
//!
//! A post without a policy, PHP reads as null: once its other fields are
//! valid, PHP fails to save it, and Rust draws its exception page, nothing
//! written.
//!
//! Policy changes are saved too (`core:view-policy`, `core:edit-policy`,
//! after the engine's fields), once each new policy keeps its capability
//! for the viewer (`validatePolicyTransaction()`).
//!
//! Creating webhooks (`/herald/webhook/edit/`): the creation form in the
//! Phabricator style (`wip/herald-tail-4`) and its post, below.
//!
//! Left to PHP (`421`, before writing): edit actions, new policies Rust doesn't
//! check or which exclude the viewer (PHP's validation error), view
//! policy changes which scramble the secrets of attached files, posts
//! which change the tags, or don't post the name, URI, status or tags (PHP
//! reads a missing field as empty: a validation error, no tags), what PHP's validation refuses (an empty or too long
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
use serde_json::{Value, json};

use super::search::{ENGINE, HERALD};
use super::webhook_view::load_hook;
use crate::error::PageError;
use crate::harbormaster::method_error;
use crate::login::request::LoginRequest;
use crate::phui::Resources;
use crate::phui::form::Control;
use crate::phui::page::{self, Chrome};
use crate::phui::views::{Crumb, Header, ObjectBox};
use crate::policy_control::Policies;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::{UsersOnly, WebUser};
use crate::web_edit;

/// `HeraldWebhookPHIDType::TYPECONST`.
const WEBHOOK: PhidType = PhidType::new(*b"HWBH");

/// The groups of a policy control.
type PolicyGroups = Vec<(&'static str, Vec<crate::phui::form::PolicyChoice>)>;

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
    tags: Vec<String>,
    /// The errors of a refused post, and the fields' short messages.
    errors: Vec<String>,
    name_error: Option<&'static str>,
    uri_error: Option<&'static str>,
    status_error: Option<&'static str>,
}

/// `GET|POST /herald/webhook/edit/<id>/`.
#[expect(
    clippy::too_many_lines,
    reason = "the engine's checks in PHP's order, then the transactions"
)]
pub(crate) async fn edit<S: WebState>(
    State(state): State<Arc<S>>,
    UsersOnly(viewer): UsersOnly,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let hook = if method == Method::GET && Style::from_headers(&headers) == Style::Phabricator {
        super::webhook_view::load_editable(state, &viewer, &id).await?
    } else {
        load_hook(state, &viewer, &id, true).await?
    };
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
        return form_page(state, &viewer, &request, &hook, tags).await;
    }
    let phabricator = Style::from_headers(request.headers()) == Style::Phabricator;
    if !request.bool("editEngine") {
        // Not the form's post: PHP shows the form again, from the webhook
        // (`isFormPost()` raises on an invalid CSRF token first).
        if phabricator && uri.query().is_some() {
            return Err(PageError::Fallback("posts which aren't the edit form's"));
        }
        if request.exists("__form__") {
            web_edit::check_form_post(state, &viewer, &request)?;
        }
        if !phabricator {
            let response = form_page(state, &viewer, &request, &hook, tags).await?;
            return Ok(crate::style::unwritten(response));
        }
        let response = render_phabricator(state, &viewer, request.headers(), &hook, &tags).await?;
        return Ok(crate::style::unwritten(response));
    }
    web_edit::check_form_post(state, &viewer, &request)?;
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }

    let policies = (
        web_edit::posted_policy(&request, "policy.view", &hook.view_policy),
        web_edit::posted_policy(&request, "policy.edit", &hook.edit_policy),
    );
    // `readValueFromSubmit()`: a field missing from the post is null.
    let name = request.str("name").map(str::to_owned);
    let webhook_uri = request.str("uri").map(str::to_owned);
    let status = request.str("status").map(str::to_owned);
    if [&name, &webhook_uri, &status]
        .iter()
        .any(|value| value.as_ref().is_some_and(|value| value.contains('\r')))
    {
        return Err(PageError::Fallback("values with carriage returns"));
    }
    let shown = validate(state, &viewer, (&name, &webhook_uri, &status), policies).await?;
    if !shown.errors.is_empty() {
        // `PhabricatorApplicationTransactionValidationException`: the form
        // again with the posted values, nothing written.
        if !phabricator {
            let page = EditPage {
                name: name.unwrap_or_default(),
                webhook_uri: webhook_uri.unwrap_or_default(),
                status: status.unwrap_or_default(),
                view_policy: request
                    .str("policy.view")
                    .unwrap_or(&hook.view_policy)
                    .to_owned(),
                edit_policy: request
                    .str("policy.edit")
                    .unwrap_or(&hook.edit_policy)
                    .to_owned(),
                tags: crate::revision_edit::list(&request, "projectPHIDs"),
                errors: shown.errors,
                name_error: shown.name,
                uri_error: shown.uri,
                status_error: shown.status,
                ..modern_page(state, &viewer, &request.uri, &hook, &[])
            };
            return Ok(crate::style::unwritten(Page(page).into_response()));
        }
        let posted = |key: &str| {
            (
                crate::revision_edit::list(&request, key),
                crate::revision_edit::list(&request, &format!("{key}.initial")),
            )
        };
        let response = render_with_errors(
            state,
            &viewer,
            request.headers(),
            &hook,
            (name, webhook_uri, status),
            posted("projectPHIDs"),
            (shown, true),
        )
        .await?;
        return Ok(crate::style::unwritten(response));
    }
    // Fields Rust doesn't edit must keep their values.
    web_edit::check_kept_fields(&request, &[], &[("projectPHIDs", &tags)])?;
    let (Some(name), Some(webhook_uri), Some(status)) = (name, webhook_uri, status) else {
        return Err(PageError::Fallback("a form post without one of its fields"));
    };

    // Every value is valid: PHP saves the null policies of a post without
    // them and fails, the other fields changed or not (they have an
    // effect).
    if let Some(failure) = web_edit::null_policy_failure(policies, || {
        crate::error_pages::Controller::new(&super::search::HERALD_DIALOG, "/herald/")
            .with_crumb("Webhooks", Some("/herald/webhook/"))
    }) {
        return Err(failure);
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
    // `PhabricatorPolicyEditEngineExtension`'s fields come after the
    // engine's.
    let mut new_policies = [hook.view_policy.clone(), hook.edit_policy.clone()];
    for ((kind, old), (posted, new)) in [
        ("core:view-policy", &hook.view_policy),
        ("core:edit-policy", &hook.edit_policy),
    ]
    .into_iter()
    .zip(
        [policies.0, policies.1]
            .into_iter()
            .zip(new_policies.iter_mut()),
    ) {
        if let web_edit::PostedPolicy::Changed(policy) = posted {
            planned.push(Planned::new(WEBHOOK, kind, (json!(old), json!(policy))));
            policy.clone_into(new);
        }
    }
    if new_policies[0] != hook.view_policy
        && web_edit::has_files_to_scramble(state, &hook.phid).await?
    {
        // `scrambleFileSecrets()`.
        return Err(PageError::Fallback(
            "view policy changes scrambling file secrets",
        ));
    }
    if planned.is_empty() {
        return Err(PageError::Fallback("edits without effect"));
    }
    let [view_policy, edit_policy] = &new_policies;
    save(
        state,
        &viewer,
        &hook,
        planned,
        [&name, &webhook_uri, &status, view_policy, edit_policy],
    )
    .await
    .map_err(method_error)?;
    Ok(done(state, request, hook.id))
}

/// `HeraldCreateWebhooksCapability`, administrators by default.
const CAN_CREATE_WEBHOOKS: (&str, &str) = ("herald.webhooks", "admin");

/// `POST /herald/webhook/edit/`: the creation form's post, applied as
/// `HeraldWebhookEditor` does for `initializeNewWebhook()` (enabled, the
/// most open view policy, the viewer as the edit policy, a new HMAC key)
/// with `setContinueOnNoEffect(true)`: the `core:create` transaction, the
/// name and the URI (whose old values are null), the status unless it
/// stays enabled, and the posted policies (old values null for a new
/// object, so a missing one has no effect), each marked `core.create`
/// (and `core.default` for a policy the form started with). Viewers who
/// may not create webhooks (PHP's policy exception), the modern style's
/// form (gets) and validation errors (the Phabricator style shows the
/// form again), tags and workflow requests are left to PHP.
#[expect(
    clippy::too_many_lines,
    reason = "the creation's checks, validation and writes, in PHP's order"
)]
pub(crate) async fn create<S: WebState>(
    State(state): State<Arc<S>>,
    UsersOnly(viewer): UsersOnly,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    if !request.is_post()
        && (Style::from_headers(request.headers()) != Style::Phabricator || uri.query().is_some())
    {
        return Err(PageError::Fallback("the webhook creation form"));
    }
    if request.exists("__ajax__") || request.exists("__wflow__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    viewer
        .require_application(state, super::APPLICATION)
        .await?;
    let user = viewer.user.viewer();
    if !crate::favorites::has_application_capability(
        state,
        &user,
        super::APPLICATION,
        CAN_CREATE_WEBHOOKS,
    )
    .await?
    {
        // `requireCreateCapability()`: the policy exception of the edit
        // engine, whose PHID is its class name (an unknown object's
        // handle), on the capability's policy. Posts are PHP's.
        if request.is_post() {
            return Err(PageError::Fallback("viewers who can't create webhooks"));
        }
        let policy = phab_policy::ApplicationPolicies::from_config(state.config())
            .custom_policy(
                super::APPLICATION,
                phab_policy::Capability(CAN_CREATE_WEBHOOKS.0),
                CAN_CREATE_WEBHOOKS.1,
            )
            .to_owned();
        return Err(crate::error_pages::edit_rejection(
            state,
            &viewer,
            ("Unknown Object (????)", &policy),
            &[],
            crate::error_pages::Controller::new(&super::search::HERALD_DIALOG, "/herald/")
                .with_crumb("Webhooks", Some("/herald/webhook/")),
        )
        .await);
    }
    let default_view = if state.config().allow_public() {
        phab_policy::POLICY_PUBLIC
    } else {
        phab_policy::POLICY_USER
    };
    let default_edit = viewer.user.phid.to_string();
    let new_hook = Webhook {
        id: 0,
        phid: Phid::new(""),
        name: String::new(),
        webhook_uri: String::new(),
        view_policy: default_view.to_owned(),
        edit_policy: default_edit.clone(),
        status: "enabled".to_owned(),
        hmac_key: String::new(),
    };
    if !request.is_post() {
        // The creation form (`initializeNewWebhook()`'s values): its
        // fields marked required, no tags.
        let shown = Shown {
            errors: Vec::new(),
            name: None,
            uri: None,
            status: None,
            policies: [(None, false), (None, false)],
        };
        return render_with_errors(
            state,
            &viewer,
            request.headers(),
            &new_hook,
            (None, None, Some("enabled".to_owned())),
            (Vec::new(), Vec::new()),
            (shown, false),
        )
        .await;
    }
    if !request.bool("editEngine") || uri.query().is_some() {
        return Err(PageError::Fallback(
            "posts which aren't the creation form's",
        ));
    }
    web_edit::check_form_post(state, &viewer, &request)?;
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    if !crate::revision_edit::list(&request, "projectPHIDs").is_empty() {
        return Err(PageError::Fallback("tag or subscriber changes"));
    }
    let name = request.str("name").map(str::to_owned);
    let webhook_uri = request.str("uri").map(str::to_owned);
    let status = request.str("status").map(str::to_owned);
    if [&name, &webhook_uri, &status]
        .iter()
        .any(|value| value.as_ref().is_some_and(|value| value.contains('\r')))
    {
        return Err(PageError::Fallback("values with carriage returns"));
    }
    // A new object's policies are null before the edit: a posted one has
    // an effect, even the default.
    let policy = |key: &str| match request.str(key) {
        Some(policy) => web_edit::PostedPolicy::Changed(policy),
        None => web_edit::PostedPolicy::Missing,
    };
    let posted = (policy("policy.view"), policy("policy.edit"));
    let shown = validate(state, &viewer, (&name, &webhook_uri, &status), posted).await?;
    if !shown.errors.is_empty() {
        // The creation form again, in the Phabricator style.
        if Style::from_headers(request.headers()) != Style::Phabricator {
            return Err(PageError::Fallback("the creation form's errors"));
        }
        let posted_list = |key: &str| {
            (
                crate::revision_edit::list(&request, key),
                crate::revision_edit::list(&request, &format!("{key}.initial")),
            )
        };
        let response = render_with_errors(
            state,
            &viewer,
            request.headers(),
            &new_hook,
            (name, webhook_uri, status),
            posted_list("projectPHIDs"),
            (shown, true),
        )
        .await?;
        return Ok(crate::style::unwritten(response));
    }
    let (Some(name), Some(webhook_uri), Some(status)) = (name, webhook_uri, status) else {
        return Err(PageError::Fallback("a form post without one of its fields"));
    };
    let created = |mut planned: Planned, is_default: bool| {
        if is_default {
            planned
                .metadata
                .insert("core.default".to_owned(), json!(true));
        }
        planned
            .metadata
            .insert("core.create".to_owned(), json!(true));
        planned
    };
    let mut planned = vec![
        created(
            Planned::new(WEBHOOK, "core:create", (Value::Null, Value::Null)),
            false,
        ),
        created(
            Planned::new(WEBHOOK, "name", (Value::Null, json!(name))),
            false,
        ),
        created(
            Planned::new(WEBHOOK, "uri", (Value::Null, json!(webhook_uri))),
            false,
        ),
    ];
    if status != "enabled" {
        planned.push(created(
            Planned::new(WEBHOOK, "status", (json!("enabled"), json!(status))),
            false,
        ));
    }
    let mut policies = [default_view.to_owned(), default_edit.clone()];
    for ((kind, default), (index, posted)) in [
        ("core:view-policy", default_view),
        ("core:edit-policy", default_edit.as_str()),
    ]
    .into_iter()
    .zip([posted.0, posted.1].into_iter().enumerate())
    {
        if let web_edit::PostedPolicy::Changed(policy) = posted {
            planned.push(created(
                Planned::new(WEBHOOK, kind, (Value::Null, json!(policy))),
                policy == default,
            ));
            policy.clone_into(&mut policies[index]);
        }
    }
    let id = insert(
        state,
        &viewer,
        planned,
        [&name, &webhook_uri, &status, &policies[0], &policies[1]],
    )
    .await
    .map_err(method_error)?;
    Ok(done(state, request, id))
}

/// Inserts the new webhook (with a new HMAC key, `regenerateHMACKey()`),
/// its transactions and the publish task; returns its ID.
async fn insert<S: WebState>(
    state: &S,
    viewer: &WebUser,
    planned: Vec<Planned>,
    [name, webhook_uri, status, view_policy, edit_policy]: [&str; 5],
) -> Result<i64, MethodError> {
    let database = state.database();
    let now = state.now();
    let phid = Phid::generate(WEBHOOK, None).into_string();
    let mut publication = Publication::new(
        database,
        viewer.user.phid.as_str().to_owned(),
        phid.clone(),
        planned,
    )
    .await?;
    publication.content_source = WEB_SOURCE;
    publication.is_new_object = true;
    let mut transaction = database.pool().begin().await?;
    let insert = format!(
        "INSERT INTO {} (phid, name, webhookURI, viewPolicy, editPolicy, status, hmacKey, \
         dateCreated, dateModified) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        database.table("herald", "herald_webhook")
    );
    let inserted = phab_db::sqlx::query(&insert)
        .bind(&phid)
        .bind(name)
        .bind(webhook_uri)
        .bind(view_policy)
        .bind(edit_policy)
        .bind(status)
        .bind(phab_core::random::random_characters(32))
        .bind(now)
        .bind(now)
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
    i64::try_from(inserted.last_insert_id()).map_err(MethodError::internal)
}

/// What the form shows after the validation errors of a post: the
/// messages, in PHP's order (the name, status and URI transactions, then
/// the policies), the short messages of the fields, and the posted
/// policies with whether each is refused.
struct Shown {
    errors: Vec<String>,
    name: Option<&'static str>,
    uri: Option<&'static str>,
    status: Option<&'static str>,
    policies: [(Option<String>, bool); 2],
}

/// `validateTransactions()` of the posted values: the name and URI
/// (`isEmptyTextTransaction()`, then their lengths and the URI's
/// `requireValidRemoteURIForFetch()`), the status, then the changed
/// policies (`validatePolicyTransaction()`).
async fn validate<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (name, webhook_uri, status): (&Option<String>, &Option<String>, &Option<String>),
    policies: (web_edit::PostedPolicy<'_>, web_edit::PostedPolicy<'_>),
) -> Result<Shown, PageError> {
    let mut shown = Shown {
        errors: Vec::new(),
        name: None,
        uri: None,
        status: None,
        policies: [(None, false), (None, false)],
    };
    match name.as_deref() {
        None | Some("") => {
            shown.errors.push("Webhooks must have a name.".to_owned());
            shown.name = Some("Required");
        }
        Some(name) if name.len() > NAME_LENGTH => {
            return Err(PageError::Fallback("values PHP refuses"));
        }
        Some(_) => {}
    }
    let status_value = status.as_deref().unwrap_or_default();
    if !STATUSES.iter().any(|(key, _)| *key == status_value) {
        shown.errors.push(format!(
            "Webhook status \"{status_value}\" is not valid. Valid statuses are: firehose, \
             enabled, disabled."
        ));
        shown.status = Some("Invalid");
    }
    match webhook_uri.as_deref() {
        None | Some("") => {
            shown.errors.push("Webhooks must have a URI.".to_owned());
            shown.uri = Some("Required");
        }
        Some(uri) if uri.len() > URI_LENGTH => {
            return Err(PageError::Fallback("values PHP refuses"));
        }
        Some(uri) => {
            let error = phab_app_harbormaster::engine::remote_uri_error(state.config(), uri)
                .await
                .map_err(|_| PageError::Fallback("URIs Rust doesn't check as PHP"))?;
            if let Some(error) = error {
                shown.errors.push(error);
                shown.uri = Some("Invalid");
            }
        }
    }
    for (index, (posted, capability, name)) in [
        (policies.0, phab_policy::Capability::VIEW, "view"),
        (policies.1, phab_policy::Capability::EDIT, "edit"),
    ]
    .into_iter()
    .enumerate()
    {
        // Webhooks have no automatic capabilities.
        if let web_edit::PostedPolicy::Changed(policy) = posted {
            let excluded =
                web_edit::forced_policy_excludes(state, viewer, capability, policy).await?;
            if excluded {
                shown.errors.push(web_edit::excluded_policy_message(name));
            }
            shown.policies[index] = (Some(policy.to_owned()), excluded);
        }
    }
    Ok(shown)
}

/// The form again after the post's validation errors, in the Phabricator
/// style: the posted values (a missing field is empty, a missing policy
/// the webhook's), the box's errors, the fields' short messages; no field
/// is marked required once the form is submitted (`submitted`). Not
/// submitted, the creation form as `GET` shows it.
#[allow(clippy::too_many_lines)]
async fn render_with_errors<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    hook: &Webhook,
    (name, webhook_uri, status): (Option<String>, Option<String>, Option<String>),
    (tags, tags_initial): (Vec<String>, Vec<String>),
    (shown, submitted): (Shown, bool),
) -> Result<Response, PageError> {
    use crate::phui::edit_page::{self, EditPage, with_error};

    // A new webhook (no ID) is the creation form's.
    let is_new = hook.id == 0;
    let stored = [hook.view_policy.as_str(), hook.edit_policy.as_str()];
    let posted = [
        shown.policies[0].0.as_deref().unwrap_or(stored[0]),
        shown.policies[1].0.as_deref().unwrap_or(stored[1]),
    ];
    let policies = if posted == stored {
        Policies::load(state, viewer, &stored, &[]).await?
    } else {
        Policies::load_submitted(state, viewer, (&stored, &posted), &[]).await?
    };
    let id = hook.id;
    let edit_uri = if is_new {
        format!("/policy/edit/type/{WEBHOOK}/")
    } else {
        format!("/policy/edit/object/{}/", hook.phid)
    };
    let mut controls = vec![
        with_error(
            Control::EditText {
                label: "Name".to_owned(),
                name: "name".to_owned(),
                value: name,
                required: !submitted,
                caption: None,
            },
            shown.name,
        ),
        with_error(
            Control::EditText {
                label: "URI".to_owned(),
                name: "uri".to_owned(),
                value: webhook_uri,
                required: !submitted,
                caption: None,
            },
            shown.uri,
        ),
        with_error(
            Control::Select {
                label: "Status".to_owned(),
                name: "status".to_owned(),
                value: status,
                options: STATUSES
                    .iter()
                    .map(|(key, name)| ((*key).to_owned(), (*name).to_owned()))
                    .collect(),
            },
            shown.status,
        ),
    ];
    for ((label, key, capability), (value, (_, refused))) in [
        ("Visible To", "policy.view", "view"),
        ("Editable By", "policy.edit", "edit"),
    ]
    .into_iter()
    .zip(posted.into_iter().zip(shown.policies.iter()))
    {
        controls.push(with_error(
            Control::Policy {
                label: label.to_owned(),
                name: key.to_owned(),
                value: value.to_owned(),
                capability: capability.to_owned(),
                groups: policies.groups(capability, value)?,
                edit_uri: edit_uri.clone(),
            },
            refused.then_some("Invalid"),
        ));
    }
    let tag_tokens = crate::revision_edit_page::tokens(state, viewer, &tags).await?;
    controls.push(Control::EditTokenizer {
        label: "Tags".to_owned(),
        name: "projectPHIDs".to_owned(),
        datasource: "PhabricatorProjectDatasource".to_owned(),
        placeholder: "Type a project name...".to_owned(),
        tokens: tag_tokens,
        limit: None,
        initial: tags_initial,
    });
    let (title, crumbs, action, submit, cancel_uri) = if is_new {
        let mut crumbs = edit_crumbs(id);
        crumbs.truncate(2);
        crumbs.push(Crumb {
            name: "Create Webhook".to_owned(),
            href: None,
            icon: None,
        });
        (
            "Create Webhook".to_owned(),
            crumbs,
            "/herald/webhook/edit/".to_owned(),
            "Create Webhook",
            "/herald/webhook/".to_owned(),
        )
    } else {
        (
            format!("Edit Webhook: {}", hook.name),
            edit_crumbs(id),
            format!("/herald/webhook/edit/{id}/"),
            "Save Changes",
            format!("/herald/webhook/view/{id}/"),
        )
    };
    controls.push(Control::SubmitCancel {
        value: submit.to_owned(),
        cancel_uri,
    });
    let edit = EditPage {
        title,
        application: &HERALD,
        required: &[],
        crumbs,
        application_menu: ENGINE.navigation(None),
        configure: None,
        action,
        hidden: Vec::new(),
        controls,
        errors: shown.errors,
    };
    edit_page::render(state, viewer, headers, edit).await
}

/// The crumbs of the edit form: Herald, "Webhooks", "Edit Webhook" and
/// "Edit".
fn edit_crumbs(id: i64) -> Vec<Crumb> {
    vec![
        Crumb {
            name: HERALD.name.to_owned(),
            href: Some("/herald/".to_owned()),
            icon: Some(HERALD.icon.to_owned()),
        },
        Crumb {
            name: "Webhooks".to_owned(),
            href: Some("/herald/webhook/".to_owned()),
            icon: None,
        },
        Crumb {
            name: "Edit Webhook".to_owned(),
            href: Some(format!("/herald/webhook/view/{id}/")),
            icon: None,
        },
        Crumb {
            name: "Edit".to_owned(),
            href: None,
            icon: None,
        },
    ]
}

/// The form, in the viewer's style.
async fn form_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    hook: &Webhook,
    tags: Vec<Phid>,
) -> Result<Response, PageError> {
    let uri = &request.uri;
    if Style::from_headers(request.headers()) == Style::Phabricator {
        if uri.query().is_some() {
            return Err(PageError::Fallback("edit forms with parameters"));
        }
        return render_phabricator(state, viewer, request.headers(), hook, &tags).await;
    }
    Ok(Page(modern_page(state, viewer, uri, hook, &tags)).into_response())
}

/// The modern form of `hook`, with its values.
fn modern_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    uri: &Uri,
    hook: &Webhook,
    tags: &[Phid],
) -> EditPage {
    EditPage {
        shell: Shell::for_user(state.config(), viewer, "Edit Webhook", current(uri)),
        id: hook.id,
        hook_name: hook.name.clone(),
        name: hook.name.clone(),
        webhook_uri: hook.webhook_uri.clone(),
        status: hook.status.clone(),
        statuses: &STATUSES,
        view_policy: hook.view_policy.clone(),
        edit_policy: hook.edit_policy.clone(),
        tags: tags.iter().map(ToString::to_string).collect(),
        errors: Vec::new(),
        name_error: None,
        uri_error: None,
        status_error: None,
    }
}

/// `GET /herald/webhook/edit/<id>/` in the Phabricator style:
/// `buildEditResponse()` of an engine which isn't configurable (no
/// "Configure Form" menu), its form in a box without a page header, under
/// the Herald, "Webhooks", "Edit Webhook" and "Edit" crumbs.
async fn render_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    hook: &Webhook,
    tags: &[Phid],
) -> Result<Response, PageError> {
    let policies = Policies::load(
        state,
        viewer,
        &[hook.view_policy.as_str(), hook.edit_policy.as_str()],
        &[],
    )
    .await?;
    let view_groups = policies.groups("view", &hook.view_policy)?;
    let edit_groups = policies.groups("edit", &hook.edit_policy)?;
    let tag_values: Vec<String> = tags.iter().map(ToString::to_string).collect();
    let tag_tokens = crate::revision_edit_page::tokens(state, viewer, &tag_values).await?;
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    let id = hook.id;
    let controls = form_controls(hook, (view_groups, edit_groups), tag_tokens, tag_values);
    let heading = format!("Edit Webhook: {}", hook.name);
    let mut form_box = ObjectBox::new();
    form_box.header = Some(Header::new(heading.clone()));
    form_box.background = Some("phui-box-white-config".to_owned());
    let user_name = viewer.user.user_name.clone();
    let csrf = viewer.csrf_token.clone();
    let action = format!("/herald/webhook/edit/{id}/");
    form_box.children = Box::new(move |resources: &mut Resources| {
        crate::phui::form::form_view_with(
            resources,
            &csrf,
            &user_name,
            Some(&action),
            &[("editEngine", "true")],
            &controls,
        )
    });
    let footer = form_box.render(&mut resources);
    let body = crate::phui::views::two_column_without_header(&mut resources, &footer);
    let page = page::Page {
        title: heading,
        application: &HERALD,
        crumb_actions: Vec::new(),
        crumbs: edit_crumbs(id),
        crumbs_border: true,
        nav: None,
        application_menu: ENGINE.navigation(None),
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

/// The controls of the edit form: the fields, then its buttons.
fn form_controls(
    hook: &Webhook,
    (view_groups, edit_groups): (PolicyGroups, PolicyGroups),
    tag_tokens: Vec<crate::phui::form::Token>,
    tag_values: Vec<String>,
) -> Vec<Control> {
    let id = hook.id;
    vec![
        Control::EditText {
            label: "Name".to_owned(),
            name: "name".to_owned(),
            value: Some(hook.name.clone()),
            required: true,
            caption: None,
        },
        Control::EditText {
            label: "URI".to_owned(),
            name: "uri".to_owned(),
            value: Some(hook.webhook_uri.clone()),
            required: true,
            caption: None,
        },
        Control::Select {
            label: "Status".to_owned(),
            name: "status".to_owned(),
            value: Some(hook.status.clone()),
            options: STATUSES
                .iter()
                .map(|(key, name)| ((*key).to_owned(), (*name).to_owned()))
                .collect(),
        },
        Control::Policy {
            label: "Visible To".to_owned(),
            name: "policy.view".to_owned(),
            value: hook.view_policy.clone(),
            capability: "view".to_owned(),
            groups: view_groups,
            edit_uri: format!("/policy/edit/object/{}/", hook.phid),
        },
        Control::Policy {
            label: "Editable By".to_owned(),
            name: "policy.edit".to_owned(),
            value: hook.edit_policy.clone(),
            capability: "edit".to_owned(),
            groups: edit_groups,
            edit_uri: format!("/policy/edit/object/{}/", hook.phid),
        },
        Control::EditTokenizer {
            label: "Tags".to_owned(),
            name: "projectPHIDs".to_owned(),
            datasource: "PhabricatorProjectDatasource".to_owned(),
            placeholder: "Type a project name...".to_owned(),
            tokens: tag_tokens,
            limit: None,
            initial: tag_values,
        },
        Control::SubmitCancel {
            value: "Save Changes".to_owned(),
            cancel_uri: format!("/herald/webhook/view/{id}/"),
        },
    ]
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
    [name, webhook_uri, status, view_policy, edit_policy]: [&str; 5],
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
        "UPDATE {} SET name = ?, webhookURI = ?, status = ?, viewPolicy = ?, editPolicy = ?, \
         dateModified = ? WHERE id = ?",
        database.table("herald", "herald_webhook")
    );
    phab_db::sqlx::query(&update)
        .bind(name)
        .bind(webhook_uri)
        .bind(status)
        .bind(view_policy)
        .bind(edit_policy)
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
