//! The forms of Spaces: `/spaces/edit/<id>/` (`PhabricatorSpacesEditController`)
//! and `/spaces/{activate|archive}/<id>/` (`PhabricatorSpacesArchiveController`),
//! applied as `PhabricatorSpacesNamespaceEditor` does with
//! `setContinueOnNoEffect(true)` and a web content source: the space row
//! saved with its new name or archived flag, the transactions, and the
//! publish task (the editor sends no mail, publishes no feed story and
//! runs no Herald rules).
//!
//! The edit form posts the name, the description and both policies; Rust
//! saves renames, of spaces with global or custom policies, and leaves the
//! rest to PHP (`421`, before writing): description changes (remarkup,
//! with its mentions and files), policy changes and spaces with user or
//! project policies, names PHP refuses (empty, too long), edits without
//! effect (PHP saves the space anyway), spaces the viewer can't edit (PHP
//! raises a policy exception), posts with invalid CSRF tokens, workflow
//! requests of the edit form and read-only installs. The archive and
//! activate dialogs answer workflows too ([`crate::workflow`]).
//!
//! Creating a space (`/spaces/create/`, `/spaces/edit/`): the form, with
//! the application's default policies, and its post, the space and its
//! `spaces:name`, `core:view-policy`, `core:edit-policy` and, for the first
//! space, `spaces:default` transactions (the empty description has no
//! effect); each policy must keep its capability for the viewer
//! (`validatePolicyTransaction()`). Left to PHP: viewers without "Can
//! Create Spaces" (PHP's policy page), descriptions, names PHP refuses,
//! object policies, policies which don't exist or exclude the viewer
//! (PHP's validation errors), and what the edit form leaves to PHP.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_conduit::MethodError;
use phab_conduit::edit::{Planned, Publication};
use phab_core::PhidType;
use phab_db::editor::WEB_SOURCE;
use phab_policy::Capability;
use serde_json::{Value, json};

use super::spaces::{APPLICATION, Space, allowed, load};
use crate::error::PageError;
use crate::harbormaster::method_error;
use crate::login::request::LoginRequest;
use crate::project_edit::{self, PolicyField};
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorSpacesNamespacePHIDType::TYPECONST`.
const SPACE: PhidType = PhidType::new(*b"SPCE");

/// The byte length of `namespaceName` (`text255`).
const NAME_LENGTH: usize = 255;

/// The policies Rust shows and keeps (`getGlobalPolicies()`), with custom
/// ones.
const GLOBAL_POLICIES: [&str; 4] = ["public", "users", "admin", "no-one"];

/// Whether a space's policy is one the edit form keeps as Rust shows it.
fn is_shown(policy: &str) -> bool {
    GLOBAL_POLICIES.contains(&policy) || policy.starts_with("PHID-PLCY-")
}

/// `PhabricatorSpacesCapabilityCreateSpaces`, "admin" by default.
const CAN_CREATE: (&str, &str) = ("spaces.create", "admin");

/// `PhabricatorSpacesCapabilityDefaultView`, "users" by default.
const DEFAULT_VIEW: (&str, &str) = ("spaces.default.view", "users");

/// `PhabricatorSpacesCapabilityDefaultEdit`, "admin" by default.
const DEFAULT_EDIT: (&str, &str) = ("spaces.default.edit", "admin");

fn current(uri: &Uri) -> &str {
    uri.path_and_query().map_or("/", |path| path.as_str())
}

/// A transaction of the editor.
enum Change {
    /// `spaces:name`.
    Name(String),
    /// `spaces:archive`.
    Archive(bool),
}

/// The space `id` the viewer may edit: PHP answers 404 for spaces the
/// viewer can't see, and a policy exception for those they can't edit.
async fn editable<S: WebState>(state: &S, viewer: &WebUser, id: &str) -> Result<Space, PageError> {
    viewer.require_application(state, APPLICATION).await?;
    let id = super::parse_id(id)?;
    let space = load(state.database(), &format!("WHERE id = {id}"))
        .await?
        .pop()
        .ok_or(PageError::NotFound)?;
    let spaces = [space];
    if !allowed(state, viewer, &spaces, Capability::VIEW).await?[0] {
        return Err(PageError::NotFound);
    }
    if !allowed(state, viewer, &spaces, Capability::EDIT).await?[0] {
        return Err(PageError::Fallback("spaces the viewer can't edit"));
    }
    let [space] = spaces;
    Ok(space)
}

/// The request, with the checks every form makes: workflow requests go
/// to PHP, and a form post must have a valid CSRF token.
fn form_request<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (method, uri, headers, body): (Method, Uri, HeaderMap, Bytes),
) -> Result<(LoginRequest, bool), PageError> {
    let request = LoginRequest::new(method, uri, headers, &body);
    if request.exists("__ajax__") || request.exists("__wflow__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    let is_form_post =
        request.is_post() && request.exists("__form__") && !request.exists("__hisec__");
    if is_form_post {
        let token = request.str("__csrf__").unwrap_or_default();
        if !viewer.is_valid_csrf_token(token, state.now())? {
            return Err(PageError::Fallback("an invalid CSRF token"));
        }
    }
    Ok((request, is_form_post))
}

/// Applies `change` to `space` as the viewer: the row, the transaction
/// and the publish task.
async fn apply<S: WebState>(
    state: &S,
    viewer: &WebUser,
    space: &Space,
    change: Change,
) -> Result<(), PageError> {
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let (kind, old, new, column, value) = match change {
        Change::Name(name) => (
            "spaces:name",
            json!(space.name),
            json!(name),
            "namespaceName",
            Value::String(name),
        ),
        Change::Archive(archive) => {
            // `generateOldValue()`: the column as MySQL gives it, a string;
            // the controller's new value is an integer.
            let old = if space.is_archived { "1" } else { "0" };
            let new = i64::from(archive);
            if space.is_archived == archive {
                return Err(PageError::Fallback("edits without effect"));
            }
            (
                "spaces:archive",
                json!(old),
                json!(new),
                "isArchived",
                json!(new),
            )
        }
    };
    if old == new {
        return Err(PageError::Fallback("edits without effect"));
    }
    let database = state.database();
    let now = state.now();
    let write = async {
        let mut publication = Publication::new(
            database,
            viewer.user.phid.as_str().to_owned(),
            space.phid.as_str().to_owned(),
            vec![Planned::new(SPACE, kind, (old, new))],
        )
        .await?;
        publication.content_source = WEB_SOURCE;
        let mut transaction = database.pool().begin().await?;
        let update = format!(
            "UPDATE {} SET {column} = ?, dateModified = ? WHERE id = ?",
            database.table("spaces", "spaces_namespace")
        );
        let query = phab_db::sqlx::query(&update);
        let query = match &value {
            Value::String(text) => query.bind(text.clone()),
            other => query.bind(other.as_i64().unwrap_or_default()),
        };
        query
            .bind(now)
            .bind(space.id)
            .execute(&mut *transaction)
            .await
            .map_err(phab_db::DbError::from)?;
        let table = database.table("spaces", "spaces_namespacetransaction");
        publication
            .write_transactions(&mut transaction, &table, now)
            .await?;
        publication
            .schedule(&mut transaction, database, now)
            .await?;
        transaction.commit().await.map_err(phab_db::DbError::from)?;
        Ok::<(), MethodError>(())
    };
    write.await.map_err(method_error)
}

#[derive(Template)]
#[template(path = "spaces_edit.html")]
pub(crate) struct EditPage {
    shell: Shell,
    /// The space's ID; none when the form creates one.
    id: Option<i64>,
    /// Whether the form creates the default space.
    make_default: bool,
    name: String,
    description: String,
    policies: Vec<PolicyField>,
}

/// `GET|POST /spaces/edit/<id>/`.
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
    let space = editable(state, &viewer, &id).await?;
    if !is_shown(&space.view_policy) || !is_shown(&space.edit_policy) {
        return Err(PageError::Fallback("spaces with other policies"));
    }
    let (request, is_form_post) =
        form_request(state, &viewer, (method, uri.clone(), headers, body))?;
    if !is_form_post {
        let policies = project_edit::policy_controls(
            state,
            &viewer,
            None,
            vec![
                ("viewPolicy", "Visible To", space.view_policy.clone()),
                ("editPolicy", "Editable By", space.edit_policy.clone()),
            ],
        )
        .await?;
        return Ok(Page(EditPage {
            shell: Shell::for_user(state.config(), &viewer, "Edit Space", current(&uri)),
            id: Some(space.id),
            make_default: false,
            name: space.name.clone(),
            description: space.description.clone(),
            policies,
        })
        .into_response());
    }
    let unchanged = |key: &str, value: &str| {
        request
            .str(key)
            .is_some_and(|posted| posted == value && !posted.contains('\r'))
    };
    if !unchanged("description", &space.description)
        || !unchanged("viewPolicy", &space.view_policy)
        || !unchanged("editPolicy", &space.edit_policy)
    {
        return Err(PageError::Fallback("description and policy changes"));
    }
    let name = request.str("name").unwrap_or_default();
    if name.is_empty() || name.len() > NAME_LENGTH || name.contains('\r') {
        // PHP shows the form again with its error.
        return Err(PageError::Fallback("names PHP refuses"));
    }
    apply(state, &viewer, &space, Change::Name(name.to_owned())).await?;
    Ok(crate::diffusion::redirect(
        state.config(),
        &format!("/S{}", space.id),
    ))
}

/// `GET|POST /spaces/{activate|archive}/<id>/`.
pub(crate) async fn archive<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((action, id)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let is_archive = match action.as_str() {
        "archive" => true,
        "activate" => false,
        _ => return Err(PageError::NotFound),
    };
    let state = state.as_ref();
    let space = editable(state, &viewer, &id).await?;
    let cancel = format!("/S{}", space.id);
    let request = LoginRequest::new(method.clone(), uri.clone(), headers.clone(), &body);
    let workflow = crate::workflow::is_workflow(&request).then_some(request);
    let is_form_post = match &workflow {
        Some(request) => {
            let is_form_post = request.is_post() && request.exists("__form__");
            if is_form_post {
                crate::workflow::check_post(state, &viewer, request, true).await?;
            }
            is_form_post
        }
        None => form_request(state, &viewer, (method, uri.clone(), headers, body))?.1,
    };
    if is_form_post {
        apply(state, &viewer, &space, Change::Archive(is_archive)).await?;
        if let Some(request) = &workflow {
            return crate::workflow::redirect(state, &viewer, request, Some(&cancel)).await;
        }
        return Ok(crate::diffusion::redirect(state.config(), &cancel));
    }
    let (title, paragraphs, button) = if is_archive {
        (
            format!("Archive Space: {}", space.name),
            vec![
                "If you archive this Space, you will no longer be able to create new objects \
                 inside it.",
                "Existing objects in this Space will be hidden from query results by default.",
            ],
            "Archive Space",
        )
    } else {
        (
            format!("Activate Space: {}", space.name),
            vec![
                "If you activate this space, you will be able to create objects inside it \
                 again.",
                "Existing objects will no longer be hidden from query results.",
            ],
            "Activate Space",
        )
    };
    if let Some(request) = &workflow {
        // `newDialog()`: the request's path as the submit URI.
        let dialog = crate::phui::views::Dialog {
            title,
            submit_uri: Some(uri.path().to_owned()),
            paragraphs: paragraphs
                .into_iter()
                .map(crate::diff_html::escape)
                .collect(),
            submit: Some(button.to_owned()),
            cancel_uri: cancel,
            cancel_text: "Cancel".to_owned(),
            ..crate::phui::views::Dialog::default()
        };
        return crate::workflow::dialog(state, &viewer, request, &dialog).await;
    }
    Ok(project_edit::dialog_page(
        state,
        &viewer,
        &uri,
        (
            button,
            paragraphs.into_iter().map(str::to_owned).collect(),
            Some(button),
        ),
        Vec::new(),
        cancel,
    )
    .with_title(title)
    .into_response())
}

/// Whether the viewer keeps `capability` on a new space whose policy for it
/// is `policy` (`requireCapabilityWithForcedPolicy()`): global policies,
/// users, projects and custom policies which exist; the others are left to
/// PHP, as are policies which exclude the viewer (PHP's validation error).
async fn check_new_policy<S: WebState>(
    state: &S,
    viewer: &WebUser,
    capability: Capability,
    policy: &str,
) -> Result<(), PageError> {
    let config = state.config();
    let known = match policy {
        "users" | "admin" | "no-one" => true,
        "public" => config.allow_public(),
        _ => {
            let (database, table) = match phab_core::Phid::new(policy).phid_type() {
                PhidType::USER => ("user", "user"),
                PhidType::PROJECT => ("project", "project"),
                PhidType::POLICY => ("policy", "policy"),
                _ => return Err(PageError::Fallback("policies not ported")),
            };
            let handle = state.database();
            let sql = format!(
                "SELECT 1 FROM {} WHERE phid = ?",
                handle.table(database, table)
            );
            phab_db::sqlx::query(&sql)
                .bind(policy)
                .fetch_optional(handle.pool())
                .await
                .map_err(phab_db::DbError::from)?
                .is_some()
        }
    };
    if !known {
        return Err(PageError::Fallback("policies which don't exist"));
    }
    let subject = phab_policy::PolicySubject::new(None, phab_policy::ObjectKind::Other)
        .with_policy(capability, policy.to_owned());
    let viewer = viewer.user.viewer();
    let facts = phab_policy::loader::load_facts(
        state.database(),
        config,
        &viewer,
        &[&subject],
        &phab_policy::loader::NoExtendedObjects,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    let keeps = phab_policy::has_capability(&viewer, &subject, capability, &facts)
        .map_err(|error| PageError::Internal(Box::new(error)))?;
    if !keeps {
        return Err(PageError::Fallback("policies which exclude the viewer"));
    }
    Ok(())
}

/// The new space's row, its transactions and the publish task; returns
/// its ID.
async fn insert<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (name, view_policy, edit_policy): (&str, &str, &str),
    make_default: bool,
) -> Result<i64, PageError> {
    let database = state.database();
    let now = state.now();
    let phid = phab_core::Phid::generate(SPACE, None).into_string();
    let mut planned = vec![
        Planned::new(SPACE, "spaces:name", (Value::Null, json!(name))),
        Planned::new(SPACE, "core:view-policy", (Value::Null, json!(view_policy))),
        Planned::new(SPACE, "core:edit-policy", (Value::Null, json!(edit_policy))),
    ];
    if make_default {
        planned.push(Planned::new(
            SPACE,
            "spaces:default",
            (Value::Null, json!(1)),
        ));
    }
    let write = async {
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
        let sql = format!(
            "INSERT INTO {} (phid, namespaceName, viewPolicy, editPolicy, isDefaultNamespace, \
             description, isArchived, dateCreated, dateModified) VALUES (?, ?, ?, ?, ?, '', 0, ?, \
             ?)",
            database.table("spaces", "spaces_namespace")
        );
        let inserted = phab_db::sqlx::query(&sql)
            .bind(&phid)
            .bind(name)
            .bind(view_policy)
            .bind(edit_policy)
            .bind(make_default.then_some(1_i64))
            .bind(now)
            .bind(now)
            .execute(&mut *transaction)
            .await
            .map_err(phab_db::DbError::from)?;
        let table = database.table("spaces", "spaces_namespacetransaction");
        publication
            .write_transactions(&mut transaction, &table, now)
            .await?;
        publication
            .schedule(&mut transaction, database, now)
            .await?;
        transaction.commit().await.map_err(phab_db::DbError::from)?;
        i64::try_from(inserted.last_insert_id()).map_err(MethodError::internal)
    };
    write.await.map_err(method_error)
}

/// `GET|POST /spaces/create/` (and `/spaces/edit/`): creates a space, the
/// default one when there is none yet.
pub(crate) async fn create<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    let user = viewer.user.viewer();
    if !crate::favorites::has_application_capability(state, &user, APPLICATION, CAN_CREATE).await? {
        // PHP explains the capability.
        return Err(PageError::Fallback("viewers who may not create spaces"));
    }
    let (request, is_form_post) =
        form_request(state, &viewer, (method, uri.clone(), headers, body))?;
    let make_default = load(state.database(), "WHERE isDefaultNamespace = 1")
        .await?
        .is_empty();
    if !is_form_post {
        let applications = phab_policy::ApplicationPolicies::from_config(state.config());
        let default = |(capability, default): (&'static str, &'static str)| {
            applications
                .custom_policy(APPLICATION, Capability(capability), default)
                .to_owned()
        };
        let policies = project_edit::policy_controls(
            state,
            &viewer,
            None,
            vec![
                ("viewPolicy", "Visible To", default(DEFAULT_VIEW)),
                ("editPolicy", "Editable By", default(DEFAULT_EDIT)),
            ],
        )
        .await?;
        return Ok(Page(EditPage {
            shell: Shell::for_user(state.config(), &viewer, "Create Space", current(&uri)),
            id: None,
            make_default,
            name: String::new(),
            description: String::new(),
            policies,
        })
        .into_response());
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    if request.str("description") != Some("") {
        return Err(PageError::Fallback("descriptions"));
    }
    let name = request.str("name").unwrap_or_default();
    if name.is_empty() || name.len() > NAME_LENGTH || name.contains('\r') {
        // PHP shows the form again with its error.
        return Err(PageError::Fallback("names PHP refuses"));
    }
    let (Some(view_policy), Some(edit_policy)) =
        (request.str("viewPolicy"), request.str("editPolicy"))
    else {
        return Err(PageError::Fallback("a form post without its policies"));
    };
    check_new_policy(state, &viewer, Capability::VIEW, view_policy).await?;
    check_new_policy(state, &viewer, Capability::EDIT, edit_policy).await?;
    let id = insert(
        state,
        &viewer,
        (name, view_policy, edit_policy),
        make_default,
    )
    .await?;
    Ok(crate::diffusion::redirect(
        state.config(),
        &format!("/S{id}"),
    ))
}
