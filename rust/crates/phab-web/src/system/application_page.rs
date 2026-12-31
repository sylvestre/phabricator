//! `/applications/view/<class>/` in the Phabricator style:
//! `PhabricatorApplicationDetailViewController` as PHP renders it, from
//! the application catalog: the details (description, flavor text,
//! prototype notice, overview), the policies of its capabilities, the
//! empty timeline, the curtain (edit, install or uninstall, "Referenced
//! Files") and the header with its status and view policy, with the
//! application search engine's queries as the application menu.
//!
//! The timeline lists the application's policy edits
//! (`PhabricatorApplicationPolicyChangeTransaction`), with PHP's policy
//! names: global policies, users and projects the viewer sees (links) and
//! custom policies (their dialog's link).
//!
//! Left to PHP (`421`), on top of what the modern page leaves it
//! (configuration panels): policies of users and projects, custom
//! policies which don't exist, viewers with saved application queries,
//! query strings, timelines naming users or projects the viewer can't see
//! (or disabled users), longer than a page, or with other transactions,
//! and what the chrome can't draw.

use std::collections::HashMap;

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_harbormaster::web::{Transaction, TransactionTable};
use phab_core::{Phid, PhidType};
use phab_db::DbError;
use phab_policy::ApplicationPolicies;

use super::applications::{application_policy, capabilities};
use super::catalog::Application;
use super::phabricator_lists::{APPLICATION_ENGINE, APPLICATIONS};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::herald::rule_page::{Piece, PieceTimeline, should_hide};
use crate::object_curtain::ref_list;
use crate::phui::page::{self, Chrome};
use crate::phui::views::{Action, Crumb, Header, Icon, ObjectBox, Tag, property_list};
use crate::phui::{Resources, TagView, div};
use crate::state::WebState;
use crate::viewer::WebUser;

/// A policy as `PhabricatorPolicyQuery` loads it for an application: its
/// name, short name and icon (`getName()`, `getShortName()`,
/// `getIcon()`), or `None` for policies Rust leaves to PHP.
async fn policy<S: WebState>(
    state: &S,
    identifier: &str,
) -> Result<Option<(&'static str, &'static str, &'static str)>, PageError> {
    Ok(match identifier {
        "public" => Some(("Public (No Login Required)", "Public", "fa-globe")),
        "users" => Some(("All Users", "All Users", "fa-users")),
        "admin" => Some(("Administrators", "Administrators", "fa-eye")),
        "no-one" => Some(("No One", "No One", "fa-ban")),
        _ if identifier.starts_with("PHID-PLCY-") => {
            let database = state.database();
            let sql = format!(
                "SELECT 1 FROM {} WHERE phid = ?",
                database.table("policy", "policy")
            );
            phab_db::sqlx::query(&sql)
                .bind(identifier)
                .fetch_optional(database.pool())
                .await
                .map_err(DbError::from)?
                .map(|_| ("Custom Policy", "Custom Policy", "fa-certificate"))
        }
        _ => None,
    })
}

/// `buildPropertySectionView()`: the properties, and the overview's
/// section, as the list renders them.
fn details(resources: &mut Resources, application: &Application, overview: Option<&str>) -> String {
    let mut properties = vec![(
        "Description",
        escape(application.short_description.as_deref().unwrap_or_default()),
    )];
    if let Some(flavor) = application
        .flavor_text
        .as_deref()
        .filter(|flavor| !flavor.is_empty())
    {
        properties.push(("", format!("<em>{}</em>", escape(flavor))));
    }
    if application.prototype {
        properties.push((
            "Prototype",
            "This application is a prototype. <a href=\"https://secure.phabricator.com/diviner/\
             find/?name=User%20Guide%3A%20Prototype%20Applications&amp;type=article&amp;jump=1\" \
             target=\"_blank\">Learn More</a>"
                .to_owned(),
        ));
    }
    let list = property_list(resources, &properties);
    let Some(overview) = overview else {
        return list;
    };
    // `addSectionHeader()` and `addTextContent()`: inside the list's
    // section, after its properties.
    let icon = Icon::new("fa-align-left bluegrey").render(resources);
    let section = format!(
        "{}{}",
        div(
            "phui-property-list-section-header",
            &format!(
                "<span class=\"phui-property-list-section-header-icon\">{icon}Overview</span>"
            ),
        ),
        div("phui-property-list-text-content", overview)
    );
    match list.strip_suffix("</div>") {
        Some(open) => format!("{open}{section}</div>"),
        None => list,
    }
}

/// The names of the users and projects the policy edits of `transactions`
/// name (`PhabricatorPolicy::newFromPolicyAndHandle()` and
/// `newTransactionLink()`): links to them, the projects with their hint;
/// objects the viewer can't see and disabled users go to PHP.
async fn policy_links<S: WebState>(
    state: &S,
    viewer: &WebUser,
    transactions: &[Transaction],
) -> Result<HashMap<String, String>, PageError> {
    let mut phids: Vec<Phid> = transactions
        .iter()
        .flat_map(|transaction| [&transaction.old_value, &transaction.new_value])
        .filter_map(serde_json::Value::as_str)
        .filter(|policy| policy.starts_with("PHID-USER-") || policy.starts_with("PHID-PROJ-"))
        .map(Phid::new)
        .collect();
    phids.sort();
    phids.dedup();
    if phids.is_empty() {
        return Ok(HashMap::new());
    }
    let scope = crate::harbormaster::Scope::new(state, viewer);
    let handles = crate::harbormaster::load_handles(state, &scope, &phids).await?;
    // `getFullName()` of users' handles: the username with the real name.
    let full_names: HashMap<Phid, String> =
        phab_auth::user::load_users_by_phid(state.database(), &phids)
            .await?
            .into_iter()
            .map(|user| {
                let full_name = if user.real_name.is_empty() {
                    user.user_name
                } else {
                    format!("{} ({})", user.user_name, user.real_name)
                };
                (user.phid, full_name)
            })
            .collect();
    let mut links = HashMap::new();
    for phid in phids {
        let handle = handles
            .get(&phid)
            .filter(|handle| !handle.closed)
            .ok_or(PageError::Fallback("policies Rust can't render"))?;
        let uri = handle
            .uri
            .as_deref()
            .ok_or(PageError::Fallback("policies Rust can't render"))?;
        let link = |name: &str| format!("<a href=\"{}\">{}</a>", escape(uri), escape(name));
        let html = if phid.phid_type() == PhidType::PROJECT {
            format!("{} (Project)", link(&handle.name))
        } else {
            link(
                full_names
                    .get(&phid)
                    .ok_or(PageError::Fallback("policies Rust can't render"))?,
            )
        };
        links.insert(phid.as_str().to_owned(), html);
    }
    Ok(links)
}

/// `getTitle()` of `PhabricatorApplicationPolicyChangeTransaction`, the
/// only type applications have: "%s changed the %s policy from %s to %s."
fn policy_edit_title(
    transaction: &Transaction,
    application: &Application,
    links: &HashMap<String, String>,
) -> Result<(&'static str, Option<&'static str>, Vec<Piece>), PageError> {
    if transaction.transaction_type != "application.policy" {
        return Err(PageError::Fallback("an application transaction not ported"));
    }
    let capability = transaction
        .metadata
        .get("capability.name")
        .and_then(serde_json::Value::as_str)
        .ok_or(PageError::Fallback("an unusual application transaction"))?;
    // `getCapabilityLabel()`.
    let label = match capability {
        "view" => "Can Use Application",
        "edit" => "Can Configure Application",
        _ => application
            .capabilities
            .iter()
            .find(|custom| custom.key == capability)
            .and_then(|custom| custom.label.as_deref())
            .ok_or(PageError::Fallback("capabilities Rust can't name"))?,
    };
    let policy = |value: &serde_json::Value, mode: &str| -> Result<Piece, PageError> {
        let policy = value
            .as_str()
            .ok_or(PageError::Fallback("an unusual application transaction"))?;
        let name = match policy {
            "public" => escape("Public (No Login Required)"),
            "users" => escape("All Users"),
            "admin" => escape("Administrators"),
            "no-one" => escape("No One"),
            _ if policy.starts_with("PHID-PLCY-") => format!(
                "<a href=\"/transactions/{mode}/{}/\" data-sigil=\"workflow\">Custom Policy</a>",
                escape(transaction.phid.as_str())
            ),
            _ => links
                .get(policy)
                .cloned()
                .ok_or(PageError::Fallback("policies Rust can't render"))?,
        };
        Ok(Piece::Html(format!(
            "<span class=\"phui-timeline-value\">{name}</span>"
        )))
    };
    Ok((
        "fa-pencil",
        None,
        vec![
            Piece::Link(transaction.author_phid.clone()),
            Piece::Html(" changed the ".to_owned()),
            Piece::Html(format!(
                "<span class=\"phui-timeline-value\">{}</span>",
                escape(label)
            )),
            Piece::Html(" policy from ".to_owned()),
            policy(&transaction.old_value, "old")?,
            Piece::Html(" to ".to_owned()),
            policy(&transaction.new_value, "new")?,
            Piece::Html(".".to_owned()),
        ],
    ))
}

/// `PhabricatorFilesApplicationStorageEnginePanel`: the storage engines
/// but the test engine, the ones new files go to highlighted, in a box of
/// the details' background.
fn files_storage_panel(config: &phab_core::Config) -> Result<ObjectBox<'static>, PageError> {
    let engines = phab_app_files::storage::Engines::from_config(config)
        .map_err(|_| PageError::Fallback("a MySQL engine size limit which is not an integer"))?;
    let mut rows = Vec::new();
    let mut row_classes = Vec::new();
    for engine in engines.all() {
        let limit = match engine.limit {
            Some(limit) => phab_app_files::format_bytes(
                u64::try_from(limit)
                    .map_err(|_| PageError::Fallback("a negative MySQL engine size limit"))?,
            ),
            None => "Unlimited".to_owned(),
        };
        row_classes.push(engine.writable.then(|| "highlighted".to_owned()));
        rows.push(vec![
            Some(escape(engine.key)),
            Some(escape(engine.class)),
            Some(if engine.writable { "Yes" } else { "No" }.to_owned()),
            Some(escape(&limit)),
        ]);
    }
    let table = crate::phui::layout::Table {
        headers: ["Key", "Class", "Writable", "Limit"]
            .iter()
            .map(|header| (*header).to_owned())
            .collect(),
        column_classes: vec!["", "wide", "", "n"],
        visible: Vec::new(),
        device_visible: Vec::new(),
        rows,
        row_classes,
        class_name: None,
        zebra: true,
        no_data: Some("No storage engines available.".to_owned()),
        widths: Vec::new(),
    };
    let mut panel = ObjectBox::new();
    panel.header_text = Some("Storage Engines".to_owned());
    panel.background = Some("phui-box-blue-property".to_owned());
    // `setTable()`.
    panel.collapsed = true;
    panel.children = Box::new(move |resources: &mut Resources| table.render(resources));
    Ok(panel)
}

/// `PhabricatorSearchApplicationStorageEnginePanel`'s instructions, a
/// `PHUIRemarkupView` above the table.
const SEARCH_PANEL_INSTRUCTIONS: &str = "To configure the search engines, edit [[ \
     /config/edit/cluster.search/ | `cluster.search` ]] configuration. See **[[ \
     https://secure.phabricator.com/diviner/find/?name=Cluster%3A%20Search&type=article&jump=1 \
     | Cluster: Search ]]** for documentation.";

/// The services of `cluster.search` `PhabricatorSearchApplicationStorageEnginePanel`
/// lists (name, readable, writable): only the default's MySQL service,
/// readable and writable; others (Elasticsearch hosts, roles) go to PHP.
fn search_services(
    config: &phab_core::Config,
) -> Result<Vec<(&'static str, bool, bool)>, PageError> {
    let default = serde_json::json!([{"type": "mysql", "roles": {"read": true, "write": true}}]);
    match config.value("cluster.search") {
        None => Ok(vec![("MySQL", true, true)]),
        Some(services) if *services == default => Ok(vec![("MySQL", true, true)]),
        Some(_) => Err(PageError::Fallback("search services Rust doesn't list")),
    }
}

/// `PhabricatorSearchApplicationStorageEnginePanel`: the search services
/// (their readable and writable columns under PHP's swapped headers), with
/// the instructions as the table's notice, in a box of the details'
/// background.
fn search_services_panel(
    services: &[(&'static str, bool, bool)],
    instructions: String,
) -> ObjectBox<'static> {
    let yes_no = |flag: bool| if flag { "Yes" } else { "No" }.to_owned();
    let table = crate::phui::layout::Table {
        headers: ["Engine Name", "Writable", "Readable"]
            .iter()
            .map(|header| (*header).to_owned())
            .collect(),
        column_classes: vec!["wide", "", ""],
        rows: services
            .iter()
            .map(|(name, readable, writable)| {
                vec![
                    Some(escape(name)),
                    Some(yes_no(*readable)),
                    Some(yes_no(*writable)),
                ]
            })
            .collect(),
        zebra: true,
        no_data: Some("No search engines available.".to_owned()),
        ..crate::phui::layout::Table::default()
    };
    let mut panel = ObjectBox::new();
    panel.header_text = Some("Search Engines".to_owned());
    panel.background = Some("phui-box-blue-property".to_owned());
    panel.children = Box::new(move |resources: &mut Resources| {
        // `setNotice()`: the notice before the table, in its wrapper.
        let table = table.render(resources);
        let notice = format!(
            "<div class=\"aphront-table-wrap\"><div class=\"aphront-table-notice\">{instructions}</div>"
        );
        table.replacen("<div class=\"aphront-table-wrap\">", &notice, 1)
    });
    panel
}

/// The page of `application` in the Phabricator style; the caller checked
/// that the viewer may see it, and that its configuration panels are
/// Rust's (Files').
#[expect(
    clippy::too_many_lines,
    reason = "PHP builds the page in one method, whose order the metadata follows"
)]
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    query: Option<&str>,
    application: &'static Application,
    can_edit: bool,
) -> Result<Response, PageError> {
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("a query string"));
    }
    if phab_app_harbormaster::web::has_named_queries(
        state.database(),
        &viewer.user.phid,
        APPLICATION_ENGINE.class,
    )
    .await?
        || APPLICATION_ENGINE.has_pinned_queries(state, viewer).await?
    {
        return Err(PageError::Fallback("saved application queries"));
    }
    let config = state.config();
    let policies = ApplicationPolicies::from_config(config);
    let installed = policies.is_installed(&application.class);
    let phid = application.phid();
    let mut capability_policies = Vec::new();
    for (capability, label) in capabilities(application) {
        let identifier =
            application_policy(application, &policies, &capability, config.allow_public());
        let described = policy(state, &identifier)
            .await?
            .ok_or(PageError::Fallback(
                "an application policy of a user or project",
            ))?;
        capability_policies.push((capability, label, described));
    }
    // `PhabricatorApplicationConfigurationPanel`s: Files' storage engines
    // and Search's services.
    let search_panel = if application.class == "PhabricatorSearchApplication" {
        Some(search_services(config)?)
    } else {
        None
    };
    let has_storage_panel = application.class == "PhabricatorFilesApplication";
    if has_storage_panel {
        files_storage_panel(config)?;
    }
    // `buildTransactionTimeline()`: the policy edits the viewer sees.
    let object = Phid::new(&phid);
    let transactions = phab_app_harbormaster::web::transactions(
        state.database(),
        TransactionTable::Application,
        &object,
    )
    .await?;
    let links = policy_links(state, viewer, &transactions).await?;
    let scope = crate::harbormaster::Scope::new(state, viewer);
    let history = PieceTimeline::load_page(
        state,
        (&scope, viewer),
        (&transactions, None),
        should_hide,
        |transaction| policy_edit_title(transaction, application, &links),
    )
    .await?;
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    // `newCurtainView()` gives the action list its ID.
    let action_list_id = resources.unique_id();
    let overview = match application
        .overview
        .as_deref()
        .filter(|overview| !overview.is_empty())
    {
        Some(text) => Some(
            crate::remarkup::render_phui_view(state, &viewer.user.viewer(), &mut resources, text)
                .await?,
        ),
        None => None,
    };
    // The search panel's instructions, rendered when the panel renders.
    let search_instructions = match search_panel {
        Some(_) => crate::remarkup::render_phui_views(
            state,
            &viewer.user.viewer(),
            &[SEARCH_PANEL_INSTRUCTIONS],
        )
        .await?
        .pop(),
        None => None,
    };

    // `PHUITwoColumnView`: the property section, the main column, the
    // curtain, then the header.
    let mut details_box = ObjectBox::new();
    details_box.header = Some(Header::new("Details"));
    details_box.background = Some("phui-box-blue-property".to_owned());
    details_box.children = Box::new(move |resources: &mut Resources| {
        details(resources, application, overview.as_deref())
    });
    let mut main = details_box.render(&mut resources);
    let policy_properties: Vec<(String, String)> = capability_policies
        .iter()
        .map(|(capability, label, (name, _, _))| {
            (
                label.clone(),
                format!(
                    "<a href=\"/policy/explain/{}/{}/\" data-sigil=\"workflow\">{}</a>",
                    escape(&phid),
                    escape(capability),
                    escape(name)
                ),
            )
        })
        .collect();
    let mut policies_box = ObjectBox::new();
    policies_box.header = Some(Header::new("Policies"));
    policies_box.background = Some("phui-box-blue-property".to_owned());
    policies_box.children = Box::new(move |resources: &mut Resources| {
        let properties: Vec<(&str, String)> = policy_properties
            .iter()
            .map(|(label, value)| (label.as_str(), value.clone()))
            .collect();
        property_list(resources, &properties)
    });
    main.push_str(&policies_box.render(&mut resources));
    if has_storage_panel {
        main.push_str(&files_storage_panel(config)?.render(&mut resources));
    }
    if let (Some(services), Some(mut instructions)) = (&search_panel, search_instructions) {
        // `render_phui_view()`, its markup fetched above.
        crate::remarkup::number_marks(&mut resources, &mut instructions);
        resources.require("phabricator-remarkup-css");
        let instructions = crate::phui::div("phabricator-remarkup", &instructions);
        main.push_str(&search_services_panel(services, instructions).render(&mut resources));
    }
    main.push_str(&history.render_terminated(&mut resources, &chrome, &object, true)?);

    let class = escape(&application.class);
    let mut actions = vec![Action {
        icon: Some("fa-pencil".to_owned()),
        disabled: !can_edit,
        workflow: !can_edit,
        ..Action::link("Edit Policies", format!("/applications/edit/{class}/"))
    }];
    let uninstall_uri = format!("/applications/{class}/uninstall/");
    if application.can_uninstall {
        if installed {
            actions.push(Action {
                icon: Some("fa-times".to_owned()),
                disabled: !can_edit,
                workflow: true,
                ..Action::link("Uninstall", uninstall_uri)
            });
        } else {
            let prototypes = config.truthy("phabricator.show-prototypes");
            actions.push(Action {
                icon: Some("fa-plus".to_owned()),
                disabled: !can_edit || (application.prototype && !prototypes),
                workflow: true,
                ..Action::link("Install", format!("/applications/{class}/install/"))
            });
        }
    } else {
        actions.push(Action {
            icon: Some("fa-times".to_owned()),
            disabled: true,
            workflow: true,
            ..Action::link("Uninstall", uninstall_uri)
        });
    }
    let files = ref_list(&mut resources, "");
    let side = crate::phui::views::curtain(
        &mut resources,
        &action_list_id,
        &actions,
        &[("Referenced Files".to_owned(), files)],
    );

    let (status_icon, status_color, status_name) = if installed {
        ("fa-check", "bluegrey", "Installed")
    } else {
        ("fa-ban", "dark", "Uninstalled")
    };
    let view_policy = capability_policies
        .iter()
        .find(|(capability, _, _)| capability == "view")
        .map(|(_, _, (_, short_name, icon))| (*short_name, *icon))
        .ok_or(PageError::Fallback("an application without a view policy"))?;
    let header = Header {
        icon: Some(
            application
                .icon
                .clone()
                .unwrap_or_else(|| "fa-puzzle-piece".to_owned()),
        ),
        action_list_id: Some(action_list_id),
        status: Some(Tag {
            name: status_name.to_owned(),
            icon: Some(status_icon.to_owned()),
            color: Some(status_color.to_owned()),
            view: TagView::default(),
            ..Tag::default()
        }),
        policy: Some((phid, view_policy.1.to_owned(), view_policy.0.to_owned())),
        ..Header::new(application.name.clone())
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column(&mut resources, &[], &main, &side, &header);
    let page = page::Page {
        title: application.name.clone(),
        application: &APPLICATIONS,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: APPLICATIONS.name.to_owned(),
                href: Some("/applications/".to_owned()),
                icon: Some(APPLICATIONS.icon.to_owned()),
            },
            Crumb {
                name: application.name.clone(),
                href: None,
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: None,
        application_menu: APPLICATION_ENGINE.navigation_for(viewer, None),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn configured(services: Option<serde_json::Value>) -> phab_core::Config {
        let mut config = phab_core::Config::default();
        if let Some(services) = services {
            config.push_layer(
                "test",
                serde_json::Map::from_iter([("cluster.search".to_owned(), services)]),
            );
        }
        config
    }

    #[test]
    fn only_the_default_search_service_is_listed() {
        assert_eq!(
            search_services(&configured(None)).unwrap(),
            [("MySQL", true, true)]
        );
        let default =
            serde_json::json!([{"type": "mysql", "roles": {"read": true, "write": true}}]);
        assert_eq!(
            search_services(&configured(Some(default))).unwrap(),
            [("MySQL", true, true)]
        );
        for other in [
            serde_json::json!([{"type": "mysql", "roles": {"read": true, "write": false}}]),
            serde_json::json!([{"type": "elasticsearch", "hosts": [{"host": "search"}]}]),
            serde_json::json!([{"type": "mysql"}, {"type": "mysql"}]),
        ] {
            assert!(matches!(
                search_services(&configured(Some(other))),
                Err(PageError::Fallback("search services Rust doesn't list"))
            ));
        }
    }
}
