//! The read pages of Auth's administration: `/auth/` (the providers,
//! `PhabricatorAuthListController`), `/auth/config/view/<id>/`
//! (`PhabricatorAuthProviderViewController`), `/auth/message/` (the
//! messages, `PhabricatorAuthMessageListController`) and
//! `/auth/message/<id|key>/` (`PhabricatorAuthMessageViewController`), in
//! both styles, and the form of `/auth/message/edit/[<id>/]`
//! (`PhabricatorAuthMessageEditEngine`) in the Phabricator style; its posts
//! go to PHP, which saves the message.
//!
//! The pages show no secret: a provider's page shows its type and its
//! flags (what `PHUIStatusListView` lists), never its properties (OAuth
//! client IDs and secrets). Editing, enabling and disabling providers stay
//! PHP's.
//!
//! As PHP, the lists are for every user (the "Add Provider" button is
//! disabled for those without "Can Manage Auth Providers"), the other pages
//! for those with the capability: the others get its policy exception,
//! before anything is loaded.
//!
//! Left to PHP (`421`): provider classes Rust doesn't know, providers whose
//! history has transactions not ported (properties), viewers with the
//! capability who aren't administrators (the provider query's own
//! exception), `auth.email-domains`, messages referencing files, query
//! strings.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_harbormaster::web::{Transaction, TransactionTable};
use phab_core::Phid;
use phab_db::{DbError, rows};
use serde_json::{Value, json};

use super::mail_page::{Part, property_list};
use super::{Body, Item, Link, List, PageBuilder, Property, Section};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::Scope;
use crate::herald::rule_page::{Piece, Shown, author_images, build_events, load_colored_timeline};
use crate::login::phabricator::{AUTH, AUTH_DIALOG};
use crate::page_handles::PageHandles;
use crate::phui::form::Control;
use crate::phui::layout::{StatusItem, info_view_icon, status_list};
use crate::phui::page::{self, Chrome, SideNav};
use crate::phui::views::{
    Action, Button, Crumb, Header, Icon, ListItem, ObjectBox, ObjectItem, ObjectList,
};
use crate::phui::{Resources, timeline};
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;

/// `PhabricatorAuthApplication`.
const APPLICATION: &str = "PhabricatorAuthApplication";

/// `AuthManageProvidersCapability`: its key and default policy.
const MANAGE: (&str, &str) = ("auth.manage.providers", phab_policy::POLICY_ADMIN);

/// `PhabricatorAuthMessageType`s, in the order PHP's class map lists them
/// (by class name): key, `getDisplayName()`, `getShortDescription()`,
/// `getFullDescription()` and `getDefaultMessageText()`.
struct MessageType {
    key: &'static str,
    name: &'static str,
    short: &'static str,
    full: Option<&'static str>,
    default_text: Option<&'static str>,
}

const MESSAGE_TYPES: [MessageType; 7] = [
    MessageType {
        key: "user.edit.username",
        name: "Username Change Instructions",
        short: "Guidance in the \"Change Username\" dialog for requesting a username change.",
        full: Some(
            "When users click the \"Change Username\" action on their profile pages but do not \
             have the required permissions, they will be presented with a message explaining \
             that they are not authorized to make the edit.\n\nYou can optionally provide \
             additional instructions here to help users request a username change, if there is \
             someone specific they should contact or a particular workflow they should use.",
        ),
        default_text: None,
    },
    MessageType {
        key: "mail.login",
        name: "Mail Body: Email Login",
        short: "Guidance in the message body when users request an email link to access their \
                account.",
        full: Some(
            "Guidance included in the mail message body when users request an email link to \
             access their account.\n\nFor installs with password authentication enabled, users \
             access this workflow by using the \"Forgot your password?\" link on the login \
             screen.\n\nFor installs without password authentication enabled, users access this \
             workflow by using the \"Send a login link to your email address.\" link on the \
             login screen. This workflow allows users to recover access to their account if \
             there is an issue with an external login service.",
        ),
        default_text: Some(
            "You (or someone pretending to be you) recently requested an account recovery link \
             be sent to this email address. If you did not make this request, you can ignore \
             this message.",
        ),
    },
    MessageType {
        key: "mail.set-password",
        name: "Mail Body: Set Password",
        short: "Guidance in the message body when users set a password on an account which did \
                not previously have a password.",
        full: None,
        default_text: None,
    },
    MessageType {
        key: "auth.link",
        name: "Unlinked Account Instructions",
        short: "Guidance shown after a user logs in with an email link and is prompted to link \
                an external account.",
        full: None,
        default_text: None,
    },
    MessageType {
        key: "auth.login",
        name: "Login Screen Instructions",
        short: "Guidance shown on the main login screen before users log in or register.",
        full: None,
        default_text: None,
    },
    MessageType {
        key: "auth.wait-for-approval",
        name: "Wait For Approval Instructions",
        short: "Instructions on the \"Wait For Approval\" screen, shown to users who have \
                registered an account that has not yet been approved by an administrator.",
        full: None,
        default_text: None,
    },
    MessageType {
        key: "mail.welcome",
        name: "Mail Body: Welcome",
        short: "Custom instructions included in \"Welcome\" mail when an administrator creates \
                a user account.",
        full: None,
        default_text: None,
    },
];

fn message_type(key: &str) -> Option<&'static MessageType> {
    MESSAGE_TYPES.iter().find(|kind| kind.key == key)
}

/// The navigation of the providers' controllers (`newNavigation()`), with
/// `selected` (`login`, `message`) selected.
fn navigation(selected: Option<&str>) -> Vec<ListItem> {
    // `selectFilter()` adds the class to the item's view.
    let link = |key: &str, name: &str, href: &str, icon: &str| {
        let mut item = ListItem {
            icon: Some(icon.to_owned()),
            ..ListItem::link(name, href)
        };
        if selected == Some(key) {
            item.view.classes.push("phui-list-item-selected".to_owned());
        }
        item
    };
    vec![
        ListItem::label("Authentication"),
        link("login", "Login and Registration", "/auth/", "fa-key"),
        link("mfa", "Multi-Factor", "/auth/mfa/", "fa-mobile"),
        ListItem::label("Onboarding"),
        link(
            "message",
            "Customize Messages",
            "/auth/message/",
            "fa-commenting-o",
        ),
    ]
}

/// `buildApplicationCrumbs()`: Auth, and "Messages" for the messages'
/// controllers (a link, `PhabricatorAuthMessageController`).
fn crumbs(messages: bool) -> Vec<Crumb> {
    let mut crumbs = crate::login::phabricator::crumbs();
    if messages {
        crumbs.push(text_crumb("Messages", Some("/auth/message/")));
    }
    crumbs
}

fn text_crumb(name: &str, href: Option<&str>) -> Crumb {
    Crumb {
        name: name.to_owned(),
        href: href.map(str::to_owned),
        icon: None,
    }
}

/// Whether the viewer has "Can Manage Auth Providers".
async fn can_manage<S: WebState>(state: &S, viewer: &WebUser) -> Result<bool, PageError> {
    crate::favorites::has_application_capability(state, &viewer.user.viewer(), APPLICATION, MANAGE)
        .await
}

/// `requireApplicationCapability()` of "Can Manage Auth Providers": its
/// policy exception, under the controller's crumbs.
async fn require_manage<S: WebState>(
    state: &S,
    viewer: &WebUser,
    messages: bool,
) -> Result<(), PageError> {
    if can_manage(state, viewer).await? {
        return Ok(());
    }
    let mut controller = crate::error_pages::Controller::new(&AUTH_DIALOG, "/auth/");
    if messages {
        controller = controller.with_crumb("Messages", Some("/auth/message/"));
    }
    Err(crate::error_pages::application_rejection(
        state,
        viewer,
        (APPLICATION, "Auth"),
        MANAGE,
        (
            "Can Manage Auth Providers",
            "You do not have permission to manage authentication providers.",
        ),
        controller,
    )
    .await)
}

/// The application, and no query string.
async fn check_request<S: WebState>(
    state: &S,
    viewer: &WebUser,
    uri: &Uri,
) -> Result<(), PageError> {
    viewer.require_application(state, APPLICATION).await?;
    match uri.query() {
        None | Some("") => Ok(()),
        Some(_) => Err(PageError::Fallback("a query string")),
    }
}

/// A provider configuration (`PhabricatorAuthProviderConfig`) of a class
/// Rust knows.
struct Provider {
    id: i64,
    phid: Phid,
    kind: phab_auth::provider::ProviderKind,
    is_enabled: bool,
    allow_login: bool,
    allow_registration: bool,
    allow_link: bool,
    allow_unlink: bool,
    trust_emails: bool,
    auto_login: bool,
}

impl Provider {
    /// `getProviderName()`.
    fn name(&self) -> &'static str {
        match self.kind {
            phab_auth::provider::ProviderKind::Bmo => "BMO",
            phab_auth::provider::ProviderKind::Password => "Username/Password",
        }
    }

    /// `shouldAllowEmailTrustConfiguration()`.
    fn has_email_trust(&self) -> bool {
        self.kind != phab_auth::provider::ProviderKind::Password
    }

    /// `supportsAutoLogin()`: OAuth 2 providers.
    fn supports_auto_login(&self) -> bool {
        self.kind == phab_auth::provider::ProviderKind::Bmo
    }

    /// `shouldAllowRegistration()` of the provider: registration needs
    /// login.
    fn allows_registration(&self) -> bool {
        self.allow_login && self.allow_registration
    }
}

/// `PhabricatorAuthProviderConfigQuery`: the configurations, newest first,
/// or one. Classes Rust doesn't know go to PHP.
async fn load_providers<S: WebState>(
    state: &S,
    id: Option<i64>,
) -> Result<Vec<Provider>, PageError> {
    let database = state.database();
    let condition = id.map_or(String::new(), |id| format!(" WHERE id = {id}"));
    let sql = format!(
        "SELECT id, phid, providerClass, isEnabled, shouldAllowLogin, shouldAllowRegistration, \
         shouldAllowLink, shouldAllowUnlink, shouldTrustEmails, shouldAutoLogin FROM {}{condition} \
         ORDER BY id DESC",
        database.table("auth", "auth_providerconfig")
    );
    let found = phab_db::sqlx::query(&sql)
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    let mut providers = Vec::new();
    for row in &found {
        let kind = match rows::text(row, "providerClass")?.as_str() {
            "PhabricatorBMOAuthProvider" => phab_auth::provider::ProviderKind::Bmo,
            "PhabricatorPasswordAuthProvider" => phab_auth::provider::ProviderKind::Password,
            _ => return Err(PageError::Fallback("auth providers Rust doesn't know")),
        };
        providers.push(Provider {
            id: rows::int(row, "id")?,
            phid: Phid::new(rows::text(row, "phid")?),
            kind,
            is_enabled: rows::flag(row, "isEnabled")?,
            allow_login: rows::flag(row, "shouldAllowLogin")?,
            allow_registration: rows::flag(row, "shouldAllowRegistration")?,
            allow_link: rows::flag(row, "shouldAllowLink")?,
            allow_unlink: rows::flag(row, "shouldAllowUnlink")?,
            trust_emails: rows::flag(row, "shouldTrustEmails")?,
            auto_login: rows::flag(row, "shouldAutoLogin")?,
        });
    }
    Ok(providers)
}

/// `PhabricatorAuthProvidersGuidanceEngineExtension`: the messages, as
/// HTML, and whether one is a warning. None when no enabled provider
/// allows registration and the configuration isn't locked.
fn guidance<S: WebState>(
    state: &S,
    providers: &[Provider],
) -> Result<Vec<(String, bool, i64)>, PageError> {
    let config = state.config();
    let config_link =
        |key: &str| format!("<a href=\"/config/edit/{key}/\" target=\"_blank\">{key}</a>");
    let mut results = Vec::new();
    let registers = providers
        .iter()
        .any(|provider| provider.is_enabled && provider.allows_registration());
    if registers {
        if config.truthy("auth.email-domains") {
            // `phutil_count()` and the domains' translation.
            return Err(PageError::Fallback("auth.email-domains"));
        }
        results.push((
            format!(
                "Anyone who can browse to this this server will be able to register an account. \
                 To add email domain restrictions, configure {}.",
                config_link("auth.email-domains")
            ),
            false,
            1000,
        ));
        let approval = config.truthy("auth.require-approval");
        results.push((
            if approval {
                format!(
                    "Administrative approvals are enabled (in {}), so all new users must have \
                     their accounts approved by an administrator.",
                    config_link("auth.require-approval")
                )
            } else {
                format!(
                    "Administrative approvals are disabled, so users who register will be able to \
                     use their accounts immediately. To enable approvals, configure {}.",
                    config_link("auth.require-approval")
                )
            },
            false,
            1000,
        ));
        if !approval {
            results.push((
                "You can safely ignore these warnings if the install itself has access controls \
                 (for example, it is deployed on a VPN) or if all of the configured providers \
                 have access controls (for example, they are all private LDAP or OAuth servers)."
                    .to_owned(),
                true,
                1000,
            ));
        }
    }
    if config.truthy("auth.lock-config") {
        results.push((
            "Authentication provider configuration is locked, and can not be changed without \
             being unlocked. See the configuration setting <a \
             href=\"/config/edit/auth.lock-config\">auth.lock-config</a> for details."
                .to_owned(),
            true,
            500,
        ));
    }
    // `msortv()` by priority, stable.
    results.sort_by_key(|(_, _, priority)| *priority);
    Ok(results)
}

/// `PhabricatorGuidanceEngine::newInfoView()`.
fn guidance_view(resources: &mut Resources, messages: &[(String, bool, i64)]) -> String {
    if messages.is_empty() {
        return String::new();
    }
    let severity = if messages.iter().any(|(_, warning, _)| *warning) {
        "warning"
    } else {
        "notice"
    };
    let body = if let [(message, _, _)] = messages {
        message.clone()
    } else {
        let items = messages
            .iter()
            .fold(String::new(), |mut items, (message, _, _)| {
                items.push_str("<li>");
                items.push_str(message);
                items.push_str("</li>");
                items
            });
        format!("<ul class=\"phui-info-view-list\">{items}</ul>")
    };
    info_view_icon(resources, severity, None, Some(&body))
}

/// A list page of the navigation (`newPage()->appendChild($nav)`): the
/// navigation holds the crumbs and the content.
async fn nav_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (title, selected, crumbs): (&str, &str, Vec<Crumb>),
    content: impl FnOnce(&mut Resources, &Chrome) -> String,
) -> Result<Response, PageError> {
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    let mut page = page::Page {
        title: title.to_owned(),
        application: &AUTH,
        crumb_actions: Vec::new(),
        crumbs,
        crumbs_border: true,
        nav: Some(SideNav {
            items: navigation(Some(selected)),
            profile_menu: false,
        }),
        application_menu: navigation(None),
        classes: Vec::new(),
    };
    let nav = page.nav.clone().unwrap_or_default();
    let body = page::nav_view(
        &mut resources,
        &nav,
        &page.crumb_actions,
        &page.crumbs,
        page.crumbs_border,
        |resources| content(resources, &chrome),
    );
    page.nav = None;
    page.crumbs = Vec::new();
    let config = state.config();
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}

/// `GET /auth/`: the providers.
#[expect(
    clippy::too_many_lines,
    reason = "both styles' pages, and the guidance, in PHP's order"
)]
pub(crate) async fn providers<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    style: Style,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    check_request(state, &viewer, &uri).await?;
    let providers = load_providers(state, None).await?;
    let can_manage = can_manage(state, &viewer).await?;
    let locked = state.config().truthy("auth.lock-config");
    let guidance = guidance(state, &providers)?;
    if style != Style::Phabricator {
        let mut page = PageBuilder::new("Login and Registration Providers")
            .icon("fa-key")
            .nav(modern_navigation("login"));
        for (message, _, _) in &guidance {
            page = page.section(Section::untitled(Body::Notice(message.clone())));
        }
        let items = providers
            .iter()
            .map(|provider| {
                let mut attributes = Vec::new();
                if provider.kind.adapter_domain() != "self" {
                    attributes.push(escape(provider.kind.adapter_domain()));
                }
                attributes.push(
                    if provider.allow_registration {
                        "Allows Registration"
                    } else {
                        "Does Not Allow Registration"
                    }
                    .to_owned(),
                );
                Item {
                    name: provider.name().to_owned(),
                    uri: Some(format!("/auth/config/view/{}/", provider.id)),
                    icon: Some(
                        if provider.is_enabled {
                            "fa-check-circle green"
                        } else {
                            "fa-ban red"
                        }
                        .to_owned(),
                    ),
                    tags: if provider.is_enabled {
                        Vec::new()
                    } else {
                        vec!["Disabled".to_owned()]
                    },
                    attributes_html: attributes,
                    disabled: false,
                }
            })
            .collect();
        page = page
            .section(Section::new(
                "Providers",
                Body::List(List {
                    items,
                    empty: "No Providers Configured: You have not added authentication providers \
                            yet."
                        .to_owned(),
                }),
            ))
            .side(
                Link::new("Add Provider", "/auth/config/new/")
                    .icon("fa-plus")
                    .inactive(!can_manage || locked),
            );
        return Ok(page.build(state, &viewer, &uri).into_response());
    }
    let disabled = !can_manage || locked;
    let mut crumbs = crumbs(false);
    crumbs.push(text_crumb("Login and Registration", None));
    nav_page(
        state,
        &viewer,
        &headers,
        ("Login and Registration Providers", "login", crumbs),
        move |resources, _| {
            let mut items = Vec::new();
            for provider in &providers {
                let mut attributes = Vec::new();
                if provider.kind.adapter_domain() != "self" {
                    attributes.push(escape(provider.kind.adapter_domain()));
                }
                attributes.push(
                    if provider.allow_registration {
                        "Allows Registration"
                    } else {
                        "Does Not Allow Registration"
                    }
                    .to_owned(),
                );
                let mut item = ObjectItem {
                    header: provider.name().to_owned(),
                    href: Some(format!("/auth/config/view/{}/", provider.id)),
                    attributes: attributes
                        .into_iter()
                        .map(crate::phui::views::Attribute::Html)
                        .collect(),
                    ..ObjectItem::default()
                };
                if provider.is_enabled {
                    item.status_icon = Some(("fa-check-circle green".to_owned(), String::new()));
                } else {
                    item.status_icon = Some(("fa-ban red".to_owned(), String::new()));
                    item.icons
                        .push(("fa-ban grey".to_owned(), "Disabled".to_owned()));
                }
                items.push(item);
            }
            let guidance = guidance_view(resources, &guidance);
            let mut list_box = ObjectBox::new();
            list_box.header_text = Some("Providers".to_owned());
            list_box.background = Some("phui-box-blue-property".to_owned());
            list_box.object_list = Some(ObjectList {
                items,
                flush: true,
                no_data: Some(
                    "No Providers Configured: You have not added authentication providers yet. \
                     Use \"Add Provider\" to add a provider, which will let users register new \
                     accounts and log in."
                        .to_owned(),
                ),
                ..ObjectList::default()
            });
            let list = list_box.render(resources);
            let mut button = Button {
                text: Some("Add Provider".to_owned()),
                icon: Some(Icon::new("fa-plus")),
                simple: true,
                disabled,
                ..Button::link("/auth/config/new/")
            };
            if disabled {
                button.view.sigils.push("workflow".to_owned());
            }
            let header = Header {
                icon: Some("fa-key".to_owned()),
                action_links: vec![button],
                ..Header::new("Login and Registration Providers")
            }
            .render(resources);
            crate::phui::views::two_column_footer(resources, &header, &format!("{guidance}{list}"))
        },
    )
    .await
}

/// The modern style's navigation.
fn modern_navigation(selected: &str) -> Vec<Link> {
    vec![
        Link::new("Login and Registration", "/auth/").inactive(selected == "login"),
        Link::new("Multi-Factor", "/auth/mfa/"),
        Link::new("Customize Messages", "/auth/message/").inactive(selected == "message"),
    ]
}

/// `shouldHide()` of the provider's and the messages' transactions: those
/// of a creation with an empty old value, but the creation's.
fn should_hide(transaction: &Transaction) -> bool {
    if !transaction.metadata_flag("core.create") || transaction.transaction_type == "core:create" {
        return false;
    }
    match &transaction.old_value {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(map) => map.is_empty(),
        Value::Number(number) => number.as_i64() == Some(0),
        Value::Bool(_) => false,
    }
}

/// `getTitle()`, `getIcon()` and `getColor()` of a provider's
/// transactions.
fn provider_title(
    transaction: &Transaction,
) -> Result<(&'static str, Option<&'static str>, Vec<Piece>), PageError> {
    let on = phab_core::php::is_truthy(&transaction.new_value);
    let (what, icon, color) = match transaction.transaction_type.as_str() {
        "config:enable" => {
            let sentence = if transaction.old_value.is_null() {
                " created this provider."
            } else if on {
                " enabled this provider."
            } else {
                " disabled this provider."
            };
            let (icon, color) = if on {
                ("fa-check", "green")
            } else {
                ("fa-ban", "indigo")
            };
            return Ok((
                icon,
                Some(color),
                vec![
                    Piece::Link(transaction.author_phid.clone()),
                    Piece::Html(sentence.to_owned()),
                ],
            ));
        }
        "config:login" => ("login", "fa-pencil", None),
        "config:registration" => ("registration", "fa-pencil", None),
        "config:link" => ("account linking", "fa-pencil", None),
        "config:unlink" => ("account unlinking", "fa-pencil", None),
        "config:trustEmails" => ("email trust", "fa-pencil", None),
        "config:autoLogin" => ("auto login", "fa-pencil", None),
        _ => {
            return Err(PageError::Fallback(
                "an auth provider transaction not ported",
            ));
        }
    };
    let verb = if on { "enabled" } else { "disabled" };
    Ok((
        icon,
        color,
        vec![
            Piece::Link(transaction.author_phid.clone()),
            Piece::Html(format!(" {verb} {what}.")),
        ],
    ))
}

/// `getTitle()` of a message's transactions.
fn message_title(
    transaction: &Transaction,
    object: &Phid,
) -> Result<(&'static str, Option<&'static str>, Vec<Piece>), PageError> {
    let author = Piece::Link(transaction.author_phid.clone());
    Ok(match transaction.transaction_type.as_str() {
        "core:create" => (
            "fa-pencil",
            None,
            vec![
                author,
                Piece::Discard(object.clone()),
                Piece::Html(" created this message.".to_owned()),
            ],
        ),
        "text" => (
            "fa-pencil",
            None,
            vec![
                author,
                Piece::Html(format!(
                    " updated the message text. <a href=\"/transactions/detail/{}/\" \
                     data-sigil=\"workflow\">(Show Details)</a>",
                    escape(transaction.phid.as_str())
                )),
            ],
        ),
        _ => {
            return Err(PageError::Fallback(
                "an auth message transaction not ported",
            ));
        }
    })
}

/// The timeline of an object's transactions, loaded before anything
/// renders.
struct Timeline<'a> {
    groups: Vec<Vec<Shown<'a>>>,
    handles: PageHandles,
    images: HashMap<Phid, (String, String)>,
}

impl<'a> Timeline<'a> {
    async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        transactions: &'a [Transaction],
        title: impl Fn(
            &Transaction,
        ) -> Result<(&'static str, Option<&'static str>, Vec<Piece>), PageError>,
    ) -> Result<Self, PageError> {
        let scope = Scope::new(state, viewer);
        let groups = load_colored_timeline(state, &scope, transactions, should_hide, title).await?;
        let authors: HashSet<Phid> = groups
            .iter()
            .flatten()
            .map(|item| item.transaction.author_phid.clone())
            .collect();
        let authors: Vec<Phid> = authors.into_iter().collect();
        let handles = PageHandles::load(state, viewer, &authors).await?;
        let images = author_images(state, &authors).await?;
        Ok(Self {
            groups,
            handles,
            images,
        })
    }

    /// The timeline, terminated (`setShouldTerminate(true)`).
    fn render(&self, resources: &mut Resources, chrome: &Chrome) -> Result<String, PageError> {
        let events = build_events(resources, &self.handles, &self.groups, &self.images)?;
        Ok(timeline::render(
            resources,
            chrome,
            &events,
            &json!([]),
            true,
        ))
    }
}

/// A detail page (a provider's, a message's): the controller's crumbs,
/// the main column (the details, then the timeline), the curtain with its
/// "Referenced Files" panel, and the header.
/// The parts of a detail page's property list, drawn when the page draws
/// them (their marks number then).
type Details<'a> = Box<dyn FnOnce(&mut Resources) -> Vec<Part> + Send + 'a>;

struct Detail<'a> {
    title: String,
    crumbs: Vec<Crumb>,
    header: Header,
    /// The parts of the details' property list, rendered when PHP renders
    /// them.
    details: Details<'a>,
    timeline: Option<Timeline<'a>>,
    actions: Vec<Action>,
}

async fn render_detail<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    detail: Detail<'_>,
) -> Result<Response, PageError> {
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    let action_list_id = resources.unique_id();
    let details = detail.details;
    let mut details_box = ObjectBox::new();
    details_box.header = Some(Header::new("Details"));
    details_box.background = Some("phui-box-blue-property".to_owned());
    details_box.children = Box::new(move |resources: &mut Resources| {
        let parts = details(resources);
        property_list(resources, parts, false)
    });
    let mut main = details_box.render(&mut resources);
    if let Some(timeline) = &detail.timeline {
        main.push_str(&timeline.render(&mut resources, &chrome)?);
    }
    let files = crate::object_curtain::ref_list(&mut resources, "");
    let side = crate::phui::views::curtain(
        &mut resources,
        &action_list_id,
        &detail.actions,
        &[("Referenced Files".to_owned(), files)],
    );
    let header = Header {
        action_list_id: Some(action_list_id),
        ..detail.header
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column(&mut resources, &[], &main, &side, &header);
    let page = page::Page {
        title: detail.title,
        application: &AUTH,
        crumb_actions: Vec::new(),
        crumbs: detail.crumbs,
        crumbs_border: true,
        nav: None,
        application_menu: navigation(None),
        classes: Vec::new(),
    };
    let config = state.config();
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}

/// `GET /auth/config/view/<id>/`: a provider, for those who may manage
/// them.
#[expect(
    clippy::too_many_lines,
    reason = "both styles' pages, the properties in PHP's order"
)]
pub(crate) async fn provider<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    style: Style,
    headers: HeaderMap,
    Path(id): Path<String>,
    uri: Uri,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    check_request(state, &viewer, &uri).await?;
    require_manage(state, &viewer, false).await?;
    let id = super::parse_id(&id)?;
    let provider = load_providers(state, Some(id))
        .await?
        .pop()
        .ok_or(PageError::NotFound)?;
    // The query requires "Can View" (all users) and "Can Edit"
    // (administrators).
    if !viewer.user.is_admin {
        return Err(PageError::Fallback(
            "a provider page for a manager who isn't an administrator",
        ));
    }
    crate::object_curtain::refuse_files_and_flags(state, &viewer, &provider.phid).await?;
    let mut statuses = vec![
        ("Provider Enabled", provider.is_enabled),
        ("Allow Logins", provider.allow_login),
        ("Allow Registration", provider.allow_registration),
        ("Allow Account Linking", provider.allow_link),
        ("Allow Account Unlinking", provider.allow_unlink),
    ];
    if provider.has_email_trust() {
        statuses.push(("Trust Email Addresses", provider.trust_emails));
    }
    if provider.supports_auto_login() {
        statuses.push(("Allow Auto Login", provider.auto_login));
    }
    let (enable_name, enable_icon, enable_uri) = if provider.is_enabled {
        (
            "Disable Provider",
            "fa-ban",
            format!("/auth/config/disable/{}/", provider.id),
        )
    } else {
        (
            "Enable Provider",
            "fa-check",
            format!("/auth/config/enable/{}/", provider.id),
        )
    };
    if style != Style::Phabricator {
        let flags: Vec<Property> = statuses
            .iter()
            .map(|(name, on)| Property::text(*name, if *on { "Yes" } else { "No" }))
            .collect();
        let mut properties = vec![Property::text("Provider Type", provider.name())];
        properties.extend(flags);
        let page = PageBuilder::new(provider.name())
            .title(format!("Auth Provider: {}", provider.name()))
            .icon("fa-key")
            .tag(if provider.is_enabled {
                "Enabled"
            } else {
                "Disabled"
            })
            .section(Section::new("Details", Body::Properties(properties)))
            .side(
                Link::new(
                    "Edit Auth Provider",
                    format!("/auth/config/edit/{}/", provider.id),
                )
                .icon("fa-pencil"),
            )
            .side(Link::new(enable_name, enable_uri).icon(enable_icon));
        return Ok(page.build(state, &viewer, &uri).into_response());
    }
    let transactions = phab_app_harbormaster::web::transactions(
        state.database(),
        TransactionTable::AuthProviderConfig,
        &provider.phid,
    )
    .await?;
    let timeline = Timeline::load(state, &viewer, &transactions, provider_title).await?;
    let items: Vec<StatusItem> = statuses
        .iter()
        .map(|(name, on)| StatusItem {
            icon: Some((
                if *on {
                    "fa-check-circle green"
                } else {
                    "fa-times-circle red"
                }
                .to_owned(),
                None,
            )),
            target: escape(name),
            note: None,
            highlighted: false,
        })
        .collect();
    // The administrators the page is for may edit it.
    let actions = vec![
        Action {
            icon: Some("fa-pencil".to_owned()),
            ..Action::link(
                "Edit Auth Provider",
                format!("/auth/config/edit/{}/", provider.id),
            )
        },
        Action {
            icon: Some(enable_icon.to_owned()),
            workflow: true,
            ..Action::link(enable_name, enable_uri)
        },
    ];
    let (status_icon, status_color, status_name) = if provider.is_enabled {
        ("fa-check", "bluegrey", "Enabled")
    } else {
        ("fa-ban", "red", "Disabled")
    };
    let name = provider.name();
    let detail = Detail {
        title: format!("Auth Provider: {name}"),
        crumbs: {
            let mut crumbs = crumbs(false);
            crumbs.push(text_crumb(&format!("Auth Provider {}", provider.id), None));
            crumbs
        },
        header: Header {
            status: Some(crate::phui::views::Tag {
                name: status_name.to_owned(),
                icon: Some(status_icon.to_owned()),
                color: Some(status_color.to_owned()),
                ..crate::phui::views::Tag::default()
            }),
            ..Header::new(name)
        },
        details: Box::new(move |resources: &mut Resources| {
            vec![Part::Properties(vec![
                (Some("Provider Type".to_owned()), escape(name)),
                (Some("Status".to_owned()), status_list(resources, &items)),
            ])]
        }),
        timeline: Some(timeline),
        actions,
    };
    render_detail(state, &viewer, &headers, detail).await
}

/// A stored message (`PhabricatorAuthMessage`).
struct Message {
    id: i64,
    phid: Phid,
    key: String,
    text: String,
}

/// `PhabricatorAuthMessageQuery`: every message, or those of an ID or a
/// key. Messages of a type PHP doesn't have go to PHP.
async fn load_messages<S: WebState>(
    state: &S,
    id: Option<i64>,
    key: Option<&str>,
) -> Result<Vec<Message>, PageError> {
    let database = state.database();
    let condition = match (id, key) {
        (Some(id), _) => format!(" WHERE id = {id}"),
        (None, Some(_)) => " WHERE messageKey = ?".to_owned(),
        (None, None) => String::new(),
    };
    let sql = format!(
        "SELECT id, phid, messageKey, messageText FROM {}{condition} ORDER BY id DESC",
        database.table("auth", "auth_message")
    );
    let mut query = phab_db::sqlx::query(&sql);
    if let (None, Some(key)) = (id, key) {
        query = query.bind(key);
    }
    let found = query
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    let mut messages = Vec::new();
    for row in &found {
        let key = rows::text(row, "messageKey")?;
        if message_type(&key).is_none() {
            return Err(PageError::Fallback("auth messages of an unknown type"));
        }
        messages.push(Message {
            id: rows::int(row, "id")?,
            phid: Phid::new(rows::text(row, "phid")?),
            key,
            text: rows::text(row, "messageText")?,
        });
    }
    Ok(messages)
}

/// `GET /auth/message/`: the message types, customized or not.
pub(crate) async fn messages<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    style: Style,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    check_request(state, &viewer, &uri).await?;
    let stored = load_messages(state, None, None).await?;
    let rows: Vec<(&MessageType, Option<i64>)> = MESSAGE_TYPES
        .iter()
        .map(|kind| {
            let id = stored
                .iter()
                .find(|message| message.key == kind.key)
                .map(|message| message.id);
            (kind, id)
        })
        .collect();
    let href = |kind: &MessageType, id: Option<i64>| match id {
        Some(id) => format!("/auth/message/{id}/"),
        None => format!("/auth/message/{}/", kind.key),
    };
    if style != Style::Phabricator {
        let items = rows
            .iter()
            .map(|(kind, id)| Item {
                name: kind.name.to_owned(),
                uri: Some(href(kind, *id)),
                icon: Some(
                    if id.is_some() {
                        "fa-circle"
                    } else {
                        "fa-circle-o grey"
                    }
                    .to_owned(),
                ),
                tags: vec![
                    if id.is_some() {
                        "Customized"
                    } else {
                        "Default"
                    }
                    .to_owned(),
                ],
                attributes_html: vec![escape(kind.short)],
                disabled: false,
            })
            .collect();
        let page = PageBuilder::new("Auth Messages")
            .icon("fa-commenting-o")
            .nav(modern_navigation("message"))
            .section(Section::new(
                "Auth Messages",
                Body::List(List {
                    items,
                    empty: "No data.".to_owned(),
                }),
            ));
        return Ok(page.build(state, &viewer, &uri).into_response());
    }
    let mut crumbs = crumbs(false);
    crumbs.push(text_crumb("Messages", None));
    nav_page(
        state,
        &viewer,
        &headers,
        ("Auth Messages", "message", crumbs),
        move |resources, _| {
            let items = rows
                .iter()
                .map(|(kind, id)| ObjectItem {
                    header: kind.name.to_owned(),
                    href: Some(href(kind, *id)),
                    attributes: vec![crate::phui::views::Attribute::Html(escape(kind.short))],
                    icons: vec![if id.is_some() {
                        ("fa-circle".to_owned(), "Customized".to_owned())
                    } else {
                        ("fa-circle-o grey".to_owned(), "Default".to_owned())
                    }],
                    ..ObjectItem::default()
                })
                .collect();
            let mut list_box = ObjectBox::new();
            list_box.header_text = Some("Auth Messages".to_owned());
            list_box.background = Some("phui-box-blue-property".to_owned());
            list_box.object_list = Some(ObjectList {
                items,
                flush: true,
                ..ObjectList::default()
            });
            let list = list_box.render(resources);
            let header = Header {
                icon: Some("fa-commenting-o".to_owned()),
                ..Header::new("Auth Messages")
            }
            .render(resources);
            crate::phui::views::two_column_footer(resources, &header, &list)
        },
    )
    .await
}

/// The message of `/auth/message/<id>/`: a stored message by ID, or the
/// type of a key (a stored message of that type redirects to its page).
enum MessagePage {
    Stored(Message, &'static MessageType),
    Placeholder(&'static MessageType),
    Redirect(i64),
}

async fn find_message<S: WebState>(state: &S, id: &str) -> Result<MessagePage, PageError> {
    if !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()) {
        let id = id
            .parse()
            .map_err(|_| PageError::Fallback("an unusual message ID"))?;
        let message = load_messages(state, Some(id), None)
            .await?
            .pop()
            .ok_or(PageError::NotFound)?;
        let kind = message_type(&message.key).ok_or(PageError::NotFound)?;
        return Ok(MessagePage::Stored(message, kind));
    }
    let kind = message_type(id).ok_or(PageError::NotFound)?;
    match load_messages(state, None, Some(id)).await?.pop() {
        Some(message) => Ok(MessagePage::Redirect(message.id)),
        None => Ok(MessagePage::Placeholder(kind)),
    }
}

/// A remarkup text of a message's page, rendered for the viewer before
/// the page; its marks numbered when it renders.
fn remarkup_part(mut output: String) -> Part {
    Part::LazyText(Box::new(move |resources: &mut Resources| {
        crate::remarkup::number_marks(resources, &mut output);
        resources.require("phabricator-remarkup-css");
        crate::phui::div("phabricator-remarkup", &output)
    }))
}

/// `GET /auth/message/<id|key>/`: a message, for those who may manage
/// providers.
#[expect(
    clippy::too_many_lines,
    reason = "both styles' pages of stored messages and placeholders"
)]
pub(crate) async fn message<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    style: Style,
    headers: HeaderMap,
    Path(id): Path<String>,
    uri: Uri,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    check_request(state, &viewer, &uri).await?;
    require_manage(state, &viewer, true).await?;
    let (stored, kind) = match find_message(state, &id).await? {
        MessagePage::Redirect(id) => {
            let mut response =
                crate::diffusion::redirect(state.config(), &format!("/auth/message/{id}/"));
            // PHP's answer in either style, which the parity scripts
            // compare.
            if style == Style::Phabricator {
                response.headers_mut().insert(
                    axum::http::HeaderName::from_static("x-phab-style"),
                    axum::http::HeaderValue::from_static("phabricator"),
                );
            }
            return Ok(response);
        }
        MessagePage::Stored(message, kind) => (Some(message), kind),
        MessagePage::Placeholder(kind) => (None, kind),
    };
    if let Some(message) = &stored {
        crate::object_curtain::refuse_files_and_flags(state, &viewer, &message.phid).await?;
    }
    let text = stored
        .as_ref()
        .map(|message| message.text.clone())
        .unwrap_or_default();
    // Every user may edit a message (its edit policy is empty, which the
    // policy filter reads as "users").
    let (edit_name, edit_uri) = match &stored {
        Some(message) => (
            "Edit Message",
            format!("/auth/message/edit/{}/", message.id),
        ),
        None => (
            "Customize Message",
            format!("/auth/message/edit/?messageKey={}", kind.key),
        ),
    };
    if style != Style::Phabricator {
        let mut page = PageBuilder::new(kind.name).icon("fa-commenting-o");
        let description = match kind.full {
            Some(full) => super::remarkup_html(state, &viewer, full).await?,
            None => escape(kind.short),
        };
        page = page.section(Section::new("Description", Body::Html(description)));
        if !text.is_empty() {
            page = page.section(Section::new(
                "Message Preview",
                Body::Html(super::remarkup_html(state, &viewer, &text).await?),
            ));
        }
        if let Some(default_text) = kind.default_text {
            page = page.section(Section::new(
                "Default Message",
                Body::Html(super::remarkup_html(state, &viewer, default_text).await?),
            ));
        }
        page = page.side(Link::new(edit_name, edit_uri).icon("fa-pencil"));
        return Ok(page.build(state, &viewer, &uri).into_response());
    }
    let mut texts: Vec<&str> = Vec::new();
    if let Some(full) = kind.full {
        texts.push(full);
    }
    if !text.is_empty() {
        texts.push(&text);
    }
    if let Some(default_text) = kind.default_text {
        texts.push(default_text);
    }
    let mut rendered =
        crate::remarkup::render_phui_views(state, &viewer.user.viewer(), &texts).await?;
    rendered.reverse();
    let transactions = match &stored {
        Some(message) => {
            phab_app_harbormaster::web::transactions(
                state.database(),
                TransactionTable::AuthMessage,
                &message.phid,
            )
            .await?
        }
        None => Vec::new(),
    };
    let timeline = match &stored {
        Some(message) => Some(
            Timeline::load(state, &viewer, &transactions, |transaction| {
                message_title(transaction, &message.phid)
            })
            .await?,
        ),
        None => None,
    };
    let has_text = !text.is_empty();
    let details = Box::new(move |_: &mut Resources| {
        let mut parts = Vec::new();
        if kind.full.is_some() {
            parts.push(remarkup_part(rendered.pop().unwrap_or_default()));
        } else {
            parts.push(Part::Properties(vec![(
                Some("Description".to_owned()),
                escape(kind.short),
            )]));
        }
        if has_text {
            parts.push(Part::Section("Message Preview", "fa-align-left"));
            parts.push(remarkup_part(rendered.pop().unwrap_or_default()));
        }
        if kind.default_text.is_some() {
            parts.push(Part::Section("Default Message", "fa-align-left"));
            parts.push(remarkup_part(rendered.pop().unwrap_or_default()));
        }
        parts
    });
    let mut crumbs = crumbs(true);
    crumbs.push(text_crumb(kind.name, None));
    let detail = Detail {
        title: kind.name.to_owned(),
        crumbs,
        header: Header::new(kind.name),
        details,
        timeline,
        actions: vec![Action {
            icon: Some("fa-pencil".to_owned()),
            ..Action::link(edit_name, edit_uri)
        }],
    };
    render_detail(state, &viewer, &headers, detail).await
}

/// The form of an auth message in the modern style.
#[derive(askama::Template)]
#[template(path = "auth_message_edit.html")]
pub(crate) struct MessageEditPage {
    shell: crate::shell::Shell,
    title: String,
    action: String,
    hidden: Vec<(&'static str, String)>,
    description: &'static str,
    text: String,
    submit: &'static str,
    cancel: String,
}

/// `GET /auth/message/edit/[<id>/]`: the form of a new message
/// (`?messageKey=`) or of a stored one, PHP's in the Phabricator style
/// and the Rust templates' in the modern style. Its posts go to PHP.
pub(crate) async fn new_message<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    style: Style,
    method: Method,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, PageError> {
    edit_message(state.as_ref(), viewer, style, method, headers, None, uri).await
}

/// `GET /auth/message/edit/<id>/`: see [`new_message()`].
pub(crate) async fn edit_stored_message<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    style: Style,
    method: Method,
    headers: HeaderMap,
    Path(id): Path<String>,
    uri: Uri,
) -> Result<Response, PageError> {
    edit_message(
        state.as_ref(),
        viewer,
        style,
        method,
        headers,
        Some(id),
        uri,
    )
    .await
}

async fn edit_message<S: WebState>(
    state: &S,
    viewer: WebUser,
    style: Style,
    method: Method,
    headers: HeaderMap,
    id: Option<String>,
    uri: Uri,
) -> Result<Response, PageError> {
    if method != Method::GET {
        return Err(PageError::Fallback("a form post"));
    }
    viewer.require_application(state, APPLICATION).await?;
    require_manage(state, &viewer, true).await?;
    let query: Vec<(String, String)> =
        form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes())
            .into_owned()
            .collect();
    let (message, kind) = if let Some(id) = &id {
        if !query.is_empty() {
            return Err(PageError::Fallback("a query string"));
        }
        let id = super::parse_id(id)?;
        let message = load_messages(state, Some(id), None)
            .await?
            .pop()
            .ok_or(PageError::NotFound)?;
        let kind = message_type(&message.key).ok_or(PageError::NotFound)?;
        (Some(message), kind)
    } else {
        let key = match query.as_slice() {
            [] => "",
            [(name, value)] if name == "messageKey" => value.as_str(),
            _ => return Err(PageError::Fallback("a query string")),
        };
        (None, message_type(key).ok_or(PageError::NotFound)?)
    };
    let mut crumbs = crumbs(true);
    let (title, submit, cancel, hidden) = if let Some(message) = &message {
        crumbs.push(text_crumb(
            &format!("Auth Message {}", message.id),
            Some(&format!("/auth/message/{}/", message.id)),
        ));
        crumbs.push(text_crumb("Edit", None));
        (
            "Edit Auth Message".to_owned(),
            "Save Changes",
            format!("/auth/message/{}/", message.id),
            Vec::new(),
        )
    } else {
        crumbs.push(text_crumb("Create Auth Message", None));
        (
            "Create Auth Message".to_owned(),
            "Create Auth Message",
            "/auth/message/".to_owned(),
            vec![("messageKey", kind.key.to_owned())],
        )
    };
    if let Some(message) = &message {
        crate::object_curtain::refuse_files_and_flags(state, &viewer, &message.phid).await?;
    }
    let text = message.map(|message| message.text).unwrap_or_default();
    if style != Style::Phabricator {
        // The modern form posts PHP's fields, which PHP saves.
        let current = uri.path_and_query().map_or("/", |path| path.as_str());
        return Ok(crate::response::Page(MessageEditPage {
            shell: crate::shell::Shell::for_user(state.config(), &viewer, &title, current),
            title,
            action: uri.path().to_owned(),
            hidden,
            description: kind.short,
            text,
            submit,
            cancel,
        })
        .into_response());
    }
    let chunk_threshold = phab_app_files::storage::Engines::from_config(state.config())
        .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?
        .chunk_threshold();
    let edit = crate::phui::edit_page::EditPage {
        title,
        application: &AUTH,
        required: &[],
        crumbs,
        application_menu: navigation(None),
        configure: None,
        action: uri.path().to_owned(),
        hidden,
        controls: vec![
            Control::Remarkup {
                label: "Message Text".to_owned(),
                name: "messageText".to_owned(),
                value: text,
                required: false,
                chunk_threshold,
            },
            Control::SubmitCancel {
                value: submit.to_owned(),
                cancel_uri: cancel,
            },
        ],
        errors: Vec::new(),
    };
    crate::phui::edit_page::render(state, &viewer, &headers, edit).await
}
