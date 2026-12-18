//! The `repository:identity:assign` transaction of
//! `DiffusionRepositoryIdentityEditor`, as the identity edit form
//! (`PhabricatorRepositoryIdentityEditEngine`, "Assigned To") applies it
//! to an existing identity: there is no Conduit method for identities.
//!
//! The editor sends no mail and publishes no feed story; its publish task
//! indexes the identity (`supportsSearch()`). Saving the identity
//! (`PhabricatorRepositoryIdentity::save()`) recomputes the effective
//! user (the assigned one, none when explicitly unassigned, else the
//! guessed one) and the email address of its name. An edit without
//! effect still saves the identity and publishes an empty edit.
//!
//! Left to PHP: identities whose name isn't stored as UTF-8, unknown
//! identities, and the validation error of an assignee who
//! isn't a user, which PHP shows on the form.

use phab_conduit::edit::{self, Planned, Publication};
use phab_conduit::{ApiRequest, MethodError};
use phab_core::PhidType;
use phab_db::rows;
use serde_json::{Value, json};

use crate::import::identity::parse_address;

/// `PhabricatorRepositoryIdentityPHIDType`.
const IDENTITY: PhidType = PhidType::new(*b"RIDT");
/// `DiffusionIdentityUnassignedDatasource::FUNCTION_TOKEN`.
pub const UNASSIGNED: &str = "unassigned()";
/// `getColumnMaximumByteLength('emailAddress')` (`sort255`).
const EMAIL_BYTES: usize = 255;
/// `PhabricatorRepositoryIdentityAssignTransaction::TRANSACTIONTYPE`.
const ASSIGN: &str = "repository:identity:assign";

fn unsupported(what: &'static str) -> MethodError {
    MethodError::Unsupported(what)
}

/// The identity an edit changes.
struct Edited {
    phid: String,
    name: String,
    automatic: Option<String>,
    manual: Option<String>,
}

async fn load(request: &ApiRequest<'_>, id: i64) -> Result<Edited, MethodError> {
    let database = &request.context.database;
    let sql = format!(
        "SELECT phid, identityNameRaw, identityNameEncoding, automaticGuessedUserPHID, \
         manuallySetUserPHID FROM {} WHERE id = ?",
        database.table("repository", "repository_identity")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(id)
        .fetch_optional(database.pool())
        .await?
        .ok_or_else(|| unsupported("unknown identities"))?;
    let raw: Vec<u8> =
        phab_db::sqlx::Row::try_get(&row, "identityNameRaw").map_err(phab_db::DbError::from)?;
    let encoding = rows::opt_text(&row, "identityNameEncoding")?;
    let (Ok(name), Some("utf8")) = (String::from_utf8(raw), encoding.as_deref()) else {
        return Err(unsupported("an identity whose name is not stored as UTF-8"));
    };
    Ok(Edited {
        phid: rows::text(&row, "phid")?,
        name,
        automatic: rows::opt_text(&row, "automaticGuessedUserPHID")?,
        manual: rows::opt_text(&row, "manuallySetUserPHID")?,
    })
}

/// `save()`: the effective user of a manual and an automatic user.
fn effective_user(manual: Option<&str>, automatic: Option<&str>) -> Option<String> {
    match manual {
        Some(manual) if php_truthy(manual) => (manual != UNASSIGNED).then(|| manual.to_owned()),
        _ => automatic.map(str::to_owned),
    }
}

/// Whether a string is truthy in PHP (`if ($this->manuallySetUserPHID)`).
fn php_truthy(text: &str) -> bool {
    phab_core::php::is_truthy_str(text)
}

/// `save()`: the email address of the identity's name, or none when it is
/// too long for its column.
fn email_address(name: &str) -> Option<String> {
    let (_, address) = parse_address(name);
    (address.len() <= EMAIL_BYTES).then_some(address)
}

/// Whether `phid` is a user's, which `PhabricatorPeopleQuery` finds
/// (disabled users included).
///
/// # Errors
///
/// The database's.
pub async fn is_user(database: &phab_db::Database, phid: &str) -> Result<bool, phab_db::DbError> {
    let sql = format!(
        "SELECT 1 FROM {} WHERE phid = ?",
        database.table("user", "user")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(phid)
        .fetch_optional(database.pool())
        .await?
        .is_some())
}

/// Assigns identity `id` to `assignee` (a user PHID, [`UNASSIGNED`], or
/// none to clear the assignment) as the actor, with the content source
/// `source`.
///
/// # Errors
///
/// [`MethodError::Unsupported`], before anything is written, for what is
/// left to PHP.
pub async fn assign(
    request: &ApiRequest<'_>,
    id: i64,
    assignee: Option<String>,
    source: &'static str,
) -> Result<Value, MethodError> {
    edit::require_writes(request)?;
    let actor = edit::actor(request)?;
    let identity = load(request, id).await?;
    // `generateOldValue()`: `nonempty($manual, null)`.
    let old = identity.manual.clone().filter(|manual| php_truthy(manual));
    let new = assignee.filter(|value| !value.is_empty());
    // Without effect, the editor (which continues on no effect) drops the
    // transaction, and still saves the identity and publishes the edit.
    let has_effect = old != new;
    let database = &request.context.database;
    // `validateTransactions()`: `PhabricatorPeopleQuery` finds any user.
    if let Some(phid) = new.as_deref().filter(|phid| *phid != UNASSIGNED)
        && !is_user(database, phid).await?
    {
        return Err(unsupported("assignees who are not users"));
    }
    let (planned, manual) = if has_effect {
        let planned = Planned::new(IDENTITY, ASSIGN, (json!(old), json!(new)));
        (vec![planned], new)
    } else {
        (Vec::new(), identity.manual.clone())
    };
    let mut publication = Publication::new(database, actor, identity.phid.clone(), planned).await?;
    publication.content_source = source;
    let effective = effective_user(manual.as_deref(), identity.automatic.as_deref());
    let now = request.now;
    let mut transaction = database.pool().begin().await?;
    phab_db::sqlx::query(&format!(
        "UPDATE {} SET manuallySetUserPHID = ?, currentEffectiveUserPHID = ?, emailAddress = ?, \
         dateModified = ? WHERE id = ?",
        database.table("repository", "repository_identity")
    ))
    .bind(&manual)
    .bind(&effective)
    .bind(email_address(&identity.name))
    .bind(now)
    .bind(id)
    .execute(&mut *transaction)
    .await?;
    let table = database.table("repository", "repository_identitytransaction");
    publication
        .write_transactions(&mut transaction, &table, now)
        .await?;
    publication
        .schedule(&mut transaction, database, now)
        .await?;
    transaction.commit().await?;
    Ok(publication.response(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_the_effective_user_like_php() {
        let automatic = Some("PHID-USER-a");
        assert_eq!(
            effective_user(Some("PHID-USER-m"), automatic).as_deref(),
            Some("PHID-USER-m")
        );
        assert_eq!(effective_user(Some(UNASSIGNED), automatic), None);
        assert_eq!(
            effective_user(None, automatic).as_deref(),
            Some("PHID-USER-a")
        );
        assert_eq!(
            effective_user(Some(""), automatic).as_deref(),
            Some("PHID-USER-a")
        );
    }

    #[test]
    fn keeps_short_addresses() {
        assert_eq!(
            email_address("alice <alice@example.com>").as_deref(),
            Some("alice@example.com")
        );
        assert_eq!(email_address(&format!("<{}@x>", "a".repeat(260))), None);
    }
}
