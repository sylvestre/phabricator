//! `RevisionMergeConflictStackQuery`: the open revisions a revision lands
//! on top of, bottom-most first, and why the walk up the stack stopped.
//!
//! Revisions are loaded as `DifferentialRevisionQuery` loads them for the
//! omnipotent viewer, with `needActiveDiffs(true)`: in `dateModified`
//! order, newest first, without those whose repository is gone
//! (`willFilterPage()`), each with the diff of the highest ID as its
//! active diff.

use std::collections::{HashMap, HashSet};

use phab_core::Phid;
use phab_db::{Database, DbError, edges, rows};

use super::{Stop, reason};

/// A diff of the stack (`DifferentialDiff`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackDiff {
    /// `id`.
    pub id: i64,
    /// `phid`.
    pub phid: String,
    /// `sourceControlBaseRevision`.
    pub base_revision: Option<String>,
    /// `creationMethod`.
    pub creation_method: Option<String>,
    /// `sourceControlSystem`.
    pub source_control_system: Option<String>,
}

/// A revision of the stack (`DifferentialRevision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackRevision {
    /// `id`.
    pub id: i64,
    /// `phid`.
    pub phid: String,
    /// `status`.
    pub status: String,
    /// `repositoryPHID`.
    pub repository_phid: Option<String>,
    /// The diff of the highest ID.
    pub active_diff: Option<StackDiff>,
}

impl StackRevision {
    /// `isClosed()`: published and abandoned revisions are closed.
    pub fn is_closed(&self) -> bool {
        matches!(self.status.as_str(), "published" | "abandoned")
    }

    /// `isAbandoned()`.
    pub fn is_abandoned(&self) -> bool {
        self.status == "abandoned"
    }

    /// `getMonogram()`.
    pub fn monogram(&self) -> String {
        format!("D{}", self.id)
    }
}

/// `DifferentialRevisionQuery::withPHIDs($phids)->needActiveDiffs(true)`
/// as the omnipotent viewer.
pub async fn load_revisions(
    database: &Database,
    phids: &[String],
) -> Result<Vec<StackRevision>, DbError> {
    if phids.is_empty() {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT r.id, r.phid, r.status, r.repositoryPHID FROM {} r WHERE r.phid IN ({}) AND \
         (r.repositoryPHID IS NULL OR r.repositoryPHID = '' OR EXISTS (SELECT 1 FROM {} p \
         WHERE p.phid = r.repositoryPHID)) ORDER BY r.dateModified DESC, r.id DESC",
        database.table("differential", "differential_revision"),
        phab_db::placeholders(phids.len()),
        database.table("repository", "repository"),
    );
    let found = phab_db::bind_all(phab_db::sqlx::query(&sql), phids.iter().map(String::as_str))
        .fetch_all(database.pool())
        .await?;
    let mut revisions = found
        .iter()
        .map(|row| {
            Ok(StackRevision {
                id: rows::int(row, "id")?,
                phid: rows::text(row, "phid")?,
                status: rows::text(row, "status")?,
                repository_phid: rows::opt_text(row, "repositoryPHID")?,
                active_diff: None,
            })
        })
        .collect::<Result<Vec<_>, DbError>>()?;
    let ids: Vec<i64> = revisions.iter().map(|revision| revision.id).collect();
    let mut active = load_active_diffs(database, &ids).await?;
    for revision in &mut revisions {
        revision.active_diff = active.remove(&revision.id);
    }
    Ok(revisions)
}

/// `loadActiveDiffs()`: the diff of the highest ID of each revision.
async fn load_active_diffs(
    database: &Database,
    revision_ids: &[i64],
) -> Result<HashMap<i64, StackDiff>, DbError> {
    if revision_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let table = database.table("differential", "differential_diff");
    let sql = format!(
        "SELECT id, phid, revisionID, sourceControlBaseRevision, creationMethod, \
         sourceControlSystem FROM {table} WHERE id IN (SELECT MAX(id) FROM {table} WHERE \
         revisionID IN ({}) GROUP BY revisionID)",
        phab_db::placeholders(revision_ids.len()),
    );
    let found = phab_db::bind_all(phab_db::sqlx::query(&sql), revision_ids.iter().copied())
        .fetch_all(database.pool())
        .await?;
    found
        .iter()
        .map(|row| {
            Ok((
                rows::int(row, "revisionID")?,
                StackDiff {
                    id: rows::int(row, "id")?,
                    phid: rows::text(row, "phid")?,
                    base_revision: rows::opt_text(row, "sourceControlBaseRevision")?,
                    creation_method: rows::opt_text(row, "creationMethod")?,
                    source_control_system: rows::opt_text(row, "sourceControlSystem")?,
                },
            ))
        })
        .collect()
}

/// What `loadAncestorChain()` found.
#[derive(Debug, Clone, Default)]
pub struct Stack {
    /// The revisions, bottom-most first, ending with the checked one.
    pub chain: Vec<StackRevision>,
    /// `getStopReason()` and `getStopReasonCode()`.
    pub stop: Option<(&'static str, String)>,
    /// `getLandedParent()`.
    pub landed_parent: Option<StackRevision>,
}

/// `loadAncestorChain()`.
pub async fn load_ancestor_chain(
    database: &Database,
    revision: &StackRevision,
) -> Result<Stack, Stop> {
    let mut stack = Stack {
        chain: vec![revision.clone()],
        ..Stack::default()
    };
    let mut seen = HashSet::from([revision.phid.clone()]);
    let mut cursor = revision.clone();
    loop {
        let Some(parent) = load_open_parent(database, &cursor, &mut stack).await? else {
            return Ok(stack);
        };
        if !seen.insert(parent.phid.clone()) {
            return Err(Stop::reason(
                reason::STACK_CYCLE,
                format!(
                    "Stack contains a dependency cycle at {}.",
                    parent.monogram()
                ),
            ));
        }
        stack.chain.insert(0, parent.clone());
        cursor = parent;
    }
}

/// `loadOpenParent()`.
async fn load_open_parent(
    database: &Database,
    revision: &StackRevision,
    stack: &mut Stack,
) -> Result<Option<StackRevision>, Stop> {
    let parent_phids: Vec<String> = edges::load_destination_phids(
        database,
        &[Phid::new(revision.phid.as_str())],
        &[edges::REVISION_DEPENDS_ON_REVISION],
        None,
    )
    .await?
    .into_iter()
    .map(|phid| phid.as_str().to_owned())
    .collect();
    if parent_phids.is_empty() {
        return Ok(None);
    }
    let parents = load_revisions(database, &parent_phids).await?;
    if parents.len() != parent_phids.len() {
        return Err(Stop::reason(
            reason::PARENT_LOAD_FAILED,
            format!(
                "Failed to load all parent revisions of {}.",
                revision.monogram()
            ),
        ));
    }
    let parent = if let Some(parent) = open_parent(revision, &parents)? {
        parent
    } else {
        // Every parent has landed or was abandoned.
        stack.landed_parent = landed_parent(&parents).cloned();
        closed_stop_parent(&parents).clone()
    };
    if let Some(stop) = parent_stop_reason(revision, &parent)? {
        stack.stop = Some(stop);
        return Ok(None);
    }
    Ok(Some(parent))
}

/// `newOpenParent()`: the only open parent, if any.
pub fn open_parent(
    revision: &StackRevision,
    parents: &[StackRevision],
) -> Result<Option<StackRevision>, Stop> {
    let open: Vec<&StackRevision> = parents
        .iter()
        .filter(|parent| !parent.is_closed())
        .collect();
    if open.len() > 1 {
        return Err(Stop::reason(
            reason::STACK_NOT_LINEAR,
            format!(
                "{} has {} open parent revisions; merge checks require a linear stack.",
                revision.monogram(),
                super::number(open.len() as u64),
            ),
        ));
    }
    Ok(open.first().map(|parent| (*parent).clone()))
}

/// `canUseParentAsMergeBase()`.
pub fn can_use_parent_as_merge_base(parent: &StackRevision) -> bool {
    parent.is_closed() && !parent.is_abandoned()
}

/// `newLandedParent()`: the landed parent, if exactly one is.
pub fn landed_parent(parents: &[StackRevision]) -> Option<&StackRevision> {
    let mut landed = parents
        .iter()
        .filter(|parent| can_use_parent_as_merge_base(parent));
    match (landed.next(), landed.next()) {
        (Some(parent), None) => Some(parent),
        _ => None,
    }
}

/// `newClosedStopParent()`: a landed parent, or the first one.
///
/// `parents` is never empty.
pub fn closed_stop_parent(parents: &[StackRevision]) -> &StackRevision {
    parents
        .iter()
        .find(|parent| can_use_parent_as_merge_base(parent))
        .unwrap_or(&parents[0])
}

/// `newParentStopReason()`: why the walk stops at `parent` (its code and
/// message), or `None` to go on.
pub fn parent_stop_reason(
    revision: &StackRevision,
    parent: &StackRevision,
) -> Result<Option<(&'static str, String)>, Stop> {
    if parent.is_abandoned() {
        return Ok(Some((
            reason::PARENT_ABANDONED,
            format!(
                "Parent revision {} was abandoned, so its changes will never reach the target \
                 branch.",
                parent.monogram()
            ),
        )));
    }
    if parent.is_closed() {
        return Ok(Some((
            reason::PARENT_LANDED,
            format!(
                "Parent revision {} has already landed. Update this revision on top of the \
                 current target branch to check it.",
                parent.monogram()
            ),
        )));
    }
    if parent.repository_phid != revision.repository_phid {
        return Err(Stop::reason(
            reason::PARENT_OTHER_REPOSITORY,
            format!(
                "Parent revision {} belongs to a different repository.",
                parent.monogram()
            ),
        ));
    }
    if parent.active_diff.is_none() {
        return Err(Stop::reason(
            reason::PARENT_NO_ACTIVE_DIFF,
            format!("Parent revision {} has no active diff.", parent.monogram()),
        ));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn revision(id: i64, status: &str) -> StackRevision {
        StackRevision {
            id,
            phid: format!("PHID-DREV-{id}"),
            status: status.to_owned(),
            repository_phid: Some("PHID-REPO-1".to_owned()),
            active_diff: Some(StackDiff {
                id,
                phid: format!("PHID-DIFF-{id}"),
                base_revision: None,
                creation_method: None,
                source_control_system: None,
            }),
        }
    }

    fn code(stop: Stop) -> &'static str {
        match stop {
            Stop::Reason { code, .. } => code,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn closed_parents_do_not_make_the_stack_non_linear() {
        let child = revision(3, "needs-review");
        let parents = [revision(1, "published"), revision(2, "needs-review")];
        let open = open_parent(&child, &parents).unwrap().unwrap();
        assert_eq!(open.id, 2);
        let parents = [revision(1, "published"), revision(2, "abandoned")];
        assert_eq!(open_parent(&child, &parents).unwrap(), None);
        let parents = [revision(1, "accepted"), revision(2, "needs-review")];
        let Err(Stop::Reason { code, message }) = open_parent(&child, &parents) else {
            panic!("linear");
        };
        assert_eq!(code, reason::STACK_NOT_LINEAR);
        assert_eq!(
            message,
            "D3 has 2 open parent revisions; merge checks require a linear stack."
        );
    }

    #[test]
    fn picks_the_landed_parent() {
        let parents = [revision(1, "abandoned"), revision(2, "published")];
        assert_eq!(landed_parent(&parents).map(|parent| parent.id), Some(2));
        assert_eq!(closed_stop_parent(&parents).id, 2);
        let parents = [revision(1, "published"), revision(2, "published")];
        assert_eq!(landed_parent(&parents), None);
        let parents = [revision(1, "abandoned"), revision(2, "abandoned")];
        assert_eq!(closed_stop_parent(&parents).id, 1);
        assert!(!can_use_parent_as_merge_base(&revision(1, "needs-review")));
    }

    #[test]
    fn stops_at_closed_and_uncheckable_parents() {
        let child = revision(2, "needs-review");
        let (code_landed, message) = parent_stop_reason(&child, &revision(1, "published"))
            .unwrap()
            .unwrap();
        assert_eq!(code_landed, reason::PARENT_LANDED);
        assert_eq!(
            message,
            "Parent revision D1 has already landed. Update this revision on top of the current \
             target branch to check it."
        );
        let (code_abandoned, _) = parent_stop_reason(&child, &revision(1, "abandoned"))
            .unwrap()
            .unwrap();
        assert_eq!(code_abandoned, reason::PARENT_ABANDONED);
        assert_eq!(
            parent_stop_reason(&child, &revision(1, "needs-review")).unwrap(),
            None
        );
        let mut elsewhere = revision(1, "needs-review");
        elsewhere.repository_phid = None;
        assert_eq!(
            code(parent_stop_reason(&child, &elsewhere).unwrap_err()),
            reason::PARENT_OTHER_REPOSITORY
        );
        let mut empty = revision(1, "needs-review");
        empty.active_diff = None;
        assert_eq!(
            code(parent_stop_reason(&child, &empty).unwrap_err()),
            reason::PARENT_NO_ACTIVE_DIFF
        );
    }
}
