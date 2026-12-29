//! The writes of the revision page, made as PHP's web interface makes them
//! (W6): the comment form of `DifferentialRevisionEditEngine`
//! (`PhabricatorEditEngine::buildCommentResponse()`) and the "Subscribe"
//! and "Unsubscribe" actions (`PhabricatorSubscriptionsEditController`).
//! Both run the Rust editor ([`phab_app_differential::edit`]) with a web
//! content source, after turning the form into the Conduit transactions
//! PHP's fields generate for it.
//!
//! What the comment form adds to the editor: the comment's
//! `remarkup.control` metadata (the posted `comment_metadata`), the
//! viewer's draft inline comments, which the edit publishes
//! ([`edit::apply_with_drafts()`]), and once the edit is saved, the
//! deletion of the viewer's versioned draft of the comment
//! (`PhabricatorVersionedDraft::purgeDrafts()`) and of the "has draft"
//! edge (`PhabricatorDraftEngine::synchronize()`, which finds no draft
//! left: the edit published the others).
//!
//! The form drops the revision actions the viewer can't take (their
//! fields have no comment action: `isActionAvailable()`), as PHP's does;
//! a post which then amounts to an empty comment alone gets PHP's "Empty
//! Comment" dialog, as a page, and so does a subscription of an author or
//! reviewer ("Automatically Subscribed"), in the Phabricator style.
//!
//! The dialogs post the form again with `__continue__`
//! (`getPassthroughRequestParameters()`): the editor then drops what has no
//! effect (`setContinueOnNoEffect()`), and saves and publishes the revision
//! even when nothing is left.
//!
//! Left to PHP (`421`, before writing): workflow (Ajax) requests, previews,
//! hisec posts, invalid CSRF tokens, drafts
//! (whose subscribers raise warnings), revisions with configured edit
//! forms, inline comments marked "done" in a draft (PHP publishes the
//! states with the comment), drafts the editor leaves to PHP (being
//! edited, replying to unpublished comments), comment actions other
//! than the revision actions and the reviewer, subscriber and tag
//! changes, reviewer or tag changes which both add and
//! remove, files attached by drag and drop, and every edit the editor
//! leaves to PHP (which includes the other edits PHP refuses or finds
//! without effect, which it explains in a dialog).

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;
use axum::{Router, routing};
use phab_app_differential::edit::{self, Source};
use phab_app_differential::storage::{self, Revision};
use phab_conduit::{ApiRequest, Context, MethodError};
use phab_core::{Phid, PhidType};
use phab_policy::application;
use serde_json::{Map, Value, json};

use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::views::{Dialog, LazyHtml};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `DifferentialRevisionEditEngine::ENGINECONST`.
const ENGINE_KEY: &str = "differential.revision";

/// `PhabricatorObjectHasDraftEdgeType`.
const OBJECT_HAS_DRAFT: i64 = 64;

/// `PhabricatorSubscriptionsApplication`.
pub(crate) const SUBSCRIPTIONS: &str = "PhabricatorSubscriptionsApplication";

/// The `ACTIONKEY`s of the revision actions the editor may apply, and
/// whether they are review actions (`ACTIONGROUP_REVIEW`), which don't need
/// `CAN_EDIT`.
const ACTIONS: &[(&str, bool)] = &[
    ("accept", true),
    ("reject", true),
    ("resign", true),
    ("request-review", false),
    ("plan-changes", false),
    ("abandon", false),
    ("reclaim", false),
    ("close", false),
    ("commandeer", false),
    ("reopen", false),
];

/// The `ACTIONKEY`s of every revision action
/// (`DifferentialRevisionActionTransaction::loadAllActions()`): the form
/// drops those the viewer can't take (`isActionAvailable()`), which have no
/// comment action.
const REVISION_ACTIONS: &[&str] = &[
    "accept",
    "reject",
    "resign",
    "request-review",
    "plan-changes",
    "abandon",
    "reclaim",
    "close",
    "commandeer",
    "reopen",
];

/// The tokenizer fields of the comment form (`setUseEdgeTransactions()`):
/// their keys and the Conduit edit type of their transactions.
const LISTS: &[(&str, &str)] = &[
    ("reviewers", "reviewers"),
    ("subscriberPHIDs", "subscribers"),
    ("projectPHIDs", "projects"),
];

/// An entry of `editengine.actions`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FormAction {
    /// The field's key: an `ACTIONKEY`, `reviewers`, ...
    pub(crate) kind: String,
    pub(crate) value: Value,
    /// `initialValue`: the value the form started with, `null` when it
    /// had none (the field then sets its value).
    pub(crate) initial: Value,
}

/// A post of the comment form, as `buildCommentResponse()` reads it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CommentForm {
    /// The actions, one of each type, in the order PHP applies them.
    pub(crate) actions: Vec<FormAction>,
    /// `comment`.
    pub(crate) comment: Option<String>,
    /// `comment_metadata`, decoded.
    pub(crate) metadata: Value,
    /// Whether it is a "continue" post of a no-effect dialog
    /// (`isContinueRequest()`: a truthy `__continue__`), whose editor
    /// drops what has no effect.
    pub(crate) continues: bool,
}

impl CommentForm {
    /// The form of `request`, or why it is left to PHP.
    fn from_request(request: &LoginRequest) -> Result<Self, &'static str> {
        let actions = match request.str("editengine.actions") {
            // `if ($actions)`.
            None | Some("" | "0") => Vec::new(),
            Some(text) => parse_actions(text)?,
        };
        let metadata = match request.str("comment_metadata") {
            None => Value::Null,
            Some("") => json!(""),
            Some(text) => parse_metadata(text)?,
        };
        Ok(Self {
            actions,
            comment: request.str("comment").map(str::to_owned),
            metadata,
            continues: request
                .str("__continue__")
                .is_some_and(|value| !value.is_empty() && value != "0"),
        })
    }

    /// The fields PHP's form posts for this, to send the form to PHP.
    pub(crate) fn php_fields(&self, csrf_token: &str) -> Vec<(&'static str, String)> {
        let actions: Vec<Value> = self
            .actions
            .iter()
            .map(|action| {
                json!({"type": action.kind, "value": action.value, "initialValue": action.initial})
            })
            .collect();
        let mut fields = vec![
            ("__form__", "1".to_owned()),
            ("__csrf__", csrf_token.to_owned()),
            ("editengine.actions", Value::Array(actions).to_string()),
        ];
        if let Some(comment) = &self.comment {
            fields.push(("comment", comment.clone()));
        }
        if self.continues {
            fields.push(("__continue__", "1".to_owned()));
        }
        match &self.metadata {
            Value::Null => {}
            Value::String(text) => fields.push(("comment_metadata", text.clone())),
            // What the form posts.
            Value::Array(list) if list.is_empty() => {
                fields.push(("comment_metadata", "{}".to_owned()));
            }
            metadata => fields.push(("comment_metadata", metadata.to_string())),
        }
        fields
    }
}

/// `editengine.actions`: a JSON list of actions, of which PHP keeps the
/// last of each type, in the place of the first.
fn parse_actions(text: &str) -> Result<Vec<FormAction>, &'static str> {
    let unusual = "unusual comment actions";
    let Ok(Value::Array(entries)) = serde_json::from_str::<Value>(text) else {
        return Err(unusual);
    };
    let mut actions: Vec<FormAction> = Vec::new();
    for entry in entries {
        let Value::Object(mut entry) = entry else {
            return Err(unusual);
        };
        // `if (!$type) continue;`
        let kind = match entry.get("type") {
            None | Some(Value::Null) => continue,
            Some(Value::String(kind)) if kind.is_empty() || kind == "0" => continue,
            Some(Value::String(kind)) => kind.clone(),
            Some(_) => return Err(unusual),
        };
        // `if (empty($fields[$type])) continue;`
        if !is_field_key(&kind) {
            continue;
        }
        // The form always sends `initialValue`; without it, the field's
        // own initial value applies.
        let initial = entry
            .remove("initialValue")
            .ok_or("comment actions without an initial value")?;
        let action = FormAction {
            kind,
            value: entry.remove("value").unwrap_or(Value::Null),
            initial,
        };
        match actions.iter_mut().find(|known| known.kind == action.kind) {
            Some(known) => *known = action,
            None => actions.push(action),
        }
    }
    Ok(actions)
}

/// The keys of the revision edit fields (`buildEditFields()`, keyed by
/// `getKey()`, not their aliases) made of letters and dashes: the
/// engine's own, its extensions' and the custom fields'. A type made of
/// letters and dashes outside them isn't a field, which PHP ignores;
/// keys with other characters (the custom fields' `differential:...`)
/// are treated as fields.
fn is_field_key(kind: &str) -> bool {
    const FIELD_KEYS: &[&str] = &[
        "update",
        "title",
        "author",
        "summary",
        "testPlan",
        "reviewers",
        "repositoryPHID",
        "parents",
        "children",
        "inline",
        "draft",
        "projectPHIDs",
        "subscriberPHIDs",
        "comments",
        "comment",
        "mfa",
        "view",
        "edit",
        "spacePHID",
        "custom",
        "blameRevision",
        "revertPlan",
        "aiChange",
    ];
    !kind
        .bytes()
        .all(|byte| byte.is_ascii_alphabetic() || byte == b'-')
        || FIELD_KEYS.contains(&kind)
        || REVISION_ACTIONS.contains(&kind)
}

/// `comment_metadata`: the form's is `{}`, or lists the files dropped on
/// the text area (`attachedFilePHIDs`).
fn parse_metadata(text: &str) -> Result<Value, &'static str> {
    match serde_json::from_str::<Value>(text) {
        // phutil_json_decode() of `{}` is an empty PHP array.
        Ok(Value::Object(map)) if map.is_empty() => Ok(json!([])),
        Ok(Value::Array(list)) if list.is_empty() => Ok(json!([])),
        // The files dropped on the text area: the editor attaches those the
        // texts reference (`newFileTransaction()`), and ignores the others.
        Ok(Value::Object(map))
            if map.len() == 1
                && map
                    .get("attachedFilePHIDs")
                    .and_then(Value::as_array)
                    .is_some_and(|phids| phids.iter().all(Value::is_string)) =>
        {
            Ok(Value::Object(map))
        }
        _ => Err("comments with unusual metadata"),
    }
}

/// The strings of a tokenizer value.
fn strings(value: &Value) -> Option<Vec<&str>> {
    value.as_array()?.iter().map(Value::as_str).collect()
}

/// `array_fuse()` of a list: its distinct items, in order.
fn fuse<'a>(items: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let mut fused: Vec<&str> = Vec::new();
    for item in items {
        if !fused.contains(&item) {
            fused.push(item);
        }
    }
    fused
}

/// The transaction `getValueForTransaction()` of an edge field makes from
/// the comment action, as a Conduit one: `+` is `.add`, `-` is `.remove`,
/// `=` (no initial value) is `.set`.
pub(crate) fn list_transaction(
    edit_type: &str,
    action: &FormAction,
) -> Result<Value, &'static str> {
    let unusual = "unusual tokenizer values";
    let new = strings(&action.value).ok_or(unusual)?;
    if action.initial.is_null() {
        return Ok(json!({"type": format!("{edit_type}.set"), "value": fuse(new)}));
    }
    let old = strings(&action.initial).ok_or(unusual)?;
    let added = fuse(new.iter().copied().filter(|item| !old.contains(item)));
    let removed = fuse(old.iter().copied().filter(|item| !new.contains(item)));
    match (added.is_empty(), removed.is_empty()) {
        (false, true) => Ok(json!({"type": format!("{edit_type}.add"), "value": added})),
        (true, false) => Ok(json!({"type": format!("{edit_type}.remove"), "value": removed})),
        // Both are one transaction, which Conduit can't say: the editor
        // takes the reviewers' from the web (`reviewers.edit`).
        (false, false) if edit_type == "reviewers" => Ok(json!({
            "type": "reviewers.edit",
            "value": {"+": added, "-": removed},
        })),
        (false, false) => Err("list changes which add and remove"),
        // Neither: PHP's edge value `array()`, which changes nothing (the
        // editor's "no effect"); the empty addition says the same.
        (true, true) if edit_type == "reviewers" => Ok(json!({
            "type": "reviewers.edit",
            "value": {"+": [], "-": []},
        })),
        (true, true) => Ok(json!({"type": format!("{edit_type}.add"), "value": []})),
    }
}

/// `DifferentialAIChangeApproveEditField::getValueFromComment()`: the
/// first ticked key of the checkboxes, as an integer when it is digits;
/// `null` when none is ticked.
fn ai_change_value(value: &Value) -> Value {
    let value = match value {
        Value::Array(items) => match items.first() {
            Some(first) => first,
            None => return Value::Null,
        },
        other => other,
    };
    match value {
        Value::String(text)
            if !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            // (int) saturates.
            json!(text.parse::<i64>().unwrap_or(i64::MAX))
        }
        other => other.clone(),
    }
}

/// The Conduit transactions of the form: its actions' (`generateTransactions()`),
/// then the comment, if it has text or there is nothing else. Also says
/// whether an action needs `CAN_EDIT`.
fn transactions(form: &CommentForm) -> Result<(Vec<Value>, bool), &'static str> {
    let mut transactions = Vec::new();
    let mut needs_edit = false;
    for action in &form.actions {
        if let Some((_, is_review)) = ACTIONS.iter().find(|(key, _)| *key == action.kind) {
            if action.value != Value::Bool(true) {
                return Err("actions with options");
            }
            needs_edit |= !is_review;
            transactions.push(json!({"type": action.kind, "value": true}));
        } else if action.kind == "ai-change.approve" {
            // Mozilla's "Approve AI Change", which doesn't need CAN_EDIT
            // here (the editor checks it).
            transactions
                .push(json!({"type": action.kind, "value": ai_change_value(&action.value)}));
        } else if let Some((_, edit_type)) = LISTS.iter().find(|(key, _)| *key == action.kind) {
            needs_edit = true;
            transactions.push(list_transaction(edit_type, action)?);
        } else if action.kind == "author" {
            // "Foist Upon": the single value of the author's datasource
            // field (`head()` of the tokens); an empty one is left to PHP.
            let author = strings(&action.value)
                .and_then(|tokens| tokens.first().copied())
                .ok_or("foisting upon no one")?;
            needs_edit = true;
            transactions.push(json!({"type": "author", "value": author}));
        } else {
            return Err("comment actions not ported");
        }
    }
    let comment = form.comment.as_deref().unwrap_or_default();
    if !comment.is_empty() || transactions.is_empty() {
        transactions.push(json!({"type": "comment", "value": comment}));
    }
    Ok((transactions, needs_edit))
}

/// A Conduit request of the viewer, for the editor.
pub(crate) fn request<'a, S: WebState>(
    state: &S,
    context: &'a Context,
    viewer: &WebUser,
    params: Map<String, Value>,
) -> ApiRequest<'a> {
    ApiRequest {
        context,
        user: Some(viewer.user.clone()),
        viewer: viewer.user.viewer(),
        params,
        strictly_typed: true,
        now: state.now(),
        writes: phab_auth::Writes::Allowed,
    }
}

/// The editor's context, with the service's host name for Herald's
/// transcripts.
pub(crate) fn context<S: WebState>(state: &S) -> Context {
    Context {
        database: state.database().clone(),
        config: state.config().clone(),
        hostname: state.hostname().unwrap_or_default().to_owned(),
    }
}

/// Runs the editor on revision `id` with `transactions`, publishing the
/// viewer's draft inline comments too with `drafts`; what it leaves to
/// PHP is a fallback, as nothing is written yet.
pub(crate) async fn apply<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (id, transactions): (i64, Vec<Value>),
    source: Source,
    drafts: bool,
) -> Result<(), PageError> {
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    apply_explained(state, viewer, (id, transactions), source, drafts)
        .await
        .map_err(editor_error)
}

/// A new revision made by the Rust editor with `transactions` (no
/// `objectIdentifier`): its ID.
pub(crate) async fn create<S: WebState>(
    state: &S,
    viewer: &WebUser,
    transactions: Vec<Value>,
    source: Source,
) -> Result<i64, PageError> {
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let context = context(state);
    let mut params = Map::new();
    params.insert("transactions".to_owned(), Value::Array(transactions));
    let request = request(state, &context, viewer, params);
    let files: edit::FileFinder = phab_app_files::search::embedded_files;
    let result = edit::apply(&request, Some(files), source)
        .await
        .map_err(editor_error)?;
    result["object"]["id"].as_i64().ok_or_else(|| {
        PageError::Internal(Box::new(std::io::Error::other("a revision without ID")))
    })
}

/// The audit editor's edit of the related revisions of `commit` (the
/// relationship dialog of a commit): `added` and `removed`.
pub(crate) async fn apply_commit_revisions<S: WebState>(
    state: &S,
    viewer: &WebUser,
    commit: &str,
    (added, removed): (&[String], &[String]),
) -> Result<(), PageError> {
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let context = context(state);
    let request = request(state, &context, viewer, Map::new());
    phab_app_differential::edit::commit_revisions::apply(&request, commit, (added, removed))
        .await
        .map_err(editor_error)
}

/// [`apply()`], with the editor's own error: its validation errors are
/// PHP's when it explains them.
async fn apply_explained<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (id, transactions): (i64, Vec<Value>),
    source: Source,
    drafts: bool,
) -> Result<(), MethodError> {
    let context = context(state);
    let mut params = Map::new();
    params.insert("objectIdentifier".to_owned(), json!(id));
    params.insert("transactions".to_owned(), Value::Array(transactions));
    let request = request(state, &context, viewer, params);
    let files: edit::FileFinder = phab_app_files::search::embedded_files;
    let applied = if drafts {
        edit::apply_with_drafts(&request, Some(files), source).await
    } else {
        edit::apply(&request, Some(files), source).await
    };
    applied.map(|_| ())
}

/// The policies of the revision edit `transactions` which take their
/// capability away from the viewer, when they are why [`apply()`] leaves
/// it to PHP (PHP's validation errors): their transaction types, in PHP's
/// order. Nothing is written; an empty list when none does.
pub(crate) async fn excluded_policies<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (id, transactions): (i64, Vec<Value>),
    source: Source,
) -> Result<Vec<&'static str>, PageError> {
    let context = context(state);
    let mut params = Map::new();
    params.insert("objectIdentifier".to_owned(), json!(id));
    params.insert("transactions".to_owned(), Value::Array(transactions));
    let request = request(state, &context, viewer, params);
    let files: edit::FileFinder = phab_app_files::search::embedded_files;
    edit::excluded_policies(&request, Some(files), source)
        .await
        .map_err(editor_error)
}

/// What an editor's error means for a web form: what it leaves to PHP (and
/// what PHP refuses, which it explains in a dialog) is a fallback.
pub(crate) fn editor_error(error: MethodError) -> PageError {
    match error {
        MethodError::Unsupported(reason) => PageError::Fallback(reason),
        MethodError::Conduit { .. } => PageError::Fallback("edits PHP refuses"),
        MethodError::Internal(error) => PageError::Internal(Box::new(std::io::Error::other(error))),
    }
}

/// The revision `id`, if the viewer sees it; PHP answers the others.
pub(crate) async fn load_revision<S: WebState>(
    state: &S,
    viewer: &WebUser,
    revision: Option<Revision>,
) -> Result<Revision, PageError> {
    let revision = revision.ok_or(PageError::Fallback("revisions which don't exist"))?;
    storage::visible_revisions(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        vec![revision],
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?
    .pop()
    .ok_or(PageError::Fallback("revisions the viewer can't see"))
}

/// Whether the form PHP edits revisions with changes their fields: the
/// first enabled edit form by `getEditSortKey()`
/// (`loadDefaultEditConfiguration()`), stored or the builtin default,
/// with field locks or a field order. Defaults only apply to new objects,
/// and a preamble only adds instructions.
pub(crate) async fn has_configured_forms<S: WebState>(state: &S) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id, builtinKey, name, properties, isDisabled, isEdit, editOrder FROM {} \
         WHERE engineKey = ?",
        database.table("search", "search_editengineconfiguration")
    );
    let rows = phab_db::sqlx::query(&sql)
        .bind(ENGINE_KEY)
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let mut has_builtin = false;
    // (sort key, properties) of the enabled edit forms.
    let mut forms: Vec<(String, Value)> = Vec::new();
    for row in &rows {
        let builtin = phab_db::rows::opt_text(row, "builtinKey")?;
        has_builtin |= builtin.as_deref() == Some("default");
        let enabled = phab_db::rows::int(row, "isDisabled")? == 0;
        if !enabled || phab_db::rows::int(row, "isEdit")? == 0 {
            continue;
        }
        let properties = phab_db::rows::text(row, "properties")?;
        let Ok(properties) = serde_json::from_str::<Value>(&properties) else {
            return Ok(true);
        };
        let key = sort_key(
            phab_db::rows::int(row, "editOrder")?,
            &phab_db::rows::text(row, "name")?,
            phab_db::rows::int(row, "id")?,
        );
        forms.push((key, properties));
    }
    if !has_builtin {
        // The builtin "default" form also edits, with no properties; where
        // it sorts among the stored ones depends on its name, so only an
        // answer every candidate agrees on is trusted.
        return Ok(forms
            .iter()
            .any(|(_, properties)| changes_fields(properties)));
    }
    Ok(first_form(&forms).is_some_and(|properties| changes_fields(&properties)))
}

/// The identifier (`getIdentifier()`: the ID, or the builtin key of a
/// form never saved) of the form `loadDefaultEditConfiguration()` edits
/// objects of `engine_key` with: the first enabled edit form by
/// `getEditSortKey()`, stored or the builtin default. Forms some viewers
/// can't see, and stored forms next to a builtin form never saved (whose
/// place among them depends on its name), go to PHP.
pub(crate) async fn edit_form_identifier<S: WebState>(
    state: &S,
    engine_key: &str,
) -> Result<String, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id, builtinKey, name, isDisabled, isEdit, editOrder, viewPolicy FROM {} \
         WHERE engineKey = ?",
        database.table("search", "search_editengineconfiguration")
    );
    let rows = phab_db::sqlx::query(&sql)
        .bind(engine_key)
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    if rows.is_empty() {
        return Ok("default".to_owned());
    }
    let mut has_builtin = false;
    let mut forms: Vec<(String, i64)> = Vec::new();
    for row in &rows {
        let builtin = phab_db::rows::opt_text(row, "builtinKey")?;
        has_builtin |= builtin.as_deref() == Some("default");
        if !matches!(
            phab_db::rows::text(row, "viewPolicy")?.as_str(),
            phab_policy::POLICY_USER | phab_policy::POLICY_PUBLIC
        ) {
            return Err(PageError::Fallback("forms some viewers can't see"));
        }
        if phab_db::rows::int(row, "isDisabled")? != 0 || phab_db::rows::int(row, "isEdit")? == 0 {
            continue;
        }
        let id = phab_db::rows::int(row, "id")?;
        forms.push((
            sort_key(
                phab_db::rows::int(row, "editOrder")?,
                &phab_db::rows::text(row, "name")?,
                id,
            ),
            id,
        ));
    }
    if !has_builtin {
        return Err(PageError::Fallback("stored forms next to the builtin one"));
    }
    forms
        .iter()
        .min_by(|left, right| left.0.cmp(&right.0))
        .map(|(_, id)| id.to_string())
        .ok_or(PageError::Fallback("objects without an edit form"))
}

/// Whether a logged-out visitor of a public install sees an edit form of
/// `engine_key` (`loadDefaultEditConfiguration()` finds one): an enabled
/// stored edit form whose view policy is "public", or the builtin default
/// form when it was never saved (its policy is the most open one,
/// "public"). Other global policies, users and projects reject them; forms
/// with custom policies go to PHP.
pub(crate) async fn logged_out_sees_edit_form<S: WebState>(
    state: &S,
    engine_key: &str,
) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT builtinKey, isDisabled, isEdit, viewPolicy FROM {} WHERE engineKey = ?",
        database.table("search", "search_editengineconfiguration")
    );
    let rows = phab_db::sqlx::query(&sql)
        .bind(engine_key)
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let mut has_builtin = false;
    let mut visible = false;
    for row in &rows {
        let builtin = phab_db::rows::opt_text(row, "builtinKey")?;
        has_builtin |= builtin.as_deref() == Some("default");
        let policy = phab_db::rows::text(row, "viewPolicy")?;
        let known = matches!(
            policy.as_str(),
            phab_policy::POLICY_PUBLIC
                | phab_policy::POLICY_USER
                | phab_policy::POLICY_ADMIN
                | phab_policy::POLICY_NOONE
        ) || policy.starts_with("PHID-USER-")
            || policy.starts_with("PHID-PROJ-");
        if !known {
            return Err(PageError::Fallback("forms with custom policies"));
        }
        if phab_db::rows::int(row, "isDisabled")? == 0
            && phab_db::rows::int(row, "isEdit")? != 0
            && policy == phab_policy::POLICY_PUBLIC
            && state.config().allow_public()
        {
            visible = true;
        }
    }
    Ok(visible || !has_builtin)
}

/// `getSortKey()`: forms never reordered come last, then by name and ID.
fn sort_key(order: i64, name: &str, id: i64) -> String {
    let group = if order == 0 { 'B' } else { 'A' };
    format!("{group}{order:012}{name}\0{id:012}")
}

fn first_form(forms: &[(String, Value)]) -> Option<Value> {
    forms
        .iter()
        .min_by(|left, right| left.0.cmp(&right.0))
        .map(|(_, properties)| properties.clone())
}

/// Whether a form's properties lock or reorder fields.
fn changes_fields(properties: &Value) -> bool {
    let properties = match properties {
        Value::Object(properties) => properties,
        // PHP decodes an empty map as `[]`.
        Value::Array(list) if list.is_empty() => return false,
        _ => return true,
    };
    properties.iter().any(|(key, value)| match key.as_str() {
        "preamble" | "defaults" => false,
        "locks" | "order" => match value {
            Value::Array(list) => !list.is_empty(),
            Value::Object(map) => !map.is_empty(),
            _ => true,
        },
        _ => true,
    })
}

/// What `buildCommentResponse()` does once the edit is saved:
/// `purgeDrafts()`, then `synchronize()` of the draft engine, which finds
/// no draft left and removes the "has draft" edge.
async fn purge_drafts<S: WebState>(
    state: &S,
    revision: &Revision,
    actor: &str,
) -> Result<(), PageError> {
    let database = state.database();
    let drafts = format!(
        "DELETE FROM {} WHERE objectPHID = ? AND authorPHID = ?",
        database.table("draft", "draft_versioneddraft")
    );
    phab_db::sqlx::query(&drafts)
        .bind(revision.phid.as_str())
        .bind(actor)
        .execute(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    // The edge type has no inverse.
    let edge = format!(
        "DELETE FROM {} WHERE src = ? AND type = ? AND dst = ?",
        database.table("differential", "edge")
    );
    phab_db::sqlx::query(&edge)
        .bind(revision.phid.as_str())
        .bind(OBJECT_HAS_DRAFT)
        .bind(actor)
        .execute(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    Ok(())
}

/// What a post of the comment form did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Posted {
    /// The edit was saved.
    Saved,
    /// Nothing was: the post amounts to an empty comment alone, which
    /// PHP's editor finds without effect, and the form explains in its
    /// "Empty Comment" dialog.
    EmptyComment,
    /// Nothing was: some of the post's transactions have no effect, which
    /// the form explains in another of its dialogs ("Action With No
    /// Effect", "Post as Comment", "Action Has No Effect").
    NoEffect(edit::NoEffect),
    /// Nothing was: PHP's editor refuses the post's AI change approval,
    /// which the form explains in its "Validation Errors" dialog
    /// (`PhabricatorApplicationTransactionValidationResponse`).
    Invalid(Vec<String>),
}

/// Drops the revision actions of `form` the viewer can't take on revision
/// `id`: their fields have no comment action
/// (`shouldGenerateTransactionsFromComment()`), so PHP's form ignores
/// them.
async fn drop_unavailable_actions<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
    form: &mut CommentForm,
) -> Result<(), PageError> {
    let kinds: Vec<&str> = form
        .actions
        .iter()
        .map(|action| action.kind.as_str())
        .filter(|kind| REVISION_ACTIONS.contains(kind))
        .collect();
    if kinds.is_empty() {
        return Ok(());
    }
    let context = context(state);
    let mut params = Map::new();
    params.insert("objectIdentifier".to_owned(), json!(id));
    let request = request(state, &context, viewer, params);
    let available = edit::available_actions(&request, &kinds)
        .await
        .map_err(editor_error)?
        .ok_or(PageError::Fallback(
            "actions whose availability isn't ported",
        ))?;
    let unavailable: Vec<String> = kinds
        .iter()
        .zip(available)
        .filter(|(_, available)| !available)
        .map(|(kind, _)| (*kind).to_owned())
        .collect();
    form.actions
        .retain(|action| !unavailable.contains(&action.kind));
    Ok(())
}

/// Drops the "Foist Upon" action of `form` unless the viewer is the
/// revision's author: only then has the author field a comment action
/// label, and PHP's form ignores the action otherwise.
fn drop_unavailable_foist(viewer: &WebUser, revision: &storage::Revision, form: &mut CommentForm) {
    let is_author = revision
        .author_phid
        .as_ref()
        .is_some_and(|author| author.as_str() == viewer.user.phid.as_str());
    if !is_author {
        form.actions.retain(|action| action.kind != "author");
    }
}

/// Drops the "Approve AI Change" action of `form` when the viewer can't
/// take it on `revision` (`isActionAvailable()`: the field then has no
/// comment action label, so PHP's form ignores it).
async fn drop_unavailable_approval<S: WebState>(
    state: &S,
    viewer: &WebUser,
    revision: &storage::Revision,
    form: &mut CommentForm,
) -> Result<(), PageError> {
    if !form
        .actions
        .iter()
        .any(|action| action.kind == "ai-change.approve")
    {
        return Ok(());
    }
    let change = crate::ai_change::load(state.database(), revision).await?;
    if !crate::ai_change::can_approve(&change, revision, &viewer.user) {
        form.actions
            .retain(|action| action.kind != "ai-change.approve");
    }
    Ok(())
}

/// Posts `form` on revision `id` as the viewer, as PHP's comment form does,
/// when Rust writes what PHP would, or knows PHP's refusal;
/// [`PageError::Fallback`] otherwise, before anything is written.
pub(crate) async fn comment<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
    mut form: CommentForm,
) -> Result<Posted, PageError> {
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let found = storage::load_revisions_by_id(state.database(), &[id])
        .await?
        .pop();
    let revision = load_revision(state, viewer, found).await?;
    // A configured form may lock or hide the fields of actions; a comment
    // alone is the same on every form.
    if !form.actions.is_empty() && has_configured_forms(state).await? {
        return Err(PageError::Fallback("configured revision forms"));
    }
    let actor = viewer.user.phid.as_str();
    drop_unavailable_actions(state, viewer, id, &mut form).await?;
    drop_unavailable_approval(state, viewer, &revision, &mut form).await?;
    drop_unavailable_foist(viewer, &revision, &mut form);
    // The editor explains its refusal of an approval alone (with a
    // comment), which no other transaction adds errors to.
    let approval_alone = form.actions.len() == 1 && form.actions[0].kind == "ai-change.approve";
    let (transactions, needs_edit) = transactions(&form).map_err(PageError::Fallback)?;
    if needs_edit {
        let can_edit = storage::can_edit(
            state.database(),
            state.config(),
            &viewer.user.viewer(),
            &revision,
            state.now(),
        )
        .await
        .map_err(|error| PageError::Internal(Box::new(error)))?;
        if !can_edit {
            // PHP raises a policy exception.
            return Err(PageError::Fallback("actions the viewer may not take"));
        }
    }
    let empty = form.comment.as_deref().unwrap_or_default().is_empty();
    let source = Source::Web {
        remarkup_control: form.metadata,
        continues: form.continues,
    };
    let edit = (id, transactions);
    let applied = match apply_explained(state, viewer, edit.clone(), source.clone(), true).await {
        Err(error) if approval_alone => match phab_conduit::edit::validation_messages(&error) {
            Some(messages) => return Ok(Posted::Invalid(messages)),
            None => Err(editor_error(error)),
        },
        applied => applied.map_err(editor_error),
    };
    match applied {
        Err(PageError::Fallback(edit::EMPTY_COMMENT)) if empty => return Ok(Posted::EmptyComment),
        // The comment has no effect, the author's subscription has.
        Err(PageError::Fallback(edit::EMPTY_COMMENT_SUBSCRIBES)) if empty => {
            return Ok(Posted::NoEffect(edit::NoEffect {
                descriptions: vec![edit::NO_EFFECT_COMMENT],
                any_effect: true,
                has_comment: false,
            }));
        }
        Err(PageError::Fallback(edit::NO_EFFECT)) => {
            return no_effect(state, viewer, edit, source)
                .await
                .map(Posted::NoEffect);
        }
        applied => applied?,
    }
    purge_drafts(state, &revision, actor).await?;
    Ok(Posted::Saved)
}

/// What PHP's editor finds without effect in a post the Rust editor left
/// to PHP as such ([`edit::comment_no_effect()`]), when Rust knows all of
/// it; [`PageError::Fallback`] otherwise.
async fn no_effect<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (id, transactions): (i64, Vec<Value>),
    source: Source,
) -> Result<edit::NoEffect, PageError> {
    let context = context(state);
    let mut params = Map::new();
    params.insert("objectIdentifier".to_owned(), json!(id));
    params.insert(
        "transactions".to_owned(),
        Value::Array(transactions.clone()),
    );
    let request = request(state, &context, viewer, params);
    let files: edit::FileFinder = phab_app_files::search::embedded_files;
    match edit::comment_no_effect(&request, Some(files), source).await {
        Ok(Some(found)) => Ok(found),
        Ok(None) => Err(PageError::Fallback(edit::NO_EFFECT)),
        // Nothing has an effect: every list edit of the post is listed.
        Err(MethodError::Unsupported(edit::NO_EFFECT)) => {
            let descriptions = transactions
                .iter()
                .map(|transaction| {
                    let kind = transaction["type"].as_str().unwrap_or_default();
                    edit::list_no_effect_description(kind)
                })
                .collect::<Option<Vec<_>>>()
                .ok_or(PageError::Fallback(edit::NO_EFFECT))?;
            Ok(edit::NoEffect {
                descriptions,
                any_effect: false,
                has_comment: false,
            })
        }
        Err(error) => Err(editor_error(error)),
    }
}

/// `PhabricatorApplicationTransactionNoEffectResponse` of transactions
/// without effect other than an empty comment alone, as a page in
/// Differential's chrome: with other transactions taking effect ("Action
/// With No Effect", which offers to apply them), with a comment ("Post as
/// Comment"), or alone ("Action Has No Effect"). The dialog posts the
/// request's fields again, with `__continue__`; the modern style draws
/// the same dialog with its templates ([`crate::modern_dialog`]).
async fn no_effect_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (headers, request): (&HeaderMap, &LoginRequest),
    (id, found): (i64, &edit::NoEffect),
) -> Result<Response, PageError> {
    // The translations of `phutil_count()`.
    let one = found.descriptions.len() == 1;
    let pick = |single: &str, many: &str| if one { single } else { many }.to_owned();
    let taking = pick(
        "The action you are taking has no effect:",
        "The actions you are taking have no effect:",
    );
    let workflow = crate::workflow::is_workflow(request);
    let (title, head, tail, submit) = if found.any_effect {
        (
            pick("Action With No Effect", "Actions With No Effect"),
            pick(
                "One of your actions has no effect:",
                "Some of your actions have no effect:",
            ),
            Some("Apply remaining actions?"),
            Some("Apply Remaining Actions"),
        )
    } else if found.has_comment {
        (
            "Post as Comment".to_owned(),
            taking,
            Some("Do you want to post your comment anyway?"),
            Some("Post Comment"),
        )
    } else {
        (
            pick("Action Has No Effect", "Actions Have No Effect"),
            taking,
            None,
            None,
        )
    };
    if !workflow && crate::style::Style::from_headers(headers) != crate::style::Style::Phabricator {
        let mut dialog = crate::modern_dialog::ModernDialog::new(
            state,
            viewer,
            &request.uri,
            title,
            format!("/D{id}"),
        )
        .paragraph(head)
        .items(
            found
                .descriptions
                .iter()
                .map(|text| (*text).to_owned())
                .collect(),
        );
        if let Some(tail) = tail {
            dialog = dialog.tail(tail);
        }
        if let Some(submit) = submit {
            // `flattenData()` sorts the request's fields by name.
            let mut fields = request.passthrough_parameters();
            fields.sort_by(|left, right| left.0.cmp(&right.0));
            fields.push(("__continue__".to_owned(), "1".to_owned()));
            dialog = dialog.hidden(fields).submit(submit);
        }
        return Ok(dialog.response());
    }
    let mut items = String::new();
    for text in &found.descriptions {
        items.push_str("<li class=\"remarkup-list-item\">");
        items.push_str(&crate::diff_html::escape(text));
        items.push_str("</li>");
    }
    let body = format!(
        "{}<ul class=\"remarkup-list\">{items}</ul>{}",
        crate::diff_html::escape(&head),
        tail.map(crate::diff_html::escape).unwrap_or_default()
    );
    let mut hidden = Vec::new();
    if submit.is_some() {
        // `flattenData()` sorts the request's fields by name.
        let mut fields = request.passthrough_parameters();
        fields.sort_by(|left, right| left.0.cmp(&right.0));
        hidden = fields
            .into_iter()
            .map(|(name, value)| (name, Some(value)))
            .collect();
        hidden.push(("__continue__".to_owned(), Some("1".to_owned())));
    }
    let dialog = Dialog {
        title,
        hidden,
        children: Some(LazyHtml(Arc::new(move |_| body.clone()))),
        submit: submit.map(str::to_owned),
        cancel_uri: format!("/D{id}"),
        cancel_text: "Cancel".to_owned(),
        ..Dialog::default()
    };
    if workflow {
        return crate::workflow::dialog(state, viewer, request, &dialog).await;
    }
    crate::revision_edit_page::dialog_page(state, viewer, headers, &dialog).await
}

/// `PhabricatorApplicationTransactionNoEffectResponse` of an empty comment
/// alone, as a page: the "Empty Comment" dialog, which lists the comment's
/// `getNoEffectDescription()`, in Differential's chrome; in the modern
/// style, with its templates.
async fn empty_comment_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (headers, request): (&HeaderMap, &LoginRequest),
    id: i64,
) -> Result<Response, PageError> {
    let workflow = crate::workflow::is_workflow(request);
    if !workflow && crate::style::Style::from_headers(headers) != crate::style::Style::Phabricator {
        let dialog = crate::modern_dialog::ModernDialog::new(
            state,
            viewer,
            &request.uri,
            "Empty Comment".to_owned(),
            format!("/D{id}"),
        )
        .items(vec!["You can not post an empty comment.".to_owned()]);
        return Ok(dialog.response());
    }
    let list = "<ul class=\"remarkup-list\"><li class=\"remarkup-list-item\">You can not post \
                an empty comment.</li></ul>";
    let dialog = Dialog {
        title: "Empty Comment".to_owned(),
        children: Some(LazyHtml(Arc::new(|_| list.to_owned()))),
        cancel_uri: format!("/D{id}"),
        cancel_text: "Cancel".to_owned(),
        ..Dialog::default()
    };
    if workflow {
        return crate::workflow::dialog(state, viewer, request, &dialog).await;
    }
    crate::revision_edit_page::dialog_page(state, viewer, headers, &dialog).await
}

/// `PhabricatorApplicationTransactionValidationResponse`, as a page: the
/// "Validation Errors" dialog listing the editor's errors, in
/// Differential's chrome; in the modern style, with its templates.
async fn validation_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (headers, request): (&HeaderMap, &LoginRequest),
    (id, messages): (i64, &[String]),
) -> Result<Response, PageError> {
    let title = "Validation Errors".to_owned();
    let workflow = crate::workflow::is_workflow(request);
    if !workflow && crate::style::Style::from_headers(headers) != crate::style::Style::Phabricator {
        let uri = &request.uri;
        let dialog =
            crate::modern_dialog::ModernDialog::new(state, viewer, uri, title, format!("/D{id}"))
                .items(messages.to_vec());
        return Ok(dialog.response());
    }
    let mut list = "<ul class=\"remarkup-list\">".to_owned();
    for message in messages {
        list.push_str("<li class=\"remarkup-list-item\">");
        list.push_str(&crate::diff_html::escape(message));
        list.push_str("</li>");
    }
    list.push_str("</ul>");
    let dialog = Dialog {
        title,
        children: Some(LazyHtml(Arc::new(move |_| list.clone()))),
        cancel_uri: format!("/D{id}"),
        cancel_text: "Cancel".to_owned(),
        ..Dialog::default()
    };
    if workflow {
        return crate::workflow::dialog(state, viewer, request, &dialog).await;
    }
    crate::revision_edit_page::dialog_page(state, viewer, headers, &dialog).await
}

/// Whether the request is a plain form post PHP's controllers accept
/// (`isFormOrHisecPost()`), with a valid CSRF token; PHP answers the
/// others, and the workflow requests its pages make.
pub(crate) fn check_form_post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<(), PageError> {
    if !request.is_post() || !request.exists("__form__") || request.exists("__hisec__") {
        return Err(PageError::Fallback("requests which aren't form posts"));
    }
    if request.exists("__ajax__") || request.exists("__wflow__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    // A page whose controller isn't known here: PHP's exception page.
    crate::workflow::validate_csrf(state, viewer, request)
}

/// [`check_form_post()`] in `controller`, whose page is PHP's exception
/// for an invalid CSRF token ([`PageError::InvalidCsrf`]). Callers check
/// what PHP checks before `isFormPost()` (the object's 404 and policy
/// exception) first.
pub(crate) fn check_form_post_in<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    controller: impl FnOnce() -> crate::error_pages::Controller,
) -> Result<(), PageError> {
    match check_form_post(state, viewer, request) {
        Err(PageError::InvalidCsrf(None)) => {
            Err(PageError::InvalidCsrf(Some(Box::new(controller()))))
        }
        other => other,
    }
}

/// [`check_form_post()`] of a comment form's preview, an Ajax form post;
/// previews without Ajax (which PHP answers with a redirect) are left to
/// PHP.
fn check_preview_post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<(), PageError> {
    if !request.is_post() || !request.exists("__form__") || request.exists("__hisec__") {
        return Err(PageError::Fallback("requests which aren't form posts"));
    }
    if !request.exists("__ajax__") || request.exists("__wflow__") {
        return Err(PageError::Fallback("previews without Ajax"));
    }
    // An Ajax error.
    crate::workflow::validate_csrf(state, viewer, request)
}

/// The PHIDs a tokenizer field posts (`AphrontPHIDListHTTPParameterType`):
/// `key[]` values, or a comma-separated `key`.
fn posted_phids(request: &LoginRequest, key: &str) -> Vec<String> {
    let array = request.array(key);
    if array.is_empty() {
        request
            .str(key)
            .map(crate::project_edit::str_list)
            .unwrap_or_default()
    } else {
        array.into_iter().map(|(_, value)| value).collect()
    }
}

/// A policy field of an edit form post, as `readValueFromSubmit()` reads
/// it against the object's policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PostedPolicy<'a> {
    /// Not posted: null, which the policy control shows as the object's
    /// policy, which `validatePolicyTransaction()` accepts (a falsy
    /// forced policy is the object's own), and which the object's save
    /// then fails to write (a `NOT NULL` column).
    Missing,
    /// The object's policy.
    Same,
    /// Another policy.
    Changed(&'a str),
}

/// The policy field `key` of `request`, against `current`.
pub(crate) fn posted_policy<'a>(
    request: &'a LoginRequest,
    key: &str,
    current: &str,
) -> PostedPolicy<'a> {
    match request.str(key) {
        None => PostedPolicy::Missing,
        Some(posted) if posted == current => PostedPolicy::Same,
        Some(posted) => PostedPolicy::Changed(posted),
    }
}

/// The exception of an edit which passed PHP's validation with policy
/// fields missing from the post: the save of the object fails on the
/// first null policy column, in the order of the storage class's
/// properties (`viewPolicy`, then `editPolicy`, for the objects whose
/// forms use this). Nothing is written: the editor's transaction is
/// never committed.
pub(crate) fn null_policy_failure(
    (view, edit): (PostedPolicy<'_>, PostedPolicy<'_>),
    controller: impl FnOnce() -> crate::error_pages::Controller,
) -> Option<PageError> {
    let column = if view == PostedPolicy::Missing {
        "viewPolicy"
    } else if edit == PostedPolicy::Missing {
        "editPolicy"
    } else {
        return None;
    };
    Some(crate::error_pages::Unhandled::null_column(
        column,
        controller(),
    ))
}

/// `validatePolicyTransaction()` of a new `capability` policy, `policy`,
/// on an object without automatic capabilities, space or extended
/// policies, which no object rule applies to (a space, a webhook): whether
/// it takes the capability away from the viewer once the object has it
/// (`requireCapabilityWithForcedPolicy()`, PHP's validation error).
/// Global policies, users, projects and custom policies which exist are
/// checked; policies Rust doesn't check go to PHP.
pub(crate) async fn forced_policy_excludes<S: WebState>(
    state: &S,
    viewer: &WebUser,
    capability: phab_policy::Capability,
    policy: &str,
) -> Result<bool, PageError> {
    check_known_policy(state, policy).await?;
    let config = state.config();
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
    Ok(!keeps)
}

/// Whether `policy` is one Rust checks as PHP does: a global policy
/// ("public" where the install allows it), or a user, project or custom
/// policy which exists. Object policies and the others go to PHP.
pub(crate) async fn check_known_policy<S: WebState>(
    state: &S,
    policy: &str,
) -> Result<(), PageError> {
    let known = match policy {
        "users" | "admin" | "no-one" => true,
        "public" => state.config().allow_public(),
        _ => {
            let (database, table) = match Phid::new(policy).phid_type() {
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
    if known {
        Ok(())
    } else {
        Err(PageError::Fallback("policies which don't exist"))
    }
}

/// Whether the new `capability` policy `policy` of a subscribable object
/// takes the capability away from the viewer ([`forced_policy_excludes()`]):
/// its custom policies may hold object rules (its subscribers) Rust doesn't
/// check here, so those go to PHP.
pub(crate) async fn forced_global_policy_excludes<S: WebState>(
    state: &S,
    viewer: &WebUser,
    capability: phab_policy::Capability,
    policy: &str,
) -> Result<bool, PageError> {
    if Phid::new(policy).phid_type() == PhidType::POLICY {
        return Err(PageError::Fallback(
            "custom policies of subscribable objects",
        ));
    }
    forced_policy_excludes(state, viewer, capability, policy).await
}

/// `validatePolicyTransaction()`'s message (`pht('Invalid')` its short
/// one) for a `capability` (`view`, `edit`) policy which excludes the
/// actor.
pub(crate) fn excluded_policy_message(capability: &str) -> String {
    format!(
        "You can not select this {capability} policy, because you would no longer be able to \
         {capability} the object."
    )
}

/// Whether `object` has attached files whose secrets a new view policy
/// scrambles (`scrambleFileSecrets()`: those whose own policy is neither
/// public nor "All Users").
pub(crate) async fn has_files_to_scramble<S: WebState>(
    state: &S,
    object: &Phid,
) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} attachment JOIN {} file ON file.phid = attachment.filePHID \
         WHERE attachment.objectPHID = ? AND file.viewPolicy NOT IN ('public', 'users') LIMIT 1",
        database.table("file", "file_attachment"),
        database.table("file", "file")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(object.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some())
}

/// The checks of the edit engine fields a Rust form keeps as they are.
/// `readValueFromSubmit()` reads a field missing from the post as its HTTP
/// type's default: null for a policy (PHP saves it and the query fails)
/// and an empty list for a tokenizer (which removes the object's tags or
/// subscribers). So the post must give each policy, and each tokenizer
/// its current PHIDs (in any order); the other posts go to PHP.
pub(crate) fn check_kept_fields(
    request: &LoginRequest,
    policies: &[(&str, &str)],
    tokenizers: &[(&str, &[Phid])],
) -> Result<(), PageError> {
    for (key, current) in policies {
        match request.str(key) {
            None => return Err(PageError::Fallback("a form post without its policies")),
            Some(posted) if posted != *current => {
                return Err(PageError::Fallback("policy changes"));
            }
            Some(_) => {}
        }
    }
    for (key, current) in tokenizers {
        let mut posted = posted_phids(request, key);
        posted.sort_unstable();
        posted.dedup();
        let mut current: Vec<String> = current
            .iter()
            .map(|phid| phid.as_str().to_owned())
            .collect();
        current.sort_unstable();
        current.dedup();
        if posted != current {
            return Err(PageError::Fallback("tag or subscriber changes"));
        }
    }
    Ok(())
}

/// The redirect PHP answers a saved form with (`AphrontRedirectResponse`
/// to the revision).
fn back<S: WebState>(state: &S, request: LoginRequest, id: i64) -> Response {
    request.redirect(state.config(), &format!("/D{id}"))
}

/// The check of a comment form's post (`checked`), after what PHP's edit
/// engine checks before `isFormOrHisecPost()`: the revision, which must
/// exist and be visible (PHP's 404 and policy exception are PHP's).
async fn csrf_after_revision<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
    checked: Result<(), PageError>,
) -> Result<(), PageError> {
    if let Err(PageError::InvalidCsrf(_)) = &checked {
        let found = storage::load_revisions_by_id(state.database(), &[id])
            .await?
            .pop();
        load_revision(state, viewer, found).await?;
    }
    checked
}

/// `POST /differential/revision/edit/{id}/comment/`: the comment form.
pub(crate) async fn comment_form<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    viewer
        .require_application(&*state, application::DIFFERENTIAL)
        .await?;
    let id = crate::revision::parse_monogram(&format!("D{id}"))
        .ok_or(PageError::Fallback("unusual revision IDs"))?;
    let page_headers = headers.clone();
    let request = LoginRequest::new(method, uri, headers, &body);
    // The edit engine loads the revision first: PHP's 404 page for one
    // which doesn't exist (workflow requests get it as JSON, left to PHP).
    if !request.exists("__ajax__")
        && storage::load_revisions_by_id(state.database(), &[id])
            .await?
            .is_empty()
    {
        return Err(PageError::NotFound);
    }
    // `isPreviewRequest()`: a truthy `__preview__`, which the form posts
    // with Ajax.
    if request
        .str("__preview__")
        .is_some_and(|value| !value.is_empty() && value != "0")
    {
        let checked = check_preview_post(state.as_ref(), &viewer, &request);
        csrf_after_revision(state.as_ref(), &viewer, id, checked).await?;
        let form = CommentForm::from_request(&request).map_err(PageError::Fallback)?;
        return Box::pin(preview(
            state.as_ref(),
            &viewer,
            (&page_headers, &request),
            id,
            form,
        ))
        .await;
    }
    // A workflow post (`JX.Workflow` submitting the form) is answered in
    // JSON: the redirect once saved.
    let workflow = crate::workflow::is_workflow(&request);
    let checked = if workflow {
        crate::workflow::check_post(state.as_ref(), &viewer, &request, true).await
    } else {
        check_form_post_in(state.as_ref(), &viewer, &request, || {
            crate::error_pages::Controller::new(
                &crate::phui::page::DIFFERENTIAL_DIALOG,
                "/differential/",
            )
        })
    };
    csrf_after_revision(state.as_ref(), &viewer, id, checked).await?;
    let form = CommentForm::from_request(&request).map_err(PageError::Fallback)?;
    match comment(state.as_ref(), &viewer, id, form).await? {
        Posted::Saved if workflow => {
            let path = format!("/D{id}");
            crate::workflow::redirect(state.as_ref(), &viewer, &request, Some(&path)).await
        }
        Posted::Saved => Ok(back(state.as_ref(), request, id)),
        // PHP's dialogs; as JSON to workflow requests. Nothing is written.
        Posted::EmptyComment => {
            let page = (&page_headers, &request);
            empty_comment_dialog(state.as_ref(), &viewer, page, id).await
        }
        Posted::NoEffect(found) => {
            let page = (&page_headers, &request);
            no_effect_dialog(state.as_ref(), &viewer, page, (id, &found)).await
        }
        Posted::Invalid(messages) => {
            let page = (&page_headers, &request);
            validation_dialog(state.as_ref(), &viewer, page, (id, &messages)).await
        }
    }
}

/// `buildCommentResponse()` of a preview, which the comment form posts
/// with Ajax as the viewer types: the versioned draft of the comment and
/// actions saved (when the post's `draft.version` is current) with the
/// draft engine's edge, and the transactions the post would save drawn as
/// timeline events (`PhabricatorApplicationTransactionResponse`). The
/// transactions come from the editor run without writing
/// ([`edit::preview()`]); what it or the timeline leaves to PHP is a
/// fallback before anything is written. Previews without Ajax (a redirect)
/// are left to PHP too. The answer is the comment form's Ajax protocol,
/// whatever the style: in the modern style PHP's fallback gave the same
/// JSON.
#[expect(
    clippy::too_many_lines,
    reason = "the preview in the edit engine's order: the draft, the editor run, then the timeline and its inline comments"
)]
async fn preview<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (headers, request): (&HeaderMap, &LoginRequest),
    id: i64,
    mut form: CommentForm,
) -> Result<Response, PageError> {
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let block =
        crate::hovercard::metadata_block(request.str("__metablock__").map(str::to_owned).as_ref())?;
    let found = storage::load_revisions_by_id(state.database(), &[id])
        .await?
        .pop();
    let revision = load_revision(state, viewer, found).await?;
    if has_configured_forms(state).await? {
        return Err(PageError::Fallback("configured revision forms"));
    }
    let view_data = check_view_data(state, viewer, request).await?;
    let draft = DraftProperties::from_request(request)?;
    drop_unavailable_actions(state, viewer, id, &mut form).await?;
    drop_unavailable_approval(state, viewer, &revision, &mut form).await?;
    drop_unavailable_foist(viewer, &revision, &mut form);
    let (transactions, needs_edit) = transactions(&form).map_err(PageError::Fallback)?;
    if needs_edit {
        let can_edit = storage::can_edit(
            state.database(),
            state.config(),
            &viewer.user.viewer(),
            &revision,
            state.now(),
        )
        .await
        .map_err(|error| PageError::Internal(Box::new(error)))?;
        if !can_edit {
            // PHP raises a policy exception.
            return Err(PageError::Fallback("actions the viewer may not take"));
        }
    }
    // The preview's editor continues on no effect.
    let source = Source::Web {
        remarkup_control: form.metadata,
        continues: true,
    };
    let context = context(state);
    let mut params = Map::new();
    params.insert("objectIdentifier".to_owned(), json!(id));
    params.insert("transactions".to_owned(), Value::Array(transactions));
    let edit_request = self::request(state, &context, viewer, params);
    let files: edit::FileFinder = phab_app_files::search::embedded_files;
    let rows = Box::pin(edit::preview(&edit_request, Some(files), source))
        .await
        .map_err(|error| match error {
            // PHP's preview validates nothing.
            MethodError::Conduit { .. } => PageError::Fallback("previews Rust refuses"),
            other => editor_error(other),
        })?;
    if view_data == ViewData::NoLeft {
        save_draft(state, viewer, &revision, draft).await?;
        // `PhabricatorAjaxRequestExceptionHandler`'s answer.
        let answer = json!({
            "error": {"code": "RuntimeException", "info": "Undefined array key \"\""},
            "payload": null,
        });
        let body = format!("for (;;);{}", phab_conduit::json::encode(&answer));
        let mut response = crate::datasource::ajax_response(state, headers, body);
        response.headers_mut().insert(
            axum::http::HeaderName::from_static("x-phab-style"),
            axum::http::HeaderValue::from_static("phabricator"),
        );
        return Ok(response);
    }
    let preview = crate::revision_view::timeline::preview(state, viewer, &revision, &rows).await?;
    let mut resources = crate::phui::Resources::new(block);
    // The editor marks up, then the engine draws the inline comments, then
    // the response the events.
    preview.editor_markup(&mut resources);
    let preview_content = crate::inline_edit::preview_content(
        state,
        viewer,
        &mut resources,
        preview.inline_comments(),
    )
    .await?;
    let events = preview.render(&mut resources)?;
    let aural = crate::phui::phutil_tag(
        "h3",
        &crate::phui::Attrs::new().with("class", "aural-only"),
        Some("Comment Preview"),
    );
    let payload = json!({
        "header": aural,
        "xactions": events,
        "spacer": crate::phui::div("phui-timeline-event-view phui-timeline-spacer", ""),
        "previewContent": preview_content,
    });
    let map =
        crate::celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?;
    let answer = resources
        .ajax_answer(&map, state.config(), "default", payload)
        .ok_or(PageError::Fallback("resources Rust can't find"))?;
    save_draft(state, viewer, &revision, draft).await?;
    let body = format!(
        "for (;;);{}",
        phab_conduit::json::encode(&Value::Object(answer))
    );
    let mut response = crate::datasource::ajax_response(state, headers, body);
    // PHP's markup, which the parity scripts compare.
    response.headers_mut().insert(
        axum::http::HeaderName::from_static("x-phab-style"),
        axum::http::HeaderValue::from_static("phabricator"),
    );
    Ok(response)
}

/// What the view data of a preview gives the timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ViewData {
    /// Diffs the viewer sees, of this revision or another.
    Diffs,
    /// No left diff (view data which isn't a JSON object, or without
    /// `left`): `DifferentialRevisionTimelineEngine` reads `$diffs[null]`,
    /// whose warning PHP raises as a `RuntimeException`, after the draft
    /// is saved.
    NoLeft,
}

/// `DifferentialRevisionTimelineEngine`'s view data: the diffs of the left
/// and right sides, which PHP loads (and fails without), of any revision
/// the viewer sees. Other diffs are left to PHP.
async fn check_view_data<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<ViewData, PageError> {
    // `phutil_json_decode()`, an empty array when it fails or gives no
    // array.
    let data: Value = request
        .str("viewData")
        .and_then(|text| serde_json::from_str(text).ok())
        .filter(|data: &Value| data.is_object() || data.is_array())
        .unwrap_or_else(|| json!({}));
    if data.get("left").is_none_or(Value::is_null) {
        return Ok(ViewData::NoLeft);
    }
    let side = |key: &str| -> Option<i64> {
        match data.get(key)? {
            Value::String(text) if text.bytes().all(|byte| byte.is_ascii_digit()) => {
                text.parse().ok()
            }
            Value::Number(number) => number.as_i64(),
            _ => None,
        }
    };
    let (Some(left), Some(right)) = (side("left"), side("right")) else {
        return Err(PageError::Fallback("previews with unusual view data"));
    };
    let database = state.database();
    let sql = format!(
        "SELECT DISTINCT revisionID FROM {} WHERE id IN (?, ?)",
        database.table("differential", "differential_diff")
    );
    let rows = phab_db::sqlx::query(&sql)
        .bind(left)
        .bind(right)
        .fetch_all(database.pool())
        .await
        .map_err(crate::inline_edit::database_error)?;
    let mut ids = Vec::new();
    for row in &rows {
        let id = phab_db::rows::opt_int(row, "revisionID")?;
        ids.push(id.ok_or(PageError::Fallback("previews with unusual view data"))?);
    }
    // Both diffs exist (`DifferentialDiffQuery` finds them), and the
    // viewer sees their revisions.
    let sql = format!(
        "SELECT COUNT(DISTINCT id) AS count FROM {} WHERE id IN (?, ?)",
        database.table("differential", "differential_diff")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(left)
        .bind(right)
        .fetch_one(database.pool())
        .await
        .map_err(crate::inline_edit::database_error)?;
    let count = phab_db::rows::int(&row, "count")?;
    if count != if left == right { 1 } else { 2 } {
        return Err(PageError::Fallback("previews with unusual view data"));
    }
    let revisions = storage::load_revisions_by_id(database, &ids).await?;
    let visible = storage::visible_revisions(
        database,
        state.config(),
        &viewer.user.viewer(),
        revisions,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    if visible.len() != ids.len() {
        return Err(PageError::Fallback("previews with unusual view data"));
    }
    Ok(ViewData::Diffs)
}

/// The properties a preview saves in the versioned draft, as PHP reads
/// them: `comment` as posted, `comment_metadata` and `editengine.actions`
/// decoded when they aren't empty (`phutil_json_decode()`), as posted
/// otherwise; and the post's `draft.version` (`getInt()`).
struct DraftProperties {
    comment: Value,
    metadata: Value,
    actions: Value,
    version: Option<i64>,
}

impl DraftProperties {
    fn from_request(request: &LoginRequest) -> Result<Self, PageError> {
        let unusual = || PageError::Fallback("previews with unusual drafts");
        let raw = |key: &str| request.str(key).map_or(Value::Null, |text| json!(text));
        let decode = |text: &str| -> Result<Value, PageError> {
            match serde_json::from_str::<Value>(text) {
                Ok(value @ (Value::Array(_) | Value::Object(_))) => {
                    Ok(phab_core::php::round_trip(&value))
                }
                _ => Err(unusual()),
            }
        };
        let metadata = match request.str("comment_metadata") {
            Some(text) if !text.is_empty() => decode(text)?,
            _ => raw("comment_metadata"),
        };
        let actions = match request.str("editengine.actions") {
            Some(text) if !text.is_empty() && text != "0" => decode(text)?,
            _ => raw("editengine.actions"),
        };
        let version = match request.str("draft.version") {
            None => None,
            Some("") => Some(0),
            Some(text) if text.len() < 10 && text.bytes().all(|byte| byte.is_ascii_digit()) => {
                Some(text.parse().map_err(|_| unusual())?)
            }
            Some(_) => return Err(unusual()),
        };
        Ok(Self {
            comment: raw("comment"),
            metadata,
            actions,
            version,
        })
    }
}

/// `loadDraftVersion()`, then `loadOrCreateDraft()` and its save when the
/// post's version is current (as PHP compares an integer and a null), and
/// the draft engine's `synchronize()`.
async fn save_draft<S: WebState>(
    state: &S,
    viewer: &WebUser,
    revision: &Revision,
    draft: DraftProperties,
) -> Result<(), PageError> {
    let database = state.database();
    let actor = viewer.user.phid.as_str();
    let sql = format!(
        "SELECT id FROM {} WHERE objectPHID = ? AND authorPHID = ? ORDER BY id DESC LIMIT 1",
        database.table("differential", "differential_transaction")
    );
    let current = phab_db::sqlx::query(&sql)
        .bind(revision.phid.as_str())
        .bind(actor)
        .fetch_optional(database.pool())
        .await
        .map_err(crate::inline_edit::database_error)?
        .map(|row| phab_db::rows::int(&row, "id"))
        .transpose()?;
    let is_current = match (draft.version, current) {
        (Some(posted), Some(current)) => posted >= current,
        // `null >= $id` compares booleans: false is below any ID.
        (None, Some(_)) => false,
        (_, None) => true,
    };
    if !is_current {
        return Ok(());
    }
    let table = database.table("draft", "draft_versioneddraft");
    let existing = crate::inline_edit::newest_draft(state, revision.phid.as_str(), actor).await?;
    let (id, mut properties) = if let Some(found) = existing {
        found
    } else {
        let sql = format!(
            "INSERT INTO {table} (objectPHID, authorPHID, version, properties, dateCreated, \
             dateModified) VALUES (?, ?, ?, '[]', ?, ?)"
        );
        let inserted = phab_db::sqlx::query(&sql)
            .bind(revision.phid.as_str())
            .bind(actor)
            .bind(current.unwrap_or_default())
            .bind(state.now())
            .bind(state.now())
            .execute(database.pool())
            .await
            .map_err(crate::inline_edit::database_error)?;
        let id = i64::try_from(inserted.last_insert_id())
            .map_err(|error| PageError::Internal(Box::new(error)))?;
        (id, Map::new())
    };
    properties.insert("comment".to_owned(), draft.comment);
    properties.insert("metadata".to_owned(), draft.metadata);
    properties.insert("actions".to_owned(), draft.actions);
    let sql = format!("UPDATE {table} SET properties = ?, dateModified = ? WHERE id = ?");
    phab_db::sqlx::query(&sql)
        .bind(edit::encode_attributes(properties))
        .bind(state.now())
        .bind(id)
        .execute(database.pool())
        .await
        .map_err(crate::inline_edit::database_error)?;
    crate::inline_edit::synchronize(state, revision, &viewer.user.phid).await
}

/// `POST /subscriptions/{add|delete}/{phid}/`: the viewer subscribes to a
/// revision or unsubscribes; the authors and reviewers of the revision,
/// who are subscribed automatically, get PHP's dialog which says so. Files
/// and Herald rules go through their own editors
/// ([`crate::object_subscriptions`]); other objects are left to PHP.
pub(crate) async fn subscription<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((action, phid)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let is_add = match action.as_str() {
        "add" => true,
        "delete" => false,
        _ => return Err(PageError::Fallback("unusual subscription actions")),
    };
    viewer.require_application(&*state, SUBSCRIPTIONS).await?;
    let page_headers = headers.clone();
    let request = LoginRequest::new(method, uri, headers, &body);
    // The links of PHP's pages are workflow links: their posts are Ajax
    // form posts, answered in JSON.
    let workflow = crate::workflow::is_workflow(&request);
    if workflow {
        crate::workflow::check_post(state.as_ref(), &viewer, &request, true).await?;
    } else {
        check_form_post(state.as_ref(), &viewer, &request)?;
    }
    let phid = Phid::new(phid.as_str());
    if crate::object_subscriptions::is_handled(&phid) {
        return other_subscription(
            state.as_ref(),
            &viewer,
            (request, &page_headers),
            &phid,
            is_add,
        )
        .await;
    }
    if phid.phid_type() != PhidType::REVISION {
        return Err(PageError::Fallback("subscriptions to other objects"));
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let found = storage::load_revisions(state.database(), std::slice::from_ref(&phid))
        .await?
        .pop();
    let revision = load_revision(state.as_ref(), &viewer, found).await?;
    let actor = viewer.user.phid.as_str();
    // isAutomaticallySubscribed().
    let is_automatic = revision
        .author_phid
        .as_ref()
        .is_some_and(|author| author.as_str() == actor)
        || revision
            .reviewers
            .iter()
            .any(|reviewer| reviewer.phid.as_str() == actor && reviewer.status != "resigned");
    if is_automatic {
        let uri = format!("/D{}", revision.id);
        return automatic_subscription(state.as_ref(), &viewer, (&request, &page_headers), uri)
            .await;
    }
    let kind = if is_add {
        "subscribers.add"
    } else {
        "subscribers.remove"
    };
    let transactions = vec![json!({"type": kind, "value": [actor]})];
    // The controller's editor continues on no effect, as the edit form's
    // does: subscribing again saves and publishes the revision all the
    // same.
    let edit = (revision.id, transactions);
    apply(state.as_ref(), &viewer, edit, Source::EditForm, false).await?;
    // AphrontReloadResponse, to the handle's URI (none in Ajax).
    if workflow {
        return crate::workflow::redirect(state.as_ref(), &viewer, &request, None).await;
    }
    Ok(back(state.as_ref(), request, revision.id))
}

/// `buildErrorResponse()`'s "Automatically Subscribed" dialog, as a
/// workflow's answer or a page; in the modern style, the same text in a
/// modern dialog. Nothing is written.
async fn automatic_subscription<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (request, page_headers): (&LoginRequest, &HeaderMap),
    uri: String,
) -> Result<Response, PageError> {
    let message = (
        "Automatically Subscribed",
        "You are automatically subscribed to this object.",
    );
    if crate::workflow::is_workflow(request) {
        let dialog = crate::subscriptions::error_dialog(message, uri);
        return crate::workflow::dialog(state, viewer, request, &dialog).await;
    }
    if crate::style::Style::from_headers(page_headers) != crate::style::Style::Phabricator {
        let (title, text) = message;
        let dialog = crate::modern_dialog::ModernDialog::new(
            state,
            viewer,
            &request.uri,
            title.to_owned(),
            uri,
        )
        .paragraph(text);
        return Ok(crate::style::unwritten(dialog.response()));
    }
    crate::subscriptions::error_dialog_page(state, viewer, page_headers, message, uri).await
}

/// [`subscription()`] of a file or a Herald rule
/// ([`crate::object_subscriptions`]), its CSRF token checked: objects which
/// don't exist get PHP's "Bad Object" dialog, left to PHP.
async fn other_subscription<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (request, page_headers): (LoginRequest, &HeaderMap),
    phid: &Phid,
    is_add: bool,
) -> Result<Response, PageError> {
    use crate::object_subscriptions::{self as objects, Edit};

    let followed = objects::load(state, viewer, phid)
        .await?
        .ok_or(PageError::Fallback(
            "subscriptions to objects which don't exist",
        ))?;
    if followed.automatic {
        return automatic_subscription(state, viewer, (&request, page_headers), followed.uri).await;
    }
    objects::apply(state, viewer, &followed, Edit::Subscribe(is_add)).await?;
    // AphrontReloadResponse, to the handle's URI (none in Ajax).
    if crate::workflow::is_workflow(&request) {
        return crate::workflow::redirect(state, viewer, &request, None).await;
    }
    Ok(request.redirect(state.config(), &followed.uri))
}

/// PHP's routes of the comment form and of the subscribe action.
pub(crate) fn routes<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route(
            "/differential/revision/edit/{id}/comment/",
            routing::post(comment_form::<S>),
        )
        .route(
            "/subscriptions/{action}/{phid}/",
            routing::post(subscription::<S>),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_locks_and_orders_change_comment_forms() {
        assert!(!changes_fields(&json!({"preamble": ""})));
        assert!(!changes_fields(
            &json!({"defaults": {"title": "x"}, "locks": []})
        ));
        assert!(!changes_fields(&json!([])));
        assert!(changes_fields(&json!({"locks": {"title": "locked"}})));
        assert!(changes_fields(&json!({"order": ["title"]})));
        assert!(changes_fields(&json!({"unknown": 1})));
    }

    #[test]
    fn sorts_forms_like_php() {
        assert!(sort_key(2, "Z", 9) < sort_key(0, "A", 1));
        assert!(sort_key(0, "A", 9) < sort_key(0, "B", 1));
        assert!(sort_key(0, "A", 1) < sort_key(0, "A", 2));
    }

    fn action(kind: &str, value: Value, initial: Value) -> FormAction {
        FormAction {
            kind: kind.to_owned(),
            value,
            initial,
        }
    }

    fn form(actions: Vec<FormAction>, comment: &str) -> CommentForm {
        CommentForm {
            actions,
            comment: Some(comment.to_owned()),
            metadata: json!([]),
            continues: false,
        }
    }

    #[test]
    fn actions_keep_the_last_of_each_type_in_the_first_place() {
        let actions = parse_actions(
            r#"[{"type": "accept", "value": true, "initialValue": null},
                {"type": "", "value": 1},
                {"value": 2},
                {"type": "reviewers", "value": ["PHID-USER-a"], "initialValue": []},
                {"type": "accept", "value": false, "initialValue": null}]"#,
        )
        .expect("actions");
        assert_eq!(
            actions,
            vec![
                action("accept", json!(false), Value::Null),
                action("reviewers", json!(["PHID-USER-a"]), json!([])),
            ]
        );
        assert!(parse_actions("{}").is_err());
        assert!(parse_actions("[1]").is_err());
        assert!(parse_actions(r#"[{"type": "accept", "value": true}]"#).is_err());
    }

    #[test]
    fn ai_change_checkboxes_become_diff_ids() {
        assert_eq!(ai_change_value(&json!(["12"])), json!(12));
        assert_eq!(ai_change_value(&json!([])), Value::Null);
        assert_eq!(ai_change_value(&json!("12")), json!(12));
        assert_eq!(ai_change_value(&json!(["x"])), json!("x"));
        assert_eq!(ai_change_value(&json!(true)), json!(true));
    }

    #[test]
    fn metadata_is_decoded_like_php() {
        assert_eq!(parse_metadata("{}"), Ok(json!([])));
        assert_eq!(
            parse_metadata(r#"{"attachedFilePHIDs": []}"#),
            Ok(json!({"attachedFilePHIDs": []}))
        );
        assert_eq!(
            parse_metadata(r#"{"attachedFilePHIDs": ["PHID-FILE-1"]}"#),
            Ok(json!({"attachedFilePHIDs": ["PHID-FILE-1"]}))
        );
        assert!(parse_metadata(r#"{"attachedFilePHIDs": [1]}"#).is_err());
        assert!(parse_metadata("nope").is_err());
    }

    #[test]
    fn lists_become_additions_removals_or_sets() {
        let reviewers = |value, initial| {
            transactions(&form(vec![action("reviewers", value, initial)], ""))
                .map(|(transactions, _)| transactions)
        };
        assert_eq!(
            reviewers(json!(["a", "blocking(b)", "c", "c"]), json!(["a"])),
            Ok(vec![
                json!({"type": "reviewers.add", "value": ["blocking(b)", "c"]})
            ])
        );
        assert_eq!(
            reviewers(json!(["a"]), json!(["a", "b"])),
            Ok(vec![json!({"type": "reviewers.remove", "value": ["b"]})])
        );
        assert_eq!(
            reviewers(json!(["b", "b"]), Value::Null),
            Ok(vec![json!({"type": "reviewers.set", "value": ["b"]})])
        );
        assert_eq!(
            reviewers(json!(["blocking(a)"]), json!(["a"])),
            Ok(vec![json!({
                "type": "reviewers.edit",
                "value": {"+": ["blocking(a)"], "-": ["a"]},
            })])
        );
        // Unchanged: PHP's empty edge value, without effect.
        assert_eq!(
            reviewers(json!(["a"]), json!(["a"])),
            Ok(vec![
                json!({"type": "reviewers.edit", "value": {"+": [], "-": []}})
            ])
        );
        let subscribers = transactions(&form(
            vec![action("subscriberPHIDs", json!(["a"]), json!(["a"]))],
            "",
        ));
        assert_eq!(
            subscribers.map(|(transactions, _)| transactions),
            Ok(vec![json!({"type": "subscribers.add", "value": []})])
        );
        assert!(reviewers(json!("a"), json!([])).is_err());
    }

    #[test]
    fn the_comment_comes_last_or_alone() {
        let subscribe = action("subscriberPHIDs", json!(["PHID-USER-a"]), json!([]));
        assert_eq!(
            transactions(&form(
                vec![action("accept", json!(true), Value::Null), subscribe],
                "LGTM"
            )),
            Ok((
                vec![
                    json!({"type": "accept", "value": true}),
                    json!({"type": "subscribers.add", "value": ["PHID-USER-a"]}),
                    json!({"type": "comment", "value": "LGTM"}),
                ],
                true
            ))
        );
        assert_eq!(
            transactions(&form(vec![action("reject", json!(true), Value::Null)], "")),
            Ok((vec![json!({"type": "reject", "value": true})], false))
        );
        assert_eq!(
            transactions(&form(vec![], "")),
            Ok((vec![json!({"type": "comment", "value": ""})], false))
        );
        let commandeer = action("commandeer", json!(true), Value::Null);
        assert_eq!(
            transactions(&form(vec![commandeer], "")),
            Ok((vec![json!({"type": "commandeer", "value": true})], true))
        );
        let options = action("commandeer", json!(false), Value::Null);
        assert!(transactions(&form(vec![options], "")).is_err());
        let accept_for = action("accept", json!(["PHID-PROJ-a"]), Value::Null);
        assert!(transactions(&form(vec![accept_for], "")).is_err());
    }

    #[test]
    fn forms_go_to_php_as_php_posts_them() {
        let form = form(vec![action("accept", json!(true), Value::Null)], "Ok");
        assert_eq!(
            form.php_fields("B@token"),
            vec![
                ("__form__", "1".to_owned()),
                ("__csrf__", "B@token".to_owned()),
                (
                    "editengine.actions",
                    r#"[{"type":"accept","value":true,"initialValue":null}]"#.to_owned()
                ),
                ("comment", "Ok".to_owned()),
                ("comment_metadata", "{}".to_owned()),
            ]
        );
    }
}
