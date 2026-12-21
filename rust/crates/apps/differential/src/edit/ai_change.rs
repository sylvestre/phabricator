//! Mozilla's AI change transactions (Bug 2091563): requesting an approval
//! (`DifferentialRevisionAIChangeRequestTransaction`, `ai-change.request`,
//! which Lando sends after uploading an AI's change as the active diff),
//! and approving it (`DifferentialRevisionAIChangeApproveTransaction`,
//! `ai-change.approve`, the "Approve AI Change" comment action, whose value
//! is the ID of the diff approved).
//!
//! Both are validated as PHP does. What PHP refuses (an unknown key or
//! kind, a text too long, a diff which isn't the active one or a base diff
//! of another revision; approving as a bot, on a closed revision, a change
//! which isn't pending or another diff than the pending one) is refused
//! with PHP's validation error when the Conduit call has no other
//! transaction than a comment, so that no other transaction type adds its
//! errors to the list; otherwise it is left to PHP, and so are approvals
//! of the forms whose value isn't an integer, and a request sent with a
//! diff update (`DifferentialAIChangeEditorExtension`). A Conduit approval
//! whose value isn't an integer gets the exception of its parameter type.
//! A request replaces the revision's `mozilla.ai-change` property, and any
//! approval with it; an approval records its approver and time there. Both
//! need `CAN_EDIT`, as modular transactions do (`getRequiredCapabilities()`).

use phab_conduit::{ApiRequest, MethodError, edit};
use phab_core::php;
use phab_db::rows;
use serde_json::{Map, Value, json};

use super::{Facts, Plan};
use crate::ai_change::{self as state, AiChange, Status};
use crate::storage::Revision;

/// `DifferentialRevisionAIChangeRequestTransaction::TRANSACTIONTYPE`.
const REQUEST_TYPE: &str = "mozilla.ai-change.request";

/// `DifferentialRevisionAIChangeApproveTransaction::TRANSACTIONTYPE`.
const APPROVE_TYPE: &str = "mozilla.ai-change.approve";

/// An AI change transaction of the call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Wanted {
    /// `ai-change.request`, whose Conduit type takes any value.
    Request(Value),
    /// `ai-change.approve`: the diff ID (`ConduitIntParameterType`).
    Approve(i64),
    /// The comment form's approval without a ticked box (`null`), which
    /// PHP refuses once the action validates.
    Unticked,
    /// An approval whose value Conduit's parameter type refuses: PHP's
    /// exception (`getConduitTransactions()`), which comes once the
    /// revision is loaded.
    Unreadable(MethodError),
}

/// The transaction of `kind`, once its Conduit parameter type reads
/// `value`: an approval needs an integer (`ConduitIntParameterType`, read
/// as `typing` says for a Conduit call, [`Wanted::Unreadable`] otherwise).
/// A form's approval is an integer, or `null` without a ticked box
/// ([`Wanted::Unticked`]); its other values are left to PHP.
pub(super) fn parse(
    kind: &str,
    value: &Value,
    typing: Option<bool>,
) -> Result<Wanted, MethodError> {
    if kind == "ai-change.request" {
        return Ok(Wanted::Request(value.clone()));
    }
    match typing {
        Some(strictly_typed) => Ok(match edit::integer(kind, value, strictly_typed) {
            Ok(diff_id) => Wanted::Approve(diff_id),
            Err(error) => Wanted::Unreadable(error),
        }),
        None if value.is_null() => Ok(Wanted::Unticked),
        None => value
            .as_i64()
            .filter(|_| !value.is_f64())
            .map(Wanted::Approve)
            .ok_or(MethodError::Unsupported("AI change approvals PHP refuses")),
    }
}

/// Raises the exception of an [`Wanted::Unreadable`] approval: PHP reads
/// the values once the revision is loaded, before anything else. New
/// revisions with an AI change are left to PHP.
pub(super) fn check_readable(wanted: Option<&Wanted>, is_new: bool) -> Result<(), MethodError> {
    match wanted {
        Some(Wanted::Unreadable(_)) if is_new => {
            Err(MethodError::Unsupported("creations not ported"))
        }
        Some(Wanted::Unreadable(error)) => Err(error.clone()),
        _ => Ok(()),
    }
}

/// The keys a request may have, in PHP's order (`$known_keys`).
const REQUEST_KEYS: &[&str] = &[
    state::KEY_KIND,
    state::KEY_CHANGE_DIFF_ID,
    state::KEY_BASE_DIFF_ID,
    state::KEY_SUMMARY,
    state::KEY_CONFIDENCE,
    state::KEY_DETAILS,
];

/// The byte limits of the texts (`getTextLimits()`; the summary's is
/// 32768 since Bug 2098372), and how `PhutilNumber` writes them.
const TEXT_LIMITS: &[(&str, usize, &str)] = &[
    (state::KEY_SUMMARY, 32768, "32,768"),
    (state::KEY_CONFIDENCE, 64, "64"),
    (state::KEY_DETAILS, 32768, "32,768"),
];

/// The message of PHP's validation error for a transaction it refuses.
type Refusal = String;

/// A value as `pht()` writes it with `%s`: strings as they are, numbers
/// in PHP's form.
fn php_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => php::json_encode(other),
    }
}

/// The planned transaction.
pub(super) struct Planned {
    pub(super) phid: String,
    kind: &'static str,
    /// `generateNewValue()`.
    new: Value,
}

/// `isDiffID()`: a positive integer, or a string of digits (form-encoded
/// calls), as its value.
fn diff_id(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(number) => number.as_i64().filter(|id| *id > 0),
        Value::String(text) if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) => {
            // (int) saturates; such IDs match no diff anyway.
            Some(text.parse().unwrap_or(i64::MAX)).filter(|id| *id > 0)
        }
        _ => None,
    }
}

/// A diff as `DifferentialDiffQuery` loads it for the omnipotent viewer:
/// its ID, PHID and revision ID.
async fn load_diff(
    request: &ApiRequest<'_>,
    (phid, id): (Option<&str>, Option<i64>),
) -> Result<Option<(i64, String, Option<i64>)>, MethodError> {
    let database = &request.context.database;
    let column = if phid.is_some() { "phid" } else { "id" };
    let sql = format!(
        "SELECT id, phid, revisionID FROM {} WHERE {column} = ?",
        database.table("differential", "differential_diff")
    );
    let query = phab_db::sqlx::query(&sql);
    let query = match (phid, id) {
        (Some(phid), _) => query.bind(phid.to_owned()),
        (None, Some(id)) => query.bind(id),
        (None, None) => return Ok(None),
    };
    let Some(row) = query.fetch_optional(database.pool()).await? else {
        return Ok(None);
    };
    let revision_id = rows::opt_int(&row, "revisionID")?;
    // The query drops diffs whose revision doesn't load.
    if let Some(revision_id) = revision_id {
        let sql = format!(
            "SELECT 1 FROM {} WHERE id = ?",
            database.table("differential", "differential_revision")
        );
        if phab_db::sqlx::query(&sql)
            .bind(revision_id)
            .fetch_optional(database.pool())
            .await?
            .is_none()
        {
            return Ok(None);
        }
    }
    Ok(Some((
        rows::int(&row, "id")?,
        rows::text(&row, "phid")?,
        revision_id,
    )))
}

/// Validates the transaction and plans it, with the property its internal
/// effect sets.
pub(super) async fn plan(
    request: &ApiRequest<'_>,
    (revision, facts): (&Revision, &Facts),
    wanted: &Wanted,
    (actor, explains): (&str, bool),
) -> Result<(Planned, (String, Value)), MethodError> {
    let refuse = |message: Refusal, reason: &'static str| {
        if explains {
            edit::validation_error(&[message])
        } else {
            MethodError::Unsupported(reason)
        }
    };
    let (kind, new, data) = match wanted {
        Wanted::Request(value) => {
            let new = plan_request(request, revision, value)
                .await?
                .map_err(|message| refuse(message, "AI change requests PHP refuses"))?;
            let data = request_data(&new, actor, request.now);
            (REQUEST_TYPE, Value::Object(new), data)
        }
        Wanted::Approve(_) | Wanted::Unticked => {
            let diff_id = match wanted {
                Wanted::Approve(diff_id) => Some(*diff_id),
                _ => None,
            };
            let data = plan_approval(request, (revision, facts), diff_id, actor)
                .await?
                .map_err(|message| refuse(message, "AI change approvals PHP refuses"))?;
            (APPROVE_TYPE, json!(diff_id), data)
        }
        Wanted::Unreadable(error) => return Err(error.clone()),
    };
    if !super::can_edit(request, revision).await? {
        return Err(MethodError::Unsupported("edits the actor may not make"));
    }
    let planned = Planned {
        phid: super::transaction_phid(),
        kind,
        new,
    };
    Ok((planned, (state::PROPERTY.to_owned(), Value::Object(data))))
}

/// The first part of `validateRequest()`, which reads the value alone: a
/// map (a JSON list is a PHP array too, keyed by position) of known keys,
/// a known kind and texts within their limits.
fn check_request(value: &Value) -> Result<Map<String, Value>, Refusal> {
    let value: Map<String, Value> = match value {
        Value::Object(value) => value.clone(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, item)| (index.to_string(), item.clone()))
            .collect(),
        _ => return Err("An AI change request must be a map.".to_owned()),
    };
    let unknown: Vec<&str> = value
        .keys()
        .map(String::as_str)
        .filter(|key| !REQUEST_KEYS.contains(key))
        .collect();
    if !unknown.is_empty() {
        return Err(format!(
            "An AI change request has unknown keys: {}. Valid keys are: {}.",
            unknown.join(", "),
            REQUEST_KEYS.join(", ")
        ));
    }
    let kind = value.get(state::KEY_KIND);
    if !state::KINDS
        .iter()
        .any(|(known, _)| kind.and_then(Value::as_str) == Some(*known))
    {
        let kinds: Vec<&str> = state::KINDS.iter().map(|(known, _)| *known).collect();
        return Err(format!(
            "\"{}\" must be one of: {}.",
            state::KEY_KIND,
            kinds.join(", ")
        ));
    }
    for (key, limit, written) in TEXT_LIMITS {
        match value.get(*key) {
            None | Some(Value::Null) => {}
            Some(Value::String(text)) if text.len() <= *limit => {}
            Some(Value::String(_)) => {
                return Err(format!("\"{key}\" must be at most {written} bytes long."));
            }
            Some(_) => return Err(format!("\"{key}\" must be a string.")),
        }
    }
    Ok(value)
}

/// `validateRequest()` then `generateNewValue()`: the new value of a
/// request PHP accepts on `revision`, or the message of PHP's refusal.
pub(super) async fn plan_request(
    request: &ApiRequest<'_>,
    revision: &Revision,
    value: &Value,
) -> Result<Result<Map<String, Value>, Refusal>, MethodError> {
    let value = match check_request(value) {
        Ok(value) => value,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let change_value = value.get(state::KEY_CHANGE_DIFF_ID);
    let Some(change_id) = diff_id(change_value) else {
        return Ok(Err(format!(
            "\"{}\" must be the ID of the diff holding the AI change.",
            state::KEY_CHANGE_DIFF_ID
        )));
    };
    let active_phid = revision
        .active_diff_phid
        .as_ref()
        .map(phab_core::Phid::as_str);
    let active = match active_phid {
        Some(phid) => load_diff(request, (Some(phid), None)).await?,
        None => None,
    };
    let Some((active_id, active_phid, _)) = active.filter(|(id, ..)| *id == change_id) else {
        return Ok(Err(format!(
            "Diff {} is not the active diff of this revision. Request the approval after \
             uploading the AI change, and before any other update.",
            change_value.map(php_text).unwrap_or_default()
        )));
    };
    let base_id = match value.get(state::KEY_BASE_DIFF_ID) {
        None | Some(Value::Null) => None,
        Some(base) => {
            let Some(base_id) = diff_id(Some(base)) else {
                return Ok(Err(format!(
                    "\"{}\" must be the ID of the diff to compare the change with.",
                    state::KEY_BASE_DIFF_ID
                )));
            };
            let on_revision = load_diff(request, (None, Some(base_id)))
                .await?
                .is_some_and(|(_, _, revision_id)| revision_id == Some(revision.id));
            if !on_revision {
                return Ok(Err(format!(
                    "Diff {} does not belong to this revision.",
                    php_text(base)
                )));
            }
            if base_id == change_id {
                return Ok(Err(format!(
                    "\"{}\" and \"{}\" must be different diffs.",
                    state::KEY_BASE_DIFF_ID,
                    state::KEY_CHANGE_DIFF_ID
                )));
            }
            Some(base_id)
        }
    };
    let text = |key: &str| value.get(key).cloned().unwrap_or(Value::Null);
    let mut new = Map::new();
    new.insert(state::KEY_KIND.to_owned(), text(state::KEY_KIND));
    new.insert(state::KEY_CHANGE_DIFF_ID.to_owned(), json!(active_id));
    new.insert(state::KEY_CHANGE_DIFF_PHID.to_owned(), json!(active_phid));
    new.insert(state::KEY_BASE_DIFF_ID.to_owned(), json!(base_id));
    for key in [
        state::KEY_SUMMARY,
        state::KEY_CONFIDENCE,
        state::KEY_DETAILS,
    ] {
        new.insert(key.to_owned(), text(key));
    }
    Ok(Ok(new))
}

/// `writeRequest()`: the property the request stores, replacing any
/// earlier request and its approval.
fn request_data(new: &Map<String, Value>, actor: &str, now: i64) -> Map<String, Value> {
    let mut data = new.clone();
    data.insert(state::KEY_REQUESTER_PHID.to_owned(), json!(actor));
    data.insert(state::KEY_REQUEST_EPOCH.to_owned(), json!(now));
    data.insert(state::KEY_APPROVER_PHID.to_owned(), Value::Null);
    data.insert(state::KEY_APPROVAL_EPOCH.to_owned(), Value::Null);
    data
}

/// `validateAction()` and `validateTransactions()` of an approval of
/// `diff_id` (`None`: unticked), then `writeApproval()`: the property with
/// its approver, or the message of PHP's refusal.
async fn plan_approval(
    request: &ApiRequest<'_>,
    (revision, facts): (&Revision, &Facts),
    diff_id: Option<i64>,
    actor: &str,
) -> Result<Result<Map<String, Value>, Refusal>, MethodError> {
    if request.viewer.is_omnipotent || request.viewer.phid.is_none() {
        return Err(MethodError::Unsupported("AI change approvals by daemons"));
    }
    // Bots can't approve a tool's change.
    let database = &request.context.database;
    let sql = format!(
        "SELECT isSystemAgent, isMailingList FROM {} WHERE phid = ?",
        database.table("user", "user")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(actor)
        .fetch_optional(database.pool())
        .await?
        .ok_or(MethodError::Unsupported(
            "AI change approvals by unknown users",
        ))?;
    if rows::flag(&row, "isSystemAgent")? || rows::flag(&row, "isMailingList")? {
        return Ok(Err("Bots can not approve an AI change.".to_owned()));
    }
    if revision.is_closed() {
        return Ok(Err(
            "This revision is closed, so its AI change can no longer be approved.".to_owned(),
        ));
    }
    let properties = facts
        .properties
        .as_ref()
        .ok_or(MethodError::Unsupported("unusual revision properties"))?;
    let change = AiChange::from_properties(&Value::Object(properties.clone()))?;
    let active = revision
        .active_diff_phid
        .as_ref()
        .map(phab_core::Phid::as_str);
    let refusal = match change.status(active) {
        Status::Pending => None,
        Status::Approved => Some("The AI change in this revision has already been approved."),
        Status::Lapsed => Some(
            "This revision has been updated since the AI change, so it no longer needs an \
             approval.",
        ),
        Status::None => Some("This revision has no AI change to approve."),
    };
    if let Some(refusal) = refusal {
        return Ok(Err(refusal.to_owned()));
    }
    // `$value !== (int)$diff_id`.
    let stored = change.get(state::KEY_CHANGE_DIFF_ID);
    let pending = match stored {
        Some(Value::Number(number)) if number.is_i64() => number.as_i64(),
        _ => None,
    };
    let Some(diff_id) = diff_id else {
        return Ok(Err(format!(
            "Tick \"I checked the AI change in Diff {}\" to approve it.",
            stored.map(php_text).unwrap_or_default()
        )));
    };
    if pending != Some(diff_id) {
        return Ok(Err(format!(
            "The pending AI change is in diff {}. Reload the revision and check that change \
             before approving it.",
            stored.map(php_text).unwrap_or_default()
        )));
    }
    let mut data = change.into_data();
    data.insert(state::KEY_APPROVER_PHID.to_owned(), json!(actor));
    data.insert(state::KEY_APPROVAL_EPOCH.to_owned(), json!(request.now));
    Ok(Ok(data))
}

/// The property of an approval applied after a request of the same edit:
/// the request's, with the approval's approver and time (`writeApproval()`
/// on the data `writeRequest()` set).
pub(super) fn approved(requested: &Value, approval: &Value) -> Value {
    let mut data = requested.clone();
    if let (Value::Object(data), Value::Object(approval)) = (&mut data, approval) {
        for key in [state::KEY_APPROVER_PHID, state::KEY_APPROVAL_EPOCH] {
            data.insert(
                key.to_owned(),
                approval.get(key).cloned().unwrap_or(Value::Null),
            );
        }
    }
    data
}

/// The transaction: `null` to the new value.
pub(super) async fn write(
    request: &ApiRequest<'_>,
    plan: &Plan,
    planned: &Planned,
    metadata: &str,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    let new = php::json_encode(&planned.new);
    let row = (planned.phid.as_str(), planned.kind, "null", &*new, metadata);
    super::insert_transaction(request, plan, connection, row).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approvals_take_integers() {
        for typing in [Some(true), None] {
            assert_eq!(
                parse("ai-change.approve", &json!(3), typing),
                Ok(Wanted::Approve(3))
            );
            for value in [
                json!(true),
                json!(null),
                json!("3"),
                json!(3.0),
                json!(["3"]),
            ] {
                assert!(
                    !matches!(
                        parse("ai-change.approve", &value, typing),
                        Ok(Wanted::Approve(_))
                    ),
                    "{value}"
                );
            }
        }
        // Conduit's parameter type explains; form-encoded calls send strings.
        assert_eq!(
            parse("ai-change.approve", &json!(true), Some(true)),
            Ok(Wanted::Unreadable(phab_conduit::pager::core_error(
                "Exception when processing transaction of type \"ai-change.approve\": Error \
                 while reading \"value\": Expected integer, got something else."
                    .to_owned()
            )))
        );
        assert_eq!(
            parse("ai-change.approve", &json!("3"), Some(false)),
            Ok(Wanted::Approve(3))
        );
        assert_eq!(
            parse("ai-change.approve", &json!(null), None),
            Ok(Wanted::Unticked)
        );
        assert_eq!(
            parse("ai-change.approve", &json!(true), None),
            Err(MethodError::Unsupported("AI change approvals PHP refuses"))
        );
        assert_eq!(
            parse("ai-change.request", &json!("yes"), Some(true)),
            Ok(Wanted::Request(json!("yes")))
        );
    }

    #[test]
    fn diff_ids_follow_php() {
        assert_eq!(diff_id(Some(&json!(3))), Some(3));
        assert_eq!(diff_id(Some(&json!("3"))), Some(3));
        assert_eq!(diff_id(Some(&json!("007"))), Some(7));
        assert_eq!(diff_id(Some(&json!(0))), None);
        assert_eq!(diff_id(Some(&json!("0"))), None);
        assert_eq!(diff_id(Some(&json!(-1))), None);
        assert_eq!(diff_id(Some(&json!(3.0))), None);
        assert_eq!(diff_id(Some(&json!("3a"))), None);
        assert_eq!(diff_id(Some(&json!(""))), None);
        assert_eq!(diff_id(Some(&json!(true))), None);
        assert_eq!(diff_id(None), None);
    }
}
