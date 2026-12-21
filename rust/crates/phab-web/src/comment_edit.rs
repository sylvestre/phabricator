//! The posts of the forms editing and removing a revision comment
//! (`/transactions/edit/<phid>/` and `/transactions/remove/<phid>/`,
//! `PhabricatorApplicationTransactionCommentEditor`): a new version of the
//! comment, which the transaction then points to, then the redirect to the
//! revision (`AphrontReloadResponse`).
//!
//! PHP's timelines open the forms as dialogs and post them as workflow
//! requests, answered with the dialog and, once saved, an empty
//! `AphrontAjaxResponse` ([`crate::workflow`]).
//!
//! A removed comment gets PHP's `Aphront400Response`, before the form's
//! checks. Administrators may remove anyone's comment. When the edit
//! implies a subscription (the viewer's implicit CC, the users the new
//! text mentions), the revision editor then applies those support
//! transactions (`getExpandedSupportTransactions()`), with Herald, mail and
//! feed ([`phab_app_differential::edit::plan_comment_support()`], planned
//! before anything is written).
//!
//! Left to PHP, before anything is written (421, replayed with the body):
//! multi-factor prompts (removals by users with a factor, edits of comments
//! signed with MFA), comments of transactions other than `core:comment`,
//! other users' comments whose edit policy isn't a user, emptied comments,
//! and texts with remarkup effects other than mentions of users
//! (references, files).

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;
use phab_app_differential::edit::{decode_attributes, encode_attributes};
use phab_app_differential::storage::Transaction;
use phab_core::{Phid, PhidType, php};
use phab_db::rows;

use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::{transactions, web_edit};

/// `PhabricatorWebContentSource`.
const WEB_SOURCE: &str = r#"{"source":"web","params":[]}"#;

/// `isDeleted` of a comment emptied by an edit, and of a removed one.
const EMPTIED: i64 = 1;
const REMOVED: i64 = 2;

fn database_error(error: phab_db::sqlx::Error) -> PageError {
    PageError::from(phab_db::DbError::from(error))
}

/// The checks of `validateEdit()` and `applyMFAChecks()` Rust makes, and
/// those which leave the edit to PHP.
async fn check<S: WebState>(
    state: &S,
    viewer: &WebUser,
    transaction: &Transaction,
    is_removal: bool,
) -> Result<(), PageError> {
    if transaction.transaction_type != "core:comment" {
        return Err(PageError::Fallback("comments of other transactions"));
    }
    // CAN_EDIT: the transaction's author. Administrators may remove
    // anyone's comments (`validateEdit()`).
    let admin_removal = is_removal && viewer.user.is_admin;
    if transaction.author_phid != viewer.user.phid && !admin_removal {
        let refused = transaction.edit_policy.starts_with("PHID-USER-")
            && transaction.edit_policy != viewer.user.phid.as_str();
        if !refused {
            return Err(PageError::Fallback("comments of other users"));
        }
        // `requireCapability()`, with the special rule of transactions.
        return Err(crate::error_pages::edit_rejection(
            state,
            viewer,
            ("Unknown Object (Transaction)", &transaction.edit_policy),
            &[
                "Transactions are visible to users that can see the object which was acted \
                 upon. Some transactions - in particular, comments - are editable by the \
                 transaction author.",
            ],
            crate::error_pages::Controller::new(&transactions::TRANSACTIONS_DIALOG, ""),
        )
        .await);
    }
    if transaction
        .metadata_value("core.mfa")
        .is_some_and(php::is_truthy)
    {
        return Err(PageError::Fallback("comments signed with MFA"));
    }
    if is_removal
        && phab_auth::user::is_enrolled_in_multi_factor(state.database(), &viewer.user.phid).await?
    {
        return Err(PageError::Fallback("a multi-factor prompt"));
    }
    Ok(())
}

/// `applyEdit()`: the new version of the comment and the transaction
/// pointing to it.
async fn apply<S: WebState>(
    state: &S,
    viewer: &WebUser,
    transaction: &Transaction,
    (text, is_deleted): (&str, i64),
) -> Result<(), PageError> {
    let database = state.database();
    let xactions = database.table("differential", "differential_transaction");
    let row = phab_db::sqlx::query(&format!(
        "SELECT commentVersion, oldValue, newValue, metadata FROM {xactions} WHERE phid = ?"
    ))
    .bind(transaction.phid.as_str())
    .fetch_one(database.pool())
    .await
    .map_err(database_error)?;
    // save() encodes the values again.
    if rows::text(&row, "oldValue")? != "null" || rows::text(&row, "newValue")? != "null" {
        return Err(PageError::Fallback("unusual comment transactions"));
    }
    let metadata = decode_attributes(&rows::text(&row, "metadata")?)
        .ok_or(PageError::Fallback("unusual transaction metadata"))?;
    let version = rows::int(&row, "commentVersion")? + 1;
    let actor = viewer.user.phid.as_str();
    let now = state.now();
    let comment_phid = Phid::generate(PhidType::TRANSACTION_COMMENT, None);
    let mut connection = database.pool().begin().await.map_err(database_error)?;
    phab_db::sqlx::query(&format!(
        "INSERT INTO {} (phid, transactionPHID, authorPHID, viewPolicy, editPolicy, \
         commentVersion, content, contentSource, isDeleted, dateCreated, dateModified, \
         revisionPHID, changesetID, isNewFile, lineNumber, lineLength, fixedState, hasReplies, \
         replyToCommentPHID, attributes) VALUES (?, ?, ?, 'public', ?, ?, ?, ?, ?, ?, ?, NULL, \
         NULL, 0, 0, 0, NULL, 0, NULL, '[]')",
        database.table("differential", "differential_transaction_comment")
    ))
    .bind(comment_phid.as_str())
    .bind(transaction.phid.as_str())
    .bind(actor)
    .bind(actor)
    .bind(version)
    .bind(text)
    .bind(WEB_SOURCE)
    .bind(is_deleted)
    .bind(now)
    .bind(now)
    .execute(&mut *connection)
    .await
    .map_err(database_error)?;
    phab_db::sqlx::query(&format!(
        "UPDATE {xactions} SET commentVersion = ?, commentPHID = ?, viewPolicy = 'public', \
         editPolicy = ?, metadata = ?, dateModified = ? WHERE phid = ?"
    ))
    .bind(version)
    .bind(comment_phid.as_str())
    .bind(actor)
    .bind(encode_attributes(metadata))
    .bind(now)
    .bind(transaction.phid.as_str())
    .execute(&mut *connection)
    .await
    .map_err(database_error)?;
    connection.commit().await.map_err(database_error)?;
    Ok(())
}

/// Loads the transaction and checks the post; `text` and `is_deleted` are
/// what the form saves.
async fn post_edit<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: LoginRequest,
    (phid, path): (&str, &str),
    removal: bool,
) -> Result<Response, PageError> {
    let workflow = crate::workflow::is_workflow(&request);
    // PHP loads the transaction first, and refuses to edit a removed
    // comment (`Aphront400Response`) before the form's checks.
    let (transaction, revision) = transactions::load(state, viewer, phid).await?;
    if !removal && transactions::comment_is_removed(state, &transaction).await? {
        if workflow {
            crate::workflow::resources(state, viewer, &request).await?;
        }
        return Ok(crate::style::unwritten(crate::flags::bad_request(
            state,
            request.headers(),
        )));
    }
    if workflow {
        if !request.exists("__form__") {
            // PHP's timelines open the dialog with a post.
            return transactions::comment_edit_dialog(
                state,
                viewer,
                &request,
                (phid, path),
                removal,
            )
            .await;
        }
        crate::workflow::check_post(state, viewer, &request, true).await?;
    } else {
        web_edit::check_form_post(state, viewer, &request)?;
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    // A comment emptied by an edit goes to PHP.
    let old = transactions::current_comment(state, viewer, &transaction).await?;
    let (text, is_deleted) = if removal {
        (String::new(), REMOVED)
    } else {
        let text = request.str("text").unwrap_or_default().to_owned();
        let is_deleted = if text.is_empty() { EMPTIED } else { 0 };
        (text, is_deleted)
    };
    check(state, viewer, &transaction, removal).await?;
    // The support transactions, planned before anything is written.
    let api_context = web_edit::context(state);
    let mut params = serde_json::Map::new();
    params.insert(
        "objectIdentifier".to_owned(),
        serde_json::json!(format!("D{}", revision.id)),
    );
    params.insert("transactions".to_owned(), serde_json::json!([]));
    let api = web_edit::request(state, &api_context, viewer, params);
    let support = phab_app_differential::edit::plan_comment_support(&api, (&old.content, &text))
        .await
        .map_err(web_edit::editor_error)?;
    apply(state, viewer, &transaction, (&text, is_deleted)).await?;
    if let Some(support) = support {
        phab_app_differential::edit::write_comment_support(&api, support)
            .await
            .map_err(web_edit::editor_error)?;
    }
    if workflow {
        // `AphrontAjaxResponse` of `array()`: the timeline reloads.
        return crate::workflow::payload(state, viewer, &request, serde_json::json!([])).await;
    }
    Ok(request.redirect(state.config(), &format!("/D{}", revision.id)))
}

/// `POST /transactions/edit/<phid>/`.
pub(crate) async fn edit<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(phid): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let path = uri.path().to_owned();
    let request = LoginRequest::new(method, uri, headers, &body);
    post_edit(state.as_ref(), &viewer, request, (&phid, &path), false).await
}

/// `POST /transactions/remove/<phid>/`.
pub(crate) async fn remove<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(phid): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let path = uri.path().to_owned();
    let request = LoginRequest::new(method, uri, headers, &body);
    post_edit(state.as_ref(), &viewer, request, (&phid, &path), true).await
}
