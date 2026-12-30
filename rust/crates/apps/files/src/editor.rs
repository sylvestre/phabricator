//! `PhabricatorFileEditor`: what the Files web forms write (deleting a
//! file, renaming it, its alternate text, its view policy), and the
//! actor's subscription (the curtain's action), with a web content
//! source. Muting a file is no edit PHP's editor accepts (`core:edge` is
//! not one of its types: it throws).
//!
//! An edit is planned first: the file as the editor reloads it, and the
//! old and new values of its transactions. Then one MySQL transaction
//! writes the rows PHP does, in its order:
//!
//! - for `file:delete`, the `FileDeletionWorker` task its
//!   `applyInternalEffects()` schedules;
//! - the file row (`PhabricatorFile::save()`: Lisk saves every column; the
//!   changed ones are written, and `metadata` as PHP encodes it again);
//! - the transactions;
//! - the subscriber edges, with their inverses;
//! - the `PhabricatorApplicationTransactionPublishWorker` task, whose mail
//!   (to the actor and the author, cc'ing the subscribers), feed story
//!   and search indexing PHP's daemons do.
//!
//! Files have no Herald adapter. Left to PHP ([`EditError::Unsupported`]):
//! files with a saved Herald header, metadata PHP wouldn't encode back the
//! same (floats), edits by viewers without a PHID, and subscriptions
//! without effect.

use phab_core::{Phid, PhidType, php, random};
use phab_db::editor::{self as db_editor, TransactionRow, WEB_SOURCE};
use phab_db::{Database, DbError, edges, rows, worker};
use serde_json::{Value, json};

/// `PhabricatorWorker::PRIORITY_BULK`.
const PRIORITY_BULK: i64 = 3000;

/// The longest name the `name` column (`sort255`) holds, in bytes.
const NAME_LIMIT: usize = 255;

/// Why an edit isn't written.
#[derive(Debug, thiserror::Error)]
pub enum EditError {
    /// The database failed.
    #[error(transparent)]
    Db(#[from] DbError),
    /// PHP's validation errors, which its form shows.
    #[error("invalid: {0:?}")]
    Invalid(Vec<String>),
    /// The edit needs code which is not ported.
    #[error("not ported: {0}")]
    Unsupported(&'static str),
}

impl From<phab_db::sqlx::Error> for EditError {
    fn from(error: phab_db::sqlx::Error) -> Self {
        Self::Db(error.into())
    }
}

/// One transaction of an edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// `file:delete`, set to `true`.
    Delete,
    /// `file:name`.
    Name(String),
    /// `file:alt`: the custom alternate text, `None` to remove it.
    AltText(Option<String>),
    /// `core:view-policy`: the new view policy, which the caller checked.
    ViewPolicy(String),
    /// `core:subscribers`: the actor subscribes (`true`, `'+'`) or
    /// unsubscribes (`'-'`), as `PhabricatorSubscriptionsEditController`
    /// edits.
    Subscribe(bool),
    /// `core:subscribers` of the edit form: the `+` and `-` operations
    /// `PhabricatorPHIDListEditField::getValueForTransaction()` makes of the
    /// form's tokens against their initial value (the PHIDs added, in the
    /// form's order, and those removed). The caller checked the PHIDs.
    Subscribers {
        /// `+`.
        add: Vec<String>,
        /// `-`.
        remove: Vec<String>,
    },
}

impl Change {
    fn kind(&self) -> &'static str {
        match self {
            Self::Delete => "file:delete",
            Self::Name(_) => "file:name",
            Self::AltText(_) => "file:alt",
            Self::ViewPolicy(_) => "core:view-policy",
            Self::Subscribe(_) | Self::Subscribers { .. } => "core:subscribers",
        }
    }
}

/// The file as the editor reloads it.
#[derive(Debug, Clone)]
struct Row {
    id: i64,
    phid: String,
    /// `NULL` stays `NULL` unless renamed.
    name: Option<String>,
    author: Option<String>,
    view_policy: String,
    metadata: serde_json::Map<String, Value>,
}

async fn load_row(database: &Database, phid: &Phid) -> Result<Option<Row>, EditError> {
    let sql = format!(
        "SELECT id, phid, name, authorPHID, viewPolicy, metadata FROM {} WHERE phid = ?",
        database.table("file", "file"),
    );
    let Some(row) = phab_db::sqlx::query(&sql)
        .bind(phid.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?
    else {
        return Ok(None);
    };
    let metadata = match php::round_trip(&rows::json(&row, "metadata").unwrap_or(Value::Null)) {
        Value::Object(map) => map,
        // `[]`, or what PHP would read as no metadata.
        _ => serde_json::Map::new(),
    };
    if contains_float(&Value::Object(metadata.clone())) {
        return Err(EditError::Unsupported("file metadata with floats"));
    }
    Ok(Some(Row {
        id: rows::int(&row, "id")?,
        phid: rows::text(&row, "phid")?,
        name: rows::opt_text(&row, "name")?,
        author: rows::opt_text(&row, "authorPHID")?,
        view_policy: rows::text(&row, "viewPolicy")?,
        metadata,
    }))
}

fn contains_float(value: &Value) -> bool {
    match value {
        Value::Number(number) => number.is_f64(),
        Value::Array(items) => items.iter().any(contains_float),
        Value::Object(map) => map.values().any(contains_float),
        _ => false,
    }
}

/// A planned transaction.
#[derive(Debug, Clone)]
struct Planned {
    phid: String,
    kind: &'static str,
    old: Value,
    new: Value,
}

/// An edit ready to be written.
#[derive(Debug, Clone)]
pub struct Plan {
    file: Row,
    actor: String,
    transactions: Vec<Planned>,
    deleted: bool,
    group_id: String,
    /// The subscribers once the edit is written, newest first.
    subscribers: Vec<String>,
    /// The users who muted the file, newest first.
    muted: Vec<String>,
    /// The subscribers the edit adds and removes.
    subscriptions: (Vec<String>, Vec<String>),
    /// The subscribers before the edit (`buildOldRecipientLists()`).
    old_subscribers: Vec<String>,
}

impl Plan {
    /// The transactions' PHIDs, in order.
    pub fn transaction_phids(&self) -> Vec<String> {
        self.transactions
            .iter()
            .map(|planned| planned.phid.clone())
            .collect()
    }
}

/// The error of an empty name (`newRequiredError()`, whose short message
/// is "Required").
pub const NAME_REQUIRED: &str = "Files must have a name.";

/// `validateTransactions()` of `file:name`.
fn validate_name(current: &str, names: &[&str]) -> Vec<String> {
    let mut errors = Vec::new();
    // `isEmptyTextTransaction()`: the last value, or the current one.
    let last = names.last().copied().unwrap_or(current);
    if last.is_empty() {
        errors.push(NAME_REQUIRED.to_owned());
    }
    for name in names {
        if name.len() > NAME_LIMIT {
            errors.push(format!(
                "File names must not be longer than {NAME_LIMIT} character(s)."
            ));
        }
    }
    errors
}

/// The destinations of the file's edges of a type, newest first.
async fn destinations(
    database: &Database,
    file: &str,
    edge_type: i64,
) -> Result<Vec<String>, DbError> {
    Ok(
        edges::load_destination_phids(database, &[Phid::new(file)], &[edge_type], None)
            .await?
            .iter()
            .map(ToString::to_string)
            .collect(),
    )
}

/// The old and new values of the actor's `core:subscribers` transaction
/// (`getPHIDList()`: the old list, the actor added last or removed); the
/// subscribers as the edit leaves them (the new edge is the newest) and
/// the subscriptions it adds or removes are updated. `None` without
/// effect: the subscriptions controller's editor continues on no effect
/// (`setContinueOnNoEffect(true)`), drops the transaction and saves the
/// file all the same, with a publish task of no transaction.
fn plan_subscription(
    subscribers: &mut Vec<String>,
    (added, removed): &mut (Vec<String>, Vec<String>),
    actor: &str,
    subscribe: bool,
) -> Option<(Value, Value)> {
    let old = subscribers.clone();
    // A subscriber who subscribes again keeps their place.
    let mut new: Vec<String> = old
        .iter()
        .filter(|phid| subscribe || *phid != actor)
        .cloned()
        .collect();
    if subscribe && !new.iter().any(|phid| phid == actor) {
        new.push(actor.to_owned());
    }
    if new == old {
        return None;
    }
    if subscribe {
        subscribers.insert(0, actor.to_owned());
        added.push(actor.to_owned());
    } else {
        subscribers.retain(|phid| phid != actor);
        removed.push(actor.to_owned());
    }
    Some((json!(old), json!(new)))
}

/// The old and new values of the edit form's `core:subscribers`
/// transaction (`getPHIDList()`: the old list, then each PHID added, less
/// those removed); the subscribers as the edit leaves them (the new edges
/// are the newest, the last one first) and the subscriptions it adds or
/// removes are updated. `None` without effect: the edit engine's editor
/// continues on no effect and drops the transaction.
fn plan_subscribers(
    subscribers: &mut Vec<String>,
    subscriptions: &mut (Vec<String>, Vec<String>),
    (add, remove): (&[String], &[String]),
) -> Option<(Value, Value)> {
    let old = subscribers.clone();
    let mut new: Vec<String> = Vec::new();
    for phid in old.iter().chain(add) {
        if !new.contains(phid) {
            new.push(phid.clone());
        }
    }
    new.retain(|phid| !remove.contains(phid));
    if new == old {
        return None;
    }
    let adds: Vec<String> = new
        .iter()
        .filter(|phid| !old.contains(*phid))
        .cloned()
        .collect();
    let removes: Vec<String> = old
        .iter()
        .filter(|phid| !new.contains(*phid))
        .cloned()
        .collect();
    let mut after: Vec<String> = adds.iter().rev().cloned().collect();
    after.extend(old.iter().filter(|phid| !removes.contains(*phid)).cloned());
    *subscribers = after;
    subscriptions.0.extend(adds);
    subscriptions.1.extend(removes);
    Some((json!(old), json!(new)))
}

/// Plans `changes` of the file `phid` by `actor`, who may edit it.
#[expect(clippy::too_many_lines, reason = "one arm per transaction type")]
pub async fn plan(
    database: &Database,
    phid: &Phid,
    actor: &str,
    changes: &[Change],
) -> Result<Plan, EditError> {
    let file = load_row(database, phid)
        .await?
        .ok_or(EditError::Unsupported("a file which is gone"))?;
    let names: Vec<&str> = changes
        .iter()
        .filter_map(|change| match change {
            Change::Name(name) => Some(name.as_str()),
            _ => None,
        })
        .collect();
    if !names.is_empty() {
        let errors = validate_name(file.name.as_deref().unwrap_or_default(), &names);
        if !errors.is_empty() {
            return Err(EditError::Invalid(errors));
        }
    }
    let header_sql = format!(
        "SELECT 1 FROM {} WHERE phid = ?",
        database.table("herald", "herald_savedheader")
    );
    if phab_db::sqlx::query(&header_sql)
        .bind(&file.phid)
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?
        .is_some()
    {
        return Err(EditError::Unsupported("files with a saved Herald header"));
    }

    let mut subscribers = destinations(database, &file.phid, edges::OBJECT_HAS_SUBSCRIBER).await?;
    let old_subscribers = subscribers.clone();
    let muted = destinations(database, &file.phid, edges::MUTED_BY).await?;
    let mut subscriptions = (Vec::new(), Vec::new());

    let mut transactions = Vec::new();
    let mut deleted = false;
    let mut name = file.name.clone();
    let mut alt = file.metadata.get("alt").cloned().unwrap_or(Value::Null);
    let mut metadata = file.metadata.clone();
    let mut view_policy = file.view_policy.clone();
    for change in changes {
        let (old, new) = match change {
            Change::Delete => {
                deleted = true;
                (json!("active"), json!(true))
            }
            Change::Name(new) => {
                let old = name.replace(new.clone());
                (json!(old), json!(new))
            }
            Change::AltText(new) => {
                // `generateNewValue()` and `setCustomAltText()`: empty
                // text removes the key.
                let new = new.clone().filter(|text| !text.is_empty());
                match &new {
                    Some(text) => {
                        metadata.insert("alt".to_owned(), json!(text));
                    }
                    None => {
                        metadata.shift_remove("alt");
                    }
                }
                let new = new.map_or(Value::Null, Value::String);
                (std::mem::replace(&mut alt, new.clone()), new)
            }
            Change::ViewPolicy(new) => {
                let old = std::mem::replace(&mut view_policy, new.clone());
                (json!(old), json!(new))
            }
            Change::Subscribe(subscribe) => {
                match plan_subscription(&mut subscribers, &mut subscriptions, actor, *subscribe) {
                    Some(values) => values,
                    None => continue,
                }
            }
            Change::Subscribers { add, remove } => {
                let Some(values) =
                    plan_subscribers(&mut subscribers, &mut subscriptions, (add, remove))
                else {
                    continue;
                };
                values
            }
        };
        transactions.push(Planned {
            phid: Phid::generate(PhidType::TRANSACTION, Some(PhidType::FILE)).into_string(),
            kind: change.kind(),
            old,
            new,
        });
    }
    let mut planned = file.clone();
    planned.name = name;
    planned.metadata = metadata;
    planned.view_policy = view_policy;
    Ok(Plan {
        file: planned,
        actor: actor.to_owned(),
        transactions,
        deleted,
        group_id: random::random_characters(32),
        subscribers,
        muted,
        subscriptions,
        old_subscribers,
    })
}

/// The publish task's data (`getWorkerState()`).
fn worker_data(plan: &Plan) -> String {
    let file = &plan.file;
    let actor = &plan.actor;
    // `getMailTo()`: the actor, then the author, even when they are the
    // same user.
    let mut to = vec![actor.clone()];
    if let Some(author) = &file.author {
        to.push(author.clone());
    }
    // `getFeedNotifyPHIDs()`: the recipients, once each.
    let mut notify: Vec<String> = Vec::new();
    for phid in to.iter().chain(&plan.subscribers) {
        if !notify.contains(phid) {
            notify.push(phid.clone());
        }
    }
    // `applyOldRecipientLists()`: the old subscribers the edit removed,
    // but the actor, stay in "Cc" and are the "removed" stamp (the old
    // "To" is the same as the new).
    let mut cc = plan.subscribers.clone();
    let mut removed = Vec::new();
    for phid in &plan.old_subscribers {
        if phid == actor || to.contains(phid) || cc.contains(phid) {
            continue;
        }
        cc.push(phid.clone());
        removed.push(phid.clone());
    }
    let stamp =
        |kind: &str, key: &str, value: Value| json!({"type": kind, "key": key, "value": value});
    let stamps = vec![
        stamp("string", "application", json!("Files")),
        stamp("string", "monogram", json!(format!("F{}", file.id))),
        stamp("string", "phid", json!(file.phid)),
        stamp("string", "object-type", json!("FILE")),
        stamp("phid", "actor", json!(actor)),
        stamp("string", "via", json!("web")),
        stamp("bool", "silent", Value::Null),
        stamp("bool", "encrypted", json!([])),
        stamp("bool", "new", json!(false)),
        stamp("phid", "mention", json!([])),
        stamp("string", "herald", json!([])),
        stamp("phid", "removed", json!(removed)),
        stamp("phid", "subscriber", json!(plan.subscribers)),
    ];
    php::json_encode(&json!({
        "objectPHID": file.phid,
        "actorPHID": actor,
        "xactionPHIDs": plan.transaction_phids(),
        "state": {
            "parentMessageID": null,
            "isNewObject": false,
            "heraldEmailPHIDs": [],
            "heraldForcedEmailPHIDs": [],
            "heraldHeader": null,
            "mailToPHIDs": to,
            "mailCCPHIDs": cc,
            "feedNotifyPHIDs": notify,
            "feedRelatedPHIDs": [file.phid, actor],
            "feedShouldPublish": true,
            "mailShouldSend": true,
            "mustEncrypt": [],
            "mailStamps": stamps,
            "mailUnexpandablePHIDs": [],
            "mailMutedPHIDs": plan.muted,
            "webhookMap": [],
            "silent": null,
            "sendHistory": false,
            "excludeMailRecipientPHIDs": [],
            "custom": [],
            "custom.encoding": [],
        },
    }))
}

/// Writes the planned edit in one transaction, in PHP's order.
pub async fn write(database: &Database, plan: &Plan, now: i64) -> Result<(), EditError> {
    let mut transaction = database.pool().begin().await?;
    let connection = &mut *transaction;
    let file = &plan.file;

    if plan.deleted {
        let data = php::json_encode(&json!({"objectPHID": file.phid}));
        let task = worker::Task {
            class: "FileDeletionWorker",
            data: &data,
            priority: PRIORITY_BULK,
            object_phid: None,
        };
        worker::schedule_task(connection, database, task, now).await?;
    }

    let metadata = php::json_encode(&php::round_trip(&Value::Object(file.metadata.clone())));
    let mut sql = format!(
        "UPDATE {} SET name = ?, metadata = ?, viewPolicy = ?, dateModified = ?",
        database.table("file", "file")
    );
    if plan.deleted {
        sql.push_str(", isDeleted = 1");
    }
    // `scrambleFileSecrets()` after a view policy change: a file whose
    // new policy is narrower than users gets a new secret key, which
    // invalidates its URIs (`shouldScramblePolicy()`).
    let scrambles = plan
        .transactions
        .iter()
        .any(|planned| planned.kind == "core:view-policy")
        && !matches!(file.view_policy.as_str(), "public" | "users");
    let secret_key = scrambles.then(|| random::random_characters(20));
    if secret_key.is_some() {
        sql.push_str(", secretKey = ?");
    }
    sql.push_str(" WHERE id = ?");
    let mut query = phab_db::sqlx::query(&sql)
        .bind(file.name.as_deref())
        .bind(&metadata)
        .bind(&file.view_policy)
        .bind(now);
    if let Some(secret_key) = &secret_key {
        query = query.bind(secret_key);
    }
    query
        .bind(file.id)
        .execute(&mut *connection)
        .await
        .map_err(DbError::from)?;

    let table = database.table("file", "file_transaction");
    for planned in &plan.transactions {
        let (old, new) = (
            php::json_encode(&planned.old),
            php::json_encode(&planned.new),
        );
        let metadata = php::json_encode(&json!({"core.groupID": plan.group_id}));
        let row = TransactionRow {
            phid: &planned.phid,
            author: &plan.actor,
            object: &file.phid,
            kind: planned.kind,
            old: &old,
            new: &new,
            metadata: &metadata,
            content_source: WEB_SOURCE,
        };
        db_editor::insert_transaction(connection, &table, row, now).await?;
    }

    // `applyExternalEffects()`: the edges of subscriptions.
    let (subscribed, unsubscribed) = &plan.subscriptions;
    if !subscribed.is_empty() || !unsubscribed.is_empty() {
        db_editor::save_subscription_edges(
            connection,
            database,
            &file.phid,
            (subscribed, unsubscribed),
            now,
        )
        .await?;
    }

    let data = worker_data(plan);
    let publish_task = worker::Task {
        class: "PhabricatorApplicationTransactionPublishWorker",
        data: &data,
        priority: worker::PRIORITY_ALERTS,
        object_phid: Some(&file.phid),
    };
    worker::schedule_task(connection, database, publish_task, now).await?;
    transaction.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_subscriptions_like_the_controller() {
        let mut subscribers = vec!["PHID-USER-bob".to_owned()];
        let mut changes = (Vec::new(), Vec::new());
        let values = plan_subscription(&mut subscribers, &mut changes, "PHID-USER-al", true);
        assert_eq!(
            values.unwrap(),
            (
                json!(["PHID-USER-bob"]),
                json!(["PHID-USER-bob", "PHID-USER-al"])
            )
        );
        assert_eq!(subscribers, ["PHID-USER-al", "PHID-USER-bob"]);
        assert!(plan_subscription(&mut subscribers, &mut changes, "PHID-USER-al", true).is_none());
        let values = plan_subscription(&mut subscribers, &mut changes, "PHID-USER-al", false);
        assert_eq!(values.unwrap().1, json!(["PHID-USER-bob"]));
        assert_eq!(
            changes,
            (
                vec!["PHID-USER-al".to_owned()],
                vec!["PHID-USER-al".to_owned()]
            )
        );
    }

    #[test]
    fn plans_the_forms_subscribers_like_get_phid_list() {
        let strings = |items: &[&str]| -> Vec<String> {
            items.iter().map(|item| (*item).to_owned()).collect()
        };
        // Newest first, as the edges load.
        let mut subscribers = strings(&["PHID-USER-b", "PHID-USER-a"]);
        let mut changes = (Vec::new(), Vec::new());
        let values = plan_subscribers(
            &mut subscribers,
            &mut changes,
            (
                &strings(&["PHID-USER-d", "PHID-USER-c", "PHID-USER-d"]),
                &strings(&["PHID-USER-a", "PHID-USER-z"]),
            ),
        );
        assert_eq!(
            values.unwrap(),
            (
                json!(["PHID-USER-b", "PHID-USER-a"]),
                json!(["PHID-USER-b", "PHID-USER-d", "PHID-USER-c"])
            )
        );
        assert_eq!(subscribers, ["PHID-USER-c", "PHID-USER-d", "PHID-USER-b"]);
        assert_eq!(
            changes,
            (
                strings(&["PHID-USER-d", "PHID-USER-c"]),
                strings(&["PHID-USER-a"])
            )
        );
        // Adding a subscriber and removing them again has no effect.
        let mut same = strings(&["PHID-USER-b"]);
        let mut none = (Vec::new(), Vec::new());
        let values = plan_subscribers(
            &mut same,
            &mut none,
            (&strings(&["PHID-USER-e"]), &strings(&["PHID-USER-e"])),
        );
        assert!(values.is_none());
        assert_eq!(same, ["PHID-USER-b"]);
    }

    #[test]
    fn names_are_validated_like_php() {
        assert_eq!(validate_name("a.txt", &["b.txt"]), Vec::<String>::new());
        assert_eq!(validate_name("a.txt", &[""]), ["Files must have a name."]);
        let long = "x".repeat(256);
        assert_eq!(
            validate_name("a.txt", &[long.as_str()]),
            ["File names must not be longer than 255 character(s)."]
        );
    }
}
