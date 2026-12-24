//! The forms of Spaces: `/spaces/edit/<id>/` (`PhabricatorSpacesEditController`)
//! and `/spaces/{activate|archive}/<id>/` (`PhabricatorSpacesArchiveController`),
//! applied as `PhabricatorSpacesNamespaceEditor` does with
//! `setContinueOnNoEffect(true)` and a web content source: the space row
//! saved with its new name or archived flag, the transactions, and the
//! publish task (the editor sends no mail, publishes no feed story and
//! runs no Herald rules). An edit without effect (the name unchanged)
//! saves the space all the same: its `dateModified`
//! and a publish task without transactions.
//!
//! The edit form posts the name, the description and both policies; Rust
//! saves renames and policy changes (`core:view-policy`,
//! `core:edit-policy`, after the name, as the controller orders them), of
//! spaces with global or custom policies: each new policy must keep its
//! capability for the viewer (`validatePolicyTransaction()`). It leaves
//! the rest to PHP (`421`, before writing): descriptions which embed
//! files (the revisions and commits a description references get mention
//! edges; spaces aren't subscribable, so mentioned users have no effect),
//! spaces with user or project
//! policies, new object policies and policies which don't exist or
//! exclude the viewer (PHP's validation errors), view policy changes
//! which scramble the secrets of attached files, names PHP refuses
//! (empty, too long), posts without a policy (PHP fails to save a null
//! one), posts with invalid CSRF tokens, workflow requests of the edit
//! form and read-only installs. Spaces the viewer can't edit get PHP's
//! policy exception. The archive and activate dialogs answer workflows
//! too ([`crate::workflow`]).
//!
//! Creating a space (`/spaces/create/`, `/spaces/edit/`): the form, with
//! the application's default policies, and its post, the space and its
//! `spaces:name`, `core:view-policy`, `core:edit-policy` and, for the first
//! space, `spaces:default` transactions (the empty description has no
//! effect); each policy must keep its capability for the viewer
//! (`validatePolicyTransaction()`). Viewers without "Can Create Spaces"
//! get PHP's policy exception. Descriptions get their mention edges and
//! file references. Left to PHP: descriptions with Windows newlines, names
//! PHP refuses, object policies, policies which don't exist or exclude the
//! viewer (PHP's validation errors), and what the edit form leaves to PHP.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_differential::edit::mentions::{self, Mentions, Origin};
use phab_conduit::MethodError;
use phab_conduit::edit::{Planned, Publication};
use phab_core::PhidType;
use phab_db::editor::WEB_SOURCE;
use phab_policy::Capability;
use serde_json::{Value, json};

use super::search_lists::SPACES;
use super::spaces::{APPLICATION, Space, allowed, load};
use crate::error::PageError;
use crate::harbormaster::method_error;
use crate::login::request::LoginRequest;
use crate::phui::Resources;
use crate::phui::form::Control;
use crate::phui::page::{self, Chrome};
use crate::phui::views::{Crumb, Header, ObjectBox};
use crate::policy_control::Policies;
use crate::project_edit::{self, PolicyField};
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;

/// `PhabricatorSpacesNamespacePHIDType::TYPECONST`.
const SPACE: PhidType = PhidType::new(*b"SPCE");

/// The byte length of `namespaceName` (`text255`).
const NAME_LENGTH: usize = 255;

/// The policies Rust shows and keeps (`getGlobalPolicies()`), with custom
/// ones.
const GLOBAL_POLICIES: [&str; 4] = ["public", "users", "admin", "no-one"];

/// Whether a space's policy is one the edit form keeps as Rust shows it.
fn is_shown(policy: &str) -> bool {
    GLOBAL_POLICIES.contains(&policy) || policy.starts_with("PHID-PLCY-")
}

/// Spaces as the chrome of its dialogs' pages, whose titles name no
/// application.
const SPACES_DIALOG: crate::phui::page::Application = crate::phui::page::Application {
    name: "",
    glyph: "",
    ..SPACES
};

/// `PhabricatorSpacesCapabilityCreateSpaces`, "admin" by default.
const CAN_CREATE: (&str, &str) = ("spaces.create", "admin");

/// `PhabricatorSpacesCapabilityDefaultView`, "users" by default.
const DEFAULT_VIEW: (&str, &str) = ("spaces.default.view", "users");

/// `PhabricatorSpacesCapabilityDefaultEdit`, "admin" by default.
const DEFAULT_EDIT: (&str, &str) = ("spaces.default.edit", "admin");

fn current(uri: &Uri) -> &str {
    uri.path_and_query().map_or("/", |path| path.as_str())
}

/// A transaction of the editor.
enum Change {
    /// `spaces:name`.
    Name(String),
    /// `spaces:description`.
    Description(String),
    /// `spaces:archive`.
    Archive(bool),
    /// `core:view-policy`.
    ViewPolicy(String),
    /// `core:edit-policy`.
    EditPolicy(String),
}

/// The space `id` the viewer may edit: PHP answers 404 for spaces the
/// viewer can't see, and a policy exception for those they can't edit.
async fn editable<S: WebState>(state: &S, viewer: &WebUser, id: &str) -> Result<Space, PageError> {
    viewer.require_application(state, APPLICATION).await?;
    let id = super::parse_id(id)?;
    let space = load(state.database(), &format!("WHERE id = {id}"))
        .await?
        .pop()
        .ok_or(PageError::NotFound)?;
    let spaces = [space];
    if !allowed(state, viewer, &spaces, Capability::VIEW).await?[0] {
        return Err(PageError::NotFound);
    }
    if !allowed(state, viewer, &spaces, Capability::EDIT).await?[0] {
        // `rejectObject()` for `CAN_EDIT`: the handle's object name is the
        // space's name, and spaces have no special rules.
        let [space] = &spaces;
        return Err(crate::error_pages::edit_rejection(
            state,
            viewer,
            (&space.name, &space.edit_policy),
            &[],
            crate::error_pages::Controller::new(&SPACES_DIALOG, "/spaces/"),
        )
        .await);
    }
    let [space] = spaces;
    Ok(space)
}

/// The request, with the checks every form makes: workflow requests go
/// to PHP, and a form post must have a valid CSRF token.
fn form_request<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (method, uri, headers, body): (Method, Uri, HeaderMap, Bytes),
) -> Result<(LoginRequest, bool), PageError> {
    let request = LoginRequest::new(method, uri, headers, &body);
    if request.exists("__ajax__") || request.exists("__wflow__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    let is_form_post =
        request.is_post() && request.exists("__form__") && !request.exists("__hisec__");
    if is_form_post {
        let token = request.str("__csrf__").unwrap_or_default();
        if !viewer.is_valid_csrf_token(token, state.now())? {
            return Err(PageError::Fallback("an invalid CSRF token"));
        }
    }
    Ok((request, is_form_post))
}

/// A change's transaction (its type, old and new values) and the column it
/// sets; none for a change without effect.
fn space_change(
    space: &Space,
    change: Change,
) -> Option<(&'static str, Value, Value, &'static str, Value)> {
    let planned = match change {
        Change::Name(name) if name == space.name => return None,
        Change::Name(name) => (
            "spaces:name",
            json!(space.name),
            json!(name),
            "namespaceName",
            Value::String(name),
        ),
        Change::Description(text) if text == space.description => return None,
        Change::Description(text) => (
            "spaces:description",
            json!(space.description),
            json!(text),
            "description",
            Value::String(text),
        ),
        // `generateOldValue()` is the column as MySQL gives it, a
        // string, which `getTransactionHasEffect()` compares strictly
        // (`!==`) with the controller's integer: archiving an archived
        // space has an effect all the same.
        Change::Archive(archive) => {
            let old = if space.is_archived { "1" } else { "0" };
            let new = i64::from(archive);
            (
                "spaces:archive",
                json!(old),
                json!(new),
                "isArchived",
                json!(new),
            )
        }
        Change::ViewPolicy(policy) if policy == space.view_policy => return None,
        Change::ViewPolicy(policy) => (
            "core:view-policy",
            json!(space.view_policy),
            json!(policy),
            "viewPolicy",
            Value::String(policy),
        ),
        Change::EditPolicy(policy) if policy == space.edit_policy => return None,
        Change::EditPolicy(policy) => (
            "core:edit-policy",
            json!(space.edit_policy),
            json!(policy),
            "editPolicy",
            Value::String(policy),
        ),
    };
    Some(planned)
}

/// Applies `changes` to `space` as the viewer, in the controller's order:
/// the row, the transactions with an effect and the publish task.
async fn apply<S: WebState>(
    state: &S,
    viewer: &WebUser,
    space: &Space,
    changes: Vec<Change>,
) -> Result<(), PageError> {
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    // The description's remarkup changes, expanded before transactions
    // without effect are dropped.
    let description = changes.iter().find_map(|change| match change {
        Change::Description(text) => Some(text.clone()),
        _ => None,
    });
    // The transactions with an effect, and the columns they set.
    let mut planned = Vec::new();
    let mut columns: Vec<(&'static str, Value)> = Vec::new();
    for change in changes {
        let Some((kind, old, new, column, value)) = space_change(space, change) else {
            continue;
        };
        planned.push(Planned::new(SPACE, kind, (old, new)));
        columns.push((column, value));
    }
    // Without effect, the editor (which continues on no effect) drops the
    // transactions and saves the space all the same: its `dateModified`,
    // and a publish task without transactions.
    let database = state.database();
    let now = state.now();
    let context = crate::web_edit::context(state);
    let api = crate::web_edit::request(state, &context, viewer, serde_json::Map::new());
    let write = async {
        let object = space.phid.as_str();
        let mentions = plan_mentions(
            &api,
            (object, viewer.user.phid.as_str()),
            description.as_deref(),
            &mut planned,
        )
        .await?;
        let files = plan_files(&api, Some(object), description.as_deref(), &mut planned).await?;
        let mut publication = Publication::new(
            database,
            viewer.user.phid.as_str().to_owned(),
            object.to_owned(),
            planned,
        )
        .await?;
        publication.content_source = WEB_SOURCE;
        let mut transaction = database.pool().begin().await?;
        let table = database.table("spaces", "spaces_namespace");
        let mut sets = String::new();
        for (column, _) in &columns {
            sets.push_str(column);
            sets.push_str(" = ?, ");
        }
        let update = format!("UPDATE {table} SET {sets}dateModified = ? WHERE id = ?");
        let mut query = phab_db::sqlx::query(&update);
        for (_, value) in &columns {
            query = match value {
                Value::String(text) => query.bind(text.clone()),
                other => query.bind(other.as_i64().unwrap_or_default()),
            };
        }
        query
            .bind(now)
            .bind(space.id)
            .execute(&mut *transaction)
            .await
            .map_err(phab_db::DbError::from)?;
        let table = database.table("spaces", "spaces_namespacetransaction");
        publication
            .write_transactions(&mut transaction, &table, now)
            .await?;
        if let Some(mentions) = &mentions {
            mentions.write_edges(&api, object, &mut transaction).await?;
        }
        if let Some(files) = &files {
            let attacher = viewer.user.phid.as_str();
            files
                .write(&mut transaction, database, (object, attacher), now)
                .await?;
        }
        publication
            .schedule(&mut transaction, database, now)
            .await?;
        transaction.commit().await.map_err(phab_db::DbError::from)?;
        write_mentions(&api, mentions.as_ref(), &publication).await
    };
    write.await.map_err(method_error)
}

/// The mention edges of the description (`expandRemarkupBlockTransactions()`):
/// their `core:edge` transaction, after the edit's own, in `planned`.
async fn plan_mentions(
    api: &phab_conduit::ApiRequest<'_>,
    (object, actor): (&str, &str),
    description: Option<&str>,
    planned: &mut Vec<Planned>,
) -> Result<Option<Mentions>, MethodError> {
    let Some(description) = description else {
        return Ok(None);
    };
    let origin = (object, actor, WEB_SOURCE);
    let Some(mentions) = Mentions::plan(api, origin, &[description]).await? else {
        return Ok(None);
    };
    let mut edge = Planned::new(SPACE, "core:edge", (json!([]), json!(mentions.phids())));
    edge.metadata
        .insert("edge:type".to_owned(), json!(mentions::EDGE_TYPE));
    planned.push(edge);
    Ok(Some(mentions))
}

/// The files the description embeds (`newFileTransaction()`): their
/// `core:file` transaction, after the mention edges, in `planned`. The
/// description's remarkup change has no old value yet when the editor
/// expands it: every file it embeds counts, unless the space (none when
/// it is new) has it.
async fn plan_files(
    api: &phab_conduit::ApiRequest<'_>,
    object: Option<&str>,
    description: Option<&str>,
    planned: &mut Vec<Planned>,
) -> Result<Option<phab_conduit::files::FileEdit>, MethodError> {
    let Some(description) = description else {
        return Ok(None);
    };
    let change = phab_conduit::files::RemarkupChange {
        old: None,
        new: description,
    };
    let files = phab_conduit::files::plan(api, object, &[change], &[]).await?;
    planned.extend(files.as_ref().map(|edit| edit.planned(SPACE)));
    Ok(files)
}

/// The inverse edits of the mentions once the edit is committed, then the
/// sub-editors' publish tasks, after the space's.
async fn write_mentions(
    api: &phab_conduit::ApiRequest<'_>,
    mentions: Option<&Mentions>,
    publication: &Publication,
) -> Result<(), MethodError> {
    let Some(mentions) = mentions else {
        return Ok(());
    };
    let mut connection = api.context.database.pool().acquire().await?;
    let origin = Origin {
        object: &publication.object,
        actor: &publication.actor,
        content_source: publication.content_source,
        group_id: &publication.group_id,
    };
    mentions
        .write_inverse_edits(api, origin, &mut connection)
        .await?;
    mentions.queue_publishing(api, &mut connection).await
}

#[derive(Template)]
#[template(path = "spaces_edit.html")]
pub(crate) struct EditPage {
    shell: Shell,
    /// The space's ID; none when the form creates one.
    id: Option<i64>,
    /// Whether the form creates the default space.
    make_default: bool,
    name: String,
    description: String,
    policies: Vec<PolicyField>,
    /// The editor's errors of a refused post, and the name's short one.
    errors: Vec<String>,
    name_error: Option<&'static str>,
}

/// The form in the modern style with a post the editor refused: the
/// posted values, the name's short error and the errors, as PHP's page
/// has them; nothing is written.
async fn render_modern_refusal<S: WebState>(
    state: &S,
    viewer: &WebUser,
    uri: &Uri,
    values: &FormValues<'_>,
) -> Result<Response, PageError> {
    let policies = project_edit::policy_controls(
        state,
        viewer,
        None,
        vec![
            ("viewPolicy", "Visible To", values.view_policy.to_owned()),
            ("editPolicy", "Editable By", values.edit_policy.to_owned()),
        ],
    )
    .await?;
    let title = if values.space.is_some() {
        "Edit Space"
    } else {
        "Create Space"
    };
    let response = Page(EditPage {
        shell: Shell::for_user(state.config(), viewer, title, current(uri)),
        id: values.space.map(|space| space.id),
        make_default: values.make_default,
        name: values.name.to_owned(),
        description: values.description.to_owned(),
        policies,
        errors: values
            .refusal
            .map(|refusal| refusal.errors.clone())
            .unwrap_or_default(),
        name_error: values.refusal.and_then(|refusal| refusal.name_error),
    })
    .into_response();
    Ok(crate::style::unwritten(response))
}

/// What the form shows: the space it edits (none for a new one), whether
/// it creates the default space, the name, the description and the
/// policies, and why PHP refused the post it shows again.
struct FormValues<'a> {
    space: Option<&'a Space>,
    make_default: bool,
    name: &'a str,
    description: &'a str,
    view_policy: &'a str,
    edit_policy: &'a str,
    refusal: Option<&'a Refusal>,
}

/// A post the editor refused (`PhabricatorApplicationTransactionValidationException`):
/// the form shows it again, with the stored policies of the object
/// (`PhabricatorPolicyQuery::setObject()`), the name's short error and
/// the box's errors, and no "Required" marker.
struct Refusal {
    stored: [String; 2],
    name_error: Option<&'static str>,
    errors: Vec<String>,
}

/// The validation errors of a post of the form, in the editor's order
/// (`spaces:name`, then the view and edit policies): the name's short
/// error and the messages. Policies which don't exist go to PHP
/// ([`crate::web_edit::forced_policy_excludes()`]).
async fn validation_errors<S: WebState>(
    state: &S,
    viewer: &WebUser,
    name: &str,
    changed: [Option<&str>; 2],
) -> Result<(Option<&'static str>, Vec<String>), PageError> {
    let mut short = None;
    let mut errors = Vec::new();
    if name.is_empty() {
        short = Some("Required");
        errors.push("Spaces must have a name.".to_owned());
    } else if name.len() > NAME_LENGTH {
        short = Some("Invalid");
        errors.push(format!(
            "The name can be no longer than {NAME_LENGTH} characters."
        ));
    }
    for (policy, (capability, key)) in changed
        .into_iter()
        .zip([(Capability::VIEW, "view"), (Capability::EDIT, "edit")])
    {
        if let Some(policy) = policy
            && crate::web_edit::forced_policy_excludes(state, viewer, capability, policy).await?
        {
            errors.push(crate::web_edit::excluded_policy_message(key));
        }
    }
    Ok((short, errors))
}

/// The description of a post Rust may save: given (a missing one is null,
/// which PHP fails to save) and with Unix newlines. The editor plans its
/// mention edges and files; spaces have no subscribers, so mentioned users
/// have no effect.
fn posted_description(request: &LoginRequest) -> Result<&str, PageError> {
    match request.str("description") {
        Some(text) if !text.contains('\r') => Ok(text),
        _ => Err(PageError::Fallback("description changes")),
    }
}

/// `NOTE: You are creating the **default space**...`, as
/// `appendRemarkupInstructions()` renders it.
const DEFAULT_SPACE_NOTE: &str = "<div class=\"remarkup-note\"><span class=\"remarkup-note-word\">NOTE:</span> You are creating \
     the <strong>default space</strong>. All existing objects will be put into this space. You \
     must create a default space before you can create other spaces.</div>";

/// The policy groups of a policy control.
type PolicyGroups = Vec<(&'static str, Vec<crate::phui::form::PolicyChoice>)>;

/// The controls of the space form: its fields, then its buttons (the
/// submit button's text, the cancel URI) and the policies' edit URI.
fn form_controls(
    values: &FormValues<'_>,
    [view_groups, edit_groups]: [PolicyGroups; 2],
    chunk_threshold: Option<i64>,
    (button, cancel, policy_context): (&str, &str, &str),
) -> Vec<Control> {
    let mut controls = Vec::new();
    if values.make_default {
        controls.push(Control::Instructions(DEFAULT_SPACE_NOTE.to_owned()));
    }
    let name = Control::EditText {
        label: "Name".to_owned(),
        name: "name".to_owned(),
        value: (values.space.is_some() || values.refusal.is_some()).then(|| values.name.to_owned()),
        // `$e_name` is null once posted, but for the name's own error.
        required: values.refusal.is_none(),
        caption: None,
    };
    controls.push(crate::phui::edit_page::with_error(
        name,
        values.refusal.and_then(|refusal| refusal.name_error),
    ));
    controls.push(Control::Remarkup {
        label: "Description".to_owned(),
        name: "description".to_owned(),
        value: values.description.to_owned(),
        required: false,
        chunk_threshold,
    });
    for (label, name, value, capability, groups) in [
        (
            "Visible To",
            "viewPolicy",
            values.view_policy,
            "view",
            view_groups,
        ),
        (
            "Editable By",
            "editPolicy",
            values.edit_policy,
            "edit",
            edit_groups,
        ),
    ] {
        controls.push(Control::Policy {
            label: label.to_owned(),
            name: name.to_owned(),
            value: value.to_owned(),
            capability: capability.to_owned(),
            groups,
            edit_uri: policy_context.to_owned(),
        });
    }
    controls.push(Control::SubmitCancel {
        value: button.to_owned(),
        cancel_uri: cancel.to_owned(),
    });
    controls
}

/// The form of `PhabricatorSpacesEditController` in the Phabricator style,
/// as PHP renders it for a GET: the box titled after the page, without a
/// page header, under the Spaces crumb (and the space's).
async fn render_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    values: &FormValues<'_>,
) -> Result<Response, PageError> {
    if request.uri.query().is_some() {
        return Err(PageError::Fallback("forms with query parameters"));
    }
    let headers = request.headers();
    let posted = [values.view_policy, values.edit_policy];
    let policies = match values.refusal {
        Some(refusal) => {
            let stored = [refusal.stored[0].as_str(), refusal.stored[1].as_str()];
            Policies::load_submitted_unspaced(state, viewer, (&stored, &posted)).await?
        }
        None => Policies::load_unspaced(state, viewer, &posted).await?,
    };
    let view_groups = policies.groups("view", values.view_policy)?;
    let chunk_threshold = phab_app_files::storage::Engines::from_config(state.config())
        .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?
        .chunk_threshold();
    let edit_groups = policies.groups("edit", values.edit_policy)?;
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    let (title, button, cancel, policy_context) = match values.space {
        Some(space) => (
            "Edit Space",
            "Save Changes",
            format!("/S{}", space.id),
            format!("/policy/edit/object/{}/", space.phid),
        ),
        None => (
            "Create Space",
            "Create Space",
            "/spaces/".to_owned(),
            "/policy/edit/type/SPCE/".to_owned(),
        ),
    };
    let controls = form_controls(
        values,
        [view_groups, edit_groups],
        chunk_threshold,
        (button, &cancel, &policy_context),
    );
    let mut form_box = ObjectBox::new();
    form_box.header = Some(Header::new(title));
    form_box.background = Some("phui-box-white-config".to_owned());
    if let Some(refusal) = values.refusal {
        form_box.validation_errors.clone_from(&refusal.errors);
    }
    let user_name = viewer.user.user_name.clone();
    let csrf = viewer.csrf_token.clone();
    form_box.children = Box::new(move |resources: &mut Resources| {
        crate::phui::form::form_view_with(resources, &csrf, &user_name, None, &[], &controls)
    });
    let footer = form_box.render(&mut resources);
    let body = crate::phui::views::two_column_without_header(&mut resources, &footer);
    let mut crumbs = vec![Crumb {
        name: SPACES.name.to_owned(),
        href: Some("/spaces/".to_owned()),
        icon: Some(SPACES.icon.to_owned()),
    }];
    if let Some(space) = values.space {
        crumbs.push(Crumb {
            name: format!("S{}", space.id),
            href: Some(cancel),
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
        application: &SPACES,
        crumb_actions: Vec::new(),
        crumbs,
        crumbs_border: true,
        nav: None,
        application_menu: Vec::new(),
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

/// `GET|POST /spaces/edit/<id>/`.
#[expect(
    clippy::too_many_lines,
    reason = "PHP's controller checks and answers in this order, refusals included"
)]
pub(crate) async fn edit<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let space = editable(state, &viewer, &id).await?;
    if !is_shown(&space.view_policy) || !is_shown(&space.edit_policy) {
        return Err(PageError::Fallback("spaces with other policies"));
    }
    let (request, is_form_post) =
        form_request(state, &viewer, (method, uri.clone(), headers, body))?;
    if !is_form_post && Style::from_headers(request.headers()) == Style::Phabricator {
        return render_phabricator(
            state,
            &viewer,
            &request,
            &FormValues {
                space: Some(&space),
                make_default: false,
                name: &space.name,
                description: &space.description,
                view_policy: &space.view_policy,
                edit_policy: &space.edit_policy,
                refusal: None,
            },
        )
        .await;
    }
    if !is_form_post {
        let policies = project_edit::policy_controls(
            state,
            &viewer,
            None,
            vec![
                ("viewPolicy", "Visible To", space.view_policy.clone()),
                ("editPolicy", "Editable By", space.edit_policy.clone()),
            ],
        )
        .await?;
        return Ok(Page(EditPage {
            shell: Shell::for_user(state.config(), &viewer, "Edit Space", current(&uri)),
            id: Some(space.id),
            make_default: false,
            name: space.name.clone(),
            description: space.description.clone(),
            policies,
            errors: Vec::new(),
            name_error: None,
        })
        .into_response());
    }
    let description = posted_description(&request)?;
    let name = request.str("name").unwrap_or_default();
    if name.contains('\r') {
        return Err(PageError::Fallback("names PHP refuses"));
    }
    // `getStr()`: a missing policy is null, which PHP fails to save once
    // the rest of the edit is valid (nothing is committed).
    let (Some(view_policy), Some(edit_policy)) =
        (request.str("viewPolicy"), request.str("editPolicy"))
    else {
        let changed = |key: &str, stored: &str| request.str(key).filter(|policy| *policy != stored);
        let new_policies = [
            changed("viewPolicy", &space.view_policy),
            changed("editPolicy", &space.edit_policy),
        ];
        let (_, errors) = validation_errors(state, &viewer, name, new_policies).await?;
        if !errors.is_empty() {
            return Err(PageError::Fallback("a form post without its policies"));
        }
        let posted = |key: &str| match request.str(key) {
            Some(policy) => crate::web_edit::PostedPolicy::Changed(policy),
            None => crate::web_edit::PostedPolicy::Missing,
        };
        let failure = crate::web_edit::null_policy_failure(
            (posted("viewPolicy"), posted("editPolicy")),
            || crate::error_pages::Controller::new(&SPACES_DIALOG, "/spaces/"),
        );
        return Err(failure.unwrap_or(PageError::Fallback("a form post without its policies")));
    };
    // `validatePolicyTransaction()` of the policies which change: the
    // viewer must keep each capability (spaces have no automatic ones);
    // those which don't change are the space's, which the viewer has.
    let new_policies = [
        (view_policy != space.view_policy).then_some(view_policy),
        (edit_policy != space.edit_policy).then_some(edit_policy),
    ];
    let (name_error, errors) = validation_errors(state, &viewer, name, new_policies).await?;
    if !errors.is_empty() {
        let refusal = Refusal {
            stored: [space.view_policy.clone(), space.edit_policy.clone()],
            name_error,
            errors,
        };
        let values = FormValues {
            space: Some(&space),
            make_default: false,
            name,
            description,
            view_policy,
            edit_policy,
            refusal: Some(&refusal),
        };
        if Style::from_headers(request.headers()) != Style::Phabricator {
            return render_modern_refusal(state, &viewer, &request.uri, &values).await;
        }
        let response = render_phabricator(state, &viewer, &request, &values).await?;
        return Ok(crate::style::unwritten(response));
    }
    if view_policy != space.view_policy
        && crate::web_edit::has_files_to_scramble(state, &space.phid).await?
    {
        // `scrambleFileSecrets()`.
        return Err(PageError::Fallback(
            "view policy changes scrambling file secrets",
        ));
    }
    let changes = vec![
        Change::Name(name.to_owned()),
        Change::Description(description.to_owned()),
        Change::ViewPolicy(view_policy.to_owned()),
        Change::EditPolicy(edit_policy.to_owned()),
    ];
    apply(state, &viewer, &space, changes).await?;
    Ok(crate::diffusion::redirect(
        state.config(),
        &format!("/S{}", space.id),
    ))
}

/// `GET|POST /spaces/{activate|archive}/<id>/`.
pub(crate) async fn archive<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((action, id)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let is_archive = match action.as_str() {
        "archive" => true,
        "activate" => false,
        _ => return Err(PageError::NotFound),
    };
    let state = state.as_ref();
    let space = editable(state, &viewer, &id).await?;
    let cancel = format!("/S{}", space.id);
    let request = LoginRequest::new(method.clone(), uri.clone(), headers.clone(), &body);
    let workflow = crate::workflow::is_workflow(&request).then_some(request);
    let is_form_post = match &workflow {
        Some(request) => {
            let is_form_post = request.is_post() && request.exists("__form__");
            if is_form_post {
                crate::workflow::check_post(state, &viewer, request, true).await?;
            }
            is_form_post
        }
        None => form_request(state, &viewer, (method, uri.clone(), headers, body))?.1,
    };
    if is_form_post {
        apply(state, &viewer, &space, vec![Change::Archive(is_archive)]).await?;
        if let Some(request) = &workflow {
            return crate::workflow::redirect(state, &viewer, request, Some(&cancel)).await;
        }
        return Ok(crate::diffusion::redirect(state.config(), &cancel));
    }
    let (title, paragraphs, button) = if is_archive {
        (
            format!("Archive Space: {}", space.name),
            vec![
                "If you archive this Space, you will no longer be able to create new objects \
                 inside it.",
                "Existing objects in this Space will be hidden from query results by default.",
            ],
            "Archive Space",
        )
    } else {
        (
            format!("Activate Space: {}", space.name),
            vec![
                "If you activate this space, you will be able to create objects inside it \
                 again.",
                "Existing objects will no longer be hidden from query results.",
            ],
            "Activate Space",
        )
    };
    if let Some(request) = &workflow {
        // `newDialog()`: the request's path as the submit URI.
        let dialog = crate::phui::views::Dialog {
            title,
            submit_uri: Some(uri.path().to_owned()),
            paragraphs: paragraphs
                .into_iter()
                .map(crate::diff_html::escape)
                .collect(),
            submit: Some(button.to_owned()),
            cancel_uri: cancel,
            cancel_text: "Cancel".to_owned(),
            ..crate::phui::views::Dialog::default()
        };
        return crate::workflow::dialog(state, &viewer, request, &dialog).await;
    }
    Ok(project_edit::dialog_page(
        state,
        &viewer,
        &uri,
        (
            button,
            paragraphs.into_iter().map(str::to_owned).collect(),
            Some(button),
        ),
        Vec::new(),
        cancel,
    )
    .with_title(title)
    .into_response())
}

/// The new space's row, its transactions and the publish task; returns
/// its ID.
async fn insert<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (name, description, view_policy, edit_policy): (&str, &str, &str, &str),
    make_default: bool,
) -> Result<i64, PageError> {
    let database = state.database();
    let now = state.now();
    let phid = phab_core::Phid::generate(SPACE, None).into_string();
    let mut planned = vec![Planned::new(
        SPACE,
        "spaces:name",
        (Value::Null, json!(name)),
    )];
    // The new space's description is empty: an empty one has no effect.
    if !description.is_empty() {
        planned.push(Planned::new(
            SPACE,
            "spaces:description",
            (json!(""), json!(description)),
        ));
    }
    planned.extend([
        Planned::new(SPACE, "core:view-policy", (Value::Null, json!(view_policy))),
        Planned::new(SPACE, "core:edit-policy", (Value::Null, json!(edit_policy))),
    ]);
    if make_default {
        planned.push(Planned::new(
            SPACE,
            "spaces:default",
            (Value::Null, json!(1)),
        ));
    }
    let context = crate::web_edit::context(state);
    let api = crate::web_edit::request(state, &context, viewer, serde_json::Map::new());
    let write = async {
        let text = (!description.is_empty()).then_some(description);
        let mentions =
            plan_mentions(&api, (&phid, viewer.user.phid.as_str()), text, &mut planned).await?;
        let files = plan_files(&api, None, text, &mut planned).await?;
        let mut publication = Publication::new(
            database,
            viewer.user.phid.as_str().to_owned(),
            phid.clone(),
            planned,
        )
        .await?;
        publication.content_source = WEB_SOURCE;
        publication.is_new_object = true;
        let mut transaction = database.pool().begin().await?;
        let sql = format!(
            "INSERT INTO {} (phid, namespaceName, viewPolicy, editPolicy, isDefaultNamespace, \
             description, isArchived, dateCreated, dateModified) VALUES (?, ?, ?, ?, ?, ?, 0, ?, \
             ?)",
            database.table("spaces", "spaces_namespace")
        );
        let inserted = phab_db::sqlx::query(&sql)
            .bind(&phid)
            .bind(name)
            .bind(view_policy)
            .bind(edit_policy)
            .bind(make_default.then_some(1_i64))
            .bind(description)
            .bind(now)
            .bind(now)
            .execute(&mut *transaction)
            .await
            .map_err(phab_db::DbError::from)?;
        let table = database.table("spaces", "spaces_namespacetransaction");
        publication
            .write_transactions(&mut transaction, &table, now)
            .await?;
        if let Some(mentions) = &mentions {
            mentions.write_edges(&api, &phid, &mut transaction).await?;
        }
        if let Some(files) = &files {
            let attacher = viewer.user.phid.as_str();
            files
                .write(&mut transaction, database, (&phid, attacher), now)
                .await?;
        }
        publication
            .schedule(&mut transaction, database, now)
            .await?;
        transaction.commit().await.map_err(phab_db::DbError::from)?;
        write_mentions(&api, mentions.as_ref(), &publication).await?;
        i64::try_from(inserted.last_insert_id()).map_err(MethodError::internal)
    };
    write.await.map_err(method_error)
}

/// `GET|POST /spaces/create/` (and `/spaces/edit/`): creates a space, the
/// default one when there is none yet.
#[expect(
    clippy::too_many_lines,
    reason = "PHP's controller checks and answers in this order, refusals included"
)]
pub(crate) async fn create<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer.require_application(state, APPLICATION).await?;
    let user = viewer.user.viewer();
    if !crate::favorites::has_application_capability(state, &user, APPLICATION, CAN_CREATE).await? {
        // `requireApplicationCapability()`: PHP's policy exception.
        return Err(crate::error_pages::application_rejection(
            state,
            &viewer,
            (APPLICATION, "Spaces"),
            CAN_CREATE,
            (
                "Can Create Spaces",
                "You do not have permission to create spaces.",
            ),
            crate::error_pages::Controller::new(&SPACES_DIALOG, "/spaces/"),
        )
        .await);
    }
    let (request, is_form_post) =
        form_request(state, &viewer, (method, uri.clone(), headers, body))?;
    let make_default = load(state.database(), "WHERE isDefaultNamespace = 1")
        .await?
        .is_empty();
    let applications = phab_policy::ApplicationPolicies::from_config(state.config());
    let default = |(capability, default): (&'static str, &'static str)| {
        applications
            .custom_policy(APPLICATION, Capability(capability), default)
            .to_owned()
    };
    if !is_form_post {
        if Style::from_headers(request.headers()) == Style::Phabricator {
            return render_phabricator(
                state,
                &viewer,
                &request,
                &FormValues {
                    space: None,
                    make_default,
                    name: "",
                    description: "",
                    view_policy: &default(DEFAULT_VIEW),
                    edit_policy: &default(DEFAULT_EDIT),
                    refusal: None,
                },
            )
            .await;
        }
        let policies = project_edit::policy_controls(
            state,
            &viewer,
            None,
            vec![
                ("viewPolicy", "Visible To", default(DEFAULT_VIEW)),
                ("editPolicy", "Editable By", default(DEFAULT_EDIT)),
            ],
        )
        .await?;
        return Ok(Page(EditPage {
            shell: Shell::for_user(state.config(), &viewer, "Create Space", current(&uri)),
            id: None,
            make_default,
            name: String::new(),
            description: String::new(),
            policies,
            errors: Vec::new(),
            name_error: None,
        })
        .into_response());
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let description = posted_description(&request)?;
    let name = request.str("name").unwrap_or_default();
    if name.contains('\r') {
        return Err(PageError::Fallback("names PHP refuses"));
    }
    let (Some(view_policy), Some(edit_policy)) =
        (request.str("viewPolicy"), request.str("editPolicy"))
    else {
        return Err(PageError::Fallback("a form post without its policies"));
    };
    // The new space's policies are all new values.
    let changed = [Some(view_policy), Some(edit_policy)];
    let (name_error, errors) = validation_errors(state, &viewer, name, changed).await?;
    if !errors.is_empty() {
        let refusal = Refusal {
            stored: [default(DEFAULT_VIEW), default(DEFAULT_EDIT)],
            name_error,
            errors,
        };
        let values = FormValues {
            space: None,
            make_default,
            name,
            description,
            view_policy,
            edit_policy,
            refusal: Some(&refusal),
        };
        if Style::from_headers(request.headers()) != Style::Phabricator {
            return render_modern_refusal(state, &viewer, &request.uri, &values).await;
        }
        let response = render_phabricator(state, &viewer, &request, &values).await?;
        return Ok(crate::style::unwritten(response));
    }
    let id = insert(
        state,
        &viewer,
        (name, description, view_policy, edit_policy),
        make_default,
    )
    .await?;
    Ok(crate::diffusion::redirect(
        state.config(),
        &format!("/S{id}"),
    ))
}
