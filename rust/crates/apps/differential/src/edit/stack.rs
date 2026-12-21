//! `parents.add`, `.remove` and `.set`, and the same for `children`: the
//! "depends on" edges from the revision (5) or to it (6), with the inverse
//! edit of each revision they link. A new revision gets parents only.

use phab_conduit::{ApiRequest, MethodError};

use super::Link;
use super::lists::{self, Operation, Wanted};
use crate::search::Constraints;
use crate::storage::Revision;

/// The edges of `edge_type` the edit adds and removes, which need
/// `CAN_EDIT`, merged with the parents `dependencies` add when the edit's
/// summary or test plan declares some (`combineTransactions()` merges the
/// two edge transactions of type 5 into the first). Edges to revisions the
/// actor can't see, or which don't exist, are written as PHP writes them,
/// without their inverse edits. PHP refuses cycles once it wrote the
/// edges: the link carries the exception.
pub(super) async fn plan(
    request: &ApiRequest<'_>,
    revision: &Revision,
    edge_type: i64,
    (wanted, dependencies): (&Wanted, &[String]),
) -> Result<Link, MethodError> {
    let context = request.context;
    let database = &context.database;
    let old = super::destinations(database, &revision.phid, edge_type).await?;
    let mut new = lists::new_list(&old, wanted);
    // `getEdgeTransactionNewValue()`: the set, the additions (the
    // dependencies after), then the removals.
    let removes = |phid: &String| wanted.operation == Operation::Remove && wanted.phids.contains(phid);
    for phid in dependencies {
        if !new.contains(phid) && !removes(phid) {
            new.push(phid.clone());
        }
    }
    let (added, removed) = (lists::minus(&new, &old), lists::minus(&old, &new));
    if added.is_empty() && removed.is_empty() {
        return Err(MethodError::Unsupported(super::NO_EFFECT));
    }
    // A new revision's parents need nothing.
    if !super::can_edit(request, revision).await? {
        return Err(MethodError::Unsupported("edits the actor may not make"));
    }
    let cycle = super::cycles::detect(database, revision.phid.as_str(), edge_type, &added, &removed)
        .await?
        .map(|cycle| super::cycles::message(&cycle));
    // A cycle refuses the edit before the inverse edits.
    let mut targets = Vec::new();
    if cycle.is_none() {
        let mut phids = added.clone();
        phids.extend(removed.iter().cloned());
        let constraints = Constraints {
            phids: Some(phids),
            ..Constraints::default()
        };
        let found = super::visible_revisions(request, &revision.phid, constraints).await?;
        for target in found {
            let is_added = added.iter().any(|phid| phid == target.phid.as_str());
            targets.push(super::plan_target(request, target, is_added).await?);
        }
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
