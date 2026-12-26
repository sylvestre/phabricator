//! The edit form of identities (`/diffusion/identity/edit/<id>/`,
//! `DiffusionIdentityEditController`, the form of
//! `PhabricatorRepositoryIdentityEditEngine`): who the identity is assigned
//! to, written by the Rust identity editor
//! ([`phab_app_diffusion::identity_edit`]) with a web content source.
//!
//! PHP's form has one field, the single-value tokenizer
//! `manuallySetUserPHID` ("Assigned To"), whose first value is the
//! assignee: a user, `unassigned()` ("Explicitly Unassigned"), or none.
//! The Rust form posts the same field as a list (`getStrList()`), so the
//! replay of a post Rust leaves to PHP is a PHP form post.
//!
//! Left to PHP (`421`, before writing): forms with parameters and the
//! other edit actions, workflow (Ajax)
//! requests, invalid CSRF tokens, posts which aren't edit form posts,
//! assignees named by a username no user has or several assignees,
//! names in other encodings, and assignees who are not users (PHP's
//! validation error). An edit without effect is saved all the same. A
//! username is resolved to its user, as PHP's parameter type does.
//!
//! The Rust form offers the current assignee, "Explicitly Unassigned" and
//! none as choices, and a `rust.add.manuallySetUserPHID` input: a post with
//! a name typed there shows the form again with that user chosen.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_diffusion::identity_edit::{self, UNASSIGNED};
use phab_core::Phid;
use phab_db::editor::WEB_SOURCE;
use phab_db::rows;
use serde_json::Map;

use super::APPLICATION;
use crate::error::PageError;
use crate::harbormaster::{self, Scope};
use crate::login::request::LoginRequest;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;
use crate::{actions, project_edit, revision_edit, web_edit};

/// The edit engine (`ENGINECONST`), for the submit cookie.
const ENGINE_KEY: &str = "repository.identity";
/// The field's key.
const FIELD: &str = "manuallySetUserPHID";

/// A choice of the form: its value and label.
pub(crate) struct Choice {
    value: String,
    label: String,
    checked: bool,
}

#[derive(Template)]
#[template(path = "diffusion_identity_edit.html")]
pub(crate) struct EditPage {
    shell: Shell,
    heading: String,
    action: String,
    error: Option<String>,
    choices: Vec<Choice>,
    adding: String,
    cancel: String,
    submit: &'static str,
}

/// The identity `id`: its name and assignee.
async fn load<S: WebState>(state: &S, id: i64) -> Result<(String, Option<String>), PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT identityNameRaw, identityNameEncoding, manuallySetUserPHID FROM {} WHERE id = ?",
        database.table("repository", "repository_identity")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(id)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .ok_or(PageError::NotFound)?;
    let raw: Vec<u8> =
        phab_db::sqlx::Row::try_get(&row, "identityNameRaw").map_err(phab_db::DbError::from)?;
    let encoding = rows::opt_text(&row, "identityNameEncoding")?;
    let (Ok(name), Some("utf8")) = (String::from_utf8(raw), encoding.as_deref()) else {
        return Err(PageError::Fallback("an identity in another encoding"));
    };
    let manual = rows::opt_text(&row, "manuallySetUserPHID")?.filter(|phid| !phid.is_empty());
    Ok((name, manual))
}

/// The assignee of a post: the first value of the field, which must be a
/// PHID or `unassigned()`.
fn posted_assignee(request: &LoginRequest) -> Result<Option<String>, PageError> {
    let values = revision_edit::list(request, FIELD);
    match values.as_slice() {
        [] => Ok(None),
        [value] if value == UNASSIGNED || value.starts_with("PHID-") => Ok(Some(value.clone())),
        [_] => Err(PageError::Fallback("assignees named by username")),
        _ => Err(PageError::Fallback("several assignees")),
    }
}

/// [`posted_assignee()`], a username resolved to its user's PHID as
/// `PhabricatorUserPHIDResolver` does (ASCII names, case ignored); a name
/// no user has stays the name, which PHP refuses (left to PHP).
async fn resolved_assignee<S: WebState>(
    state: &S,
    request: &LoginRequest,
) -> Result<Option<String>, PageError> {
    let values = revision_edit::list(request, FIELD);
    let [name] = values.as_slice() else {
        return posted_assignee(request);
    };
    if name == UNASSIGNED || name.starts_with("PHID-") {
        return posted_assignee(request);
    }
    if !name.is_ascii() {
        return Err(PageError::Fallback("assignees named by username"));
    }
    let database = state.database();
    let sql = format!(
        "SELECT phid FROM {} WHERE LOWER(userName) = ?",
        database.table("user", "user")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(name.to_ascii_lowercase())
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    match row {
        Some(row) => Ok(Some(rows::text(&row, "phid")?)),
        None => Err(PageError::Fallback(
            "assignees named by usernames no user has",
        )),
    }
}

/// The modern form of identity `identity` (its ID and name), or of a new
/// one (`None`).
async fn page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (identity, uri): (Option<(i64, &str)>, &Uri),
    (current, chosen): (Option<&str>, Option<&str>),
    (error, adding): (Option<String>, String),
) -> Result<EditPage, PageError> {
    let users: Vec<Phid> = [current, chosen]
        .into_iter()
        .flatten()
        .filter(|phid| *phid != UNASSIGNED)
        .map(Phid::new)
        .collect();
    let handles = harbormaster::load_handles(state, &Scope::new(state, viewer), &users).await?;
    let mut choices: Vec<Choice> = Vec::new();
    for phid in [current, chosen].into_iter().flatten() {
        if phid == UNASSIGNED || choices.iter().any(|choice| choice.value == phid) {
            continue;
        }
        choices.push(Choice {
            value: phid.to_owned(),
            label: harbormaster::handle(&handles, &Phid::new(phid))
                .full_name
                .clone(),
            checked: chosen == Some(phid),
        });
    }
    choices.push(Choice {
        value: UNASSIGNED.to_owned(),
        label: "Explicitly Unassigned".to_owned(),
        checked: chosen == Some(UNASSIGNED),
    });
    choices.push(Choice {
        value: String::new(),
        label: "None".to_owned(),
        checked: chosen.is_none(),
    });
    // `getObjectEditTitleText()`, or `getObjectCreateTitleText()`.
    let (heading, action, cancel, submit) = match identity {
        Some((id, name)) => (
            format!("Edit Identity: {name}"),
            format!("/diffusion/identity/edit/{id}/"),
            format!("/diffusion/identity/view/{id}/"),
            "Save Changes",
        ),
        None => (
            "Create Identity".to_owned(),
            "/diffusion/identity/edit/".to_owned(),
            "/diffusion/identity/".to_owned(),
            "Create Identity",
        ),
    };
    let path = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(EditPage {
        shell: Shell::for_user(state.config(), viewer, &heading, path),
        heading,
        action,
        error,
        choices,
        adding,
        cancel,
        submit,
    })
}

/// The user named in the `rust.add.*` input.
async fn typed_user<S: WebState>(
    state: &S,
    viewer: &WebUser,
    typed: &str,
) -> Result<Option<String>, PageError> {
    let names = actions::names(typed);
    match names.as_slice() {
        [] => Ok(None),
        [name] if !name.is_project => Ok(actions::resolve(state, viewer, &names)
            .await?
            .first()
            .map(|(phid, _)| phid.to_string())),
        _ => Err(PageError::Invalid(
            "An identity is assigned to one user.".to_owned(),
        )),
    }
}

/// The form of identity `identity` again, with the error of an assignee
/// `phid` which isn't a user (current assignee `current`): nothing written.
async fn not_a_user<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    identity: (i64, &str),
    (current, phid): (Option<&str>, &str),
) -> Result<Response, PageError> {
    let error = format!("User \"{phid}\" is not a valid user.");
    let uri = &request.uri;
    if Style::from_headers(request.headers()) != Style::Phabricator {
        let page = page(
            state,
            viewer,
            (Some(identity), uri),
            (current, Some(phid)),
            (Some(error), String::new()),
        )
        .await?;
        return Ok(crate::style::unwritten(Page(page).into_response()));
    }
    let form = Shown {
        identity: Some(identity),
        value: vec![phid.to_owned()],
        initial: revision_edit::list(request, &format!("{FIELD}.initial")),
        errors: vec![error],
    };
    let response = render_phabricator(state, viewer, (request, uri.path()), form).await?;
    Ok(crate::style::unwritten(response))
}

/// `GET|POST /diffusion/identity/edit/{id}/`.
pub(crate) async fn edit<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    super::require_login_at(&viewer, &id)?;
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    if uri.query().is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("edit forms with parameters"));
    }
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(PageError::NotFound);
    }
    let id: i64 = id
        .parse()
        .map_err(|_| PageError::Fallback("unusual identity IDs"))?;
    let (name, current) = load(state, id).await?;
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    let phabricator = Style::from_headers(request.headers()) == Style::Phabricator;
    if !request.is_post() && phabricator {
        if let Some(reason) = crate::phui::page::unsupported_request(uri.query()) {
            return Err(PageError::Fallback(reason));
        }
        let value: Vec<String> = current.iter().cloned().collect();
        let form = Shown {
            identity: Some((id, &name)),
            initial: value.clone(),
            value,
            errors: Vec::new(),
        };
        return render_phabricator(state, &viewer, (&request, uri.path()), form).await;
    }
    if !request.is_post() {
        let page = page(
            state,
            &viewer,
            (Some((id, &name)), &uri),
            (current.as_deref(), current.as_deref()),
            (None, String::new()),
        )
        .await?;
        return Ok(Page(page).into_response());
    }
    web_edit::check_form_post(state, &viewer, &request)?;
    if !request.bool("editEngine") {
        // PHP shows the form again.
        return Err(PageError::Fallback("posts which aren't edit form posts"));
    }
    let typed = request
        .str(&format!("rust.add.{FIELD}"))
        .unwrap_or_default()
        .to_owned();
    if !typed.trim().is_empty() {
        // The Rust form's choice of a user: shown, not written.
        let posted = posted_assignee(&request).ok().flatten();
        let (chosen, error, adding) = match typed_user(state, &viewer, &typed).await {
            Ok(Some(user)) => (Some(user), None, String::new()),
            Ok(None) => (posted, None, String::new()),
            Err(PageError::Invalid(message)) => (posted, Some(message), typed),
            Err(error) => return Err(error),
        };
        let page = page(
            state,
            &viewer,
            (Some((id, &name)), &uri),
            (current.as_deref(), chosen.as_deref()),
            (error, adding),
        )
        .await?;
        return Ok(Page(page).into_response());
    }
    let assignee = resolved_assignee(state, &request).await?;
    if let Some(phid) = assignee.as_deref().filter(|phid| {
        *phid != UNASSIGNED && Some(*phid) != current.as_deref().filter(|old| !old.is_empty())
    }) && !identity_edit::is_user(state.database(), phid).await?
    {
        // `PhabricatorRepositoryIdentityAssignTransaction`'s error: the
        // form again, nothing written.
        let identity = (id, name.as_str());
        let shown = (current.as_deref(), phid);
        return not_a_user(state, &viewer, &request, identity, shown).await;
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let context = web_edit::context(state);
    let api = web_edit::request(state, &context, &viewer, Map::new());
    identity_edit::assign(&api, id, assignee, WEB_SOURCE)
        .await
        .map_err(project_edit::method_error)?;
    // `newEditResponse()`.
    let mut request = request;
    request.set_submit_cookie(state.config(), ENGINE_KEY, state.now());
    Ok(request.redirect(state.config(), &format!("/diffusion/identity/view/{id}/")))
}

/// `GET|POST /diffusion/identity/edit/`: the creation form of identities
/// in the Phabricator style, and its post. PHP's editor can't save an
/// identity without a name: a post whose assignee is a user, none or
/// `unassigned()` raises its query exception (nothing is written), one
/// whose assignee isn't a user shows the form again with the validation
/// error, in either style (the modern form also chooses a user typed in
/// "Another user" first, as on edits). Assignees named by username,
/// several assignees, posts which aren't edit form posts, query strings
/// and workflow requests go to PHP.
pub(crate) async fn create<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    if let Some(reason) = crate::phui::page::unsupported_request(uri.query()) {
        return Err(PageError::Fallback(reason));
    }
    if uri.query().is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("edit forms with parameters"));
    }
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    if request.exists("__ajax__") || request.exists("__wflow__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    let phabricator = Style::from_headers(request.headers()) == Style::Phabricator;
    if !request.is_post() && !phabricator {
        let page = page(
            state,
            &viewer,
            (None, &uri),
            (None, None),
            (None, String::new()),
        )
        .await?;
        return Ok(Page(page).into_response());
    }
    if !request.is_post() {
        let form = Shown {
            identity: None,
            value: Vec::new(),
            initial: Vec::new(),
            errors: Vec::new(),
        };
        return render_phabricator(state, &viewer, (&request, uri.path()), form).await;
    }
    web_edit::check_form_post(state, &viewer, &request)?;
    if !request.bool("editEngine") {
        return Err(PageError::Fallback("posts which aren't edit form posts"));
    }
    if !phabricator {
        let typed = request
            .str(&format!("rust.add.{FIELD}"))
            .unwrap_or_default()
            .to_owned();
        if !typed.trim().is_empty() {
            // The Rust form's choice of a user: shown, not written.
            let posted = posted_assignee(&request).ok().flatten();
            let (chosen, error, adding) = match typed_user(state, &viewer, &typed).await {
                Ok(Some(user)) => (Some(user), None, String::new()),
                Ok(None) => (posted, None, String::new()),
                Err(PageError::Invalid(message)) => (posted, Some(message), typed),
                Err(error) => return Err(error),
            };
            let shown = (None, chosen.as_deref());
            let page = page(state, &viewer, (None, &uri), shown, (error, adding)).await?;
            return Ok(Page(page).into_response());
        }
    }
    let assignee = resolved_assignee(state, &request).await?;
    if let Some(phid) = assignee.as_deref().filter(|phid| *phid != UNASSIGNED)
        && !identity_edit::is_user(state.database(), phid).await?
    {
        if !phabricator {
            let error = Some(format!("User \"{phid}\" is not a valid user."));
            let shown = (None, Some(phid));
            let page = page(state, &viewer, (None, &uri), shown, (error, String::new())).await?;
            return Ok(crate::style::unwritten(Page(page).into_response()));
        }
        let form = Shown {
            identity: None,
            value: vec![phid.to_owned()],
            initial: revision_edit::list(&request, &format!("{FIELD}.initial")),
            errors: vec![format!("User \"{phid}\" is not a valid user.")],
        };
        let response = render_phabricator(state, &viewer, (&request, uri.path()), form).await?;
        return Ok(crate::style::unwritten(response));
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    // The identity's row can't be saved.
    Err(crate::error_pages::Unhandled::null_column(
        "authorPHID",
        crate::error_pages::Controller::new(&super::search::DIFFUSION, "/diffusion/"),
    ))
}

/// What the form shows in the Phabricator style: the identity's
/// assignee, or the one posted with PHP's validation error.
struct Shown<'a> {
    /// The identity and its name, `None` for a new one.
    identity: Option<(i64, &'a str)>,
    value: Vec<String>,
    /// The tokenizer's initial values (`<field>.initial[]`).
    initial: Vec<String>,
    errors: Vec<String>,
}

/// The form of `PhabricatorRepositoryIdentityEditEngine` in the
/// Phabricator style (`buildEditResponse()`, an engine which isn't
/// configurable): the "Assigned To" tokenizer, under the Diffusion, "Edit
/// Identity" and "Edit" crumbs.
async fn render_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (request, path): (&LoginRequest, &str),
    form: Shown<'_>,
) -> Result<Response, PageError> {
    use crate::phui::edit_page::{self, EditPage, with_error};
    use crate::phui::form::Control;
    use crate::phui::views::Crumb;

    let Shown {
        identity,
        value,
        initial,
        errors,
    } = form;
    if value.iter().any(|value| value == UNASSIGNED) {
        return Err(PageError::Fallback("the unassigned() token"));
    }
    let tokens = crate::revision_edit_page::tokens(state, viewer, &value).await?;
    let short = (!errors.is_empty()).then_some("Invalid");
    let (title, submit, cancel_uri) = match identity {
        Some((id, name)) => (
            format!("Edit Identity: {name}"),
            "Save Changes",
            format!("/diffusion/identity/view/{id}/"),
        ),
        None => (
            "Create Identity".to_owned(),
            "Create Identity",
            "/diffusion/identity/".to_owned(),
        ),
    };
    let controls = vec![
        with_error(
            Control::EditTokenizer {
                label: "Assigned To".to_owned(),
                name: FIELD.to_owned(),
                datasource: "DiffusionIdentityAssigneeDatasource".to_owned(),
                placeholder: "Type a username or function...".to_owned(),
                tokens,
                limit: Some(1),
                initial,
            },
            short,
        ),
        Control::SubmitCancel {
            value: submit.to_owned(),
            cancel_uri: cancel_uri.clone(),
        },
    ];
    let diffusion = &super::search::DIFFUSION;
    let crumb = |name: &str, href: Option<String>| Crumb {
        name: name.to_owned(),
        href,
        icon: None,
    };
    let mut crumbs = vec![Crumb {
        name: diffusion.name.to_owned(),
        href: Some("/diffusion/".to_owned()),
        icon: Some(diffusion.icon.to_owned()),
    }];
    if identity.is_some() {
        crumbs.push(crumb("Edit Identity", Some(cancel_uri)));
        crumbs.push(crumb("Edit", None));
    } else {
        crumbs.push(crumb("Create Identity", None));
    }
    let edit = EditPage {
        title,
        application: diffusion,
        required: &[],
        crumbs,
        application_menu: Vec::new(),
        configure: None,
        action: path.to_owned(),
        hidden: Vec::new(),
        controls,
        errors,
    };
    edit_page::render(state, viewer, request.headers(), edit).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderMap;

    fn post(body: &str) -> LoginRequest {
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::CONTENT_TYPE,
            axum::http::HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        LoginRequest::new(
            Method::POST,
            Uri::from_static("/diffusion/identity/edit/1/"),
            headers,
            &Bytes::from(body.to_owned()),
        )
    }

    #[test]
    fn reads_the_assignee_like_php() {
        assert_eq!(
            posted_assignee(&post("manuallySetUserPHID=")).unwrap(),
            None
        );
        assert_eq!(posted_assignee(&post("")).unwrap(), None);
        assert_eq!(
            posted_assignee(&post("manuallySetUserPHID%5B%5D=PHID-USER-a")).unwrap(),
            Some("PHID-USER-a".to_owned())
        );
        assert_eq!(
            posted_assignee(&post("manuallySetUserPHID=unassigned%28%29")).unwrap(),
            Some(UNASSIGNED.to_owned())
        );
        assert!(posted_assignee(&post("manuallySetUserPHID=alice")).is_err());
        assert!(posted_assignee(&post("manuallySetUserPHID=PHID-USER-a,PHID-USER-b")).is_err());
    }
}
