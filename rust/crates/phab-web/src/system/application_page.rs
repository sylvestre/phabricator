//! `/applications/view/<class>/` in the Phabricator style:
//! `PhabricatorApplicationDetailViewController` as PHP renders it, from
//! the application catalog: the details (description, flavor text,
//! prototype notice, overview), the policies of its capabilities, the
//! empty timeline, the curtain (edit, install or uninstall, "Referenced
//! Files") and the header with its status and view policy, with the
//! application search engine's queries as the application menu.
//!
//! Left to PHP (`421`), on top of what the modern page leaves it
//! (configuration panels, applications with policy edits, whose timeline
//! renders PHP's policy names): policies of users and projects, custom
//! policies which don't exist, viewers with saved application queries,
//! query strings and what the chrome can't draw.

use axum::http::HeaderMap;
use axum::response::Response;
use phab_db::DbError;
use phab_policy::ApplicationPolicies;

use super::applications::{application_policy, capabilities};
use super::catalog::Application;
use super::phabricator_lists::{APPLICATION_ENGINE, APPLICATIONS};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::object_curtain::ref_list;
use crate::phui::page::{self, Chrome};
use crate::phui::views::{Action, Crumb, Header, Icon, ObjectBox, Tag, property_list};
use crate::phui::{Resources, TagView, div, timeline};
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

/// The page of `application` in the Phabricator style; the caller checked
/// that the viewer may see it, and that it has no configuration panel nor
/// transactions.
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
    main.push_str(&timeline::render(
        &mut resources,
        &chrome,
        &[],
        &serde_json::json!([]),
        true,
    ));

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
