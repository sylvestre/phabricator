//! The fields of query panels' forms (`PhabricatorDashboardQueryPanelType`):
//! "Search For" (`PhabricatorDashboardQueryPanelApplicationEditField`), the
//! search engines whose results a panel can show, "Query"
//! (`PhabricatorDashboardQueryPanelQueryEditField`), filled by the
//! `dashboard-query-panel-select` behavior with the enabled named queries
//! of every engine, and "Limit" (`PhabricatorIntEditField`).
//!
//! The engines are those `canUseInPanelContext()` lets in panels, with the
//! application each belongs to, its `getResultTypeDescription()` and the
//! builtin queries of a logged-in viewer (`getBuiltinQueryNames()`; the
//! people's "Approval Queue" for administrators only). The viewer's and
//! the global saved queries come from `search_namedquery`, as
//! `loadEnabledNamedQueries()` merges them.

use phab_db::sqlx;
use serde_json::{Map, Value, json};

use crate::error::PageError;
use crate::search_engines::{self, Builtin};
use crate::state::WebState;
use crate::viewer::WebUser;

/// A search engine which can be used in panels.
pub(super) struct PanelEngine {
    pub(super) class: &'static str,
    /// `getApplicationClassName()`.
    application: &'static str,
    /// `getResultTypeDescription()`.
    description: &'static str,
    builtins: &'static [Builtin],
    /// The builtin queries only administrators get.
    admin_builtins: &'static [Builtin],
}

const fn panel_engine(
    class: &'static str,
    application: &'static str,
    description: &'static str,
    builtins: &'static [Builtin],
) -> PanelEngine {
    PanelEngine {
        class,
        application,
        description,
        builtins,
        admin_builtins: &[],
    }
}

const ALMANAC: &str = "PhabricatorAlmanacApplication";
const DIFFERENTIAL: &str = "PhabricatorDifferentialApplication";
const DIFFUSION: &str = "PhabricatorDiffusionApplication";
const HARBORMASTER: &str = "PhabricatorHarbormasterApplication";
const HERALD: &str = "PhabricatorHeraldApplication";
const FEED: &str = "PhabricatorFeedApplication";
const PEOPLE: &str = "PhabricatorPeopleApplication";

/// The engines `canUseInPanelContext()` lets in panels, by class name
/// (`PhutilClassMapQuery`'s order).
pub(super) const PANEL_ENGINES: [PanelEngine; 35] = [
    panel_engine(
        "AlmanacBindingSearchEngine",
        ALMANAC,
        "Almanac Bindings",
        &[("all", "All Bindings")],
    ),
    panel_engine(
        "AlmanacDeviceSearchEngine",
        ALMANAC,
        "Almanac Devices",
        &[("active", "Active Devices"), ("all", "All Devices")],
    ),
    panel_engine(
        "AlmanacInterfaceSearchEngine",
        ALMANAC,
        "Almanac Interfaces",
        &[("all", "All Interfaces")],
    ),
    panel_engine(
        "AlmanacNamespaceSearchEngine",
        ALMANAC,
        "Almanac Namespaces",
        &[("all", "All Namespaces")],
    ),
    panel_engine(
        "AlmanacNetworkSearchEngine",
        ALMANAC,
        "Almanac Networks",
        &[("all", "All Networks")],
    ),
    panel_engine(
        "AlmanacServiceSearchEngine",
        ALMANAC,
        "Almanac Services",
        &[("all", "All Services")],
    ),
    panel_engine(
        "DifferentialDiffSearchEngine",
        DIFFERENTIAL,
        "Differential Diffs",
        &[("all", "All Diffs")],
    ),
    panel_engine(
        "DifferentialRevisionSearchEngine",
        DIFFERENTIAL,
        "Differential Revisions",
        search_engines::REVISIONS,
    ),
    panel_engine(
        "DiffusionInternalCommitSearchEngine",
        DIFFUSION,
        "Diffusion Raw Commits",
        &[],
    ),
    panel_engine(
        "DiffusionRepositoryIdentitySearchEngine",
        DIFFUSION,
        "Repository Identities",
        &[("all", "All Identities")],
    ),
    panel_engine(
        "DiffusionSyncLogSearchEngine",
        DIFFUSION,
        "Sync Logs",
        &[("all", "All Sync Logs")],
    ),
    panel_engine(
        "HarbormasterArtifactSearchEngine",
        HARBORMASTER,
        "Harbormaster Artifacts",
        &[("all", "All Artifacts")],
    ),
    panel_engine(
        "HarbormasterBuildLogSearchEngine",
        HARBORMASTER,
        "Harbormaster Build Logs",
        &[("all", "All Builds")],
    ),
    panel_engine(
        "HarbormasterBuildPlanSearchEngine",
        HARBORMASTER,
        "Harbormaster Build Plans",
        &[("active", "Active Plans"), ("all", "All Plans")],
    ),
    panel_engine(
        "HarbormasterBuildSearchEngine",
        HARBORMASTER,
        "Harbormaster Builds",
        search_engines::BUILDS,
    ),
    panel_engine(
        "HarbormasterBuildStepSearchEngine",
        HARBORMASTER,
        "Harbormaster Build Steps",
        &[("all", "All Steps")],
    ),
    panel_engine(
        "HarbormasterBuildTargetSearchEngine",
        HARBORMASTER,
        "Harbormaster Build Targets",
        &[("all", "All Targets")],
    ),
    panel_engine(
        "HarbormasterBuildableSearchEngine",
        HARBORMASTER,
        "Harbormaster Buildables",
        &[("all", "All Buildables")],
    ),
    panel_engine(
        "HeraldRuleSearchEngine",
        HERALD,
        "Herald Rules",
        search_engines::HERALD_RULES,
    ),
    panel_engine(
        "HeraldWebhookSearchEngine",
        HERALD,
        "Webhooks",
        &[("active", "Active"), ("all", "All")],
    ),
    panel_engine(
        "PhabricatorAppSearchEngine",
        "PhabricatorApplicationsApplication",
        "Applications",
        &[("launcher", "Launcher"), ("all", "All Applications")],
    ),
    panel_engine(
        "PhabricatorCalendarEventSearchEngine",
        "PhabricatorCalendarApplication",
        "Calendar Events",
        &[
            ("month", "Month View"),
            ("day", "Day View"),
            ("upcoming", "Upcoming Events"),
            ("all", "All Events"),
        ],
    ),
    panel_engine(
        "PhabricatorCommitSearchEngine",
        DIFFUSION,
        "Diffusion Commits",
        search_engines::COMMITS,
    ),
    panel_engine(
        "PhabricatorDashboardPortalSearchEngine",
        "PhabricatorDashboardApplication",
        "Portals",
        &[("all", "All Portals")],
    ),
    panel_engine(
        "PhabricatorFeedSearchEngine",
        FEED,
        "Feed Stories",
        search_engines::FEED,
    ),
    panel_engine(
        "PhabricatorFeedTransactionSearchEngine",
        FEED,
        "Transactions",
        &[("all", "All Transactions")],
    ),
    panel_engine(
        "PhabricatorFlagSearchEngine",
        "PhabricatorFlagsApplication",
        "Flags",
        search_engines::FLAGS,
    ),
    panel_engine(
        "PhabricatorNotificationSearchEngine",
        "PhabricatorNotificationsApplication",
        "Notifications",
        search_engines::NOTIFICATIONS,
    ),
    panel_engine(
        "PhabricatorPeopleLogSearchEngine",
        PEOPLE,
        "Account Activity",
        &[("all", "All")],
    ),
    PanelEngine {
        class: "PhabricatorPeopleSearchEngine",
        application: PEOPLE,
        description: "Users",
        builtins: search_engines::PEOPLE,
        admin_builtins: &[("approval", "Approval Queue")],
    },
    panel_engine(
        "PhabricatorProjectSearchEngine",
        "PhabricatorProjectApplication",
        "Projects",
        search_engines::PROJECTS,
    ),
    panel_engine(
        "PhabricatorRepositorySearchEngine",
        DIFFUSION,
        "Repositories",
        search_engines::REPOSITORIES,
    ),
    panel_engine(
        "PhabricatorSearchApplicationSearchEngine",
        "PhabricatorSearchApplication",
        "Fulltext Search Results",
        search_engines::FULLTEXT,
    ),
    panel_engine(
        "PhabricatorSpacesNamespaceSearchEngine",
        "PhabricatorSpacesApplication",
        "Spaces",
        &[("active", "Active Spaces"), ("all", "All Spaces")],
    ),
    panel_engine(
        "PhabricatorUserPreferencesSearchEngine",
        "PhabricatorSettingsApplication",
        "User Preferences",
        &[("all", "All Settings")],
    ),
];

impl PanelEngine {
    fn builtin_queries(&self, is_admin: bool) -> Vec<Builtin> {
        let mut builtins = self.builtins.to_vec();
        if is_admin {
            builtins.extend_from_slice(self.admin_builtins);
        }
        builtins
    }
}

/// Whether PHP's `asort()` might order `text` otherwise than by bytes,
/// `==` compare it as a number, or PHP's arrays make an integer of it as
/// a key: numeric strings (and a few more, like `inf`).
fn is_numeric_like(text: &str) -> bool {
    text.trim().parse::<f64>().is_ok()
}

/// The enabled named queries of every panel engine, by engine (in the
/// engines' order, those without any left out), each engine's sorted by
/// name as `asort()` sorts them: the `options` of the query field's
/// behavior.
pub(super) async fn named_queries<S: WebState>(
    state: &S,
    viewer: &WebUser,
) -> Result<Vec<(&'static str, Vec<(String, String)>)>, PageError> {
    let database = state.database();
    let marks = vec!["?"; PANEL_ENGINES.len()].join(", ");
    let sql = format!(
        "SELECT engineClassName, queryKey, queryName, isBuiltin, isDisabled FROM {} \
         WHERE engineClassName IN ({marks}) AND userPHID IN (?, 'scope.global')",
        database.table("search", "search_namedquery")
    );
    // The columns are binary (`utf8mb4_bin`): bytes, which are UTF-8.
    let mut query = sqlx::query_as::<_, (Vec<u8>, Vec<u8>, Vec<u8>, bool, bool)>(&sql);
    for engine in &PANEL_ENGINES {
        query = query.bind(engine.class);
    }
    let rows = query
        .bind(viewer.user.phid.as_str())
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
    let rows: Vec<(String, String, String, bool, bool)> = rows
        .into_iter()
        .map(|(class, key, name, is_builtin, is_disabled)| {
            (text(class), text(key), text(name), is_builtin, is_disabled)
        })
        .collect();
    let mut all = Vec::new();
    for engine in &PANEL_ENGINES {
        let builtins = engine.builtin_queries(viewer.user.is_admin);
        let mut saved: Vec<(&str, &str, bool, bool)> = Vec::new();
        for (class, key, name, is_builtin, is_disabled) in &rows {
            if class != engine.class {
                continue;
            }
            if saved.iter().any(|(known, ..)| known == key) {
                return Err(PageError::Fallback("named queries saved twice"));
            }
            saved.push((key, name, *is_builtin, *is_disabled));
        }
        let mut queries: Vec<(String, String)> = Vec::new();
        for (key, name, is_builtin, is_disabled) in &saved {
            if *is_builtin {
                let Some((_, builtin)) = builtins.iter().find(|(known, _)| known == key) else {
                    continue;
                };
                if !is_disabled {
                    queries.push(((*key).to_owned(), (*builtin).to_owned()));
                }
            } else {
                queries.push(((*key).to_owned(), (*name).to_owned()));
            }
        }
        for (key, name) in &builtins {
            if !saved.iter().any(|(known, ..)| known == key) {
                queries.push(((*key).to_owned(), (*name).to_owned()));
            }
        }
        if queries
            .iter()
            .any(|(key, name)| is_numeric_like(key) || is_numeric_like(name))
        {
            return Err(PageError::Fallback("named queries with numeric names"));
        }
        // `asort()`, which is stable.
        queries.sort_by(|(_, left), (_, right)| left.as_bytes().cmp(right.as_bytes()));
        if !queries.is_empty() {
            all.push((engine.class, queries));
        }
    }
    Ok(all)
}

/// The options of "Search For": the engines of the applications the
/// viewer sees, by description, after the value when it isn't one of
/// them.
pub(super) async fn engine_options<S: WebState>(
    state: &S,
    viewer: &WebUser,
    value: &str,
) -> Result<Vec<(String, String)>, PageError> {
    let applications: Vec<&str> = PANEL_ENGINES
        .iter()
        .map(|engine| engine.application)
        .collect();
    let visible = viewer.can_see_applications(state, &applications).await?;
    let mut engines: Vec<&PanelEngine> = PANEL_ENGINES
        .iter()
        .zip(visible)
        .filter_map(|(engine, visible)| visible.then_some(engine))
        .collect();
    let mut options = Vec::new();
    if !value.is_empty() && !engines.iter().any(|engine| engine.class == value) {
        options.push((value.to_owned(), value.to_owned()));
    }
    engines.sort_by(|left, right| left.description.cmp(right.description));
    options.extend(
        engines
            .into_iter()
            .map(|engine| (engine.class.to_owned(), engine.description.to_owned())),
    );
    Ok(options)
}

/// What the query field shows for `value`: its only option's label and
/// the behavior's configuration (without the control IDs).
pub(super) fn query_value(
    queries: &[(&'static str, Vec<(String, String)>)],
    value: &str,
) -> Result<(String, Map<String, Value>), PageError> {
    if is_numeric_like(value) {
        return Err(PageError::Fallback("numeric query keys"));
    }
    let seen = queries
        .iter()
        .any(|(_, list)| list.iter().any(|(key, _)| key == value));
    let name = if !value.is_empty() && !seen {
        format!("Custom Query (\"{value}\")")
    } else {
        "(None)".to_owned()
    };
    let options: Map<String, Value> = queries
        .iter()
        .map(|(class, list)| {
            let list: Vec<Value> = list
                .iter()
                .map(|(key, name)| json!({ "key": key, "name": name }))
                .collect();
            ((*class).to_owned(), Value::Array(list))
        })
        .collect();
    let mut config = Map::new();
    config.insert("options".to_owned(), Value::Object(options));
    config.insert(
        "value".to_owned(),
        json!({
            "key": if value.is_empty() { Value::Null } else { json!(value) },
            "name": name,
        }),
    );
    Ok((name, config))
}

/// `AphrontRequest::getInt()` of a posted string: PHP's `(int)` cast of
/// its leading numeric part (leading whitespace, a sign, digits, then a
/// decimal part or an exponent, which make it a float that the cast
/// truncates); values beyond 64-bit integers are left to PHP.
pub(crate) fn php_int(text: &str) -> Result<i64, PageError> {
    let unsupported = || PageError::Fallback("limits PHP may read as floats");
    let rest = text.trim_start_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
    let bytes = rest.as_bytes();
    let mut end = usize::from(matches!(bytes.first(), Some(b'-' | b'+')));
    let digits_from = |start: usize| {
        start
            + bytes[start.min(bytes.len())..]
                .iter()
                .take_while(|byte| byte.is_ascii_digit())
                .count()
    };
    let integer_end = digits_from(end);
    let mut has_digits = integer_end > end;
    let mut is_float = false;
    end = integer_end;
    if bytes.get(end) == Some(&b'.') {
        let fraction_end = digits_from(end + 1);
        if has_digits || fraction_end > end + 1 {
            has_digits = true;
            is_float = true;
            end = fraction_end;
        }
    }
    if !has_digits {
        return Ok(0);
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let mut exponent = end + 1;
        if matches!(bytes.get(exponent), Some(b'-' | b'+')) {
            exponent += 1;
        }
        let exponent_end = digits_from(exponent);
        if exponent_end > exponent {
            is_float = true;
            end = exponent_end;
        }
    }
    let number = &rest[..end];
    if !is_float {
        return number.parse().map_err(|_| unsupported());
    }
    let value: f64 = number.parse().map_err(|_| unsupported())?;
    let truncated = value.trunc();
    // `i64::MAX as f64` rounds up to 2^63, which doesn't fit.
    #[expect(
        clippy::cast_precision_loss,
        reason = "the bounds of the cast, as floats"
    )]
    let (low, high) = (i64::MIN as f64, i64::MAX as f64);
    if !truncated.is_finite() || truncated < low || truncated >= high {
        return Err(unsupported());
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "checked to be within the range of i64, already truncated"
    )]
    Ok(truncated as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ints_like_php() {
        assert_eq!(php_int("1e2").ok(), Some(100));
        assert_eq!(php_int(" 12abc").ok(), Some(12));
        assert_eq!(php_int("1.9").ok(), Some(1));
        assert_eq!(php_int("-1.9").ok(), Some(-1));
        assert_eq!(php_int(".5e1").ok(), Some(5));
        assert_eq!(php_int("1e").ok(), Some(1));
        assert_eq!(php_int("1.").ok(), Some(1));
        assert_eq!(php_int("abc").ok(), Some(0));
        assert_eq!(php_int("-").ok(), Some(0));
        assert_eq!(php_int("2.5E-1").ok(), Some(0));
        assert!(php_int("1e30").is_err());
        assert!(php_int("99999999999999999999").is_err());
    }

    #[test]
    fn engines_are_in_class_order_and_share_the_lists_builtins() {
        for pair in PANEL_ENGINES.windows(2) {
            assert!(pair[0].class < pair[1].class, "{}", pair[1].class);
        }
        for engine in &PANEL_ENGINES {
            if let Some(known) = search_engines::find(engine.class) {
                assert_eq!(known.builtins, engine.builtins, "{}", engine.class);
                assert_eq!(known.admin_builtins, engine.admin_builtins);
            }
        }
    }

    #[test]
    fn reads_integers_as_php_casts_them() {
        assert_eq!(php_int("").unwrap(), 0);
        assert_eq!(php_int("abc").unwrap(), 0);
        assert_eq!(php_int("12abc").unwrap(), 12);
        assert_eq!(php_int("  -3").unwrap(), -3);
        assert_eq!(php_int("+7").unwrap(), 7);
        assert_eq!(php_int("1e3").unwrap(), 1000);
        assert_eq!(php_int("1.5").unwrap(), 1);
        assert!(php_int("9999999999999999999").is_err());
    }

    #[test]
    fn names_values_the_engines_dont_have() {
        let queries = vec![(
            "HeraldRuleSearchEngine",
            vec![("all".to_owned(), "All".to_owned())],
        )];
        assert_eq!(query_value(&queries, "").unwrap().0, "(None)");
        assert_eq!(query_value(&queries, "all").unwrap().0, "(None)");
        assert_eq!(
            query_value(&queries, "zz").unwrap().0,
            "Custom Query (\"zz\")"
        );
        assert!(query_value(&queries, "12").is_err());
        assert!(is_numeric_like(" 1.5"));
        assert!(!is_numeric_like("Active"));
    }
}
