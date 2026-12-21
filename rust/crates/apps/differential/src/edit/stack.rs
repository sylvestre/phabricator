//! `parents.add`, `.remove` and `.set`, and the same for `children`: the
//! "depends on" edges from the revision (5) or to it (6), with the inverse
//! edit of each revision they link. A new revision gets parents only.

use phab_conduit::{ApiRequest, MethodError};
use phab_db::edges;

use super::Link;
use super::lists::{self, Wanted};
use crate::search::Constraints;
use crate::storage::Revision;

/// The edges of `edge_type` the edit adds and removes, which need
/// `CAN_EDIT`. Revisions the actor can't see are left to PHP. PHP refuses
/// cycles once it wrote the edges: the link carries the exception of a
/// parent which is the revision itself, or which only depends on it while
/// the revision only depends on it; other cycles are left to PHP.
pub(super) async fn plan(
    request: &ApiRequest<'_>,
    revision: &Revision,
    edge_type: i64,
    wanted: &Wanted,
) -> Result<Link, MethodError> {
    let context = request.context;
    let database = &context.database;
    let old = super::destinations(database, &revision.phid, edge_type).await?;
    let new = lists::new_list(&old, wanted);
    let (added, removed) = (lists::minus(&new, &old), lists::minus(&old, &new));
    if added.is_empty() && removed.is_empty() {
        return Err(MethodError::Unsupported(super::NO_EFFECT));
    }
    let depends_on = edge_type == edges::REVISION_DEPENDS_ON_REVISION;
    let itself = added.iter().any(|phid| phid == revision.phid.as_str());
    if itself && !(depends_on && added.len() == 1) {
        return Err(MethodError::Unsupported(
            "revisions depending on themselves",
        ));
    }
    // A new revision's parents need nothing.
    if !super::can_edit(request, revision).await? {
        return Err(MethodError::Unsupported("edits the actor may not make"));
    }
    let mut phids = added.clone();
    phids.extend(removed.iter().cloned());
    let constraints = Constraints {
        phids: Some(phids),
        ..Constraints::default()
    };
    let found = super::visible_revisions(request, &revision.phid, constraints).await?;
    let visible = |phid: &String| {
        phid == revision.phid.as_str() || found.iter().any(|found| found.phid.as_str() == phid)
    };
    if !added.iter().all(visible) {
        return Err(MethodError::Unsupported(
            "links to revisions the actor can't see",
        ));
    }
    let mut targets = Vec::new();
    let mut cycle = None;
    for target in found {
        let is_added = added.iter().any(|phid| phid == target.phid.as_str());
        if is_added && !itself {
            let cycles = if depends_on {
                super::dependencies::depends(request, &target.phid, &revision.phid).await?
            } else {
                super::dependencies::depends(request, &revision.phid, &target.phid).await?
            };
            if cycles {
                cycle = Some(
                    super::dependencies::cycle_message(request, &revision.phid, &new, depends_on)
                        .await?
                        .ok_or(MethodError::Unsupported("dependency cycles"))?,
                );
            }
        }
        targets.push(super::plan_target(request, target, is_added).await?);
    }
    // A revision depending on itself: the cycle is the edge.
    if itself {
        let phid = revision.phid.as_str();
        cycle = Some(format!(
            "Graph cycle detected (type={edge_type}, cycle={phid}, {phid})."
        ));
    }
    Ok(Link {
        edge_type,
        phid: super::transaction_phid(),
        removed,
        added,
        targets,
        cycle,
    })
}
