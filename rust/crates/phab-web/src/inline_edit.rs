//! `POST /differential/comment/inline/edit/<id>/`
//! (`DifferentialInlineCommentEditController` and
//! `PhabricatorInlineCommentController`): the Ajax operations of the inline
//! comment editor of PHP's revision pages, which change a draft inline
//! comment without rendering it.
//!
//! Ported: hiding and showing comments (`hide`, `show`), marking one done
//! (`done`), deleting and restoring a draft (`delete`, `undelete`, and
//! `refdelete` once confirmed), closing the editor (`cancel`), saving
//! the editor's text as a versioned draft (`draft`), saving it (`save`),
//! and opening the editor: a new comment or a reply (`new`, `reply`, and
//! the operations PHP doesn't know), or a draft (`edit`), answered with
//! PHP's `PHUIDiffInlineCommentEditView` in its row scaffold. Each writes
//! the rows PHP's does: the comment's row as `DifferentialInlineComment::
//! save()` saves it, the purge of its versioned drafts, and the "has
//! draft" edge of the revision as `DifferentialRevisionDraftEngine`
//! synchronizes it.
//!
//! Left to PHP, before anything is written (421, replayed with the body):
//! the confirmation dialog of `refdelete`, replies outside `new` and
//! `reply`, requests PHP refuses (a bad CSRF token, a 404; comments or
//! revisions which don't load or which the viewer may not edit,
//! changesets of other revisions, exceptions), values Rust doesn't read as
//! PHP (attributes, draft properties, IDs which are not integers, editors
//! without a side), and the editor of a comment whose context PHP's cache
//! holds. A comment's context (`needInlineContext()`: on a changeset with
//! a single hunk at the top of the file), which the editor shows as a
//! suggestion table, is computed as PHP does; PHP would also store it in
//! its cache, which Rust doesn't write (a later read computes the same).

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, Uri};
use axum::response::Response;
use phab_app_differential::edit::{decode_attributes, encode_attributes};
use phab_app_differential::storage::{self, Revision};
use phab_core::{Phid, php};
use phab_db::rows;
use phab_policy::application;
use serde_json::{Map, Value, json};

use crate::changeset_inlines::{self, Context, PhpInt};
use crate::error::PageError;
use crate::harbormaster::{self, Scope, internal};
use crate::login::request::LoginRequest;
use crate::phui::{Attrs, Resources, javelin_tag, phutil_tag};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorOldWorldContentSource`, which `getTransactionCommentForSave()`
/// gives the comment.
pub(crate) const LEGACY_SOURCE: &str = r#"{"source":"legacy","params":[]}"#;

/// `PhabricatorObjectHasDraftEdgeType`.
pub(crate) const OBJECT_HAS_DRAFT: i64 = 64;

/// `PhabricatorDiffInlineCommentQuery::INLINE_CONTEXT_CACHE_VERSION`.
pub(crate) const CONTEXT_CACHE_VERSION: i64 = 1;

pub(crate) fn database_error(error: phab_db::sqlx::Error) -> PageError {
    PageError::from(phab_db::DbError::from(error))
}

/// A `differential_transaction_comment` row of an inline comment
/// (`DifferentialDiffInlineCommentQuery`: one with a changeset).
struct Inline {
    id: i64,
    phid: Phid,
    author_phid: Phid,
    view_policy: String,
    edit_policy: String,
    revision_phid: Option<Phid>,
    transaction_phid: Option<Phid>,
    changeset_id: i64,
    is_new_file: bool,
    line_number: i64,
    line_length: i64,
    reply_to: Option<String>,
    fixed_state: Option<String>,
    content: String,
    is_deleted: bool,
    attributes: Map<String, Value>,
}

impl Inline {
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

    /// `isDraft()`.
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

    /// The comment as the detail view reads it.
    fn view(&self) -> changeset_inlines::Inline {
        changeset_inlines::Inline {
            id: self.id,
            phid: self.phid.as_str().to_owned(),
            changeset_id: self.changeset_id,
            is_new_file: self.is_new_file,
            line: PhpInt::Str(self.line_number),
            length: PhpInt::Str(self.line_length),
            author: self.author_phid.clone(),
            content: self.content.clone(),
            transaction_phid: self
                .transaction_phid
                .as_ref()
                .map(|phid| phid.as_str().to_owned()),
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

/// The inline comment with this ID, if the viewer can see it
/// (`loadCommentByID()`); PHP fails on the others.
async fn load_inline<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
) -> Result<Inline, PageError> {
    load_inline_where(state, viewer, "id = ?", id.to_string()).await
}

/// The inline comment with this PHID, if the viewer can see it
/// (`loadCommentByPHID()`); PHP fails on the others.
async fn load_inline_by_phid<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &str,
) -> Result<Inline, PageError> {
    load_inline_where(state, viewer, "phid = ?", phid.to_owned()).await
}

async fn load_inline_where<S: WebState>(
    state: &S,
    viewer: &WebUser,
    condition: &str,
    value: String,
) -> Result<Inline, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id, phid, authorPHID, viewPolicy, editPolicy, revisionPHID, transactionPHID, \
           changesetID, isNewFile, lineNumber, lineLength, replyToCommentPHID, fixedState, \
           content, isDeleted, attributes FROM {} \
         WHERE {condition} AND changesetID IS NOT NULL",
        database.table("differential", "differential_transaction_comment")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(value)
        .fetch_optional(database.pool())
        .await
        .map_err(database_error)?
        .ok_or(PageError::Fallback("inline comments which don't load"))?;
    let attributes = decode_attributes(&rows::text(&row, "attributes")?)
        .ok_or(PageError::Fallback("unusual inline comment attributes"))?;
    let inline = Inline {
        id: rows::int(&row, "id")?,
        phid: Phid::new(rows::text(&row, "phid")?),
        author_phid: Phid::new(rows::text(&row, "authorPHID")?),
        view_policy: rows::text(&row, "viewPolicy")?,
        edit_policy: rows::text(&row, "editPolicy")?,
        revision_phid: rows::opt_phid(&row, "revisionPHID")?,
        transaction_phid: rows::opt_phid(&row, "transactionPHID")?,
        changeset_id: rows::int(&row, "changesetID")?,
        is_new_file: rows::flag(&row, "isNewFile")?,
        line_number: rows::int(&row, "lineNumber")?,
        line_length: rows::int(&row, "lineLength")?,
        reply_to: rows::opt_text(&row, "replyToCommentPHID")?,
        fixed_state: rows::opt_text(&row, "fixedState")?,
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
        return Err(PageError::Fallback("inline comments which don't load"));
    }
    Ok(inline)
}

/// `newCommentPreviewContent()` of `DifferentialRevisionEditEngine`: the
/// viewer's draft inline comments `phids` which a comment form's preview
/// publishes, reloaded (`withIDs()`, newest first) and drawn by
/// `PHUIDiffInlineCommentPreviewListView` with their own markup engine, in
/// `<div id="inline-comment-preview">`; nothing without any. Drafts with
/// suggestions or of document engines are left to PHP.
pub(crate) async fn preview_content<S: WebState>(
    state: &S,
    viewer: &WebUser,
    resources: &mut Resources,
    phids: &[String],
) -> Result<String, PageError> {
    if phids.is_empty() {
        return Ok(String::new());
    }
    let mut inlines = Vec::with_capacity(phids.len());
    for phid in phids {
        let inline = load_inline_by_phid(state, viewer, phid).await?;
        if inline.author_phid != viewer.user.phid || inline.transaction_phid.is_some() {
            return Err(PageError::Fallback("previews of other inline comments"));
        }
        inlines.push(inline.view());
    }
    inlines.sort_by_key(|inline| std::cmp::Reverse(inline.id));
    inlines.dedup_by_key(|inline| inline.id);
    if inlines
        .iter()
        .any(|inline| inline.has_suggestion() || inline.has_document_engine())
    {
        return Err(PageError::Fallback(
            "previews of inline comments with suggestions",
        ));
    }
    let markup = changeset_inlines::markup(state, viewer, resources, &inlines).await?;
    let author = (&viewer.user.phid, viewer.user.user_name.as_str());
    let mut views = String::new();
    for inline in &inlines {
        views.push_str(&changeset_inlines::render_preview_detail(
            resources, author, &markup, inline,
        )?);
    }
    Ok(phutil_tag(
        "div",
        &Attrs::new().with("id", "inline-comment-preview"),
        Some(&views),
    ))
}

/// The revision with this ID, if the viewer can see it; PHP fails on the
/// others.
async fn visible_revision<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
) -> Result<Revision, PageError> {
    let database = state.database();
    let found = storage::load_revisions_by_id(database, &[id]).await?;
    storage::visible_revisions(
        database,
        state.config(),
        &viewer.user.viewer(),
        found,
        state.now(),
    )
    .await
    .map_err(internal)?
    .pop()
    .ok_or(PageError::Fallback("revisions which don't load"))
}

/// `loadCommentForDone()`: the comment, which the revision's author may
/// mark done, as may the author of a draft.
async fn load_for_done<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
) -> Result<Inline, PageError> {
    let inline = load_inline(state, viewer, id).await?;
    let changeset = storage::load_changeset_diff_ids(state.database(), &[inline.changeset_id])
        .await?
        .remove(&inline.changeset_id)
        .ok_or(PageError::Fallback("changesets which don't load"))?;
    let diff = match crate::diff_page::load_diff(state, viewer, changeset).await {
        Ok(diff) => diff,
        Err(PageError::NotFound | PageError::PolicyDenied | PageError::Rejected(_)) => {
            return Err(PageError::Fallback("diffs which don't load"));
        }
        Err(error) => return Err(error),
    };
    let revision_id = diff
        .revision_id
        .ok_or(PageError::Fallback("revisions which don't load"))?;
    let revision = visible_revision(state, viewer, revision_id).await?;
    let viewer_phid = &viewer.user.phid;
    let is_owner = revision.author_phid.as_ref() == Some(viewer_phid);
    let is_author = &inline.author_phid == viewer_phid;
    if !(is_owner || (is_author && inline.is_draft())) {
        return Err(PageError::Fallback(
            "inline comments the viewer may not mark done",
        ));
    }
    Ok(inline)
}

/// `save`: the content state saved and committed, and the comment as PHP
/// draws it (`buildRenderedCommentResponse()`), rendered before anything
/// is written. Its context (`needInlineContext()`) only says whether it can
/// suggest edits; Rust computes it as PHP does and doesn't write PHP's cache
/// of it. Suggestions are left to PHP.
async fn save_op<S: WebState>(
    state: &S,
    headers: &HeaderMap,
    viewer: &WebUser,
    request: &LoginRequest,
    revision_id: i64,
) -> Result<Response, PageError> {
    let comment_id =
        int_param(request, "id")?.ok_or(PageError::Fallback("inline comments which don't load"))?;
    let on_right = request.bool("on_right");
    let renderer = Renderer::of(request.str("renderer"));
    let setup = answer_setup(state, viewer, request).await?;
    let actor = viewer.user.phid.clone();
    let revision = visible_revision(state, viewer, revision_id).await?;
    let mut inline = load_editable(state, viewer, comment_id, &revision).await?;
    if !request.bool("hasContentState") {
        // updateCommentContentState() throws.
        return Err(PageError::Fallback("saves without a content state"));
    }
    let posted = ContentState::from_request(request);
    if posted.has_suggestion {
        return Err(PageError::Fallback("inline comments with suggestions"));
    }
    if inline
        .attributes
        .get("documentEngineKey")
        .is_some_and(|key| !key.is_null())
    {
        return Err(PageError::Fallback("inline comments of document engines"));
    }
    inline.content.clone_from(&posted.text);
    inline
        .attributes
        .insert("inline.state".to_owned(), posted.storage_map());
    inline.attributes.insert("editing".to_owned(), json!(false));
    inline.is_deleted = false;
    inline
        .attributes
        .insert("inline.state.committed".to_owned(), posted.storage_map());
    has_draft_content(state, &revision, &actor).await?;
    let can_suggest = inline.reply_to.is_none() && has_context(state, &inline).await?;

    let view_inline = inline.view();
    let mut resources = Resources::new(setup.block);
    let markup = changeset_inlines::markup(
        state,
        viewer,
        &mut resources,
        std::slice::from_ref(&view_inline),
    )
    .await?;
    let context = Context {
        viewer: actor.clone(),
        owner: revision.author_phid.clone(),
        can_mark_done: false,
        names: std::collections::HashMap::from([(actor.clone(), viewer.user.user_name.clone())]),
        markup,
        suggestions: std::collections::HashMap::new(),
        side_unknown: request.str("on_right").is_none(),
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
    let payload = json!({
        "inline": {
            "id": inline.id.to_string(),
            "state": view_inline.content_state_map(),
            "canSuggestEdit": can_suggest,
        },
        "view": view,
    });
    let response = answer(state, headers, &resources, payload)?;
    save(state, inline, &revision, &actor).await?;
    Ok(response)
}

/// Whether the comment has a context (`getInlineContext()`), as
/// `newInlineContextMap()` builds it: a changeset of one hunk from the
/// files' first lines.
async fn has_context<S: WebState>(state: &S, inline: &Inline) -> Result<bool, PageError> {
    let changeset =
        phab_diff::storage::load_changesets_by_id(state.database(), &[inline.changeset_id])
            .await
            .map_err(|error| match error {
                phab_diff::storage::StorageError::Database(error) => internal(error),
                _ => PageError::Fallback("hunks Rust can't read"),
            })?
            .pop();
    let Some(changeset) = changeset else {
        return Ok(false);
    };
    Ok(changeset_inlines::inline_context(
        &changeset,
        inline.is_new_file,
        inline.line_number,
        inline.line_length,
    )?
    .is_some())
}

/// `canEditInlineComment()` of the viewer's draft on the revision.
async fn load_editable<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
    revision: &Revision,
) -> Result<Inline, PageError> {
    let inline = load_inline(state, viewer, id).await?;
    if inline.author_phid != viewer.user.phid
        || !inline.is_draft()
        || inline.revision_phid.as_ref() != Some(&revision.phid)
    {
        return Err(PageError::Fallback(
            "inline comments the viewer may not edit",
        ));
    }
    Ok(inline)
}

/// `loadCommentByIDForEdit()`: the viewer's draft on the revision of the
/// URI, whose context (`needInlineContext()`) Rust computes as PHP does
/// for what it would refuse, without writing PHP's cache (a later read
/// computes the same).
async fn load_for_edit<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
    revision: &Revision,
) -> Result<Inline, PageError> {
    let inline = load_editable(state, viewer, id, revision).await?;
    if !inline.has_document_engine()
        && let Some(changeset) = load_changeset(state, inline.changeset_id).await?
    {
        changeset_inlines::inline_context(
            &changeset,
            inline.is_new_file,
            inline.line_number,
            inline.line_length,
        )?;
    }
    Ok(inline)
}

/// `(string)` of a stored value, for the values Rust casts as PHP.
fn php_string(value: Option<&Value>) -> Result<String, PageError> {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => Ok(String::new()),
        Some(Value::Bool(true)) => Ok("1".to_owned()),
        Some(Value::String(text)) => Ok(text.clone()),
        Some(Value::Number(number)) if number.is_i64() || number.is_u64() => Ok(number.to_string()),
        Some(_) => Err(PageError::Fallback("unusual inline comment states")),
    }
}

/// A content state (`PhabricatorDiffInlineCommentContentState`): the text,
/// whether it suggests an edit, and the suggestion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContentState {
    pub(crate) text: String,
    pub(crate) has_suggestion: bool,
    pub(crate) suggestion: String,
}

impl ContentState {
    /// `readStorageMap()`.
    pub(crate) fn read(map: &Map<String, Value>) -> Result<Self, PageError> {
        Ok(Self {
            text: php_string(map.get("text"))?,
            has_suggestion: map.get("hasSuggestion").is_some_and(php::is_truthy),
            suggestion: php_string(map.get("suggestionText"))?,
        })
    }

    /// `newStorageMapFromRequest()`.
    pub(crate) fn from_request(request: &LoginRequest) -> Self {
        Self {
            text: request.str("text").unwrap_or_default().to_owned(),
            has_suggestion: request.bool("hasSuggestion"),
            suggestion: request.str("suggestionText").unwrap_or_default().to_owned(),
        }
    }

    /// `newStorageMap()`.
    pub(crate) fn storage_map(&self) -> Value {
        json!({
            "text": self.text,
            "hasSuggestion": self.has_suggestion,
            "suggestionText": self.suggestion,
        })
    }

    /// `isEmptyContentState()`.
    pub(crate) fn is_empty(&self) -> bool {
        self.text.is_empty() && (!self.has_suggestion || self.suggestion.is_empty())
    }
}

/// The properties of a versioned draft, decoded.
fn draft_properties(text: &str) -> Result<Map<String, Value>, PageError> {
    decode_attributes(text).ok_or(PageError::Fallback("unusual versioned draft properties"))
}

/// The properties of the newest versioned draft of `object` by `author`
/// (`PhabricatorVersionedDraft::loadDraft()`), with its ID.
pub(crate) async fn newest_draft<S: WebState>(
    state: &S,
    object: &str,
    author: &str,
) -> Result<Option<(i64, Map<String, Value>)>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id, properties FROM {} WHERE objectPHID = ? AND authorPHID = ? \
         ORDER BY version DESC LIMIT 1",
        database.table("draft", "draft_versioneddraft")
    );
    let Some(row) = phab_db::sqlx::query(&sql)
        .bind(object)
        .bind(author)
        .fetch_optional(database.pool())
        .await
        .map_err(database_error)?
    else {
        return Ok(None);
    };
    Ok(Some((
        rows::int(&row, "id")?,
        draft_properties(&rows::text(&row, "properties")?)?,
    )))
}

/// `PhabricatorDraftEngine::synchronize()` of the revision for the viewer:
/// the "has draft" edge, when the viewer's versioned draft of the revision
/// has a comment or actions, or one of their drafts on it isn't void.
pub(crate) async fn synchronize<S: WebState>(
    state: &S,
    revision: &Revision,
    viewer: &Phid,
) -> Result<(), PageError> {
    let has_draft = has_draft_content(state, revision, viewer).await?;
    let database = state.database();
    let table = database.table("differential", "edge");
    let query = if has_draft {
        // The edge type has no inverse and no data.
        format!(
            "INSERT INTO {table} (src, type, dst, dateCreated, seq, dataID) \
             VALUES (?, ?, ?, ?, 0, NULL) ON DUPLICATE KEY UPDATE dataID = VALUES(dataID)"
        )
    } else {
        format!("DELETE FROM {table} WHERE src = ? AND type = ? AND dst = ?")
    };
    let mut query = phab_db::sqlx::query(&query)
        .bind(revision.phid.as_str())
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

/// `hasAnyDraftContent()` of `DifferentialRevisionDraftEngine`.
async fn has_draft_content<S: WebState>(
    state: &S,
    revision: &Revision,
    viewer: &Phid,
) -> Result<bool, PageError> {
    if let Some((_, properties)) =
        newest_draft(state, revision.phid.as_str(), viewer.as_str()).await?
        && ["comment", "actions"]
            .iter()
            .any(|key| properties.get(*key).is_some_and(php::is_truthy))
    {
        return Ok(true);
    }
    // withPublishableComments(): the viewer's drafts which aren't void,
    // with the text of their versioned draft while they are edited.
    let database = state.database();
    let sql = format!(
        "SELECT phid, content, attributes FROM {} WHERE changesetID IS NOT NULL AND \
         revisionPHID = ? AND authorPHID = ? AND isDeleted = 0 AND transactionPHID IS NULL \
         ORDER BY id DESC",
        database.table("differential", "differential_transaction_comment")
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(revision.phid.as_str())
        .bind(viewer.as_str())
        .fetch_all(database.pool())
        .await
        .map_err(database_error)?;
    for row in &found {
        let attributes = decode_attributes(&rows::text(row, "attributes")?)
            .ok_or(PageError::Fallback("unusual inline comment attributes"))?;
        let mut state_now = match attributes.get("inline.state") {
            Some(Value::Object(map)) => ContentState::read(map)?,
            _ => ContentState {
                text: String::new(),
                has_suggestion: false,
                suggestion: String::new(),
            },
        };
        state_now.text = rows::opt_text(row, "content")?.unwrap_or_default();
        if attributes.get("editing").is_some_and(php::is_truthy) {
            let phid = rows::text(row, "phid")?;
            // loadDrafts(): the draft of the highest version.
            if let Some((_, properties)) = newest_draft(state, &phid, viewer.as_str()).await?
                && let Some(Value::Object(map)) = properties.get("inline.state")
            {
                state_now = ContentState::read(map)?;
            }
        }
        if !state_now.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `saveComment()`: the comment's row as `getTransactionCommentForSave()`
/// saves it, the purge of its versioned drafts, then the draft engine.
async fn save<S: WebState>(
    state: &S,
    inline: Inline,
    revision: &Revision,
    viewer: &Phid,
) -> Result<(), PageError> {
    write_row(state, &inline).await?;
    let database = state.database();
    let purge = format!(
        "DELETE FROM {} WHERE objectPHID = ? AND authorPHID = ?",
        database.table("draft", "draft_versioneddraft")
    );
    phab_db::sqlx::query(&purge)
        .bind(inline.phid.as_str())
        .bind(viewer.as_str())
        .execute(database.pool())
        .await
        .map_err(database_error)?;
    synchronize(state, revision, viewer).await
}

/// `DifferentialInlineComment::save()`: the policies, the legacy content
/// source and version 1, with the comment's values.
async fn write_row<S: WebState>(state: &S, inline: &Inline) -> Result<(), PageError> {
    let database = state.database();
    let sql = format!(
        "UPDATE {} SET viewPolicy = 'public', editPolicy = ?, contentSource = ?, \
         commentVersion = 1, content = ?, isDeleted = ?, fixedState = ?, attributes = ?, \
         dateModified = ? WHERE id = ?",
        database.table("differential", "differential_transaction_comment")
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

/// The next state of "Done" and the answer's `isChecked` and
/// `draftState`.
pub(crate) fn next_done_state(state: Option<&str>) -> (&'static str, bool, bool) {
    match state {
        Some("draft") => ("undone", false, false),
        Some("undraft") => ("done", true, false),
        Some("done") => ("undraft", false, true),
        _ => ("draft", true, true),
    }
}

/// `getInt()` of a parameter which must be an integer for Rust: absent
/// is `None`, like PHP's `null`.
pub(crate) fn int_param(request: &LoginRequest, name: &str) -> Result<Option<i64>, PageError> {
    match request.str(name) {
        None => Ok(None),
        Some(value) if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) => {
            value
                .parse()
                .map(Some)
                .map_err(|_| PageError::Fallback("IDs which are not integers"))
        }
        Some(_) => Err(PageError::Fallback("IDs which are not integers")),
    }
}

/// `buildEmptyResponse()`.
pub(crate) fn empty_response() -> Response {
    crate::diffusion::ajax_response(&json!({"inline": [], "view": null}))
}

/// `POST /differential/comment/inline/edit/<id>/`.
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
    viewer
        .require_application(state, application::DIFFERENTIAL)
        .await?;
    let revision_id: i64 = id
        .parse()
        .map_err(|_| PageError::Fallback("unusual revision IDs"))?;
    let request = LoginRequest::new(method, uri, headers, &body);
    if !request.is_post() {
        return Err(PageError::Fallback("requests which aren't posts"));
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    // `validateCSRF()`, which throws before its 404: the Ajax error of
    // the editor's requests (other requests are PHP's).
    crate::workflow::validate_csrf(state, &viewer, &request)?;
    let op = request.str("op").unwrap_or_default();
    // readRequestParameters(): the comment replied to, whatever the
    // operation; only `new` and `reply` (and the operations PHP doesn't
    // know, which are `new`) read it here.
    let creates = !matches!(
        op,
        "hide"
            | "show"
            | "done"
            | "delete"
            | "undelete"
            | "refdelete"
            | "cancel"
            | "draft"
            | "save"
            | "edit"
    );
    if !creates && request.nonempty_str("replyToCommentPHID").is_some() {
        return Err(PageError::Fallback("replies to inline comments"));
    }
    match op {
        "hide" | "show" => hide_or_show(state, &viewer, &request, op == "hide").await,
        "done" => done(state, &viewer, &request).await,
        "delete" | "undelete" | "refdelete" | "cancel" | "draft" => {
            edit_draft(state, &viewer, &request, op, revision_id).await
        }
        "save" => {
            let headers = request.headers().clone();
            save_op(state, &headers, &viewer, &request, revision_id).await
        }
        "edit" => open_editor(state, &viewer, &request, revision_id).await,
        _ => create(state, &viewer, &request, op, revision_id).await,
    }
}

/// The context of the comment the editor opens (`needInlineContext()`):
/// none with a document engine; the one in PHP's cache when it has one
/// ([`changeset_inlines::context_from_cache()`]); else computed as PHP
/// does (which PHP would then cache: Rust doesn't write PHP's cache, a
/// later read computes the same).
async fn edit_context<S: WebState>(
    state: &S,
    viewer: &WebUser,
    inline: &Inline,
) -> Result<Option<changeset_inlines::InlineContext>, PageError> {
    if inline.has_document_engine() {
        return Ok(None);
    }
    let key = format!("inline({}).context(v{CONTEXT_CACHE_VERSION})", inline.phid);
    let scope = Scope::new(state, viewer);
    let cached = phab_app_diffusion::cache::read(&scope.request(), std::slice::from_ref(&key))
        .await
        .map_err(harbormaster::method_error)?;
    if let Some(Some(data)) = cached.first()
        && let changeset_inlines::CachedContext::Context(context) =
            changeset_inlines::context_from_cache(data)?
    {
        return Ok(Some(context));
    }
    match load_changeset(state, inline.changeset_id).await? {
        None => Ok(None),
        Some(changeset) => changeset_inlines::inline_context(
            &changeset,
            inline.is_new_file,
            inline.line_number,
            inline.line_length,
        ),
    }
}

/// The changeset with its hunks (`DifferentialChangesetQuery`).
async fn load_changeset<S: WebState>(
    state: &S,
    id: i64,
) -> Result<Option<phab_diff::Changeset>, PageError> {
    Ok(
        phab_diff::storage::load_changesets_by_id(state.database(), &[id])
            .await
            .map_err(|error| match error {
                phab_diff::storage::StorageError::Database(error) => internal(error),
                _ => PageError::Fallback("hunks Rust can't read"),
            })?
            .pop(),
    )
}

/// `PHUIDiffInlineCommentEditView::newCorpusView()`: the suggestion table,
/// the context's head and tail lines (with their line numbers) around the
/// suggestion's text area.
fn corpus_view(
    resources: &mut Resources,
    context: &changeset_inlines::InlineContext,
    suggestion: &str,
) -> String {
    use std::fmt::Write as _;

    use crate::diff_html::escape;
    let rows = |lines: &[String], first: usize| -> String {
        let mut html = String::new();
        for (index, line) in lines.iter().enumerate() {
            let _ = write!(
                html,
                "<tr><td class=\"inline-suggestion-line-cell PhabricatorMonospaced\">{}</td>\
                 <td class=\"inline-suggestion-text-cell PhabricatorMonospaced\">{}</td></tr>",
                first + index,
                escape(line)
            );
        }
        html
    };
    let count = phab_diff::lines::split_lines(suggestion).len();
    let textarea = javelin_tag(
        resources,
        "textarea",
        Attrs::new()
            .with("class", "inline-suggestion-input PhabricatorMonospaced")
            .with("rows", (count + 1).max(3).to_string())
            .with("sigil", "inline-content-suggestion"),
        Some(&escape(&format!("\n{suggestion}"))),
    );
    format!(
        "<div class=\"inline-suggestion\"><table class=\"inline-suggestion-table\"><tbody>{}\
         <tr class=\"inline-suggestion-input-row\"><td class=\"inline-suggestion-line-cell\"></td>\
         <td class=\"inline-suggestion-input-cell\">{textarea}</td></tr>{}</tbody></table></div>",
        rows(&context.head, context.head_first),
        rows(&context.tail, context.tail_first),
    )
}

/// The viewer's versioned draft of the comment, attached when they edit it
/// (`loadAndAttachVersionedDrafts()`).
async fn attached_draft<S: WebState>(
    state: &S,
    viewer: &WebUser,
    inline: &Inline,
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

/// The editor's answer: `buildScaffoldForView()` of the edit view
/// (`PHUIDiffInlineCommentEditView`), then
/// `newInlineResponse($inline, $view, true)`.
fn editor_answer<S: WebState>(
    state: &S,
    (viewer, request, setup): (&WebUser, &LoginRequest, &AnswerSetup),
    (inline, draft, context): (
        &Inline,
        Option<&Map<String, Value>>,
        Option<&changeset_inlines::InlineContext>,
    ),
    (title, revision_id, on_right): (&str, i64, bool),
) -> Result<Response, PageError> {
    let renderer = Renderer::of(request.str("renderer"));
    let edited = inline.content_state_for_edit(draft)?;
    let view_inline = inline.view();
    // getContentStateMapForEdit().
    let mut wire = view_inline.content_state_map();
    wire["active"] = edited.storage_map();
    let action = format!("/differential/comment/inline/edit/{revision_id}/");
    let mut resources = Resources::new(setup.block);
    let view =
        crate::diffusion::inline_edit::scaffold(&mut resources, renderer, on_right, |resources| {
            let corpus = context.map_or_else(String::new, |context| {
                corpus_view(resources, context, &edited.suggestion)
            });
            crate::diffusion::inline_edit::render_editor(
                resources,
                viewer,
                setup,
                (&view_inline, &action, &corpus),
                title,
                &edited.text,
                on_right,
            )
        });
    // newInlineResponse(): replies can't suggest edits.
    let can_suggest = inline.reply_to.is_none() && context.is_some();
    answer(
        state,
        request.headers(),
        &resources,
        json!({
            "inline": {
                "id": inline.id.to_string(),
                "state": wire,
                "canSuggestEdit": can_suggest,
            },
            "view": view,
        }),
    )
}

/// `getBool('on_right')`, which the editor's requests send.
fn on_right(request: &LoginRequest) -> Result<bool, PageError> {
    crate::diffusion::inline_edit::php_bool(request, "on_right")
        .ok_or(PageError::Fallback("editors without a side"))
}

/// `edit`: the editor of the viewer's draft, saved first when it wasn't
/// being edited or the post has a content state, with the versioned draft
/// PHP shows otherwise. Comments with a context (a suggestion table) are
/// PHP's.
async fn open_editor<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    revision_id: i64,
) -> Result<Response, PageError> {
    let comment_id =
        int_param(request, "id")?.ok_or(PageError::Fallback("inline comments which don't load"))?;
    let on_right = on_right(request)?;
    let setup = answer_setup(state, viewer, request).await?;
    let actor = viewer.user.phid.clone();
    let revision = visible_revision(state, viewer, revision_id).await?;
    let mut inline = load_editable(state, viewer, comment_id, &revision).await?;
    let context = edit_context(state, viewer, &inline).await?;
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
    let response = editor_answer(
        state,
        (viewer, request, &setup),
        (&inline, draft.as_ref(), context.as_ref()),
        ("Edit Inline Comment", revision_id, on_right),
    )?;
    if dirty {
        has_draft_content(state, &revision, &actor).await?;
        save(state, inline, &revision, &actor).await?;
    }
    Ok(response)
}

/// `new` and `reply` (and the operations PHP doesn't know): the comment
/// created on the changeset (a reply where the comment it replies to is),
/// saved deleted, then undeleted with its initial content state, "Done" as
/// a draft when the viewer wrote the revision; the answer is the editor.
/// Comments on one-hunk changesets from the files' first lines have a
/// context, which the editor shows as a suggestion table.
#[expect(
    clippy::too_many_lines,
    reason = "one operation, as PHP's controller runs it"
)]
async fn create<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    op: &str,
    revision_id: i64,
) -> Result<Response, PageError> {
    use crate::diffusion::inline_edit::php_int;

    let reply_to = match request.nonempty_str("replyToCommentPHID") {
        Some(phid) => Some(load_inline_by_phid(state, viewer, phid).await?),
        None if request.str("replyToCommentPHID").is_some() => {
            // An empty one is saved as such.
            return Err(PageError::Fallback("replies to inline comments"));
        }
        None => None,
    };
    let on_right = on_right(request)?;
    // A reply takes the location of the comment it replies to.
    let (changeset_id, is_new, number, length) = if let Some(parent) = &reply_to {
        (
            parent.changeset_id,
            parent.is_new_file,
            parent.line_number,
            parent.line_length,
        )
    } else {
        let changeset_id = php_int(request, "changesetID")?
            .ok_or(PageError::Fallback("changesets which don't load"))?;
        let number =
            php_int(request, "number")?.ok_or(PageError::Fallback("comments without a line"))?;
        let length =
            php_int(request, "length")?.ok_or(PageError::Fallback("comments without a line"))?;
        (changeset_id, request.bool("is_new"), number, length)
    };
    if number < 0 || length < 0 {
        return Err(PageError::Fallback("comments on negative lines"));
    }
    let start_offset = php_int(request, "startOffset")?;
    let end_offset = php_int(request, "endOffset")?;
    let document_engine_key = request.str("documentEngineKey").map(str::to_owned);
    let setup = answer_setup(state, viewer, request).await?;
    let actor = viewer.user.phid.clone();
    // createComment(): the revision, then the changeset, which must be
    // one of the revision's diffs.
    let revision = visible_revision(state, viewer, revision_id).await?;
    let changeset = load_changeset(state, changeset_id)
        .await?
        .ok_or(PageError::Fallback("changesets which don't load"))?;
    let diff_id = storage::load_changeset_diff_ids(state.database(), &[changeset_id])
        .await?
        .remove(&changeset_id)
        .ok_or(PageError::Fallback("changesets which don't load"))?;
    let diff = match crate::diff_page::load_diff(state, viewer, diff_id).await {
        Ok(diff) => diff,
        Err(PageError::NotFound | PageError::PolicyDenied | PageError::Rejected(_)) => {
            return Err(PageError::Fallback("changesets which don't load"));
        }
        Err(error) => return Err(error),
    };
    if diff.revision_id != Some(revision.id) {
        return Err(PageError::Fallback("changesets of other revisions"));
    }
    // The context the reload attaches (which PHP caches; Rust doesn't).
    let context = if document_engine_key.is_none() {
        changeset_inlines::inline_context(&changeset, is_new, number, length)?
    } else {
        None
    };
    has_draft_content(state, &revision, &actor).await?;

    let mut attributes = Map::new();
    attributes.insert("editing".to_owned(), json!(true));
    attributes.insert("startOffset".to_owned(), json!(start_offset));
    attributes.insert("endOffset".to_owned(), json!(end_offset));
    if let Some(key) = &document_engine_key {
        attributes.insert("documentEngineKey".to_owned(), json!(key));
    }
    let mut inline = Inline {
        id: 0,
        phid: Phid::generate(phab_core::phid::PhidType::TRANSACTION_COMMENT, None),
        author_phid: actor.clone(),
        view_policy: "public".to_owned(),
        edit_policy: actor.as_str().to_owned(),
        revision_phid: Some(revision.phid.clone()),
        transaction_phid: None,
        changeset_id,
        is_new_file: is_new,
        line_number: number,
        line_length: length,
        reply_to: reply_to
            .as_ref()
            .map(|parent| parent.phid.as_str().to_owned()),
        // Your own inlines on your own revisions are "Done" by default.
        fixed_state: (revision.author_phid.as_ref() == Some(&actor)).then(|| "draft".to_owned()),
        content: String::new(),
        is_deleted: true,
        attributes,
    };
    if request.bool("hasContentState") {
        inline.set_content_state(&ContentState::from_request(request));
    }
    let initial = inline.content_state()?;
    let title = if op == "reply" {
        "Reply to Inline Comment"
    } else {
        "New Inline Comment"
    };
    // Saved deleted, reloaded, then undeleted with its initial state.
    inline.id = insert_row(state, &inline).await?;
    purge_drafts(state, &inline.phid, &actor).await?;
    synchronize(state, &revision, &actor).await?;
    // setContentSuggestionText(getDefaultSuggestionText()): the context's
    // body lines, null without a context (which the storage map keeps).
    let mut initial_map = initial.storage_map();
    initial_map["suggestionText"] = context
        .as_ref()
        .map_or(Value::Null, |context| json!(context.body.concat()));
    inline
        .attributes
        .insert("inline.state.initial".to_owned(), initial_map.clone());
    inline.content.clone_from(&initial.text);
    inline
        .attributes
        .insert("inline.state".to_owned(), initial_map);
    inline.is_deleted = false;
    let response = editor_answer(
        state,
        (viewer, request, &setup),
        (&inline, None, context.as_ref()),
        (title, revision_id, on_right),
    )?;
    save(state, inline, &revision, &actor).await?;
    Ok(response)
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

/// The `INSERT` of a new comment (`LiskDAO::insert()`), its ID.
async fn insert_row<S: WebState>(state: &S, inline: &Inline) -> Result<i64, PageError> {
    let database = state.database();
    let sql = format!(
        "INSERT INTO {} (phid, transactionPHID, authorPHID, viewPolicy, editPolicy, \
         commentVersion, content, contentSource, isDeleted, dateCreated, dateModified, \
         revisionPHID, changesetID, isNewFile, lineNumber, lineLength, fixedState, hasReplies, \
         replyToCommentPHID, attributes) \
         VALUES (?, NULL, ?, 'public', ?, 1, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?)",
        database.table("differential", "differential_transaction_comment")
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
        .bind(inline.revision_phid.as_ref().map(Phid::as_str))
        .bind(inline.changeset_id)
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

/// `hide` and `show`: the viewer's hidden comments, by ID
/// (`getStrList('ids')`, each as `%d`).
async fn hide_or_show<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    hide: bool,
) -> Result<Response, PageError> {
    let ids: Vec<i64> = request
        .str("ids")
        .unwrap_or_default()
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .filter(|id| !id.is_empty())
        .map(|id| {
            id.bytes()
                .all(|byte| byte.is_ascii_digit())
                .then(|| id.parse().ok())
                .flatten()
                .ok_or(PageError::Fallback("IDs which are not integers"))
        })
        .collect::<Result<_, _>>()?;
    if !ids.is_empty() {
        let database = state.database();
        let actor = viewer.user.phid.as_str();
        let table = database.table("differential", "differential_hiddencomment");
        let sql = if hide {
            format!(
                "INSERT IGNORE INTO {table} (userPHID, commentID) VALUES {}",
                vec!["(?, ?)"; ids.len()].join(", ")
            )
        } else {
            format!(
                "DELETE FROM {table} WHERE userPHID = ? AND commentID IN ({})",
                phab_db::placeholders(ids.len())
            )
        };
        let mut query = phab_db::sqlx::query(&sql);
        if hide {
            for id in &ids {
                query = query.bind(actor).bind(*id);
            }
        } else {
            query = query.bind(actor);
            for id in &ids {
                query = query.bind(*id);
            }
        }
        query
            .execute(database.pool())
            .await
            .map_err(database_error)?;
    }
    Ok(crate::diffusion::ajax_response(&json!([])))
}

/// `done`: the next state of the comment's "Done" checkbox.
async fn done<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<Response, PageError> {
    let comment_id =
        int_param(request, "id")?.ok_or(PageError::Fallback("inline comments which don't load"))?;
    let mut inline = load_for_done(state, viewer, comment_id).await?;
    let (next, is_checked, draft_state) = next_done_state(inline.fixed_state.as_deref());
    inline.fixed_state = Some(next.to_owned());
    write_row(state, &inline).await?;
    Ok(crate::diffusion::ajax_response(&json!({
        "isChecked": is_checked,
        "draftState": draft_state,
    })))
}

/// `refdelete` before its confirmation: PHP's dialog, which it draws
/// before loading the comment (the preview's workflow); other requests
/// are PHP's.
async fn confirm_deletion<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<Response, PageError> {
    if !request.exists("__wflow__") || crate::workflow::is_quicksand(request) {
        return Err(PageError::Fallback("the confirmation of a deletion"));
    }
    // `addHiddenInput('id', getInt('id'))`: `null` renders no value.
    let id = int_param(request, "id")?;
    let dialog = crate::phui::views::Dialog {
        title: "Really delete comment?".to_owned(),
        submit_uri: Some(request.uri.path().to_owned()),
        hidden: vec![
            ("id".to_owned(), id.map(|id| id.to_string())),
            ("op".to_owned(), Some("refdelete".to_owned())),
        ],
        paragraphs: vec!["Delete this inline comment?".to_owned()],
        submit: Some("Delete".to_owned()),
        cancel_uri: "#".to_owned(),
        cancel_text: "Cancel".to_owned(),
        ..crate::phui::views::Dialog::default()
    };
    crate::workflow::dialog(state, viewer, request, &dialog).await
}

/// `delete`, `undelete`, `refdelete` (confirmed), `cancel` and `draft` of
/// the viewer's draft on revision `revision_id`.
async fn edit_draft<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    op: &str,
    revision_id: i64,
) -> Result<Response, PageError> {
    // isFormPost(): otherwise the dialog asks first.
    let confirmed = request.exists("__form__") && !request.exists("__via__");
    if op == "refdelete" && request.exists("__hisec__") {
        // Not a form post for PHP (`isFormPost()`) whatever `__form__`.
        return Err(PageError::Fallback("the confirmation of a deletion"));
    }
    if op == "refdelete" && !confirmed {
        return confirm_deletion(state, viewer, request).await;
    }
    if op == "cancel" && !request.bool("hasContentState") {
        // updateCommentContentState() throws.
        return Err(PageError::Fallback("cancels without a content state"));
    }
    let comment_id =
        int_param(request, "id")?.ok_or(PageError::Fallback("inline comments which don't load"))?;
    let actor = viewer.user.phid.clone();
    // The draft engine's object (getContainerObject()).
    let revision = visible_revision(state, viewer, revision_id).await?;
    let mut inline = load_for_edit(state, viewer, comment_id, &revision).await?;
    // The draft engine reads what Rust may leave to PHP: check it before
    // writing.
    has_draft_content(state, &revision, &actor).await?;
    match op {
        "delete" | "refdelete" => {
            inline.attributes.insert("editing".to_owned(), json!(false));
            inline.is_deleted = true;
        }
        "undelete" => inline.is_deleted = false,
        "cancel" => {
            inline.attributes.insert("editing".to_owned(), json!(false));
            let content = ContentState::from_request(request);
            inline.content.clone_from(&content.text);
            inline
                .attributes
                .insert("inline.state".to_owned(), content.storage_map());
        }
        _ => {
            write_versioned_draft(state, &inline, &actor, request).await?;
            synchronize(state, &revision, &actor).await?;
            return Ok(empty_response());
        }
    }
    save(state, inline, &revision, &actor).await?;
    Ok(empty_response())
}

/// `loadOrCreateDraft()` of the comment, with the editor's text as its
/// `inline.state` property.
async fn write_versioned_draft<S: WebState>(
    state: &S,
    inline: &Inline,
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
        {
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
        }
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

/// What the answers need: the viewer's metadata block, the storage
/// engines' chunk threshold and the "Monospaced Textareas" setting.
pub(crate) struct AnswerSetup {
    pub(crate) block: i64,
    pub(crate) chunk_threshold: Option<i64>,
    pub(crate) monospaced: bool,
}

/// Checks what PHP's answer depends on before anything is written.
pub(crate) async fn answer_setup<S: WebState>(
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
pub(crate) fn answer<S: WebState>(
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

/// The renderer of the changeset the editor is in
/// (`getHTMLRendererByKey()`): unified (`1up`) or side by side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Renderer {
    OneUp,
    TwoUp,
}

impl Renderer {
    pub(crate) fn of(key: Option<&str>) -> Self {
        if key == Some("1up") {
            Self::OneUp
        } else {
            Self::TwoUp
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycles_done_states_like_php() {
        assert_eq!(next_done_state(Some("draft")), ("undone", false, false));
        assert_eq!(next_done_state(Some("undraft")), ("done", true, false));
        assert_eq!(next_done_state(Some("done")), ("undraft", false, true));
        assert_eq!(next_done_state(Some("undone")), ("draft", true, true));
        assert_eq!(next_done_state(None), ("draft", true, true));
    }

    #[test]
    fn reads_content_states_like_php() {
        let map = json!({"text": 5, "hasSuggestion": "1", "suggestionText": null});
        let state = ContentState::read(map.as_object().unwrap()).unwrap();
        assert_eq!(state.text, "5");
        assert!(state.has_suggestion);
        assert_eq!(state.suggestion, "");
        assert!(!state.is_empty());
        assert!(
            ContentState {
                text: String::new(),
                has_suggestion: true,
                suggestion: String::new(),
            }
            .is_empty()
        );
        assert!(ContentState::read(json!({"text": [1]}).as_object().unwrap()).is_err());
    }
}
