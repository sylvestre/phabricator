//! `differential.setdiffproperty`
//! (`DifferentialSetDiffPropertyConduitAPIMethod`): a JSON property of a
//! diff, saved as a plain `differential_diffproperty` row.
//!
//! Ported: every parameter. Left to PHP: values which are not strings,
//! JSON PHP and serde may read differently (scalars, deep nesting, lone
//! surrogates, floats but those written as integers with a zero fraction),
//! diffs hidden by a policy exception, and revisions the viewer can see
//! but not edit (a policy exception too).
//!
//! moz-phab sends the commit times of `local:commits` as Python floats
//! (`"time": 1795176000.0`): PHP decodes them to floats, which
//! `json_encode()` writes back without their fraction (`1795176000`, no
//! `JSON_PRESERVE_ZERO_FRACTION`), as the integer they equal.

use phab_conduit::{ApiRequest, Application, Method, MethodError, MethodFuture};
use phab_db::rows;
use serde_json::Value;

use crate::diff_editor;

const ERR_NOT_FOUND: &str = "ERR_NOT_FOUND";
const ERR_PERMISSIONS: &str = "ERR_PERMISSIONS";
const ERR_INVALID_DATA: &str = "ERR_INVALID_DATA";
const ERR_NO_NAME: &str = "ERR_NO_NAME";

fn conduit_error(code: &str) -> MethodError {
    MethodError::Conduit {
        code: code.to_owned(),
        info: None,
    }
}

/// The longest integral part of a float [`integral_floats()`] reads: both
/// parsers read it exactly, and PHP writes it without an exponent.
const FLOAT_DIGITS: usize = 15;

/// Whether every number of the JSON text `data` which serde and PHP read
/// as a float is an integer with a zero fraction (`1795176000.0`), which
/// both read exactly. Exponents, other fractions, `-0.0` and integers too
/// long for an `int` (which both read as floats too) are not.
fn integral_floats(data: &str) -> bool {
    let bytes = data.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'"' => {
                at += 1;
                while at < bytes.len() && bytes[at] != b'"' {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
                at += 1;
            }
            b'-' | b'0'..=b'9' => {
                let start = at;
                while at < bytes.len()
                    && matches!(bytes[at], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
                {
                    at += 1;
                }
                if !integral_number(&data[start..at]) {
                    return false;
                }
            }
            _ => at += 1,
        }
    }
    true
}

/// A number token of [`integral_floats()`]: an integer, which serde reads
/// as one when it fits (larger ones are refused once read), or an integer
/// of at most [`FLOAT_DIGITS`] digits with a fraction of zeros.
fn integral_number(token: &str) -> bool {
    let Some((integer, fraction)) = token.split_once('.') else {
        return !token.contains(['e', 'E']);
    };
    let digits = integer.strip_prefix('-').unwrap_or(integer);
    !fraction.is_empty()
        && fraction.bytes().all(|byte| byte == b'0')
        && !digits.is_empty()
        && digits.len() <= FLOAT_DIGITS
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'))
        // `-0.0` is written `-0`.
        && integer != "-0"
}

/// The value with its floats, known to be integral, as the integers PHP
/// writes them as.
fn floats_as_integers(value: Value) -> Value {
    match value {
        Value::Number(number) => match number.as_f64() {
            #[allow(clippy::cast_possible_truncation)]
            Some(float) if !number.is_i64() && !number.is_u64() => Value::from(float as i64),
            _ => Value::Number(number),
        },
        Value::Array(items) => Value::Array(items.into_iter().map(floats_as_integers).collect()),
        Value::Object(entries) => Value::Object(
            entries
                .into_iter()
                .map(|(key, value)| (key, floats_as_integers(value)))
                .collect(),
        ),
        other => other,
    }
}

/// `phutil_json_decode()` of the data: an array, or `ERR_INVALID_DATA`.
/// Integral floats become the integers PHP writes them as; other floats
/// stay, for the encoder to write or leave to PHP.
fn decode(data: &str) -> Result<Value, MethodError> {
    match serde_json::from_str::<Value>(data) {
        Ok(value @ (Value::Array(_) | Value::Object(_))) if integral_floats(data) => {
            Ok(floats_as_integers(value))
        }
        Ok(value @ (Value::Array(_) | Value::Object(_))) => Ok(value),
        // PHP hands scalars to PhutilJSONParser, which refuses them one way
        // or another (a parse error, or "is not a valid JSON object").
        Ok(_) => Err(conduit_error(ERR_INVALID_DATA)),
        Err(error) => {
            let message = error.to_string();
            if message.contains("recursion") || message.contains("surrogate") {
                Err(MethodError::Unsupported("JSON serde reads differently"))
            } else {
                Err(conduit_error(ERR_INVALID_DATA))
            }
        }
    }
}

/// The diff ID: an integer or its digits.
fn diff_id(value: Option<&Value>) -> Result<i64, MethodError> {
    match value {
        Some(Value::Number(number)) => number.as_i64(),
        Some(Value::String(text))
            if !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            text.parse().ok()
        }
        _ => None,
    }
    .filter(|id| *id >= 0)
    .ok_or(MethodError::Unsupported("diff IDs which are not integers"))
}

/// `differential.setdiffproperty`.
pub struct SetDiffProperty;

impl SetDiffProperty {
    async fn run(request: &ApiRequest<'_>) -> Result<Value, MethodError> {
        let actor = diff_editor::actor_phid(request)?;
        let name = match request.value("name") {
            None | Some(Value::Null) => return Err(conduit_error(ERR_NO_NAME)),
            Some(Value::String(name)) if name.is_empty() => {
                return Err(conduit_error(ERR_NO_NAME));
            }
            Some(Value::String(name)) => name.clone(),
            Some(_) => return Err(MethodError::Unsupported("names which are not strings")),
        };
        let Some(Value::String(data)) = request.value("data") else {
            return Err(MethodError::Unsupported("data which is not a string"));
        };
        let data = decode(data)?;
        let encoded = diff_editor::encode(&data)?;
        if name.chars().count() > 128 {
            return Err(MethodError::Unsupported("values longer than their column"));
        }
        let id = diff_id(request.value("diff_id"))?;
        let diff = crate::diff_search::execute_one(request, id)
            .await?
            .ok_or_else(|| conduit_error(ERR_NOT_FOUND))?;
        let database = &request.context.database;
        if let Some(revision_id) = diff.revision_id.filter(|id| *id != 0) {
            let revisions = crate::storage::load_revisions_by_id(database, &[revision_id]).await?;
            let Some(revision) = revisions.into_iter().next() else {
                return Err(conduit_error(ERR_PERMISSIONS));
            };
            let config = &request.context.config;
            let visible = crate::storage::visible_revisions(
                database,
                config,
                &request.viewer,
                vec![revision.clone()],
                request.now,
            )
            .await
            .map_err(MethodError::internal)?;
            let editable =
                crate::storage::can_edit(database, config, &request.viewer, &revision, request.now)
                    .await
                    .map_err(MethodError::internal)?;
            if visible.is_empty() || !editable {
                return Err(MethodError::Unsupported(
                    "revisions the viewer can't edit, a policy exception",
                ));
            }
        } else if diff.author_phid.as_deref() != Some(actor.as_str()) {
            return Err(conduit_error(ERR_PERMISSIONS));
        }
        let table = database.table("differential", "differential_diffproperty");
        let sql = format!("SELECT id FROM {table} WHERE diffID = ? AND name = ?");
        let existing = phab_db::sqlx::query(&sql)
            .bind(id)
            .bind(&name)
            .fetch_optional(database.pool())
            .await?;
        match existing {
            Some(row) => {
                phab_db::sqlx::query(&format!(
                    "UPDATE {table} SET data = ?, dateModified = ? WHERE id = ?"
                ))
                .bind(&encoded)
                .bind(request.now)
                .bind(rows::int(&row, "id")?)
                .execute(database.pool())
                .await?;
            }
            None => {
                phab_db::sqlx::query(&format!(
                    "INSERT INTO {table} (diffID, name, data, dateCreated, dateModified) \
                     VALUES (?, ?, ?, ?, ?)"
                ))
                .bind(id)
                .bind(&name)
                .bind(&encoded)
                .bind(request.now)
                .bind(request.now)
                .execute(database.pool())
                .await?;
            }
        }
        Ok(Value::Null)
    }
}

impl Method for SetDiffProperty {
    fn name(&self) -> &'static str {
        "differential.setdiffproperty"
    }

    fn params(&self) -> &'static [&'static str] {
        &["diff_id", "name", "data"]
    }

    fn application(&self) -> Option<Application> {
        Some(crate::search::APPLICATION)
    }

    fn error_types(&self) -> &'static [(&'static str, &'static str)] {
        &[
            (ERR_NOT_FOUND, "Diff was not found."),
            (
                ERR_PERMISSIONS,
                "You do not have permission to modify this diff.",
            ),
            (ERR_INVALID_DATA, "Property data is not valid JSON."),
            (ERR_NO_NAME, "Name cannot be empty."),
        ]
    }

    fn execute<'a>(&'a self, request: &'a ApiRequest<'a>) -> MethodFuture<'a> {
        Box::pin(Self::run(request))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn decodes_arrays_only() {
        assert_eq!(decode(r#"{"a": [1]}"#).unwrap(), json!({"a": [1]}));
        assert!(matches!(
            decode("nope"),
            Err(MethodError::Conduit { code, .. }) if code == ERR_INVALID_DATA
        ));
        for scalar in ["5", "\"x\"", "null", "true"] {
            assert!(matches!(
                decode(scalar),
                Err(MethodError::Conduit { code, .. }) if code == ERR_INVALID_DATA
            ));
        }
    }

    /// What PHP 8.4 writes back (`serialize_precision` -1): integral floats
    /// as integers, fractions in fixed notation; the others are left to
    /// PHP.
    #[test]
    fn writes_integral_floats_as_php() {
        let encoded = |data: &str| diff_editor::encode(&decode(data).unwrap());
        assert_eq!(
            encoded(r#"{"abc": {"time": 1795176000.0, "n": [0.0, -12.00, 1]}}"#).unwrap(),
            r#"{"abc":{"time":1795176000,"n":[0,-12,1]}}"#
        );
        assert_eq!(
            encoded(r#"{"a": "1.5", "b\"1.5": 999999999999999.0}"#).unwrap(),
            r#"{"a":"1.5","b\"1.5":999999999999999}"#
        );
        // Fractions between 1e-4 and 1e15 are printed alike.
        assert_eq!(
            encoded(r#"{"t": [1795176000.5, -0.25, 0.0001, 0.1, 999999999999999.9]}"#).unwrap(),
            r#"{"t":[1795176000.5,-0.25,0.0001,0.1,999999999999999.9]}"#
        );
        // PHP writes 1.0e+25, -0, 1.0e-5, 1000000000000000 (exact, but not
        // shown to be), 1.2345678901234567e+19 and 1000.
        for data in [
            "[1e25]",
            "[-0.0]",
            "[0.00001]",
            "[1000000000000000.0]",
            "[12345678901234567890]",
            "[1.0e3]",
        ] {
            assert!(
                matches!(encoded(data), Err(MethodError::Unsupported(_))),
                "{data}"
            );
        }
    }
}
