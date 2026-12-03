//! The forms of Spaces: `/spaces/edit/<id>/` (`PhabricatorSpacesEditController`)
//! and `/spaces/{activate|archive}/<id>/` (`PhabricatorSpacesArchiveController`),
//! applied as `PhabricatorSpacesNamespaceEditor` does with
//! `setContinueOnNoEffect(true)` and a web content source: the space row
//! saved with its new name or archived flag, the transactions, and the
//! publish task (the editor sends no mail, publishes no feed story and
//! runs no Herald rules).
//!
//! The edit form posts the name, the description and both policies; Rust
//! saves renames and leaves the rest to PHP (`421`, before writing):
//! creating spaces (`/spaces/create/`, `/spaces/edit/`, which create the
//! default space first), description changes (remarkup, with its mentions
//! and files), policy changes and spaces with policies other than the
//! global ones, names PHP refuses (empty, too long), edits without effect
//! (PHP saves the space anyway), spaces the viewer can't edit (PHP raises
//! a policy exception), posts with invalid CSRF tokens, workflow requests
//! and read-only installs.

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

/// The policies Rust shows and keeps (`getGlobalPolicies()`).
const GLOBAL_POLICIES: [&str; 4] = ["public", "users", "admin", "no-one"];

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
    id: i64,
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
    let is_global = |policy: &str| GLOBAL_POLICIES.contains(&policy);
    if !is_global(&space.view_policy) || !is_global(&space.edit_policy) {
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
            id: space.id,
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
    let (_, is_form_post) = form_request(state, &viewer, (method, uri.clone(), headers, body))?;
    let cancel = format!("/S{}", space.id);
    if is_form_post {
        apply(state, &viewer, &space, Change::Archive(is_archive)).await?;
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
