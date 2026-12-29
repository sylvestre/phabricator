//! The pages of a project in the Phabricator style: the project's profile
//! menu as PHP's navigation (`PhabricatorProjectProfileMenuEngine`), and
//! "Members and Watchers" (`/project/members/<id>/`,
//! `PhabricatorProjectMembersViewController`).
//!
//! Left to PHP (`421`), on top of what the page's chrome can't draw
//! ([`crate::phui::page::Chrome`]): subprojects and milestones (whose
//! crumbs and menus name their ancestors), projects in spaces, menu items
//! Rust doesn't draw like PHP (tooltips, items not ported), join policies
//! other than "All Users", and members whose handles or profile images
//! Rust can't render like PHP.

use std::collections::{HashMap, HashSet};

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_dashboard::menu::Mode;
use phab_app_project::Project;
use phab_core::Phid;
use phab_db::edges;

use crate::error::PageError;
use crate::phui::page::{self, Chrome, Page, SideNav};
use crate::phui::views::{
    Action, Attribute, Button, Crumb, DeferredPiece, Header, Icon, ListItem, ObjectBox, ObjectItem,
    ObjectList, Tag,
};
use crate::phui::{Attrs, Resources, TagView, div, phutil_tag};
use crate::profile_menu::{self, Engine, MenuRef, MenuView, Owner};
use crate::project_search::PROJECTS;
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorProjectSilencedEdgeType::EDGECONST`.
const SILENCED: i64 = 61;

/// A project's profile menu, as the navigation of its pages shows it.
pub(crate) struct ProjectMenu {
    pub(crate) engine: Engine,
    /// The navigation's items, with the selected one marked.
    pub(crate) items: Vec<ListItem>,
}

impl ProjectMenu {
    /// The project of the menu.
    pub(crate) fn project(&self) -> &Project {
        match &self.engine.owner {
            Owner::Project(project) => project,
            _ => unreachable!("a project menu"),
        }
    }

    /// The menu of project `id`, with the item `selected` (a builtin key)
    /// selected: the project's checks (the application, the project the
    /// viewer must see), then `buildNavigation()`.
    pub(crate) async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        id: i64,
        selected: &str,
    ) -> Result<Self, PageError> {
        let engine = Engine::load(state, viewer, MenuRef::Project(&id.to_string())).await?;
        let Owner::Project(project) = &engine.owner else {
            return Err(PageError::Fallback("a menu which isn't a project's"));
        };
        if project.parent_phid.is_some() {
            return Err(PageError::Fallback("subprojects and milestones"));
        }
        if project.space_phid.is_some() {
            return Err(PageError::Fallback("projects in spaces"));
        }
        let image = crate::datasource::project_images(state, viewer, std::slice::from_ref(project))
            .await?
            .remove(&project.phid)
            .ok_or(PageError::Fallback("a project image Rust can't find"))?;
        let items = engine.load_items(state, Mode::Combined).await?;
        let items: Vec<_> = items.iter().filter(|item| !item.is_disabled()).collect();
        let resolved = profile_menu::resolve(state, viewer, &engine, &items).await?;
        let selected = (0..items.len()).find(|&index| {
            resolved[index].view.is_some() && items[index].matches_identifier(selected)
        });
        let list = menu_list_items(resolved, selected, Some(&image))?;
        Ok(Self {
            engine,
            items: list,
        })
    }

    /// The crumbs of the project's pages: the application, the project,
    /// then `last`.
    pub(crate) fn crumbs(&self, last: &str) -> Vec<Crumb> {
        let project = self.project();
        vec![
            Crumb {
                name: PROJECTS.name.to_owned(),
                href: Some("/project/".to_owned()),
                icon: Some(PROJECTS.icon.to_owned()),
            },
            Crumb {
                name: project.name.clone(),
                href: Some(format!("/project/profile/{}/", project.id)),
                icon: None,
            },
            Crumb {
                name: last.to_owned(),
                href: None,
                icon: None,
            },
        ]
    }

    /// The page around `body`.
    pub(crate) fn page(&self, title: &str, crumbs: Vec<Crumb>) -> Page {
        Page {
            title: format!("{} \u{b7} {title}", self.project().name),
            application: &PROJECTS,
            crumb_actions: Vec::new(),
            crumbs,
            crumbs_border: true,
            nav: Some(SideNav {
                items: self.items.clone(),
                profile_menu: true,
            }),
            application_menu: self.items.clone(),
            classes: Vec::new(),
        }
    }
}

/// The navigation of a profile menu (`newNavigationView()`): the views
/// of `resolved`, with the item `selected` selected and the picture item
/// showing `image`.
pub(crate) fn menu_list_items(
    resolved: Vec<crate::profile_menu::Resolved>,
    selected: Option<usize>,
    image: Option<&str>,
) -> Result<Vec<ListItem>, PageError> {
    let mut list = Vec::new();
    for (index, resolved) in resolved.into_iter().enumerate() {
        let Some(view) = resolved.view else {
            continue;
        };
        list.push(match view {
            MenuView::Divider => ListItem {
                kind: "type-divider",
                view: TagView {
                    classes: vec!["phui-divider".to_owned()],
                    ..TagView::default()
                },
                ..ListItem::default()
            },
            MenuView::Label(name) => {
                let mut item = ListItem::label(name);
                // `selectFilter()` selects a label viewed alone too
                // (`/home/menu/view/<label>/`).
                if selected == Some(index) {
                    item.view.classes.push("phui-list-item-selected".to_owned());
                }
                item
            }
            MenuView::Picture { disabled } => {
                let image = image.ok_or(PageError::Fallback("a picture item without a picture"))?;
                let class = if disabled {
                    "people-menu-image phui-image-disabled"
                } else {
                    "people-menu-image"
                };
                ListItem {
                    kind: "type-link",
                    disabled,
                    children: div(
                        "people-menu-image-container",
                        &phutil_tag(
                            "img",
                            &Attrs::new().with("src", image).with("class", class),
                            None,
                        ),
                    ),
                    ..ListItem::default()
                }
            }
            MenuView::Link {
                name,
                uri,
                icon,
                tooltip,
                external,
                disabled,
                action,
                ..
            } => {
                // Link items only take URIs PHP links (`isValidURIForLink()`).
                let mut item = ListItem {
                    icon: (!icon.is_empty()).then_some(icon),
                    disabled,
                    tooltip,
                    action_icon: action.map(|href| ("fa-pencil", href)),
                    rel: external.then_some("noreferrer"),
                    ..ListItem::link(name, uri)
                };
                // `selectFilter()` adds the class to the item.
                if selected == Some(index) {
                    item.view.classes.push("phui-list-item-selected".to_owned());
                }
                item
            }
        });
    }
    Ok(list)
}

/// A user of a member or watcher list, as its handle shows it.
struct UserRow {
    phid: Phid,
    full_name: String,
    uri: String,
    image: String,
    icon: String,
    subtitle: String,
    disabled: bool,
}

/// The users of `phids` as `PhabricatorProjectUserListView` orders them:
/// the viewer first, then enabled users, the oldest edge first.
async fn user_rows<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phids: &[Phid],
    panel: bool,
) -> Result<Vec<UserRow>, PageError> {
    let database = state.database();
    let users: HashMap<Phid, phab_auth::User> =
        phab_auth::user::load_users_by_phid(database, phids)
            .await?
            .into_iter()
            .map(|user| (user.phid.clone(), user))
            .collect();
    let mut rows = Vec::new();
    for phid in phids {
        let user = users
            .get(phid)
            .ok_or(PageError::Fallback("handles Rust can't render"))?;
        let image = crate::profile_images::uri(database, state.config(), user)
            .await?
            .ok_or(PageError::Fallback("profile images PHP must cache"))?;
        let (icon, subtitle) = if user.is_mailing_list {
            ("fa-envelope-o".to_owned(), "Mailing List".to_owned())
        } else {
            let profile = phab_app_people::profile::load_profile(database, &user.phid).await?;
            let icon = profile
                .icon_class()
                .ok_or(PageError::Fallback("unusual profile icons"))?;
            (icon.to_owned(), profile.display_title().to_owned())
        };
        rows.push(UserRow {
            phid: phid.clone(),
            full_name: if user.real_name.is_empty() {
                user.user_name.clone()
            } else {
                format!("{} ({})", user.user_name, user.real_name)
            },
            uri: format!("/p/{}/", user.user_name),
            image,
            icon,
            subtitle,
            disabled: user.is_disabled,
        });
    }
    // `msortv()` of (viewer, enabled, -position): stable.
    let mut keyed: Vec<(usize, UserRow)> = rows.into_iter().enumerate().collect();
    // The main list shows the oldest first, a panel the newest.
    keyed.sort_by_key(|(position, row)| {
        (
            row.phid != viewer.user.phid,
            row.disabled,
            if panel {
                i64::try_from(*position).unwrap_or(i64::MAX)
            } else {
                -i64::try_from(*position).unwrap_or(i64::MAX)
            },
        )
    });
    Ok(keyed.into_iter().map(|(_, row)| row).collect())
}

/// `PhabricatorProjectUserListView::render()`: the box of a list.
struct UserList {
    header: &'static str,
    no_data: &'static str,
    remove_uri: String,
    note: Option<&'static str>,
    /// `supportsEditMembers()`, and whether the viewer may edit the list.
    supports_edit: bool,
    can_edit: bool,
    rows: Vec<UserRow>,
    /// `setLimit()`: a panel of the profile, with its "View All" link.
    panel: Option<String>,
}

impl UserList {
    fn render(self, resources: &mut Resources) -> String {
        let mut items = Vec::new();
        let shown = if self.panel.is_some() {
            &self.rows[..self.rows.len().min(10)]
        } else {
            &self.rows[..]
        };
        for row in shown {
            if row.disabled && self.panel.is_some() {
                continue;
            }
            let mut item = ObjectItem {
                header: row.full_name.clone(),
                href: Some(row.uri.clone()),
                image_uri: Some(row.image.clone()),
                ..ObjectItem::default()
            };
            if row.disabled {
                item.disabled = true;
                item.attributes.push(Attribute::Html("Disabled".to_owned()));
            } else {
                item.attributes.push(Attribute::Deferred(vec![
                    DeferredPiece::Icon(Box::new(Icon::new(row.icon.clone()))),
                    DeferredPiece::Html(format!(" {}", escape(&row.subtitle))),
                ]));
            }
            if self.supports_edit && self.panel.is_none() {
                let mut action = ListItem {
                    icon: Some("fa-times".to_owned()),
                    disabled: !self.can_edit,
                    ..ListItem::link(
                        "Remove",
                        format!("{}?phid={}", self.remove_uri, row.phid.as_str()),
                    )
                };
                action.view.sigils.push("workflow".to_owned());
                item.actions.push(action);
            }
            items.push(item);
        }
        let header = if self.rows.is_empty() {
            self.header.to_owned()
        } else {
            format!("{} ({})", self.header, self.rows.len())
        };
        let mut list_box = ObjectBox::new();
        list_box.header = Some(Header::new(header));
        list_box.background = Some("phui-box-blue-property".to_owned());
        list_box.info = self.note.map(|note| ("plain", note.to_owned()));
        list_box.object_list = Some(ObjectList {
            items,
            no_data: Some(self.no_data.to_owned()),
            tail: self
                .panel
                .iter()
                .map(|uri| ("View All".to_owned(), uri.clone()))
                .collect(),
            ..ObjectList::default()
        });
        list_box.render(resources)
    }
}

/// `GET /project/members/<id>/` in the Phabricator style.
#[expect(
    clippy::too_many_lines,
    reason = "PHP renders it in one method, whose order the metadata follows"
)]
pub(crate) async fn members<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    id: i64,
    query: Option<&str>,
) -> Result<Response, PageError> {
    if let Some(reason) = page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("query parameters"));
    }
    let menu = ProjectMenu::load(state, viewer, id, "project.members").await?;
    let project = menu.project();
    let database = state.database();
    let as_viewer = viewer.user.viewer();
    let viewer_phid = &viewer.user.phid;
    let members = phab_app_project::storage::load_edge_destinations(
        database,
        &project.phid,
        edges::PROJECT_MATERIALIZED_MEMBER,
    )
    .await?;
    let watchers = phab_app_project::storage::load_edge_destinations(
        database,
        &project.phid,
        phab_app_project::storage::OBJECT_HAS_WATCHER,
    )
    .await?;
    let silenced: HashSet<Phid> =
        phab_app_project::storage::load_edge_destinations(database, &project.phid, SILENCED)
            .await?
            .into_iter()
            .collect();
    let is_member = members.contains(viewer_phid);
    let is_watcher = watchers.contains(viewer_phid);
    let is_silenced = silenced.contains(viewer_phid);
    let can_edit = menu.engine.can_edit;
    let (is_locked, has_subprojects) =
        phab_app_project::web::membership_flags(database, project).await?;
    let supports_edit = !project.is_milestone() && !has_subprojects;
    let can_join = supports_edit
        && phab_app_project::policy::has_capability(
            database,
            state.config(),
            &as_viewer,
            project,
            phab_policy::Capability::JOIN,
            state.now(),
        )
        .await
        .map_err(|error| PageError::Internal(Box::new(error)))?;
    let can_leave = supports_edit && (!is_locked || can_edit);
    let can_lock = can_edit
        && supports_edit
        && crate::favorites::has_application_capability(
            state,
            &as_viewer,
            PROJECTS.class,
            ("project.can.lock", phab_policy::POLICY_ADMIN),
        )
        .await?;
    let joinable = project_policy(state, viewer, &project.join_policy)
        .await?
        .ok_or(PageError::Fallback("join policies Rust can't describe"))?;
    let member_rows = user_rows(state, viewer, &members, false).await?;
    let watcher_rows = user_rows(state, viewer, &watchers, false).await?;
    let chrome = Chrome::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    resources.require("people-picture-menu-item-css");
    resources.require("project-view-css");
    // `newCurtainView()`.
    let action_list_id = resources.unique_id();
    let id = project.id;
    let mut actions = vec![if is_member {
        Action {
            icon: Some("fa-times".to_owned()),
            disabled: !can_leave,
            workflow: true,
            ..Action::link("Leave Project", format!("/project/update/{id}/leave/"))
        }
    } else {
        Action {
            icon: Some("fa-plus".to_owned()),
            disabled: !can_join,
            workflow: true,
            ..Action::link("Join Project", format!("/project/update/{id}/join/"))
        }
    }];
    actions.push(if is_watcher {
        Action {
            icon: Some("fa-eye-slash".to_owned()),
            workflow: true,
            ..Action::link("Unwatch Project", format!("/project/unwatch/{id}/"))
        }
    } else {
        Action {
            icon: Some("fa-eye".to_owned()),
            workflow: true,
            ..Action::link("Watch Project", format!("/project/watch/{id}/"))
        }
    });
    actions.push(Action {
        icon: Some("fa-envelope-o".to_owned()),
        workflow: true,
        disabled: !is_member,
        ..Action::link(
            if is_silenced {
                "Enable Mail"
            } else {
                "Disable Mail"
            },
            format!("/project/silence/{id}/"),
        )
    });
    actions.push(Action {
        icon: Some("fa-user-plus".to_owned()),
        workflow: true,
        disabled: !(can_edit && supports_edit),
        ..Action::link("Add Members", format!("/project/members/{id}/add/"))
    });
    let (lock_name, lock_icon) = if is_locked {
        ("Unlock Project", "fa-unlock")
    } else {
        ("Lock Project", "fa-lock")
    };
    actions.push(Action {
        icon: Some(lock_icon.to_owned()),
        workflow: true,
        disabled: !can_lock,
        ..Action::link(lock_name, format!("/project/lock/{id}/"))
    });
    let (panel_header, note, show_join) = if project.is_milestone() {
        return Err(PageError::Fallback("subprojects and milestones"));
    } else if has_subprojects {
        (
            "Parent Project",
            "Members of all subprojects are members of this project.",
            false,
        )
    } else if is_locked {
        (
            "Locked Project",
            "Users with access may join this project, but may not leave.",
            true,
        )
    } else {
        (
            "Normal Project",
            "Users with access may join and leave this project.",
            true,
        )
    };
    let mut panels = vec![(panel_header.to_owned(), escape(note))];
    if show_join {
        panels.push((
            "Joinable By".to_owned(),
            format!(
                "<a href=\"/policy/explain/{}/join/\" data-sigil=\"workflow\">{}</a>{}",
                project.phid.as_str(),
                escape(&joinable.name),
                if joinable.is_project {
                    " (Project)"
                } else {
                    ""
                }
            ),
        ));
    }

    // `PHUITwoColumnView`: the main column, the curtain, then the header.
    let member_note = is_member.then_some(if is_silenced {
        "You have disabled mail. When mail is sent to project members, you will not receive a copy."
    } else {
        "You are a member and you will receive mail that is sent to all project members."
    });
    let main = format!(
        "{}{}",
        UserList {
            header: "Members",
            no_data: "This project does not have any members.",
            remove_uri: format!("/project/members/{id}/remove/"),
            note: member_note,
            supports_edit,
            can_edit: can_edit && supports_edit,
            rows: member_rows,
            panel: None,
        }
        .render(&mut resources),
        UserList {
            header: "Watchers",
            no_data: "This project does not have any watchers.",
            remove_uri: format!("/project/watchers/{id}/remove/"),
            note: is_watcher.then_some(
                "You are watching this project and will receive mail about changes made to any related object."
            ),
            supports_edit,
            can_edit,
            rows: watcher_rows,
            panel: None,
        }
        .render(&mut resources),
    );
    let side = crate::phui::views::curtain(&mut resources, &action_list_id, &actions, &panels);
    let header = Header {
        icon: Some("fa-group".to_owned()),
        action_list_id: Some(action_list_id),
        ..Header::new("Members and Watchers")
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column(
        &mut resources,
        &["project-view-home", "project-view-people-home"],
        &main,
        &side,
        &header,
    );
    let page = menu.page("Members and Watchers", menu.crumbs("Members"));
    let html = chrome.render(&mut resources, state.config(), &page, &body, headers)?;
    Ok(page::html_response(
        state.config(),
        headers,
        state.now(),
        html,
    ))
}

/// A policy of a project, as `PhabricatorPolicyQuery` loads it for the
/// project's pages (`newFromPolicyAndHandle()`).
pub(crate) struct ProjectPolicy {
    /// `getIcon()`.
    pub(crate) icon: String,
    /// `getName()`.
    pub(crate) name: String,
    /// `isProjectPolicy()`: the curtain adds "(Project)" to its link.
    pub(crate) is_project: bool,
}

/// The policy `policy` of a project's page: the global policies ("All
/// Users", "Public", "Administrators", "No One"), or a project the viewer sees (its handle's name
/// and icon: `getDisplayName()`, `getDisplayIconIcon()`); `None` for the
/// others (other global and object policies, users, custom policies,
/// milestones, projects the viewer can't see), which go to PHP.
pub(crate) async fn project_policy<S: WebState>(
    state: &S,
    viewer: &WebUser,
    policy: &str,
) -> Result<Option<ProjectPolicy>, PageError> {
    let global = |icon: &str, name: &str| ProjectPolicy {
        icon: icon.to_owned(),
        name: name.to_owned(),
        is_project: false,
    };
    match policy {
        "users" => return Ok(Some(global("fa-users", "All Users"))),
        "public" => return Ok(Some(global("fa-globe", "Public"))),
        // `getGlobalPolicyName()`, without a short name, and `getIcon()`.
        "admin" => return Ok(Some(global("fa-eye", "Administrators"))),
        "no-one" => return Ok(Some(global("fa-ban", "No One"))),
        _ => {}
    }
    let phid = Phid::from(policy.to_owned());
    if phid.phid_type() != phab_core::phid::PhidType::PROJECT {
        return Ok(None);
    }
    let database = state.database();
    let Some(project) = phab_app_project::storage::load_by_phid(database, &[phid])
        .await?
        .into_iter()
        .next()
    else {
        return Ok(None);
    };
    if project.is_milestone() {
        return Ok(None);
    }
    let visible = phab_app_project::policy::has_capability(
        database,
        state.config(),
        &viewer.user.viewer(),
        &project,
        phab_policy::Capability::VIEW,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    if !visible {
        return Ok(None);
    }
    let icons = phab_app_project::typeahead::Icons::load(state.config());
    let Some(serde_json::Value::String(icon)) = icons.display_icon(&project) else {
        return Ok(None);
    };
    Ok(Some(ProjectPolicy {
        icon,
        name: project.name.clone(),
        is_project: true,
    }))
}

/// `GET /project/profile/<id>/` in the Phabricator style
/// (`PhabricatorProjectProfileController`), for projects without custom
/// fields, milestones or subprojects.
#[expect(
    clippy::too_many_lines,
    reason = "PHP renders it in one method, whose order the metadata follows"
)]
pub(crate) async fn profile<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    id: i64,
    query: Option<&str>,
) -> Result<Response, PageError> {
    // The controller reads no parameter.
    page::ignored_parameters(query, "query parameters")?;
    let menu = ProjectMenu::load(state, viewer, id, "project.profile").await?;
    let project = menu.project();
    let database = state.database();
    let config = state.config();
    let (_, has_subprojects) = phab_app_project::web::membership_flags(database, project).await?;
    if has_subprojects || project.is_milestone() || has_milestones(state, project).await? {
        return Err(PageError::Fallback("subprojects and milestones"));
    }
    if config
        .value("projects.subtypes")
        .is_some_and(|value| !value.is_null())
    {
        return Err(PageError::Fallback("project subtypes"));
    }
    if config
        .value("projects.custom-field-definitions")
        .is_some_and(|value| !matches!(value, serde_json::Value::Object(map) if map.is_empty()))
    {
        return Err(PageError::Fallback("project details"));
    }
    // `buildPropertyListView()`: the description field, the only one.
    let description = phab_app_project::storage::load_description(database, &project.phid).await?;
    let description = if description.is_empty() {
        None
    } else {
        Some(
            crate::remarkup::render_phui_views(
                state,
                &viewer.user.viewer(),
                &[description.as_str()],
            )
            .await?
            .remove(0),
        )
    };
    let view_policy = project_policy(state, viewer, &project.view_policy)
        .await?
        .ok_or(PageError::Fallback("view policies Rust can't describe"))?;
    let viewer_phid = &viewer.user.phid;
    let members = phab_app_project::storage::load_edge_destinations(
        database,
        &project.phid,
        edges::PROJECT_MATERIALIZED_MEMBER,
    )
    .await?;
    let watchers = phab_app_project::storage::load_edge_destinations(
        database,
        &project.phid,
        phab_app_project::storage::OBJECT_HAS_WATCHER,
    )
    .await?;
    let is_watcher = watchers.contains(viewer_phid);
    let icons = phab_app_project::typeahead::Icons::load(config);
    let (Some(serde_json::Value::String(icon)), Some(serde_json::Value::String(icon_name))) =
        (icons.display_icon(project), icons.display_name(project))
    else {
        return Err(PageError::Fallback("unusual project icons"));
    };
    let member_rows = user_rows(state, viewer, &members, true).await?;
    let watcher_rows = user_rows(state, viewer, &watchers, true).await?;
    let mut feed = crate::feed_builder::load(
        state,
        viewer,
        crate::feed_builder::Query {
            keys: None,
            references: Some(std::slice::from_ref(&project.phid)),
            after: None,
            before: None,
            limit: 50,
            pager: false,
        },
    )
    .await?;
    let chrome = Chrome::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    resources.require("people-picture-menu-item-css");
    feed.render_markup(&mut resources);
    let feed = feed.build_view(&mut resources, &chrome, "No Stories.")?;
    resources.require("project-view-css");
    let id = project.id;
    let phid = project.phid.as_str().to_owned();

    // `PHUITwoColumnView`: the main column, the side column, the header.
    let mut feed_box = ObjectBox::new();
    feed_box.header = Some(Header {
        action_links: vec![Button {
            text: Some("View All".to_owned()),
            icon: Some(Icon::new("fa-list-ul")),
            ..Button::link(format!("/feed/?projectPHIDs={phid}"))
        }],
        ..Header::new("Recent Activity")
    });
    feed_box.classes.push("project-view-feed".to_owned());
    feed_box.children = Box::new(move |resources: &mut Resources| feed.render(resources));
    let mut main = String::new();
    if let Some(mut description) = description {
        let mut details = ObjectBox::new();
        details.header = Some(Header::new("Details"));
        details.background = Some("phui-box-blue-property".to_owned());
        details.classes.push("project-view-properties".to_owned());
        details.children = Box::new(move |resources: &mut Resources| {
            resources.require("phui-property-list-view-css");
            crate::remarkup::number_marks(resources, &mut description);
            div(
                "phui-property-list-section",
                &format!(
                    "{}{}",
                    div("phui-property-list-section-header", "Description"),
                    div(
                        "phui-property-list-text-content",
                        &div("phabricator-remarkup", &description)
                    )
                ),
            )
        });
        main.push_str(&details.render(&mut resources));
    }
    main.push_str(&feed_box.render(&mut resources));
    let panel_uri = format!("/project/members/{id}/");
    let side = format!(
        "{}{}",
        UserList {
            header: "Members",
            no_data: "This project does not have any members.",
            remove_uri: String::new(),
            note: None,
            supports_edit: false,
            can_edit: false,
            rows: member_rows,
            panel: Some(panel_uri.clone()),
        }
        .render(&mut resources),
        UserList {
            header: "Watchers",
            no_data: "This project does not have any watchers.",
            remove_uri: String::new(),
            note: None,
            supports_edit: false,
            can_edit: false,
            rows: watcher_rows,
            panel: Some(panel_uri),
        }
        .render(&mut resources),
    );
    let (watch_icon, watch_text, watch_href) = if is_watcher {
        (
            "fa-eye-slash",
            "Unwatch Project",
            format!("/project/unwatch/{id}/?via=profile"),
        )
    } else {
        (
            "fa-eye",
            "Watch Project",
            format!("/project/watch/{id}/?via=profile"),
        )
    };
    let mut watch = Button {
        text: Some(watch_text.to_owned()),
        icon: Some(Icon::new(watch_icon)),
        ..Button::link(watch_href)
    };
    watch.view.workflow = true;
    let (status_icon, status_color, status_name) = if project.is_archived() {
        ("fa-ban", "red", "Archived")
    } else {
        ("fa-check", "bluegrey", "Active")
    };
    let header = Header {
        profile: true,
        action_links: vec![watch],
        text_tag: Some(Tag {
            name: icon_name,
            icon: Some(icon),
            color: None,
            view: TagView {
                classes: vec!["project-view-header-tag".to_owned()],
                ..TagView::default()
            },
            ..Tag::default()
        }),
        status: Some(Tag {
            name: status_name.to_owned(),
            icon: Some(status_icon.to_owned()),
            color: Some(status_color.to_owned()),
            view: TagView::default(),
            ..Tag::default()
        }),
        policy: Some((phid.clone(), view_policy.icon, view_policy.name)),
        ..Header::new(project.name.clone())
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column(
        &mut resources,
        &["project-view-home", "project-view-people-home"],
        &main,
        &side,
        &header,
    );
    let mut crumbs = menu.crumbs("");
    crumbs.pop();
    let page = Page {
        title: project.name.clone(),
        ..menu.page("", crumbs)
    };
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}

/// `getHasMilestones()`.
async fn has_milestones<S: WebState>(state: &S, project: &Project) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT hasMilestones FROM {} WHERE id = ?",
        database.table("project", "project")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(project.id)
        .fetch_one(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    Ok(phab_db::rows::flag(&row, "hasMilestones")?)
}

use crate::diff_html::escape;
