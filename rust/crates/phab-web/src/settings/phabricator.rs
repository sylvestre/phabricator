//! The settings panels in the Phabricator style: what
//! `PhabricatorSettingsMainController` and, for the forms of settings,
//! `PhabricatorEditEngine::buildEditResponse()` render around a panel (the
//! side navigation of the panels, the crumbs, the "Edit Settings" header),
//! and each panel's box as PHP draws it.
//!
//! Left to PHP (`421`), on top of what the page's chrome can't draw: query
//! strings but the ones the panels read, authentication factors (no
//! install Rust was checked on has any), viewers who are away (their
//! handle in the session list shows it), and stored editor patterns which
//! no longer validate ([`edit_form()`]).

use axum::response::Response;

use super::form::{FieldView, FormView};
use super::lists::{
    EmailsView, FactorsView, SessionsView, SshKeysView, TemporaryTokensView, TokensView,
};
use super::mail::MailView;
use super::{APPLICATION, Content, NavGroup, PanelRequest};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::form::{self, Control};
use crate::phui::layout::{Table, info_view_icon};
use crate::phui::page::{self, Application, Chrome, Page, SideNav};
use crate::phui::views::{Button, Crumb, Header, Icon, ListItem, ObjectBox, two_column_footer};
use crate::phui::{A, Attrs, Resources, javelin_tag, phutil_tag};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorSettingsApplication`.
/// Settings as the chrome of its dialogs' pages, whose titles name no
/// application.
pub(super) const SETTINGS_DIALOG: Application = Application {
    name: "",
    ..SETTINGS
};

const SETTINGS: Application = Application {
    class: APPLICATION,
    name: "Settings",
    icon: "fa-wrench",
    glyph: "",
    searchable: false,
    help: &[],
};

/// The query parameters a panel reads when it shows: the address list's
/// `?saved=` and the factor list's highlighted `?id=` render the page as
/// it is.
const KEPT_PARAMETERS: [&str; 2] = ["saved", "id"];

/// `renderSideNav()`: the groups' labels and the panels with their icons,
/// the selected one when `selected`.
fn navigation(groups: &[NavGroup], selected: bool) -> Vec<ListItem> {
    let mut items = Vec::new();
    for group in groups {
        items.push(ListItem::label(group.label));
        for item in &group.items {
            let mut link = ListItem::link(item.name, item.uri.clone());
            link.icon = Some(item.icon.to_owned());
            if selected && item.selected {
                link.view.classes.push("phui-list-item-selected".to_owned());
            }
            items.push(link);
        }
    }
    items
}

/// A box of a panel (`newBox()`): a header with its buttons, and content.
fn panel_box(
    resources: &mut Resources,
    title: &str,
    buttons: Vec<Button>,
    content: &str,
) -> String {
    let mut view = ObjectBox::new();
    view.header = Some(Header {
        action_links: buttons,
        ..Header::new(title)
    });
    view.background = Some("phui-box-white-config".to_owned());
    let content = content.to_owned();
    view.children = Box::new(move |_| content);
    view.render(resources)
}

/// [`panel_box()`] without buttons, with the errors of a refused post
/// (`setValidationException()`).
fn panel_box_with_errors(
    resources: &mut Resources,
    (title, errors): (&str, &[String]),
    content: &str,
) -> String {
    let mut view = ObjectBox::new();
    view.header = Some(Header::new(title));
    view.background = Some("phui-box-white-config".to_owned());
    view.validation_errors = errors.to_vec();
    let content = content.to_owned();
    view.children = Box::new(move |_| content);
    view.render(resources)
}

/// A collapsed box of a table (`setTable()`).
fn table_box(resources: &mut Resources, header: Header, table: &Table) -> String {
    let mut view = ObjectBox::new();
    view.header = Some(header);
    view.background = Some("phui-box-white-config".to_owned());
    view.collapsed = true;
    view.children = Box::new(|resources: &mut Resources| table.render(resources));
    view.render(resources)
}

/// A header button which opens a workflow.
fn workflow_button(text: &str, icon: &str, href: String) -> Button {
    let mut button = Button {
        text: Some(text.to_owned()),
        icon: Some(Icon::new(icon)),
        ..Button::link(href)
    };
    button.view.workflow = true;
    button
}

/// A link of a table which opens a workflow (`javelin_tag()` with the
/// `workflow` sigil): its attributes before the sigil, and its text.
fn workflow_link(resources: &mut Resources, attributes: Attrs, text: &str) -> String {
    javelin_tag(
        resources,
        "a",
        attributes.with("sigil", "workflow"),
        Some(&escape(text)),
    )
}

/// The control of a setting (`PhabricatorEditField::appendToForm()`).
fn field_control(field: &FieldView) -> Option<Control> {
    if let Some(groups) = &field.select {
        let value = groups
            .iter()
            .flat_map(|group| &group.options)
            .find(|option| option.selected)
            .map(|option| option.value.clone())
            .unwrap_or_default();
        return Some(Control::SelectGroups {
            label: field.label.to_owned(),
            name: field.key.to_owned(),
            value,
            groups: groups
                .iter()
                .map(|group| {
                    (
                        group.label.clone(),
                        group
                            .options
                            .iter()
                            .map(|option| (option.value.clone(), option.label.clone()))
                            .collect(),
                    )
                })
                .collect(),
        });
    }
    field.text.as_ref().map(|value| Control::Text {
        label: field.label.to_owned(),
        name: field.key.to_owned(),
        value: (!value.is_empty()).then(|| value.clone()),
        placeholder: None,
    })
}

/// `newEditFormHeadContent()` after a save: a `PHUIInfoView` notice, with
/// the icon of its severity.
fn saved_notice(resources: &mut Resources) -> String {
    info_view_icon(resources, "notice", None, Some("Changes saved."))
}

/// The edit engine's form of a panel: the head content (the "Changes
/// saved." notice), the box with the form (posted to the request's path,
/// `action`), then the editor's tables.
///
/// The editor's warning about a stored pattern which no longer validates
/// goes to PHP: PHP reads the pattern from the viewer's settings cache,
/// which keeps only the values valid when it was built, so whether PHP
/// warns depends on that cache.
#[expect(
    clippy::too_many_lines,
    reason = "the panel's form, its controls in PHP's order"
)]
fn edit_form(
    resources: &mut Resources,
    viewer: &WebUser,
    form: &FormView,
    (action, cancel): (&str, Option<&str>),
) -> Result<String, PageError> {
    if form
        .editor
        .as_ref()
        .is_some_and(|editor| editor.warning.is_some())
    {
        return Err(PageError::Fallback(
            "an editor pattern which doesn't validate",
        ));
    }
    let mut footer = String::new();
    if form.saved {
        footer.push_str(&saved_notice(resources));
    }
    let mut controls = Vec::new();
    for field in &form.fields {
        if let Some(instructions) = &field.instructions {
            controls.push(Control::Instructions(instructions.clone()));
        }
        if let Some(control) = field_control(field) {
            // A refused post's form has one field, the refused one.
            let error = form.refusal.as_ref().map(|_| "Invalid");
            controls.push(crate::phui::edit_page::with_error(control, error));
        }
    }
    controls.push(match cancel {
        Some(cancel_uri) => Control::SubmitCancel {
            value: "Save Changes".to_owned(),
            cancel_uri: cancel_uri.to_owned(),
        },
        None => Control::Submit {
            value: "Save Changes".to_owned(),
        },
    });
    let rendered = form::form_view_with(
        resources,
        &viewer.csrf_token,
        &viewer.user.user_name,
        Some(action),
        &[("editEngine", "true")],
        &controls,
    );
    let errors: Vec<String> = form.refusal.iter().cloned().collect();
    footer.push_str(&panel_box_with_errors(
        resources,
        (form.title, &errors),
        &rendered,
    ));
    if let Some(editor) = &form.editor {
        let variables = Table {
            headers: ["Variable", "Replaced With", "Example"]
                .map(str::to_owned)
                .to_vec(),
            column_classes: vec!["center", "pri", "wide"],
            rows: editor
                .variables
                .iter()
                .map(|(key, name, example)| {
                    vec![
                        Some(phutil_tag(
                            "tt",
                            &Attrs::new(),
                            Some(&escape(&format!("%{key}"))),
                        )),
                        Some(escape(name)),
                        Some(escape(example)),
                    ]
                })
                .collect(),
            zebra: true,
            ..Table::default()
        };
        footer.push_str(&table_box(
            resources,
            Header::new("External Editor URI Variables"),
            &variables,
        ));
        let protocols = Table {
            headers: ["Protocol", "Description"].map(str::to_owned).to_vec(),
            column_classes: vec!["pri", "wide"],
            rows: editor
                .protocols
                .iter()
                .map(|(protocol, label)| {
                    let label = label.map_or_else(
                        || phutil_tag("em", &Attrs::new(), Some("Supported Protocol")),
                        escape,
                    );
                    vec![Some(escape(&format!("{protocol}://"))), Some(label)]
                })
                .collect(),
            zebra: true,
            no_data: Some("No allowed editor protocols are configured.".to_owned()),
            ..Table::default()
        };
        let configure = Button {
            text: Some("View Configuration".to_owned()),
            icon: Some(Icon::new("fa-sliders")),
            disabled: !editor.can_configure,
            ..Button::link("/config/edit/uri.allowed-editor-protocols/")
        };
        footer.push_str(&table_box(
            resources,
            Header {
                action_links: vec![configure],
                ..Header::new("Supported Editor Protocols")
            },
            &protocols,
        ));
    }
    Ok(footer)
}

/// `PhabricatorEmailPreferencesSettingsPanel`'s form: the instructions,
/// then one static control per application with a select per tag.
fn mail_form(resources: &mut Resources, viewer: &WebUser, mail: &MailView) -> String {
    let mut controls = vec![Control::Instructions(mail.instructions.clone())];
    for group in &mail.groups {
        let mut html = String::new();
        for tag in &group.tags {
            let mut options = String::new();
            for choice in &tag.choices {
                options.push_str(&phutil_tag(
                    "option",
                    &Attrs::new()
                        .with("selected", choice.selected.then_some("selected"))
                        .with("value", choice.value.to_string())
                        .with("disabled", A::Null),
                    Some(&escape(choice.label)),
                ));
            }
            let select = javelin_tag(
                resources,
                "select",
                Attrs::new().with("name", format!("mailtags[{}]", tag.key)),
                Some(&options),
            );
            html.push_str(&phutil_tag(
                "div",
                &Attrs::new().with("class", "psb"),
                Some(&format!("{select} {}", escape(tag.label))),
            ));
        }
        controls.push(Control::Static {
            label: group.label.to_owned(),
            html,
        });
    }
    controls.push(Control::Submit {
        value: "Save Preferences".to_owned(),
    });
    let rendered = form::form_view_with(
        resources,
        &viewer.csrf_token,
        &viewer.user.user_name,
        None,
        &[],
        &controls,
    );
    panel_box(resources, "Email Preferences", Vec::new(), &rendered)
}

/// `PhabricatorEmailAddressesSettingsPanel`'s list.
fn email_addresses(resources: &mut Resources, emails: &EmailsView) -> String {
    let mut rows = Vec::new();
    let mut row_classes = Vec::new();
    let primary = || {
        phutil_tag(
            "a",
            &Attrs::new().with("class", "button small disabled"),
            Some("Primary"),
        )
    };
    for email in &emails.addresses {
        let button = |resources: &mut Resources, action: &str, text: &str| {
            workflow_link(
                resources,
                Attrs::new()
                    .with("class", "button small button-grey")
                    .with("href", format!("{}?{action}={}", emails.action, email.id)),
                text,
            )
        };
        // PHP builds every button of the row, then picks.
        let verify = button(resources, "verify", "Verify");
        let make_primary = button(resources, "primary", "Make Primary");
        let remove = button(resources, "delete", "Remove");
        let status = if !email.is_verified {
            verify
        } else if email.is_primary {
            primary()
        } else {
            make_primary
        };
        let (remove, class) = if email.is_primary {
            (primary(), Some("highlighted".to_owned()))
        } else {
            (remove, None)
        };
        row_classes.push(class);
        rows.push(vec![
            Some(escape(&email.address)),
            Some(status),
            Some(remove),
        ]);
    }
    let table = Table {
        headers: ["Email", "Status", "Remove"].map(str::to_owned).to_vec(),
        column_classes: vec!["wide", "action", "action"],
        visible: vec![true, true, emails.editable],
        rows,
        row_classes,
        zebra: true,
        ..Table::default()
    };
    let mut buttons = Vec::new();
    if emails.editable {
        buttons.push(workflow_button(
            "Add New Address",
            "fa-plus",
            format!("{}?new=true", emails.action),
        ));
    }
    let table = table.render(resources);
    panel_box(resources, "Email Addresses", buttons, &table)
}

/// `PhabricatorMultiFactorSettingsPanel`'s list, without factors.
fn factors(resources: &mut Resources, factors: &FactorsView) -> Result<String, PageError> {
    if !factors.factors.is_empty() {
        return Err(PageError::Fallback("authentication factors"));
    }
    let table = Table {
        headers: ["", "Name", "Type", "Provider", "Details", "Created", ""]
            .map(str::to_owned)
            .to_vec(),
        column_classes: vec!["", "wide pri", "", "", "", "right", "action"],
        device_visible: vec![true, true, false, false, false, false, true],
        zebra: true,
        no_data: Some(
            "You haven't added any authentication factors to your account yet.".to_owned(),
        ),
        ..Table::default()
    };
    let add = Button {
        disabled: !factors.can_add,
        ..workflow_button(
            "Add Auth Factor",
            "fa-plus",
            format!("{}?new=true", factors.action),
        )
    };
    let help = Button {
        text: Some("Help".to_owned()),
        icon: Some(Icon::new("fa-book")),
        ..Button::link(
            "https://secure.phabricator.com/diviner/find/?name=User%20Guide%3A%20Multi-Factor%20Authentication&type=article&jump=1",
        )
    };
    let table = table.render(resources);
    Ok(panel_box(
        resources,
        "Authentication Factors",
        vec![add, help],
        &table,
    ))
}

/// `PhabricatorConduitTokensSettingsPanel`'s list.
fn conduit_tokens(resources: &mut Resources, chrome: &Chrome, tokens: &TokensView) -> String {
    let mut rows = Vec::new();
    for token in &tokens.tokens {
        let name = workflow_link(
            resources,
            Attrs::new().with("href", format!("/conduit/token/edit/{}/", token.id)),
            &token.name,
        );
        let terminate = workflow_link(
            resources,
            Attrs::new()
                .with("class", "button small button-grey")
                .with("href", format!("/conduit/token/terminate/{}/", token.id))
                .with("tabindex", "-1"),
            "Terminate",
        );
        rows.push(vec![
            Some(name),
            Some(escape(&token.type_name)),
            Some(escape(&chrome.datetime(token.created_epoch))),
            Some(escape(&token.expires_epoch.map_or_else(
                || "Never".to_owned(),
                |epoch| chrome.datetime(epoch),
            ))),
            Some(terminate),
        ]);
    }
    let table = Table {
        headers: ["Token", "Type", "Created", "Expires", ""]
            .map(str::to_owned)
            .to_vec(),
        column_classes: vec!["wide pri", "", "right", "right", "action"],
        rows,
        zebra: true,
        no_data: Some("You don't have any active API tokens.".to_owned()),
        ..Table::default()
    };
    let generate = workflow_button(
        "Generate Token",
        "fa-plus",
        format!("/conduit/token/edit/?objectPHID={}", tokens.user_phid),
    );
    let terminate = Button {
        color: Some("red"),
        tab_index: Some("-1"),
        ..workflow_button(
            "Terminate Tokens",
            "fa-exclamation-triangle",
            format!("/conduit/token/terminate/?objectPHID={}", tokens.user_phid),
        )
    };
    let table = table.render(resources);
    panel_box(
        resources,
        "Active API Tokens",
        vec![generate, terminate],
        &table,
    )
}

/// `PhabricatorSSHKeysSettingsPanel`'s box: the menu of
/// `newKeyActionsMenu()` (rendered first, into the metadata), then the
/// header with its button and `PhabricatorAuthSSHKeyTableView`.
fn ssh_keys(resources: &mut Resources, chrome: &Chrome, keys: &SshKeysView) -> String {
    use crate::phui::views::Action;

    let phid = &keys.user_phid;
    let action = |name: &str, href: String, icon: &str| Action {
        icon: Some(icon.to_owned()),
        ..Action::link(name, href)
    };
    let actions = [
        Action {
            workflow: true,
            ..action(
                "Upload Public Key",
                format!("/auth/sshkey/upload/?objectPHID={phid}"),
                "fa-upload",
            )
        },
        // `assertCanGenerateKeypair()` fails without `ssh-keygen`.
        Action {
            workflow: true,
            disabled: true,
            ..action(
                "Generate Keypair",
                format!("/auth/sshkey/generate/?objectPHID={phid}"),
                "fa-lock",
            )
        },
        action(
            "View History",
            format!("/auth/sshkey/for/{phid}/"),
            "fa-list-ul",
        ),
    ];
    let button = Button {
        text: Some("SSH Key Actions".to_owned()),
        icon: Some(Icon::new("fa-gear")),
        ..Button::link("#")
    }
    .dropdown_menu(resources, &actions);
    let rows = keys
        .keys
        .iter()
        .map(|key| {
            vec![
                Some(key.id.to_string()),
                Some(phutil_tag(
                    "a",
                    &Attrs::new().with("href", format!("/auth/sshkey/view/{}/", key.id)),
                    Some(&escape(&key.name)),
                )),
                None,
                Some(escape(&key.comment)),
                Some(escape(&key.key_type)),
                Some(escape(&chrome.datetime(key.created))),
            ]
        })
        .collect();
    let table = Table {
        headers: ["ID", "Name", "Trusted", "Comment", "Type", "Added"]
            .map(str::to_owned)
            .to_vec(),
        column_classes: vec!["", "wide pri", "center", "", "", "right"],
        visible: vec![false, true, false],
        rows,
        zebra: true,
        no_data: Some("You haven't added any SSH Public Keys.".to_owned()),
        ..Table::default()
    };
    let table = table.render(resources);
    panel_box(resources, "SSH Public Keys", vec![button], &table)
}

/// `PhabricatorSessionsSettingsPanel`'s list.
fn sessions(resources: &mut Resources, chrome: &Chrome, sessions: &SessionsView) -> String {
    let mut rows = Vec::new();
    let mut row_classes = Vec::new();
    for session in &sessions.sessions {
        let button = if session.is_current {
            row_classes.push(Some("highlighted".to_owned()));
            phutil_tag(
                "a",
                &Attrs::new().with("class", "small button button-grey disabled"),
                Some("Current"),
            )
        } else {
            row_classes.push(None);
            workflow_link(
                resources,
                Attrs::new()
                    .with("href", format!("/auth/session/terminate/{}/", session.id))
                    .with("class", "small button button-grey"),
                "Terminate",
            )
        };
        let user = escape(&sessions.user_name);
        rows.push(vec![
            Some(format!(
                r#"<a href="/p/{user}/" class="phui-handle phui-link-person">{user}</a>"#
            )),
            Some(escape(&session.key_prefix)),
            Some(escape(&session.session_type)),
            session.high_security.as_deref().map(escape),
            Some(escape(&chrome.datetime(session.created_epoch))),
            Some(escape(&chrome.date(session.expires_epoch))),
            Some(button),
        ]);
    }
    let table = Table {
        headers: [
            "Identity", "Session", "Type", "HiSec", "Created", "Expires", "",
        ]
        .map(str::to_owned)
        .to_vec(),
        column_classes: vec!["wide", "n", "", "right", "right", "right", "action"],
        rows,
        row_classes,
        zebra: true,
        no_data: Some("You don't have any active sessions.".to_owned()),
        ..Table::default()
    };
    let mut buttons = vec![Button {
        color: Some("red"),
        ..workflow_button(
            "Terminate All Sessions",
            "fa-warning",
            "/auth/session/terminate/all/".to_owned(),
        )
    }];
    if sessions.in_high_security {
        buttons.push(Button {
            color: Some("red"),
            ..workflow_button(
                "Leave High Security",
                "fa-lock",
                "/auth/session/downgrade/".to_owned(),
            )
        });
    }
    let table = table.render(resources);
    panel_box(resources, "Active Login Sessions", buttons, &table)
}

/// `PhabricatorTokensSettingsPanel`'s list.
fn temporary_tokens(
    resources: &mut Resources,
    chrome: &Chrome,
    tokens: &TemporaryTokensView,
) -> String {
    let mut rows = Vec::new();
    for token in &tokens.tokens {
        let button = if token.is_revocable {
            workflow_link(
                resources,
                Attrs::new()
                    .with("href", format!("/auth/token/revoke/{}/", token.id))
                    .with("class", "small button button-grey"),
                "Revoke",
            )
        } else {
            phutil_tag(
                "a",
                &Attrs::new().with("class", "small button button-grey disabled"),
                Some("Revoke"),
            )
        };
        let expiry = token
            .expires
            .map_or_else(|| "Expired".to_owned(), |epoch| chrome.datetime(epoch));
        rows.push(vec![
            Some(escape(&token.type_name)),
            Some(escape(&expiry)),
            Some(button),
        ]);
    }
    let table = Table {
        headers: ["Type", "Expires", ""].map(str::to_owned).to_vec(),
        column_classes: vec!["wide", "right", "action"],
        rows,
        zebra: true,
        no_data: Some("You don't have any active tokens.".to_owned()),
        ..Table::default()
    };
    let revoke = Button {
        color: Some("red"),
        ..workflow_button(
            "Revoke All",
            "fa-warning",
            "/auth/token/revoke/all/".to_owned(),
        )
    };
    let table = table.render(resources);
    panel_box(resources, "Temporary Tokens", vec![revoke], &table)
}

/// `PhabricatorActivitySettingsPanel`: the logs' box, then the pager of a
/// single page in its box.
fn activity(
    resources: &mut Resources,
    chrome: &Chrome,
    viewer: &WebUser,
    logs: &crate::people_logs::RelatedLogs,
) -> Result<String, PageError> {
    let table = logs.table(resources, chrome, viewer, None)?;
    let mut html = panel_box(resources, "Account Activity Logs", Vec::new(), &table);
    resources.require("phui-box-css");
    resources.require("phui-pager-css");
    html.push_str(r#"<div class="phui-box ml "><div class="phui-pager-view"></div></div>"#);
    Ok(html)
}

/// The edit engine's crumbs for a form of settings ("Personal Settings",
/// "Global Defaults" for the global defaults), or the controller's.
fn crumbs(
    panel_name: &str,
    (panel_uri, global): (&str, bool),
    is_form: bool,
    managed: Option<&str>,
) -> Vec<Crumb> {
    let settings = Crumb {
        name: SETTINGS.name.to_owned(),
        href: Some("/settings/".to_owned()),
        icon: Some(SETTINGS.icon.to_owned()),
    };
    if !is_form {
        let mut crumbs = vec![settings];
        // `buildApplicationCrumbs()`: the managed user's profile.
        if let Some(user_name) = managed {
            crumbs.push(Crumb {
                name: user_name.to_owned(),
                href: Some(format!("/p/{user_name}/")),
                icon: None,
            });
        }
        crumbs.push(Crumb {
            name: panel_name.to_owned(),
            href: None,
            icon: None,
        });
        return crumbs;
    }
    vec![
        settings,
        Crumb {
            name: if global {
                "Global Defaults"
            } else {
                "Personal Settings"
            }
            .to_owned(),
            href: Some(panel_uri.to_owned()),
            icon: None,
        },
        Crumb {
            name: "Edit".to_owned(),
            href: None,
            icon: None,
        },
    ]
}

/// The panel's content under its header.
fn footer<S: WebState>(
    panel: &PanelRequest<'_, S>,
    resources: &mut Resources,
    chrome: &Chrome,
    content: &Content,
) -> Result<String, PageError> {
    let viewer = panel.viewer;
    let html = if let Some(form) = &content.form {
        // `getEffectiveObjectEditCancelURI()`: the global defaults' form
        // has a cancel button, the viewer's own none.
        let cancel = panel.global.then_some("/settings/");
        edit_form(resources, viewer, form, (panel.request.uri.path(), cancel))?
    } else if let Some(mail) = &content.mail {
        mail_form(resources, viewer, mail)
    } else if let Some(emails) = &content.emails {
        email_addresses(resources, emails)
    } else if let Some(list) = &content.factors {
        factors(resources, list)?
    } else if let Some(keys) = &content.ssh_keys {
        ssh_keys(resources, chrome, keys)
    } else if let Some(tokens) = &content.tokens {
        conduit_tokens(resources, chrome, tokens)
    } else if let Some(list) = &content.sessions {
        sessions(resources, chrome, list)
    } else if let Some(list) = &content.temporary_tokens {
        temporary_tokens(resources, chrome, list)
    } else if let Some(logs) = &content.activity {
        activity(resources, chrome, viewer, logs)?
    } else {
        return Err(PageError::Fallback("this settings panel"));
    };
    Ok(html)
}

/// The page of a panel whose content Rust built.
pub(super) async fn render<S: WebState>(
    panel: PanelRequest<'_, S>,
    content: Content,
) -> Result<Response, PageError> {
    let query = panel.request.uri.query();
    if let Some(reason) = page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    let pairs: Vec<(String, String)> = query
        .map(|query| {
            form_urlencoded::parse(query.as_bytes())
                .into_owned()
                .collect()
        })
        .unwrap_or_default();
    if pairs
        .iter()
        .any(|(name, _)| !KEPT_PARAMETERS.contains(&name.as_str()))
    {
        return Err(PageError::Fallback("a query string"));
    }
    let state = panel.state;
    let viewer = panel.viewer;
    if content.sessions.is_some()
        && phab_auth::user::any_away(
            state.database(),
            std::slice::from_ref(&viewer.user.phid),
            state.now(),
        )
        .await?
            != Some(false)
    {
        return Err(PageError::Fallback("a viewer who is away"));
    }
    if crate::workflow::is_workflow(&panel.request)
        && let Some(form) = &content.form
    {
        return form_dialog(&panel, form).await;
    }
    let chrome = Chrome::load(state, viewer, panel.request.headers()).await?;
    // `CelerityStaticResourceResponse` reads `__metablock__` whatever the
    // request: a workflow request's page is in its block.
    let block = crate::hovercard::metadata_block(
        panel
            .request
            .str("__metablock__")
            .map(str::to_owned)
            .as_ref(),
    )?;
    let mut resources = Resources::new(block);
    let is_form = content.form.is_some();
    let footer = footer(&panel, &mut resources, &chrome, &content)?;
    // `getPageHeader()`.
    let header = Header::new(if panel.global {
        "Edit Global Settings".to_owned()
    } else {
        format!("Edit Settings: {}", panel.page.user_name)
    })
    .render(&mut resources);
    let body = two_column_footer(&mut resources, &header, &footer);

    let panel_name = panel.panel.name;
    let managed = panel.is_managed().then_some(panel.user.user_name.as_str());
    let crumbs = crumbs(panel_name, (&panel.uri(), panel.global), is_form, managed);
    let page = Page {
        title: panel_name.to_owned(),
        application: &SETTINGS,
        crumb_actions: Vec::new(),
        crumbs,
        crumbs_border: true,
        nav: Some(SideNav {
            items: navigation(&panel.page.nav, true),
            profile_menu: false,
        }),
        application_menu: navigation(&panel.page.nav, false),
        classes: Vec::new(),
    };
    let config = state.config();
    let html = chrome.render(
        &mut resources,
        config,
        &page,
        &body,
        panel.request.headers(),
    )?;
    let response = page::html_response(config, panel.request.headers(), state.now(), html);
    Ok(panel.request.finish(response))
}

/// The edit engine's answer to an Ajax request of a form panel
/// (`buildEditResponse()`): a full-width dialog titled with the panel's
/// name, the form's fields (no head or tail content, no cancel button:
/// settings have no cancel URI) and its "Save Changes" button.
async fn form_dialog<S: WebState>(
    panel: &PanelRequest<'_, S>,
    form: &FormView,
) -> Result<Response, PageError> {
    use crate::phui::views::{Dialog, LazyHtml};

    let (state, viewer) = (panel.state, panel.viewer);
    let mut resources = crate::workflow::dialog_resources(state, viewer, &panel.request).await?;
    let mut controls = Vec::new();
    for field in &form.fields {
        if let Some(instructions) = &field.instructions {
            controls.push(Control::Instructions(instructions.clone()));
        }
        if let Some(control) = field_control(field) {
            controls.push(control);
        }
    }
    let user_name = viewer.user.user_name.clone();
    let children = LazyHtml(std::sync::Arc::new(move |resources: &mut Resources| {
        resources.require("phui-form-view-css");
        let mut rendered = phutil_tag(
            "input",
            &Attrs::new()
                .with("type", "hidden")
                .with("name", "editEngine")
                .with("value", "true"),
            None,
        );
        for control in &controls {
            rendered.push_str(&control.render(resources, &user_name));
        }
        crate::phui::div("phui-form-view", &rendered)
    }));
    let dialog = Dialog {
        title: form.title.to_owned(),
        submit_uri: Some(panel.request.uri.path().to_owned()),
        children: Some(children),
        submit: Some("Save Changes".to_owned()),
        width_full: true,
        standalone: true,
        ..Dialog::default()
    };
    let html = dialog.render(&mut resources, &viewer.csrf_token);
    crate::workflow::dialog_html(state, &panel.request, &resources, &html)
}

/// `PhabricatorUserPreferencesSearchEngine`.
const PREFERENCES_ENGINE: crate::search_page::Engine = crate::search_page::Engine {
    class: "PhabricatorUserPreferencesSearchEngine",
    base: "/settings/",
    application_uri: "/settings/",
    parent_crumbs: &[],
    application: &SETTINGS,
    builtins: &[("all", "All Settings")],
    can_export: false,
    can_use_in_panel: true,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[],
};

/// `GET /settings/` and `/settings/query/all/` for an administrator, in
/// the Phabricator style
/// (`PhabricatorSettingsListController`): the builtin query of
/// `PhabricatorUserPreferencesSearchEngine`, the settings without a user
/// (the global defaults), then the viewer's own, with the "Create Global
/// Defaults" crumb while there are no global defaults. Installs with
/// global defaults go to PHP.
pub(super) async fn admin_list<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &axum::http::HeaderMap,
    key: Option<&str>,
    (path, query): (&str, Option<&str>),
) -> Result<Response, PageError> {
    use crate::phui::views::{Attribute, CrumbAction, ObjectItem, ObjectList};
    use crate::search_page::{self, Frame};

    let database = state.database();
    let global: i64 = phab_db::sqlx::query_scalar(&format!(
        "SELECT COUNT(*) FROM {} WHERE userPHID IS NULL",
        database.table("user", "user_preferences")
    ))
    .fetch_one(database.pool())
    .await
    .map_err(|error| PageError::from(phab_db::DbError::from(error)))?;
    if global != 0 {
        return Err(PageError::Fallback("global default settings"));
    }
    let order = || Control::Select {
        label: "Order By".to_owned(),
        name: "order".to_owned(),
        value: None,
        options: vec![
            ("newest".to_owned(), "Creation (Newest First)".to_owned()),
            ("oldest".to_owned(), "Creation (Oldest First)".to_owned()),
        ],
    };
    let search = || Control::Submit {
        value: "Search".to_owned(),
    };
    let create = || CrumbAction {
        name: "Create Global Defaults".to_owned(),
        href: "/settings/builtin/global/".to_owned(),
        icon: Some("fa-plus".to_owned()),
        workflow: false,
        disabled: false,
    };
    if key == Some("edit") {
        // `wip/search-tail-6`: the "Saved Queries" page.
        return search_page::manage_page(
            state,
            viewer,
            headers,
            &PREFERENCES_ENGINE,
            (query, vec![create()]),
        )
        .await;
    }
    if key == Some("advanced") {
        // `wip/people-tail-5`: the empty advanced search, which PHP saves.
        return crate::diffusion::search::empty_advanced(
            state,
            viewer,
            (headers, path, query),
            &PREFERENCES_ENGINE,
            crate::diffusion::search::Advanced {
                empty: crate::diffusion::search::parameters(serde_json::json!({
                    "ids": [], "phids": [], "order": null,
                })),
                controls: vec![order(), search()],
                builtin_controls: None,
                crumb_actions: vec![create()],
                navigation: Vec::new(),
            },
        )
        .await;
    }
    let (key, title) = PREFERENCES_ENGINE.check(state, viewer, key, query).await?;
    let frame = Frame::load(state, viewer, headers).await?;
    let list = ObjectList {
        items: vec![ObjectItem {
            header: "Personal Account Settings".to_owned(),
            href: Some(format!("/settings/user/{}/", viewer.user.user_name)),
            image_uri: Some(frame.chrome.profile_image().to_owned()),
            attributes: vec![Attribute::Html(
                "Edit settings for your personal account.".to_owned(),
            )],
            ..ObjectItem::default()
        }],
        ..ObjectList::default()
    };
    let query = search_page::Query {
        key,
        title,
        controls: vec![order(), search()],
        crumb_actions: vec![create()],
        result_actions: Vec::new(),
        table: false,
        new_user: false,
        application_menu: None,
        pager: None,
        results: Box::new(move |resources: &mut Resources| list.render(resources)),
    };
    search_page::render(
        state,
        viewer,
        headers,
        // The form posts back to the page's own path, as PHP's
        // `getRequestURI()` (`/settings/` or `/settings/query/all/`).
        path,
        &PREFERENCES_ENGINE,
        &frame,
        Resources::new(0),
        query,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::NavItem;

    #[test]
    fn navigation_selects_the_panel_once() {
        let groups = vec![NavGroup {
            label: "Account",
            items: vec![
                NavItem {
                    name: "Date and Time",
                    icon: "fa-calendar",
                    uri: "/settings/user/alice/page/datetime/".to_owned(),
                    selected: true,
                },
                NavItem {
                    name: "Language",
                    icon: "fa-globe",
                    uri: "/settings/user/alice/page/language/".to_owned(),
                    selected: false,
                },
            ],
        }];
        let items = navigation(&groups, true);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].kind, "type-label");
        assert_eq!(items[1].view.classes, ["phui-list-item-selected"]);
        assert_eq!(items[2].view.classes, Vec::<String>::new());
        assert!(
            navigation(&groups, false)
                .iter()
                .all(|item| item.view.classes.is_empty())
        );
    }
}
