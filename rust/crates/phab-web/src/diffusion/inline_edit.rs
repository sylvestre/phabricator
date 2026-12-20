//! `POST /diffusion/inline/edit/<commit PHID>/`
//! (`DiffusionInlineCommentController` on `PhabricatorInlineCommentController`):
//! the Ajax inline comment editor of PHP's commit pages, which writes
//! `PhabricatorAuditInlineComment` drafts (`audit_transaction_comment` rows
//! with a `pathID`) and answers with the editor's or the comment's markup,
//! byte for byte with PHP's `AphrontAjaxResponse`.
//!
//! Ported, each as PHP does it:
//!
//! - `new` (and `reply` without a comment to reply to, and unknown
//!   operations, which PHP treats as `new`): the comment created on the
//!   commit's path (`repository_path`), saved deleted, then undeleted with
//!   its initial content state (no suggestion: Diffusion builds no inline
//!   context), "Done" as a draft when the viewer wrote the commit; the answer
//!   is the editor (`PHUIDiffInlineCommentEditView`) in its row scaffold;
//! - `edit`: the editor of the viewer's draft, saved first when it wasn't
//!   being edited or the post has a content state, with the versioned draft
//!   PHP shows otherwise;
//! - `save`: the content state saved and committed, the answer the comment
//!   (`PHUIDiffInlineCommentDetailView`), marked up anew as PHP marks up
//!   drafts (never cached);
//! - `cancel`, `delete`, `undelete`, `refdelete` (confirmed) and `draft` (a
//!   versioned draft of the editor's text), with the empty answer;
//! - `done`: the next "Done" state, for the commit's author and the authors
//!   of drafts;
//! - `hide` and `show` without IDs (the empty list PHP answers).
//!
//! Each save is `saveComment()`: the row as
//! `PhabricatorAuditInlineComment::getTransactionCommentForSave()` saves it
//! (public, editable by its author, the legacy content source, version 1),
//! the purge of the viewer's versioned drafts of the comment, and the commit's
//! "has draft" edge (`DiffusionCommitDraftEngine`: the viewer's versioned
//! draft of the commit with a comment or actions, or a publishable draft
//! inline which isn't void).
//!
//! Left to PHP, before anything is written (421, replayed with the body):
//! `hide` and `show` with IDs (Diffusion doesn't implement them: PHP
//! fails), the confirmation dialog of `refdelete`, replies
//! (`replyToCommentPHID`), requests PHP refuses (a bad CSRF token, a 404;
//! commits, paths or comments which don't load or which the viewer may not
//! edit, posts without a content state where PHP needs one: exceptions),
//! values Rust doesn't read as PHP (attributes, draft properties, numbers
//! which are not integers, a missing `on_right` or line), comments whose
//! context PHP's cache holds, remarkup Rust can't render like PHP, and the
//! viewers whose answers PHP renders otherwise (another language or
//! postprocessor).

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, Uri};
use axum::response::Response;
use phab_app_differential::edit::{decode_attributes, encode_attributes};
use phab_app_differential::{commit as differential_commit, storage};
use phab_core::phid::PhidType;
use phab_core::{Phid, php};
use phab_db::rows;
use serde_json::{Map, Value, json};

use super::APPLICATION;
use crate::changeset_inlines::{self, Context, PhpInt};
use crate::error::PageError;
use crate::harbormaster::{self, Scope, internal};
use crate::inline_edit::{
    CONTEXT_CACHE_VERSION, ContentState, LEGACY_SOURCE, OBJECT_HAS_DRAFT, database_error,
    int_param, newest_draft, next_done_state,
};
use crate::login::request::LoginRequest;
use crate::phui::comment::{RemarkupInput, remarkup_input};
use crate::phui::views::Button;
use crate::phui::{Attrs, Resources, TagView, javelin_tag, phutil_tag};
use crate::state::WebState;
use crate::viewer::WebUser;

/// A `PhabricatorAuditTransactionComment` with a path (`pathID IS NOT
/// NULL`, `DiffusionDiffInlineCommentQuery`).
#[derive(Debug, Clone)]
struct AuditInline {
    id: i64,
    phid: Phid,
    author_phid: Phid,
    view_policy: String,
    edit_policy: String,
    transaction_phid: Option<String>,
    commit_phid: Option<Phid>,
    path_id: i64,
    is_new_file: bool,
    line_number: i64,
    line_length: i64,
    fixed_state: Option<String>,
    reply_to: Option<String>,
    content: String,
    is_deleted: bool,
    attributes: Map<String, Value>,
}

impl AuditInline {
    fn subject(&self) -> phab_policy::PolicySubject {
        storage::Comment {
            phid: self.phid.clone(),
            author_phid: self.author_phid.clone(),
            view_policy: self.view_policy.clone(),
            edit_policy: self.edit_policy.clone(),
            content: String::new(),
        }
        .subject()
    }

    fn is_draft(&self) -> bool {
        self.transaction_phid.is_none()
    }

    fn is_editing(&self) -> bool {
        self.attributes.get("editing").is_some_and(php::is_truthy)
    }

    fn has_document_engine(&self) -> bool {
        !matches!(
            self.attributes.get("documentEngineKey"),
            None | Some(Value::Null)
        )
    }

    /// `getContentState()`: the stored state, with the comment's text.
    fn content_state(&self) -> Result<ContentState, PageError> {
        let mut state = match self.attributes.get("inline.state") {
            Some(Value::Object(map)) => ContentState::read(map)?,
            Some(Value::Array(list)) if list.is_empty() => ContentState::read(&Map::new())?,
            _ => ContentState {
                text: String::new(),
                has_suggestion: false,
                suggestion: String::new(),
            },
        };
        state.text.clone_from(&self.content);
        Ok(state)
    }

    /// `getContentStateForEdit()`: the content state, with the viewer's
    /// versioned draft over it when one is attached.
    fn content_state_for_edit(
        &self,
        draft: Option<&Map<String, Value>>,
    ) -> Result<ContentState, PageError> {
        match draft.and_then(|properties| properties.get("inline.state")) {
            Some(Value::Object(map)) => ContentState::read(map),
            Some(Value::Array(list)) if list.is_empty() => ContentState::read(&Map::new()),
            _ => self.content_state(),
        }
    }

    /// `setContentState()`.
    fn set_content_state(&mut self, state: &ContentState) {
        self.content.clone_from(&state.text);
        self.attributes
            .insert("inline.state".to_owned(), state.storage_map());
    }

    /// The comment as the detail and edit views read it.
    fn view(&self) -> changeset_inlines::Inline {
        changeset_inlines::Inline {
            id: self.id,
            phid: self.phid.as_str().to_owned(),
            changeset_id: self.path_id,
            is_new_file: self.is_new_file,
            line: PhpInt::Str(self.line_number),
            length: PhpInt::Str(self.line_length),
            author: self.author_phid.clone(),
            content: self.content.clone(),
            transaction_phid: self.transaction_phid.clone(),
            fixed_state: self.fixed_state.clone(),
            reply_to: self.reply_to.clone(),
            attributes: self.attributes.clone(),
            is_hidden: false,
            ghost: None,
            context: None,
            synthetic_author: None,
        }
    }
}

/// PHP's unhandled exception `message` (class `Exception`) in this
/// controller: the Ajax error of the editor's requests.
fn exception(message: String) -> PageError {
    exception_of("Exception", message)
}

/// PHP's unhandled exception of `class` with `message`.
fn exception_of(class: &'static str, message: String) -> PageError {
    PageError::Unhandled(Box::new(crate::error_pages::Unhandled {
        class,
        message,
        controller: crate::error_pages::Controller::new(
            &super::dialogs::DIFFUSION_DIALOG,
            "/diffusion/",
        ),
        node_ids: 0,
    }))
}

/// The comment with this ID, if the viewer can see it (`loadCommentByID()`);
/// `None` when there is no such comment (PHP's exceptions), PHP's policy
/// exceptions left to PHP.
async fn load_inline<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
) -> Result<Option<AuditInline>, PageError> {
    load_inline_where(state, viewer, "id", id.to_string()).await
}

/// The comment with this PHID (`loadCommentByPHID()`), as [`load_inline`].
async fn load_inline_by_phid<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &str,
) -> Result<Option<AuditInline>, PageError> {
    load_inline_where(state, viewer, "phid", phid.to_owned()).await
}

/// The comment whose `column` is `value`.
async fn load_inline_where<S: WebState>(
    state: &S,
    viewer: &WebUser,
    column: &'static str,
    value: String,
) -> Result<Option<AuditInline>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id, phid, authorPHID, viewPolicy, editPolicy, transactionPHID, commitPHID, \
           pathID, isNewFile, lineNumber, lineLength, fixedState, replyToCommentPHID, content, \
           isDeleted, attributes FROM {} WHERE {column} = ? AND pathID IS NOT NULL",
        database.table("audit", "audit_transaction_comment")
    );
    let Some(row) = phab_db::sqlx::query(&sql)
        .bind(value)
        .fetch_optional(database.pool())
        .await
        .map_err(database_error)?
    else {
        return Ok(None);
    };
    let attributes = decode_attributes(&rows::text(&row, "attributes")?)
        .ok_or(PageError::Fallback("unusual inline comment attributes"))?;
    let inline = AuditInline {
        id: rows::int(&row, "id")?,
        phid: Phid::new(rows::text(&row, "phid")?),
        author_phid: Phid::new(rows::text(&row, "authorPHID")?),
        view_policy: rows::text(&row, "viewPolicy")?,
        edit_policy: rows::text(&row, "editPolicy")?,
        transaction_phid: rows::opt_text(&row, "transactionPHID")?,
        commit_phid: rows::opt_phid(&row, "commitPHID")?,
        path_id: rows::int(&row, "pathID")?,
        is_new_file: rows::flag(&row, "isNewFile")?,
        line_number: rows::int(&row, "lineNumber")?,
        line_length: rows::int(&row, "lineLength")?,
        fixed_state: rows::opt_text(&row, "fixedState")?,
        reply_to: rows::opt_text(&row, "replyToCommentPHID")?,
        content: rows::opt_text(&row, "content")?.unwrap_or_default(),
        is_deleted: rows::flag(&row, "isDeleted")?,
        attributes,
    };
    let visible = storage::visible_subjects(
        database,
        state.config(),
        &viewer.user.viewer(),
        &[inline.subject()],
        state.now(),
    )
    .await
    .map_err(internal)?;
    if visible.first() != Some(&true) {
        // `executeOne()`'s policy exception.
        return Err(PageError::Fallback("inline comments which don't load"));
    }
    Ok(Some(inline))
}

/// `loadCommit()`: the commit with this PHID if the viewer sees it, with
/// its author (`getAuthorPHID()`); PHP fails on the others.
async fn load_commit<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &Phid,
) -> Result<Option<Phid>, PageError> {
    let database = state.database();
    let visible = differential_commit::load_visible_by_phids(
        database,
        state.config(),
        &viewer.user.viewer(),
        std::slice::from_ref(phid),
        state.now(),
    )
    .await
    .map_err(internal)?
    .remove(phid);
    let sql = format!(
        "SELECT authorPHID FROM {} WHERE phid = ?",
        database.table("repository", "repository_commit")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(phid.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(database_error)?;
    let Some(row) = row else {
        return Err(exception(format!("Invalid commit PHID \"{phid}\"!")));
    };
    if visible.is_none() {
        // `executeOne()`'s policy exception.
        return Err(PageError::Fallback("commits which don't load"));
    }
    Ok(rows::opt_phid(&row, "authorPHID")?.filter(|author| !author.as_str().is_empty()))
}

/// `loadCommentByIDForEdit()`: the viewer's draft on the commit of the URI
/// (`canEditInlineComment()`). Diffusion builds no inline context
/// (`newInlineContextMap()` is empty), so its context is PHP's cache entry,
/// which Rust leaves to PHP.
async fn load_for_edit<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
    commit_phid: &Phid,
) -> Result<AuditInline, PageError> {
    let inline = load_inline(state, viewer, id)
        .await?
        .ok_or_else(|| exception(format!("Unable to load inline \"{id}\".")))?;
    if inline.author_phid != viewer.user.phid
        || !inline.is_draft()
        || inline.commit_phid.as_ref() != Some(commit_phid)
    {
        return Err(exception(format!(
            "Inline comment \"{id}\" is not editable."
        )));
    }
    if !inline.has_document_engine() {
        check_context_cache(state, viewer, &inline.phid).await?;
    }
    Ok(inline)
}

/// `loadInlineCommentContext()`: a context in PHP's cache would be the
/// comment's (and allow suggestions).
async fn check_context_cache<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &Phid,
) -> Result<(), PageError> {
    let key = format!("inline({phid}).context(v{CONTEXT_CACHE_VERSION})");
    let scope = Scope::new(state, viewer);
    let cached = phab_app_diffusion::cache::read(&scope.request(), std::slice::from_ref(&key))
        .await
        .map_err(harbormaster::method_error)?;
    if cached.first().is_some_and(Option::is_some) {
        return Err(PageError::Fallback("inline comments with a cached context"));
    }
    Ok(())
}

/// The viewer's versioned draft of the comment, attached when they edit it
/// (`loadAndAttachVersionedDrafts()`).
async fn attached_draft<S: WebState>(
    state: &S,
    viewer: &WebUser,
    inline: &AuditInline,
) -> Result<Option<Map<String, Value>>, PageError> {
    if !inline.is_editing() || inline.author_phid != viewer.user.phid {
        return Ok(None);
    }
    Ok(
        newest_draft(state, inline.phid.as_str(), viewer.user.phid.as_str())
            .await?
            .map(|(_, properties)| properties),
    )
}

/// `DiffusionCommitDraftEngine::hasAnyDraftContent()`: the viewer's
/// versioned draft of the commit has a comment or actions, or one of their
/// draft inline comments on it isn't void.
async fn has_draft_content<S: WebState>(
    state: &S,
    commit_phid: &Phid,
    viewer: &Phid,
) -> Result<bool, PageError> {
    if let Some((_, properties)) =
        newest_draft(state, commit_phid.as_str(), viewer.as_str()).await?
        && ["comment", "actions"]
            .iter()
            .any(|key| properties.get(*key).is_some_and(php::is_truthy))
    {
        return Ok(true);
    }
    let database = state.database();
    let sql = format!(
        "SELECT phid, content, attributes FROM {} WHERE pathID IS NOT NULL AND \
         commitPHID = ? AND authorPHID = ? AND isDeleted = 0 AND transactionPHID IS NULL \
         ORDER BY id DESC",
        database.table("audit", "audit_transaction_comment")
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(commit_phid.as_str())
        .bind(viewer.as_str())
        .fetch_all(database.pool())
        .await
        .map_err(database_error)?;
    for row in &found {
        let attributes = decode_attributes(&rows::text(row, "attributes")?)
            .ok_or(PageError::Fallback("unusual inline comment attributes"))?;
        let mut current = match attributes.get("inline.state") {
            Some(Value::Object(map)) => ContentState::read(map)?,
            _ => ContentState {
                text: String::new(),
                has_suggestion: false,
                suggestion: String::new(),
            },
        };
        current.text = rows::opt_text(row, "content")?.unwrap_or_default();
        if attributes.get("editing").is_some_and(php::is_truthy) {
            let phid = rows::text(row, "phid")?;
            if let Some((_, properties)) = newest_draft(state, &phid, viewer.as_str()).await?
                && let Some(Value::Object(map)) = properties.get("inline.state")
            {
                current = ContentState::read(map)?;
            }
        }
        if !current.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `PhabricatorDraftEngine::synchronize()` of the commit for the viewer.
async fn synchronize<S: WebState>(
    state: &S,
    commit_phid: &Phid,
    viewer: &Phid,
) -> Result<(), PageError> {
    let has_draft = has_draft_content(state, commit_phid, viewer).await?;
    let database = state.database();
    let table = database.table("repository", "edge");
    let sql = if has_draft {
        format!(
            "INSERT INTO {table} (src, type, dst, dateCreated, seq, dataID) \
             VALUES (?, ?, ?, ?, 0, NULL) ON DUPLICATE KEY UPDATE dataID = VALUES(dataID)"
        )
    } else {
        format!("DELETE FROM {table} WHERE src = ? AND type = ? AND dst = ?")
    };
    let mut query = phab_db::sqlx::query(&sql)
        .bind(commit_phid.as_str())
        .bind(OBJECT_HAS_DRAFT)
        .bind(viewer.as_str());
    if has_draft {
        query = query.bind(state.now());
    }
    query
        .execute(database.pool())
        .await
        .map_err(database_error)?;
    Ok(())
}

/// `PhabricatorAuditInlineComment::save()` of an existing comment.
async fn write_row<S: WebState>(state: &S, inline: &AuditInline) -> Result<(), PageError> {
    let database = state.database();
    let sql = format!(
        "UPDATE {} SET viewPolicy = 'public', editPolicy = ?, contentSource = ?, \
         commentVersion = 1, content = ?, isDeleted = ?, fixedState = ?, attributes = ?, \
         dateModified = ? WHERE id = ?",
        database.table("audit", "audit_transaction_comment")
    );
    phab_db::sqlx::query(&sql)
        .bind(inline.author_phid.as_str())
        .bind(LEGACY_SOURCE)
        .bind(&inline.content)
        .bind(i64::from(inline.is_deleted))
        .bind(inline.fixed_state.as_deref())
        .bind(encode_attributes(inline.attributes.clone()))
        .bind(state.now())
        .bind(inline.id)
        .execute(database.pool())
        .await
        .map_err(database_error)?;
    Ok(())
}

/// `saveComment()`: the row, the purge of the viewer's versioned drafts of
/// the comment, and the commit's draft engine.
async fn save_comment<S: WebState>(
    state: &S,
    inline: &AuditInline,
    commit_phid: &Phid,
    viewer: &Phid,
) -> Result<(), PageError> {
    write_row(state, inline).await?;
    purge_drafts(state, &inline.phid, viewer).await?;
    synchronize(state, commit_phid, viewer).await
}

/// `PhabricatorVersionedDraft::purgeDrafts()`.
async fn purge_drafts<S: WebState>(
    state: &S,
    object: &Phid,
    viewer: &Phid,
) -> Result<(), PageError> {
    let database = state.database();
    let sql = format!(
        "DELETE FROM {} WHERE objectPHID = ? AND authorPHID = ?",
        database.table("draft", "draft_versioneddraft")
    );
    phab_db::sqlx::query(&sql)
        .bind(object.as_str())
        .bind(viewer.as_str())
        .execute(database.pool())
        .await
        .map_err(database_error)?;
    Ok(())
}

/// `getInt()` of a parameter which may be missing: PHP casts what it gets,
/// Rust reads integers only (and the empty string, PHP's 0).
fn php_int(request: &LoginRequest, name: &str) -> Result<Option<i64>, PageError> {
    match request.str(name) {
        None => Ok(None),
        Some("") => Ok(Some(0)),
        Some(value) => {
            let digits = value.strip_prefix('-').unwrap_or(value);
            if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(PageError::Fallback("numbers which are not integers"));
            }
            value
                .parse()
                .map(Some)
                .map_err(|_| PageError::Fallback("numbers which are not integers"))
        }
    }
}

/// `getBool()` of a parameter which may be missing.
fn php_bool(request: &LoginRequest, name: &str) -> Option<bool> {
    request.str(name).map(|_| request.bool(name))
}

/// What the answers need: the viewer's metadata block, the storage
/// engines' chunk threshold and the "Monospaced Textareas" setting.
struct AnswerSetup {
    block: i64,
    chunk_threshold: Option<i64>,
    monospaced: bool,
}

/// Checks what PHP's answer depends on before anything is written.
async fn answer_setup<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<AnswerSetup, PageError> {
    let block =
        crate::hovercard::metadata_block(request.str("__metablock__").map(str::to_owned).as_ref())?;
    // The language and the postprocessor of the answer's resources.
    crate::hovercard::viewer_time_zone(state, viewer).await?;
    let database = state.database();
    let user = phab_app_settings::preferences::load(database, &viewer.user.phid)
        .await
        .map_err(internal)?;
    let global = phab_app_settings::preferences::load_global(database)
        .await
        .map_err(internal)?;
    let monospaced = match crate::hovercard::setting(&user, global.as_ref(), "monospaced-textareas")
    {
        None => false,
        Some(Value::String(value)) => value == "enabled",
        Some(_) => return Err(PageError::Fallback("unusual textarea settings")),
    };
    let chunk_threshold = phab_app_files::storage::Engines::from_config(state.config())
        .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?
        .chunk_threshold();
    crate::celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?;
    Ok(AnswerSetup {
        block,
        chunk_threshold,
        monospaced,
    })
}

/// An `AphrontAjaxResponse` of `payload` with the resources the views
/// required.
fn answer<S: WebState>(
    state: &S,
    headers: &HeaderMap,
    resources: &Resources,
    payload: Value,
) -> Result<Response, PageError> {
    let map =
        crate::celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?;
    let answer = resources
        .ajax_answer(&map, state.config(), "default", payload)
        .ok_or(PageError::Fallback("resources Rust can't find"))?;
    let body = format!(
        "for (;;);{}",
        phab_conduit::json::encode(&Value::Object(answer))
    );
    let mut response = crate::datasource::ajax_response(state, headers, body);
    // PHP's markup, which the parity scripts compare.
    response.headers_mut().insert(
        HeaderName::from_static("x-phab-style"),
        HeaderValue::from_static("phabricator"),
    );
    Ok(response)
}

/// `buildEmptyResponse()`.
fn empty_answer<S: WebState>(state: &S, headers: &HeaderMap) -> Result<Response, PageError> {
    answer(
        state,
        headers,
        &Resources::new(0),
        json!({"inline": [], "view": null}),
    )
}

/// The renderer of the changeset the editor is in
/// (`getHTMLRendererByKey()`): unified (`1up`) or side by side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Renderer {
    OneUp,
    TwoUp,
}

impl Renderer {
    fn of(key: Option<&str>) -> Self {
        if key == Some("1up") {
            Self::OneUp
        } else {
            Self::TwoUp
        }
    }
}

/// `getRowScaffoldForInline()` of a view without a cell ID, hideable
/// (`PHUIDiffRevealIconView`), not hidden, in its table
/// (`PHUIDiffInlineCommentTableScaffold`).
fn scaffold(
    resources: &mut Resources,
    renderer: Renderer,
    on_right: bool,
    render: impl FnOnce(&mut Resources) -> String,
) -> String {
    let cell = |attributes: Attrs, content: &str| phutil_tag("td", &attributes, Some(content));
    let cells = match renderer {
        Renderer::OneUp => {
            let icon = changeset_inlines::reveal_icon(resources);
            let (left, right) = if on_right {
                (String::new(), icon)
            } else {
                (icon, String::new())
            };
            let view = render(resources);
            [
                cell(Attrs::new().with("class", "n"), &left),
                cell(Attrs::new().with("class", "n"), &right),
                cell(Attrs::new().with("class", "copy"), ""),
                cell(Attrs::new().with("colspan", "2"), &view),
            ]
            .concat()
        }
        Renderer::TwoUp => {
            let icon = changeset_inlines::reveal_icon(resources);
            let view = render(resources);
            if on_right {
                [
                    cell(Attrs::new().with("class", "n"), ""),
                    cell(Attrs::new().with("class", "left"), ""),
                    cell(Attrs::new().with("class", "n"), &icon),
                    cell(Attrs::new().with("class", "copy"), ""),
                    cell(Attrs::new().with("colspan", "2"), &view),
                ]
                .concat()
            } else {
                [
                    cell(Attrs::new().with("class", "n"), &icon),
                    cell(Attrs::new().with("class", "left"), &view),
                    cell(Attrs::new().with("class", "n"), ""),
                    cell(Attrs::new().with("class", "copy"), ""),
                    cell(Attrs::new().with("colspan", "2"), ""),
                ]
                .concat()
            }
        }
    };
    let row = javelin_tag(
        resources,
        "tr",
        Attrs::new()
            .with("class", "inline")
            .with("sigil", "inline-row")
            .with("meta", json!({ "hidden": false })),
        Some(&cells),
    );
    phutil_tag("table", &Attrs::new(), Some(&row))
}

/// `PHUIDiffInlineCommentEditView::render()`: the editor's form, with its
/// title, the remarkup control (`text` is the state the viewer edits) and
/// the "Save Draft" and "Cancel" buttons. Diffusion's comments have no
/// context, so no suggestion table.
fn render_editor(
    resources: &mut Resources,
    viewer: &WebUser,
    setup: &AnswerSetup,
    inline: &AuditInline,
    title: &str,
    text: &str,
    on_right: bool,
) -> String {
    let control_id = resources.unique_id();
    let textarea = remarkup_input(
        resources,
        &RemarkupInput {
            name: None,
            id: &control_id,
            value: text,
            chunk_threshold: setup.chunk_threshold,
            can_pin: false,
            sigil: Some("inline-content-text"),
            disable_full_screen: true,
            monospaced: setup.monospaced,
        },
    );
    let control = phutil_tag(
        "div",
        &Attrs::new()
            .with("class", "aphront-form-control grouped aphront-form-control-textarea aphront-form-control-nolabel"),
        Some(&crate::phui::div("aphront-form-input", &textarea)),
    );
    let title = crate::phui::div(
        "differential-inline-comment-edit-title",
        &crate::diff_html::escape(title),
    );
    let body = crate::phui::div("differential-inline-comment-edit-body", &control);
    let save = Button {
        text: Some("Save Draft".to_owned()),
        icon_last: true,
        ..Button::default()
    }
    .render(resources);
    let cancel = Button {
        text: Some("Cancel".to_owned()),
        color: Some("grey"),
        icon_last: true,
        view: TagView {
            sigils: vec!["inline-edit-cancel".to_owned()],
            ..TagView::default()
        },
        ..Button::default()
    }
    .render(resources);
    let buttons = javelin_tag(
        resources,
        "div",
        Attrs::new()
            .with("class", "differential-inline-comment-edit-buttons grouped")
            .with("sigil", "inline-edit-buttons"),
        Some(&format!("{save}{cancel}")),
    );
    let editor = javelin_tag(
        resources,
        "div",
        Attrs::new()
            .with("class", "differential-inline-comment-edit")
            .with("sigil", "differential-inline-comment")
            .with("meta", Value::Object(inline.view().metadata(on_right))),
        Some(&format!("{title}{body}{buttons}")),
    );
    let action = format!(
        "/diffusion/inline/edit/{}/",
        inline
            .commit_phid
            .as_ref()
            .map(Phid::as_str)
            .unwrap_or_default()
    );
    crate::phui::page::form(
        resources,
        &viewer.csrf_token,
        Attrs::new()
            .with("action", action)
            .with("method", "POST")
            .with("sigil", "inline-edit-form"),
        &editor,
    )
}

/// `newInlineResponse()`: the comment's ID and wire state, whether it can
/// suggest edits (never without a context), and its view.
fn inline_payload(inline: &AuditInline, state_map: &Value, view: &str) -> Value {
    json!({
        "inline": {
            "id": inline.id.to_string(),
            "state": state_map,
            "canSuggestEdit": false,
        },
        "view": view,
    })
}

/// `getContentStateMapForEdit()` (with `draft`) or `getContentStateMap()`.
fn wire_state(
    inline: &AuditInline,
    draft: Option<&Map<String, Value>>,
) -> Result<Value, PageError> {
    let mut map = inline.view().content_state_map();
    map["active"] = inline.content_state_for_edit(draft)?.storage_map();
    Ok(map)
}

/// The editor's answer: `buildScaffoldForView()` of the edit view, then
/// `newInlineResponse($inline, $view, true)`.
#[expect(
    clippy::too_many_arguments,
    reason = "the controller's state PHP keeps in properties"
)]
fn editor_answer<S: WebState>(
    state: &S,
    headers: &HeaderMap,
    viewer: &WebUser,
    setup: &AnswerSetup,
    inline: &AuditInline,
    draft: Option<&Map<String, Value>>,
    title: &str,
    renderer: Renderer,
    on_right: bool,
) -> Result<Response, PageError> {
    let text = inline.content_state_for_edit(draft)?.text;
    let wire = wire_state(inline, draft)?;
    let mut resources = Resources::new(setup.block);
    let view = scaffold(&mut resources, renderer, on_right, |resources| {
        render_editor(resources, viewer, setup, inline, title, &text, on_right)
    });
    answer(
        state,
        headers,
        &resources,
        inline_payload(inline, &wire, &view),
    )
}

/// `POST /diffusion/inline/edit/<commit PHID>/`.
pub(crate) async fn edit<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(phid): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    let request = LoginRequest::new(method, uri, headers.clone(), &body);
    if !request.is_post() {
        return Err(PageError::Fallback("requests which aren't posts"));
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    // `validateCSRF()`, which throws before its 404: the Ajax error of
    // the editor's requests (other requests are PHP's).
    crate::workflow::validate_csrf(state, &viewer, &request)?;
    // readRequestParameters(): the comment replied to, whatever the
    // operation.
    let reply_to = match request.nonempty_str("replyToCommentPHID") {
        Some(reply_phid) => Some(
            load_inline_by_phid(state, &viewer, reply_phid)
                .await?
                .ok_or_else(|| exception(format!("Failed to load comment \"{reply_phid}\".")))?,
        ),
        None => None,
    };
    let commit_phid = Phid::new(&phid);
    let op = request.str("op").unwrap_or_default();
    match op {
        "hide" | "show" => {
            let has_ids = request.str("ids").is_some_and(|ids| {
                ids.split(|c: char| c == ',' || c.is_ascii_whitespace())
                    .any(|id| !id.is_empty())
            });
            if has_ids {
                // Diffusion doesn't implement hideComments(): PHP fails.
                let method = if op == "hide" {
                    "hideComments"
                } else {
                    "showComments"
                };
                return Err(exception_of(
                    "PhutilMethodNotImplementedException",
                    format!(
                        "Method {method} in class DiffusionInlineCommentController is not \
                         implemented!"
                    ),
                ));
            }
            answer(state, &headers, &Resources::new(0), json!([]))
        }
        "done" => done(state, &headers, &viewer, &request).await,
        "delete" | "undelete" | "refdelete" | "cancel" | "draft" => {
            edit_draft(state, &headers, &viewer, &request, op, &commit_phid).await
        }
        "edit" => open_editor(state, &headers, &viewer, &request, &commit_phid).await,
        "save" => save(state, &headers, &viewer, &request, &commit_phid).await,
        _ => {
            create(
                state,
                &headers,
                &viewer,
                &request,
                (op, reply_to.as_ref()),
                &commit_phid,
            )
            .await
        }
    }
}

/// `done`: `loadCommentForDone()`, then the next state of the "Done"
/// checkbox.
async fn done<S: WebState>(
    state: &S,
    headers: &HeaderMap,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<Response, PageError> {
    let comment_id =
        int_param(request, "id")?.ok_or(PageError::Fallback("inline comments which don't load"))?;
    let mut inline = load_inline(state, viewer, comment_id)
        .await?
        .ok_or_else(|| exception(format!("Failed to load comment \"{comment_id}\".")))?;
    let commit_phid = inline
        .commit_phid
        .clone()
        .ok_or(PageError::Fallback("commits which don't load"))?;
    let owner = load_commit(state, viewer, &commit_phid)
        .await
        .map_err(|error| match error {
            PageError::Unhandled(_) => exception("Failed to load commit.".to_owned()),
            other => other,
        })?;
    let viewer_phid = &viewer.user.phid;
    let is_owner = owner.as_ref() == Some(viewer_phid);
    let is_author = &inline.author_phid == viewer_phid;
    if !(is_owner || (is_author && inline.is_draft())) {
        return Err(exception(
            "You can not mark this comment as complete: you did not author the commit and the \
             comment is not a draft you wrote."
                .to_owned(),
        ));
    }
    let (next, is_checked, draft_state) = next_done_state(inline.fixed_state.as_deref());
    inline.fixed_state = Some(next.to_owned());
    write_row(state, &inline).await?;
    answer(
        state,
        headers,
        &Resources::new(0),
        json!({"isChecked": is_checked, "draftState": draft_state}),
    )
}

/// `delete`, `undelete`, `refdelete` (confirmed), `cancel` and `draft` of
/// the viewer's draft on the commit.
async fn edit_draft<S: WebState>(
    state: &S,
    headers: &HeaderMap,
    viewer: &WebUser,
    request: &LoginRequest,
    op: &str,
    commit_phid: &Phid,
) -> Result<Response, PageError> {
    // isFormPost() (the token was checked): otherwise the dialog asks
    // first.
    let confirmed = request.exists("__form__") && !request.exists("__hisec__");
    if op == "refdelete" && !confirmed {
        return Err(PageError::Fallback("the confirmation of a deletion"));
    }
    let comment_id =
        int_param(request, "id")?.ok_or(PageError::Fallback("inline comments which don't load"))?;
    let actor = viewer.user.phid.clone();
    let mut inline = load_for_edit(state, viewer, comment_id, commit_phid).await?;
    if op == "cancel" && !request.bool("hasContentState") {
        return Err(no_content_state());
    }
    // The draft engine's object (getContainerObject()), and what it reads.
    load_commit(state, viewer, commit_phid).await?;
    has_draft_content(state, commit_phid, &actor).await?;
    match op {
        "delete" | "refdelete" => {
            inline.attributes.insert("editing".to_owned(), json!(false));
            inline.is_deleted = true;
        }
        "undelete" => inline.is_deleted = false,
        "cancel" => {
            inline.attributes.insert("editing".to_owned(), json!(false));
            inline.set_content_state(&ContentState::from_request(request));
        }
        _ => {
            write_versioned_draft(state, &inline, &actor, request).await?;
            synchronize(state, commit_phid, &actor).await?;
            return empty_answer(state, headers);
        }
    }
    save_comment(state, &inline, commit_phid, &actor).await?;
    empty_answer(state, headers)
}

/// `loadOrCreateDraft()` of the comment, with the editor's text as its
/// `inline.state` property.
async fn write_versioned_draft<S: WebState>(
    state: &S,
    inline: &AuditInline,
    actor: &Phid,
    request: &LoginRequest,
) -> Result<(), PageError> {
    let database = state.database();
    let table = database.table("draft", "draft_versioneddraft");
    let content = ContentState::from_request(request);
    let existing = newest_draft(state, inline.phid.as_str(), actor.as_str()).await?;
    let (id, mut properties) = if let Some(found) = existing {
        found
    } else {
        let sql = format!(
            "INSERT INTO {table} (objectPHID, authorPHID, version, properties, dateCreated, \
             dateModified) VALUES (?, ?, ?, '[]', ?, ?)"
        );
        let inserted = phab_db::sqlx::query(&sql)
            .bind(inline.phid.as_str())
            .bind(actor.as_str())
            .bind(inline.id)
            .bind(state.now())
            .bind(state.now())
            .execute(database.pool())
            .await
            .map_err(database_error)?;
        (
            i64::try_from(inserted.last_insert_id()).map_err(internal)?,
            Map::new(),
        )
    };
    properties.insert("inline.state".to_owned(), content.storage_map());
    let sql = format!("UPDATE {table} SET properties = ?, dateModified = ? WHERE id = ?");
    phab_db::sqlx::query(&sql)
        .bind(encode_attributes(properties))
        .bind(state.now())
        .bind(id)
        .execute(database.pool())
        .await
        .map_err(database_error)?;
    Ok(())
}

/// `on_right`, which the views' metadata shows as PHP read it.
fn on_right(request: &LoginRequest) -> Result<bool, PageError> {
    php_bool(request, "on_right").ok_or(PageError::Fallback("editors without a side"))
}

/// `edit`: the editor of the viewer's draft.
async fn open_editor<S: WebState>(
    state: &S,
    headers: &HeaderMap,
    viewer: &WebUser,
    request: &LoginRequest,
    commit_phid: &Phid,
) -> Result<Response, PageError> {
    let comment_id =
        int_param(request, "id")?.ok_or(PageError::Fallback("inline comments which don't load"))?;
    let on_right = on_right(request)?;
    let renderer = Renderer::of(request.str("renderer"));
    let setup = answer_setup(state, viewer, request).await?;
    let actor = viewer.user.phid.clone();
    let mut inline = load_for_edit(state, viewer, comment_id, commit_phid).await?;
    let mut dirty = false;
    if !inline.is_editing() {
        inline.is_deleted = false;
        inline.attributes.insert("editing".to_owned(), json!(true));
        dirty = true;
    }
    let mut draft = None;
    if request.bool("hasContentState") {
        inline.set_content_state(&ContentState::from_request(request));
        dirty = true;
    } else {
        draft = attached_draft(state, viewer, &inline).await?;
    }
    if dirty {
        load_commit(state, viewer, commit_phid).await?;
        has_draft_content(state, commit_phid, &actor).await?;
        save_comment(state, &inline, commit_phid, &actor).await?;
    }
    editor_answer(
        state,
        headers,
        viewer,
        &setup,
        &inline,
        draft.as_ref(),
        "Edit Inline Comment",
        renderer,
        on_right,
    )
}

/// `save`: the content state saved and committed, and the comment as PHP
/// draws it, rendered before anything is written.
async fn save<S: WebState>(
    state: &S,
    headers: &HeaderMap,
    viewer: &WebUser,
    request: &LoginRequest,
    commit_phid: &Phid,
) -> Result<Response, PageError> {
    let comment_id =
        int_param(request, "id")?.ok_or(PageError::Fallback("inline comments which don't load"))?;
    let on_right = request.bool("on_right");
    let renderer = Renderer::of(request.str("renderer"));
    let setup = answer_setup(state, viewer, request).await?;
    let actor = viewer.user.phid.clone();
    let mut inline = load_for_edit(state, viewer, comment_id, commit_phid).await?;
    if !request.bool("hasContentState") {
        return Err(no_content_state());
    }
    let posted = ContentState::from_request(request);
    inline.set_content_state(&posted);
    inline.attributes.insert("editing".to_owned(), json!(false));
    inline.is_deleted = false;
    inline
        .attributes
        .insert("inline.state.committed".to_owned(), posted.storage_map());
    // The draft engine's object, which is also the owner of the comment
    // (loadObjectOwnerPHID()).
    let owner = load_commit(state, viewer, commit_phid).await?;
    has_draft_content(state, commit_phid, &actor).await?;

    let view_inline = inline.view();
    let mut resources = Resources::new(setup.block);
    // buildRenderedCommentResponse(): the markup engine processes the
    // comment before the view renders.
    let markup = changeset_inlines::markup(
        state,
        viewer,
        &mut resources,
        std::slice::from_ref(&view_inline),
    )
    .await?;
    let context = Context {
        viewer: actor.clone(),
        owner,
        can_mark_done: false,
        names: HashMap::from([(actor.clone(), viewer.user.user_name.clone())]),
        markup,
        suggestions: HashMap::new(),
    };
    let row = match renderer {
        Renderer::OneUp => changeset_inlines::render_one_up_scaffold(
            &mut resources,
            &context,
            &view_inline,
            on_right,
        )?,
        Renderer::TwoUp => changeset_inlines::render_two_up_scaffold(
            &mut resources,
            &context,
            &[(&view_inline, on_right)],
        )?,
    };
    let view = phutil_tag("table", &Attrs::new(), Some(&row));
    let wire = wire_state(&inline, None)?;
    let response = answer(
        state,
        headers,
        &resources,
        inline_payload(&inline, &wire, &view),
    )?;
    save_comment(state, &inline, commit_phid, &actor).await?;
    Ok(response)
}

/// `new` and `reply` (and the operations PHP doesn't know): the comment
/// created on the commit's path, and its editor.
async fn create<S: WebState>(
    state: &S,
    headers: &HeaderMap,
    viewer: &WebUser,
    request: &LoginRequest,
    (op, reply_to): (&str, Option<&AuditInline>),
    commit_phid: &Phid,
) -> Result<Response, PageError> {
    if reply_to.is_none() && request.str("replyToCommentPHID").is_some() {
        // An empty one is saved as such.
        return Err(PageError::Fallback("replies to inline comments"));
    }
    let on_right = on_right(request)?;
    let renderer = Renderer::of(request.str("renderer"));
    // A reply takes the location of the comment it replies to.
    let (path_id, is_new, number, length) = if let Some(parent) = reply_to {
        (
            parent.path_id,
            parent.is_new_file,
            parent.line_number,
            parent.line_length,
        )
    } else {
        let path_id = php_int(request, "changesetID")?
            .ok_or(PageError::Fallback("paths which don't load"))?;
        let number =
            php_int(request, "number")?.ok_or(PageError::Fallback("comments without a line"))?;
        let length =
            php_int(request, "length")?.ok_or(PageError::Fallback("comments without a line"))?;
        (path_id, request.bool("is_new"), number, length)
    };
    if number < 0 || length < 0 {
        return Err(PageError::Fallback("comments on negative lines"));
    }
    let start_offset = php_int(request, "startOffset")?;
    let end_offset = php_int(request, "endOffset")?;
    let document_engine_key = request.str("documentEngineKey").map(str::to_owned);
    let setup = answer_setup(state, viewer, request).await?;
    let actor = viewer.user.phid.clone();
    // createComment(): the commit, then the path.
    let owner = load_commit(state, viewer, commit_phid).await?;
    let database = state.database();
    let sql = format!(
        "SELECT path FROM {} WHERE id = ?",
        database.table("repository", "repository_path")
    );
    phab_db::sqlx::query(&sql)
        .bind(path_id)
        .fetch_optional(database.pool())
        .await
        .map_err(database_error)?
        .ok_or_else(|| exception("Invalid path ID!".to_owned()))?;
    has_draft_content(state, commit_phid, &actor).await?;

    let mut attributes = Map::new();
    attributes.insert("editing".to_owned(), json!(true));
    attributes.insert("startOffset".to_owned(), json!(start_offset));
    attributes.insert("endOffset".to_owned(), json!(end_offset));
    if let Some(key) = &document_engine_key {
        attributes.insert("documentEngineKey".to_owned(), json!(key));
    }
    let mut inline = AuditInline {
        id: 0,
        phid: Phid::generate(PhidType::TRANSACTION_COMMENT, None),
        author_phid: actor.clone(),
        view_policy: "public".to_owned(),
        edit_policy: actor.as_str().to_owned(),
        transaction_phid: None,
        commit_phid: Some(commit_phid.clone()),
        path_id,
        is_new_file: is_new,
        line_number: number,
        line_length: length,
        // Your own inlines on your own commits are "Done" by default.
        fixed_state: (owner.as_ref() == Some(&actor)).then(|| "draft".to_owned()),
        reply_to: reply_to.map(|parent| parent.phid.as_str().to_owned()),
        content: String::new(),
        is_deleted: true,
        attributes,
    };
    if request.bool("hasContentState") {
        inline.set_content_state(&ContentState::from_request(request));
    }
    // Saved deleted, reloaded, then undeleted with its initial state.
    inline.id = insert_row(state, &inline).await?;
    purge_drafts(state, &inline.phid, &actor).await?;
    synchronize(state, commit_phid, &actor).await?;
    let initial = inline.content_state()?;
    // setContentSuggestionText(getDefaultSuggestionText()): null without a
    // context, which the storage map keeps.
    let mut initial_map = initial.storage_map();
    initial_map["suggestionText"] = Value::Null;
    inline
        .attributes
        .insert("inline.state.initial".to_owned(), initial_map.clone());
    inline.content.clone_from(&initial.text);
    inline
        .attributes
        .insert("inline.state".to_owned(), initial_map);
    inline.is_deleted = false;
    save_comment(state, &inline, commit_phid, &actor).await?;
    let title = if op == "reply" {
        "Reply to Inline Comment"
    } else {
        "New Inline Comment"
    };
    editor_answer(
        state, headers, viewer, &setup, &inline, None, title, renderer, on_right,
    )
}

/// `updateCommentContentState()`'s exception, for a post without a
/// content state.
fn no_content_state() -> PageError {
    exception(
        "Attempting to update comment content state, but request has no content state.".to_owned(),
    )
}

/// The `INSERT` of a new comment (`LiskDAO::insert()`), its ID.
async fn insert_row<S: WebState>(state: &S, inline: &AuditInline) -> Result<i64, PageError> {
    let database = state.database();
    let sql = format!(
        "INSERT INTO {} (phid, transactionPHID, authorPHID, viewPolicy, editPolicy, \
         commentVersion, content, contentSource, isDeleted, dateCreated, dateModified, \
         commitPHID, pathID, isNewFile, lineNumber, lineLength, fixedState, hasReplies, \
         replyToCommentPHID, legacyCommentID, attributes) \
         VALUES (?, NULL, ?, 'public', ?, 1, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, NULL, ?)",
        database.table("audit", "audit_transaction_comment")
    );
    let inserted = phab_db::sqlx::query(&sql)
        .bind(inline.phid.as_str())
        .bind(inline.author_phid.as_str())
        .bind(inline.author_phid.as_str())
        .bind(&inline.content)
        .bind(LEGACY_SOURCE)
        .bind(i64::from(inline.is_deleted))
        .bind(state.now())
        .bind(state.now())
        .bind(inline.commit_phid.as_ref().map(Phid::as_str))
        .bind(inline.path_id)
        .bind(i64::from(inline.is_new_file))
        .bind(inline.line_number)
        .bind(inline.line_length)
        .bind(inline.fixed_state.as_deref())
        .bind(inline.reply_to.as_deref())
        .bind(encode_attributes(inline.attributes.clone()))
        .execute(database.pool())
        .await
        .map_err(database_error)?;
    i64::try_from(inserted.last_insert_id()).map_err(internal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renderers_default_to_two_up_like_php() {
        assert_eq!(Renderer::of(Some("1up")), Renderer::OneUp);
        assert_eq!(Renderer::of(Some("2up")), Renderer::TwoUp);
        assert_eq!(Renderer::of(Some("x")), Renderer::TwoUp);
        assert_eq!(Renderer::of(None), Renderer::TwoUp);
    }
}
