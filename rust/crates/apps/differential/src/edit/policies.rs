//! The `view` and `edit` transactions (`core:view-policy`,
//! `core:edit-policy`), as the edit form's policy fields make them and
//! `differential.revision.edit` takes them.
//!
//! PHP requires `CAN_EDIT` for them, and `validatePolicyTransaction()`
//! refuses a policy which would take the capability away from the actor
//! (`requireCapabilityWithForcedPolicy()`: the revision with the new policy,
//! its author's automatic capabilities included). A new view policy
//! scrambles the secrets of the files attached to the revision whose own
//! policy is neither public nor "All Users" (`scrambleFileSecrets()`).
//!
//! Ported: global policies, users, projects and custom policies
//! (`PHID-PLCY`) which exist. Left to PHP: object policies (`obj.*`),
//! "public" where the install doesn't allow it, policies which don't exist,
//! changes which take the capability away (PHP's validation error), new
//! view policies of revisions with files to scramble, and edits which also
//! change the subscribers or reviewers (PHP checks the policy with the new
//! lists as hints to the rules).

use phab_conduit::{ApiRequest, MethodError};
use phab_core::{Phid, PhidType, php};
use phab_db::rows;
use serde_json::Value;

use super::{Facts, NO_EFFECT, Wanted};
use crate::storage::{self, Revision};

/// The capability a policy transaction sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    View,
    Edit,
}

impl Kind {
    /// The Conduit edit type.
    pub(super) fn of_conduit_key(key: &str) -> Option<Self> {
        match key {
            "view" => Some(Self::View),
            "edit" => Some(Self::Edit),
            _ => None,
        }
    }

    /// The transaction type.
    pub(super) fn transaction_type(self) -> &'static str {
        match self {
            Self::View => "core:view-policy",
            Self::Edit => "core:edit-policy",
        }
    }
}

/// A planned policy transaction: its PHID, the old and the new policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Planned {
    pub(super) kind: Kind,
    pub(super) phid: String,
    pub(super) old: String,
    pub(super) new: String,
    /// Whether the policy takes the capability away from the actor, which
    /// PHP refuses: only planned when the editor reports it.
    pub(super) excludes: bool,
}

/// The policy of a transaction, as PHP reads a Conduit value.
pub(super) fn parse(value: &Value) -> Result<String, MethodError> {
    match value {
        Value::String(policy) if !policy.is_empty() => Ok(policy.clone()),
        _ => Err(MethodError::Unsupported("unusual policies")),
    }
}

/// Whether `policy` is one Rust checks as PHP does.
async fn check_known(request: &ApiRequest<'_>, policy: &str) -> Result<(), MethodError> {
    let config = &request.context.config;
    match policy {
        "users" | "admin" | "no-one" => return Ok(()),
        "public" if config.allow_public() => return Ok(()),
        _ => {}
    }
    let phid = Phid::new(policy);
    let (database, table, column) = match phid.phid_type() {
        PhidType::USER => ("user", "user", "phid"),
        PhidType::PROJECT => ("project", "project", "phid"),
        PhidType::POLICY => ("policy", "policy", "phid"),
        _ => return Err(MethodError::Unsupported("policies not ported")),
    };
    let database_handle = &request.context.database;
    let sql = format!(
        "SELECT {column} FROM {} WHERE {column} = ?",
        database_handle.table(database, table)
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(policy)
        .fetch_optional(database_handle.pool())
        .await?;
    if found.is_none() {
        return Err(MethodError::Unsupported("policies which don't exist"));
    }
    Ok(())
}

/// Whether the revision has attached files whose secrets a new view policy
/// scrambles.
async fn has_files_to_scramble(
    request: &ApiRequest<'_>,
    revision: &Revision,
) -> Result<bool, MethodError> {
    let database = &request.context.database;
    let sql = format!(
        "SELECT file.viewPolicy FROM {} attachment JOIN {} file ON file.phid = \
         attachment.filePHID WHERE attachment.objectPHID = ?",
        database.table("file", "file_attachment"),
        database.table("file", "file")
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(revision.phid.as_str())
        .fetch_all(database.pool())
        .await?;
    for row in &found {
        let policy = rows::text(row, "viewPolicy")?;
        if policy != "public" && policy != "users" {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Plans the policy transactions of `wanted` and sets the new policies on
/// `revision`; those without effect are dropped when the editor continues
/// on no effect.
pub(super) async fn plan(
    request: &ApiRequest<'_>,
    wanted: &Wanted,
    (revision, facts): (&mut Revision, &Facts),
) -> Result<Vec<Planned>, MethodError> {
    if wanted.policies.is_empty() {
        return Ok(Vec::new());
    }
    if wanted.reviewers.is_some() || wanted.subscribers.is_some() {
        return Err(MethodError::Unsupported(
            "policy changes with subscriber or reviewer changes",
        ));
    }
    if !super::can_edit(request, revision).await? {
        // PHP raises a policy exception.
        return Err(MethodError::Unsupported("edits the actor may not make"));
    }
    let mut planned = Vec::new();
    for (kind, new) in &wanted.policies {
        let old = match kind {
            Kind::View => &revision.view_policy,
            Kind::Edit => &revision.edit_policy,
        };
        if old == new {
            if wanted.continues {
                continue;
            }
            return Err(MethodError::Unsupported(NO_EFFECT));
        }
        check_known(request, new).await?;
        let mut forced = revision.clone();
        let context = request.context;
        let keeps = match kind {
            Kind::View => {
                forced.view_policy.clone_from(new);
                let reviewers: Vec<String> = facts
                    .reviewers
                    .iter()
                    .map(|reviewer| reviewer.reviewer.clone())
                    .collect();
                storage::visible_after_edit(
                    &context.database,
                    &context.config,
                    &request.viewer,
                    (&forced, &facts.subscribers, &reviewers),
                    request.now,
                )
                .await
            }
            Kind::Edit => {
                forced.edit_policy.clone_from(new);
                storage::can_edit(
                    &context.database,
                    &context.config,
                    &request.viewer,
                    &forced,
                    request.now,
                )
                .await
            }
        }
        .map_err(MethodError::internal)?;
        if !keeps && !wanted.reports_excluded {
            return Err(MethodError::Unsupported("policies which exclude the actor"));
        }
        if *kind == Kind::View && has_files_to_scramble(request, revision).await? {
            return Err(MethodError::Unsupported(
                "view policy changes scrambling file secrets",
            ));
        }
        planned.push(Planned {
            kind: *kind,
            phid: super::transaction_phid(),
            old: old.clone(),
            new: new.clone(),
            excludes: !keeps,
        });
    }
    for edit in &planned {
        match edit.kind {
            Kind::View => revision.view_policy.clone_from(&edit.new),
            Kind::Edit => revision.edit_policy.clone_from(&edit.new),
        }
    }
    Ok(planned)
}

/// The transaction of the `kind` policy, if planned.
pub(super) async fn write(
    request: &ApiRequest<'_>,
    plan: &super::Plan,
    kind: Kind,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    let metadata = super::group_metadata(plan, serde_json::json!({}));
    for edit in plan
        .actions
        .policies
        .iter()
        .filter(|edit| edit.kind == kind)
    {
        let (old, new) = (
            php::json_encode(&Value::String(edit.old.clone())),
            php::json_encode(&Value::String(edit.new.clone())),
        );
        let row = (
            edit.phid.as_str(),
            kind.transaction_type(),
            &*old,
            &*new,
            &*metadata,
        );
        super::insert_transaction(request, plan, connection, row).await?;
    }
    Ok(())
}
