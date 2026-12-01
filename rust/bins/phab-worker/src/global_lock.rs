//! `PhabricatorGlobalLock`: the MySQL named locks (`GET_LOCK()`) the
//! trigger daemon and the garbage collectors take, under PHP's names, so a
//! PHP daemon and a Rust one never run the same phase at once.

use phab_core::hash::digest_to_length;
use phab_db::sqlx::pool::PoolConnection;
use phab_db::sqlx::{self, MySql};
use phab_db::{Database, DbError};

/// `PhabricatorGlobalLock::newLock($name, $parameters)`:
/// `ph:<namespace digest>:<digest of "name(key=json, ...)">`, the parameters
/// sorted by key. Every value here is a string `phutil_json_encode()` quotes
/// without escaping anything (collector constants).
pub fn lock_name(namespace: &str, name: &str, parameters: &[(&str, &str)]) -> String {
    let digest = |text: &str| {
        let bytes = digest_to_length(text.as_bytes(), 20).unwrap_or_default();
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let mut parameters = parameters.to_vec();
    parameters.sort_unstable();
    let parts: Vec<String> = parameters
        .iter()
        .map(|(key, value)| format!("{key}=\"{value}\""))
        .collect();
    let local = format!("{name}({})", parts.join(", "));
    format!("ph:{}:{}", digest(namespace), digest(&local))
}

/// A held lock, on a connection of its own.
pub struct GlobalLock {
    connection: PoolConnection<MySql>,
    name: String,
}

impl GlobalLock {
    /// `lock($wait)`: `None` when another process keeps the lock for
    /// `wait` seconds (PHP's `PhutilLockException`).
    pub async fn lock(
        database: &Database,
        name: &str,
        parameters: &[(&str, &str)],
        wait: i64,
    ) -> Result<Option<Self>, DbError> {
        let name = lock_name(database.namespace(), name, parameters);
        let mut connection = database.pool().acquire().await?;
        let held: Option<i64> = sqlx::query_scalar("SELECT GET_LOCK(?, ?)")
            .bind(&name)
            .bind(wait)
            .fetch_one(&mut *connection)
            .await?;
        if held != Some(1) {
            return Ok(None);
        }
        Ok(Some(Self { connection, name }))
    }

    /// `unlock()`.
    pub async fn unlock(mut self) -> Result<(), DbError> {
        sqlx::query("SELECT RELEASE_LOCK(?)")
            .bind(&self.name)
            .execute(&mut *self.connection)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_locks_like_php() {
        // PhabricatorGlobalLock::newLock('gc', array('collector' => 'x')),
        // in the "phabricator" namespace.
        let name = lock_name("phabricator", "gc", &[("collector", "files.ttl")]);
        let parts: Vec<&str> = name.split(':').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0], "ph");
        assert_eq!(parts[1].len(), 20);
        assert_eq!(parts[2].len(), 20);
        assert_ne!(
            name,
            lock_name("phabricator", "gc", &[("collector", "files.externalttl")])
        );
        // Without parameters: "trigger()", as the Harbormaster locks name
        // theirs.
        let bare = lock_name("phabricator", "trigger", &[]);
        let digest = digest_to_length(b"trigger()", 20).unwrap();
        assert!(bare.ends_with(&String::from_utf8(digest).unwrap()));
    }
}
