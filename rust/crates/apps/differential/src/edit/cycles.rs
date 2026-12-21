//! `PhabricatorEdgeEditor::detectCycles()` for the "depends on" edges
//! (type 5, the only revision edge type which prevents cycles): once the
//! edit's edges are written, `AbstractDirectedGraph::detectCycles()` walks
//! the graph from each source of the new edges in turn, the revision
//! first, and the first path which comes back to one of its own nodes is
//! the cycle of the `PhabricatorEdgeCycleException`.
//!
//! The graph is the one PHP loads after its writes, without writing:
//! `PhabricatorEdgeQuery` lists each node's edges newest first
//! (`dateCreated DESC, seq DESC`), so the new edges, written this second,
//! come before the old ones, the last added first (`executeAdds()` numbers
//! them by source in the order of the edit). Every edge counts, whoever can
//! see the revisions, as PHP's edge query is not a policy query.

use std::collections::{HashMap, HashSet};

use phab_conduit::MethodError;
use phab_core::Phid;
use phab_db::{Database, edges};

/// The edge type of the cycles.
const DEPENDS_ON: i64 = edges::REVISION_DEPENDS_ON_REVISION;

/// How many steps the walk may take before Rust leaves the edit to PHP:
/// `performCycleDetection()` walks every path, which only odd graphs make
/// long.
const BUDGET: usize = 100_000;

/// An edit of the related revisions of `edge_type` (5, the parents, or 6,
/// the children): the PHIDs it adds edges to, in order, and those it
/// removes edges to.
pub struct Change<'a> {
    /// 5 or 6.
    pub edge_type: i64,
    /// The PHIDs edges are added to, in the order of the edit.
    pub added: &'a [String],
    /// The PHIDs edges are removed from.
    pub removed: &'a [String],
}

/// The cycle PHP finds once the edges of `edge_type` from `revision` to
/// `added` are written and those to `removed` deleted, as PHIDs: the path,
/// then the node it came back to. `None` when the edit adds no edge or
/// makes no cycle.
pub async fn detect(
    database: &Database,
    revision: &str,
    edge_type: i64,
    added: &[String],
    removed: &[String],
) -> Result<Option<Vec<String>>, MethodError> {
    let change = Change {
        edge_type,
        added,
        removed,
    };
    detect_after(database, revision, &[change]).await
}

/// [`detect()`] for the last of `changes`, the others written before it
/// by the edit's earlier edge editors (in the same second: their edges
/// come after the last one's in each list).
pub async fn detect_after(
    database: &Database,
    revision: &str,
    changes: &[Change<'_>],
) -> Result<Option<Vec<String>>, MethodError> {
    let Some(last) = changes.last() else {
        return Ok(None);
    };
    if last.added.is_empty() {
        return Ok(None);
    }
    // The new "depends on" edges by source, newest first, and the deleted ones.
    let mut new: HashMap<String, Vec<String>> = HashMap::new();
    let mut deleted: HashSet<(String, String)> = HashSet::new();
    for change in changes {
        let parents = change.edge_type == DEPENDS_ON;
        let edge = |phid: &String| {
            if parents {
                (revision.to_owned(), phid.clone())
            } else {
                (phid.clone(), revision.to_owned())
            }
        };
        for phid in change.added {
            let (src, dst) = edge(phid);
            deleted.remove(&(src.clone(), dst.clone()));
            new.entry(src).or_default().insert(0, dst);
        }
        for phid in change.removed {
            let (src, dst) = edge(phid);
            if let Some(list) = new.get_mut(&src) {
                list.retain(|known| *known != dst);
            }
            deleted.insert((src, dst));
        }
    }
    // `ipull($this->addEdges, 'src')`: each edge, then its inverse.
    let sources: Vec<String> = last
        .added
        .iter()
        .flat_map(|phid| [revision.to_owned(), phid.clone()])
        .collect();
    let graph = load(database, &sources, &new, &deleted).await?;
    let mut budget = BUDGET;
    for source in &sources {
        let mut path = vec![source.clone()];
        if let Some(cycle) = walk(&graph, &mut path, &mut budget)? {
            return Ok(Some(cycle));
        }
    }
    Ok(None)
}

/// `loadGraph()`: every node reachable from `sources`, with its edges as
/// PHP reads them after the writes.
async fn load(
    database: &Database,
    sources: &[String],
    new: &HashMap<String, Vec<String>>,
    deleted: &HashSet<(String, String)>,
) -> Result<HashMap<String, Vec<String>>, MethodError> {
    let mut graph: HashMap<String, Vec<String>> = HashMap::new();
    let mut frontier: Vec<String> = Vec::new();
    for source in sources {
        if !frontier.contains(source) {
            frontier.push(source.clone());
        }
    }
    while !frontier.is_empty() {
        let phids: Vec<Phid> = frontier
            .iter()
            .map(|phid| Phid::new(phid.as_str()))
            .collect();
        let old = edges::load_edges(database, &phids, &[DEPENDS_ON], None).await?;
        for node in &frontier {
            let mut list: Vec<String> = new.get(node).cloned().unwrap_or_default();
            for edge in old.iter().filter(|edge| edge.src.as_str() == node) {
                let dst = edge.dst.as_str().to_owned();
                if !list.contains(&dst) && !deleted.contains(&(node.clone(), dst.clone())) {
                    list.push(dst);
                }
            }
            graph.insert(node.clone(), list);
        }
        let mut next = Vec::new();
        for node in &frontier {
            for dst in &graph[node] {
                if !graph.contains_key(dst) && !next.contains(dst) {
                    next.push(dst.clone());
                }
            }
        }
        frontier = next;
    }
    Ok(graph)
}

/// `performCycleDetection()`: depth first along each path, the first edge
/// to a node of the path closes the cycle.
fn walk(
    graph: &HashMap<String, Vec<String>>,
    path: &mut Vec<String>,
    budget: &mut usize,
) -> Result<Option<Vec<String>>, MethodError> {
    let node = path.last().cloned().unwrap_or_default();
    for dst in graph.get(&node).into_iter().flatten() {
        *budget = budget.checked_sub(1).ok_or(MethodError::Unsupported(
            "dependency graphs with many paths",
        ))?;
        if path.contains(dst) {
            let mut cycle = path.clone();
            cycle.push(dst.clone());
            return Ok(Some(cycle));
        }
        path.push(dst.clone());
        let found = walk(graph, path, budget)?;
        path.pop();
        if found.is_some() {
            return Ok(found);
        }
    }
    Ok(None)
}

/// The message of the `PhabricatorEdgeCycleException`.
pub fn message(cycle: &[String]) -> String {
    format!(
        "Graph cycle detected (type={DEPENDS_ON}, cycle={}).",
        cycle.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph(edges: &[(&str, &[&str])]) -> HashMap<String, Vec<String>> {
        edges
            .iter()
            .map(|(src, dsts)| {
                (
                    (*src).to_owned(),
                    dsts.iter().map(|dst| (*dst).to_owned()).collect(),
                )
            })
            .collect()
    }

    fn cycle_from(graph: &HashMap<String, Vec<String>>, start: &str) -> Option<Vec<String>> {
        let mut path = vec![start.to_owned()];
        walk(graph, &mut path, &mut BUDGET.clone()).unwrap()
    }

    #[test]
    fn walks_like_php() {
        // R depends on A (new, first), then B; B depends on R.
        let g = graph(&[("R", &["A", "B"]), ("A", &[]), ("B", &["R"])]);
        assert_eq!(cycle_from(&g, "R").unwrap(), ["R", "B", "R"]);
        // A cycle which doesn't come back to the start.
        let g = graph(&[("S", &["A"]), ("A", &["B"]), ("B", &["A"])]);
        assert_eq!(cycle_from(&g, "S").unwrap(), ["S", "A", "B", "A"]);
        // A diamond is no cycle.
        let g = graph(&[("R", &["A", "B"]), ("A", &["C"]), ("B", &["C"]), ("C", &[])]);
        assert_eq!(cycle_from(&g, "R"), None);
        let g = graph(&[("R", &["R"])]);
        assert_eq!(cycle_from(&g, "R").unwrap(), ["R", "R"]);
        assert_eq!(
            message(&["R".to_owned(), "R".to_owned()]),
            "Graph cycle detected (type=5, cycle=R, R)."
        );
    }
}
