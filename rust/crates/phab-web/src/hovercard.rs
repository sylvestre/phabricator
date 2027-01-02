//! `/search/hovercard/` (`PhabricatorSearchHovercardController`): the
//! hovercards PHP's pages load as the pointer rests on a link, byte for
//! byte as PHP's `AphrontAjaxResponse` sends them, with the markup of
//! `PHUIHovercardView`, the Javelin metadata and behaviors its links need
//! and the URIs of the resources it requires ([`crate::celerity`]).
//!
//! Ported: the cards of users (`PeopleHovercardEngineExtension`, a
//! `PhabricatorUserCardView`), of revisions the viewer can see
//! (`DifferentialHovercardEngineExtension`: author, reviewers and the
//! summary) and of projects the viewer can see
//! (`PhabricatorProjectHovercardEngineExtension`, a
//! `PhabricatorProjectCardView`: the name, the icon's tag, the status, the
//! view policy and the profile image) and of commits the viewer can see
//! (`DiffusionHovercardEngineExtension`, [`crate::diffusion::hovercard`]),
//! in English, for viewers whose
//! settings PHP's default resources serve.
//!
//! Left to PHP (`421`): requests which aren't Ajax (PHP's page of cards),
//! object names (`names`), cards with a context object (whose exiled
//! viewers PHP marks), other objects, hidden or unknown ones, users who
//! are away or whose availability comes from calendar events, cached
//! profile images PHP must rebuild, profile icons PHP doesn't know,
//! reviewers and authors which aren't users and projects the viewer can
//! see (disabled users and users who can't be reached are Rust's, with
//! their availability), projects
//! whose view policy isn't "All Users" or whose icon PHP doesn't know,
//! installs
//! with Spaces, developer mode or translation overrides, viewers with
//! another language, postprocessor or an unknown time zone, and a map of
//! resources Rust can't read.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{RawQuery, State};
use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_differential::storage::{self, Revision};
use phab_app_people::profile::{self, UserProfile};
use phab_auth::User;
use phab_core::{Phid, PhidType, php};
use serde_json::{Map, Value, json};

use crate::celerity::{self, Resources};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::{datasource, harbormaster, system};

/// `PhutilUTF8StringTruncator`'s limit of the revision summary.
const SUMMARY_GLYPHS: usize = 120;

/// `phutil_date_format()`'s window around now for dates without a year.
const RECENT: i64 = 30 * 24 * 60 * 60;

fn internal(error: impl std::error::Error + Send + Sync + 'static) -> PageError {
    PageError::Internal(Box::new(error))
}

/// A card asked for: its key in `cards`, its object and its context
/// object (`contextPHID`, when truthy).
#[derive(Debug, PartialEq, Eq)]
struct Card {
    key: String,
    phid: Phid,
    context: Option<Phid>,
}

/// `getJSONMap('cards')`: the cards, in order, as `{"objectPHID": ...}`
/// maps.
fn parse_cards(text: Option<&str>) -> Result<Vec<Card>, PageError> {
    let unusual = PageError::Fallback("unusual hovercard requests");
    let Some(text) = text.filter(|text| !text.is_empty()) else {
        return Ok(Vec::new());
    };
    let entries: Vec<(String, Value)> = match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(map)) => map.into_iter().collect(),
        Ok(Value::Array(list)) => list
            .into_iter()
            .enumerate()
            .map(|(index, card)| (index.to_string(), card))
            .collect(),
        _ => return Err(unusual),
    };
    let mut cards = Vec::new();
    for (key, card) in entries {
        let Value::Object(card) = card else {
            return Err(unusual);
        };
        let context = match card.get("contextPHID") {
            Some(Value::String(context)) if php::is_truthy(&Value::String(context.clone())) => {
                Some(Phid::new(context.as_str()))
            }
            Some(other) if php::is_truthy(other) => {
                return Err(PageError::Fallback("hovercards with a context object"));
            }
            _ => None,
        };
        if card
            .keys()
            .any(|key| key != "objectPHID" && key != "contextPHID")
        {
            return Err(unusual);
        }
        let Some(Value::String(phid)) = card.get("objectPHID") else {
            return Err(unusual);
        };
        cards.push(Card {
            key,
            phid: Phid::new(phid.as_str()),
            context,
        });
    }
    Ok(cards)
}

/// Whether `json_encode()` writes the keys as a list: PHP's arrays keyed
/// `0..n` in order (JSON keys which are integers become integers).
fn is_list(keys: &[&str]) -> bool {
    keys.iter()
        .enumerate()
        .all(|(index, key)| *key == index.to_string())
}

/// `(int)$_REQUEST['__metablock__']`, for plain numbers.
pub(crate) fn metadata_block(value: Option<&String>) -> Result<i64, PageError> {
    match value {
        None => Ok(0),
        Some(text) if !text.is_empty() && text.len() < 10 => text
            .bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| text.parse().ok())
            .flatten()
            .ok_or(PageError::Fallback("unusual metadata blocks")),
        Some(_) => Err(PageError::Fallback("unusual metadata blocks")),
    }
}

/// `getUserSetting()`: the viewer's value, else the global default's,
/// else `None` for the builtin default.
pub(crate) fn setting(
    user: &phab_app_settings::preferences::Preferences,
    global: Option<&Map<String, Value>>,
    key: &str,
) -> Option<Value> {
    let found = user.get(key);
    if !found.is_null() {
        return Some(found.clone());
    }
    global
        .and_then(|global| global.get(key))
        .filter(|value| !value.is_null())
        .cloned()
}

/// The viewer's time zone, when the cards render as PHP's defaults do:
/// English, the default postprocessor.
pub(crate) async fn viewer_time_zone<S: WebState>(
    state: &S,
    viewer: &WebUser,
) -> Result<jiff::tz::TimeZone, PageError> {
    let config = state.config();
    if config
        .value("phabricator.developer-mode")
        .is_some_and(php::is_truthy)
        || config
            .value("translation.override")
            .is_some_and(php::is_truthy)
    {
        return Err(PageError::Fallback(
            "developer mode and translation overrides",
        ));
    }
    let database = state.database();
    let user = phab_app_settings::preferences::load(database, &viewer.user.phid)
        .await
        .map_err(internal)?;
    let global = phab_app_settings::preferences::load_global(database)
        .await
        .map_err(internal)?;
    let value = |key| setting(&user, global.as_ref(), key);
    if value("translation").is_some_and(|value| value != "en_US") {
        return Err(PageError::Fallback("viewers with another language"));
    }
    if value("resource-postprocessor").is_some_and(|value| value != "default") {
        return Err(PageError::Fallback("viewers with another postprocessor"));
    }
    let name = match value("timezone") {
        None => phab_app_settings::setting::default_timezone(config),
        Some(Value::String(name)) => name,
        Some(_) => return Err(PageError::Fallback("unusual time zones")),
    };
    jiff::tz::TimeZone::get(&name).map_err(|_| PageError::Fallback("unusual time zones"))
}

/// `phabricator_date()` in English.
pub(crate) fn date(epoch: i64, zone: &jiff::tz::TimeZone, now: i64) -> Result<String, PageError> {
    if epoch == 0 {
        return Ok(String::new());
    }
    let format = if epoch < now + RECENT && epoch > now - RECENT {
        "%a, %b %-d"
    } else {
        "%b %-d %Y"
    };
    let timestamp = jiff::Timestamp::from_second(epoch).map_err(internal)?;
    Ok(timestamp
        .to_zoned(zone.clone())
        .strftime(format)
        .to_string())
}

/// `PHUIIconView` of a Font Awesome icon, with an added class.
pub(crate) fn icon_html(resources: &mut Resources, icon: &str, class: Option<&str>) -> String {
    resources.require("phui-icon-view-css");
    resources.require("phui-font-icon-base-css");
    resources.require("font-fontawesome");
    let meta = resources.add_metadata(json!([]));
    let classes = format!(
        "visual-only phui-icon-view phui-font-fa {icon} {}",
        class.unwrap_or_default()
    );
    format!(
        r#"<span class="{}" data-meta="{meta}" aria-hidden="true"></span>"#,
        escape(classes.trim_end())
    )
}

/// A shade `PHUITagView` with an icon.
fn tag_html(resources: &mut Resources, icon: &str, name: &str, color: Option<&str>) -> String {
    resources.require("phui-tag-view-css");
    let color = color
        .map(|color| format!(" phui-tag-{color}"))
        .unwrap_or_default();
    let icon = icon_html(resources, icon, None);
    format!(
        r#"<span class="phui-tag-view phui-tag-type-shade{color} phui-tag-shade phui-tag-icon-view "><span class="phui-tag-core ">{icon}{}</span></span>"#,
        escape(name)
    )
}

/// What a user's card shows.
struct UserFacts {
    user: User,
    date_created: i64,
    profile: UserProfile,
    image_uri: String,
}

/// `PhabricatorUserCardView` in its hovercard.
fn user_card(
    resources: &mut Resources,
    facts: &UserFacts,
    (zone, now, has_calendar): (&jiff::tz::TimeZone, i64, bool),
    is_exiled: bool,
) -> Result<String, PageError> {
    let user = &facts.user;
    resources.require("phui-hovercard-view-css");
    resources.require("project-card-view-css");
    let (tag_icon, tag_title, tag_color) = if user.is_disabled {
        ("fa-ban", "Disabled", Some("red"))
    } else if !user.is_approved {
        ("fa-ban", "Unapproved Account", Some("red"))
    } else if !user.is_email_verified {
        ("fa-envelope", "Email Not Verified", Some("violet"))
    } else if user.is_admin {
        ("fa-star", "Administrator", Some("indigo"))
    } else {
        let icon = facts
            .profile
            .icon_class()
            .ok_or(PageError::Fallback("profile icons PHP doesn't know"))?;
        (icon, facts.profile.display_title(), None)
    };
    // `addItem()`: the text, then the icon.
    let item = |resources: &mut Resources, icon: &str, text_html: &str| {
        let icon = icon_html(resources, icon, Some("project-card-item-icon"));
        format!(
            r#"<div class="project-card-item">{icon}<span class="project-card-item-text">{text_html}</span></div>"#
        )
    };
    let mut body = item(
        resources,
        "fa-user-plus",
        &escape(&date(facts.date_created, zone, now)?),
    );
    if has_calendar && !user.is_disabled {
        // `PHUIUserAvailabilityView` of an available user.
        body.push_str(&item(
            resources,
            "fa-calendar-o",
            r#"<div class="">Available</div>"#,
        ));
    }
    if is_exiled {
        // `addItem()` with the class `project-card-item-exiled`, before
        // its own.
        let icon = icon_html(
            resources,
            "fa-eye-slash red",
            Some("project-card-item-icon"),
        );
        body.push_str(r#"<div class="project-card-item-exiled project-card-item">"#);
        body.push_str(&icon);
        body.push_str(
            r#"<span class="project-card-item-text">This user can not see this object.</span></div>"#,
        );
    }
    let image_class = if user.is_disabled {
        "phui-image-disabled project-card-image"
    } else {
        "project-card-image"
    };
    let tag = tag_html(resources, tag_icon, tag_title, tag_color);
    let disabled = if user.is_disabled {
        " project-card-disabled"
    } else {
        ""
    };
    Ok(format!(
        concat!(
            r#"<div class="phui-hovercard-wrapper "><div class="project-card-view people-card-view{disabled} ">"#,
            r#"<div class="project-card-inner"><div class="project-card-header">"#,
            r#"<div class="project-card-name">{name}</div>"#,
            r#"<div class="project-card-username">@{username}</div>"#,
            r#"<div class="phui-header-subheader">{tag}</div>{body}</div>"#,
            r#"<a href="/p/{username}/" class="project-card-image-href">"#,
            r#"<img src="{image}" class="{image_class}" /></a></div></div></div>"#,
        ),
        disabled = disabled,
        name = escape(&user.real_name),
        username = escape(&user.user_name),
        tag = tag,
        body = body,
        image = escape(&facts.image_uri),
        image_class = image_class,
    ))
}

/// What a project's card shows.
struct ProjectFacts {
    project: phab_app_project::Project,
    /// `getDisplayName()`.
    name: String,
    /// The icon and its name (`getDisplayIconIcon()`, `getDisplayIconName()`).
    icon: (String, String),
    image_uri: String,
    /// The view policy's icon and short name (`renderPolicyProperty()`):
    /// a global policy's, or the project's of a project policy.
    policy: (String, String),
}

/// `PhabricatorProjectCardView` in its hovercard.
fn project_card(resources: &mut Resources, facts: &ProjectFacts) -> String {
    use crate::phui::TagView;
    use crate::phui::views::{Header, Tag};

    let project = &facts.project;
    resources.require("phui-hovercard-view-css");
    resources.require("project-card-view-css");
    // `PHUIHeaderView::setPolicyObject()`: the view policy's icon and name.
    let (policy_icon, policy_name) = &facts.policy;
    let (status_icon, status_color, status_name) = if project.is_archived() {
        ("fa-ban", "red", "Archived")
    } else {
        ("fa-check", "bluegrey", "Active")
    };
    let header = Header {
        text_tag: Some(Tag {
            name: facts.icon.1.clone(),
            icon: Some(facts.icon.0.clone()),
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
        policy: Some((
            project.phid.as_str().to_owned(),
            policy_icon.clone(),
            policy_name.clone(),
        )),
        image: Some((facts.image_uri.clone(), None)),
        ..Header::new(facts.name.clone())
    }
    .render(resources);
    format!(
        concat!(
            r#"<div class="phui-hovercard-wrapper "><div class="project-card-view project-card-{color} ">"#,
            r#"<div class="project-card-inner">{header}</div></div></div>"#,
        ),
        color = escape(&project.color),
        header = header,
    )
}

/// The projects of `phids` the viewer sees, with what their cards show;
/// PHP draws the others from their handles.
async fn load_projects<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phids: &[Phid],
) -> Result<HashMap<Phid, ProjectFacts>, PageError> {
    if phids.is_empty() {
        return Ok(HashMap::new());
    }
    if spaces_exist(state).await? {
        return Err(PageError::Fallback("project hovercards with Spaces"));
    }
    let database = state.database();
    let projects = phab_app_project::storage::load_by_phid(database, phids).await?;
    let (projects, graph) = phab_app_project::policy::visible_projects(
        database,
        state.config(),
        &viewer.user.viewer(),
        projects,
        state.now(),
    )
    .await
    .map_err(internal)?;
    let images = datasource::project_images(state, viewer, &projects).await?;
    let icons = phab_app_project::typeahead::Icons::load(state.config());
    let mut facts = HashMap::new();
    for project in &projects {
        let (Some(Value::String(icon)), Some(Value::String(icon_name))) =
            (icons.display_icon(project), icons.display_name(project))
        else {
            return Err(PageError::Fallback("project icons PHP doesn't know"));
        };
        let image_uri = images
            .get(&project.phid)
            .cloned()
            .ok_or(PageError::Fallback("a project image Rust can't find"))?;
        // A project policy names a project the viewer sees, with its icon,
        // as the profile's header does.
        let policy = crate::project_profile::project_policy(state, viewer, &project.view_policy)
            .await?
            .ok_or(PageError::Fallback("view policies Rust can't describe"))?;
        facts.insert(
            project.phid.clone(),
            ProjectFacts {
                name: project.display_name(graph.parent(project)),
                icon: (icon, icon_name),
                image_uri,
                policy: (policy.icon, policy.name),
                project: project.clone(),
            },
        );
    }
    Ok(facts)
}

/// The availability of a user's handle (`PhabricatorObjectHandle`'s
/// `AVAILABILITY_*`, as `PhabricatorPeopleUserPHIDType::loadHandles()`
/// sets it): disabled users, then users who can't be reached (not
/// approved, or whose address isn't verified: `!isResponsive()`). Users
/// who are away (`AVAILABILITY_NONE` and `AVAILABILITY_PARTIAL`, from
/// calendar events) stay PHP's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Availability {
    #[default]
    Full,
    /// `AVAILABILITY_NOEMAIL`.
    NoEmail,
    /// `AVAILABILITY_DISABLED`.
    Disabled,
}

impl Availability {
    /// The availability `loadHandles()` gives `user`, away aside.
    /// `isResponsive()` is `isUserActivated()` (which tests the address
    /// only when verification is required) and then
    /// `getIsEmailVerified()` whatever the configuration
    /// (`PhabricatorUser.php`): an enabled user with an unverified address
    /// is `no-email` on every install, as the seeded dave shows PHP's.
    pub(crate) fn of(user: &User) -> Self {
        if user.is_disabled {
            Self::Disabled
        } else if !user.is_approved || !user.is_email_verified {
            Self::NoEmail
        } else {
            Self::Full
        }
    }

    /// The handle's value, as its link's class names it
    /// (`handle-availability-<value>`), or `None` for a full one.
    pub(crate) fn value(self) -> Option<&'static str> {
        match self {
            Self::Full => None,
            Self::NoEmail => Some("no-email"),
            Self::Disabled => Some("disabled"),
        }
    }
}

/// A handle a revision card links to: a user or a project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Handle {
    pub(crate) phid: Phid,
    /// `getLinkName()`.
    pub(crate) name: String,
    pub(crate) uri: String,
    /// Archived projects and closed revisions.
    pub(crate) closed: bool,
    pub(crate) is_user: bool,
    /// A user's availability; [`Availability::Full`] for other objects.
    pub(crate) availability: Availability,
}

impl Handle {
    /// The classes of `renderLinkWithAttributes()`: the status, the
    /// availability, then the person's.
    pub(crate) fn classes(&self) -> String {
        let mut classes = String::from("phui-handle");
        if self.closed {
            classes.push_str(" handle-status-closed");
        }
        if let Some(availability) = self.availability.value() {
            classes.push_str(" handle-availability-");
            classes.push_str(availability);
        }
        if self.is_user {
            classes.push_str(" phui-link-person");
        }
        classes
    }

    /// The content of the link: the availability's circle (a bullet and
    /// a space) of a user who isn't fully available, then the escaped
    /// name.
    pub(crate) fn content(&self) -> String {
        let circle = if self.availability == Availability::Full {
            ""
        } else {
            "<span class=\"perfect-circle\">\u{2022}</span> "
        };
        format!("{circle}{}", escape(&self.name))
    }

    /// `renderLink()`: [`handle_link()`] without a hovercard.
    pub(crate) fn plain_link(&self) -> String {
        format!(
            r#"<a href="{}" class="{}">{}</a>"#,
            escape(&self.uri),
            self.classes(),
            self.content()
        )
    }
}

/// `PhabricatorObjectHandle::renderLink()`, or `renderHovercardLink()`.
pub(crate) fn handle_link(resources: &mut Resources, handle: &Handle, hovercard: bool) -> String {
    if !hovercard {
        return handle.plain_link();
    }
    resources.init_behavior("phui-hovercards");
    let meta =
        resources.add_metadata(json!({"hovercardSpec": {"objectPHID": handle.phid.as_str()}}));
    format!(
        r#"<a href="{}" class="{}" data-sigil="hovercard" data-meta="{meta}">{}</a>"#,
        escape(&handle.uri),
        handle.classes(),
        handle.content()
    )
}

/// What a revision's card shows.
struct RevisionFacts {
    revision: Revision,
    summary: String,
    /// `getReviewerPHIDs()`, resigned reviewers included, in the order
    /// `loadReviewers()` reads them.
    reviewers: Vec<Phid>,
}

/// `PHUIHovercardView` with the fields of
/// `DifferentialHovercardEngineExtension`.
fn revision_card(
    resources: &mut Resources,
    facts: &RevisionFacts,
    (handles, restricted): (&HashMap<Phid, Handle>, &[Phid]),
) -> Result<String, PageError> {
    let revision = &facts.revision;
    resources.require("phui-hovercard-view-css");
    let missing = || PageError::Fallback("authors and reviewers which aren't users or projects");
    let mut body: Vec<String> = Vec::new();
    // `if ($this->detail)`.
    if !revision.title.is_empty() && revision.title != "0" {
        body.push(format!(
            r#"<div class="phui-hovercard-body-header">{}</div>"#,
            escape(&revision.title)
        ));
    }
    let author = revision.author_phid.as_ref().ok_or_else(missing)?;
    let author = handle_link(resources, handles.get(author).ok_or_else(missing)?, false);
    body.push(format!(
        r#"<div class="phui-hovercard-body-item"><strong>Author</strong>: <span>{author}</span></div>"#
    ));
    let mut reviewers = Vec::new();
    for reviewer in &facts.reviewers {
        // A project the viewer can't see: its policy-filtered handle
        // (`PhabricatorHandleQuery` names it by its type).
        if restricted.contains(reviewer) {
            reviewers.push(crate::page_handles::restricted_link(
                resources,
                reviewer,
                "Restricted Project",
                true,
            ));
            continue;
        }
        let handle = handles.get(reviewer).ok_or_else(missing)?;
        reviewers.push(handle_link(resources, handle, true));
    }
    body.push(format!(
        r#"<div class="phui-hovercard-body-item"><strong>Reviewers</strong>: <span><span class="">{}</span></span></div>"#,
        reviewers.join(", ")
    ));
    if !facts.summary.is_empty() {
        let summary = phab_core::text::truncate(&facts.summary, None, Some(SUMMARY_GLYPHS));
        body.push(format!(
            r#"<div class="phui-hovercard-body-item"><strong>Summary</strong>: <span>{}</span></div>"#,
            escape(&summary)
        ));
    }
    // The header renders last, as the container does.
    resources.require("phui-header-view-css");
    Ok(format!(
        concat!(
            r#"<div class="phui-hovercard-wrapper "><div class="phui-hovercard-container grouped">"#,
            r#"<div class="phui-hovercard-head"><div class="phui-header-shell "><h1 class="phui-header-view">"#,
            r#"<div class="phui-header-row"><div class="phui-header-col2">"#,
            r#"<span class="phui-header-header">D{id}</span></div><div class="phui-header-col3"></div>"#,
            r#"</div></h1></div></div><div class="phui-hovercard-body grouped">{body}</div></div></div>"#,
        ),
        id = revision.id,
        body = body.concat(),
    ))
}

/// `canViewerUseQueryApplication()`: a handle of a project or repository
/// whose application (Projects, Diffusion) the viewer can't use loads
/// nothing in PHP, which names it "Unknown Object" whether it exists or
/// not; Rust would name it, or say "Restricted". Such handles are PHP's.
pub(crate) async fn check_handle_applications<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phids: &[Phid],
) -> Result<(), PageError> {
    for (kind, application) in [
        (PhidType::PROJECT, "PhabricatorProjectApplication"),
        (PhidType::REPOSITORY, "PhabricatorDiffusionApplication"),
    ] {
        if phids.iter().any(|phid| phid.phid_type() == kind)
            && !harbormaster::can_use(state, viewer, application).await?
        {
            return Err(PageError::Fallback(
                "handles of applications the viewer can't use",
            ));
        }
    }
    Ok(())
}

/// The handles of authors and reviewers which render as PHP's links: users
/// who can be reached and aren't away, and projects the viewer sees.
pub(crate) async fn load_handles<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phids: &[Phid],
) -> Result<HashMap<Phid, Handle>, PageError> {
    check_handle_applications(state, viewer, phids).await?;
    let database = state.database();
    let mut handles = HashMap::new();
    let (users, projects): (Vec<Phid>, Vec<Phid>) = phids
        .iter()
        .filter(|phid| matches!(phid.phid_type(), PhidType::USER | PhidType::PROJECT))
        .cloned()
        .partition(|phid| phid.phid_type() == PhidType::USER);
    let users = phab_auth::user::load_users_by_phid(database, &users).await?;
    let user_phids: Vec<Phid> = users.iter().map(|user| user.phid.clone()).collect();
    // `getAvailability()`: PHP marks disabled and unreachable users, as
    // Rust does, and away users, whose handles stay PHP's (any of them,
    // disabled ones included: their availability cache is PHP's to
    // rebuild).
    if phab_auth::user::any_away(database, &user_phids, state.now()).await? != Some(false) {
        return Err(PageError::Fallback("users who are away"));
    }
    for user in users {
        handles.insert(
            user.phid.clone(),
            Handle {
                phid: user.phid.clone(),
                uri: format!("/p/{}/", user.user_name),
                availability: Availability::of(&user),
                name: user.user_name,
                closed: false,
                is_user: true,
            },
        );
    }
    let projects = phab_app_project::storage::load_by_phid(database, &projects).await?;
    let (projects, graph) = phab_app_project::policy::visible_projects(
        database,
        state.config(),
        &viewer.user.viewer(),
        projects,
        state.now(),
    )
    .await
    .map_err(internal)?;
    for project in &projects {
        let uri = match project.primary_slug.as_deref() {
            Some(slug) if !slug.is_empty() => format!("/tag/{slug}/"),
            _ => format!("/project/view/{}/", project.id),
        };
        handles.insert(
            project.phid.clone(),
            Handle {
                phid: project.phid.clone(),
                name: project.display_name(graph.parent(project)),
                uri,
                closed: project.is_archived(),
                is_user: false,
                availability: crate::hovercard::Availability::Full,
            },
        );
    }
    Ok(handles)
}

/// The projects of `phids` which exist but which [`load_handles()`]
/// didn't load: those the viewer can't see. Projects which don't exist
/// are left out (their cards are PHP's).
async fn restricted_projects<S: WebState>(
    state: &S,
    phids: &[Phid],
    handles: &HashMap<Phid, Handle>,
) -> Result<Vec<Phid>, PageError> {
    let mut missing: Vec<Phid> = phids
        .iter()
        .filter(|phid| phid.phid_type() == PhidType::PROJECT && !handles.contains_key(*phid))
        .cloned()
        .collect();
    missing.sort();
    missing.dedup();
    if missing.is_empty() {
        return Ok(missing);
    }
    let existing = phab_app_harbormaster::web::existing(state.database(), &missing)
        .await?
        .unwrap_or_default();
    Ok(missing
        .into_iter()
        .filter(|phid| existing.contains(phid))
        .collect())
}

/// Whether Spaces exist, which PHP names in a revision card's header.
pub(crate) async fn spaces_exist<S: WebState>(state: &S) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} LIMIT 1",
        database.table("spaces", "spaces_namespace")
    );
    Ok(phab_db::sqlx::query(&sql)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some())
}

/// The users of the cards, with what their cards show.
async fn load_users<S: WebState>(
    state: &S,
    phids: &[Phid],
) -> Result<HashMap<Phid, UserFacts>, PageError> {
    let database = state.database();
    let mut found = HashMap::new();
    if phids.is_empty() {
        return Ok(found);
    }
    match phab_auth::user::any_away(database, phids, state.now()).await? {
        Some(false) => {}
        Some(true) => return Err(PageError::Fallback("users who are away")),
        None => return Err(PageError::Fallback("availability from calendar events")),
    }
    for user in phab_auth::user::load_users_by_phid(database, phids).await? {
        let image_uri = crate::profile_images::uri(database, state.config(), &user)
            .await?
            .ok_or(PageError::Fallback("profile images PHP must cache"))?;
        let date_created = profile::date_created(database, &user.phid)
            .await?
            .unwrap_or_default();
        let profile = profile::load_profile(database, &user.phid).await?;
        found.insert(
            user.phid.clone(),
            UserFacts {
                user,
                date_created,
                profile,
                image_uri,
            },
        );
    }
    Ok(found)
}

/// The revisions of the cards the viewer can see, with their summary.
async fn load_revisions<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phids: &[Phid],
) -> Result<HashMap<Phid, RevisionFacts>, PageError> {
    let database = state.database();
    let mut found = HashMap::new();
    if phids.is_empty() {
        return Ok(found);
    }
    if spaces_exist(state).await? {
        return Err(PageError::Fallback("revision hovercards with Spaces"));
    }
    let loaded = storage::load_revisions(database, phids).await?;
    let visible = storage::visible_revisions(
        database,
        state.config(),
        &viewer.user.viewer(),
        loaded,
        state.now(),
    )
    .await
    .map_err(internal)?;
    for revision in visible {
        let summary = phab_app_differential::details::load_details(database, &revision.phid)
            .await?
            .map(|details| details.summary)
            .unwrap_or_default();
        // `ORDER BY id ASC`.
        let sql = format!(
            "SELECT reviewerPHID FROM {} WHERE revisionPHID = ? ORDER BY id ASC",
            database.table("differential", "differential_reviewer")
        );
        let reviewers = phab_db::sqlx::query(&sql)
            .bind(revision.phid.as_str())
            .fetch_all(database.pool())
            .await
            .map_err(phab_db::DbError::from)?
            .iter()
            .map(|row| phab_db::rows::text(row, "reviewerPHID").map(Phid::new))
            .collect::<Result<_, _>>()?;
        found.insert(
            revision.phid.clone(),
            RevisionFacts {
                revision,
                summary,
                reviewers,
            },
        );
    }
    Ok(found)
}

/// The PHID types whose cards Rust draws: users, revisions and projects
/// (their extensions), the plain cards of applications, repositories,
/// files, diffs and Herald rules, and of commits the viewer can't see.
const GENERIC_TYPES: [PhidType; 10] = [
    PhidType::USER,
    PhidType::REVISION,
    PhidType::PROJECT,
    PhidType::APPLICATION,
    PhidType::REPOSITORY,
    PhidType::FILE,
    PhidType::DIFF,
    PhidType::HERALD_RULE,
    PhidType::COMMIT,
    IDENTITY,
];

/// `PhabricatorRepositoryIdentityPHIDType`.
const IDENTITY: PhidType = PhidType::new(*b"RIDT");

/// The keys of the user cards PHP marks as exiled
/// (`loadHandleViewCapabilities()`): their context object is a revision
/// the viewer sees (mentions in its comments) or a diff of one (the
/// reviewers of a revision page name its active diff), and the user can't
/// see the revision. Other contexts go to PHP.
async fn exiled_cards<S: WebState>(
    state: &S,
    viewer: &WebUser,
    cards: &[Card],
    users: &HashMap<Phid, UserFacts>,
) -> Result<std::collections::HashSet<String>, PageError> {
    let mut exiled = std::collections::HashSet::new();
    let mut contexts: Vec<Phid> = cards
        .iter()
        .filter_map(|card| card.context.clone())
        .collect();
    contexts.sort();
    contexts.dedup();
    if contexts.is_empty() {
        return Ok(exiled);
    }
    if contexts
        .iter()
        .any(|context| !matches!(context.phid_type(), PhidType::DIFF | PhidType::REVISION))
    {
        return Err(PageError::Fallback("hovercards with a context object"));
    }
    let database = state.database();
    let mut revisions: HashMap<Phid, Revision> = HashMap::new();
    // Revisions (the context of mentions in their comments): those the
    // viewer sees.
    let named: Vec<Phid> = contexts
        .iter()
        .filter(|context| context.phid_type() == PhidType::REVISION)
        .cloned()
        .collect();
    let loaded = storage::load_revisions(database, &named).await?;
    for revision in storage::visible_revisions(
        database,
        state.config(),
        &viewer.user.viewer(),
        loaded,
        state.now(),
    )
    .await
    .map_err(internal)?
    {
        revisions.insert(revision.phid.clone(), revision);
    }
    // `PhabricatorObjectQuery` as the viewer: the diffs they see.
    let diffs: Vec<Phid> = contexts
        .iter()
        .filter(|context| context.phid_type() == PhidType::DIFF)
        .cloned()
        .collect();
    let scope = harbormaster::Scope::new(state, viewer);
    let visible: Vec<Phid> =
        phab_app_differential::diff_search::visible_diffs(&scope.request(), &diffs)
            .await
            .map_err(harbormaster::method_error)?
            .into_iter()
            .map(|(_, phid)| phid)
            .collect();
    for context in &visible {
        let sql = format!(
            "SELECT r.phid FROM {} d JOIN {} r ON r.id = d.revisionID WHERE d.phid = ?",
            database.table("differential", "differential_diff"),
            database.table("differential", "differential_revision")
        );
        let revision = phab_db::sqlx::query(&sql)
            .bind(context.as_str())
            .fetch_optional(database.pool())
            .await
            .map_err(phab_db::DbError::from)?
            .map(|row| phab_db::rows::text(&row, "phid").map(Phid::new))
            .transpose()?
            .ok_or(PageError::Fallback(
                "hovercards in the context of a diff without a revision",
            ))?;
        let revision = storage::load_revisions(database, &[revision])
            .await?
            .pop()
            .ok_or(PageError::Fallback(
                "hovercards in the context of a diff without a revision",
            ))?;
        revisions.insert(context.clone(), revision);
    }
    for card in cards {
        let (Some(context), Some(facts)) = (&card.context, users.get(&card.phid)) else {
            continue;
        };
        let Some(revision) = revisions.get(context) else {
            continue;
        };
        // The diff's policy is the most open one and defers to its
        // revision (its automatic capability and extended policy).
        let sees = storage::visible_revisions(
            database,
            state.config(),
            &facts.user.viewer(),
            vec![revision.clone()],
            state.now(),
        )
        .await
        .map_err(internal)?;
        if sees.is_empty() {
            exiled.insert(card.key.clone());
        }
    }
    Ok(exiled)
}

/// A handle as a plain card shows it.
#[derive(Debug, Clone)]
struct PlainHandle {
    /// `getName()`.
    name: String,
    /// `getFullName()`.
    full_name: String,
    /// `getImageURI()`: repository identities' avatar.
    image: Option<String>,
}

/// The handles of the plain cards (`PhabricatorHandleQuery`): the names
/// of applications, repositories, files, diffs and Herald rules the viewer
/// sees, and "Restricted ..." or "Unknown Object (...)" for the objects
/// they can't see or which don't exist. Commits the viewer sees have
/// Diffusion's card ([`crate::diffusion::hovercard`]).
async fn plain_handles<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phids: &[Phid],
) -> Result<HashMap<Phid, PlainHandle>, PageError> {
    let mut found = HashMap::new();
    if phids.is_empty() {
        return Ok(found);
    }
    // `PHUISpacesNamespaceContextView` names the object's space.
    if spaces_exist(state).await? {
        return Err(PageError::Fallback("plain hovercards with Spaces"));
    }
    // `canViewerUseQueryApplication()`: a type whose application the viewer
    // can't use loads nothing, so PHP names its objects "Unknown Object"
    // whether they exist or not; Rust's handles would say "Restricted".
    for phid in phids {
        let application = match phid.phid_type() {
            PhidType::FILE => "PhabricatorFilesApplication",
            PhidType::REPOSITORY | PhidType::COMMIT => "PhabricatorDiffusionApplication",
            PhidType::DIFF | PhidType::REVISION => "PhabricatorDifferentialApplication",
            PhidType::HERALD_RULE => "PhabricatorHeraldApplication",
            IDENTITY => "PhabricatorDiffusionApplication",
            PhidType::PROJECT => "PhabricatorProjectApplication",
            _ => continue,
        };
        if !harbormaster::can_use(state, viewer, application).await? {
            return Err(PageError::Fallback(
                "plain hovercards of applications the viewer can't use",
            ));
        }
    }
    let (identities, phids): (Vec<Phid>, Vec<Phid>) = phids
        .iter()
        .cloned()
        .partition(|phid| phid.phid_type() == IDENTITY);
    let (rules, others): (Vec<Phid>, Vec<Phid>) = phids
        .into_iter()
        .partition(|phid| phid.phid_type() == PhidType::HERALD_RULE);
    let scope = harbormaster::Scope::new(state, viewer);
    let handles = harbormaster::load_handles(state, &scope, &others).await?;
    for phid in &others {
        let handle = harbormaster::handle(&handles, phid);
        let visible = handle.uri.is_some() || phid.phid_type() == PhidType::APPLICATION;
        if visible
            && matches!(
                phid.phid_type(),
                PhidType::USER | PhidType::REVISION | PhidType::PROJECT | PhidType::COMMIT
            )
        {
            // Drawn by an extension: only hidden and unknown ones are plain.
            return Err(PageError::Fallback(
                "hovercards of objects an extension draws",
            ));
        }
        found.insert(
            phid.clone(),
            PlainHandle {
                name: handle.name.clone(),
                full_name: handle.full_name.clone(),
                image: None,
            },
        );
    }
    if !rules.is_empty() {
        found.extend(herald_rule_handles(state, &scope, &rules).await?);
    }
    if !identities.is_empty() {
        found.extend(identity_handles(state, &identities).await?);
    }
    Ok(found)
}

/// `wip/search-tail-7`: the handles of repository identities
/// (`PhabricatorRepositoryIdentityPHIDType::loadHandles()`): the raw name
/// and the default avatar. Everyone who may use Diffusion sees every
/// identity (`getMostOpenPolicy()`). Identities which don't exist and
/// names stored in another encoding (`getUTF8StringFromStorage()`) are
/// PHP's.
async fn identity_handles<S: WebState>(
    state: &S,
    phids: &[Phid],
) -> Result<HashMap<Phid, PlainHandle>, PageError> {
    let database = state.database();
    let avatar = crate::profile_images::default_uri(state.config()).ok_or(PageError::Fallback(
        "resources missing from the Celerity map",
    ))?;
    let sql = format!(
        "SELECT phid, identityNameRaw, identityNameEncoding FROM {} WHERE phid IN ({})",
        database.table("repository", "repository_identity"),
        phab_db::placeholders(phids.len())
    );
    let rows = phab_db::bind_all(phab_db::sqlx::query(&sql), phids.iter().map(Phid::as_str))
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let mut found = HashMap::new();
    for row in &rows {
        if phab_db::rows::opt_text(row, "identityNameEncoding")?
            .is_some_and(|encoding| encoding != "utf8")
        {
            return Err(PageError::Fallback("identity names in another encoding"));
        }
        // `getIdentityNameRaw()`: the stored bytes, which must be UTF-8.
        let raw: Vec<u8> =
            phab_db::sqlx::Row::try_get(row, "identityNameRaw").map_err(phab_db::DbError::from)?;
        let name = String::from_utf8(raw)
            .map_err(|_| PageError::Fallback("identity names in another encoding"))?;
        found.insert(
            Phid::new(phab_db::rows::text(row, "phid")?),
            PlainHandle {
                full_name: name.clone(),
                name,
                image: Some(avatar.clone()),
            },
        );
    }
    if phids.iter().any(|phid| !found.contains_key(phid)) {
        return Err(PageError::Fallback(
            "hovercards of identities which don't exist",
        ));
    }
    Ok(found)
}

/// The handles of Herald rules (`HeraldRulePHIDType::loadHandles()`): the
/// monogram, and the monogram and name, of the rules the viewer sees.
async fn herald_rule_handles<S: WebState>(
    state: &S,
    scope: &harbormaster::Scope,
    phids: &[Phid],
) -> Result<HashMap<Phid, PlainHandle>, PageError> {
    let rules = phab_app_herald::web::load_rules(
        state.database(),
        &phab_app_herald::web::RuleFilter {
            phids: Some(phids),
            ..phab_app_herald::web::RuleFilter::default()
        },
    )
    .await?;
    let existing: Vec<Phid> = rules.iter().map(|rule| rule.phid.clone()).collect();
    let visible = crate::herald::rule::visible_rules(state, scope, rules).await?;
    let mut found = HashMap::new();
    for phid in phids {
        let name = match visible.iter().find(|rule| rule.phid == *phid) {
            Some(rule) => {
                let monogram = format!("H{}", rule.id);
                found.insert(
                    phid.clone(),
                    PlainHandle {
                        full_name: format!("{monogram} {}", rule.name),
                        name: monogram,
                        image: None,
                    },
                );
                continue;
            }
            None if existing.contains(phid) => "Restricted Herald Rule".to_owned(),
            None => "Unknown Object (Herald Rule)".to_owned(),
        };
        found.insert(
            phid.clone(),
            PlainHandle {
                full_name: name.clone(),
                name,
                image: None,
            },
        );
    }
    Ok(found)
}

/// `PHUIHovercardView` of a handle no extension draws: its name as the
/// header, its full name as the body's header.
fn plain_card(resources: &mut Resources, handle: &PlainHandle) -> String {
    resources.require("phui-hovercard-view-css");
    let full_name = &handle.full_name;
    let mut body = if php::is_truthy(&Value::String(full_name.clone())) {
        format!(
            r#"<div class="phui-hovercard-body-header">{}</div>"#,
            escape(full_name)
        )
    } else {
        String::new()
    };
    if let Some(image) = &handle.image {
        // `getImageURI()`: the picture, then the body as its details.
        body = format!(
            concat!(
                r#"<div class="phui-hovercard-body-image"><div class="profile-header-picture-frame" "#,
                r#"style="{}"></div></div><div class="phui-hovercard-body-details">{}</div>"#,
            ),
            escape(&format!("background-image: url({image});")),
            body
        );
    }
    // The header renders last, as the container does.
    resources.require("phui-header-view-css");
    format!(
        concat!(
            r#"<div class="phui-hovercard-wrapper "><div class="phui-hovercard-container grouped">"#,
            r#"<div class="phui-hovercard-head"><div class="phui-header-shell "><h1 class="phui-header-view">"#,
            r#"<div class="phui-header-row"><div class="phui-header-col2">"#,
            r#"<span class="phui-header-header">{name}</span></div><div class="phui-header-col3"></div>"#,
            r#"</div></h1></div></div><div class="phui-hovercard-body grouped">{body}</div></div></div>"#,
        ),
        name = escape(&handle.name),
        body = body,
    )
}

/// `GET|POST /search/hovercard/`.
/// The `cards` of the answer: a list when the keys are `0..n`, as PHP's
/// arrays encode, an object otherwise.
fn cards_value(rendered: Vec<(&str, String)>) -> Value {
    let keys: Vec<&str> = rendered.iter().map(|(key, _)| *key).collect();
    if is_list(&keys) {
        Value::Array(
            rendered
                .into_iter()
                .map(|(_, html)| Value::String(html))
                .collect(),
        )
    } else {
        Value::Object(
            rendered
                .into_iter()
                .map(|(key, html)| (key.to_owned(), Value::String(html)))
                .collect(),
        )
    }
}

/// The applications whose objects the cards of a logged-out visitor
/// show (`canViewerUseQueryApplication()` of their queries): a visitor who
/// can't use one of them gets PHP's cards, which draw those objects from
/// their handles.
const VISITOR_APPLICATIONS: [&str; 5] = [
    system::search::APPLICATION,
    "PhabricatorPeopleApplication",
    "PhabricatorDifferentialApplication",
    "PhabricatorProjectApplication",
    "PhabricatorDiffusionApplication",
];

/// A logged-out visitor's cards are PHP's unless the visitor may use every
/// application whose cards Rust draws.
async fn check_visitor<S: WebState>(state: &S, viewer: &WebUser) -> Result<(), PageError> {
    if viewer.is_anonymous() {
        for class in VISITOR_APPLICATIONS {
            if !harbormaster::can_use(state, viewer, class).await? {
                return Err(PageError::Fallback("logged out"));
            }
        }
    }
    Ok(())
}

/// `/search/hovercard/` (`shouldAllowPublic()`): for logged-out visitors
/// of public installs too, whose `JX.Request` posts the cards as users'
/// do (no write: PHP checks no CSRF token).
pub(crate) async fn hovercards<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicPostViewer(viewer): crate::viewer::PublicPostViewer,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let parameters = datasource::parameters(query.as_deref(), &body);
    let present = |name: &str| parameters.contains_key(name);
    if !present("__ajax__") || present("__quicksand__") {
        return Err(PageError::Fallback("hovercard pages"));
    }
    if parameters
        .get("names")
        .is_some_and(|names| !crate::revision_edit::str_list(names).is_empty())
    {
        return Err(PageError::Fallback("hovercards of object names"));
    }
    check_visitor(state, &viewer).await?;
    viewer
        .require_application(state, system::search::APPLICATION)
        .await?;
    let block = metadata_block(parameters.get("__metablock__"))?;
    let cards = parse_cards(parameters.get("cards").map(String::as_str))?;
    let zone = viewer_time_zone(state, &viewer).await?;
    let map = celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?;

    let of_type = |kind: PhidType| -> Vec<Phid> {
        let mut phids: Vec<Phid> = cards
            .iter()
            .map(|card| card.phid.clone())
            .filter(|phid| phid.phid_type() == kind)
            .collect();
        phids.sort();
        phids.dedup();
        phids
    };
    if cards
        .iter()
        .any(|card| !GENERIC_TYPES.contains(&card.phid.phid_type()))
    {
        return Err(PageError::Fallback("hovercards of other objects"));
    }
    let users = load_users(state, &of_type(PhidType::USER)).await?;
    let projects = load_projects(state, &viewer, &of_type(PhidType::PROJECT)).await?;
    let revisions = load_revisions(state, &viewer, &of_type(PhidType::REVISION)).await?;
    let commits =
        crate::diffusion::hovercard::load(state, &viewer, &of_type(PhidType::COMMIT)).await?;
    let exiled = exiled_cards(state, &viewer, &cards, &users).await?;
    // The cards of objects no extension draws (hidden or unknown ones, and
    // types without an extension): PHP's card of their handle.
    let plain: Vec<Phid> = cards
        .iter()
        .map(|card| card.phid.clone())
        .filter(|phid| {
            !users.contains_key(phid)
                && !revisions.contains_key(phid)
                && !projects.contains_key(phid)
                && !commits.contains_key(phid)
        })
        .collect();
    let plain = plain_handles(state, &viewer, &plain).await?;
    let mut linked: Vec<Phid> = Vec::new();
    for facts in revisions.values() {
        linked.extend(facts.revision.author_phid.iter().cloned());
        linked.extend(facts.reviewers.iter().cloned());
    }
    let handles = load_handles(state, &viewer, &linked).await?;
    let restricted = restricted_projects(state, &linked, &handles).await?;
    let has_calendar =
        harbormaster::can_use(state, &viewer, "PhabricatorCalendarApplication").await?;

    let mut resources = Resources::new(block);
    let mut rendered = Vec::new();
    for card in &cards {
        let html = if let Some(facts) = users.get(&card.phid) {
            user_card(
                &mut resources,
                facts,
                (&zone, state.now(), has_calendar),
                exiled.contains(&card.key),
            )?
        } else if let Some(facts) = revisions.get(&card.phid) {
            revision_card(&mut resources, facts, (&handles, &restricted))?
        } else if let Some(facts) = projects.get(&card.phid) {
            project_card(&mut resources, facts)
        } else if let Some(facts) = commits.get(&card.phid) {
            crate::diffusion::hovercard::card(&mut resources, facts, &zone, state.now())?
        } else if let Some(handle) = plain.get(&card.phid) {
            plain_card(&mut resources, handle)
        } else {
            return Err(PageError::Fallback(
                "hovercards of hidden or unknown objects",
            ));
        };
        rendered.push((card.key.as_str(), html));
    }
    let cards = cards_value(rendered);
    let answer = resources
        .ajax_answer(&map, state.config(), "default", json!({ "cards": cards }))
        .ok_or(PageError::Fallback(
            "resources missing from the Celerity map",
        ))?;
    let body = format!(
        "for (;;);{}",
        phab_conduit::json::encode(&Value::Object(answer))
    );
    Ok(datasource::ajax_response(state, &headers, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_are_read_like_php() {
        let cards = parse_cards(Some(r#"{"0":{"objectPHID":"PHID-USER-a"}}"#)).unwrap();
        assert_eq!(
            cards,
            [Card {
                key: "0".to_owned(),
                phid: Phid::new("PHID-USER-a"),
                context: None,
            }]
        );
        assert_eq!(parse_cards(None).unwrap(), []);
        assert!(parse_cards(Some("3")).is_err());
        assert_eq!(
            parse_cards(Some(r#"[{"objectPHID":"x","contextPHID":"y"}]"#)).unwrap()[0].context,
            Some(Phid::new("y"))
        );
        assert_eq!(
            parse_cards(Some(r#"[{"objectPHID":"x","contextPHID":null}]"#)).unwrap()[0].context,
            None
        );
        assert!(parse_cards(Some(r#"[{"objectPHID":"x","contextPHID":["y"]}]"#)).is_err());
        assert!(is_list(&["0", "1"]));
        assert!(!is_list(&["1", "0"]));
        assert!(!is_list(&["a"]));
    }

    #[test]
    fn metadata_blocks_are_numbers() {
        assert_eq!(metadata_block(None).unwrap(), 0);
        assert_eq!(metadata_block(Some(&"3".to_owned())).unwrap(), 3);
        assert!(metadata_block(Some(&"3a".to_owned())).is_err());
    }

    #[test]
    fn dates_are_formatted_like_php() {
        let utc = jiff::tz::TimeZone::UTC;
        let now = 1_800_000_000;
        assert_eq!(date(now - 86_400, &utc, now).unwrap(), "Thu, Jan 14");
        assert_eq!(date(1_700_000_000, &utc, now).unwrap(), "Nov 14 2023");
        assert_eq!(date(0, &utc, now).unwrap(), "");
    }

    #[test]
    fn icons_and_tags_render_like_php() {
        let mut resources = Resources::new(0);
        assert_eq!(
            tag_html(&mut resources, "fa-user", "User", None),
            concat!(
                r#"<span class="phui-tag-view phui-tag-type-shade phui-tag-shade phui-tag-icon-view ">"#,
                r#"<span class="phui-tag-core "><span class="visual-only phui-icon-view phui-font-fa fa-user" "#,
                r#"data-meta="0_0" aria-hidden="true"></span>User</span></span>"#,
            )
        );
    }

    #[test]
    fn handles_of_users_who_cant_be_reached_render_like_php() {
        let user = |availability| Handle {
            phid: Phid::new("PHID-USER-bob"),
            name: "bob".to_owned(),
            uri: "/p/bob/".to_owned(),
            closed: false,
            is_user: true,
            availability,
        };
        let mut resources = Resources::new(0);
        assert_eq!(
            handle_link(&mut resources, &user(Availability::Full), false),
            r#"<a href="/p/bob/" class="phui-handle phui-link-person">bob</a>"#
        );
        assert_eq!(
            handle_link(&mut resources, &user(Availability::Disabled), false),
            concat!(
                r#"<a href="/p/bob/" class="phui-handle handle-availability-disabled phui-link-person">"#,
                "<span class=\"perfect-circle\">\u{2022}</span> bob</a>",
            )
        );
        assert_eq!(
            handle_link(&mut resources, &user(Availability::NoEmail), true),
            concat!(
                r#"<a href="/p/bob/" class="phui-handle handle-availability-no-email phui-link-person" "#,
                r#"data-sigil="hovercard" data-meta="0_0">"#,
                "<span class=\"perfect-circle\">\u{2022}</span> bob</a>",
            )
        );
        let mut project = user(Availability::Full);
        project.is_user = false;
        project.closed = true;
        assert_eq!(
            project.plain_link(),
            r#"<a href="/p/bob/" class="phui-handle handle-status-closed">bob</a>"#
        );
    }
}
