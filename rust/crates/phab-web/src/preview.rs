//! Comment previews (`PhabricatorApplicationTransactionRemarkupPreviewController`):
//! the text of a form, rendered as Remarkup for the viewer, as its comment
//! will be.

use std::sync::Arc;

use axum::Form;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use phab_remarkup::Mode;

use crate::error::PageError;
use crate::response;
use crate::state::WebState;
use crate::viewer::WebUser;

/// Longer texts are not previewed: rendering them would cost more than a
/// preview is worth.
const MAX_BYTES: usize = 256 * 1024;

/// The form `phab.js` posts.
#[derive(Debug, serde::Deserialize)]
pub(crate) struct PreviewForm {
    #[serde(rename = "__csrf__")]
    csrf: String,
    #[serde(default)]
    text: String,
}

/// `POST /rust-ui/preview`: the HTML of `text`, without a page around it.
pub(crate) async fn render<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Form(form): Form<PreviewForm>,
) -> Result<Response, PageError> {
    if !viewer.is_valid_csrf_token(&form.csrf, state.now())? {
        return Err(PageError::BadRequest(
            "This form is out of date; reload the page.",
        ));
    }
    if form.text.len() > MAX_BYTES {
        return Err(PageError::BadRequest("This text is too long to preview."));
    }
    let markup = crate::remarkup::render(
        state.as_ref(),
        &viewer.user.viewer(),
        &form.text,
        Mode::Html,
    )
    .await?;
    let html = String::from_utf8_lossy(markup.as_bytes()).into_owned();
    Ok(response::html_response(StatusCode::OK, html))
}

/// PHP's text previews: `PhabricatorApplicationTransactionRemarkupPreviewController`
/// (`/transactions/remarkuppreview/`, which the remarkup control of PHP's
/// forms posts as the viewer types) and `PhabricatorMarkupPreviewController`
/// (`/differential/preview/`), Ajax answers (`AphrontAjaxResponse`) byte
/// for byte with PHP's. The first renders a `PHUIRemarkupView` (with PHP's
/// markup cache, which Rust reads and doesn't fill: a text PHP hasn't
/// cached renders as PHP renders it before caching it), the second a
/// one-off without the cache. What the remarkup leaves to PHP (objects other than
/// revisions, files, mentions PHP marks, block views PHP cached
/// differently) is a fallback, as for every page; and so are viewers whose
/// resources PHP serves otherwise (another language or postprocessor).
pub(crate) mod php {
    use std::sync::Arc;

    use axum::body::Bytes;
    use axum::extract::{RawQuery, State};
    use axum::http::HeaderMap;
    use axum::response::Response;
    use serde_json::{Value, json};

    use crate::error::PageError;
    use crate::state::WebState;
    use crate::viewer::WebUser;

    /// PHP's application of the transaction controllers.
    const TRANSACTIONS: &str = "PhabricatorTransactionsApplication";

    /// The preview a request asks for.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Kind {
        /// `/transactions/remarkuppreview/`: `{"content": <html>}`.
        Transaction,
        /// `/differential/preview/`: the HTML alone.
        Markup,
    }

    /// `GET` or `POST /transactions/remarkuppreview/`.
    pub(crate) async fn transaction<S: WebState>(
        State(state): State<Arc<S>>,
        viewer: WebUser,
        RawQuery(query): RawQuery,
        headers: HeaderMap,
        body: Bytes,
    ) -> Result<Response, PageError> {
        answer(
            state.as_ref(),
            &viewer,
            (query.as_deref(), &headers, &body),
            Kind::Transaction,
        )
        .await
    }

    /// `GET` or `POST /differential/preview/`. PHP shows it only to users
    /// (`PhabricatorMarkupPreviewController` isn't public): a logged-out
    /// visitor gets the "Login Required" dialog of an Ajax request, the
    /// login page of a page load.
    pub(crate) async fn markup<S: WebState>(
        State(state): State<Arc<S>>,
        crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
        RawQuery(query): RawQuery,
        headers: HeaderMap,
        body: Bytes,
    ) -> Result<Response, PageError> {
        answer(
            state.as_ref(),
            &viewer,
            (query.as_deref(), &headers, &body),
            Kind::Markup,
        )
        .await
    }

    async fn answer<S: WebState>(
        state: &S,
        viewer: &WebUser,
        (query, headers, body): (Option<&str>, &HeaderMap, &Bytes),
        kind: Kind,
    ) -> Result<Response, PageError> {
        let application = match kind {
            Kind::Transaction => TRANSACTIONS,
            Kind::Markup => phab_policy::application::DIFFERENTIAL,
        };
        viewer.require_application(state, application).await?;
        let parameters = crate::datasource::parameters(query, body);
        // `getStr('text')` of a request without it is null, which PHP
        // renders with deprecation warnings.
        let text = parameters
            .get("text")
            .ok_or(PageError::Fallback("previews without text"))?;
        if parameters.contains_key("__quicksand__") {
            return Err(PageError::Fallback("Quicksand requests"));
        }
        let block = crate::hovercard::metadata_block(parameters.get("__metablock__"))?;
        // The language and the postprocessor of the answer's resources.
        crate::hovercard::viewer_time_zone(state, viewer).await?;
        let mut resources = crate::phui::Resources::new(block);
        let user = viewer.user.viewer();
        let payload = match kind {
            Kind::Transaction => {
                // PHP renders what it hasn't cached and caches it: the
                // block views then take the answer's metadata, which a
                // cached rendering keeps from the render which filled it.
                let fragment = crate::remarkup::oneoff_cache_fragment(text, None);
                let html = if crate::remarkup::cached_markup(state, &fragment)
                    .await?
                    .is_some()
                {
                    crate::remarkup::render_phui_view(state, &user, &mut resources, text).await?
                } else {
                    crate::remarkup::render_phui_uncached(state, &user, &mut resources, text)
                        .await?
                };
                json!({ "content": html })
            }
            Kind::Markup => Value::String(
                crate::remarkup::render_phui_uncached(state, &user, &mut resources, text).await?,
            ),
        };
        let map =
            crate::celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?;
        let answer = resources
            .ajax_answer(&map, state.config(), "default", payload)
            .ok_or(PageError::Fallback("resources Rust can't find"))?;
        let body = format!(
            "for (;;);{}",
            phab_conduit::json::encode(&Value::Object(answer))
        );
        Ok(crate::datasource::ajax_response(state, headers, body))
    }
}
