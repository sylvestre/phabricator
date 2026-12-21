//! "Depends on D123" in a revision's summary or test plan
//! (`expandCustomRemarkupBlockTransactions()`): the "depends on" edge to
//! each revision it names.

use phab_conduit::{ApiRequest, MethodError};
use phab_db::edges;

use super::Link;
use super::cycles::Change;
use crate::storage::Revision;

/// `(int)trim($monogram, 'dD')`.
fn id(monogram: &[u8]) -> i64 {
    monogram[1..]
        .iter()
        .try_fold(0_i64, |id, digit| {
            id.checked_mul(10)?.checked_add(i64::from(digit - b'0'))
        })
        .unwrap_or(i64::MAX)
}

/// `DifferentialCustomFieldDependsOnParser::parseCorpus()`: the revision
/// IDs named, in order.
pub(super) fn depends_on(corpus: &str) -> Vec<i64> {
    let mut ids = Vec::new();
    for monogram in super::monograms::DEPENDS_ON.parse(corpus) {
        let id = id(monogram.as_bytes());
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// The revisions `text` declares it depends on, which the actor can see,
/// but the revision itself (`DifferentialRevisionQuery`'s order).
pub(super) async fn named(
    request: &ApiRequest<'_>,
    revision: &Revision,
    text: &str,
) -> Result<Vec<Revision>, MethodError> {
    let ids = depends_on(text);
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    super::other_revisions(request, &revision.phid, ids).await
}

/// The dependencies on `found` the edit adds, when it edits no parents:
/// after the children it edits (`children`, written by an earlier edge
/// editor). PHP refuses cycles once it wrote the edges: the link carries
/// the exception.
pub(super) async fn plan(
    request: &ApiRequest<'_>,
    revision: &Revision,
    found: Vec<Revision>,
    children: Option<&Link>,
) -> Result<Option<Link>, MethodError> {
    let edge_type = edges::REVISION_DEPENDS_ON_REVISION;
    let mut link = super::plan_link(request, &revision.phid, edge_type, found).await?;
    if let Some(link) = &mut link {
        let mut changes: Vec<Change<'_>> = children
            .iter()
            .map(|children| Change {
                edge_type: children.edge_type,
                added: &children.added,
                removed: &children.removed,
            })
            .collect();
        changes.push(Change {
            edge_type,
            added: &link.added,
            removed: &[],
        });
        let database = &request.context.database;
        let cycle = super::cycles::detect_after(database, revision.phid.as_str(), &changes).await?;
        link.cycle = cycle.map(|cycle| super::cycles::message(&cycle));
    }
    Ok(link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_like_php() {
        assert_eq!(depends_on("Fix it.\n\nDepends on D7"), [7]);
        assert_eq!(depends_on("depends on D1, D2 and d3."), [1, 2, 3]);
        assert_eq!(depends_on("Depends on revision D12"), [12]);
        assert_eq!(depends_on("Depends on diffs D4 D5"), [4, 5]);
        // No boundary, no space, or a word after the digits.
        for text in [
            "Undepends on D1",
            "Depends onD1",
            "Depends on D1x",
            "Depends on nothing; @bob knows this code.",
        ] {
            assert_eq!(depends_on(text), Vec::<i64>::new(), "{text}");
        }
    }
}
