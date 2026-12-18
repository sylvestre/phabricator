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
//! Left to PHP (`421`, before writing): creating webhooks
//! (`/herald/webhook/edit/`), edit actions, new policies Rust doesn't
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
use serde_json::json;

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
use crate::viewer::WebUser;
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
    tags: Vec<Phid>,
}

/// `GET|POST /herald/webhook/edit/<id>/`.
#[expect(
    clippy::too_many_lines,
    reason = "the engine's checks in PHP's order, then the transactions"
)]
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
    if !request.bool("editEngine") {
        // PHP shows the form again.
        return Err(PageError::Fallback("posts which aren't the edit form's"));
    }
    web_edit::check_form_post(state, &viewer, &request)?;
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }

    // Fields Rust doesn't edit must keep their values.
    web_edit::check_kept_fields(&request, &[], &[("projectPHIDs", &tags)])?;
    let policies = (
        web_edit::posted_policy(&request, "policy.view", &hook.view_policy),
        web_edit::posted_policy(&request, "policy.edit", &hook.edit_policy),
    );
    // `validatePolicyTransaction()` of the new policies (a missing one is
    // the webhook's own for it): webhooks have no automatic capabilities.
    for (posted, capability) in [
        (policies.0, phab_policy::Capability::VIEW),
        (policies.1, phab_policy::Capability::EDIT),
    ] {
        if let web_edit::PostedPolicy::Changed(policy) = posted {
            web_edit::check_forced_policy(state, &viewer, capability, policy).await?;
        }
    }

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
    Ok(Page(EditPage {
        shell: Shell::for_user(state.config(), viewer, "Edit Webhook", current(uri)),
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
    .into_response())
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
        crumbs: vec![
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
        ],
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
