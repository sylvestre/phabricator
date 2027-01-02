//! The revision page `/D<id>` in the Phabricator style
//! (`DifferentialRevisionViewController`): the paths panel and the page
//! around it (`DifferentialFileTreeEngine`, `PHUIFormationView`), the
//! header with the status tag and policy, the author, the curtain
//! (actions, tags, referenced files, subscribers), the details (reviewers,
//! the Bugzilla bug, summary and test plan), the diff detail box, the
//! timeline ([`timeline`]), the revision contents (the table of contents,
//! the update history, the local commits and the stack, [`contents`],
//! [`stack`]), the changeset
//! list, whose changesets PHP loads later through
//! `/differential/changeset/` ([`crate::changeset_ajax`]), and the comment
//! form ([`comment`]).
//!
//! PHP renders the views in an order the metadata and node IDs follow:
//! the controller builds the security warnings, the curtain's action list
//! ID, the contents box ID and the comment box's textarea ID; then the
//! formation renders the paths panel, the crumbs, the main column (details,
//! diff detail, timeline), the curtain, the footer (contents, changesets,
//! comment form), the header, and the chrome around the page.
//!
//! Revisions in a Git repository show the diff's repository and branch,
//! its base commit, the changesets' paths in Diffusion and their symbol
//! lookups; custom policies show as such, and without `CAN_EDIT` the edit
//! actions are disabled and only the review actions offered. A revision
//! which needs review warns when no reviewer can do it.
//!
//! `?id=` shows an older diff of the revision (its reviewers' statuses
//! and actions stay the latest diff's), and `?vs=` compares it with another
//! diff ([`versus`]: the history's radios, the diff detail's tabs, the
//! files of both diffs and the hidden ones, the timeline's sides).
//! `/D<id>/new/` compares the diff with the one of the viewer's last action
//! ("New Changes Shown"), or shows all the changes with the notice saying
//! why ("No Actions", "No Recent Updates"); the changesets of a comparison
//! load from `/differential/changeset/?ref=<id>/<vs>`, which PHP answers.
//!
//! Left to PHP (`421`), on top of what the chrome leaves: other query
//! strings, draft inline comments of the viewer when files would be hidden,
//! repositories other than Git or
//! with symbol languages or sources, diffs of another repository, other
//! open revisions affecting the same files,
//! reviewers who can't see the revision, stacks with revisions the viewer
//! can't see or cycles ([`stack`]), drafts and revisions not
//! broadcasting, drafts with many builds, diffs with buildables, large diffs,
//! moved and copied files, generated files, Mozilla's AI change box with a
//! comparison button or an approver who isn't a user ([`ai_box`]),
//! uplift requests, flags, referenced files, subscribers other than users,
//! commits the viewer can't see, drafts
//! of comments with actions or attachments, the paths panel shown,
//! policies other than global and custom ones, and what [`timeline`]
//! leaves.

pub(crate) mod adjust;
mod ai_box;
pub(crate) mod comment;
pub(crate) mod contents;
mod stack;
pub(crate) mod timeline;
mod versus;

use std::collections::HashMap;

use axum::http::HeaderMap;
use axum::response::Response;
use md5::{Digest as _, Md5};
use phab_app_differential::repository::Repository;
use phab_app_differential::storage::Revision;
use phab_core::{Phid, PhidType};
use phab_db::{DbError, edges, rows};
use serde_json::{Value, json};

use crate::diff_html::escape;
use crate::error::PageError;
use crate::hovercard::Handle;
use crate::phui::layout::{self, Formation, StatusItem};
use crate::phui::page::{self, Chrome, DIFFERENTIAL, Page};
use crate::phui::views::{
    Action, Crumb, Header, Icon, ListItem, ObjectBox, Tag, action_list_with_id,
};
use crate::phui::{Attrs, Resources, TagView, div, javelin_tag, phutil_tag};
use crate::search_form::int_cast;
use crate::state::WebState;
use crate::viewer::WebUser;

pub(crate) fn internal(error: impl std::error::Error + Send + Sync + 'static) -> PageError {
    PageError::Internal(Box::new(error))
}

/// A diff of the revision, as the page shows it.
#[derive(Debug, Clone)]
pub(crate) struct DiffRow {
    pub(crate) id: i64,
    pub(crate) phid: Phid,
    pub(crate) description: Option<String>,
    pub(crate) date_created: i64,
    pub(crate) lint_status: i64,
    pub(crate) unit_status: i64,
    pub(crate) source_control_system: Option<String>,
    pub(crate) base_revision: Option<String>,
    pub(crate) source_control_path: Option<String>,
    pub(crate) branch: Option<String>,
    pub(crate) bookmark: Option<String>,
    pub(crate) repository_phid: Option<String>,
    /// The URI of the base commit when Diffusion knows it and the viewer
    /// sees it (`commitsForLinks`).
    pub(crate) base_uri: Option<String>,
}

/// The diffs of a revision, oldest first (`DifferentialDiffQuery` then
/// `array_reverse()`).
/// Whether a transaction or comment of the revision has a view policy
/// other than "public".
async fn has_rows_not_public<S: WebState>(
    state: &S,
    revision_phid: &str,
) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} WHERE objectPHID = ? AND viewPolicy != 'public' \
         UNION ALL SELECT 1 FROM {} WHERE revisionPHID = ? AND viewPolicy != 'public' LIMIT 1",
        database.table("differential", "differential_transaction"),
        database.table("differential", "differential_transaction_comment"),
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(revision_phid)
        .bind(revision_phid)
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?;
    Ok(found.is_some())
}

async fn load_diffs<S: WebState>(state: &S, revision: i64) -> Result<Vec<DiffRow>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id, phid, description, dateCreated, lintStatus, unitStatus, \
           sourceControlSystem, sourceControlBaseRevision, sourceControlPath, branch, bookmark, \
           repositoryPHID \
         FROM {} WHERE revisionID = ? ORDER BY id",
        database.table("differential", "differential_diff")
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(revision)
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    found
        .iter()
        .map(|row| {
            Ok(DiffRow {
                id: rows::int(row, "id")?,
                phid: Phid::new(rows::text(row, "phid")?),
                description: rows::opt_text(row, "description")?,
                date_created: rows::int(row, "dateCreated")?,
                lint_status: rows::int(row, "lintStatus")?,
                unit_status: rows::int(row, "unitStatus")?,
                source_control_system: rows::opt_text(row, "sourceControlSystem")?,
                base_revision: rows::opt_text(row, "sourceControlBaseRevision")?,
                source_control_path: rows::opt_text(row, "sourceControlPath")?,
                branch: rows::opt_text(row, "branch")?,
                bookmark: rows::opt_text(row, "bookmark")?,
                repository_phid: rows::opt_text(row, "repositoryPHID")?,
                base_uri: None,
            })
        })
        .collect::<Result<_, DbError>>()
        .map_err(PageError::from)
}

/// A reviewer of the revision (`DifferentialReviewer`).
#[derive(Debug, Clone)]
pub(crate) struct ReviewerRow {
    pub(crate) phid: Phid,
    pub(crate) status: String,
    pub(crate) last_action_diff: Option<String>,
    pub(crate) last_comment_diff: Option<String>,
    pub(crate) last_actor: Option<String>,
    pub(crate) voided: Option<String>,
}

/// The reviewers, in the order `needReviewers()` loads them.
async fn load_reviewers<S: WebState>(
    state: &S,
    revision: &Phid,
) -> Result<Vec<ReviewerRow>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT reviewerPHID, reviewerStatus, lastActionDiffPHID, lastCommentDiffPHID, \
           lastActorPHID, voidedPHID FROM {} WHERE revisionPHID = ? ORDER BY id",
        database.table("differential", "differential_reviewer")
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(revision.as_str())
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    found
        .iter()
        .map(|row| {
            Ok(ReviewerRow {
                phid: Phid::new(rows::text(row, "reviewerPHID")?),
                status: rows::text(row, "reviewerStatus")?,
                last_action_diff: rows::opt_text(row, "lastActionDiffPHID")?,
                last_comment_diff: rows::opt_text(row, "lastCommentDiffPHID")?,
                last_actor: rows::opt_text(row, "lastActorPHID")?,
                voided: rows::opt_text(row, "voidedPHID")?,
            })
        })
        .collect::<Result<_, DbError>>()
        .map_err(PageError::from)
}

/// `loadReviewerAuthority()`: the reviewers the viewer acts as, themselves
/// and the projects they are a member of; none for the author, unless
/// `differential.allow-self-accept`.
async fn reviewer_authority<S: WebState>(
    state: &S,
    revision: &Revision,
    reviewers: &[ReviewerRow],
    viewer: &Phid,
    settings: comment::Settings,
) -> Result<Vec<Phid>, PageError> {
    if !settings.allow_self_accept && revision.author_phid.as_ref() == Some(viewer) {
        return Ok(Vec::new());
    }
    let projects: Vec<Phid> = reviewers
        .iter()
        .filter(|reviewer| reviewer.phid.phid_type() == PhidType::PROJECT)
        .map(|reviewer| reviewer.phid.clone())
        .collect();
    let member_of = if projects.is_empty() {
        Vec::new()
    } else {
        edges::load_edges(
            state.database(),
            &projects,
            &[edges::PROJECT_MATERIALIZED_MEMBER],
            Some(std::slice::from_ref(viewer)),
        )
        .await?
        .into_iter()
        .map(|edge| edge.src)
        .collect()
    };
    Ok(reviewers
        .iter()
        .filter(|reviewer| reviewer.phid == *viewer || member_of.contains(&reviewer.phid))
        .map(|reviewer| reviewer.phid.clone())
        .collect())
}

/// A warning of `buildRevisionWarnings()`, above the details.
enum RevisionWarning {
    Text(&'static str),
    /// `DifferentialDraftField`'s builds which failed, or which are still
    /// to pass.
    Builds {
        failed: bool,
        phids: Vec<Phid>,
    },
}

impl RevisionWarning {
    /// The body of the warning's `PHUIInfoView` (`setErrors()`): one
    /// error as it is, several in a list. The handle lists are
    /// `renderHandleList()->setAsInline(true)`.
    fn render(&self, resources: &mut Resources, handles: &Handles) -> Result<String, PageError> {
        let (failed, phids) = match self {
            Self::Text(text) => return Ok(escape(text)),
            Self::Builds { failed, phids } => (*failed, phids),
        };
        let mut links = Vec::new();
        for phid in phids {
            links.push(handles.hovercard(resources, phid, None)?);
        }
        let list = format!("<span class=\"\">{}</span>", links.join(", "));
        // `phutil_count()` separates thousands.
        let count = phids.len();
        if count >= 1000 {
            return Err(PageError::Fallback("drafts with many builds"));
        }
        Ok(if failed {
            format!(
                "<ul class=\"phui-info-view-list\"><li>This draft revision will not be \
                 submitted for review because {count} build(s) failed: {list}.</li><li>Fix \
                 build failures and update the revision.</li></ul>"
            )
        } else if count == 1 {
            format!("This draft revision will be sent for review once this build passes: {list}.")
        } else {
            format!("This draft revision will be sent for review once these builds pass: {list}.")
        })
    }
}

/// `DifferentialReviewersField::getWarningsForRevisionHeader()`: why a
/// revision which needs review may get none. With a custom view policy,
/// reviewers who can't see the revision show "No View Permission"
/// (`loadHandleViewCapabilities()`): left to PHP.
async fn reviewers_warning<S: WebState>(
    state: &S,
    revision: &Revision,
    reviewers: &[ReviewerRow],
) -> Result<Option<&'static str>, PageError> {
    let database = state.database();
    let user_phids: Vec<Phid> = reviewers
        .iter()
        .filter(|reviewer| reviewer.phid.phid_type() == PhidType::USER)
        .map(|reviewer| reviewer.phid.clone())
        .collect();
    let users = phab_auth::user::load_users_by_phid(database, &user_phids).await?;
    if !matches!(revision.view_policy.as_str(), "public" | "users") {
        for user in &users {
            let visible = phab_app_differential::storage::visible_revisions(
                database,
                state.config(),
                &user.viewer(),
                vec![revision.clone()],
                state.now(),
            )
            .await
            .map_err(internal)?;
            if visible.is_empty() {
                return Err(PageError::Fallback("reviewers who can't see the revision"));
            }
        }
    }
    if revision.status != "needs-review" {
        return Ok(None);
    }
    // Only users are disabled.
    let disabled = |phid: &Phid| {
        users
            .iter()
            .any(|user| user.phid == *phid && user.is_disabled)
    };
    Ok(if reviewers.is_empty() {
        Some("This revision needs review, but there are no reviewers specified.")
    } else if reviewers.iter().all(|reviewer| disabled(&reviewer.phid)) {
        Some(
            "This revision needs review, but all specified reviewers are disabled or \
             inactive.",
        )
    } else if reviewers
        .iter()
        .all(|reviewer| reviewer.status == "resigned")
    {
        Some("This revision needs review, but all reviewers have resigned.")
    } else {
        None
    })
}

/// A revision property (`differential_revision.properties`).
async fn revision_properties<S: WebState>(state: &S, revision: &Phid) -> Result<Value, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT properties FROM {} WHERE phid = ?",
        database.table("differential", "differential_revision")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(revision.as_str())
        .fetch_one(database.pool())
        .await
        .map_err(DbError::from)?;
    Ok(rows::json(&row, "properties")?)
}

/// The custom field values of the revision, by field index.
async fn custom_fields<S: WebState>(
    state: &S,
    revision: &Phid,
) -> Result<HashMap<String, String>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT fieldIndex, fieldValue FROM {} WHERE objectPHID = ?",
        database.table("differential", "differential_customfieldstorage")
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(revision.as_str())
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    let mut fields = HashMap::new();
    for row in &found {
        fields.insert(
            rows::text(row, "fieldIndex")?,
            rows::opt_text(row, "fieldValue")?.unwrap_or_default(),
        );
    }
    Ok(fields)
}

/// Whether `viewer` is a member of the project named "secure-revision"
/// (`withMemberPHIDs()`, its materialized members, and `withNames()`, as
/// the omnipotent user).
async fn secure_revision_member<S: WebState>(state: &S, viewer: &Phid) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} p JOIN {} e ON e.src = p.phid AND e.type = ? \
         WHERE p.name = 'secure-revision' AND e.dst = ? LIMIT 1",
        database.table("project", "project"),
        database.table("project", "edge"),
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(edges::PROJECT_MATERIALIZED_MEMBER)
        .bind(viewer.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?
        .is_some())
}

/// `DifferentialRevisionStatus`: the name, icon and tag color of a status.
pub(crate) fn status_tag(status: &str) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match status {
        "needs-review" => ("Needs Review", "fa-code", "bluegrey"),
        "needs-revision" => ("Needs Revision", "fa-refresh", "red"),
        "changes-planned" => ("Changes Planned", "fa-headphones", "red"),
        "accepted" => ("Accepted", "fa-check", "green"),
        "published" => ("Closed", "fa-check-square-o", "indigo"),
        "abandoned" => ("Abandoned", "fa-plane", "indigo"),
        "draft" => ("Draft", "fa-spinner", "pink"),
        _ => return None,
    })
}

/// The short name and icon of the policies the header shows
/// (`PhabricatorPolicy::getShortName()`): global policies and custom ones
/// (`PhabricatorPolicyType::TYPE_CUSTOM`).
fn policy_name(policy: &str) -> Option<(&'static str, &'static str)> {
    match policy {
        "public" => Some(("fa-globe", "Public")),
        "users" => Some(("fa-users", "All Users")),
        _ if policy.starts_with("PHID-PLCY-") => Some(("fa-certificate", "Custom Policy")),
        _ => None,
    }
}

/// `getRequestURI()` of a page at `path` with the query string `query`:
/// its parameters but `__path__`, encoded again as `PhutilURI` encodes
/// them (`rawurlencode()`).
fn request_uri(path: &str, query: Option<&str>) -> String {
    let pairs: Vec<String> = form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .filter(|(key, _)| key != "__path__")
        .map(|(key, value)| {
            format!(
                "{}={}",
                phab_auth::oauth::rawurlencode(&key),
                phab_auth::oauth::rawurlencode(&value)
            )
        })
        .collect();
    if pairs.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{}", pairs.join("&"))
    }
}

/// `markupHeader()`: titles starting with a bug number link to Bugzilla.
fn markup_header(title: &str, bugzilla: &str) -> String {
    let lower = title.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("bug") {
        let bytes = rest.as_bytes();
        let mut at = 0;
        while at < bytes.len() && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        if at < bytes.len() && bytes[at] == b'#' {
            at += 1;
        }
        while at < bytes.len() && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        let digits = bytes[at..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if digits > 0 {
            let end = 3 + at + digits;
            let bug = &title[3 + at..end];
            let uri = bugzilla_uri(bugzilla, bug);
            return format!(
                "<span><a href=\"{}\" class=\"bug-number\">{}</a>{}</span>",
                escape(&uri),
                escape(&title[..end]),
                escape(&title[end..])
            );
        }
    }
    escape(title)
}

/// `PhutilURI(bugzilla.url)->setPath('/show_bug.cgi')->setQueryParam('id', ...)`.
pub(crate) fn bugzilla_uri(bugzilla: &str, bug: &str) -> String {
    let base = phab_remarkup::phabricator::bugzilla_origin(bugzilla);
    format!("{base}/show_bug.cgi?id={bug}")
}

/// What a user handle shows: name, link and picture.
#[derive(Debug, Clone)]
pub(crate) struct UserFacts {
    pub(crate) user_name: String,
    pub(crate) real_name: String,
    pub(crate) image: String,
}

/// The handles of the page: users with their pictures, projects with their
/// icons and colors, and the other objects titles name.
#[derive(Clone)]
pub(crate) struct Handles {
    pub(crate) links: HashMap<Phid, Handle>,
    pub(crate) users: HashMap<Phid, UserFacts>,
    /// Projects: icon and color.
    pub(crate) projects: HashMap<Phid, (String, String)>,
    /// The pictures of the actors who aren't users (repository
    /// identities: `celerity_get_resource_uri('/rsrc/image/avatar.png')`),
    /// with the link.
    pub(crate) actor_images: HashMap<Phid, (String, String)>,
    /// `bugzilla.url`, which the Bugzilla field's links start with.
    pub(crate) bugzilla: Option<String>,
    /// The projects the viewer can't see (`getPolicyFiltered()`), by the
    /// name of their handle ("Restricted Project"), which
    /// [`Self::hovercard()`] and [`Self::plain()`] render with a lock.
    pub(crate) restricted: HashMap<Phid, String>,
}

impl Handles {
    pub(crate) fn link(&self, phid: &Phid) -> Result<&Handle, PageError> {
        self.links
            .get(phid)
            .ok_or(PageError::Fallback("handles Rust can't render"))
    }

    /// `renderHovercardLink()`, with a context.
    pub(crate) fn hovercard(
        &self,
        resources: &mut Resources,
        phid: &Phid,
        context: Option<&Phid>,
    ) -> Result<String, PageError> {
        if let Some(name) = self.restricted_name(phid) {
            return Ok(restricted_hovercard(resources, phid, name, context));
        }
        let handle = self.link(phid)?;
        Ok(match context {
            None => crate::hovercard::handle_link(resources, handle, true),
            Some(context) => {
                resources.init_behavior("phui-hovercards");
                let meta = resources.add_metadata(json!({"hovercardSpec": {
                    "objectPHID": handle.phid.as_str(),
                    "contextPHID": context.as_str(),
                }}));
                format!(
                    r#"<a href="{}" class="{}" data-sigil="hovercard" data-meta="{meta}">{}</a>"#,
                    escape(&handle.uri),
                    handle.classes(),
                    handle.content()
                )
            }
        })
    }

    /// `renderLink()`.
    pub(crate) fn plain(
        &self,
        resources: &mut Resources,
        phid: &Phid,
    ) -> Result<String, PageError> {
        if let Some(name) = self.restricted_name(phid) {
            return Ok(crate::page_handles::restricted_link(
                resources, phid, name, false,
            ));
        }
        Ok(crate::hovercard::handle_link(
            resources,
            self.link(phid)?,
            false,
        ))
    }

    /// What `renderTag()` shows of a project handle: its name, its link
    /// (none for a project the viewer can't see, whose tag is
    /// "Restricted Project", locked and disabled), icon and color.
    pub(crate) fn project_tag(
        &self,
        phid: &Phid,
    ) -> Result<(String, Option<String>, String, String), PageError> {
        if let Some(name) = self.restricted_name(phid) {
            return Ok((
                name.to_owned(),
                None,
                "fa-lock".to_owned(),
                "disabled".to_owned(),
            ));
        }
        let handle = self.link(phid)?;
        let (icon, color) = self
            .projects
            .get(phid)
            .ok_or(PageError::Fallback("projects Rust can't show"))?;
        Ok((
            handle.name.clone(),
            Some(handle.uri.clone()),
            icon.clone(),
            color.clone(),
        ))
    }

    /// The name of the handle of an object the viewer can't see.
    fn restricted_name(&self, phid: &Phid) -> Option<&str> {
        if self.links.contains_key(phid) {
            return None;
        }
        self.restricted.get(phid).map(String::as_str)
    }
}

/// `renderHovercardLink()` of a handle the policy filtered: a span (it
/// has no URI) with the lock icon, its metadata first.
fn restricted_hovercard(
    resources: &mut Resources,
    phid: &Phid,
    name: &str,
    context: Option<&Phid>,
) -> String {
    let Some(context) = context else {
        return crate::page_handles::restricted_link(resources, phid, name, true);
    };
    resources.init_behavior("phui-hovercards");
    let meta = resources.add_metadata(json!({"hovercardSpec": {
        "objectPHID": phid.as_str(),
        "contextPHID": context.as_str(),
    }}));
    let icon = Icon::new("fa-lock lightgreytext").render(resources);
    format!(
        r#"<span class="phui-handle" data-sigil="hovercard" data-meta="{meta}">{icon}{}</span>"#,
        escape(name)
    )
}

/// Loads the handles of `phids`: users (with their cached pictures),
/// The events of `/transactions/showolder/` for a revision
/// (`PhabricatorApplicationTransactionShowOlderController`): the
/// transactions before `after`, drawn as the revision page's timeline
/// draws them without hiding (`buildPHUITimelineView(false)`), for the
/// sides the page's view data names (`DifferentialRevisionTimelineEngine`).
/// View data unlike the revision page's for those diffs go to PHP.
pub(crate) async fn older_events<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (revision, view_data): (&Revision, &Value),
    (cursor, quote): (
        Option<crate::herald::rule_page::TimelineCursor>,
        (&str, &str),
    ),
    resources: &mut Resources,
) -> Result<String, PageError> {
    let unusual = || PageError::Fallback("unusual view data");
    let side = |key: &str| -> Option<i64> {
        match view_data.get(key)? {
            Value::String(text) if text.bytes().all(|byte| byte.is_ascii_digit()) => {
                text.parse().ok()
            }
            Value::Number(number) => number.as_i64(),
            _ => None,
        }
    };
    let (Some(left_id), Some(right_id)) = (side("left"), side("right")) else {
        return Err(unusual());
    };
    let diffs = load_diffs(state, revision.id).await?;
    let find = |id: i64| diffs.iter().find(|diff| diff.id == id).ok_or_else(unusual);
    let (left, right) = (find(left_id)?, find(right_id)?);
    let comparison = if left.id == right.id {
        versus::Comparison::alone(contents::load_changesets_with_moves(state, right.id).await?)
    } else {
        versus::compare(
            state,
            viewer,
            &revision.phid,
            (right, contents::load_changesets(state, right.id).await?),
            (left, contents::load_changesets(state, left.id).await?),
        )
        .await?
    };
    if comparison.view_data(left.id, right.id) != *view_data {
        return Err(unusual());
    }
    let timeline = timeline::load_page(
        state,
        viewer,
        revision,
        ((left, right), &comparison),
        match cursor {
            None => timeline::Page::Older(None),
            Some(crate::herald::rule_page::TimelineCursor::After(after)) => {
                timeline::Page::Older(Some(after))
            }
            Some(crate::herald::rule_page::TimelineCursor::Before(before)) => {
                timeline::Page::Newer(before)
            }
        },
    )
    .await?;
    let handles = load_handles(state, viewer, &timeline.handles()).await?;
    let chrome = Chrome::load(state, viewer, headers).await?;
    timeline.render_older(resources, &handles, &chrome, quote)
}

/// projects, applications, diffs and revisions.
#[expect(clippy::too_many_lines, reason = "one query per kind of handle")]
pub(crate) async fn load_handles<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phids: &[Phid],
) -> Result<Handles, PageError> {
    let database = state.database();
    let config = state.config();
    let mut phids = phids.to_vec();
    phids.sort();
    phids.dedup();
    let mut links = crate::hovercard::load_handles(state, viewer, &phids).await?;
    let mut users = HashMap::new();
    let user_phids: Vec<Phid> = phids
        .iter()
        .filter(|phid| phid.phid_type() == PhidType::USER)
        .cloned()
        .collect();
    for user in phab_auth::user::load_users_by_phid(database, &user_phids).await? {
        let image = crate::profile_images::uri(database, config, &user)
            .await?
            .ok_or(PageError::Fallback("profile images PHP must cache"))?;
        users.insert(
            user.phid.clone(),
            UserFacts {
                user_name: user.user_name.clone(),
                real_name: user.real_name.clone(),
                image,
            },
        );
    }
    let project_phids: Vec<Phid> = phids
        .iter()
        .filter(|phid| phid.phid_type() == PhidType::PROJECT)
        .cloned()
        .collect();
    let mut projects = HashMap::new();
    let icons = phab_app_project::typeahead::Icons::load(config);
    for project in phab_app_project::storage::load_by_phid(database, &project_phids).await? {
        if project.parent_phid.is_some() || project.is_archived() {
            return Err(PageError::Fallback(
                "subprojects, milestones and archived projects",
            ));
        }
        let Some(Value::String(icon)) = icons.display_icon(&project) else {
            return Err(PageError::Fallback("unusual project icons"));
        };
        projects.insert(project.phid.clone(), (icon, project.color.clone()));
    }
    for phid in &phids {
        if links.contains_key(phid) {
            continue;
        }
        let handle = match phid.phid_type() {
            PhidType::APPLICATION => {
                let (name, uri) = match phid.as_str() {
                    "PHID-APPS-PhabricatorHeraldApplication" => ("Herald", "/herald/"),
                    // Closings by commit without identities.
                    "PHID-APPS-PhabricatorDiffusionApplication" => ("Diffusion", "/diffusion/"),
                    "PHID-APPS-PhabricatorHarbormasterApplication" => {
                        ("Harbormaster", "/harbormaster/")
                    }
                    _ => continue,
                };
                Handle {
                    phid: phid.clone(),
                    name: name.to_owned(),
                    uri: uri.to_owned(),
                    closed: false,
                    is_user: false,
                    availability: crate::hovercard::Availability::Full,
                }
            }
            _ => continue,
        };
        links.insert(phid.clone(), handle);
    }
    // Buildables, which the timeline's build results name, and the builds
    // of a draft's warning.
    let buildables: Vec<Phid> = phids
        .iter()
        .filter(|phid| {
            (phid.phid_type() == PhidType::new(*b"HMBB")
                || phid.phid_type() == PhidType::new(*b"HMBD"))
                && !links.contains_key(*phid)
        })
        .cloned()
        .collect();
    if !buildables.is_empty() {
        let scope = crate::harbormaster::Scope::new(state, viewer);
        let found = crate::harbormaster::load_handles(state, &scope, &buildables).await?;
        for (phid, handle) in found {
            let Some(uri) = handle.uri else { continue };
            links.insert(
                phid.clone(),
                Handle {
                    phid,
                    name: handle.full_name,
                    uri,
                    closed: handle.closed,
                    is_user: false,
                    availability: crate::hovercard::Availability::Full,
                },
            );
        }
    }
    let diffs: Vec<&Phid> = phids
        .iter()
        .filter(|phid| phid.phid_type() == PhidType::DIFF)
        .collect();
    if !diffs.is_empty() {
        let sql = format!(
            "SELECT id, phid FROM {} WHERE phid IN ({})",
            database.table("differential", "differential_diff"),
            phab_db::placeholders(diffs.len())
        );
        let found = phab_db::bind_all(
            phab_db::sqlx::query(&sql),
            diffs.iter().map(|phid| phid.as_str()),
        )
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
        for row in &found {
            let id = rows::int(row, "id")?;
            let phid = Phid::new(rows::text(row, "phid")?);
            links.insert(
                phid.clone(),
                Handle {
                    phid,
                    name: format!("Diff {id}"),
                    uri: format!("/differential/diff/{id}/"),
                    closed: false,
                    is_user: false,
                    availability: crate::hovercard::Availability::Full,
                },
            );
        }
    }
    let revisions: Vec<Phid> = phids
        .iter()
        .filter(|phid| phid.phid_type() == PhidType::REVISION)
        .cloned()
        .collect();
    if !revisions.is_empty() {
        let found = phab_app_differential::storage::load_revisions(database, &revisions).await?;
        let visible = phab_app_differential::storage::visible_revisions(
            database,
            config,
            &viewer.user.viewer(),
            found,
            state.now(),
        )
        .await
        .map_err(internal)?;
        for revision in visible {
            links.insert(
                revision.phid.clone(),
                Handle {
                    phid: revision.phid.clone(),
                    name: format!("D{}: {}", revision.id, revision.title),
                    uri: format!("/D{}", revision.id),
                    closed: revision.is_closed(),
                    is_user: false,
                    availability: crate::hovercard::Availability::Full,
                },
            );
        }
    }
    // `PhabricatorDashboardPanelPHIDType`: "W<id> <name>", closed when
    // archived (the dashboards which mention revisions in text panels).
    let panel_phids: Vec<Phid> = phids
        .iter()
        .filter(|phid| phid.phid_type() == PhidType::new(*b"DSHP"))
        .cloned()
        .collect();
    // `loadObjects()` filters every panel of a viewer who can't use
    // Dashboards (`canViewerUseQueryApplication()`): no handle.
    if !panel_phids.is_empty()
        && crate::harbormaster::can_use(state, viewer, "PhabricatorDashboardApplication").await?
    {
        let found = phab_app_dashboard::storage::load_panels(database, &panel_phids).await?;
        for panel in phab_app_dashboard::storage::visible(
            database,
            config,
            &viewer.user.viewer(),
            found,
            state.now(),
        )
        .await
        .map_err(internal)?
        {
            links.insert(
                panel.phid.clone(),
                Handle {
                    phid: panel.phid.clone(),
                    name: format!("{} {}", panel.monogram(), panel.name),
                    uri: format!("/{}", panel.monogram()),
                    closed: panel.is_archived,
                    is_user: false,
                    availability: crate::hovercard::Availability::Full,
                },
            );
        }
    }
    // `PhabricatorRepositoryCommitPHIDType`: the full name (with the hash
    // an unreachable commit was rewritten to), closed when unreachable.
    let commit_phids: Vec<Phid> = phids
        .iter()
        .filter(|phid| phid.phid_type() == PhidType::COMMIT)
        .cloned()
        .collect();
    if !commit_phids.is_empty() {
        let commits = phab_app_differential::commit::load_visible_by_phids(
            database,
            config,
            &viewer.user.viewer(),
            &commit_phids,
            state.now(),
        )
        .await
        .map_err(internal)?;
        let rewritten =
            phab_app_differential::commit::rewritten_to(database, commits.values()).await?;
        for (phid, commit) in commits {
            let (_, full_name) = commit.handle_names(rewritten.get(&phid).map(String::as_str));
            links.insert(
                phid.clone(),
                Handle {
                    phid,
                    name: full_name,
                    uri: commit.uri(),
                    closed: commit.is_unreachable,
                    is_user: false,
                    availability: crate::hovercard::Availability::Full,
                },
            );
        }
    }
    // `PhabricatorRepositoryIdentityPHIDType`: the raw name, which the
    // closings by commit of authors without an account name.
    let identities: Vec<&Phid> = phids
        .iter()
        .filter(|phid| phid.phid_type() == PhidType::new(*b"RIDT"))
        .collect();
    let mut actor_images = HashMap::new();
    if !identities.is_empty() {
        let map =
            crate::celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?;
        let avatar = map
            .uri_for_name("rsrc/image/avatar.png")
            .ok_or(PageError::Fallback(
                "resources missing from the Celerity map",
            ))?;
        let avatar = config.cdn_uri(&avatar).map_err(internal)?;
        let sql = format!(
            "SELECT id, phid, identityNameRaw, identityNameEncoding FROM {} WHERE phid IN ({})",
            database.table("repository", "repository_identity"),
            phab_db::placeholders(identities.len())
        );
        let found = phab_db::bind_all(
            phab_db::sqlx::query(&sql),
            identities.iter().map(|phid| phid.as_str()),
        )
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
        for row in &found {
            // `getUTF8StringFromStorage()` converts other encodings.
            if rows::opt_text(row, "identityNameEncoding")?
                .is_some_and(|encoding| encoding != "utf8")
            {
                continue;
            }
            let phid = Phid::new(rows::text(row, "phid")?);
            let uri = format!("/diffusion/identity/view/{}/", rows::int(row, "id")?);
            actor_images.insert(phid.clone(), (avatar.clone(), uri.clone()));
            links.insert(
                phid.clone(),
                Handle {
                    phid,
                    name: rows::text(row, "identityNameRaw")?,
                    uri,
                    closed: false,
                    is_user: false,
                    availability: crate::hovercard::Availability::Full,
                },
            );
        }
    }
    // The projects the viewer can't see: "Restricted Project"
    // (`PhabricatorHandleQuery` names the objects it filters by their
    // type), and nothing else of them.
    let restricted = projects
        .keys()
        .filter(|phid| !links.contains_key(*phid))
        .map(|phid| (phid.clone(), "Restricted Project".to_owned()))
        .collect();
    Ok(Handles {
        links,
        users,
        projects,
        actor_images,
        bugzilla: config.nonempty_string("bugzilla.url").map(str::to_owned),
        restricted,
    })
}

/// `/D<id>/new/` (`filter=new`): the notice `getOldDiffID()` adds to the
/// page's warnings: a warning when it shows all the changes, a notice when
/// it compares the diff with the one of the viewer's last action.
pub(crate) struct NewChanges {
    /// The title and the text of the `PHUIInfoView`.
    pub(crate) notice: Option<(&'static str, &'static str)>,
}

/// The `id` of a query string of `id` and `vs` parameters, each at most
/// once and a plain positive integer, `large`, and parameters the
/// controller doesn't read (ignored like PHP, kept in the request URI the
/// download link alters): plain names and values, each once. Other query
/// strings are PHP's.
fn diff_parameters(query: Option<&str>) -> Result<Option<String>, PageError> {
    let Some(query) = query else {
        return Ok(None);
    };
    let mut requested = None;
    let mut seen = Vec::new();
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            return Err(PageError::Fallback("a query string"));
        };
        // `large`: the expanded large diff, which only changes a large
        // diff's page (left to PHP) but for the request URI the download
        // link keeps.
        if key == "large"
            && !seen.contains(&key)
            && !value.is_empty()
            && value.bytes().all(|byte| byte.is_ascii_alphanumeric())
        {
            seen.push(key);
            continue;
        }
        // `PhutilURI` writes plain names and values back as they are.
        let plain = |text: &str| {
            !text.is_empty()
                && text
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
        };
        if !matches!(key, "id" | "vs" | "large" | "download")
            && !key.starts_with("__")
            && !key.starts_with("id")
            && !key.starts_with("vs")
            && plain(key)
            && plain(value)
            && !seen.contains(&key)
        {
            seen.push(key);
            continue;
        }
        // The history form's Base radio has no value: browsers send
        // `vs=on`, which `getInt()` reads as 0 (no comparison).
        if key == "vs"
            && !seen.contains(&key)
            && !value.is_empty()
            && value.bytes().all(|byte| byte.is_ascii_alphabetic())
        {
            seen.push(key);
            continue;
        }
        // The history table's "Base" row links to `?id=`, which
        // `getInt()` reads as 0: the active diff, the empty value kept in
        // the request URI.
        if key == "id" && value.is_empty() && !seen.contains(&key) {
            seen.push(key);
            continue;
        }
        if !matches!(key, "id" | "vs")
            || seen.contains(&key)
            || value.is_empty()
            || value.starts_with('0')
            || value.len() >= 18
            || !value.bytes().all(|byte| byte.is_ascii_digit())
        {
            return Err(PageError::Fallback("a query string"));
        }
        seen.push(key);
        if key == "id" {
            requested = Some(value.to_owned());
        }
    }
    Ok(requested)
}

/// `GET /D<id>` (or `/D<id>/new/`, with `new_changes`) in the Phabricator
/// style, for a revision the viewer can see.
#[expect(
    clippy::too_many_lines,
    reason = "the controller's steps, in the order PHP renders them"
)]
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    revision: Revision,
    (query, versus): (Option<&str>, Option<i64>),
    new_changes: Option<NewChanges>,
) -> Result<Response, PageError> {
    // `__ajax__` on a GET of the page (not Quicksand's) draws the same
    // page; the request URI the download link keeps holds it.
    let raw_query = query;
    let without_ajax = query.map(|query| {
        query
            .split('&')
            .filter(|pair| pair.split('=').next() != Some("__ajax__"))
            .collect::<Vec<_>>()
            .join("&")
    });
    let query = if without_ajax.as_deref() == query {
        query
    } else {
        without_ajax.as_deref()
    };
    if let Some(reason) = page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    // `?id=`: the diff shown (`getNewDiffID()`), and `?vs=`, the diff it is
    // compared with (`getOldDiffID()`, which the caller checked: `versus`),
    // and `large`; other parameters (`download`...) are PHP's.
    let query = query.filter(|query| !query.is_empty());
    if raw_query.is_some_and(|query| !query.is_empty()) && new_changes.is_some() {
        return Err(PageError::Fallback("a query string"));
    }
    let requested = diff_parameters(query)?;
    // `buildCurtain()`: the request's URI with `download=true`.
    let download_uri = match (
        raw_query.filter(|query| !query.is_empty()),
        new_changes.is_some(),
    ) {
        (_, true) => format!("/D{}/new/?download=true", revision.id),
        (Some(query), false) => format!("/D{}?{query}&download=true", revision.id),
        (None, false) => format!("/D{}?download=true", revision.id),
    };
    let database = state.database();
    let config = state.config();
    let user = &viewer.user;
    let view_policy = match policy_name(&revision.view_policy) {
        Some((icon, name)) => Some((icon.to_owned(), name.to_owned())),
        // A single user's policy (`TYPE_USER`): the user's handle's full
        // name, "username (Real Name)", and `fa-user`.
        None if Phid::new(revision.view_policy.as_str()).phid_type() == PhidType::USER => {
            phab_auth::user::load_users_by_phid(
                database,
                &[Phid::new(revision.view_policy.as_str())],
            )
            .await?
            .pop()
            .map(|user| {
                let name = if user.real_name.is_empty() {
                    user.user_name
                } else {
                    format!("{} ({})", user.user_name, user.real_name)
                };
                ("fa-user".to_owned(), name)
            })
        }
        None => None,
    };
    let (Some(view_policy), Some(_)) = (view_policy, policy_name(&revision.edit_policy)) else {
        return Err(PageError::Fallback(
            "policies other than global and custom ones",
        ));
    };
    // A logged-out visitor of a public install.
    let logged_out = viewer.is_anonymous();
    // The timeline accepts rows whose view policy is "public" or "users"
    // without a policy check: right for users, but PHP's filter hides the
    // "users" ones from a logged-out visitor. PHP writes "public" for
    // these rows; a visitor of a revision with any other row is PHP's.
    if logged_out && has_rows_not_public(state, revision.phid.as_str()).await? {
        return Err(PageError::Fallback("logged out"));
    }
    // `CAN_EDIT`: the edit actions, and the comment actions which need it.
    // Every user passes "public" and "users"; a logged-out visitor passes
    // neither (the edit capability doesn't allow "public").
    let can_edit = (!logged_out && matches!(revision.edit_policy.as_str(), "public" | "users"))
        || phab_app_differential::storage::can_edit(
            database,
            config,
            &user.viewer(),
            &revision,
            state.now(),
        )
        .await
        .map_err(internal)?;
    let author_phid = revision
        .author_phid
        .clone()
        .ok_or(PageError::Fallback("revisions without an author"))?;
    let properties = revision_properties(state, &revision.phid).await?;
    // `getShouldBroadcast()`: `draft.broadcast`, true by default.
    let broadcast = properties
        .get("draft.broadcast")
        .is_none_or(phab_core::php::is_truthy);
    // Mozilla's "Request Review" of others' drafts: members of the
    // "secure-revision" project (an omnipotent query by name).
    let secure_member = revision.status == "draft"
        && revision.author_phid.as_ref() != Some(&user.phid)
        && secure_revision_member(state, &user.phid).await?;
    let details = phab_app_differential::details::load_details(database, &revision.phid)
        .await?
        .ok_or(PageError::NotFound)?;
    let diffs = load_diffs(state, revision.id).await?;
    // The revision's active diff, its latest, and the diff shown: the one
    // asked for if it is the revision's, or else the latest.
    let active = diffs
        .last()
        .cloned()
        .ok_or(PageError::Fallback("revisions without diffs"))?;
    let target = requested
        .as_deref()
        .and_then(|id| diffs.iter().find(|diff| diff.id.to_string() == id))
        .cloned()
        .unwrap_or_else(|| active.clone());
    // The revision's repository, whose symbols the changesets look up, and
    // whether the diff shown is in it (its paths link to Diffusion).
    let repository = match &revision.repository_phid {
        Some(phid) => Some(load_repository(state, viewer, phid).await?),
        None => None,
    };
    // `?vs=`: the diff the one shown is compared with.
    let vs_diff = versus
        .and_then(|id| diffs.iter().find(|diff| diff.id == id))
        .cloned();
    let in_repository = |diff: &DiffRow| match &diff.repository_phid {
        None => Ok(false),
        Some(phid) if revision.repository_phid.as_ref().map(Phid::as_str) == Some(phid) => Ok(true),
        Some(_) => Err(PageError::Fallback("diffs of another repository")),
    };
    let diff_in_repository = in_repository(&target)?;
    let versus_in_repository = vs_diff.as_ref().map(in_repository).transpose()?;
    for diff in std::iter::once(&target).chain(&vs_diff) {
        if diff
            .source_control_path
            .as_deref()
            .is_some_and(|path| !path.starts_with('/') || path.contains(['?', '#']))
        {
            return Err(PageError::Fallback("unusual source paths"));
        }
    }
    let onto = target_branch(state, &target).await?;
    let versus_onto = match &vs_diff {
        Some(diff) => target_branch(state, diff).await?,
        None => None,
    };
    // `commitsForLinks`: a base revision Diffusion knows links to its
    // commit (`withIdentifiers()` of the bases, keyed by the commits'
    // identifiers, which the history looks up by the base as written).
    let mut bases: Vec<String> = diffs
        .iter()
        .filter_map(|diff| diff.base_revision.clone())
        .filter(|base| !base.is_empty())
        .collect();
    bases.sort();
    bases.dedup();
    let mut diffs = diffs;
    if !bases.is_empty() {
        let known: HashMap<String, String> = phab_app_differential::commit::load_visible_matching(
            database,
            config,
            &user.viewer(),
            &bases,
            state.now(),
        )
        .await
        .map_err(internal)?
        .into_iter()
        .map(|commit| (commit.identifier.clone(), commit.uri()))
        .collect();
        for diff in &mut diffs {
            diff.base_uri = diff
                .base_revision
                .as_ref()
                .and_then(|base| known.get(base))
                .cloned();
        }
    }
    // `loadHarbormasterData()` of the diffs shown: their builds, and the
    // unit tests of the diff shown.
    let mut target_builds =
        crate::harbormaster::revision::diff_builds(state, viewer, &target.phid).await?;
    let versus_builds = match vs_diff.as_ref().filter(|diff| diff.id != target.id) {
        Some(diff) => {
            Some(crate::harbormaster::revision::diff_builds(state, viewer, &diff.phid).await?)
        }
        None => None,
    };
    // `loadCoverageMap()`: the table of contents' coverage columns.
    // Read only when some result has coverage.
    let coverage = if has_coverage(state, &target.phid).await? {
        crate::harbormaster::revision::coverage_map(state, viewer, &target.phid).await?
    } else {
        HashMap::new()
    };
    // `loadHistoryDiffStatus()`: diffs whose builds failed unit tests show
    // failures in the history.
    let broken = broken_diffs(state, &diffs).await?;
    for diff in &mut diffs {
        if broken.contains(&diff.phid) {
            diff.unit_status = 3;
        }
    }
    // `DifferentialLocalCommitsView`: the "Commits" tab.
    let local_commits =
        crate::local_commits::load(state, &user.viewer(), revision.id, target.id).await?;
    let reviewers = load_reviewers(state, &revision.phid).await?;
    let settings = comment::Settings::load(config);
    let authority = reviewer_authority(state, &revision, &reviewers, &user.phid, settings).await?;
    if reviewers.iter().any(|reviewer| {
        !matches!(
            reviewer.phid.phid_type(),
            PhidType::USER | PhidType::PROJECT
        )
    }) {
        return Err(PageError::Fallback("package reviewers"));
    }
    let mut header_warning = reviewers_warning(state, &revision, &reviewers)
        .await?
        .map(RevisionWarning::Text);
    // `DifferentialDraftField::getWarningsForRevisionHeader()`: a draft
    // held as such (`draft.hold`) says so; another names the builds which
    // hold it (`loadImpactfulBuilds()`): those which failed, or else those
    // still to pass.
    if revision.status == "draft" {
        if header_warning.is_some() {
            return Err(PageError::Fallback("several revision warnings"));
        }
        let held = properties
            .get("draft.hold")
            .is_some_and(phab_core::php::is_truthy);
        let (failed, waiting) = if held {
            (Vec::new(), Vec::new())
        } else {
            crate::harbormaster::revision::draft_builds(state, viewer, &active.phid).await?
        };
        header_warning = Some(if !failed.is_empty() {
            RevisionWarning::Builds {
                failed: true,
                phids: failed,
            }
        } else if !waiting.is_empty() {
            RevisionWarning::Builds {
                failed: false,
                phids: waiting,
            }
        } else {
            RevisionWarning::Text(
                "This is a draft revision that has not yet been submitted for review.",
            )
        });
    }
    // `DifferentialRevisionGraph`: the "Stack" tab.
    let stack = stack::Stack::load(state, viewer, &revision.phid).await?;
    let custom = custom_fields(state, &revision.phid).await?;
    // The bug's field index (`PhabricatorHash::digestForIndex()` of the
    // field key) and the others Rust shows.
    let bug_index = phab_core::hash::digest_for_index(b"differential:bugzilla-bug-id");
    let uplift_index = phab_core::hash::digest_for_index(b"differential:uplift-request");
    let uplift = uplift_remarkup(custom.get(&uplift_index).map(String::as_str))?;
    let bug_id: i64 = custom.get(&bug_index).map_or(0, |value| int_cast(value));
    // Mozilla's AI change: its box (`DifferentialAIChangeView`) and the
    // "Approve AI Change" comment action.
    let ai_change = crate::ai_change::load(database, &revision).await?;
    let ai_change_diff = crate::ai_change::approvable_diff(&ai_change, &revision, user);
    let ai_box = ai_box::load(state, viewer, &revision, &ai_change).await?;
    let files = referenced_files(state, &revision.phid).await?;
    // `PhabricatorFlagsUIEventListener`: the viewer's flag
    // (`loadUserFlag()`), which "Remove <color> Flag" removes.
    let flag = {
        let sql = format!(
            "SELECT id, color FROM {} WHERE ownerPHID = ? AND type = 'DREV' AND objectPHID = ?",
            database.table("flag", "flag")
        );
        match phab_db::sqlx::query(&sql)
            .bind(user.phid.as_str())
            .bind(revision.phid.as_str())
            .fetch_optional(database.pool())
            .await
            .map_err(DbError::from)?
        {
            None => None,
            Some(row) => {
                let color = rows::int(&row, "color")?;
                let (name, icon) =
                    flag_color(color).ok_or(PageError::Fallback("flags of unusual colors"))?;
                Some((rows::int(&row, "id")?, name, icon))
            }
        }
    };
    let draft = comment::load_draft(state, &revision.phid, &user.phid).await?;
    let muted = !edges::load_destination_phids(
        database,
        std::slice::from_ref(&revision.phid),
        &[edges::MUTED_BY],
        Some(std::slice::from_ref(&user.phid)),
    )
    .await?
    .is_empty();

    // The settings of the paths panel.
    let preferences = phab_app_settings::preferences::load(database, &user.phid)
        .await
        .map_err(internal)?;
    let global = phab_app_settings::preferences::load_global(database)
        .await
        .map_err(internal)?;
    let setting = |key| crate::hovercard::setting(&preferences, global.as_ref(), key);
    // `getIsVisible()`: the paths panel the viewer chose to show. A
    // visitor's is the global default (`getUserSetting()` reads
    // `loadGlobalSettings()` for a viewer without a PHID): a global default
    // showing it, whose panel for visitors Rust hasn't compared with PHP's,
    // goes to PHP.
    let paths_visible =
        setting("nav-collapsed").is_some_and(|value| phab_core::php::is_truthy(&value));
    if logged_out && paths_visible {
        return Err(PageError::Fallback(
            "a global default showing visitors the paths panel",
        ));
    }
    // Mozilla's merge conflict status (`DifferentialMergeConflictStatusField`
    // in the details), which the worker stores on updated revisions.
    let scope = crate::harbormaster::Scope::new(state, viewer);
    let merge_conflict =
        phab_app_differential::merge_conflict::property_view(&scope.request(), &revision)
            .await
            .map_err(crate::harbormaster::method_error)?;
    // `newEditorURIEngine()`: in a repository, the changesets carry the
    // viewer's external editor links (`editorURITemplate`), from PHP's
    // settings cache.
    if repository.is_some()
        && setting("editor").is_some_and(|value| phab_core::php::is_truthy(&value))
    {
        return Err(PageError::Fallback("an external editor setting"));
    }
    let width = match setting("filetree.width") {
        None => 240,
        Some(Value::Number(number)) => number.as_i64().unwrap_or(0),
        Some(Value::String(text)) => int_cast(&text),
        Some(_) => return Err(PageError::Fallback("unusual panel widths")),
    };
    let width = if width == 0 {
        240
    } else {
        width.clamp(150, 512)
    };

    // The changesets of the diff shown, and of the one it is compared with.
    let comparison = match &vs_diff {
        None => {
            versus::Comparison::alone(contents::load_changesets_with_moves(state, target.id).await?)
        }
        Some(diff) => {
            versus::compare(
                state,
                viewer,
                &revision.phid,
                (&target, contents::load_changesets(state, target.id).await?),
                (diff, contents::load_changesets(state, diff.id).await?),
            )
            .await?
        }
    };
    let changesets = &comparison.changesets;
    if changesets.len() + comparison.hidden > 100 {
        return Err(PageError::Fallback("large diffs"));
    }
    // `loadOtherRevisions()`: the "Similar" tab.
    let mut similar = None;
    let repository_view = match &repository {
        Some(repository) => {
            // The controller's `$repository` is the revision's by now
            // (whatever the diff's): the other revisions and the paths in
            // Diffusion follow it.
            let others =
                other_revisions(state, viewer, &revision, repository, &target, changesets).await?;
            if !others.is_empty() {
                similar =
                    Some(crate::revision_list::RevisionList::load(state, viewer, others).await?);
            }
            Some(contents::RepositoryView::new(
                state.config(),
                &repository.0,
                true,
                target.source_control_path.as_deref(),
            )?)
        }
        None => None,
    };

    let subscribers = edges::load_destination_phids(
        database,
        std::slice::from_ref(&revision.phid),
        &[edges::OBJECT_HAS_SUBSCRIBER],
        None,
    )
    .await?;
    // `PhabricatorSubscriptionsCurtainExtension` sorts with the handles
    // of up to 100 subscribers; more, and projects (their profile
    // images), are PHP's.
    if subscribers.len() > 100
        || subscribers
            .iter()
            .any(|phid| phid.phid_type() != PhidType::USER)
    {
        return Err(PageError::Fallback("subscribers other than users"));
    }
    let projects = edges::load_destination_phids(
        database,
        std::slice::from_ref(&revision.phid),
        &[edges::OBJECT_HAS_PROJECT],
        None,
    )
    .await?;
    // `DifferentialCommitsField`: the commits (`getCommitPHIDs()`, as the
    // edges list them).
    let commits = edges::load_destination_phids(
        database,
        std::slice::from_ref(&revision.phid),
        &[edges::REVISION_HAS_COMMIT],
        None,
    )
    .await?;
    // `buildTransactions()`: the left diff is the one compared with.
    let left = vs_diff.as_ref().unwrap_or(&target);
    let mut timeline =
        timeline::load(state, viewer, &revision, (left, &target), &comparison).await?;
    // `isRevisionPrivate()` queries the "secure-revision" project of a
    // tagged revision with `executeOne()`: when a logged-out visitor can't
    // see it, PHP's policy exception is its login page.
    if logged_out
        && !projects.is_empty()
        && crate::revision::secure_project(state, &user.viewer())
            .await?
            .is_none()
    {
        return Err(PageError::Fallback("logged out"));
    }
    // A logged-out visitor's comment area (`buildEditEngineCommentView()`):
    // "Log In to Comment" when they can see an edit form of revisions,
    // nothing otherwise (`setNoPermission()`), the timeline then ending
    // (`setShouldTerminate()`). The button's `next` is the request URI,
    // which Rust writes for pages without a query string.
    let login_next = if new_changes.is_some() {
        request_uri(&format!("/D{}/new/", revision.id), raw_query)
    } else {
        request_uri(&format!("/D{}", revision.id), raw_query)
    };
    let logged_out_form = if logged_out {
        let visible =
            crate::web_edit::logged_out_sees_edit_form(state, "differential.revision").await?;
        timeline.terminate = !visible;
        Some(visible)
    } else {
        None
    };
    // `isRevisionPrivate()`: tagged with the "secure-revision" project.
    let secure_project = if projects.is_empty() {
        None
    } else {
        crate::revision::secure_project(state, &user.viewer())
            .await?
            .filter(|secure| projects.contains(secure))
    };
    let secure = secure_project.is_some();
    // `createPublicDependencyWarning()`: the open revisions depending on a
    // secure revision which aren't secure themselves.
    let public_children = match (&secure_project, &stack) {
        (Some(secure_phid), Some(stack)) => {
            let open: Vec<Phid> = stack
                .reachable(edges::REVISION_DEPENDED_ON_BY_REVISION)
                .into_iter()
                .filter(|child| !child.is_closed())
                .map(|child| child.phid.clone())
                .collect();
            let private: std::collections::HashSet<Phid> = edges::load_edges(
                database,
                &open,
                &[edges::OBJECT_HAS_PROJECT],
                Some(std::slice::from_ref(secure_phid)),
            )
            .await?
            .into_iter()
            .map(|edge| edge.src)
            .collect();
            open.iter()
                .filter(|&child| !private.contains(child))
                .count()
        }
        _ => 0,
    };
    let application_menu = crate::revision_list::application_menu(state, viewer).await?;
    // The summary and the test plan (`PHUIRemarkupView`).
    let mut blocks = Vec::new();
    for text in [&details.summary, &details.test_plan] {
        blocks.push(if text.is_empty() {
            None
        } else {
            Some(div(
                "phabricator-remarkup",
                &crate::remarkup::render_phui_views(state, &user.viewer(), &[text.as_str()])
                    .await?
                    .remove(0),
            ))
        });
    }
    let test_plan = blocks.pop().flatten();
    let summary = blocks.pop().flatten();
    // The uplift request's `PHUIRemarkupView`, numbered as the property
    // list renders it.
    let uplift = match &uplift {
        Some(text) => Some(
            crate::remarkup::render_phui_views(state, &user.viewer(), &[text.as_str()])
                .await?
                .remove(0),
        ),
        None => None,
    };

    let mut phids: Vec<Phid> = reviewers
        .iter()
        .map(|reviewer| reviewer.phid.clone())
        .collect();
    phids.extend(subscribers.iter().cloned());
    phids.extend(commits.iter().cloned());
    phids.extend(projects.iter().cloned());
    phids.extend(ai_box.iter().flat_map(ai_box::AiBox::handles).cloned());
    phids.push(author_phid.clone());
    phids.push(user.phid.clone());
    phids.extend(timeline.handles());
    if let Some(stack) = &stack {
        phids.extend(stack.authors());
    }
    if let Some(RevisionWarning::Builds { phids: builds, .. }) = &header_warning {
        phids.extend(builds.iter().cloned());
    }
    let handles = load_handles(state, viewer, &phids).await?;
    let subscriber_panel =
        subscriber_panel(state, &revision, &handles, &subscribers, &user.phid).await?;
    let storage = phab_app_files::storage::Engines::from_config(config)
        .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?;
    let chrome = Chrome::load(state, viewer, headers).await?;

    // The controller.
    let mut resources = Resources::new(0);
    let monogram = format!("D{}", revision.id);
    let bugzilla = config.nonempty_string("bugzilla.url").unwrap_or("");
    // `DifferentialRevisionWarning`: the security warning renders now.
    let moz_warnings = secure.then(|| {
        layout::info_view_icon(
            &mut resources,
            "warning",
            Some("This is a secure revision."),
            Some(
                "Please use the CC list of the associated bug in Bugzilla to manage access and \
                 subscribership of this revision. Changes made here may be overwritten.<br/>\
                 Please do not land this revision using `arc land` to prevent data leakage.",
            ),
        )
    });
    // `createPublicDependencyWarning()`: the graph's table is built, and
    // dropped.
    let mut moz_warnings = moz_warnings;
    if let (Some(warnings), Some(stack)) = (moz_warnings.as_mut(), &stack) {
        stack.render_traces(&mut resources, None);
        if public_children > 0 {
            let plural = if public_children > 1 { "s" } else { "" };
            warnings.push_str(&layout::info_view_icon(
                &mut resources,
                "warning",
                Some(&format!(
                    "A public revision{plural} is depending on this secure revision."
                )),
                Some(&format!(
                    "Please change the child revision{plural} to private by setting the \
                     security flag in Bugzilla."
                )),
            ));
        }
    }
    // `buildSubheaderView()`.
    let author = handles.plain(&mut resources, &author_phid)?;
    let author_facts = handles
        .users
        .get(&author_phid)
        .ok_or(PageError::Fallback("authors who aren't users"))?;
    let subheader = format!(
        "Authored by <strong>{author}</strong> on {}.",
        escape(&chrome.datetime(details.date_created))
    );
    // `buildDetails()`: the field list's values render now, the commits'
    // links (`renderHandleList()`) among them.
    let commit_links = if commits.is_empty() {
        None
    } else {
        let mut links = Vec::new();
        for commit in &commits {
            links.push(handles.hovercard(&mut resources, commit, None)?);
        }
        Some(links.join("<br />"))
    };
    // `DifferentialMergeConflictStatusField`, after the fields of
    // `differential.fields`: its rows render now, their tooltips' metadata
    // with them.
    let merge_conflict = merge_conflict
        .as_ref()
        .map(|view| merge_conflict_status(&mut resources, &chrome, view, !secure));
    // `buildCurtain()`: the action list's ID.
    let action_list_id = resources.unique_id();
    // `buildRevisionWarnings()`: the warnings' texts render now, with the
    // handle lists they name.
    let header_warning = match &header_warning {
        Some(warning) => Some(warning.render(&mut resources, &handles)?),
        None => None,
    };
    // The stack's graph (`newGraphTable()`), with its height.
    let stack_traces = stack
        .as_ref()
        .map(|stack| stack.render_traces(&mut resources, Some(34)));
    let contents_box_id = resources.unique_id();
    resources.require("differential-core-view-css");
    resources.init_behavior_with(
        "differential-revision-contents-float",
        json!({
            "boxID": contents_box_id,
            "floatLabel": "Float",
            "dockLabel": "Dock",
            "shortcutLabel": "Float or dock the revision contents.",
        }),
    );
    // `setTransactionTimeline()`: the comment's textarea ID.
    let comment_id = resources.unique_id();

    // The page: the formation and its content.
    let view_data = comparison.view_data(left.id, target.id);
    let key_item = |name: &str, icon: &str, key: &'static str| ListItem {
        icon: Some(icon.to_owned()),
        key_command: Some(key),
        ..ListItem::link(name, "#")
    };
    let formation = Formation {
        header_text: "Paths",
        width,
        visible: paths_visible,
        min_width: 150,
        max_width: 512,
        // `DifferentialFileTreeEngine`: a logged-out visitor's panel has no
        // settings and no "Add Comment".
        expander_tooltip: (!logged_out).then_some("Show Paths Panel"),
        visible_key: (!logged_out).then_some("nav-collapsed"),
        width_key: (!logged_out).then_some("filetree.width"),
        head: vec![key_item("Table of Contents", "fa-list", "t")],
        tail: (!logged_out)
            .then(|| key_item("Add Comment", "fa-comment-o", "x"))
            .into_iter()
            .chain([
                key_item("Hide Panel", "fa-chevron-left", "f"),
                key_item("Keyboard Reference", "fa-keyboard-o", "?"),
            ])
            .collect(),
        footer: chrome.footer().to_owned(),
    };
    let mut failure: Option<PageError> = None;
    let body = formation.render(&mut resources, |resources, formation_id| {
        let crumbs = crate::phui::views::crumbs(
            resources,
            &[],
            &[
                Crumb {
                    name: DIFFERENTIAL.name.to_owned(),
                    href: Some("/differential/".to_owned()),
                    icon: Some(DIFFERENTIAL.icon.to_owned()),
                },
                Crumb {
                    name: monogram.clone(),
                    href: None,
                    icon: None,
                },
            ],
            true,
        );

        // The main column: the security warnings, then the AI change's
        // box, which renders now.
        let mut main = moz_warnings.clone().unwrap_or_default();
        if let Some(ai_box) = &ai_box {
            match ai_box::render(resources, &handles, ai_box) {
                Ok(html) => main.push_str(&html),
                Err(error) => {
                    failure = Some(error);
                    return String::new();
                }
            }
        }
        // `buildRevisionWarnings()`, rendered with the main column.
        if let Some(warning) = &header_warning {
            main.push_str(&layout::info_view_icon(
                resources,
                "warning",
                None,
                Some(warning),
            ));
        }
        match details_box(
            resources,
            &handles,
            &DetailFacts {
                reviewers: &reviewers,
                target: &active,
                bug_id,
                bugzilla,
                summary: summary.clone(),
                test_plan: test_plan.clone(),
                authority: &authority,
                commits: commit_links.clone(),
                merge_conflict: merge_conflict.clone(),
                uplift: uplift.clone(),
            },
        ) {
            Ok(html) => main.push_str(&html),
            Err(error) => {
                failure = Some(error);
                return String::new();
            }
        }
        // `getDiffTabLabels()`: the diff compared with, then the diff shown.
        let repository_handle = |in_repository: bool| {
            repository
                .as_ref()
                .filter(|_| in_repository)
                .map(|(_, handle)| handle)
        };
        let mut detail_tabs = Vec::new();
        if let Some(diff) = vs_diff.as_ref().filter(|diff| diff.id != target.id) {
            detail_tabs.push(DetailTab {
                label: format!("Left (Diff {})", diff.id),
                repository: repository_handle(versus_in_repository.unwrap_or(false)),
                branch: branch_description(diff, versus_onto.as_deref()),
                builds: versus_builds
                    .as_ref()
                    .and_then(|builds| builds.build_status.as_ref()),
            });
        }
        detail_tabs.push(DetailTab {
            label: if detail_tabs.is_empty() {
                format!("Diff {}", target.id)
            } else {
                format!("Right (Diff {})", target.id)
            },
            repository: repository_handle(diff_in_repository),
            branch: branch_description(&target, onto.as_deref()),
            builds: target_builds.build_status.as_ref(),
        });
        main.push_str(&diff_detail_box(resources, detail_tabs));
        // `buildUnitMessagesView()`.
        if let Some(summary) = target_builds.unit_tests.take() {
            main.push_str(&crate::harbormaster::phabricator::unit_box(
                resources, summary,
            ));
        }
        match timeline.render(
            resources,
            &handles,
            &chrome,
            &comment_id,
            &monogram,
            &view_data,
        ) {
            Ok(html) => main.push_str(&html),
            Err(error) => {
                failure = Some(error);
                return String::new();
            }
        }

        // The curtain.
        let side = match curtain(
            resources,
            &handles,
            &CurtainFacts {
                revision: &revision,
                action_list_id: &action_list_id,
                csrf: &viewer.csrf_token,
                download_uri: &download_uri,
                filter_new: new_changes.is_some(),
                can_edit,
                subscribed: subscribers.contains(&user.phid),
                auto_subscribed: author_phid == user.phid
                    || reviewers.iter().any(|reviewer| {
                        reviewer.phid == user.phid && reviewer.status != "resigned"
                    }),
                muted,
                projects: &projects,
                files: &files,
                chrome: &chrome,
                subscribers: &subscriber_panel,
                viewer: &user.phid,
                logged_out,
                flag,
            },
        ) {
            Ok(html) => html,
            Err(error) => {
                failure = Some(error);
                return String::new();
            }
        };

        // The footer: the anchor, `getOldDiffID()`'s warning, the contents.
        let mut footer = layout::anchor(resources, "toc", true);
        if let Some((title, text)) = new_changes.as_ref().and_then(|new| new.notice) {
            // "New Changes Shown", with a diff to compare with, is a notice.
            let severity = if vs_diff.is_some() {
                "notice"
            } else {
                "warning"
            };
            footer.push_str(&layout::info_view_icon(
                resources,
                severity,
                Some(title),
                Some(&escape(text)),
            ));
        }
        if comparison.hidden > 0 {
            footer.push_str(&layout::info_view_icon(
                resources,
                "notice",
                Some("Showing Only Differences"),
                Some(&escape(&format!(
                    "This revision modifies {} more files that are hidden because they were not \
                     modified between selected diffs and they have no inline comments.",
                    comparison.hidden
                ))),
            ));
        }
        match contents::contents_box(
            resources,
            &contents_box_id,
            (&target, vs_diff.as_ref()),
            &diffs,
            (changesets, &coverage),
            // PHI811: with the paths panel shown, "History" is selected.
            (
                &chrome,
                revision.id,
                if paths_visible { "history" } else { "files" },
            ),
            extra_tabs(
                local_commits.as_ref(),
                stack.as_ref().zip(stack_traces.as_deref()),
                similar.as_ref(),
                (&handles, &chrome),
            ),
        ) {
            Ok(html) => footer.push_str(&html),
            Err(error) => {
                failure = Some(error);
                return String::new();
            }
        }
        footer.push_str(&contents::changeset_list(
            resources,
            &contents::ListSource::Revision {
                target: &target,
                revision_id: revision.id,
                vs_map: &comparison.vs_map,
            },
            repository_view.as_ref(),
            changesets,
            formation_id,
            logged_out,
        ));
        if let Some(visible) = logged_out_form {
            if visible {
                footer.push_str(&crate::phui::comment::login_to_comment(
                    resources,
                    &login_next,
                ));
            }
        } else {
            match comment::render(
                resources,
                &comment::Facts {
                    revision: &revision,
                    reviewers: &reviewers,
                    viewer: &user.phid,
                    authority: &authority,
                    can_edit,
                    active_diff: &active.phid,
                    settings,
                    draft: &draft,
                    projects: &projects,
                    subscribers: &subscribers,
                    handles: &handles,
                    comment_id: &comment_id,
                    csrf: &viewer.csrf_token,
                    viewer_image: &chrome_image(&handles, &user.phid),
                    view_data: &view_data,
                    chunk_threshold: storage.chunk_threshold(),
                    broadcast,
                    secure_member,
                    ai_change_diff,
                },
            ) {
                Ok(html) => footer.push_str(&html),
                Err(error) => {
                    failure = Some(error);
                    return String::new();
                }
            }
        }

        // The header, then the two columns.
        let (status_name, status_icon, status_color) =
            status_tag(&revision.status).unwrap_or(("Unknown", "fa-question", "grey"));
        let header = Header {
            text_html: Some(markup_header(&revision.title, bugzilla)),
            icon: Some("fa-cog".to_owned()),
            action_list_id: Some(action_list_id.clone()),
            status: Some(Tag {
                name: status_name.to_owned(),
                icon: Some(status_icon.to_owned()),
                color: Some(status_color.to_owned()),
                view: TagView::default(),
                ..Tag::default()
            }),
            policy: Some((
                revision.phid.as_str().to_owned(),
                view_policy.0.clone(),
                view_policy.1.clone(),
            )),
            // `buildHeader()`: a revision which doesn't broadcast yet is
            // tagged as a draft too.
            tags: if broadcast || revision.status == "draft" {
                Vec::new()
            } else {
                vec![Tag {
                    name: "Draft".to_owned(),
                    icon: Some("fa-spinner".to_owned()),
                    color: Some("pink".to_owned()),
                    view: TagView::default(),
                    ..Tag::default()
                }]
            },
            ..Header::default()
        }
        .render(resources);
        let subheader = layout::head_thing(
            resources,
            Some((
                &author_facts.image,
                &format!("/p/{}/", author_facts.user_name),
            )),
            &subheader,
        );
        let column = two_column(resources, &header, &subheader, &main, &side, &footer);
        format!("{crumbs}{column}")
    });
    if let Some(error) = failure {
        return Err(error);
    }
    let page = Page {
        title: format!("{monogram} {}", revision.title),
        application: &DIFFERENTIAL,
        crumb_actions: Vec::new(),
        crumbs: Vec::new(),
        crumbs_border: true,
        nav: None,
        application_menu,
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}

/// The viewer's picture, for the comment form.
fn chrome_image(handles: &Handles, viewer: &Phid) -> String {
    handles
        .users
        .get(viewer)
        .map(|user| user.image.clone())
        .unwrap_or_default()
}

/// `PHUITwoColumnView` with a header, a subheader, a curtain and a footer,
/// all rendered by the caller (main column, side column, footer, header:
/// PHP's order).
fn two_column(
    resources: &mut Resources,
    header: &str,
    subheader: &str,
    main: &str,
    side: &str,
    footer: &str,
) -> String {
    resources.require("phui-two-column-view-css");
    let main = div("phui-main-column", main);
    let side = div("phui-side-column", side);
    let table = div(
        "phui-two-column-content",
        &div("phui-two-column-row grouped", &format!("{side}{main}")),
    );
    let footer = div("phui-two-column-content phui-two-column-footer", footer);
    let container = div(
        "phui-two-column-container",
        &format!(
            "{}{}{table}{footer}",
            div("phui-two-column-header", header),
            div("phui-two-column-subheader", subheader)
        ),
    );
    TagView::default().render(
        resources,
        "div",
        Attrs::new().with(
            "class",
            "phui-two-column-view phui-side-column-right with-subheader",
        ),
        Some(&container),
    )
}

/// What the details box shows.
struct DetailFacts<'a> {
    reviewers: &'a [ReviewerRow],
    target: &'a DiffRow,
    bug_id: i64,
    bugzilla: &'a str,
    /// The rendered summary and test plan, with their metadata marks.
    summary: Option<String>,
    test_plan: Option<String>,
    /// The reviewers the viewer has authority over, highlighted.
    authority: &'a [Phid],
    /// The commits' links (`DifferentialCommitsField`).
    commits: Option<String>,
    /// The merge conflict status, rendered.
    merge_conflict: Option<String>,
    /// The uplift request's remarkup, with its metadata marks.
    uplift: Option<String>,
}

/// `DifferentialUpliftRequestCustomField::getRemarkup()` of the stored
/// value, `None` when it is empty (`renderPropertyViewValue()` shows
/// nothing): each question in bold, then its answer (`yes` and `no` for
/// booleans), one bullet each. Values PHP wouldn't decode to a list, and
/// answers which are neither strings nor booleans, are PHP's.
fn uplift_remarkup(stored: Option<&str>) -> Result<Option<String>, PageError> {
    let unusual = || PageError::Fallback("uplift requests Rust can't read");
    let Some(stored) = stored else {
        return Ok(None);
    };
    let value: Value = serde_json::from_str(stored).map_err(|_| unusual())?;
    let pairs: Vec<(String, &Value)> = match &value {
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| (key.clone(), value))
            .collect(),
        Value::Array(list) => list
            .iter()
            .enumerate()
            .map(|(index, value)| (index.to_string(), value))
            .collect(),
        _ => return Err(unusual()),
    };
    if pairs.is_empty() {
        return Ok(None);
    }
    let mut lines = Vec::with_capacity(pairs.len());
    for (question, answer) in pairs {
        let answer = match answer {
            Value::Bool(true) => "yes",
            Value::Bool(false) => "no",
            Value::String(text) => text.as_str(),
            _ => return Err(unusual()),
        };
        lines.push(format!("- **{question}** {answer}"));
    }
    Ok(Some(lines.join("\n")))
}

/// `DifferentialMergeConflictStatusField::renderPropertyViewValue()`: the
/// verdict, when it was checked and against what, then what to do.
fn merge_conflict_status(
    resources: &mut Resources,
    chrome: &Chrome,
    view: &phab_app_differential::merge_conflict::PropertyView,
    first: bool,
) -> String {
    use phab_app_differential::merge_conflict::Verdict;
    // `require_celerity_resource()` runs as the controller builds the
    // details: before the page requires anything of PHP's (moz-extensions'
    // resources then list first) unless the security warnings, which
    // render earlier (`createWarnings()`), required theirs (`first` false).
    if first {
        resources
            .require_from_before_own(crate::celerity::MOZ_EXTENSIONS, "merge-conflict-status-css");
    } else {
        resources.require_from(crate::celerity::MOZ_EXTENSIONS, "merge-conflict-status-css");
    }
    let (icon, color) = match view.verdict {
        Verdict::Recomputing => ("fa-clock-o", "blue"),
        Verdict::Clean => ("fa-check-circle", "green"),
        Verdict::Conflict => ("fa-times-circle", "red"),
        Verdict::Unknown => ("fa-question-circle", "grey"),
    };
    let mut rows = vec![merge_conflict_row(
        resources,
        Some((icon, color, Some(view.verdict.label()))),
        &escape(view.verdict.text()),
        view.verdict_note.as_deref(),
    )];
    if let Some(epoch) = view.last_checked {
        let target = match epoch {
            Some(epoch) => format!("Last checked {}", chrome.datetime(epoch)),
            None => "Last checked at an unrecorded time".to_owned(),
        };
        rows.push(merge_conflict_row(
            resources,
            None,
            &escape(&target),
            view.checked_against.as_deref(),
        ));
    }
    if let Some(hint) = &view.hint {
        rows.push(merge_conflict_row(
            resources,
            Some(("fa-info-circle", "blue", None)),
            "What to do",
            Some(hint),
        ));
    }
    div("merge-conflict-status", &rows.concat())
}

/// `newStatusRow()`: the icon (with its tooltip when labelled), then the
/// text and its note.
fn merge_conflict_row(
    resources: &mut Resources,
    icon: Option<(&str, &str, Option<&str>)>,
    target: &str,
    note: Option<&str>,
) -> String {
    let icon = match icon {
        None => String::new(),
        Some((icon, color, label)) => {
            let mut view = Icon::new(format!("{icon} {color}"));
            if let Some(label) = label {
                resources.init_behavior("phabricator-tooltips");
                view = view
                    .sigil("has-tooltip")
                    .metadata(json!({ "tip": label, "size": 240 }));
            }
            view.render(resources)
        }
    };
    let note = note
        .filter(|note| !note.is_empty())
        .map(|note| div("merge-conflict-status-note", &escape(note)))
        .unwrap_or_default();
    div(
        "merge-conflict-status-row",
        &format!(
            "{}{}",
            div("merge-conflict-status-icon", &icon),
            div(
                "merge-conflict-status-body",
                &format!("{}{note}", phutil_tag("div", &Attrs::new(), Some(target)))
            )
        ),
    )
}

/// `DifferentialReviewersView`: the reviewers' links render first, then
/// the list with their status icons.
fn reviewers_view(
    resources: &mut Resources,
    handles: &Handles,
    reviewers: &[&ReviewerRow],
    target: &DiffRow,
    authority: &[Phid],
) -> Result<String, PageError> {
    let (head, tail): (Vec<&&ReviewerRow>, Vec<&&ReviewerRow>) = reviewers
        .iter()
        .partition(|reviewer| reviewer.status != "resigned");
    let mut items = Vec::new();
    for reviewer in head.into_iter().chain(tail) {
        let is_current = |diff: &Option<String>| {
            diff.as_deref()
                .is_none_or(|diff| diff == target.phid.as_str())
        };
        let by = reviewer
            .last_actor
            .as_deref()
            .filter(|actor| *actor != reviewer.phid.as_str());
        if by.is_some() && matches!(reviewer.status.as_str(), "accepted" | "rejected") {
            return Err(PageError::Fallback("reviews by someone else"));
        }
        let (icon, color, label) = match reviewer.status.as_str() {
            "added" => match &reviewer.last_comment_diff {
                Some(_) if is_current(&reviewer.last_comment_diff) => {
                    ("fa-comment", "blue", "Commented")
                }
                Some(_) => ("fa-comment-o", "bluegrey", "Commented Previously"),
                None => ("fa-circle-o", "bluegrey", "Review Requested"),
            },
            "accepted" => {
                let current = is_current(&reviewer.last_action_diff);
                let voided = reviewer.voided.is_some();
                if current && !voided {
                    ("fa-check-circle", "green", "Accepted")
                } else if !current && voided {
                    ("fa-check-circle-o", "bluegrey", "Accepted Earlier")
                } else {
                    ("fa-check-circle-o", "bluegrey", "Accepted Prior Diff")
                }
            }
            "rejected" => {
                if is_current(&reviewer.last_action_diff) {
                    ("fa-times-circle", "red", "Requested Changes")
                } else {
                    (
                        "fa-times-circle-o",
                        "red",
                        "Requested Changes to Prior Diff",
                    )
                }
            }
            "blocking" => ("fa-minus-circle", "red", "Blocking Review"),
            "resigned" => ("fa-times", "grey", "Resigned"),
            _ => return Err(PageError::Fallback("unusual reviewer statuses")),
        };
        let target_html = handles.hovercard(resources, &reviewer.phid, Some(&target.phid))?;
        items.push(StatusItem {
            icon: Some((format!("{icon} {color}"), Some(label.to_owned()))),
            target: target_html,
            note: None,
            highlighted: authority.contains(&reviewer.phid),
        });
    }
    Ok(layout::status_list(resources, &items))
}

/// `buildDetails()`: the fields of the property view, properties first,
/// then the blocks (`appendFieldsToPropertyList()`).
fn details_box(
    resources: &mut Resources,
    handles: &Handles,
    facts: &DetailFacts<'_>,
) -> Result<String, PageError> {
    let mut failure = None;
    let mut properties: Vec<(&str, String)> = Vec::new();
    let users: Vec<&ReviewerRow> = facts
        .reviewers
        .iter()
        .filter(|reviewer| reviewer.phid.phid_type() == PhidType::USER)
        .collect();
    let projects: Vec<&ReviewerRow> = facts
        .reviewers
        .iter()
        .filter(|reviewer| reviewer.phid.phid_type() != PhidType::USER)
        .collect();
    let authority = facts.authority;
    let summary = facts.summary.clone();
    let test_plan = facts.test_plan.clone();
    let bug_id = facts.bug_id;
    let bugzilla = facts.bugzilla.to_owned();
    let target = facts.target.clone();
    let commits = facts.commits.clone();
    let merge_conflict = facts.merge_conflict.clone();
    let uplift = facts.uplift.clone();
    let mut details = ObjectBox::new();
    details.header = Some(Header::new("Details"));
    details.background = Some("phui-box-blue-property".to_owned());
    let failure_ref = &mut failure;
    details.children = Box::new(move |resources: &mut Resources| {
        let render = || -> Result<String, PageError> {
            // The property view's values render with the list.
            if users.is_empty() {
                properties.push(("Reviewers", "<em>None</em>".to_owned()));
            } else {
                properties.push((
                    "Reviewers",
                    reviewers_view(resources, handles, &users, &target, authority)?,
                ));
            }
            if !projects.is_empty() {
                properties.push((
                    "Group Reviewers",
                    reviewers_view(resources, handles, &projects, &target, authority)?,
                ));
            }
            if let Some(commits) = commits {
                properties.push(("Commits", commits));
            }
            let bug = if bug_id == 0 {
                "Not provided".to_owned()
            } else {
                format!(
                    "<a href=\"{}\">{bug_id}</a>",
                    escape(&bugzilla_uri(&bugzilla, &bug_id.to_string()))
                )
            };
            properties.push(("Bugzilla Bug ID", bug));
            if let Some(status) = merge_conflict {
                properties.push(("Merge Conflict Status", status));
            }
            if let Some(mut text) = uplift {
                crate::remarkup::number_marks(resources, &mut text);
                resources.require("phabricator-remarkup-css");
                properties.push(("Uplift Request form", div("phabricator-remarkup", &text)));
            }
            let mut html = crate::phui::views::property_list(resources, &properties);
            // The list's sections: `property_list()` closes the section,
            // the blocks go inside it.
            let mut blocks = String::new();
            for (label, icon, text) in [
                ("Summary", "fa-align-left", summary),
                ("Test Plan", "fa-file-text-o", test_plan),
            ] {
                let Some(mut text) = text else {
                    continue;
                };
                let icon = Icon::new(format!("{icon} bluegrey")).render(resources);
                blocks.push_str(&div(
                    "phui-property-list-section-header",
                    &phutil_tag(
                        "span",
                        &Attrs::new().with("class", "phui-property-list-section-header-icon"),
                        Some(&format!("{icon}{}", escape(label))),
                    ),
                ));
                crate::remarkup::number_marks(resources, &mut text);
                blocks.push_str(&div("phui-property-list-text-content", &text));
            }
            if let Some(at) = html.rfind("</div>") {
                html.insert_str(at, &blocks);
            }
            Ok(html)
        };
        match render() {
            Ok(html) => html,
            Err(error) => {
                *failure_ref = Some(error);
                String::new()
            }
        }
    });
    let html = details.render(resources);
    match failure {
        Some(error) => Err(error),
        None => Ok(html),
    }
}

/// `DifferentialBranchField::getBranchDescription()`.
fn branch_description(diff: &DiffRow, onto: Option<&str>) -> Option<String> {
    let branch = diff.branch.as_deref().unwrap_or_default();
    let bookmark = diff.bookmark.as_deref().unwrap_or_default();
    match (branch.is_empty(), bookmark.is_empty()) {
        (false, false) => Some(format!("{bookmark} (bookmark) on {branch} (branch)")),
        (true, false) => Some(format!("{bookmark} (bookmark)")),
        (false, true) => Some(
            match onto.filter(|onto| !onto.is_empty() && *onto != branch) {
                Some(onto) => format!("{branch} (branched from {onto})"),
                None => branch.to_owned(),
            },
        ),
        (true, true) => None,
    }
}

/// `DifferentialDiff::loadTargetBranch()`: the `arc:onto` property.
async fn target_branch<S: WebState>(
    state: &S,
    diff: &DiffRow,
) -> Result<Option<String>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT data FROM {} WHERE diffID = ? AND name = 'arc:onto'",
        database.table("differential", "differential_diffproperty")
    );
    let Some(row) = phab_db::sqlx::query(&sql)
        .bind(diff.id)
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?
    else {
        return Ok(None);
    };
    match rows::json(&row, "data")? {
        Value::Null => Ok(None),
        Value::String(onto) => Ok(Some(onto)),
        _ => Err(PageError::Fallback("unusual target branches")),
    }
}

/// The repository of the diff shown, which the viewer must see, and its
/// handle (`PhabricatorRepositoryRepositoryPHIDType`: the monogram and
/// name, closed when not tracked).
async fn load_repository<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &Phid,
) -> Result<(Repository, Handle), PageError> {
    let database = state.database();
    let found =
        phab_app_differential::repository::load(database, std::slice::from_ref(phid)).await?;
    let repository = phab_app_differential::repository::visible(
        database,
        state.config(),
        &viewer.user.viewer(),
        found,
        state.now(),
    )
    .await
    .map_err(internal)?
    .pop()
    .ok_or(PageError::Fallback("repositories the viewer can't see"))?;
    if repository.vcs != "git" {
        return Err(PageError::Fallback("repositories other than Git"));
    }
    let handle = Handle {
        phid: repository.phid.clone(),
        name: format!("{} {}", repository.monogram(), repository.name),
        uri: repository.uri(),
        closed: !repository.is_tracked(),
        is_user: false,
        availability: crate::hovercard::Availability::Full,
    };
    Ok((repository, handle))
}

/// `loadPathIDs()` of the diff's paths (`DiffusionPathIDQuery`): none
/// when the repository never recorded them.
async fn affected_path_ids<S: WebState>(
    state: &S,
    target: &DiffRow,
    changesets: &[phab_diff::Changeset],
) -> Result<Vec<i64>, PageError> {
    let database = state.database();
    let base = target.source_control_path.as_deref().unwrap_or("/");
    let mut hashes: Vec<String> = Vec::new();
    for changeset in changesets {
        let path = format!(
            "{}/{}",
            base.trim_end_matches('/'),
            changeset.filename.trim_start_matches('/')
        );
        // `DiffusionPathIDQuery::normalizePath()`.
        let mut normal = String::with_capacity(path.len());
        for character in path.chars() {
            if !(character == '/' && normal.ends_with('/')) {
                normal.push(character);
            }
        }
        let normal = format!("/{}", normal.trim_matches('/'));
        hashes.push(hex::encode(Md5::digest(normal.as_bytes())));
    }
    if hashes.is_empty() {
        return Ok(Vec::new());
    }
    // `loadPathIDs()`: without any, the query is empty.
    let sql = format!(
        "SELECT id FROM {} WHERE pathHash IN ({})",
        database.table("repository", "repository_path"),
        phab_db::placeholders(hashes.len()),
    );
    let path_ids = phab_db::bind_all(
        phab_db::sqlx::query(&sql),
        hashes.iter().map(String::as_str),
    )
    .fetch_all(database.pool())
    .await
    .map_err(DbError::from)?
    .iter()
    .map(|row| rows::int(row, "id"))
    .collect::<Result<_, _>>()?;
    Ok(path_ids)
}

/// `loadOtherRevisions()`: the other open revisions of the repository,
/// updated in the last 30 days, which affect the files of the diff shown,
/// as the viewer sees them (the "Similar" tab).
async fn other_revisions<S: WebState>(
    state: &S,
    viewer: &WebUser,
    revision: &Revision,
    (repository, _): &(Repository, Handle),
    target: &DiffRow,
    changesets: &[phab_diff::Changeset],
) -> Result<Vec<Revision>, PageError> {
    const LIMIT: usize = 10;
    const PAGE: i64 = 100;
    let database = state.database();
    let path_ids = affected_path_ids(state, target, changesets).await?;
    if path_ids.is_empty() {
        return Ok(Vec::new());
    }
    let open = [
        "needs-review",
        "needs-revision",
        "changes-planned",
        "accepted",
        "draft",
    ];
    // `withIsOpen()`, `withUpdatedEpochBetween()` (30 days), the
    // repository, `ORDER_MODIFIED` (updated, then ID, latest first), grouped
    // by revision; the first ten the viewer sees, page by page as the
    // policy-aware query loads them.
    let sql = format!(
        "SELECT r.id FROM {} r JOIN {} paths ON paths.revisionID = r.id \
         WHERE paths.pathID IN ({}) AND paths.repositoryID = ? AND r.repositoryPHID = ? \
           AND r.status IN ({}) AND r.dateModified >= ? \
         GROUP BY r.id ORDER BY r.dateModified DESC, r.id DESC LIMIT ? OFFSET ?",
        database.table("differential", "differential_revision"),
        database.table("differential", "differential_affectedpath"),
        phab_db::placeholders(path_ids.len()),
        phab_db::placeholders(open.len()),
    );
    let recent = state.now() - 30 * 86_400;
    let mut found: Vec<Revision> = Vec::new();
    let mut offset = 0;
    loop {
        let query = phab_db::bind_all(phab_db::sqlx::query(&sql), path_ids.iter().copied())
            .bind(repository.id)
            .bind(repository.phid.as_str());
        let ids: Vec<i64> = phab_db::bind_all(query, open.iter().copied())
            .bind(recent)
            .bind(PAGE)
            .bind(offset)
            .fetch_all(database.pool())
            .await
            .map_err(DbError::from)?
            .iter()
            .map(|row| rows::int(row, "id"))
            .collect::<Result<_, _>>()?;
        let count = ids.len();
        let loaded = phab_app_differential::storage::load_revisions_by_id(database, &ids).await?;
        let visible = phab_app_differential::storage::visible_revisions(
            database,
            state.config(),
            &viewer.user.viewer(),
            loaded,
            state.now(),
        )
        .await
        .map_err(internal)?;
        // In the page's order.
        for id in ids {
            if found.len() == LIMIT {
                break;
            }
            if let Some(visible) = visible.iter().find(|visible| visible.id == id) {
                found.push(visible.clone());
            }
        }
        if found.len() == LIMIT || i64::try_from(count).unwrap_or(0) < PAGE {
            break;
        }
        offset += PAGE;
    }
    // Strip out *this* revision.
    found.retain(|other| other.id != revision.id);
    Ok(found)
}

/// A tab of the diff detail box: a diff's repository and branch.
struct DetailTab<'a> {
    label: String,
    repository: Option<&'a Handle>,
    branch: Option<String>,
    /// `HarbormasterUIEventListener`'s "Build Status".
    builds: Option<&'a crate::harbormaster::revision::BuildStatus>,
}

/// `buildDiffDetailView()`: each diff's repository and branch (the other
/// fields show nothing), the last tab selected.
fn diff_detail_box(resources: &mut Resources, tabs: Vec<DetailTab<'_>>) -> String {
    let mut detail = ObjectBox::new();
    detail.header_text = Some("Diff Detail".to_owned());
    detail.background = Some("phui-box-blue-property".to_owned());
    detail.children = Box::new(move |resources: &mut Resources| {
        let selected = tabs.len().saturating_sub(1).to_string();
        let tabs = tabs
            .into_iter()
            .enumerate()
            .map(|(key, tab)| layout::Tab {
                key: key.to_string(),
                name: tab.label,
                content: Box::new(move |resources: &mut Resources| {
                    let mut properties = Vec::new();
                    if let Some(handle) = tab.repository {
                        properties.push((
                            "Repository",
                            crate::hovercard::handle_link(resources, handle, false),
                        ));
                    }
                    if let Some(branch) = &tab.branch {
                        properties.push(("Branch", escape(branch)));
                    }
                    if let Some(builds) = tab.builds {
                        properties.push(("Build Status", build_status_list(resources, builds)));
                    }
                    if properties.is_empty() {
                        resources.require("phui-property-list-view-css");
                        div("phui-property-list-section", "")
                    } else {
                        crate::phui::views::property_list(resources, &properties)
                    }
                }),
                color: None,
            })
            .collect();
        layout::tab_group(resources, tabs, &selected, true)
    });
    detail.render(resources)
}

/// `$visible_limit` of `PhabricatorFilesCurtainExtension`.
const VISIBLE_FILES: usize = 8;

/// `$exact_limit`: past it, "View All Files" without a count.
const EXACT_FILES: usize = 100;

/// The panel's files: the first eight, and how many attachments loaded
/// (at most 101).
struct ReferencedFiles {
    visible: Vec<ReferencedFile>,
    loaded: usize,
}

/// A file of the "Referenced Files" panel: the attachment's date, the
/// file's ID and name.
struct ReferencedFile {
    id: i64,
    name: String,
    epoch: i64,
}

impl ReferencedFile {
    /// `PHUICurtainObjectRefView` of the file's handle (`F<id>: <name>`,
    /// `FileTypeIcon::getFileIcon()`'s icon for a raw diff), with the
    /// attachment's date.
    fn render(&self, resources: &mut Resources, chrome: &Chrome) -> String {
        let uri = format!("/F{}", self.id);
        TagView::default().render_lazy(
            resources,
            "div",
            Attrs::new().with("class", "phui-curtain-object-ref-view"),
            |resources| {
                resources.require("phui-curtain-object-ref-view-css");
                let epoch = chrome.dual_datetime(resources, self.epoch);
                let epoch = phutil_tag(
                    "tr",
                    &Attrs::new(),
                    Some(&phutil_tag(
                        "td",
                        &Attrs::new().with("class", "phui-curtain-object-ref-view-epoch-cell"),
                        Some(&epoch),
                    )),
                );
                let icon = Icon::new("fa-file-text-o").render(resources);
                let image = javelin_tag(
                    resources,
                    "a",
                    Attrs::new()
                        .with("href", &uri)
                        .with("class", "phui-curtain-object-ref-view-icon-image")
                        .with("aural", false),
                    Some(&icon),
                );
                let title = format!(
                    r#"<a href="{uri}" class="phui-handle">F{}: {}</a>"#,
                    self.id,
                    escape(&self.name)
                );
                let row = phutil_tag(
                    "tr",
                    &Attrs::new().with("class", "phui-curtain-object-ref-view-with-content"),
                    Some(&format!(
                        "{}{}",
                        phutil_tag(
                            "td",
                            &Attrs::new()
                                .with("rowspan", "2")
                                .with("class", "phui-curtain-object-ref-view-image-cell"),
                            Some(&image),
                        ),
                        phutil_tag(
                            "td",
                            &Attrs::new().with("class", "phui-curtain-object-ref-view-title-cell"),
                            Some(&title),
                        ),
                    )),
                );
                Some(phutil_tag(
                    "table",
                    &Attrs::new(),
                    Some(&phutil_tag(
                        "tbody",
                        &Attrs::new(),
                        Some(&format!("{row}{epoch}")),
                    )),
                ))
            },
        )
    }
}

/// The files attached to the revision (`PhabricatorFileAttachmentQuery`,
/// newest first): the raw diffs "Download Raw Diff" stores, attached in
/// the `attach` mode, which lets whoever sees the revision see them.
/// Past eight, the "View All" link. Other modes among the eight shown
/// (the "File Not Attached" check) and files which are gone, deleted or
/// which `FileTypeIcon` gives another icon go to PHP.
async fn referenced_files<S: WebState>(
    state: &S,
    revision: &Phid,
) -> Result<ReferencedFiles, PageError> {
    let database = state.database();
    let rows = phab_db::sqlx::query(&format!(
        "SELECT a.attachmentMode, a.dateCreated, f.id, f.name, f.isDeleted FROM {} a \
         LEFT JOIN {} f ON f.phid = a.filePHID WHERE a.objectPHID = ? ORDER BY a.id DESC LIMIT ?",
        database.table("file", "file_attachment"),
        database.table("file", "file")
    ))
    .bind(revision.as_str())
    .bind(EXACT_FILES as u64 + 1)
    .fetch_all(database.pool())
    .await
    .map_err(DbError::from)?;
    let mut files = Vec::new();
    for row in rows.iter().take(VISIBLE_FILES) {
        match (
            rows::text(row, "attachmentMode")?.as_str(),
            rows::opt_int(row, "id")?,
            rows::opt_text(row, "name")?,
            rows::opt_int(row, "isDeleted")?,
        ) {
            ("attach", Some(id), Some(name), Some(0)) if is_raw_diff(&name) => {
                files.push(ReferencedFile {
                    id,
                    name,
                    epoch: rows::int(row, "dateCreated")?,
                });
            }
            _ => return Err(PageError::Fallback("referenced files")),
        }
    }
    Ok(ReferencedFiles {
        visible: files,
        loaded: rows.len(),
    })
}

/// The name of a raw diff "Download Raw Diff" stores: "D123.1692295858.diff",
/// or "D123/new/.1692295858.diff" from the new changes' page (the
/// request's path), which `FileTypeIcon` gives no icon (`diff`, the
/// extension `pathinfo()` reads from the base name).
fn is_raw_diff(name: &str) -> bool {
    let name = match name.split_once("/new/") {
        Some((revision, rest))
            if revision.strip_prefix('D').is_some_and(|id| {
                !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit())
            }) =>
        {
            format!("{revision}{rest}")
        }
        _ => name.to_owned(),
    };
    name.rsplit_once('.')
        .is_some_and(|(_, extension)| extension == "diff")
        && !name.contains('/')
        && name.starts_with('D')
}

/// What the curtain shows.
struct CurtainFacts<'a> {
    revision: &'a Revision,
    action_list_id: &'a str,
    csrf: &'a str,
    /// The request's URI with `download=true`.
    download_uri: &'a str,
    /// `/D<id>/new/`, where the "New Changes" action is disabled.
    filter_new: bool,
    can_edit: bool,
    subscribed: bool,
    auto_subscribed: bool,
    muted: bool,
    projects: &'a [Phid],
    /// The "Referenced Files" panel's files.
    files: &'a ReferencedFiles,
    chrome: &'a Chrome,
    /// The subscribers the panel shows.
    subscribers: &'a SubscriberPanel,
    viewer: &'a Phid,
    /// A logged-out visitor: "New Changes", "Subscribe", "Mute
    /// Notifications" and "Flag For Later" are disabled.
    logged_out: bool,
    /// The viewer's flag: its ID, color name and icon.
    flag: Option<(i64, &'static str, &'static str)>,
}

/// What the "Subscribers" panel shows: the subscribers in its order, with
/// whether each can't see the revision, and the count of "View All" when
/// they don't all fit.
struct SubscriberPanel {
    visible: Vec<(Phid, bool)>,
    show_all: Option<usize>,
}

/// `PhabricatorSubscriptionsCurtainExtension`: the subscribers sorted with
/// their handles (`sortSubscriberPHIDs()`: the viewer first, then by
/// name), the first eight, or seven and "View All" when there are more,
/// each exiled when they can't see the revision
/// (`loadHandleViewCapabilities()`, their own policy filter).
async fn subscriber_panel<S: WebState>(
    state: &S,
    revision: &Revision,
    handles: &Handles,
    subscribers: &[Phid],
    viewer: &Phid,
) -> Result<SubscriberPanel, PageError> {
    const VISIBLE: usize = 8;
    let mut sorted: Vec<(bool, String, &Phid)> = Vec::new();
    for subscriber in subscribers {
        let handle = handles.link(subscriber)?;
        sorted.push((subscriber != viewer, handle.name.to_lowercase(), subscriber));
    }
    sorted.sort();
    let show_all = (sorted.len() > VISIBLE).then_some(sorted.len());
    if show_all.is_some() {
        sorted.truncate(VISIBLE - 1);
    }
    let shown: Vec<Phid> = sorted.iter().map(|(_, _, phid)| (*phid).clone()).collect();
    let database = state.database();
    let users = phab_auth::user::load_users_by_phid(database, &shown).await?;
    let mut visible = Vec::with_capacity(shown.len());
    for phid in shown {
        let user = users
            .iter()
            .find(|user| user.phid == phid)
            .ok_or(PageError::Fallback("subscribers Rust can't show"))?;
        let sees = !phab_app_differential::storage::visible_revisions(
            database,
            state.config(),
            &user.viewer(),
            vec![revision.clone()],
            state.now(),
        )
        .await
        .map_err(internal)?
        .is_empty();
        visible.push((phid, !sees));
    }
    Ok(SubscriberPanel { visible, show_all })
}

/// `PhabricatorFlagColor::getColorName()` and `getIcon()` of the colors
/// PHP names (others are "Unknown", without an icon).
fn flag_color(color: i64) -> Option<(&'static str, &'static str)> {
    Some(match color {
        0 => ("Red", "fa-flag red"),
        1 => ("Orange", "fa-flag orange"),
        2 => ("Yellow", "fa-flag yellow"),
        3 => ("Green", "fa-flag green"),
        4 => ("Blue", "fa-flag blue"),
        5 => ("Pink", "fa-flag pink"),
        6 => ("Purple", "fa-flag violet"),
        7 => ("Checkered", "fa-flag-checkered"),
        _ => return None,
    })
}

/// `buildCurtain()` with the action list's extensions (Mozilla's "New
/// Changes", subscriptions and flags) and the curtain extensions: tags,
/// referenced files and subscribers.
#[expect(
    clippy::too_many_lines,
    reason = "the actions, then the panels, in the order PHP renders them"
)]
fn curtain(
    resources: &mut Resources,
    handles: &Handles,
    facts: &CurtainFacts<'_>,
) -> Result<String, PageError> {
    let revision = facts.revision;
    let id = revision.id;
    let phid = revision.phid.as_str();
    // Without `CAN_EDIT`, the edit actions are disabled workflows.
    let locked = !facts.can_edit;
    let actions = vec![
        Action {
            icon: Some("fa-pencil".to_owned()),
            disabled: locked,
            workflow: locked,
            ..Action::link(
                "Edit Revision",
                format!("/differential/revision/edit/{id}/"),
            )
        },
        Action {
            icon: Some("fa-upload".to_owned()),
            disabled: locked,
            workflow: locked,
            ..Action::link(
                "Update Diff",
                format!("/differential/revision/update/{id}/"),
            )
        },
        Action {
            icon: Some("fa-download".to_owned()),
            ..Action::link("Download Raw Diff", facts.download_uri)
        },
        Action {
            icon: Some("fa-cog".to_owned()),
            submenu: vec![
                Action {
                    icon: Some("fa-chevron-circle-up".to_owned()),
                    workflow: true,
                    disabled: locked,
                    ..Action::link(
                        "Edit Parent Revisions",
                        format!("/search/rel/revision.has-parent/{phid}/"),
                    )
                },
                Action {
                    icon: Some("fa-chevron-circle-down".to_owned()),
                    workflow: true,
                    disabled: locked,
                    ..Action::link(
                        "Edit Child Revisions",
                        format!("/search/rel/revision.has-child/{phid}/"),
                    )
                },
            ],
            // `newMenuWithActions()`: disabled when every action is.
            disabled: locked,
            ..Action::link("Edit Related Revisions...", "#")
        },
        Action {
            icon: Some("fa-link".to_owned()),
            submenu: vec![Action {
                icon: Some("fa-code".to_owned()),
                workflow: true,
                disabled: locked,
                ..Action::link(
                    "Edit Commits",
                    format!("/search/rel/revision.has-commit/{phid}/"),
                )
            }],
            // `newMenuWithActions()`: disabled when every action is.
            disabled: locked,
            ..Action::link("Edit Related Objects...", "#")
        },
        // Mozilla's `NewChangesLinkEventListener`: disabled on the page
        // it links to.
        Action {
            icon: Some("fa-history".to_owned()),
            disabled: facts.filter_new || facts.logged_out,
            ..Action::link("New Changes", format!("/D{id}/new/"))
        },
        if facts.auto_subscribed {
            // `isAutomaticallySubscribed()`: the author and the reviewers
            // who haven't resigned.
            Action {
                icon: Some("fa-check-circle lightgreytext".to_owned()),
                workflow: true,
                disabled: true,
                form_csrf: Some(facts.csrf.to_owned()),
                ..Action::link(
                    "Automatically Subscribed",
                    format!("/subscriptions/add/{phid}/"),
                )
            }
        } else if facts.subscribed {
            Action {
                icon: Some("fa-minus-circle".to_owned()),
                workflow: true,
                form_csrf: Some(facts.csrf.to_owned()),
                ..Action::link("Unsubscribe", format!("/subscriptions/delete/{phid}/"))
            }
        } else {
            Action {
                icon: Some("fa-plus-circle".to_owned()),
                workflow: true,
                disabled: facts.logged_out,
                form_csrf: Some(facts.csrf.to_owned()),
                ..Action::link("Subscribe", format!("/subscriptions/add/{phid}/"))
            }
        },
        if facts.muted {
            Action {
                icon: Some("fa-volume-off".to_owned()),
                workflow: true,
                color: Some("action-item-red"),
                ..Action::link(
                    "Unmute Notifications",
                    format!("/subscriptions/mute/{phid}/"),
                )
            }
        } else {
            Action {
                icon: Some("fa-volume-up".to_owned()),
                workflow: true,
                disabled: facts.logged_out,
                ..Action::link("Mute Notifications", format!("/subscriptions/mute/{phid}/"))
            }
        },
        match facts.flag {
            Some((id, name, icon)) => Action {
                icon: Some(icon.to_owned()),
                workflow: true,
                ..Action::link(format!("Remove {name} Flag"), format!("/flag/delete/{id}/"))
            },
            None => Action {
                icon: Some("fa-flag".to_owned()),
                workflow: true,
                disabled: facts.logged_out,
                ..Action::link("Flag For Later", format!("/flag/edit/{phid}/"))
            },
        },
    ];
    resources.require("phui-curtain-view-css");
    let list = action_list_with_id(resources, &actions, Some(facts.action_list_id));

    // The panels: tags, referenced files, subscribers.
    let mut panels = Vec::new();
    let tags = tag_list(resources, handles, facts.projects)?;
    panels.push(("Tags", tags));
    let mut refs = String::new();
    for file in &facts.files.visible {
        refs.push_str(&file.render(resources, facts.chrome));
    }
    // "View All N Files": the tail of the list.
    let mut tail = String::new();
    if facts.files.visible.len() < facts.files.loaded {
        let text = if facts.files.loaded > EXACT_FILES {
            "View All Files".to_owned()
        } else {
            format!("View All {} Files", facts.files.loaded)
        };
        // `PHUILinkView`, an `AphrontTagView`: its empty class is kept.
        let link = format!(
            r#"<a href="/file/ui/curtain/list/{}/" class="" data-sigil="workflow">{}</a>"#,
            escape(revision.phid.as_str()),
            escape(&text)
        );
        tail = div("phui-curtain-object-ref-list-view-tail", &link);
    }
    resources.require("phui-curtain-object-ref-view-css");
    if refs.is_empty() {
        refs = div("phui-curtain-object-ref-list-view-empty", "None");
    }
    refs.push_str(&tail);
    let files = TagView::default().render(
        resources,
        "div",
        Attrs::new().with("class", "phui-curtain-object-ref-list-view"),
        Some(&refs),
    );
    panels.push(("Referenced Files", files));
    let mut refs = String::new();
    for (subscriber, exiled) in &facts.subscribers.visible {
        let handle = handles.link(subscriber)?;
        let user = handles
            .users
            .get(subscriber)
            .ok_or(PageError::Fallback("subscribers Rust can't show"))?;
        let image = javelin_tag(
            resources,
            "a",
            Attrs::new()
                .with("style", format!("background-image: url({})", user.image))
                .with("href", &handle.uri)
                .with("aural", false),
            None,
        );
        let title = crate::hovercard::handle_link(resources, handle, false);
        // `setExiled()`: "No View Permission" under the name.
        let exiled_row = exiled.then(|| {
            let icon = Icon::new("fa-eye-slash red").render(resources);
            phutil_tag(
                "tr",
                &Attrs::new(),
                Some(&phutil_tag(
                    "td",
                    &Attrs::new().with("class", "phui-curtain-object-ref-view-exiled-cell"),
                    Some(&format!("{icon} No View Permission")),
                )),
            )
        });
        let (rowspan, row_class) = if exiled_row.is_some() {
            (Some("2"), "phui-curtain-object-ref-view-with-content")
        } else {
            (None, "phui-curtain-object-ref-view-without-content")
        };
        let row = phutil_tag(
            "tr",
            &Attrs::new().with("class", row_class),
            Some(&format!(
                "{}{}",
                phutil_tag(
                    "td",
                    &Attrs::new()
                        .with("rowspan", rowspan)
                        .with("class", "phui-curtain-object-ref-view-image-cell"),
                    Some(&image),
                ),
                phutil_tag(
                    "td",
                    &Attrs::new().with("class", "phui-curtain-object-ref-view-title-cell"),
                    Some(&title),
                ),
            )),
        );
        let table = phutil_tag(
            "table",
            &Attrs::new(),
            Some(&phutil_tag(
                "tbody",
                &Attrs::new(),
                Some(&format!("{row}{}", exiled_row.unwrap_or_default())),
            )),
        );
        let mut class = String::from("phui-curtain-object-ref-view");
        if subscriber == facts.viewer {
            class.push_str(" phui-curtain-object-ref-view-highlighted");
        }
        if *exiled {
            class.push_str(" phui-curtain-object-ref-view-exiled");
        }
        refs.push_str(&TagView::default().render(
            resources,
            "div",
            Attrs::new().with("class", class),
            Some(&table),
        ));
    }
    if refs.is_empty() {
        refs = div("phui-curtain-object-ref-list-view-empty", "None");
    }
    // `newTailLink()`: "View All N Subscribers".
    if let Some(count) = facts.subscribers.show_all {
        let link = javelin_tag(
            resources,
            "a",
            Attrs::new()
                .with(
                    "href",
                    format!("/subscriptions/list/{}/", facts.revision.phid),
                )
                .with("class", "")
                .with("sigil", "workflow"),
            Some(&escape(&format!("View All {count} Subscribers"))),
        );
        refs.push_str(&div("phui-curtain-object-ref-list-view-tail", &link));
    }
    let subscribers = TagView::default().render(
        resources,
        "div",
        Attrs::new().with("class", "phui-curtain-object-ref-list-view"),
        Some(&refs),
    );
    panels.push(("Subscribers", subscribers));
    let mut panels_html = String::new();
    for (header, body) in panels {
        let content = format!(
            "{}{}",
            div("phui-curtain-panel-header", &escape(header)),
            div("phui-curtain-panel-body", &body)
        );
        panels_html.push_str(&TagView::default().render(
            resources,
            "div",
            Attrs::new().with("class", "phui-curtain-panel"),
            Some(&content),
        ));
    }
    let mut curtain_box = ObjectBox::new();
    curtain_box
        .classes
        .push("phui-two-column-properties".to_owned());
    curtain_box.children = Box::new(move |_| format!("{list}{panels_html}"));
    let rendered = curtain_box.render(resources);
    Ok(TagView::default().render(resources, "div", Attrs::new(), Some(&rendered)))
}

/// The tabs of the "Revision Contents" box after "History": "Commits",
/// then the stack's when the revision has one.
fn extra_tabs<'a>(
    local_commits: Option<&'a crate::local_commits::LocalCommits>,
    stack: Option<(&'a stack::Stack, &'a [String])>,
    similar: Option<&'a crate::revision_list::RevisionList>,
    (handles, chrome): (&'a Handles, &'a Chrome),
) -> Vec<contents::ExtraTab<'a>> {
    let mut tabs = vec![contents::ExtraTab {
        key: "commits",
        name: "Commits".to_owned(),
        color: None,
        content: Box::new(move |resources| {
            contents::local_commits(resources, local_commits, chrome)
        }),
    }];
    if let Some((stack, traces)) = stack {
        let (name, color) = stack.tab_name();
        tabs.push(contents::ExtraTab {
            key: "stack",
            name,
            color,
            content: Box::new(move |resources| stack.table(resources, handles, traces)),
        });
    }
    // `renderOtherRevisions()`: the list without a box (its header unused).
    if let Some(similar) = similar {
        tabs.push(contents::ExtraTab {
            key: "similar",
            name: "Similar".to_owned(),
            color: None,
            content: Box::new(move |resources| Ok(similar.render(resources, chrome))),
        });
    }
    tabs
}

/// `HarbormasterUIEventListener`'s status list: the buildable, then each
/// build with the links of its targets' artifacts.
fn build_status_list(
    resources: &mut Resources,
    builds: &crate::harbormaster::revision::BuildStatus,
) -> String {
    let mut items = vec![StatusItem {
        icon: Some((
            format!("{} {}", builds.status.icon, builds.status.color),
            Some(builds.status.name.clone()),
        )),
        target: format!(
            "<strong><a href=\"/B{id}\">Buildable {id}</a></strong>",
            id = builds.buildable_id
        ),
        note: None,
        highlighted: false,
    }];
    for build in &builds.builds {
        // `renderHandle()`.
        let target = match &build.uri {
            Some(uri) => phutil_tag(
                "a",
                &Attrs::new().with("href", uri).with("class", "phui-handle"),
                Some(&escape(&build.name)),
            ),
            None => build.link_html.clone(),
        };
        items.push(StatusItem {
            icon: Some((
                format!("{} {}", build.status.icon, build.status.color),
                Some(build.status.name.clone()),
            )),
            target,
            note: (!build.links_html.is_empty()).then(|| build.links_html.join(" \u{b7} ")),
            highlighted: false,
        });
    }
    layout::status_list(resources, &items)
}

/// Whether the unit tests of the builds of `diff` report coverage
/// (`loadCoverageMap()`), which the table of contents would show.
async fn has_coverage<S: WebState>(state: &S, diff: &Phid) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} m JOIN {} t ON m.buildTargetPHID = t.phid \
           JOIN {} b ON t.buildPHID = b.phid JOIN {} a ON b.buildablePHID = a.phid \
         WHERE a.buildablePHID = ? AND m.properties LIKE '%\"coverage\"%' LIMIT 1",
        database.table("harbormaster", "harbormaster_buildunitmessage"),
        database.table("harbormaster", "harbormaster_buildtarget"),
        database.table("harbormaster", "harbormaster_build"),
        database.table("harbormaster", "harbormaster_buildable"),
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(diff.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?
        .is_some())
}

/// `loadHistoryDiffStatus()`: the diffs whose builds have failed or broken
/// unit tests.
async fn broken_diffs<S: WebState>(
    state: &S,
    diffs: &[DiffRow],
) -> Result<std::collections::HashSet<Phid>, PageError> {
    if diffs.is_empty() {
        return Ok(std::collections::HashSet::new());
    }
    let database = state.database();
    let sql = format!(
        "SELECT DISTINCT a.buildablePHID FROM {} m JOIN {} t ON m.buildTargetPHID = t.phid \
           JOIN {} b ON t.buildPHID = b.phid JOIN {} a ON b.buildablePHID = a.phid \
         WHERE a.buildablePHID IN ({}) AND m.result IN ('fail', 'broken')",
        database.table("harbormaster", "harbormaster_buildunitmessage"),
        database.table("harbormaster", "harbormaster_buildtarget"),
        database.table("harbormaster", "harbormaster_build"),
        database.table("harbormaster", "harbormaster_buildable"),
        phab_db::placeholders(diffs.len()),
    );
    let found = phab_db::bind_all(
        phab_db::sqlx::query(&sql),
        diffs.iter().map(|diff| diff.phid.as_str()),
    )
    .fetch_all(database.pool())
    .await
    .map_err(DbError::from)?;
    found
        .iter()
        .map(|row| Ok(Phid::new(rows::text(row, "buildablePHID")?)))
        .collect::<Result<_, DbError>>()
        .map_err(PageError::from)
}

/// `PhabricatorProjectsCurtainExtension`'s "Tags" panel of an object's
/// projects (its edges, newest first, as `load_destination_phids()` reads
/// them; the panel reverses them): a `PHUIHandleTagListView` with
/// hovercards, or "None".
pub(crate) fn tag_list(
    resources: &mut Resources,
    handles: &Handles,
    projects: &[Phid],
) -> Result<String, PageError> {
    Ok(if projects.is_empty() {
        "<em>None</em>".to_owned()
    } else {
        let mut items = String::new();
        for project in projects.iter().rev() {
            let (name, uri, icon, color) = handles.project_tag(project)?;
            // `PHUITagView::getTagContent()` renders the icon first.
            resources.require("phui-tag-view-css");
            let icon = Icon::new(icon).render(resources);
            let core = phutil_tag(
                "span",
                &Attrs::new().with("class", "phui-tag-core "),
                Some(&format!("{icon}{}", escape(&name))),
            );
            resources.init_behavior("phui-hovercards");
            let mut attributes = Attrs::new();
            if let Some(uri) = &uri {
                attributes = attributes.with("href", uri);
            }
            let tag = TagView::default().render(
                resources,
                if uri.is_some() { "a" } else { "span" },
                attributes
                    .with(
                        "class",
                        format!(
                            "phui-tag-view phui-tag-type-shade phui-tag-{color} phui-tag-shade \
                             phui-tag-icon-view"
                        ),
                    )
                    .with("sigil", "hovercard")
                    .with(
                        "meta",
                        json!({"hovercardSpec": {"objectPHID": project.as_str()}}),
                    ),
                Some(&core),
            );
            items.push_str(&phutil_tag(
                "li",
                &Attrs::new().with("class", "phabricator-handle-tag-list-item"),
                Some(&tag),
            ));
        }
        TagView::default().render(
            resources,
            "ul",
            Attrs::new().with("class", "phabricator-handle-tag-list"),
            Some(&items),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_diffs_are_named_like_phps() {
        for name in ["D12.1692295858.diff", "D12/new/.1692295858.diff"] {
            assert!(is_raw_diff(name), "{name}");
        }
        for name in [
            "D12.1692295858.txt",
            "a.diff",
            "D12/old/.1.diff",
            "Dx/new/.1.diff",
            "D12/new/a/b.diff",
            "/D12/new/.1.diff",
        ] {
            assert!(!is_raw_diff(name), "{name}");
        }
    }

    #[test]
    fn request_uris_are_encoded_like_phutil_uri() {
        assert_eq!(request_uri("/D1", None), "/D1");
        assert_eq!(request_uri("/D1", Some("")), "/D1");
        assert_eq!(request_uri("/D1", Some("id=2&vs=1")), "/D1?id=2&vs=1");
        // `__path__` is dropped; values are decoded, then `rawurlencode()`d.
        assert_eq!(
            request_uri("/D1/new/", Some("__path__=/D1/new/&large&a=b+c%7E*")),
            "/D1/new/?large=&a=b%20c~%2A"
        );
    }

    #[test]
    fn diff_parameters_are_plain_ids() {
        assert_eq!(diff_parameters(None).ok(), Some(None));
        assert_eq!(
            diff_parameters(Some("vs=12&id=34")).ok(),
            Some(Some("34".to_owned()))
        );
        assert_eq!(diff_parameters(Some("vs=12")).ok(), Some(None));
        // The history's "Base" row: the active diff.
        assert_eq!(diff_parameters(Some("id=")).ok(), Some(None));
        // The history form's Base radio.
        assert_eq!(
            diff_parameters(Some("vs=on&id=34")).ok(),
            Some(Some("34".to_owned()))
        );
        for query in [
            "id=012",
            "vs=1&vs=2",
            "vs=on&vs=1",
            "vs=o%6E",
            "id=&id=",
            "large=a&large=b",
            "id=1&",
            "vs=-1",
        ] {
            assert!(diff_parameters(Some(query)).is_err(), "{query}");
        }
    }

    #[test]
    fn bug_numbers_link_to_bugzilla() {
        assert_eq!(
            markup_header("Bug 123 - Fix <it>", "http://bmo.test"),
            "<span><a href=\"http://bmo.test/show_bug.cgi?id=123\" class=\"bug-number\">\
             Bug 123</a> - Fix &lt;it&gt;</span>"
        );
        assert!(markup_header("bug #7: x", "http://bmo.test/").contains(">bug #7</a>: x"));
        assert_eq!(markup_header("Fix bug 1", "http://bmo.test"), "Fix bug 1");
    }
}
