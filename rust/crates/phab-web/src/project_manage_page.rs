//! A project's "Manage" page in the Phabricator style
//! (`PhabricatorProjectManageController`), which `/project/view/<id>/` and
//! `/tag/<slug>/` show too when the project's menu has no default item
//! (`PhabricatorProjectViewController`): the "Project History" header,
//! the "Details" box ("Looks Like", hashtags and Mozilla's review queue),
//! the timeline, the curtain and the project's profile menu.
//!
//! The timeline draws the creation, renames, icon and color transactions,
//! hashtags, the status and the membership lock, the default picture
//! chosen again, the description (with its "Show Details" link), the
//! policies (global ones, and projects the viewer sees) and the member and
//! watcher edges, grouped as `groupDisplayTransactions()` groups them.
//!
//! Left to PHP (`421`): timelines with other transactions (pictures,
//! parents, milestones, comments...), other policies, archived projects, view
//! policies other than "All Users", "Public" and projects the viewer
//! sees, menus whose default item isn't the profile or this
//! page, and what [`crate::project_profile::ProjectMenu`] and
//! [`crate::object_curtain`] refuse.

use axum::http::HeaderMap;
use axum::response::Response;
use std::collections::HashMap;

use phab_app_dashboard::menu::Mode;
use phab_app_differential::storage as differential;
use phab_app_harbormaster::web::{Transaction, TransactionTable};
use phab_app_project::{Project, policy, storage};
use phab_core::{Phid, PhidType};
use phab_policy::Capability;
use serde_json::{Value, json};

use crate::diff_html::escape;
use crate::error::PageError;
use crate::herald::rule_page::{Piece, Shown};
use crate::page_handles::PageHandles;
use crate::phui::page::{self, Chrome};
use crate::phui::timeline::{self, Event};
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
/// (`PhabricatorProjectSubprojectsController`): the lists of the
/// subprojects and milestones the viewer sees, the curtain of the actions
/// which create them (without the extensions of an object's curtain),
/// and for a milestone the notice that it has neither.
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
    // `supportsSubprojects()`, `supportsMilestones()`: not for milestones.
    let allows_children = !project.is_milestone();
    let (subprojects, milestones) = if allows_children {
        let children = storage::load_children(database, &project.phid).await?;
        let (milestones, subprojects): (Vec<_>, Vec<_>) =
            children.into_iter().partition(Project::is_milestone);
        // Subprojects by name, as `load_children()` has them; milestones
        // by number then ID, the newest first.
        let subprojects = crate::project_profile::visible_list(state, viewer, subprojects).await?;
        let mut milestones =
            crate::project_profile::visible_list(state, viewer, milestones).await?;
        milestones
            .sort_by_key(|milestone| std::cmp::Reverse((milestone.milestone_number, milestone.id)));
        (subprojects, milestones)
    } else {
        (Vec::new(), Vec::new())
    };
    let subproject_items =
        crate::project_profile::project_list_items(state, viewer, &subprojects).await?;
    let milestone_items =
        crate::project_profile::project_list_items(state, viewer, &milestones).await?;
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
    let can_child = can_create && can_edit && allows_children;
    let subproject_action = if can_child && subprojects.is_empty() {
        Action {
            icon: Some("fa-plus".to_owned()),
            workflow: true,
            ..Action::link("Create Subproject", format!("/project/warning/{id}/"))
        }
    } else {
        Action {
            icon: Some("fa-plus".to_owned()),
            disabled: !can_child,
            workflow: !can_child,
            ..Action::link("Create Subproject", format!("/project/edit/?parent={id}"))
        }
    };
    let milestone_text = if allows_children && !milestones.is_empty() {
        "Create Next Milestone"
    } else {
        "Create Milestone"
    };
    let actions = vec![
        subproject_action,
        Action {
            icon: Some("fa-plus".to_owned()),
            disabled: !can_child,
            workflow: !can_child,
            ..Action::link(milestone_text, format!("/project/edit/?milestone={id}"))
        },
    ];
    let panels = if allows_children {
        [
            (
                "Subprojects".to_owned(),
                if subprojects.is_empty() {
                    "Subprojects can be created for this project."
                } else {
                    "This project has subprojects."
                }
                .to_owned(),
            ),
            (
                "Milestones".to_owned(),
                if milestones.is_empty() {
                    "Milestones can be created for this project."
                } else {
                    "This project has milestones."
                }
                .to_owned(),
            ),
        ]
    } else {
        [
            (
                "Subprojects".to_owned(),
                "This project is a milestone, and milestones may not have subprojects.".to_owned(),
            ),
            (
                "Milestones".to_owned(),
                "This project is already a milestone, and milestones may not have their own \
                 milestones."
                    .to_owned(),
            ),
        ]
    };
    let name = project.name.clone();
    // The controller's, then the page's.
    resources.require("project-view-css");
    // `PHUITwoColumnView`: the main column, the curtain, then the header.
    let mut main = String::new();
    if allows_children {
        for (kind, no_data, items) in [
            (
                "Subprojects",
                "This project has no subprojects.",
                subproject_items,
            ),
            (
                "Milestones",
                "This project has no milestones.",
                milestone_items,
            ),
        ] {
            let mut list_box = ObjectBox::new();
            list_box.header_text = Some(format!("{name} {kind}"));
            list_box.background = Some("phui-box-blue-property".to_owned());
            list_box.children = Box::new(move |resources: &mut Resources| {
                crate::phui::views::ObjectList {
                    items,
                    no_data: Some(no_data.to_owned()),
                    ..crate::phui::views::ObjectList::default()
                }
                .render(resources)
            });
            main.push_str(&list_box.render(&mut resources));
        }
    } else {
        main.push_str(&crate::phui::layout::info_view_icon(
            &mut resources,
            "notice",
            None,
            Some("Milestone projects do not support subprojects or milestones."),
        ));
    }
    let side = crate::phui::views::curtain(&mut resources, &action_list_id, &actions, &panels);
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

/// The project's timeline (`buildTransactionTimeline()`): the
/// transactions the viewer sees, but those `shouldHide()` hides, their
/// policies' links, their handles and their authors' pictures, loaded
/// before anything renders.
struct ProjectTimeline {
    transactions: Vec<Transaction>,
    /// `renderPolicyName()` of each policy the titles name.
    policies: HashMap<String, String>,
    handles: PageHandles,
    images: HashMap<Phid, (String, String)>,
    config: phab_core::Config,
}

impl ProjectTimeline {
    async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        project: &phab_app_project::Project,
    ) -> Result<Self, PageError> {
        let scope = crate::harbormaster::Scope::new(state, viewer);
        let all = phab_app_harbormaster::web::transactions(
            state.database(),
            TransactionTable::Project,
            &project.phid,
        )
        .await?;
        let transactions =
            crate::herald::rule_page::visible_transactions(state, &scope, &all).await?;
        let mut policies = HashMap::new();
        let mut phids: Vec<Phid> = Vec::new();
        for transaction in transactions.iter().filter(|transaction| !hide(transaction)) {
            if !phids.contains(&transaction.author_phid) {
                phids.push(transaction.author_phid.clone());
            }
            let kind = transaction.transaction_type.as_str();
            if crate::project_manage::is_policy(kind) {
                for value in [&transaction.old_value, &transaction.new_value] {
                    if let Some(policy) = value.as_str()
                        && !policies.contains_key(policy)
                        && let Some(html) = policy_link(state, viewer, policy).await?
                    {
                        policies.insert(policy.to_owned(), html);
                    }
                }
            }
            if kind == "core:edge" {
                for value in [&transaction.old_value, &transaction.new_value] {
                    for phid in crate::project_manage::edge_phids(value)
                        .into_iter()
                        .flatten()
                    {
                        let phid = Phid::new(phid);
                        if !phids.contains(&phid) {
                            phids.push(phid);
                        }
                    }
                }
            }
        }
        let mut timeline = Self {
            transactions,
            policies,
            handles: PageHandles::default(),
            images: HashMap::new(),
            config: state.config().clone(),
        };
        // The titles are checked before anything else loads.
        let groups = timeline.groups()?;
        let authors: Vec<Phid> = groups
            .iter()
            .flatten()
            .map(|item| item.transaction.author_phid.clone())
            .fold(Vec::new(), |mut authors, phid| {
                if !authors.contains(&phid) {
                    authors.push(phid);
                }
                authors
            });
        drop(groups);
        timeline.handles = PageHandles::load(state, viewer, &phids).await?;
        timeline.images = crate::herald::rule_page::author_images(state, &authors).await?;
        Ok(timeline)
    }

    fn groups(&self) -> Result<Vec<Vec<Shown<'_>>>, PageError> {
        crate::herald::rule_page::group_shown(&self.transactions, hide, |transaction| {
            title(transaction, &self.policies, &self.config)
        })
    }

    /// The events, as `buildEvents()` renders their titles.
    fn events(&self, resources: &mut Resources) -> Result<Vec<Event>, PageError> {
        let groups = self.groups()?;
        crate::herald::rule_page::build_events(resources, &self.handles, &groups, &self.images)
    }
}

/// `shouldHide()` of a project transaction.
fn hide(transaction: &Transaction) -> bool {
    crate::project_manage::should_hide(&phab_app_dashboard::storage::Transaction {
        id: transaction.id,
        phid: transaction.phid.clone(),
        author_phid: transaction.author_phid.clone(),
        view_policy: transaction.view_policy.clone(),
        edit_policy: transaction.edit_policy.clone(),
        comment_phid: transaction.comment_phid.clone(),
        transaction_type: transaction.transaction_type.clone(),
        old_value: transaction.old_value.clone(),
        new_value: transaction.new_value.clone(),
        metadata: transaction.metadata.clone(),
        content_source: transaction.content_source.clone(),
        date_created: transaction.date_created,
    })
}

/// `renderPolicyName()` in HTML (`PhabricatorPolicyRef::newTransactionLink()`):
/// a global policy's name, or a project's link with " (Project)" when the
/// viewer sees the project; `None` for the others (users, custom and
/// object policies, projects the viewer can't see), which are PHP's.
pub(crate) async fn policy_link<S: WebState>(
    state: &S,
    viewer: &WebUser,
    policy: &str,
) -> Result<Option<String>, PageError> {
    let global = match policy {
        "public" => Some("Public (No Login Required)"),
        "users" => Some("All Users"),
        "admin" => Some("Administrators"),
        "no-one" => Some("No One"),
        _ => None,
    };
    if let Some(name) = global {
        return Ok(Some(escape(name)));
    }
    let phid = Phid::new(policy);
    if phid.phid_type() != PhidType::PROJECT {
        return Ok(None);
    }
    let database = state.database();
    let Some(found) = storage::load_by_phid(database, std::slice::from_ref(&phid))
        .await?
        .into_iter()
        .next()
    else {
        return Ok(None);
    };
    if found.is_milestone() || found.parent_phid.is_some() {
        return Ok(None);
    }
    let visible = policy::has_capability(
        database,
        state.config(),
        &viewer.user.viewer(),
        &found,
        Capability::VIEW,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    if !visible {
        return Ok(None);
    }
    Ok(Some(format!(
        "<a href=\"{}\">{}</a> (Project)",
        escape(&found.uri()),
        escape(&found.name)
    )))
}

/// The icon of a project icon (`getIconIcon()`), among those of the
/// default icon set.
fn project_icon(icon: &str) -> Option<&'static str> {
    [
        "fa-briefcase",
        "fa-tags",
        "fa-lock",
        "fa-users",
        "fa-folder",
        "fa-calendar",
        "fa-flag-checkered",
        "fa-truck",
        "fa-bug",
        "fa-trash-o",
        "fa-umbrella",
        "fa-envelope",
        "fa-building",
        "fa-cloud",
        "fa-credit-card",
        "fa-flask",
        "fa-map-marker",
    ]
    .into_iter()
    .find(|known| *known == icon)
}

/// `getTitle()` of a project transaction (`PhabricatorProjectTransaction`,
/// which renders its author's link first and throws it away, then the
/// title of its type), with its icon and color: the creation, renames,
/// the icon and the color, hashtags, the status, the membership lock, the
/// default picture chosen again, the description, the policies and the
/// member and watcher edges. The others are PHP's.
fn title(
    transaction: &Transaction,
    policies: &HashMap<String, String>,
    config: &phab_core::Config,
) -> Result<(&'static str, Option<&'static str>, Vec<Piece>), PageError> {
    let unusual = || PageError::Fallback("an unusual project transaction");
    let author = transaction.author_phid.clone();
    let mut pieces = vec![Piece::Discard(author.clone()), Piece::Link(author)];
    let html = |text: &str| Piece::Html(text.to_owned());
    // `renderValue()`.
    let value = |text: &str| {
        Piece::Html(format!(
            "<span class=\"phui-timeline-value\">{}</span>",
            escape(text)
        ))
    };
    let text = |value: &Value| value.as_str().map(str::to_owned).ok_or_else(unusual);
    let (old, new) = (&transaction.old_value, &transaction.new_value);
    let kind = transaction.transaction_type.as_str();
    let icon = match kind {
        "core:create" => {
            pieces.push(html(" created this project."));
            "fa-pencil"
        }
        "project:icon" => {
            let key = text(new)?;
            let icon = phab_app_project::web::icon_icon(config, &key)
                .and_then(|icon| project_icon(&icon))
                .ok_or(PageError::Fallback("unusual project icons"))?;
            pieces.push(html(" set this project's icon to "));
            pieces.push(value(&phab_app_project::web::icon_label(config, &key)));
            pieces.push(html("."));
            icon
        }
        "project:color" => {
            pieces.push(html(" set this project's color to "));
            pieces.push(value(crate::project_manage::shade_name(&text(new)?)));
            pieces.push(html("."));
            "fa-pencil"
        }
        _ if crate::project_manage::is_policy(kind) => {
            pieces.push(policy_title(transaction, policies)?);
            "fa-lock"
        }
        "core:edge" => {
            edge_title(transaction, &mut pieces)?;
            "fa-link"
        }
        // `PhabricatorProjectNameTransaction`.
        "project:name" if old.is_null() => {
            pieces.push(html(" created this project."));
            "fa-pencil"
        }
        "project:name" => {
            pieces.push(html(" renamed this project from "));
            pieces.push(value(&text(old)?));
            pieces.push(html(" to "));
            pieces.push(value(&text(new)?));
            pieces.push(html("."));
            "fa-pencil"
        }
        "project:slugs" => {
            slugs_title(old, new, &mut pieces)?;
            "fa-tag"
        }
        // `PhabricatorProjectStatusTransaction`: `$old == 0`.
        "project:status" => {
            return Ok(if crate::project_manage::was_active(old)? {
                pieces.push(html(" archived this project."));
                ("fa-ban", Some("red"), pieces)
            } else {
                pieces.push(html(" activated this project."));
                ("fa-check", Some("green"), pieces)
            });
        }
        "project:locked" if phab_core::php::is_truthy(new) => {
            pieces.push(html(" locked this project's membership."));
            "fa-lock"
        }
        "project:locked" => {
            pieces.push(html(" unlocked this project's membership."));
            "fa-unlock"
        }
        // The default picture chosen again; the pictures' handles stay
        // PHP's.
        "project:image" if phab_core::php::is_truthy(old) && !phab_core::php::is_truthy(new) => {
            pieces.push(html(" removed this project's image."));
            "fa-photo"
        }
        // The description field (`PhabricatorStandardCustomFieldRemarkup`),
        // with its change details' link.
        "core:customfield"
            if transaction
                .metadata
                .get("customfield:key")
                .and_then(Value::as_str)
                == Some(crate::project_manage::DESCRIPTION) =>
        {
            pieces.push(html(" edited Description."));
            pieces.push(Piece::Html(format!(
                " <a href=\"/transactions/detail/{}/\" data-sigil=\"workflow\">(Show Details)</a>",
                escape(transaction.phid.as_str())
            )));
            "fa-pencil"
        }
        _ => return Err(PageError::Fallback("a project transaction not ported")),
    };
    Ok((icon, None, pieces))
}

/// The title of a policy transaction, after its author.
fn policy_title(
    transaction: &Transaction,
    policies: &HashMap<String, String>,
) -> Result<Piece, PageError> {
    let what = match transaction.transaction_type.as_str() {
        "core:view-policy" => "visibility",
        "core:edit-policy" => "edit policy",
        _ => "join policy",
    };
    let link = |value: &Value| -> Result<String, PageError> {
        value
            .as_str()
            .and_then(|policy| policies.get(policy))
            .cloned()
            .ok_or(PageError::Fallback("policies Rust can't describe"))
    };
    let (old, new) = (&transaction.old_value, &transaction.new_value);
    Ok(Piece::Html(if transaction.metadata_flag("core.create") {
        format!(" created this object with {what} \"{}\".", link(new)?)
    } else {
        format!(
            " changed the {what} from \"{}\" to \"{}\".",
            link(old)?,
            link(new)?
        )
    }))
}

/// The title of a hashtag transaction, after its author
/// (`PhabricatorProjectSlugsTransaction`, with the translations of
/// `PhabricatorUSEnglishTranslation`).
fn slugs_title(old: &Value, new: &Value, pieces: &mut Vec<Piece>) -> Result<(), PageError> {
    let (Some(old), Some(new)) = (
        crate::project_manage::strings(old),
        crate::project_manage::strings(new),
    ) else {
        return Err(PageError::Fallback("an unusual project transaction"));
    };
    let added = crate::project_manage::minus(&new, &old);
    let removed = crate::project_manage::minus(&old, &new);
    // `renderValueList()` of the hashtags.
    let list = |tags: &[String]| {
        tags.iter()
            .map(|tag| {
                format!(
                    "<span class=\"phui-timeline-value\">{}</span>",
                    escape(&format!("#{tag}"))
                )
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let text = match (added.is_empty(), removed.is_empty()) {
        (false, false) => format!(
            " changed project hashtags, added {}; removed {}.",
            list(&added),
            list(&removed)
        ),
        (false, true) if added.len() == 1 => format!(" added a hashtag: {}.", list(&added)),
        (false, true) => format!(" added hashtags: {}.", list(&added)),
        (true, false) if removed.len() == 1 => {
            format!(" removed a hashtag: {}.", list(&removed))
        }
        (true, false) => format!(" removed hashtags: {}.", list(&removed)),
        (true, true) => return Err(PageError::Fallback("an empty list transaction")),
    };
    pieces.push(Piece::Html(text));
    Ok(())
}

/// The title of a member or watcher edge transaction, after its author:
/// the edge type's strings, with the plurals of
/// `PhabricatorUSEnglishTranslation` (none for the edits).
fn edge_title(transaction: &Transaction, pieces: &mut Vec<Piece>) -> Result<(), PageError> {
    let html = |text: &str| Piece::Html(text.to_owned());
    let (old, new) = (&transaction.old_value, &transaction.new_value);
    let noun = match edge_type(transaction) {
        Some(phab_db::edges::PROJECT_HAS_MEMBER) => ("member", "members"),
        Some(crate::project_manage::WATCHER) => ("watcher", "watchers"),
        _ => return Err(PageError::Fallback("a project edge not ported")),
    };
    let (Some(old), Some(new)) = (
        crate::project_manage::edge_phids(old),
        crate::project_manage::edge_phids(new),
    ) else {
        return Err(PageError::Fallback("an unusual project transaction"));
    };
    let added = crate::project_manage::minus(&new, &old);
    let removed = crate::project_manage::minus(&old, &new);
    // `renderHandleList()`: the links, comma-separated.
    let list = |pieces: &mut Vec<Piece>, phids: &[String]| {
        for (index, phid) in phids.iter().enumerate() {
            if index > 0 {
                pieces.push(html(", "));
            }
            pieces.push(Piece::Link(Phid::new(phid.as_str())));
        }
    };
    let count = |list: &[String], (one, many): (&str, &str)| {
        if list.len() == 1 {
            format!("a {one}")
        } else {
            many.to_owned()
        }
    };
    match (added.is_empty(), removed.is_empty()) {
        (false, true) => {
            pieces.push(Piece::Html(format!(" added {}: ", count(&added, noun))));
            list(pieces, &added);
        }
        (true, false) => {
            pieces.push(Piece::Html(format!(" removed {}: ", count(&removed, noun))));
            list(pieces, &removed);
        }
        (false, false) => {
            pieces.push(Piece::Html(format!(
                " edited {}(s), added {}: ",
                noun.0,
                added.len()
            )));
            list(pieces, &added);
            pieces.push(Piece::Html(format!("; removed {}: ", removed.len())));
            list(pieces, &removed);
        }
        (true, true) => return Err(PageError::Fallback("an empty edge transaction")),
    }
    pieces.push(html("."));
    Ok(())
}

/// The edge type of an edge transaction (`head()` of its metadata).
fn edge_type(transaction: &Transaction) -> Option<i64> {
    let int = |value: &Value| match value {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => text.parse().ok(),
        _ => None,
    };
    match transaction.metadata.get("edge:type") {
        Some(Value::Array(items)) => items.first().and_then(int),
        Some(value) => int(value),
        None => None,
    }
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
    // A milestone has its parent's policies, name and color.
    let owner = crate::project_profile::member_source(project, menu.parent());
    let view_policy = crate::project_profile::project_policy(state, viewer, &owner.view_policy)
        .await?
        .ok_or(PageError::Fallback("view policies Rust can't describe"))?;
    let display_name = project.display_name(menu.parent());
    // The handle's tag color, `getDisplayColor()`: a milestone of an
    // archived parent is "disabled".
    let display_color = crate::project_picture::display_color(project, menu.parent()).to_owned();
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
    let project_timeline = ProjectTimeline::load(state, viewer, project).await?;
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
        name: display_name,
        icon: Some(icon),
        color: Some(display_color),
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
    // `buildEvents()`: the titles render first.
    let events = project_timeline.events(&mut resources)?;
    main.push_str(&timeline::render(
        &mut resources,
        &chrome,
        &events,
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
    let mut page = menu.page("Manage", menu.crumbs("Manage"));
    // `setTitle(array($project->getDisplayName(), ...))`.
    page.title = format!(
        "{} \u{b7} Manage",
        menu.project().display_name(menu.parent())
    );
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}
