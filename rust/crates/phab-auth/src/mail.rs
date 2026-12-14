//! `PhabricatorMetaMTAMail::save()` of the mail the account workflows send
//! to users (`addTos()`, `addCCs()` with user PHIDs): the `metamta_mail`
//! row, its recipient edges and its `PhabricatorMetaMTAWorker` task, which
//! PHP's daemons (or `phab-worker`) deliver.

use phab_core::{Phid, PhidType, php};
use phab_db::{Database, editor as db_editor, worker};
use serde_json::{Map, Value, json};

use crate::AuthError;

/// `PhabricatorMetaMTAMailHasRecipientEdgeType::EDGECONST`.
const MAIL_HAS_RECIPIENT: i64 = 57;
/// `PhabricatorMailOutboundStatus::STATUS_QUEUE`.
const MAIL_STATUS_QUEUE: &str = "queued";

/// `PlatformSymbols::getPlatformServerName()`.
pub const SERVER_NAME: &str = "Phabricator";

/// One call of PHP's mail setters, in the order PHP makes them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setter {
    /// `addTos()`: user PHIDs, made unique.
    To(Vec<Phid>),
    /// `addCCs()`: user PHIDs, made unique.
    Cc(Vec<Phid>),
    /// `setSubject()`.
    Subject(String),
    /// `setBody()`.
    Body(String),
    /// `setForceDelivery()`.
    Force(bool),
}

/// `array_unique()` of PHIDs, keeping the first of each.
fn unique(phids: &[Phid]) -> Vec<&str> {
    let mut seen: Vec<&str> = Vec::new();
    for phid in phids {
        if !seen.contains(&phid.as_str()) {
            seen.push(phid.as_str());
        }
    }
    seen
}

/// Saves the mail `setters` make, as `save()` does: the row with the
/// constructor's parameters then the setters', the recipient edges (users
/// expand to themselves) in the same database transaction, then the task.
///
/// # Errors
///
/// Database errors.
pub async fn queue(
    connection: &mut phab_db::sqlx::MySqlConnection,
    database: &Database,
    setters: &[Setter],
    now: i64,
) -> Result<(), AuthError> {
    let mut parameters = Map::new();
    parameters.insert("sensitive".to_owned(), Value::Bool(true));
    parameters.insert("mustEncrypt".to_owned(), Value::Bool(false));
    let mut to = Vec::new();
    let mut cc = Vec::new();
    for setter in setters {
        let (key, value) = match setter {
            Setter::To(phids) => {
                to = unique(phids);
                ("to", json!(to))
            }
            Setter::Cc(phids) => {
                cc = unique(phids);
                ("cc", json!(cc))
            }
            Setter::Subject(subject) => ("subject", json!(subject)),
            Setter::Body(body) => ("body", json!(body)),
            Setter::Force(force) => ("force", json!(force)),
        };
        parameters.insert(key.to_owned(), value);
    }
    let mut recipients: Vec<&str> = Vec::new();
    for phid in to.iter().chain(&cc) {
        if !recipients.contains(phid) {
            recipients.push(phid);
        }
    }
    let phid = Phid::generate(PhidType::MAIL, None);
    let sql = format!(
        "INSERT INTO {} (phid, actorPHID, parameters, status, message, relatedPHID, \
           dateCreated, dateModified) VALUES (?, NULL, ?, ?, NULL, NULL, ?, ?)",
        database.table("metamta", "metamta_mail"),
    );
    let mail_id = phab_db::sqlx::query(&sql)
        .bind(phid.as_str())
        .bind(php::json_encode(&php::round_trip(&Value::Object(
            parameters,
        ))))
        .bind(MAIL_STATUS_QUEUE)
        .bind(now)
        .bind(now)
        .execute(&mut *connection)
        .await?
        .last_insert_id();
    for (seq, recipient) in (0..).zip(&recipients) {
        db_editor::insert_edge(
            connection,
            database,
            (phid.as_str(), MAIL_HAS_RECIPIENT, recipient),
            seq,
            now,
        )
        .await?;
    }
    worker::schedule_task(
        connection,
        database,
        worker::Task {
            class: "PhabricatorMetaMTAWorker",
            data: &mail_id.to_string(),
            priority: worker::PRIORITY_ALERTS,
            object_phid: None,
        },
        now,
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipients_are_unique_in_order() {
        let phids = [
            Phid::new("PHID-USER-b"),
            Phid::new("PHID-USER-a"),
            Phid::new("PHID-USER-b"),
        ];
        assert_eq!(unique(&phids), ["PHID-USER-b", "PHID-USER-a"]);
    }
}
