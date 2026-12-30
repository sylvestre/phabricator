//! `/file/edit/<id>/` (`PhabricatorFileEditController` with
//! `PhabricatorFileEditEngine`): the edit form of a file, and its post,
//! which Rust's `PhabricatorFileEditor` writes with a web content source.
//!
//! The form posts PHP's fields (`name`, `alt`, `policy.view` and
//! `subscriberPHIDs` with their `.initial` values), so the replay of a post
//! Rust leaves to PHP is PHP's own form post. Rust writes the name, the
//! alternate text, the subscribers (users who exist, added and removed
//! against the posted `.initial` tokens, as the edge transaction's `+` and
//! `-` operations) and the view policy (which must keep the capability of
//! a viewer who isn't the author, as `validatePolicyTransaction()`
//! checks; PHP saves "public" on installs which don't allow it); PHP's
//! other transactions have no effect when their
//! values didn't change, and are dropped as `setContinueOnNoEffect()` does.
//!
//! In the Phabricator style, the form is PHP's page byte for byte
//! (`buildEditResponse()`: the "Configure Form" menu with the engine's
//! documentation only, as `supportsEditEngineConfiguration()` is false,
//! the name, the alternate text, the view policy with the subscribers'
//! object policy, and the subscribers' tokenizer); query strings and what
//! the policy control and the tokens can't describe go to PHP.
//!
//! An edit without effect is saved all the same (the file row and the
//! publish task, without transactions). A name PHP refuses (empty, too
//! long) shows the form again in the Phabricator style, as PHP's
//! `buildEditResponse()` does: the posted values, the errors above the
//! form and the name's short message; nothing is written.
//!
//! Left to PHP (`421`, before writing): view policies which exclude a
//! viewer other than the author, or would scramble the secrets of the
//! files' transforms, policy changes with other errors, subscribers other
//! than users who exist, `.initial` tokens which aren't the subscribers
//! any more (another edit since the form), subscriber changes with
//! errors, a missing field, deleted files (which PHP's form edits),
//! the form of new files (`/file/edit/`) and edit actions, workflow
//! (Ajax) requests, invalid CSRF tokens, files the viewer can't edit,
//! validation errors in the modern style, and what the editor leaves to
//! PHP.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_files::File;
use phab_app_files::editor::{self, Change, EditError};
use phab_core::Phid;
use phab_db::edges;
use serde_json::Value;

use super::delete::{edit_error, load_editable};
use crate::error::PageError;
use crate::harbormaster::{self, Scope};
use crate::login::request::LoginRequest;
use crate::phui::Resources;
use crate::phui::form::Control;
use crate::phui::page::Chrome;
use crate::phui::views::{Action, Button, Crumb, Header, Icon, ObjectBox};
use crate::policy_control::Policies;
use crate::project_edit::{self, PolicyField};
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;
use crate::web_edit;

#[derive(Template)]
#[template(path = "file_edit.html")]
pub(crate) struct EditPage {
    shell: Shell,
    title: String,
    action: String,
    name: String,
    alt: String,
    policies: Vec<PolicyField>,
    /// The subscribers' names, which the form posts unchanged.
    subscribers: Vec<String>,
    subscriber_phids: Vec<String>,
    cancel: String,
}

/// A field of the post, which PHP's form always has.
fn field<'a>(request: &'a LoginRequest, key: &str) -> Result<&'a str, PageError> {
    request
        .str(key)
        .ok_or(PageError::Fallback("form posts without every field"))
}

/// `getArr()`, else `getStrList()`, of a tokenizer, in the request's
/// order.
fn token_list(request: &LoginRequest, key: &str) -> Result<Vec<String>, PageError> {
    let array = php_array(request, key)?;
    if !array.is_empty() {
        return Ok(array);
    }
    let tokens: Vec<String> = request
        .str(key)
        .map(|text| {
            text.split(|character: char| character == ',' || character.is_ascii_whitespace())
                .filter(|item| !item.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if tokens.len() > MAX_TOKENS {
        return Err(PageError::Fallback("more tokens than PHP reads"));
    }
    Ok(tokens)
}

/// `max_input_vars`: PHP reads at most 1,000 fields of a post, so more
/// tokens than that are PHP's (and Rust's work stays bounded).
const MAX_TOKENS: usize = 1000;

/// The values of the field `key[...]` as PHP builds its array: `[]`
/// appends at the next integer key, an explicit key given again keeps its
/// place with the last value.
fn php_array(request: &LoginRequest, key: &str) -> Result<Vec<String>, PageError> {
    let posted = request.array(key);
    if posted.len() > MAX_TOKENS {
        return Err(PageError::Fallback("more tokens than PHP reads"));
    }
    let mut entries: Vec<String> = Vec::new();
    let mut places: HashMap<String, usize> = HashMap::new();
    // `nNextFreeElement`: the largest integer key plus one (PHP 8.3 on,
    // negative keys too), 0 before any.
    let mut next: Option<i64> = None;
    for (inner, value) in posted {
        let inner = if inner.is_empty() {
            let index = next.unwrap_or(0);
            next = Some(index.saturating_add(1));
            index.to_string()
        } else {
            if let Ok(index) = inner.parse::<i64>()
                && index.to_string() == inner
                && next.is_none_or(|next| index >= next)
            {
                next = Some(index.saturating_add(1));
            }
            inner
        };
        if let Some(&place) = places.get(&inner) {
            entries[place] = value;
        } else {
            places.insert(inner, entries.len());
            entries.push(value);
        }
    }
    Ok(entries)
}

/// The file's subscribers, as the form starts with them.
async fn subscribers<S: WebState>(state: &S, file: &File) -> Result<Vec<Phid>, PageError> {
    Ok(edges::load_destination_phids(
        state.database(),
        std::slice::from_ref(&file.phid),
        &[edges::OBJECT_HAS_SUBSCRIBER],
        None,
    )
    .await?)
}

/// The transactions of the post which have an effect, the name and the
/// alternate text, once the other fields are checked unchanged.
fn changes(
    request: &LoginRequest,
    file: &File,
    subscriber_phids: &[String],
) -> Result<Vec<Change>, PageError> {
    if !request.bool("editEngine") {
        // PHP shows the form again.
        return Err(PageError::Fallback("posts which aren't edit form posts"));
    }
    let name = field(request, "name")?;
    let alt = field(request, "alt")?;
    let view_policy = field(request, "policy.view")?;
    let mut current: Vec<String> = subscriber_phids.to_vec();
    current.sort();
    // The tokens the form started with (`getInitialValueFromSubmit()`:
    // `getArr()` alone): the subscribers as they are (an edit made
    // meanwhile, which PHP merges, is PHP's).
    let initial = php_array(request, "subscriberPHIDs.initial")?;
    let mut initial_sorted = initial.clone();
    initial_sorted.sort();
    initial_sorted.dedup();
    if initial_sorted != current {
        return Err(PageError::Fallback("subscriber changes"));
    }
    // `getValueForTransaction()`: `array_diff()` both ways, the posted
    // order kept.
    let posted = token_list(request, "subscriberPHIDs")?;
    let (posted_set, initial_set): (HashSet<&String>, HashSet<&String>) =
        (posted.iter().collect(), initial.iter().collect());
    let add: Vec<String> = posted
        .iter()
        .filter(|phid| !initial_set.contains(phid))
        .cloned()
        .collect();
    let remove: Vec<String> = initial
        .iter()
        .filter(|phid| !posted_set.contains(phid))
        .cloned()
        .collect();
    let mut changes = Vec::new();
    if name != file.name {
        changes.push(Change::Name(name.to_owned()));
    }
    let old_alt = file.custom_alt_text().cloned().unwrap_or(Value::Null);
    let new_alt = (!alt.is_empty()).then(|| alt.to_owned());
    if old_alt != new_alt.clone().map_or(Value::Null, Value::String) {
        changes.push(Change::AltText(new_alt));
    }
    // `PhabricatorPolicyEditEngineExtension`'s field comes after the
    // engine's; [`check_view_policy()`] checks it.
    if view_policy != file.view_policy {
        changes.push(Change::ViewPolicy(view_policy.to_owned()));
    }
    // `PhabricatorSubscriptionsEditEngineExtension`'s field comes after
    // the policies'; [`check_subscribers()`] checks it.
    if !add.is_empty() || !remove.is_empty() {
        changes.push(Change::Subscribers { add, remove });
    }
    // None for an edit without effect: the editor still saves the file
    // and publishes the edit, as PHP's continues on no effect.
    Ok(changes)
}

/// `validatePolicyTransaction()` of a new view policy: its author keeps
/// the capability (`hasAutomaticCapability()`), other viewers must keep
/// it through the policy itself (the objects the file is attached to,
/// which give it too, aren't checked: such edits go to PHP). The files
/// attached to the file would have their secrets scrambled
/// (`scrambleFileSecrets()`), which isn't ported.
async fn check_view_policy<S: WebState>(
    state: &S,
    viewer: &WebUser,
    file: &File,
    changes: &[Change],
) -> Result<(), PageError> {
    let Some(policy) = changes.iter().find_map(|change| match change {
        Change::ViewPolicy(policy) => Some(policy),
        _ => None,
    }) else {
        return Ok(());
    };
    // PHP saves "public" where the install doesn't allow it, which the
    // policy filter then reads as "users".
    let checked = if policy == "public" && !state.config().allow_public() {
        "users"
    } else {
        policy.as_str()
    };
    let excluded =
        web_edit::forced_policy_excludes(state, viewer, phab_policy::Capability::VIEW, checked)
            .await?;
    let is_author = file.author_phid.as_ref() == Some(&viewer.user.phid);
    if excluded && !is_author {
        return Err(PageError::Fallback(
            "view policies which exclude the viewer",
        ));
    }
    if web_edit::has_files_to_scramble(state, &file.phid).await? {
        return Err(PageError::Fallback(
            "view policy changes scrambling file secrets",
        ));
    }
    Ok(())
}

/// The subscribers the form adds: users who exist (the mailable
/// datasource's other objects, projects, packages and lists, are PHP's).
/// The form's viewer can edit the file, which subscribing others needs.
async fn check_subscribers<S: WebState>(state: &S, changes: &[Change]) -> Result<(), PageError> {
    for change in changes {
        let Change::Subscribers { add, .. } = change else {
            continue;
        };
        let mut wanted: Vec<Phid> = add.iter().map(Phid::new).collect();
        wanted.sort();
        wanted.dedup();
        if wanted
            .iter()
            .any(|phid| phid.phid_type() != phab_core::PhidType::USER)
        {
            return Err(PageError::Fallback("subscribers other than users"));
        }
        let found = phab_auth::user::load_users_by_phid(state.database(), &wanted).await?;
        if found.len() != wanted.len() {
            return Err(PageError::Fallback("subscribers who don't exist"));
        }
    }
    Ok(())
}

/// `GET|POST /file/edit/{id}/`.
#[expect(
    clippy::too_many_lines,
    reason = "the controller's checks, then each field's change, in PHP's order"
)]
pub(crate) async fn edit<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<i64>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    if request.exists("__ajax__") || request.exists("__wflow__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    // The engine's query doesn't skip deleted files, which PHP edits.
    if let Some(file) = phab_app_files::load_by_ids(state.database(), &[id])
        .await?
        .first()
        && phab_app_files::details(state.database(), std::slice::from_ref(&file.phid))
            .await?
            .get(&file.phid)
            .is_some_and(|details| details.is_deleted)
    {
        return Err(PageError::Fallback("deleted files"));
    }
    let file = load_editable(state, &viewer, id).await?;
    let subscriber_phids: Vec<String> = subscribers(state, &file)
        .await?
        .iter()
        .map(ToString::to_string)
        .collect();
    let monogram = format!("/{}", file.monogram());
    if !request.is_post() && Style::from_headers(request.headers()) == Style::Phabricator {
        if uri.query().is_some() {
            return Err(PageError::Fallback("edit forms with parameters"));
        }
        let alt = file
            .custom_alt_text()
            .and_then(Value::as_str)
            .map(str::to_owned);
        let values = FormValues {
            name: file.name.clone(),
            alt,
            initial: subscriber_phids.clone(),
            subscribers: subscriber_phids,
            errors: Vec::new(),
        };
        return render_phabricator(state, &viewer, request.headers(), &file, values).await;
    }
    if !request.is_post() {
        let title = format!("Edit File: {}", file.name);
        let values = vec![("policy.view", "Visible To", file.view_policy.clone())];
        let scope = Scope::new(state, &viewer);
        let phids: Vec<Phid> = subscriber_phids.iter().map(Phid::new).collect();
        if !phids.iter().all(harbormaster::is_supported) {
            return Err(PageError::Fallback("subscribers Rust doesn't name"));
        }
        let handles = harbormaster::load_handles(state, &scope, &phids).await?;
        let current = uri.path_and_query().map_or("/", |path| path.as_str());
        return Ok(Page(EditPage {
            shell: Shell::for_user(state.config(), &viewer, &title, current),
            title,
            action: format!("/file/edit/{id}/"),
            name: file.name.clone(),
            alt: file
                .custom_alt_text()
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            policies: project_edit::policy_controls(state, &viewer, None, values).await?,
            subscribers: phids
                .iter()
                .map(|phid| harbormaster::handle(&handles, phid).name.clone())
                .collect(),
            subscriber_phids,
            cancel: monogram,
        })
        .into_response());
    }
    web_edit::check_form_post(state, &viewer, &request)?;
    let changes = changes(&request, &file, &subscriber_phids)?;
    check_view_policy(state, &viewer, &file, &changes).await?;
    check_subscribers(state, &changes).await?;
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let database = state.database();
    let actor = viewer.user.phid.as_str();
    let plan = match editor::plan(database, &file.phid, actor, &changes).await {
        Ok(plan) => plan,
        Err(EditError::Invalid(_))
            if changes
                .iter()
                .any(|change| matches!(change, Change::ViewPolicy(_))) =>
        {
            // The form would show the posted policy.
            return Err(PageError::Fallback("policy changes with the form's errors"));
        }
        Err(EditError::Invalid(_))
            if changes
                .iter()
                .any(|change| matches!(change, Change::Subscribers { .. })) =>
        {
            // The form would show the posted subscribers.
            return Err(PageError::Fallback(
                "subscriber changes with the form's errors",
            ));
        }
        Err(EditError::Invalid(errors))
            if Style::from_headers(request.headers()) == Style::Phabricator =>
        {
            // The form again, with the posted values and PHP's errors
            // (`setValidationException()`); nothing is written.
            let values = FormValues {
                name: field(&request, "name")?.to_owned(),
                alt: Some(field(&request, "alt")?.to_owned()),
                // Unchanged: changes to them went to PHP above.
                subscribers: subscriber_phids.clone(),
                initial: subscriber_phids,
                errors,
            };
            return render_phabricator(state, &viewer, request.headers(), &file, values).await;
        }
        Err(error) => return Err(edit_error(error)),
    };
    editor::write(database, &plan, state.now())
        .await
        .map_err(edit_error)?;
    // `newEditResponse()`: the file's page, with the submit cookie.
    let mut request = request;
    request.set_submit_cookie(state.config(), "files.file", state.now());
    Ok(request.redirect(state.config(), &monogram))
}

/// The object policies of files: the subscribers rule, with its icon.
const RULES: [(&str, &str, &str); 1] = [("subscriptions.subscribers", "Subscribers", "fa-cube")];

/// `buildEditFormActions()` of an engine which doesn't support form
/// configurations: the documentation only.
fn documentation_actions(id: i64) -> Vec<Action> {
    crate::revision_edit_page::form_actions("files.file", "/file/edit/", Some(id), None)
        .into_iter()
        .skip_while(|action| action.name != "Documentation")
        .collect()
}

/// What the form shows: the file's values, or those posted with PHP's
/// validation errors.
struct FormValues {
    name: String,
    alt: Option<String>,
    subscribers: Vec<String>,
    /// The subscribers' `.initial` values.
    initial: Vec<String>,
    /// The validation errors of the name (`file:name`, the only field
    /// whose transaction PHP may refuse).
    errors: Vec<String>,
}

/// The name's control, with the short message of its first error
/// (`getShortMessage()`): "Required" for a missing name
/// (`newRequiredError()`), "Invalid" for a long one.
fn name_control(name: String, errors: &[String]) -> Control {
    let control = Control::EditText {
        label: "Name".to_owned(),
        name: "name".to_owned(),
        value: Some(name),
        required: false,
        caption: None,
    };
    match errors.first() {
        Some(first) => {
            let short = if first == editor::NAME_REQUIRED {
                "Required"
            } else {
                "Invalid"
            };
            Control::Error(Box::new(control), short.to_owned())
        }
        None => control,
    }
}

/// `GET /file/edit/<id>/` in the Phabricator style: PHP's form, in a box
/// without a page header, under the Files, file and "Edit" crumbs. With
/// validation errors, the box lists them above the form and the name's
/// label shows its short message (`setControlError()`).
async fn render_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    file: &File,
    values: FormValues,
) -> Result<Response, PageError> {
    let FormValues {
        name,
        alt,
        subscribers: subscriber_phids,
        initial,
        errors,
    } = values;
    let policies = Policies::load(state, viewer, &[file.view_policy.as_str()], &RULES).await?;
    let view_groups = policies.groups("view", &file.view_policy)?;
    let subscribers = crate::revision_edit_page::tokens(state, viewer, &subscriber_phids).await?;
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    let id = file.id;
    let monogram = file.monogram();
    let configure = Button {
        text: Some("Configure Form".to_owned()),
        icon: Some(Icon::new("fa-gear")),
        ..Button::link("#")
    }
    .dropdown_menu(&mut resources, &documentation_actions(id));
    let controls = vec![
        name_control(name, &errors),
        Control::EditText {
            label: "Alt Text".to_owned(),
            name: "alt".to_owned(),
            value: alt,
            required: false,
            caption: None,
        },
        Control::Policy {
            label: "Visible To".to_owned(),
            name: "policy.view".to_owned(),
            value: file.view_policy.clone(),
            capability: "view".to_owned(),
            groups: view_groups,
            edit_uri: format!("/policy/edit/object/{}/", file.phid),
        },
        Control::EditTokenizer {
            label: "Subscribers".to_owned(),
            name: "subscriberPHIDs".to_owned(),
            datasource: "PhabricatorMetaMTAMailableDatasource".to_owned(),
            placeholder: "Type a user, project, package, or mailing list name...".to_owned(),
            tokens: subscribers,
            limit: None,
            initial,
        },
        Control::SubmitCancel {
            value: "Save Changes".to_owned(),
            cancel_uri: format!("/{monogram}"),
        },
    ];
    let heading = format!("Edit File: {}", file.name);
    let mut form_box = ObjectBox::new();
    form_box.header = Some(Header {
        action_links: vec![configure],
        ..Header::new(heading.clone())
    });
    form_box.background = Some("phui-box-white-config".to_owned());
    form_box.validation_errors = errors;
    let user_name = viewer.user.user_name.clone();
    let csrf = viewer.csrf_token.clone();
    let action = format!("/file/edit/{id}/");
    form_box.children = Box::new(move |resources: &mut Resources| {
        crate::phui::form::form_view_with(
            resources,
            &csrf,
            &user_name,
            Some(&action),
            &[("editEngine", "true")],
            &controls,
        )
    });
    let footer = form_box.render(&mut resources);
    let body = crate::phui::views::two_column_without_header(&mut resources, &footer);
    super::phabricator_page(
        state,
        headers,
        (chrome, resources),
        heading,
        vec![
            Crumb {
                name: monogram.clone(),
                href: Some(format!("/{monogram}")),
                icon: None,
            },
            Crumb {
                name: "Edit".to_owned(),
                href: None,
                icon: None,
            },
        ],
        &body,
    )
}
