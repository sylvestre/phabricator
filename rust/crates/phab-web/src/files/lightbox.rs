//! `/file/thread/<phid>/` (`PhabricatorFileLightboxController`): the
//! comment panel of PHP's lightbox, an Ajax answer (`AphrontAjaxResponse`)
//! byte for byte with PHP's: the file's name, the timeline of its comments
//! (`buildTransactionTimeline()` of the comment transactions) and the
//! comment form (`PhabricatorRemarkupControl` with the viewer's
//! `PhabricatorDraft`, posted back here with the workflow).
//!
//! Ported: files without comments, and comments mentioning users the
//! viewer can't subscribe: the mention's subscription requires the
//! "interact" capability (`getLegacyRequiredCapabilities()`) of viewers
//! who can't edit the file, which files don't support, so PHP's editor
//! raises an exception before it writes anything (its dialog follows the
//! hovercards of the comment's three renderings). Left to PHP (`421`,
//! before anything is written): other posts with a comment (PHP saves it
//! with `PhabricatorFileEditor` and draws the new timeline), files with
//! comments (whose events Rust doesn't draw for files), files which don't
//! load (deleted, temporary or partial ones), logged out viewers (PHP's
//! "Log In to Comment" button) and viewers whose resources PHP serves
//! otherwise.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;
use phab_app_files as files;
use phab_core::Phid;
use phab_db::DbError;
use serde_json::{Value, json};

use super::{APPLICATION, load_visible};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::form::{self, Control};
use crate::phui::{A, Attrs, Resources, div, timeline};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `GET` or `POST /file/thread/<phid>/`.
pub(crate) async fn thread<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(phid): Path<String>,
    (method, uri): (Method, Uri),
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let query = uri.query().map(str::to_owned);
    let parameters = crate::datasource::parameters(query.as_deref(), &body);
    if parameters.contains_key("__quicksand__") {
        return Err(PageError::Fallback("Quicksand requests"));
    }
    // `phutil_nonempty_string($comment)`: a comment PHP's editor saves.
    let comment = parameters
        .get("comment")
        .filter(|comment| !comment.is_empty())
        .cloned();
    viewer.require_application(state, APPLICATION).await?;
    let block = crate::hovercard::metadata_block(parameters.get("__metablock__"))?;
    // The language and the postprocessor of the answer's resources.
    crate::hovercard::viewer_time_zone(state, &viewer).await?;
    let phid = Phid::new(&phid);
    let database = state.database();
    let details = files::details(database, std::slice::from_ref(&phid))
        .await?
        .remove(&phid)
        .ok_or(PageError::Fallback("files which don't load"))?;
    if details.is_deleted || details.ttl.is_some() {
        return Err(PageError::Fallback("files which don't load"));
    }
    let file = load_visible(state, &viewer, &phid).await?;
    if file.is_partial {
        return Err(PageError::Fallback("files which don't load"));
    }
    if let Some(comment) = comment {
        let request = LoginRequest::new(method, uri, headers, &body);
        return Err(comment_exception(state, &viewer, &request, (&file, &comment)).await?);
    }
    if has_comments(state, &phid).await? {
        return Err(PageError::Fallback("files with comments"));
    }
    let draft = load_draft(state, &viewer.user.phid, &phid).await?;
    let chunk_threshold = files::storage::Engines::from_config(state.config())
        .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?
        .chunk_threshold();

    let mut resources = Resources::new(block);
    // `renderCommentForm()` renders the form (in its panel) as it builds
    // it, before the timeline renders with the content.
    resources.require("phui-form-view-css");
    let controls = [
        Control::Remarkup {
            label: String::new(),
            name: "comment".to_owned(),
            value: draft,
            required: false,
            chunk_threshold,
        },
        Control::Submit {
            value: "Comment".to_owned(),
        },
    ];
    let layout = form::layout_view(&mut resources, &viewer.user.user_name, &controls);
    let action = format!("/file/thread/{}/", phid.as_str());
    let form = crate::phui::page::form(
        &mut resources,
        &viewer.csrf_token,
        Attrs::new()
            .with("class", "lightbox-comment-form")
            .with("action", action)
            .with("method", "POST")
            .with("enctype", A::Null)
            .with("sigil", "lightbox-comment-form workflow")
            .with("meta", A::Null)
            .with("id", A::Null),
        &layout,
    );
    let form = div("phui-comment-panel", &form);
    let info = div("phui-comment-panel-header", &escape(&file.name));
    resources.require("phui-comment-panel-css");
    // `buildTransactionTimeline()` without comments: its view data is the
    // empty array.
    let timeline = timeline::render_lazy(&mut resources, &json!([]), false, |_| Vec::new());
    let content = div("phui-comment-panel", &format!("{info}{timeline}{form}"));

    let map =
        crate::celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?;
    let answer = resources
        .ajax_answer(&map, state.config(), "default", Value::String(content))
        .ok_or(PageError::Fallback("resources Rust can't find"))?;
    let body = format!(
        "for (;;);{}",
        phab_conduit::json::encode(&Value::Object(answer))
    );
    Ok(crate::datasource::ajax_response(state, &headers, body))
}

/// PHP's exception for a comment which mentions users the viewer can't
/// subscribe (see the module's documentation), or the fallback of the
/// comments PHP saves.
async fn comment_exception<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    (file, comment): (&files::File, &str),
) -> Result<PageError, PageError> {
    let saved = PageError::Fallback("lightbox comments");
    // The controller doesn't check the token: Rust only answers valid ones.
    if crate::workflow::validate_csrf(state, viewer, request).is_err() {
        return Ok(saved);
    }
    // `hasAutomaticCapability()`: the author can edit the file.
    if file.author_phid.as_ref() == Some(&viewer.user.phid) {
        return Ok(saved);
    }
    let engine = phab_remarkup::phabricator::engine(phab_app_differential::markup::engine_config(
        state.config(),
    ));
    let usernames: Vec<String> = engine
        .prepare(comment.as_bytes(), phab_remarkup::Mode::Html)
        .mentioned_usernames()
        .into_iter()
        .filter_map(|name| String::from_utf8(name).ok())
        .collect();
    if usernames.is_empty() {
        return Ok(saved);
    }
    let database = state.database();
    let sql = format!(
        "SELECT phid, isSystemAgent, isDisabled, isApproved, isMailingList FROM {} \
         WHERE userName IN ({})",
        database.table("user", "user"),
        phab_db::placeholders(usernames.len())
    );
    let users = phab_db::bind_all(
        phab_db::sqlx::query(&sql),
        usernames.iter().map(String::as_str),
    )
    .fetch_all(database.pool())
    .await
    .map_err(DbError::from)?;
    let sql = format!(
        "SELECT dst FROM {} WHERE src = ? AND type = 21",
        database.table("file", "edge")
    );
    let subscribers: Vec<String> = phab_db::sqlx::query_scalar(&sql)
        .bind(file.phid.as_str())
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    let mut mentioned = Vec::new();
    let mut subscribed = false;
    for row in &users {
        let phid = phab_db::rows::text(row, "phid")?;
        mentioned.push(phid.clone());
        if phab_db::rows::flag(row, "isSystemAgent")?
            || phid == viewer.user.phid.as_str()
            || subscribers.contains(&phid)
        {
            continue;
        }
        // Whether the user can view the file: only an active account and
        // a policy every user meets are claimed.
        let active = !phab_db::rows::flag(row, "isDisabled")?
            && phab_db::rows::flag(row, "isApproved")?
            && !phab_db::rows::flag(row, "isMailingList")?;
        if !active || !matches!(file.view_policy.as_str(), "users" | "public") {
            return Ok(PageError::Fallback(
                "mentions of users who may not see the file",
            ));
        }
        subscribed = true;
    }
    if !subscribed {
        return Ok(saved);
    }
    // The comment's renderings before the exception, whose metadata must
    // be the mentions' hovercards alone.
    let mut scratch = crate::phui::Resources::new(0);
    crate::remarkup::render_phui_uncached(state, &viewer.user.viewer(), &mut scratch, comment)
        .await?;
    let hovercards = scratch.metadata().to_vec();
    let only_mentions = hovercards.iter().all(|entry| {
        entry["hovercardSpec"]["objectPHID"]
            .as_str()
            .is_some_and(|phid| mentioned.iter().any(|known| known == phid))
            && entry.as_object().is_some_and(|entry| entry.len() == 1)
            && entry["hovercardSpec"]
                .as_object()
                .is_some_and(|spec| spec.len() == 1)
    });
    if !only_mentions {
        return Ok(PageError::Fallback("comments with other objects"));
    }
    Ok(PageError::Unhandled(Box::new(
        crate::error_pages::Unhandled {
            class: "Exception",
            message: "Testing for capability \"interact\" on an object (\"PhabricatorFile\") \
                  which does not support that capability."
                .to_owned(),
            controller: crate::error_pages::Controller::new(&super::FILES_DIALOG, "/file/"),
            node_ids: 0,
            metadata: [hovercards.clone(), hovercards.clone(), hovercards].concat(),
        },
    )))
}

/// Whether the file has comments (`PhabricatorFileTransactionQuery` of
/// `core:comment` transactions).
async fn has_comments<S: WebState>(state: &S, phid: &Phid) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} WHERE objectPHID = ? AND transactionType = 'core:comment' LIMIT 1",
        database.table("file", "file_transaction"),
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(phid.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?
        .is_some())
}

/// `PhabricatorDraft::newFromUserAndKey()`: the text of the viewer's
/// draft under the file's PHID, or an empty one.
async fn load_draft<S: WebState>(
    state: &S,
    viewer: &Phid,
    phid: &Phid,
) -> Result<String, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT draft FROM {} WHERE authorPHID = ? AND draftKey = ?",
        database.table("draft", "draft"),
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(viewer.as_str())
        .bind(phid.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?;
    Ok(match found {
        Some(row) => phab_db::rows::text(&row, "draft")?,
        None => String::new(),
    })
}
