//! A user's profile in the Phabricator style
//! (`PhabricatorPeopleProfileViewController`): the people profile menu,
//! the header, the user's details, recent activity
//! ([`crate::feed_builder`]), projects and calendar.
//!
//! Left to PHP (`421`), on top of what the page's chrome and the feed
//! builder can't draw: users who don't exist, bots, mailing lists and
//! unapproved accounts (their header tags and roles), a blurb, an away status, calendar invitations, profile
//! menus with custom items, and project images or icons Rust can't find.

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_people::profile;
use phab_app_project::typeahead::Icons;
use phab_core::Phid;
use phab_db::DbError;
use serde_json::Value;

use crate::diff_html::escape;
use crate::error::PageError;
use crate::herald::rule_page::Piece;
use crate::people_search::PEOPLE;
use crate::phui::page::{self, Chrome, Page, SideNav};
use crate::phui::views::{
    Attribute, Button, Crumb, DeferredPiece, Header, Icon, ListItem, ObjectBox, ObjectItem,
    ObjectList, Tag, info_view, property_list, property_list_with_text,
};
use crate::phui::{Attrs, Resources, TagView, div, phutil_tag};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `buildProjectsView()` lists this many projects.
const PROJECT_LIMIT: usize = 5;
/// `buildPeopleFeed()` shows this many stories.
const ACTIVITY_LIMIT: usize = 100;

/// Whether the user is invited to calendar events, whose days the profile
/// lists.
async fn has_invitations<S: WebState>(state: &S, user: &Phid) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} WHERE inviteePHID = ? LIMIT 1",
        database.table("calendar", "calendar_eventinvitee")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(user.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?
        .is_some())
}

/// Whether the people profile menu of `user` has configured items.
async fn has_menu_items<S: WebState>(state: &S, user: &Phid) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} WHERE profilePHID = ? LIMIT 1",
        database.table("search", "search_profilepanelconfiguration")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(user.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?
        .is_some())
}

/// `PHUICalendarWeekView` of three days without events, in a box
/// (`buildCalendarDayView()`).
fn calendar_box(resources: &mut Resources, chrome: &Chrome, user_name: &str) -> String {
    let mut days = String::new();
    for (offset, title) in chrome.next_days(3).into_iter().enumerate() {
        let title = match offset {
            0 => "Today".to_owned(),
            1 => "Tomorrow".to_owned(),
            _ => title,
        };
        // `PHUICalendarWidgetView` around a `PHUICalendarListView` in its
        // blank state.
        resources.require("phui-calendar-list-css");
        let mut day_box = ObjectBox::new();
        day_box.header = Some(Header::new(title));
        day_box.flush = true;
        day_box.children = Box::new(|resources: &mut Resources| {
            resources.require("phui-calendar-css");
            resources.require("phui-calendar-list-css");
            resources.init_behavior("phabricator-tooltips");
            let empty = phutil_tag(
                "li",
                &Attrs::new().with("class", "phui-calendar-list-item-empty"),
                Some("Clear sailing ahead."),
            );
            let list = phutil_tag(
                "ul",
                &Attrs::new().with("class", "phui-calendar-list"),
                Some(&empty),
            );
            TagView::default().render(
                resources,
                "div",
                Attrs::new()
                    .with("sigil", "calendar-event-list")
                    .with("class", "phui-calendar-event-list"),
                Some(&list),
            )
        });
        let day_box = day_box.render(resources);
        days.push_str(
            &TagView {
                classes: vec!["calendar-day-view-sidebar".to_owned()],
                ..TagView::default()
            }
            .render(
                resources,
                "div",
                Attrs::new().with("class", "phui-calendar-list-container"),
                Some(&day_box),
            ),
        );
    }
    let user: String = form_urlencoded::byte_serialize(user_name.as_bytes()).collect();
    let mut calendar = ObjectBox::new();
    calendar.header = Some(Header {
        href: Some(format!("/calendar/?invited={user}#R")),
        ..Header::new("Calendar")
    });
    calendar.classes.push("calendar-profile-box".to_owned());
    calendar.background = Some("phui-box-blue-property".to_owned());
    calendar.children = Box::new(move |_| days);
    calendar.render(resources)
}

/// `buildProfileHeader()`'s tags of `user`, of the accounts Rust serves.
fn header_tags(user: &phab_auth::User) -> Vec<Tag> {
    let mut tags = Vec::new();
    if user.is_admin {
        tags.push(("Administrator", "blue"));
    }
    // "Disabled" is the header's status.
    if !user.is_approved {
        tags.push(("Not Approved", "yellow"));
    }
    if user.is_system_agent {
        tags.push(("Bot", "orange"));
    }
    if user.is_mailing_list {
        tags.push(("Mailing List", "orange"));
    }
    if !user.is_email_verified {
        tags.push(("Email Not Verified", "violet"));
    }
    tags.into_iter()
        .map(|(name, color)| Tag {
            name: name.to_owned(),
            color: Some(color.to_owned()),
            ..Tag::default()
        })
        .collect()
}

/// `CAN_EDIT` of a user (`PhabricatorUser::getPolicy()` and
/// `hasAutomaticCapability()`): the user themself, and administrators for
/// bots and mailing lists.
fn can_edit_user(viewer: &WebUser, user: &phab_auth::User) -> bool {
    viewer.user.phid == user.phid
        || (viewer.user.is_admin && (user.is_system_agent || user.is_mailing_list))
}

/// `PhabricatorUserBlurbField::renderPropertyViewValue()`: the blurb as a
/// `PHUIRemarkupView`, if any.
async fn blurb<S: WebState>(
    state: &S,
    viewer: &WebUser,
    frame: &ProfileFrame,
) -> Result<Option<String>, PageError> {
    if frame.user_profile.blurb.is_empty() {
        return Ok(None);
    }
    Ok(Some(
        crate::remarkup::render_phui_views(
            state,
            &viewer.user.viewer(),
            &[frame.user_profile.blurb.as_str()],
        )
        .await?
        .remove(0),
    ))
}

/// The property list of the user's custom fields
/// (`appendFieldsToPropertyList()`): the properties, then the blurb's
/// block.
fn details_list(
    resources: &mut Resources,
    properties: &[(&str, String)],
    blurb: Option<String>,
) -> String {
    match blurb {
        None => property_list(resources, properties),
        Some(mut blurb) => property_list_with_text(resources, properties, |resources| {
            crate::remarkup::number_marks(resources, &mut blurb);
            div("phabricator-remarkup", &blurb)
        }),
    }
}

/// What `PhabricatorPeopleProfileController` draws around a user's
/// pages: the header (`buildProfileHeader()`) and the people profile menu
/// (`newNavigation()`), of the accounts Rust serves.
pub(crate) struct ProfileFrame {
    pub(crate) user: phab_auth::User,
    pub(crate) user_profile: profile::UserProfile,
    pub(crate) picture: String,
    has_revisions: bool,
    has_commits: bool,
}

impl ProfileFrame {
    /// Loads the frame of `user`, or a fallback for what Rust can't draw
    /// like PHP: away statuses, menus with custom items and profile images
    /// PHP hasn't cached.
    pub(crate) async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        user: phab_auth::User,
    ) -> Result<Self, PageError> {
        let database = state.database();
        let user_profile = profile::load_profile(database, &user.phid).await?;
        if phab_auth::user::any_away(database, std::slice::from_ref(&user.phid), state.now())
            .await?
            != Some(false)
        {
            return Err(PageError::Fallback("a user who is away"));
        }
        if has_menu_items(state, &user.phid).await? {
            return Err(PageError::Fallback("a profile menu with custom items"));
        }
        let picture = crate::profile_images::uri(database, state.config(), &user)
            .await?
            .ok_or(PageError::Fallback("profile images PHP must cache"))?;
        let has_revisions =
            crate::harbormaster::can_use(state, viewer, "PhabricatorDifferentialApplication")
                .await?;
        let has_commits =
            crate::harbormaster::can_use(state, viewer, "PhabricatorDiffusionApplication").await?;
        Ok(Self {
            user,
            user_profile,
            picture,
            has_revisions,
            has_commits,
        })
    }

    /// `buildProfileHeader()`, rendered: the picture (which the user
    /// edits), the name, the tags and the status.
    pub(crate) fn header(
        &self,
        resources: &mut Resources,
        viewer: &WebUser,
    ) -> Result<String, PageError> {
        self.header_with_actions(resources, viewer, None)
    }

    /// [`Self::header()`] of a page with a curtain, whose actions the
    /// header's "Actions" button shows on small screens.
    pub(crate) fn header_with_actions(
        &self,
        resources: &mut Resources,
        viewer: &WebUser,
        action_list_id: Option<String>,
    ) -> Result<String, PageError> {
        let user = &self.user;
        let (status_icon, status_color, status_name) = if user.is_disabled {
            ("fa-ban".to_owned(), "red", "Disabled".to_owned())
        } else {
            (
                self.user_profile
                    .icon_class()
                    .ok_or(PageError::Fallback("unusual profile icons"))?
                    .to_owned(),
                "bluegrey",
                self.user_profile.display_title().to_owned(),
            )
        };
        let can_edit = can_edit_user(viewer, user);
        let full_name = if user.real_name.is_empty() {
            user.user_name.clone()
        } else {
            format!("{} ({})", user.user_name, user.real_name)
        };
        Ok(Header {
            profile: true,
            image: Some((
                self.picture.clone(),
                can_edit.then(|| format!("/people/picture/{}/", user.id)),
            )),
            classes: vec!["people-profile-header".to_owned()],
            action_list_id,
            tags: header_tags(user),
            status: Some(Tag {
                name: status_name,
                icon: Some(status_icon),
                color: Some(status_color.to_owned()),
                view: TagView::default(),
                ..Tag::default()
            }),
            ..Header::new(full_name)
        }
        .render(resources))
    }

    /// The page of the profile's item `selected` ("Profile",
    /// "Revisions", "Commits" or "Manage"): the menu's builtin items
    /// (`PhabricatorPeopleProfileMenuEngine`), the crumbs with the user's
    /// and `last_crumb`, and `application_menu`.
    pub(crate) fn page(
        &self,
        title: String,
        (selected, last_crumb): (&str, Option<&str>),
        application_menu: Vec<ListItem>,
    ) -> Page {
        let user = &self.user;
        let class = if user.is_disabled {
            "people-menu-image phui-image-disabled"
        } else {
            "people-menu-image"
        };
        let mut items = vec![ListItem {
            kind: "type-link",
            children: div(
                "people-menu-image-container",
                &phutil_tag(
                    "img",
                    &Attrs::new().with("src", &self.picture).with("class", class),
                    None,
                ),
            ),
            // `PhabricatorPeoplePictureProfileMenuItem`: `setDisabled()`.
            disabled: user.is_disabled,
            ..ListItem::default()
        }];
        let id = user.id;
        let mut links = vec![("Profile", "fa-user", format!("/p/{}/", user.user_name))];
        if self.has_revisions {
            links.push(("Revisions", "fa-gear", format!("/people/revisions/{id}/")));
        }
        if self.has_commits {
            links.push(("Commits", "fa-code", format!("/people/commits/{id}/")));
        }
        links.push(("Manage", "fa-gears", format!("/people/manage/{id}/")));
        for (name, icon, uri) in links {
            let mut item = ListItem {
                icon: Some(icon.to_owned()),
                ..ListItem::link(name, uri)
            };
            if name == selected {
                item.view.classes.push("phui-list-item-selected".to_owned());
            }
            items.push(item);
        }
        let mut crumbs = vec![
            Crumb {
                name: PEOPLE.name.to_owned(),
                href: Some("/people/".to_owned()),
                icon: Some(PEOPLE.icon.to_owned()),
            },
            Crumb {
                name: user.user_name.clone(),
                href: Some(format!("/p/{}/", user.user_name)),
                icon: None,
            },
        ];
        if let Some(last) = last_crumb {
            crumbs.push(Crumb {
                name: last.to_owned(),
                href: None,
                icon: None,
            });
        }
        Page {
            title,
            application: &PEOPLE,
            crumb_actions: Vec::new(),
            crumbs,
            crumbs_border: true,
            nav: Some(SideNav {
                items,
                profile_menu: true,
            }),
            application_menu,
            classes: Vec::new(),
        }
    }
}

/// `GET /p/<username>/` in the Phabricator style.
#[expect(
    clippy::too_many_lines,
    reason = "the controller's steps, in the order PHP renders them"
)]
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    username: &str,
    query: Option<&str>,
) -> Result<Response, PageError> {
    // The controller reads no parameter.
    page::ignored_parameters(query, "a query string")?;
    viewer.require_application(state, PEOPLE.class).await?;
    let database = state.database();
    let config = state.config();
    let user = phab_auth::user::load_users_by_username(database, &[username])
        .await?
        .into_iter()
        .next()
        .ok_or(PageError::Fallback("a user who doesn't exist"))?;
    let frame = ProfileFrame::load(state, viewer, user).await?;
    let user = &frame.user;
    let blurb = blurb(state, viewer, &frame).await?;
    // The availability needs Calendar installed, its box a viewer who can
    // use it.
    let (installed, usable) = match viewer
        .require_application(state, "PhabricatorCalendarApplication")
        .await
    {
        Ok(()) => (true, true),
        Err(PageError::NotFound) => (false, false),
        Err(PageError::PolicyDenied) => (true, false),
        Err(other) => return Err(other),
    };
    let calendar = usable && !user.is_disabled;
    if calendar && has_invitations(state, &user.phid).await? {
        return Err(PageError::Fallback("calendar invitations"));
    }
    let date_created = profile::date_created(database, &user.phid)
        .await?
        .ok_or(PageError::Fallback("a user Rust can't load"))?;
    let reviewed =
        phab_app_differential::storage::load_open_revisions_reviewed_by(database, &user.phid)
            .await?;
    let reviewed = phab_app_differential::storage::visible_revisions(
        database,
        config,
        &viewer.user.viewer(),
        reviewed,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    let review_queue = crate::people::review_queue_length(&reviewed, &user.phid);

    // `buildProjectsView()`: the active projects, by name; members as
    // `withMemberPHIDs()` finds them (materialized: milestones, parents).
    let mut projects: Vec<phab_app_project::Project> =
        phab_app_project::storage::load_materialized_member_projects(database, &user.phid)
            .await?
            .into_iter()
            .filter(|project| !project.is_archived())
            .collect();
    let (mut projects, _) = phab_app_project::policy::visible_projects(
        database,
        config,
        &viewer.user.viewer(),
        std::mem::take(&mut projects),
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    if projects.iter().any(|project| project.parent_phid.is_some()) {
        return Err(PageError::Fallback("subprojects and milestones"));
    }
    projects.sort_by_cached_key(|project| project.name.to_lowercase());
    let project_count = projects.len();
    projects.truncate(PROJECT_LIMIT);
    let images = crate::datasource::project_images(state, viewer, &projects).await?;
    let icons = Icons::load(config);
    let spaces = crate::system::spaces::ViewerSpaces::load(state, viewer).await?;
    let mut project_items = Vec::new();
    for project in &projects {
        let (Some(Value::String(icon)), Some(Value::String(icon_name))) =
            (icons.display_icon(project), icons.display_name(project))
        else {
            return Err(PageError::Fallback("unusual project icons"));
        };
        let image = images
            .get(&project.phid)
            .ok_or(PageError::Fallback("a project image Rust can't find"))?;
        let mut item = ObjectItem {
            space: spaces.context(project.space_phid.as_ref()),
            header: project.name.clone(),
            href: Some(format!("/project/view/{}/", project.id)),
            image_uri: Some(image.clone()),
            ..ObjectItem::default()
        };
        item.attributes.push(Attribute::Deferred(vec![
            DeferredPiece::Icon(Box::new(Icon::new(icon))),
            DeferredPiece::Html(format!(" {}", escape(&icon_name))),
        ]));
        project_items.push(item);
    }

    let mut feed = crate::feed_builder::load(
        state,
        viewer,
        crate::feed_builder::Query {
            keys: None,
            references: Some(std::slice::from_ref(&user.phid)),
            after: None,
            before: None,
            limit: ACTIVITY_LIMIT,
            pager: false,
        },
    )
    .await?;
    let chrome = Chrome::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    // `buildProfileHeader()`.
    resources.require("project-view-css");
    // `buildPeopleFeed()`: the query renders the comments, the builder
    // its box.
    feed.render_markup(&mut resources);
    let feed = feed
        .build_view(
            &mut resources,
            &chrome,
            "To begin on such a grand journey, requires but just a single step.",
        )?
        .render(&mut resources);
    // `newNavigation()`: the picture item.
    resources.require("people-picture-menu-item-css");

    // The main column: the details, then the activity.
    let user_phid = user.phid.as_str().to_owned();
    let mut properties = vec![(
        "User Since",
        escape(&format!(
            "{} ({})",
            chrome.datetime(date_created),
            profile::relative_time(state.now() - date_created, 2)
        )),
    )];
    let roles = profile::roles(user);
    if !roles.is_empty() {
        properties.push(("Roles", escape(&roles.join(", "))));
    }
    // `PhabricatorUserStatusField`, with Calendar installed.
    if installed && !user.is_disabled {
        properties.push((
            "Availability",
            r#"<div class="">Available</div>"#.to_owned(),
        ));
    }
    properties.push((
        "Review Queue",
        format!(
            "<a href=\"/differential/?responsiblePHIDs%5B0%5D={user_phid}\
             &statuses%5B0%5D=open()&order=newest&bucket=action\">{review_queue}</a>"
        ),
    ));
    let mut details = ObjectBox::new();
    details.header = Some(Header::new("User Details"));
    details.background = Some("phui-box-blue-property".to_owned());
    details.classes.push("project-view-properties".to_owned());
    details.children =
        Box::new(move |resources: &mut Resources| details_list(resources, &properties, blurb));
    let mut activity = ObjectBox::new();
    activity.header = Some(Header {
        action_links: vec![Button {
            text: Some("View All".to_owned()),
            icon: Some(Icon::new("fa-list-ul")),
            ..Button::link(format!("/feed/?userPHIDs={user_phid}"))
        }],
        ..Header::new("Recent Activity")
    });
    activity.classes.push("project-view-feed".to_owned());
    activity.children = Box::new(move |_| feed);
    let main = format!(
        "{}{}",
        details.render(&mut resources),
        activity.render(&mut resources)
    );

    // The side column: the projects, then the calendar.
    let mut projects_box = ObjectBox::new();
    let mut projects_header = Header::new("Projects");
    if project_count > PROJECT_LIMIT {
        projects_header = Header {
            action_links: vec![Button {
                text: Some("View All".to_owned()),
                icon: Some(Icon::new("fa-list-ul")),
                ..Button::link(format!("/project/?member={user_phid}"))
            }],
            ..Header::new(format!("Projects ({project_count})"))
        };
    }
    projects_box.header = Some(projects_header);
    projects_box.background = Some("phui-box-blue-property".to_owned());
    if project_items.is_empty() {
        projects_box.children = Box::new(|resources: &mut Resources| {
            info_view(
                resources,
                "nodata",
                None,
                "User does not belong to any projects.",
            )
        });
    } else {
        projects_box.children = Box::new(move |resources: &mut Resources| {
            ObjectList {
                items: project_items,
                no_data: Some("No projects found.".to_owned()),
                ..ObjectList::default()
            }
            .render(resources)
        });
    }
    let mut side = projects_box.render(&mut resources);
    if calendar {
        side.push_str(&calendar_box(&mut resources, &chrome, &user.user_name));
    }

    // The header.
    let header = frame.header(&mut resources, viewer)?;
    let body = crate::phui::views::two_column(
        &mut resources,
        &["project-view-home", "project-view-people-home"],
        &main,
        &side,
        &header,
    );

    // `buildSideNavView(true)`, with the name as the URI has it.
    let application_menu = vec![
        ListItem::link(username, format!("/p/{username}/")),
        ListItem::link("Calendar", format!("/p/{username}/calendar/")),
    ];
    let page = frame.page(user.user_name.clone(), ("Profile", None), application_menu);
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}

/// `GET /people/revisions/<id>/` in the Phabricator style
/// (`PhabricatorPeopleProfileRevisionsController`): the profile's header
/// and menu around the user's latest revisions the viewer sees
/// (`DifferentialRevisionListView`).
/// `/people/manage/<id>/` in the Phabricator style
/// (`PhabricatorPeopleProfileManageController`): the profile's header, the
/// curtain (`buildCurtain()` and the flag's action, the "Referenced
/// Files" panel), the custom fields' "Details" and the user's
/// transactions ([`user_transaction_title()`]). Users with files or a flag
/// of the viewer, and transactions not ported, go to PHP. Logged-out visitors of a public install see it too
/// (`shouldAllowPublic()`, users being public objects): their curtain's
/// actions are disabled, "Flag For Later" too, and their navigation has
/// no "Edit Queries...". "Browse User Directory" isn't checked, as in PHP.
#[expect(
    clippy::too_many_lines,
    reason = "PHP builds the page in one method, whose order the metadata follows"
)]
pub(crate) async fn manage<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    id: i64,
    query: Option<&str>,
) -> Result<Response, PageError> {
    use crate::phui::views::{Action, ObjectBox};

    if let Some(reason) = page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("a query string"));
    }
    viewer.require_application(state, PEOPLE.class).await?;
    let database = state.database();
    let config = state.config();
    let user = phab_auth::user::load_user_by_id(database, id)
        .await?
        .ok_or(PageError::NotFound)?;
    let frame = ProfileFrame::load(state, viewer, user).await?;
    let user = &frame.user;
    let blurb = blurb(state, viewer, &frame).await?;
    // `buildTransactionTimeline()` of `PhabricatorPeopleTransactionQuery`.
    let transactions = phab_app_harbormaster::web::transactions(
        database,
        phab_app_harbormaster::web::TransactionTable::User,
        &user.phid,
    )
    .await?;
    if transactions
        .iter()
        .any(|transaction| transaction.transaction_type == "core:customfield")
        && (config.value("user.fields").is_some()
            || config
                .value("user.custom-field-definitions")
                .is_some_and(phab_core::php::is_truthy))
    {
        return Err(PageError::Fallback("configured user fields"));
    }
    let scope = crate::harbormaster::Scope::new(state, viewer);
    let history = crate::herald::rule_page::PieceTimeline::load_page(
        state,
        (&scope, viewer),
        (&transactions, None),
        crate::herald::rule_page::should_hide,
        user_transaction_title,
    )
    .await?;
    crate::object_curtain::refuse_files_and_flags(state, viewer, &user.phid).await?;
    let usable = viewer
        .can_see_applications(
            state,
            &["PhabricatorFilesApplication", "PhabricatorFlagsApplication"],
        )
        .await?;
    if usable.iter().any(|usable| !usable) {
        return Err(PageError::Fallback("viewers who can't use files or flags"));
    }
    let installed = match viewer
        .require_application(state, "PhabricatorCalendarApplication")
        .await
    {
        Ok(()) | Err(PageError::PolicyDenied) => true,
        Err(PageError::NotFound) => false,
        Err(other) => return Err(other),
    };
    let date_created = profile::date_created(database, &user.phid)
        .await?
        .ok_or(PageError::Fallback("a user Rust can't load"))?;
    let reviewed =
        phab_app_differential::storage::load_open_revisions_reviewed_by(database, &user.phid)
            .await?;
    let reviewed = phab_app_differential::storage::visible_revisions(
        database,
        config,
        &viewer.user.viewer(),
        reviewed,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    let review_queue = crate::people::review_queue_length(&reviewed, &user.phid);
    let context = crate::web_edit::context(state);
    let request = crate::web_edit::request(state, &context, viewer, serde_json::Map::new());
    let has_disable = phab_app_people::can_disable_users(&request)
        .await
        .map_err(crate::harbormaster::method_error)?;
    let chrome = Chrome::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    // `buildProfileHeader()`, then `newCurtainView()`, which gives the
    // action list its ID.
    resources.require("project-view-css");
    let action_list_id = resources.unique_id();
    // `newNavigation()`: the picture item.
    resources.require("people-picture-menu-item-css");

    // `PHUITwoColumnView`: the property section, the timeline, the
    // curtain, then the header.
    let user_phid = user.phid.as_str().to_owned();
    let mut properties = vec![(
        "User Since",
        escape(&format!(
            "{} ({})",
            chrome.datetime(date_created),
            profile::relative_time(state.now() - date_created, 2)
        )),
    )];
    let roles = profile::roles(user);
    if !roles.is_empty() {
        properties.push(("Roles", escape(&roles.join(", "))));
    }
    // `PhabricatorUserStatusField`, with Calendar installed.
    if installed && !user.is_disabled {
        properties.push((
            "Availability",
            r#"<div class="">Available</div>"#.to_owned(),
        ));
    }
    properties.push((
        "Review Queue",
        format!(
            "<a href=\"/differential/?responsiblePHIDs%5B0%5D={user_phid}\
             &statuses%5B0%5D=open()&order=newest&bucket=action\">{review_queue}</a>"
        ),
    ));
    let mut details = ObjectBox::new();
    details.header = Some(Header::new("Details"));
    details.background = Some("phui-box-blue-property".to_owned());
    details.children =
        Box::new(move |resources: &mut Resources| details_list(resources, &properties, blurb));
    let mut main = details.render(&mut resources);
    // The timeline, terminated.
    main.push_str(&history.render_terminated(&mut resources, &chrome, &user.phid, true)?);

    // `buildCurtain()`, then the flags' listener.
    let is_self = user.phid == viewer.user.phid;
    let is_admin = viewer.user.is_admin;
    let can_edit = can_edit_user(viewer, user);
    let can_admin = is_admin && !is_self;
    let can_disable = has_disable && !is_self;
    // `canSendMail()`: administrators, to enabled users who can log in.
    let can_welcome =
        is_admin && !user.is_disabled && !user.is_system_agent && !user.is_mailing_list;
    let edit_action = |name: &str, icon: &str, uri: String| Action {
        icon: Some(icon.to_owned()),
        disabled: !can_edit,
        workflow: !can_edit,
        ..Action::link(name, uri)
    };
    let workflow_action = |name: &str, icon: &str, uri: String, enabled: bool| Action {
        icon: Some(icon.to_owned()),
        disabled: !enabled,
        workflow: true,
        ..Action::link(name, uri)
    };
    let (empower_name, empower_icon) = if user.is_admin {
        ("Remove Administrator", "fa-arrow-circle-o-down")
    } else {
        ("Make Administrator", "fa-arrow-circle-o-up")
    };
    let (disable_name, disable_icon) = if user.is_disabled {
        ("Enable User", "fa-check-circle-o")
    } else {
        ("Disable User", "fa-ban")
    };
    let mut actions = vec![
        edit_action(
            "Edit Profile",
            "fa-pencil",
            format!("/people/editprofile/{id}/"),
        ),
        edit_action(
            "Edit Profile Picture",
            "fa-picture-o",
            format!("/people/picture/{id}/"),
        ),
        edit_action(
            "Edit Settings",
            "fa-wrench",
            format!("/settings/user/{}/", user.user_name),
        ),
        workflow_action(
            empower_name,
            empower_icon,
            format!("/people/empower/{id}/"),
            can_admin,
        ),
        workflow_action(
            "Change Username",
            "fa-tag",
            format!("/people/rename/{id}/"),
            is_admin,
        ),
        workflow_action(
            "Send Welcome Email",
            "fa-envelope",
            format!("/people/welcome/{id}/"),
            can_welcome,
        ),
        Action::divider(),
    ];
    if !user.is_approved {
        actions.push(Action {
            color: is_admin.then_some("action-item-green"),
            ..workflow_action(
                "Approve User",
                "fa-thumbs-up",
                format!("/people/approve/{id}/via/profile/"),
                is_admin,
            )
        });
    }
    actions.extend([
        workflow_action(
            disable_name,
            disable_icon,
            format!("/people/disable/{id}/"),
            can_disable,
        ),
        workflow_action(
            "Delete User",
            "fa-times",
            format!("/people/delete/{id}/"),
            can_admin,
        ),
        Action::divider(),
        Action {
            icon: Some("fa-flag".to_owned()),
            workflow: true,
            // No flags for a logged-out visitor.
            disabled: viewer.is_anonymous(),
            ..Action::link("Flag For Later", format!("/flag/edit/{user_phid}/"))
        },
    ]);
    let files = crate::object_curtain::ref_list(&mut resources, "");
    let side = crate::phui::views::curtain(
        &mut resources,
        &action_list_id,
        &actions,
        &[("Referenced Files".to_owned(), files)],
    );
    let header = frame.header_with_actions(&mut resources, viewer, Some(action_list_id))?;
    let body = crate::phui::views::two_column(
        &mut resources,
        &["project-view-home", "project-view-people-home"],
        &main,
        &side,
        &header,
    );
    let page = frame.page(
        format!("Manage User \u{b7} {}", user.user_name),
        ("Manage", Some("Manage")),
        crate::people_search::navigation_for(viewer),
    );
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}

/// `getTitle()` and `getIcon()` of a user transaction
/// (`PhabricatorUserTransaction`): the modular types of
/// `PhabricatorUserTransactionType` (approval, disabling, empowering,
/// renames, test notifications: `getIcon()` is `null`, so the default
/// pencil) and the profile's custom fields (real name, title, icon and
/// blurb, which keep `PhabricatorCustomField`'s "updated this object.").
/// The author's link is the only handle; the others are PHP's.
fn user_transaction_title(
    transaction: &phab_app_harbormaster::web::Transaction,
) -> Result<(&'static str, Option<&'static str>, Vec<Piece>), PageError> {
    let new = phab_core::php::is_truthy(&transaction.new_value);
    // `renderValue()` of a string.
    let value = |value: &Value| match value {
        Value::String(text) => Ok(Piece::Html(format!(
            "<span class=\"phui-timeline-value\">{}</span>",
            escape(text)
        ))),
        _ => Err(PageError::Fallback("an unusual user transaction")),
    };
    let html = |text: &str| Piece::Html(text.to_owned());
    let mut pieces = vec![Piece::Link(transaction.author_phid.clone())];
    match transaction.transaction_type.as_str() {
        "user.approve" if new => pieces.push(html(" approved this user.")),
        "user.approve" => pieces.push(html(" rejected this user.")),
        "user.disable" if new => pieces.push(html(" disabled this user.")),
        "user.disable" => pieces.push(html(" enabled this user.")),
        "user.admin" if new => pieces.push(html(" empowered this user as an administrator.")),
        "user.admin" => pieces.push(html(" defrocked this user.")),
        "notify" => pieces.push(html(" sent this user a test notification.")),
        "user.rename" => {
            pieces.push(html(" renamed this user from "));
            pieces.push(value(&transaction.old_value)?);
            pieces.push(html(" to "));
            pieces.push(value(&transaction.new_value)?);
            pieces.push(html("."));
        }
        "core:customfield"
            if matches!(
                transaction
                    .metadata
                    .get("customfield:key")
                    .and_then(Value::as_str),
                Some("user:realname" | "user:title" | "user:icon" | "user:blurb")
            ) =>
        {
            pieces.push(html(" updated this object."));
        }
        _ => return Err(PageError::Fallback("a user transaction not ported")),
    }
    Ok(("fa-pencil", None, pieces))
}

/// `/people/commits/<id>/` in the Phabricator style
/// (`PhabricatorPeopleProfileCommitsController`): the profile's header and
/// the user's newest commits (`DiffusionCommitGraphView`).
pub(crate) async fn commits<S: WebState>(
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
        return Err(PageError::Fallback("a query string"));
    }
    viewer.require_application(state, PEOPLE.class).await?;
    let user = phab_auth::user::load_user_by_id(state.database(), id)
        .await?
        .ok_or(PageError::NotFound)?;
    // `isClassInstalledForViewer()`, or a 404.
    if !crate::harbormaster::can_use(state, viewer, "PhabricatorDiffusionApplication").await? {
        return Err(PageError::NotFound);
    }
    let frame = ProfileFrame::load(state, viewer, user).await?;
    let graph =
        crate::diffusion::commit_list::UserCommitGraph::load(state, viewer, &frame.user.phid)
            .await?;
    let chrome = Chrome::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    // `buildProfileHeader()`, then `newNavigation()`'s picture item.
    resources.require("project-view-css");
    resources.require("people-picture-menu-item-css");
    // The graph renders with the page, after its packages.
    Chrome::will_render(&mut resources);
    let footer = graph.render(&mut resources, &chrome)?;
    let header = frame.header(&mut resources, viewer)?;
    let body = crate::phui::views::two_column_with_footer(
        &mut resources,
        &["project-view-home", "project-view-people-home"],
        "",
        "",
        &header,
        &footer,
    );
    let page = frame.page(
        format!("Recent Commits \u{b7} {}", frame.user.user_name),
        ("Commits", Some("Recent Commits")),
        crate::people_search::navigation(viewer.user.is_admin),
    );
    let config = state.config();
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}

pub(crate) async fn revisions<S: WebState>(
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
        return Err(PageError::Fallback("a query string"));
    }
    viewer.require_application(state, PEOPLE.class).await?;
    let user = phab_auth::user::load_user_by_id(state.database(), id)
        .await?
        .ok_or(PageError::NotFound)?;
    viewer
        .require_application(state, "PhabricatorDifferentialApplication")
        .await?;
    let frame = ProfileFrame::load(state, viewer, user).await?;
    let revisions =
        crate::people::authored_revisions(state, &viewer.user.viewer(), &frame.user.phid).await?;
    let list = crate::revision_list::RevisionList::load(state, viewer, revisions)
        .await?
        .with_no_data("No recent revisions.");
    let chrome = Chrome::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    // `buildProfileHeader()`, then `newNavigation()`'s picture item.
    resources.require("project-view-css");
    resources.require("people-picture-menu-item-css");
    // The footer renders before the header.
    let mut list_box = ObjectBox::new();
    list_box.header_text = Some("Recent Revisions".to_owned());
    list_box.background = Some("phui-box-blue-property".to_owned());
    let chrome_ref = &chrome;
    list_box.children =
        Box::new(move |resources: &mut Resources| list.render(resources, chrome_ref));
    let footer = list_box.render(&mut resources);
    let header = frame.header(&mut resources, viewer)?;
    let body = crate::phui::views::two_column_with_footer(
        &mut resources,
        &["project-view-home", "project-view-people-home"],
        "",
        "",
        &header,
        &footer,
    );
    let page = frame.page(
        format!("Recent Revisions \u{b7} {}", frame.user.user_name),
        ("Revisions", Some("Recent Revisions")),
        crate::people_search::navigation(viewer.user.is_admin),
    );
    let config = state.config();
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}

/// `GET /people/editprofile/<id>/` in the Phabricator style
/// (`PhabricatorPeopleProfileEditController`), for a viewer who may edit
/// the user: the form of the custom fields (Real Name, Title, Icon,
/// Blurb), with the profile menu's "Manage" item selected. The caller
/// checks the policy and leaves a read-only Real Name to PHP.
pub(crate) async fn edit_profile_form<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    user: phab_auth::User,
) -> Result<Response, PageError> {
    use crate::phui::form::Control;

    let config = state.config();
    let frame = ProfileFrame::load(state, viewer, user).await?;
    let user = &frame.user;
    let profile = &frame.user_profile;
    let chunk_threshold = phab_app_files::storage::Engines::from_config(config)
        .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?
        .chunk_threshold();
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    // `newNavigation()`: the picture item.
    resources.require("people-picture-menu-item-css");
    let id = user.id;
    let done = format!("/people/manage/{id}/");
    let display = profile
        .icon_class()
        .zip(profile::icon_name(&profile.icon))
        .map(|(icon, name)| (icon.to_owned(), name.to_owned()));
    let controls = vec![
        Control::Text {
            label: "Real Name".to_owned(),
            name: "user:realname".to_owned(),
            value: Some(user.real_name.clone()),
            placeholder: None,
        },
        Control::Text {
            label: "Title".to_owned(),
            name: "user:title".to_owned(),
            value: Some(profile.title.clone()),
            placeholder: None,
        },
        Control::IconSet {
            label: "Icon".to_owned(),
            name: "user:icon".to_owned(),
            value: profile.icon.clone(),
            display,
            select_uri: "/file/iconset/people/select/".to_owned(),
            button_text: "Choose Icon...".to_owned(),
        },
        Control::Remarkup {
            label: "Blurb".to_owned(),
            name: "user:blurb".to_owned(),
            value: profile.blurb.clone(),
            required: false,
            chunk_threshold,
        },
        Control::SubmitCancel {
            value: "Save Profile".to_owned(),
            cancel_uri: done,
        },
    ];
    // The note, then the form's box: `PHUITwoColumnView` renders its
    // footer after its header.
    let note = config.allow_public().then(|| {
        info_view(
            &mut resources,
            "warning",
            None,
            "Information on user profiles on this install is publicly visible.",
        )
    });
    let mut form_box = ObjectBox::new();
    form_box.header = Some(Header::new("Profile"));
    form_box.background = Some("phui-box-blue-property".to_owned());
    let user_name = viewer.user.user_name.clone();
    let csrf = viewer.csrf_token.clone();
    form_box.children = Box::new(move |resources: &mut Resources| {
        crate::phui::form::form_view_with(resources, &csrf, &user_name, None, &[], &controls)
    });
    let form_box = form_box.render(&mut resources);
    let full_name = if user.real_name.is_empty() {
        user.user_name.clone()
    } else {
        format!("{} ({})", user.user_name, user.real_name)
    };
    let header = Header {
        icon: Some("fa-pencil".to_owned()),
        ..Header::new(format!("Edit Profile: {full_name}"))
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column_footer(
        &mut resources,
        &header,
        &format!("{}{form_box}", note.unwrap_or_default()),
    );
    let page = frame.page(
        "Edit Profile".to_owned(),
        ("Manage", Some("Edit Profile")),
        crate::people_search::navigation_for(viewer),
    );
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}
