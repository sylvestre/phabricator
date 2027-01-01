//! The page of a form (`/transactions/editengine/<engine>/view/<key>/`,
//! `PhabricatorEditEngineConfigurationViewController`) in the Phabricator
//! style: the form's status and view policy, the curtain of its actions,
//! a preview of its fields (`setIsPreview(true)`: every control disabled,
//! the hidden ones marked "Hidden", the locked ones "Locked") for a new
//! object, and the timeline of a saved form.
//!
//! The fields come from the catalog of the engine's fields
//! ([`super::fields`]), and their values are those of a new object, which
//! each engine's fields read here (a new calendar event starts at the next
//! hour of the viewer's zone). Left to PHP (`421`): the modern style,
//! query strings, forms with default values or a preamble, the fields of a
//! new revision for logged-out visitors, new events near a change of the
//! zone's offset, forms with referenced files or flags, and the
//! transactions of forms Rust doesn't title.
//!
//! The defaults form of a form (`/transactions/editengine/<engine>/
//! defaults/<key>/`) draws the same fields, enabled, for those who may
//! edit the form.

use std::collections::HashSet;
use std::sync::Arc;

use axum::extract::{Path, RawQuery, State};
use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_harbormaster::web::{Transaction, TransactionTable};
use phab_core::Phid;
use phab_policy::Capability;
use serde_json::{Value, json};

use super::{Engine, Form, can_edit, crumbs, engine, fields, load_form};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::Scope;
use crate::herald::rule_page::{Piece, author_images, build_events, load_colored_timeline};
use crate::page_handles::PageHandles;
use crate::phui::form::{Control, Token};
use crate::phui::page::{self, Chrome, Page};
use crate::phui::views::{Action, Crumb, Header, ObjectBox, Tag};
use crate::phui::{Attrs, Resources, TagView, div, timeline};
use crate::policy_control::Policies;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;

/// `GET /transactions/editengine/<engine>/view/<key>/`, for anyone who
/// sees the form (logged-out visitors of a public install included).
pub(crate) async fn view<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    headers: HeaderMap,
    Path((engine_key, key)): Path<(String, String)>,
    RawQuery(query): RawQuery,
) -> Result<Response, PageError> {
    if style != Style::Phabricator {
        return Err(PageError::Fallback("the modern style of form previews"));
    }
    if let Some(reason) = page::unsupported_request(query.as_deref()) {
        return Err(PageError::Fallback(reason));
    }
    if query.as_deref().is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("query parameters"));
    }
    let state = state.as_ref();
    let engine = engine(state, &viewer, &engine_key).await?;
    let form = load_form(state, &viewer, (engine, &key), false).await?;
    render(state, &viewer, &headers, engine, &form).await
}

/// The object policies of the engines' objects, by engine.
fn rules(engine: &Engine) -> &'static [(&'static str, &'static str, &'static str)] {
    match engine.key {
        "differential.revision" => &[
            ("differential.reviewers", "Reviewers", "fa-cube"),
            ("subscriptions.subscribers", "Subscribers", "fa-cube"),
        ],
        "files.file" => &[("subscriptions.subscribers", "Subscribers", "fa-cube")],
        "projects.project" => &[("project.members", "Project Members", "fa-users")],
        "calendar.event" => &[
            ("calendar.event.host", "Event Host", "fa-cube"),
            ("calendar.event.invitees", "Event Invitees", "fa-cube"),
            ("subscriptions.subscribers", "Subscribers", "fa-cube"),
        ],
        _ => &[],
    }
}

/// The PHID type of the engine's objects, which the custom policy dialog
/// of a new object names (`/policy/edit/type/<type>/`).
fn phid_type(engine: &Engine) -> Result<&'static str, PageError> {
    Ok(match engine.key {
        "differential.revision" => "DREV",
        "files.file" => "FILE",
        "projects.project" => "PROJ",
        "transactions.editengine.config" => "FORM",
        "calendar.event" => "CEVT",
        _ => return Err(PageError::Fallback("the fields of an engine not ported")),
    })
}

/// The policies of a new object of the engine (`initializeNew...()`), by
/// capability: revisions' default view policy for both, files' default
/// view policy, projects' defaults, and the most open policy of forms.
fn new_policies(state: &impl WebState, engine: &Engine) -> Vec<(&'static str, String)> {
    let config = state.config();
    let applications = phab_policy::ApplicationPolicies::from_config(config);
    let custom = |capability: &'static str| {
        applications
            .policy(engine.application, Capability(capability), false)
            .to_owned()
    };
    match engine.key {
        "differential.revision" => {
            let view = custom("differential.default.view");
            vec![("view", view.clone()), ("edit", view)]
        }
        "files.file" => vec![("view", custom("files.default.view"))],
        "projects.project" => vec![
            ("view", custom("project.default.view")),
            ("edit", custom("project.default.edit")),
            ("join", custom("project.default.join")),
        ],
        "calendar.event" => vec![
            ("view", custom("calendar.event.default.view")),
            ("edit", custom("calendar.event.default.edit")),
        ],
        _ => vec![(
            "view",
            if config.allow_public() {
                "public"
            } else {
                "users"
            }
            .to_owned(),
        )],
    }
}

/// A tokenizer of an edit field without tokens.
fn tokenizer(
    (label, name): (&str, &str),
    (datasource, placeholder): (&str, &str),
    limit: Option<i64>,
) -> Control {
    Control::EditTokenizer {
        label: label.to_owned(),
        name: name.to_owned(),
        datasource: datasource.to_owned(),
        placeholder: placeholder.to_owned(),
        tokens: Vec::new(),
        limit,
        initial: Vec::new(),
    }
}

/// A text field without a value (`null`), or with one.
fn text(label: &str, name: &str, value: Option<&str>, required: bool) -> Control {
    Control::EditText {
        label: label.to_owned(),
        name: name.to_owned(),
        value: value.map(str::to_owned),
        required,
        caption: None,
    }
}

/// What the fields of a new object need: its policies with their
/// options, the viewer's author token, the remarkup controls' chunk
/// threshold.
struct NewObject {
    policies: Vec<(&'static str, String)>,
    options: Policies,
    edit_uri: String,
    author: Vec<Token>,
    chunk_threshold: Option<i64>,
    /// A new calendar event's start and end, and the controls of its
    /// dates, in the viewer's zone and formats.
    event: Option<NewEvent>,
}

/// What the fields of a new calendar event show.
struct NewEvent {
    start: Control,
    end: Control,
    until: Control,
    /// The viewer, its only invitee (`Unknown Object (????)` for a
    /// logged-out visitor, whose PHID is null).
    invitees: Vec<Token>,
    invitee: String,
}

impl NewObject {
    fn remarkup(&self, label: &str, name: &str, required: bool) -> Control {
        Control::Remarkup {
            label: label.to_owned(),
            name: name.to_owned(),
            value: String::new(),
            required,
            chunk_threshold: self.chunk_threshold,
        }
    }

    fn policy(&self, label: &str, name: &str, capability: &str) -> Result<Control, PageError> {
        let value = self
            .policies
            .iter()
            .find(|(known, _)| *known == capability)
            .map(|(_, value)| value.clone())
            .ok_or(PageError::Fallback("policy fields not ported"))?;
        Ok(Control::Policy {
            label: label.to_owned(),
            name: name.to_owned(),
            groups: self.options.groups(capability, &value)?,
            value,
            capability: capability.to_owned(),
            edit_uri: self.edit_uri.clone(),
        })
    }
}

/// The control of a field of a new object (`buildControl()`), `None`
/// for fields which draw nothing: the actions of revisions, Mozilla's
/// uplift request, the handles of projects (no parent or milestone) and
/// the space (no spaces: the policy controls refuse them otherwise).
#[allow(clippy::too_many_lines)]
fn control(
    state: &impl WebState,
    engine: &Engine,
    field: &fields::Field,
    new: &NewObject,
    viewer: &WebUser,
) -> Result<Option<Control>, PageError> {
    if engine.key == "calendar.event" {
        return event_control(field, new);
    }
    let not_ported = || PageError::Fallback("form preview fields not ported");
    let key = field.key.as_str();
    let policy_label = |capability: &str| match capability {
        "view" => "Visible To",
        "edit" => "Editable By",
        _ => "Joinable By",
    };
    if let Some(capability) = key.strip_prefix("policy.") {
        return new
            .policy(policy_label(capability), key, capability)
            .map(Some);
    }
    let mailable = (
        "PhabricatorMetaMTAMailableDatasource",
        "Type a user, project, package, or mailing list name...",
    );
    Ok(Some(match (engine.key, key) {
        ("differential.revision", "title") => text("Title", key, Some(""), true),
        ("differential.revision", "author") => {
            if viewer.is_anonymous() {
                return Err(PageError::Fallback(
                    "the author of a new revision of a logged-out visitor",
                ));
            }
            let phid = &viewer.user.phid;
            Control::EditTokenizer {
                label: "Author".to_owned(),
                name: key.to_owned(),
                datasource: "PhabricatorPeopleDatasource".to_owned(),
                placeholder: "Type a username...".to_owned(),
                tokens: new.author.clone(),
                limit: Some(1),
                initial: vec![phid.as_str().to_owned()],
            }
        }
        ("differential.revision", "summary") => new.remarkup("Summary", key, false),
        ("differential.revision", "testPlan") => {
            let required = state
                .config()
                .value("differential.require-test-plan-field")
                .is_none_or(phab_core::php::is_truthy);
            new.remarkup("Test Plan", key, required)
        }
        ("differential.revision", "reviewers") => tokenizer(
            ("Reviewers", key),
            (
                "DifferentialReviewerDatasource",
                "Type a user, project, or package name...",
            ),
            None,
        ),
        ("differential.revision", "repositoryPHID") => tokenizer(
            ("Repository", key),
            ("DiffusionRepositoryDatasource", "Type a repository name..."),
            Some(1),
        ),
        ("differential.revision" | "files.file", "projectPHIDs") => tokenizer(
            ("Tags", key),
            ("PhabricatorProjectDatasource", "Type a project name..."),
            None,
        ),
        ("differential.revision" | "files.file", "subscriberPHIDs") => {
            tokenizer(("Subscribers", key), mailable, None)
        }
        ("differential.revision", "differential:bugzilla-bug-id") => Control::EditText {
            label: "Bugzilla Bug ID".to_owned(),
            name: key.to_owned(),
            value: None,
            required: false,
            caption: Some("Example: <tt>2345</tt>".to_owned()),
        },
        ("differential.revision", "differential:uplift-request") => return Ok(None),
        ("differential.revision", _)
            if matches!(
                field.class.as_str(),
                "PhabricatorApplyEditField" | "DifferentialAIChangeApproveEditField"
            ) =>
        {
            return Ok(None);
        }
        ("files.file" | "transactions.editengine.config", "name") => text("Name", key, None, false),
        ("files.file", "alt") => text("Alt Text", key, None, false),
        ("projects.project", "parent" | "milestone" | "milestone.previous" | "spacePHID") => {
            return Ok(None);
        }
        ("projects.project", "name") => text("Name", key, None, true),
        ("projects.project", "std:project:internal:description") => {
            new.remarkup("Description", key, false)
        }
        ("projects.project", "icon") => {
            let config = state.config();
            let (Some(icon), _) = phab_app_project::web::default_icon_and_color(config) else {
                return Err(PageError::Fallback("icon sets without defaults"));
            };
            let display = phab_app_project::web::set_icons(config)
                .ok_or(PageError::Fallback("unusual project icons"))?
                .into_iter()
                .find(|set_icon| set_icon.key == icon)
                .map(|set_icon| (set_icon.icon, set_icon.label));
            Control::IconSet {
                label: "Icon".to_owned(),
                name: key.to_owned(),
                value: icon,
                display,
                select_uri: "/file/iconset/projects/select/".to_owned(),
                button_text: "Choose Icon...".to_owned(),
            }
        }
        ("projects.project", "color") => {
            let config = state.config();
            let (_, Some(color)) = phab_app_project::web::default_icon_and_color(config) else {
                return Err(PageError::Fallback("icon sets without defaults"));
            };
            Control::Select {
                label: "Color".to_owned(),
                name: key.to_owned(),
                value: Some(color),
                options: phab_app_project::web::Choices::load(config).colors,
            }
        }
        // `PhabricatorStringListEditField` of an empty list.
        ("projects.project", "slugs") => text("Additional Hashtags", key, Some(""), false),
        ("projects.project", "members") => tokenizer(
            ("Initial Members", key),
            ("PhabricatorPeopleDatasource", "Type a username..."),
            None,
        ),
        ("transactions.editengine.config", "preamble") => new.remarkup("Preamble", key, false),
        _ => return Err(not_ported()),
    }))
}

/// The control of a field of a new calendar event
/// (`PhabricatorCalendarEventEditEngine::buildCustomEditFields()` and the
/// extensions' fields), `None` for the space (no spaces, as for projects).
fn event_control(field: &fields::Field, new: &NewObject) -> Result<Option<Control>, PageError> {
    let event = new
        .event
        .as_ref()
        .ok_or(PageError::Fallback("form preview fields not ported"))?;
    let key = field.key.as_str();
    let select = |label: &str, value: Option<&str>, options: &[(&str, &str)]| Control::Select {
        label: label.to_owned(),
        name: key.to_owned(),
        value: value.map(str::to_owned),
        options: options
            .iter()
            .map(|(value, text)| ((*value).to_owned(), (*text).to_owned()))
            .collect(),
    };
    Ok(Some(match key {
        "spacePHID" => return Ok(None),
        "name" => text("Name", key, None, true),
        // `getControlID()`, drawn as the box's ID: set early, in the
        // order the fields are appended ([`early_ids()`]).
        "isAllDay" => Control::BoolCheckbox {
            name: key.to_owned(),
            text: "All Day Event".to_owned(),
            checked: false,
        },
        "start" => event.start.clone(),
        "end" => event.end.clone(),
        "inviteePHIDs" => Control::EditTokenizer {
            label: "Invitees".to_owned(),
            name: key.to_owned(),
            datasource: "PhabricatorMetaMTAMailableDatasource".to_owned(),
            placeholder: "Type a user, project, package, or mailing list name...".to_owned(),
            tokens: event.invitees.clone(),
            limit: None,
            initial: vec![event.invitee.clone()],
        },
        "description" => new.remarkup("Description", key, false),
        "icon" => Control::IconSet {
            label: "Icon".to_owned(),
            name: key.to_owned(),
            value: "fa-calendar".to_owned(),
            display: Some(("fa-calendar".to_owned(), "Default".to_owned())),
            select_uri: "/file/iconset/calendar.event/select/".to_owned(),
            button_text: "Choose Icon...".to_owned(),
        },
        // Hidden, always true: it makes the event recurring.
        "isRecurring" => select(
            "Recurring",
            Some("1"),
            &[("0", "One-Time Event"), ("1", "Recurring Event")],
        ),
        "frequency" => select(
            "Frequency",
            None,
            &[
                ("DAILY", "Daily"),
                ("WEEKLY", "Weekly"),
                ("MONTHLY", "Monthly"),
                ("YEARLY", "Yearly"),
            ],
        ),
        "until" => event.until.clone(),
        "policy.view" => new.policy("Visible To", key, "view")?,
        "policy.edit" => new.policy("Editable By", key, "edit")?,
        "projectPHIDs" => tokenizer(
            ("Tags", key),
            ("PhabricatorProjectDatasource", "Type a project name..."),
            None,
        ),
        "subscriberPHIDs" => tokenizer(
            ("Subscribers", key),
            (
                "PhabricatorMetaMTAMailableDatasource",
                "Type a user, project, package, or mailing list name...",
            ),
            None,
        ),
        _ => return Err(PageError::Fallback("form preview fields not ported")),
    }))
}

/// `PhabricatorCalendarEvent::newDefaultEventDateTimes()`: the next hour
/// of the viewer's zone (an hour later, minutes and seconds zeroed), and
/// an hour after it. PHP adds the hour to the wall clock: around a change
/// of the zone's offset, left to PHP.
fn new_event_times(zone: &jiff::tz::TimeZone, now: i64) -> Result<(i64, i64), PageError> {
    let near_change = || PageError::Fallback("new events near a change of the zone's offset");
    let now = jiff::Timestamp::from_second(now).map_err(|_| near_change())?;
    let hours = |count: i64| {
        now.checked_add(jiff::Span::new().hours(count))
            .map_err(|_| near_change())
    };
    if zone.to_offset(now) != zone.to_offset(hours(3)?) {
        return Err(near_change());
    }
    let start = hours(1)?
        .to_zoned(zone.clone())
        .with()
        .minute(0)
        .second(0)
        .subsec_nanosecond(0)
        .build()
        .map_err(|_| near_change())?
        .timestamp()
        .as_second();
    Ok((start, start + 3600))
}

/// The controls of the form's fields for a new object: the preview's
/// (`appendToForm()` in preview mode: disabled, hidden fields marked,
/// locked ones too), or with `defaults` those of the defaults form
/// (`setIsEditDefaults(true)`: the defaultable fields, as they are).
async fn field_controls<S: WebState>(
    state: &S,
    (viewer, chrome): (&WebUser, &Chrome),
    (engine, form): (&Engine, &Form),
    defaults: bool,
) -> Result<Vec<Control>, PageError> {
    let fields = fields::for_form(state.config(), form)?;
    let policies = new_policies(state, engine);
    let values: Vec<&str> = policies.iter().map(|(_, value)| value.as_str()).collect();
    let options = Policies::load(state, viewer, &values, rules(engine)).await?;
    let author = if engine.key == "differential.revision" && !viewer.is_anonymous() {
        let phid = viewer.user.phid.as_str().to_owned();
        crate::revision_edit_page::tokens(state, viewer, &[phid]).await?
    } else {
        Vec::new()
    };
    let chunk_threshold = phab_app_files::storage::Engines::from_config(state.config())
        .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?
        .chunk_threshold();
    let event = if engine.key == "calendar.event" {
        let (start, end) = new_event_times(chrome.zone(), chrome.now())?;
        let date = |label: &str, name: &str, epoch: i64| {
            chrome
                .date_control_at(label, name, epoch)
                .ok_or(PageError::Fallback("unusual dates"))
        };
        let (invitees, invitee) = if viewer.is_anonymous() {
            let token = Token {
                key: String::new(),
                value: "Unknown Object (????)".to_owned(),
                icon: None,
                color: Some("blue".to_owned()),
                kind: "object",
            };
            (vec![token], String::new())
        } else {
            let phid = viewer.user.phid.as_str().to_owned();
            let tokens =
                crate::revision_edit_page::tokens(state, viewer, std::slice::from_ref(&phid))
                    .await?;
            (tokens, phid)
        };
        Some(NewEvent {
            start: date("Start", "start", start)?,
            end: date("End", "end", end)?,
            until: chrome.date_control("Repeat Until", "until"),
            invitees,
            invitee,
        })
    } else {
        None
    };
    let new = NewObject {
        policies,
        options,
        edit_uri: format!("/policy/edit/type/{}/", phid_type(engine)?),
        author,
        chunk_threshold,
        event,
    };
    let mut controls = Vec::new();
    for field in fields
        .iter()
        .filter(|field| field.form && (field.defaultable || !defaults))
    {
        let Some(control) = control(state, engine, field, &new, viewer)? else {
            continue;
        };
        if defaults {
            controls.push(Control::Enabled(Box::new(control)));
            continue;
        }
        let control = Control::Disabled(Box::new(control));
        controls.push(if field.hidden {
            Control::Error(
                Box::new(Control::PreviewHidden(Box::new(control))),
                "Hidden".to_owned(),
            )
        } else if field.locked {
            Control::Error(Box::new(control), "Locked".to_owned())
        } else {
            control
        });
    }
    Ok(controls)
}

/// The IDs PHP's fields take as they are appended to the form, before
/// it renders (`getControlID()` of the checkboxes of boolean fields):
/// allocated in order, after the curtain's.
fn early_ids(resources: &mut Resources, controls: Vec<Control>) -> Vec<Control> {
    fn early(control: Control, resources: &mut Resources) -> Control {
        match control {
            Control::BoolCheckbox { .. } => {
                let id = resources.unique_id();
                Control::WithId(Box::new(control), id)
            }
            Control::Disabled(inner) => Control::Disabled(Box::new(early(*inner, resources))),
            Control::Enabled(inner) => Control::Enabled(Box::new(early(*inner, resources))),
            Control::PreviewHidden(inner) => {
                Control::PreviewHidden(Box::new(early(*inner, resources)))
            }
            Control::Error(inner, message) => {
                Control::Error(Box::new(early(*inner, resources)), message)
            }
            other => other,
        }
    }
    controls
        .into_iter()
        .map(|control| early(control, resources))
        .collect()
}

/// The defaults form of a form the viewer may edit
/// (`PhabricatorEditEngineConfigurationDefaultsController`), `key` the
/// form's key in the URI, which the cancel button and the crumb link to.
pub(super) async fn defaults_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (engine, form, key): (&Engine, &Form, &str),
) -> Result<Response, PageError> {
    if form
        .property("defaults")
        .is_some_and(|defaults| !matches!(defaults, Value::Array(list) if list.is_empty()))
    {
        return Err(PageError::Fallback("forms with default values"));
    }
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut controls = field_controls(state, (viewer, &chrome), (engine, form), true).await?;
    let cancel = super::view_uri(engine, key);
    controls.push(Control::SubmitCancel {
        value: "Save Defaults".to_owned(),
        cancel_uri: cancel.clone(),
    });
    let mut resources = Resources::new(0);
    let mut footer = crate::phui::layout::info_view_icon(
        &mut resources,
        "warning",
        None,
        Some("You are editing the default values for this form."),
    );
    let mut form_box = ObjectBox::new();
    form_box.header = Some(Header::new("Form"));
    form_box.background = Some("phui-box-blue-property".to_owned());
    let user_name = viewer.user.user_name.clone();
    let csrf = viewer.csrf_token.clone();
    form_box.children = Box::new(move |resources: &mut Resources| {
        crate::phui::form::form_view_with(resources, &csrf, &user_name, None, &[], &controls)
    });
    footer.push_str(&form_box.render(&mut resources));
    let header = Header {
        icon: Some("fa-pencil".to_owned()),
        ..Header::new("Edit Form Defaults")
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column_footer(&mut resources, &header, &footer);
    let mut page_crumbs = crumbs(engine);
    page_crumbs.extend([
        Crumb {
            // `pht('Form %d')` of a builtin form's null ID.
            name: format!("Form {}", form.id.unwrap_or(0)),
            href: Some(cancel),
            icon: None,
        },
        Crumb {
            name: "Edit Defaults".to_owned(),
            href: None,
            icon: None,
        },
    ]);
    let page = Page {
        title: "Edit Form Defaults".to_owned(),
        application: &crate::transactions::TRANSACTIONS_DIALOG,
        crumb_actions: Vec::new(),
        crumbs: page_crumbs,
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

/// `renderValue()` of a form transaction's value: text, `null` empty.
fn value(value: &Value) -> Result<Piece, PageError> {
    let text = match value {
        Value::Null => "",
        Value::String(text) => text,
        _ => return Err(PageError::Fallback("an unusual form transaction")),
    };
    Ok(Piece::Html(format!(
        "<span class=\"phui-timeline-value\">{}</span>",
        escape(text)
    )))
}

/// `getTitle()`, `getIcon()` and `getColor()` of a form's transactions
/// (`PhabricatorEditEngineTransactionType`s and the core creation), with
/// the "(Show Details)" link of those with a change detail view.
fn title(
    transaction: &Transaction,
    object: &Phid,
) -> Result<(&'static str, Option<&'static str>, Vec<Piece>), PageError> {
    let author = Piece::Link(transaction.author_phid.clone());
    let text = |html: &str| Piece::Html(html.to_owned());
    let details = || {
        Piece::Html(format!(
            " <a href=\"/transactions/detail/{}/\" data-sigil=\"workflow\">(Show Details)</a>",
            escape(transaction.phid.as_str())
        ))
    };
    let new_is_true = phab_core::php::is_truthy(&transaction.new_value);
    let pieces = match transaction.transaction_type.as_str() {
        "core:create" => vec![
            author,
            Piece::Discard(object.clone()),
            text(" created this object."),
        ],
        "editengine.config.name" => {
            let old = transaction.old_value.as_str().unwrap_or_default();
            if old.is_empty() {
                vec![
                    author,
                    text(" named this form "),
                    value(&transaction.new_value)?,
                    text("."),
                ]
            } else {
                vec![
                    author,
                    text(" renamed this form from "),
                    value(&transaction.old_value)?,
                    text(" to "),
                    value(&transaction.new_value)?,
                    text("."),
                ]
            }
        }
        "editengine.config.preamble" => vec![
            author,
            text(" updated the preamble for this form."),
            details(),
        ],
        "editengine.config.order" => vec![
            author,
            text(" reordered the fields in this form."),
            details(),
        ],
        "editengine.config.locks" => vec![
            author,
            text(" changed locked and hidden fields."),
            details(),
        ],
        "editengine.config.disable" => {
            let (icon, color, sentence) = if new_is_true {
                ("fa-ban", "indigo", " disabled this form.")
            } else {
                ("fa-check", "green", " enabled this form.")
            };
            return Ok((icon, Some(color), vec![author, text(sentence)]));
        }
        "editengine.config.default.create" => vec![
            author,
            text(if new_is_true {
                " added this form to the &quot;Create&quot; menu."
            } else {
                " removed this form from the &quot;Create&quot; menu."
            }),
        ],
        "editengine.config.isedit" => vec![
            author,
            text(if new_is_true {
                " marked this form as an edit form."
            } else {
                " unmarked this form as an edit form."
            }),
        ],
        "editengine.order.create" => vec![
            author,
            text(" changed the order in which this form appears in the &quot;Create&quot; menu."),
        ],
        "editengine.order.edit" => vec![
            author,
            text(" changed the order in which this form appears in the &quot;Edit&quot; menu."),
        ],
        _ => return Err(PageError::Fallback("a form transaction not ported")),
    };
    Ok(("fa-pencil", None, pieces))
}

/// The curtain's actions (`buildCurtainView()`).
fn actions(engine: &Engine, form: &Form, can_edit: bool) -> Vec<Action> {
    let key = form.identifier();
    let base = format!("/transactions/editengine/{}", engine.key);
    let action =
        |name: &str, icon: &str, href: String, (workflow, disabled): (bool, bool)| Action {
            icon: Some(icon.to_owned()),
            workflow,
            disabled,
            ..Action::link(name, href)
        };
    let mut actions = Vec::new();
    let can_edit = if form.id.is_some() {
        actions.push(action(
            "Edit Form Configuration",
            "fa-pencil",
            format!("{base}/edit/{key}/"),
            (!can_edit, !can_edit),
        ));
        can_edit
    } else {
        actions.push(action(
            "Make Editable",
            "fa-pencil",
            format!("{base}/save/{key}/"),
            (true, !can_edit),
        ));
        false
    };
    actions.push(action(
        "Use Form",
        "fa-th-list",
        format!("{}form/{key}/", engine_edit_uri(engine)),
        (false, false),
    ));
    actions.push(action(
        "Change Default Values",
        "fa-paint-brush",
        format!("{base}/defaults/{key}/"),
        (!can_edit, !can_edit),
    ));
    let dialog = (true, !can_edit);
    actions.push(action(
        "Change Field Order",
        "fa-sort-alpha-asc",
        format!("{base}/reorder/{key}/"),
        dialog,
    ));
    actions.push(action(
        "Lock / Hide Fields",
        "fa-lock",
        format!("{base}/lock/{key}/"),
        dialog,
    ));
    if engine.key == "projects.project" {
        actions.push(action(
            "Change Form Subtype",
            "fa-drivers-license-o",
            format!("{base}/subtype/{key}/"),
            dialog,
        ));
    }
    let (name, icon) = if form.is_disabled {
        ("Enable Form", "fa-check")
    } else {
        ("Disable Form", "fa-ban")
    };
    actions.push(action(name, icon, format!("{base}/disable/{key}/"), dialog));
    let (name, icon) = if form.is_default {
        ("Unmark as \"Create\" Form", "fa-minus")
    } else {
        ("Mark as \"Create\" Form", "fa-plus")
    };
    actions.push(action(
        name,
        icon,
        format!("{base}/defaultcreate/{key}/"),
        dialog,
    ));
    let (name, icon) = if form.is_edit {
        ("Unmark as \"Edit\" Form", "fa-minus")
    } else {
        ("Mark as \"Edit\" Form", "fa-plus")
    };
    actions.push(action(
        name,
        icon,
        format!("{base}/defaultedit/{key}/"),
        dialog,
    ));
    actions
}

/// `getEditURI()` of the engine's objects, before `form/<key>/`.
fn engine_edit_uri(engine: &Engine) -> String {
    match engine.key {
        "differential.revision" => "/differential/revision/edit/".to_owned(),
        "files.file" => "/file/edit/".to_owned(),
        "projects.project" => "/project/edit/".to_owned(),
        "calendar.event" => "/calendar/event/edit/".to_owned(),
        _ => format!("/transactions/editengine/{}/edit/", engine.key),
    }
}

/// The curtain: the actions and the "Referenced Files" panel of the
/// curtain extensions.
fn curtain(resources: &mut Resources, action_list_id: &str, actions: &[Action]) -> String {
    resources.require("phui-curtain-view-css");
    let list = crate::phui::views::action_list_with_id(resources, actions, Some(action_list_id));
    let content = format!(
        "{}{}",
        div("phui-curtain-panel-header", "Referenced Files"),
        div(
            "phui-curtain-panel-body",
            &crate::object_curtain::ref_list(resources, "")
        )
    );
    let panel = TagView::default().render(
        resources,
        "div",
        Attrs::new().with("class", "phui-curtain-panel"),
        Some(&content),
    );
    let mut curtain_box = ObjectBox::new();
    curtain_box
        .classes
        .push("phui-two-column-properties".to_owned());
    curtain_box.children = Box::new(move |_| format!("{list}{panel}"));
    let rendered = curtain_box.render(resources);
    TagView::default().render(resources, "div", Attrs::new(), Some(&rendered))
}

#[expect(
    clippy::too_many_lines,
    reason = "PHP renders the page in one method, whose order the IDs follow"
)]
async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    engine: &Engine,
    form: &Form,
) -> Result<Response, PageError> {
    if form
        .property("defaults")
        .is_some_and(|defaults| !matches!(defaults, Value::Array(list) if list.is_empty()))
    {
        return Err(PageError::Fallback("forms with default values"));
    }
    if form
        .property("preamble")
        .and_then(Value::as_str)
        .is_some_and(|preamble| !preamble.is_empty())
    {
        return Err(PageError::Fallback("forms with a preamble"));
    }
    let view_policy = crate::herald::webhook_page::policy_icon_name(&form.view_policy)?;
    let chrome = Chrome::load(state, viewer, headers).await?;
    let controls = field_controls(state, (viewer, &chrome), (engine, form), false).await?;
    let can_edit = can_edit(state, viewer, engine).await?;
    let scope = Scope::new(state, viewer);
    let transactions = match &form.phid {
        Some(phid) => {
            crate::object_curtain::refuse_files_and_flags(state, viewer, phid).await?;
            phab_app_harbormaster::web::transactions(
                state.database(),
                TransactionTable::EditEngineConfig,
                phid,
            )
            .await?
        }
        None => Vec::new(),
    };
    let object = form.phid.clone().unwrap_or_else(|| Phid::new(""));
    let groups = load_colored_timeline(
        state,
        &scope,
        &transactions,
        crate::herald::rule_page::should_hide,
        |transaction| title(transaction, &object),
    )
    .await?;
    let timeline_authors: HashSet<Phid> = groups
        .iter()
        .flatten()
        .map(|item| item.transaction.author_phid.clone())
        .collect();
    let timeline_authors: Vec<Phid> = timeline_authors.into_iter().collect();
    let page_handles = PageHandles::load(state, viewer, &timeline_authors).await?;
    let images = author_images(state, &timeline_authors).await?;

    let mut resources = Resources::new(0);
    let action_list_id = resources.unique_id();
    let controls = early_ids(&mut resources, controls);
    let mut main = crate::phui::layout::info_view_icon(
        &mut resources,
        "warning",
        None,
        Some("This is a preview of the current form configuration."),
    );
    let mut form_box = ObjectBox::new();
    form_box.header = Some(Header::new("Form Preview"));
    form_box.background = Some("phui-box-blue-property".to_owned());
    let user_name = viewer.user.user_name.clone();
    let csrf = viewer.csrf_token.clone();
    form_box.children = Box::new(move |resources: &mut Resources| {
        crate::phui::form::form_view_with(resources, &csrf, &user_name, None, &[], &controls)
    });
    main.push_str(&form_box.render(&mut resources));
    if form.id.is_some() {
        let events = build_events(&mut resources, &page_handles, &groups, &images)?;
        main.push_str(&timeline::render(
            &mut resources,
            &chrome,
            &events,
            &json!([]),
            true,
        ));
    }
    let side = curtain(
        &mut resources,
        &action_list_id,
        &actions(engine, form, can_edit),
    );
    let status = if form.is_disabled {
        ("fa-ban", "indigo", "Disabled")
    } else {
        ("fa-check", "green", "Enabled")
    };
    let header = Header {
        icon: Some("fa-pencil".to_owned()),
        action_list_id: Some(action_list_id),
        status: Some(Tag {
            name: status.2.to_owned(),
            icon: Some(status.0.to_owned()),
            color: Some(status.1.to_owned()),
            view: TagView::default(),
            ..Tag::default()
        }),
        policy: Some((
            form.phid
                .as_ref()
                .map(|phid| phid.as_str().to_owned())
                .unwrap_or_default(),
            view_policy.0.to_owned(),
            view_policy.1.to_owned(),
        )),
        ..Header::new(format!("Edit Form: {}", form.display_name()))
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column(&mut resources, &[], &main, &side, &header);
    let title = match form.id {
        Some(id) => format!("Form {id}"),
        None => "Builtin".to_owned(),
    };
    let mut page_crumbs = crumbs(engine);
    page_crumbs.push(Crumb {
        name: title.clone(),
        href: None,
        icon: None,
    });
    let page = Page {
        title,
        application: &crate::transactions::TRANSACTIONS_DIALOG,
        crumb_actions: Vec::new(),
        crumbs: page_crumbs,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn zone(name: &str) -> jiff::tz::TimeZone {
        jiff::tz::TimeZone::get(name).unwrap()
    }

    fn at(text: &str) -> i64 {
        text.parse::<jiff::Timestamp>().unwrap().as_second()
    }

    #[test]
    fn new_events_start_at_the_next_hour_of_the_viewers_zone() {
        // 1:25 AM: 2 AM to 3 AM.
        assert_eq!(
            new_event_times(&zone("UTC"), at("2027-01-01T01:25:00Z")).unwrap(),
            (at("2027-01-01T02:00:00Z"), at("2027-01-01T03:00:00Z"))
        );
        // On the hour: the next one.
        assert_eq!(
            new_event_times(&zone("UTC"), at("2027-01-01T01:00:00Z")).unwrap(),
            (at("2027-01-01T02:00:00Z"), at("2027-01-01T03:00:00Z"))
        );
        // The hour of the zone: 17:10 UTC is 10:40 PM in Kolkata (+05:30),
        // so 11 PM there.
        assert_eq!(
            new_event_times(&zone("Asia/Kolkata"), at("2027-01-01T17:10:00Z")).unwrap(),
            (at("2027-01-01T17:30:00Z"), at("2027-01-01T18:30:00Z"))
        );
        // Near a change of the offset (New York, 2027-03-14 at 2 AM), PHP
        // adds the hour to the wall clock: PHP's.
        assert!(new_event_times(&zone("America/New_York"), at("2027-03-14T05:30:00Z")).is_err());
        assert!(new_event_times(&zone("America/New_York"), at("2027-03-14T09:30:00Z")).is_ok());
    }
}
