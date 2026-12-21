//! The profile image URI of a user, as `PhabricatorUserProfileImageCacheType`
//! gives it: the cached one when the cache holds a valid entry, else the
//! value PHP computes (`newValueForUsers()`) for users whose picture is a
//! file (a custom one, or a default avatar of the current version):
//! that file's best URI, loaded as the omnipotent viewer (the cache type's
//! viewer), deleted or not. PHP then stores the entry in `user_cache`
//! (which Rust doesn't write: it is a cache). Users whose avatar PHP must
//! compose (`PhabricatorFilesComposeAvatarBuiltinFile::updateUser()`), and
//! pictures whose file is gone (PHP's default image), are `None`.
//!
//! Not for the viewer's own picture in the page's menu, which PHP reads from
//! a stale cache row as it is (see `phui::page`).

use phab_auth::User;
use phab_core::{Config, Phid};
use phab_db::{Database, DbError, rows};

/// `PhabricatorFilesComposeAvatarBuiltinFile::VERSION`.
const AVATAR_VERSION: &str = "v1";

/// The profile image URI of `user`, if Rust knows it.
pub(crate) async fn uri(
    database: &Database,
    config: &Config,
    user: &User,
) -> Result<Option<String>, DbError> {
    if let Some(uri) = phab_app_people::profile_image::cached_uri(database, config, user).await? {
        return Ok(Some(uri));
    }
    let phid = if let Some(phid) = &user.profile_image_phid {
        phid.clone()
    } else {
        match default_avatar(database, user).await? {
            Some(phid) => phid,
            None => return Ok(None),
        }
    };
    Ok(
        phab_app_files::load_by_phids(database, std::slice::from_ref(&phid))
            .await?
            .into_iter()
            .next()
            .map(|file| file.best_uri(config)),
    )
}

/// The user's default avatar file, if it is of the current version.
async fn default_avatar(database: &Database, user: &User) -> Result<Option<Phid>, DbError> {
    let sql = format!(
        "SELECT defaultProfileImagePHID, defaultProfileImageVersion FROM {} WHERE phid = ?",
        database.table("user", "user")
    );
    let Some(row) = phab_db::sqlx::query(&sql)
        .bind(user.phid.as_str())
        .fetch_optional(database.pool())
        .await?
    else {
        return Ok(None);
    };
    let default = rows::opt_text(&row, "defaultProfileImagePHID")?;
    let version = rows::opt_text(&row, "defaultProfileImageVersion")?;
    Ok(match (default, version.as_deref()) {
        (Some(default), Some(AVATAR_VERSION)) if !default.is_empty() => Some(Phid::new(default)),
        _ => None,
    })
}
