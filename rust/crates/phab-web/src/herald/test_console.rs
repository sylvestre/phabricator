//! `/herald/test/` (`HeraldTestConsoleController`): the object form, the
//! choice of event for the object, and the dry run of the rules against
//! a revision ([`phab_app_differential::edit::herald_dry_run()`]) or a
//! Herald rule ([`phab_app_herald::editor::rule_dry_run()`], when no rule
//! is about rules), which writes a transcript and goes to it. In the
//! Phabricator style, objects no adapter tests (projects, users,
//! repositories, files, buildables, panels: `isTestAdapterForObject()`)
//! get PHP's "There are no available Herald events for this object.";
//! commits, calendar events and names Rust doesn't look up are left to
//! PHP, but commits of callsigns no repository has, which aren't objects.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_differential::storage;
use phab_conduit::MethodError;
use phab_remarkup::Mode;
use serde_json::Map;

use super::APPLICATION;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::{UsersOnly, WebUser};
use crate::web_edit;

/// The instructions of the test console, in Remarkup.
const TEST_INSTRUCTIONS: &str = "Enter an object to test rules for, like a Diffusion commit (e.g., \
                                 `rX123`) or a Differential revision (e.g., `D123`). You will be \
                                 shown the results of a dry run on the object.";

#[derive(Template)]
#[template(path = "herald_test.html")]
pub(crate) struct TestConsolePage {
    shell: Shell,
    instructions_html: String,
    errors: Vec<&'static str>,
    name_error: Option<&'static str>,
    object_name: String,
    /// The event to choose, once the object is known: its name and test
    /// description.
    adapter: Option<(&'static str, &'static str)>,
}

/// The revision ID of a monogram like `D123`
/// (`DifferentialRevisionPHIDType`); other names are left to PHP.
fn revision_id(name: &str) -> Option<i64> {
    let digits = name.strip_prefix('D')?;
    (digits.starts_with(|first: char| ('1'..='9').contains(&first))
        && digits.bytes().all(|byte| byte.is_ascii_digit()))
    .then(|| digits.parse().ok())
    .flatten()
}

/// Whether `name` is a commit of a repository callsign no repository has
/// (`rXYZ123`, `rXYZ:123`, which `PhabricatorRepositoryCommitPHIDType`
/// reads, and no other type): no object.
async fn is_commit_of_no_repository<S: WebState>(state: &S, name: &str) -> Result<bool, PageError> {
    let Some(rest) = name.strip_prefix('r') else {
        return Ok(false);
    };
    let callsign_length = rest.bytes().take_while(u8::is_ascii_uppercase).count();
    let (callsign, number) = rest.split_at(callsign_length);
    let number = number.strip_prefix(':').unwrap_or(number);
    if callsign.is_empty()
        || !number.starts_with(|first: char| ('1'..='9').contains(&first))
        || !number.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Ok(false);
    }
    let database = state.database();
    let sql = format!(
        "SELECT COUNT(*) AS count FROM {} WHERE callsign = ?",
        database.table("repository", "repository")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(callsign)
        .fetch_one(database.pool())
        .await
        .map_err(crate::inline_edit::database_error)?;
    Ok(phab_db::rows::int(&row, "count")? == 0)
}

/// Whether the viewer sees revision `id`.
async fn sees_revision<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
) -> Result<bool, PageError> {
    let revisions = storage::load_revisions_by_id(state.database(), &[id]).await?;
    Ok(!storage::visible_revisions(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        revisions,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?
    .is_empty())
}

/// What the console shows in the Phabricator style.
enum Shown {
    /// The object form before a post.
    Initial,
    /// The object form again, with the name posted and its error.
    Errors(String, Form),
    /// The choice of event for the object, with the object name posted
    /// as it is.
    Adapter(String, Event),
}

/// The events (`HeraldAdapter::isTestAdapterForObject()`) of the object
/// of a post.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Event {
    /// A revision: "Differential Revisions".
    Revision,
    /// A Herald rule: "Herald Rules".
    Rule,
    /// A commit: "Commits".
    Commit,
    /// An object no adapter tests.
    None,
}

impl Event {
    /// The adapter's key, `getAdapterContentName()` and
    /// `getAdapterTestDescription()`.
    fn adapter(self) -> Option<(&'static str, &'static str, &'static str)> {
        match self {
            Self::Revision => Some((
                "differential",
                "Differential Revisions",
                "Test rules which run when a revision is created or updated.",
            )),
            Self::Rule => Some((
                RULE_ADAPTER,
                "Herald Rules",
                "Test rules which run when another Herald rule is created or updated.",
            )),
            Self::Commit => Some((
                COMMIT_ADAPTER,
                "Commits",
                "Test rules which run after a commit is discovered and imported.",
            )),
            Self::None => None,
        }
    }
}

/// `HeraldRuleAdapter`'s key.
const RULE_ADAPTER: &str = "HeraldRuleAdapter";

/// `HeraldCommitAdapter`'s key.
const COMMIT_ADAPTER: &str = "commit";

/// Whether `name` is a commit named by its repository's ID and its full
/// hash (`R12:<40 hex digits>`), which only
/// `PhabricatorRepositoryCommitPHIDType` reads and which names at most one
/// commit; the other spellings of commits are left to PHP.
fn is_full_commit_name(name: &str) -> bool {
    let Some((repository, hash)) = name
        .strip_prefix('R')
        .and_then(|rest| rest.split_once(':'))
    else {
        return false;
    };
    repository.starts_with(|first: char| ('1'..='9').contains(&first))
        && repository.len() < 10
        && repository.bytes().all(|byte| byte.is_ascii_digit())
        && hash.len() == 40
        && hash
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// The event choice of a commit named `name` ([`is_full_commit_name()`]):
/// the form again when the viewer sees no such commit
/// (`PhabricatorObjectQuery`, which needs Diffusion), the commit adapter's
/// event else. Commits of Mercurial repositories, and the dry run once the
/// event is chosen, are left to PHP.
async fn commit_form<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    name: &str,
) -> Result<Form, PageError> {
    let diffusion = viewer
        .can_see_applications(state, &["PhabricatorDiffusionApplication"])
        .await?;
    if diffusion.first() != Some(&true) {
        return Err(PageError::Fallback(
            "commits of viewers who can't use Diffusion",
        ));
    }
    let commits = phab_app_differential::commit::load_visible_by_identifiers(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        &[name.to_owned()],
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    let Some(commit) = commits.get(name) else {
        return Ok(Form::NameInvalid);
    };
    if commit.repository.vcs != "git" {
        return Err(PageError::Fallback("Mercurial repositories"));
    }
    // `isset($can_select[$adapter_key])`: only the commit adapter runs.
    if request.str("adapter") == Some(COMMIT_ADAPTER) {
        return Err(PageError::Fallback("dry runs of commits"));
    }
    Ok(Form::Adapter(Event::Commit))
}

/// `/herald/test/` in the Phabricator style: the form asking for an
/// object (`loadTestObject()`), with the errors of a post, or the choice
/// of event once the object is known (`loadAdapter()`), in a box under
/// the "Test Console" header, with Herald's application menu. Query
/// strings go to PHP.
#[expect(
    clippy::too_many_lines,
    reason = "the object and event forms, with their errors, in PHP's markup"
)]
async fn phabricator_console<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    uri: &Uri,
    shown: Shown,
) -> Result<Response, PageError> {
    use crate::phui::form::Control;
    use crate::phui::page::{self, Chrome};
    use crate::phui::views::{Crumb, Header, ObjectBox};

    if uri.query().is_some() {
        return Err(PageError::Fallback("posts and query parameters"));
    }
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = crate::phui::Resources::new(0);
    let (controls, hidden, errors) = match shown {
        Shown::Adapter(name, event) => (
            match event.adapter() {
                // One adapter tests each object Rust tests.
                Some((key, label, description)) => vec![
                    Control::Radio {
                        label: "Event".to_owned(),
                        name: "adapter".to_owned(),
                        value: key.to_owned(),
                        buttons: vec![(
                            key.to_owned(),
                            crate::phui::form::CheckboxLabel::Text(label.to_owned()),
                            String::new(),
                            Some(description.to_owned()),
                        )],
                    },
                    Control::Submit {
                        value: "Run Test".to_owned(),
                    },
                ],
                // `appendRemarkupInstructions()` of "//There are no
                // available Herald events for this object.//", and a
                // submit control with no value: the cancel button alone.
                None => vec![
                    Control::Instructions(
                        "<p><em>There are no available Herald events for this object.</em></p>"
                            .to_owned(),
                    ),
                    Control::SubmitCancel {
                        value: String::new(),
                        cancel_uri: "/herald/".to_owned(),
                    },
                ],
            },
            Some(name),
            Vec::new(),
        ),
        shown => {
            let (value, error, errors) = match shown {
                Shown::Errors(name, Form::NameRequired) => (
                    Some(name),
                    Some("Required"),
                    vec!["An object name is required.".to_owned()],
                ),
                Shown::Errors(name, _) => (
                    Some(name),
                    Some("Invalid"),
                    vec!["No object exists with that name.".to_owned()],
                ),
                _ => (None, None, Vec::new()),
            };
            let text = Control::EditText {
                label: "Object Name".to_owned(),
                name: "object_name".to_owned(),
                value,
                required: error.is_none(),
                caption: None,
            };
            let text = match error {
                Some(error) => Control::Error(Box::new(text), error.to_owned()),
                None => text,
            };
            (
                vec![
                    // `appendRemarkupInstructions()` of the instructions (the
                    // control wraps them in `phabricator-remarkup`).
                    Control::Instructions(
                        "<p>Enter an object to test rules for, like a \
                         Diffusion commit (e.g., <tt class=\"remarkup-monospaced\">rX123</tt>) \
                         or a Differential revision (e.g., <tt \
                         class=\"remarkup-monospaced\">D123</tt>). You will be shown the \
                         results of a dry run on the object.</p>"
                            .to_owned(),
                    ),
                    text,
                    Control::Submit {
                        value: "Continue".to_owned(),
                    },
                ],
                None,
                errors,
            )
        }
    };
    let csrf_token = viewer.csrf_token.clone();
    let user_name = viewer.user.user_name.clone();
    let mut form_box = ObjectBox::new();
    form_box.validation_errors = errors;
    form_box.children = Box::new(move |resources: &mut crate::phui::Resources| {
        let hidden: Vec<(&str, &str)> = hidden
            .as_deref()
            .map(|name| ("object_name", name))
            .into_iter()
            .collect();
        crate::phui::form::form_view_with(
            resources,
            &csrf_token,
            &user_name,
            None,
            &hidden,
            &controls,
        )
    });
    // `PHUITwoColumnView` renders its footer, then its header.
    let footer = form_box.render(&mut resources);
    let header = Header {
        icon: Some("fa-desktop".to_owned()),
        ..Header::new("Test Console".to_owned())
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column_footer(&mut resources, &header, &footer);
    let page = page::Page {
        title: "Test Console".to_owned(),
        application: &super::search::HERALD,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: "Herald".to_owned(),
                href: Some("/herald/".to_owned()),
                icon: Some(super::search::HERALD.icon.to_owned()),
            },
            Crumb {
                name: "Test Console".to_owned(),
                href: None,
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: None,
        // `HeraldController` builds Herald's menu.
        application_menu: super::search::ENGINE.navigation(None),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, state.config(), &page, &body, headers)?;
    Ok(page::html_response(
        state.config(),
        headers,
        state.now(),
        html,
    ))
}

/// `GET|POST /herald/test/`.
pub(crate) async fn test_console<S: WebState>(
    State(state): State<Arc<S>>,
    UsersOnly(viewer): UsersOnly,
    style: Style,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    viewer.require_application(&*state, APPLICATION).await?;
    let state = state.as_ref();
    if style == Style::Phabricator {
        if uri.query().is_some() {
            return Err(PageError::Fallback("posts and query parameters"));
        }
        let request = LoginRequest::new(method, uri.clone(), headers.clone(), &body);
        // `isFormPost()`: anything else shows the object form.
        let shown = if request.is_post() {
            let raw = request.str("object_name").unwrap_or_default().to_owned();
            match post(state, &viewer, request, true).await? {
                Posted::DryRun(response) => return Ok(response),
                Posted::Form {
                    form: Form::Adapter(event),
                    ..
                } => Shown::Adapter(raw, event),
                Posted::Form { name, form } => Shown::Errors(name, form),
            }
        } else {
            Shown::Initial
        };
        return phabricator_console(state, &viewer, &headers, &uri, shown).await;
    }
    let markup =
        crate::remarkup::render(state, &viewer.user.viewer(), TEST_INSTRUCTIONS, Mode::Html)
            .await?;
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    let mut page = TestConsolePage {
        shell: Shell::for_user(state.config(), &viewer, "Test Console", current),
        instructions_html: String::from_utf8_lossy(markup.as_bytes()).into_owned(),
        errors: Vec::new(),
        name_error: None,
        object_name: String::new(),
        adapter: None,
    };
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    if !request.is_post() {
        return Ok(Page(page).into_response());
    }
    match post(state, &viewer, request, false).await? {
        Posted::DryRun(response) => Ok(response),
        Posted::Form { name, form } => {
            page.object_name = name;
            match form {
                Form::NameRequired => {
                    page.name_error = Some("Required");
                    page.errors.push("An object name is required.");
                }
                Form::NameInvalid => {
                    page.name_error = Some("Invalid");
                    page.errors.push("No object exists with that name.");
                }
                Form::Adapter(_) => {
                    page.adapter = Some((
                        "Differential Revisions",
                        "Test rules which run when a revision is created or updated.",
                    ));
                }
            }
            Ok(Page(page).into_response())
        }
    }
}

/// What a post of the console shows again.
enum Form {
    /// "An object name is required."
    NameRequired,
    /// "No object exists with that name."
    NameInvalid,
    /// The choice of event for the object.
    Adapter(Event),
}

/// The answer to a post of the console: the dry run's redirect, or the
/// form again with the object name posted.
enum Posted {
    DryRun(Response),
    Form { name: String, form: Form },
}

/// A post of the console (`isFormPost()`): the object, then the event,
/// then the dry run. Without `phabricator` (the modern style), objects
/// other than revisions go to PHP.
async fn post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: LoginRequest,
    phabricator: bool,
) -> Result<Posted, PageError> {
    web_edit::check_form_post(state, viewer, &request)?;
    let name = request
        .str("object_name")
        .unwrap_or_default()
        .trim_matches([' ', '\t', '\n', '\r', '\0', '\x0B'])
        .to_owned();
    let form = |form: Form| Posted::Form {
        name: name.clone(),
        form,
    };
    // `if (!$v_name)`: "0" is no name either.
    if !phab_core::php::is_truthy_str(&name) {
        return Ok(form(Form::NameRequired));
    }
    let Some(id) = revision_id(&name) else {
        if is_commit_of_no_repository(state, &name).await? {
            return Ok(form(Form::NameInvalid));
        }
        if phabricator && is_full_commit_name(&name) {
            return Ok(form(commit_form(state, viewer, &request, &name).await?));
        }
        if !phabricator {
            return Err(PageError::Fallback("objects other than revisions"));
        }
        return other_object(state, viewer, request, &name)
            .await
            .map(|posted| posted.unwrap_or_else(&form));
    };
    if !sees_revision(state, viewer, id).await? {
        return Ok(form(Form::NameInvalid));
    }
    // Only the revision adapter tests revisions.
    if request.str("adapter") != Some("differential") {
        return Ok(form(Form::Adapter(Event::Revision)));
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let context = web_edit::context(state);
    let api = web_edit::request(state, &context, viewer, Map::new());
    let transcript = phab_app_differential::edit::herald_dry_run(&api, id)
        .await
        .map_err(|error| match error {
            MethodError::Unsupported(reason) => PageError::Fallback(reason),
            MethodError::Conduit { .. } => PageError::Fallback("dry runs PHP refuses"),
            MethodError::Internal(error) => {
                PageError::Internal(Box::new(std::io::Error::other(error)))
            }
        })?;
    Ok(Posted::DryRun(request.redirect(
        state.config(),
        &format!("/herald/transcript/{transcript}/"),
    )))
}

/// A post about an object other than a revision named `D<id>`: the form
/// again (`Err`) when the viewer sees no object of that name or the
/// object has no event or none was chosen, else the dry run's redirect.
async fn other_object<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: LoginRequest,
    name: &str,
) -> Result<Result<Posted, Form>, PageError> {
    let Some(phid) = crate::datasource::named_phid(state, viewer, name).await? else {
        return Ok(Err(Form::NameInvalid));
    };
    let event = match phid.phid_type().as_str() {
        "HRUL" => Event::Rule,
        // Projects, users, repositories, files, buildables and panels,
        // which no adapter tests.
        "PROJ" | "USER" | "REPO" | "FILE" | "HMBB" | "DSHP" => Event::None,
        // Revisions by another spelling, commits, calendar events, mail
        // and the rest.
        _ => return Err(PageError::Fallback("objects other than revisions")),
    };
    // `isset($can_select[$adapter_key])`: no other adapter tests the
    // object, so the form shows again.
    if event != Event::Rule || request.str("adapter") != Some(RULE_ADAPTER) {
        return Ok(Err(Form::Adapter(event)));
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let id = rule_id(state, &phid).await?;
    let context = web_edit::context(state);
    let api = web_edit::request(state, &context, viewer, Map::new());
    let transcript = phab_app_herald::editor::rule_dry_run(&api, (id, phid.as_str()))
        .await
        .map_err(|error| match error {
            MethodError::Unsupported(reason) => PageError::Fallback(reason),
            MethodError::Conduit { .. } => PageError::Fallback("dry runs PHP refuses"),
            MethodError::Internal(error) => {
                PageError::Internal(Box::new(std::io::Error::other(error)))
            }
        })?;
    Ok(Ok(Posted::DryRun(request.redirect(
        state.config(),
        &format!("/herald/transcript/{transcript}/"),
    ))))
}

/// The ID of rule `phid`.
async fn rule_id<S: WebState>(state: &S, phid: &phab_core::Phid) -> Result<i64, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id FROM {} WHERE phid = ?",
        database.table("herald", "herald_rule")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(phid.as_str())
        .fetch_one(database.pool())
        .await
        .map_err(crate::inline_edit::database_error)?;
    Ok(phab_db::rows::int(&row, "id")?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_full_commit_names_only() {
        let hash = "b1c2d3e4f5a6071829304a5b6c7d8e9f00112244";
        assert!(is_full_commit_name(&format!("R2:{hash}")));
        assert!(!is_full_commit_name(&format!("R0:{hash}")));
        assert!(!is_full_commit_name(&format!("R02:{hash}")));
        assert!(!is_full_commit_name(&format!("R2:{}", &hash[..39])));
        assert!(!is_full_commit_name(&format!("R2:{}", hash.to_uppercase())));
        assert!(!is_full_commit_name(&format!("rPAR{hash}")));
        assert!(!is_full_commit_name(&format!("R2{hash}")));
    }

    #[test]
    fn reads_revision_names_like_php() {
        assert_eq!(revision_id("D12"), Some(12));
        assert_eq!(revision_id("D0"), None);
        assert_eq!(revision_id("d12"), None);
        assert_eq!(revision_id("rX1"), None);
    }
}
