//! The revision queries people save (`DifferentialRevisionSearchEngine`),
//! in the Phabricator style: the search form's post, which saves the
//! query (`buildSavedQueryFromRequest()`, `saveQuery()`) and redirects to
//! its results, and the parameters of a saved query, which
//! [`crate::revision_list`] shows.
//!
//! Rust reads the values of the form's tokenizers which it evaluates like
//! PHP's datasources: users, projects and repositories by PHID,
//! `viewer()`, the status keys, `open()` and `closed()`. Left to PHP
//! (`421`, before anything is written): other tokens (usernames, slugs,
//! `members()`, packages...), fulltext queries (`query`), dates, the
//! parameters only Conduit sets (`modifiedStart`, `affectedPaths`, `ids`,
//! `phids`...), the `relevance` order, buckets and forms PHP reads
//! differently (aliases, repeated or array parameters, parameters in the
//! URI, bodies which aren't UTF-8).

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;
use phab_core::{Phid, PhidType};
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

/// The orders Rust runs (`relevance` needs a fulltext query).
const ORDERS: [&str; 4] = ["newest", "oldest", "updated", "outdated"];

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
    Projects,
    Repositories,
    Statuses,
}

/// The tokenizers of the form: parameter and what it takes.
const TOKENIZERS: [(&str, Values); 7] = [
    ("responsiblePHIDs", Values::UsersOrProjects),
    ("authorPHIDs", Values::Users),
    ("reviewerPHIDs", Values::UsersOrProjects),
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
        Values::Projects => of_type(PhidType::PROJECT),
        Values::Repositories => of_type(PhidType::REPOSITORY),
        Values::Statuses => token == "open()" || token == "closed()" || STATUSES.contains(&token),
    }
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
        if created.iter().flatten().any(|date| !date.is_empty())
            || ["modifiedStart", "modifiedEnd"]
                .iter()
                .any(|name| get(name).is_some())
        {
            return Err(PageError::Fallback("saved queries with dates"));
        }
        if text("query")?.is_some_and(|query| !query.is_empty()) {
            return Err(PageError::Fallback("fulltext search queries"));
        }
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
        if order
            .as_deref()
            .is_some_and(|order| !ORDERS.contains(&order))
        {
            return Err(PageError::Fallback("orders Rust doesn't run"));
        }
        let bucket = text("bucket")?;
        if bucket
            .as_deref()
            .is_some_and(|bucket| BUCKETS.contains(&bucket))
        {
            return Err(PageError::Fallback("bucketed saved queries"));
        }
        Ok(Self {
            key: key.to_owned(),
            tokens,
            created,
            order,
            bucket,
        })
    }

    /// The tokens of the tokenizer `name`.
    pub(crate) fn tokens_of(&self, name: &str) -> &[String] {
        TOKENIZERS
            .iter()
            .position(|(tokenizer, _)| *tokenizer == name)
            .and_then(|index| self.tokens.get(index))
            .map_or(&[], Vec::as_slice)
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
        let phids: Vec<String> = values
            .iter()
            .filter(|token| !is_function_token(token) && !STATUSES.contains(&token.as_str()))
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
                status if STATUSES.contains(&status) => {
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

/// `buildSavedQueryFromRequest()` of the search form's post: the
/// parameters of the query, in PHP's order, or a fallback for forms Rust
/// doesn't read like PHP.
fn parameters_from_form(uri: &Uri, body: &[u8]) -> Result<Map<String, Value>, PageError> {
    if uri.query().is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("search form posts with URI parameters"));
    }
    let mut lists: Vec<Vec<String>> = vec![Vec::new(); TOKENIZERS.len()];
    let mut texts: Vec<Option<String>> = vec![None; TEXTS.len()];
    for (key, value) in form_urlencoded::parse(body) {
        if key.contains('\u{fffd}') || value.contains('\u{fffd}') {
            return Err(PageError::Fallback("parameters which aren't UTF-8"));
        }
        if matches!(key.as_ref(), "__csrf__" | "__form__" | "__submit__") {
            continue;
        }
        if let Some(name) = key.strip_suffix("[]")
            && let Some(index) = TOKENIZERS
                .iter()
                .position(|(tokenizer, _)| *tokenizer == name)
        {
            if !evaluates(TOKENIZERS[index].1, &value) {
                return Err(PageError::Fallback("search tokens Rust doesn't evaluate"));
            }
            lists[index].push(value.into_owned());
        } else if let Some(index) = TEXTS.iter().position(|text| *text == key) {
            // `getStr()` reads the last value of a repeated parameter.
            texts[index] = Some(value.into_owned());
        } else {
            return Err(PageError::Fallback(
                "search form parameters Rust doesn't read",
            ));
        }
    }
    let text = |name: &str| texts[TEXTS.iter().position(|text| *text == name).unwrap_or(0)].clone();
    if text("query").is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("fulltext search queries"));
    }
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
    Ok(parameters)
}

/// Saves the empty query `/differential/query/advanced/` shows, as PHP
/// saves it (`buildSavedQueryFromRequest()` of a request without
/// parameters).
pub(crate) async fn save_empty_query<S: WebState>(state: &S) -> Result<String, PageError> {
    let parameters = parameters_from_form(&Uri::default(), b"")?;
    crate::saved_query_store::save(
        state.database(),
        ENGINE_CLASS,
        &parameters,
        None,
        state.now(),
    )
    .await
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
    if style != Style::Phabricator {
        return Err(PageError::Fallback("posts in Fabrique's style"));
    }
    if uri.path().starts_with("/differential/query/edit/") {
        return Err(PageError::Fallback("the query editor"));
    }
    viewer
        .require_application(state, application::DIFFERENTIAL)
        .await?;
    let form = LoginRequest::new(method, uri.clone(), headers, &body);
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
    let parameters = parameters_from_form(&uri, &body)?;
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
    fn the_form_saves_the_parameters_php_saves() {
        let uri: Uri = "/differential/query/advanced/".parse().unwrap_or_default();
        let body = "__csrf__=x&__form__=1&query=&responsiblePHIDs%5B%5D=viewer%28%29\
                    &statuses%5B%5D=closed%28%29&statuses%5B%5D=accepted&createdStart=\
                    &createdEnd=&order=updated&bucket=none&__submit__=";
        let parameters = parameters_from_form(&uri, body.as_bytes()).ok();
        assert_eq!(
            parameters.map(|parameters| phab_core::php::json_encode(&Value::Object(parameters))),
            Some(
                "{\"responsiblePHIDs\":[\"viewer()\"],\"authorPHIDs\":[],\"reviewerPHIDs\":[],\
                 \"repositoryPHIDs\":[],\"statuses\":[\"closed()\",\"accepted\"],\
                 \"createdStart\":\"\",\"createdEnd\":\"\",\"modifiedStart\":null,\
                 \"modifiedEnd\":null,\"affectedPaths\":[],\"query\":\"\",\"ids\":[],\
                 \"phids\":[],\"subscriberPHIDs\":[],\"projectPHIDs\":[],\"order\":\"updated\",\
                 \"bucket\":\"none\"}"
                    .to_owned()
            )
        );
        for body in [
            "query=crash",
            "authorPHIDs%5B%5D=alice",
            "status%5B%5D=accepted",
            "authorPHIDs=viewer%28%29",
            "authorPHIDs%5B0%5D=viewer%28%29",
        ] {
            assert!(
                parameters_from_form(&uri, body.as_bytes()).is_err(),
                "{body}"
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
            json!({"query": "crash"}),
            json!({"order": "relevance"}),
            json!({"bucket": "action"}),
            json!({"ids": [1]}),
        ] {
            assert!(
                RevisionQuery::from_parameters("k", &map(parameters.clone())).is_err(),
                "{parameters}"
            );
        }
    }
}
