//! The forms which create a diff from the text of a raw diff
//! (`DifferentialDiffCreateController`): `/differential/diff/create/`, and
//! `/differential/revision/update/<id>/`, the same form for a revision the
//! viewer can edit, whose repository it starts with. A post creates the
//! diff as PHP's form does, through `differential.createrawdiff` (the
//! Rust method, called as the viewer with its Conduit content source, as
//! PHP's `ConduitCall` does), and redirects to the diff's page
//! (`?revisionID=` for an update, which its "Attach To" form selects).
//!
//! The form posts PHP's fields: `diff`, the repository tokenizer
//! (`differential:repository[]`, whose first value replaces the default)
//! and `viewPolicy`. Without JavaScript tokenizers, the Rust form lists the
//! repository as a checkbox, and a name typed in `rust.add.repository`
//! shows the form again with it, without writing. An empty diff shows the
//! form again with PHP's error.
//!
//! PHP's form posts `multipart/form-data`, which Rust reads as PHP fills
//! `$_POST` and `$_FILES` (`files::multipart`): a file chosen for
//! `diff-file` replaces the pasted diff (`readUploadedFileData()`, its
//! bytes as they are), else the `diff` field is read as `getStr()` does.
//!
//! Left to PHP (`421`, before writing): multipart bodies Rust doesn't read
//! like PHP, uploads PHP refuses (larger than `upload_max_filesize`, 2 MB
//! in PHP's image) or which aren't UTF-8, posts which aren't
//! form posts, workflow requests, invalid CSRF tokens, read-only installs,
//! revisions the viewer can't see or edit, and what
//! `differential.createrawdiff` leaves to PHP or refuses (PHP shows its
//! exception, or the form with the validation errors).

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Router, routing};
use phab_app_differential::create_raw_diff::{self, CreateRawDiff};
use phab_app_differential::repository;
use phab_app_differential::storage::{self, Revision};
use phab_conduit::{Method as _, MethodError};
use phab_core::{Config, Phid};
use phab_policy::application;
use serde_json::{Map, json};

use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::web_edit;

/// `DifferentialRepositoryField::getFieldKey()`, the tokenizer's name.
const REPOSITORY_KEY: &str = "differential:repository";

/// PHP's error for a post without a diff.
const EMPTY_DIFF: &str =
    "You can not create an empty diff. Paste a diff or upload a file containing a diff.";

/// The repository of the form.
pub(crate) struct RepositoryToken {
    phid: String,
    label: String,
}

/// An option of the view policy control.
pub(crate) struct PolicyOption {
    value: String,
    label: String,
    selected: bool,
}

#[derive(Template)]
#[template(path = "diff_create.html")]
pub(crate) struct CreatePage {
    shell: Shell,
    heading: &'static str,
    action: String,
    /// The revision being updated: its monogram and title.
    revision: Option<(String, String)>,
    /// Whether to show the advice of the first view.
    advice: bool,
    lando_url: String,
    arcanist_href: String,
    error: Option<String>,
    diff: String,
    repository: Option<RepositoryToken>,
    adding: String,
    policies: Vec<PolicyOption>,
    button: &'static str,
    cancel: &'static str,
}

/// The values of the form.
#[derive(Debug, Clone, Default, PartialEq)]
struct Form {
    diff: Option<String>,
    repository_phid: Option<String>,
    view_policy: Option<String>,
}

fn internal(error: impl std::error::Error + Send + Sync + 'static) -> PageError {
    PageError::Internal(Box::new(error))
}

/// `getStr()`, which turns line endings into `\n`.
fn text(request: &LoginRequest, key: &str) -> Option<String> {
    request
        .str(key)
        .map(|text| text.replace("\r\n", "\n").replace('\r', "\n"))
}

/// `reset($request->getArr(...))`: the first value of the tokenizer, if it
/// has any. Keys given twice, which PHP's arrays merge, are left to PHP.
fn first_token(request: &LoginRequest, key: &str) -> Result<Option<String>, PageError> {
    let entries = request.array(key);
    let mut keys: Vec<&str> = entries
        .iter()
        .map(|(key, _)| key.as_str())
        .filter(|key| !key.is_empty())
        .collect();
    let count = keys.len();
    keys.sort_unstable();
    keys.dedup();
    if keys.len() != count {
        return Err(PageError::Fallback("unusual tokenizer values"));
    }
    Ok(entries.into_iter().next().map(|(_, value)| value))
}

/// The revision `id` of `/differential/revision/update/<id>/`, if the
/// viewer can see and edit it; PHP explains the policy otherwise.
async fn editable_revision<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: &str,
) -> Result<Revision, PageError> {
    let id = crate::revision::parse_monogram(&format!("D{id}")).ok_or(PageError::NotFound)?;
    let database = state.database();
    let as_viewer = viewer.user.viewer();
    let revision = storage::load_revisions_by_id(database, &[id])
        .await?
        .pop()
        .ok_or(PageError::NotFound)?;
    let revision = crate::revision::visible_or_rejected(state, viewer, revision, || {
        crate::error_pages::Controller::new(
            &crate::phui::page::DIFFERENTIAL_DIALOG,
            "/differential/",
        )
    })
    .await?;
    let can_edit = storage::can_edit(database, state.config(), &as_viewer, &revision, state.now())
        .await
        .map_err(internal)?;
    if !can_edit {
        return Err(crate::revision::edit_rejection(
            state,
            viewer,
            &revision,
            crate::error_pages::Controller::new(
                &crate::phui::page::DIFFERENTIAL_DIALOG,
                "/differential/",
            ),
        )
        .await);
    }
    Ok(revision)
}

/// The repository of the form, as its handle shows it.
async fn repository_token<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &str,
) -> Result<RepositoryToken, PageError> {
    let database = state.database();
    let found = repository::load(database, &[Phid::new(phid)]).await?;
    let visible = repository::visible(
        database,
        state.config(),
        &viewer.user.viewer(),
        found,
        state.now(),
    )
    .await
    .map_err(internal)?;
    let label = match visible.first() {
        Some(repository) => format!("{} {}", repository.monogram(), repository.name),
        None => "Restricted Repository".to_owned(),
    };
    Ok(RepositoryToken {
        phid: phid.to_owned(),
        label,
    })
}

/// The repository named `typed` (a monogram, callsign, short name, ID or
/// PHID) which the viewer can see.
async fn find_repository<S: WebState>(
    state: &S,
    viewer: &WebUser,
    typed: &str,
) -> Result<Option<String>, PageError> {
    let database = state.database();
    let identifiers = [typed.to_owned()];
    let found: Vec<_> = repository::load_by_identifiers(database, &identifiers)
        .await?
        .into_values()
        .collect();
    let visible = repository::visible(
        database,
        state.config(),
        &viewer.user.viewer(),
        found,
        state.now(),
    )
    .await
    .map_err(internal)?;
    Ok(visible
        .first()
        .map(|repository| repository.phid.as_str().to_owned()))
}

/// The options of the view policy control: the global policies
/// (`PhabricatorPolicyQuery::getGlobalPolicies()`) and the viewer, and the
/// posted value if it is another.
fn policy_options(config: &Config, viewer: &WebUser, selected: &str) -> Vec<PolicyOption> {
    let user = &viewer.user;
    let mut options = Vec::new();
    if config
        .value("policy.allow-public")
        .is_some_and(phab_core::php::is_truthy)
    {
        options.push(("public", "Public (No Login Required)".to_owned()));
    }
    options.push(("users", "All Users".to_owned()));
    options.push(("admin", "Administrators".to_owned()));
    options.push(("no-one", "No One".to_owned()));
    let name = if user.real_name.is_empty() {
        user.user_name.clone()
    } else {
        format!("{} ({})", user.user_name, user.real_name)
    };
    options.push((user.phid.as_str(), format!("Only {name}")));
    let mut options: Vec<PolicyOption> = options
        .into_iter()
        .map(|(value, label)| PolicyOption {
            value: value.to_owned(),
            label,
            selected: value == selected,
        })
        .collect();
    if !options.iter().any(|option| option.selected) {
        options.push(PolicyOption {
            value: selected.to_owned(),
            label: selected.to_owned(),
            selected: true,
        });
    }
    options
}

async fn page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (revision, uri): (Option<&Revision>, &Uri),
    form: Form,
    (advice, error, adding): (bool, Option<String>, String),
) -> Result<CreatePage, PageError> {
    let repository = match form.repository_phid.as_deref() {
        Some(phid) if !phid.is_empty() => Some(repository_token(state, viewer, phid).await?),
        _ => None,
    };
    // `initializeNewDiff()`: the viewer's own.
    let policy = form
        .view_policy
        .clone()
        .unwrap_or_else(|| viewer.user.phid.as_str().to_owned());
    let (heading, button) = match revision {
        Some(_) => ("Update Diff", "Continue"),
        None => ("Create Diff", "Create Diff"),
    };
    let action = match revision {
        Some(revision) => format!("/differential/revision/update/{}/", revision.id),
        None => "/differential/diff/create/".to_owned(),
    };
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(CreatePage {
        shell: Shell::for_user(state.config(), viewer, heading, current),
        heading,
        action,
        revision: revision.map(|revision| (format!("D{}", revision.id), revision.title.clone())),
        advice,
        lando_url: state
            .config()
            .nonempty_string("lando.url")
            .unwrap_or_default()
            .to_owned(),
        arcanist_href: crate::diffusion::manage::doclink("Arcanist User Guide"),
        error,
        diff: form.diff.unwrap_or_default(),
        repository,
        adding,
        policies: policy_options(state.config(), viewer, &policy),
        button,
        cancel: "/differential/",
    })
}

/// A post PHP shows the form again for: the posted diff and repository,
/// and the error (`setFormErrors()` of an empty diff, which marks the
/// diff and its file "Required", or the validation exception of a view
/// policy which excludes the viewer).
struct Submitted {
    diff: String,
    repository_phid: Option<String>,
    error: String,
    required: bool,
}

/// The form in the Phabricator style (`DifferentialDiffCreateController`
/// on a `GET`): the Lando warning, the object box of the form (the
/// revision's handle for an update, the raw diff, its file, the
/// repository tokenizer, the view policy control) and Arcanist's notice,
/// in a two column view's footer. After a post PHP refuses, the form
/// with the posted diff and repository and the error, without the
/// warning and the notice; the policy control keeps the new diff's
/// policy, as it doesn't read the request.
#[expect(
    clippy::too_many_lines,
    reason = "the controller's form and views, in the order PHP renders them"
)]
async fn phabricator_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (revision, submitted): (Option<&Revision>, Option<Submitted>),
) -> Result<Response, PageError> {
    use crate::phui::Resources;
    use crate::phui::edit_page::with_error;
    use crate::phui::form::Control;
    use crate::phui::page::{self, Chrome, DIFFERENTIAL};
    use crate::phui::views::{Crumb, ObjectBox};
    let config = state.config();
    // `initializeNewDiff()`: only the viewer sees it.
    let view_policy = viewer.user.phid.as_str().to_owned();
    let policies =
        crate::policy_control::Policies::load(state, viewer, &[view_policy.as_str()], &[]).await?;
    let groups = policies.groups("view", &view_policy)?;
    let repository: Vec<String> = match &submitted {
        Some(submitted) => submitted.repository_phid.clone(),
        None => revision
            .and_then(|revision| revision.repository_phid.as_ref())
            .map(|phid| phid.as_str().to_owned()),
    }
    .filter(|phid| !phid.is_empty())
    .into_iter()
    .collect();
    let tokens = crate::revision_edit_page::tokens(state, viewer, &repository).await?;
    let handles = match revision {
        Some(revision) => Some(
            crate::revision_view::load_handles(state, viewer, std::slice::from_ref(&revision.phid))
                .await?,
        ),
        None => None,
    };
    // The option's default is an empty string.
    let lando_url = match config.value("lando.url") {
        Some(serde_json::Value::String(url)) => Some(url.clone()),
        None => Some(String::new()),
        Some(serde_json::Value::Null) => None,
        Some(_) => return Err(PageError::Fallback("an unusual Lando URL")),
    };
    let chrome = Chrome::load(state, viewer, headers).await?;
    let application_menu = crate::revision_list::application_menu(state, viewer).await?;
    let (title, button) = match revision {
        Some(_) => ("Update Diff", "Continue"),
        None => ("Create Diff", "Create Diff"),
    };

    let mut resources = Resources::new(0);
    let mut controls = Vec::new();
    if let (Some(handles), Some(revision)) = (&handles, revision) {
        // `renderHandle()`: a link without hovercard.
        controls.push(Control::Markup {
            label: "Updating Revision".to_owned(),
            html: handles.plain(&mut resources, &revision.phid)?,
        });
    }
    let required = submitted
        .as_ref()
        .is_some_and(|submitted| submitted.required)
        .then_some("Required");
    controls.extend([
        with_error(
            Control::TextArea {
                label: "Raw Diff".to_owned(),
                name: Some("diff".to_owned()),
                value: submitted
                    .as_ref()
                    .map(|submitted| submitted.diff.clone())
                    .unwrap_or_default(),
                height: Some("very-tall"),
                read_only: false,
                sigil: None,
            },
            required,
        ),
        with_error(
            Control::File {
                label: "Raw Diff From File".to_owned(),
                name: "diff-file".to_owned(),
            },
            required,
        ),
        Control::EditTokenizer {
            label: "Repository".to_owned(),
            name: REPOSITORY_KEY.to_owned(),
            datasource: "DiffusionRepositoryDatasource".to_owned(),
            placeholder: "Type a repository name...".to_owned(),
            tokens,
            limit: Some(1),
            initial: Vec::new(),
        },
        Control::Policy {
            label: "Visible To".to_owned(),
            name: "viewPolicy".to_owned(),
            value: view_policy,
            capability: "view".to_owned(),
            groups,
            edit_uri: "/policy/edit/type/DIFF/".to_owned(),
        },
        Control::SubmitCancel {
            value: button.to_owned(),
            cancel_uri: "/differential/".to_owned(),
        },
    ]);
    // The Lando warning renders first, then the box, then the notice;
    // neither after a post.
    let is_post = submitted.is_some();
    let lando = if is_post {
        String::new()
    } else {
        crate::phui::layout::info_view_icon(
            &mut resources,
            "warning",
            None,
            Some(&format!(
                "Please use moz-phab, arc, or another Phabricator client to submit patches if \
                 you want them to be landable using {}.",
                crate::phui::phutil_tag(
                    "a",
                    &crate::phui::Attrs::new()
                        .with("href", lando_url)
                        .with("target", "_blank"),
                    Some("Lando"),
                )
            )),
        )
    };
    let mut form_box = ObjectBox::new();
    form_box.header_text = Some(title.to_owned());
    form_box.background = Some("phui-box-white-config".to_owned());
    if let Some(submitted) = &submitted {
        form_box.validation_errors = vec![submitted.error.clone()];
    }
    let user_name = viewer.user.user_name.clone();
    let csrf = viewer.csrf_token.clone();
    form_box.children = Box::new(move |resources: &mut Resources| {
        crate::phui::form::form_view_encoded(
            resources,
            (&csrf, &user_name),
            (None, Some("multipart/form-data")),
            &[],
            &controls,
        )
    });
    let form_box = form_box.render(&mut resources);
    // `getDoclink()`, whose query encodes spaces as `%20`.
    let arcanist = "<ul class=\"phui-info-view-list\"><li>The best way to create a diff is to \
                    use the Arcanist command-line tool. <a href=\"https://secure.phabricator.com/\
                    diviner/find/?name=Arcanist%20User%20Guide&amp;type=article&amp;jump=1\" \
                    target=\"_blank\">Learn More</a></li><li>You can also paste a diff above, \
                    or upload a file containing a diff (for example, from <tt>svn diff</tt>, \
                    <tt>git diff</tt> or <tt>hg diff --git</tt>).</li></ul>";
    let notice = if is_post {
        String::new()
    } else {
        crate::phui::layout::info_view_icon(&mut resources, "notice", None, Some(arcanist))
    };
    let body = crate::phui::views::two_column_without_header(
        &mut resources,
        &format!("{lando}{form_box}{notice}"),
    );
    let mut crumbs = vec![Crumb {
        name: DIFFERENTIAL.name.to_owned(),
        href: Some("/differential/".to_owned()),
        icon: Some(DIFFERENTIAL.icon.to_owned()),
    }];
    if let Some(revision) = revision {
        crumbs.push(Crumb {
            name: format!("D{}", revision.id),
            href: Some(format!("/D{}", revision.id)),
            icon: None,
        });
    }
    crumbs.push(Crumb {
        name: title.to_owned(),
        href: None,
        icon: None,
    });
    let page = page::Page {
        title: title.to_owned(),
        application: &DIFFERENTIAL,
        crumb_actions: Vec::new(),
        crumbs,
        crumbs_border: true,
        nav: None,
        application_menu,
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}

/// Creates the diff as `differential.createrawdiff` does for the viewer,
/// and returns its ID, or the error of a view policy which excludes the
/// viewer, which PHP shows on the form.
async fn create_diff<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (diff, form): (&str, &Form),
) -> Result<Result<i64, String>, PageError> {
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let context = web_edit::context(state);
    let mut params = Map::new();
    params.insert("diff".to_owned(), json!(diff));
    params.insert("repositoryPHID".to_owned(), json!(form.repository_phid));
    params.insert("viewPolicy".to_owned(), json!(form.view_policy));
    let request = web_edit::request(state, &context, viewer, params);
    let result = match CreateRawDiff.execute(&request).await {
        Ok(result) => result,
        Err(MethodError::Unsupported(reason)) => return Err(PageError::Fallback(reason)),
        Err(error) if create_raw_diff::is_excluded_policy(&error) => {
            return Ok(Err(crate::web_edit::excluded_policy_message("view")));
        }
        // The plain exceptions of `differential.createrawdiff` and the diff
        // parser, which the controller doesn't catch: PHP's page of an
        // unhandled exception.
        Err(MethodError::Conduit {
            info: Some(message),
            ..
        }) if create_raw_diff::is_plain_exception(&message) => {
            return Err(PageError::Unhandled(Box::new(
                crate::error_pages::Unhandled {
                    class: "Exception",
                    message,
                    controller: crate::error_pages::Controller::new(
                        &crate::phui::page::DIFFERENTIAL_DIALOG,
                        "/differential/",
                    ),
                    node_ids: 0,
                    metadata: Vec::new(),
                },
            )));
        }
        // PHP shows the form with its other validation errors.
        Err(MethodError::Conduit { .. }) => return Err(PageError::Fallback("diffs PHP refuses")),
        Err(MethodError::Internal(error)) => {
            return Err(internal(std::io::Error::other(error)));
        }
    };
    result["id"]
        .as_i64()
        .map(Ok)
        .ok_or_else(|| internal(std::io::Error::other("a diff without an ID")))
}

/// [`create_diff()`] of an upload which isn't UTF-8, parsed and stored as
/// bytes ([`create_raw_diff::create_from_bytes()`]). Errors are PHP's.
async fn create_diff_from_bytes<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (bytes, form): (&[u8], &Form),
) -> Result<Result<i64, String>, PageError> {
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let context = web_edit::context(state);
    let mut params = Map::new();
    params.insert("repositoryPHID".to_owned(), json!(form.repository_phid));
    params.insert("viewPolicy".to_owned(), json!(form.view_policy));
    let request = web_edit::request(state, &context, viewer, params);
    let result = match create_raw_diff::create_from_bytes(&request, bytes).await {
        Ok(result) => result,
        Err(MethodError::Unsupported(reason)) => return Err(PageError::Fallback(reason)),
        Err(MethodError::Internal(error)) => {
            return Err(internal(std::io::Error::other(error)));
        }
        Err(MethodError::Conduit { .. }) => {
            return Ok(Err("diffs PHP refuses".to_owned()));
        }
    };
    result["id"]
        .as_i64()
        .map(Ok)
        .ok_or_else(|| internal(std::io::Error::other("a diff without an ID")))
}

/// PHP's `upload_max_filesize` in its image: larger uploads fail.
const UPLOAD_MAX_FILESIZE: usize = 2 * 1024 * 1024;

/// PHP's `post_max_size` in its image: PHP reads nothing of larger posts.
const POST_MAX_SIZE: usize = 32 * 1024 * 1024;

/// The request, with the fields of a `multipart/form-data` post as PHP
/// reads them into `$_POST`, and the data of the file chosen for
/// `diff-file` (`getFileExists()`: a part with a file name).
fn read_request(
    (method, uri): (Method, Uri),
    headers: &HeaderMap,
    body: &Bytes,
) -> Result<(LoginRequest, Option<Vec<u8>>), PageError> {
    let content_type = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let is_multipart = content_type
        .split(';')
        .next()
        .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("multipart/form-data"));
    if method != Method::POST || !is_multipart {
        return Ok((LoginRequest::new(method, uri, headers.clone(), body), None));
    }
    let unusual = || PageError::Fallback("posts which aren't plain multipart forms");
    if body.len() > POST_MAX_SIZE {
        return Err(unusual());
    }
    let form = crate::files::multipart::boundary(content_type)
        .and_then(|boundary| crate::files::multipart::parse_with_array_names(body, boundary))
        .ok_or_else(unusual)?;
    let chosen: Vec<_> = form
        .files
        .iter()
        .filter(|(name, _)| name == "diff-file")
        .map(|(_, upload)| upload)
        .collect();
    let upload = match chosen.as_slice() {
        [] => None,
        [upload] if upload.filename.is_empty() => None,
        [upload] if upload.data.len() > UPLOAD_MAX_FILESIZE => {
            return Err(PageError::Fallback("uploads PHP refuses"));
        }
        [upload] => Some(upload.data.clone()),
        _ => return Err(unusual()),
    };
    let encoded = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(&form.fields)
        .finish();
    let mut headers = headers.clone();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("application/x-www-form-urlencoded"),
    );
    let request = LoginRequest::new(method, uri, headers, &Bytes::from(encoded));
    Ok((request, upload))
}

/// The form, or its post.
#[allow(clippy::too_many_lines)]
async fn respond<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (revision, style): (Option<&Revision>, crate::style::Style),
    (request, headers, upload): (LoginRequest, &HeaderMap, Option<Vec<u8>>),
) -> Result<Response, PageError> {
    let uri = request.uri.clone();
    let phabricator = style == crate::style::Style::Phabricator;
    if phabricator && !request.is_post() {
        if let Some(reason) = crate::phui::page::unsupported_request(uri.query()) {
            return Err(PageError::Fallback(reason));
        }
        if uri.query().is_some_and(|query| !query.is_empty()) {
            return Err(PageError::Fallback("query parameters"));
        }
        return phabricator_page(state, viewer, headers, (revision, None)).await;
    }
    let mut form = Form {
        repository_phid: revision
            .and_then(|revision| revision.repository_phid.as_ref())
            .map(|phid| phid.as_str().to_owned()),
        ..Form::default()
    };
    if !request.is_post() {
        let page = page(
            state,
            viewer,
            (revision, &uri),
            form,
            (true, None, String::new()),
        )
        .await?;
        return Ok(Page(page).into_response());
    }
    web_edit::check_form_post(state, viewer, &request)?;
    if let Some(phid) = first_token(&request, REPOSITORY_KEY)? {
        form.repository_phid = Some(phid);
    }
    // An upload which isn't UTF-8: PHP parses and stores its bytes.
    let mut bytes = None;
    form.diff = match upload {
        Some(data) => match String::from_utf8(data) {
            Ok(text) => Some(text),
            Err(error) => {
                let data = error.into_bytes();
                let text = phab_diff::build::latin1_text(&data);
                bytes = Some(data);
                Some(text)
            }
        },
        None => text(&request, "diff"),
    };
    form.view_policy = text(&request, "viewPolicy");
    let typed = request
        .str("rust.add.repository")
        .unwrap_or_default()
        .trim()
        .to_owned();
    if phabricator && !typed.is_empty() {
        // The Rust form's own field.
        return Err(PageError::Fallback(
            "the form's errors in the Phabricator style",
        ));
    }
    let submitted = |error: &str, required: bool| Submitted {
        diff: form.diff.clone().unwrap_or_default(),
        repository_phid: form.repository_phid.clone(),
        error: error.to_owned(),
        required,
    };
    if phabricator && form.diff.as_deref().unwrap_or_default().is_empty() {
        // PHP's form with its error, before anything is written.
        let submitted = submitted(EMPTY_DIFF, true);
        let page = phabricator_page(state, viewer, headers, (revision, Some(submitted))).await?;
        return Ok(crate::style::unwritten(page));
    }
    if !typed.is_empty() {
        // The Rust form's repository: shown, not written.
        let (error, adding) = match find_repository(state, viewer, &typed).await? {
            Some(phid) => {
                form.repository_phid = Some(phid);
                (None, String::new())
            }
            None => (
                Some(format!("No repository you can see is named {typed}.")),
                typed,
            ),
        };
        let page = page(
            state,
            viewer,
            (revision, &uri),
            form,
            (false, error, adding),
        )
        .await?;
        return Ok(Page(page).into_response());
    }
    let diff = form.diff.clone().unwrap_or_default();
    if diff.is_empty() {
        let page = page(
            state,
            viewer,
            (revision, &uri),
            form,
            (false, Some(EMPTY_DIFF.to_owned()), String::new()),
        )
        .await?;
        return Ok(Page(page).into_response());
    }
    if let Some(bytes) = bytes {
        if !typed.is_empty() {
            return Err(PageError::Fallback("uploaded diffs which aren't UTF-8"));
        }
        // Only the diff PHP saves: its forms again would show the bytes.
        let Ok(id) = create_diff_from_bytes(state, viewer, (&bytes, &form)).await? else {
            return Err(PageError::Fallback("uploaded diffs which aren't UTF-8"));
        };
        let path = match revision {
            Some(revision) => format!("/differential/diff/{id}/?revisionID={}", revision.id),
            None => format!("/differential/diff/{id}/"),
        };
        return Ok(request.redirect(state.config(), &path));
    }
    let id = match create_diff(state, viewer, (&diff, &form)).await? {
        Ok(id) => id,
        // The validation error of the view policy: PHP's form again.
        Err(error) if phabricator => {
            let submitted = submitted(&error, false);
            let page =
                phabricator_page(state, viewer, headers, (revision, Some(submitted))).await?;
            return Ok(crate::style::unwritten(page));
        }
        // The same error on the modern form, nothing written.
        Err(error) => {
            let page = page(
                state,
                viewer,
                (revision, &uri),
                form,
                (false, Some(error), String::new()),
            )
            .await?;
            return Ok(crate::style::unwritten(Page(page).into_response()));
        }
    };
    let path = match revision {
        Some(revision) => format!("/differential/diff/{id}/?revisionID={}", revision.id),
        None => format!("/differential/diff/{id}/"),
    };
    Ok(request.redirect(state.config(), &path))
}

/// `GET|POST /differential/diff/create/`.
pub(crate) async fn create<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: crate::style::Style,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer
        .require_application(state, application::DIFFERENTIAL)
        .await?;
    let (request, upload) = read_request((method, uri), &headers, &body)?;
    respond(state, &viewer, (None, style), (request, &headers, upload)).await
}

/// `GET|POST /differential/revision/update/{revisionID}/`.
#[expect(clippy::too_many_arguments, reason = "the request's extractors")]
pub(crate) async fn update<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: crate::style::Style,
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
    let revision = editable_revision(state, &viewer, &id).await?;
    let (request, upload) = read_request((method, uri), &headers, &body)?;
    respond(
        state,
        &viewer,
        (Some(&revision), style),
        (request, &headers, upload),
    )
    .await
}

/// PHP's routes of the form.
pub(crate) fn routes<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route(
            "/differential/diff/create/",
            routing::get(create::<S>).post(create::<S>),
        )
        .route(
            "/differential/revision/update/{id}/",
            routing::get(update::<S>).post(update::<S>),
        )
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderValue, header};

    use super::*;

    fn post(body: &str) -> LoginRequest {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        LoginRequest::new(
            Method::POST,
            Uri::from_static("/differential/diff/create/"),
            headers,
            &Bytes::from(body.to_owned()),
        )
    }

    #[test]
    fn the_first_repository_token_is_read() {
        let first = |body: &str| first_token(&post(body), REPOSITORY_KEY).ok();
        assert_eq!(first(""), Some(None));
        assert_eq!(
            first("differential%3Arepository%5B%5D=PHID-REPO-a&differential%3Arepository%5B%5D=b"),
            Some(Some("PHID-REPO-a".to_owned()))
        );
        assert_eq!(
            first("differential%3Arepository%5B0%5D="),
            Some(Some(String::new()))
        );
        // PHP's array keeps the last value in the first place.
        assert_eq!(
            first("differential%3Arepository%5B0%5D=a&differential%3Arepository%5B0%5D=b"),
            None
        );
    }
}
