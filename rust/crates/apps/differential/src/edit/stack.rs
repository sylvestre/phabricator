//! `parents.add`, `.remove` and `.set`, and the same for `children`: the
//! "depends on" edges from the revision (5) or to it (6), with the inverse
//! edit of each revision they link. A new revision gets parents only.
//!
//! The relationship dialog's related commits (`revision.has-commit`, edge
//! 31, never from Conduit) take the same path, with the inverse edit of
//! each commit (`PhabricatorAuditEditor`) and no cycle.

use phab_conduit::{ApiRequest, MethodError};
use phab_db::edges;
use serde_json::Value;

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
    let wanted_removed =
        |phid: &String| wanted.operation == Operation::Remove && wanted.phids.contains(phid);
    for phid in dependencies {
        if !new.contains(phid) && !wanted_removed(phid) {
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
    if edge_type == edges::REVISION_HAS_COMMIT {
        // Commits make no cycles (`shouldPreventCycles()`).
        let mut phids = added.clone();
        phids.extend(removed.iter().cloned());
        let targets = super::commits::load_phids(request, &phids)
            .await?
            .into_iter()
            .map(|commit| {
                let is_added = added.contains(&commit.phid);
                super::commit_target(commit, is_added)
            })
            .collect();
        return Ok(Link {
            edge_type,
            phid: super::transaction_phid(),
            removed,
            added,
            targets,
            cycle: None,
        });
    }
    let cycle = super::cycles::detect(
        database,
        revision.phid.as_str(),
        edge_type,
        &added,
        &removed,
    )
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

/// What the edit engine reads of a `parents` or `children` value
/// (`ConduitPHIDListParameterType`, then `checkEdgeList()`).
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Parsed {
    /// A list of revision or user PHIDs.
    List(Wanted),
    /// A list with a string which isn't a PHID: the edge editor refuses its
    /// first once the transactions are validated, before the capability
    /// checks, with this exception.
    NotPhids(MethodError),
}

/// The value of a `parents` or `children` transaction of type `kind`.
/// Values the parameter type refuses get its exception in strictly typed
/// Conduit calls (`typing`), and are left to PHP otherwise.
pub(super) fn parse(
    kind: &str,
    value: &Value,
    edge_type: i64,
    typing: Option<bool>,
) -> Result<Parsed, MethodError> {
    let unsupported = || MethodError::Unsupported("list values other than PHIDs");
    let strict = typing == Some(true);
    let refused = |key: &str, message: &str| {
        phab_conduit::pager::core_error(format!(
            "Exception when processing transaction of type \"{kind}\": Error while reading \
             \"{key}\": {message}"
        ))
    };
    let items = match value {
        Value::Array(items) => items,
        Value::Object(map) if strict && !map.is_empty() => {
            return Err(refused("value", "Expected a list, but value is an object."));
        }
        Value::String(_) | Value::Number(_) | Value::Bool(_) if strict => {
            return Err(refused(
                "value",
                "Expected a list, but value is not a list.",
            ));
        }
        _ => return Err(unsupported()),
    };
    let mut phids = Vec::new();
    for (index, item) in items.iter().enumerate() {
        match item.as_str() {
            Some(text) => phids.push(text.to_owned()),
            None if strict => {
                return Err(refused(
                    &format!("value[{index}]"),
                    "Expected string, got something else.",
                ));
            }
            None => return Err(unsupported()),
        }
    }
    // `phid_get_type()`: `PHID-`, four characters other than `-`, `-`.
    let is_phid = |text: &str| {
        text.strip_prefix("PHID-").is_some_and(|rest| {
            rest.len() > 4 && rest.as_bytes()[4] == b'-' && !rest.as_bytes()[..4].contains(&b'-')
        })
    };
    if let Some(key) = phids.iter().find(|phid| !is_phid(phid)) {
        return Ok(Parsed::NotPhids(phab_conduit::pager::core_error(format!(
            "Edge transactions must have destination PHIDs as in edge lists (found key \
             \"{key}\" on transaction of type \"{edge_type}\")."
        ))));
    }
    // The relationship dialog's commits are commits it loaded.
    let types: &[&str] = if edge_type == edges::REVISION_HAS_COMMIT {
        &["PHID-CMIT-"]
    } else {
        &["PHID-DREV-", "PHID-USER-"]
    };
    if !phids.iter().all(|phid| lists::is_phid_of(phid, types)) {
        return Err(MethodError::Unsupported("edges to other objects"));
    }
    Ok(Parsed::List(Wanted {
        operation: Operation::of(kind),
        phids,
    }))
}
