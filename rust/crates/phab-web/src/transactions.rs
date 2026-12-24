//! `/transactions/detail/<phid>/`, `/transactions/history/<phid>/` and
//! the other pages of a transaction's comment
//! (`PhabricatorApplicationTransactionDetailController` and the
//! `...Comment*Controller`s): the change details of a transaction, the
//! versions of its comment, its raw text, its quote for a comment form, and
//! the forms editing and removing it, as pages for the links of mail; and
//! `/transactions/{old|new}/<phid>/`, the rules of the custom policy a
//! policy transaction changed.
//!
//! In the Phabricator style, each is PHP's dialog as a page
//! (`PhabricatorController::willSendResponse()`), under the transactions'
//! application crumb; the history's timeline is the revision timeline's
//! (`revision_view::timeline::comment_history()`).
//!
//! PHP's pages open these as dialogs (Ajax requests), which stay with PHP,
//! as do transactions of objects other than revisions, change details of
//! transactions other than summary and test plan edits, removed or deleted
//! comments, comments signed with MFA, the histories of inline comments,
//! requests with parameters in the Phabricator style, and the posts
//! editing or removing a comment.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_differential::storage::{self, Revision, Transaction};
use phab_core::Phid;
use phab_remarkup::Mode;
use serde_json::Value;

use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::views::{Crumb, Dialog};
use crate::project_edit::DialogPage;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::{harbormaster, remarkup, time};

/// `PhabricatorDifferentialApplication`.
const DIFFERENTIAL: &str = "PhabricatorDifferentialApplication";

#[derive(Template)]
#[template(path = "transaction_detail.html")]
pub(crate) struct DetailPage {
    shell: Shell,
    revision_uri: String,
    revision_name: String,
    old_text: String,
    new_text: String,
}

/// A version of the comment.
pub(crate) struct Version {
    number: i64,
    date: String,
    html: String,
}

#[derive(Template)]
#[template(path = "transaction_history.html")]
pub(crate) struct HistoryPage {
    shell: Shell,
    revision_uri: String,
    revision_name: String,
    versions: Vec<Version>,
}

/// A request from a PHP page's dialog workflow.
pub(crate) fn is_ajax(query: Option<&str>) -> bool {
    form_urlencoded::parse(query.unwrap_or("").as_bytes())
        .any(|(key, _)| key == "__ajax__" || key == "__dialog__")
}

/// The request of a transaction dialog, when it is a workflow request:
/// PHP's timelines open these dialogs with `JX.Workflow` (a post of
/// `__wflow__`, `__ajax__` and `__metablock__`), and PHP answers them with
/// the dialog alone ([`crate::workflow`]); mail links to the pages.
pub(crate) fn workflow_request(
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: &Bytes,
) -> Option<LoginRequest> {
    let request = LoginRequest::new(method, uri, headers, body);
    (crate::workflow::is_workflow(&request) || request.exists("__dialog__")).then_some(request)
}

/// A refusal answering a workflow request (`request`): PHP's 404 page and
/// its policy exception's dialog, in the Phabricator style, are Rust's
/// ([`crate::error_pages::workflow_result()`]); PHP answers the others
/// (policies Rust doesn't explain, 400s, the modern style).
pub(crate) fn in_workflow(request: &LoginRequest, error: PageError) -> PageError {
    match error {
        PageError::PolicyDenied | PageError::BadRequest(_) => {
            PageError::Fallback("the refusals of a transaction dialog")
        }
        other => crate::error_pages::workflow_result(
            Some(crate::style::Style::from_headers(request.headers())),
            Err(other),
        )
        .err()
        .unwrap_or(PageError::Fallback("the refusals of a transaction dialog")),
    }
}

/// A logged-out visitor of a public install (the controllers which
/// `shouldAllowPublic()`: details, raw comments, histories and policy
/// rules): their dialogs and the pages of the Phabricator style, as for
/// users; the modern style is PHP's.
fn visitor_style(viewer: &WebUser, style: crate::style::Style) -> Result<(), PageError> {
    if viewer.is_anonymous() && style != crate::style::Style::Phabricator {
        return Err(PageError::Fallback("logged out"));
    }
    Ok(())
}

/// Posts which aren't workflow requests: PHP renders them as the pages,
/// which Rust only draws for `GET`.
fn require_get(method: &Method) -> Result<(), PageError> {
    if method == Method::POST {
        return Err(PageError::Fallback("posts which aren't workflow requests"));
    }
    Ok(())
}

/// The revision transaction with this PHID and its revision, as the
/// viewer sees them (`PhabricatorObjectQuery`).
pub(crate) async fn load<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &str,
) -> Result<(Transaction, Revision), PageError> {
    load_in(state, viewer, phid, || {
        crate::error_pages::Controller::new(&TRANSACTIONS_DIALOG, "")
    })
    .await
}

/// [`load()`] for `controller`, which raises the policy exception of a
/// revision the viewer can't see.
pub(crate) async fn load_in<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &str,
    controller: impl FnOnce() -> crate::error_pages::Controller,
) -> Result<(Transaction, Revision), PageError> {
    if !phid.starts_with("PHID-XACT-DREV-") {
        return Err(PageError::Fallback("a transaction of an object not ported"));
    }
    viewer.require_application(state, DIFFERENTIAL).await?;
    let database = state.database();
    let internal = |error: storage::VisibilityError| PageError::Internal(Box::new(error));
    let (transaction, _) = storage::load_transaction(database, &Phid::new(phid))
        .await?
        .ok_or(PageError::NotFound)?;
    let as_viewer = viewer.user.viewer();
    let revision =
        storage::load_revisions(database, std::slice::from_ref(&transaction.object_phid))
            .await?
            .pop()
            .ok_or(PageError::NotFound)?;
    // The transaction query loads its object, which raises the policy
    // exception.
    let revision =
        crate::revision::visible_or_rejected(state, viewer, revision, controller).await?;
    let visible = storage::visible_subjects(
        database,
        state.config(),
        &as_viewer,
        &[transaction.subject()],
        state.now(),
    )
    .await
    .map_err(internal)?;
    if visible.first() != Some(&true) {
        return Err(PageError::NotFound);
    }
    Ok((transaction, revision))
}

/// `PhabricatorTransactionsApplication`, as the chrome of its dialogs'
/// pages, whose titles name no application.
pub(crate) const TRANSACTIONS_DIALOG: crate::phui::page::Application =
    crate::phui::page::Application {
        class: "PhabricatorTransactionsApplication",
        name: "",
        icon: "fa-puzzle-piece",
        glyph: "",
        searchable: false,
        help: &[],
    };

/// The crumbs of the comment dialogs' pages: the application's, a `span`
/// (it has no URI).
fn transactions_crumbs() -> Vec<crate::phui::views::Crumb> {
    vec![crate::phui::views::Crumb {
        name: "Transactions".to_owned(),
        href: Some(String::new()),
        icon: Some(TRANSACTIONS_DIALOG.icon.to_owned()),
    }]
}

/// The request of a comment dialog's page in the Phabricator style: a
/// plain `GET` without parameters, or PHP's.
fn plain_request(query: Option<&str>) -> Result<(), PageError> {
    if let Some(reason) = crate::phui::page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("query parameters"));
    }
    Ok(())
}

/// A dialog of the transactions' controllers: the workflow answer to
/// `workflow`, else the dialog as a page under `crumbs`, in the chrome of
/// the transactions' application.
async fn answer_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (headers, workflow): (&HeaderMap, Option<&LoginRequest>),
    dialog: &Dialog,
    crumbs: Vec<Crumb>,
) -> Result<Response, PageError> {
    match workflow {
        Some(request) => crate::workflow::dialog(state, viewer, request, dialog).await,
        None => {
            crate::revision_edit_page::application_dialog_page(
                state,
                viewer,
                headers,
                dialog,
                (&TRANSACTIONS_DIALOG, crumbs),
            )
            .await
        }
    }
}

/// A comment dialog: [`answer_dialog()`] under the application's crumb.
async fn comment_dialog_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (headers, workflow): (&HeaderMap, Option<&LoginRequest>),
    dialog: &Dialog,
) -> Result<Response, PageError> {
    answer_dialog(
        state,
        viewer,
        (headers, workflow),
        dialog,
        transactions_crumbs(),
    )
    .await
}

/// `GET /transactions/edit/<phid>/` in the Phabricator style
/// (`...CommentEditController`): the dialog with the full width form of
/// the comment's remarkup control, as a page. Comments signed with MFA
/// (whose dialog warns first) go to PHP.
async fn edit_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (headers, workflow): (&HeaderMap, Option<&LoginRequest>),
    (phid, path): (&str, &str),
) -> Result<Response, PageError> {
    use crate::phui::form::{self, Control};
    use crate::phui::views::{Dialog, LazyHtml};
    let (transaction, revision) = load(state, viewer, phid).await?;
    let comment = match shown_comment(state, viewer, (headers, workflow), &transaction).await? {
        Ok(comment) => comment,
        Err(response) => return Ok(response),
    };
    if transaction
        .metadata_value("core.mfa")
        .is_some_and(phab_core::php::is_truthy)
    {
        return Err(PageError::Fallback("a comment signed with MFA"));
    }
    let chunk_threshold = phab_app_files::storage::Engines::from_config(state.config())
        .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?
        .chunk_threshold();
    let controls = vec![Control::Remarkup {
        label: String::new(),
        name: "text".to_owned(),
        value: comment.content,
        required: false,
        chunk_threshold,
    }];
    let user_name = viewer.user.user_name.clone();
    let dialog = Dialog {
        title: "Edit Comment".to_owned(),
        submit_uri: Some(path.to_owned()),
        children: Some(LazyHtml(Arc::new(move |resources| {
            form::full_width_layout_view(resources, &user_name, &controls)
        }))),
        submit: Some("Save Changes".to_owned()),
        cancel_uri: format!("/D{}", revision.id),
        cancel_text: "Cancel".to_owned(),
        ..Dialog::default()
    };
    comment_dialog_page(state, viewer, (headers, workflow), &dialog).await
}

/// `GET /transactions/remove/<phid>/` in the Phabricator style
/// (`...CommentRemoveController`): the confirmation, as a page.
async fn remove_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (headers, workflow): (&HeaderMap, Option<&LoginRequest>),
    (phid, path): (&str, &str),
) -> Result<Response, PageError> {
    use crate::phui::views::Dialog;
    let (transaction, revision) = load(state, viewer, phid).await?;
    if let Err(response) = shown_comment(state, viewer, (headers, workflow), &transaction).await? {
        return Ok(response);
    }
    let dialog = Dialog {
        title: "Remove Comment".to_owned(),
        submit_uri: Some(path.to_owned()),
        paragraphs: vec![
            "Removing a comment prevents anyone (including you) from reading it. Removing a \
             comment also hides the comment&#039;s edit history and prevents it from being \
             edited."
                .to_owned(),
            "Really remove this comment?".to_owned(),
        ],
        submit: Some("Remove Comment".to_owned()),
        cancel_uri: format!("/D{}", revision.id),
        cancel_text: "Cancel".to_owned(),
        ..Dialog::default()
    };
    comment_dialog_page(state, viewer, (headers, workflow), &dialog).await
}

/// `GET /transactions/raw/<phid>/` in the Phabricator style
/// (`...CommentRawController`): the `AphrontDialogView` (without a submit
/// URI) of the comment's text in a read only text area, as a page.
async fn raw_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (headers, workflow): (&HeaderMap, Option<&LoginRequest>),
    phid: &str,
) -> Result<Response, PageError> {
    use crate::phui::form::{self, Control};
    use crate::phui::views::{Dialog, LazyHtml};
    let (transaction, revision) = load(state, viewer, phid).await?;
    let comment = match shown_comment(state, viewer, (headers, workflow), &transaction).await? {
        Ok(comment) => comment,
        Err(response) => return Ok(response),
    };
    let controls = vec![Control::TextArea {
        label: String::new(),
        name: None,
        value: comment.content,
        height: None,
        read_only: true,
        sigil: None,
    }];
    let user_name = viewer.user.user_name.clone();
    let dialog = Dialog {
        title: "Raw Comment".to_owned(),
        // `getStr('anchor')`: the pages' requests have none.
        hidden: vec![(
            "anchor".to_owned(),
            workflow.and_then(|request| request.str("anchor").map(str::to_owned)),
        )],
        children: Some(LazyHtml(Arc::new(move |resources| {
            form::full_width_layout_view(resources, &user_name, &controls)
        }))),
        cancel_uri: format!("/D{}", revision.id),
        cancel_text: "Cancel".to_owned(),
        ..Dialog::default()
    };
    comment_dialog_page(state, viewer, (headers, workflow), &dialog).await
}

/// `GET /transactions/history/<phid>/` in the Phabricator style
/// (`...CommentHistoryController`): the `AphrontDialogView` (full width,
/// flush, without a submit URI) of the comment's versions as a timeline
/// (`revision_view::timeline::comment_history()`), as a page.
async fn history_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (headers, workflow): (&HeaderMap, Option<&LoginRequest>),
    phid: &str,
) -> Result<Response, PageError> {
    use crate::phui::views::{Dialog, LazyHtml};
    let (transaction, revision) = load(state, viewer, phid).await?;
    let version = current_version(state, &transaction).await?;
    let is_deleted = version.is_deleted;
    // A comment the viewer can't see is a 404 first, as PHP attaches only
    // visible comments; an emptied comment (`isDeleted` 1) has its
    // history; a removed one (2) gets `Aphront400Response`.
    visible_comment(state, viewer, version).await?;
    if is_deleted && comment_is_removed(state, &transaction).await? {
        if let Some(request) = workflow {
            crate::workflow::resources(state, viewer, request).await?;
        }
        return Ok(crate::flags::bad_request(state, headers));
    }
    let history = crate::revision_view::timeline::comment_history(
        state,
        viewer,
        &revision,
        &transaction.phid,
    )
    .await?;
    let chrome = crate::phui::page::Chrome::load(state, viewer, headers).await?;
    // The timeline renders inside the dialog, after its buttons: rendered
    // once first, so that what it can't render goes to PHP.
    history.render(&mut crate::phui::Resources::new(0), &chrome)?;
    let dialog = Dialog {
        title: "Comment History".to_owned(),
        width_full: true,
        flush: true,
        children: Some(LazyHtml(Arc::new(move |resources| {
            history.render(resources, &chrome).unwrap_or_default()
        }))),
        cancel_uri: format!("/D{}", revision.id),
        cancel_text: "Cancel".to_owned(),
        ..Dialog::default()
    };
    comment_dialog_page(state, viewer, (headers, workflow), &dialog).await
}

/// What the "Change Details" dialog of a transaction shows: the old and
/// new texts (`PhabricatorApplicationTransactionTextDiffDetailView`), and
/// the object's handle, its URI and name.
struct ChangeDetail {
    old: String,
    new: String,
    object_uri: String,
    object_name: String,
}

/// `PhutilJSON::encodeFormatted()` of a transaction value, as
/// `PhabricatorApplicationTransactionJSONDiffDetailView` shows it: every
/// array prints as an object at the top level, and what PHP's `empty()`
/// takes for empty as `{}`.
fn json_detail_text(value: &Value) -> Result<String, PageError> {
    use serde_json::Map;
    let map = match value {
        Value::Object(map) => map.clone(),
        Value::Array(list) => list
            .iter()
            .enumerate()
            .map(|(index, value)| (index.to_string(), value.clone()))
            .collect(),
        Value::Null | Value::Bool(false) => Map::new(),
        Value::String(text) if text.is_empty() || text == "0" => Map::new(),
        Value::Number(number) if number.as_f64() == Some(0.0) => Map::new(),
        _ => return Err(PageError::Fallback("change details of unusual values")),
    };
    Ok(phab_app_config::json::encode_formatted(&map))
}

/// The change details of the transaction `phid`: summary and test plan
/// edits of revisions, description edits of projects, edits of Herald
/// rules (their JSON), and the preamble, field order and locks of saved
/// forms.
async fn load_change_detail<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &str,
) -> Result<ChangeDetail, PageError> {
    if phid.starts_with("PHID-XACT-HRUL-") {
        let (transaction, id) = crate::herald::rule_edit_transaction(state, viewer, phid).await?;
        return Ok(ChangeDetail {
            old: json_detail_text(&transaction.old_value)?,
            new: json_detail_text(&transaction.new_value)?,
            object_uri: format!("/H{id}"),
            object_name: format!("H{id}"),
        });
    }
    if phid.starts_with("PHID-XACT-PROJ-") {
        let edit = crate::project_manage::description_edit(state, viewer, phid).await?;
        return Ok(ChangeDetail {
            old: detail_text(&edit.transaction.old_value)?,
            new: detail_text(&edit.transaction.new_value)?,
            object_uri: edit.uri,
            object_name: edit.object_name,
        });
    }
    if phid.starts_with("PHID-XACT-FORM-") {
        let found = crate::edit_engines::form_transaction(state, viewer, phid).await?;
        let text: fn(&Value) -> Result<String, PageError> = match found.transaction_type.as_str() {
            "editengine.config.preamble" => detail_text,
            "editengine.config.locks" | "editengine.config.order" => json_detail_text,
            _ => return Err(PageError::Fallback("change details not ported")),
        };
        return Ok(ChangeDetail {
            old: text(&found.old_value)?,
            new: text(&found.new_value)?,
            object_uri: found.form_uri,
            object_name: found.form_name,
        });
    }
    let (transaction, revision) = load(state, viewer, phid).await?;
    if !matches!(
        transaction.transaction_type.as_str(),
        "differential.revision.summary" | "differential.revision.testplan"
    ) {
        return Err(PageError::Fallback("change details not ported"));
    }
    Ok(ChangeDetail {
        old: detail_text(&transaction.old_value)?,
        new: detail_text(&transaction.new_value)?,
        object_uri: format!("/D{}", revision.id),
        object_name: format!("D{}", revision.id),
    })
}

/// The old or new text of a summary or test plan edit.
fn detail_text(value: &Value) -> Result<String, PageError> {
    match value {
        Value::Null => Ok(String::new()),
        Value::String(text) => Ok(text.clone()),
        _ => Err(PageError::Fallback("change details which are not text")),
    }
}

/// `GET /transactions/detail/<phid>/` in the Phabricator style: the dialog
/// of `PhabricatorApplicationTransactionTextDiffDetailView` as a page, its
/// "Old", "New" and "Diff" tabs, the last the prose diff of the texts
/// ([`phab_diff::prose`]).
async fn detail_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (headers, workflow): (&HeaderMap, Option<&LoginRequest>),
    (phid, path): (&str, &str),
) -> Result<Response, PageError> {
    use crate::phui::views::LazyHtml;
    let ChangeDetail {
        old,
        new,
        object_uri,
        object_name,
    } = load_change_detail(state, viewer, phid).await?;
    let diff = {
        let (old, new) = (old.clone(), new.clone());
        tokio::task::spawn_blocking(move || {
            phab_diff::prose::diff(&old, &new, &crate::revision::diff_command())
        })
        .await
        .map_err(|error| PageError::Internal(Box::new(error)))?
        .map_err(|_| PageError::Fallback("a prose diff which failed"))?
    };
    let diff_html: String = diff
        .parts()
        .iter()
        .map(|part| match part.kind {
            '-' => format!(
                "<span class=\"old\">{}</span>",
                crate::diff_html::escape(&part.text)
            ),
            '+' => format!(
                "<span class=\"new\">{}</span>",
                crate::diff_html::escape(&part.text)
            ),
            _ => crate::diff_html::escape(&part.text),
        })
        .collect();
    let details = LazyHtml(Arc::new(move |resources| {
        resources.require("differential-changeset-view-css");
        let prose = |html: &str| crate::phui::div("prose-diff", html);
        let tabs = [
            ("old", "Old", prose(&crate::diff_html::escape(&old))),
            ("new", "New", prose(&crate::diff_html::escape(&new))),
            ("diff", "Diff", prose(&diff_html)),
        ]
        .into_iter()
        .map(|(key, name, html)| crate::phui::layout::Tab {
            key: key.to_owned(),
            name: name.to_owned(),
            content: Box::new(move |_: &mut crate::phui::Resources| html),
            color: None,
        })
        .collect();
        crate::phui::layout::tab_group(resources, tabs, "diff", false)
    }));
    let dialog = Dialog {
        title: "Change Details".to_owned(),
        submit_uri: Some(path.to_owned()),
        width_form: true,
        class: Some("aphront-dialog-tab-group"),
        children: Some(details),
        cancel_uri: object_uri.clone(),
        cancel_text: if workflow.is_some() {
            "Done"
        } else {
            "Continue"
        }
        .to_owned(),
        ..Dialog::default()
    };
    // The application has no URI: its crumb is a `span`; the object's
    // follows.
    let mut crumbs = transactions_crumbs();
    crumbs.push(Crumb {
        name: object_name,
        href: Some(object_uri),
        icon: None,
    });
    answer_dialog(state, viewer, (headers, workflow), &dialog, crumbs).await
}

/// `GET /transactions/detail/<phid>/`, and the workflow requests of
/// PHP's timelines.
pub(crate) async fn detail<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicPostViewer(viewer): crate::viewer::PublicPostViewer,
    style: crate::style::Style,
    Path(phid): Path<String>,
    (method, uri, headers): (Method, Uri, HeaderMap),
    body: Bytes,
) -> Result<Response, PageError> {
    visitor_style(&viewer, style)?;
    let query = uri.query().map(str::to_owned);
    if let Some(request) = workflow_request(method.clone(), uri.clone(), headers.clone(), &body) {
        return detail_phabricator(
            state.as_ref(),
            &viewer,
            (&headers, Some(&request)),
            (&phid, uri.path()),
        )
        .await
        .map_err(|error| in_workflow(&request, error));
    }
    require_get(&method)?;
    if style == crate::style::Style::Phabricator {
        plain_request(query.as_deref())?;
        return detail_phabricator(
            state.as_ref(),
            &viewer,
            (&headers, None),
            (&phid, uri.path()),
        )
        .await;
    }
    let (transaction, revision) = load(state.as_ref(), &viewer, &phid).await?;
    if !matches!(
        transaction.transaction_type.as_str(),
        "differential.revision.summary" | "differential.revision.testplan"
    ) {
        return Err(PageError::Fallback("change details not ported"));
    }
    let text = detail_text;
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(DetailPage {
        shell: Shell::for_user(state.config(), &viewer, "Change Details", current),
        revision_uri: format!("/D{}", revision.id),
        revision_name: format!("D{}: {}", revision.id, revision.title),
        old_text: text(&transaction.old_value)?,
        new_text: text(&transaction.new_value)?,
    })
    .into_response())
}

/// `GET /transactions/history/<phid>/`, and the workflow requests of
/// PHP's timelines.
pub(crate) async fn history<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicPostViewer(viewer): crate::viewer::PublicPostViewer,
    style: crate::style::Style,
    Path(phid): Path<String>,
    (method, uri, headers): (Method, Uri, HeaderMap),
    body: Bytes,
) -> Result<Response, PageError> {
    visitor_style(&viewer, style)?;
    let query = uri.query().map(str::to_owned);
    if let Some(request) = workflow_request(method.clone(), uri.clone(), headers.clone(), &body) {
        return history_phabricator(state.as_ref(), &viewer, (&headers, Some(&request)), &phid)
            .await
            .map_err(|error| in_workflow(&request, error));
    }
    require_get(&method)?;
    if style == crate::style::Style::Phabricator {
        plain_request(query.as_deref())?;
        return history_phabricator(state.as_ref(), &viewer, (&headers, None), &phid).await;
    }
    let (transaction, revision) = load(state.as_ref(), &viewer, &phid).await?;
    if transaction.comment_phid.is_none() {
        return Err(PageError::NotFound);
    }
    let database = state.database();
    let versions = storage::load_comment_versions(database, &Phid::new(phid.as_str())).await?;
    let current_comment = versions
        .iter()
        .find(|version| Some(&version.comment.phid) == transaction.comment_phid.as_ref());
    if current_comment.is_none_or(|version| version.is_deleted) {
        return Err(PageError::Fallback("a removed comment"));
    }
    let as_viewer = viewer.user.viewer();
    let subjects: Vec<_> = versions
        .iter()
        .map(|version| version.comment.subject())
        .collect();
    let visible =
        storage::visible_subjects(database, state.config(), &as_viewer, &subjects, state.now())
            .await
            .map_err(|error| PageError::Internal(Box::new(error)))?;
    let shown: Vec<_> = versions
        .iter()
        .zip(visible)
        .filter_map(|(version, visible)| visible.then_some(version))
        .collect();
    if shown.is_empty() {
        return Err(PageError::NotFound);
    }
    if shown.iter().any(|version| version.is_deleted) {
        return Err(PageError::Fallback("a removed comment version"));
    }
    let texts: Vec<&str> = shown
        .iter()
        .map(|version| version.comment.content.as_str())
        .collect();
    let rendered = remarkup::render_all(state.as_ref(), &as_viewer, &texts, Mode::Html).await?;
    let versions = shown
        .iter()
        .zip(rendered)
        .map(|(version, markup)| Version {
            number: version.version,
            date: time::format_utc(version.date_created),
            html: String::from_utf8_lossy(markup.as_bytes()).into_owned(),
        })
        .collect();
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(HistoryPage {
        shell: Shell::for_user(state.config(), &viewer, "Comment History", current),
        revision_uri: format!("/D{}", revision.id),
        revision_name: format!("D{}: {}", revision.id, revision.title),
        versions,
    })
    .into_response())
}

/// Whether the transaction's current comment is removed (`getIsRemoved()`:
/// `isDeleted` is 2; an emptied comment's 1 isn't).
pub(crate) async fn comment_is_removed<S: WebState>(
    state: &S,
    transaction: &Transaction,
) -> Result<bool, PageError> {
    let Some(phid) = &transaction.comment_phid else {
        return Ok(false);
    };
    let database = state.database();
    let deleted: Option<i64> = phab_db::sqlx::query_scalar(&format!(
        "SELECT CAST(isDeleted AS SIGNED) FROM {} WHERE phid = ?",
        database.table("differential", "differential_transaction_comment")
    ))
    .bind(phid.as_str())
    .fetch_optional(database.pool())
    .await
    .map_err(|error| PageError::from(phab_db::DbError::from(error)))?;
    Ok(deleted == Some(2))
}

/// The comment of the transaction (`getComment()`), if the viewer can see
/// it. A removed comment goes to PHP, which refuses it.
pub(crate) async fn current_comment<S: WebState>(
    state: &S,
    viewer: &WebUser,
    transaction: &Transaction,
) -> Result<storage::Comment, PageError> {
    let version = current_version(state, transaction).await?;
    if version.is_deleted {
        return Err(PageError::Fallback("a removed comment"));
    }
    visible_comment(state, viewer, version).await
}

/// The comment the dialogs of a transaction show (`getComment()`), if the
/// viewer can see it: an emptied comment (`isDeleted` 1) is shown, empty;
/// a removed one (2) gets PHP's `Aphront400Response` once the comment is
/// known visible, for pages and workflow requests alike (`Err(Ok(response))`).
pub(crate) async fn shown_comment<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (headers, workflow): (&HeaderMap, Option<&LoginRequest>),
    transaction: &Transaction,
) -> Result<Result<storage::Comment, Response>, PageError> {
    let version = current_version(state, transaction).await?;
    let is_deleted = version.is_deleted;
    // A comment the viewer can't see is a 404 before the removed check, as
    // PHP attaches only visible comments.
    let comment = visible_comment(state, viewer, version).await?;
    if is_deleted && comment_is_removed(state, transaction).await? {
        if let Some(request) = workflow {
            crate::workflow::resources(state, viewer, request).await?;
        }
        return Ok(Err(crate::flags::bad_request(state, headers)));
    }
    Ok(Ok(comment))
}

/// `PhabricatorApplicationTransactionComment::isEmptyComment()`: nothing
/// but what PHP's `trim()` strips.
fn is_empty_comment(content: &str) -> bool {
    content
        .trim_matches([' ', '\t', '\n', '\r', '\0', '\x0b'])
        .is_empty()
}

/// The current version of the transaction's comment, deleted or not.
async fn current_version<S: WebState>(
    state: &S,
    transaction: &Transaction,
) -> Result<storage::CommentVersion, PageError> {
    let phid = transaction
        .comment_phid
        .as_ref()
        .ok_or(PageError::NotFound)?;
    storage::load_comment_versions(state.database(), &transaction.phid)
        .await?
        .into_iter()
        .find(|version| &version.comment.phid == phid)
        .ok_or(PageError::NotFound)
}

/// The comment of `version`, if the viewer can see it.
async fn visible_comment<S: WebState>(
    state: &S,
    viewer: &WebUser,
    version: storage::CommentVersion,
) -> Result<storage::Comment, PageError> {
    let visible = storage::visible_subjects(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        &[version.comment.subject()],
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    if visible.first() != Some(&true) {
        return Err(PageError::NotFound);
    }
    Ok(version.comment)
}

#[derive(Template)]
#[template(path = "transaction_raw.html")]
pub(crate) struct RawPage {
    shell: Shell,
    revision_uri: String,
    revision_name: String,
    content: String,
}

/// `GET /transactions/raw/<phid>/` (`...CommentRawController`): the text
/// of the comment.
pub(crate) async fn raw<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicPostViewer(viewer): crate::viewer::PublicPostViewer,
    style: crate::style::Style,
    Path(phid): Path<String>,
    (method, uri, headers): (Method, Uri, HeaderMap),
    body: Bytes,
) -> Result<Response, PageError> {
    visitor_style(&viewer, style)?;
    let query = uri.query().map(str::to_owned);
    if let Some(request) = workflow_request(method.clone(), uri.clone(), headers.clone(), &body) {
        return raw_phabricator(state.as_ref(), &viewer, (&headers, Some(&request)), &phid)
            .await
            .map_err(|error| in_workflow(&request, error));
    }
    require_get(&method)?;
    if style == crate::style::Style::Phabricator {
        plain_request(query.as_deref())?;
        return raw_phabricator(state.as_ref(), &viewer, (&headers, None), &phid).await;
    }
    let (transaction, revision) = load(state.as_ref(), &viewer, &phid).await?;
    let comment = current_comment(state.as_ref(), &viewer, &transaction).await?;
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(RawPage {
        shell: Shell::for_user(state.config(), &viewer, "Raw Comment", current),
        revision_uri: format!("/D{}", revision.id),
        revision_name: format!("D{}: {}", revision.id, revision.title),
        content: comment.content,
    })
    .into_response())
}

#[derive(Template)]
#[template(path = "transaction_comment_edit.html")]
pub(crate) struct EditPage {
    shell: Shell,
    action: String,
    cancel: String,
    content: String,
    /// `getIsMFATransaction()`: saving asks for MFA.
    is_mfa: bool,
}

/// `GET /transactions/edit/<phid>/` (`...CommentEditController`): the form
/// editing the comment. Saving it (`PhabricatorApplicationTransactionCommentEditor`,
/// not ported) is PHP's. Revisions have no "Interact" policy, so their
/// conversations are never locked.
pub(crate) async fn edit<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: crate::style::Style,
    Path(phid): Path<String>,
    RawQuery(query): RawQuery,
    (uri, headers): (Uri, HeaderMap),
) -> Result<Response, PageError> {
    if is_ajax(query.as_deref()) {
        return Err(PageError::Fallback("a transaction dialog"));
    }
    if style == crate::style::Style::Phabricator {
        plain_request(query.as_deref())?;
        return edit_phabricator(
            state.as_ref(),
            &viewer,
            (&headers, None),
            (&phid, uri.path()),
        )
        .await;
    }
    let (transaction, revision) = load(state.as_ref(), &viewer, &phid).await?;
    let comment = current_comment(state.as_ref(), &viewer, &transaction).await?;
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(EditPage {
        shell: Shell::for_user(state.config(), &viewer, "Edit Comment", current),
        action: uri.path().to_owned(),
        cancel: format!("/D{}", revision.id),
        content: comment.content,
        is_mfa: transaction
            .metadata_value("core.mfa")
            .is_some_and(phab_core::php::is_truthy),
    })
    .into_response())
}

/// `GET /transactions/remove/<phid>/` (`...CommentRemoveController`): the
/// confirmation of removing the comment, which PHP does.
pub(crate) async fn remove<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: crate::style::Style,
    Path(phid): Path<String>,
    RawQuery(query): RawQuery,
    (uri, headers): (Uri, HeaderMap),
) -> Result<Response, PageError> {
    if is_ajax(query.as_deref()) {
        return Err(PageError::Fallback("a transaction dialog"));
    }
    if style == crate::style::Style::Phabricator {
        plain_request(query.as_deref())?;
        return remove_phabricator(
            state.as_ref(),
            &viewer,
            (&headers, None),
            (&phid, uri.path()),
        )
        .await;
    }
    let (transaction, revision) = load(state.as_ref(), &viewer, &phid).await?;
    current_comment(state.as_ref(), &viewer, &transaction).await?;
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(DialogPage::new(
        Shell::for_user(state.config(), &viewer, "Remove Comment", current),
        "Remove Comment",
        vec![
            "Removing a comment prevents anyone (including you) from reading it. Removing a \
             comment also hides the comment's edit history and prevents it from being edited.",
            "Really remove this comment?",
        ],
        uri.path().to_owned(),
        Some("Remove Comment"),
        format!("/D{}", revision.id),
    ))
    .into_response())
}

/// The dialog editing (or removing, `removal`) a comment, answering the
/// workflow request PHP's timelines open it with.
pub(crate) async fn comment_edit_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    (phid, path): (&str, &str),
    removal: bool,
) -> Result<Response, PageError> {
    let how = (request.headers(), Some(request));
    if removal {
        remove_phabricator(state, viewer, how, (phid, path)).await
    } else {
        edit_phabricator(state, viewer, how, (phid, path)).await
    }
    .map_err(|error| in_workflow(request, error))
}

/// The quoted text of a comment: each line behind `>`, under who wrote
/// it (and where, given `reference`).
fn quote_text(content: &str, author: &str, reference: Option<&str>) -> String {
    let content = content.trim_end_matches(['\r', '\n']);
    let quoted: String = if content.is_empty() {
        ">".to_owned()
    } else {
        content
            .split_inclusive('\n')
            .map(|line| {
                if line.starts_with('>') {
                    format!(">{line}")
                } else {
                    format!("> {line}")
                }
            })
            .collect()
    };
    let quote = match reference.filter(|reference| !reference.is_empty()) {
        Some(reference) => format!("In {reference}, @{author} wrote:"),
        None => format!("@{author} wrote:"),
    };
    format!(">>! {quote}\n{quoted}")
}

/// `/transactions/quote/<phid>/` (`...CommentQuoteController`): the
/// comment quoted for a comment form, as `{"quoteText": ...}`.
pub(crate) async fn quote<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(phid): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<axum::response::Response, PageError> {
    let (transaction, _) = load(state.as_ref(), &viewer, &phid).await?;
    let comment =
        match shown_comment(state.as_ref(), &viewer, (&headers, None), &transaction).await? {
            Ok(comment) => comment,
            Err(response) => return Ok(response),
        };
    // `hasComment()`.
    if is_empty_comment(&comment.content) {
        return Err(PageError::NotFound);
    }
    let author = std::slice::from_ref(&comment.author_phid);
    if !author.iter().all(harbormaster::is_supported) {
        return Err(PageError::Fallback("a comment by an object not ported"));
    }
    let scope = harbormaster::Scope::new(state.as_ref(), &viewer);
    let handles = harbormaster::load_handles(state.as_ref(), &scope, author).await?;
    let name = &harbormaster::handle(&handles, &comment.author_phid).name;
    // `getStr('ref')` reads the query string and the posted form.
    let reference = form_urlencoded::parse(query.as_deref().unwrap_or("").as_bytes())
        .chain(form_urlencoded::parse(&body))
        .filter(|(key, _)| key == "ref")
        .last()
        .map(|(_, value)| value.into_owned());
    Ok(crate::diffusion::ajax_response(&serde_json::json!({
        "quoteText": quote_text(&comment.content, name, reference.as_deref()),
    })))
}

/// A policy transaction: its type, old and new values, and the object it
/// edits, as the cancel button links to it (`guessCancelURI()`).
struct PolicyEdit {
    transaction_type: String,
    old_value: Value,
    new_value: Value,
    object_uri: String,
}

/// Whether the viewer may see the transaction `phid` of view policy
/// `view_policy` (the transaction's own policy check).
pub(crate) async fn can_view_transaction<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &str,
    view_policy: &str,
) -> Result<bool, PageError> {
    let subject =
        phab_policy::PolicySubject::new(Some(Phid::new(phid)), phab_policy::ObjectKind::Other)
            .with_policy(phab_policy::Capability::VIEW, view_policy.to_owned());
    let as_viewer = viewer.user.viewer();
    let facts = phab_policy::loader::load_facts(
        state.database(),
        state.config(),
        &as_viewer,
        &[&subject],
        &phab_policy::loader::NoExtendedObjects,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    phab_policy::filter::has_capability(&as_viewer, &subject, phab_policy::Capability::VIEW, &facts)
        .map_err(|error| PageError::Internal(Box::new(error)))
}

/// The application transaction with this PHID, if the viewer can see it
/// and its application (`PhabricatorApplicationApplicationTransactionQuery`).
async fn load_application_transaction<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &str,
) -> Result<PolicyEdit, PageError> {
    viewer
        .require_application(state, crate::system::applications::APPLICATION)
        .await
        .map_err(|error| match error {
            PageError::PolicyDenied => PageError::NotFound,
            other => other,
        })?;
    let database = state.database();
    let sql = format!(
        "SELECT objectPHID, viewPolicy, transactionType, oldValue, newValue FROM {} \
         WHERE phid = ?",
        database.table("application", "application_applicationtransaction")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(phid)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .ok_or(PageError::NotFound)?;
    let object = phab_db::rows::text(&row, "objectPHID")?;
    let class = object
        .strip_prefix("PHID-APPS-")
        .ok_or(PageError::Fallback(
            "an application transaction of another object",
        ))?;
    let application = crate::system::catalog::application(class).ok_or(PageError::NotFound)?;
    if viewer.can_view_applications(state, &[class]).await?.first() != Some(&true) {
        return Err(PageError::NotFound);
    }
    if !can_view_transaction(
        state,
        viewer,
        phid,
        &phab_db::rows::text(&row, "viewPolicy")?,
    )
    .await?
    {
        return Err(PageError::NotFound);
    }
    // `getApplicationURI()`: applications without one have no page.
    let object_uri = application
        .base_uri
        .clone()
        .ok_or(PageError::Fallback("an application without a URI"))?;
    Ok(PolicyEdit {
        transaction_type: phab_db::rows::text(&row, "transactionType")?,
        old_value: phab_db::rows::json(&row, "oldValue")?,
        new_value: phab_db::rows::json(&row, "newValue")?,
        object_uri,
    })
}

/// `GET /transactions/{old|new}/<phid>/`
/// (`PhabricatorApplicationTransactionValueController`): the rules of the
/// custom policy a policy transaction of a revision or an application
/// changed from or to, as a page. Other values and transactions are
/// `404`s, as in PHP; the dialog (Ajax) and transactions of other objects
/// go to PHP.
pub(crate) async fn value<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicPostViewer(viewer): crate::viewer::PublicPostViewer,
    style: crate::style::Style,
    Path(phid): Path<String>,
    (method, uri, headers): (Method, Uri, HeaderMap),
    body: Bytes,
) -> Result<Response, PageError> {
    visitor_style(&viewer, style)?;
    let query = uri.query().map(str::to_owned);
    let workflow = workflow_request(method.clone(), uri.clone(), headers.clone(), &body);
    if let Some(request) = &workflow {
        return value_answer(
            state.as_ref(),
            &viewer,
            &phid,
            (&uri, &headers),
            Some(request),
        )
        .await
        .map_err(|error| in_workflow(request, error));
    }
    require_get(&method)?;
    let phabricator = style == crate::style::Style::Phabricator;
    if phabricator {
        plain_request(query.as_deref())?;
        return value_answer(state.as_ref(), &viewer, &phid, (&uri, &headers), None).await;
    }
    let state = state.as_ref();
    let ((rules, default_action), object_uri) =
        load_custom_policy(state, &viewer, &phid, uri.path()).await?;
    let html = crate::system::policy::rules_html(state, &viewer, &rules, &default_action).await?;
    Ok(crate::system::PageBuilder::new("Custom Policy")
        .icon("fa-certificate")
        .section(crate::system::Section::untitled(crate::system::Body::Html(
            html,
        )))
        .side(crate::system::Link::new("Close", object_uri).icon("fa-times"))
        .build(state, &viewer, &uri)
        .into_response())
}

/// The rules and default action of the custom policy the policy
/// transaction `phid` changed from (`/transactions/old/`) or to, and the
/// URI of its object.
async fn load_custom_policy<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &str,
    path: &str,
) -> Result<((Value, String), String), PageError> {
    let edit = if phid.starts_with("PHID-XACT-APPS-") {
        load_application_transaction(state, viewer, phid).await?
    } else {
        let (transaction, revision) = load(state, viewer, phid).await?;
        PolicyEdit {
            transaction_type: transaction.transaction_type,
            old_value: transaction.old_value,
            new_value: transaction.new_value,
            object_uri: format!("/D{}", revision.id),
        }
    };
    if !matches!(
        edit.transaction_type.as_str(),
        "core:view-policy" | "core:edit-policy" | "core:join-policy" | "application.policy"
    ) {
        return Err(PageError::NotFound);
    }
    let value = if path.starts_with("/transactions/old/") {
        &edit.old_value
    } else {
        &edit.new_value
    };
    // `PhabricatorPolicyQuery`: only custom policies have rules to show.
    let policy = match value {
        Value::String(policy) if !policy.is_empty() => policy,
        Value::String(_) | Value::Null => {
            return Err(PageError::Fallback("a policy transaction without a value"));
        }
        _ => return Err(PageError::Fallback("a policy value which is not a string")),
    };
    if !policy.starts_with("PHID-PLCY-") {
        return Err(PageError::NotFound);
    }
    let policy = crate::system::policy::load_custom(state, policy)
        .await?
        .ok_or(PageError::NotFound)?;
    Ok((policy, edit.object_uri))
}

/// The custom policy's dialog in PHP's markup: a page, or the answer to
/// `workflow`.
async fn value_answer<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &str,
    (uri, headers): (&Uri, &HeaderMap),
    workflow: Option<&LoginRequest>,
) -> Result<Response, PageError> {
    let ((rules, default_action), object_uri) =
        load_custom_policy(state, viewer, phid, uri.path()).await?;
    value_phabricator(
        state,
        viewer,
        (headers, workflow),
        uri.path(),
        (&rules, &default_action),
        object_uri,
    )
    .await
}

/// `GET /transactions/{old|new}/<phid>/` in the Phabricator style: the
/// controller's dialog (`newDialog()`, form width) titled with the
/// policy's full name ("Custom Policy"), with `PhabricatorPolicyRulesView`
/// and the "Close" button to the object, as a page.
async fn value_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (headers, workflow): (&HeaderMap, Option<&LoginRequest>),
    path: &str,
    (rules, default_action): (&Value, &str),
    cancel_uri: String,
) -> Result<Response, PageError> {
    use crate::phui::views::{Dialog, LazyHtml};
    let view = crate::system::policy::RulesView::load(state, viewer, rules, default_action).await?;
    // Rendered once first, so that what it can't render goes to PHP.
    view.render(&mut crate::phui::Resources::new(0))?;
    let dialog = Dialog {
        title: "Custom Policy".to_owned(),
        submit_uri: Some(path.to_owned()),
        width_form: true,
        children: Some(LazyHtml(Arc::new(move |resources| {
            view.render(resources).unwrap_or_default()
        }))),
        cancel_uri,
        cancel_text: "Close".to_owned(),
        ..Dialog::default()
    };
    comment_dialog_page(state, viewer, (headers, workflow), &dialog).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_details_format_like_phutil_json() {
        use serde_json::json;
        assert_eq!(
            json_detail_text(&json!({"match_all": true, "conditions": [], "x": {"a": null}}))
                .unwrap(),
            "{\n  \"match_all\": true,\n  \"conditions\": [],\n  \"x\": {\n    \"a\": null\n  }\n}\n"
        );
        // A list prints as an object at the top level only.
        assert_eq!(
            json_detail_text(&json!(["title", ["a"]])).unwrap(),
            "{\n  \"0\": \"title\",\n  \"1\": [\n    \"a\"\n  ]\n}\n"
        );
        for empty in [
            json!(null),
            json!([]),
            json!({}),
            json!(""),
            json!("0"),
            json!(0),
        ] {
            assert_eq!(json_detail_text(&empty).unwrap(), "{}\n", "{empty}");
        }
        assert!(json_detail_text(&json!("text")).is_err());
    }

    #[test]
    fn quotes_like_php() {
        assert_eq!(
            quote_text("hello\n> older\n\nbye\r\n", "alice", None),
            ">>! @alice wrote:\n> hello\n>> older\n> \n> bye"
        );
        assert_eq!(
            quote_text("x", "bob", Some("D12")),
            ">>! In D12, @bob wrote:\n> x"
        );
    }
}
