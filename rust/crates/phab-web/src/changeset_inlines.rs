//! The inline comments of the changeset Ajax answer
//! (`DifferentialChangesetViewController`): the revision's published
//! comments and the viewer's drafts (`DifferentialDiffInlineCommentQuery`
//! with `withPublishableComments()`, `withPublishedComments()` and
//! `needHidden()`), moved from older or newer diffs onto the changesets
//! shown (`PhabricatorInlineCommentAdjustmentEngine`: "ghosts"), marked up
//! (`PhabricatorMarkupEngine`, with PHP's markup cache), and drawn as
//! `PHUIDiffInlineCommentDetailView` in the rows of
//! `PHUIDiffTwoUpInlineCommentRowScaffold`.
//!
//! PHP reads its columns as strings, and numbers what it computes: the
//! line numbers keep the type PHP gives them ([`PhpInt`]), which their
//! metadata shows.
//!
//! Suggestions show as PHP's `newSuggestionView()` renders them: the
//! comment's context (`needInlineContext()`, from its own changeset) with
//! the commented lines, against the same context with the suggestion,
//! parsed like a changeset (PHP's parse cache of the suggestion, or Pygments)
//! and drawn by the unified renderer in its simple mode.
//!
//! Left to PHP: comments with policies other than public or "All Users",
//! deleted published comments, document engines' comments, lint messages
//! (synthetic authors), line maps PHP hasn't cached, suggestions on lines
//! before the first, and remarkup Rust can't render like PHP.

use std::collections::{HashMap, HashSet};

use phab_app_differential::storage::Revision;
use phab_core::Phid;
use phab_db::{DbError, rows};
use serde_json::{Map, Value, json};

use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::views::{Button, Icon, Tag};
use crate::phui::{Attrs, Resources, TagView, div, javelin_tag, phutil_tag};
use crate::remarkup::{CachedCode, CachedMarkup};
use crate::state::WebState;
use crate::viewer::WebUser;

/// The reason of a comment on the new side of a deleted file, whose
/// context PHP fails to read (`last()` of the null its missing path
/// gives): [`deleted_file_context_error()`] on the standalone changeset.
pub(crate) const DELETED_FILE_CONTEXT: &str = "inline comments PHP can't read the context of";

/// PHP's `TypeError` for [`DELETED_FILE_CONTEXT`], which
/// `DifferentialChangesetViewController` doesn't catch: the page of an
/// unhandled exception, in Differential, raised by a page
/// ([`crate::error_pages::RaisedOnPage`]).
pub(crate) fn deleted_file_context_error() -> axum::response::Response {
    use axum::response::IntoResponse;
    let mut response = crate::error_pages::Unhandled::raised(
        "TypeError",
        "last(): Argument #1 ($arr) must be of type array, null given, called in \
         /app/phabricator/src/applications/differential/query/\
         DifferentialDiffInlineCommentQuery.php on line 107",
        crate::error_pages::Controller::new(
            &crate::phui::page::DIFFERENTIAL_DIALOG,
            "/differential/",
        ),
    )
    .into_response();
    response
        .extensions_mut()
        .insert(crate::error_pages::RaisedOnPage);
    response
}

/// The answer of a changeset page whose comments failed with `error`:
/// [`deleted_file_context_error()`] for [`DELETED_FILE_CONTEXT`], the
/// error otherwise.
pub(crate) fn page_answer(error: PageError) -> Result<axum::response::Response, PageError> {
    match error {
        PageError::Fallback(reason) if reason == DELETED_FILE_CONTEXT => {
            Ok(deleted_file_context_error())
        }
        error => Err(error),
    }
}

fn unsupported(reason: &'static str) -> PageError {
    PageError::Fallback(reason)
}

/// An integer as PHP holds it: a string read from MySQL, or a number PHP
/// computed. Their JSON differs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PhpInt {
    Int(i64),
    Str(i64),
}

impl PhpInt {
    pub(crate) fn value(self) -> i64 {
        match self {
            Self::Int(value) | Self::Str(value) => value,
        }
    }

    fn json(self) -> Value {
        match self {
            Self::Int(value) => json!(value),
            Self::Str(value) => json!(value.to_string()),
        }
    }
}

/// `setIsGhost()`: where a comment moved from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ghost {
    /// The comment is on a newer diff.
    pub(crate) new: bool,
    pub(crate) reason: String,
    pub(crate) href: String,
    pub(crate) original_id: i64,
}

/// An inline comment (`DifferentialInlineComment` around its
/// `DifferentialTransactionComment`).
#[derive(Debug, Clone)]
pub(crate) struct Inline {
    pub(crate) id: i64,
    pub(crate) phid: String,
    pub(crate) changeset_id: i64,
    pub(crate) is_new_file: bool,
    pub(crate) line: PhpInt,
    pub(crate) length: PhpInt,
    pub(crate) author: Phid,
    pub(crate) content: String,
    pub(crate) transaction_phid: Option<String>,
    pub(crate) fixed_state: Option<String>,
    pub(crate) reply_to: Option<String>,
    pub(crate) attributes: Map<String, Value>,
    pub(crate) is_hidden: bool,
    pub(crate) ghost: Option<Ghost>,
    /// The lines around the comment on its own changeset, for a comment
    /// with a suggestion (`needInlineContext()`).
    pub(crate) context: Option<InlineContext>,
    /// `getSyntheticAuthor()`: a lint message's comment, without ID, PHID
    /// or author.
    pub(crate) synthetic_author: Option<String>,
}

/// `buildLintInlineComments()`: a lint message as a synthetic comment on
/// its changeset (`index` keeps their PHIDs apart: they have none), on
/// the old side of a deleted file.
pub(crate) fn lint_inline(
    index: usize,
    changeset_id: i64,
    is_new_file: bool,
    line: i64,
    name: &str,
    description: &str,
) -> Inline {
    Inline {
        id: 0,
        phid: format!("\0lint{index}"),
        changeset_id,
        is_new_file,
        line: PhpInt::Str(line),
        length: PhpInt::Int(0),
        author: Phid::new(""),
        content: description.to_owned(),
        transaction_phid: None,
        fixed_state: None,
        reply_to: None,
        attributes: Map::new(),
        is_hidden: false,
        ghost: None,
        context: None,
        synthetic_author: Some(format!("Lint: {name}")),
    }
}

/// `PhabricatorDiffInlineCommentContext`: the file name, and the lines a
/// comment is on, with a little context before and after them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InlineContext {
    pub(crate) filename: String,
    pub(crate) head: Vec<String>,
    pub(crate) body: Vec<String>,
    pub(crate) tail: Vec<String>,
    /// The line number (1-based) of the first head line and of the first
    /// tail line: PHP's `array_slice()` keeps the corpus' keys.
    pub(crate) head_first: usize,
    pub(crate) tail_first: usize,
}

/// A context read from PHP's cache (`loadInlineCommentContext()`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CachedContext {
    /// No entry PHP reads: computed instead. `unserialize()` failures
    /// (but of a serialized `false`) are misses
    /// (`PhabricatorKeyValueSerializingCacheProxy::getKeys()`).
    Miss,
    /// The context of the entry (`newFromCacheData()`).
    Context(InlineContext),
}

/// The context of a cache entry of `PhabricatorMutableStructureCache`,
/// as `newCacheDataMap()` wrote it: its filename, then its head, body and
/// tail lines keyed by their offsets in the file (`array_slice()` keeps
/// them), which the editor shows plus one. Entries PHP's typed setters
/// would refuse (a `TypeError`), lines which aren't consecutive or aren't
/// UTF-8 are PHP's.
pub(crate) fn context_from_cache(data: &[u8]) -> Result<CachedContext, PageError> {
    use phab_db::phpser::{Key, Value as Php};
    let unusual = || unsupported("unusual cached inline contexts");
    let value = match phab_db::phpser::unserialize(data) {
        Ok(value) => value,
        Err(_) => return Ok(CachedContext::Miss),
    };
    if !matches!(value, Php::Array(_)) {
        return Err(unusual());
    }
    let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).map_err(|_| unusual());
    let filename = match value.get(&Key::from("filename")) {
        Some(Php::Str(bytes)) => text(bytes)?,
        _ => return Err(unusual()),
    };
    let lines = |name: &str| -> Result<(Vec<String>, usize), PageError> {
        let Some(Php::Array(entries)) = value.get(&Key::from(name)) else {
            return Err(unusual());
        };
        let mut lines = Vec::with_capacity(entries.len());
        let mut first = 0;
        for (index, (key, line)) in entries.iter().enumerate() {
            let (Key::Int(offset), Php::Str(bytes)) = (key, line) else {
                return Err(unusual());
            };
            let offset = usize::try_from(*offset).map_err(|_| unusual())?;
            if index == 0 {
                first = offset;
            } else if offset != first + index {
                return Err(unusual());
            }
            lines.push(text(bytes)?);
        }
        Ok((lines, first + 1))
    };
    let (head, head_first) = lines("headLines")?;
    let (body, _) = lines("bodyLines")?;
    let (tail, tail_first) = lines("tailLines")?;
    Ok(CachedContext::Context(InlineContext {
        filename,
        head,
        body,
        tail,
        head_first,
        tail_first,
    }))
}

/// `simplifyContext()`: the lines up to the first one which says
/// something (more than 3 characters, trimmed), counting from the comment.
fn simplify_context(lines: &[String], is_head: bool) -> Vec<String> {
    let mut ordered: Vec<&String> = lines.iter().collect();
    if is_head {
        ordered.reverse();
    }
    let mut kept = Vec::new();
    for line in ordered {
        kept.push(line.clone());
        if line
            .trim_matches([' ', '\t', '\n', '\r', '\0', '\x0B'])
            .len()
            > 3
        {
            break;
        }
    }
    if is_head {
        kept.reverse();
    }
    kept
}

/// `DifferentialDiffInlineCommentQuery::newInlineContextMap()` for one
/// comment: only changesets of one hunk from the files' first lines have a
/// context. Lines before the first, which PHP's `array_slice()` would
/// count from the end, go to PHP.
pub(crate) fn inline_context(
    changeset: &phab_diff::Changeset,
    is_new_file: bool,
    line: i64,
    length: i64,
) -> Result<Option<InlineContext>, PageError> {
    let [hunk] = changeset.hunks.as_slice() else {
        return Ok(None);
    };
    if hunk.old_offset > 1 || hunk.new_offset > 1 {
        return Ok(None);
    }
    let (path, corpus) = if is_new_file {
        if !changeset.has_new_state() {
            return Err(unsupported(DELETED_FILE_CONTEXT));
        }
        (changeset.filename.clone(), changeset.make_new_file())
    } else {
        let path = changeset
            .old_file
            .clone()
            .filter(|path| !path.is_empty())
            .unwrap_or_else(|| changeset.filename.clone());
        (path, changeset.make_old_file())
    };
    let filename = path
        .trim_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_owned();
    let corpus: Vec<String> = phab_diff::lines::split_lines(&corpus)
        .into_iter()
        .map(str::to_owned)
        .collect();
    let offset = line - 1;
    let count = length + 1;
    if offset < 0 || count < 0 {
        return Err(unsupported("inline comments on unusual lines"));
    }
    let slice = |from: i64, len: i64| -> Vec<String> {
        let from = usize::try_from(from)
            .unwrap_or(usize::MAX)
            .min(corpus.len());
        let len = usize::try_from(len).unwrap_or(0);
        corpus[from..(from.saturating_add(len)).min(corpus.len())].to_vec()
    };
    let head_min = (offset - 3).max(0);
    let head = simplify_context(&slice(head_min, offset - head_min), true);
    let body = slice(offset, count);
    let tail = simplify_context(&slice(offset + count, 3), false);
    let clamp = |at: i64| usize::try_from(at).unwrap_or(usize::MAX).min(corpus.len());
    // The head keeps the last lines of its slice.
    let head_end = clamp(offset).max(clamp(head_min));
    Ok(Some(InlineContext {
        filename,
        head_first: head_end - head.len() + 1,
        tail_first: clamp(offset + count) + 1,
        head,
        body,
        tail,
    }))
}

/// Attaches their context to the comments with a suggestion, from their
/// own changesets (before the adjustment engine moves them).
async fn attach_contexts<S: WebState>(state: &S, inlines: &mut [Inline]) -> Result<(), PageError> {
    let wanted: Vec<usize> = inlines
        .iter()
        .enumerate()
        .filter(|(_, inline)| inline.has_suggestion() && !inline.has_document_engine())
        .map(|(index, _)| index)
        .collect();
    if wanted.is_empty() {
        return Ok(());
    }
    let mut ids: Vec<i64> = wanted
        .iter()
        .map(|index| inlines[*index].changeset_id)
        .collect();
    ids.sort_unstable();
    ids.dedup();
    let changesets = phab_diff::storage::load_changesets_by_id(state.database(), &ids)
        .await
        .map_err(|_| unsupported("hunks Rust can't read"))?;
    for index in wanted {
        let inline = &mut inlines[index];
        let Some(changeset) = changesets
            .iter()
            .find(|changeset| changeset.id == inline.changeset_id)
        else {
            continue;
        };
        inline.context = inline_context(
            changeset,
            inline.is_new_file,
            inline.line.value(),
            inline.length.value(),
        )?;
    }
    Ok(())
}

impl Inline {
    /// The active state has a suggestion (`getContentHasSuggestion()`).
    pub(crate) fn has_suggestion(&self) -> bool {
        self.content_state()["hasSuggestion"] == json!(true)
    }

    pub(crate) fn has_document_engine(&self) -> bool {
        self.attributes
            .get("documentEngineKey")
            .is_some_and(|key| !key.is_null())
    }

    /// `newSuggestionView()`'s old and new texts: the context with the
    /// commented lines, or with the suggestion instead; `None` when there
    /// is no context or the suggestion changes nothing.
    pub(crate) fn suggestion_texts(&self) -> Option<(String, String)> {
        let context = self.context.as_ref()?;
        let state = self.content_state();
        let suggestion = state["suggestionText"].as_str().unwrap_or("");
        let (head, tail) = (context.head.concat(), context.tail.concat());
        let close = |mut text: String| {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text
        };
        let old = close(format!("{head}{}{tail}", context.body.concat()));
        let new = close(format!("{head}{suggestion}{tail}"));
        (old != new).then_some((old, new))
    }
    pub(crate) fn is_draft(&self) -> bool {
        self.transaction_phid.is_none()
    }

    fn is_editing(&self) -> bool {
        self.attributes
            .get("editing")
            .is_some_and(phab_core::php::is_truthy)
    }

    /// `getNamedContentState()`: the stored state, if it is an array.
    fn named_state(&self, key: &str) -> Option<Value> {
        let map = match self.attributes.get(key)? {
            Value::Object(map) => map.clone(),
            Value::Array(list) if list.is_empty() => Map::new(),
            _ => return None,
        };
        Some(state_map(
            &php_string(map.get("text")),
            map.get("hasSuggestion")
                .is_some_and(phab_core::php::is_truthy),
            &php_string(map.get("suggestionText")),
        ))
    }

    /// `getContentState()`: the stored state with the comment's text.
    fn content_state(&self) -> Value {
        let (has_suggestion, suggestion) = match self.named_state("inline.state") {
            Some(state) => (
                state["hasSuggestion"].as_bool().unwrap_or(false),
                state["suggestionText"].as_str().unwrap_or("").to_owned(),
            ),
            None => (false, String::new()),
        };
        state_map(&self.content, has_suggestion, &suggestion)
    }

    /// `getContentStateMap()`.
    pub(crate) fn content_state_map(&self) -> Value {
        json!({
            "initial": self.named_state("inline.state.initial"),
            "committed": self.named_state("inline.state.committed"),
            "active": self.content_state(),
        })
    }

    /// `getFixedState()`, with `undone` for anything PHP doesn't know.
    fn fixed_state(&self) -> &str {
        match self.fixed_state.as_deref() {
            Some(state @ ("draft" | "undraft" | "done")) => state,
            _ => "undone",
        }
    }

    /// `getInlineCommentMetadata()`.
    pub(crate) fn metadata(&self, on_right: bool) -> Map<String, Value> {
        let state = self.fixed_state();
        let ghost = self.ghost.as_ref().map_or(Value::Null, |ghost| {
            json!({
                "new": ghost.new,
                "reason": ghost.reason,
                "href": ghost.href,
                "originalID": ghost.original_id.to_string(),
            })
        });
        let attribute = |key: &str| self.attributes.get(key).cloned().unwrap_or(Value::Null);
        let synthetic = self.synthetic_author.is_some();
        let mut metadata = Map::new();
        for (key, value) in [
            (
                "id",
                if synthetic {
                    Value::Null
                } else {
                    json!(self.id.to_string())
                },
            ),
            (
                "phid",
                if synthetic {
                    Value::Null
                } else {
                    json!(self.phid)
                },
            ),
            ("changesetID", json!(self.changeset_id.to_string())),
            ("number", self.line.json()),
            ("length", self.length.json()),
            ("isNewFile", json!(self.is_new_file)),
            ("replyToCommentPHID", json!(self.reply_to)),
            ("isDraft", json!(self.is_draft())),
            ("isFixed", json!(matches!(state, "done" | "draft"))),
            ("isGhost", ghost),
            ("isSynthetic", json!(synthetic)),
            ("isDraftDone", json!(matches!(state, "draft" | "undraft"))),
            ("isEditing", json!(self.is_editing())),
            ("documentEngineKey", attribute("documentEngineKey")),
            ("startOffset", attribute("startOffset")),
            ("endOffset", attribute("endOffset")),
            ("on_right", json!(on_right)),
            ("state", self.content_state_map()),
        ] {
            metadata.insert(key.to_owned(), value);
        }
        metadata
    }
}

/// `(string)idx($map, $key)`.
fn php_string(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(flag)) => if *flag { "1" } else { "" }.to_owned(),
        Some(Value::Number(number)) => number.to_string(),
        Some(_) => "Array".to_owned(),
    }
}

/// `PhabricatorDiffInlineCommentContentState::newStorageMap()`.
fn state_map(text: &str, has_suggestion: bool, suggestion: &str) -> Value {
    json!({
        "text": text,
        "hasSuggestion": has_suggestion,
        "suggestionText": suggestion,
    })
}

/// `isEmptyContentState()` of a state map.
fn is_empty_state(state: &Value) -> bool {
    let text = state["text"].as_str().unwrap_or("");
    let suggestion = state["suggestionText"].as_str().unwrap_or("");
    let has_suggestion = state["hasSuggestion"].as_bool() == Some(true) && !suggestion.is_empty();
    text.is_empty() && !has_suggestion
}

/// A changeset the adjustment engine knows: its ID, file name, old file
/// of a move, and diff.
#[derive(Debug, Clone)]
pub(crate) struct Side {
    pub(crate) id: i64,
    pub(crate) filename: String,
    /// `oldFile` of a "move here" change.
    pub(crate) moved_from: Option<String>,
    pub(crate) diff_id: i64,
}

impl Side {
    pub(crate) fn of(changeset: &phab_diff::Changeset) -> Self {
        Self {
            id: changeset.id,
            filename: changeset.filename.clone(),
            moved_from: (changeset.change_type == phab_diff::ChangeType::MoveHere)
                .then(|| changeset.old_file.clone().unwrap_or_default()),
            diff_id: changeset.diff_id,
        }
    }
}

/// The comment rows of the revision the viewer sees: published ones and
/// their own drafts which aren't void, newest first, with whether they
/// collapsed them.
async fn query<S: WebState>(
    state: &S,
    viewer: &WebUser,
    revision: &Revision,
) -> Result<Vec<Inline>, PageError> {
    query_revision(state, viewer, &revision.phid).await
}

/// [`query()`] by the revision's PHID: `DifferentialDiffInlineCommentQuery`
/// with `withPublishableComments()` and `withPublishedComments()`.
pub(crate) async fn query_revision<S: WebState>(
    state: &S,
    viewer: &WebUser,
    revision: &Phid,
) -> Result<Vec<Inline>, PageError> {
    let database = state.database();
    let table = database.table("differential", "differential_transaction_comment");
    let sql = format!(
        "SELECT id, phid, transactionPHID, authorPHID, viewPolicy, content, isDeleted, \
         changesetID, isNewFile, lineNumber, lineLength, fixedState, replyToCommentPHID, \
         attributes FROM {table} WHERE changesetID IS NOT NULL AND revisionPHID = ? AND \
         (transactionPHID IS NOT NULL OR (authorPHID = ? AND isDeleted = 0 AND \
         transactionPHID IS NULL)) ORDER BY id DESC"
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(revision.as_str())
        .bind(viewer.user.phid.as_str())
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    let mut inlines = Vec::with_capacity(found.len());
    for row in &found {
        let policy = rows::text(row, "viewPolicy")?;
        if !matches!(policy.as_str(), "public" | "users") {
            return Err(unsupported("inline comments with custom policies"));
        }
        // Every user passes "users", which PHP's filter refuses a
        // logged-out visitor (who has no drafts: the query finds none for
        // an empty author). PHP writes "public": other rows are PHP's.
        if viewer.is_anonymous() && policy != "public" {
            return Err(unsupported("inline comments not public"));
        }
        let transaction_phid = rows::opt_text(row, "transactionPHID")?;
        if transaction_phid.is_some() && rows::int(row, "isDeleted")? != 0 {
            return Err(unsupported("deleted inline comments"));
        }
        let attributes = match serde_json::from_str::<Value>(&rows::text(row, "attributes")?) {
            Ok(Value::Object(map)) => map,
            Ok(Value::Array(list)) if list.is_empty() => Map::new(),
            _ => return Err(unsupported("inline comments Rust can't read")),
        };
        inlines.push(Inline {
            id: rows::int(row, "id")?,
            phid: rows::text(row, "phid")?,
            changeset_id: rows::opt_int(row, "changesetID")?.unwrap_or(0),
            is_new_file: rows::int(row, "isNewFile")? != 0,
            line: PhpInt::Str(rows::int(row, "lineNumber")?),
            length: PhpInt::Str(rows::int(row, "lineLength")?),
            author: Phid::new(rows::text(row, "authorPHID")?),
            content: rows::text(row, "content")?,
            transaction_phid,
            fixed_state: rows::opt_text(row, "fixedState")?,
            reply_to: rows::opt_text(row, "replyToCommentPHID")?,
            attributes,
            is_hidden: false,
            ghost: None,
            context: None,
            synthetic_author: None,
        });
    }
    // `willFilterPage()`: drafts which are void, with the versioned
    // drafts of those the viewer is editing, are dropped.
    let drafts = versioned_drafts(state, viewer, &inlines).await?;
    inlines.retain(|inline| !inline.is_draft() || !is_void(inline, viewer, &drafts));
    // `didFilterPage()`: `needHidden()`.
    if !inlines.is_empty() {
        let sql = format!(
            "SELECT commentID FROM {} WHERE userPHID = ? AND commentID IN ({})",
            database.table("differential", "differential_hiddencomment"),
            phab_db::placeholders(inlines.len())
        );
        let hidden: HashSet<i64> = phab_db::bind_all(
            phab_db::sqlx::query(&sql).bind(viewer.user.phid.as_str()),
            inlines.iter().map(|inline| inline.id),
        )
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?
        .iter()
        .map(|row| rows::int(row, "commentID"))
        .collect::<Result<_, _>>()?;
        for inline in &mut inlines {
            inline.is_hidden = hidden.contains(&inline.id);
        }
    }
    Ok(inlines)
}

/// `loadAndAttachVersionedDrafts()`: the latest versioned draft of each
/// comment the viewer is editing, by comment PHID (`None`: no draft).
pub(crate) async fn versioned_drafts<S: WebState>(
    state: &S,
    viewer: &WebUser,
    inlines: &[Inline],
) -> Result<HashMap<String, Option<Value>>, PageError> {
    let editing: Vec<&str> = inlines
        .iter()
        .filter(|inline| inline.is_editing() && inline.author == viewer.user.phid)
        .map(|inline| inline.phid.as_str())
        .collect();
    let mut drafts: HashMap<String, Option<Value>> = editing
        .iter()
        .map(|phid| ((*phid).to_owned(), None))
        .collect();
    if editing.is_empty() {
        return Ok(drafts);
    }
    let database = state.database();
    let sql = format!(
        "SELECT objectPHID, properties FROM {} WHERE objectPHID IN ({}) AND authorPHID = ? \
         ORDER BY version ASC",
        database.table("draft", "draft_versioneddraft"),
        phab_db::placeholders(editing.len())
    );
    let found = phab_db::bind_all(phab_db::sqlx::query(&sql), editing.iter().copied())
        .bind(viewer.user.phid.as_str())
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    for row in &found {
        let properties = rows::json(row, "properties")?;
        drafts.insert(rows::text(row, "objectPHID")?, Some(properties));
    }
    Ok(drafts)
}

/// `isVoidComment()`: the state the viewer edits is empty.
pub(crate) fn is_void(
    inline: &Inline,
    viewer: &WebUser,
    drafts: &HashMap<String, Option<Value>>,
) -> bool {
    let mut state = inline.content_state();
    if inline.author == viewer.user.phid
        && let Some(Some(draft)) = drafts.get(&inline.phid)
        && let Some(Value::Object(map)) = draft.get("inline.state")
    {
        state = state_map(
            &php_string(map.get("text")),
            map.get("hasSuggestion")
                .is_some_and(phab_core::php::is_truthy),
            &php_string(map.get("suggestionText")),
        );
    }
    is_empty_state(&state)
}

/// The changesets of comments on neither side: their file names, moves
/// and diffs (`DifferentialChangesetQuery`).
async fn load_sides<S: WebState>(state: &S, ids: &[i64]) -> Result<Vec<Side>, PageError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let database = state.database();
    let sql = format!(
        "SELECT id, diffID, filename, oldFile, changeType FROM {} WHERE id IN ({})",
        database.table("differential", "differential_changeset"),
        phab_db::placeholders(ids.len())
    );
    let found = phab_db::bind_all(phab_db::sqlx::query(&sql), ids.iter().copied())
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    found
        .iter()
        .map(|row| {
            let moved = rows::int(row, "changeType")? == phab_diff::ChangeType::MoveHere.value();
            Ok(Side {
                id: rows::int(row, "id")?,
                filename: rows::text(row, "filename")?,
                moved_from: if moved {
                    Some(rows::opt_text(row, "oldFile")?.unwrap_or_default())
                } else {
                    None
                },
                diff_id: rows::int(row, "diffID")?,
            })
        })
        .collect()
}

/// `needInlineContext()`: PHP reads the lines around each comment on a
/// changeset of one hunk from the first line, and throws for a comment on
/// the new side of a deleted file (which has no new path): the answer is
/// then PHP's error.
async fn check_contexts<S: WebState>(state: &S, inlines: &[Inline]) -> Result<(), PageError> {
    let mut ids: Vec<i64> = inlines
        .iter()
        .filter(|inline| inline.is_new_file)
        .filter(|inline| {
            inline
                .attributes
                .get("documentEngineKey")
                .is_none_or(Value::is_null)
        })
        .map(|inline| inline.changeset_id)
        .collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(());
    }
    let database = state.database();
    let sql = format!(
        "SELECT c.changeType, COUNT(h.id) AS hunks, MAX(h.oldOffset) AS oldOffset, \
         MAX(h.newOffset) AS newOffset FROM {} c LEFT JOIN {} h ON h.changesetID = c.id \
         WHERE c.id IN ({}) GROUP BY c.id, c.changeType",
        database.table("differential", "differential_changeset"),
        database.table("differential", "differential_hunk"),
        phab_db::placeholders(ids.len())
    );
    let found = phab_db::bind_all(phab_db::sqlx::query(&sql), ids.iter().copied())
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    for row in &found {
        let deleted = phab_diff::ChangeType::from_value(rows::int(row, "changeType")?).is_delete();
        let simple = rows::int(row, "hunks")? == 1
            && rows::opt_int(row, "oldOffset")?.unwrap_or(0) <= 1
            && rows::opt_int(row, "newOffset")?.unwrap_or(0) <= 1;
        if deleted && simple {
            return Err(unsupported(DELETED_FILE_CONTEXT));
        }
    }
    Ok(())
}

/// Whether the viewer turned ghosts off (`PhabricatorOlderInlinesSetting`).
async fn ghosts_disabled<S: WebState>(state: &S, viewer: &WebUser) -> Result<bool, PageError> {
    let database = state.database();
    let preferences = phab_app_settings::preferences::load(database, &viewer.user.phid)
        .await
        .map_err(|error| PageError::Internal(Box::new(error)))?;
    let global = phab_app_settings::preferences::load_global(database)
        .await
        .map_err(|error| PageError::Internal(Box::new(error)))?;
    Ok(
        crate::hovercard::setting(&preferences, global.as_ref(), "diff-ghosts")
            .is_some_and(|value| value.as_str() == Some("disabled")),
    )
}

/// The revision's inline comments the viewer sees, newest first, adjusted
/// to the changesets shown on the old and new sides
/// (`PhabricatorInlineCommentAdjustmentEngine::execute()`).
pub(crate) async fn load<S: WebState>(
    state: &S,
    viewer: &WebUser,
    revision: &Revision,
    old: &[Side],
    new: &[Side],
) -> Result<Vec<Inline>, PageError> {
    let mut inlines = query(state, viewer, revision).await?;
    check_contexts(state, &inlines).await?;
    attach_contexts(state, &mut inlines).await?;
    if ghosts_disabled(state, viewer).await? {
        return Ok(inlines);
    }
    let all: Vec<&Side> = old.iter().chain(new).collect();
    let known: HashSet<i64> = all.iter().map(|side| side.id).collect();
    let mut others: Vec<i64> = inlines
        .iter()
        .map(|inline| inline.changeset_id)
        .filter(|id| !known.contains(id))
        .collect();
    others.sort_unstable();
    others.dedup();
    let loaded = load_sides(state, &others).await?;
    let find = |id: i64| -> Option<&Side> {
        all.iter()
            .copied()
            .find(|side| side.id == id)
            .or_else(|| loaded.iter().find(|side| side.id == id))
    };
    // The file name maps: the oldest changeset of a name on the old map,
    // the newest on the new one.
    let mut name_old: HashMap<&str, i64> = HashMap::new();
    let mut name_new: HashMap<&str, i64> = HashMap::new();
    let mut moves: HashSet<(i64, &str)> = HashSet::new();
    for side in &all {
        let mut names = vec![side.filename.as_str()];
        if let Some(old_file) = &side.moved_from {
            names.push(old_file.as_str());
            moves.insert((side.id, old_file.as_str()));
        }
        for name in names {
            name_old.entry(name).or_insert(side.id);
            name_new.insert(side.filename.as_str(), side.id);
        }
    }
    let new_ids: HashSet<i64> = new.iter().map(|side| side.id).collect();
    let mut results = Vec::new();
    for mut inline in inlines {
        if known.contains(&inline.changeset_id) {
            results.push(inline);
            continue;
        }
        let Some(changeset) = find(inline.changeset_id) else {
            continue;
        };
        let is_new = new_ids.contains(&inline.changeset_id);
        let name_map = if is_new { &name_new } else { &name_old };
        // A target of `0` is falsy in PHP.
        if let Some((target, reason)) =
            ghost_target(changeset, is_new, name_map, &moves).filter(|(id, _)| *id != 0)
        {
            inline.ghost = Some(Ghost {
                new: is_new,
                reason: reason.to_owned(),
                href: format!(
                    "/D{}?id={}#inline-{}",
                    revision.id, changeset.diff_id, inline.id
                ),
                original_id: changeset.id,
            });
            inline.changeset_id = target;
            results.push(inline);
        }
    }
    // Comments on a side their changeset isn't shown on are dropped.
    let mut keep: HashSet<(i64, bool)> = HashSet::new();
    for side in old {
        keep.insert((side.id, false));
    }
    for side in new {
        keep.insert((side.id, true));
    }
    results.retain(|inline| keep.contains(&(inline.changeset_id, inline.is_new_file)));
    adjust_lines(state, &mut results).await?;
    Ok(results)
}

/// A line map of the chain a ghost's lines go through: from a changeset
/// to another, and whether the map is inverted.
type Step = (i64, i64, bool);

/// Where a comment on another changeset moves: the changeset shown with
/// its file name (the oldest of the name on the old side, the newest on
/// the new side), or with the file it was moved from; and why.
fn ghost_target(
    changeset: &Side,
    is_new: bool,
    name_map: &HashMap<&str, i64>,
    moves: &HashSet<(i64, &str)>,
) -> Option<(i64, &'static str)> {
    if let Some(id) = name_map.get(changeset.filename.as_str()) {
        let is_move = moves.contains(&(*id, changeset.filename.as_str()));
        let reason = match (is_new, is_move) {
            (true, true) => {
                "This comment was made on a file with the same name as the file this file was \
                 moved from, but in a newer diff."
            }
            (true, false) => {
                "This comment was made on a file with the same name, but in a newer diff."
            }
            (false, true) => {
                "This comment was made on a file with the same name as the file this file was \
                 moved from, but in an older diff."
            }
            (false, false) => {
                "This comment was made on a file with the same name, but in an older diff."
            }
        };
        return Some((*id, reason));
    }
    let id = name_map.get(changeset.moved_from.as_deref()?)?;
    let reason = if is_new {
        "This comment was made on a file which this file was moved to, but in a newer diff."
    } else {
        "This comment was made on a file which this file was moved to, but in an older diff."
    };
    Some((*id, reason))
}

/// A line map of the chain a ghost's lines go through: from a changeset
/// the one shown (`DifferentialLineAdjustmentMap`).
async fn adjust_lines<S: WebState>(state: &S, inlines: &mut [Inline]) -> Result<(), PageError> {
    let mut plans: Vec<(usize, Vec<Step>)> = Vec::new();
    let mut pairs = Vec::new();
    for (index, inline) in inlines.iter().enumerate() {
        let Some(ghost) = &inline.ghost else {
            continue;
        };
        let (source, destination) = (ghost.original_id, inline.changeset_id);
        let mut steps = Vec::new();
        if inline.is_new_file {
            steps.push((source, source, true));
        }
        steps.push((source, destination, false));
        if inline.is_new_file {
            steps.push((destination, destination, false));
        }
        for (u, v, _) in &steps {
            if !pairs.contains(&(*u, *v)) {
                pairs.push((*u, *v));
            }
        }
        plans.push((index, steps));
    }
    if pairs.is_empty() {
        return Ok(());
    }
    let maps = crate::revision_view::adjust::load_maps(state, &pairs).await?;
    for (index, steps) in plans {
        let mut chain: Option<crate::revision_view::adjust::LineMap> = None;
        let mut complete = true;
        for (u, v, inverse) in steps {
            let Some(Some(map)) = maps.get(&(u, v)) else {
                complete = false;
                break;
            };
            let map = if inverse { map.inverse() } else { map.clone() };
            match &mut chain {
                Some(chain) => chain.chain(map),
                None => chain = Some(map),
            }
        }
        let (true, Some(chain)) = (complete, chain) else {
            continue;
        };
        let inline = &mut inlines[index];
        let head = inline.line.value();
        let tail = head + inline.length.value();
        let (_, head_offset, head_line) = chain.map_line(head, false);
        let (_, _, tail_line) = chain.map_line(tail, true);
        if let Some(offset) = head_offset {
            inline.line = PhpInt::Int(head_line + offset);
        } else {
            inline.line = PhpInt::Int(head_line);
            inline.length = PhpInt::Int(tail_line - head_line);
        }
    }
    Ok(())
}

/// What the detail views need besides the comments: the viewer, the
/// revision's author, the authors' names and the comments' markup.
#[derive(Debug)]
pub(crate) struct Context {
    pub(crate) viewer: Phid,
    /// `setObjectOwnerPHID()`: the revision's author.
    pub(crate) owner: Option<Phid>,
    /// `setCanMarkDone()`: the viewer is the revision's author.
    pub(crate) can_mark_done: bool,
    /// The authors' handle names.
    pub(crate) names: HashMap<Phid, String>,
    /// The comments' markup, by text.
    pub(crate) markup: HashMap<String, String>,
    /// The diffs of the comments' suggestions, by comment PHID.
    pub(crate) suggestions: HashMap<String, Suggestion>,
    /// Whether the side is unknown (`getBool('on_right')` of a request
    /// without it: `null` in the metadata).
    pub(crate) side_unknown: bool,
}

/// What `newSuggestionView()` renders: the changeset of the context's
/// lines against the suggestion's, parsed, and the rows it shows.
#[derive(Debug)]
pub(crate) struct Suggestion {
    pub(crate) changeset: phab_diff::Changeset,
    pub(crate) cache: crate::changeset_ajax::ParseCache,
    /// `count()` of the old and the new lines: no more rows than that.
    pub(crate) max: i64,
}

/// The parse of a comment's suggestion: PHP's parse cache of it
/// (`inline(<phid>).suggestion-view(v1, <digest>)`), or the parse PHP
/// makes (with Pygments) before it caches it.
async fn suggestion<S: WebState>(
    state: &S,
    inline: &Inline,
    (old, new): (String, String),
) -> Result<Suggestion, PageError> {
    let filename = inline
        .context
        .as_ref()
        .map(|context| context.filename.clone())
        .unwrap_or_default();
    let max = i64::try_from(
        phab_diff::lines::split_lines(&old).len() + phab_diff::lines::split_lines(&new).len(),
    )
    .map_err(|_| unsupported("huge suggestions"))?;
    let command = crate::revision::diff_command();
    let (diff_old, diff_new, diff_command) = (old.clone(), new.clone(), command.clone());
    let hunks = tokio::task::spawn_blocking(move || {
        phab_diff::realign::changeset_hunks(&diff_old, &diff_new, &diff_command)
    })
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?
    .map_err(|_| unsupported("suggestions whose diff fails"))?;
    // `generateChangesetFromFileContent()`: an ephemeral text change.
    let changeset = phab_diff::Changeset {
        id: 0,
        phid: None,
        diff_id: 0,
        old_file: None,
        filename,
        away_paths: Vec::new(),
        change_type: phab_diff::ChangeType::Change,
        file_type: phab_diff::FileType::Text,
        metadata: Value::Null,
        old_properties: Value::Null,
        new_properties: Value::Null,
        add_lines: 0,
        del_lines: 0,
        hunks,
    };
    let key = format!(
        "inline({}).suggestion-view(v1, {})",
        inline.phid,
        phab_core::hash::digest_for_index(new.as_bytes())
    );
    let database = state.database();
    let sql = format!(
        "SELECT cache FROM {} WHERE cacheIndex = ?",
        database.table("differential", "differential_changeset_parse_cache")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(phab_core::hash::digest_for_index(key.as_bytes()).as_bytes())
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?;
    let cached = match row {
        Some(row) => {
            let data: Vec<u8> = phab_db::sqlx::Row::try_get(&row, "cache")
                .map_err(|error| PageError::from(DbError::from(error)))?;
            crate::changeset_ajax::ParseCache::decode(&data, false)?
        }
        None => None,
    };
    let cache = if let Some(cache) = cached {
        cache
    } else {
        {
            if state.config().truthy("events.listeners") {
                return Err(unsupported("event listeners"));
            }
            let engine = crate::syntax::engine(state.config())?;
            let generated_path =
                crate::changeset_view::is_generated_path(state, &changeset.filename)?;
            let parsed = changeset.clone();
            tokio::task::spawn_blocking(move || {
                let parse = crate::changeset_parse::Parse {
                    changeset: &parsed,
                    is_text: true,
                    generated_path,
                    top_level: false,
                    language: None,
                };
                crate::changeset_parse::process(&parse, &engine, &command)
            })
            .await
            .map_err(|error| PageError::Internal(Box::new(error)))??
        }
    };
    Ok(Suggestion {
        changeset,
        cache,
        max,
    })
}

/// The suggestions of the comments shown which have one that changes
/// something, by comment PHID.
pub(crate) async fn suggestions<S: WebState>(
    state: &S,
    shown: &[(Inline, bool)],
) -> Result<HashMap<String, Suggestion>, PageError> {
    let mut found = HashMap::new();
    for (inline, _) in shown {
        if !inline.has_suggestion() {
            continue;
        }
        if let Some(texts) = inline.suggestion_texts() {
            found.insert(inline.phid.clone(), suggestion(state, inline, texts).await?);
        }
    }
    Ok(found)
}

/// `PhabricatorHash::digestWithNamedKey()`'s key, if PHP has made it.
async fn remarkup_key<S: WebState>(state: &S) -> Result<Option<Vec<u8>>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT keyValue FROM {} WHERE keyName = 'remarkup'",
        database.table("auth", "auth_hmackey")
    );
    let row = phab_db::sqlx::query(&sql)
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?;
    Ok(row
        .map(|row| rows::text(&row, "keyValue"))
        .transpose()?
        .and_then(|value| hex::decode(value).ok())
        .filter(|key| !key.is_empty()))
}

/// The markup cache entry of a published comment's text
/// (`digestRemarkupContent()` of a `DifferentialInlineComment`).
async fn cached_markup<S: WebState>(
    state: &S,
    key: &[u8],
    content: &str,
) -> Result<Option<CachedMarkup>, PageError> {
    let digest = phab_core::hash::hmac_sha256(
        format!("DifferentialInlineComment\n{content}").as_bytes(),
        key,
    )
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    let database = state.database();
    let sql = format!(
        "SELECT cacheData FROM {} WHERE cacheKey LIKE ?",
        database.table("cache", "cache_markupcache")
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(format!("{digest}@%"))
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    let row = match found.as_slice() {
        [] => return Ok(None),
        [row] => row,
        _ => return Err(unsupported("markup cached more than once")),
    };
    let data: Vec<u8> = phab_db::sqlx::Row::try_get(row, "cacheData")
        .map_err(|error| PageError::from(DbError::from(error)))?;
    CachedMarkup::parse(&data)
        .map(Some)
        .ok_or(unsupported("markup cache entries Rust can't read"))
}

/// The markup of the comments' texts, as the controller's markup engine
/// renders them (`addObject()` for each comment, then `process()`): the
/// published ones from PHP's markup cache, drafts anew. The views the
/// rules render number their metadata in `resources`, before the
/// changeset's.
pub(crate) async fn markup<S: WebState>(
    state: &S,
    viewer: &WebUser,
    resources: &mut Resources,
    inlines: &[Inline],
) -> Result<HashMap<String, String>, PageError> {
    // One object per text (the key is the text's digest), in the order
    // they were first added; a published comment uses the cache.
    let mut texts: Vec<(&str, bool)> = Vec::new();
    for inline in inlines {
        if inline.has_document_engine() {
            return Err(unsupported("inline comments of document engines"));
        }
        match texts.iter_mut().find(|(text, _)| *text == inline.content) {
            // The object added last for a key is the one processed.
            Some(entry) => entry.1 = !inline.is_draft(),
            None => texts.push((&inline.content, !inline.is_draft())),
        }
    }
    let mut cached = Vec::with_capacity(texts.len());
    let key = if texts.iter().any(|(_, published)| *published) {
        remarkup_key(state).await?
    } else {
        None
    };
    for (text, published) in &texts {
        cached.push(match (&key, published) {
            (Some(key), true) => cached_markup(state, key, text).await?,
            _ => None,
        });
    }
    let mut code = CachedCode::default();
    for entry in cached.iter().flatten() {
        code.add(&entry.output);
    }
    // Drafts, and comments whose cache was collected, are highlighted as
    // PHP marks them up again.
    if let Ok(engine) = crate::syntax::engine(state.config()) {
        code.highlight_missing(engine);
    }
    let refs: Vec<&str> = texts.iter().map(|(text, _)| *text).collect();
    let mut outputs = if refs.is_empty() {
        Vec::new()
    } else {
        crate::remarkup::render_phui_marked(state, &viewer.user.viewer(), &refs, true, Some(&code))
            .await?
    };
    for (output, entry) in outputs.iter_mut().zip(&cached) {
        // Navigation sequences PHP hasn't cached render as PHP renders
        // them anew.
        if let Some(entry) = entry
            && output.contains("remarkup-nav-sequence")
            && !crate::remarkup::replace_nav_sequences(output, &entry.nav_sequences())
        {
            return Err(unsupported("navigation sequences unlike PHP's cached ones"));
        }
        crate::revision_view::timeline::cached_early_ids(entry.as_ref(), output)?;
    }
    crate::remarkup::number_all_marks(resources, &mut outputs, None);
    Ok(refs
        .iter()
        .map(|text| (*text).to_owned())
        .zip(outputs)
        .collect())
}

/// The authors' handle names (usernames).
pub(crate) async fn names<S: WebState>(
    state: &S,
    inlines: &[Inline],
) -> Result<HashMap<Phid, String>, PageError> {
    let mut authors: Vec<Phid> = inlines
        .iter()
        .filter(|inline| inline.synthetic_author.is_none())
        .map(|inline| inline.author.clone())
        .collect();
    authors.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    authors.dedup();
    let users = phab_auth::user::load_users_by_phid(state.database(), &authors).await?;
    let names: HashMap<Phid, String> = users
        .into_iter()
        .map(|user| (user.phid, user.user_name))
        .collect();
    if authors.iter().any(|author| !names.contains_key(author)) {
        return Err(unsupported("inline comments of authors who aren't users"));
    }
    Ok(names)
}

/// A menu item of the comment's dropdown.
fn menu_item(label: &str, icon: &str, action: &str, key: Option<&str>) -> Value {
    let mut item = Map::new();
    item.insert("label".to_owned(), json!(label));
    item.insert("icon".to_owned(), json!(icon));
    item.insert("action".to_owned(), json!(action));
    if let Some(key) = key {
        item.insert("key".to_owned(), json!(key));
    }
    Value::Object(item)
}

/// The menu of a comment's actions (`menuItems`): editing and deleting
/// one's drafts, collapsing published comments, replying and quoting, and
/// the raw remarkup of published ones.
fn menu_items(context: &Context, inline: &Inline) -> Vec<Value> {
    let editable = inline.author == context.viewer && inline.is_draft();
    let mut menu = Vec::new();
    if editable {
        menu.push(menu_item("Edit Comment", "fa-pencil", "edit", Some("e")));
    }
    // `canHide()`: published comments, for a logged-in viewer.
    if !inline.is_draft() && !context.viewer.as_str().is_empty() {
        menu.push(menu_item("Collapse", "fa-times", "collapse", Some("q")));
    }
    // Synthetic comments have no ID to reply to.
    if !editable && inline.synthetic_author.is_none() {
        menu.push(menu_item(
            "Reply to Comment",
            "fa-reply",
            "reply",
            Some("r"),
        ));
        menu.push(menu_item(
            "Quote Comment",
            "fa-quote-left",
            "quote",
            Some("R"),
        ));
    }
    if let Some(transaction) = &inline.transaction_phid {
        let mut item = Map::new();
        item.insert("label".to_owned(), json!("View Raw Remarkup"));
        item.insert("icon".to_owned(), json!("fa-code"));
        item.insert("action".to_owned(), json!("raw"));
        item.insert(
            "uri".to_owned(),
            json!(format!("/transactions/raw/{transaction}/")),
        );
        menu.push(Value::Object(item));
    }
    if editable {
        menu.push(menu_item("Delete Comment", "fa-trash-o", "delete", None));
    }
    menu
}

/// The "Done" checkbox of a comment the viewer may mark done, or its
/// state; with whether it is done and whether that is a draft state.
fn done_button(
    resources: &mut Resources,
    context: &Context,
    inline: &Inline,
) -> (String, bool, bool) {
    // Authors may mark their drafts done.
    let mark_done = (!inline.is_draft() && context.can_mark_done)
        || (context.viewer == inline.author && inline.is_draft());
    let (is_done, draft_state) = match inline.fixed_state() {
        "draft" => (mark_done, true),
        "undraft" => (!mark_done, true),
        "done" => (true, false),
        _ => (false, false),
    };
    // Without the permission, the draft state doesn't show.
    let draft_state = draft_state && mark_done;
    let button = if mark_done {
        let input = javelin_tag(
            resources,
            "input",
            Attrs::new()
                .with("type", "checkbox")
                .with("checked", is_done.then_some("checked"))
                .with("class", "differential-inline-done")
                .with("sigil", "differential-inline-done"),
            None,
        );
        let spinner = phutil_tag(
            "span",
            &Attrs::new().with("class", "differential-inline-done-spinner "),
            Some(""),
        );
        javelin_tag(
            resources,
            "label",
            Attrs::new()
                .with("class", "differential-inline-done-label ")
                .with("sigil", "differential-inline-done-label"),
            Some(&format!("{spinner}{input}Done")),
        )
    } else {
        let (icon, label, class) = if is_done {
            (
                Icon::new("fa-check sky msr").render(resources),
                "Done",
                "button-done",
            )
        } else {
            (String::new(), "Not Done", "button-not-done")
        };
        phutil_tag(
            "div",
            &Attrs::new().with("class", format!("done-label {class}")),
            Some(&format!("{icon}{label}")),
        )
    };
    (button, is_done, draft_state)
}

/// The ghost's icon, linking to the comment on its diff.
fn ghost_tag(resources: &mut Resources, ghost: &Ghost) -> String {
    let (icon, tip) = if ghost.new {
        ("fa-fast-forward", "View on forward revision")
    } else {
        ("fa-fast-backward", "View on previous revision")
    };
    let icon = Icon::new(icon)
        .sigil("has-tooltip")
        .metadata(json!({"tip": tip, "size": 300}))
        .render(resources);
    phutil_tag(
        "a",
        &Attrs::new()
            .with("class", "ghost-icon")
            .with("href", ghost.href.as_str())
            .with("target", "_blank"),
        Some(&icon),
    )
}

/// A slim shade tag (`PHUITagView`) with classes.
fn slim_tag(name: &str, color: &str, classes: &str) -> Tag {
    Tag {
        name: name.to_owned(),
        slim: true,
        color: Some(color.to_owned()),
        view: TagView {
            classes: vec![classes.to_owned()],
            ..TagView::default()
        },
        ..Tag::default()
    }
}

/// The comment's actions: the dropdown button of its menu.
fn actions(resources: &mut Resources) -> String {
    resources.require("phui-button-bar-css");
    let button = Button {
        tag: "a",
        color: Some("grey"),
        dropdown: true,
        aural_label: Some("Inline Actions".to_owned()),
        icon_last: true,
        view: TagView {
            sigils: vec!["inline-action-dropdown".to_owned()],
            ..TagView::default()
        },
        ..Button::default()
    }
    .render(resources);
    TagView {
        classes: vec!["inline-button-divider".to_owned()],
        ..TagView::default()
    }
    .render(
        resources,
        "span",
        Attrs::new().with("class", "phui-button-bar phui-button-bar-borderless"),
        Some(&button),
    )
}

/// The comment's author (or its synthetic author), and the left of its
/// header: the author, the "Author" and "Unsubmitted" tags (not for
/// synthetic comments) and the ghost's icon.
fn head_left<'a>(
    resources: &mut Resources,
    context: &'a Context,
    inline: &'a Inline,
    ghost: &str,
) -> Result<(&'a str, String), PageError> {
    let (author, author_owner, draft_text) = if let Some(author) = &inline.synthetic_author {
        (author.as_str(), None, String::new())
    } else {
        let author = context
            .names
            .get(&inline.author)
            .ok_or(unsupported("inline comments of authors who aren't users"))?;
        let author_owner = (context.owner.as_ref() == Some(&inline.author))
            .then(|| slim_tag("Author", "yellow", "mml").render(resources));
        let draft_text = slim_tag("Unsubmitted", "red", "mml inline-draft-text").render(resources);
        (author.as_str(), author_owner, draft_text)
    };
    let group_left = div(
        "inline-head-left",
        &format!(
            "{}{}{draft_text}{ghost}",
            escape(author),
            author_owner.unwrap_or_default()
        ),
    );
    Ok((author, group_left))
}

/// `getAnchorName()`: none for a synthetic comment, which has no ID.
fn anchor_name(inline: &Inline) -> Option<String> {
    inline
        .synthetic_author
        .is_none()
        .then(|| format!("inline-{}", inline.id))
}

/// `newSuggestionView()`: the suggestion as a unified diff, in the simple
/// mode which shows only the text; nothing without one.
fn suggestion_view(
    resources: &mut Resources,
    context: &Context,
    inline: &Inline,
) -> Result<String, PageError> {
    let Some(suggestion) = context.suggestions.get(&inline.phid) else {
        return Ok(String::new());
    };
    Ok(div(
        "inline-suggestion-view PhabricatorMonospaced",
        &crate::changeset_ajax::render_suggestion(
            resources,
            &suggestion.changeset,
            &suggestion.cache,
            suggestion.max,
        )?,
    ))
}

/// `PHUIDiffInlineCommentDetailView::render()`: the anchor, the comment
/// and its summary.
fn render_detail(
    resources: &mut Resources,
    context: &Context,
    inline: &Inline,
    on_right: bool,
) -> Result<String, PageError> {
    resources.require("phui-inline-comment-view-css");
    let mut metadata = inline.metadata(on_right);
    if context.side_unknown {
        metadata.insert("on_right".to_owned(), Value::Null);
    }
    let mut classes = vec!["differential-inline-comment", "inline-comment-element"];
    let ghost = match &inline.ghost {
        Some(ghost) => {
            classes.push("inline-comment-ghost");
            ghost_tag(resources, ghost)
        }
        None => String::new(),
    };
    if inline.reply_to.is_some() {
        classes.push("inline-comment-is-reply");
    }
    if context.owner.as_ref() == Some(&context.viewer) {
        classes.push("viewer-is-object-owner");
    }
    let menu = menu_items(context, inline);
    let synthetic = inline.synthetic_author.as_deref();
    // Synthetic comments can't be done.
    let mut done = String::new();
    if synthetic.is_none() {
        let (button, is_done, draft_state) = done_button(resources, context, inline);
        done = button;
        if is_done {
            classes.push("inline-is-done");
        }
        if draft_state {
            classes.push("inline-state-is-draft");
        }
    }
    let body_html = context
        .markup
        .get(&inline.content)
        .ok_or(unsupported("inline comments Rust hasn't marked up"))?;
    let anchor = anchor_name(inline);
    let anchor_tag = phutil_tag(
        "a",
        &Attrs::new()
            .with("name", anchor.clone())
            .with("id", anchor)
            .with("class", "differential-inline-comment-anchor"),
        Some(""),
    );
    if inline.is_draft() && synthetic.is_none() {
        classes.push("inline-state-is-draft");
    }
    if synthetic.is_some() {
        classes.push("differential-inline-comment-synthetic");
    }
    let (author, group_left) = head_left(resources, context, inline, &ghost)?;
    let actions = if menu.is_empty() {
        String::new()
    } else {
        actions(resources)
    };
    let group_right = div("inline-head-right", &format!("{done}{actions}"));
    let snippet = phab_core::text::truncate(&inline.content, None, Some(96));
    metadata.insert("snippet".to_owned(), json!(format!("{author}: {snippet}")));
    metadata.insert("menuItems".to_owned(), Value::Array(menu));
    let suggestion = suggestion_view(resources, context, inline)?;
    let head = javelin_tag(
        resources,
        "div",
        Attrs::new()
            .with("class", "differential-inline-comment-head grouped")
            .with("sigil", "differential-inline-header"),
        Some(&format!("{group_left}{group_right}")),
    );
    let body = div(
        "differential-inline-comment-content",
        &format!("{suggestion}{}", div("phabricator-remarkup", body_html)),
    );
    let markup = javelin_tag(
        resources,
        "div",
        Attrs::new()
            .with("class", classes.join(" "))
            .with("sigil", "differential-inline-comment")
            .with("meta", Value::Object(metadata)),
        Some(&format!("{head}{body}")),
    );
    let summary = div(
        "differential-inline-summary",
        &format!(
            "<strong>{}</strong> {}",
            escape(&format!("{author}:")),
            escape(&snippet)
        ),
    );
    Ok(format!("{anchor_tag}{markup}{summary}"))
}

/// `PHUIDiffInlineCommentDetailView::render()` with `setPreview(true)`,
/// as `PHUIDiffInlineCommentPreviewListView` draws a draft of the viewer
/// below a comment form's preview: not editable, without an owner
/// (`setObjectOwnerPHID()` of nothing), its side unknown, with the
/// "View" link and the "Delete" button instead of the menu.
#[expect(
    clippy::too_many_lines,
    reason = "the preview detail view in PHP's order: its link, done state, tag, delete button and metadata"
)]
pub(crate) fn render_preview_detail(
    resources: &mut Resources,
    (viewer, author): (&Phid, &str),
    markup: &HashMap<String, String>,
    inline: &Inline,
) -> Result<String, PageError> {
    if inline.synthetic_author.is_some() || inline.ghost.is_some() || &inline.author != viewer {
        return Err(unsupported("previews of other inline comments"));
    }
    resources.require("phui-inline-comment-view-css");
    let mut metadata = inline.metadata(false);
    metadata.insert("on_right".to_owned(), Value::Null);
    let mut classes = vec!["differential-inline-comment", "inline-comment-preview"];
    let view_link = javelin_tag(
        resources,
        "a",
        Attrs::new()
            .with("class", "inline-button-divider pml msl")
            .with("meta", json!({"inlineCommentID": inline.id.to_string()}))
            .with("sigil", "differential-inline-preview-jump"),
        Some("View"),
    );
    if inline.reply_to.is_some() {
        classes.push("inline-comment-is-reply");
    }
    // The viewer's draft, which they may mark done: its state, without
    // the checkbox.
    let (is_done, draft_state) = match inline.fixed_state() {
        "draft" => (true, true),
        "undraft" => (false, true),
        "done" => (true, false),
        _ => (false, false),
    };
    if is_done {
        classes.push("inline-is-done");
    }
    if draft_state {
        classes.push("inline-state-is-draft");
    }
    let done = if is_done {
        let icon = Icon::new("fa-check sky msr").render(resources);
        div("done-label button-done", &format!("{icon}Done"))
    } else {
        div("done-label button-not-done", "Not Done")
    };
    let body_html = markup
        .get(&inline.content)
        .ok_or(unsupported("inline comments Rust hasn't marked up"))?;
    if inline.is_draft() {
        classes.push("inline-state-is-draft");
    }
    let draft_text = slim_tag("Unsubmitted", "red", "mml inline-draft-text").render(resources);
    let group_left = div(
        "inline-head-left",
        &format!("{}{draft_text}", escape(author)),
    );
    // `PHUIButtonBarView` of the "Delete" button (`setMustCapture()`).
    resources.require("phui-button-bar-css");
    resources.require("phui-button-css");
    resources.require("phui-button-simple-css");
    resources.init_behavior("phabricator-tooltips");
    resources.require("aphront-tooltip-css");
    let delete = crate::phui::javelin_tag_lazy(
        resources,
        "a",
        Attrs::new()
            .with("class", "button has-icon phui-button-default ")
            .with("role", "button")
            .with("sigil", "has-tooltip differential-inline-delete")
            .with("meta", json!({"tip": "Delete"}))
            .with("mustcapture", true),
        |resources| {
            let icon = Icon::new("fa-trash-o").render(resources);
            Some(format!("<span class=\"aural-only\">Delete</span>{icon}"))
        },
    );
    let actions = TagView {
        classes: vec!["inline-button-divider".to_owned()],
        ..TagView::default()
    }
    .render(
        resources,
        "span",
        Attrs::new().with("class", "phui-button-bar phui-button-bar-borderless"),
        Some(&delete),
    );
    let group_right = div("inline-head-right", &format!("{done}{view_link}{actions}"));
    let snippet = phab_core::text::truncate(&inline.content, None, Some(96));
    metadata.insert("snippet".to_owned(), json!(format!("{author}: {snippet}")));
    metadata.insert("menuItems".to_owned(), json!([]));
    let head = javelin_tag(
        resources,
        "div",
        Attrs::new()
            .with("class", "differential-inline-comment-head grouped")
            .with("sigil", "differential-inline-header"),
        Some(&format!("{group_left}{group_right}")),
    );
    let body = div(
        "differential-inline-comment-content",
        &div("phabricator-remarkup", body_html),
    );
    let markup = javelin_tag(
        resources,
        "div",
        Attrs::new()
            .with("class", classes.join(" "))
            .with(
                "sigil",
                "differential-inline-comment differential-inline-comment-preview",
            )
            .with("meta", Value::Object(metadata)),
        Some(&format!("{head}{body}")),
    );
    let summary = div(
        "differential-inline-summary",
        &format!(
            "<strong>{}</strong> {}",
            escape(&format!("{author}:")),
            escape(&snippet)
        ),
    );
    Ok(format!("{markup}{summary}"))
}

/// `PHUIDiffRevealIconView`.
pub(crate) fn reveal_icon(resources: &mut Resources) -> String {
    let icon = Icon::new("fa-comment")
        .sigil("has-tooltip")
        .metadata(json!({"tip": "Expand", "align": "E", "size": 275}))
        .render(resources);
    javelin_tag(
        resources,
        "a",
        Attrs::new()
            .with("href", "#")
            .with("class", "reveal-inline")
            .with("sigil", "reveal-inline")
            .with("mustcapture", true),
        Some(&icon),
    )
}

/// `PHUIDiffTwoUpInlineCommentRowScaffold::render()` of one comment, or
/// of a comment on the left and its companion on the right.
pub(crate) fn render_two_up_scaffold(
    resources: &mut Resources,
    context: &Context,
    views: &[(&Inline, bool)],
) -> Result<String, PageError> {
    let cell = |attributes: Attrs, content: &str| phutil_tag("td", &attributes, Some(content));
    let anchor = |inline: &Inline| anchor_name(inline).map(|name| format!("anchor-{name}"));
    let mut cells = String::new();
    let is_hidden;
    match views {
        [(inline, on_right)] => {
            is_hidden = inline.is_hidden;
            let icon = reveal_icon(resources);
            let view = render_detail(resources, context, inline, *on_right)?;
            if *on_right {
                cells.push_str(&cell(Attrs::new().with("class", "n"), ""));
                cells.push_str(&cell(Attrs::new().with("class", "left"), ""));
                cells.push_str(&cell(Attrs::new().with("class", "n"), &icon));
                cells.push_str(&cell(Attrs::new().with("class", "copy"), ""));
                cells.push_str(&cell(
                    Attrs::new().with("colspan", "2").with("id", anchor(inline)),
                    &view,
                ));
            } else {
                cells.push_str(&cell(Attrs::new().with("class", "n"), &icon));
                cells.push_str(&cell(
                    Attrs::new()
                        .with("class", "left")
                        .with("id", anchor(inline)),
                    &view,
                ));
                cells.push_str(&cell(Attrs::new().with("class", "n"), ""));
                cells.push_str(&cell(Attrs::new().with("class", "copy"), ""));
                cells.push_str(&cell(Attrs::new().with("colspan", "2"), ""));
            }
        }
        [(left, false), (right, true)] => {
            is_hidden = left.is_hidden || right.is_hidden;
            let left_view = render_detail(resources, context, left, false)?;
            let right_view = render_detail(resources, context, right, true)?;
            cells.push_str(&cell(Attrs::new().with("class", "n"), ""));
            cells.push_str(&cell(
                Attrs::new().with("class", "left").with("id", anchor(left)),
                &left_view,
            ));
            cells.push_str(&cell(Attrs::new().with("class", "n"), ""));
            cells.push_str(&cell(Attrs::new().with("class", "copy"), ""));
            cells.push_str(&cell(
                Attrs::new().with("colspan", "2").with("id", anchor(right)),
                &right_view,
            ));
        }
        _ => return Err(unsupported("inline rows Rust can't draw")),
    }
    let class = if is_hidden {
        "inline inline-hidden"
    } else {
        "inline"
    };
    Ok(javelin_tag(
        resources,
        "tr",
        Attrs::new()
            .with("class", class)
            .with("sigil", "inline-row")
            .with("meta", json!({ "hidden": is_hidden })),
        Some(&cells),
    ))
}

/// `getInlineReplies()`: the replies to `phid`, each followed by its own.
fn descend(replies: &mut HashMap<String, Vec<Inline>>, phid: &str, out: &mut Vec<Inline>) {
    for reply in replies.remove(phid).unwrap_or_default() {
        let phid = reply.phid.clone();
        out.push(reply);
        descend(replies, &phid, out);
    }
}

/// `PHUIDiffOneUpInlineCommentRowScaffold::render()`.
pub(crate) fn render_one_up_scaffold(
    resources: &mut Resources,
    context: &Context,
    inline: &Inline,
    on_right: bool,
) -> Result<String, PageError> {
    let cell = |attributes: Attrs, content: &str| phutil_tag("td", &attributes, Some(content));
    let icon = reveal_icon(resources);
    let (left_hidden, right_hidden) = if on_right {
        (String::new(), icon)
    } else {
        (icon, String::new())
    };
    let view = render_detail(resources, context, inline, on_right)?;
    let cells = [
        cell(Attrs::new().with("class", "n"), &left_hidden),
        cell(Attrs::new().with("class", "n"), &right_hidden),
        cell(Attrs::new().with("class", "copy"), ""),
        cell(
            Attrs::new().with("colspan", "2").with(
                "id",
                anchor_name(inline).map(|name| format!("anchor-{name}")),
            ),
            &view,
        ),
    ]
    .concat();
    let class = if inline.is_hidden {
        "inline inline-hidden"
    } else {
        "inline"
    };
    Ok(javelin_tag(
        resources,
        "tr",
        Attrs::new()
            .with("class", class)
            .with("sigil", "inline-row")
            .with("meta", json!({ "hidden": inline.is_hidden })),
        Some(&cells),
    ))
}

/// `PHUIDiffInlineThreader::reorderAndThreadCommments()`: by ID, each
/// comment followed by its replies, depth first; replies whose parent
/// isn't there are threads of their own.
pub(crate) fn thread(inlines: Vec<Inline>) -> Vec<Inline> {
    let mut sorted = inlines;
    sorted.sort_by_key(|inline| inline.id);
    let phids: HashSet<String> = sorted.iter().map(|inline| inline.phid.clone()).collect();
    let mut replies: HashMap<String, Vec<Inline>> = HashMap::new();
    let mut top = Vec::new();
    for inline in sorted {
        match &inline.reply_to {
            Some(parent) if phids.contains(parent) => {
                replies.entry(parent.clone()).or_default().push(inline);
            }
            _ => top.push(inline),
        }
    }
    let mut results = Vec::new();
    for inline in top {
        let phid = inline.phid.clone();
        results.push(inline);
        descend(&mut replies, &phid, &mut results);
    }
    // Cycles: what is left, in PHP's order of the parents' first reply.
    let mut left: Vec<Vec<Inline>> = replies.into_values().collect();
    left.sort_by_key(|group| group.first().map_or(0, |inline| inline.id));
    results.extend(left.into_iter().flatten());
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inline(id: i64, phid: &str, reply_to: Option<&str>) -> Inline {
        Inline {
            id,
            phid: phid.to_owned(),
            changeset_id: 1,
            is_new_file: true,
            line: PhpInt::Str(3),
            length: PhpInt::Str(0),
            author: Phid::new("PHID-USER-a"),
            content: "x".to_owned(),
            transaction_phid: Some("PHID-XACT-DREV-x".to_owned()),
            fixed_state: None,
            reply_to: reply_to.map(str::to_owned),
            attributes: Map::new(),
            is_hidden: false,
            ghost: None,
            context: None,
            synthetic_author: None,
        }
    }

    #[test]
    fn replies_follow_their_parents() {
        let threaded = thread(vec![
            inline(4, "d", Some("a")),
            inline(3, "c", Some("b")),
            inline(2, "b", Some("a")),
            inline(1, "a", None),
            inline(5, "e", Some("missing")),
        ]);
        let ids: Vec<i64> = threaded.iter().map(|inline| inline.id).collect();
        assert_eq!(ids, vec![1, 2, 3, 4, 5]);
    }

    #[test]
    fn metadata_keeps_php_types() {
        let comment = inline(7, "PHID-XCMT-x", None);
        let metadata = comment.metadata(true);
        assert_eq!(metadata["id"], json!("7"));
        assert_eq!(metadata["number"], json!("3"));
        assert_eq!(metadata["isDraft"], json!(false));
        assert_eq!(
            metadata["state"],
            json!({"initial": null, "committed": null, "active": {"text": "x", "hasSuggestion": false, "suggestionText": ""}})
        );
        let keys: Vec<&String> = metadata.keys().collect();
        assert_eq!(keys.first().map(|key| key.as_str()), Some("id"));
        assert_eq!(keys.last().map(|key| key.as_str()), Some("state"));
    }

    #[test]
    fn contexts_keep_the_closest_useful_lines() {
        let lines = |texts: &[&str]| -> Vec<String> {
            texts.iter().map(|text| (*text).to_owned()).collect()
        };
        assert_eq!(
            simplify_context(&lines(&["far away\n", "  }\n", "\n"]), true),
            lines(&["far away\n", "  }\n", "\n"])
        );
        assert_eq!(
            simplify_context(&lines(&["useful line\n", "}\n", "\n"]), false),
            lines(&["useful line\n"])
        );
        let changeset = phab_diff::Changeset {
            id: 1,
            phid: None,
            diff_id: 1,
            old_file: None,
            filename: "/a/b.rs".to_owned(),
            away_paths: Vec::new(),
            change_type: phab_diff::ChangeType::Change,
            file_type: phab_diff::FileType::Text,
            metadata: Value::Null,
            old_properties: Value::Null,
            new_properties: Value::Null,
            add_lines: 0,
            del_lines: 0,
            hunks: vec![phab_diff::Hunk {
                old_offset: 1,
                old_len: 5,
                new_offset: 1,
                new_len: 5,
                changes: " fn a() {\n }\n x();\n-old();\n+new();\n".to_owned(),
            }],
        };
        let context = inline_context(&changeset, true, 4, 0).unwrap().unwrap();
        assert_eq!(context.filename, "b.rs");
        assert_eq!(
            context.head,
            lines(&["fn a() {\n", "}\n", "x();\n"])[2..].to_vec()
        );
        assert_eq!(context.body, lines(&["new();\n"]));
        assert_eq!(context.tail, Vec::<String>::new());
        let old = inline_context(&changeset, false, 4, 0).unwrap().unwrap();
        assert_eq!(old.body, lines(&["old();\n"]));
        assert!(inline_context(&changeset, true, 0, 0).is_err());
    }

    #[test]
    fn void_drafts_are_empty_states() {
        assert!(is_empty_state(&state_map("", false, "")));
        assert!(is_empty_state(&state_map("", true, "")));
        assert!(!is_empty_state(&state_map("", true, "x")));
        assert!(!is_empty_state(&state_map("x", false, "")));
    }
}
