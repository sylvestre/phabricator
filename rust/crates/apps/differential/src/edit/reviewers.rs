//! `DifferentialRevisionReviewersTransaction`: the `reviewers.add`,
//! `reviewers.remove` and `reviewers.set` transactions of Conduit.

use phab_conduit::{ApiRequest, MethodError};
use phab_core::{Phid, php};
use phab_db::Database;
use serde_json::{Value, json};

use super::lists::{self, Operation};
use crate::search::ReviewerRow;
use crate::storage::{Reviewer, Revision};

/// A reviewer transaction of the request: its reviewers, with the status
/// each asks for (`added`, or `blocking` for `blocking(...)`).
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Wanted {
    pub(super) operation: Operation,
    pub(super) tokens: Vec<(String, String)>,
    /// With [`Operation::Add`], the reviewers the same transaction removes
    /// first (`-`): the web forms' `reviewers.edit`, whose `+` and `-`
    /// Conduit can't say together.
    pub(super) removed: Vec<String>,
}

/// Reviewers and their statuses, in the order of a PHP array.
pub(super) type Map = Vec<(String, String)>;

/// A user or project PHID, or `blocking()` of one; other tokens (names,
/// other functions) are left to PHP's datasource.
fn token(text: &str) -> Option<(String, String)> {
    let (phid, status) = match text
        .strip_prefix("blocking(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        Some(inner) => (inner, "blocking"),
        None => (text, "added"),
    };
    lists::is_phid_of(phid, &["PHID-USER-", "PHID-PROJ-"])
        .then(|| (phid.to_owned(), status.to_owned()))
}

/// The reviewer transaction of type `kind` with `value`.
pub(super) fn parse(kind: &str, value: &Value) -> Result<Wanted, MethodError> {
    let operation = Operation::of(kind);
    let unsupported = || MethodError::Unsupported("reviewers other than user and project PHIDs");
    let Value::Array(items) = value else {
        return Err(unsupported());
    };
    let tokens = items
        .iter()
        .map(|item| item.as_str().and_then(token).ok_or_else(unsupported))
        .collect::<Result<_, _>>()?;
    Ok(Wanted {
        operation,
        tokens,
        removed: Vec::new(),
    })
}

/// The web forms' `reviewers.edit`: `{"+": [...], "-": [...]}`, as
/// `PhabricatorPHIDListEditField::getValueForTransaction()` makes it from
/// a tokenizer's value and initial value.
pub(super) fn parse_edit(value: &Value) -> Result<Wanted, MethodError> {
    let unsupported = || MethodError::Unsupported("reviewers other than user and project PHIDs");
    let Value::Object(map) = value else {
        return Err(unsupported());
    };
    if map.keys().any(|key| key != "+" && key != "-") {
        return Err(unsupported());
    }
    let added = parse("reviewers.add", map.get("+").unwrap_or(&json!([])))?;
    let removed = parse("reviewers.remove", map.get("-").unwrap_or(&json!([])))?;
    Ok(Wanted {
        operation: Operation::Add,
        tokens: added.tokens,
        removed: removed.tokens.into_iter().map(|(phid, _)| phid).collect(),
    })
}

fn status_of<'a>(map: &'a Map, phid: &str) -> Option<&'a str> {
    map.iter()
        .find(|(known, _)| known == phid)
        .map(|(_, status)| status.as_str())
}

/// `$map[$phid] = $status`: an existing key keeps its place.
fn put(map: &mut Map, phid: &str, status: &str) {
    match map.iter_mut().find(|(known, _)| known == phid) {
        Some(entry) => status.clone_into(&mut entry.1),
        None => map.push((phid.to_owned(), status.to_owned())),
    }
}

/// `generateNewValue()`: reviewers who stay keep their status (accepts,
/// rejections) unless they become blocking or stop being.
pub(super) fn new_value(old: &Map, wanted: &Wanted) -> Map {
    let mut reviewers = old.clone();
    let mut add: Map = Vec::new();
    match wanted.operation {
        Operation::Remove => {
            reviewers.retain(|(phid, _)| !wanted.tokens.iter().any(|(gone, _)| gone == phid));
        }
        Operation::Add => {
            reviewers.retain(|(phid, _)| !wanted.removed.contains(phid));
            for (phid, status) in &wanted.tokens {
                put(&mut add, phid, status);
            }
        }
        // Setting adds to an empty list.
        Operation::Set => {
            for (phid, status) in &wanted.tokens {
                put(&mut add, phid, status);
            }
            reviewers.clear();
        }
    }
    for (phid, status) in &add {
        if let Some(old_status) = status_of(old, phid)
            && (old_status == "blocking") == (status == "blocking")
        {
            put(&mut reviewers, phid, old_status);
            continue;
        }
        put(&mut reviewers, phid, status);
    }
    reviewers
}

/// `getTransactionHasEffect()`: a new order alone is no change.
fn has_effect(old: &Map, new: &Map) -> bool {
    let (mut old, mut new) = (old.clone(), new.clone());
    old.sort();
    new.sort();
    old != new
}

/// A reviewer map as its transaction stores it: an empty one is `[]`.
pub(super) fn encode(map: &Map) -> String {
    if map.is_empty() {
        return "[]".to_owned();
    }
    php::json_encode(&Value::Object(
        map.iter()
            .map(|(phid, status)| (phid.clone(), json!(status)))
            .collect(),
    ))
}

/// The planned transaction: its PHID, the reviewers before and after, and
/// the reviewers whose rows it inserts (the others it changes exist when
/// it applies).
pub(super) struct Planned {
    pub(super) phid: String,
    pub(super) old: Map,
    pub(super) new: Map,
    pub(super) inserted: Vec<String>,
}

/// `validateTransactions()` of the reviewers the edit adds: users who
/// exist, projects the actor can see, never the author (unless
/// `differential.allow-self-accept`). PHP explains refusals.
async fn check_added(
    request: &ApiRequest<'_>,
    revision: &Revision,
    added: &[&str],
) -> Result<(), MethodError> {
    let context = request.context;
    let refused = || MethodError::Unsupported("reviewers PHP refuses");
    let self_accept = context
        .config
        .value("differential.allow-self-accept")
        .is_some_and(php::is_truthy);
    if !self_accept
        && revision
            .author_phid
            .as_ref()
            .is_some_and(|author| added.contains(&author.as_str()))
    {
        return Err(refused());
    }
    if !lists::all_valid(request, added).await? {
        return Err(refused());
    }
    Ok(())
}

/// The old and new values of the transaction, which needs `CAN_EDIT`:
/// both from the reviewers the revision was loaded with (`before`), as
/// `adjustTransactionValues()` computes them before any transaction
/// applies, and validated against the revision before the edit. An edit
/// without effect is left to PHP, which still saves and publishes.
pub(super) async fn values(
    request: &ApiRequest<'_>,
    wanted: &Wanted,
    revision: &Revision,
    before: &Map,
) -> Result<(Map, Map), MethodError> {
    let old = before.clone();
    let new = new_value(&old, wanted);
    if !has_effect(&old, &new) {
        return Err(MethodError::Unsupported(super::NO_EFFECT));
    }
    let can_edit = super::can_edit(request, revision).await?;
    if !can_edit {
        return Err(MethodError::Unsupported("edits the actor may not make"));
    }
    let added: Vec<&str> = new
        .iter()
        .filter(|(phid, _)| status_of(&old, phid).is_none())
        .map(|(phid, _)| phid.as_str())
        .collect();
    if !added.is_empty() {
        check_added(request, revision, &added).await?;
    }
    Ok((old, new))
}

/// The reviewers of `rows`, as a map.
pub(super) fn current(rows: &[ReviewerRow]) -> Map {
    rows.iter()
        .map(|row| (row.reviewer.clone(), row.status.clone()))
        .collect()
}

/// The new value of a reviewers transaction the Herald editor applies
/// (`+` of `tokens`) to `old`, if it has an effect.
pub(super) fn herald_value(old: &Map, tokens: Vec<(String, String)>) -> Option<Map> {
    let wanted = Wanted {
        operation: Operation::Add,
        tokens,
        removed: Vec::new(),
    };
    let new = new_value(old, &wanted);
    has_effect(old, &new).then_some(new)
}

/// The new value of the reviewers transaction commandeering adds
/// (`newSwapReviewersTransaction()`: `-` of the new author, then `+` of
/// the old one), if it has an effect.
pub(super) fn swapped(old: &Map, new_author: &str, old_author: &str) -> Option<Map> {
    let token = |phid: &str| vec![(phid.to_owned(), "added".to_owned())];
    let removed = new_value(
        old,
        &Wanted {
            operation: Operation::Remove,
            tokens: token(new_author),
            removed: Vec::new(),
        },
    );
    let new = new_value(
        &removed,
        &Wanted {
            operation: Operation::Add,
            tokens: token(old_author),
            removed: Vec::new(),
        },
    );
    has_effect(old, &new).then_some(new)
}

/// `$map[$phid] = $status` for the reviewers `new` changes from `old`:
/// what applying a transaction does to the reviewers it finds.
pub(super) fn apply_changes(state: &mut Map, old: &Map, new: &Map) {
    for (phid, status) in new {
        if status_of(old, phid) != Some(status.as_str()) {
            put(state, phid, status);
        }
    }
}

/// `applyExternalEffects()` on the reviewers of `revision` and their rows
/// as the edit left them so far: the reviewers `old` has and `new` doesn't
/// lose their rows, and those whose status `new` changes from `old` get it,
/// in a new row (last, as reloaded) when theirs is gone. Rows the edit
/// wrote which `old` doesn't know (a review's) are left alone.
pub(super) fn apply(
    revision: &mut Revision,
    rows: &mut Vec<ReviewerRow>,
    old: Map,
    new: Map,
) -> Planned {
    let removed = |phid: &str| status_of(&old, phid).is_some() && status_of(&new, phid).is_none();
    revision
        .reviewers
        .retain(|reviewer| !removed(reviewer.phid.as_str()));
    rows.retain(|row| !removed(&row.reviewer));
    let mut inserted = Vec::new();
    for (phid, status) in &new {
        if status_of(&old, phid) == Some(status.as_str()) {
            continue;
        }
        match revision
            .reviewers
            .iter_mut()
            .find(|reviewer| reviewer.phid.as_str() == phid)
        {
            Some(reviewer) => status.clone_into(&mut reviewer.status),
            None => revision
                .reviewers
                .push(Reviewer::new(Phid::new(phid.clone()), status)),
        }
        if let Some(row) = rows.iter_mut().find(|row| row.reviewer == *phid) {
            status.clone_into(&mut row.status);
        } else {
            rows.push(ReviewerRow::new(phid.clone(), status.clone()));
            inserted.push(phid.clone());
        }
    }
    Planned {
        phid: super::transaction_phid(),
        old,
        new,
        inserted,
    }
}

/// `applyExternalEffects()`: deletes the removed reviewers' rows, then
/// saves the changed ones in the new order.
pub(super) async fn write(
    connection: &mut phab_db::sqlx::MySqlConnection,
    database: &Database,
    revision: &str,
    planned: &Planned,
    now: i64,
) -> Result<(), MethodError> {
    let table = database.table("differential", "differential_reviewer");
    let removed: Vec<&str> = planned
        .old
        .iter()
        .filter(|(phid, _)| status_of(&planned.new, phid).is_none())
        .map(|(phid, _)| phid.as_str())
        .collect();
    if !removed.is_empty() {
        phab_db::bind_all(
            phab_db::sqlx::query(&format!(
                "DELETE FROM {table} WHERE revisionPHID = ? AND reviewerPHID IN ({})",
                phab_db::placeholders(removed.len())
            ))
            .bind(revision),
            removed.iter().copied(),
        )
        .execute(&mut *connection)
        .await?;
    }
    let update = format!(
        "UPDATE {table} SET reviewerStatus = ?, dateModified = ? WHERE revisionPHID = ? AND \
         reviewerPHID = ?"
    );
    let insert = format!(
        "INSERT INTO {table} (revisionPHID, reviewerPHID, reviewerStatus, dateCreated, \
         dateModified, lastActionDiffPHID, lastCommentDiffPHID, lastActorPHID, voidedPHID, \
         options) VALUES (?, ?, ?, ?, ?, NULL, NULL, NULL, NULL, '[]')"
    );
    for (phid, status) in &planned.new {
        if status_of(&planned.old, phid) == Some(status.as_str()) {
            continue;
        }
        let query = if planned.inserted.contains(phid) {
            phab_db::sqlx::query(&insert)
                .bind(revision)
                .bind(phid)
                .bind(status)
                .bind(now)
                .bind(now)
        } else {
            phab_db::sqlx::query(&update)
                .bind(status)
                .bind(now)
                .bind(revision)
                .bind(phid)
        };
        query.execute(&mut *connection).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(entries: &[(&str, &str)]) -> Map {
        entries
            .iter()
            .map(|(phid, status)| ((*phid).to_owned(), (*status).to_owned()))
            .collect()
    }

    fn wanted(operation: Operation, tokens: &[(&str, &str)]) -> Wanted {
        Wanted {
            operation,
            tokens: map(tokens),
            removed: Vec::new(),
        }
    }

    #[test]
    fn edits_remove_then_add() {
        let old = map(&[("bob", "added"), ("carol", "accepted")]);
        let wanted = parse_edit(&json!({
            "+": ["blocking(PHID-USER-bob)"],
            "-": ["PHID-USER-bob"],
        }))
        .unwrap();
        let old_phids = map(&[("PHID-USER-bob", "added"), ("PHID-USER-carol", "accepted")]);
        assert_eq!(
            new_value(&old_phids, &wanted),
            map(&[
                ("PHID-USER-carol", "accepted"),
                ("PHID-USER-bob", "blocking")
            ])
        );
        let _ = old;
    }

    #[test]
    fn parses_phids_and_blocking() {
        let wanted = parse(
            "reviewers.add",
            &json!(["PHID-USER-abc", "blocking(PHID-PROJ-def)"]),
        )
        .unwrap();
        assert_eq!(
            wanted.tokens,
            map(&[("PHID-USER-abc", "added"), ("PHID-PROJ-def", "blocking")])
        );
        for value in [
            json!(["alice"]),
            json!(["PHID-DREV-abc"]),
            json!(["blocking( PHID-USER-abc)"]),
            json!(["packages(PHID-USER-abc)"]),
            json!("PHID-USER-abc"),
        ] {
            assert!(parse("reviewers.add", &value).is_err(), "{value}");
        }
    }

    #[test]
    fn new_values_like_php() {
        let old = map(&[("bob", "added"), ("build", "blocking")]);
        assert_eq!(
            new_value(&old, &wanted(Operation::Add, &[("carol", "added")])),
            map(&[("bob", "added"), ("build", "blocking"), ("carol", "added")])
        );
        // Making a reviewer blocking keeps their place.
        assert_eq!(
            new_value(&old, &wanted(Operation::Add, &[("bob", "blocking")])),
            map(&[("bob", "blocking"), ("build", "blocking")])
        );
        assert_eq!(
            new_value(&old, &wanted(Operation::Remove, &[("bob", "blocking")])),
            map(&[("build", "blocking")])
        );
        // Setting starts from nothing, in the request's order.
        assert_eq!(
            new_value(
                &old,
                &wanted(Operation::Set, &[("carol", "added"), ("bob", "added")])
            ),
            map(&[("carol", "added"), ("bob", "added")])
        );
        // Accepts survive being added again.
        let accepted = map(&[("bob", "accepted")]);
        let again = new_value(&accepted, &wanted(Operation::Add, &[("bob", "added")]));
        assert!(!has_effect(&accepted, &again));
    }

    #[test]
    fn encodes_like_php() {
        assert_eq!(encode(&Vec::new()), "[]");
        assert_eq!(
            encode(&map(&[("b", "added"), ("a", "blocking")])),
            r#"{"b":"added","a":"blocking"}"#
        );
    }
}
