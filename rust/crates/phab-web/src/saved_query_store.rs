//! Saving a `PhabricatorSavedQuery` (a `search_savedquery` row) as
//! `PhabricatorSavedQuery::save()` does: its key is the index digest of
//! the engine's class and the PHP serialization of its parameters, which
//! are stored with `phutil_json_encode()`.
//!
//! The parameters are JSON values as PHP holds them once decoded
//! (`json_decode($parameters, true)`). Floats, which PHP serializes and
//! encodes in its own way, are not reproduced: saving them is left to PHP.

use phab_core::{hash, php};
use phab_db::phpser::{self, Key};
use phab_db::{Database, DbError};
use serde_json::{Map, Value};

use crate::error::PageError;

/// `serialize()` of the PHP value a decoded JSON value is; `None` for
/// numbers which aren't integers PHP would hold as such.
fn to_php(value: &Value) -> Option<phpser::Value> {
    Some(match value {
        Value::Null => phpser::Value::Null,
        Value::Bool(flag) => phpser::Value::Bool(*flag),
        Value::Number(number) => phpser::Value::Int(number.as_i64()?),
        Value::String(text) => phpser::Value::Str(text.as_bytes().to_vec()),
        Value::Array(list) => phpser::Value::Array(
            list.iter()
                .enumerate()
                .map(|(index, item)| Some((Key::Int(i64::try_from(index).ok()?), to_php(item)?)))
                .collect::<Option<_>>()?,
        ),
        Value::Object(map) => phpser::Value::Array(
            map.iter()
                .map(|(key, item)| Some((Key::from_bytes(key.as_bytes().to_vec()), to_php(item)?)))
                .collect::<Option<_>>()?,
        ),
    })
}

/// The `queryKey` of a query of `engine` with these parameters.
pub(crate) fn query_key(engine: &str, parameters: &Map<String, Value>) -> Option<String> {
    let serialized = phpser::serialize(&to_php(&Value::Object(parameters.clone()))?);
    let mut message = engine.as_bytes().to_vec();
    message.extend_from_slice(&serialized);
    Some(hash::digest_for_index(&message))
}

/// Inserts the query (`$saved->setID(null)->save()`) and returns its key.
/// A query saved before (the same key) is left as it is, as PHP ignores
/// the duplicate key. `date_created` is the creation date of the query
/// the new one copies, which Lisk keeps; a new query gets `now`.
///
/// # Errors
///
/// [`PageError::Fallback`] before anything is written for parameters Rust
/// doesn't reproduce (floats), and database errors.
pub(crate) async fn save(
    database: &Database,
    engine: &str,
    parameters: &Map<String, Value>,
    date_created: Option<i64>,
    now: i64,
) -> Result<String, PageError> {
    let key = query_key(engine, parameters).ok_or(PageError::Fallback(
        "saved query parameters Rust doesn't serialize",
    ))?;
    let encoded = php::json_encode(&php::round_trip(&Value::Object(parameters.clone())));
    let sql = format!(
        "INSERT INTO {} (engineClassName, parameters, dateCreated, dateModified, queryKey) \
         VALUES (?, ?, ?, ?, ?)",
        database.table("search", "search_savedquery")
    );
    let result = phab_db::sqlx::query(&sql)
        .bind(engine)
        .bind(&encoded)
        .bind(date_created.filter(|date| *date != 0).unwrap_or(now))
        .bind(now)
        .bind(&key)
        .execute(database.pool())
        .await;
    match result {
        Ok(_) => Ok(key),
        // `AphrontDuplicateKeyQueryException`: a repeated search.
        Err(phab_db::sqlx::Error::Database(error)) if error.is_unique_violation() => Ok(key),
        Err(error) => Err(PageError::from(DbError::from(error))),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn map(value: Value) -> Map<String, Value> {
        match value {
            Value::Object(map) => map,
            _ => unreachable!(),
        }
    }

    #[test]
    fn keys_digest_the_php_serialization() {
        // `PhabricatorHash::digestForIndex(
        //    'PhabricatorSearchApplicationSearchEngine'.serialize(['query' => 'crash']))`.
        let message = b"PhabricatorSearchApplicationSearchEnginea:1:{s:5:\"query\";s:5:\"crash\";}";
        assert_eq!(
            query_key(
                "PhabricatorSearchApplicationSearchEngine",
                &map(json!({"query": "crash"}))
            ),
            Some(hash::digest_for_index(message))
        );
        // Keys which are canonical integers are integers in PHP.
        let message = b"Ea:2:{s:5:\"types\";a:1:{i:0;s:4:\"DREV\";}i:7;N;}";
        assert_eq!(
            query_key("E", &map(json!({"types": ["DREV"], "7": null}))),
            Some(hash::digest_for_index(message))
        );
        assert_eq!(query_key("E", &map(json!({"limit": 1.5}))), None);
    }
}
