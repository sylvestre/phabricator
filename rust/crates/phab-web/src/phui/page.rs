//! `PhabricatorStandardPageView`: the document around a page of the
//! Phabricator style, with its head (favicons, Celerity resources), the
//! main menu (`PhabricatorMainMenuView` and its bar extensions: the
//! notification bubble, the search, the favorites and account menus),
//! the message of the day, the side navigation and crumbs, and the
//! Javelin initializers at the end.
//!
//! What it loads ([`Chrome::load()`]) falls back to PHP for the viewers
//! and installs it doesn't draw like PHP: administrators whose setup
//! issues PHP hasn't recorded since the configuration last changed
//! ([`setup_issue_count()`]), read-only cluster databases, uncached
//! favicons and profile images, and the settings
//! [`crate::hovercard::viewer_time_zone()`] leaves to PHP.

use axum::http::HeaderMap;
use phab_core::Config;
use serde_json::{Value, json};

use super::views::{Action, Button, Crumb, CrumbAction, Icon, ListItem, ObjectItem, ObjectList};
use super::{A, Attrs, Resources, TagView, div, javelin_tag, phutil_tag};
use crate::celerity::{self, ResourceMap};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorMainMenuSearchView::DEFAULT_APPLICATION_ICON`.
const DEFAULT_APPLICATION_ICON: &str = "fa-dot-circle-o";

/// The application of a page, as its chrome shows it.
#[derive(Debug, Clone)]
pub(crate) struct Application {
    pub(crate) class: &'static str,
    pub(crate) name: &'static str,
    pub(crate) icon: &'static str,
    /// `getTitleGlyph()`.
    pub(crate) glyph: &'static str,
    /// Whether `getApplicationSearchDocumentTypes()` isn't empty.
    pub(crate) searchable: bool,
    /// `getHelpDocumentationArticles()`: name and URI.
    pub(crate) help: &'static [(&'static str, &'static str)],
}

/// `PhabricatorDifferentialApplication`.
pub(crate) const DIFFERENTIAL: Application = Application {
    class: "PhabricatorDifferentialApplication",
    name: "Differential",
    icon: "fa-cog",
    glyph: "\u{2699}",
    searchable: true,
    help: &[(
        "Differential User Guide",
        "https://secure.phabricator.com/diviner/find/?name=Differential%20User%20Guide&type=article&jump=1",
    )],
};

/// Differential as the chrome of its dialogs' pages
/// (`PhabricatorController::willSendResponse()`), whose titles name no
/// application.
pub(crate) const DIFFERENTIAL_DIALOG: Application = Application {
    name: "",
    glyph: "",
    ..DIFFERENTIAL
};

/// A favorites menu entry, as `newNavigationView()` lists it.
#[derive(Debug, Clone)]
pub(crate) enum Favorite {
    Link {
        name: String,
        icon: String,
        uri: String,
    },
    Label(String),
    Divider,
}

/// What the chrome of a page shows of the viewer and the install.
#[derive(Debug, Clone)]
pub(crate) struct Chrome {
    user_name: String,
    real_name: String,
    user_id: i64,
    csrf_token: String,
    profile_image: String,
    /// The unread notification count, when Notifications is installed
    /// for the viewer.
    notifications: Option<i64>,
    /// The open setup issues an administrator's menu counts.
    setup_issues: Option<usize>,
    /// Whether the viewer is an administrator, whose pages check the
    /// protocol (`setup-check-https`), and whether the request came over
    /// HTTPS.
    admin: bool,
    server_https: bool,
    /// Whether the viewer's primary address is unverified, which the menu
    /// shows with a link to their addresses.
    unverified: bool,
    /// A logged-out viewer (`!isLoggedIn()`), whose main menu has only the
    /// brand on the pages of `PhabricatorAuthController`s.
    anonymous: bool,
    /// The "Log In" button of a logged-out viewer on the pages of a public
    /// install (`PhabricatorAuthMainMenuBarExtension`): its link, to the
    /// login page with the page's path as `next`. `None` on the pages of
    /// `PhabricatorAuthController`s, which show only the brand.
    login_uri: Option<String>,
    /// A logged-out viewer of a public install: the main menu has the
    /// application and search menus (`render()` with `policy.allow-public`),
    /// and the "Log In" button when [`Self::login_uri`] is set.
    public_menu: bool,
    /// Whether the install is in read-only mode (`cluster.read-only`).
    read_only: bool,
    /// 76, 120 and 152 pixel icons, the 64 pixel favicon and the one
    /// with the unread dot.
    favicons: [String; 5],
    favorites: Option<Vec<Favorite>>,
    /// `getTimeZoneOffset()`, in JavaScript's minutes.
    time_zone_offset: i64,
    ignore_offset: Value,
    hisec: bool,
    search_scope: String,
    /// `loadEnabledNamedQueries()` of the fulltext engine: keys and names.
    scope_queries: Vec<(String, String)>,
    monospaced: Option<String>,
    title_glyphs: bool,
    zone: jiff::tz::TimeZone,
    /// `time-format`: `g:i A` (false) or `H:i` (true).
    time_24h: bool,
    /// `date-format`, as PHP's `date()` takes it.
    date_format: &'static str,
    /// `week-start-day`, as the date picker gets it.
    week_start: Value,
    now: i64,
    theme: String,
    /// The Fabrique logo, from the file domain the page's policy allows.
    brand_image: String,
    motd: Option<(String, String)>,
    /// `renderFooter()`: the footer items, rendered.
    footer: Option<String>,
    map: std::sync::Arc<ResourceMap>,
}

/// `renderFooter()`: the links (or text) of `ui.footer-items`.
fn footer(config: &Config) -> Result<Option<String>, PageError> {
    let unusual = || PageError::Fallback("unusual footer items");
    let items = match config.value("ui.footer-items") {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Array(items)) if items.is_empty() => return Ok(None),
        Some(Value::Array(items)) => items,
        Some(_) => return Err(unusual()),
    };
    let mut foot = Vec::new();
    for item in items {
        // `PhabricatorCustomUIFooterConfigType`: PHP repairs an invalid
        // value to the default (`repairConfig()`), after its setup checks.
        let Value::Object(item) = item else {
            return Err(unusual());
        };
        if item.keys().any(|key| key != "name" && key != "href") {
            return Err(unusual());
        }
        let Some(Value::String(name)) = item.get("name") else {
            return Err(unusual());
        };
        let href = match item.get("href") {
            None | Some(Value::Null) => None,
            Some(Value::String(href)) => {
                crate::login::request::is_valid_uri_for_link(config, href).then_some(href)
            }
            Some(_) => return Err(unusual()),
        };
        let tag = if href.is_some() { "a" } else { "span" };
        foot.push(phutil_tag(
            tag,
            &Attrs::new().with("href", href.map(String::as_str)),
            Some(&escape(name)),
        ));
    }
    Ok(Some(div(
        "phabricator-standard-page-footer grouped",
        &foot.join(" \u{b7} "),
    )))
}

/// The favicons of `newFavicons()` and the menu: width and emblem.
const FAVICONS: [(u32, Option<&str>); 5] = [
    (76, None),
    (120, None),
    (152, None),
    (64, None),
    (64, Some("dot-pink")),
];

/// `PhabricatorFaviconRef::getBuiltinResources()`.
const FAVICON_RESOURCES: [(&str, u32, Option<&str>); 6] = [
    ("favicon/default-76x76.png", 76, None),
    ("favicon/default-120x120.png", 120, None),
    ("favicon/default-128x128.png", 128, None),
    ("favicon/default-152x152.png", 152, None),
    ("favicon/dot-pink-64x64.png", 64, Some("dot-pink")),
    ("favicon/dot-red-64x64.png", 64, Some("dot-red")),
];

fn internal(error: impl std::error::Error + Send + Sync + 'static) -> PageError {
    PageError::Internal(Box::new(error))
}

/// `serialize()` of the arrays of the favicon cache keys.
mod ser {
    use phab_db::phpser::{Key, Value};

    pub(super) fn s(text: &str) -> Value {
        Value::Str(text.as_bytes().to_vec())
    }

    pub(super) fn k(text: &str) -> Key {
        Key::Str(text.as_bytes().to_vec())
    }

    pub(super) fn digest(value: &Value) -> String {
        phab_core::hash::digest_for_index(&phab_db::phpser::serialize(value))
    }
}

/// A configuration value as PHP decodes it, for `serialize()`; `None` for
/// floats, whose serialization Rust doesn't reproduce.
fn php_value(value: &serde_json::Value) -> Option<phab_db::phpser::Value> {
    use phab_db::phpser::{Key, Value};
    Some(match value {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(flag) => Value::Bool(*flag),
        serde_json::Value::Number(number) => Value::Int(number.as_i64()?),
        serde_json::Value::String(text) => Value::Str(text.as_bytes().to_vec()),
        serde_json::Value::Array(list) => Value::Array(
            (0_i64..)
                .zip(list)
                .map(|(index, item)| Some((Key::Int(index), php_value(item)?)))
                .collect::<Option<_>>()?,
        ),
        serde_json::Value::Object(map) => Value::Array(
            map.iter()
                .map(|(key, item)| {
                    Some((Key::from_bytes(key.as_bytes().to_vec()), php_value(item)?))
                })
                .collect::<Option<_>>()?,
        ),
    })
}

/// The immutable cache keys of the favicons (`PhabricatorFaviconRefQuery`),
/// without the cache namespace.
fn favicon_keys(config: &Config) -> Result<Vec<String>, PageError> {
    use phab_db::phpser::{Key, Value};
    use ser::{digest, k, s};

    let mut resources: Vec<(Key, Value)> = (0_i64..)
        .zip(FAVICON_RESOURCES.iter())
        .map(|(index, (source, size, emblem))| {
            let mut entry = vec![
                (k("source-type"), s("builtin")),
                (k("source"), s(source)),
                (k("version"), Value::Int(1)),
                (k("width"), Value::Int(i64::from(*size))),
                (k("height"), Value::Int(i64::from(*size))),
            ];
            if let Some(emblem) = emblem {
                entry.push((k("emblem"), s(emblem)));
            }
            entry.push((k("default"), Value::Bool(true)));
            (Key::Int(index), Value::Array(entry))
        })
        .collect();
    // `getAllResources()`: the custom resources (`ui.favicons`) after the
    // builtin ones, `array_merge()` numbering them on.
    let unusual = || PageError::Fallback("unusual custom favicons");
    let custom = match config.value("ui.favicons") {
        None | Some(serde_json::Value::Null) => Vec::new(),
        Some(serde_json::Value::Array(list)) => list.clone(),
        Some(_) => return Err(unusual()),
    };
    for (index, resource) in (i64::try_from(resources.len()).map_err(|_| unusual())?..).zip(custom)
    {
        let serde_json::Value::Object(resource) = resource else {
            return Err(unusual());
        };
        // `array('source-type' => 'file', 'default' => false) + $resource`.
        let mut entry = vec![
            (k("source-type"), s("file")),
            (k("default"), Value::Bool(false)),
        ];
        for (key, value) in &resource {
            if key != "source-type" && key != "default" {
                entry.push((
                    Key::from_bytes(key.as_bytes().to_vec()),
                    php_value(value).ok_or_else(unusual)?,
                ));
            }
        }
        resources.push((Key::Int(index), Value::Array(entry)));
    }
    let production = config.uri("/").map_err(internal)?;
    let cdn = match config.value("security.alternate-file-domain") {
        None | Some(serde_json::Value::Null) => Value::Null,
        Some(serde_json::Value::String(domain)) => s(domain),
        Some(_) => return Err(PageError::Fallback("an unusual file domain")),
    };
    let inputs = Value::Array(vec![
        (k("resources"), Value::Array(resources)),
        (k("prod"), s(&production)),
        (k("cdn"), cdn),
        (k("havepng"), Value::Bool(true)),
    ]);
    let config_digest = digest(&inputs);
    Ok(FAVICONS
        .iter()
        .map(|(size, emblem)| {
            let emblems = (0..4)
                .map(|index| {
                    let emblem = if index == 0 { *emblem } else { None };
                    (Key::Int(index), emblem.map_or(Value::Null, s))
                })
                .collect();
            let reference = Value::Array(vec![
                (k("width"), Value::Int(i64::from(*size))),
                (k("height"), Value::Int(i64::from(*size))),
                (k("emblems"), Value::Array(emblems)),
            ]);
            format!("favicon({config_digest},{},8)", digest(&reference))
        })
        .collect())
}

/// The cache namespace, `phabricator:` by default.
fn cache_namespace(config: &Config) -> Result<String, PageError> {
    match config.value("phabricator.cache-namespace") {
        None => Ok("phabricator:".to_owned()),
        Some(serde_json::Value::String(namespace)) if !namespace.is_empty() => {
            Ok(format!("{namespace}:"))
        }
        Some(_) => Err(PageError::Fallback("an unusual cache namespace")),
    }
}

/// The favicons, as `PhabricatorFaviconRefQuery` gives them. Without
/// `with_message`, the one with the unread dot is left empty: only the
/// notification menu, which logged-out viewers of public installs don't
/// have, asks for it.
async fn favicons<S: WebState>(state: &S, with_message: bool) -> Result<[String; 5], PageError> {
    let keys = favicon_keys(state.config())?;
    let wanted: Vec<(String, u32, Option<&str>)> = keys
        .into_iter()
        .zip(FAVICONS)
        .take(if with_message { 5 } else { 4 })
        .map(|(key, (size, emblem))| (key, size, emblem))
        .collect();
    let mut found = favicon_uris(state, &wanted).await?;
    if !with_message {
        found.push(String::new());
    }
    found
        .try_into()
        .map_err(|_| PageError::Fallback("favicons PHP must cache"))
}

/// `PhabricatorFaviconRefQuery::execute()` for square refs (`(cache key
/// without the namespace, size, emblem)`): the URIs the immutable cache
/// holds (`cache_general`; Rust can't read PHP's APC, which PHP reads
/// first), and those it lacks as `PhabricatorFaviconRef::newURI()` finds
/// them when PHP stored the favicon before (the transform of its template
/// named by the key: `loadCachedFile()`), which are then written to the
/// cache as `PhabricatorKeyValueDatabaseCache::setKeys()` writes them. The
/// cache rows go when the general cache is collected (after 30 days), and
/// PHP, which finds them in APC, writes them again only from a PHP-FPM
/// which just started: without this, every page fell back until then.
///
/// A favicon PHP must compose (no stored transform: GD draws it, which
/// Rust can't do byte for byte), a template PHP must create (its builtin
/// file), custom templates (`ui.favicons`) and unusual cache rows (other
/// formats, a TTL) go to PHP, before anything is written.
pub(crate) async fn favicon_uris<S: WebState>(
    state: &S,
    wanted: &[(String, u32, Option<&str>)],
) -> Result<Vec<String>, PageError> {
    let must_cache = || PageError::Fallback("favicons PHP must cache");
    let config = state.config();
    let namespace = cache_namespace(config)?;
    let database = state.database();
    let sql = format!(
        "SELECT cacheData, cacheFormat, cacheExpires FROM {} WHERE cacheKeyHash = ? AND cacheKey = ?",
        database.table("cache", "cache_general")
    );
    let mut found = Vec::with_capacity(wanted.len());
    let mut missing = Vec::new();
    for (index, (key, _, _)) in wanted.iter().enumerate() {
        let key = format!("{namespace}{key}");
        let row = phab_db::sqlx::query(&sql)
            .bind(phab_core::hash::digest_for_index(key.as_bytes()))
            .bind(&key)
            .fetch_optional(database.pool())
            .await
            .map_err(phab_db::DbError::from)?;
        let Some(row) = row else {
            found.push(String::new());
            missing.push(index);
            continue;
        };
        if phab_db::rows::text(&row, "cacheFormat")? != "raw"
            || phab_db::rows::opt_int(&row, "cacheExpires")?.is_some_and(|expires| expires != 0)
        {
            return Err(must_cache());
        }
        found.push(phab_db::rows::opt_text(&row, "cacheData")?.ok_or_else(must_cache)?);
    }
    if missing.is_empty() {
        return Ok(found);
    }
    match config.value("ui.favicons") {
        None | Some(serde_json::Value::Null) => {}
        Some(serde_json::Value::Array(custom)) if custom.is_empty() => {}
        Some(_) => return Err(PageError::Fallback("custom favicons PHP must cache")),
    }
    let mut writes = Vec::with_capacity(missing.len());
    for index in missing {
        let (key, size, _) = &wanted[index];
        let template_key = phab_app_project::typeahead::builtin_file_key(favicon_template(*size))?;
        let templates =
            phab_app_files::load_builtins(database, std::slice::from_ref(&template_key)).await?;
        let template = templates
            .get(&template_key)
            .ok_or(PageError::Fallback("a favicon template PHP creates"))?;
        let file = phab_app_files::transforms(database, std::slice::from_ref(template), key)
            .await?
            .remove(&template.phid)
            .ok_or(PageError::Fallback("a favicon PHP composes"))?;
        let uri = file.view_uri(config);
        writes.push((format!("{namespace}{key}"), uri.clone()));
        found[index] = uri;
    }
    if !config.is_read_only() {
        let sql = format!(
            "INSERT INTO {} (cacheKeyHash, cacheKey, cacheFormat, cacheData, cacheCreated, \
             cacheExpires) VALUES {} ON DUPLICATE KEY UPDATE cacheKey = VALUES(cacheKey), \
             cacheFormat = VALUES(cacheFormat), cacheData = VALUES(cacheData), \
             cacheCreated = VALUES(cacheCreated), cacheExpires = VALUES(cacheExpires)",
            database.table("cache", "cache_general"),
            vec!["(?, ?, 'raw', ?, ?, NULL)"; writes.len()].join(", ")
        );
        let mut query = phab_db::sqlx::query(&sql);
        for (key, uri) in &writes {
            query = query
                .bind(phab_core::hash::digest_for_index(key.as_bytes()))
                .bind(key)
                .bind(uri.as_bytes())
                .bind(state.now());
        }
        query
            .execute(database.pool())
            .await
            .map_err(phab_db::DbError::from)?;
    }
    Ok(found)
}

/// `PhabricatorFaviconRef::newTemplateFile()` of a square icon without an
/// emblem among the builtin resources (all defaults): the one whose width
/// is the closest, a larger one before a smaller one.
fn favicon_template(size: u32) -> &'static str {
    FAVICON_RESOURCES
        .iter()
        .filter(|(_, _, emblem)| emblem.is_none())
        .min_by_key(|(_, width, _)| (u32::from(*width < size), width.abs_diff(size)))
        .map_or("favicon/default-76x76.png", |(source, _, _)| source)
}

/// `PhabricatorSetupCheck::getOpenSetupIssueKeys()` as the menu counts
/// them: the unignored issues PHP's setup checks found.
///
/// PHP keeps the keys in APC, which Rust can't read, and writes them to
/// the general cache whenever the checks run (`setOpenSetupIssueKeys()`,
/// on the first request after PHP-FPM starts and after a configuration
/// change). While APC holds open issues, every request reads them again
/// from the general cache (`willProcessRequest()`), so the menu counts what
/// the cache holds; while APC holds none, the cache holds the empty list
/// the same run wrote. A configuration change newer than the cache (the
/// checks run again on PHP's next request, `PhabricatorConfigEditor`
/// clearing APC) and a cache PHP hasn't written, or collected after 30
/// days, go to PHP.
async fn setup_issue_count<S: WebState>(state: &S) -> Result<usize, PageError> {
    const KEY: &str = "phabricator.setup.issue-keys";
    let unknown = || PageError::Fallback("setup issues PHP hasn't recorded");
    let database = state.database();
    let sql = format!(
        "SELECT cacheData, cacheFormat, cacheCreated, cacheExpires FROM {} \
         WHERE cacheKeyHash = ? AND cacheKey = ?",
        database.table("cache", "cache_general")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(phab_core::hash::digest_for_index(KEY.as_bytes()))
        .bind(KEY)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .ok_or_else(unknown)?;
    if phab_db::rows::text(&row, "cacheFormat")? != "raw"
        || phab_db::rows::opt_int(&row, "cacheExpires")?.is_some_and(|expires| expires != 0)
    {
        return Err(unknown());
    }
    let created = phab_db::rows::int(&row, "cacheCreated")?;
    let sql = format!(
        "SELECT MAX(dateModified) AS modified FROM {}",
        database.table("config", "config_entry")
    );
    let changed = phab_db::sqlx::query(&sql)
        .fetch_one(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    if phab_db::rows::opt_int(&changed, "modified")?.is_some_and(|modified| modified > created) {
        return Err(unknown());
    }
    // `getOpenSetupIssueKeysFromDatabase()`: `phutil_json_decode()` of a
    // non-empty string.
    let data = phab_db::rows::opt_text(&row, "cacheData")?.unwrap_or_default();
    match serde_json::from_str::<Value>(&data) {
        Ok(Value::Array(keys)) => Ok(keys.len()),
        Ok(Value::Object(keys)) => Ok(keys.len()),
        _ => Err(unknown()),
    }
}

impl Chrome {
    /// What the page needs, or a fallback for what Rust doesn't draw.
    #[expect(
        clippy::too_many_lines,
        reason = "PHP renders it in one method, whose order the metadata follows"
    )]
    pub(crate) async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        headers: &HeaderMap,
    ) -> Result<Self, PageError> {
        if viewer.is_anonymous() {
            return Self::public(state, viewer, headers).await;
        }
        let config = state.config();
        let database = state.database();
        let user = &viewer.user;
        let setup_issues = if user.is_admin {
            Some(setup_issue_count(state).await?)
        } else {
            None
        };
        // `cluster.read-only`, whose reason is the configuration unless
        // PHP's cluster databases give another (no master, a master it
        // can't reach).
        let read_only = config.is_read_only();
        if read_only
            && config
                .value("cluster.databases")
                .is_some_and(phab_core::php::is_truthy)
        {
            return Err(PageError::Fallback("read-only cluster databases"));
        }
        if headers.contains_key("x-phabricator-via") {
            return Err(PageError::Fallback("proxied requests"));
        }
        // The brand is Fabrique's, whatever logo and wordmark the install
        // chose (`ui.logo`): users can tell which side drew the page.
        let brand_image = config
            .cdn_uri(&crate::assets::uri(crate::assets::BRAND))
            .map_err(internal)?;
        let zone = crate::hovercard::viewer_time_zone(state, viewer).await?;
        let preferences = phab_app_settings::preferences::load(database, &user.phid)
            .await
            .map_err(internal)?;
        let global = phab_app_settings::preferences::load_global(database)
            .await
            .map_err(internal)?;
        let setting = |key| crate::hovercard::setting(&preferences, global.as_ref(), key);
        let search_scope = match setting("search-scope") {
            None => "all".to_owned(),
            Some(Value::String(scope)) => scope,
            Some(_) => return Err(PageError::Fallback("unusual search scopes")),
        };
        // The fulltext queries the viewer saved or reordered, which the
        // scope menu lists.
        let scope_queries = crate::search_page::enabled_queries(
            "PhabricatorSearchApplicationSearchEngine",
            crate::search_engines::FULLTEXT,
            &crate::search_page::load_named_queries(state, viewer).await?,
        );
        // `getHead()`: `!empty()` of the setting, through
        // `filterMonospacedCSSRule()`.
        let monospaced = match setting("monospaced") {
            None => None,
            Some(Value::String(font)) if font.is_empty() || font == "0" => None,
            Some(Value::String(font)) => Some(
                font.chars()
                    .filter(|c| c.is_ascii_alphanumeric() || " ,\"./-".contains(*c))
                    .collect(),
            ),
            Some(_) => return Err(PageError::Fallback("custom monospaced fonts")),
        };
        let title_glyphs = match setting("titles") {
            None => true,
            Some(Value::String(value)) => value == "glyph",
            Some(_) => return Err(PageError::Fallback("unusual title settings")),
        };
        let ignore_offset = setting("time.offset.ignore").unwrap_or(Value::Null);
        let time_24h = match setting("time-format") {
            None => false,
            Some(Value::String(format)) if format == "g:i A" => false,
            Some(Value::String(format)) if format == "H:i" => true,
            Some(_) => return Err(PageError::Fallback("unusual time formats")),
        };
        let date_format = match setting("date-format") {
            None => "Y-m-d",
            Some(Value::String(format)) => match format.as_str() {
                "Y-m-d" => "Y-m-d",
                "n/j/Y" => "n/j/Y",
                "d-m-Y" => "d-m-Y",
                _ => return Err(PageError::Fallback("unusual date formats")),
            },
            Some(_) => return Err(PageError::Fallback("unusual date formats")),
        };
        let week_start = setting("week-start-day").unwrap_or_else(|| Value::from(0));
        let now = jiff::Timestamp::from_second(state.now()).map_err(internal)?;
        let offset = i64::from(zone.to_offset(now).seconds());
        let time_zone_offset = -(offset / 60);

        // The viewer's own picture: PHP reads its cache row without checking
        // its version when the session's copy is stale (`requireCacheData()`
        // then `PhabricatorUserCache::readCaches()`), unless the request
        // rewrote it first (a query of the viewer with their picture, as
        // handles make): a stale row is PHP's. Without a row, PHP computes
        // the value (`newValueForUsers()`), as Rust does, and caches it.
        let profile_image =
            match phab_app_people::profile_image::cached_uri(database, config, user).await? {
                Some(uri) => Some(uri),
                None if !phab_app_people::profile_image::has_cache_row(database, user).await? => {
                    crate::profile_images::uri(database, config, user).await?
                }
                None => None,
            }
            .ok_or(PageError::Fallback("profile images PHP must cache"))?;
        let notifications =
            if crate::harbormaster::can_use(state, viewer, "PhabricatorNotificationsApplication")
                .await?
            {
                Some(crate::notification_panel::unread_count(database, &user.phid).await?)
            } else {
                None
            };
        let favorites =
            if crate::harbormaster::can_use(state, viewer, "PhabricatorFavoritesApplication")
                .await?
            {
                Some(crate::favorites::menu_entries(state, viewer).await?)
            } else {
                None
            };
        let theme = match config.value("ui.header-color") {
            None => "blindigo".to_owned(),
            Some(Value::String(color)) => color.clone(),
            Some(_) => return Err(PageError::Fallback("unusual themes")),
        };
        let motd =
            crate::shell::Motd::from_config(config).map(|motd| (motd.title, motd.message_html));
        let footer = footer(config)?;
        let hisec = viewer
            .session
            .high_security_until
            .is_some_and(|until| until > state.now());
        Ok(Self {
            user_name: user.user_name.clone(),
            real_name: user.real_name.clone(),
            user_id: user.id,
            csrf_token: viewer.csrf_token.clone(),
            profile_image,
            notifications,
            setup_issues,
            admin: user.is_admin,
            server_https: crate::php_headers::is_https(headers),
            unverified: !user.is_email_verified,
            anonymous: false,
            login_uri: None,
            public_menu: false,
            read_only,
            favicons: favicons(state, true).await?,
            favorites,
            time_zone_offset,
            ignore_offset,
            hisec,
            search_scope,
            scope_queries,
            monospaced,
            title_glyphs,
            zone,
            time_24h,
            date_format,
            week_start,
            now: state.now(),
            theme,
            brand_image,
            motd,
            footer,
            map: celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?,
        })
    }
}

impl Chrome {
    /// The chrome of a logged-out viewer on the pages of
    /// `PhabricatorAuthController`s (login, logout, one-time login): the
    /// main menu has only the brand (`PhabricatorAuthMainMenuBarExtension`
    /// shows no "Log In" button on them, and auth controllers have no
    /// application menu), the page no time zone detection. `csrf_token` is
    /// the visitor's (`attachAlternateCSRFString()` of the anonymous
    /// session). Installs where logged-out viewers see more
    /// (`policy.allow-public`: the search menu) go to PHP.
    pub(crate) async fn logged_out<S: WebState>(
        state: &S,
        headers: &HeaderMap,
        csrf_token: String,
    ) -> Result<Self, PageError> {
        let config = state.config();
        if config.truthy("policy.allow-public") {
            return Err(PageError::Fallback(
                "the logged-out chrome of public installs",
            ));
        }
        Self::logged_out_with(state, headers, csrf_token, (None, false)).await
    }

    /// The chrome of the login page (`PhabricatorAuthStartController`):
    /// [`Self::logged_out()`], and on a public install the public menu
    /// without the "Log In" button (`PhabricatorAuthMainMenuBarExtension`
    /// shows none on the pages of `PhabricatorAuthController`s).
    pub(crate) async fn login_page<S: WebState>(
        state: &S,
        headers: &HeaderMap,
        csrf_token: String,
    ) -> Result<Self, PageError> {
        if !state.config().allow_public() {
            return Self::logged_out(state, headers, csrf_token).await;
        }
        Self::logged_out_with(state, headers, csrf_token, (None, true)).await
    }

    /// The chrome of a logged-out viewer on the other pages of a public
    /// install (`PhabricatorMainMenuView::render()` for a viewer who isn't
    /// logged in, with `policy.allow-public`): the application menu
    /// button, the search button and menu, the brand and the "Log In"
    /// button; no notifications, favorites or account menu, and no time
    /// zone detection. The login link's `next` is the page's path, as
    /// [`WebUser::login_next()`] gives it.
    async fn public<S: WebState>(
        state: &S,
        viewer: &WebUser,
        headers: &HeaderMap,
    ) -> Result<Self, PageError> {
        let config = state.config();
        if !config.allow_public() {
            return Err(PageError::Fallback("logged out"));
        }
        let next = viewer
            .login_next()
            .ok_or(PageError::Fallback("a login link Rust can't encode"))?;
        let login_uri = format!(
            "{}?next={}",
            config.uri("/auth/start/").map_err(internal)?,
            next.replace('/', "%2F")
                .replace(':', "%3A")
                .replace(';', "%3B")
                .replace('$', "%24")
        );
        Self::logged_out_with(
            state,
            headers,
            viewer.csrf_token.clone(),
            (Some(login_uri), true),
        )
        .await
    }

    /// The chrome of a page without a controller (`Aphront404Response`,
    /// `Aphront403Response`): [`Self::load()`], but a logged-out visitor's
    /// "Log In" link has no `next` (`renderLoginMenu()` adds the path of
    /// the controller's request only).
    pub(crate) async fn load_without_controller<S: WebState>(
        state: &S,
        viewer: &WebUser,
        headers: &HeaderMap,
    ) -> Result<Self, PageError> {
        if !viewer.is_anonymous() {
            return Self::load(state, viewer, headers).await;
        }
        let config = state.config();
        if !config.allow_public() {
            return Err(PageError::Fallback("logged out"));
        }
        let login_uri = config.uri("/auth/start/").map_err(internal)?;
        Self::logged_out_with(
            state,
            headers,
            viewer.csrf_token.clone(),
            (Some(login_uri), true),
        )
        .await
    }

    async fn logged_out_with<S: WebState>(
        state: &S,
        headers: &HeaderMap,
        csrf_token: String,
        (login_uri, public_menu): (Option<String>, bool),
    ) -> Result<Self, PageError> {
        let config = state.config();
        if config.is_read_only()
            && config
                .value("cluster.databases")
                .is_some_and(phab_core::php::is_truthy)
        {
            return Err(PageError::Fallback("read-only cluster databases"));
        }
        if headers.contains_key("x-phabricator-via") {
            return Err(PageError::Fallback("proxied requests"));
        }
        if config
            .value("phabricator.developer-mode")
            .is_some_and(phab_core::php::is_truthy)
            || config
                .value("translation.override")
                .is_some_and(phab_core::php::is_truthy)
        {
            return Err(PageError::Fallback(
                "developer mode and translation overrides",
            ));
        }
        // A logged-out viewer has the global settings only.
        let global = phab_app_settings::preferences::load_global(state.database())
            .await
            .map_err(internal)?;
        let none = phab_app_settings::preferences::Preferences::default();
        let setting = |key| crate::hovercard::setting(&none, global.as_ref(), key);
        if setting("translation").is_some_and(|value| value != "en_US") {
            return Err(PageError::Fallback("viewers with another language"));
        }
        if setting("resource-postprocessor").is_some_and(|value| value != "default") {
            return Err(PageError::Fallback("viewers with another postprocessor"));
        }
        if setting("monospaced").is_some() || setting("titles").is_some() {
            return Err(PageError::Fallback("unusual global settings"));
        }
        let zone = jiff::tz::TimeZone::get(&phab_app_settings::setting::default_timezone(config))
            .map_err(|_| PageError::Fallback("unusual time zones"))?;
        let brand_image = config
            .cdn_uri(&crate::assets::uri(crate::assets::BRAND))
            .map_err(internal)?;
        let theme = match config.value("ui.header-color") {
            None => "blindigo".to_owned(),
            Some(Value::String(color)) => color.clone(),
            Some(_) => return Err(PageError::Fallback("unusual themes")),
        };
        let motd =
            crate::shell::Motd::from_config(config).map(|motd| (motd.title, motd.message_html));
        let logged_out_favicons = favicons(state, !public_menu).await?;
        Ok(Self {
            user_name: String::new(),
            real_name: String::new(),
            user_id: 0,
            csrf_token,
            profile_image: String::new(),
            notifications: None,
            setup_issues: None,
            admin: false,
            server_https: crate::php_headers::is_https(headers),
            unverified: false,
            anonymous: true,
            login_uri,
            public_menu,
            read_only: config.is_read_only(),
            favicons: logged_out_favicons,
            favorites: None,
            time_zone_offset: 0,
            ignore_offset: Value::Null,
            hisec: false,
            search_scope: "all".to_owned(),
            scope_queries: crate::search_engines::FULLTEXT
                .iter()
                .map(|(key, name)| ((*key).to_owned(), (*name).to_owned()))
                .collect(),
            monospaced: None,
            title_glyphs: true,
            zone,
            time_24h: false,
            date_format: "Y-m-d",
            week_start: Value::from(0),
            now: state.now(),
            theme,
            brand_image,
            motd,
            footer: footer(config)?,
            map: celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?,
        })
    }

    /// The brand alone, the main menu of [`Self::logged_out()`].
    fn logged_out_menu(&self, resources: &mut Resources) -> String {
        resources.require("phabricator-main-menu-view");
        let header_id = resources.unique_id();
        let logo = self.logo(resources);
        phutil_tag(
            "div",
            &Attrs::new()
                .with(
                    "class",
                    "phabricator-main-menu phabricator-main-menu-background",
                )
                .with("id", header_id),
            Some(&logo),
        )
    }
}

/// Whether a page's content starts with a `PHUIFormationView`, which
/// `willRenderPage()` gives the footer to.
fn is_formation(body: &str) -> bool {
    body.starts_with("<table ")
        && body
            .split_once('>')
            .is_some_and(|(tag, _)| tag.contains(r#" class="phui-formation-view""#))
}

/// `AphrontSideNavFilterView`: the menu, the selected item's key.
#[derive(Debug, Clone, Default)]
pub(crate) struct SideNav {
    pub(crate) items: Vec<ListItem>,
    /// `setIsProfileMenu()`.
    pub(crate) profile_menu: bool,
}

/// A page of the Phabricator style: what the controller sets on
/// `newPage()`.
#[derive(Debug, Clone)]
pub(crate) struct Page {
    pub(crate) title: String,
    pub(crate) application: &'static Application,
    pub(crate) crumb_actions: Vec<CrumbAction>,
    pub(crate) crumbs: Vec<Crumb>,
    pub(crate) crumbs_border: bool,
    pub(crate) nav: Option<SideNav>,
    /// `buildApplicationMenu()`, for the mobile menu.
    pub(crate) application_menu: Vec<ListItem>,
    pub(crate) classes: Vec<String>,
}

/// `PhabricatorFormView`'s `phabricator_form()`: the CSRF inputs of a
/// local form posted to Rust's or PHP's page.
pub(crate) fn form(
    resources: &mut Resources,
    csrf_token: &str,
    attributes: Attrs,
    content: &str,
) -> String {
    let post = matches!(attributes.get("method"), Some(A::Text(method)) if method.eq_ignore_ascii_case("POST"));
    // `phabricator_form()` gives no CSRF token to a form whose action is
    // an absolute URI (`#^(https?:|//)#`), lest it leak to another site:
    // the download dialog's form posts to the file's CDN URI.
    let absolute = matches!(
        attributes.get("action"),
        Some(A::Text(action))
            if action.starts_with("http:") || action.starts_with("https:") || action.starts_with("//")
    );
    let mut body = String::new();
    if post && !absolute {
        body.push_str(&phutil_tag(
            "input",
            &Attrs::new()
                .with("type", "hidden")
                .with("name", "__csrf__")
                .with("value", csrf_token),
            None,
        ));
        body.push_str(&phutil_tag(
            "input",
            &Attrs::new()
                .with("type", "hidden")
                .with("name", "__form__")
                .with("value", true),
            None,
        ));
    }
    body.push_str(content);
    javelin_tag(resources, "form", attributes, Some(&body))
}

impl Chrome {
    /// `phabricator_date()`: the date in the viewer's zone, as text.
    /// The viewer's profile image.
    pub(crate) fn profile_image(&self) -> &str {
        &self.profile_image
    }

    /// Whether the viewer is an administrator.
    pub(crate) fn is_admin(&self) -> bool {
        self.admin
    }

    /// `renderFooter()`, which the content column of a formation view
    /// holds.
    pub(crate) fn footer(&self) -> &str {
        self.footer.as_deref().unwrap_or_default()
    }

    pub(crate) fn date(&self, epoch: i64) -> String {
        let Ok(timestamp) = jiff::Timestamp::from_second(epoch) else {
            return String::new();
        };
        let zoned = timestamp.to_zoned(self.zone.clone());
        let recent = 30 * 24 * 60 * 60;
        let date = if epoch < self.now + recent && epoch > self.now - recent {
            "%a, %b %-d"
        } else {
            "%b %-d %Y"
        };
        zoned.strftime(date).to_string()
    }

    /// `AphrontFormDateControl` for an optional date which is off: today
    /// at midnight, in the viewer's zone and formats.
    pub(crate) fn date_control(&self, label: &str, name: &str) -> super::form::Control {
        let today = jiff::Timestamp::from_second(self.now)
            .map(|now| now.to_zoned(self.zone.clone()))
            .ok();
        let time = if self.time_24h { "00:00" } else { "12:00 AM" };
        self.date_control_of(label, name, today.as_ref(), time.to_owned(), (true, true))
    }

    /// `AphrontFormDateControl` of a date which is set (`setValue()`):
    /// the day and time of `epoch` in the viewer's zone and formats,
    /// neither optional nor off.
    pub(crate) fn date_control_at(
        &self,
        label: &str,
        name: &str,
        epoch: i64,
    ) -> Option<super::form::Control> {
        let zoned = jiff::Timestamp::from_second(epoch)
            .ok()?
            .to_zoned(self.zone.clone());
        let time = self.time(epoch);
        Some(self.date_control_of(label, name, Some(&zoned), time, (false, false)))
    }

    /// The viewer's time zone.
    pub(crate) fn zone(&self) -> &jiff::tz::TimeZone {
        &self.zone
    }

    /// The time of the request.
    pub(crate) fn now(&self) -> i64 {
        self.now
    }

    fn date_control_of(
        &self,
        label: &str,
        name: &str,
        day: Option<&jiff::Zoned>,
        time: String,
        (allow_null, off): (bool, bool),
    ) -> super::form::Control {
        let date = day.map_or_else(String::new, |day| {
            let format = match self.date_format {
                "n/j/Y" => "%-m/%-d/%Y",
                "d-m-Y" => "%d-%m-%Y",
                _ => "%Y-%m-%d",
            };
            day.strftime(format).to_string()
        });
        let (time_format, time_values) = if self.time_24h {
            let values = (0..24)
                .flat_map(|hour| [format!("{hour:02}:00"), format!("{hour:02}:30")])
                .collect();
            ("H:i", values)
        } else {
            let values = ["AM", "PM"]
                .into_iter()
                .flat_map(|half| {
                    (0..12).flat_map(move |hour| {
                        let hour = if hour == 0 { 12 } else { hour };
                        [format!("{hour}:00 {half}"), format!("{hour}:30 {half}")]
                    })
                })
                .collect();
            ("g:i A", values)
        };
        super::form::Control::Date {
            label: label.to_owned(),
            name: name.to_owned(),
            date,
            time,
            time_values,
            time_format: time_format.to_owned(),
            date_format: self.date_format.to_owned(),
            week_start: self.week_start.clone(),
            allow_null,
            off,
        }
    }

    /// The names of the weekdays of today and the `count - 1` days after it
    /// in the viewer's zone (`format('l')`).
    pub(crate) fn next_days(&self, count: i64) -> Vec<String> {
        let Ok(now) = jiff::Timestamp::from_second(self.now) else {
            return Vec::new();
        };
        let today = now.to_zoned(self.zone.clone()).date();
        (0..count)
            .filter_map(|offset| today.checked_add(jiff::Span::new().days(offset)).ok())
            .map(|day| day.strftime("%A").to_string())
            .collect()
    }

    /// `phabricator_relative_date()`: "today", "yesterday" or the date.
    pub(crate) fn relative_date(&self, epoch: i64) -> String {
        let date = self.date(epoch);
        if date == self.date(self.now) {
            "today".to_owned()
        } else if date == self.date(self.now - 86_400) {
            "yesterday".to_owned()
        } else {
            date
        }
    }

    /// `phabricator_datetime()`: the date and time in the viewer's zone,
    /// as text.
    pub(crate) fn datetime(&self, epoch: i64) -> String {
        let Ok(timestamp) = jiff::Timestamp::from_second(epoch) else {
            return String::new();
        };
        let zoned = timestamp.to_zoned(self.zone.clone());
        let recent = 30 * 24 * 60 * 60;
        let date = if epoch < self.now + recent && epoch > self.now - recent {
            "%a, %b %-d"
        } else {
            "%b %-d %Y"
        };
        let time = if self.time_24h { "%H:%M" } else { "%-I:%M %p" };
        zoned.strftime(&format!("{date}, {time}")).to_string()
    }

    /// `phabricator_time()`: the time in the viewer's zone and format.
    pub(crate) fn time(&self, epoch: i64) -> String {
        let Ok(timestamp) = jiff::Timestamp::from_second(epoch) else {
            return String::new();
        };
        let time = if self.time_24h { "%H:%M" } else { "%-I:%M %p" };
        timestamp
            .to_zoned(self.zone.clone())
            .strftime(time)
            .to_string()
    }

    /// `phabricator_dual_datetime()`: the date for screens and for print.
    pub(crate) fn dual_datetime(&self, resources: &mut Resources, epoch: i64) -> String {
        let Ok(timestamp) = jiff::Timestamp::from_second(epoch) else {
            return String::new();
        };
        let zoned = timestamp.to_zoned(self.zone.clone());
        let screen = self.datetime(epoch);
        let offset = zoned.offset().seconds();
        let sign = if offset < 0 { '-' } else { '+' };
        let (hours, minutes) = (offset.abs() / 3600, offset.abs() % 3600 / 60);
        let zone = if minutes == 0 {
            format!("UTC{sign}{hours}")
        } else {
            format!("UTC{sign}{hours}:{minutes:02}")
        };
        let print = format!("{} ({zone})", zoned.strftime("%Y-%m-%d %H:%M:%S"));
        let screen = javelin_tag(
            resources,
            "span",
            Attrs::new().with("print", false),
            Some(&escape(&screen)),
        );
        let print = javelin_tag(
            resources,
            "span",
            Attrs::new().with("print", true),
            Some(&escape(&print)),
        );
        format!("{screen}{print}")
    }

    /// `renderNotificationMenu()`: the bubbles (notifications, setup
    /// issues, an unverified address), their dropdowns and the aural text.
    fn notification_menu(&self, resources: &mut Resources) -> (String, String, String) {
        resources.require("phabricator-notification-css");
        resources.require("phabricator-notification-menu-css");
        // The setup bubble takes the classes of the notification bubble
        // too, as PHP adds its own to the same list.
        let mut classes = vec!["alert-notifications"];
        let mut aural = Vec::new();
        let (mut bubbles, mut dropdowns) = (String::new(), String::new());
        if let Some(count) = self.notifications {
            let (bubble, dropdown, text) = self.notification_bubble(resources, &mut classes, count);
            bubbles.push_str(&bubble);
            dropdowns.push_str(&dropdown);
            aural.push(text);
        }
        if let Some(count) = self.setup_issues.filter(|count| *count > 0) {
            let (bubble, dropdown, text) = self.setup_bubble(resources, &mut classes, count);
            bubbles.push_str(&bubble);
            dropdowns.push_str(&dropdown);
            aural.push(text);
        }
        if self.unverified {
            let (bubble, dropdown) = self.address_bubble(resources);
            bubbles.push_str(&bubble);
            dropdowns.push_str(&dropdown);
        }
        (bubbles, dropdowns, aural.join(" "))
    }

    /// The notification bubble, its dropdown and its aural text.
    fn notification_bubble(
        &self,
        resources: &mut Resources,
        classes: &mut Vec<&'static str>,
        count: i64,
    ) -> (String, String, String) {
        let count_id = resources.unique_id();
        let dropdown_id = resources.unique_id();
        let bubble_id = resources.unique_id();
        let aural = if count > 0 {
            phutil_tag(
                "a",
                &Attrs::new().with("href", "/notification/"),
                Some(&format!(
                    "{} unread notifications.",
                    crate::system::thousands(count)
                )),
            )
        } else {
            "No notifications.".to_owned()
        };
        let shown = if count > 999 {
            "\u{221e}".to_owned()
        } else {
            count.to_string()
        };
        let count_tag = phutil_tag(
            "span",
            &Attrs::new()
                .with("id", &count_id)
                .with("class", "phabricator-main-menu-alert-count"),
            Some(&shown),
        );
        let icon_tag = javelin_tag(
            resources,
            "span",
            Attrs::new()
                .with(
                    "class",
                    "phabricator-main-menu-alert-icon phui-icon-view phui-font-fa fa-bell",
                )
                .with("sigil", "menu-icon"),
            Some(""),
        );
        if count > 0 {
            classes.push("alert-unread");
        }
        let bubble = phutil_tag(
            "a",
            &Attrs::new()
                .with("href", "/notification/")
                .with("class", classes.join(" "))
                .with("id", &bubble_id),
            Some(&format!("{icon_tag}{count_tag}")),
        );
        resources.init_behavior_with(
            "notification-dropdown",
            json!({
                "bubbleID": bubble_id,
                "countID": count_id,
                "dropdownID": dropdown_id,
                "loadingText": "Loading...",
                "uri": "/notification/panel/",
                "countType": "notifications",
                "countNumber": count,
                "unreadClass": "alert-unread",
                "favicon": self.favicons[3],
                "message_favicon": self.favicons[4],
            }),
        );
        let dropdown = javelin_tag(
            resources,
            "div",
            Attrs::new()
                .with("id", dropdown_id)
                .with("class", "phabricator-notification-menu")
                .with("sigil", "phabricator-notification-menu")
                .with("style", "display: none;"),
            Some(""),
        );
        (bubble, dropdown, aural)
    }

    /// An administrator's bubble of open setup issues, its dropdown and
    /// its aural text.
    fn setup_bubble(
        &self,
        resources: &mut Resources,
        classes: &mut Vec<&'static str>,
        count: usize,
    ) -> (String, String, String) {
        let setup_id = resources.unique_id();
        let count_id = resources.unique_id();
        let dropdown_id = resources.unique_id();
        let aural = phutil_tag(
            "a",
            &Attrs::new().with("href", "/config/issue/"),
            Some(&format!(
                "{} unresolved issues.",
                crate::system::thousands(i64::try_from(count).unwrap_or(i64::MAX))
            )),
        );
        let count_tag = phutil_tag(
            "span",
            &Attrs::new()
                .with("id", &count_id)
                .with("class", "phabricator-main-menu-setup-count"),
            Some(&count.to_string()),
        );
        let icon_tag = javelin_tag(
            resources,
            "span",
            Attrs::new()
                .with(
                    "class",
                    "phabricator-main-menu-setup-icon phui-icon-view phui-font-fa fa-exclamation-circle",
                )
                .with("sigil", "menu-icon"),
            Some(""),
        );
        classes.push("setup-unread");
        let bubble = phutil_tag(
            "a",
            &Attrs::new()
                .with("href", "/config/issue/")
                .with("class", classes.join(" "))
                .with("id", &setup_id),
            Some(&format!("{icon_tag}{count_tag}")),
        );
        resources.init_behavior_with(
            "notification-dropdown",
            json!({
                "bubbleID": setup_id,
                "countID": count_id,
                "dropdownID": dropdown_id,
                "loadingText": "Loading...",
                "uri": "/config/issue/panel/",
                "countType": null,
                "countNumber": null,
                "unreadClass": "setup-unread",
                "favicon": self.favicons[3],
                "message_favicon": self.favicons[4],
            }),
        );
        let dropdown = javelin_tag(
            resources,
            "div",
            Attrs::new()
                .with("id", dropdown_id)
                .with("class", "phabricator-notification-menu")
                .with("sigil", "phabricator-notification-menu")
                .with("style", "display: none;"),
            Some(""),
        );
        (bubble, dropdown, aural)
    }

    /// The bubble of a viewer whose address is unverified, linking to
    /// their addresses, and its dropdown.
    fn address_bubble(&self, resources: &mut Resources) -> (String, String) {
        let bubble_id = resources.unique_id();
        let count_id = resources.unique_id();
        let dropdown_id = resources.unique_id();
        let icon = javelin_tag(
            resources,
            "span",
            Attrs::new()
                .with(
                    "class",
                    "phabricator-main-menu-setup-icon phui-icon-view phui-font-fa fa-user",
                )
                .with("sigil", "menu-icon"),
            None,
        );
        let count = javelin_tag(
            resources,
            "span",
            Attrs::new()
                .with("class", "phabricator-main-menu-setup-count")
                .with("id", &count_id),
            Some("1"),
        );
        let bubble = phutil_tag(
            "a",
            &Attrs::new()
                .with(
                    "href",
                    format!("/settings/user/{}/page/email/", self.user_name),
                )
                .with("class", "setup-unread")
                .with("id", &bubble_id),
            Some(&format!("{icon}{count}")),
        );
        resources.init_behavior_with(
            "notification-dropdown",
            json!({
                "bubbleID": bubble_id,
                "countID": count_id,
                "dropdownID": dropdown_id,
                "loadingText": "Loading...",
                "uri": "/settings/issue/",
                "unreadClass": "setup-unread",
            }),
        );
        let dropdown = javelin_tag(
            resources,
            "div",
            Attrs::new()
                .with("id", dropdown_id)
                .with("class", "phabricator-notification-menu")
                .with("sigil", "phabricator-notification-menu")
                .with("style", "display: none;"),
            None,
        );
        (bubble, dropdown)
    }

    /// `getGlobalSearchScopeItems()`.
    fn search_scope_items(&self, application: &Application) -> Value {
        let icon = if application.searchable {
            application.icon
        } else {
            DEFAULT_APPLICATION_ICON
        };
        let mut items = vec![
            json!({"name": "Search"}),
            json!({"icon": "fa-globe", "name": "All Documents", "value": "all"}),
            json!({"icon": icon, "name": "Current Application", "value": "application"}),
            json!({"name": "Saved Queries"}),
        ];
        // The builtin "All" query is the default setting.
        items.extend(
            self.scope_queries
                .iter()
                .filter(|(key, _)| key != "all")
                .map(|(key, name)| json!({"icon": "fa-certificate", "name": name, "value": key})),
        );
        items.extend([
            json!({"name": "More Options"}),
            json!({"icon": "fa-search-plus", "name": "Advanced Search", "href": "/search/query/advanced/"}),
            json!({
                "icon": "fa-book",
                "name": "User Guide: Search",
                "href": "https://secure.phabricator.com/diviner/find/?name=Search%20User%20Guide&type=article&jump=1"
            }),
        ]);
        Value::Array(items)
    }

    /// `PhabricatorMainMenuSearchView::render()`.
    #[expect(
        clippy::too_many_lines,
        reason = "PHP renders it in one method, whose order the metadata follows"
    )]
    fn search_view(
        &self,
        resources: &mut Resources,
        application: &Application,
        search_id: &str,
    ) -> String {
        let target_id = resources.unique_id();
        let button_id = resources.unique_id();
        let selector_id = resources.unique_id();
        let application_id = resources.unique_id();
        let input = phutil_tag(
            "input",
            &Attrs::new()
                .with("type", "text")
                .with("name", "query")
                .with("id", search_id)
                .with("autocomplete", "off")
                .with("autocorrect", "off")
                .with("autocapitalize", "off")
                .with("spellcheck", "false"),
            None,
        );
        let target = javelin_tag(
            resources,
            "div",
            Attrs::new()
                .with("id", &target_id)
                .with("class", "phabricator-main-menu-search-target"),
            Some(""),
        );
        resources.init_behavior_with(
            "phabricator-search-typeahead",
            json!({
                "id": target_id,
                "input": search_id,
                "button": button_id,
                "selectorID": selector_id,
                "applicationID": application_id,
                "defaultApplicationIcon": DEFAULT_APPLICATION_ICON,
                "appScope": "application",
                "src": "/typeahead/class/PhabricatorSearchDatasource/",
                "limit": 10,
                "placeholder": "Search",
                "scopeUpdateURI": "/settings/adjust/?key=search-scope",
            }),
        );
        let primary_input = phutil_tag(
            "input",
            &Attrs::new()
                .with("type", "hidden")
                .with("name", "search:primary")
                .with("value", "true"),
            None,
        );
        let search_text = javelin_tag(
            resources,
            "span",
            Attrs::new().with("aural", true),
            Some("Search"),
        );
        // `buildModeSelector()`.
        let items = self.search_scope_items(application);
        let current_icon = items
            .as_array()
            .into_iter()
            .flatten()
            .find(|item| item.get("value").and_then(Value::as_str) == Some(&self.search_scope))
            .and_then(|item| item.get("icon"))
            .and_then(Value::as_str)
            .unwrap_or("fa-globe")
            .to_owned();
        let mut selector = Button {
            icon: Some(Icon::new(current_icon.clone()).sigil("global-search-dropdown-icon")),
            aural_label: Some("Configure Global Search".to_owned()),
            dropdown: true,
            ..Button::default()
        };
        selector.view.id = Some(selector_id);
        selector
            .view
            .classes
            .push("phabricator-main-menu-search-dropdown".to_owned());
        selector
            .view
            .sigils
            .push("global-search-dropdown".to_owned());
        selector.view.metadata = Some(json!({
            "items": items,
            "icon": current_icon,
            "value": self.search_scope,
        }));
        let scope_input = javelin_tag(
            resources,
            "input",
            Attrs::new()
                .with("type", "hidden")
                .with("sigil", "global-search-dropdown-input")
                .with("name", "search:scope")
                .with("value", &self.search_scope),
            None,
        );
        let application_input = javelin_tag(
            resources,
            "input",
            Attrs::new()
                .with("type", "hidden")
                .with("id", application_id)
                .with("sigil", "global-search-dropdown-app")
                .with("name", "search:application")
                // A page of no application (the 404 page) has no value.
                .with(
                    "value",
                    (!application.class.is_empty()).then_some(application.class),
                ),
            None,
        );
        let button = phutil_tag(
            "button",
            &Attrs::new()
                .with("id", button_id)
                .with("class", "phui-icon-view phui-font-fa fa-search"),
            Some(&search_text),
        );
        let selector = selector.render(resources);
        let container = div(
            "phabricator-main-menu-search-container",
            &format!(
                "{input}{button}{selector}{scope_input}{application_input}{primary_input}{target}"
            ),
        );
        form(
            resources,
            &self.csrf_token,
            Attrs::new()
                .with("action", "/search/")
                .with("method", "POST"),
            &container,
        )
    }

    /// The account menu's dropdown (`PeopleMainMenuBarExtension`).
    fn account_actions(&self, resources: &mut Resources, application: &Application) -> Vec<Action> {
        let item = ObjectItem {
            object_name: Some(self.real_name.clone()),
            subhead: Some(escape(&self.user_name)),
            image_uri: Some(self.profile_image.clone()),
            ..ObjectItem::default()
        };
        let list = ObjectList {
            items: vec![item],
            flush: true,
            simple: true,
            view: TagView {
                classes: vec!["phabricator-core-user-profile-object".to_owned()],
                ..TagView::default()
            },
            ..ObjectList::default()
        };
        let profile = list.render(resources);
        let mut actions = vec![
            Action {
                children: Some(profile),
                ..Action::default()
            },
            Action::divider(),
            Action::link("Profile", format!("/p/{}/", self.user_name)),
            Action::link("Settings", format!("/settings/user/{}/", self.user_name)),
            Action::link("Manage", format!("/people/manage/{}/", self.user_id)),
        ];
        if !application.help.is_empty() {
            actions.push(Action {
                sigils: vec!["help-item"],
                ..Action::divider()
            });
            for (name, href) in application.help {
                actions.push(Action {
                    sigils: vec!["help-item"],
                    open_in_new_window: true,
                    ..Action::link(*name, *href)
                });
            }
        }
        actions.push(Action {
            sigils: vec!["logout-item"],
            ..Action::divider()
        });
        actions.push(Action {
            sigils: vec!["logout-item"],
            workflow: true,
            ..Action::link(format!("Log Out {}", self.user_name), "/logout/")
        });
        actions
    }

    /// `renderPhabricatorLogo()`, with Fabrique's logo and name.
    fn logo(&self, resources: &mut Resources) -> String {
        phutil_tag(
            "a",
            &Attrs::new()
                .with("class", "phabricator-main-menu-brand")
                .with("href", "/"),
            Some(&format!(
                "{}{}{}",
                javelin_tag(
                    resources,
                    "span",
                    Attrs::new().with("aural", true),
                    Some("Home")
                ),
                // PHP's markup for a custom logo, with Fabrique's.
                phutil_tag(
                    "span",
                    &Attrs::new()
                        .with("class", "phabricator-main-menu-eye")
                        .with(
                            "style",
                            format!(
                                "background-size: 40px auto; background-image: url({});",
                                self.brand_image
                            )
                        )
                        .with("title", crate::assets::BRAND_NAME),
                    Some("")
                ),
                phutil_tag(
                    "span",
                    &Attrs::new().with("class", "phabricator-wordmark"),
                    Some(crate::assets::BRAND_NAME)
                ),
            )),
        )
    }

    /// `PhabricatorMainMenuView::render()`.
    #[expect(
        clippy::too_many_lines,
        reason = "PHP renders it in one method, whose order the metadata follows"
    )]
    fn main_menu(
        &self,
        resources: &mut Resources,
        application: &Application,
        application_menu: &[ListItem],
    ) -> String {
        resources.require("phabricator-main-menu-view");
        let header_id = resources.unique_id();
        // A logged-out viewer of a public install has no notification menu.
        let (bubble, dropdown, aural) = if self.anonymous {
            (String::new(), String::new(), String::new())
        } else {
            self.notification_menu(resources)
        };

        // `renderApplicationMenuButton()`.
        let app_button = (!application_menu.is_empty()).then(|| {
            let actions: Vec<Action> = application_menu
                .iter()
                .map(|item| Action {
                    name: item.name.clone().unwrap_or_default(),
                    href: item.href.clone(),
                    kind: Some(item.kind),
                    ..Action::default()
                })
                .collect();
            Button {
                icon: Some(Icon::new("fa-bars")),
                no_css: true,
                aural_label: Some("Page Menu".to_owned()),
                ..Button::link("#")
            }
            .class("phabricator-core-user-menu")
            .class("phabricator-core-user-mobile-menu")
            .dropdown_menu(resources, &actions)
        });

        // `renderSearchMenuButton()`.
        let button_id = resources.unique_id();
        let search_button = javelin_tag(
            resources,
            "a",
            Attrs::new()
                .with(
                    "class",
                    "phabricator-main-menu-search-button phabricator-expand-application-menu",
                )
                .with("sigil", "jx-toggle-class")
                .with(
                    "meta",
                    json!({"map": {
                        header_id.clone(): "phabricator-search-menu-expanded",
                        button_id.clone(): "menu-icon-selected",
                    }}),
                ),
            Some(&phutil_tag(
                "span",
                &Attrs::new()
                    .with(
                        "class",
                        "phabricator-menu-button-icon phui-icon-view phui-font-fa fa-search",
                    )
                    .with("id", button_id),
                Some(""),
            )),
        );

        // `renderSearch()`.
        let search_id = resources.unique_id();
        resources.init_behavior_with(
            "phabricator-keyboard-shortcuts",
            json!({
                "helpURI": "/help/keyboardshortcut/",
                "searchID": search_id,
                "pht": {
                    "/": "Give keyboard focus to the search box.",
                    "?": "Show keyboard shortcut help for the current page.",
                },
            }),
        );
        let alerts = if bubble.is_empty() {
            String::new()
        } else {
            javelin_tag(
                resources,
                "div",
                Attrs::new()
                    .with("class", "phabricator-main-menu-alerts")
                    .with("aural", false),
                Some(&bubble),
            )
        };
        let aural = if aural.is_empty() {
            String::new()
        } else {
            javelin_tag(
                resources,
                "span",
                Attrs::new().with("aural", true),
                Some(&aural),
            )
        };

        // A logged-out viewer of a public install: the "Log In" button is
        // the only bar extension (`PhabricatorAuthMainMenuBarExtension`).
        if self.anonymous && self.public_menu {
            let app_button = app_button.map(|button| button.render(resources));
            let logo = self.logo(resources);
            let search = self.search_view(resources, application, &search_id);
            let search_item = ListItem {
                kind: "type-link",
                children: search,
                view: TagView {
                    classes: vec!["phabricator-main-menu-search".to_owned()],
                    ..TagView::default()
                },
                ..ListItem::default()
            };
            let search_menu = super::views::list_view(
                resources,
                &[search_item],
                &TagView {
                    classes: vec!["phabricator-search-menu".to_owned()],
                    ..TagView::default()
                },
                None,
            );
            let login = self
                .login_uri
                .as_ref()
                .map_or_else(String::new, |login_uri| {
                    Button {
                        text: Some("Log In".to_owned()),
                        no_css: true,
                        ..Button::link(login_uri.clone())
                    }
                    .class("phabricator-core-login-button")
                    .render(resources)
                });
            return phutil_tag(
                "div",
                &Attrs::new()
                    .with(
                        "class",
                        "phabricator-main-menu phabricator-main-menu-background",
                    )
                    .with("id", header_id),
                Some(&format!(
                    "{}{search_button}{logo}{alerts}{aural}{search_menu}{login}",
                    app_button.unwrap_or_default(),
                )),
            );
        }

        // The bar extensions, by order: favorites, then the account menu.
        let favorites = self.favorites.as_ref().map(|entries| {
            let actions: Vec<Action> = entries
                .iter()
                .map(|entry| match entry {
                    Favorite::Link { name, icon, uri } => Action {
                        icon: Some(icon.clone()),
                        kind: Some("type-link"),
                        ..Action::link(name.clone(), uri.clone())
                    },
                    Favorite::Label(name) => Action {
                        name: name.clone(),
                        kind: Some("type-label"),
                        ..Action::default()
                    },
                    Favorite::Divider => Action::divider(),
                })
                .collect();
            Button {
                icon: Some(Icon::new("fa-bookmark")),
                no_css: true,
                dropdown: true,
                aural_label: Some("Favorites Menu".to_owned()),
                ..Button::link("#")
            }
            .class("phabricator-core-user-menu")
            .dropdown_menu(resources, &actions)
        });
        let menu_id = resources.unique_id();
        let account_actions = self.account_actions(resources, application);
        let account_menu = super::views::dropdown_metadata(resources, &account_actions);
        resources.init_behavior_with(
            "user-menu",
            json!({ "menuID": menu_id, "menu": account_menu }),
        );
        let mut account = Button {
            icon: Some(Icon::image(
                self.profile_image.clone(),
                Some("phuihead-small"),
            )),
            has_caret: true,
            no_css: true,
            aural_label: Some("Account Menu".to_owned()),
            ..Button::link(format!("/p/{}/", self.user_name))
        }
        .class("phabricator-core-user-menu");
        account.view.id = Some(menu_id);

        // The rendering, in the order of the tag's content.
        let app_button = app_button.map(|button| button.render(resources));
        let logo = self.logo(resources);
        let search = self.search_view(resources, application, &search_id);
        let search_item = ListItem {
            kind: "type-link",
            children: search,
            view: TagView {
                classes: vec!["phabricator-main-menu-search".to_owned()],
                ..TagView::default()
            },
            ..ListItem::default()
        };
        let search_menu = super::views::list_view(
            resources,
            &[search_item],
            &TagView {
                classes: vec!["phabricator-search-menu".to_owned()],
                ..TagView::default()
            },
            None,
        );
        let account = account.render(resources);
        let favorites = favorites.map(|button| button.render(resources));
        phutil_tag(
            "div",
            &Attrs::new()
                .with(
                    "class",
                    "phabricator-main-menu phabricator-main-menu-background",
                )
                .with("id", header_id),
            Some(&format!(
                "{}{search_button}{logo}{alerts}{aural}{search_menu}{dropdown}{account}{}",
                app_button.unwrap_or_default(),
                favorites.unwrap_or_default()
            )),
        )
    }

    /// `PhabricatorStandardPageView::render()` of a page whose content
    /// `body` already rendered (`willRenderPage()` renders it first).
    /// `willRenderPage()`: the page's own resources, which PHP requires
    /// after the controller built the page and before the body renders.
    /// Pages whose body renders views requiring resources which aren't in
    /// these packages call it before rendering their body, so that the
    /// packages come first, as on PHP's pages.
    pub(crate) fn will_render(resources: &mut Resources) {
        for symbol in [
            "phabricator-core-css",
            "phabricator-zindex-css",
            "phui-button-css",
            "phui-spacing-css",
            "phui-form-css",
            "phabricator-standard-page-view",
            "font-lato",
        ] {
            resources.require(symbol);
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "PHP renders it in one method, whose order the metadata follows"
    )]
    pub(crate) fn render(
        &self,
        resources: &mut Resources,
        config: &Config,
        page: &Page,
        body: &str,
        headers: &HeaderMap,
    ) -> Result<String, PageError> {
        let missing = || PageError::Fallback("resources missing from the Celerity map");
        Self::will_render(resources);
        // Mozilla's message of the day renders with the page's frame.
        resources.require("mozilla-motd-css");
        resources.init_behavior("workflow");
        if !self.anonymous {
            resources.init_behavior_with(
            "detect-timezone",
            json!({
                "offset": self.time_zone_offset,
                "uri": "/settings/timezone/",
                "message": "Your browser timezone setting differs from the timezone setting in your profile, click to reconcile.",
                "ignoreKey": "time.offset.ignore",
                "ignore": self.ignore_offset,
            }),
        );
            if self.admin {
                let (server, client) = if self.server_https {
                    ("HTTPS", "HTTP")
                } else {
                    ("HTTP", "HTTPS")
                };
                resources.init_behavior_with(
                "setup-check-https",
                json!({
                    "server_https": self.server_https,
                    "doc_name": "See Documentation",
                    "doc_href": "https://secure.phabricator.com/diviner/find/?name=Configuring%20a%20Preamble%20Script&type=article&jump=1",
                    "message": format!(
                        "This server thinks you are using {server}, but your client is convinced that it is using {client}. This is a serious misconfiguration with subtle, but significant, consequences."
                    ),
                }),
            );
            }
        }
        resources.init_behavior("lightbox-attachments");
        resources.init_behavior("aphront-form-disable-on-submit");
        resources.init_behavior("toggle-class");
        resources.init_behavior("history-install");
        resources.init_behavior("phabricator-gesture");
        resources.init_behavior_with(
            "refresh-csrf",
            json!({
                "tokenName": "__csrf__",
                "header": "X-Phabricator-Csrf",
                "viaHeader": "X-Phabricator-Via",
                "current": self.csrf_token,
            }),
        );
        resources.init_behavior("device");
        resources.init_behavior_with(
            "high-security-warning",
            json!({
                "show": self.hisec,
                "uri": "/auth/session/downgrade/",
                "message": "Your session is in high security mode. When you finish using it, click here to leave.",
            }),
        );
        if self.read_only {
            resources.init_behavior_with(
                "read-only-warning",
                json!({
                    "message": "This server is in read-only mode.",
                    "uri": "/readonly/config/",
                }),
            );
        }
        let menu = if self.anonymous && !self.public_menu {
            self.logged_out_menu(resources)
        } else {
            self.main_menu(resources, page.application, &page.application_menu)
        };

        // `getHead()`.
        let map = std::sync::Arc::clone(&self.map);
        let mask = map
            .uri_for_name("rsrc/favicons/mask-icon.svg")
            .ok_or_else(missing)?;
        let mask = config.cdn_uri(&mask).map_err(internal)?;
        let mut head = String::new();
        head.push_str(&phutil_tag(
            "meta",
            &Attrs::new().with("name", "viewport").with(
                "content",
                "width=device-width, initial-scale=1, user-scalable=no",
            ),
            None,
        ));
        head.push_str(&phutil_tag(
            "link",
            &Attrs::new()
                .with("rel", "mask-icon")
                .with("color", "#3D4B67")
                .with("href", mask),
            None,
        ));
        for (index, (rel, sizes, id)) in [
            ("apple-touch-icon", Some("76x76"), None),
            ("apple-touch-icon", Some("120x120"), None),
            ("apple-touch-icon", Some("152x152"), None),
            ("icon", None, Some("favicon")),
        ]
        .into_iter()
        .enumerate()
        {
            head.push_str(&phutil_tag(
                "link",
                &Attrs::new()
                    .with("rel", rel)
                    .with("sizes", sizes)
                    .with("id", id)
                    .with("href", &self.favicons[index]),
                None,
            ));
        }
        head.push_str(&phutil_tag(
            "meta",
            &Attrs::new()
                .with("name", "referrer")
                .with("content", "no-referrer"),
            None,
        ));
        let postprocessor = Some("default");
        head.push_str(
            &resources
                .render_resources_of_type(&map, config, postprocessor, "css")
                .ok_or_else(missing)?,
        );
        if let Some(font) = &self.monospaced {
            // `hsprintf()` of the filtered rule, which PHP marks safe: its
            // quotes aren't escaped.
            head.push_str(
                "<style type=\"text/css\">.PhabricatorMonospaced, \
                 .phabricator-remarkup .remarkup-code-block .remarkup-code { font: ",
            );
            head.push_str(font);
            head.push_str(" !important; } </style>");
        }
        head.push_str(
            &resources
                .render_single_resource(&map, config, postprocessor, "javelin-magical-init")
                .ok_or_else(missing)?,
        );

        // `getBody()`.
        let motd = self.motd.as_ref().map(|(title, message)| {
            super::views::info_view(resources, "warning", Some(title), message)
        });
        // A formation view holds the footer in its content column
        // (`PHUIFormationView::setFooter()`, [`Self::footer()`]).
        let footer = if is_formation(body) {
            ""
        } else {
            self.footer.as_deref().unwrap_or_default()
        };
        let content = Self::page_body(resources, page, body, footer);
        let main_page = phutil_tag(
            "div",
            &Attrs::new()
                .with("id", "phabricator-standard-page")
                .with("class", "phabricator-standard-page"),
            Some(&format!(
                "{menu}{}{}",
                motd.unwrap_or_default(),
                phutil_tag(
                    "div",
                    &Attrs::new()
                        .with("id", "phabricator-standard-page-body")
                        .with("class", "phabricator-standard-page-body"),
                    Some(&content),
                )
            )),
        );
        resources.init_behavior_with(
            "quicksand-blacklist",
            json!({ "patterns": ["/file/(data|download)/.*", "/auth/.*"] }),
        );
        let body_html = phutil_tag(
            "div",
            &Attrs::new()
                .with("class", "main-page-frame")
                .with("id", "main-page-frame"),
            Some(&main_page),
        );

        // `getTail()`.
        let mut tail = resources
            .render_resources_of_type(&map, config, postprocessor, "js")
            .ok_or_else(missing)?;
        tail.push_str(&resources.render_html_footer());

        let prefix = if self.title_glyphs {
            page.application.glyph.to_owned()
        } else if page.application.name.is_empty() {
            String::new()
        } else {
            format!("[{}]", page.application.name)
        };
        let title = if prefix.is_empty() {
            page.title.clone()
        } else {
            format!("{prefix} {}", page.title)
        };
        let mut classes = vec![device_class(headers)];
        if let Some(platform) = platform_class(headers) {
            classes.push(platform);
        }
        let theme = format!("phui-theme-{}", self.theme);
        classes.push(&theme);
        for class in &page.classes {
            classes.push(class);
        }
        Ok(format!(
            "<!DOCTYPE html><html><head><meta charset=\"UTF-8\" /><title>{}</title>{head}</head>{}</html>",
            escape(&title),
            phutil_tag(
                "body",
                &Attrs::new().with("class", classes.join(" ")),
                Some(&format!("{body_html}{tail}")),
            )
        ))
    }

    /// An `AphrontSideNavFilterView` a controller renders as the page's
    /// content (`appendChild($nav)`), before the page around it: `page`'s
    /// navigation, around its crumbs and `body`.
    pub(crate) fn side_nav(resources: &mut Resources, page: &Page, body: &str) -> String {
        Self::page_body(resources, page, body, "")
    }

    /// `renderPageBodyContent()`: the navigation with the crumbs and the
    /// content, or the crumbs and the content.
    fn page_body(resources: &mut Resources, page: &Page, body: &str, footer: &str) -> String {
        let Some(nav) = &page.nav else {
            // A page which draws its crumbs itself (in a formation view).
            if page.crumbs.is_empty() && page.crumb_actions.is_empty() {
                return format!("{body}{footer}");
            }
            let crumbs = super::views::crumbs(
                resources,
                &page.crumb_actions,
                &page.crumbs,
                page.crumbs_border,
            );
            return format!("{crumbs}{body}{footer}");
        };
        nav_view(
            resources,
            nav,
            &page.crumb_actions,
            &page.crumbs,
            page.crumbs_border,
            |_| format!("{body}{footer}"),
        )
    }
}

/// `AphrontSideNavFilterView` with its crumbs, around content which renders
/// after the menu and the crumbs: the navigation a controller appends to
/// its page itself (`newPage()->appendChild($nav)`).
pub(crate) fn nav_view(
    resources: &mut Resources,
    nav: &SideNav,
    crumb_actions: &[CrumbAction],
    crumbs: &[Crumb],
    crumbs_border: bool,
    content: impl FnOnce(&mut Resources) -> String,
) -> String {
    resources.require("phui-basic-nav-view-css");
    resources.require("phabricator-nav-view-css");
    let content_id = resources.unique_id();
    let main_id = resources.unique_id();
    let mut local_menu = String::new();
    let mut classes = vec!["phabricator-nav"];
    if !nav.items.is_empty() {
        let local_id = resources.unique_id();
        let _background_id = resources.unique_id();
        classes.push("has-local-nav");
        let menu = super::views::list_view(resources, &nav.items, &TagView::default(), None);
        local_menu = phutil_tag(
            "div",
            &Attrs::new()
                .with("class", "phabricator-nav-local phabricator-side-menu")
                .with("id", local_id),
            Some(&menu),
        );
    }
    // `setShowContentCrumbs(false)`: no crumbs at all.
    let has_crumbs = !crumbs.is_empty() || !crumb_actions.is_empty();
    let crumbs = if has_crumbs {
        classes.push("has-crumbs");
        super::views::crumbs(resources, crumb_actions, crumbs, crumbs_border)
    } else {
        String::new()
    };
    let body = content(resources);
    let menu = phutil_tag(
        "div",
        &Attrs::new()
            .with("class", classes.join(" "))
            .with("id", main_id),
        Some(&format!(
            "{local_menu}{}",
            phutil_tag(
                "div",
                &Attrs::new()
                    .with("class", "phabricator-nav-content plb")
                    .with("id", content_id),
                Some(&format!("{crumbs}{body}")),
            )
        )),
    );
    if nav.profile_menu {
        div(
            "phui-navigation-shell phui-profile-menu phui-basic-nav",
            &menu,
        )
    } else {
        div("phui-navigation-shell phui-basic-nav", &menu)
    }
}

/// `AphrontWebpageResponse`: the page with PHP's headers.
pub(crate) fn html_response(
    config: &Config,
    request: &HeaderMap,
    now: i64,
    html: String,
) -> axum::response::Response {
    use axum::http::{HeaderValue, header};

    let mut response = axum::response::Response::new(axum::body::Body::empty());
    let headers = response.headers_mut();
    crate::php_headers::base_headers(headers, config, request);
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=UTF-8"),
    );
    crate::php_headers::cache_headers(headers, &crate::php_headers::Options::default(), now);
    headers.insert(
        axum::http::HeaderName::from_static("x-phab-style"),
        HeaderValue::from_static("phabricator"),
    );
    let body = crate::php_headers::compress_output(headers, request, html.into_bytes());
    *response.body_mut() = axum::body::Body::from(body);
    response
}

/// The device class `getBodyClasses()` guesses from the user agent.
fn device_class(headers: &HeaderMap) -> &'static str {
    let agent = headers
        .get(axum::http::header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let android_chrome_mobile =
        agent.contains("Android") && agent.split("Android").skip(1).any(is_chrome_mobile);
    if agent.contains("iPhone") || agent.contains("iPod") || android_chrome_mobile {
        "device-phone device"
    } else if agent.contains("iPad")
        || agent
            .split("Android")
            .skip(1)
            .any(|rest| rest.contains("Chrome/"))
    {
        "device-tablet device"
    } else {
        "device-desktop"
    }
}

/// `Chrome/[.0-9]* Mobile` after "Android".
fn is_chrome_mobile(text: &str) -> bool {
    text.match_indices("Chrome/").any(|(index, found)| {
        let rest = &text[index + found.len()..];
        let version = rest.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
        version.starts_with(" Mobile")
    })
}

/// The platform class of the user agent.
fn platform_class(headers: &HeaderMap) -> Option<&'static str> {
    let agent = headers
        .get(axum::http::header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if agent.contains("Windows") {
        Some("platform-windows")
    } else if agent.contains("Macintosh") {
        Some("platform-mac")
    } else if agent.contains("X11") {
        Some("platform-linux")
    } else {
        None
    }
}

/// Whether a request asks for what the Phabricator style of a page
/// can't answer: Quicksand's content, Ajax or a workflow, a printable or
/// aural page, which PHP answers.
pub(crate) fn unsupported_request(query: Option<&str>) -> Option<&'static str> {
    for (key, _) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        match key.as_ref() {
            "__quicksand__" | "__ajax__" | "__wflow__" | "__metablock__" => {
                return Some("Quicksand and Ajax requests");
            }
            "__print__" | "__aural__" => return Some("printable and aural pages"),
            _ => {}
        }
    }
    None
}

/// The query string of a page whose controller reads no parameter (an
/// object's page): any parameter, like a link's tracking ones, draws the
/// same page, but for those `AphrontRequest` reads itself (`__ajax__`,
/// `__print__`... every key starting with `__`), which are PHP's.
pub(crate) fn ignored_parameters(
    query: Option<&str>,
    reason: &'static str,
) -> Result<(), PageError> {
    if let Some(reason) = unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    for (key, _) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        if key.is_empty() || key.starts_with("__") {
            return Err(PageError::Fallback(reason));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    #[test]
    fn forms_to_absolute_uris_get_no_csrf_token() {
        let render = |action: &str| {
            form(
                &mut Resources::new(0),
                "B@token",
                Attrs::new().with("action", action).with("method", "POST"),
                "",
            )
        };
        assert!(render("/file/download/k/PHID-FILE-1/x").contains("B@token"));
        for action in ["http://cdn.test/x", "https://cdn.test/x", "//cdn.test/x"] {
            let html = render(action);
            assert!(
                !html.contains("__csrf__") && !html.contains("__form__"),
                "{html}"
            );
        }
    }

    #[test]
    fn object_pages_ignore_parameters_but_php_own() {
        assert!(ignored_parameters(None, "x").is_ok());
        assert!(ignored_parameters(Some("utm_source=mail&x=1"), "x").is_ok());
        for query in [
            "__ajax__=1",
            "__print__=1",
            "__profile__=page",
            "=1",
            "a=1&__x=2",
        ] {
            assert!(ignored_parameters(Some(query), "x").is_err(), "{query}");
        }
    }

    #[test]
    fn formation_views_are_recognized() {
        assert!(is_formation(
            r#"<table id="UQ0_3" class="phui-formation-view" data-sigil="phuix-formation-view"><tbody>"#
        ));
        assert!(!is_formation(
            r#"<div class="phui-box"><table class="phui-formation-view">"#
        ));
        assert!(!is_formation(r#"<table class="aphront-table-view">"#));
    }

    #[test]
    fn footers_render_like_php() {
        let mut config = Config::default();
        config.push_layer(
            "test",
            serde_json::Map::from_iter([(
                "ui.footer-items".to_owned(),
                json!([
                    {"name": "Terms & Conditions", "href": "https://example.com/terms"},
                    {"name": "Bad", "href": "javascript:alert(1)"},
                ]),
            )]),
        );
        assert_eq!(
            footer(&config).unwrap().as_deref(),
            Some(concat!(
                r#"<div class="phabricator-standard-page-footer grouped">"#,
                r#"<a href="https://example.com/terms">Terms &amp; Conditions</a> · "#,
                r#"<span>Bad</span></div>"#,
            ))
        );
        assert_eq!(footer(&Config::default()).unwrap(), None);
    }

    #[test]
    fn devices_are_guessed_like_php() {
        let mut headers = HeaderMap::new();
        assert_eq!(device_class(&headers), "device-desktop");
        for (agent, device, platform) in [
            (
                "Mozilla/5.0 (X11; Linux x86_64; rv:120.0) Gecko/20100101 Firefox/120.0",
                "device-desktop",
                Some("platform-linux"),
            ),
            (
                "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X)",
                "device-phone device",
                None,
            ),
            (
                "Mozilla/5.0 (Linux; Android 14) Chrome/120.0.1 Mobile Safari/537.36",
                "device-phone device",
                None,
            ),
            (
                "Mozilla/5.0 (Linux; Android 14) Chrome/120.0.1 Safari/537.36",
                "device-tablet device",
                None,
            ),
            (
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0)",
                "device-desktop",
                Some("platform-mac"),
            ),
        ] {
            headers.insert(
                axum::http::header::USER_AGENT,
                HeaderValue::from_static(agent),
            );
            assert_eq!(device_class(&headers), device, "{agent}");
            assert_eq!(platform_class(&headers), platform, "{agent}");
        }
    }

    #[test]
    fn favicon_keys_are_php_s() {
        // The keys PHP cached on the development stack.
        let mut config = Config::default();
        config.push_layer(
            "test",
            serde_json::Map::from_iter([
                (
                    "phabricator.base-uri".to_owned(),
                    json!("http://phab-rust-1.tail153c3.ts.net/"),
                ),
                (
                    "security.alternate-file-domain".to_owned(),
                    json!("http://phab-rust-1.tail153c3.ts.net/"),
                ),
            ]),
        );
        let keys = favicon_keys(&config).unwrap();
        assert_eq!(
            keys,
            [
                "favicon(oHV60zx87RP0,rlz5Kl3aNWTG,8)",
                "favicon(oHV60zx87RP0,4YJAagoVgHnE,8)",
                "favicon(oHV60zx87RP0,HOwbjDXUTk8Z,8)",
                "favicon(oHV60zx87RP0,wAK4LaieqDA3,8)",
                "favicon(oHV60zx87RP0,oQN1m8g4aPca,8)",
            ]
        );
    }

    #[test]
    fn workflows_go_to_php() {
        assert!(unsupported_request(Some("__quicksand__=1")).is_some());
        assert!(unsupported_request(Some("__print__=1")).is_some());
        assert!(unsupported_request(Some("after=10")).is_none());
        assert!(unsupported_request(None).is_none());
    }
}
