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
//! (`PHID-PLCY`) which exist. Policies which grant no one the capability
//! (users, projects or custom policies which don't exist, object policies
//! whose rule doesn't exist) are reported as excluding the actor
//! when the editor reports those, unless the actor is the author. Left to
//! PHP: the object policies whose rule exists, "public" where
//! the install doesn't allow it, other policies which don't exist,
//! changes which take the capability away (PHP's validation error), new
//! view policies of revisions with files to scramble, edits which also
//! change the reviewers (PHP checks the policy with the old ones), and
//! edit policies which may read the subscribers in edits which change
//! them (PHP checks them with the new ones as hints to the rules).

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
    /// Whether the transaction creates the revision: its old value is
    /// null (`getTransactionOldValue()` of a new object).
    pub(super) creates: bool,
    /// Whether the edit form's field kept the value it started with
    /// (`setIsDefaultTransaction()`, `core.default`).
    pub(super) is_default: bool,
}

/// The policy of a transaction, as PHP reads a Conduit value.
pub(super) fn parse(value: &Value) -> Result<String, MethodError> {
    match value {
        Value::String(policy) if !policy.is_empty() => Ok(policy.clone()),
        _ => Err(MethodError::Unsupported("unusual policies")),
    }
}

/// The object policies whose rules exist (`getObjectPolicyKey()`), of
/// Phabricator's applications and Mozilla's extensions.
const OBJECT_POLICIES: [&str; 5] = [
    "obj.calendar.event.host",
    "obj.calendar.event.invitees",
    "obj.differential.reviewers",
    "obj.project.members",
    "obj.subscriptions.subscribers",
];

/// Whether `policy` is an object policy whose rule doesn't exist, which
/// `checkObjectPolicy()` rejects and no handle describes.
pub fn is_unknown_object_policy(policy: &str) -> bool {
    policy.starts_with("obj.") && !OBJECT_POLICIES.contains(&policy)
}

/// Whether `policy` is one Rust checks as PHP does (`Ok(true)`), or one
/// which grants no one the capability (`Ok(false)`): a user, project or
/// custom policy which doesn't exist, or an object policy whose rule
/// doesn't exist, which
/// `PhabricatorPolicyFilter` rejects for everyone but those with the
/// automatic capability.
async fn check_known(request: &ApiRequest<'_>, policy: &str) -> Result<bool, MethodError> {
    let config = &request.context.config;
    match policy {
        "users" | "admin" | "no-one" => return Ok(true),
        "public" if config.allow_public() => return Ok(true),
        _ => {}
    }
    if policy.starts_with("obj.") {
        if is_unknown_object_policy(policy) {
            return Ok(false);
        }
        return Err(MethodError::Unsupported("policies not ported"));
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
    Ok(found.is_some())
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

/// PHP checks the new policies with the new subscribers as the
/// subscribers rule's hint (`adjustObjectForPolicyChecks()`), which
/// `facts` has once the lists are planned, but with the reviewers the
/// revision had. The edit capability is checked against the stored
/// subscribers, so the policies which may read them are left to PHP, as
/// are reviewer changes.
fn check_lists(wanted: &Wanted) -> Result<(), MethodError> {
    let reads_subscribers =
        |policy: &str| policy.starts_with("PHID-PLCY-") || policy.starts_with("obj.");
    if wanted.reviewers.is_some()
        || (wanted.subscribers.is_some()
            && wanted
                .policies
                .iter()
                .any(|(kind, new)| *kind == Kind::Edit && reads_subscribers(new)))
    {
        return Err(MethodError::Unsupported(
            "policy changes with subscriber or reviewer changes",
        ));
    }
    Ok(())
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
    check_lists(wanted)?;
    if !super::can_edit(request, revision).await? {
        // PHP raises a policy exception.
        return Err(MethodError::Unsupported("edits the actor may not make"));
    }
    // A new revision: its policies are set from null, the author (the
    // actor) keeps every capability (`hasAutomaticCapability()`), and the
    // edit form marks the policies its hidden or unchanged fields keep.
    if revision.id == 0 {
        return plan_creation(request, wanted, revision).await;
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
        let context = request.context;
        if !check_known(request, new).await? {
            // Only the author keeps the capability, and PHP then saves
            // the policy: left to PHP.
            let actor = request.viewer.phid.as_ref();
            if actor.is_none() || actor == revision.author_phid.as_ref() {
                return Err(MethodError::Unsupported("policies which don't exist"));
            }
            if !wanted.reports_excluded {
                return Err(MethodError::Unsupported("policies which exclude the actor"));
            }
            planned.push(Planned {
                kind: *kind,
                phid: super::transaction_phid(),
                old: old.clone(),
                new: new.clone(),
                excludes: true,
                creates: false,
                is_default: false,
            });
            continue;
        }
        let mut forced = revision.clone();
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
            creates: false,
            is_default: false,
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

/// The policy transactions of a new revision. Policies which don't exist
/// are left to PHP; a new revision has no files to scramble.
async fn plan_creation(
    request: &ApiRequest<'_>,
    wanted: &Wanted,
    revision: &mut Revision,
) -> Result<Vec<Planned>, MethodError> {
    let mut planned = Vec::new();
    for (kind, new) in &wanted.policies {
        if !check_known(request, new).await? {
            return Err(MethodError::Unsupported("policies which don't exist"));
        }
        // `initializeNewRevision()`'s policy is the field's first value.
        let initial = match kind {
            Kind::View => &revision.view_policy,
            Kind::Edit => &revision.edit_policy,
        };
        planned.push(Planned {
            kind: *kind,
            phid: super::transaction_phid(),
            old: String::new(),
            new: new.clone(),
            excludes: false,
            creates: true,
            is_default: wanted.from_web && initial == new,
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
    for edit in plan
        .actions
        .policies
        .iter()
        .filter(|edit| edit.kind == kind)
    {
        let metadata = super::group_metadata(
            plan,
            if edit.is_default {
                serde_json::json!({"core.default": true})
            } else {
                serde_json::json!({})
            },
        );
        let old = if edit.creates {
            "null".to_owned()
        } else {
            php::json_encode(&Value::String(edit.old.clone()))
        };
        let new = php::json_encode(&Value::String(edit.new.clone()));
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
