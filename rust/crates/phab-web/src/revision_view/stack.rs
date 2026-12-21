//! The stack of a revision (`DifferentialRevisionGraph`, a
//! `PhabricatorObjectGraph` loaded whole): the revisions it depends on and
//! those depending on it, as the revision page's "Stack" tab draws them
//! (`newGraphTable()`: the commit graph of `PHUIDiffGraphView`, then a
//! row per revision), and the reachable revisions of Mozilla's warning of
//! a secure revision with public children (`DifferentialRevisionWarning`).
//!
//! Revisions of the stack the viewer can't see get a row with their
//! restricted handle. Left to PHP (`421`): nodes which aren't revisions
//! (users, PHIDs of nothing, which the editor links as PHP does) and stacks
//! with cycles (PHP's topological sort drops their revisions, and the rows
//! no longer match the graph's).

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;
use phab_app_differential::storage::{self, Revision};
use phab_core::Phid;
use phab_db::edges;
use serde_json::json;

use super::Handles;
use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::layout::Table;
use crate::phui::views::Icon;
use crate::phui::{Attrs, Resources, javelin_tag, phutil_tag};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `getEdgeTypes()`, in PHP's order.
const EDGE_TYPES: [i64; 2] = [
    edges::REVISION_DEPENDS_ON_REVISION,
    edges::REVISION_DEPENDED_ON_BY_REVISION,
];

/// A loaded stack graph.
pub(crate) struct Stack {
    seed: Phid,
    /// `getEdges()` of each edge type: every node loaded, in the order
    /// PHP loaded them, with its destinations.
    edges: HashMap<i64, IndexMap<Phid, Vec<Phid>>>,
    /// The nodes in the order of the graph's rows (`getNodesInTopologicalOrder()`),
    /// with their parents.
    ancestry: Vec<(Phid, Vec<Phid>)>,
    /// The revisions of the graph the viewer sees.
    objects: HashMap<Phid, Revision>,
}

/// `DifferentialRevisionStatus`: icon, color and name.
fn status(status: &str) -> (&'static str, &'static str, &'static str) {
    match status {
        "needs-review" => ("fa-code", "grey", "Needs Review"),
        "needs-revision" => ("fa-refresh", "red", "Needs Revision"),
        "changes-planned" => ("fa-headphones", "red", "Changes Planned"),
        "accepted" => ("fa-check", "green", "Accepted"),
        "published" => ("fa-check-square-o", "black", "Closed"),
        "abandoned" => ("fa-plane", "black", "Abandoned"),
        _ => ("fa-spinner", "pink", "Draft"),
    }
}

/// `AbstractDirectedGraph::getNodesInTopologicalOrder()`, PHP's loop
/// step for step: the order of the end nodes (popped last first) and of
/// each node's edges makes the order of the rows.
fn topological_order(nodes: &[(Phid, Vec<Phid>)]) -> Vec<Phid> {
    let mut edges: IndexMap<Phid, Vec<Phid>> = nodes.iter().cloned().collect();
    let mut inverse: IndexMap<Phid, IndexMap<Phid, ()>> = IndexMap::new();
    for (node, list) in nodes {
        inverse.entry(node.clone()).or_default();
        for edge in list {
            inverse
                .entry(edge.clone())
                .or_default()
                .insert(node.clone(), ());
        }
    }
    let mut end_nodes: Vec<Phid> = inverse
        .iter()
        .filter(|(_, sources)| sources.is_empty())
        .map(|(node, _)| node.clone())
        .collect();
    let mut sorted = Vec::new();
    while let Some(current) = end_nodes.pop() {
        sorted.push(current.clone());
        let current_edges = edges
            .get_mut(&current)
            .map(std::mem::take)
            .unwrap_or_default();
        for edge in current_edges {
            if let Some(sources) = inverse.get_mut(&edge) {
                sources.shift_remove(&current);
                if sources.is_empty() {
                    end_nodes.push(edge);
                }
            }
        }
    }
    sorted
}

impl Stack {
    /// `setSeedPHID()`, `setLoadEntireGraph(true)` and `loadGraph()`,
    /// then what `newGraphTable()` loads: `None` when the graph is empty
    /// (`isEmpty()`: the revision alone).
    pub(crate) async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        seed: &Phid,
    ) -> Result<Option<Self>, PageError> {
        let database = state.database();
        let mut known: HashSet<Phid> = HashSet::new();
        let mut edge_maps: HashMap<i64, IndexMap<Phid, Vec<Phid>>> = HashMap::new();
        // `knownNodes`: the "<seed>" node, which points at the seed.
        let mut new_nodes: Vec<Vec<Phid>> = vec![vec![seed.clone()]];
        loop {
            let mut load: Vec<Phid> = Vec::new();
            for list in &new_nodes {
                for edge in list {
                    if !known.contains(edge) && !load.contains(edge) {
                        load.push(edge.clone());
                    }
                }
            }
            if load.is_empty() {
                break;
            }
            // `loadEdges()`: one query for the nodes, then each node's
            // destinations of each type, in the query's order.
            let found = edges::load_edges(database, &load, &EDGE_TYPES, None).await?;
            new_nodes = Vec::with_capacity(load.len());
            for node in &load {
                let mut map: Vec<Phid> = Vec::new();
                for edge_type in EDGE_TYPES {
                    let mut destinations: Vec<Phid> = Vec::new();
                    for edge in &found {
                        if &edge.src == node
                            && edge.edge_type == edge_type
                            && !destinations.contains(&edge.dst)
                        {
                            destinations.push(edge.dst.clone());
                        }
                    }
                    for destination in &destinations {
                        if !map.contains(destination) {
                            map.push(destination.clone());
                        }
                    }
                    edge_maps
                        .entry(edge_type)
                        .or_default()
                        .insert(node.clone(), destinations);
                }
                new_nodes.push(map);
            }
            known.extend(load);
        }
        // `isEmpty()`: the "<seed>" node and the seed.
        if known.len() <= 1 {
            return Ok(None);
        }
        // `getEdges()`: destinations never reached dropped.
        for map in edge_maps.values_mut() {
            for destinations in map.values_mut() {
                destinations.retain(|phid| known.contains(phid));
            }
        }
        let ancestry: Vec<(Phid, Vec<Phid>)> = edge_maps
            .get(&edges::REVISION_DEPENDS_ON_REVISION)
            .map(|map| {
                map.iter()
                    .map(|(node, list)| (node.clone(), list.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let order = topological_order(&ancestry);
        if order.len() != ancestry.len() {
            return Err(PageError::Fallback("stacks with cycles"));
        }
        let by_node: HashMap<Phid, Vec<Phid>> = ancestry.into_iter().collect();
        let ancestry: Vec<(Phid, Vec<Phid>)> = order
            .into_iter()
            .map(|node| {
                let parents = by_node.get(&node).cloned().unwrap_or_default();
                (node, parents)
            })
            .collect();
        let phids: Vec<Phid> = ancestry.iter().map(|(phid, _)| phid.clone()).collect();
        let revisions = storage::load_revisions(database, &phids).await?;
        // Nodes which aren't revisions (users, PHIDs of nothing) have other
        // handles.
        if phids
            .iter()
            .any(|phid| !revisions.iter().any(|revision| revision.phid == *phid))
        {
            return Err(PageError::Fallback("stacks with objects which aren't revisions"));
        }
        let visible = storage::visible_revisions(
            database,
            state.config(),
            &viewer.user.viewer(),
            revisions,
            state.now(),
        )
        .await
        .map_err(|error| PageError::Internal(Box::new(error)))?;
        let objects: HashMap<Phid, Revision> = visible
            .into_iter()
            .map(|revision| (revision.phid.clone(), revision))
            .collect();
        Ok(Some(Self {
            seed: seed.clone(),
            edges: edge_maps,
            ancestry,
            objects,
        }))
    }

    /// The authors of the revisions, whose handles the rows render.
    pub(crate) fn authors(&self) -> Vec<Phid> {
        self.objects
            .values()
            .filter_map(|revision| revision.author_phid.clone())
            .collect()
    }

    /// `PHUIDiffGraphView::renderGraph()`: the graph's cells, which take
    /// their metadata now, and the behavior drawing them.
    pub(crate) fn render_traces(
        &self,
        resources: &mut Resources,
        height: Option<i64>,
    ) -> Vec<String> {
        let parents: Vec<(String, Vec<String>)> = self
            .ancestry
            .iter()
            .map(|(node, list)| {
                (
                    node.as_str().to_owned(),
                    list.iter().map(|phid| phid.as_str().to_owned()).collect(),
                )
            })
            .collect();
        let (rows, count) = crate::diffusion::graph::render(&parents, true, true);
        let traces = rows
            .iter()
            .map(|row| {
                javelin_tag(
                    resources,
                    "div",
                    Attrs::new().with("sigil", "commit-graph").with(
                        "meta",
                        json!({"line": row.line, "split": row.split, "join": row.join}),
                    ),
                    Some(""),
                )
            })
            .collect();
        resources.init_behavior_with(
            "diffusion-commit-graph",
            json!({"count": count, "height": height}),
        );
        traces
    }

    /// `getReachableObjects()`: the revisions the viewer sees reached from
    /// the seed through edges of this type, in PHP's order.
    pub(crate) fn reachable(&self, edge_type: i64) -> Vec<&Revision> {
        let empty = IndexMap::new();
        let graph = self.edges.get(&edge_type).unwrap_or(&empty);
        let mut seen: IndexMap<Phid, ()> = IndexMap::new();
        let mut look = vec![self.seed.clone()];
        while let Some(phid) = look.pop() {
            for parent in graph.get(&phid).map_or(&[][..], Vec::as_slice) {
                if seen.contains_key(parent) {
                    continue;
                }
                seen.insert(parent.clone(), ());
                look.push(parent.clone());
            }
        }
        seen.keys()
            .filter(|phid| **phid != self.seed)
            .filter_map(|phid| self.objects.get(phid))
            .collect()
    }

    /// The tab's name and color: the open revisions the seed depends on.
    pub(crate) fn tab_name(&self) -> (String, Option<&'static str>) {
        let open = self
            .reachable(edges::REVISION_DEPENDS_ON_REVISION)
            .into_iter()
            .filter(|revision| !revision.is_closed())
            .count();
        if open > 0 {
            (format!("Stack ({open} Open)"), Some("phui-list-item-fail"))
        } else {
            ("Stack".to_owned(), None)
        }
    }

    /// The table of `newGraphTable()`, with the cells of
    /// [`Self::render_traces()`].
    pub(crate) fn table(
        &self,
        resources: &mut Resources,
        handles: &Handles,
        traces: &[String],
    ) -> Result<String, PageError> {
        let mut rows = Vec::new();
        let mut row_classes = Vec::new();
        for ((phid, _), trace) in self.ancestry.iter().zip(traces) {
            let trace = Some(trace.clone());
            let Some(revision) = self.objects.get(phid) else {
                // A revision the viewer can't see: its restricted handle
                // (`renderLink()`, no URI), no status, no author.
                let icon = Icon::new("fa-lock lightgreytext").render(resources);
                let link = format!(
                    "<span class=\"phui-handle\">{icon}Restricted Differential Revision</span>"
                );
                rows.push(vec![trace, None, None, Some(single_display_line(&link))]);
                row_classes.push((*phid == self.seed).then(|| "highlighted".to_owned()));
                continue;
            };
            let (icon, color, name) = status(&revision.status);
            let status = format!(
                "{} {name}",
                Icon::new(format!("{icon} {color}")).render(resources)
            );
            let author = match &revision.author_phid {
                Some(author) => handles.plain(resources, author)?,
                None => return Err(PageError::Fallback("revisions without an author")),
            };
            let link = format!(
                "D{} {}",
                revision.id,
                phutil_tag(
                    "a",
                    &Attrs::new().with("href", format!("/D{}", revision.id)),
                    Some(&escape(&revision.title)),
                )
            );
            rows.push(vec![
                trace,
                Some(status),
                Some(author),
                Some(single_display_line(&link)),
            ]);
            let mut classes = Vec::new();
            if *phid == self.seed {
                classes.push("highlighted");
            }
            if revision.is_closed() {
                classes.push("closed");
            }
            row_classes.push((!classes.is_empty()).then(|| classes.join(" ")));
        }
        Ok(Table {
            headers: ["", "Status", "Author", "Revision"]
                .map(str::to_owned)
                .to_vec(),
            column_classes: vec!["threads", "graph-status", "", "wide pri object-link"],
            visible: Vec::new(),
            device_visible: Vec::new(),
            rows,
            row_classes,
            class_name: Some("object-graph-table"),
            zebra: true,
            no_data: None,
            widths: Vec::new(),
        }
        .render(resources))
    }
}

/// `AphrontTableView::renderSingleDisplayLine()`.
fn single_display_line(content: &str) -> String {
    format!(
        "<div class=\"single-display-line-bounds\"><span \
         class=\"single-display-line-content\">{content}</span>\u{a0}</div>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phid(name: &str) -> Phid {
        Phid::new(format!("PHID-DREV-{name}"))
    }

    #[test]
    fn orders_a_stack_from_its_top() {
        // D2 depends on D1, D3 on D2: the top first.
        let nodes = vec![
            (phid("1"), vec![]),
            (phid("2"), vec![phid("1")]),
            (phid("3"), vec![phid("2")]),
        ];
        assert_eq!(
            topological_order(&nodes),
            vec![phid("3"), phid("2"), phid("1")]
        );
    }

    #[test]
    fn pops_the_last_end_node_first_as_php() {
        // Two children of D1: PHP pops the last end node it found.
        let nodes = vec![
            (phid("1"), vec![]),
            (phid("2"), vec![phid("1")]),
            (phid("3"), vec![phid("1")]),
        ];
        assert_eq!(
            topological_order(&nodes),
            vec![phid("3"), phid("2"), phid("1")]
        );
        let nodes = vec![
            (phid("3"), vec![phid("1")]),
            (phid("1"), vec![]),
            (phid("2"), vec![phid("1")]),
        ];
        assert_eq!(
            topological_order(&nodes),
            vec![phid("2"), phid("3"), phid("1")]
        );
    }

    #[test]
    fn drops_cycles_as_php() {
        let nodes = vec![(phid("1"), vec![phid("2")]), (phid("2"), vec![phid("1")])];
        assert_eq!(topological_order(&nodes), Vec::<Phid>::new());
    }
}
