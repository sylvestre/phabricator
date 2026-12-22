//! A project's "Manage" page in the Phabricator style
//! (`PhabricatorProjectManageController`), which `/project/view/<id>/` and
//! `/tag/<slug>/` show too when the project's menu has no default item
//! (`PhabricatorProjectViewController`): the "Project History" header,
//! the "Details" box ("Looks Like", hashtags and Mozilla's review queue),
//! the timeline, the curtain and the project's profile menu.
//!
//! Left to PHP (`421`): timelines with other transactions than the
//! creation (edits, policies, members...), archived projects, view
//! policies other than "All Users", "Public" and projects the viewer
//! sees, menus whose default item isn't the profile or this
//! page, and what [`crate::project_profile::ProjectMenu`] and
//! [`crate::object_curtain`] refuse.

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_dashboard::menu::Mode;
use phab_app_differential::storage as differential;
use phab_app_project::{policy, storage};
use phab_core::{Phid, PhidType};
use phab_db::{DbError, rows};
use phab_policy::Capability;
use serde_json::{Value, json};

use crate::error::PageError;
use crate::phui::page::{self, Chrome};
use crate::phui::timeline::{self, Event, Title};
use crate::phui::views::{
    Action, Header, ObjectBox, Tag, property_list, property_list_with_sections,
};
use crate::phui::{Resources, TagView};
use crate::profile_menu::{Engine, MenuRef};
use crate::project_profile::ProjectMenu;
use crate::state::WebState;
use crate::viewer::WebUser;

/// The menu's builtin keys of the project's profile, of this page and of
/// the subprojects' page.
const ITEM_PROFILE: &str = "project.profile";
const ITEM_MANAGE: &str = "project.manage";
const ITEM_SUBPROJECTS: &str = "project.subprojects";

/// `GET /project/subprojects/<id>/` in the Phabricator style
/// (`PhabricatorProjectSubprojectsController`), for a project without
/// subprojects or milestones: the curtain of the actions which create
/// them (without the extensions of an object's curtain), and their empty
/// lists. Projects with children, which are subprojects or milestones
/// themselves, and what [`ProjectMenu`] refuses go to PHP.
#[expect(
    clippy::too_many_lines,
    reason = "PHP builds the page in one method, whose order the metadata follows"
)]
pub(crate) async fn subprojects<S: WebState>(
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
    let menu = ProjectMenu::load(state, viewer, id, ITEM_SUBPROJECTS).await?;
    let project = menu.project();
    let database = state.database();
    let config = state.config();
    if !storage::load_children(database, &project.phid)
        .await?
        .is_empty()
    {
        return Err(PageError::Fallback(
            "projects with subprojects or milestones",
        ));
    }
    let as_viewer = viewer.user.viewer();
    let can_edit = policy::has_capability(
        database,
        config,
        &as_viewer,
        project,
        Capability::EDIT,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    let can_create = crate::favorites::has_application_capability(
        state,
        &as_viewer,
        phab_policy::application::PROJECT,
        ("project.create", phab_policy::POLICY_USER),
    )
    .await?;
    let chrome = Chrome::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    // The menu's picture item.
    resources.require("people-picture-menu-item-css");
    // `newCurtainView()` gives the action list its ID.
    let action_list_id = resources.unique_id();
    // `buildCurtainView()`: the first subproject warns first.
    let can_child = can_create && can_edit;
    let actions = vec![
        Action {
            icon: Some("fa-plus".to_owned()),
            disabled: false,
            workflow: true,
            ..if can_child {
                Action::link("Create Subproject", format!("/project/warning/{id}/"))
            } else {
                Action {
                    disabled: true,
                    ..Action::link("Create Subproject", format!("/project/edit/?parent={id}"))
                }
            }
        },
        Action {
            icon: Some("fa-plus".to_owned()),
            disabled: !can_child,
            workflow: !can_child,
            ..Action::link("Create Milestone", format!("/project/edit/?milestone={id}"))
        },
    ];
    let name = project.name.clone();
    // The controller's, then the page's.
    resources.require("project-view-css");
    // `PHUITwoColumnView`: the main column, the curtain, then the header.
    let mut main = String::new();
    for (kind, no_data) in [
        ("Subprojects", "This project has no subprojects."),
        ("Milestones", "This project has no milestones."),
    ] {
        let mut list_box = ObjectBox::new();
        list_box.header_text = Some(format!("{name} {kind}"));
        list_box.background = Some("phui-box-blue-property".to_owned());
        list_box.children = Box::new(move |resources: &mut Resources| {
            crate::phui::views::ObjectList {
                no_data: Some(no_data.to_owned()),
                ..crate::phui::views::ObjectList::default()
            }
            .render(resources)
        });
        main.push_str(&list_box.render(&mut resources));
    }
    let side = crate::phui::views::curtain(
        &mut resources,
        &action_list_id,
        &actions,
        &[
            (
                "Subprojects".to_owned(),
                "Subprojects can be created for this project.".to_owned(),
            ),
            (
                "Milestones".to_owned(),
                "Milestones can be created for this project.".to_owned(),
            ),
        ],
    );
    let header = Header {
        action_list_id: Some(action_list_id),
        icon: Some("fa-sitemap".to_owned()),
        ..Header::new("Subprojects and Milestones")
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column(
        &mut resources,
        &["project-view-home", "project-view-people-home"],
        &main,
        &side,
        &header,
    );
    let page = menu.page("Subprojects", menu.crumbs("Subprojects"));
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}

/// `GET /project/view/<id>/` and `/tag/<slug>/`
/// (`PhabricatorProjectViewController`): the page of the menu's default
/// item, or this page when no item is the default.
pub(crate) async fn view<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    id: i64,
    query: Option<&str>,
) -> Result<Response, PageError> {
    let engine = Engine::load(state, viewer, MenuRef::Project(&id.to_string())).await?;
    let items = engine.load_items(state, Mode::Combined).await?;
    let default = items.iter().find(|item| item.is_default());
    match default.map(|item| item.builtin_key.as_deref()) {
        None | Some(Some(ITEM_MANAGE)) => manage(state, viewer, headers, id, query).await,
        Some(Some(ITEM_PROFILE)) => {
            crate::project_profile::profile(state, viewer, headers, id, query).await
        }
        Some(_) => Err(PageError::Fallback(
            "projects whose default menu item is another page",
        )),
    }
}

/// The creation of the project, the only transaction of the timeline
/// Rust draws: its ID, PHID, author, content source and date.
struct Creation {
    id: i64,
    phid: String,
    author: Phid,
    source: &'static str,
    date: i64,
}

/// The timeline's transactions the viewer sees, once hidden ones are
/// left out: the creation alone, or a fallback.
async fn creation<S: WebState>(
    state: &S,
    viewer: &WebUser,
    project: &phab_app_project::Project,
) -> Result<Creation, PageError> {
    let database = state.database();
    let transactions = phab_app_dashboard::storage::object_transactions(
        database,
        ("project", "project_transaction"),
        &project.phid,
    )
    .await?;
    let subjects: Vec<_> = transactions
        .iter()
        .map(phab_app_dashboard::storage::Transaction::subject)
        .collect();
    let visible = differential::visible_subjects(
        database,
        state.config(),
        &viewer.user.viewer(),
        &subjects,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    let shown: Vec<_> = transactions
        .iter()
        .zip(visible)
        .filter(|(_, visible)| *visible)
        .map(|(transaction, _)| transaction)
        .filter(|transaction| !crate::project_manage::should_hide(transaction))
        .collect();
    let [created] = shown.as_slice() else {
        return Err(PageError::Fallback(
            "project timelines with other transactions than the creation",
        ));
    };
    if created.transaction_type != "core:create"
        || created.comment_phid.is_some()
        || created.author_phid.phid_type() != PhidType::USER
    {
        return Err(PageError::Fallback(
            "project timelines with other transactions than the creation",
        ));
    }
    let sql = format!(
        "SELECT id, contentSource FROM {} WHERE phid = ?",
        database.table("project", "project_transaction")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(created.phid.as_str())
        .fetch_one(database.pool())
        .await
        .map_err(DbError::from)?;
    let source: Value = rows::json(&row, "contentSource")?;
    let source = source
        .get("source")
        .and_then(Value::as_str)
        .and_then(timeline::source_name)
        .ok_or(PageError::Fallback("unusual content sources"))?;
    Ok(Creation {
        id: rows::int(&row, "id")?,
        phid: created.phid.as_str().to_owned(),
        author: created.author_phid.clone(),
        source,
        date: created.date_created,
    })
}

/// `GET /project/manage/<id>/` in the Phabricator style.
#[expect(
    clippy::too_many_lines,
    reason = "the controller's checks and page, in the order PHP renders them"
)]
pub(crate) async fn manage<S: WebState>(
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
    let config = state.config();
    if config.value("projects.fields").is_some()
        || config
            .value("projects.custom-field-definitions")
            .is_some_and(|value| !matches!(value, Value::Object(map) if map.is_empty()))
    {
        return Err(PageError::Fallback("project custom fields"));
    }
    let menu = ProjectMenu::load(state, viewer, id, ITEM_MANAGE).await?;
    let project = menu.project();
    let database = state.database();
    if project.is_archived() {
        return Err(PageError::Fallback("archived projects"));
    }
    let view_policy = crate::project_profile::project_policy(state, viewer, &project.view_policy)
        .await?
        .ok_or(PageError::Fallback("view policies Rust can't describe"))?;
    // The description field's section (`appendFieldsToPropertyList()`),
    // marked up as the profile marks it up.
    let description = storage::load_description(database, &project.phid).await?;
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
    let usable = viewer
        .can_see_applications(
            state,
            &["PhabricatorFilesApplication", "PhabricatorFlagsApplication"],
        )
        .await?;
    if usable.iter().any(|usable| !usable) {
        return Err(PageError::Fallback("viewers who can't use files or flags"));
    }
    crate::object_curtain::refuse_files_and_flags(state, viewer, &project.phid).await?;
    let as_viewer = viewer.user.viewer();
    let can_edit = policy::has_capability(
        database,
        config,
        &as_viewer,
        project,
        Capability::EDIT,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    let icons = phab_app_project::typeahead::Icons::load(config);
    let Some(Value::String(icon)) = icons.display_icon(project) else {
        return Err(PageError::Fallback("unusual project icons"));
    };
    let slugs = phab_app_project::web::slugs(database, project).await?;
    let hashtags = slugs
        .iter()
        .map(|slug| format!("#{slug}"))
        .collect::<Vec<_>>()
        .join(", ");
    let reviewed = differential::load_open_revisions_reviewed_by(database, &project.phid).await?;
    let reviewed =
        differential::visible_revisions(database, config, &as_viewer, reviewed, state.now())
            .await
            .map_err(|error| PageError::Internal(Box::new(error)))?;
    let review_queue = crate::people::review_queue_length(&reviewed, &project.phid);
    let creation = creation(state, viewer, project).await?;
    let handles = crate::page_handles::PageHandles::load(
        state,
        viewer,
        std::slice::from_ref(&creation.author),
    )
    .await?;
    let author =
        phab_auth::user::load_users_by_phid(database, std::slice::from_ref(&creation.author))
            .await?
            .into_iter()
            .next()
            .ok_or(PageError::Fallback("authors who don't exist"))?;
    let author_image = crate::profile_images::uri(database, config, &author)
        .await?
        .ok_or(PageError::Fallback("profile images PHP must cache"))?;
    let chrome = Chrome::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    // The menu's picture item, then the controller's.
    resources.require("people-picture-menu-item-css");
    resources.require("project-view-css");
    // `newCurtainView()` gives the action list its ID.
    let action_list_id = resources.unique_id();
    let id = project.id;
    let phid = project.phid.as_str().to_owned();

    // `PHUITwoColumnView`: the property section, the timeline, the
    // curtain, then the header.
    let looks_like = Tag {
        name: project.name.clone(),
        icon: Some(icon),
        color: Some(project.color.clone()),
        href: Some(project.uri()),
        ..Tag::default()
    };
    let review_queue = format!(
        "<a href=\"/differential/?responsiblePHIDs%5B0%5D={phid}&statuses%5B0%5D=open()&order=newest&bucket=action\">{review_queue}</a>"
    );
    let mut details = ObjectBox::new();
    details.header = Some(Header::new("Details"));
    details.background = Some("phui-box-blue-property".to_owned());
    details.children = Box::new(move |resources: &mut Resources| {
        resources.require("phui-property-list-view-css");
        let tag = looks_like.render(resources);
        let properties = [
            ("Looks Like", tag),
            ("Hashtags", crate::diff_html::escape(&hashtags)),
            ("Review Queue", review_queue),
        ];
        match description {
            Some(mut description) => {
                crate::remarkup::number_marks(resources, &mut description);
                property_list_with_sections(
                    resources,
                    &properties,
                    &[(
                        "Description",
                        crate::phui::div("phabricator-remarkup", &description),
                    )],
                )
            }
            None => property_list(resources, &properties),
        }
    });
    let mut main = details.render(&mut resources);
    // `buildEvents()`: `getTitle()` renders the author's link, which it
    // throws away, then the title's.
    handles.link(&mut resources, &creation.author, true)?;
    let title = format!(
        "{} created this project.",
        handles.link(&mut resources, &creation.author, true)?
    );
    let event = Event {
        anchor: creation.id,
        phid: creation.phid.clone(),
        date: creation.date,
        source: creation.source,
        author: Some((author.user_name.clone(), author_image)),
        titles: vec![Title {
            html: title,
            icon: "fa-pencil",
            color: None,
        }],
    };
    main.push_str(&timeline::render(
        &mut resources,
        &chrome,
        &[event],
        &json!([]),
        true,
    ));
    // `buildCurtain()`, then the flags' listener.
    let edit_action = |name: &str, icon: &str, uri: String| Action {
        icon: Some(icon.to_owned()),
        disabled: !can_edit,
        workflow: !can_edit,
        ..Action::link(name, uri)
    };
    let (archive_name, archive_icon) = ("Archive Project", "fa-ban");
    let actions = vec![
        edit_action("Edit Details", "fa-pencil", format!("/project/edit/{id}/")),
        edit_action(
            "Edit Menu",
            "fa-th-list",
            format!("/project/{id}/item/configure/"),
        ),
        edit_action(
            "Edit Picture",
            "fa-picture-o",
            format!("/project/picture/{id}/"),
        ),
        Action {
            icon: Some(archive_icon.to_owned()),
            disabled: !can_edit,
            workflow: true,
            ..Action::link(archive_name, format!("/project/archive/{id}/"))
        },
        Action {
            icon: Some("fa-flag".to_owned()),
            workflow: true,
            // No flags for a logged-out visitor.
            disabled: viewer.is_anonymous(),
            ..Action::link("Flag For Later", format!("/flag/edit/{phid}/"))
        },
    ];
    let files = crate::object_curtain::ref_list(&mut resources, "");
    let side = crate::phui::views::curtain(
        &mut resources,
        &action_list_id,
        &actions,
        &[("Referenced Files".to_owned(), files)],
    );
    let header = Header {
        action_list_id: Some(action_list_id),
        status: Some(Tag {
            name: "Active".to_owned(),
            icon: Some("fa-check".to_owned()),
            color: Some("bluegrey".to_owned()),
            view: TagView::default(),
            ..Tag::default()
        }),
        policy: Some((phid, view_policy.icon, view_policy.name)),
        ..Header::new("Project History")
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column(
        &mut resources,
        &["project-view-home", "project-view-people-home"],
        &main,
        &side,
        &header,
    );
    let page = menu.page("Manage", menu.crumbs("Manage"));
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}
