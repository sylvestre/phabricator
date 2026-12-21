//! The related revisions of a commit (`commit.has-revision`, edge 32), as
//! the relationship dialog of a commit edits them: `PhabricatorAuditEditor`
//! with one `core:edge` transaction, a web content source, continuing on no
//! effect and on missing fields. Its effects:
//!
//! - the commit's transaction (`audit_transaction`, the slim format of
//!   edges: the removed and the added PHIDs), the edges and their inverses
//!   (the new ones numbered in the order of the transaction); the commit is
//!   saved as it is. An edit without effect drops the transaction, and the
//!   editor still publishes the commit with no transaction;
//! - once committed, the inverse edit of each revision the actor can see
//!   (`applyInverseEdgeTransactions()`, in the order of
//!   `DifferentialRevisionQuery`): a `core:edge` transaction of edge 31 and
//!   the revision's `dateModified`, a sub-editor which runs no Herald;
//! - the commit's publish task (no Herald: the saved header, `mustEncrypt`
//!   empty), then the sub-editors' (`queuePublishing()`).
//!
//! The audit editor's other effects are those of commits Rust's inverse
//! edits already port ([`super::commits`]): commits with audits, of
//! Subversion repositories, or tagged with projects which have watchers are
//! left to PHP, as are revisions whose inverse edit isn't ported.

use phab_conduit::{ApiRequest, MethodError};
use phab_core::{Phid, PhidType, php, random};
use phab_db::{edges, worker};
use serde_json::json;

use super::{Linked, Target};
use crate::search::Constraints;

/// `PhabricatorWebContentSource`, serialized.
const WEB_SOURCE: &str = super::WEB_SOURCE;

/// The edges added and removed (`getEdgeTransactionNewValue()`: the old
/// edges less the removed ones, then the added ones) and the revisions the
/// actor sees among them, which get the inverse edits.
async fn plan(
    request: &ApiRequest<'_>,
    source: &Phid,
    old: &[String],
    (added, removed): (&[String], &[String]),
) -> Result<(Vec<String>, Vec<String>, Vec<Target>), MethodError> {
    let mut new: Vec<String> = old
        .iter()
        .filter(|phid| !removed.contains(phid))
        .cloned()
        .collect();
    for phid in added {
        if !new.contains(phid) {
            new.push(phid.clone());
        }
    }
    let really_added: Vec<String> = new.iter().filter(|p| !old.contains(p)).cloned().collect();
    let really_removed: Vec<String> = old.iter().filter(|p| !new.contains(p)).cloned().collect();
    let mut targets: Vec<Target> = Vec::new();
    if !really_added.is_empty() || !really_removed.is_empty() {
        let mut phids = really_added.clone();
        phids.extend(really_removed.iter().cloned());
        let constraints = Constraints {
            phids: Some(phids),
            ..Constraints::default()
        };
        for target in super::visible_revisions(request, source, constraints).await? {
            let is_added = really_added.iter().any(|phid| phid == target.phid.as_str());
            targets.push(super::plan_target(request, target, is_added).await?);
        }
    }
    Ok((really_added, really_removed, targets))
}

/// Applies the edit of the commit `commit` (which the actor sees and may
/// edit, as the dialog checked) adding the revisions `added` (in the
/// order of the dialog) and removing `removed`, each once.
///
/// # Errors
///
/// [`MethodError::Unsupported`] when an inverse edit, or the commit's own
/// edit, does more than Rust ports; database errors.
pub async fn apply(
    request: &ApiRequest<'_>,
    commit: &str,
    (added, removed): (&[String], &[String]),
) -> Result<(), MethodError> {
    let actor = request
        .viewer
        .phid
        .as_ref()
        .ok_or(MethodError::Unsupported("edits by the omnipotent user"))?
        .as_str()
        .to_owned();
    let database = &request.context.database;
    let edge_type = edges::COMMIT_HAS_REVISION;
    let Some(linked) = super::commits::load_phid(request, commit).await? else {
        return Err(MethodError::Unsupported("commits the actor can't see"));
    };
    let source = Phid::new(commit);
    let old = super::destinations(database, &source, edge_type).await?;
    let (really_added, really_removed, targets) =
        plan(request, &source, &old, (added, removed)).await?;
    let has_effect = !really_added.is_empty() || !really_removed.is_empty();
    let group_id = random::random_characters(32);
    let transaction_phid = has_effect
        .then(|| Phid::generate(PhidType::TRANSACTION, Some(PhidType::COMMIT)).into_string());
    // The publish tasks, the commit's first: the sub-editors run no Herald
    // and get their parent's `mustEncrypt`, empty here.
    let commit_header = super::saved_header(database, &source).await?;
    let mut commit_state = super::commits::worker_state(
        &linked,
        (&actor, "web"),
        &[],
        commit_header.as_deref().unwrap_or_default(),
    );
    commit_state["heraldHeader"] = json!(commit_header);
    let commit_task = php::json_encode(&json!({
        "objectPHID": commit,
        "actorPHID": actor,
        "xactionPHIDs": transaction_phid.iter().collect::<Vec<_>>(),
        "state": commit_state,
    }));
    let mut target_tasks = Vec::new();
    for target in &targets {
        target_tasks.push(super::link_task(database, target, (&actor, "web"), &[]).await?);
    }

    let mut transaction = database.pool().begin().await?;
    let connection = &mut *transaction;
    if let Some(phid) = &transaction_phid {
        let metadata = php::json_encode(&json!({
            "edge:type": edge_type,
            "core.groupID": group_id,
        }));
        let row = (
            phid.as_str(),
            &*php::json_encode(&json!(really_removed)),
            &*php::json_encode(&json!(really_added)),
            &*metadata,
        );
        insert_transaction(request, (commit, &actor), row, connection).await?;
        for phid in &really_removed {
            super::delete_edge(database, connection, (commit, edge_type, phid)).await?;
        }
        for (seq, phid) in (0..).zip(&really_added) {
            let edge = (commit, edge_type, phid.as_str());
            super::insert_edge(database, connection, edge, seq, request.now).await?;
        }
    }
    write_inverse(request, connection, (commit, &actor, &group_id), &targets).await?;
    let publish = |data, object_phid| worker::Task {
        class: "PhabricatorApplicationTransactionPublishWorker",
        data,
        priority: worker::PRIORITY_ALERTS,
        object_phid: Some(object_phid),
    };
    worker::schedule_task(
        connection,
        database,
        publish(&commit_task, commit),
        request.now,
    )
    .await?;
    for (target, data) in targets.iter().zip(&target_tasks) {
        let task = publish(data, target.phid());
        worker::schedule_task(connection, database, task, request.now).await?;
    }
    transaction.commit().await?;
    Ok(())
}

/// `didCommitTransactions()`: the inverse edits of the revisions, in the
/// commit edit's group.
async fn write_inverse(
    request: &ApiRequest<'_>,
    connection: &mut phab_db::sqlx::MySqlConnection,
    (commit, actor, group_id): (&str, &str, &str),
    targets: &[Target],
) -> Result<(), MethodError> {
    let database = &request.context.database;
    let edge_type = edges::COMMIT_HAS_REVISION;
    let inverse = php::json_encode(&json!({
        "edge:type": super::inverse_edge_type(edge_type)?,
        "core.groupID": group_id,
    }));
    let source_list = php::json_encode(&json!([commit]));
    for target in targets {
        let (old, new) = if target.added {
            ("[]", &*source_list)
        } else {
            (&*source_list, "[]")
        };
        let row = (target.inverse_phid.as_str(), old, new, &*inverse);
        insert_transaction(request, (target.phid(), actor), row, connection).await?;
        if let Linked::Revision { revision, .. } = &target.object {
            phab_db::sqlx::query(&format!(
                "UPDATE {} SET dateModified = ? WHERE id = ?",
                database.table("differential", "differential_revision")
            ))
            .bind(request.now)
            .bind(revision.id)
            .execute(&mut *connection)
            .await?;
        }
    }
    Ok(())
}

/// A `core:edge` transaction of `object` (a commit's in `audit_transaction`,
/// a revision's in `differential_transaction`) by `actor`, from the web.
async fn insert_transaction(
    request: &ApiRequest<'_>,
    (object, actor): (&str, &str),
    (phid, old, new, metadata): (&str, &str, &str, &str),
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    let database = &request.context.database;
    let table = match Phid::new(object).phid_type() {
        PhidType::COMMIT => database.table("audit", "audit_transaction"),
        _ => database.table("differential", "differential_transaction"),
    };
    phab_db::sqlx::query(&format!(
        "INSERT INTO {table} (phid, authorPHID, objectPHID, viewPolicy, editPolicy, \
         commentPHID, commentVersion, transactionType, oldValue, newValue, contentSource, \
         metadata, dateCreated, dateModified) VALUES (?, ?, ?, 'public', ?, NULL, 0, \
         'core:edge', ?, ?, ?, ?, ?, ?)"
    ))
    .bind(phid)
    .bind(actor)
    .bind(object)
    .bind(actor)
    .bind(old)
    .bind(new)
    .bind(WEB_SOURCE)
    .bind(metadata)
    .bind(request.now)
    .bind(request.now)
    .execute(&mut *connection)
    .await?;
    Ok(())
}
