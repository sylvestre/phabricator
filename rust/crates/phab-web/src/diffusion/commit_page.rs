//! A Git commit in the Phabricator style (`DiffusionCommitController`):
//! the header with the audit status and the commit tag; the curtain with
//! "Edit Commit", "Download Raw Diff", the related objects, the
//! subscription, mute and flag actions and their panels; the description
//! and the details (provenance, parents, branches and tags, references);
//! the timeline (the "committed" transaction, comments, subscribers and
//! project tags, drawn by the revision timeline from the audit tables);
//! the "Tags" panel; the merged changes; then
//! the table of contents with Diffusion's history and browse links, the
//! changesets' placeholders (their content comes from `diff/`) and the
//! comment form with the audit actions, all in the paths panel's
//! formation (`DifferentialFileTreeEngine`).
//!
//! Audits: the header's audit status, the "Auditors" properties (users,
//! their status and the viewer's own highlighted), the audit actions,
//! states and auditors in the timeline, and the comment form's auditors
//! and the audit actions the viewer may take.
//!
//! Left to PHP (`421`), on top of what [`super::Context`] and the chrome
//! leave it: abbreviated hashes shorter than 12 characters (PHP resolves
//! them through Git), query strings (`?diff=`, `?show_all=`), Bugtraq links,
//! ambiguous, unimported, unreachable or unpublished commits, auditors who
//! aren't users ("Group Auditors") and statuses PHP doesn't know, commits
//! with several revisions or one the
//! viewer can't see, reverts of objects other than commits the viewer
//! sees, a reviewer who isn't a user,
//! timelines with other transactions (buildables, "Partially Audited"
//! states...), inline
//! comments, mentions or more than a page of events, empty commits and
//! commits of more than 100 paths, moves
//! and copies, more than 50 merged commits, and the viewer's paths panel
//! and editor settings.

use std::collections::HashMap;

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_diffusion::commit_parents_query::CommitParentsQuery;
use phab_app_diffusion::merged_commits_query::MergedCommitsQuery;
use phab_app_diffusion::query::Query;
use phab_app_diffusion::refs_query::RefsQuery;
use phab_core::{Phid, PhidType};
use phab_db::edges;
use phab_diff::{ChangeType, Changeset, FileType};
use serde_json::{Value, json};

use super::commits::{self, Commit, Identifiers};
use super::search::DIFFUSION;
use super::{Context, Link, local_name};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::hovercard::Handle;
use crate::object_curtain::{ObjectCurtain, UserRef};
use crate::phui::comment::{self, CommentActions, CommentForm, tokenizer_action};
use crate::phui::layout::{self, Formation, StatusItem};
use crate::phui::page::{self, Chrome, Page};
use crate::phui::views::{Action, Crumb, Header, ListItem, ObjectBox, ObjectList};
use crate::phui::{Attrs, Resources, div, javelin_tag_lazy, phutil_tag};
use crate::revision_view::contents::{self, ListSource};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `DiffusionCommitController::CHANGES_LIMIT`.
const CHANGES_LIMIT: usize = 100;
/// `getMergeDisplayLimit()`.
const MERGE_LIMIT: usize = 50;
/// `DiffusionCommitRevertsCommitEdgeType`.
const COMMIT_REVERTS_COMMIT: i64 = 55;
/// `DiffusionCommitRevertedByCommitEdgeType`.
const COMMIT_REVERTED_BY_COMMIT: i64 = 56;

/// A user's token in a tokenizer's value (`getWireFormat()`).
fn user_token(user: &phab_auth::User) -> Value {
    crate::object_curtain::user_token(user)
}

/// An audit action of the comment form (`PhabricatorApplyEditField`).
fn audit_action(key: &str, label: &str, description: &str) -> Value {
    json!({
        "key": key,
        "label": label,
        "type": "static",
        "spec": { "value": true, "description": description },
        "initialValue": null,
        "groupKey": "audit",
        "conflictKey": "commit.action",
        "auralLabel": format!("Remove Action: {label}"),
        "buttonText": null,
    })
}

/// `PhutilURI` of the request's path with `?diff=1`: the path encoded
/// as `phutil_escape_uri()` does, slashes kept.
fn raw_diff_uri(path: &str) -> String {
    let decoded = crate::login::request::rawurldecode(path);
    let encoded = phab_auth::oauth::rawurlencode(&decoded).replace("%2F", "/");
    format!("{encoded}?diff=1")
}

/// An audit request of the commit (`PhabricatorRepositoryAuditRequest`).
struct AuditRequest {
    /// The row's ID, the key of the comment form's auditors.
    id: i64,
    /// A user's PHID.
    auditor: Phid,
    /// `auditStatus`.
    status: String,
}

/// `PhabricatorAuditRequestStatus`: the icon, its color and the name of a
/// request's status.
fn audit_request_status(status: &str) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match status {
        "audit-required" => ("fa-exclamation-circle", "orange", "Audit Required"),
        "requested" => ("fa-exclamation-circle", "orange", "Audit Requested"),
        "concerned" => ("fa-times-circle", "red", "Concern Raised"),
        "accepted" => ("fa-check-circle", "green", "Accepted"),
        "resigned" => ("fa-times", "grey", "Resigned"),
        _ => return None,
    })
}

/// `needAuditRequests()`: the commit's audit requests, in the order MySQL
/// reads PHP's query, which has no order: Rust's is the same. Auditors
/// who aren't users (PHP's "Group Auditors") and statuses PHP doesn't
/// know go to PHP.
async fn audit_requests<S: WebState>(
    state: &S,
    commit: &Commit,
) -> Result<Vec<AuditRequest>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT * FROM {} WHERE commitPHID IN (?)",
        database.table("repository", "repository_auditrequest")
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(commit.phid.as_str())
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let mut requests = Vec::new();
    for row in &found {
        let auditor = Phid::new(phab_db::rows::text(row, "auditorPHID")?);
        if auditor.phid_type() != PhidType::USER {
            return Err(PageError::Fallback("auditors who aren't users"));
        }
        let status = phab_db::rows::text(row, "auditStatus")?;
        if audit_request_status(&status).is_none() {
            return Err(PageError::Fallback("audit statuses Rust doesn't know"));
        }
        requests.push(AuditRequest {
            id: phab_db::rows::int(row, "id")?,
            auditor,
            status,
        });
    }
    Ok(requests)
}

/// `DiffusionCommitAuditStatus` of a commit with audits: its name, icon
/// and color, for the header's status; an unknown status is PHP's.
fn commit_audit_status(
    status: &str,
) -> Result<Option<(&'static str, &'static str, &'static str)>, PageError> {
    match status {
        "none" => Ok(None),
        "needs-audit" | "concern-raised" | "partially-audited" | "audited"
        | "needs-verification" => Ok(Some(super::commits::audit_status(status))),
        _ => Err(PageError::Fallback("audit statuses Rust doesn't know")),
    }
}

/// What the page shows of a commit, loaded before anything renders.
struct Facts {
    commit: Commit,
    /// The audit requests, and the header's audit status.
    audits: Vec<AuditRequest>,
    audit_status: Option<(&'static str, &'static str, &'static str)>,
    /// The commit as the URI names it, which the links keep.
    requested: String,
    message: String,
    /// The projects (`PhabricatorProjectsCurtainExtension`), newest first.
    projects: Vec<Phid>,
    parents: Vec<Commit>,
    merges: Vec<crate::phui::views::ObjectItem>,
    refs: Vec<String>,
    changesets: Vec<Changeset>,
    /// The users of the page, by PHID, with their handles and images.
    users: HashMap<Phid, UserRef>,
    /// The author and committer (`newCommitAuthorView()`,
    /// `newCommitCommitterView()`), if PHP shows them.
    author: Option<Provenance>,
    committer: Option<Provenance>,
    /// "Reviewer": the user of the `reviewerPHID` detail.
    reviewer: Option<Phid>,
    /// `None` for a commit without an author date (an empty note).
    author_epoch: Option<i64>,
    /// The handle of the commit's revision, if any.
    revision: Option<Handle>,
    /// The commits it reverts, and those which revert it.
    reverts: Vec<Handle>,
    reverted_by: Vec<Handle>,
    /// `getCommitExists()`: whether Git still has the commit. When it
    /// doesn't, the error panel says so, and the details show no parents,
    /// branches, tags or references.
    exists: bool,
    /// The commit isn't permanent: the "Unpublished" tag and panel.
    unpublished: bool,
    /// `renderStatusMessage()` of the main column, when the page shows no
    /// changesets: its title and text.
    status: Option<(&'static str, &'static str)>,
}

/// One query of `loadCommitState()`: its answer, or `None` when it raises
/// PHP's `CommandException` (a Git command which fails), which the
/// controller catches. Other errors are the page's.
async fn state_query(
    context: &Context,
    method: &dyn phab_conduit::Method,
    params: Value,
) -> Result<Option<Value>, PageError> {
    match context
        .execute(method, params, phab_auth::Writes::Skipped)
        .await?
    {
        Ok(value) => Ok(Some(value)),
        Err(phab_conduit::MethodError::Conduit {
            code,
            info: Some(info),
        }) if code == "ERR-CONDUIT-CORE" && info.starts_with("Command failed with error #") => {
            Ok(None)
        }
        // A command which fails, whose exception Rust doesn't reproduce:
        // the page shows its message only for a commit Git has, which
        // `load()` leaves to PHP.
        Err(phab_conduit::MethodError::Unsupported(reason))
            if reason == phab_app_diffusion::git::COMMAND_FAILS =>
        {
            Ok(None)
        }
        Err(error) => Err(context.page_error(error, false)),
    }
}

/// `getAuthorEpoch()` as `phabricator_datetime()` shows it: `None` for
/// the empty note of a commit without an author date, which PHP renders
/// as "Authored on " (`phabricator_format_local_time()` of a falsy epoch);
/// a date Rust can't read as PHP does goes to PHP.
fn author_date(commit: &Commit) -> Result<Option<i64>, PageError> {
    if let Some(epoch) = commit.author_epoch() {
        return Ok(Some(epoch));
    }
    // `getCommitRef()`: the `ref` map's key, else the detail.
    let value = commit
        .detail("ref")
        .and_then(Value::as_object)
        .and_then(|reference| reference.get("authorEpoch"))
        .or_else(|| commit.detail("authorEpoch"));
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.is_empty() || text == "0" => Ok(None),
        Some(Value::Number(number)) if number.as_i64() == Some(0) => Ok(None),
        Some(_) => Err(PageError::Fallback("unusual author dates")),
    }
}

/// The handles of the commits the edges of `edge_type` name, which
/// `renderHandleList()` links with their hovercards: commits the viewer
/// sees (their full name; struck when unreachable). Other objects, and
/// commits the viewer can't see, go to PHP.
async fn revert_handles<S: WebState>(
    state: &S,
    viewer: &WebUser,
    related: &[edges::Edge],
    edge_type: i64,
) -> Result<Vec<Handle>, PageError> {
    let phids: Vec<Phid> = related
        .iter()
        .filter(|edge| edge.edge_type == edge_type)
        .map(|edge| edge.dst.clone())
        .collect();
    if phids.is_empty() {
        return Ok(Vec::new());
    }
    if phids
        .iter()
        .any(|phid| phid.phid_type() != PhidType::COMMIT)
    {
        return Err(PageError::Fallback("reverts of objects other than commits"));
    }
    let handles = crate::harbormaster::load_handles(
        state,
        &crate::harbormaster::Scope::new(state, viewer),
        &phids,
    )
    .await?;
    phids
        .iter()
        .map(|phid| {
            let handle = handles
                .get(phid)
                .filter(|handle| handle.uri.is_some())
                .ok_or(PageError::Fallback("reverts the viewer can't see"))?;
            Ok(Handle {
                phid: phid.clone(),
                name: handle.full_name.clone(),
                uri: handle.uri.clone().unwrap_or_default(),
                closed: handle.closed,
                is_user: false,
                availability: crate::hovercard::Availability::Full,
            })
        })
        .collect()
}

/// Who authored or committed a commit, as the details show them.
enum Provenance {
    /// A user's handle.
    User(Phid),
    /// The handle of an identity without a user.
    Identity(Handle),
    /// `DiffusionView::renderName()` of the raw name.
    Raw(String),
}

impl Facts {
    /// The link or name of an author or committer (`renderLink()`).
    fn provenance_html(
        &self,
        resources: &mut Resources,
        person: &Provenance,
    ) -> Result<String, PageError> {
        Ok(match person {
            Provenance::User(phid) => {
                crate::hovercard::handle_link(resources, &self.user(phid)?.handle, false)
            }
            Provenance::Identity(handle) => handle.plain_link(),
            Provenance::Raw(name) => super::commit_list::render_name(resources, name),
        })
    }

    fn user(&self, phid: &Phid) -> Result<&UserRef, PageError> {
        self.users
            .get(phid)
            .ok_or(PageError::Fallback("users Rust can't show"))
    }
}

/// The hovercard handle of a commit: its name and summary.
fn commit_handle(context: &Context, commit: &Commit) -> Handle {
    Handle {
        phid: commit.phid.clone(),
        name: format!(
            "{}: {}",
            context.repository.format_commit_name(&commit.identifier),
            commit.summary
        ),
        uri: context.repository.commit_uri(&commit.identifier),
        closed: false,
        is_user: false,
        availability: crate::hovercard::Availability::Full,
    }
}

/// Why [`load()`] finds no commit: the repository hasn't imported it, or
/// it doesn't exist.
const NOT_IMPORTED: &str = "a commit not imported yet, or unknown";

/// The page of a commit the repository hasn't imported (no commit row):
/// `getCommitExists()` — the parents, the merged commits and the refs
/// Git gives, or else `diffusion.existsquery` — then "Commit Still
/// Parsing" under the crumbs, or a `404` for a commit Git doesn't know.
async fn still_parsing<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    context: &Context,
    hash: &str,
) -> Result<Response, PageError> {
    use phab_app_diffusion::exists_query::ExistsQuery;

    let mut failed = false;
    for (query, arguments) in [
        (0, json!({"commit": hash})),
        (1, json!({"commit": hash, "limit": MERGE_LIMIT + 1})),
        (2, json!({"commit": hash})),
    ] {
        let answer = match query {
            0 => context.call(&Query(CommitParentsQuery), arguments).await,
            1 => context.call(&Query(MergedCommitsQuery), arguments).await,
            _ => context.call(&Query(RefsQuery), arguments).await,
        };
        failed |= answer.is_err();
    }
    if failed {
        let exists = context
            .call(&Query(ExistsQuery), json!({"commit": hash}))
            .await
            .map_err(|_| PageError::Fallback("a commit Git can't read"))?;
        if !phab_core::php::is_truthy(&exists) {
            return Err(PageError::NotFoundRequiring(super::CONTEXT_RESOURCES));
        }
    }
    let repository = &context.repository;
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    // `DiffusionController::handleRequest()`.
    resources.require("diffusion-repository-css");
    let body = layout::info_view_icon(
        &mut resources,
        "error",
        Some("Commit Still Parsing"),
        Some("Failed to load the commit because the commit has not been parsed yet."),
    );
    let page = Page {
        title: "Commit Still Parsing".to_owned(),
        application: &DIFFUSION,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: DIFFUSION.name.to_owned(),
                href: Some("/diffusion/".to_owned()),
                icon: Some(DIFFUSION.icon.to_owned()),
            },
            Crumb {
                name: repository.name.clone(),
                href: Some(context.uri(
                    "branch",
                    Link {
                        path: Some("/"),
                        ..Link::default()
                    },
                )),
                icon: None,
            },
            Crumb {
                name: local_name(repository, hash),
                href: None,
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: None,
        application_menu: Vec::new(),
        classes: Vec::new(),
    };
    let config = state.config();
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}

/// Loads the commit and what the page shows of it, or a fallback.
#[expect(
    clippy::too_many_lines,
    reason = "the controller's queries and `loadCommitState()`, in order"
)]
async fn load<S: WebState>(
    state: &S,
    viewer: &WebUser,
    context: &Context,
    hash: &str,
) -> Result<Facts, PageError> {
    let database = state.database();
    let repository = &context.repository;
    let mut found = commits::load(database, repository.id, Identifiers::Prefix(hash)).await?;
    let commit = match found.len() {
        1 => found.remove(0),
        0 => return Err(PageError::Fallback(NOT_IMPORTED)),
        _ => return Err(PageError::Fallback("an ambiguous commit")),
    };
    let audit_status = commit_audit_status(&commit.audit_status)?;
    let audits = audit_requests(state, &commit).await?;
    if !commit.has_flags(commits::IMPORTED_ALL) {
        return Err(PageError::Fallback("commits still importing"));
    }
    if commit.has_flags(commits::IMPORTED_UNREACHABLE) {
        return Err(PageError::Fallback("unreachable commits"));
    }
    // `newPublisherHoldReasons()`: the panel of an unpublished commit
    // without hold reasons says "No further details are available.".
    let unpublished = !commit.has_flags(commits::IMPORTED_PERMANENT);
    if unpublished
        && ["holdReasons", "autocloseReason"]
            .iter()
            .any(|key| commit.detail(key).is_some_and(phab_core::php::is_truthy))
    {
        return Err(PageError::Fallback("unpublished commits with hold reasons"));
    }
    // `if ($data->getCommitDetail('reviewerPHID'))`: a user's handle.
    let reviewer = match commit.detail("reviewerPHID") {
        None | Some(Value::Null) => None,
        Some(Value::String(phid)) if !phab_core::php::is_truthy_str(phid) => None,
        Some(Value::String(phid)) if Phid::new(phid.as_str()).phid_type() == PhidType::USER => {
            Some(Phid::new(phid.as_str()))
        }
        Some(_) => {
            return Err(PageError::Fallback(
                "commits with a reviewer other than a user",
            ));
        }
    };
    let message = commit
        .message()
        .ok_or(PageError::Fallback("commits without data"))?
        .to_owned();
    let related = edges::load_edges(
        database,
        std::slice::from_ref(&commit.phid),
        &[
            edges::COMMIT_HAS_REVISION,
            COMMIT_REVERTS_COMMIT,
            COMMIT_REVERTED_BY_COMMIT,
        ],
        None,
    )
    .await?;
    let projects = edges::load_destination_phids(
        database,
        std::slice::from_ref(&commit.phid),
        &[edges::OBJECT_HAS_PROJECT],
        None,
    )
    .await?;
    // "Reverts" and "Reverted By": `renderHandleList()` of the commits,
    // in the edges' order.
    let reverts = revert_handles(state, viewer, &related, COMMIT_REVERTS_COMMIT).await?;
    let reverted_by = revert_handles(state, viewer, &related, COMMIT_REVERTED_BY_COMMIT).await?;
    let related: Vec<_> = related
        .into_iter()
        .filter(|edge| edge.edge_type == edges::COMMIT_HAS_REVISION)
        .collect();
    // "Differential Revision": the first revision's link
    // (`renderLink()`), which the viewer must see.
    let revision = match related.as_slice() {
        [] => None,
        [edge] => {
            let handles = crate::harbormaster::load_handles(
                state,
                &crate::harbormaster::Scope::new(state, viewer),
                std::slice::from_ref(&edge.dst),
            )
            .await?;
            let handle = handles
                .get(&edge.dst)
                .filter(|handle| handle.uri.is_some())
                .ok_or(PageError::Fallback("revisions the viewer can't see"))?;
            Some(Handle {
                phid: edge.dst.clone(),
                name: handle.full_name.clone(),
                uri: handle.uri.clone().unwrap_or_default(),
                closed: handle.closed,
                is_user: false,
                availability: crate::hovercard::Availability::Full,
            })
        }
        _ => return Err(PageError::Fallback("commits with several revisions")),
    };

    // `loadCommitState()`: PHP catches the queries' `CommandException`s,
    // then asks `diffusion.existsquery`: a commit Git no longer has is the
    // page's error panel; the errors of a commit Git has are the messages
    // PHP shows, which Rust leaves to PHP.
    let identifier = commit.identifier.clone();
    let parents = state_query(
        context,
        &Query(CommitParentsQuery),
        json!({"commit": identifier}),
    )
    .await?;
    let merges = state_query(
        context,
        &Query(MergedCommitsQuery),
        json!({"commit": identifier, "limit": MERGE_LIMIT + 1}),
    )
    .await?;
    let refs = state_query(context, &Query(RefsQuery), json!({"commit": identifier})).await?;
    let answered = [parents.is_some(), merges.is_some(), refs.is_some()];
    let exists = match state_answers(answered) {
        Some(true) => true,
        Some(false) => {
            let exists = context
                .call(
                    &Query(phab_app_diffusion::exists_query::ExistsQuery),
                    json!({"commit": identifier}),
                )
                .await
                .map_err(|_| PageError::Fallback("a commit Git can't read"))?;
            if phab_core::php::is_truthy(&exists) {
                return Err(PageError::Fallback("a commit Git can't read"));
            }
            false
        }
        None => return Err(PageError::Fallback("a commit Git can't read")),
    };
    let (parents, merges, refs) = (
        parents.unwrap_or(Value::Null),
        merges.unwrap_or(Value::Null),
        refs.unwrap_or(Value::Null),
    );
    let parents: Vec<String> = parents
        .as_array()
        .map(|parents| {
            parents
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let refs: Vec<String> = refs
        .as_array()
        .map(|refs| {
            refs.iter()
                .filter_map(|reference| reference.get("ref")?.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    // The parents Diffusion imported, newest first as the query loads
    // them.
    let mut parents = commits::load(database, repository.id, Identifiers::Exact(&parents)).await?;
    parents.sort_by_key(|parent| std::cmp::Reverse(parent.id));

    // The changes.
    let (changes, limited) = super::commit::path_changes(state, &commit, 1000).await?;
    if limited || changes.len() > CHANGES_LIMIT {
        return Err(PageError::Fallback("commits of more than 100 paths"));
    }
    // `DiffusionCommitHintQuery` of an empty commit: an unreadable or
    // rewritten commit is PHP's.
    if changes.is_empty() && has_hint(state, repository, &commit.identifier).await? {
        return Err(PageError::Fallback("commits with hints"));
    }
    let status = if changes.is_empty() {
        Some((
            "Empty Commit",
            "This commit is empty and does not affect any paths.",
        ))
    } else if !exists {
        Some((
            "Commit No Longer Exists",
            "This commit no longer exists in the repository.",
        ))
    } else {
        None
    };
    let mut changesets = Vec::new();
    for change in &changes {
        if !matches!(change.change_type, 1..=3) {
            return Err(PageError::Fallback("moves and copies"));
        }
        if change.path.is_empty() || change.path.contains(' ') {
            return Err(PageError::Fallback("unusual paths"));
        }
        // `convertToArcanistChanges()`: normal files are text.
        let file_type = if change.file_type == 7 {
            1
        } else {
            change.file_type
        };
        changesets.push(Changeset {
            id: change.path_id,
            phid: None,
            diff_id: 0,
            old_file: None,
            filename: change.path.clone(),
            away_paths: Vec::new(),
            change_type: ChangeType::from_value(change.change_type),
            file_type: FileType::from_value(file_type),
            metadata: Value::Null,
            old_properties: Value::Null,
            new_properties: Value::Null,
            add_lines: 0,
            del_lines: 0,
            hunks: Vec::new(),
        });
    }

    // The merged commits, as the history lists them.
    let merges = super::history_page::path_changes(&merges);
    if merges.len() > MERGE_LIMIT {
        return Err(PageError::Fallback("more than 50 merged commits"));
    }
    let merges = if merges.is_empty() {
        Vec::new()
    } else {
        let hashes: Vec<String> = merges.iter().map(|(hash, _)| hash.clone()).collect();
        super::history_page::graph_items(state, viewer, context, &hashes).await?
    };

    // The people: the author and committer (`newCommitAuthorView()`).
    let author = commit.author();
    let committer = if commit.is_author_committer() {
        None
    } else {
        commit.committer()
    };
    let identities: Vec<Phid> = [&author, &committer]
        .into_iter()
        .flatten()
        .filter_map(|person| match person {
            commits::Person::Phid(phid) if phid.phid_type() == super::hovercard::IDENTITY => {
                Some(phid.clone())
            }
            _ => None,
        })
        .collect();
    let identities = super::hovercard::identity_handles(state, &identities).await?;
    let mut phids: Vec<Phid> = Vec::new();
    let mut provenance = |person: Option<commits::Person>| -> Result<_, PageError> {
        Ok(match person {
            None => None,
            Some(commits::Person::Raw(name)) if name.is_empty() => None,
            Some(commits::Person::Raw(name)) => Some(Provenance::Raw(name)),
            Some(commits::Person::Phid(phid)) if phid.phid_type() == PhidType::USER => {
                phids.push(phid.clone());
                Some(Provenance::User(phid))
            }
            Some(commits::Person::Phid(phid)) => Some(Provenance::Identity(
                identities
                    .get(&phid)
                    .cloned()
                    .ok_or(PageError::Fallback("authors Rust can't show"))?,
            )),
        })
    };
    let author = provenance(author)?;
    let committer = provenance(committer)?;
    phids.extend(reviewer.clone());
    phids.extend(audits.iter().map(|audit| audit.auditor.clone()));
    phids.sort();
    phids.dedup();
    let refs_of_users = crate::object_curtain::load_user_refs(state, viewer, &phids).await?;
    let users = phids.into_iter().zip(refs_of_users).collect();
    let author_epoch = author_date(&commit)?;
    Ok(Facts {
        commit,
        audits,
        audit_status,
        requested: hash.to_owned(),
        message,
        projects,
        parents,
        merges,
        refs,
        changesets,
        users,
        author,
        committer,
        reviewer,
        author_epoch,
        revision,
        reverts,
        reverted_by,
        exists,
        unpublished,
        status,
    })
}

/// Whether the repository has a hint (`repository_commithint`) for the
/// commit as its old identifier.
async fn has_hint<S: WebState>(
    state: &S,
    repository: &super::Repository,
    identifier: &str,
) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} WHERE repositoryPHID = ? AND oldCommitIdentifier = ? LIMIT 1",
        database.table("repository", "repository_commithint")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(repository.phid.as_str())
        .bind(identifier)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some())
}

/// `buildPropertyListView()`: the details box.
#[expect(
    clippy::too_many_lines,
    reason = "the controller's properties, in PHP's order"
)]
fn details_box(
    resources: &mut Resources,
    (context, chrome, viewer): (&Context, &Chrome, Option<&Phid>),
    facts: &Facts,
    (author, committer): &(Option<String>, Option<String>),
) -> Result<String, PageError> {
    let mut properties: Vec<(&str, String)> = Vec::new();
    // "Auditors" (`renderAuditStatusView()`): each user's handle without
    // its hovercard, the status as the icon's tooltip, the audits the
    // viewer has authority over highlighted: with user auditors only,
    // the viewer's own.
    if !facts.audits.is_empty() {
        let mut items = Vec::new();
        for audit in &facts.audits {
            let (icon, color, name) = audit_request_status(&audit.status)
                .ok_or(PageError::Fallback("audit statuses Rust doesn't know"))?;
            items.push(StatusItem {
                icon: Some((format!("{icon} {color}"), Some(name.to_owned()))),
                target: facts.user(&audit.auditor)?.handle.plain_link(),
                note: None,
                highlighted: viewer.is_some_and(|viewer| *viewer == audit.auditor),
            });
        }
        properties.push(("Auditors", layout::status_list(resources, &items)));
    }
    // The provenance: who authored the commit, and committed it.
    let mut provenance = Vec::new();
    if let Some(author) = author {
        provenance.push(StatusItem {
            icon: None,
            target: author.clone(),
            note: Some(escape(&format!(
                "Authored on {}",
                facts
                    .author_epoch
                    .map(|epoch| chrome.datetime(epoch))
                    .unwrap_or_default()
            ))),
            highlighted: false,
        });
    }
    if let Some(committer) = committer {
        provenance.push(StatusItem {
            icon: None,
            target: committer.clone(),
            note: Some(escape(&format!(
                "Committed on {}",
                chrome.datetime(facts.commit.epoch)
            ))),
            highlighted: false,
        });
    }
    properties.push(("Provenance", layout::status_list(resources, &provenance)));
    if let Some(reviewer) = &facts.reviewer {
        properties.push((
            "Reviewer",
            crate::hovercard::handle_link(resources, &facts.user(reviewer)?.handle, false),
        ));
    }
    if let Some(revision) = &facts.revision {
        properties.push((
            "Differential Revision",
            crate::hovercard::handle_link(resources, revision, false),
        ));
    }
    if !facts.parents.is_empty() {
        // `renderHandleList()`: one parent per line.
        let links: Vec<String> = facts
            .parents
            .iter()
            .map(|parent| {
                crate::hovercard::handle_link(resources, &commit_handle(context, parent), true)
            })
            .collect();
        properties.push((
            "Parents",
            phutil_tag(
                "span",
                &Attrs::new().with("class", ""),
                Some(&links.join("<br />")),
            ),
        ));
    }
    let span = |id: &str| phutil_tag("span", &Attrs::new().with("id", id), Some("Unknown"));
    if facts.exists {
        properties.push(("Branches", span("commit-branches")));
        properties.push(("Tags", span("commit-tags")));
    }
    if !facts.refs.is_empty() {
        let links: Vec<String> = facts
            .refs
            .iter()
            .map(|reference| {
                let href = context.uri(
                    "browse",
                    Link {
                        branch: Some(reference),
                        commit: Some(&facts.requested),
                        ..Link::default()
                    },
                );
                phutil_tag(
                    "a",
                    &Attrs::new().with("href", href),
                    Some(&escape(reference)),
                )
            })
            .collect();
        properties.push(("References", links.join(", ")));
    }
    for (label, handles) in [
        ("Reverts", &facts.reverts),
        ("Reverted By", &facts.reverted_by),
    ] {
        if handles.is_empty() {
            continue;
        }
        let links: Vec<String> = handles
            .iter()
            .map(|handle| crate::hovercard::handle_link(resources, handle, true))
            .collect();
        properties.push((
            label,
            phutil_tag(
                "span",
                &Attrs::new().with("class", ""),
                Some(&links.join("<br />")),
            ),
        ));
    }
    let list = crate::phui::views::property_list(resources, &properties);
    let mut details = ObjectBox::new();
    details.header_text = Some("Details".to_owned());
    details.background = Some("phui-box-blue-property".to_owned());
    details.children = Box::new(move |_| list);
    Ok(details.render(resources))
}

/// The panel of an unpublished commit without hold reasons
/// (`PHUIInfoView` titled "Unpublished Commit · Learn More").
fn unpublished_panel(resources: &mut Resources) -> String {
    // `PhabricatorEnv::getDoclink()`.
    let link = phutil_tag(
        "a",
        &Attrs::new()
            .with(
                "href",
                "https://secure.phabricator.com/diviner/find/?name=Diffusion%20User%20Guide%3A%20\
                 Permanent%20Refs&type=article&jump=1",
            )
            .with("target", "_blank"),
        Some("Learn More"),
    );
    layout::info_view_icon_html_title(
        resources,
        "warning",
        &format!("Unpublished Commit \u{b7} {link}"),
        "No further details are available.",
    )
}

/// `buildTableOfContents()`'s context links: each changeset's history
/// and browse links, which render in the controller.
fn toc_context(resources: &mut Resources, context: &Context, facts: &Facts) -> Vec<String> {
    let mut cells = Vec::new();
    for changeset in &facts.changesets {
        let path = &changeset.filename;
        let link = |action: &str| {
            context.uri(
                action,
                Link {
                    path: Some(path),
                    commit: Some(&facts.requested),
                    ..Link::default()
                },
            )
        };
        // `linkHistory()`, then `linkBrowse()` without a name.
        let history = javelin_tag_lazy(
            resources,
            "a",
            Attrs::new()
                .with("href", link("history"))
                .with("class", "diffusion-link-icon")
                .with("sigil", "has-tooltip")
                .with("meta", json!({"tip": "History", "align": "E"})),
            |resources| {
                Some(crate::phui::views::Icon::new("fa-history bluegrey").render(resources))
            },
        );
        resources.require("diffusion-icons-css");
        resources.init_behavior("phabricator-tooltips");
        let file_type = changeset.file_type.value();
        let icon = format!(
            "{} {}",
            super::browse::file_icon(file_type),
            super::browse_page::file_color(file_type)
        );
        let browse = javelin_tag_lazy(
            resources,
            "a",
            Attrs::new()
                .with("href", link("browse"))
                .with("class", "diffusion-link-icon")
                .with("sigil", "has-tooltip")
                .with("meta", json!({"tip": "Browse", "align": "E"})),
            |resources| Some(crate::phui::views::Icon::new(icon).render(resources)),
        );
        cells.push(format!("{history} {browse}"));
    }
    cells
}

/// The comment form, with the audit actions the viewer may take.
fn comment_form(
    resources: &mut Resources,
    facts: &Facts,
    form: (&WebUser, &str, &comment::Draft),
    (curtain, chunk_threshold, can_author_close): (&ObjectCurtain, Option<i64>, bool),
    (viewer_image, project_tokens): (&str, &[(String, Value)]),
) -> String {
    let (viewer, comment_id, draft) = form;
    let commit = &facts.commit;
    // "Change Auditors": the auditors (`getAuditorPHIDsForEdit()`, keyed
    // by their request's ID) and their tokens.
    let auditor_tokens: Vec<(String, Value)> = facts
        .audits
        .iter()
        .filter_map(|audit| {
            let user = &facts.users.get(&audit.auditor)?.user;
            Some((audit.auditor.as_str().to_owned(), user_token(user)))
        })
        .collect();
    let mut auditors = tokenizer_action(
        resources,
        "auditors",
        "Change Auditors",
        "DiffusionAuditorDatasource",
        "Type a user, project or package name...",
        None,
        &auditor_tokens,
    );
    if !facts.audits.is_empty() {
        auditors["initialValue"] = Value::Object(
            facts
                .audits
                .iter()
                .map(|audit| (audit.id.to_string(), json!(audit.auditor.as_str())))
                .collect(),
        );
    }
    let mut actions = vec![("auditors".to_owned(), auditors)];
    // The audit actions the viewer may take (`isActionAvailable()`): with
    // user auditors only, the viewer has authority over their own audit.
    let viewer_phid = viewer.user.phid.as_str().to_owned();
    let audits: Vec<(String, String)> = facts
        .audits
        .iter()
        .map(|audit| (audit.auditor.as_str().to_owned(), audit.status.clone()))
        .collect();
    let effective_author = commit.effective_author_phid();
    let available = phab_app_diffusion::commit_edit::available_actions(
        Some(&viewer_phid),
        effective_author.as_ref().map(Phid::as_str),
        (std::slice::from_ref(&viewer_phid), can_author_close),
        &audits,
        &commit.audit_status,
    );
    for key in available {
        let action = match key {
            "accept" => audit_action("accept", "Accept Commit", "This commit will be approved."),
            "concern" => audit_action(
                "concern",
                "Raise Concern",
                "This commit will be returned to the author for consideration.",
            ),
            "verify" => {
                let mut action = audit_action(
                    "verify",
                    "Request Verification",
                    "Auditors will be asked to verify that concerns have been addressed.",
                );
                action["groupKey"] = json!("commit");
                action
            }
            _ => audit_action(
                "resign",
                "Resign as Auditor",
                "You will resign as an auditor for this commit.",
            ),
        };
        actions.push((key.to_owned(), action));
    }
    actions.push((
        "projectPHIDs".to_owned(),
        tokenizer_action(
            resources,
            "projectPHIDs",
            "Change Project Tags",
            "PhabricatorProjectDatasource",
            "Type a project name...",
            None,
            project_tokens,
        ),
    ));
    let subscribers: Vec<(String, Value)> = curtain
        .subscriber_users()
        .into_iter()
        .map(|user| (user.phid.as_str().to_owned(), user_token(user)))
        .collect();
    actions.push((
        "subscriberPHIDs".to_owned(),
        tokenizer_action(
            resources,
            "subscriberPHIDs",
            "Change Subscribers",
            "PhabricatorMetaMTAMailableDatasource",
            "Type a user, project, package, or mailing list name...",
            None,
            &subscribers,
        ),
    ));
    let view_data = json!([]);
    comment::render(
        resources,
        &CommentForm {
            object_phid: &commit.phid,
            action_uri: format!("/diffusion/commit/edit/{}/comment/", commit.id),
            comment_id,
            csrf: &viewer.csrf_token,
            viewer_image,
            draft,
            chunk_threshold,
            submit: "Submit",
            actions: Some(CommentActions {
                actions,
                groups: &[("audit", "Audit Actions"), ("commit", "Commit Actions")],
                view_data: &view_data,
                warning: None,
            }),
        },
    )
}

/// `GET /R<id>:<hash>`, `/r<CALLSIGN><hash>` and
/// `/diffusion/<x>/commit/<hash>/` in the Phabricator style.
#[expect(
    clippy::too_many_lines,
    reason = "the controller, then the formation, in the order PHP renders them"
)]
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    context: Context,
    (hash, query, path): (&str, Option<&str>, &str),
) -> Result<Response, PageError> {
    super::phabricator::check(&context, query)?;
    // PHP resolves the URI's commit through Git, which refuses short or
    // ambiguous abbreviations: Rust takes the hashes its own links use.
    if hash.len() < 12 {
        return Err(PageError::Fallback("abbreviated commit hashes"));
    }
    let config = state.config();
    if config.nonempty_string("bugtraq.url").is_some() {
        return Err(PageError::Fallback("Bugtraq links"));
    }
    let facts = match load(state, viewer, &context, hash).await {
        Err(PageError::Fallback(NOT_IMPORTED)) => {
            return still_parsing(state, viewer, headers, &context, hash).await;
        }
        loaded => loaded?,
    };
    let commit = &facts.commit;
    let user = &viewer.user;
    let database = state.database();
    let curtain = ObjectCurtain::load(
        state,
        viewer,
        &commit.phid,
        commit.author_phid.as_ref() == Some(&user.phid),
    )
    .await?;
    // `buildComments()`: the timeline, whose start the viewer's comments
    // hide; the handles it and the Tags panel render; the quote reference
    // (`getMonogram()`).
    let mut commit_timeline =
        crate::revision_view::timeline::load_commit(state, viewer, &commit.phid).await?;
    let mut handle_phids = commit_timeline.handles();
    handle_phids.extend(facts.projects.iter().cloned());
    let timeline_handles = crate::revision_view::load_handles(state, viewer, &handle_phids).await?;
    // The projects' tokens of the comment form's "Change Project Tags",
    // which logged-out visitors don't get.
    let project_tokens = if viewer.is_anonymous() {
        Vec::new()
    } else {
        facts
            .projects
            .iter()
            .rev()
            .map(|project| {
                Ok((
                    project.as_str().to_owned(),
                    crate::revision_view::comment::token(&timeline_handles, project)?,
                ))
            })
            .collect::<Result<Vec<_>, PageError>>()?
    };
    let quote_ref = match &context.repository.callsign {
        Some(callsign) => format!("r{callsign}{}", commit.identifier),
        None => format!("R{}:{}", context.repository.id, commit.identifier),
    };
    let draft = comment::load_draft(
        state,
        ("audit", "audit_transaction"),
        &commit.phid,
        &user.phid,
    )
    .await?;
    // `$show_changesets`: a commit Git has, with changes.
    let show_changesets = facts.status.is_none();
    // The settings of the paths panel, which `DifferentialFileTreeEngine`
    // reads only when it draws the panel: a disabled one (no changesets)
    // leaves the content as it is, whatever the viewer chose.
    let (paths_visible, width) = if show_changesets {
        let preferences = phab_app_settings::preferences::load(database, &user.phid)
            .await
            .map_err(crate::revision_view::internal)?;
        let global = phab_app_settings::preferences::load_global(database)
            .await
            .map_err(crate::revision_view::internal)?;
        let setting = |key| crate::hovercard::setting(&preferences, global.as_ref(), key);
        // `getIsVisible()`: the paths panel the viewer chose to show. A
        // visitor's is the global default, whose panel for visitors Rust
        // hasn't compared with PHP's: PHP's, as on revision pages.
        let visible =
            setting("nav-collapsed").is_some_and(|value| phab_core::php::is_truthy(&value));
        if visible && viewer.is_anonymous() {
            return Err(PageError::Fallback(
                "a global default showing visitors the paths panel",
            ));
        }
        let width = match setting("filetree.width") {
            None => 240,
            Some(Value::Number(number)) => number.as_i64().unwrap_or(0),
            Some(Value::String(text)) => crate::search_form::int_cast(&text),
            Some(_) => return Err(PageError::Fallback("unusual panel widths")),
        };
        let width = if width == 0 {
            240
        } else {
            width.clamp(150, 512)
        };
        (visible, width)
    } else {
        (false, 240)
    };
    let message = crate::remarkup::render_phui(state, &user.viewer(), &[facts.message.as_str()])
        .await?
        .remove(0);
    let chunk_threshold = phab_app_files::storage::Engines::from_config(config)
        .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?
        .chunk_threshold();
    let can_author_close = config
        .value("audit.can-author-close-audit")
        .is_some_and(phab_core::php::is_truthy);
    // A logged-out visitor: commits' edit policy is "users"
    // (`PhabricatorRepositoryCommit::getPolicy()`), so nothing is
    // editable; the comment area is "Log In to Comment" when they can see
    // an edit form of commits, nothing otherwise and the timeline ends
    // (`buildEditEngineCommentView()`).
    let logged_out = viewer.is_anonymous();
    let logged_out_form = if logged_out {
        Some(crate::web_edit::logged_out_sees_edit_form(state, "diffusion.commit").await?)
    } else {
        None
    };
    commit_timeline.terminate = logged_out_form == Some(false);
    let chrome = Chrome::load(state, viewer, headers).await?;

    // The controller.
    let mut resources = Resources::new(0);
    resources.require("diffusion-repository-css");
    let repository = &context.repository;
    // `newCurtainView()`: the action list's ID.
    let action_list_id = resources.unique_id();
    // `buildPropertyListView()`: the author and committer render now (a
    // raw name's tooltip takes its metadata first), the branches and tags
    // load later.
    let provenance = (
        facts
            .author
            .as_ref()
            .map(|person| facts.provenance_html(&mut resources, person))
            .transpose()?,
        facts
            .committer
            .as_ref()
            .map(|person| facts.provenance_html(&mut resources, person))
            .transpose()?,
    );
    if facts.exists {
        let root = format!("{}commit/{}", repository.uri(), commit.identifier);
        resources.init_behavior_with(
            "diffusion-commit-branches",
            json!({
                format!("{root}/branches/"): "commit-branches",
                format!("{root}/tags/"): "commit-tags",
            }),
        );
    }
    let mut message = message;
    crate::remarkup::number_marks(&mut resources, &mut message);
    if !facts.merges.is_empty() {
        // `newObjectItemViews()`.
        resources.require("diffusion-css");
    }
    let context_cells = if show_changesets {
        toc_context(&mut resources, &context, &facts)
    } else {
        Vec::new()
    };
    // `renderAddCommentPanel()`, and the comment's textarea ID.
    resources.require("differential-core-view-css");
    let comment_id = resources.unique_id();

    // The changesets of the list: directories aren't.
    let listed: Vec<Changeset> = facts
        .changesets
        .iter()
        .filter(|changeset| changeset.file_type != FileType::Directory)
        .cloned()
        .collect();
    let references: Vec<String> = listed
        .iter()
        .map(|changeset| {
            super::uri::rendering_ref(repository, &context.branch, &changeset.filename, hash)
        })
        .collect();
    let commit_phid = commit.phid.as_str().to_owned();
    let source = ListSource::Commit {
        title: repository.format_commit_name(&commit.identifier),
        references,
        render_uri: format!("{}diff/", repository.uri()),
        commit_phid: &commit_phid,
    };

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
    let name = local_name(repository, &commit.identifier);
    let viewer_phid = (!logged_out).then(|| user.phid.clone());
    let mut failure: Option<PageError> = None;
    let mut draw_page = |resources: &mut Resources, formation_id: &mut Option<String>| {
        let crumbs = crate::phui::views::crumbs(
            resources,
            &[],
            &[
                Crumb {
                    name: DIFFUSION.name.to_owned(),
                    href: Some("/diffusion/".to_owned()),
                    icon: Some(DIFFUSION.icon.to_owned()),
                },
                Crumb {
                    name: repository.name.clone(),
                    href: Some(context.uri(
                        "branch",
                        Link {
                            path: Some("/"),
                            ..Link::default()
                        },
                    )),
                    icon: None,
                },
                Crumb {
                    name: name.clone(),
                    href: None,
                    icon: None,
                },
            ],
            true,
        );

        // The main column: the description, the details, the timeline and
        // the merged changes.
        let mut description = ObjectBox::new();
        description.header_text = Some("Description".to_owned());
        description.background = Some("phui-box-blue-property".to_owned());
        description.children = Box::new(|resources: &mut Resources| {
            resources.require("phui-property-list-view-css");
            div(
                "phui-property-list-section",
                &div(
                    "phui-property-list-text-content",
                    &div("diffusion-commit-message phabricator-remarkup", &message),
                ),
            )
        });
        // `$unpublished_panel` and `$error_panel`.
        let mut main = String::new();
        if facts.unpublished {
            main.push_str(&unpublished_panel(resources));
        }
        if !facts.exists {
            main.push_str(&layout::info_view_icon(
                resources,
                "warning",
                None,
                Some(
                    "This commit no longer exists in the repository. It may have been part of \
                     a branch which was deleted.",
                ),
            ));
        }
        main.push_str(&description.render(resources));
        match details_box(
            resources,
            (&context, &chrome, viewer_phid.as_ref()),
            &facts,
            &provenance,
        ) {
            Ok(html) => main.push_str(&html),
            Err(error) => {
                failure = Some(error);
                return String::new();
            }
        }
        // `buildComments()`: the timeline, quoting into the comment form.
        match commit_timeline.render(
            resources,
            &timeline_handles,
            &chrome,
            &comment_id,
            &quote_ref,
            &json!([]),
        ) {
            Ok(html) => main.push_str(&html),
            Err(error) => {
                failure = Some(error);
                return String::new();
            }
        }
        if !facts.merges.is_empty() {
            let mut merges = ObjectBox::new();
            merges.header_text = Some("Merged Changes".to_owned());
            merges.background = Some("phui-box-blue-property".to_owned());
            merges.object_list = Some(ObjectList {
                items: facts.merges.clone(),
                ..ObjectList::default()
            });
            main.push_str(&merges.render(resources));
        }
        if let Some((title, text)) = facts.status {
            main.push_str(&layout::info_view_icon_flush(
                resources,
                "notice",
                Some(title),
                Some(text),
                true,
            ));
        }

        // The curtain.
        let mut actions = vec![
            Action {
                icon: Some("fa-pencil".to_owned()),
                disabled: logged_out,
                workflow: logged_out,
                ..Action::link(
                    "Edit Commit",
                    format!("/diffusion/commit/edit/{}/", commit.id),
                )
            },
            Action {
                icon: Some("fa-download".to_owned()),
                ..Action::link("Download Raw Diff", raw_diff_uri(path))
            },
            Action {
                icon: Some("fa-link".to_owned()),
                disabled: logged_out,
                submenu: vec![Action {
                    icon: Some("fa-cog".to_owned()),
                    workflow: true,
                    disabled: logged_out,
                    ..Action::link(
                        "Edit Revisions",
                        format!("/search/rel/commit.has-revision/{}/", commit.phid.as_str()),
                    )
                }],
                ..Action::link("Edit Related Objects...", "#")
            },
        ];
        actions.extend(curtain.actions());
        let side = match curtain.render_with(
            resources,
            &action_list_id,
            &actions,
            |resources: &mut Resources| {
                Ok(vec![(
                    "Tags".to_owned(),
                    crate::revision_view::tag_list(resources, &timeline_handles, &facts.projects)?,
                )])
            },
        ) {
            Ok(side) => side,
            Err(error) => {
                failure = Some(error);
                return String::new();
            }
        };

        // The footer: the table of contents, the changesets, the form.
        let mut footer = String::new();
        if show_changesets {
            let mut toc = ObjectBox::new();
            toc.header = Some(Header::new(format!("Changes ({})", facts.changesets.len())));
            toc.background = Some("phui-box-blue-property".to_owned());
            toc.collapsed = true;
            toc.children = Box::new(|resources: &mut Resources| {
                let table = contents::table_of_contents(
                    resources,
                    &facts.changesets,
                    Some(&context_cells),
                    &std::collections::HashMap::new(),
                );
                format!("{table}{}", layout::anchor(resources, "toc", true))
            });
            footer.push_str(&toc.render(resources));
            footer.push_str(&contents::changeset_list(
                resources,
                &source,
                None,
                &listed,
                formation_id,
                logged_out,
            ));
        }
        match logged_out_form {
            // The commit controller sets no request URI.
            Some(true) => footer.push_str(&comment::login_to_comment(resources, "")),
            Some(false) => {}
            None => footer.push_str(&comment_form(
                resources,
                &facts,
                (viewer, &comment_id, &draft),
                (&curtain, chunk_threshold, can_author_close),
                (chrome.profile_image(), &project_tokens),
            )),
        }

        // The header, then the two columns.
        let header = Header {
            text: if commit.summary.is_empty() {
                "Commit Detail".to_owned()
            } else {
                commit.summary.clone()
            },
            icon: Some("fa-code-fork".to_owned()),
            action_list_id: Some(action_list_id.clone()),
            // `setStatus()` of a commit with an audit status.
            status: facts
                .audit_status
                .map(|(name, icon, color)| crate::phui::views::Tag {
                    name: name.to_owned(),
                    icon: Some(icon.to_owned()),
                    color: Some(color.to_owned()),
                    ..crate::phui::views::Tag::default()
                }),
            tags: std::iter::once(super::phabricator::commit_hash_tag(
                &context,
                &commit.identifier,
            ))
            .chain(facts.unpublished.then(|| crate::phui::views::Tag {
                name: "Unpublished".to_owned(),
                color: Some("orange".to_owned()),
                ..crate::phui::views::Tag::default()
            }))
            .collect(),
            ..Header::default()
        }
        .render(resources);
        let column = crate::phui::views::two_column_with_footer(
            resources,
            &[],
            &main,
            &side,
            &header,
            &footer,
        );
        format!("{crumbs}{column}")
    };
    // `DifferentialFileTreeEngine::newView()`: a disabled panel (no
    // changesets) leaves the content as it is.
    let body = if show_changesets {
        formation.render(&mut resources, draw_page)
    } else {
        draw_page(&mut resources, &mut None)
    };
    if let Some(error) = failure {
        return Err(error);
    }
    let page = Page {
        title: repository.format_commit_name(&commit.identifier),
        application: &DIFFUSION,
        crumb_actions: Vec::new(),
        crumbs: Vec::new(),
        crumbs_border: true,
        nav: None,
        application_menu: Vec::new(),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}

/// What `loadCommitState()`'s three queries tell, by which of them
/// answered: all (`Some(true)`, a commit Git has), none (`Some(false)`:
/// `diffusion.existsquery` decides) or only some (`None`: a commit Git
/// reads in part, PHP's).
fn state_answers(answered: [bool; 3]) -> Option<bool> {
    match answered {
        [true, true, true] => Some(true),
        [false, false, false] => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::state_answers;

    #[test]
    fn commits_git_reads_in_part_are_phps() {
        assert_eq!(state_answers([true, true, true]), Some(true));
        assert_eq!(state_answers([false, false, false]), Some(false));
        for answered in [
            [true, false, false],
            [false, true, false],
            [false, false, true],
            [true, true, false],
            [true, false, true],
            [false, true, true],
        ] {
            assert_eq!(state_answers(answered), None, "{answered:?}");
        }
    }
}
