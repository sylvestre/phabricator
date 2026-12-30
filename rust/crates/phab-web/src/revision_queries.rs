//! The revision queries people save (`DifferentialRevisionSearchEngine`),
//! in the Phabricator style: the search form's post, which saves the
//! query (`buildSavedQueryFromRequest()`, `saveQuery()`) and redirects to
//! its results, and the parameters of a saved query, which
//! [`crate::revision_list`] shows.
//!
//! The form's post is saved as PHP's search fields read it: the tokens of
//! the datasource fields as posted, users' and projects' PHIDs and
//! functions, a username in the author and subscriber fields (the user's
//! PHID), a field's aliases when its key isn't posted, and the texts.
//! Rust runs the saved queries whose tokens it evaluates like PHP's
//! datasources: users, projects and repositories by PHID, `viewer()`, the
//! status keys, `open()` and `closed()`. Left to PHP (`421`, before
//! anything is written): project slugs, several usernames in a field, the
//! parameters only Conduit sets (`modifiedStart`, `affectedPaths`, `ids`,
//! `phids`...), and forms PHP reads differently (lists which aren't posted
//! as `name[]`, parameters in the URI, bodies which aren't UTF-8). Saved
//! queries with other tokens, fulltext queries, dates, the `relevance`
//! order or buckets are PHP's to run.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;
use phab_core::{Phid, PhidType, php};
use phab_policy::application;
use serde_json::{Map, Value, json};

use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::form::Token;
use crate::search_form::{SavedQuery, is_function_token};
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;

/// The search engine's class.
pub(crate) const ENGINE_CLASS: &str = "DifferentialRevisionSearchEngine";

/// The parameters of a saved query, in `buildSearchFields()`' order.
const PARAMETERS: [&str; 17] = [
    "responsiblePHIDs",
    "authorPHIDs",
    "reviewerPHIDs",
    "repositoryPHIDs",
    "statuses",
    "createdStart",
    "createdEnd",
    "modifiedStart",
    "modifiedEnd",
    "affectedPaths",
    "query",
    "ids",
    "phids",
    "subscriberPHIDs",
    "projectPHIDs",
    "order",
    "bucket",
];

/// `getBuiltinOrderAliasMap()` of `DifferentialRevisionQuery`: each key
/// and alias, with its order, in PHP's order (`head_key()` is `newest`).
const ORDER_ALIASES: [(&str, &str); 8] = [
    ("newest", "newest"),
    ("created", "newest"),
    ("order-created", "newest"),
    ("oldest", "oldest"),
    ("relevance", "relevance"),
    ("updated", "updated"),
    ("order-modified", "updated"),
    ("outdated", "outdated"),
];

/// The builtin order of a saved `order` (`buildQueryFromSavedQuery()`):
/// a key or an alias names its order, anything else (no order, an empty
/// or unknown one) is the first builtin order, `newest`.
fn builtin_order(order: Option<&str>) -> &'static str {
    order
        .and_then(|order| ORDER_ALIASES.iter().find(|(alias, _)| *alias == order))
        .map_or("newest", |(_, key)| key)
}

/// `DifferentialRevisionResultBucket::getAllResultBuckets()`.
const BUCKETS: [&str; 3] = ["action", "action-with-needs-changes", "action-not-accepted"];

/// The status keys (`DifferentialRevisionStatus::getAll()`).
const STATUSES: [&str; 7] = [
    "needs-review",
    "needs-revision",
    "changes-planned",
    "accepted",
    "published",
    "abandoned",
    "draft",
];

/// What a tokenizer of the form takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Values {
    /// Users and `viewer()`.
    Users,
    /// Users, projects and `viewer()`.
    UsersOrProjects,
    /// [`Self::UsersOrProjects`], and the texts which aren't PHIDs or
    /// functions (`?reviewers=alice`): `PhabricatorSearchDatasourceField`
    /// keeps them as given, and neither the people nor the projects
    /// datasource evaluates them (no `evaluateValues()`), so the query
    /// looks for a reviewer whose PHID is the text, and finds none.
    Reviewers,
    Projects,
    Repositories,
    Statuses,
}

/// The tokenizers of the form: parameter and what it takes.
const TOKENIZERS: [(&str, Values); 7] = [
    ("responsiblePHIDs", Values::UsersOrProjects),
    ("authorPHIDs", Values::Users),
    ("reviewerPHIDs", Values::Reviewers),
    ("repositoryPHIDs", Values::Repositories),
    ("statuses", Values::Statuses),
    ("subscriberPHIDs", Values::UsersOrProjects),
    ("projectPHIDs", Values::Projects),
];

/// The text fields of the form (`getStr()`).
const TEXTS: [&str; 5] = ["query", "createdStart", "createdEnd", "order", "bucket"];

/// Whether Rust evaluates `token` of a tokenizer which takes `values`
/// like PHP's datasource.
fn evaluates(values: Values, token: &str) -> bool {
    let of_type = |kind: PhidType| Phid::new(token).phid_type() == kind;
    match values {
        Values::Users => token == "viewer()" || of_type(PhidType::USER),
        Values::UsersOrProjects => {
            token == "viewer()" || of_type(PhidType::USER) || of_type(PhidType::PROJECT)
        }
        Values::Reviewers => evaluates(Values::UsersOrProjects, token) || is_unknown_text(token),
        Values::Projects => of_type(PhidType::PROJECT),
        Values::Repositories => of_type(PhidType::REPOSITORY),
        Values::Statuses => token == "open()" || token == "closed()" || STATUSES.contains(&token),
    }
}

/// A token which is neither a PHID nor a function (`isFunctionToken()`):
/// its handle is "Unknown Object (????)", and no object has it as PHID.
fn is_unknown_text(token: &str) -> bool {
    !token.starts_with("PHID-") && !is_php_function_token(token)
}

/// `parseDateTime()`'s epochs: digits above 30000000 (smaller numbers
/// are read as dates by `strtotime()`).
fn parse_epoch(text: &str) -> Option<i64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) || text.len() > 18 {
        return None;
    }
    text.parse().ok().filter(|value| *value > 30_000_000)
}

/// `PhabricatorSearchDateField::parseDateTime()` of the texts Rust reads
/// like PHP: an epoch ([`parse_epoch()`]) or a `YYYY-MM-DD` date in the
/// viewer's time zone `zone` ([`parse_ymd()`]); `None` for others (which
/// are PHP's).
pub(crate) fn parse_date_time(text: &str, zone: &jiff::tz::TimeZone) -> Option<i64> {
    parse_epoch(text).or_else(|| parse_ymd(text, zone))
}

/// [`parse_date_time()`], and relative dates in days or weeks (`7 days
/// ago`, the date field's placeholder): `strtotime()` at `now`
/// (`PhabricatorTime::getNow()`) in `zone`, which moves the wall clock
/// back by whole days and keeps its time. A result PHP's timelib could
/// resolve otherwise (a time skipped or repeated by a transition of the
/// zone) is `None`, PHP's.
pub(crate) fn parse_date_time_at(text: &str, zone: &jiff::tz::TimeZone, now: i64) -> Option<i64> {
    parse_date_time(text, zone).or_else(|| parse_days_ago(text, zone, now))
}

/// `strtotime("<n> days ago")` and `"<n> weeks ago"`: digits (four at
/// most), the unit (`day`, `days`, `week`, `weeks`, any case) and `ago`,
/// with spaces around and between them as timelib skips them.
fn parse_days_ago(text: &str, zone: &jiff::tz::TimeZone, now: i64) -> Option<i64> {
    let text = text.trim_matches(|character: char| character == ' ' || character == '\t');
    let digits = text.len() - text.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if digits == 0 || digits > 4 {
        return None;
    }
    let count: i64 = text[..digits].parse().ok()?;
    let rest = text[digits..].trim_start_matches([' ', '\t']);
    let unit_length = rest.len()
        - rest
            .trim_start_matches(|c: char| c.is_ascii_alphabetic())
            .len();
    let days_per_unit = match rest[..unit_length].to_ascii_lowercase().as_str() {
        "day" | "days" => 1,
        "week" | "weeks" => 7,
        _ => return None,
    };
    let after_unit = &rest[unit_length..];
    let ago = after_unit.trim_start_matches([' ', '\t']);
    if ago.len() == after_unit.len() || !ago.eq_ignore_ascii_case("ago") {
        return None;
    }
    let start = jiff::Timestamp::from_second(now)
        .ok()?
        .to_zoned(zone.clone());
    let date = start
        .date()
        .checked_sub(jiff::Span::new().days(count * days_per_unit))
        .ok()?;
    let local = date.to_datetime(start.time());
    let ambiguous = zone.to_ambiguous_zoned(local);
    if ambiguous.is_ambiguous() {
        return None;
    }
    // `parseLocalTime()`: what isn't after the epoch is no date.
    Some(ambiguous.unambiguous().ok()?.timestamp().as_second()).filter(|epoch| *epoch > 0)
}

/// `strtotime()` of a `YYYY-MM-DD` date (two-digit month and day, a valid
/// day of a year after 1970) in `zone`: its midnight.
fn parse_ymd(text: &str, zone: &jiff::tz::TimeZone) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || ![0..4, 5..7, 8..10]
            .into_iter()
            .all(|range| bytes[range].iter().all(u8::is_ascii_digit))
    {
        return None;
    }
    let year: i16 = text[0..4].parse().ok()?;
    let month: i8 = text[5..7].parse().ok()?;
    let day: i8 = text[8..10].parse().ok()?;
    if year <= 1970 {
        return None;
    }
    let date = jiff::civil::Date::new(year, month, day).ok()?;
    let zoned = date.to_zoned(zone.clone()).ok()?;
    Some(zoned.timestamp().as_second()).filter(|epoch| *epoch > 0)
}

/// A saved revision query which Rust runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RevisionQuery {
    /// `queryKey`.
    pub(crate) key: String,
    /// The tokens of each tokenizer, in [`TOKENIZERS`]' order.
    tokens: Vec<Vec<String>>,
    /// `createdStart` and `createdEnd`: `null`, or the empty string the
    /// form posts.
    pub(crate) created: [Option<String>; 2],
    /// The fulltext `query` (`PhabricatorFulltextEngine`'s field):
    /// `null`, or the text.
    pub(crate) query: Option<String>,
    pub(crate) order: Option<String>,
    pub(crate) bucket: Option<String>,
}

impl RevisionQuery {
    /// The saved query `key`, or a fallback for what Rust doesn't run like
    /// PHP.
    pub(crate) async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        key: &str,
    ) -> Result<Self, PageError> {
        let saved = SavedQuery::load(state, viewer, ENGINE_CLASS, key).await?;
        saved.only(&PARAMETERS)?;
        Self::from_parameters(key, &saved.parameters)
    }

    /// [`Self::load()`] of a query the viewer may have named, for its
    /// results page, which titles it with its name.
    pub(crate) async fn load_any<S: WebState>(state: &S, key: &str) -> Result<Self, PageError> {
        let saved = SavedQuery::load_any(state, ENGINE_CLASS, key).await?;
        saved.only(&PARAMETERS)?;
        Self::from_parameters(key, &saved.parameters)
    }

    /// The query of `parameters`.
    fn from_parameters(key: &str, parameters: &Map<String, Value>) -> Result<Self, PageError> {
        let unusual = || PageError::Fallback("unusual saved query parameters");
        let get = |name: &str| parameters.get(name).filter(|value| !value.is_null());
        let mut tokens = Vec::new();
        for (name, values) in TOKENIZERS {
            let list = match get(name) {
                None => Vec::new(),
                Some(Value::Array(items)) => items
                    .iter()
                    .map(|item| item.as_str().map(str::to_owned))
                    .collect::<Option<Vec<_>>>()
                    .ok_or_else(unusual)?,
                Some(_) => return Err(unusual()),
            };
            if !list.iter().all(|token| evaluates(values, token)) {
                return Err(PageError::Fallback(
                    "saved query tokens Rust doesn't evaluate",
                ));
            }
            tokens.push(list);
        }
        let text = |name: &str| match get(name) {
            None => Ok(None),
            Some(Value::String(text)) => Ok(Some(text.clone())),
            Some(_) => Err(PageError::Fallback("unusual saved query parameters")),
        };
        let created = [text("createdStart")?, text("createdEnd")?];
        // The creation dates are read by [`Self::created_epochs()`]; the
        // modification dates are hidden fields only Conduit sets.
        if ["modifiedStart", "modifiedEnd"]
            .iter()
            .any(|name| get(name).is_some())
        {
            return Err(PageError::Fallback("saved queries with dates"));
        }
        // A date PHP can't parse is an error of the form (shown on every
        // page of the query), and other texts are `strtotime()`'s.
        if created.iter().flatten().any(|text| {
            !text.is_empty()
                && parse_epoch(text).is_none()
                && parse_ymd(text, &jiff::tz::TimeZone::UTC).is_none()
        }) {
            return Err(PageError::Fallback("dates Rust doesn't parse like PHP"));
        }
        let query = text("query")?;
        for name in ["affectedPaths", "ids", "phids"] {
            match get(name) {
                None => {}
                Some(Value::Array(items)) if items.is_empty() => {}
                Some(_) => {
                    return Err(PageError::Fallback(
                        "saved query parameters only Conduit sets",
                    ));
                }
            }
        }
        let order = text("order")?;
        // `relevance` ranks a fulltext query: PHP's. Other orders run as
        // [`builtin_order()`] reads them.
        if builtin_order(order.as_deref()) == "relevance" {
            return Err(PageError::Fallback("orders Rust doesn't run"));
        }
        let bucket = text("bucket")?;
        Ok(Self {
            key: key.to_owned(),
            tokens,
            created,
            query,
            order,
            bucket,
        })
    }

    /// `createdStart` and `createdEnd` as `PhabricatorSearchDateField`
    /// reads them for the query (`parseDateTime()`): nothing when empty,
    /// an epoch above 30000000 as it is, and a `YYYY-MM-DD` date at
    /// midnight in the viewer's time zone (`parseLocalTime()`'s
    /// `strtotime()`); other texts (`7 days ago`, and the errors PHP shows
    /// for what it can't parse) are PHP's.
    pub(crate) async fn created_epochs<S: WebState>(
        &self,
        state: &S,
        viewer: &WebUser,
    ) -> Result<(Option<i64>, Option<i64>), PageError> {
        let mut epochs = [None, None];
        for (epoch, text) in epochs.iter_mut().zip(&self.created) {
            let Some(text) = text.as_deref().filter(|text| !text.is_empty()) else {
                continue;
            };
            *epoch = Some(if let Some(value) = parse_epoch(text) {
                value
            } else {
                let zone = crate::hovercard::viewer_time_zone(state, viewer).await?;
                parse_ymd(text, &zone)
                    .ok_or(PageError::Fallback("dates Rust doesn't parse like PHP"))?
            });
        }
        Ok((epochs[0], epochs[1]))
    }

    /// The builtin order the query runs with ([`builtin_order()`]).
    pub(crate) fn query_order(&self) -> &'static str {
        builtin_order(self.order.as_deref())
    }

    /// The order the form's select shows
    /// (`PhabricatorSearchOrderField::getValueForControl()`): an alias as
    /// its order's key when it is truthy, any other value as saved.
    pub(crate) fn form_order(&self) -> Option<String> {
        match self.order.as_deref() {
            Some(order) if php::is_truthy_str(order) => Some(
                ORDER_ALIASES
                    .iter()
                    .find(|(alias, _)| *alias == order)
                    .map_or(order, |(_, key)| key)
                    .to_owned(),
            ),
            order => order.map(str::to_owned),
        }
    }

    /// The bucket the results are grouped in (`getResultBucket()`): one
    /// of [`BUCKETS`], others group nothing.
    pub(crate) fn result_bucket(&self) -> Option<phab_app_differential::buckets::Bucket> {
        self.bucket
            .as_deref()
            .filter(|bucket| BUCKETS.contains(bucket))
            .and_then(phab_app_differential::buckets::Bucket::from_key)
    }

    /// The tokens of the tokenizer `name`.
    pub(crate) fn tokens_of(&self, name: &str) -> &[String] {
        TOKENIZERS
            .iter()
            .position(|(tokenizer, _)| *tokenizer == name)
            .and_then(|index| self.tokens.get(index))
            .map_or(&[], Vec::as_slice)
    }

    /// Whether a tokenizer of the query has the `viewer()` function.
    pub(crate) fn uses_viewer(&self) -> bool {
        self.tokens
            .iter()
            .flatten()
            .any(|token| token == "viewer()")
    }

    /// The constraints of the query, once PHP's datasources evaluated its
    /// tokens (`viewer()`, `open()` and `closed()`).
    pub(crate) fn constraints(
        &self,
        viewer: &Phid,
        close_on_accept: bool,
    ) -> phab_app_differential::search::SavedConstraints {
        let evaluate = |name: &str| -> Vec<String> {
            let mut values = Vec::new();
            for token in self.tokens_of(name) {
                match token.as_str() {
                    "viewer()" => values.push(viewer.as_str().to_owned()),
                    "open()" | "closed()" => {
                        let closed = token == "closed()";
                        values.extend(
                            STATUSES
                                .iter()
                                .filter(|status| {
                                    let is_closed = matches!(**status, "published" | "abandoned")
                                        || (**status == "accepted" && close_on_accept);
                                    is_closed == closed
                                })
                                .map(|status| (*status).to_owned()),
                        );
                    }
                    other => values.push(other.to_owned()),
                }
            }
            values
        };
        phab_app_differential::search::SavedConstraints {
            responsibles: evaluate("responsiblePHIDs"),
            authors: evaluate("authorPHIDs"),
            reviewers: evaluate("reviewerPHIDs"),
            repositories: evaluate("repositoryPHIDs"),
            statuses: evaluate("statuses"),
            subscribers: evaluate("subscriberPHIDs"),
            projects: evaluate("projectPHIDs"),
            created: (None, None),
            query: self.query.clone().filter(|query| !query.is_empty()),
        }
    }

    /// The tokens of the tokenizer `name` as the form renders them
    /// (`renderTokens()`).
    pub(crate) async fn render_tokens<S: WebState>(
        &self,
        state: &S,
        viewer: &WebUser,
        name: &str,
    ) -> Result<Vec<Token>, PageError> {
        let values = self.tokens_of(name);
        let statuses = name == "statuses";
        // The texts a reviewers' tokenizer keeps as given: their handle
        // (`PhabricatorHandleQuery` of a PHID no type has).
        let unknown = |token: &str| name == "reviewerPHIDs" && is_unknown_text(token);
        let phids: Vec<String> = values
            .iter()
            .filter(|token| {
                !(is_function_token(token)
                    || unknown(token)
                    || (statuses && STATUSES.contains(&token.as_str())))
            })
            .cloned()
            .collect();
        let mut handles = crate::revision_edit_page::tokens(state, viewer, &phids)
            .await?
            .into_iter();
        let function = |value: &str, icon: &str, key: &str| Token {
            key: key.to_owned(),
            value: value.to_owned(),
            icon: Some(icon.to_owned()),
            color: None,
            kind: "function",
        };
        let mut tokens = Vec::new();
        for token in values {
            tokens.push(match token.as_str() {
                "viewer()" => function("Current Viewer", "fa-user", token),
                "open()" => function("Any Open Status", "fa-asterisk", token),
                "closed()" => function("Any Closed Status", "fa-asterisk", token),
                text if unknown(text) => Token {
                    key: text.to_owned(),
                    value: "Unknown Object (????)".to_owned(),
                    icon: None,
                    color: Some("blue".to_owned()),
                    kind: "object",
                },
                status if statuses && STATUSES.contains(&status) => {
                    let (icon, _, name) = crate::revision_list::status(status);
                    Token {
                        key: status.to_owned(),
                        value: name.to_owned(),
                        icon: Some(icon.to_owned()),
                        color: None,
                        kind: "",
                    }
                }
                _ => handles
                    .next()
                    .ok_or(PageError::Fallback("tokens of objects which don't exist"))?,
            });
        }
        Ok(tokens)
    }
}

/// How a tokenizer's search field reads the request
/// (`getValueFromRequest()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reads {
    /// `PhabricatorSearchDatasourceField`: the list as posted.
    List,
    /// `PhabricatorUsersSearchField` and `PhabricatorSearchSubscribersField`
    /// (which takes projects too): users' PHIDs and functions as posted,
    /// then the users named (`getUsersFromRequest()`).
    Users { projects: bool },
    /// `PhabricatorProjectSearchField`: projects' PHIDs and functions;
    /// slugs are left to PHP.
    Projects,
}

/// The search fields of the tokenizers, in [`TOKENIZERS`]' order: how they
/// read the request, and their aliases (`setAliases()`), which they read
/// when their key isn't posted.
const FIELDS: [(Reads, &[&str]); 7] = [
    (
        Reads::List,
        &["responsiblePHID", "responsibles", "responsible"],
    ),
    (
        Reads::Users { projects: false },
        &["author", "authors", "authorPHID"],
    ),
    (Reads::List, &["reviewer", "reviewers", "reviewerPHID"]),
    (
        Reads::List,
        &["repository", "repositories", "repositoryPHID"],
    ),
    (Reads::List, &["status"]),
    (
        Reads::Users { projects: true },
        &["subscriber", "subscribers"],
    ),
    (Reads::Projects, &["project", "projects", "tag", "tags"]),
];

/// `PhabricatorTypeaheadDatasource::isFunctionToken()`.
fn is_php_function_token(token: &str) -> bool {
    php::is_truthy_str(token) && token.contains('(')
}

/// The form's posted lists and texts, as PHP's `$_POST` has them: the
/// lists by name (`name[]`), the texts (`getStr()`).
struct Posted {
    lists: Vec<(String, Vec<String>)>,
    texts: Vec<Option<String>>,
}

/// Reads the search form's post, or a fallback for forms Rust doesn't
/// read like PHP.
fn read_form(uri: &Uri, body: &[u8]) -> Result<Posted, PageError> {
    if uri.query().is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("search form posts with URI parameters"));
    }
    let mut posted = Posted {
        lists: Vec::new(),
        texts: vec![None; TEXTS.len()],
    };
    let known = |name: &str| {
        TOKENIZERS
            .iter()
            .zip(FIELDS)
            .any(|((key, _), (_, aliases))| *key == name || aliases.contains(&name))
    };
    for (key, value) in form_urlencoded::parse(body) {
        if key.contains('\u{fffd}') || value.contains('\u{fffd}') {
            return Err(PageError::Fallback("parameters which aren't UTF-8"));
        }
        if matches!(key.as_ref(), "__csrf__" | "__form__" | "__submit__") {
            continue;
        }
        if let Some(name) = key.strip_suffix("[]")
            && known(name)
        {
            match posted.lists.iter_mut().find(|(list, _)| list == name) {
                Some((_, values)) => values.push(value.into_owned()),
                None => posted
                    .lists
                    .push((name.to_owned(), vec![value.into_owned()])),
            }
        } else if let Some(index) = TEXTS.iter().position(|text| *text == key) {
            // `getStr()` reads the last value of a repeated parameter.
            posted.texts[index] = Some(value.into_owned());
        } else {
            return Err(PageError::Fallback(
                "search form parameters Rust doesn't read",
            ));
        }
    }
    Ok(posted)
}

/// The PHID of the user named `name` (`PhabricatorPeopleQuery::
/// withUsernames()`, compared as MySQL compares the column).
async fn user_named<S: WebState>(state: &S, name: &str) -> Result<Option<String>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT phid FROM {} WHERE userName = ?",
        database.table("user", "user")
    );
    let rows = phab_db::sqlx::query(&sql)
        .bind(name)
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    match rows.as_slice() {
        [] => Ok(None),
        [row] => Ok(Some(phab_db::rows::text(row, "phid")?)),
        _ => Err(PageError::Fallback("usernames of several users")),
    }
}

/// `PhabricatorProjectQuery::withSlugs()` of the hashtags of a projects
/// field: the PHIDs of the projects the viewer sees, newest first. Slugs
/// PHP would normalize are left to PHP.
async fn projects_with_slugs<S: WebState>(
    state: &S,
    viewer: &WebUser,
    slugs: &[String],
) -> Result<Vec<String>, PageError> {
    if slugs
        .iter()
        .any(|slug| !phab_app_project::web::slugs_are_normal(std::slice::from_ref(slug)))
    {
        return Err(PageError::Fallback("search tokens Rust doesn't evaluate"));
    }
    let database = state.database();
    let mut projects: Vec<phab_app_project::storage::Project> = Vec::new();
    for (_, project) in phab_app_project::storage::load_by_slug(database, slugs).await? {
        if !projects.iter().any(|known| known.phid == project.phid) {
            projects.push(project);
        }
    }
    let (mut visible, _) = phab_app_project::policy::visible_projects(
        database,
        state.config(),
        &viewer.user.viewer(),
        projects,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    visible.sort_by_key(|project| std::cmp::Reverse(project.id));
    Ok(visible
        .into_iter()
        .map(|project| project.phid.as_str().to_owned())
        .collect())
}

/// `readValueFromRequest()` of the tokenizer `index`: the list of its key,
/// else of its first alias posted, as its field reads it.
async fn read_list<S: WebState>(
    state: &S,
    viewer: Option<&WebUser>,
    posted: &Posted,
    index: usize,
) -> Result<Vec<String>, PageError> {
    let (key, _) = TOKENIZERS[index];
    let (reads, aliases) = FIELDS[index];
    let Some(list) = [key]
        .iter()
        .chain(aliases)
        .find_map(|name| posted.lists.iter().find(|(list, _)| list == name))
        .map(|(_, values)| values.clone())
    else {
        return Ok(Vec::new());
    };
    let is_type = |item: &str, kind: PhidType| Phid::new(item).phid_type() == kind;
    match reads {
        Reads::List => Ok(list),
        Reads::Projects => {
            let (mut phids, slugs): (Vec<String>, Vec<String>) = list
                .into_iter()
                .partition(|item| is_type(item, PhidType::PROJECT) || is_php_function_token(item));
            if slugs.is_empty() {
                return Ok(phids);
            }
            let viewer =
                viewer.ok_or(PageError::Fallback("search tokens Rust doesn't evaluate"))?;
            phids.extend(projects_with_slugs(state, viewer, &slugs).await?);
            // `array_unique()`, which keeps the keys: a repeated value
            // leaves a hole, which the saved query would keep.
            let mut unique: Vec<String> = Vec::new();
            for phid in phids {
                if unique.contains(&phid) {
                    return Err(PageError::Fallback("search tokens Rust doesn't evaluate"));
                }
                unique.push(phid);
            }
            Ok(unique)
        }
        Reads::Users { projects } => {
            let (mut phids, names): (Vec<String>, Vec<String>) =
                list.into_iter().partition(|item| {
                    is_type(item, PhidType::USER)
                        || (projects && is_type(item, PhidType::PROJECT))
                        || is_php_function_token(item)
                });
            match names.as_slice() {
                [] => {}
                [name] => {
                    if let Some(phid) = user_named(state, name).await? {
                        phids.push(phid);
                    }
                    // `array_unique()`, which keeps the keys: a repeated
                    // value before the last leaves a hole.
                    let mut seen: Vec<&String> = Vec::new();
                    let mut holes = false;
                    for (position, phid) in phids.iter().enumerate() {
                        if seen.contains(&phid) {
                            holes |= position + 1 < phids.len();
                        } else {
                            seen.push(phid);
                        }
                    }
                    if holes {
                        return Err(PageError::Fallback("search tokens Rust doesn't evaluate"));
                    }
                    let mut unique = Vec::new();
                    for phid in phids {
                        if !unique.contains(&phid) {
                            unique.push(phid);
                        }
                    }
                    phids = unique;
                }
                _ => return Err(PageError::Fallback("search tokens Rust doesn't evaluate")),
            }
            Ok(phids)
        }
    }
}

/// `buildSavedQueryFromRequest()` of the search form's post: the
/// parameters of the query, in PHP's order, or a fallback for forms Rust
/// doesn't read like PHP.
async fn parameters_from_form<S: WebState>(
    state: &S,
    viewer: Option<&WebUser>,
    uri: &Uri,
    body: &[u8],
) -> Result<Map<String, Value>, PageError> {
    let posted = read_form(uri, body)?;
    let mut lists = Vec::new();
    for index in 0..TOKENIZERS.len() {
        lists.push(read_list(state, viewer, &posted, index).await?);
    }
    Ok(parameters(&posted, &lists))
}

/// `GET /differential/` with parameters: PHP builds the query from them
/// (`buildSavedQueryFromRequest()`, a tokenizer read as `name[]` or with
/// `getStrList()`), saves it (`saveQuery()`) and shows its results. Saves
/// the query Rust runs like PHP, and returns its key; the pager's
/// `after` and `before` and the parameters no field reads (`limit`) are
/// left out; the fields' parameters Rust doesn't read, lists given both
/// ways and queries Rust doesn't run are PHP's (before anything is
/// written).
#[expect(
    clippy::too_many_lines,
    reason = "the parameters read as PHP reads them, then the query saved"
)]
pub(crate) async fn save_from_get<S: WebState>(
    state: &S,
    viewer: &WebUser,
    query: &str,
) -> Result<String, PageError> {
    let mut posted = Posted {
        lists: Vec::new(),
        texts: vec![None; TEXTS.len()],
    };
    let known = |name: &str| {
        TOKENIZERS
            .iter()
            .zip(FIELDS)
            .any(|((key, _), (_, aliases))| *key == name || aliases.contains(&name))
    };
    let mut as_arrays: Vec<String> = Vec::new();
    let mut as_strings: Vec<String> = Vec::new();
    // Lists with explicit indexes (`name[0]=`, as profiles link the review
    // queue): PHP's array, by index in the order the indexes first came,
    // a repeated index replacing its value; a list when its indexes are
    // 0, 1, 2… in order.
    let mut indexed: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        if key.contains('\u{fffd}') || value.contains('\u{fffd}') {
            return Err(PageError::Fallback("parameters which aren't UTF-8"));
        }
        if matches!(key.as_ref(), "after" | "before") {
            continue;
        }
        if let Some((name, index)) = indexed_key(&key)
            && known(name)
        {
            let at = if let Some(at) = indexed.iter().position(|(list, _)| list == name) {
                at
            } else {
                indexed.push((name.to_owned(), Vec::new()));
                indexed.len() - 1
            };
            let entries = &mut indexed[at].1;
            match entries.iter_mut().find(|(at, _)| at == index) {
                Some((_, old)) => *old = value.into_owned(),
                None => entries.push((index.to_owned(), value.into_owned())),
            }
        } else if let Some(name) = key.strip_suffix("[]")
            && known(name)
        {
            as_arrays.push(name.to_owned());
            match posted.lists.iter_mut().find(|(list, _)| list == name) {
                Some((_, values)) => values.push(value.into_owned()),
                None => posted
                    .lists
                    .push((name.to_owned(), vec![value.into_owned()])),
            }
        } else if known(&key) {
            // `getStrList()`: the last value, split on spaces and commas.
            as_strings.push(key.clone().into_owned());
            let values: Vec<String> = value
                .split(|c: char| c == ',' || c.is_ascii_whitespace())
                .filter(|item| !item.is_empty())
                .map(str::to_owned)
                .collect();
            match posted.lists.iter_mut().find(|(list, _)| *list == key) {
                Some((_, list)) => *list = values,
                None => posted.lists.push((key.into_owned(), values)),
            }
        } else if let Some(index) = TEXTS.iter().position(|text| *text == key) {
            // `getStr()` reads the last value of a repeated parameter.
            posted.texts[index] = Some(value.into_owned());
        } else if !is_read_by_a_field(&key) {
            // A parameter no search field reads (`?limit=`, a link's own):
            // PHP builds the query without it.
        } else {
            return Err(PageError::Fallback("search parameters Rust doesn't read"));
        }
    }
    for (name, entries) in indexed {
        // Mixed with `name[]` or `name=`, PHP's array is built otherwise.
        if as_arrays.contains(&name) || as_strings.contains(&name) {
            return Err(PageError::Fallback("lists given both ways"));
        }
        // Other indexes than 0, 1, 2… in order make an array PHP saves as
        // a JSON object.
        if entries
            .iter()
            .enumerate()
            .any(|(position, (index, _))| *index != position.to_string())
        {
            return Err(PageError::Fallback("lists with unusual indexes"));
        }
        as_arrays.push(name.clone());
        posted
            .lists
            .push((name, entries.into_iter().map(|(_, value)| value).collect()));
    }
    if as_arrays.iter().any(|name| as_strings.contains(name)) {
        return Err(PageError::Fallback("lists given both ways"));
    }
    let mut lists = Vec::new();
    for index in 0..TOKENIZERS.len() {
        lists.push(read_list(state, Some(viewer), &posted, index).await?);
    }
    // A logged-out visitor: functions of the viewer (`viewer()`, which PHP
    // evaluates to no PHID) and of other objects are PHP's; the statuses'
    // `open()` and `closed()` don't depend on the viewer.
    if viewer.is_anonymous()
        && TOKENIZERS.iter().zip(&lists).any(|((_, values), list)| {
            !matches!(values, Values::Statuses)
                && list.iter().any(|item| is_php_function_token(item))
        })
    {
        return Err(PageError::Fallback("logged out"));
    }
    let parameters = parameters(&posted, &lists);
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    // What Rust runs and shows like PHP, before saving.
    RevisionQuery::from_parameters("", &parameters)?
        .created_epochs(state, viewer)
        .await?;
    crate::saved_query_store::save(
        state.database(),
        ENGINE_CLASS,
        &parameters,
        None,
        state.now(),
    )
    .await
}

/// Whether a parameter of the query string may be read by one of the
/// engine's search fields (`readValueFromRequest()` of each key and
/// alias), or by `AphrontRequest` (names starting with `__`): its name, or
/// the name PHP gives the array of `name[...]`, is one of them. PHP's
/// other renamings (dots and spaces into `_`) make names no field has.
fn is_read_by_a_field(key: &str) -> bool {
    let name = key.split_once('[').map_or(key, |(name, _)| name);
    name.is_empty()
        || name.starts_with("__")
        || PARAMETERS.contains(&name)
        || FIELDS.iter().any(|(_, aliases)| aliases.contains(&name))
}

/// `name[<index>]`: the name and the index, digits PHP keeps as an
/// integer key (no sign, no leading zero), or `None`.
fn indexed_key(key: &str) -> Option<(&str, &str)> {
    let (name, rest) = key.split_once('[')?;
    let index = rest.strip_suffix(']')?;
    let canonical = !index.is_empty()
        && index.len() < 10
        && index.bytes().all(|byte| byte.is_ascii_digit())
        && (index == "0" || !index.starts_with('0'));
    (canonical && !name.is_empty()).then_some((name, index))
}

/// The parameters of the query, in PHP's order, from the posted texts and
/// the tokenizers' lists.
fn parameters(posted: &Posted, lists: &[Vec<String>]) -> Map<String, Value> {
    let text =
        |name: &str| posted.texts[TEXTS.iter().position(|text| *text == name).unwrap_or(0)].clone();
    let list = |name: &str| {
        json!(
            lists[TOKENIZERS
                .iter()
                .position(|(tokenizer, _)| *tokenizer == name)
                .unwrap_or(0)]
        )
    };
    let mut parameters = Map::new();
    for name in PARAMETERS {
        let value = match name {
            "responsiblePHIDs" | "authorPHIDs" | "reviewerPHIDs" | "repositoryPHIDs"
            | "statuses" | "subscriberPHIDs" | "projectPHIDs" => list(name),
            // `PhabricatorSearchTextField::getDefaultValue()`.
            "query" => json!(text(name).unwrap_or_default()),
            "createdStart" | "createdEnd" | "order" | "bucket" => json!(text(name)),
            "affectedPaths" | "ids" | "phids" => json!([]),
            _ => Value::Null,
        };
        parameters.insert(name.to_owned(), value);
    }
    parameters
}

/// Saves the empty query `/differential/query/advanced/` shows, as PHP
/// saves it (`buildSavedQueryFromRequest()` of a request without
/// parameters).
pub(crate) async fn save_empty_query<S: WebState>(state: &S) -> Result<String, PageError> {
    let parameters = parameters_from_form(state, None, &Uri::default(), b"").await?;
    crate::saved_query_store::save(
        state.database(),
        ENGINE_CLASS,
        &parameters,
        None,
        state.now(),
    )
    .await
}

/// The modern "Advanced Search" form of revisions, filled with `saved`:
/// the fields the form posts back ([`TEXTS`] and [`TOKENIZERS`], the
/// tokens as PHIDs and functions separated by commas, which
/// `getStrList()` reads).
fn modern_advanced_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    uri: &Uri,
    saved: &SavedQuery,
) -> Result<Response, PageError> {
    use crate::search_form::{Control, Field};
    let tokens = |key: &'static str, label: &'static str| -> Result<Field, PageError> {
        Ok(Field::text(key, label, saved.list(key)?.join(", ")))
    };
    let select = |key: &'static str,
                  label: &'static str,
                  options: &[(&str, &str)],
                  default: &str|
     -> Result<Field, PageError> {
        let value = Some(saved.text(key)?)
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| default.to_owned());
        Ok(Field {
            key,
            label,
            control: Control::Select(
                options
                    .iter()
                    .map(|(value, label)| ((*value).to_owned(), (*label).to_owned()))
                    .collect(),
                value,
            ),
        })
    };
    let fields = vec![
        Field::text("query", "Query", saved.text("query")?),
        tokens("responsiblePHIDs", "Responsible Users")?,
        tokens("authorPHIDs", "Authors")?,
        tokens("reviewerPHIDs", "Reviewers")?,
        tokens("repositoryPHIDs", "Repositories")?,
        tokens("statuses", "Statuses")?,
        Field::text("createdStart", "Created After", saved.text("createdStart")?),
        Field::text("createdEnd", "Created Before", saved.text("createdEnd")?),
        tokens("subscriberPHIDs", "Subscribers")?,
        tokens("projectPHIDs", "Tags")?,
        select(
            "order",
            "Order By",
            &[
                ("newest", "Creation (Newest First)"),
                ("oldest", "Creation (Oldest First)"),
                ("relevance", "Relevance"),
                ("updated", "Date Updated (Latest First)"),
                ("outdated", "Date Updated (Oldest First)"),
            ],
            "newest",
        )?,
        select(
            "bucket",
            "Bucket",
            &[
                ("none", "No Bucketing"),
                ("action", "Bucket by Required Action"),
                (
                    "action-with-needs-changes",
                    "Bucket by Required Action (Include Needs Changes)",
                ),
                (
                    "action-not-accepted",
                    "Bucket by Required Action (Exclude Accepted)",
                ),
            ],
            "none",
        )?,
    ];
    Ok(axum::response::IntoResponse::into_response(
        crate::search_form::advanced_page(
            state,
            viewer,
            uri,
            ("Revisions", "/differential/"),
            saved,
            fields,
        ),
    ))
}

/// `POST /differential/` and `POST /differential/query/<key>/`: the search
/// form saves its query and redirects to the results
/// (`processSearchRequest()`).
pub(crate) async fn post<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    style: Style,
    method: Method,
    (uri, headers): (Uri, HeaderMap),
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    viewer
        .require_application(state, application::DIFFERENTIAL)
        .await?;
    let form = LoginRequest::new(method, uri.clone(), headers.clone(), &body);
    if uri.path() == "/differential/query/edit/" {
        // `processEditRequest()` reads nothing of the post, nor checks its
        // CSRF token (it never asks `isFormPost()`): the page is the GET's.
        // Workflow requests are PHP's.
        if style != Style::Phabricator {
            return Err(PageError::Fallback("the query editor"));
        }
        if crate::workflow::is_ajax(&form) || crate::workflow::is_quicksand(&form) {
            return Err(PageError::Fallback("a workflow request"));
        }
        return crate::revision_list::render_manage(state, &viewer, &headers, uri.query()).await;
    }
    if uri.path() == "/differential/query/advanced/" && !form.exists("__form__") {
        // Not a form post: PHP saves the query the request makes, as a
        // `GET` does, and shows its form; a fulltext query is read as the
        // key of a saved query to load instead.
        if form.str("query").is_some_and(|query| !query.is_empty()) {
            return Err(PageError::Fallback("requests which aren't form posts"));
        }
        let parameters = parameters_from_form(state, Some(&viewer), &uri, &body).await?;
        if state.config().is_read_only() {
            return Err(PageError::Fallback("writes on a read-only install"));
        }
        // What Rust runs and shows like PHP, before saving.
        RevisionQuery::from_parameters("", &parameters)?;
        let key = crate::saved_query_store::save(
            state.database(),
            ENGINE_CLASS,
            &parameters,
            None,
            state.now(),
        )
        .await?;
        if style != Style::Phabricator {
            let saved = SavedQuery { key, parameters };
            return modern_advanced_page(state, &viewer, &uri, &saved);
        }
        return crate::revision_list::render_advanced_saved(state, &viewer, &headers, &key).await;
    }
    // `DifferentialRevisionListController`'s crumbs, the search
    // controller it delegates to raising the exception.
    crate::web_edit::check_form_post_in(state, &viewer, &form, || {
        crate::error_pages::Controller::new(
            &crate::phui::page::DIFFERENTIAL_DIALOG,
            "/differential/",
        )
        .with_action(crate::phui::views::CrumbAction {
            name: "Create Diff".to_owned(),
            href: "/differential/diff/create/".to_owned(),
            icon: Some("fa-plus-square".to_owned()),
            workflow: false,
            disabled: false,
        })
    })?;
    let parameters = parameters_from_form(state, Some(&viewer), &uri, &body).await?;
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let key = crate::saved_query_store::save(
        state.database(),
        ENGINE_CLASS,
        &parameters,
        None,
        state.now(),
    )
    .await?;
    Ok(form.redirect(state.config(), &format!("/differential/query/{key}/#R")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(value: Value) -> Map<String, Value> {
        match value {
            Value::Object(map) => map,
            _ => unreachable!(),
        }
    }

    #[test]
    fn indexed_keys_are_the_integer_keys_of_php_arrays() {
        assert_eq!(
            indexed_key("responsiblePHIDs[0]"),
            Some(("responsiblePHIDs", "0"))
        );
        assert_eq!(indexed_key("statuses[12]"), Some(("statuses", "12")));
        for key in [
            "statuses[]",
            "statuses[01]",
            "statuses[-1]",
            "statuses[a]",
            "[0]",
            "statuses[0",
            "statuses[1234567890]",
        ] {
            assert_eq!(indexed_key(key), None, "{key}");
        }
    }

    #[test]
    fn the_form_saves_the_parameters_php_saves() {
        let uri: Uri = "/differential/query/advanced/".parse().unwrap_or_default();
        let body = "__csrf__=x&__form__=1&query=crash&responsiblePHIDs%5B%5D=viewer%28%29\
                    &status%5B%5D=closed%28%29&status%5B%5D=accepted&createdStart=\
                    &createdEnd=&order=updated&bucket=none&__submit__=";
        let parameters = read_form(&uri, body.as_bytes()).ok().map(|posted| {
            // The datasource fields' lists, as posted (or under an alias).
            let lists: Vec<Vec<String>> = TOKENIZERS
                .iter()
                .zip(FIELDS)
                .map(|((key, _), (_, aliases))| {
                    [*key]
                        .iter()
                        .chain(aliases)
                        .find_map(|name| posted.lists.iter().find(|(list, _)| list == name))
                        .map(|(_, values)| values.clone())
                        .unwrap_or_default()
                })
                .collect();
            parameters(&posted, &lists)
        });
        assert_eq!(
            parameters.map(|parameters| phab_core::php::json_encode(&Value::Object(parameters))),
            Some(
                "{\"responsiblePHIDs\":[\"viewer()\"],\"authorPHIDs\":[],\"reviewerPHIDs\":[],\
                 \"repositoryPHIDs\":[],\"statuses\":[\"closed()\",\"accepted\"],\
                 \"createdStart\":\"\",\"createdEnd\":\"\",\"modifiedStart\":null,\
                 \"modifiedEnd\":null,\"affectedPaths\":[],\"query\":\"crash\",\"ids\":[],\
                 \"phids\":[],\"subscriberPHIDs\":[],\"projectPHIDs\":[],\"order\":\"updated\",\
                 \"bucket\":\"none\"}"
                    .to_owned()
            )
        );
        for body in [
            "statuses=accepted",
            "authorPHIDs=viewer%28%29",
            "authorPHIDs%5B0%5D=viewer%28%29",
        ] {
            assert!(read_form(&uri, body.as_bytes()).is_err(), "{body}");
        }
        assert!(is_php_function_token("members(x"));
        assert!(!is_php_function_token("0"));
        assert!(!is_php_function_token("bob"));
    }

    #[test]
    fn relative_days_read_as_strtotime_reads_them() {
        // `strtotime()` of PHP 8.4 in America/New_York at 2026-03-10
        // 12:00, two days after the zone moved to daylight time.
        let zone = jiff::tz::TimeZone::get("America/New_York").unwrap_or(jiff::tz::TimeZone::UTC);
        let now = 1_773_158_400;
        for (text, epoch) in [
            ("7 days ago", 1_772_557_200),
            ("1 day ago", 1_773_072_000),
            ("2 weeks ago", 1_771_952_400),
            ("7DAYS   AGO", 1_772_557_200),
            ("0 days ago", now),
            ("1700000000", 1_700_000_000),
        ] {
            assert_eq!(parse_date_time_at(text, &zone, now), Some(epoch), "{text}");
        }
        // 2026-03-15 02:30 less a week is a time the transition skipped.
        assert_eq!(parse_date_time_at("7 days ago", &zone, 1_773_556_200), None);
        for text in [
            "7 months ago",
            "7 days",
            "days ago",
            "-7 days ago",
            "7 days ago!",
            "99999 days ago",
        ] {
            assert_eq!(parse_date_time_at(text, &zone, now), None, "{text}");
        }
    }

    #[test]
    fn dates_read_as_php_reads_them() {
        let paris = jiff::tz::TimeZone::get("Europe/Paris").unwrap_or(jiff::tz::TimeZone::UTC);
        assert_eq!(parse_epoch("1700000000"), Some(1_700_000_000));
        assert_eq!(parse_epoch("20160101"), None);
        assert_eq!(parse_epoch("1700000000x"), None);
        assert_eq!(parse_ymd("2026-01-15", &paris), Some(1_768_431_600));
        assert_eq!(
            parse_ymd("2026-01-15", &jiff::tz::TimeZone::UTC),
            Some(1_768_435_200)
        );
        assert_eq!(parse_ymd("2026-1-15", &paris), None);
        assert_eq!(parse_ymd("2026-02-29", &paris), None);
        assert_eq!(parse_ymd("1970-01-01", &paris), None);
        for parameters in [
            json!({"createdStart": "2026-01-15", "createdEnd": "1700000000"}),
            json!({"query": "crash"}),
            json!({"bucket": "action"}),
        ] {
            assert!(
                RevisionQuery::from_parameters("k", &map(parameters.clone())).is_ok(),
                "{parameters}"
            );
        }
    }

    #[test]
    fn saved_queries_evaluate_their_functions() {
        let query = RevisionQuery::from_parameters(
            "k",
            &map(json!({
                "authorPHIDs": ["viewer()"],
                "statuses": ["open()", "abandoned"],
                "createdStart": "",
                "order": "updated",
                "bucket": "none",
            })),
        );
        let constraints = query
            .as_ref()
            .ok()
            .map(|query| query.constraints(&Phid::new("PHID-USER-a"), false));
        let constraints = constraints.unwrap_or_default();
        assert_eq!(constraints.authors, ["PHID-USER-a"]);
        assert_eq!(
            constraints.statuses,
            [
                "needs-review",
                "needs-revision",
                "changes-planned",
                "accepted",
                "draft",
                "abandoned"
            ]
        );
        for parameters in [
            json!({"authorPHIDs": ["members(PHID-PROJ-a)"]}),
            json!({"createdStart": "7 days ago"}),
            json!({"createdEnd": "2026-02-30"}),
            json!({"createdEnd": "1234"}),
            json!({"modifiedStart": "1700000000"}),
            json!({"order": "relevance"}),
            json!({"ids": [1]}),
            // Texts other tokenizers would resolve, and reviewers' PHIDs
            // of other types or functions Rust doesn't evaluate.
            json!({"authorPHIDs": ["alice"]}),
            json!({"subscriberPHIDs": ["alice"]}),
            json!({"reviewerPHIDs": ["PHID-OPKG-x"]}),
            json!({"reviewerPHIDs": ["none()"]}),
            json!({"reviewerPHIDs": ["blocking(PHID-USER-a)"]}),
        ] {
            assert!(
                RevisionQuery::from_parameters("k", &map(parameters.clone())).is_err(),
                "{parameters}"
            );
        }
    }

    #[test]
    fn parameters_no_field_reads_are_ignored() {
        for key in ["limit", "utm_source", "foo[bar]", "query.x", "x"] {
            assert!(!is_read_by_a_field(key), "{key}");
        }
        for key in [
            "modifiedStart",
            "affectedPaths[]",
            "ids[0]",
            "phids",
            "tags[]",
            "__ajax__",
            "",
            "[x]",
        ] {
            assert!(is_read_by_a_field(key), "{key}");
        }
    }

    #[test]
    fn orders_run_as_php_reads_them() {
        // A key or an alias names its order; no order, an empty or an
        // unknown one is the first builtin order.
        for (order, expected, shown) in [
            (None, "newest", None),
            (Some("created"), "newest", Some("newest")),
            (Some("order-created"), "newest", Some("newest")),
            (Some("order-modified"), "updated", Some("updated")),
            (Some("outdated"), "outdated", Some("outdated")),
            (Some(""), "newest", Some("")),
            (Some("0"), "newest", Some("0")),
            (Some("nope"), "newest", Some("nope")),
        ] {
            let parameters = order.map_or_else(|| json!({}), |order| json!({ "order": order }));
            let query = RevisionQuery::from_parameters("k", &map(parameters)).unwrap();
            assert_eq!(query.query_order(), expected, "{order:?}");
            assert_eq!(query.form_order().as_deref(), shown, "{order:?}");
        }
    }

    #[test]
    fn reviewers_keep_texts_as_given() {
        // `?reviewers=alice`: no datasource evaluates the name, the query
        // looks for a reviewer whose PHID is `alice`.
        let query = RevisionQuery::from_parameters(
            "k",
            &map(json!({"reviewerPHIDs": ["alice", "PHID-USER-b", "viewer()", "accepted"]})),
        );
        let constraints = query
            .as_ref()
            .ok()
            .map(|query| query.constraints(&Phid::new("PHID-USER-a"), false))
            .unwrap_or_default();
        assert_eq!(
            constraints.reviewers,
            ["alice", "PHID-USER-b", "PHID-USER-a", "accepted"]
        );
        assert!(is_unknown_text("alice"));
        assert!(is_unknown_text("#project"));
        assert!(!is_unknown_text("PHID-USER-b"));
        assert!(!is_unknown_text("members(x"));
    }
}
