//! `user.query` (`UserQueryConduitAPIMethod`): users by name, email, real
//! name, PHID or ID, newest first, with their availability.
//!
//! Availability comes from the cache on the user row
//! (`getAvailabilityCache()`). When it expired, PHP rebuilds it from
//! calendar events: Rust computes it only for users invited to no event,
//! who are available, and leaves the others to PHP.

use std::fmt::Write;

use phab_auth::User;
use phab_conduit::{ApiRequest, Application, Method, MethodError, MethodFuture};
use phab_core::{Phid, php};
use phab_db::{Database, rows};
use serde_json::{Value, json};

use crate::whoami::{primary_email, user_information};
use crate::{APPLICATION, profile_image};

/// A `list<string>` parameter; falsy is no constraint.
fn string_list(value: Option<&Value>) -> Result<Vec<String>, MethodError> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(list)) => list
            .iter()
            .map(|item| item.as_str().map(str::to_owned))
            .collect::<Option<_>>()
            .ok_or(MethodError::Unsupported(
                "lists of values other than strings",
            )),
        Some(_) => Err(MethodError::Unsupported("lists which are not lists")),
    }
}

/// A `list<uint>` parameter.
fn id_list(value: Option<&Value>) -> Result<Vec<i64>, MethodError> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(list)) => list
            .iter()
            .map(|id| match id {
                Value::Number(number) if !number.is_f64() => number.as_i64(),
                Value::String(text)
                    if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) =>
                {
                    text.parse().ok()
                }
                _ => None,
            })
            .collect::<Option<_>>()
            .ok_or(MethodError::Unsupported("IDs which are not integers")),
        Some(_) => Err(MethodError::Unsupported("lists which are not lists")),
    }
}

/// An `optional int` parameter: `default` when absent, 0 when falsy.
fn count(value: Option<&Value>, default: u64) -> Result<u64, MethodError> {
    match value {
        None | Some(Value::Null) => Ok(default),
        Some(value) if !php::is_truthy(value) => Ok(0),
        Some(Value::Number(number)) => number
            .as_u64()
            .ok_or(MethodError::Unsupported("an unusual limit or offset")),
        Some(Value::String(text)) if text.bytes().all(|b| b.is_ascii_digit()) => text
            .parse()
            .map_err(|_| MethodError::Unsupported("a huge limit or offset")),
        Some(_) => Err(MethodError::Unsupported("an unusual limit or offset")),
    }
}

/// The constraints of `user.query`.
#[derive(Debug, Default)]
struct Filters {
    usernames: Vec<String>,
    emails: Vec<String>,
    realnames: Vec<String>,
    phids: Vec<String>,
    ids: Vec<i64>,
}

/// The PHIDs of the users matching `filters`, newest first
/// (`PhabricatorPeopleQuery`, which every user may see).
async fn user_phids(
    database: &Database,
    filters: &Filters,
    limit: u64,
    offset: u64,
) -> Result<Vec<Phid>, MethodError> {
    let mut conditions: Vec<String> = Vec::new();
    let mut binds: Vec<Value> = Vec::new();
    let strings = |values: &[String]| -> Vec<Value> { values.iter().map(|v| json!(v)).collect() };
    for (column, values) in [
        ("userName", strings(&filters.usernames)),
        ("realName", strings(&filters.realnames)),
        ("phid", strings(&filters.phids)),
        ("id", filters.ids.iter().map(|id| json!(id)).collect()),
    ] {
        if !values.is_empty() {
            conditions.push(format!(
                "{column} IN ({})",
                phab_db::placeholders(values.len())
            ));
            binds.extend(values);
        }
    }
    // withEmails() joins the user's addresses.
    if !filters.emails.is_empty() {
        conditions.push(format!(
            "phid IN (SELECT userPHID FROM {} WHERE address IN ({}))",
            database.table("user", "user_email"),
            phab_db::placeholders(filters.emails.len())
        ));
        binds.extend(strings(&filters.emails));
    }
    let mut sql = format!("SELECT phid FROM {}", database.table("user", "user"));
    if !conditions.is_empty() {
        let _ = write!(sql, " WHERE {}", conditions.join(" AND "));
    }
    sql.push_str(" ORDER BY id DESC");
    match (limit, offset) {
        (0, 0) => {}
        (0, offset) => {
            let _ = write!(sql, " LIMIT {offset}, 18446744073709551615");
        }
        (limit, offset) => {
            let _ = write!(sql, " LIMIT {offset}, {limit}");
        }
    }
    let mut query = phab_db::sqlx::query(&sql);
    for bind in &binds {
        query = match bind {
            Value::String(text) => query.bind(text.as_str()),
            other => query.bind(other.as_i64()),
        };
    }
    query
        .fetch_all(database.pool())
        .await?
        .iter()
        .map(|row| Ok(Phid::new(rows::text(row, "phid")?)))
        .collect::<Result<_, phab_db::DbError>>()
        .map_err(Into::into)
}

/// The `availability` attachment of `user.search`
/// (`PhabricatorPeopleAvailabilitySearchEngineAttachment`) of `users`:
/// from each valid availability cache (`getAvailabilityCache()`), or, for
/// users without a calendar invitation, what `rebuildAvailabilityCache()`
/// computes, available; users whose cache must be rebuilt from calendar
/// events are left to PHP. The rebuilt caches are written as
/// `writeAvailabilityCache()` writes them (not on read-only installs).
pub(crate) async fn availability(
    database: &Database,
    users: &[Phid],
    (now, read_only): (i64, bool),
) -> Result<std::collections::HashMap<Phid, Value>, MethodError> {
    let mut found = std::collections::HashMap::new();
    if users.is_empty() {
        return Ok(found);
    }
    let sql = format!(
        "SELECT phid, availabilityCache, availabilityCacheTTL FROM {} WHERE phid IN ({})",
        database.table("user", "user"),
        phab_db::placeholders(users.len())
    );
    let mut rebuild = Vec::new();
    for row in phab_db::bind_all(phab_db::sqlx::query(&sql), users.iter().map(Phid::as_str))
        .fetch_all(database.pool())
        .await?
    {
        let phid = Phid::new(rows::text(&row, "phid")?);
        let ttl = rows::opt_int(&row, "availabilityCacheTTL")?;
        // `phutil_json_decode()` accepts what decodes to a PHP array.
        let cache = rows::opt_text(&row, "availabilityCache")?
            .and_then(|cache| serde_json::from_str::<Value>(&cache).ok())
            .filter(|cache| cache.is_object() || cache.is_array());
        match cache.filter(|_| ttl.is_some_and(|ttl| ttl > now)) {
            Some(cache) => {
                let attachment = availability_attachment(&cache)
                    .ok_or(MethodError::Unsupported("an unusual availability cache"))?;
                found.insert(phid, attachment);
            }
            None => rebuild.push(phid),
        }
    }
    if !rebuild.is_empty() {
        let sql = format!(
            "SELECT 1 FROM {} WHERE inviteePHID IN ({}) LIMIT 1",
            database.table("calendar", "calendar_eventinvitee"),
            phab_db::placeholders(rebuild.len())
        );
        if phab_db::bind_all(phab_db::sqlx::query(&sql), rebuild.iter().map(Phid::as_str))
            .fetch_optional(database.pool())
            .await?
            .is_some()
        {
            return Err(MethodError::Unsupported(
                "availability from calendar events",
            ));
        }
        // Without events, the cache says nothing of the user, until the
        // end of the range PHP looks at (72 hours).
        let empty = json!({"until": null, "eventPHID": null, "availability": null});
        if !read_only {
            let sql = format!(
                "UPDATE {} SET availabilityCache = ?, availabilityCacheTTL = ? WHERE phid IN ({})",
                database.table("user", "user"),
                phab_db::placeholders(rebuild.len())
            );
            phab_db::bind_all(
                phab_db::sqlx::query(&sql)
                    .bind(r#"{"until":null,"eventPHID":null,"availability":null}"#)
                    .bind(now + 72 * 3600),
                rebuild.iter().map(Phid::as_str),
            )
            .execute(database.pool())
            .await?;
        }
        let attachment = availability_attachment(&empty).unwrap_or_default();
        for phid in rebuild {
            found.insert(phid, attachment.clone());
        }
    }
    Ok(found)
}

/// `getAttachmentForObject()` of an availability (`getAwayUntil()`,
/// `getDisplayAvailability()`, `getAvailabilityEventPHID()`); `None` for
/// values of unusual types, which PHP casts.
fn availability_attachment(availability: &Value) -> Option<Value> {
    // A list is a PHP array without these keys: only an empty one is read
    // here.
    if availability.as_array().is_some_and(|list| !list.is_empty()) {
        return None;
    }
    let map = availability.as_object().filter(|map| !map.is_empty());
    let until = match map.and_then(|map| map.get("until")) {
        Some(until) if php::is_truthy(until) => Some(until.as_i64()?),
        _ => None,
    };
    // `idx($availability, 'availability', 'busy')`: a null value is null.
    let value = match map.map(|map| map.get("availability")) {
        None | Some(Some(Value::Null)) => "available",
        Some(None) => "busy",
        Some(Some(Value::String(value))) => value.as_str(),
        Some(Some(_)) => return None,
    };
    let (name, color) = match value {
        "available" => ("Available", "green"),
        "busy" => ("Busy", "orange"),
        "away" => ("Away", "red"),
        other => (other, "indigo"),
    };
    let event = match map.and_then(|map| map.get("eventPHID")) {
        None | Some(Value::Null) => Value::Null,
        Some(Value::String(phid)) => json!(phid),
        Some(_) => return None,
    };
    Some(json!({
        "value": value,
        "until": until,
        "name": name,
        "color": color,
        "eventPHID": event,
    }))
}

/// `getAwayUntil()`: when the user is back, from a valid availability
/// cache, or `None` for available users; users whose cache must be
/// rebuilt from calendar events are left to PHP.
async fn away_until(
    database: &Database,
    user: &Phid,
    now: i64,
) -> Result<Option<Value>, MethodError> {
    let sql = format!(
        "SELECT availabilityCache, availabilityCacheTTL FROM {} WHERE phid = ?",
        database.table("user", "user")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(user.as_str())
        .fetch_one(database.pool())
        .await?;
    let ttl = rows::opt_int(&row, "availabilityCacheTTL")?;
    if ttl.is_some_and(|ttl| ttl > now) {
        let cache = rows::opt_text(&row, "availabilityCache")?
            .and_then(|cache| serde_json::from_str::<Value>(&cache).ok());
        if let Some(cache) = cache {
            return Ok(match cache.get("until") {
                None | Some(Value::Null) => None,
                Some(until) if !php::is_truthy(until) => None,
                Some(until) => Some(until.clone()),
            });
        }
    }
    // rebuildAvailabilityCache(): without invitations, the user is
    // available.
    let sql = format!(
        "SELECT 1 FROM {} WHERE inviteePHID = ? LIMIT 1",
        database.table("calendar", "calendar_eventinvitee")
    );
    let invited = phab_db::sqlx::query(&sql)
        .bind(user.as_str())
        .fetch_optional(database.pool())
        .await?;
    if invited.is_some() {
        return Err(MethodError::Unsupported(
            "availability from calendar events",
        ));
    }
    Ok(None)
}

/// `user.query`.
#[derive(Default)]
pub struct UserQuery {
    /// What computes a profile image the cache lacks.
    pub images: Option<std::sync::Arc<dyn profile_image::ProfileImages>>,
}

impl Method for UserQuery {
    fn name(&self) -> &'static str {
        "user.query"
    }

    fn params(&self) -> &'static [&'static str] {
        &[
            "usernames",
            "emails",
            "realnames",
            "phids",
            "ids",
            "offset",
            "limit",
        ]
    }

    fn application(&self) -> Option<Application> {
        Some(APPLICATION)
    }

    fn execute<'a>(&'a self, request: &'a ApiRequest<'a>) -> MethodFuture<'a> {
        Box::pin(async move {
            let context = request.context;
            let database = &context.database;
            let filters = Filters {
                usernames: string_list(request.value("usernames"))?,
                emails: string_list(request.value("emails"))?,
                realnames: string_list(request.value("realnames"))?,
                phids: string_list(request.value("phids"))?,
                ids: id_list(request.value("ids"))?,
            };
            let phids = user_phids(
                database,
                &filters,
                count(request.value("limit"), 100)?,
                count(request.value("offset"), 0)?,
            )
            .await?;
            let users: Vec<User> = phab_auth::user::load_users_by_phid(database, &phids).await?;
            let users: Vec<User> = phids
                .iter()
                .filter_map(|phid| users.iter().find(|user| &user.phid == phid).cloned())
                .collect();
            let images =
                profile_image::uris_for_conduit(self.images.as_ref(), request, &users).await?;
            let mut results = Vec::with_capacity(phids.len());
            for (user, image) in users.iter().zip(&images) {
                let email = primary_email(database, user).await?;
                let mut result = user_information(&context.config, user, image, email.as_ref())?;
                if let Value::Object(map) = &mut result {
                    map.remove("primaryEmail");
                    if let Some(until) = away_until(database, &user.phid, request.now).await? {
                        map.insert("currentStatus".to_owned(), json!("away"));
                        map.insert("currentStatusUntil".to_owned(), until);
                    }
                }
                results.push(result);
            }
            Ok(Value::Array(results))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_like_php() {
        assert_eq!(count(None, 100), Ok(100));
        assert_eq!(count(Some(&json!(0)), 100), Ok(0));
        assert_eq!(count(Some(&json!("5")), 100), Ok(5));
        assert!(count(Some(&json!(-1)), 100).is_err());
    }

    #[test]
    fn availability_attachments_read_caches_as_php() {
        let available = json!({"value": "available", "until": null, "name": "Available",
            "color": "green", "eventPHID": null});
        assert_eq!(
            availability_attachment(
                &json!({"until": null, "eventPHID": null, "availability": null})
            ),
            Some(available.clone())
        );
        assert_eq!(availability_attachment(&json!([])), Some(available.clone()));
        assert_eq!(availability_attachment(&json!({})), Some(available));
        assert_eq!(
            availability_attachment(&json!({"until": 20, "eventPHID": "PHID-CEVT-x"})),
            Some(
                json!({"value": "busy", "until": 20, "name": "Busy", "color": "orange",
                "eventPHID": "PHID-CEVT-x"})
            )
        );
        assert_eq!(
            availability_attachment(&json!({"until": 20, "availability": "away"}))
                .map(|value| value["color"].clone()),
            Some(json!("red"))
        );
        assert_eq!(
            availability_attachment(&json!({"until": 0, "availability": "dancing"})),
            Some(
                json!({"value": "dancing", "until": null, "name": "dancing", "color": "indigo",
                "eventPHID": null})
            )
        );
        assert_eq!(availability_attachment(&json!({"until": "20"})), None);
        assert_eq!(availability_attachment(&json!([1])), None);
    }
}
