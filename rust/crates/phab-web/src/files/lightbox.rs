//! `/file/thread/<phid>/` (`PhabricatorFileLightboxController`): the
//! comment panel of PHP's lightbox, an Ajax answer (`AphrontAjaxResponse`)
//! byte for byte with PHP's: the file's name, the timeline of its comments
//! (`buildTransactionTimeline()` of the comment transactions) and the
//! comment form (`PhabricatorRemarkupControl` with the viewer's
//! `PhabricatorDraft`, posted back here with the workflow).
//!
//! Ported: files without comments. Left to PHP (`421`, before anything is
//! written): posts with a comment (PHP saves it with
//! `PhabricatorFileEditor` and draws the new timeline), files with
//! comments (whose events Rust doesn't draw for files), files which don't
//! load (deleted, temporary or partial ones), logged out viewers (PHP's
//! "Log In to Comment" button) and viewers whose resources PHP serves
//! otherwise.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_files as files;
use phab_core::Phid;
use phab_db::DbError;
use serde_json::{Value, json};

use super::{APPLICATION, load_visible};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::form::{self, Control};
use crate::phui::{A, Attrs, Resources, div, timeline};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `GET` or `POST /file/thread/<phid>/`.
pub(crate) async fn thread<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(phid): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let parameters = crate::datasource::parameters(query.as_deref(), &body);
    if parameters.contains_key("__quicksand__") {
        return Err(PageError::Fallback("Quicksand requests"));
    }
    // `phutil_nonempty_string($comment)`: a comment PHP's editor saves.
    if parameters
        .get("comment")
        .is_some_and(|comment| !comment.is_empty())
    {
        return Err(PageError::Fallback("lightbox comments"));
    }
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
