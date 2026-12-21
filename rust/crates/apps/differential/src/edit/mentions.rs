//! The mention edges another application's editor gives an object whose
//! remarkup text references revisions or commits
//! (`expandRemarkupBlockTransactions()`): a `core:edge` transaction of
//! `PhabricatorObjectMentionsObjectEdgeType` on the object, the edges and
//! their inverses, then, once the edit is committed, the inverse edit of
//! each revision or commit (`applyInverseEdgeTransactions()`): its
//! "mentioned in" transaction, the revision's `dateModified`, and its
//! publish task, queued after the object's (`queuePublishing()` of the
//! sub-editors).
//!
//! The references are read as the revision editor reads them
//! (`plan_object_mention()`): revisions the actor can see by monogram or
//! URI and commits by identifier; projects, Herald rules, spaces,
//! repositories and files aren't mentionable, other objects are left to
//! PHP. Texts which attach files are the caller's to refuse.

use phab_conduit::remarkup::{MentionFuture, MentionPlanner, ObjectMentions};
use phab_conduit::{ApiRequest, MethodError};
use phab_core::{Phid, php};
use phab_db::{edges, worker};
use serde_json::json;

use super::{Link, Linked};

/// The planned mention edges of an object, if its texts reference any
/// mentionable object it doesn't mention yet.
pub struct Mentions {
    link: Link,
    /// The publish task data of each target, in order.
    tasks: Vec<String>,
}

pub use phab_conduit::remarkup::MentionOrigin as Origin;

/// `getSourceTypeConstant()` of a serialized content source.
fn via(content_source: &str) -> String {
    serde_json::from_str::<serde_json::Value>(content_source)
        .ok()
        .and_then(|source| source["source"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// `PhabricatorObjectMentionsObjectEdgeType`.
pub const EDGE_TYPE: i64 = edges::OBJECT_MENTIONS_OBJECT;

impl Mentions {
    /// The mentions `texts` (the new values of the object's remarkup
    /// changes) add to `object`, which is new when it has no row yet (its
    /// PHID is the one it will be saved with). `actor` and `content_source`
    /// are the editor's.
    ///
    /// # Errors
    ///
    /// [`MethodError::Unsupported`] for references to objects Rust doesn't
    /// mention and targets whose inverse edit isn't ported.
    pub async fn plan(
        request: &ApiRequest<'_>,
        origin: (&str, &str, &str),
        texts: &[&str],
    ) -> Result<Option<Self>, MethodError> {
        let (object, actor, content_source) = origin;
        let source = Phid::new(object);
        let Some(link) = super::plan_object_mention(request, &source, texts, &[]).await? else {
            return Ok(None);
        };
        let database = &request.context.database;
        let via = via(content_source);
        let mut tasks = Vec::new();
        for target in &link.targets {
            tasks.push(super::link_task(database, target, (actor, &via), &[]).await?);
        }
        Ok(Some(Self { link, tasks }))
    }

    /// The PHIDs of the objects mentioned, in the order of the edges.
    pub fn phids(&self) -> Vec<String> {
        self.link.added.clone()
    }

    /// The edges (`PhabricatorEdgeEditor::save()`), each with its inverse,
    /// numbered in the order of their destinations.
    ///
    /// # Errors
    ///
    /// Database errors.
    pub async fn write_edges(
        &self,
        request: &ApiRequest<'_>,
        object: &str,
        connection: &mut phab_db::sqlx::MySqlConnection,
    ) -> Result<(), MethodError> {
        let database = &request.context.database;
        for (seq, added) in (0..).zip(&self.link.added) {
            let edge = (object, EDGE_TYPE, added.as_str());
            super::insert_edge(database, connection, edge, seq, request.now).await?;
        }
        Ok(())
    }

    /// The inverse edits (`didCommitTransactions()`): each target's
    /// "mentioned in" transaction, and the revisions' `dateModified` (the
    /// audit editor saves commits as they are).
    ///
    /// # Errors
    ///
    /// Database errors.
    pub async fn write_inverse_edits(
        &self,
        request: &ApiRequest<'_>,
        origin: Origin<'_>,
        connection: &mut phab_db::sqlx::MySqlConnection,
    ) -> Result<(), MethodError> {
        let database = &request.context.database;
        let source = php::json_encode(&json!([origin.object]));
        let metadata = php::json_encode(&json!({
            "edge:type": super::inverse_edge_type(EDGE_TYPE)?,
            "core.groupID": origin.group_id,
        }));
        for target in &self.link.targets {
            let phid = target.phid();
            let table = match Phid::new(phid).phid_type() {
                phab_core::PhidType::COMMIT => database.table("audit", "audit_transaction"),
                _ => database.table("differential", "differential_transaction"),
            };
            phab_db::sqlx::query(&format!(
                "INSERT INTO {table} (phid, authorPHID, objectPHID, viewPolicy, editPolicy, \
                 commentPHID, commentVersion, transactionType, oldValue, newValue, \
                 contentSource, metadata, dateCreated, dateModified) VALUES (?, ?, ?, \
                 'public', ?, NULL, 0, 'core:edge', '[]', ?, ?, ?, ?, ?)"
            ))
            .bind(&target.inverse_phid)
            .bind(origin.actor)
            .bind(phid)
            .bind(origin.actor)
            .bind(&source)
            .bind(origin.content_source)
            .bind(&metadata)
            .bind(request.now)
            .bind(request.now)
            .execute(&mut *connection)
            .await?;
            let Linked::Revision { revision, .. } = &target.object else {
                continue;
            };
            phab_db::sqlx::query(&format!(
                "UPDATE {} SET dateModified = ? WHERE id = ?",
                database.table("differential", "differential_revision")
            ))
            .bind(request.now)
            .bind(revision.id)
            .execute(&mut *connection)
            .await?;
        }
        Ok(())
    }

    /// The sub-editors' publish tasks, which follow the object's.
    ///
    /// # Errors
    ///
    /// Database errors.
    pub async fn queue_publishing(
        &self,
        request: &ApiRequest<'_>,
        connection: &mut phab_db::sqlx::MySqlConnection,
    ) -> Result<(), MethodError> {
        let database = &request.context.database;
        for (target, data) in self.link.targets.iter().zip(&self.tasks) {
            let task = worker::Task {
                class: "PhabricatorApplicationTransactionPublishWorker",
                data,
                priority: worker::PRIORITY_ALERTS,
                object_phid: Some(target.phid()),
            };
            worker::schedule_task(connection, database, task, request.now).await?;
        }
        Ok(())
    }
}

impl ObjectMentions for Mentions {
    fn phids(&self) -> Vec<String> {
        Mentions::phids(self)
    }

    fn write_edges<'a>(
        &'a self,
        request: &'a ApiRequest<'a>,
        object: &'a str,
        connection: &'a mut phab_db::sqlx::MySqlConnection,
    ) -> MentionFuture<'a, ()> {
        Box::pin(Mentions::write_edges(self, request, object, connection))
    }

    fn write_inverse_edits<'a>(
        &'a self,
        request: &'a ApiRequest<'a>,
        origin: Origin<'a>,
        connection: &'a mut phab_db::sqlx::MySqlConnection,
    ) -> MentionFuture<'a, ()> {
        Box::pin(Mentions::write_inverse_edits(
            self, request, origin, connection,
        ))
    }

    fn queue_publishing<'a>(
        &'a self,
        request: &'a ApiRequest<'a>,
        connection: &'a mut phab_db::sqlx::MySqlConnection,
    ) -> MentionFuture<'a, ()> {
        Box::pin(Mentions::queue_publishing(self, request, connection))
    }
}

/// The [`MentionPlanner`] of the applications Differential doesn't depend
/// on (projects), which [`crate::register()`] registers.
pub struct Planner;

impl MentionPlanner for Planner {
    fn plan<'a>(
        &'a self,
        request: &'a ApiRequest<'a>,
        origin: (&'a str, &'a str, &'a str),
        texts: &'a [&'a str],
    ) -> MentionFuture<'a, Option<Box<dyn ObjectMentions>>> {
        Box::pin(async move {
            Ok(Mentions::plan(request, origin, texts)
                .await?
                .map(|mentions| Box::new(mentions) as Box<dyn ObjectMentions>))
        })
    }
}
