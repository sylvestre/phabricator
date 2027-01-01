//! The relationships of revisions: the "Edit Parent Revisions" and "Edit
//! Child Revisions" dialog (`/search/rel/<key>/<phid>/`,
//! `PhabricatorSearchRelationshipController` with
//! `DifferentialRevisionHasParentRelationship` and
//! `DifferentialRevisionHasChildRelationship`), whose post Rust's
//! Differential editor writes with a web content source, and the results
//! PHP's object selector loads in that dialog
//! (`/search/source/<key>/<phid>/`,
//! `PhabricatorSearchRelationshipSourceController`), byte for byte as
//! PHP's `AphrontAjaxResponse` sends them.
//!
//! The dialog posts PHP's fields: `phids`, the selected PHIDs joined with
//! `;`, and `initialPHIDs`, the related revisions when the dialog was
//! shown. PHP applies the difference as additions and removals of the
//! edge; Rust sends the editor the list they make of the current one
//! (`parents.set`), which writes the same edges and transactions. Without
//! PHP's JavaScript selector, the Rust dialog lists the related revisions
//! as checkboxes and takes monograms in its own `rust.add` input; it posts
//! without `__form__`, which PHP answers with the dialog again, and shows a
//! confirmation whose post is PHP's form post. An edit without effect
//! (nothing selected or unselected, or only edges the revision has
//! already) goes to the editor all the same, which drops it and saves and
//! publishes the revision, as PHP's editor does when it continues on no
//! effect.
//!
//! In the Phabricator style, the dialog is PHP's page
//! (`PhabricatorObjectSelectorDialog`, a resizable dialog drawn as a `div`
//! around its search form and its form of buttons), with the selector's
//! behavior and the related revisions' handles; the posts are the same.
//!
//! The form posts of the commit relationships are Rust's too: a
//! revision's related commits (`revision.has-commit`, edge 31, the
//! revision editor's `commits` list, with each commit's inverse edit) and a
//! commit's related revisions (`commit.has-revision`, edge 32, the audit
//! editor's edit, `phab_app_differential::edit::commit_revisions`). A
//! commit the viewer can't see, as the dialog's object or among the posted
//! PHIDs, gets PHP's policy exception (its policy reads as `""`, as its
//! repository isn't attached); a hidden revision among the posted PHIDs
//! gets the revision's. An addition which doesn't exist, is the object
//! itself or isn't of the relationship's type gets PHP's "Invalid
//! Relationship" dialog.
//!
//! Left to PHP (`421`, before writing): objects other than revisions and
//! commits, posts with PHIDs of other types or several hidden objects,
//! other posts, the dialogs and sources of commit relationships, workflow
//! (Ajax) requests but the dialog's form posts (answered in JSON),
//! Quicksand and workflow requests without Ajax, invalid CSRF tokens of
//! other posts than Ajax ones, and every edit the editors leave to PHP. The
//! revision itself (PHP's "Invalid Relationship" dialog) and the cycles of
//! parents and children (its "Circular Dependency" dialog, with the cycle
//! the edge editor finds, `phab_app_differential::edit::cycles`) are
//! drawn by Rust in the Phabricator style, but for workflow requests.
//!
//! The selector's results: without a query, the revisions the filter
//! selects among those with a Ferret document, newest first; with one,
//! the revision it names (`D123`, `d123` or a PHID, which the exclusion
//! doesn't drop) first, then what the Ferret engine finds of the query
//! among the visible revisions the filter selects, but the excluded one
//! (`PhabricatorSearchRelationshipSourceController`). A query PHP's
//! compiler rejects is left to PHP.

use std::collections::HashMap;
use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Router, routing};
use phab_app_differential::edit::{Source, cycles};
use phab_app_differential::storage::{self, Revision};
use phab_core::{Phid, PhidType};
use phab_db::edges;
use phab_policy::application;
use serde_json::{Value, json};

use crate::error::PageError;
use crate::harbormaster::{self, Scope};
use crate::login::request::LoginRequest;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::{UsersOnly, WebUser};
use crate::{datasource, revision_edit, system, transactions, web_edit};

/// Why the editor leaves an edit which makes a cycle of dependencies to PHP.
const CYCLES: &str = "dependency cycles";

/// `PhabricatorSearchDocumentQuery`'s limit in the selector's source.
const SOURCE_LIMIT: usize = 100;

/// A relationship of revisions or commits (`PhabricatorObjectRelationship`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Relationship {
    /// `getRelationshipConstant()`.
    key: &'static str,
    /// The objects it is enabled for (`isEnabledForObject()`).
    subject: PhidType,
    /// The objects it relates them to (`canRelateObjects()`).
    target: PhidType,
    /// `getEdgeConstant()`.
    edge_type: i64,
    /// The Conduit list of the edge in the revision editor.
    list: &'static str,
    /// `getDialogTitleText()`.
    title: &'static str,
    /// `getDialogHeaderText()`.
    header: &'static str,
    /// `getDialogButtonText()`.
    button: &'static str,
}

/// `DifferentialRevisionHasParentRelationship`.
const PARENTS: Relationship = Relationship {
    key: "revision.has-parent",
    subject: PhidType::REVISION,
    target: PhidType::REVISION,
    edge_type: edges::REVISION_DEPENDS_ON_REVISION,
    list: "parents",
    title: "Edit Parent Revisions",
    header: "Current Parent Revisions",
    button: "Save Parent Revisions",
};

/// `DifferentialRevisionHasChildRelationship`.
const CHILDREN: Relationship = Relationship {
    key: "revision.has-child",
    subject: PhidType::REVISION,
    target: PhidType::REVISION,
    edge_type: edges::REVISION_DEPENDED_ON_BY_REVISION,
    list: "children",
    title: "Edit Child Revisions",
    header: "Current Child Revisions",
    button: "Save Child Revisions",
};

/// `DifferentialRevisionHasCommitRelationship`: the revision editor's
/// `commits` list, which only the dialog writes (not a Conduit
/// transaction), with the commits' inverse edits.
const COMMITS: Relationship = Relationship {
    key: "revision.has-commit",
    subject: PhidType::REVISION,
    target: PhidType::COMMIT,
    edge_type: edges::REVISION_HAS_COMMIT,
    list: "commits",
    title: "Edit Related Commits",
    header: "Current Commits",
    button: "Save Related Commits",
};

/// `DiffusionCommitHasRevisionRelationship`, which the audit editor writes
/// (`phab_app_differential::edit::commit_revisions`).
const COMMIT_REVISIONS: Relationship = Relationship {
    key: "commit.has-revision",
    subject: PhidType::COMMIT,
    target: PhidType::REVISION,
    edge_type: edges::COMMIT_HAS_REVISION,
    list: "",
    title: "Edit Related Revisions",
    header: "Current Revisions",
    button: "Save Related Revisions",
};

/// Why the dialogs and sources of commit relationships go to PHP.
const COMMIT_RELATIONSHIPS: &str = "commit relationships";

/// `DiffusionApplication`.
const DIFFUSION: &str = "PhabricatorDiffusionApplication";

/// The relationship `key` of an object of type `subject`
/// (`getRelationship()` of the object's list): PHP has no other one, so it
/// answers 404.
fn relationship(key: &str, subject: PhidType) -> Result<Relationship, PageError> {
    [PARENTS, CHILDREN, COMMITS, COMMIT_REVISIONS]
        .into_iter()
        .find(|relationship| relationship.key == key && relationship.subject == subject)
        .ok_or(PageError::NotFound)
}

/// The object whose relationship the dialog edits.
enum Subject {
    Revision(Box<Revision>),
    /// A commit, with its handle's URI.
    Commit {
        phid: Phid,
        uri: String,
    },
}

impl Subject {
    fn phid(&self) -> &Phid {
        match self {
            Self::Revision(revision) => &revision.phid,
            Self::Commit { phid, .. } => phid,
        }
    }

    /// The handle's URI, where the dialog goes back.
    fn done(&self) -> String {
        match self {
            Self::Revision(revision) => format!("/D{}", revision.id),
            Self::Commit { uri, .. } => uri.clone(),
        }
    }
}

/// `PhabricatorRepositoryCommit::describeAutomaticCapability()`.
const COMMIT_RULES: &[&str] = &["Commits inherit the policies of the repository they belong to."];

/// The policy exception of a commit the viewer can't see: its repository
/// isn't attached, so its policy reads as `""`.
async fn commit_rejection<S: WebState>(state: &S) -> PageError {
    crate::error_pages::view_rejection(
        state,
        "Diffusion Commit",
        "",
        COMMIT_RULES,
        crate::error_pages::Controller::new(&system::search::SEARCH_DIALOG, "/search/"),
    )
    .await
}

/// Which of the commits `phids` exist.
async fn existing_commits<S: WebState>(state: &S, phids: &[Phid]) -> Result<Vec<Phid>, PageError> {
    if phids.is_empty() {
        return Ok(Vec::new());
    }
    let database = state.database();
    let sql = format!(
        "SELECT phid FROM {} WHERE phid IN ({})",
        database.table("repository", "repository_commit"),
        phab_db::placeholders(phids.len())
    );
    let rows = phab_db::bind_all(phab_db::sqlx::query(&sql), phids.iter().map(Phid::as_str))
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    rows.iter()
        .map(|row| Ok(Phid::new(phab_db::rows::text(row, "phid")?.as_str())))
        .collect()
}

/// The commits `phids` the viewer can see.
async fn visible_commits<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phids: &[Phid],
) -> Result<HashMap<Phid, phab_app_differential::commit::Commit>, PageError> {
    phab_app_differential::commit::load_visible_by_phids(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        phids,
        state.now(),
    )
    .await
    .map_err(internal)
}

fn internal(error: impl std::error::Error + Send + Sync + 'static) -> PageError {
    PageError::Internal(Box::new(error))
}

/// Loads the revision or commit `phid` the viewer can see and edit, and
/// the relationship `key` (`loadRelationshipObject()` and
/// `loadRelationship()`).
async fn load<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (key, phid): (&str, &str),
) -> Result<(Subject, Relationship), PageError> {
    viewer
        .require_application(state, system::search::APPLICATION)
        .await?;
    let phid = Phid::new(phid);
    if phid.phid_type() == PhidType::COMMIT {
        return load_commit(state, viewer, key, phid).await;
    }
    if phid.phid_type() != PhidType::REVISION {
        return Err(PageError::Fallback("relationships of other objects"));
    }
    // `PhabricatorPHIDType::loadObjects()` loads nothing when the viewer
    // can't use the type's application (`canViewerUseQueryApplication()`):
    // every revision PHID is then the same 404, hidden or not.
    if !harbormaster::can_use(state, viewer, application::DIFFERENTIAL).await? {
        return Err(PageError::NotFound);
    }
    let database = state.database();
    let as_viewer = viewer.user.viewer();
    let revision = storage::load_revisions(database, std::slice::from_ref(&phid))
        .await?
        .pop()
        .ok_or(PageError::NotFound)?;
    let revision = crate::revision::visible_or_rejected(state, viewer, revision, || {
        crate::error_pages::Controller::new(&system::search::SEARCH_DIALOG, "/search/")
    })
    .await?;
    let can_edit = storage::can_edit(database, state.config(), &as_viewer, &revision, state.now())
        .await
        .map_err(internal)?;
    if !can_edit {
        return Err(crate::revision::edit_rejection(
            state,
            viewer,
            &revision,
            crate::error_pages::Controller::new(&system::search::SEARCH_DIALOG, "/search/"),
        )
        .await);
    }
    // `isEnabledForObject()` of the relationship and of its source.
    let relationship = relationship(key, PhidType::REVISION)?;
    let source_application = if relationship.target == PhidType::COMMIT {
        DIFFUSION
    } else {
        application::DIFFERENTIAL
    };
    if !harbormaster::can_use(state, viewer, application::DIFFERENTIAL).await?
        || !harbormaster::can_use(state, viewer, source_application).await?
    {
        return Err(PageError::NotFound);
    }
    Ok((Subject::Revision(Box::new(revision)), relationship))
}

/// [`load()`] of a commit: PHP's policy exception when the viewer can't see
/// it, its 404 when it doesn't exist. Every user may edit a commit
/// (`CAN_EDIT` is `users`).
async fn load_commit<S: WebState>(
    state: &S,
    viewer: &WebUser,
    key: &str,
    phid: Phid,
) -> Result<(Subject, Relationship), PageError> {
    // As for revisions: no commit loads for a viewer who can't use
    // Diffusion (`canViewerUseQueryApplication()`).
    if !harbormaster::can_use(state, viewer, DIFFUSION).await? {
        return Err(PageError::NotFound);
    }
    let wanted = std::slice::from_ref(&phid);
    let Some(commit) = visible_commits(state, viewer, wanted).await?.remove(&phid) else {
        if existing_commits(state, wanted).await?.is_empty() {
            return Err(PageError::NotFound);
        }
        return Err(commit_rejection(state).await);
    };
    let relationship = relationship(key, PhidType::COMMIT)?;
    // `isEnabledForObject()` of the relationship (Diffusion) and of its
    // source (Differential).
    if !harbormaster::can_use(state, viewer, DIFFUSION).await?
        || !harbormaster::can_use(state, viewer, application::DIFFERENTIAL).await?
    {
        return Err(PageError::NotFound);
    }
    let uri = commit.repository.commit_uri(&commit.identifier);
    Ok((Subject::Commit { phid, uri }, relationship))
}

/// A related revision of the dialog.
struct Related {
    phid: String,
    name: String,
    uri: Option<String>,
}

#[derive(Template)]
#[template(path = "search_relationship.html")]
pub(crate) struct RelationshipPage {
    shell: Shell,
    relationship: Relationship,
    action: String,
    cancel: String,
    error: Option<String>,
    /// The confirmation, whose post is PHP's.
    confirm: bool,
    related: Vec<Related>,
    /// `initialPHIDs`, as PHP's dialog joins them.
    initial: String,
    /// `phids`, as PHP's selector joins them.
    phids: String,
    adding: String,
}

/// The dialog, or its confirmation, with `selected` and the initial
/// PHIDs.
async fn page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (revision, relationship, uri): (&Revision, Relationship, &Uri),
    (selected, initial): (&[String], &[String]),
    (confirm, error, adding): (bool, Option<String>, String),
) -> Result<Response, PageError> {
    let phids: Vec<Phid> = selected
        .iter()
        .map(|phid| Phid::new(phid.as_str()))
        .collect();
    let handles = harbormaster::load_handles(state, &Scope::new(state, viewer), &phids).await?;
    let related = phids
        .iter()
        .map(|phid| {
            let handle = harbormaster::handle(&handles, phid);
            Related {
                phid: phid.to_string(),
                name: handle.full_name.clone(),
                uri: handle.uri.clone(),
            }
        })
        .collect();
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(RelationshipPage {
        shell: Shell::for_user(state.config(), viewer, relationship.title, current),
        relationship,
        action: uri.path().to_owned(),
        cancel: format!("/D{}", revision.id),
        error,
        confirm,
        related,
        initial: initial.join(", "),
        phids: selected.join(";"),
        adding,
    })
    .into_response())
}

/// `D123` or `d123`, as `DifferentialRevisionPHIDType` names revisions.
fn revision_id(name: &str) -> Option<i64> {
    let digits = name.strip_prefix(['D', 'd'])?;
    crate::revision::parse_monogram(&format!("D{digits}"))
}

/// The revisions named in Rust's `rust.add` input, which the viewer can
/// see; why one can't be added otherwise.
async fn named_revisions<S: WebState>(
    state: &S,
    viewer: &WebUser,
    revision: &Revision,
    typed: &str,
) -> Result<Result<Vec<String>, String>, PageError> {
    let mut found = Vec::new();
    for name in revision_edit::str_list(typed) {
        let Some(id) = revision_id(&name) else {
            return Ok(Err(format!("{name} is not a revision, like D123.")));
        };
        let loaded = storage::load_revisions_by_id(state.database(), &[id]).await?;
        let visible = storage::visible_revisions(
            state.database(),
            state.config(),
            &viewer.user.viewer(),
            loaded,
            state.now(),
        )
        .await
        .map_err(internal)?;
        let Some(named) = visible.into_iter().next() else {
            return Ok(Err(format!("No revision is named {name}.")));
        };
        if named.phid == revision.phid {
            return Ok(Err("A revision can not be related to itself.".to_owned()));
        }
        found.push(named.phid.into_string());
    }
    Ok(Ok(found))
}

/// `explode(';', ...)` then `array_filter()`: PHP drops empty items and
/// `"0"`.
fn posted_phids(text: &str) -> Vec<String> {
    text.split(';')
        .filter(|phid| !phid.is_empty() && *phid != "0")
        .map(str::to_owned)
        .collect()
}

/// `array_diff()`, without the duplicates `array_fuse()` drops later.
fn minus(from: &[String], other: &[String]) -> Vec<String> {
    let mut result: Vec<String> = Vec::new();
    for phid in from {
        if !other.contains(phid) && !result.contains(phid) {
            result.push(phid.clone());
        }
    }
    result
}

/// The list the edge has once `added` and `removed` are applied to
/// `current`, as `getEdgeTransactionNewValue()` builds it.
fn new_list(current: &[String], added: &[String], removed: &[String]) -> Vec<String> {
    let mut result = minus(current, removed);
    for phid in added {
        if !result.contains(phid) {
            result.push(phid.clone());
        }
    }
    result
}

/// What a post of the dialog's form plans.
enum Planned {
    /// The revision editor's transaction.
    Edit(Value),
    /// The audit editor's edge transaction: the revisions added and
    /// removed.
    CommitEdit(Vec<String>, Vec<String>),
    /// PHP's "Invalid Relationship" dialog, with its message.
    Unrelatable(String),
}

/// The objects of `phids` which exist, and those the viewer can see
/// (`PhabricatorObjectQuery`), when they are revisions or commits.
async fn load_objects<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phids: &[String],
) -> Result<(Vec<Phid>, Vec<Phid>), PageError> {
    let of_type = |kind: PhidType| -> Vec<Phid> {
        phids
            .iter()
            .map(|phid| Phid::new(phid.as_str()))
            .filter(|phid| phid.phid_type() == kind)
            .collect()
    };
    let (revisions, commits) = (of_type(PhidType::REVISION), of_type(PhidType::COMMIT));
    if revisions.len() + commits.len() != phids.len() {
        // Objects PHP loads with their own queries and policies.
        return Err(PageError::Fallback("relationships with other objects"));
    }
    let database = state.database();
    let loaded = storage::load_revisions(database, &revisions).await?;
    let mut existing: Vec<Phid> = loaded.iter().map(|found| found.phid.clone()).collect();
    let mut visible: Vec<Phid> = storage::visible_revisions(
        database,
        state.config(),
        &viewer.user.viewer(),
        loaded,
        state.now(),
    )
    .await
    .map_err(internal)?
    .into_iter()
    .map(|found| found.phid)
    .collect();
    existing.extend(existing_commits(state, &commits).await?);
    visible.extend(visible_commits(state, viewer, &commits).await?.into_keys());
    Ok((existing, visible))
}

/// The editor's transaction for PHP's form post, PHP's refusal, or why
/// PHP must answer.
async fn transaction<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (subject, relationship): (&Subject, Relationship),
    request: &LoginRequest,
) -> Result<Planned, PageError> {
    let selected = posted_phids(request.str("phids").unwrap_or_default());
    let initial = revision_edit::str_list(request.str("initialPHIDs").unwrap_or_default());
    let added = minus(&selected, &initial);
    let removed = minus(&initial, &selected);
    let all: Vec<String> = added.iter().chain(&removed).cloned().collect();
    let database = state.database();
    let current = || async {
        Ok::<Vec<String>, PageError>(
            edges::load_destination_phids(
                database,
                std::slice::from_ref(subject.phid()),
                &[relationship.edge_type],
                None,
            )
            .await?
            .iter()
            .map(ToString::to_string)
            .collect(),
        )
    };
    let list =
        |list: Vec<String>| json!({"type": format!("{}.set", relationship.list), "value": list});
    let is_commit = matches!(subject, Subject::Commit { .. });
    if all.is_empty() {
        // PHP loads no object, and its edge transaction has no effect: the
        // editor drops it and saves the object all the same, as the list
        // unchanged does.
        if is_commit {
            return Ok(Planned::CommitEdit(Vec::new(), Vec::new()));
        }
        return Ok(Planned::Edit(list(current().await?)));
    }
    // `setRaisePolicyExceptions(true)`: PHP explains a hidden object.
    let (existing, visible) = load_objects(state, viewer, &all).await?;
    let hidden: Vec<&Phid> = existing
        .iter()
        .filter(|phid| !visible.contains(phid))
        .collect();
    match hidden.as_slice() {
        [] => {}
        [phid] if phid.phid_type() == PhidType::COMMIT => {
            return Err(commit_rejection(state).await);
        }
        [phid] => {
            let found = storage::load_revisions(database, std::slice::from_ref(*phid))
                .await?
                .pop()
                .ok_or(PageError::NotFound)?;
            crate::revision::visible_or_rejected(state, viewer, found, || {
                crate::error_pages::Controller::new(&system::search::SEARCH_DIALOG, "/search/")
            })
            .await?;
            return Err(PageError::Fallback("objects the viewer can't see"));
        }
        // Which one PHP's query raises first.
        _ => return Err(PageError::Fallback("several objects the viewer can't see")),
    }
    // The additions are checked in order, once every object loaded.
    for phid in &added {
        let loaded = visible.iter().any(|found| found.as_str() == phid);
        let message = if !loaded {
            format!(
                "You can not create a relationship to object \"{phid}\" because the object \
                 does not exist or could not be loaded."
            )
        } else if phid == subject.phid().as_str() {
            format!(
                "You can not create a relationship to object \"{phid}\" because objects can \
                 not be related to themselves."
            )
        } else if Phid::new(phid.as_str()).phid_type() != relationship.target {
            format!(
                "You can not create a relationship (of type \"{}\") to object \"{phid}\" \
                 because it is not the right type of object for this relationship.",
                relationship.key
            )
        } else {
            continue;
        };
        return Ok(Planned::Unrelatable(message));
    }
    if is_commit {
        return Ok(Planned::CommitEdit(added, removed));
    }
    // An edge the revision has already, or a removal of one it doesn't
    // have, has no effect: the editor drops it and saves the revision.
    let current = current().await?;
    Ok(Planned::Edit(list(new_list(&current, &added, &removed))))
}

/// The cycle PHP's edge editor finds (`PhabricatorEdgeCycleException`)
/// when the revision's related revisions of `edge_type` become `related`.
async fn find_cycle<S: WebState>(
    state: &S,
    revision: &Revision,
    edge_type: i64,
    related: &[String],
) -> Result<Option<Vec<Phid>>, PageError> {
    let current: Vec<String> = edges::load_destination_phids(
        state.database(),
        std::slice::from_ref(&revision.phid),
        &[edge_type],
        None,
    )
    .await?
    .into_iter()
    .map(Phid::into_string)
    .collect();
    let added: Vec<String> = related
        .iter()
        .filter(|phid| !current.contains(phid))
        .cloned()
        .collect();
    let removed: Vec<String> = current
        .iter()
        .filter(|phid| !related.contains(phid))
        .cloned()
        .collect();
    let cycle = cycles::detect(
        state.database(),
        revision.phid.as_str(),
        edge_type,
        &added,
        &removed,
    )
    .await
    .map_err(web_edit::editor_error)?;
    Ok(cycle.map(|cycle| cycle.iter().map(|phid| Phid::new(phid.as_str())).collect()))
}

/// PHP's dialog of a refused post (`newUnrelatableObjectResponse()`,
/// `newGraphCycleResponse()`), as a page: its paragraphs (text) and the
/// revision's URI to cancel to; in the modern style, a [`crate::modern_dialog::ModernDialog`]
/// with the same texts. Workflow requests leave it to PHP, for `reason`.
/// Nothing is written.
async fn refusal<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (request, style, workflow): (&LoginRequest, Style, bool),
    (title, paragraphs, done): (&str, Vec<String>, String),
    reason: &'static str,
) -> Result<Response, PageError> {
    if workflow {
        return Err(PageError::Fallback(reason));
    }
    if style != Style::Phabricator {
        let mut dialog = crate::modern_dialog::ModernDialog::new(
            state,
            viewer,
            &request.uri,
            title.to_owned(),
            done,
        )
        .action(request.uri.path());
        for paragraph in paragraphs {
            dialog = dialog.paragraph(paragraph);
        }
        return Ok(crate::style::unwritten(dialog.response()));
    }
    let dialog = crate::phui::views::Dialog {
        title: title.to_owned(),
        submit_uri: Some(request.uri.path().to_owned()),
        paragraphs: paragraphs
            .iter()
            .map(|paragraph| crate::diff_html::escape(paragraph))
            .collect(),
        cancel_uri: done,
        cancel_text: "Cancel".to_owned(),
        ..crate::phui::views::Dialog::default()
    };
    let crumbs = vec![crate::phui::views::Crumb {
        name: "Search".to_owned(),
        href: Some("/search/".to_owned()),
        icon: Some(system::search::SEARCH_DIALOG.icon.to_owned()),
    }];
    crate::revision_edit_page::application_dialog_page(
        state,
        viewer,
        request.headers(),
        &dialog,
        (&system::search::SEARCH_DIALOG, crumbs),
    )
    .await
}

/// `GET|POST /search/rel/{relationshipKey}/{sourcePHID}/`.
#[expect(
    clippy::too_many_arguments,
    reason = "the extractors of the route, with the page style"
)]
#[allow(clippy::too_many_lines)]
pub(crate) async fn dialog<S: WebState>(
    State(state): State<Arc<S>>,
    UsersOnly(viewer): UsersOnly,
    style: Style,
    Path((key, phid)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    if transactions::is_ajax(uri.query()) {
        return Err(PageError::Fallback("a workflow request"));
    }
    let (subject, relationship) = load(state, &viewer, (&key, &phid)).await?;
    let is_form_post = method == Method::POST && body_has_form(&body);
    let revision = match &subject {
        Subject::Revision(revision) => Some(revision.as_ref()),
        Subject::Commit { .. } => None,
    };
    if !is_form_post && revision.is_none() {
        // The commit's dialog ("Edit Revisions" of commit pages).
        return Err(PageError::Fallback(COMMIT_RELATIONSHIPS));
    }
    let only_revision = || revision.ok_or(PageError::Fallback(COMMIT_RELATIONSHIPS));
    if style == Style::Phabricator && method == Method::GET {
        return dialog_phabricator(
            state,
            &viewer,
            &headers,
            (only_revision()?, relationship, &key),
            (uri.query(), None),
        )
        .await;
    }
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    // The dialog a revision's curtain opens (`JX.Workflow` posts the link
    // without `__form__`, which isn't `isFormPost()`): the dialog alone.
    if style == Style::Phabricator
        && request.is_post()
        && !request.exists("__form__")
        && crate::workflow::is_workflow(&request)
    {
        return dialog_phabricator(
            state,
            &viewer,
            request.headers(),
            (only_revision()?, relationship, &key),
            (uri.query(), Some(&request)),
        )
        .await;
    }
    if request.is_post() && request.exists("__form__") {
        // The dialog's form, which `JX.Workflow` posts with Ajax from
        // PHP's pages: answered in JSON.
        let workflow = crate::workflow::is_workflow(&request);
        if workflow {
            crate::workflow::check_post(state, &viewer, &request, true).await?;
        } else {
            web_edit::check_form_post(state, &viewer, &request)?;
        }
        let done = subject.done();
        let planned = transaction(state, &viewer, (&subject, relationship), &request).await?;
        let transaction = match planned {
            Planned::Edit(transaction) => transaction,
            Planned::CommitEdit(added, removed) => {
                let commit = subject.phid().as_str();
                web_edit::apply_commit_revisions(state, &viewer, commit, (&added, &removed))
                    .await?;
                if workflow {
                    return crate::workflow::redirect(state, &viewer, &request, Some(&done)).await;
                }
                return Ok(request.redirect(state.config(), &done));
            }
            Planned::Unrelatable(message) => {
                let paragraphs = vec![message];
                return refusal(
                    state,
                    &viewer,
                    (&request, style, workflow),
                    ("Invalid Relationship", paragraphs, done),
                    "revisions related to themselves",
                )
                .await;
            }
        };
        let parents: Vec<String> = transaction["value"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        // The controller's editor continues on no effect, as the edit
        // form's does.
        let revision = only_revision()?;
        let edit = (revision.id, vec![transaction]);
        match web_edit::apply(state, &viewer, edit, Source::EditForm, false).await {
            Err(PageError::Fallback(CYCLES)) if relationship.target == PhidType::REVISION => {
                let edge_type = relationship.edge_type;
                let Some(cycle) = find_cycle(state, revision, edge_type, &parents).await? else {
                    return Err(PageError::Fallback(CYCLES));
                };
                let handles =
                    harbormaster::load_handles(state, &Scope::new(state, &viewer), &cycle).await?;
                let names: Vec<String> = cycle
                    .iter()
                    .map(|phid| harbormaster::handle(&handles, phid).full_name.clone())
                    .collect();
                let paragraphs = vec![
                    "You can not create that relationship because it would create a circular \
                     dependency:"
                        .to_owned(),
                    names.join(" \u{2192} "),
                ];
                return refusal(
                    state,
                    &viewer,
                    (&request, style, workflow),
                    ("Circular Dependency", paragraphs, done),
                    CYCLES,
                )
                .await;
            }
            applied => applied?,
        }
        if workflow {
            return crate::workflow::redirect(state, &viewer, &request, Some(&done)).await;
        }
        return Ok(request.redirect(state.config(), &done));
    }
    if request.exists("__ajax__") || request.exists("__wflow__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    let revision = only_revision()?;
    let context = (revision, relationship, &uri);
    // PHP's dialog posts its form; Rust's own posts are the modern page's.
    if style == Style::Phabricator {
        return Err(PageError::Fallback("posts without the form"));
    }
    // The modern page lists and names revisions only.
    if relationship.target != PhidType::REVISION {
        return Err(PageError::Fallback(COMMIT_RELATIONSHIPS));
    }
    if !request.is_post() {
        // `canUndoRelationship()`: the current revisions are selected.
        let current: Vec<String> = edges::load_destination_phids(
            state.database(),
            std::slice::from_ref(&revision.phid),
            &[relationship.edge_type],
            None,
        )
        .await?
        .iter()
        .map(ToString::to_string)
        .collect();
        let shown = (false, None, String::new());
        return page(state, &viewer, context, (&current, &current), shown).await;
    }
    // Rust's own post, which PHP answers with the dialog: the confirmation
    // of what was kept and added.
    let initial = revision_edit::str_list(request.str("rust.initial").unwrap_or_default());
    let kept: Vec<String> = request
        .array("rust.keep")
        .into_iter()
        .map(|(_, phid)| phid)
        .collect();
    let mut selected: Vec<String> = initial
        .iter()
        .filter(|phid| kept.contains(phid))
        .cloned()
        .collect();
    let typed = request.str("rust.add").unwrap_or_default().to_owned();
    match named_revisions(state, &viewer, revision, &typed).await? {
        Ok(named) => {
            for phid in named {
                if !selected.contains(&phid) {
                    selected.push(phid);
                }
            }
            let shown = (true, None, String::new());
            page(state, &viewer, context, (&selected, &initial), shown).await
        }
        Err(error) => {
            let shown = (false, Some(error), typed);
            page(state, &viewer, context, (&selected, &initial), shown).await
        }
    }
}

/// Whether a form body posts `__form__`.
fn body_has_form(body: &[u8]) -> bool {
    form_urlencoded::parse(body).any(|(key, _)| key == "__form__")
}

/// `getFilters()` of the relationship's source, and the one selected.
const FILTERS: [(&str, &str); 4] = [
    ("assigned", "Assigned to Me"),
    ("created", "Created By Me"),
    ("open", "All Open Objects"),
    ("all", "All Objects"),
];

/// The filters of the relationship's source (`getFilters()`):
/// `DiffusionCommitRelationshipSource` drops "Assigned to Me".
fn filters(relationship: Relationship) -> &'static [(&'static str, &'static str)] {
    if relationship.target == PhidType::COMMIT {
        &FILTERS[1..]
    } else {
        &FILTERS
    }
}

/// The related objects' data for the selector
/// (`PhabricatorHandleObjectSelectorDataView`), in the edges' order: the
/// revisions the viewer can't see are restricted, without a URI.
async fn selector_handles<S: WebState>(
    state: &S,
    viewer: &WebUser,
    current: &[Phid],
) -> Result<serde_json::Map<String, Value>, PageError> {
    let handles = harbormaster::load_handles(state, &Scope::new(state, viewer), current).await?;
    let hidden_phids: Vec<Phid> = current
        .iter()
        .filter(|phid| harbormaster::handle(&handles, phid).uri.is_none())
        .cloned()
        .collect();
    let existing = if hidden_phids.is_empty() {
        std::collections::HashSet::new()
    } else {
        let mut existing = phab_app_harbormaster::web::existing(state.database(), &hidden_phids)
            .await?
            .unwrap_or_default();
        crate::system::spaces::drop_hidden_by_space(state, &viewer.user.viewer(), &mut existing)
            .await?;
        existing
    };
    let mut selected = serde_json::Map::new();
    for phid in current {
        let handle = harbormaster::handle(&handles, phid);
        let (name, uri) = match &handle.uri {
            Some(uri) => (handle.full_name.clone(), json!(uri)),
            None if phid.phid_type() == PhidType::REVISION && existing.contains(phid) => {
                ("Restricted Differential Revision".to_owned(), Value::Null)
            }
            None if phid.phid_type() == PhidType::COMMIT && existing.contains(phid) => {
                ("Restricted Diffusion Commit".to_owned(), Value::Null)
            }
            None => return Err(PageError::Fallback("related objects which don't exist")),
        };
        selected.insert(
            phid.to_string(),
            json!({ "phid": phid.as_str(), "name": name, "uri": uri }),
        );
    }
    Ok(selected)
}

/// `GET /search/rel/<key>/<phid>/` in the Phabricator style: the
/// controller's `PhabricatorObjectSelectorDialog` as a page, with the
/// related revisions' handles.
#[expect(
    clippy::too_many_lines,
    reason = "`buildDialog()`, then the dialog's `render()`, in PHP's order"
)]
async fn dialog_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (revision, relationship, key): (&Revision, Relationship, &str),
    (query, workflow): (Option<&str>, Option<&LoginRequest>),
) -> Result<Response, PageError> {
    use crate::phui::page::{self, Chrome};
    use crate::phui::views::{Crumb, Header};
    use crate::phui::{A, Attrs, Resources, div, javelin_tag, phutil_tag};
    if let Some(reason) = page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("query parameters"));
    }
    // `canUndoRelationship()`: the related revisions are selected.
    let current = edges::load_destination_phids(
        state.database(),
        std::slice::from_ref(&revision.phid),
        &[relationship.edge_type],
        None,
    )
    .await?;
    let selected = selector_handles(state, viewer, &current).await?;
    // A workflow request's answer is the dialog alone, its resources in
    // the request's block.
    let (chrome, mut resources) = match workflow {
        Some(request) => (
            Err(request),
            crate::workflow::dialog_resources(state, viewer, request).await?,
        ),
        None => (
            Ok(Chrome::load(state, viewer, headers).await?),
            Resources::new(0),
        ),
    };
    let escape = crate::diff_html::escape;

    // `buildDialog()`: the nodes, the search form and the boxes.
    let [
        filter_id,
        query_id,
        results_id,
        current_id,
        search_id,
        form_id,
    ] = std::array::from_fn(|_| resources.unique_id());
    resources.require("phabricator-object-selector-css");
    let options: String = filters(relationship)
        .iter()
        .map(|(value, label)| {
            phutil_tag(
                "option",
                &Attrs::new()
                    .with("value", *value)
                    .with("selected", (*value == "created").then_some("selected")),
                Some(&escape(label)),
            )
        })
        .collect();
    let cells = format!(
        "{}{}",
        phutil_tag(
            "td",
            &Attrs::new().with("class", "phabricator-object-selector-search-filter"),
            Some(&phutil_tag(
                "select",
                &Attrs::new().with("id", &filter_id),
                Some(&options)
            )),
        ),
        phutil_tag(
            "td",
            &Attrs::new().with("class", "phabricator-object-selector-search-text"),
            Some(&phutil_tag(
                "input",
                &Attrs::new().with("id", &query_id).with("type", "text"),
                None
            )),
        )
    );
    let search_box = page::form(
        &mut resources,
        &viewer.csrf_token,
        Attrs::new()
            .with("method", "POST")
            .with("action", A::Null)
            .with("id", &search_id),
        &phutil_tag(
            "table",
            &Attrs::new().with("class", "phabricator-object-selector-search"),
            Some(&phutil_tag("tr", &Attrs::new(), Some(&cells))),
        ),
    );
    let result_box = phutil_tag(
        "div",
        &Attrs::new()
            .with("class", "phabricator-object-selector-results")
            .with("id", &results_id),
        Some(""),
    );
    let attached_box = div(
        "phabricator-object-selector-current",
        &div(
            "phabricator-object-selector-currently-attached",
            &format!(
                "{}{}",
                div(
                    "phabricator-object-selector-header",
                    &escape(relationship.header)
                ),
                phutil_tag("div", &Attrs::new().with("id", &current_id), None)
            ),
        ),
    );
    let phids: Vec<&str> = selected.keys().map(String::as_str).collect();
    let mut hidden = vec![("phids", phids.join(";"))];
    if !current.is_empty() {
        let initial: Vec<String> = current.iter().map(ToString::to_string).collect();
        hidden.push(("initialPHIDs", initial.join(", ")));
    }
    resources.init_behavior_with(
        "phabricator-object-selector",
        json!({
            "filter": filter_id,
            "query": query_id,
            "search": search_id,
            "results": results_id,
            "current": current_id,
            "form": form_id,
            "exclude": revision.phid.as_str(),
            "uri": format!("/search/source/{key}/{}/", revision.phid),
            "handles": if selected.is_empty() { json!([]) } else { Value::Object(selected) },
            "maximum": null,
        }),
    );

    // `AphrontDialogView::render()`, as a `div` (`setRenderDialogAsDiv()`):
    // the buttons, the form around them, the header and the resize handle.
    resources.require("aphront-dialog-view-css");
    let submit = javelin_tag(
        &mut resources,
        "button",
        Attrs::new()
            .with("name", "__submit__")
            .with("sigil", "__default__")
            .with("type", "submit")
            .with("meta", A::Meta(json!([]))),
        Some(&escape(relationship.button)),
    );
    let cancel = javelin_tag(
        &mut resources,
        "a",
        Attrs::new()
            .with("href", format!("/D{}", revision.id))
            .with("class", "button button-grey")
            .with("name", "__cancel__")
            .with("sigil", "jx-workflow-button")
            .with("meta", A::Meta(json!([]))),
        Some("Cancel"),
    );
    let mut inputs = phutil_tag(
        "input",
        &Attrs::new()
            .with("type", "hidden")
            .with("name", "__dialog__")
            .with("value", "1"),
        None,
    );
    for (name, value) in hidden {
        inputs.push_str(&javelin_tag(
            &mut resources,
            "input",
            Attrs::new()
                .with("type", "hidden")
                .with("name", name)
                .with("value", value)
                .with("sigil", "aphront-dialog-application-input"),
            None,
        ));
    }
    let buttons = page::form(
        &mut resources,
        &viewer.csrf_token,
        Attrs::new()
            .with("action", A::Null)
            .with("method", "POST")
            .with("id", &form_id),
        &format!("{inputs}{submit}{cancel}"),
    );
    let header = Header::new(relationship.title).render(&mut resources);
    let resize = javelin_tag(
        &mut resources,
        "div",
        Attrs::new()
            .with("class", "aphront-dialog-resize")
            .with("sigil", "jx-dialog-resize")
            .with(
                "meta",
                A::Meta(json!({ "resizeX": true, "resizeY": results_id })),
            ),
        None,
    );
    let content = format!(
        "{}{}{}",
        div("aphront-dialog-head", &header),
        div(
            "aphront-dialog-body grouped",
            &format!("{search_box}{result_box}{attached_box}")
        ),
        div("aphront-dialog-tail grouped", &format!("{buttons}{resize}"))
    );
    let dialog = javelin_tag(
        &mut resources,
        "div",
        Attrs::new()
            .with(
                "class",
                // `willSendResponse()` makes a workflow request's dialog
                // standalone (`setIsStandalone()`).
                if workflow.is_some() {
                    "aphront-dialog-view phabricator-object-selector-dialog \
                     aphront-dialog-view-standalone"
                } else {
                    "aphront-dialog-view phabricator-object-selector-dialog"
                },
            )
            .with("sigil", "jx-dialog")
            .with("role", "dialog"),
        Some(&content),
    );
    let chrome = match chrome {
        Ok(chrome) => chrome,
        Err(request) => return crate::workflow::dialog_html(state, request, &resources, &dialog),
    };
    let crumbs = crate::phui::views::crumbs(
        &mut resources,
        &[],
        &[
            Crumb {
                name: "Search".to_owned(),
                href: Some("/search/".to_owned()),
                icon: Some(system::search::SEARCH_DIALOG.icon.to_owned()),
            },
            Crumb {
                name: relationship.title.to_owned(),
                href: None,
                icon: None,
            },
        ],
        false,
    );
    let page = page::Page {
        title: relationship.title.to_owned(),
        application: &system::search::SEARCH_DIALOG,
        crumb_actions: Vec::new(),
        crumbs: Vec::new(),
        crumbs_border: false,
        nav: None,
        application_menu: Vec::new(),
        classes: Vec::new(),
    };
    let html = chrome.render(
        &mut resources,
        state.config(),
        &page,
        &format!("{crumbs}{dialog}"),
        headers,
    )?;
    Ok(page::html_response(
        state.config(),
        headers,
        state.now(),
        html,
    ))
}

/// The filter of the selector (`getFilters()`): the Ferret document's
/// author and owner, and whether it must be open.
fn filter_constraints<'a>(
    filter: Option<&str>,
    viewer: &'a str,
) -> (Option<&'a str>, Option<&'a str>, bool) {
    match filter {
        Some("assigned") => (None, Some(viewer), true),
        Some("created") => (Some(viewer), None, true),
        Some("open") => (None, None, true),
        _ => (None, None, false),
    }
}

/// The revisions of a page of the Ferret engine's query without a
/// fulltext query (`PhabricatorFerretFulltextStorageEngine` with the
/// omnipotent viewer): those with a document the filter selects, by ID,
/// newest first, as the relevance order without a query keeps only the
/// ID.
async fn ferret_page<S: WebState>(
    state: &S,
    (author, owner, open): (Option<&str>, Option<&str>, bool),
    (offset, limit): (usize, usize),
) -> Result<Vec<Phid>, PageError> {
    let database = state.database();
    let mut sql = format!(
        "SELECT r.phid FROM {} r JOIN {} ft_doc ON ft_doc.objectPHID = r.phid WHERE 1 = 1",
        database.table("differential", "differential_revision"),
        database.table("differential", "differential_revision_fdocument"),
    );
    let mut binds = Vec::new();
    if let Some(author) = author {
        sql.push_str(" AND ft_doc.authorPHID = ?");
        binds.push(author);
    }
    if let Some(owner) = owner {
        sql.push_str(" AND ft_doc.ownerPHID = ?");
        binds.push(owner);
    }
    if open {
        sql.push_str(" AND ft_doc.isClosed = 0");
    }
    sql.push_str(" ORDER BY r.id DESC LIMIT ? OFFSET ?");
    let rows = phab_db::bind_all(phab_db::sqlx::query(&sql), binds)
        .bind(u64::try_from(limit).unwrap_or(u64::MAX))
        .bind(u64::try_from(offset).unwrap_or(u64::MAX))
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    rows.iter()
        .map(|row| Ok(Phid::new(phab_db::rows::text(row, "phid")?.as_str())))
        .collect()
}

/// `GET|POST /search/source/{relationshipKey}/{sourcePHID}/`.
pub(crate) async fn source<S: WebState>(
    State(state): State<Arc<S>>,
    UsersOnly(viewer): UsersOnly,
    style: Style,
    Path((key, phid)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let parameters: HashMap<String, String> = datasource::parameters(query.as_deref(), &body);
    let finds_commits = match load(state, &viewer, (&key, &phid)).await {
        // The revisions a commit's dialog finds.
        Ok((Subject::Commit { .. }, _)) => {
            return Err(PageError::Fallback(COMMIT_RELATIONSHIPS));
        }
        // `DiffusionCommitRelationshipSource`, which finds commits.
        Ok((_, relationship)) => relationship.target == PhidType::COMMIT,
        // A revision which doesn't exist (`Aphront404Response`) or which
        // the viewer can't see or edit (`executeOne()`'s policy
        // exception), in the Phabricator style: the error pages draw PHP's
        // answer for the request's kind, `PhabricatorAjaxRequestExceptionHandler`'s
        // Ajax error for the selector's posts (`wip/differential-tail-8`).
        // Commits, and the modern style (whose error pages aren't PHP's
        // answers to Ajax requests), stay PHP's.
        Err(error @ (PageError::NotFound | PageError::Rejected(_)))
            if style == Style::Phabricator
                && Phid::new(phid.as_str()).phid_type() == PhidType::REVISION =>
        {
            return Err(error);
        }
        Err(
            PageError::NotFound
            | PageError::PolicyDenied
            | PageError::Rejected(_)
            | PageError::Roadblock(_),
        ) => {
            return Err(PageError::Fallback("relationships which don't load"));
        }
        Err(other) => return Err(other),
    };
    let viewer_phid = viewer.user.phid.to_string();
    let constraints =
        filter_constraints(parameters.get("filter").map(String::as_str), &viewer_phid);
    let exclude = parameters.get("exclude");
    if finds_commits {
        let query = parameters.get("query").map_or("", String::as_str);
        let payload = commit_results(state, &viewer, query, constraints, exclude).await?;
        let body = format!(
            "for (;;);{}",
            phab_conduit::json::encode(&json!({"error": null, "payload": payload}))
        );
        return Ok(datasource::ajax_response(state, &headers, body));
    }
    if let Some(query) = parameters.get("query").filter(|query| !query.is_empty()) {
        let payload = query_results(state, &viewer, query, constraints, exclude).await?;
        let body = format!(
            "for (;;);{}",
            phab_conduit::json::encode(&json!({"error": null, "payload": payload}))
        );
        return Ok(datasource::ajax_response(state, &headers, body));
    }
    // `PhabricatorSearchDocumentQuery`: pages of the engine's PHIDs, the
    // revisions the viewer can see, but the excluded one, in order.
    let mut results: Vec<Revision> = Vec::new();
    let mut offset = 0;
    loop {
        let phids = ferret_page(state, constraints, (offset, SOURCE_LIMIT)).await?;
        offset += phids.len();
        let loaded = storage::load_revisions(state.database(), &phids).await?;
        let visible = storage::visible_revisions(
            state.database(),
            state.config(),
            &viewer.user.viewer(),
            loaded,
            state.now(),
        )
        .await
        .map_err(internal)?;
        for phid in &phids {
            if results.len() == SOURCE_LIMIT || exclude.is_some_and(|known| known == phid.as_str())
            {
                continue;
            }
            if let Some(found) = visible.iter().find(|found| found.phid == *phid) {
                results.push(found.clone());
            }
        }
        if phids.len() < SOURCE_LIMIT || results.len() == SOURCE_LIMIT {
            break;
        }
    }
    // `PhabricatorHandleObjectSelectorDataView`.
    let payload: Vec<Value> = results
        .iter()
        .map(|found| {
            json!({
                "phid": found.phid.as_str(),
                "name": format!("D{}: {}", found.id, found.title),
                "uri": format!("/D{}", found.id),
            })
        })
        .collect();
    let body = format!(
        "for (;;);{}",
        phab_conduit::json::encode(&json!({"error": null, "payload": payload}))
    );
    Ok(datasource::ajax_response(state, &headers, body))
}

/// The selector's results for a query: the revision the query names
/// (`queryObjectNames()`: a monogram, or a PHID, which the viewer sees),
/// then those the Ferret engine finds
/// ([`system::fulltext::selector_results()`]), but the excluded one; each
/// once, in that order, as `PhabricatorHandleObjectSelectorDataView`
/// renders their handles.
async fn query_results<S: WebState>(
    state: &S,
    viewer: &WebUser,
    query: &str,
    (author, owner, open): (Option<&str>, Option<&str>, bool),
    exclude: Option<&String>,
) -> Result<Vec<Value>, PageError> {
    let filter = phab_app_search::fulltext::DocumentFilter {
        authors: author.map(str::to_owned).into_iter().collect(),
        owners: owner.map(str::to_owned).into_iter().collect(),
        is_closed: open.then_some(false),
        ..Default::default()
    };
    let found = system::fulltext::selector_results(
        state,
        viewer,
        (query, filter),
        &["DREV"],
        exclude.map(String::as_str),
        SOURCE_LIMIT,
    )
    .await?;
    let mut payload: Vec<Value> = Vec::new();
    let mut listed: Vec<String> = Vec::new();
    if let Some(named) = named_revision(state, viewer, query).await? {
        listed.push(named.phid.to_string());
        payload.push(json!({
            "phid": named.phid.as_str(),
            "name": format!("D{}: {}", named.id, named.title),
            "uri": format!("/D{}", named.id),
        }));
    }
    for (phid, name, uri) in found {
        if listed.contains(&phid) {
            continue;
        }
        payload.push(json!({"phid": phid, "name": name, "uri": uri}));
        listed.push(phid);
    }
    Ok(payload)
}

/// The commits the "Edit Commits" dialog's selector finds
/// (`DiffusionCommitRelationshipSource`): the commit the query names
/// (`queryObjectNames()`, [`named_commit()`]), then those the Ferret
/// engine finds among the commits' documents the filter selects
/// ([`system::fulltext::selector_results()`]; every document without a
/// query), but the excluded object; each once, in that order, as
/// `PhabricatorHandleObjectSelectorDataView` renders their handles.
async fn commit_results<S: WebState>(
    state: &S,
    viewer: &WebUser,
    query: &str,
    (author, owner, open): (Option<&str>, Option<&str>, bool),
    exclude: Option<&String>,
) -> Result<Vec<Value>, PageError> {
    let filter = phab_app_search::fulltext::DocumentFilter {
        authors: author.map(str::to_owned).into_iter().collect(),
        owners: owner.map(str::to_owned).into_iter().collect(),
        is_closed: open.then_some(false),
        ..Default::default()
    };
    let found = system::fulltext::selector_results(
        state,
        viewer,
        (query, filter),
        &["CMIT"],
        exclude.map(String::as_str),
        SOURCE_LIMIT,
    )
    .await?;
    let mut payload: Vec<Value> = Vec::new();
    let mut listed: Vec<String> = Vec::new();
    if let Some((phid, name, uri)) = named_commit(state, viewer, query).await? {
        payload.push(json!({"phid": phid, "name": name, "uri": uri}));
        listed.push(phid);
    }
    for (phid, name, uri) in found {
        if listed.contains(&phid) {
            continue;
        }
        payload.push(json!({"phid": phid, "name": name, "uri": uri}));
        listed.push(phid);
    }
    Ok(payload)
}

/// `PhabricatorObjectQuery` of the query as a name, of commits only: a
/// commit's PHID (`PHID-` first), or what
/// `PhabricatorRepositoryCommitPHIDType::canLoadNamedObject()` accepts,
/// looked up as `DiffusionCommitQuery::withIdentifiers()` does, which the
/// viewer sees: `(phid, full name, uri)` of its handle. The pattern PHP
/// matches isn't anchored but at its ends (`(^a|b|c$)`): a query it
/// accepts which isn't a plain commit name goes to PHP.
async fn named_commit<S: WebState>(
    state: &S,
    viewer: &WebUser,
    query: &str,
) -> Result<Option<(String, String, String)>, PageError> {
    let commit = if query.is_empty() || query.starts_with("PHID-") {
        let phid = Phid::new(query);
        if phid.phid_type() != PhidType::COMMIT {
            return Ok(None);
        }
        visible_commits(state, viewer, std::slice::from_ref(&phid))
            .await?
            .remove(&phid)
    } else {
        match commit_name(query) {
            CommitName::Not => return Ok(None),
            CommitName::Loose => {
                return Err(PageError::Fallback("commit names Rust doesn't look up"));
            }
            CommitName::Plain => {}
        }
        phab_app_differential::commit::load_visible_by_identifiers(
            state.database(),
            state.config(),
            &viewer.user.viewer(),
            &[query.to_owned()],
            state.now(),
        )
        .await
        .map_err(internal)?
        .remove(query)
    };
    let Some(commit) = commit else {
        return Ok(None);
    };
    let rewritten =
        phab_app_differential::commit::rewritten_to(state.database(), [&commit]).await?;
    let (_, full_name) = commit.handle_names(rewritten.get(&commit.phid).map(String::as_str));
    Ok(Some((commit.phid.to_string(), full_name, commit.uri())))
}

/// How `PhabricatorRepositoryCommitPHIDType::canLoadNamedObject()` reads a
/// name.
#[derive(Debug, PartialEq, Eq)]
enum CommitName {
    /// Not a commit's name.
    Not,
    /// `rXYZ123`, `rXYZ:abcde…`, `R12:abcde…` or a bare hash of 7 to 40
    /// characters, the whole name.
    Plain,
    /// A name PHP's unanchored alternatives accept (it begins with the
    /// first, contains the second or ends with the third) which isn't one.
    Loose,
}

/// [`CommitName`] of `name`: `(^A|B|C$)` with `A` = `(?:r[A-Z]+:?|R[0-9]+:)[1-9]\d*`,
/// `B` = `(?:r[A-Z]+:?|R[0-9]+:)[a-f0-9]{5,40}` and `C` = `[a-f0-9]{7,40}`.
fn commit_name(name: &str) -> CommitName {
    let hex = |text: &[u8]| {
        text.iter()
            .take_while(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            .count()
    };
    // The length of a repository prefix at the start of `text`.
    let prefix = |text: &[u8]| -> Option<usize> {
        match text.first()? {
            b'r' => {
                let letters = text[1..]
                    .iter()
                    .take_while(|b| b.is_ascii_uppercase())
                    .count();
                (letters > 0)
                    .then(|| 1 + letters + usize::from(text.get(1 + letters) == Some(&b':')))
            }
            b'R' => {
                let digits = text[1..].iter().take_while(|b| b.is_ascii_digit()).count();
                (digits > 0 && text.get(1 + digits) == Some(&b':')).then_some(2 + digits)
            }
            _ => None,
        }
    };
    let bytes = name.as_bytes();
    // The whole name, one of the three.
    let plain = match prefix(bytes) {
        Some(length) => {
            let rest = &bytes[length..];
            let numeric = rest.first().is_some_and(|b| matches!(b, b'1'..=b'9'))
                && rest.iter().all(u8::is_ascii_digit);
            numeric || ((5..=40).contains(&rest.len()) && hex(rest) == rest.len())
        }
        None => (7..=40).contains(&bytes.len()) && hex(bytes) == bytes.len(),
    };
    if plain {
        return CommitName::Plain;
    }
    // A begins the name: its prefix, then a digit other than 0.
    let begins = prefix(bytes)
        .is_some_and(|length| bytes.get(length).is_some_and(|b| matches!(b, b'1'..=b'9')));
    // B somewhere in the name.
    let contains = (0..bytes.len()).any(|start| {
        let text = &bytes[start..];
        match text.first() {
            Some(b'r') => {
                let letters = text[1..]
                    .iter()
                    .take_while(|b| b.is_ascii_uppercase())
                    .count();
                letters > 0 && {
                    let after = &text[1 + letters..];
                    hex(after) >= 5 || (after.first() == Some(&b':') && hex(&after[1..]) >= 5)
                }
            }
            Some(b'R') => prefix(text).is_some_and(|length| hex(&text[length..]) >= 5),
            _ => false,
        }
    });
    // C ends the name.
    let trailing = bytes
        .iter()
        .rev()
        .take_while(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        .count();
    // `$` matches before a final newline too.
    if begins || contains || trailing >= 7 || name.ends_with('\n') {
        CommitName::Loose
    } else {
        CommitName::Not
    }
}

/// `PhabricatorObjectQuery` of the query as a name, of revisions only:
/// a PHID (`PHID-` first) of a revision, or a monogram
/// (`DifferentialRevisionPHIDType::canLoadNamedObject()`, `/^D[1-9]\d*$/i`,
/// its ID cast as PHP casts it), which the viewer sees.
async fn named_revision<S: WebState>(
    state: &S,
    viewer: &WebUser,
    query: &str,
) -> Result<Option<Revision>, PageError> {
    let loaded = if query.starts_with("PHID-") {
        let phid = Phid::new(query);
        if phid.phid_type() != PhidType::REVISION {
            return Ok(None);
        }
        storage::load_revisions(state.database(), &[phid]).await?
    } else {
        let Some(id) = revision_name_id(query) else {
            return Ok(None);
        };
        storage::load_revisions_by_id(state.database(), &[id]).await?
    };
    let visible = storage::visible_revisions(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        loaded,
        state.now(),
    )
    .await
    .map_err(internal)?;
    Ok(visible.into_iter().next())
}

/// The ID of a revision's monogram as `DifferentialRevisionPHIDType`
/// reads it: `/^D[1-9]\d*$/i` (whose `$` matches before a final newline
/// too), then `(int)substr($name, 1)`, which saturates.
fn revision_name_id(name: &str) -> Option<i64> {
    let name = name.strip_suffix('\n').unwrap_or(name);
    let digits = name.strip_prefix(['D', 'd'])?;
    if !digits.starts_with(|first: char| matches!(first, '1'..='9'))
        || !digits.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    Some(digits.parse::<i64>().unwrap_or(i64::MAX))
}

/// PHP's routes of the relationship dialog and of its source.
pub(crate) fn routes<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route(
            "/search/rel/{key}/{phid}/",
            routing::get(dialog::<S>).post(dialog::<S>),
        )
        .route(
            "/search/source/{key}/{phid}/",
            routing::get(source::<S>).post(source::<S>),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_revision_names_like_php() {
        assert_eq!(revision_name_id("D12"), Some(12));
        assert_eq!(revision_name_id("d12"), Some(12));
        assert_eq!(revision_name_id("D12\n"), Some(12));
        assert_eq!(revision_name_id("D99999999999999999999"), Some(i64::MAX));
        for name in ["D0", "D012", "D12 ", "D", "12", "D1x", "D12\n\n", "DD1"] {
            assert_eq!(revision_name_id(name), None, "{name:?}");
        }
    }

    fn list(phids: &[&str]) -> Vec<String> {
        phids.iter().map(|phid| (*phid).to_owned()).collect()
    }

    #[test]
    fn posted_phids_are_filtered_like_php() {
        assert_eq!(posted_phids(""), Vec::<String>::new());
        assert_eq!(posted_phids("a;;0;b"), list(&["a", "b"]));
    }

    #[test]
    fn lists_change_like_php_edges() {
        let current = list(&["a", "b", "c"]);
        assert_eq!(
            new_list(&current, &list(&["d", "a"]), &list(&["b"])),
            list(&["a", "c", "d"])
        );
        assert_eq!(minus(&list(&["a", "a", "b"]), &list(&["b"])), list(&["a"]));
    }

    #[test]
    fn relationships_are_those_of_revisions_and_commits() {
        let revision = PhidType::REVISION;
        assert_eq!(
            relationship("revision.has-parent", revision).unwrap(),
            PARENTS
        );
        assert_eq!(
            relationship("revision.has-child", revision).unwrap(),
            CHILDREN
        );
        assert_eq!(
            relationship("revision.has-commit", revision).unwrap(),
            COMMITS
        );
        assert_eq!(
            relationship("commit.has-revision", PhidType::COMMIT).unwrap(),
            COMMIT_REVISIONS
        );
        for (key, subject) in [
            ("task.has-parent", revision),
            ("commit.has-revision", revision),
            ("revision.has-parent", PhidType::COMMIT),
        ] {
            assert!(matches!(
                relationship(key, subject),
                Err(PageError::NotFound)
            ));
        }
    }

    #[test]
    fn reads_commit_names_like_php() {
        for name in [
            "rVCT123",
            "rVCT:123",
            "R2:123",
            "R2:abcde",
            "rVCTabcde",
            "rVCT:abcdef0",
            "abcdef0",
            "0123456789abcdef0123456789abcdef01234567",
        ] {
            assert_eq!(commit_name(name), CommitName::Plain, "{name:?}");
        }
        for name in [
            "", "abcdef", "R2", "D12", "fix", "rvct123", "R2abcde", "r", "ABCDEF0", "rVCT0123",
        ] {
            assert_eq!(commit_name(name), CommitName::Not, "{name:?}");
        }
        // What PHP's unanchored alternatives accept: a name beginning with
        // the first, containing the second, ending with the third.
        for name in [
            "rVCT12 fix",
            "see rVCTabcde",
            "x R2:abcdef y",
            "fix abcdef0",
            "abcdef0\n",
            "R2:abcdef0123456789abcdef0123456789abcdef012",
        ] {
            assert_eq!(commit_name(name), CommitName::Loose, "{name:?}");
        }
    }

    #[test]
    fn filters_constrain_the_document() {
        assert_eq!(
            filter_constraints(Some("created"), "PHID-USER-a"),
            (Some("PHID-USER-a"), None, true)
        );
        assert_eq!(
            filter_constraints(Some("assigned"), "PHID-USER-a"),
            (None, Some("PHID-USER-a"), true)
        );
        assert_eq!(filter_constraints(None, "x"), (None, None, false));
        assert_eq!(filter_constraints(Some("all"), "x"), (None, None, false));
    }
}
