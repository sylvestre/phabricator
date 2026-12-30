//! Read side of `PhabricatorEdgeQuery`.
//!
//! Edges are stored in an `edge` table in the database of the application
//! owning the *source* object.

use std::collections::HashSet;
use std::fmt::Write as _;

use phab_core::{Phid, PhidType};

use crate::{Database, DbError, rows};

// The `EDGECONST` of PHP's edge types.
/// `DifferentialRevisionDependsOnRevisionEdgeType`.
pub const REVISION_DEPENDS_ON_REVISION: i64 = 5;
/// `DifferentialRevisionDependedOnByRevisionEdgeType`.
pub const REVISION_DEPENDED_ON_BY_REVISION: i64 = 6;
/// `PhabricatorProjectProjectHasMemberEdgeType`.
pub const PROJECT_HAS_MEMBER: i64 = 13;
/// `PhabricatorProjectMemberOfProjectEdgeType`.
pub const MEMBER_OF_PROJECT: i64 = 14;
/// `PhabricatorObjectHasSubscriberEdgeType`.
pub const OBJECT_HAS_SUBSCRIBER: i64 = 21;
/// `PhabricatorObjectHasUnsubscriberEdgeType`: who unsubscribed from an
/// object.
pub const OBJECT_HAS_UNSUBSCRIBER: i64 = 23;
/// `PhabricatorSubscribedToObjectEdgeType`.
pub const SUBSCRIBED_TO_OBJECT: i64 = 22;
/// `DifferentialRevisionHasCommitEdgeType`.
pub const REVISION_HAS_COMMIT: i64 = 31;
/// `DiffusionCommitHasRevisionEdgeType`.
pub const COMMIT_HAS_REVISION: i64 = 32;
/// `PhabricatorProjectObjectHasProjectEdgeType`.
pub const OBJECT_HAS_PROJECT: i64 = 41;
/// `PhabricatorObjectMentionedByObjectEdgeType`.
pub const OBJECT_MENTIONED_BY_OBJECT: i64 = 51;
/// `PhabricatorObjectMentionsObjectEdgeType`.
pub const OBJECT_MENTIONS_OBJECT: i64 = 52;
/// `PhabricatorProjectMaterializedMemberEdgeType`.
pub const PROJECT_MATERIALIZED_MEMBER: i64 = 60;
/// `PhabricatorProjectSilencedEdgeType`.
pub const PROJECT_SILENCED: i64 = 61;
/// `PhabricatorMutedEdgeType`.
pub const MUTED: i64 = 67;
/// `PhabricatorMutedByEdgeType`.
pub const MUTED_BY: i64 = 68;

/// One row of an `edge` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edge {
    /// Source object.
    pub src: Phid,
    /// The `EDGECONST` of the edge type.
    pub edge_type: i64,
    /// Destination object.
    pub dst: Phid,
}

/// The database holding edges whose source has type `phid_type`.
pub fn edge_database(phid_type: PhidType) -> Option<&'static str> {
    let database = match phid_type {
        PhidType::USER => "user",
        PhidType::PROJECT => "project",
        PhidType::REVISION | PhidType::DIFF => "differential",
        PhidType::REPOSITORY | PhidType::COMMIT => "repository",
        PhidType::FILE => "file",
        PhidType::SPACE => "spaces",
        PhidType::POLICY => "policy",
        PhidType::MAIL => "metamta",
        PhidType::HERALD_RULE => "herald",
        phid_type if phid_type == PhidType::new(*b"HWBH") => "herald",
        // Edit engine forms (PhabricatorSearchDAO).
        phid_type if phid_type == PhidType::new(*b"FORM") => "search",
        // Dashboards, panels and portals (PhabricatorDashboardDAO).
        phid_type
            if [*b"DSHB", *b"DSHP", *b"PRTL"]
                .iter()
                .any(|code| phid_type == PhidType::new(*code)) =>
        {
            "dashboard"
        }
        // Harbormaster's objects (HarbormasterDAO): build plans, steps,
        // buildables, builds, targets, artifacts and logs.
        phid_type
            if [
                *b"HMCP", *b"HMCS", *b"HMBB", *b"HMBD", *b"HMBT", *b"HMBA", *b"HMCL",
            ]
            .iter()
            .any(|code| phid_type == PhidType::new(*code)) =>
        {
            "harbormaster"
        }
        _ => return None,
    };
    Some(database)
}

/// Edges from any of `sources` with one of `edge_types`, optionally limited
/// to `destinations`, newest first like PHP.
///
/// `PhabricatorEdgeQuery` queries the edge table of each source type's
/// database with every source in its condition, whatever their types: the
/// rows read are the same, but the plan, and so the order of edges created
/// in the same second, follows the whole list. The query is PHP's, column
/// for column, so MySQL picks PHP's plan.
pub async fn load_edges(
    database: &Database,
    sources: &[Phid],
    edge_types: &[i64],
    destinations: Option<&[Phid]>,
) -> Result<Vec<Edge>, DbError> {
    if sources.is_empty() || edge_types.is_empty() || destinations.is_some_and(<[Phid]>::is_empty) {
        return Ok(Vec::new());
    }

    let by_database = edge_databases(sources)?;

    let mut edges = Vec::new();
    for name in by_database {
        let sql = edge_sql(database, name, sources, edge_types, destinations);
        let mut query = crate::bind_all(sqlx::query(&sql), sources.iter().map(Phid::as_str));
        query = crate::bind_all(query, edge_types.iter().map(i64::to_string));
        if let Some(destinations) = destinations {
            query = crate::bind_all(query, destinations.iter().map(Phid::as_str));
        }
        for row in query.fetch_all(database.pool()).await? {
            edges.push(edge_of(&row)?);
        }
    }
    Ok(edges)
}

/// [`load_edges`] on `connection`: in an editor's transaction, after the
/// object's row lock, the edges as they are under the lock (PHP's editors
/// read the old values after `beginReadLocking()` and the reload).
pub async fn load_edges_in(
    connection: &mut sqlx::MySqlConnection,
    database: &Database,
    sources: &[Phid],
    edge_types: &[i64],
    destinations: Option<&[Phid]>,
) -> Result<Vec<Edge>, DbError> {
    if sources.is_empty() || edge_types.is_empty() || destinations.is_some_and(<[Phid]>::is_empty) {
        return Ok(Vec::new());
    }
    let mut edges = Vec::new();
    for name in edge_databases(sources)? {
        let sql = edge_sql(database, name, sources, edge_types, destinations);
        let mut query = crate::bind_all(sqlx::query(&sql), sources.iter().map(Phid::as_str));
        query = crate::bind_all(query, edge_types.iter().map(i64::to_string));
        if let Some(destinations) = destinations {
            query = crate::bind_all(query, destinations.iter().map(Phid::as_str));
        }
        for row in query.fetch_all(&mut *connection).await? {
            edges.push(edge_of(&row)?);
        }
    }
    Ok(edges)
}

/// The edge databases of `sources`, in their order.
fn edge_databases(sources: &[Phid]) -> Result<Vec<&'static str>, DbError> {
    let mut by_database: Vec<&'static str> = Vec::new();
    for source in sources {
        let name = edge_database(source.phid_type())
            .ok_or_else(|| DbError::UnknownEdgeSource(source.phid_type().to_string()))?;
        if !by_database.contains(&name) {
            by_database.push(name);
        }
    }
    Ok(by_database)
}

/// PHP's query as `PhabricatorEdgeQuery` writes it: it selects every
/// column, so MySQL can't read the edges from the `src` key alone and the
/// order of edges created in the same second with the same `seq` is the
/// order of PHP's plan (a scan and a filesort where the covering key
/// would give them by `dst`), and the types are strings (`%Ls`).
fn edge_sql(
    database: &Database,
    name: &str,
    sources: &[Phid],
    edge_types: &[i64],
    destinations: Option<&[Phid]>,
) -> String {
    let mut sql = format!(
        "SELECT edge.* FROM {} edge WHERE edge.src IN ({}) AND edge.type IN ({})",
        database.table(name, "edge"),
        crate::placeholders(sources.len()),
        crate::placeholders(edge_types.len()),
    );
    if let Some(destinations) = destinations {
        let _ = write!(
            sql,
            " AND edge.dst IN ({})",
            crate::placeholders(destinations.len())
        );
    }
    sql.push_str(" ORDER BY edge.dateCreated DESC, edge.seq DESC");
    sql
}

fn edge_of(row: &sqlx::mysql::MySqlRow) -> Result<Edge, DbError> {
    Ok(Edge {
        src: Phid::new(rows::text(row, "src")?),
        edge_type: rows::int(row, "type")?,
        dst: Phid::new(rows::text(row, "dst")?),
    })
}

/// Destination PHIDs of the edges selected like [`load_edges`].
pub async fn load_destination_phids(
    database: &Database,
    sources: &[Phid],
    edge_types: &[i64],
    destinations: Option<&[Phid]>,
) -> Result<Vec<Phid>, DbError> {
    let edges = load_edges(database, sources, edge_types, destinations).await?;
    let mut seen = HashSet::with_capacity(edges.len());
    Ok(edges
        .into_iter()
        .map(|edge| edge.dst)
        .filter(|dst| seen.insert(dst.clone()))
        .collect())
}
