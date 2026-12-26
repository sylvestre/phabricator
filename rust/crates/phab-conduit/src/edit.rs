//! What the `*.edit` methods of `PhabricatorEditEngine`
//! (`buildConduitResponse()`) share, and the rows
//! `PhabricatorApplicationTransactionEditor` writes for the editors which
//! send no mail, publish no feed story and apply no Herald rules: the
//! transactions, then a `PhabricatorApplicationTransactionPublishWorker`
//! task, which indexes the object when the editor supports search.
//!
//! The methods built on it edit existing objects with transaction types
//! whose values are plain; anything else is [`MethodError::Unsupported`]
//! before anything is written.

use phab_core::{Phid, PhidType, php, random};
use phab_db::editor::{self as db_editor, CONDUIT_SOURCE, TransactionRow};
use phab_db::sqlx::MySqlConnection;
use phab_db::{Database, rows, worker};
use serde_json::{Map, Value, json};

use crate::{ApiRequest, MethodError, pager};

/// One transaction of the `transactions` parameter.
#[derive(Debug, Clone, PartialEq)]
pub struct RawTransaction {
    /// `type`: the edit type.
    pub kind: String,
    /// `value`.
    pub value: Value,
}

/// `getRawConduitTransactions()`: a list of dictionaries with a `type`
/// and a `value`. Anything else gets PHP's exception
/// ([`transactions_error()`]); lists with other keys than a list's
/// (form-encoded calls, maps) and types which are not strings are left
/// to PHP.
pub fn raw_transactions(request: &ApiRequest<'_>) -> Result<Vec<RawTransaction>, MethodError> {
    let value = request.value("transactions");
    if let Some(error) = transactions_error(value) {
        return Err(error);
    }
    let items: Vec<&Value> = match value {
        Some(Value::Array(items)) => items.iter().collect(),
        Some(Value::Object(items)) if items.is_empty() => Vec::new(),
        _ => return Err(MethodError::Unsupported("unusual transaction lists")),
    };
    items
        .into_iter()
        .map(|item| match (item.get("type"), item.get("value")) {
            (Some(Value::String(kind)), Some(value)) if item.is_object() => Ok(RawTransaction {
                kind: kind.clone(),
                value: value.clone(),
            }),
            _ => Err(MethodError::Unsupported("unusual transactions")),
        })
        .collect()
}

/// The exception `getRawConduitTransactions()` raises for the
/// `transactions` parameter `value`, if any: it must be an array (a JSON
/// list or object, PHP's `is_array()`) of arrays with a `type` and a
/// `value` key, each error naming the first item's key which lacks one.
pub fn transactions_error(value: Option<&Value>) -> Option<MethodError> {
    const KEY: &str = "transactions";
    let items: Vec<(String, &Value)> = match value {
        Some(Value::Array(items)) => items
            .iter()
            .enumerate()
            .map(|(key, item)| (key.to_string(), item))
            .collect(),
        Some(Value::Object(items)) => items
            .iter()
            .map(|(key, item)| (key.clone(), item))
            .collect(),
        _ => {
            return Some(pager::core_error(format!(
                "Parameter \"{KEY}\" is not a list of transactions."
            )));
        }
    };
    for (key, item) in items {
        // `array_key_exists()`: a JSON list has integer keys only.
        let has = |name: &str| item.as_object().is_some_and(|map| map.contains_key(name));
        let problem = if !(item.is_object() || item.is_array()) {
            "is not a dictionary."
        } else if !has("type") {
            "is missing a \"type\" field. Each transaction must have a type field."
        } else if !has("value") {
            "is missing a \"value\" field. Each transaction must have a value field."
        } else {
            continue;
        };
        return Some(pager::core_error(format!(
            "Parameter \"{KEY}\" must contain a list of transaction descriptions, but item \
             with key \"{key}\" {problem}"
        )));
    }
    None
}

/// How `newObjectFromIdentifier()` finds the object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Identifier {
    /// An ID, given as an integer or a string of digits.
    Id(i64),
    /// A PHID.
    Phid(String),
}

/// The `objectIdentifier` of an edit, `None` when it is falsy (a new
/// object). Monograms and other names are left to PHP, but for those no
/// object can have ([`names_no_object()`]), answered with PHP's exception.
pub fn identifier(request: &ApiRequest<'_>) -> Result<Option<Identifier>, MethodError> {
    let Some(value) = request
        .value("objectIdentifier")
        .filter(|value| php::is_truthy(value))
    else {
        return Ok(None);
    };
    let identifier = match value {
        Value::Number(number) => number.as_i64().map(Identifier::Id),
        Value::String(text) if text.bytes().all(|byte| byte.is_ascii_digit()) => {
            text.parse().ok().map(Identifier::Id)
        }
        Value::String(text) if has_phid_type(text) => Some(Identifier::Phid(text.clone())),
        Value::String(text) if names_no_object(text) => {
            return Err(pager::core_error(format!(
                "Monogram \"{text}\" does not identify a valid object."
            )));
        }
        _ => None,
    };
    identifier.map(Some).ok_or(MethodError::Unsupported(
        "identifiers other than IDs and PHIDs",
    ))
}

/// Whether `PhabricatorObjectQuery::withNames()` finds nothing for `text`
/// whatever the objects: no PHID type's `canLoadNamedObject()` takes it.
/// The patterns of the installed types need a digit (`D1`, `R2`, `F3`,
/// `H4`, `B5`, `W6`, `E7`, `S8`, `rXYZ1`), start with `#` (projects), `@`
/// (users) or `r` (repositories by callsign), or are hexadecimal (commit
/// hashes). `newObjectFromIdentifier()` raises its "Monogram" exception for
/// the others which are neither IDs nor PHIDs.
pub fn names_no_object(text: &str) -> bool {
    !text.is_empty()
        && !has_phid_type(text)
        && !text.bytes().any(|byte| byte.is_ascii_digit())
        && !text.starts_with(['#', '@', 'r', 'R'])
        && text.bytes().any(|byte| !(b'a'..=b'f').contains(&byte))
}

/// Whether `phid_get_type()` finds a type in `text` (`/^PHID-([^-]{4})-/`):
/// `newObjectFromIdentifier()` loads such identifiers as PHIDs, and the
/// others as monograms.
pub fn has_phid_type(text: &str) -> bool {
    text.strip_prefix("PHID-")
        .map(str::as_bytes)
        .is_some_and(|rest| rest.len() > 4 && rest[4] == b'-' && !rest[..4].contains(&b'-'))
}

/// The exception of `newObjectFromIdentifier()` when no object has the
/// ID or the PHID, quoting the `objectIdentifier` as given.
pub fn missing_object(request: &ApiRequest<'_>, identifier: &Identifier) -> MethodError {
    let text = match request.value("objectIdentifier") {
        Some(Value::String(text)) => text.clone(),
        Some(value) => value.to_string(),
        None => String::new(),
    };
    let what = match identifier {
        Identifier::Id(_) => "ID",
        Identifier::Phid(_) => "PHID",
    };
    pager::core_error(format!("No object exists with {what} \"{text}\"."))
}

/// `getConduitTransactions()`: every transaction must be of one of the
/// engine's edit types, `valid` in the order of its fields.
pub fn check_types(raw: &[RawTransaction], valid: &[&str]) -> Result<(), MethodError> {
    match raw
        .iter()
        .enumerate()
        .find(|(_, xaction)| !valid.contains(&xaction.kind.as_str()))
    {
        Some((key, xaction)) => Err(pager::core_error(format!(
            "Transaction with key \"{key}\" has invalid type \"{}\". This type is not \
             recognized. Valid types are: {}.",
            xaction.kind,
            valid.join(", ")
        ))),
        None => Ok(()),
    }
}

/// Edit forms configured in the web UI may change the fields of a
/// configurable engine.
pub async fn check_configuration(
    request: &ApiRequest<'_>,
    engine_key: &str,
) -> Result<(), MethodError> {
    let database = &request.context.database;
    let sql = format!(
        "SELECT id FROM {} WHERE engineKey = ? LIMIT 1",
        database.table("search", "search_editengineconfiguration")
    );
    if phab_db::sqlx::query(&sql)
        .bind(engine_key)
        .fetch_optional(database.pool())
        .await?
        .is_some()
    {
        return Err(MethodError::Unsupported("configured edit forms"));
    }
    Ok(())
}

/// Refuses to write in shadow calls and on read-only installs, which PHP
/// answers alone.
pub fn require_writes(request: &ApiRequest<'_>) -> Result<(), MethodError> {
    if request.writes == phab_auth::Writes::Allowed {
        Ok(())
    } else {
        Err(MethodError::Unsupported("writes when they are skipped"))
    }
}

/// The acting user: the omnipotent user's edits are left to PHP.
pub fn actor(request: &ApiRequest<'_>) -> Result<String, MethodError> {
    request
        .viewer
        .phid
        .as_ref()
        .map(|phid| phid.as_str().to_owned())
        .ok_or(MethodError::Unsupported("edits by the omnipotent user"))
}

/// The exception of a value its parameter type refuses
/// (`raiseValidationException()`, wrapped by `getConduitTransactions()`).
fn refused(kind: &str, message: &str) -> MethodError {
    pager::core_error(format!(
        "Exception when processing transaction of type \"{kind}\": Error while reading \
         \"value\": {message}"
    ))
}

/// The value of a `string` edit type (`ConduitStringParameterType`) of a
/// transaction of type `kind`.
pub fn string(kind: &str, value: &Value) -> Result<String, MethodError> {
    value
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| refused(kind, "Expected string, got something else."))
}

/// The value of a `bool` edit type (`ConduitBoolParameterType`): booleans,
/// and in form-encoded calls `0`, `1`, `false` and `true` in any case.
pub fn boolean(kind: &str, value: &Value, strictly_typed: bool) -> Result<bool, MethodError> {
    match value {
        Value::Bool(flag) => return Ok(*flag),
        Value::String(text) if !strictly_typed => {
            if !text.is_ascii() {
                return Err(MethodError::Unsupported(
                    "booleans which are not ASCII strings",
                ));
            }
            match text.to_ascii_lowercase().as_str() {
                "0" | "false" => return Ok(false),
                "1" | "true" => return Ok(true),
                _ => {}
            }
        }
        _ => {}
    }
    Err(refused(
        kind,
        "Expected boolean (true or false), got something else.",
    ))
}

/// The value of an `int` edit type (`ConduitIntParameterType`,
/// `parseIntValue()`): integers, and in form-encoded calls strings of
/// digits.
pub fn integer(kind: &str, value: &Value, strictly_typed: bool) -> Result<i64, MethodError> {
    match value {
        // JSON floats, and integers beyond PHP's, decode to floats.
        Value::Number(number) if !number.is_f64() => {
            if let Some(integer) = number.as_i64() {
                return Ok(integer);
            }
        }
        Value::String(text)
            if !strictly_typed && !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) =>
        {
            return text.parse().map_err(|_| refused(kind, "Integer overflow."));
        }
        _ => {}
    }
    Err(refused(kind, "Expected integer, got something else."))
}

/// What the list parameter types of edit types (`list<string>`,
/// `list<phid>`, `list<user>`, `list<project>`: `ConduitListParameterType`
/// and `parseStringList()`) refuse in the value of a transaction of type
/// `kind`: values which are not arrays, arrays whose keys are not a
/// list's (a JSON object, unless its keys are `"0"`, `"1"`... in order,
/// which PHP decodes to a list), and items which are not strings. The
/// strings (PHIDs, names) are the caller's to read.
pub fn list_value(kind: &str, value: &Value) -> Result<Vec<String>, MethodError> {
    let items: Vec<&Value> = match value {
        Value::Array(items) => items.iter().collect(),
        Value::Object(map) => {
            let natural = map
                .keys()
                .enumerate()
                .all(|(index, key)| *key == index.to_string());
            if !natural {
                return Err(refused(kind, "Expected a list, but value is an object."));
            }
            map.values().collect()
        }
        _ => {
            return Err(refused(kind, "Expected a list, but value is not a list."));
        }
    };
    items
        .into_iter()
        .enumerate()
        .map(|(index, item)| {
            item.as_str().map(str::to_owned).ok_or_else(|| {
                pager::core_error(format!(
                    "Exception when processing transaction of type \"{kind}\": Error while \
                     reading \"value[{index}]\": Expected string, got something else."
                ))
            })
        })
        .collect()
}

/// The value of a `list<string>` edit type (`ConduitStringListParameterType`).
pub fn string_list(value: &Value) -> Result<Vec<String>, MethodError> {
    let Value::Array(items) = value else {
        return Err(MethodError::Unsupported("lists which are not lists"));
    };
    items
        .iter()
        .map(|item| item.as_str().map(str::to_owned))
        .collect::<Option<_>>()
        .ok_or(MethodError::Unsupported(
            "lists of values other than strings",
        ))
}

/// At most one transaction of each type: PHP merges or repeats them.
pub fn check_unique(kinds: &[&str]) -> Result<(), MethodError> {
    for (index, kind) in kinds.iter().enumerate() {
        if kinds[..index].contains(kind) {
            return Err(MethodError::Unsupported("several transactions of one type"));
        }
    }
    Ok(())
}

/// `PhabricatorApplicationTransactionValidationException` of these
/// errors, in order.
pub fn validation_error(errors: &[String]) -> MethodError {
    let mut message = "Validation errors:".to_owned();
    for error in errors {
        message.push_str("\n  - ");
        message.push_str(error);
    }
    pager::core_error(message)
}

/// The messages of a [`validation_error()`], in order; `None` for other
/// errors.
pub fn validation_messages(error: &MethodError) -> Option<Vec<String>> {
    let MethodError::Conduit {
        info: Some(info), ..
    } = error
    else {
        return None;
    };
    let rest = info.strip_prefix("Validation errors:")?;
    let messages: Vec<String> = rest.split("\n  - ").skip(1).map(str::to_owned).collect();
    (!messages.is_empty() && rest.starts_with("\n  - ")).then_some(messages)
}

/// The `PhabricatorPolicyException` of `rejectObject()` or
/// `requireApplicationCapability()`, which Conduit answers with its
/// message: `[<denied>: <object>] (<capability>) <rejection> // <details>`,
/// "Access Denied" with `phabricator.serious-business`, the details (the
/// policy's explanation, then the object's special rules) joined by
/// spaces. `capability` is `getCapabilityName()` and
/// `describeCapabilityRejection()`.
pub fn policy_exception(
    config: &phab_core::Config,
    object_name: &str,
    (capability_name, rejection): (&str, &str),
    details: &[&str],
) -> MethodError {
    let denied = if config.truthy("phabricator.serious-business") {
        "Access Denied"
    } else {
        "You Shall Not Pass"
    };
    let details: Vec<&str> = details
        .iter()
        .copied()
        .filter(|detail| !detail.is_empty())
        .collect();
    pager::core_error(format!(
        "[{denied}: {object_name}] ({capability_name}) {rejection} // {}",
        details.join(" ")
    ))
}

/// `getPolicyExplanation()` and `getOpaquePolicyExplanation()` of the
/// global policies, which say the same; `None` for the others.
pub fn global_policy_explanation(policy: &str) -> Option<&'static str> {
    Some(match policy {
        "public" => {
            "This object is public and can be viewed by anyone, even if they do not have an \
             account on this server."
        }
        "users" => "Logged in users can take this action.",
        "admin" => "Administrators can take this action.",
        "no-one" => "By default, no one can take this action.",
        _ => return None,
    })
}

/// `PhabricatorPolicy::getOpaquePolicyExplanation()` of a policy, for an
/// object the viewer can't see: the global policies, users, projects and
/// custom policies; `None` for the others (and for unknown users).
pub async fn opaque_policy_explanation(
    database: &phab_db::Database,
    policy: &str,
) -> Result<Option<String>, MethodError> {
    if let Some(explanation) = global_policy_explanation(policy) {
        return Ok(Some(explanation.to_owned()));
    }
    Ok(if policy.starts_with("PHID-USER-") {
        let users =
            phab_auth::user::load_users_by_phid(database, &[phab_core::Phid::new(policy)]).await?;
        users.first().map(|user| {
            let full_name = if user.real_name.is_empty() {
                user.user_name.clone()
            } else {
                format!("{} ({})", user.user_name, user.real_name)
            };
            format!("{full_name} can take this action.")
        })
    } else if policy.starts_with("PHID-PROJ-") {
        Some(
            "Members of a particular project can take this action. (You can not see this \
             object, so the name of this project is restricted.)"
                .to_owned(),
        )
    } else if policy.starts_with("PHID-PLCY-") {
        Some("This object has a custom policy controlling who can take this action.".to_owned())
    } else {
        None
    })
}

/// `isEmptyTextTransaction()`: whether the field is empty once the
/// transactions apply (the last one wins).
pub fn is_empty_text(current: Option<&str>, new_values: &[&str]) -> bool {
    new_values
        .last()
        .copied()
        .or(current)
        .is_none_or(str::is_empty)
}

/// A transaction with an effect, with its values as the editor stores
/// them.
#[derive(Debug, Clone, PartialEq)]
pub struct Planned {
    /// The transaction PHID.
    pub phid: String,
    /// `transactionType`.
    pub kind: String,
    /// The old value.
    pub old: Value,
    /// The new value.
    pub new: Value,
    /// The metadata the edit type sets, before `core.groupID`.
    pub metadata: Map<String, Value>,
}

impl Planned {
    /// A transaction of an object of `object_type` without metadata.
    pub fn new(object_type: PhidType, kind: &str, (old, new): (Value, Value)) -> Self {
        Self {
            phid: Phid::generate(PhidType::TRANSACTION, Some(object_type)).into_string(),
            kind: kind.to_owned(),
            old,
            new,
            metadata: Map::new(),
        }
    }

    /// Whether it has an effect (`getTransactionHasEffect()`: `$old !==
    /// $new`).
    pub fn has_effect(&self) -> bool {
        self.old != self.new
    }
}

/// What an edit writes around the object's own rows.
#[derive(Debug, Clone)]
pub struct Publication {
    /// The acting user.
    pub actor: String,
    /// The edited object.
    pub object: String,
    /// The transactions, in order.
    pub transactions: Vec<Planned>,
    /// `getTransactionGroupID()`.
    pub group_id: String,
    /// `loadXHeraldRulesHeader()`.
    pub herald_header: Option<String>,
    /// The serialized content source of the transactions: Conduit's,
    /// unless the edit comes from a web form.
    pub content_source: &'static str,
    /// Whether the edit created the object (`getIsNewObject()`).
    pub is_new_object: bool,
}

impl Publication {
    /// The publication of `transactions` on `object`, reading its saved
    /// Herald header.
    pub async fn new(
        database: &Database,
        actor: String,
        object: String,
        transactions: Vec<Planned>,
    ) -> Result<Self, MethodError> {
        let sql = format!(
            "SELECT header FROM {} WHERE phid = ?",
            database.table("herald", "herald_savedheader")
        );
        let herald_header = phab_db::sqlx::query(&sql)
            .bind(&object)
            .fetch_optional(database.pool())
            .await?
            .map(|row| rows::text(&row, "header"))
            .transpose()?;
        Ok(Self {
            actor,
            object,
            transactions,
            group_id: random::random_characters(32),
            herald_header,
            content_source: CONDUIT_SOURCE,
            is_new_object: false,
        })
    }

    /// The transaction PHIDs.
    pub fn transaction_phids(&self) -> Vec<String> {
        self.transactions
            .iter()
            .map(|planned| planned.phid.clone())
            .collect()
    }

    /// Writes the transactions in `table` (like `database.table("dashboard",
    /// "dashboard_paneltransaction")`).
    pub async fn write_transactions(
        &self,
        connection: &mut MySqlConnection,
        table: &str,
        now: i64,
    ) -> Result<(), MethodError> {
        for planned in &self.transactions {
            let mut metadata = planned.metadata.clone();
            metadata.insert("core.groupID".to_owned(), json!(self.group_id));
            let (old, new, metadata) = (
                php::json_encode(&planned.old),
                php::json_encode(&planned.new),
                php::json_encode(&Value::Object(metadata)),
            );
            let row = TransactionRow {
                phid: &planned.phid,
                author: &self.actor,
                object: &self.object,
                kind: &planned.kind,
                old: &old,
                new: &new,
                metadata: &metadata,
                content_source: self.content_source,
            };
            db_editor::insert_transaction(connection, table, row, now).await?;
        }
        Ok(())
    }

    /// The `PhabricatorApplicationTransactionPublishWorker` task of an
    /// editor which sends no mail and publishes no feed story.
    pub async fn schedule(
        &self,
        connection: &mut MySqlConnection,
        database: &Database,
        now: i64,
    ) -> Result<(), MethodError> {
        let data = php::json_encode(&json!({
            "objectPHID": self.object,
            "actorPHID": self.actor,
            "xactionPHIDs": self.transaction_phids(),
            "state": {
                "parentMessageID": null,
                "isNewObject": self.is_new_object,
                "heraldEmailPHIDs": [],
                "heraldForcedEmailPHIDs": [],
                "heraldHeader": self.herald_header,
                "mailToPHIDs": [],
                "mailCCPHIDs": [],
                "feedNotifyPHIDs": [],
                "feedRelatedPHIDs": [],
                "feedShouldPublish": false,
                "mailShouldSend": false,
                "mustEncrypt": [],
                "mailStamps": [],
                "mailUnexpandablePHIDs": [],
                "mailMutedPHIDs": [],
                "webhookMap": [],
                "silent": null,
                "sendHistory": false,
                "excludeMailRecipientPHIDs": [],
                "custom": [],
                "custom.encoding": [],
            },
        }));
        let task = worker::Task {
            class: "PhabricatorApplicationTransactionPublishWorker",
            data: &data,
            priority: worker::PRIORITY_ALERTS,
            object_phid: Some(&self.object),
        };
        worker::schedule_task(connection, database, task, now).await?;
        Ok(())
    }

    /// `buildConduitResponse()`'s answer.
    pub fn response(&self, id: i64) -> Value {
        json!({
            "object": {"id": id, "phid": self.object},
            "transactions": self
                .transactions
                .iter()
                .map(|planned| json!({"phid": planned.phid}))
                .collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(error: Option<MethodError>) -> Option<String> {
        match error {
            Some(MethodError::Conduit { code, info }) => {
                assert_eq!(code, "ERR-CONDUIT-CORE");
                info
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn reads_list_values_like_php() {
        let prefix = "Exception when processing transaction of type \"subscribers.add\": Error \
                      while reading";
        let read = |value: Value| list_value("subscribers.add", &value);
        assert_eq!(
            info(read(json!("PHID-USER-x")).err()).unwrap(),
            format!("{prefix} \"value\": Expected a list, but value is not a list.")
        );
        assert_eq!(
            info(read(json!(null)).err()).unwrap(),
            format!("{prefix} \"value\": Expected a list, but value is not a list.")
        );
        assert_eq!(
            info(read(json!({"a": "b"})).err()).unwrap(),
            format!("{prefix} \"value\": Expected a list, but value is an object.")
        );
        assert_eq!(
            info(read(json!({"1": "b", "0": "a"})).err()).unwrap(),
            format!("{prefix} \"value\": Expected a list, but value is an object.")
        );
        assert_eq!(
            info(read(json!(["a", 1])).err()).unwrap(),
            format!("{prefix} \"value[1]\": Expected string, got something else.")
        );
        assert_eq!(read(json!({"0": "a", "1": "b"})).unwrap(), ["a", "b"]);
        assert_eq!(read(json!({})).unwrap(), Vec::<String>::new());
        assert_eq!(read(json!(["x"])).unwrap(), ["x"]);
    }

    #[test]
    fn refuses_transaction_lists_like_php() {
        let prefix = "Parameter \"transactions\" must contain a list of transaction \
                      descriptions, but item with key";
        assert_eq!(
            info(transactions_error(None)).unwrap(),
            "Parameter \"transactions\" is not a list of transactions."
        );
        assert!(transactions_error(Some(&json!("x"))).is_some());
        assert!(transactions_error(Some(&json!([]))).is_none());
        assert!(transactions_error(Some(&json!({}))).is_none());
        assert!(transactions_error(Some(&json!([{"type": null, "value": null}]))).is_none());
        assert_eq!(
            info(transactions_error(Some(
                &json!({"type": "comment", "value": "x"})
            )))
            .unwrap(),
            format!("{prefix} \"type\" is not a dictionary.")
        );
        assert_eq!(
            info(transactions_error(Some(
                &json!([{"type": "a", "value": 1}, ["a"]])
            )))
            .unwrap(),
            format!(
                "{prefix} \"1\" is missing a \"type\" field. Each transaction must have a \
                 type field."
            )
        );
        assert_eq!(
            info(transactions_error(Some(&json!({"k": {"type": "a"}})))).unwrap(),
            format!(
                "{prefix} \"k\" is missing a \"value\" field. Each transaction must have a \
                 value field."
            )
        );
    }

    #[test]
    fn finds_empty_text_like_php() {
        assert!(is_empty_text(None, &[]));
        assert!(is_empty_text(Some(""), &[]));
        assert!(!is_empty_text(Some("x"), &[]));
        assert!(is_empty_text(Some("x"), &["y", ""]));
        assert!(!is_empty_text(Some(""), &["y"]));
    }

    #[test]
    fn lists_validation_errors() {
        assert_eq!(
            validation_error(&["A.".to_owned(), "B.".to_owned()]),
            pager::core_error("Validation errors:\n  - A.\n  - B.".to_owned())
        );
    }

    #[test]
    fn reads_validation_errors_back() {
        let error = validation_error(&["A.".to_owned(), "B.".to_owned()]);
        assert_eq!(
            validation_messages(&error),
            Some(vec!["A.".to_owned(), "B.".to_owned()])
        );
        assert_eq!(
            validation_messages(&pager::core_error("Other.".to_owned())),
            None
        );
        assert_eq!(validation_messages(&MethodError::Unsupported("x")), None);
    }

    #[test]
    fn words_policy_exceptions_like_php() {
        let mut config = phab_core::Config::default();
        let rejection = (
            "Can Disable Users",
            "You do not have permission to disable or enable users.",
        );
        let admin = global_policy_explanation("admin").unwrap_or_default();
        assert_eq!(
            policy_exception(&config, "People", rejection, &[admin, ""]),
            pager::core_error(
                "[You Shall Not Pass: People] (Can Disable Users) You do not have permission \
                 to disable or enable users. // Administrators can take this action."
                    .to_owned()
            )
        );
        config.push_layer(
            "test",
            [("phabricator.serious-business".to_owned(), json!(true))]
                .into_iter()
                .collect(),
        );
        assert_eq!(
            policy_exception(&config, "bob", ("Can Edit", "No."), &[]),
            pager::core_error("[Access Denied: bob] (Can Edit) No. // ".to_owned())
        );
        assert_eq!(global_policy_explanation("PHID-PROJ-x"), None);
    }

    #[test]
    fn finds_phid_types_like_php() {
        assert!(has_phid_type("PHID-DSHP-abc"));
        assert!(has_phid_type("PHID-XACT-DREV-abc"));
        assert!(has_phid_type("PHID-ABCD-"));
        assert!(!has_phid_type("PHID-ABC-x"));
        assert!(!has_phid_type("PHID-ABCD"));
        assert!(!has_phid_type("PHID-AB-D-x"));
        assert!(!has_phid_type("D12"));
    }

    #[test]
    fn knows_names_no_object_has() {
        assert!(names_no_object("PHID-X-y"));
        assert!(names_no_object("nope"));
        for named in [
            "",
            "#tag",
            "@bob",
            "rABC",
            "R",
            "D1",
            "PHID-USER-x",
            "abcdef",
            "B 2",
        ] {
            assert!(!names_no_object(named), "{named}");
        }
    }

    #[test]
    fn refuses_unknown_types() {
        let raw = |kind: &str| RawTransaction {
            kind: kind.to_owned(),
            value: Value::Null,
        };
        assert!(check_types(&[raw("mfa")], &["mfa"]).is_ok());
        assert_eq!(
            check_types(&[raw("mfa"), raw("name")], &["a", "mfa"]),
            Err(pager::core_error(
                "Transaction with key \"1\" has invalid type \"name\". This type is not \
                 recognized. Valid types are: a, mfa."
                    .to_owned()
            ))
        );
    }

    #[test]
    fn reads_integers_like_php() {
        assert_eq!(integer("n", &serde_json::json!(3), true), Ok(3));
        assert_eq!(integer("n", &serde_json::json!(-3), true), Ok(-3));
        assert_eq!(integer("n", &serde_json::json!("007"), false), Ok(7));
        let refused = |message: &str| {
            Err(pager::core_error(format!(
                "Exception when processing transaction of type \"n\": Error while reading \
                 \"value\": {message}"
            )))
        };
        let expected = refused("Expected integer, got something else.");
        for value in [
            serde_json::json!("3"),
            serde_json::json!(3.0),
            serde_json::json!(true),
            Value::Null,
            serde_json::json!(9_223_372_036_854_775_808_u64),
        ] {
            assert_eq!(integer("n", &value, true), expected, "{value}");
        }
        assert_eq!(integer("n", &serde_json::json!("-3"), false), expected);
        assert_eq!(integer("n", &serde_json::json!(""), false), expected);
        assert_eq!(
            integer("n", &serde_json::json!("99999999999999999999"), false),
            refused("Integer overflow.")
        );
    }

    #[test]
    fn finds_repeated_types() {
        assert!(check_unique(&["name", "text"]).is_ok());
        assert!(check_unique(&["name", "text", "name"]).is_err());
    }
}
