//! The profile image URI of a user, as `PhabricatorUserProfileImageCacheType`
//! gives it: the cached one when the cache holds a valid entry, else the
//! value PHP computes (`newValueForUsers()`) for users whose picture is a
//! file (a custom one, or a default avatar of the current version):
//! that file's best URI, loaded as the omnipotent viewer (the cache type's
//! viewer), deleted or not. PHP then stores the entry in `user_cache`
//! (`fillUserCaches()` → `PhabricatorUserCache::writeCaches()`), and so does
//! Rust ([`uri()`]). A picture whose file is gone
//! is PHP's default image (`getDefaultProfileImageURI()`, the Celerity
//! resource `rsrc/image/avatar.png` on the CDN; PHP adds the postprocessor
//! of the viewer whose request fills the cache, which Rust doesn't know
//! here, and which is none for the default theme). Users whose avatar PHP
//! must compose (`PhabricatorFilesComposeAvatarBuiltinFile::updateUser()`)
//! are `None`: PHP draws a new image (GD) and saves it as a new file, and
//! writes it to the user's row. Rust can't draw the same image: the pack of
//! glyphs depends on the order PHP's `FileFinder` lists the pack
//! directories in (the file system's), and the PNG bytes on GD, libpng and
//! zlib (RUST_PORT_STATUS.md, `wip/image-cache`).
//!
//! Not for the viewer's own picture in the page's menu, which PHP reads from
//! a stale cache row as it is (see `phui::page`).

use phab_auth::User;
use phab_core::{Config, Phid};
use phab_db::{Database, DbError, rows};

/// `PhabricatorFilesComposeAvatarBuiltinFile::VERSION`.
const AVATAR_VERSION: &str = "v1";

/// The profile image URI of `user`, if Rust knows it. A value Rust
/// computes is written to the cache, as PHP writes it.
pub(crate) async fn uri(
    database: &Database,
    config: &Config,
    user: &User,
) -> Result<Option<String>, DbError> {
    if let Some(uri) = phab_app_people::profile_image::cached_uri(database, config, user).await? {
        return Ok(Some(uri));
    }
    let Some(uri) = computed_uri(database, config, user).await? else {
        return Ok(None);
    };
    write(database, config, &[(user, &uri)]).await?;
    Ok(Some(uri))
}

/// Writes the computed values (`writeCaches()`, one statement); a version
/// Rust can't compute writes nothing (`cached_uri()` never matches it
/// either).
async fn write(
    database: &Database,
    config: &Config,
    values: &[(&User, &str)],
) -> Result<(), DbError> {
    let raw: Vec<(&str, String)> = values
        .iter()
        .filter_map(|(user, uri)| {
            phab_app_people::profile_image::raw_value(config, user, uri)
                .ok()
                .map(|value| (user.phid.as_str(), value))
        })
        .collect();
    let entries: Vec<(&str, &str)> = raw
        .iter()
        .map(|(phid, value)| (*phid, value.as_str()))
        .collect();
    phab_app_people::profile_image::write_cache(database, config, &entries).await
}

/// The profile image URIs of `users`, as `PhabricatorPeopleQuery` with
/// `needProfileImage()` gives them (`user.query`, `user.whoami`): the
/// cached ones, the others computed and written in one statement when
/// `writes` (not in shadow traffic). `None`, before anything is written,
/// when PHP must compose an avatar for one of them.
pub(crate) async fn uris(
    database: &Database,
    config: &Config,
    users: &[User],
    writes: bool,
) -> Result<Option<Vec<String>>, DbError> {
    let mut found = Vec::with_capacity(users.len());
    let mut missing = Vec::new();
    for user in users {
        if let Some(uri) =
            phab_app_people::profile_image::cached_uri(database, config, user).await?
        {
            found.push(uri);
            continue;
        }
        let Some(uri) = computed_uri(database, config, user).await? else {
            return Ok(None);
        };
        missing.push((user, uri.clone()));
        found.push(uri);
    }
    if writes {
        let values: Vec<(&User, &str)> = missing
            .iter()
            .map(|(user, uri)| (*user, uri.as_str()))
            .collect();
        write(database, config, &values).await?;
    }
    Ok(Some(found))
}

/// `newValueForUsers()` for a user whose picture is a file: its best URI,
/// PHP's default image when the file is gone. `None` when PHP must compose
/// an avatar.
async fn computed_uri(
    database: &Database,
    config: &Config,
    user: &User,
) -> Result<Option<String>, DbError> {
    let phid = if let Some(phid) = &user.profile_image_phid {
        phid.clone()
    } else {
        match default_avatar(database, user).await? {
            Some(phid) => phid,
            None => return Ok(None),
        }
    };
    match phab_app_files::load_by_phids(database, std::slice::from_ref(&phid))
        .await?
        .into_iter()
        .next()
    {
        Some(file) => Ok(Some(file.best_uri(config))),
        None => Ok(default_uri(config)),
    }
}

/// [`uris()`] for the Conduit methods of `phab-app-people`.
#[derive(Debug, Default, Clone, Copy)]
pub struct ProfileImageUris;

impl phab_app_people::profile_image::ProfileImages for ProfileImageUris {
    fn uris<'a>(
        &'a self,
        database: &'a Database,
        config: &'a Config,
        users: &'a [User],
        writes: bool,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Option<Vec<String>>, DbError>> + Send + 'a>,
    > {
        Box::pin(uris(database, config, users, writes))
    }
}

/// `PhabricatorUser::getDefaultProfileImageURI()`, without a
/// postprocessor.
pub(crate) fn default_uri(config: &Config) -> Option<String> {
    let uri = crate::celerity::load()?.uri_for_name("rsrc/image/avatar.png")?;
    config.cdn_uri(&uri).ok()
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
