//! Read side of `PhabricatorUserProfileImageCacheType`.
//!
//! PHP caches each user's profile image URI in `user_cache`, prefixed with a
//! version derived from the CDN URI, `cluster.instance` and the profile image
//! PHID. Building a missing entry means loading files (`phab-web`'s
//! `profile_images`) and possibly composing an avatar, which PHP does; the
//! entry is then written as PHP writes it ([`write_cache()`]).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use phab_auth::User;
use phab_conduit::MethodError;
use phab_core::{Config, hash};
use phab_db::phpser::Value;
use phab_db::{Database, DbError, phpser, rows};

/// `PhabricatorUserProfileImageCacheType::KEY_URI`.
pub const CACHE_KEY: &str = "user.profile.image.uri.v1";
/// `PhabricatorUserProfileImageCacheType::CACHETYPE`.
pub const CACHE_TYPE: &str = "user.profile";

/// `PhabricatorUserProfileImageCacheType::getCacheVersion()`.
pub fn cache_version(
    config: &Config,
    user: &User,
) -> Result<String, phab_core::config::ConfigError> {
    let parts = Value::list([
        Value::str(&config.cdn_uri("/")?),
        Value::from(config.string("cluster.instance")),
        Value::from(
            user.profile_image_phid
                .as_ref()
                .map(phab_core::Phid::as_str),
        ),
    ]);
    Ok(hash::digest_for_index(&phpser::serialize(&parts)))
}

/// The cached URI if the cache holds a valid entry for `user`.
pub async fn cached_uri(
    database: &Database,
    config: &Config,
    user: &User,
) -> Result<Option<String>, DbError> {
    let sql = format!(
        "SELECT cacheData, cacheType FROM {} WHERE cacheIndex IN (?) AND userPHID IN (?)",
        database.table("user", "user_cache")
    );
    let rows = phab_db::sqlx::query(&sql)
        .bind(hash::digest_for_index(CACHE_KEY.as_bytes()))
        .bind(user.phid.as_str())
        .fetch_all(database.pool())
        .await?;
    let Ok(version) = cache_version(config, user) else {
        return Ok(None);
    };
    for row in rows {
        if rows::text(&row, "cacheType")? != CACHE_TYPE {
            continue;
        }
        let Some(data) = rows::opt_text(&row, "cacheData")? else {
            continue;
        };
        let mut parts = data.splitn(2, ',');
        let stored_version = parts.next().unwrap_or_default();
        if stored_version == version {
            // getValueFromStorage(): the last part, which is the whole value
            // when there is no comma.
            return Ok(Some(parts.next().unwrap_or(stored_version).to_owned()));
        }
    }
    Ok(None)
}

/// Whether `user_cache` holds a row of the profile image for `user`, valid
/// or not (`PhabricatorUserCache::readCaches()` reads it without checking
/// its version).
pub async fn has_cache_row(database: &Database, user: &User) -> Result<bool, DbError> {
    let sql = format!(
        "SELECT 1 FROM {} WHERE userPHID = ? AND cacheType = ? AND cacheIndex = ? LIMIT 1",
        database.table("user", "user_cache")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(user.phid.as_str())
        .bind(CACHE_TYPE)
        .bind(hash::digest_for_index(CACHE_KEY.as_bytes()))
        .fetch_optional(database.pool())
        .await?
        .is_some())
}

/// What [`ProfileImages::uris()`] returns.
pub type UrisFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Option<Vec<String>>, DbError>> + Send + 'a>>;

/// What computes the profile image URIs the cache lacks: `phab-web`'s,
/// which loads files (this crate can't depend on the files crate).
pub trait ProfileImages: Send + Sync {
    /// The URIs of `users`, in their order, the missing entries written
    /// when `writes`; `None`, before anything is written, when PHP must
    /// compose an avatar.
    fn uris<'a>(
        &'a self,
        database: &'a Database,
        config: &'a Config,
        users: &'a [User],
        writes: bool,
    ) -> UrisFuture<'a>;
}

/// The profile image URIs of `users` for `user.whoami` and `user.query`
/// (`needProfileImage()`): with `images`, as PHP computes and caches them;
/// without, only valid cache entries. A user Rust can't give a URI is
/// PHP's.
pub async fn uris_for_conduit(
    images: Option<&Arc<dyn ProfileImages>>,
    request: &phab_conduit::ApiRequest<'_>,
    users: &[User],
) -> Result<Vec<String>, MethodError> {
    let context = request.context;
    let unsupported = || MethodError::Unsupported("profile images PHP must compose");
    if let Some(images) = images {
        let writes = request.writes == phab_auth::Writes::Allowed;
        return images
            .uris(&context.database, &context.config, users, writes)
            .await?
            .ok_or_else(unsupported);
    }
    let mut found = Vec::with_capacity(users.len());
    for user in users {
        found.push(
            cached_uri(&context.database, &context.config, user)
                .await?
                .ok_or(MethodError::Unsupported(
                    "profile image cache needs a rebuild",
                ))?,
        );
    }
    Ok(found)
}

/// The raw cache value of `uri`, as `newValueForUsers()` makes it:
/// `<version>,<uri>`.
pub fn raw_value(
    config: &Config,
    user: &User,
    uri: &str,
) -> Result<String, phab_core::config::ConfigError> {
    Ok(format!("{},{uri}", cache_version(config, user)?))
}

/// `PhabricatorUserCache::writeCaches()` of profile image entries
/// (`(userPHID, raw value)`), in one statement as PHP chunks them; nothing
/// on a read-only install (`PhabricatorEnv::isReadOnly()`).
pub async fn write_cache(
    database: &Database,
    config: &Config,
    entries: &[(&str, &str)],
) -> Result<(), DbError> {
    if entries.is_empty() || config.is_read_only() {
        return Ok(());
    }
    let sql = format!(
        "INSERT INTO {} (userPHID, cacheIndex, cacheKey, cacheData, cacheType) VALUES {} \
         ON DUPLICATE KEY UPDATE cacheData = VALUES(cacheData), cacheType = VALUES(cacheType)",
        database.table("user", "user_cache"),
        vec!["(?, ?, ?, ?, ?)"; entries.len()].join(", ")
    );
    let index = hash::digest_for_index(CACHE_KEY.as_bytes());
    let mut query = phab_db::sqlx::query(&sql);
    for (user_phid, value) in entries {
        query = query
            .bind(*user_phid)
            .bind(&index)
            .bind(CACHE_KEY)
            .bind(*value)
            .bind(CACHE_TYPE);
    }
    query.execute(database.pool()).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use phab_core::Phid;
    use serde_json::json;

    use super::*;

    fn user(profile_image_phid: Option<&str>) -> User {
        User {
            id: 1,
            phid: Phid::new("PHID-USER-alice"),
            user_name: "alice".to_owned(),
            real_name: String::new(),
            profile_image_phid: profile_image_phid.map(Phid::new),
            is_system_agent: false,
            is_disabled: false,
            is_admin: false,
            is_email_verified: true,
            is_approved: true,
            is_mailing_list: false,
        }
    }

    #[test]
    fn versions_match_php() {
        let mut config = Config::default();
        config.push_layer(
            "test",
            serde_json::Map::from_iter([(
                "phabricator.base-uri".to_owned(),
                json!("http://phabricator.test/"),
            )]),
        );
        // PhabricatorHash::digestForIndex(phpser::serialize(
        //   array('http://phabricator.test/', null, null)))
        assert_eq!(cache_version(&config, &user(None)).unwrap(), "fQDBd9WAdWy_");
        // ... array('http://phabricator.test/', null, 'PHID-FILE-abc')
        assert_eq!(
            cache_version(&config, &user(Some("PHID-FILE-abc"))).unwrap(),
            "Mt_KY4tJ8.e9"
        );
    }
}
