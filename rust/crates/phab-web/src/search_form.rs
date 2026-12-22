//! PHP's `ApplicationSearch` query form (`PhabricatorApplicationSearchController`),
//! shared by the list pages: the saved queries their results pages run
//! (`/<app>/query/<key>/`, a `search_savedquery` row) and the "Advanced
//! Search" form (`/<app>/query/advanced/[?query=<key>]`).
//!
//! Rust never saves these engines' queries (only the header's fulltext
//! searches, `system/search.rs`): the form posts PHP's fields to PHP's path,
//! which Rust leaves to PHP (`421`), so PHP saves the query and redirects
//! to its results page, which Rust shows. Search parameters in a list's
//! URI save a query too, and stay with PHP.
//!
//! An engine's page maps the saved parameters to its query, and its form
//! fields to [`Field`]s; this module loads the queries, reads their
//! parameters as PHP's search fields do and renders the form. Left to PHP:
//! saved queries of another engine, queries the viewer named (their name
//! is the page's title) and parameters the engine doesn't map.

use askama::Template;
use axum::http::Uri;
use phab_conduit::MethodError;
use phab_core::Phid;
use phab_db::{DbError, rows};
use serde_json::{Map, Value};

use crate::error::PageError;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorApplicationSearchEngine`'s page size.
pub(crate) const PAGE_SIZE: usize = 100;

/// The "Spaces" field `PhabricatorSpacesSearchEngineExtension` adds to the
/// forms of objects in spaces when spaces exist, empty.
pub(crate) fn spaces_control() -> crate::phui::form::Control {
    crate::phui::form::Control::Tokenizer {
        label: "Spaces".to_owned(),
        name: "spacePHIDs".to_owned(),
        datasource: "PhabricatorSpacesNamespaceDatasource".to_owned(),
        placeholder: "Type a space name...".to_owned(),
        tokens: Vec::new(),
    }
}

/// A `search_savedquery` row of an engine.
pub(crate) struct SavedQuery {
    /// `queryKey`.
    pub(crate) key: String,
    /// The decoded `parameters`.
    pub(crate) parameters: Map<String, Value>,
}

impl SavedQuery {
    /// An empty query, which the form shows without `?query=`.
    pub(crate) fn empty() -> Self {
        Self {
            key: String::new(),
            parameters: Map::new(),
        }
    }

    /// Loads the query `key` of `engine` for `viewer`: PHP answers 404 for
    /// a key nobody saved. A query the viewer named is PHP's (the pages
    /// which call this don't title it with its name).
    pub(crate) async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        engine: &str,
        key: &str,
    ) -> Result<Self, PageError> {
        if is_named(state, &viewer.user.phid, engine, key).await? {
            // A missing row is still PHP's 404.
            Self::load_any(state, engine, key).await?;
            return Err(PageError::Fallback("named saved queries"));
        }
        Self::load_any(state, engine, key).await
    }

    /// [`Self::load()`] for a page which titles a named query with its
    /// name (`processSearchRequest()`'s results page).
    pub(crate) async fn load_any<S: WebState>(
        state: &S,
        engine: &str,
        key: &str,
    ) -> Result<Self, PageError> {
        let database = state.database();
        let sql = format!(
            "SELECT engineClassName, parameters FROM {} WHERE queryKey = ?",
            database.table("search", "search_savedquery")
        );
        let row = phab_db::sqlx::query(&sql)
            .bind(key)
            .fetch_optional(database.pool())
            .await
            .map_err(DbError::from)?
            .ok_or(PageError::NotFound)?;
        if rows::text(&row, "engineClassName")? != engine {
            return Err(PageError::Fallback(
                "saved queries of another search engine",
            ));
        }
        let parameters = match serde_json::from_str(&rows::text(&row, "parameters")?) {
            Ok(Value::Object(map)) => map,
            // PHP decodes an empty list as an empty map.
            Ok(Value::Array(list)) if list.is_empty() => Map::new(),
            _ => return Err(PageError::Fallback("unusual saved query parameters")),
        };
        Ok(Self {
            key: key.to_owned(),
            parameters,
        })
    }

    /// Fails unless every parameter is one of `known`, which the engine
    /// maps.
    pub(crate) fn only(&self, known: &[&str]) -> Result<(), PageError> {
        if self
            .parameters
            .keys()
            .all(|key| known.contains(&key.as_str()))
        {
            Ok(())
        } else {
            Err(PageError::Fallback("saved query parameters not ported"))
        }
    }

    fn get(&self, key: &str) -> Option<&Value> {
        self.parameters.get(key).filter(|value| !value.is_null())
    }

    /// A text field's value (`''` by default).
    pub(crate) fn text(&self, key: &str) -> Result<String, PageError> {
        match self.get(key) {
            None => Ok(String::new()),
            Some(Value::String(text)) => Ok(text.clone()),
            Some(Value::Number(number)) => Ok(number.to_string()),
            Some(_) => Err(PageError::Fallback("unusual saved query parameters")),
        }
    }

    /// A list field's value (`[]` by default): its string values.
    pub(crate) fn list(&self, key: &str) -> Result<Vec<String>, PageError> {
        let items: Vec<&Value> = match self.get(key) {
            None => return Ok(Vec::new()),
            Some(Value::Array(items)) => items.iter().collect(),
            Some(Value::Object(map)) => map.values().collect(),
            Some(_) => return Err(PageError::Fallback("unusual saved query parameters")),
        };
        items
            .into_iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .ok_or(PageError::Fallback("unusual saved query parameters"))
            })
            .collect()
    }

    /// A three-state field's value (`null` by default).
    pub(crate) fn three_state(&self, key: &str) -> Result<Option<bool>, PageError> {
        match self.get(key) {
            None => Ok(None),
            Some(Value::Bool(value)) => Ok(Some(*value)),
            Some(_) => Err(PageError::Fallback("unusual saved query parameters")),
        }
    }

    /// An integer field's value (`null` by default).
    pub(crate) fn int(&self, key: &str) -> Result<Option<i64>, PageError> {
        match self.get(key) {
            None => Ok(None),
            Some(Value::Number(number)) => number
                .as_i64()
                .map(Some)
                .ok_or(PageError::Fallback("unusual saved query parameters")),
            Some(_) => Err(PageError::Fallback("unusual saved query parameters")),
        }
    }

    /// The `order` parameter, if any.
    pub(crate) fn order(&self) -> Result<Option<String>, PageError> {
        match self.get("order") {
            None => Ok(None),
            Some(Value::String(order)) => Ok(Some(order.clone())),
            Some(_) => Err(PageError::Fallback("order vectors")),
        }
    }

    /// `newPagerForSavedQuery()`: the `limit` parameter, at most 1000, or
    /// the engine's page size.
    pub(crate) fn page_size(&self) -> usize {
        let limit = match self.get("limit") {
            Some(Value::Number(number)) => number.as_i64().unwrap_or(0),
            Some(Value::String(text)) => int_cast(text),
            _ => 0,
        };
        if limit > 0 {
            usize::try_from(limit.min(1000)).unwrap_or(PAGE_SIZE)
        } else {
            PAGE_SIZE
        }
    }
}

/// `(int)` of a string: its leading digits, after whitespace and a sign.
pub(crate) fn int_cast(text: &str) -> i64 {
    let text = text.trim_start();
    let (sign, digits) = match text.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, text.strip_prefix('+').unwrap_or(text)),
    };
    let end = digits
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(digits.len());
    digits[..end].parse::<i64>().map_or(0, |value| sign * value)
}

/// Whether `viewer` (or everyone) named the query `key` of `engine`.
async fn is_named<S: WebState>(
    state: &S,
    viewer: &Phid,
    engine: &str,
    key: &str,
) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} WHERE engineClassName = ? AND queryKey = ? \
         AND userPHID IN (?, 'scope.global') LIMIT 1",
        database.table("search", "search_namedquery")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(engine)
        .bind(key)
        .bind(viewer.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?
        .is_some())
}

/// The tokens of a users or subscribers field of a saved query: the
/// handles of its PHIDs, and the "Current Viewer" function; other
/// functions are PHP's.
pub(crate) async fn user_tokens<S: WebState>(
    state: &S,
    viewer: &WebUser,
    values: &[String],
) -> Result<Vec<crate::phui::form::Token>, PageError> {
    let phids: Vec<String> = values
        .iter()
        .filter(|value| value.as_str() != "viewer()")
        .cloned()
        .collect();
    if phids.iter().any(|value| php_function_token(value)) {
        return Err(PageError::Fallback("functions in saved queries"));
    }
    let mut handles = crate::revision_edit_page::tokens(state, viewer, &phids)
        .await?
        .into_iter();
    let mut tokens = Vec::new();
    for value in values {
        tokens.push(if value == "viewer()" {
            crate::phui::form::Token {
                key: value.clone(),
                value: "Current Viewer".to_owned(),
                icon: Some("fa-user".to_owned()),
                color: None,
                kind: "function",
            }
        } else {
            handles
                .next()
                .ok_or(PageError::Fallback("tokens of objects which don't exist"))?
        });
    }
    Ok(tokens)
}

/// The submit button of a saved query's form, with "Save Query".
pub(crate) fn save_query_button(key: &str) -> crate::phui::form::Control {
    crate::phui::form::Control::SubmitButton {
        value: "Search".to_owned(),
        button: Box::new(crate::phui::views::Button {
            text: Some("Save Query".to_owned()),
            icon: Some(crate::phui::views::Icon::new("fa-bookmark")),
            color: Some("grey"),
            ..crate::phui::views::Button::link(format!("/search/edit/key/{key}/"))
        }),
    }
}

/// `getStrList()`: the items between commas and whitespace (PCRE's `\s`).
fn str_list(value: &str) -> Vec<String> {
    value
        .split(|c: char| c == ',' || c.is_ascii_whitespace() || c == '\u{b}')
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `PhabricatorTypeaheadDatasource::isFunctionToken()`: a truthy string
/// with a `(`.
pub(crate) fn php_function_token(token: &str) -> bool {
    phab_core::php::is_truthy_str(token) && token.contains('(')
}

/// Whether a token is a datasource function, like `viewer()`
/// (`PhabricatorTypeaheadDatasource::isFunctionToken()`).
pub(crate) fn is_function_token(token: &str) -> bool {
    token.ends_with(')') && token.contains('(')
}

/// A control of the form.
pub(crate) enum Control {
    /// A text input; tokenizers take names separated by commas, which
    /// PHP's `getListFromRequest()` reads as `getStrList()` does.
    Text(String),
    /// A select: the options' values and labels, and the selected value.
    Select(Vec<(String, String)>, String),
    /// Checkboxes posted as `key[]`: the options and the checked values.
    Checkboxes(Vec<(String, String)>, Vec<String>),
}

/// A field of the form.
pub(crate) struct Field {
    /// The input's name, the field's key.
    pub(crate) key: &'static str,
    pub(crate) label: &'static str,
    pub(crate) control: Control,
}

impl Field {
    /// A text field.
    pub(crate) fn text(key: &'static str, label: &'static str, value: String) -> Self {
        Self {
            key,
            label,
            control: Control::Text(value),
        }
    }

    /// A three-state select (`PhabricatorSearchThreeStateField`).
    pub(crate) fn three_state(
        key: &'static str,
        label: &'static str,
        options: [&str; 3],
        value: Option<bool>,
    ) -> Self {
        let selected = match value {
            None => "",
            Some(true) => "true",
            Some(false) => "false",
        };
        Self {
            key,
            label,
            control: Control::Select(
                ["", "true", "false"]
                    .into_iter()
                    .zip(options)
                    .map(|(value, label)| (value.to_owned(), label.to_owned()))
                    .collect(),
                selected.to_owned(),
            ),
        }
    }

    fn is_text(&self) -> bool {
        matches!(self.control, Control::Text(_))
    }

    fn text_value(&self) -> &str {
        match &self.control {
            Control::Text(value) => value,
            _ => "",
        }
    }

    fn options(&self) -> Vec<(&str, &str, bool)> {
        match &self.control {
            Control::Text(_) => Vec::new(),
            Control::Select(options, selected) => options
                .iter()
                .map(|(value, label)| (value.as_str(), label.as_str(), value == selected))
                .collect(),
            Control::Checkboxes(options, checked) => options
                .iter()
                .map(|(value, label)| (value.as_str(), label.as_str(), checked.contains(value)))
                .collect(),
        }
    }

    fn is_checkboxes(&self) -> bool {
        matches!(self.control, Control::Checkboxes(..))
    }
}

#[derive(Template)]
#[template(path = "search_form.html")]
pub(crate) struct AdvancedPage {
    shell: Shell,
    /// What the engine lists, like "Projects".
    results: &'static str,
    action: String,
    fields: Vec<Field>,
    /// The results page of the query the form edits.
    results_uri: Option<String>,
}

/// The "Advanced Search" form of an engine whose list is at `base` (like
/// `/project/`), filled with the query `saved`.
pub(crate) fn advanced_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    uri: &Uri,
    (results, base): (&'static str, &str),
    saved: &SavedQuery,
    fields: Vec<Field>,
) -> Page<AdvancedPage> {
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Page(AdvancedPage {
        shell: Shell::for_user(state.config(), viewer, "Advanced Search", current),
        results,
        action: uri.path().to_owned(),
        fields,
        results_uri: (!saved.key.is_empty()).then(|| format!("{base}query/{}/", saved.key)),
    })
}

/// An error of the query a saved query runs: PHP shows its own errors.
pub(crate) fn query_error(error: MethodError) -> PageError {
    match error {
        MethodError::Unsupported(reason) => PageError::Fallback(reason),
        MethodError::Conduit { .. } => PageError::Fallback("saved queries PHP refuses"),
        MethodError::Internal(error) => PageError::Internal(Box::new(std::io::Error::other(error))),
    }
}

/// The `?query=` of an advanced search URI, and nothing else.
pub(crate) fn edited_key(query: Option<&str>) -> Result<Option<String>, PageError> {
    let mut key = None;
    for (name, value) in form_urlencoded::parse(query.unwrap_or("").as_bytes()) {
        match name.as_ref() {
            "query" => key = Some(value.into_owned()).filter(|key| !key.is_empty()),
            _ => return Err(PageError::Fallback("a search query")),
        }
    }
    Ok(key)
}

/// The parameters of a `GET` of an engine's default page, as
/// `buildSavedQueryFromRequest()` reads them through its search fields
/// (`AphrontRequest`'s `getStr()`, `getStrList()`, `getBool()`, of the
/// last value of a repeated key). Parameters which PHP would read as
/// arrays (`name[]`), which aren't UTF-8 or which hold carriage returns
/// (which `getStr()` rewrites) are left to PHP; the engine leaves to PHP
/// what it doesn't run.
pub(crate) struct RequestQuery {
    values: Vec<(String, String)>,
    /// The lists given as `name[]=…` (`getArr()`), by name.
    arrays: Vec<(String, Vec<String>)>,
}

impl RequestQuery {
    pub(crate) fn parse(query: Option<&str>) -> Result<Self, PageError> {
        Self::parse_with_lists(query, &[])
    }

    /// [`Self::parse()`] which reads `name[]=…` as a list for the names of
    /// `lists`: the keys and aliases of the fields which read lists with
    /// `getListFromRequest()` (tokenizers and checkboxes). A name given
    /// both ways, or another array, is PHP's.
    pub(crate) fn parse_with_lists(query: Option<&str>, lists: &[&str]) -> Result<Self, PageError> {
        let mut values: Vec<(String, String)> = Vec::new();
        let mut arrays: Vec<(String, Vec<String>)> = Vec::new();
        for (key, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
            if key.contains('\u{fffd}') || value.contains('\u{fffd}') {
                return Err(PageError::Fallback("parameters which aren't UTF-8"));
            }
            if value.contains('\r') {
                return Err(PageError::Fallback("values with carriage returns"));
            }
            if let Some(name) = key.strip_suffix("[]")
                && lists.contains(&name)
            {
                match arrays.iter_mut().find(|(known, _)| known == name) {
                    Some((_, list)) => list.push(value.into_owned()),
                    None => arrays.push((name.to_owned(), vec![value.into_owned()])),
                }
                continue;
            }
            if key.contains('[') || key.is_empty() || key.starts_with("__") {
                return Err(PageError::Fallback("search parameters Rust doesn't read"));
            }
            match values.iter_mut().find(|(name, _)| *name == key) {
                Some((_, last)) => *last = value.into_owned(),
                None => values.push((key.into_owned(), value.into_owned())),
            }
        }
        if arrays
            .iter()
            .any(|(name, _)| values.iter().any(|(key, _)| key == name))
        {
            return Err(PageError::Fallback("lists given both ways"));
        }
        Ok(Self { values, arrays })
    }

    /// `getListFromRequest()` of the first of `keys` the request has: the
    /// array (`name[]`), else `getStrList()`.
    pub(crate) fn list_of(&self, keys: &[&str]) -> Vec<String> {
        for wanted in keys {
            if let Some((_, list)) = self.arrays.iter().find(|(key, _)| key == wanted) {
                return list.clone();
            }
            if self.values.iter().any(|(key, _)| key == wanted) {
                return str_list(self.value(&[wanted]).unwrap_or_default());
            }
        }
        Vec::new()
    }

    /// `PhabricatorUsersSearchField` (and `PhabricatorSearchSubscribersField`
    /// with `projects`): `getUsersFromRequest()`, users' PHIDs (and
    /// projects') and functions as given, then the PHIDs of the users
    /// named, newest first (`PhabricatorPeopleQuery`'s order), then
    /// `array_unique()`. A repeated value which would leave a hole in the
    /// list (PHP saves it as a map) is PHP's.
    pub(crate) async fn users<S: WebState>(
        &self,
        state: &S,
        keys: &[&str],
        projects: bool,
    ) -> Result<Value, PageError> {
        use phab_core::PhidType;
        let list = self.list_of(keys);
        let (mut phids, names): (Vec<String>, Vec<String>) = list.into_iter().partition(|item| {
            let kind = Phid::new(item.as_str()).phid_type();
            kind == PhidType::USER
                || (projects && kind == PhidType::PROJECT)
                || php_function_token(item)
        });
        if !names.is_empty() {
            let database = state.database();
            let marks = vec!["?"; names.len()].join(", ");
            let sql = format!(
                "SELECT phid FROM {} WHERE userName IN ({marks}) ORDER BY id DESC",
                database.table("user", "user")
            );
            let mut query = phab_db::sqlx::query(&sql);
            for name in &names {
                query = query.bind(name);
            }
            for row in query
                .fetch_all(database.pool())
                .await
                .map_err(DbError::from)?
            {
                phids.push(rows::text(&row, "phid")?);
            }
            let mut unique: Vec<String> = Vec::new();
            for (position, phid) in phids.iter().enumerate() {
                if unique.contains(phid) {
                    if position + 1 < phids.len()
                        && phids[position + 1..]
                            .iter()
                            .any(|later| !unique.contains(later))
                    {
                        return Err(PageError::Fallback("search tokens Rust doesn't evaluate"));
                    }
                } else {
                    unique.push(phid.clone());
                }
            }
            phids = unique;
        }
        Ok(Value::Array(phids.into_iter().map(Value::String).collect()))
    }

    /// The value of the first of `keys` (a field's key, then its aliases)
    /// the request has (`getExists()`).
    fn value(&self, keys: &[&str]) -> Option<&str> {
        keys.iter().find_map(|wanted| {
            self.values
                .iter()
                .find(|(key, _)| key == wanted)
                .map(|(_, value)| value.as_str())
        })
    }

    /// A text, date, order or select field (`getStr()`): the default
    /// (`default`) when the request lacks it.
    pub(crate) fn text(&self, keys: &[&str], default: Value) -> Value {
        self.value(keys)
            .map_or(default, |value| Value::String(value.to_owned()))
    }

    /// A string list, ID or PHID field (`getStrList()`): the items between
    /// commas and whitespace, `[]` by default.
    pub(crate) fn list(&self, keys: &[&str]) -> Value {
        Value::Array(
            self.value(keys)
                .map(|value| str_list(value).into_iter().map(Value::String).collect())
                .unwrap_or_default(),
        )
    }

    /// A three-state field: `null` for an empty or missing value, else
    /// `getBool()` (`"true"`, `"false"`, then PHP's cast).
    pub(crate) fn three_state(&self, keys: &[&str]) -> Value {
        match self.value(keys) {
            None | Some("") => Value::Null,
            Some("false" | "0") => Value::Bool(false),
            Some(_) => Value::Bool(true),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn saved(parameters: Value) -> SavedQuery {
        let Value::Object(parameters) = parameters else {
            panic!("parameters are a map");
        };
        SavedQuery {
            key: "abc".to_owned(),
            parameters,
        }
    }

    #[test]
    fn parameters_read_like_php_fields() {
        let query = saved(json!({
            "name": "build",
            "memberPHIDs": ["PHID-USER-a", "viewer()"],
            "isMilestone": false,
            "maxDepth": null,
            "limit": "2000",
        }));
        assert_eq!(query.text("name").unwrap(), "build");
        assert_eq!(query.text("other").unwrap(), "");
        assert_eq!(
            query.list("memberPHIDs").unwrap(),
            ["PHID-USER-a", "viewer()"]
        );
        assert_eq!(query.three_state("isMilestone").unwrap(), Some(false));
        assert_eq!(query.int("maxDepth").unwrap(), None);
        assert_eq!(query.page_size(), 1000);
        assert_eq!(int_cast(" 12abc"), 12);
        assert_eq!(int_cast("x"), 0);
        assert!(query.only(&["name"]).is_err());
        assert!(is_function_token("viewer()"));
        assert!(!is_function_token("PHID-USER-a"));
    }

    #[test]
    fn the_form_edits_a_query_by_key() {
        assert_eq!(
            edited_key(Some("query=abc")).unwrap().as_deref(),
            Some("abc")
        );
        assert_eq!(edited_key(None).unwrap(), None);
        assert!(edited_key(Some("name=x")).is_err());
    }
}
