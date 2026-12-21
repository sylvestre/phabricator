//! The `core:inlinestate` transaction (`newInlineStateTransaction()`):
//! inline comments marked "Done" (or not) in a draft get the state for
//! good when the actor comments, updates the diff or adds an inline
//! comment, whichever comes first (`expandTransaction()`); the comment form
//! adds it after its actions (`newAutomaticInlineTransactions()`).
//!
//! The comments are the inline comments of the revision in the `draft` or
//! `undraft` state which the actor may publish: their own unpublished
//! drafts with text, and, when the actor is the revision's author, the
//! published ones. They become `done` and `undone`
//! (`applyBuiltinExternalTransaction()`), as they were before the edit's
//! inline comments are saved.
//!
//! Mozilla's `inline.done` transactions (`DifferentialInlineDoneEditType`)
//! mark published inline comments of the revision "Done" or not, whoever
//! the actor who can edit it is. They expand the pending states too (the
//! first of them may be the trigger), and are merged with them into one
//! transaction (`mergeInlineStateTransactions()`) in which they win. The
//! comments already in their new state are dropped, the others sorted by
//! PHID (`removeUnchangedInlineStates()`), which applies to the pending
//! states alone too; without any left, the transaction has no effect.
//!
//! Left to PHP: comments with an unusual policy, drafts of the actor
//! which have a versioned draft (their text may be the draft's), and the
//! `inline.done` values PHP refuses.

use std::collections::BTreeMap;

use phab_conduit::{ApiRequest, MethodError};
use phab_core::php;
use phab_db::rows;
use serde_json::{Map, Value, json};

use super::Plan;
use crate::storage::Revision;

/// An `inline.done` transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Done {
    /// The published inline comment.
    phid: String,
    /// Whether it becomes "Done".
    done: bool,
}

/// PHP's exception of an `inline.done` value, as `getConduitTransactions()`
/// wraps it.
pub(super) fn refusal(message: &str) -> MethodError {
    phab_conduit::pager::core_error(format!(
        "Exception when processing transaction of type \"inline.done\": {message}"
    ))
}

/// The keys of an `inline.done` value.
const KEYS: &[&str] = &["commentPHID", "done"];

/// `getTransactionValueFromConduit()` without the read of the comment: a
/// dictionary of a `commentPHID` and a boolean `done`, or a string
/// `ConduitBoolParameterType` reads as one. PHP refuses the others: their
/// exception is the inner `Err`, as is the `TypeError` of a `done` which
/// `phutil_utf8_strtolower()` can't take (a list).
pub(super) fn parse_done(value: &Value) -> Result<Result<Done, MethodError>, MethodError> {
    let Some(map) = super::inlines::dictionary(value) else {
        return Ok(Err(refusal("Inline done value must be a dictionary.")));
    };
    if let Some(unknown) = super::inlines::unknown_keys(&map, KEYS) {
        return Ok(Err(refusal(&format!(
            "Inline done value has unknown keys: {unknown}. Valid keys are: {}.",
            KEYS.join(", ")
        ))));
    }
    let phid = match map.get("commentPHID") {
        Some(Value::String(phid)) if !phid.is_empty() => phid.clone(),
        _ => {
            return Ok(Err(refusal(
                "Inline done value must have a \"commentPHID\" string.",
            )));
        }
    };
    let done = match map.get("done") {
        None => {
            return Ok(Err(refusal(
                "Inline done value must have a boolean \"done\".",
            )));
        }
        Some(Value::Bool(done)) => *done,
        Some(Value::String(text)) if matches!(text.to_lowercase().as_str(), "1" | "true") => true,
        Some(Value::String(text)) if matches!(text.to_lowercase().as_str(), "0" | "false") => false,
        // `phutil_utf8_strtolower()` of the non-strict boolean type: PHP's
        // `TypeError`, which no transaction exception wraps.
        Some(Value::Array(_) | Value::Object(_)) => {
            return Ok(Err(MethodError::Conduit {
                code: "TypeError".to_owned(),
                info: Some(
                    "mb_convert_case(): Argument #1 ($string) must be of type string, array \
                     given"
                        .to_owned(),
                ),
            }));
        }
        Some(_) => {
            return Ok(Err(refusal(
                "Error while reading \"done\": Expected boolean (true or false), got something \
                 else.",
            )));
        }
    };
    Ok(Ok(Done { phid, done }))
}

/// The published inline comment of `revision` an `inline.done` names, or
/// PHP's exception when there is none.
pub(super) async fn check_done(
    request: &ApiRequest<'_>,
    revision: &Revision,
    done: &Done,
) -> Result<(), MethodError> {
    match find_published(request, revision, &done.phid).await? {
        Some(_) => Ok(()),
        None => Err(refusal(&format!(
            "Inline done \"commentPHID\" (\"{}\") is not a published inline comment on this \
             revision.",
            done.phid
        ))),
    }
}

/// What the edit asks of the inline states.
pub(super) struct Wanted<'a> {
    /// The `inline.done` transactions, in the request's order.
    pub(super) explicit: &'a [Done],
    /// Whether the first of them expanded the pending states, which then
    /// merge into it rather than the other way round.
    pub(super) explicit_first: bool,
}

/// A comment whose state changes: its state before (`null` for one never
/// marked), after, and its author (`inline.details`).
type State = (Value, &'static str, String);

/// The planned transaction.
pub(super) struct Planned {
    pub(super) phid: String,
    /// The comments which change, sorted by PHID.
    states: BTreeMap<String, State>,
    /// The `inline.explicit` metadata, and whether it comes before
    /// `inline.details`; none for pending states alone.
    explicit: Option<(bool, bool)>,
}

/// `PhabricatorTransactions::getInlineStateMap()`.
fn new_state(state: &str) -> &'static str {
    if state == "draft" { "done" } else { "undone" }
}

/// A published inline comment of the revision an `inline.done` names
/// (`DifferentialDiffInlineCommentQuery`): its author and state.
async fn load_published(
    request: &ApiRequest<'_>,
    revision: &Revision,
    phid: &str,
) -> Result<(String, Option<String>), MethodError> {
    // "... is not a published inline comment on this revision."
    find_published(request, revision, phid)
        .await?
        .ok_or(MethodError::Unsupported("inline.done values PHP refuses"))
}

/// [`load_published()`], `None` without the comment.
async fn find_published(
    request: &ApiRequest<'_>,
    revision: &Revision,
    phid: &str,
) -> Result<Option<(String, Option<String>)>, MethodError> {
    let database = &request.context.database;
    let sql = format!(
        "SELECT authorPHID, viewPolicy, fixedState FROM {} WHERE changesetID IS NOT NULL AND \
         revisionPHID = ? AND phid = ? AND transactionPHID IS NOT NULL",
        database.table("differential", "differential_transaction_comment")
    );
    let Some(row) = phab_db::sqlx::query(&sql)
        .bind(revision.phid.as_str())
        .bind(phid)
        .fetch_optional(database.pool())
        .await?
    else {
        return Ok(None);
    };
    if rows::text(&row, "viewPolicy")? != "public" {
        return Err(MethodError::Unsupported(
            "inline comments with unusual policies",
        ));
    }
    Ok(Some((
        rows::text(&row, "authorPHID")?,
        rows::opt_text(&row, "fixedState")?,
    )))
}

/// The transaction, if any inline comment changes state.
pub(super) async fn plan(
    request: &ApiRequest<'_>,
    revision: &Revision,
    actor: &str,
    wanted: &Wanted<'_>,
) -> Result<Option<Planned>, MethodError> {
    // The explicit states, read when the edit is planned; PHP reads them
    // again under the revision's lock (`refreshInlineStateOldValue()`).
    let mut explicit = Vec::new();
    for done in wanted.explicit {
        let (author, state) = load_published(request, revision, &done.phid).await?;
        explicit.push((done, author, state));
    }
    let pending = plan_pending(request, revision, actor).await?;
    let explicit_metadata = match (explicit.is_empty(), pending.is_empty()) {
        (true, _) => None,
        (false, true) => Some((true, true)),
        (false, false) => Some((false, wanted.explicit_first)),
    };
    // The old states are the pending ones, the same as the explicit ones
    // read at the same time; the new ones are the explicit ones, the last
    // of each comment.
    let mut states: BTreeMap<String, State> = pending
        .into_iter()
        .map(|(phid, state, author)| {
            let new = new_state(&state);
            (phid, (json!(state), new, author))
        })
        .collect();
    for (done, author, state) in explicit {
        let new = if done.done { "done" } else { "undone" };
        states
            .entry(done.phid.clone())
            .and_modify(|entry| entry.1 = new)
            .or_insert((state.map_or(Value::Null, Value::String), new, author));
    }
    // An inline comment never marked is "Not Done".
    states.retain(|_, (old, new, _)| old.as_str().unwrap_or("undone") != *new);
    if states.is_empty() {
        return Ok(None);
    }
    Ok(Some(Planned {
        phid: super::transaction_phid(),
        states,
        explicit: explicit_metadata,
    }))
}

/// Whether `newInlineStateTransaction()` makes a transaction: the actor
/// has inline comments with pending states, whether or not they change.
pub(super) async fn has_pending(
    request: &ApiRequest<'_>,
    revision: &Revision,
    actor: &str,
) -> Result<bool, MethodError> {
    Ok(!plan_pending(request, revision, actor).await?.is_empty())
}

/// The pending states `newInlineStateTransaction()` publishes: each
/// comment, its state and its author.
async fn plan_pending(
    request: &ApiRequest<'_>,
    revision: &Revision,
    actor: &str,
) -> Result<Vec<(String, String, String)>, MethodError> {
    let database = &request.context.database;
    let is_author = revision
        .author_phid
        .as_ref()
        .is_some_and(|author| author.as_str() == actor);
    let published = if is_author {
        "transactionPHID IS NOT NULL OR "
    } else {
        ""
    };
    let sql = format!(
        "SELECT phid, authorPHID, viewPolicy, fixedState, transactionPHID, content, attributes \
         FROM {} WHERE changesetID IS NOT NULL AND revisionPHID = ? AND fixedState IN \
         ('draft', 'undraft') AND ({published}(authorPHID = ? AND isDeleted = 0 AND \
         transactionPHID IS NULL)) ORDER BY id DESC",
        database.table("differential", "differential_transaction_comment")
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(revision.phid.as_str())
        .bind(actor)
        .fetch_all(database.pool())
        .await?;
    let mut pending = Vec::new();
    for row in &found {
        if rows::text(row, "viewPolicy")? != "public" {
            return Err(MethodError::Unsupported(
                "inline comments with unusual policies",
            ));
        }
        let phid = rows::text(row, "phid")?;
        if rows::opt_text(row, "transactionPHID")?.is_none() {
            if super::inlines::has_versioned_draft(request, &phid, actor).await? {
                return Err(MethodError::Unsupported("inline comments being edited"));
            }
            // isVoidComment(): a draft without text isn't publishable.
            if is_void(
                &rows::text(row, "content")?,
                &rows::text(row, "attributes")?,
            )? {
                continue;
            }
        }
        pending.push((
            phid,
            rows::text(row, "fixedState")?,
            rows::text(row, "authorPHID")?,
        ));
    }
    Ok(pending)
}

/// Whether a draft has no text and no suggestion.
fn is_void(content: &str, attributes: &str) -> Result<bool, MethodError> {
    if !content.is_empty() {
        return Ok(false);
    }
    let attributes: Value = serde_json::from_str(attributes)
        .map_err(|_| MethodError::Unsupported("unusual inline comment attributes"))?;
    let suggestion = match attributes.get("inline.state") {
        Some(Value::Object(state)) if state.get("hasSuggestion").is_some_and(php::is_truthy) => {
            match state.get("suggestionText") {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(text)) => text.clone(),
                Some(_) => {
                    return Err(MethodError::Unsupported(
                        "unusual inline comment attributes",
                    ));
                }
            }
        }
        _ => String::new(),
    };
    Ok(suggestion.is_empty())
}

/// The transaction, then the comments' new states.
pub(super) async fn write(
    request: &ApiRequest<'_>,
    plan: &Plan,
    planned: &Planned,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    let states = &planned.states;
    let old: Map<String, Value> = states
        .iter()
        .map(|(phid, (old, ..))| (phid.clone(), old.clone()))
        .collect();
    let new: Map<String, Value> = states
        .iter()
        .map(|(phid, (_, new, _))| (phid.clone(), json!(new)))
        .collect();
    let details: Map<String, Value> = states
        .iter()
        .map(|(phid, (.., author))| (phid.clone(), json!({"authorPHID": author})))
        .collect();
    let details = Value::Object(details);
    let entries = match planned.explicit {
        None => json!({"inline.details": details}),
        Some((explicit, true)) => json!({"inline.explicit": explicit, "inline.details": details}),
        Some((explicit, false)) => json!({"inline.details": details, "inline.explicit": explicit}),
    };
    let metadata = super::group_metadata(plan, entries);
    let (old, new_value) = (
        php::json_encode(&Value::Object(old)),
        php::json_encode(&Value::Object(new)),
    );
    let row = (
        planned.phid.as_str(),
        "core:inlinestate",
        &*old,
        &*new_value,
        &*metadata,
    );
    super::insert_transaction(request, plan, connection, row).await?;
    let table = request
        .context
        .database
        .table("differential", "differential_transaction_comment");
    for (phid, (_, state, _)) in states {
        phab_db::sqlx::query(&format!("UPDATE {table} SET fixedState = ? WHERE phid = ?"))
            .bind(*state)
            .bind(phid)
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_states_like_php() {
        assert_eq!(new_state("draft"), "done");
        assert_eq!(new_state("undraft"), "undone");
    }

    #[test]
    fn parses_inline_done_like_php() {
        let done = |value: Value| match parse_done(&value) {
            Ok(Ok(done)) => Some(done.done),
            _ => None,
        };
        let phid = "PHID-XCMT-1";
        assert_eq!(done(json!({"commentPHID": phid, "done": true})), Some(true));
        // Form-encoded calls send strings, which non-strict parsing reads.
        assert_eq!(
            done(json!({"commentPHID": phid, "done": "false"})),
            Some(false)
        );
        assert_eq!(
            done(json!({"commentPHID": phid, "done": "TRUE"})),
            Some(true)
        );
        assert_eq!(done(json!({"commentPHID": phid, "done": "0"})), Some(false));
        let expected = "Error while reading \"done\": Expected boolean (true or false), got \
                        something else.";
        let comment = "Inline done value must have a \"commentPHID\" string.";
        let dictionary = "Inline done value must be a dictionary.";
        for (value, message) in [
            (json!({"commentPHID": phid, "done": "yes"}), expected),
            (json!({"commentPHID": phid, "done": 1}), expected),
            (json!({"commentPHID": phid, "done": null}), expected),
            (
                json!({"commentPHID": phid}),
                "Inline done value must have a boolean \"done\".",
            ),
            (
                json!({"commentPHID": phid, "done": true, "x": 1}),
                "Inline done value has unknown keys: x. Valid keys are: commentPHID, done.",
            ),
            (json!({"commentPHID": "", "done": true}), comment),
            (json!({"commentPHID": 1, "done": true}), comment),
            (json!({"done": true}), comment),
            (json!([]), comment),
            (json!([phid]), dictionary),
            (json!(true), dictionary),
        ] {
            assert_eq!(parse_done(&value), Ok(Err(refusal(message))), "{value}");
        }
        assert_eq!(
            parse_done(&json!({"commentPHID": phid, "done": [true]})),
            Ok(Err(MethodError::Conduit {
                code: "TypeError".to_owned(),
                info: Some(
                    "mb_convert_case(): Argument #1 ($string) must be of type string, array \
                     given"
                        .to_owned()
                ),
            }))
        );
    }

    #[test]
    fn finds_void_drafts() {
        assert!(is_void("", "[]").unwrap());
        assert!(!is_void("Text", "[]").unwrap());
        let suggestion = r#"{"inline.state":{"hasSuggestion":true,"suggestionText":"x"}}"#;
        assert!(!is_void("", suggestion).unwrap());
        let empty = r#"{"inline.state":{"hasSuggestion":true,"suggestionText":""}}"#;
        assert!(is_void("", empty).unwrap());
    }
}
