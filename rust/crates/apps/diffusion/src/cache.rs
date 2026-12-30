//! Reads of `PhabricatorKeyValueDatabaseCache` (`cache_general`), the
//! database level of PHP's immutable and repository graph caches. Rust
//! reads entries PHP wrote, and writes the blame of the web pages
//! ([`write()`]).

use std::io::Read as _;

use phab_conduit::{ApiRequest, MethodError};
use phab_db::rows;
use phab_db::sqlx::Row as _;
use serde_json::Value;

/// `PhabricatorCaches::getNamespace()` as a key prefix, "phabricator:" by
/// default.
fn namespace(request: &ApiRequest<'_>) -> Result<String, MethodError> {
    Ok(
        match request.context.config.value("phabricator.cache-namespace") {
            None => "phabricator:".to_owned(),
            Some(Value::Null) => String::new(),
            Some(Value::String(namespace)) if namespace.is_empty() => String::new(),
            Some(Value::String(namespace)) => format!("{namespace}:"),
            Some(_) => return Err(MethodError::Unsupported("an unusual cache namespace")),
        },
    )
}

/// The most bytes a deflated entry may inflate to. PHP inflates whatever
/// it stored, but a row (a `longblob`) deflated from a run of the same byte
/// may inflate a thousand times its size: past this size Rust doesn't
/// inflate it in memory and leaves the request to PHP. The caches read
/// here (blame, repository graph buckets, inline contexts) stay far below.
pub const MAX_INFLATED_BYTES: u64 = 64 * 1024 * 1024;

/// The most bytes one [`read()`] returns, its entries together (blame reads
/// one entry per path): past it, the request is PHP's.
pub const MAX_READ_BYTES: u64 = 64 * 1024 * 1024;

/// `readCacheData()`: the data of each of `keys` (without the namespace)
/// which has a live entry, in the order of `keys`. Entries which don't
/// inflate are misses, as in PHP; entries which inflate past
/// [`MAX_INFLATED_BYTES`], or together past [`MAX_READ_BYTES`], are PHP's.
pub async fn read(
    request: &ApiRequest<'_>,
    keys: &[String],
) -> Result<Vec<Option<Vec<u8>>>, MethodError> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let namespace = namespace(request)?;
    let database = &request.context.database;
    let sql = format!(
        "SELECT cacheKey, cacheFormat, cacheData, cacheExpires FROM {} WHERE cacheKeyHash IN ({})",
        database.table("cache", "cache_general"),
        phab_db::placeholders(keys.len())
    );
    let full_keys: Vec<String> = keys.iter().map(|key| format!("{namespace}{key}")).collect();
    let found = phab_db::bind_all(
        phab_db::sqlx::query(&sql),
        full_keys
            .iter()
            .map(|key| phab_core::hash::digest_for_index(key.as_bytes())),
    )
    .fetch_all(database.pool())
    .await?;
    let mut cached = Vec::with_capacity(keys.len());
    let mut budget = MAX_READ_BYTES;
    for full_key in &full_keys {
        let Some(row) = found
            .iter()
            .rev()
            .find(|row| rows::text(row, "cacheKey").is_ok_and(|key| key == *full_key))
        else {
            cached.push(None);
            continue;
        };
        let expires = rows::opt_int(row, "cacheExpires")?.unwrap_or(0);
        if expires != 0 && expires < request.now {
            cached.push(None);
            continue;
        }
        let data: Vec<u8> = row
            .try_get::<Vec<u8>, _>("cacheData")
            .map_err(MethodError::internal)?;
        cached.push(decode(&rows::text(row, "cacheFormat")?, data, &mut budget)?);
    }
    Ok(cached)
}

/// The data of an entry in `format`, counted against what the read has
/// left (`budget`): `None` for a miss, PHP's past the budget.
fn decode(format: &str, data: Vec<u8>, budget: &mut u64) -> Result<Option<Vec<u8>>, MethodError> {
    let decoded = match format {
        "raw" => Some(data),
        "deflate" => inflate(&data, MAX_INFLATED_BYTES.min(*budget))?,
        _ => None,
    };
    let size = decoded.as_ref().map_or(0, |data| data.len() as u64);
    if size > *budget {
        return Err(MethodError::Unsupported(
            "cache entries which together pass the size Rust reads in memory",
        ));
    }
    *budget -= size;
    Ok(decoded)
}

/// Inflates a `deflate` entry: `None` when it doesn't inflate (PHP's
/// miss), PHP's when it would inflate past `cap` bytes; at most `cap + 1`
/// bytes are inflated.
fn inflate(data: &[u8], cap: u64) -> Result<Option<Vec<u8>>, MethodError> {
    let mut inflated = Vec::new();
    if flate2::read::DeflateDecoder::new(data)
        .take(cap + 1)
        .read_to_end(&mut inflated)
        .is_err()
    {
        return Ok(None);
    }
    if inflated.len() as u64 > cap {
        return Err(MethodError::Unsupported(
            "a cache entry which inflates past the size Rust reads in memory",
        ));
    }
    Ok(Some(inflated))
}

/// `setKeys()` of `PhabricatorKeyValueDatabaseCache` with a time to live:
/// each value (`key` without the namespace) deflated when that halves it
/// (`maybeDeflateData()`), expiring `ttl` seconds from now. Nothing is
/// written on a read-only install (the caller leaves those to PHP).
pub async fn write(
    request: &ApiRequest<'_>,
    entries: &[(String, Vec<u8>)],
    ttl: i64,
) -> Result<(), MethodError> {
    if entries.is_empty() {
        return Ok(());
    }
    if request.context.config.is_read_only() {
        return Err(MethodError::Unsupported(
            "cache writes on a read-only install",
        ));
    }
    let namespace = namespace(request)?;
    let database = &request.context.database;
    let sql = format!(
        "INSERT INTO {} (cacheKeyHash, cacheKey, cacheFormat, cacheData, cacheCreated, \
         cacheExpires) VALUES {} ON DUPLICATE KEY UPDATE cacheKey = VALUES(cacheKey), \
         cacheFormat = VALUES(cacheFormat), cacheData = VALUES(cacheData), \
         cacheCreated = VALUES(cacheCreated), cacheExpires = VALUES(cacheExpires)",
        database.table("cache", "cache_general"),
        vec!["(?, ?, ?, ?, ?, ?)"; entries.len()].join(", ")
    );
    let mut query = phab_db::sqlx::query(&sql);
    for (key, value) in entries {
        let full_key = format!("{namespace}{key}");
        let (format, data) = match phab_diff::deflate::maybe_deflate(value) {
            Some(deflated) => ("deflate", deflated),
            None => ("raw", value.clone()),
        };
        query = query
            .bind(phab_core::hash::digest_for_index(full_key.as_bytes()))
            .bind(full_key)
            .bind(format)
            .bind(data)
            .bind(request.now)
            .bind(request.now + ttl);
    }
    query.execute(database.pool()).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    fn deflate(data: &[u8]) -> Vec<u8> {
        let mut encoder =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }

    /// A small entry inflates; one which inflates past the cap (a megabyte
    /// of zeros deflated to about a kilobyte) is PHP's, without inflating
    /// more than the cap; bytes which aren't deflated are a miss.
    #[test]
    fn inflation_is_capped() {
        assert_eq!(
            inflate(&deflate(b"blame"), 1024).unwrap(),
            Some(b"blame".to_vec())
        );
        assert_eq!(
            inflate(&deflate(&[b'x'; 1024]), 1024).unwrap(),
            Some(vec![b'x'; 1024])
        );
        let bomb = deflate(&vec![0; 1 << 20]);
        assert!(bomb.len() < 4096, "{}", bomb.len());
        assert!(matches!(
            inflate(&bomb, 1024),
            Err(MethodError::Unsupported(_))
        ));
        assert!(matches!(
            inflate(&bomb, MAX_INFLATED_BYTES),
            Ok(Some(data)) if data.len() == 1 << 20
        ));
        assert_eq!(inflate(b"\xff\xfe not deflate", 1024).unwrap(), None);
    }

    /// `wip/people-tail-5` review: entries are counted together, so that
    /// a read of many keys inflates at most the read's budget.
    #[test]
    fn reads_have_a_budget() {
        let entry = deflate(&vec![0; 40 << 20]);
        let mut budget = MAX_READ_BYTES;
        assert!(matches!(
            decode("deflate", entry.clone(), &mut budget),
            Ok(Some(data)) if data.len() == 40 << 20
        ));
        assert_eq!(budget, MAX_READ_BYTES - (40 << 20));
        assert!(matches!(
            decode("deflate", entry, &mut budget),
            Err(MethodError::Unsupported(_))
        ));
        let mut small = 4;
        assert!(matches!(
            decode("raw", b"blame".to_vec(), &mut small),
            Err(MethodError::Unsupported(_))
        ));
        assert_eq!(decode("other", b"x".to_vec(), &mut small).unwrap(), None);
    }
}
