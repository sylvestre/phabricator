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
//! view policy and the profile image), in English, for viewers whose
//! settings PHP's default resources serve.
//!
//! Left to PHP (`421`): requests which aren't Ajax (PHP's page of cards),
//! object names (`names`), cards with a context object (whose exiled
//! viewers PHP marks), other objects, hidden or unknown ones, users who
//! are away or whose availability comes from calendar events, cached
//! profile images PHP must rebuild, profile icons PHP doesn't know,
//! reviewers and authors which aren't users and projects the viewer can
//! see, or users who can't be reached (PHP marks their links), projects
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

/// A card asked for: its key in `cards` and its object.
#[derive(Debug, PartialEq, Eq)]
struct Card {
    key: String,
    phid: Phid,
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
        if card.get("contextPHID").is_some_and(php::is_truthy) {
            return Err(PageError::Fallback("hovercards with a context object"));
        }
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
fn date(epoch: i64, zone: &jiff::tz::TimeZone, now: i64) -> Result<String, PageError> {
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
}

/// `PhabricatorProjectCardView` in its hovercard.
fn project_card(resources: &mut Resources, facts: &ProjectFacts) -> Result<String, PageError> {
    use crate::phui::TagView;
    use crate::phui::views::{Header, Tag};

    let project = &facts.project;
    resources.require("phui-hovercard-view-css");
    resources.require("project-card-view-css");
    // `PHUIHeaderView::setPolicyObject()`: the view policy's icon and name.
    let (policy_icon, policy_name) = match project.view_policy.as_str() {
        "users" => ("fa-users", "All Users"),
        _ => return Err(PageError::Fallback("view policies Rust can't describe")),
    };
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
            policy_icon.to_owned(),
            policy_name.to_owned(),
        )),
        image: Some((facts.image_uri.clone(), None)),
        ..Header::new(facts.name.clone())
    }
    .render(resources);
    Ok(format!(
        concat!(
            r#"<div class="phui-hovercard-wrapper "><div class="project-card-view project-card-{color} ">"#,
            r#"<div class="project-card-inner">{header}</div></div></div>"#,
        ),
        color = escape(&project.color),
        header = header,
    ))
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
        facts.insert(
            project.phid.clone(),
            ProjectFacts {
                name: project.display_name(graph.parent(project)),
                icon: (icon, icon_name),
                image_uri,
                project: project.clone(),
            },
        );
    }
    Ok(facts)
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
}

/// `PhabricatorObjectHandle::renderLink()`, or `renderHovercardLink()`.
pub(crate) fn handle_link(resources: &mut Resources, handle: &Handle, hovercard: bool) -> String {
    let mut classes = String::from("phui-handle");
    if handle.closed {
        classes.push_str(" handle-status-closed");
    }
    if handle.is_user {
        classes.push_str(" phui-link-person");
    }
    let javelin = if hovercard {
        resources.init_behavior("phui-hovercards");
        let meta =
            resources.add_metadata(json!({"hovercardSpec": {"objectPHID": handle.phid.as_str()}}));
        format!(r#" data-sigil="hovercard" data-meta="{meta}""#)
    } else {
        String::new()
    };
    format!(
        r#"<a href="{}" class="{classes}"{javelin}>{}</a>"#,
        escape(&handle.uri),
        escape(&handle.name)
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
    handles: &HashMap<Phid, Handle>,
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

/// The handles of authors and reviewers which render as PHP's links: users
/// who can be reached and aren't away, and projects the viewer sees.
pub(crate) async fn load_handles<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phids: &[Phid],
) -> Result<HashMap<Phid, Handle>, PageError> {
    let database = state.database();
    let mut handles = HashMap::new();
    let (users, projects): (Vec<Phid>, Vec<Phid>) = phids
        .iter()
        .filter(|phid| matches!(phid.phid_type(), PhidType::USER | PhidType::PROJECT))
        .cloned()
        .partition(|phid| phid.phid_type() == PhidType::USER);
    let users = phab_auth::user::load_users_by_phid(database, &users).await?;
    let user_phids: Vec<Phid> = users.iter().map(|user| user.phid.clone()).collect();
    // `getAvailability()`: PHP marks disabled, unreachable and away users.
    if users
        .iter()
        .any(|user| user.is_disabled || !user.is_approved || !user.is_email_verified)
    {
        return Err(PageError::Fallback("users who can't be reached"));
    }
    if phab_auth::user::any_away(database, &user_phids, state.now()).await? != Some(false) {
        return Err(PageError::Fallback("users who are away"));
    }
    for user in users {
        handles.insert(
            user.phid.clone(),
            Handle {
                phid: user.phid,
                uri: format!("/p/{}/", user.user_name),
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
            },
        );
    }
    Ok(handles)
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
        let image_uri = phab_app_people::profile_image::cached_uri(database, state.config(), &user)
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

/// `GET|POST /search/hovercard/`.
pub(crate) async fn hovercards<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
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
    if cards.iter().any(|card| {
        !matches!(
            card.phid.phid_type(),
            PhidType::USER | PhidType::REVISION | PhidType::PROJECT
        )
    }) {
        return Err(PageError::Fallback("hovercards of other objects"));
    }
    let users = load_users(state, &of_type(PhidType::USER)).await?;
    let projects = load_projects(state, &viewer, &of_type(PhidType::PROJECT)).await?;
    let revisions = load_revisions(state, &viewer, &of_type(PhidType::REVISION)).await?;
    let mut linked: Vec<Phid> = Vec::new();
    for facts in revisions.values() {
        linked.extend(facts.revision.author_phid.iter().cloned());
        linked.extend(facts.reviewers.iter().cloned());
    }
    let handles = load_handles(state, &viewer, &linked).await?;
    let has_calendar =
        harbormaster::can_use(state, &viewer, "PhabricatorCalendarApplication").await?;

    let mut resources = Resources::new(block);
    let mut rendered = Vec::new();
    for card in &cards {
        let html = if let Some(facts) = users.get(&card.phid) {
            user_card(&mut resources, facts, (&zone, state.now(), has_calendar))?
        } else if let Some(facts) = revisions.get(&card.phid) {
            revision_card(&mut resources, facts, &handles)?
        } else if let Some(facts) = projects.get(&card.phid) {
            project_card(&mut resources, facts)?
        } else {
            // PHP's card of a handle it can't load.
            return Err(PageError::Fallback(
                "hovercards of hidden or unknown objects",
            ));
        };
        rendered.push((card.key.as_str(), html));
    }
    let keys: Vec<&str> = rendered.iter().map(|(key, _)| *key).collect();
    let cards = if is_list(&keys) {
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
    };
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
                phid: Phid::new("PHID-USER-a")
            }]
        );
        assert_eq!(parse_cards(None).unwrap(), []);
        assert!(parse_cards(Some("3")).is_err());
        assert!(parse_cards(Some(r#"[{"objectPHID":"x","contextPHID":"y"}]"#)).is_err());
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
}
