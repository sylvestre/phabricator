//! Review Helper, Mozilla's AI review service (moz-extensions): asking it
//! to review a revision (`/reviewhelper/request/<id>/`,
//! `ReviewHelperRequestController`) and sending it a reader's feedback on
//! one of its inline comments (`/reviewhelper/feedback/`,
//! `ReviewHelperFeedbackController`), with the requests
//! `ReviewHelperService::makeServiceRequest()` sends to `reviewhelper.url`;
//! and Conduit's `reviewhelper.request`
//! (`ReviewHelperRequestConduitAPIMethod`, [`ReviewHelperRequest`]), the
//! same request without the dialog. None writes a row.
//!
//! The request's answer is a dialog: PHP's JSON to the workflow requests
//! (`JX.Workflow`) of PHP's revision pages, PHP's page of the dialog in the
//! Phabricator style, a Rust page in the modern style. The feedback is an
//! Ajax call, answered byte for byte. Everything Rust leaves to PHP is
//! decided before a request goes out, so the service is never asked twice
//! (the dialog's page is rendered once before, so that the chrome can't
//! send it to PHP afterwards): Quicksand and other workflow requests
//! [`crate::workflow`] leaves to PHP, a `phabricator.timezone` other than UTC (the request
//! carries the revision's creation date in PHP's zone), an unusual
//! `reviewhelper.url`, `.timeout` or `.repository-phids`, a revision
//! without diffs, comments the viewer can't load, feedback without a CSRF
//! token (PHP's 400), and failures of the request which aren't a refused
//! connection or a timeout.

use std::sync::Arc;
use std::time::Duration;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Router, routing};
use phab_app_differential::storage::{self, Revision};
use phab_core::{Config, Phid, php};
use phab_db::{Database, edges, rows};
use serde_json::{Value, json};

use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::Resources;
use crate::phui::page::Application;
use crate::phui::views::{Crumb, Dialog, LazyHtml};
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;
use crate::{datasource, web_edit, workflow};

/// `PhabricatorReviewHelperApplication`.
const APPLICATION: &str = "PhabricatorReviewHelperApplication";

/// Review Helper as the chrome of its dialogs' pages, whose titles name no
/// application.
const REVIEW_HELPER_DIALOG: Application = Application {
    class: APPLICATION,
    name: "",
    icon: "fa-magic",
    glyph: "",
    searchable: false,
    help: &[],
};

/// `PhabricatorPolicies::POLICY_PUBLIC` and `POLICY_USER`.
const OPEN_POLICIES: [&str; 2] = ["public", "users"];

/// `ReviewHelperService::PENDING_VISIBILITY_WINDOW`.
const PENDING_VISIBILITY_WINDOW: i64 = 300;

/// cURL's `CURLE_COULDNT_CONNECT`.
const CURLE_COULDNT_CONNECT: u16 = 7;

/// What asking Review Helper needs from the service: the pages'
/// [`WebState`], or a Conduit call's context.
pub(crate) trait ServiceEnv: Send + Sync {
    fn database(&self) -> &Database;
    fn config(&self) -> &Config;
    fn now(&self) -> i64;
    fn http_client(&self) -> &reqwest::Client;
    fn check_service_uris(&self) -> bool;
}

impl<S: WebState> ServiceEnv for S {
    fn database(&self) -> &Database {
        WebState::database(self)
    }

    fn config(&self) -> &Config {
        WebState::config(self)
    }

    fn now(&self) -> i64 {
        WebState::now(self)
    }

    fn http_client(&self) -> &reqwest::Client {
        WebState::http_client(self)
    }

    fn check_service_uris(&self) -> bool {
        WebState::check_service_uris(self)
    }
}

fn internal(error: impl std::error::Error + Send + Sync + 'static) -> PageError {
    PageError::Internal(Box::new(error))
}

/// The service's settings, read before anything is sent.
struct Service {
    /// `reviewhelper.url`, `None` when it is empty ("not configured").
    url: Option<String>,
    auth_key: String,
    timeout: u64,
    /// `getAnyBaseURI()`, without its trailing slash.
    origin: String,
}

impl Service {
    async fn from_config<S: ServiceEnv>(state: &S) -> Result<Self, PageError> {
        let config = state.config();
        let url = match config.value("reviewhelper.url") {
            Some(Value::String(url)) if php::is_truthy_str(url) => Some(url.clone()),
            Some(value) if php::is_truthy(value) => {
                return Err(PageError::Fallback("an unusual reviewhelper.url"));
            }
            _ => None,
        };
        let auth_key = config
            .value("reviewhelper.auth-key")
            .map(php::string_cast)
            .unwrap_or_default()
            .into_owned();
        // `PhabricatorInvalidConfigSetupCheck`: a value `validateOption()`
        // refuses is repaired to the default ("") for web requests. The
        // URL must be fetchable over https (`requireValidRemoteURIForFetch()`)
        // and come with an authentication key.
        let url = match url {
            Some(url) if !state.check_service_uris() => Some(url),
            Some(url) if auth_key.is_empty() || !url.starts_with("https://") => None,
            Some(url) => {
                let fetchable = phab_app_harbormaster::engine::safe_remote_uri(config, &url)
                    .await
                    .map_err(|_| PageError::Fallback("an unusual reviewhelper.url"))?;
                fetchable.map(|_| url)
            }
            None => None,
        };
        let timeout = match config.value("reviewhelper.timeout") {
            None => 30,
            Some(Value::Number(number)) => number
                .as_u64()
                .ok_or(PageError::Fallback("an unusual reviewhelper.timeout"))?,
            Some(_) => return Err(PageError::Fallback("an unusual reviewhelper.timeout")),
        };
        let origin = config.base_uri()?.trim_end_matches('/').to_owned();
        Ok(Self {
            url,
            auth_key,
            timeout,
            origin,
        })
    }

    /// `makeServiceRequest()`: the decoded answer, or the message of the
    /// exception PHP throws.
    async fn send<S: ServiceEnv>(
        &self,
        state: &S,
        endpoint: &str,
        payload: &Value,
    ) -> Result<Result<Value, String>, PageError> {
        let Some(url) = &self.url else {
            return Ok(Err("Review Helper service is not configured.".to_owned()));
        };
        let mut request = state
            .http_client()
            .post(format!("{}{endpoint}", url.trim_end_matches('/')))
            .header("Accept", "*/*")
            .header("Content-Type", "application/json")
            .header("Authorization", format!("Bearer {}", self.auth_key))
            .header("User-Agent", "Phabricator")
            .header("Origin", &self.origin)
            .body(php::json_encode(payload));
        if self.timeout > 0 {
            request = request.timeout(Duration::from_secs(self.timeout));
        }
        let (status, body) = match request.send().await {
            Ok(answer) => {
                let status = answer.status().as_u16();
                match answer.bytes().await {
                    Ok(body) => (status, body.to_vec()),
                    Err(error) => return transport_error(&error),
                }
            }
            Err(error) => return transport_error(&error),
        };
        let decoded = serde_json::from_slice::<Value>(&body).ok();
        if status == 422
            && let Some(Value::Object(data)) = &decoded
            && let Some(message) = data.get("error_message")
        {
            return Ok(Err(php::string_cast(message).into_owned()));
        }
        if !(200..=299).contains(&status) {
            return Ok(Err(format!(
                "Review Helper returned an HTTP error ({status})."
            )));
        }
        match decoded {
            // `is_array()`.
            Some(data @ (Value::Object(_) | Value::Array(_))) => Ok(Ok(data)),
            Some(_) => Ok(Err(
                "Review Helper returned an unexpected response.".to_owned()
            )),
            None => Ok(Err("Review Helper returned malformed JSON.".to_owned())),
        }
    }
}

/// The exception of a request which got no answer: a refused connection
/// (cURL's error 7, which `isError()` reports) or a timeout. Rust can't
/// tell cURL's number of other failures: those go to PHP, which asks the
/// service again.
fn transport_error<T>(error: &reqwest::Error) -> Result<Result<T, String>, PageError> {
    if error.is_timeout() {
        Ok(Err(
            "Review Helper request timed out. Please try again later.".to_owned(),
        ))
    } else if error.is_connect() {
        Ok(Err(format!(
            "Review Helper returned an HTTP error ({CURLE_COULDNT_CONNECT})."
        )))
    } else {
        Err(PageError::Fallback(
            "requests to Review Helper which failed",
        ))
    }
}

/// What PHP's `json_encode(json_decode($body, true))` gives back: objects
/// without keys and objects keyed `0..n` in order become lists.
fn php_array(value: Value) -> Value {
    match value {
        Value::Array(list) => Value::Array(list.into_iter().map(php_array).collect()),
        Value::Object(map) => {
            let is_list = map
                .keys()
                .enumerate()
                .all(|(index, key)| *key == index.to_string());
            if is_list {
                Value::Array(map.into_iter().map(|(_, value)| php_array(value)).collect())
            } else {
                Value::Object(
                    map.into_iter()
                        .map(|(key, value)| (key, php_array(value)))
                        .collect(),
                )
            }
        }
        other => other,
    }
}

/// `determineActingCapacity()`.
async fn acting_capacity<S: ServiceEnv>(
    state: &S,
    user: &Phid,
    revision: &Revision,
) -> Result<Value, PageError> {
    if revision.author_phid.as_ref() == Some(user) {
        return Ok(json!("author"));
    }
    if let Some(reviewer) = revision
        .reviewers
        .iter()
        .find(|reviewer| reviewer.phid == *user)
    {
        return Ok(json!(format!("reviewer:{}", reviewer.status)));
    }
    let subscribed = edges::load_edges(
        state.database(),
        std::slice::from_ref(&revision.phid),
        &[edges::OBJECT_HAS_SUBSCRIBER],
        None,
    )
    .await?
    .iter()
    .any(|edge| edge.dst == *user);
    Ok(if subscribed {
        json!("participant")
    } else {
        Value::Null
    })
}

/// `needDiffIDs(true)`: the IDs of the revision's diffs; and its
/// `dateCreated`.
async fn diff_ids<S: ServiceEnv>(
    state: &S,
    revision: &Revision,
) -> Result<(Vec<i64>, i64), PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id FROM {} WHERE revisionID = ?",
        database.table("differential", "differential_diff")
    );
    let ids = phab_db::sqlx::query(&sql)
        .bind(revision.id)
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .iter()
        .map(|row| rows::int(row, "id"))
        .collect::<Result<_, _>>()?;
    let sql = format!(
        "SELECT dateCreated FROM {} WHERE id = ?",
        database.table("differential", "differential_revision")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(revision.id)
        .fetch_one(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    Ok((ids, rows::int(&row, "dateCreated")?))
}

/// `isEligibleForReview()`.
fn is_eligible<S: ServiceEnv>(
    state: &S,
    revision: &Revision,
    (diff_count, date_created): (usize, i64),
    allow_pending_visibility: bool,
) -> Result<bool, PageError> {
    let config = state.config();
    if !config.truthy("reviewhelper.allow-private-revisions")
        && !OPEN_POLICIES.contains(&revision.view_policy.as_str())
    {
        // hasPotentialPendingVisibility().
        let pending = diff_count == 1 && state.now() - date_created < PENDING_VISIBILITY_WINDOW;
        if !(allow_pending_visibility && pending) {
            return Ok(false);
        }
    }
    let allowed = match config.value("reviewhelper.repository-phids") {
        Some(allowed) if php::is_truthy(allowed) => allowed,
        _ => return Ok(true),
    };
    let items: Vec<&Value> = match allowed {
        Value::Array(list) => list.iter().collect(),
        Value::Object(map) => map.values().collect(),
        _ => {
            return Err(PageError::Fallback(
                "an unusual reviewhelper.repository-phids",
            ));
        }
    };
    let phid = revision.repository_phid.as_ref().map(Phid::as_str);
    Ok(items
        .iter()
        .any(|item| phid.is_some_and(|phid| item.as_str() == Some(phid))))
}

/// `date('c', $epoch)`, in UTC: other zones are left to PHP.
fn iso_date<S: ServiceEnv>(state: &S, epoch: i64) -> Result<String, PageError> {
    match state.config().value("phabricator.timezone") {
        None | Some(Value::Null) => {}
        Some(Value::String(zone)) if zone.is_empty() || zone == "UTC" => {}
        Some(_) => return Err(PageError::Fallback("a phabricator.timezone other than UTC")),
    }
    let timestamp = jiff::Timestamp::from_second(epoch).map_err(internal)?;
    Ok(timestamp
        .to_zoned(jiff::tz::TimeZone::UTC)
        .strftime("%Y-%m-%dT%H:%M:%S+00:00")
        .to_string())
}

/// Why `requestReview()` threw: `ReviewHelperIneligibleRevisionException`
/// or another `ReviewHelperServiceException`, with its message.
enum Refusal {
    Ineligible(String),
    Service(String),
}

impl Refusal {
    fn into_message(self) -> String {
        match self {
            Self::Ineligible(message) | Self::Service(message) => message,
        }
    }
}

/// `ReviewHelperService::requestReview()`: the service's answer, an object
/// with a `message`, or why PHP threw.
async fn request_review<S: ServiceEnv>(
    state: &S,
    user: &phab_auth::User,
    revision: &Revision,
) -> Result<Result<Value, Refusal>, PageError> {
    let (diffs, date_created) = diff_ids(state, revision).await?;
    let is_author = revision.author_phid.as_ref() == Some(&user.phid);
    if !is_eligible(state, revision, (diffs.len(), date_created), is_author)? {
        return Ok(Err(Refusal::Ineligible(
            "This revision is not eligible for AI review.".to_owned(),
        )));
    }
    let diff_id = diffs
        .iter()
        .max()
        .ok_or(PageError::Fallback("a revision without diffs"))?;
    let payload = json!({
        "revision_id": revision.id.to_string(),
        "diff_id": diff_id.to_string(),
        "user_id": user.id.to_string(),
        "user_name": user.user_name,
        "acting_capacity": acting_capacity(state, &user.phid, revision).await?,
        "revision_created_at": iso_date(state, date_created)?,
    });
    let service = Service::from_config(state).await?;
    Ok(match service.send(state, "/request", &payload).await? {
        Ok(data) if data.is_object() && data.get("message").is_some() => Ok(data),
        Ok(_) => Err(Refusal::Service(
            "The AI review service returned an unexpected or malformed response.".to_owned(),
        )),
        Err(error) => Err(Refusal::Service(error)),
    })
}

#[derive(Template)]
#[template(path = "review_helper.html")]
pub(crate) struct ReviewHelperDialog {
    shell: Shell,
    /// The warning about a closed revision: its title and text.
    warning: Option<(String, &'static str)>,
    paragraph: Option<String>,
    errors: Vec<String>,
    /// The confirmation's form, posted back to the page.
    action: Option<String>,
    cancel: String,
    cancel_text: &'static str,
}

/// `DifferentialRevisionStatus::getDisplayName()` of the closed statuses.
fn closed_status_name(status: &str) -> Option<&'static str> {
    match status {
        "published" => Some("Closed"),
        "abandoned" => Some("Abandoned"),
        _ => None,
    }
}

/// `GET|POST /reviewhelper/request/<id>/`.
#[expect(
    clippy::too_many_lines,
    reason = "the controller's steps in PHP's order, with the answers of both styles"
)]
pub(crate) async fn request<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    // The route's `[1-9]\d*`.
    if id.starts_with('0') || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(PageError::NotFound);
    }
    let id: i64 = id
        .parse()
        .map_err(|_| PageError::Fallback("unusual revision IDs"))?;
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    let is_workflow = workflow::is_workflow(&request);
    let php_markup = is_workflow || Style::from_headers(request.headers()) == Style::Phabricator;
    let database = state.database();
    let Some(loaded) = storage::load_revisions_by_id(database, &[id]).await?.pop() else {
        // PHP's 404, the same page to a workflow request, which the
        // modern style leaves to PHP.
        return crate::error_pages::workflow_result(
            crate::error_pages::workflow_style(&request),
            Err(PageError::NotFound),
        );
    };
    // `executeOne()`'s policy exception for a revision the viewer can't
    // see, under the controller's crumbs.
    let revision = crate::revision::visible_or_rejected(state, &viewer, loaded, || {
        crate::error_pages::Controller {
            application: &REVIEW_HELPER_DIALOG,
            crumbs: review_helper_crumbs(),
            required: &[],
            crumb_actions: Vec::new(),
            crumbs_border: false,
        }
    })
    .await?;
    let revision_uri = format!("/D{}", revision.id);
    let current = uri
        .path_and_query()
        .map_or("/", |path| path.as_str())
        .to_owned();
    let dialog = |warning, paragraph, errors, action, cancel_text| {
        Page(ReviewHelperDialog {
            shell: Shell::for_user(state.config(), &viewer, "Review Helper", &current),
            warning,
            paragraph,
            errors,
            action,
            cancel: revision_uri.clone(),
            cancel_text,
        })
        .into_response()
    };

    let is_form_post = if is_workflow {
        // A workflow form post, checked with everything its answer needs.
        let posted = workflow::is_form_post(&request);
        if posted {
            workflow::check_post(state, &viewer, &request, true).await?;
        }
        posted
    } else {
        let posted = request.is_post() && request.exists("__form__");
        if posted {
            // isFormPost() fails on an invalid token.
            web_edit::check_form_post(state, &viewer, &request)?;
        }
        posted
    };
    if let Some(name) = closed_status_name(&revision.status)
        && !is_form_post
    {
        let title = format!("Revision is {name}");
        let text: &'static str = "This revision is closed. Requesting a review for a closed revision may not \
                    be what you intended.";
        if php_markup {
            let php_dialog = closed_dialog(&request, &revision_uri, title, text);
            return answer(state, &viewer, &request, &php_dialog).await;
        }
        return Ok(dialog(
            Some((format!("Revision is {name}"), text)),
            Some("Are you sure you want to proceed?".to_owned()),
            Vec::new(),
            Some(uri.path().to_owned()),
            "Cancel",
        ));
    }

    if php_markup {
        // What the answer needs, before the service is asked.
        if is_workflow {
            workflow::resources(state, &viewer, &request).await?;
        } else {
            let placeholder = php_dialog(&request, &revision_uri, "Okay");
            crate::revision_edit_page::application_dialog_html(
                state,
                &viewer,
                request.headers(),
                (Resources::new(0), &placeholder),
                (&REVIEW_HELPER_DIALOG, review_helper_crumbs()),
                None,
            )
            .await?;
        }
    }
    let outcome = request_review(state, &viewer.user, &revision)
        .await?
        .map(|data| match data.get("message") {
            Some(message) => php::string_cast(message).into_owned(),
            None => String::new(),
        })
        .map_err(Refusal::into_message);
    if let Err(error) = &outcome {
        tracing::warn!(revision_id = id, error, "Review Helper request failed");
    }
    if php_markup {
        let base = php_dialog(&request, &revision_uri, "Okay");
        let php_dialog = match outcome {
            Ok(message) => Dialog {
                paragraphs: vec![crate::diff_html::escape(&message)],
                ..base
            },
            Err(error) => Dialog {
                errors: vec![error],
                ..base
            },
        };
        return answer(state, &viewer, &request, &php_dialog).await;
    }
    Ok(match outcome {
        Ok(message) => dialog(None, Some(message), Vec::new(), None, "Okay"),
        Err(error) => dialog(None, None, vec![error], None, "Okay"),
    })
}

/// The dialog asking whether to request a review of a closed revision:
/// the warning, then the question.
fn closed_dialog(
    request: &LoginRequest,
    revision_uri: &str,
    title: String,
    text: &'static str,
) -> Dialog {
    let children = LazyHtml(Arc::new(move |resources: &mut Resources| {
        let warning = crate::phui::layout::info_view_icon(
            resources,
            "warning",
            Some(&title),
            Some(&crate::diff_html::escape(text)),
        );
        format!(
            "{warning}<p class=\"aphront-dialog-view-paragraph\">Are you sure you want to \
             proceed?</p>"
        )
    }));
    Dialog {
        children: Some(children),
        submit: Some("Request Review".to_owned()),
        ..php_dialog(request, revision_uri, "Cancel")
    }
}

/// `buildApplicationCrumbs()` of the request controller: the application.
fn review_helper_crumbs() -> Vec<Crumb> {
    vec![Crumb {
        name: "Review Helper".to_owned(),
        href: Some("/reviewhelper/".to_owned()),
        icon: Some("fa-magic".to_owned()),
    }]
}

/// `newDialog()` titled "Review Helper", with its cancel button back to
/// the revision.
fn php_dialog(request: &LoginRequest, revision_uri: &str, cancel_text: &str) -> Dialog {
    Dialog {
        title: "Review Helper".to_owned(),
        submit_uri: Some(request.uri.path().to_owned()),
        cancel_uri: revision_uri.to_owned(),
        cancel_text: cancel_text.to_owned(),
        ..Dialog::default()
    }
}

/// The dialog in PHP's markup: the standalone dialog's JSON to a workflow
/// request, its page otherwise.
async fn answer<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    dialog: &Dialog,
) -> Result<Response, PageError> {
    if workflow::is_workflow(request) {
        return workflow::dialog(state, viewer, request, dialog).await;
    }
    crate::revision_edit_page::application_dialog_page(
        state,
        viewer,
        request.headers(),
        dialog,
        (&REVIEW_HELPER_DIALOG, review_helper_crumbs()),
    )
    .await
}

/// An `AphrontAjaxResponse` with an error, or with a payload.
fn ajax<S: WebState>(state: &S, headers: &HeaderMap, answer: Result<Value, String>) -> Response {
    let (error, payload) = match answer {
        Ok(payload) => (Value::Null, payload),
        Err(error) => (json!(error), Value::Null),
    };
    let body = format!(
        "for (;;);{}",
        phab_conduit::json::encode(&json!({"error": error, "payload": payload}))
    );
    datasource::ajax_response(state, headers, body)
}

/// The inline comment with this ID and its revision, if the viewer can
/// see them.
async fn load_comment<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: &str,
) -> Result<Revision, PageError> {
    let unloaded = PageError::Fallback("inline comments which don't load");
    let id: i64 = id.parse().map_err(|_| unloaded)?;
    let database = state.database();
    let sql = format!(
        "SELECT phid, authorPHID, viewPolicy, editPolicy, revisionPHID FROM {} \
         WHERE id = ? AND changesetID IS NOT NULL",
        database.table("differential", "differential_transaction_comment")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(id)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .ok_or(PageError::Fallback("inline comments which don't load"))?;
    let comment = storage::Comment {
        phid: Phid::new(rows::text(&row, "phid")?),
        author_phid: Phid::new(rows::text(&row, "authorPHID")?),
        view_policy: rows::text(&row, "viewPolicy")?,
        edit_policy: rows::text(&row, "editPolicy")?,
        content: String::new(),
    };
    let visible = storage::visible_subjects(
        database,
        state.config(),
        &viewer.user.viewer(),
        &[comment.subject()],
        state.now(),
    )
    .await
    .map_err(internal)?;
    if visible.first() != Some(&true) {
        return Err(PageError::Fallback("inline comments which don't load"));
    }
    let revision = rows::opt_phid(&row, "revisionPHID")?
        .ok_or(PageError::Fallback("inline comments without a revision"))?;
    storage::visible_revisions(
        database,
        state.config(),
        &viewer.user.viewer(),
        storage::load_revisions(database, std::slice::from_ref(&revision)).await?,
        state.now(),
    )
    .await
    .map_err(internal)?
    .pop()
    .ok_or(PageError::Fallback("revisions which don't load"))
}

/// `POST /reviewhelper/feedback/`.
pub(crate) async fn feedback<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    let request = LoginRequest::new(method, uri, headers.clone(), &body);
    // `hasCSRF()`: the parameter, or else the header `JX.Request` sends.
    let token = crate::workflow::csrf_token(&request);
    if !request.exists("__ajax__")
        || request.exists("__quicksand__")
        || !viewer.is_valid_csrf_token(token, state.now())?
    {
        return Err(PageError::Fallback("feedback which isn't an Ajax call"));
    }
    let comment_id = request.str("commentID").map(str::to_owned);
    let kind = request.str("feedbackType").map(str::to_owned);
    let Some(kind) = kind.filter(|kind| kind == "up" || kind == "down") else {
        return Ok(ajax(
            state,
            &headers,
            Err("Invalid feedback type.".to_owned()),
        ));
    };
    let Some(comment_id) = comment_id.filter(|id| php::is_truthy_str(id)) else {
        return Ok(ajax(state, &headers, Err("Missing comment ID.".to_owned())));
    };
    let revision = load_comment(state, &viewer, &comment_id).await?;
    let payload = json!({
        "comment_id": comment_id,
        "feedback_type": kind,
        "user_id": viewer.user.id.to_string(),
        "user_name": viewer.user.user_name,
        "acting_capacity": acting_capacity(state, &viewer.user.phid, &revision).await?,
    });
    let service = Service::from_config(state).await?;
    let answer = service
        .send(state, "/feedback", &payload)
        .await?
        .map(php_array);
    if let Err(error) = &answer {
        tracing::warn!(comment_id, error, "Review Helper feedback failed");
    }
    Ok(ajax(state, &headers, answer))
}

/// What `reviewhelper.request` runs with.
struct ConduitEnv<'a> {
    context: &'a phab_conduit::Context,
    now: i64,
    client: &'a reqwest::Client,
    check_uris: bool,
}

impl ServiceEnv for ConduitEnv<'_> {
    fn database(&self) -> &Database {
        &self.context.database
    }

    fn config(&self) -> &Config {
        &self.context.config
    }

    fn now(&self) -> i64 {
        self.now
    }

    fn http_client(&self) -> &reqwest::Client {
        self.client
    }

    fn check_service_uris(&self) -> bool {
        self.check_uris
    }
}

/// `ReviewHelperRequestConduitAPIMethod::defineErrorTypes()`.
const CONDUIT_ERRORS: &[(&str, &str)] = &[
    (
        "ERR-REVISION-NOT-FOUND",
        "Revision not found or not visible.",
    ),
    (
        "ERR-INELIGIBLE-REVISION",
        "This revision is not eligible for AI review.",
    ),
    (
        "ERR-SERVICE-ERROR",
        "Review Helper service returned an error.",
    ),
];

/// `reviewhelper.request`, `ReviewHelperRequestConduitAPIMethod`: asks
/// Review Helper to review a revision as the request page does, and
/// answers the service's decoded answer, or PHP's errors. Nothing is
/// written; what Rust leaves to PHP is decided before the request goes
/// out, so the service is never asked twice.
pub struct ReviewHelperRequest {
    client: reqwest::Client,
    check_uris: bool,
}

impl ReviewHelperRequest {
    /// The method, with a client which follows redirects as cURL does for
    /// PHP's `HTTPSFuture`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            client: reqwest::Client::new(),
            check_uris: true,
        }
    }

    /// The method for tests whose stand-in service listens on plain HTTP:
    /// service URIs aren't checked as PHP's `PhabricatorInvalidConfigSetupCheck`
    /// checks them.
    #[must_use]
    pub fn without_uri_checks() -> Self {
        Self {
            check_uris: false,
            ..Self::new()
        }
    }
}

impl Default for ReviewHelperRequest {
    fn default() -> Self {
        Self::new()
    }
}

fn method_error(error: PageError) -> phab_conduit::MethodError {
    match error {
        PageError::Fallback(reason) => phab_conduit::MethodError::Unsupported(reason),
        other => phab_conduit::MethodError::internal(format!("{other:?}")),
    }
}

fn conduit_error(code: &str, info: String) -> phab_conduit::MethodError {
    phab_conduit::MethodError::Conduit {
        code: code.to_owned(),
        info: Some(info),
    }
}

impl phab_conduit::Method for ReviewHelperRequest {
    fn name(&self) -> &'static str {
        "reviewhelper.request"
    }

    fn params(&self) -> &'static [&'static str] {
        &["revisionID"]
    }

    fn application(&self) -> Option<phab_conduit::Application> {
        Some(phab_conduit::Application {
            class: APPLICATION,
            name: "Review Helper",
        })
    }

    fn error_types(&self) -> &'static [(&'static str, &'static str)] {
        CONDUIT_ERRORS
    }

    fn execute<'a>(
        &'a self,
        request: &'a phab_conduit::ApiRequest<'a>,
    ) -> phab_conduit::MethodFuture<'a> {
        Box::pin(async move {
            let env = ConduitEnv {
                context: request.context,
                now: request.now,
                client: &self.client,
                check_uris: self.check_uris,
            };
            conduit_request(&env, request).await.map_err(method_error)?
        })
    }
}

/// The revision ID of a call: an integer, or the digits of a form field.
/// None and `null` are 0, which no revision has. Other strings go to PHP,
/// but for those [`is_surely_not_numeric()`], whose exception Rust answers.
fn revision_id(value: Option<&Value>) -> Result<i64, PageError> {
    let unusual = PageError::Fallback("unusual revision IDs");
    match value {
        None | Some(Value::Null) => Ok(0),
        Some(Value::Number(number)) => number.as_i64().ok_or(unusual),
        Some(Value::String(text))
            if !text.is_empty() && text.len() < 18 && text.bytes().all(|b| b.is_ascii_digit()) =>
        {
            text.parse().map_err(|_| unusual)
        }
        _ => Err(unusual),
    }
}

/// Whether PHP's `is_numeric()` refuses `text` whatever the details of its
/// syntax: it is empty but for whitespace, or has a character no number
/// has.
fn is_surely_not_numeric(text: &str) -> bool {
    let text = text.trim_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
    text.is_empty()
        || text
            .bytes()
            .any(|byte| !(byte.is_ascii_digit() || b"+-.eE".contains(&byte)))
}

async fn conduit_request(
    env: &ConduitEnv<'_>,
    request: &phab_conduit::ApiRequest<'_>,
) -> Result<Result<Value, phab_conduit::MethodError>, PageError> {
    let user = request
        .user
        .as_ref()
        .ok_or(PageError::Fallback("calls without a user"))?;
    // `withIDs()` hands the ID to `%Ld`, which throws for what PHP's
    // `is_numeric()` refuses.
    if let Some(Value::String(text)) = request.value("revisionID")
        && is_surely_not_numeric(text)
    {
        return Ok(Err(phab_conduit::pager::core_error(
            "Expected a numeric scalar or null for %Ld conversion. Query: r.id IN (%Ld)".to_owned(),
        )));
    }
    let id = revision_id(request.value("revisionID"))?;
    if request.writes == phab_auth::Writes::Skipped {
        return Err(PageError::Fallback(
            "requests to Review Helper in shadow mode",
        ));
    }
    let database = env.database();
    let Some(revision) = storage::visible_revisions(
        database,
        env.config(),
        &request.viewer,
        storage::load_revisions_by_id(database, &[id]).await?,
        env.now,
    )
    .await
    .map_err(internal)?
    .pop() else {
        return Ok(Err(conduit_error(
            "ERR-REVISION-NOT-FOUND",
            format!("Revision D{id} not found or not visible."),
        )));
    };
    Ok(match request_review(env, user, &revision).await? {
        Ok(data) => Ok(php_array(data)),
        Err(Refusal::Ineligible(message)) => Err(conduit_error("ERR-INELIGIBLE-REVISION", message)),
        Err(Refusal::Service(message)) => {
            tracing::warn!(
                revision_id = id,
                error = message,
                "Review Helper Conduit request failed"
            );
            Err(conduit_error("ERR-SERVICE-ERROR", message))
        }
    })
}

/// The routes of Review Helper.
pub(crate) fn routes<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route(
            "/reviewhelper/request/{id}/",
            routing::get(request::<S>).post(request::<S>),
        )
        .route(
            "/reviewhelper/feedback/",
            routing::get(feedback::<S>).post(feedback::<S>),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_strings_php_does_not_read_as_numbers() {
        for text in ["", " ", "D1", "1x", "0x1A", "one"] {
            assert!(is_surely_not_numeric(text), "{text:?}");
        }
        for text in ["1", " 12 ", "1.5", "-3", "1e3", "1-2", "."] {
            assert!(!is_surely_not_numeric(text), "{text:?}");
        }
    }

    #[test]
    fn answers_are_reencoded_as_php_arrays() {
        assert_eq!(
            php_array(json!({"a": {}, "b": {"0": 1, "1": {"x": []}}, "c": {"1": 2}})),
            json!({"a": [], "b": [1, {"x": []}], "c": {"1": 2}})
        );
    }
}
