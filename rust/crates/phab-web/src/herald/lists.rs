//! `/herald/` and `/herald/transcript/`: the builtin queries of
//! `HeraldRuleSearchEngine` (Authored, Active, All) and
//! `HeraldTranscriptSearchEngine` (All Transcripts). Other queries,
//! filters and saved queries are PHP's.

use std::collections::HashSet;
use std::sync::Arc;

use askama::Template;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_harbormaster::web as harbormaster_web;
use phab_app_herald::web::{self as herald, RuleFilter, RuleRow};
use phab_core::Phid;

use super::{APPLICATION, adapter_name, load_handles};
use crate::error::PageError;
use crate::harbormaster::{self, Scope};
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;

/// `PhabricatorApplicationSearchEngine` shows this many results a page.
const PAGE_SIZE: usize = 100;

/// A rule in the list (`HeraldRuleListView`).
pub(crate) struct RuleItem {
    id: i64,
    name: String,
    kind: &'static str,
    icon: &'static str,
    author_html: Option<String>,
    disabled: bool,
    author_inactive: bool,
    affects: &'static str,
}

#[derive(Template)]
#[template(path = "herald_rules.html")]
pub(crate) struct RuleList {
    shell: Shell,
    query: &'static str,
    title: &'static str,
    items: Vec<RuleItem>,
    next: Option<i64>,
}

/// A transcript in the list.
pub(crate) struct TranscriptItem {
    id: i64,
    dry_run: bool,
    object_html: String,
    duration: String,
    date: String,
}

#[derive(Template)]
#[template(path = "herald_transcripts.html")]
pub(crate) struct TranscriptList {
    shell: Shell,
    items: Vec<TranscriptItem>,
    next: Option<i64>,
}

/// The `after` cursor of a list's query string; any other parameter is a
/// query PHP builds.
pub(crate) fn cursor(query: Option<&str>) -> Result<Option<i64>, PageError> {
    let mut after = None;
    for (key, value) in form_urlencoded::parse(query.unwrap_or("").as_bytes()) {
        match key.as_ref() {
            "after" if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) => {
                after = Some(
                    value
                        .parse()
                        .map_err(|_| PageError::Fallback("an unusual cursor"))?,
                );
            }
            _ => return Err(PageError::Fallback("a search query")),
        }
    }
    Ok(after)
}

/// `PhutilNumber`: digits grouped by thousands.
pub(crate) fn thousands(number: i64) -> String {
    let digits = number.unsigned_abs().to_string();
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    if number < 0 {
        format!("-{grouped}")
    } else {
        grouped
    }
}

/// The builtin rule queries: their name and filter.
fn builtin(key: &str) -> Option<&'static str> {
    Some(match key {
        "authored" => "Authored",
        "active" => "Active",
        "all" => "All",
        _ => return None,
    })
}

/// A page of rules of a builtin query: the rules, the personal rules
/// whose author is active (`validateRuleAuthors()`), and the cursor of
/// the next page.
pub(super) struct RulePage {
    pub(super) rules: Vec<RuleRow>,
    pub(super) active_authors: HashSet<Phid>,
    pub(super) next: Option<i64>,
}

impl RulePage {
    /// Whether `rule` has a valid author: any rule but a personal one
    /// whose author isn't active.
    pub(super) fn has_valid_author(&self, rule: &RuleRow) -> bool {
        rule.rule_type != "personal" || self.active_authors.contains(&rule.author_phid)
    }
}

/// The rules of the builtin query `key` the viewer can see, after `after`.
pub(super) async fn load_rule_page<S: WebState>(
    state: &S,
    scope: &Scope,
    viewer: &WebUser,
    key: &str,
    after: Option<i64>,
) -> Result<RulePage, PageError> {
    let mut page = load_rule_list(state, scope, viewer, key).await?;
    let mut rules: Vec<RuleRow> = std::mem::take(&mut page.rules)
        .into_iter()
        .filter(|rule| after.is_none_or(|after| rule.id < after))
        .collect();
    page.next = (rules.len() > PAGE_SIZE).then(|| rules[PAGE_SIZE - 1].id);
    rules.truncate(PAGE_SIZE);
    page.rules = rules;
    Ok(page)
}

/// Every rule of the builtin query `key` the viewer can see, newest
/// first (`next` is `None`).
pub(super) async fn load_rule_list<S: WebState>(
    state: &S,
    scope: &Scope,
    viewer: &WebUser,
    key: &str,
) -> Result<RulePage, PageError> {
    let database = state.database();
    let viewer_phid = [viewer.user.phid.clone()];
    let filter = match key {
        "authored" => RuleFilter {
            authors: Some(&viewer_phid),
            disabled: Some(false),
            ..RuleFilter::default()
        },
        "active" => RuleFilter {
            disabled: Some(false),
            ..RuleFilter::default()
        },
        _ => RuleFilter::default(),
    };
    let rules: Vec<RuleRow> = herald::load_rules(database, &filter).await?;
    let rules = super::rule::visible_rules(state, scope, rules).await?;

    // `validateRuleAuthors()`: personal rules need an active author.
    let authors: Vec<Phid> = rules
        .iter()
        .filter(|rule| rule.rule_type == "personal")
        .map(|rule| rule.author_phid.clone())
        .collect();
    let active_authors: HashSet<Phid> = phab_auth::user::load_users_by_phid(database, &authors)
        .await?
        .into_iter()
        .filter(|user| user.is_activated(state.config()))
        .map(|user| user.phid)
        .collect();
    let mut page = RulePage {
        rules: Vec::new(),
        active_authors,
        next: None,
    };
    page.rules = rules
        .into_iter()
        .filter(|rule| key != "active" || page.has_valid_author(rule))
        .collect();
    Ok(page)
}

async fn rule_list<S: WebState>(
    state: &S,
    viewer: &WebUser,
    key: &'static str,
    query: Option<&str>,
    uri: &Uri,
) -> Result<Page<RuleList>, PageError> {
    let after = cursor(query)?;
    let scope = Scope::new(state, viewer);
    let page = load_rule_page(state, &scope, viewer, key, after).await?;
    let valid = |rule: &RuleRow| page.has_valid_author(rule);
    let next = page.next;
    let rules = &page.rules;

    let shown_authors: Vec<Phid> = rules
        .iter()
        .filter(|rule| rule.rule_type == "personal")
        .map(|rule| rule.author_phid.clone())
        .collect();
    let handles = load_handles(state, &scope, &shown_authors).await?;
    let items = rules
        .iter()
        .map(|rule| {
            let (kind, icon) = match rule.rule_type.as_str() {
                "personal" => ("Personal Rule", "fa-user"),
                "object" => ("Object Rule", "fa-briefcase"),
                _ => ("Global Rule", "fa-globe"),
            };
            RuleItem {
                id: rule.id,
                name: rule.name.clone(),
                kind,
                icon,
                author_html: (rule.rule_type == "personal")
                    .then(|| harbormaster::handle(&handles, &rule.author_phid).link_html()),
                disabled: rule.is_disabled,
                author_inactive: !valid(rule),
                affects: adapter_name(&rule.content_type).unwrap_or(""),
            }
        })
        .collect();
    let title = builtin(key).unwrap_or("All");
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(RuleList {
        shell: Shell::for_user(state.config(), viewer, "Herald", current),
        query: key,
        title,
        items,
        next,
    }))
}

/// `GET /herald/`: the viewer's default query, the first builtin one
/// ("Authored") unless they saved or reordered queries.
pub(crate) async fn rules<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    if style == Style::Phabricator {
        return super::search::render(
            state.as_ref(),
            &viewer,
            &headers,
            uri.path(),
            None,
            query.as_deref(),
        )
        .await;
    }
    // A logged-out visitor: the Phabricator style only.
    viewer.require_logged_in()?;
    viewer.require_application(&*state, APPLICATION).await?;
    if harbormaster_web::has_named_queries(
        state.database(),
        &viewer.user.phid,
        "HeraldRuleSearchEngine",
    )
    .await?
    {
        return Err(PageError::Fallback("saved search queries"));
    }
    Ok(
        rule_list(state.as_ref(), &viewer, "authored", query.as_deref(), &uri)
            .await?
            .into_response(),
    )
}

/// `GET /herald/query/{key}/`: a builtin query.
pub(crate) async fn rules_query<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    headers: HeaderMap,
    Path(key): Path<String>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    if style == Style::Phabricator && key != "advanced" {
        // The 404 of a query a logged-out visitor doesn't have is the
        // same page as for users.
        return crate::error_pages::shown_to_visitors(
            super::search::render(
                state.as_ref(),
                &viewer,
                &headers,
                uri.path(),
                Some(&key),
                query.as_deref(),
            )
            .await,
        );
    }
    // A logged-out visitor: the Phabricator style only.
    viewer.require_logged_in()?;
    viewer.require_application(&*state, APPLICATION).await?;
    let key = match key.as_str() {
        "authored" => "authored",
        "active" => "active",
        "all" => "all",
        _ => return Err(PageError::Fallback("a saved search query")),
    };
    Ok(
        rule_list(state.as_ref(), &viewer, key, query.as_deref(), &uri)
            .await?
            .into_response(),
    )
}

/// A page of transcripts about objects the viewer can see, newest first,
/// after the cursor: the rows, their objects' handles, and the cursor of
/// the next page.
pub(crate) struct TranscriptPage {
    pub(crate) rows: Vec<herald::TranscriptRow>,
    pub(crate) handles: std::collections::HashMap<Phid, harbormaster::Handle>,
    pub(crate) next: Option<i64>,
}

/// Loads the page of transcripts after `after`
/// (`PhabricatorCursorPagedPolicyAwareQuery`: pages of rows until enough
/// of them are about objects the viewer can see).
pub(crate) async fn load_transcript_page<S: WebState>(
    state: &S,
    scope: &Scope,
    after: Option<i64>,
) -> Result<TranscriptPage, PageError> {
    let mut shown = Vec::new();
    let mut handles = std::collections::HashMap::new();
    let mut before = after;
    loop {
        let rows = herald::transcripts(state.database(), before, PAGE_SIZE + 1).await?;
        let exhausted = rows.len() <= PAGE_SIZE;
        before = rows.last().map(|row| row.id);
        if rows.iter().any(|row| row.object_phid.is_empty()) {
            return Err(PageError::Fallback("a transcript without object"));
        }
        let objects: Vec<Phid> = rows
            .iter()
            .map(|row| Phid::new(row.object_phid.as_str()))
            .collect();
        let found = load_handles(state, scope, &objects).await?;
        for row in rows {
            let object = Phid::new(row.object_phid.as_str());
            if found
                .get(&object)
                .is_some_and(|handle| handle.uri.is_some())
            {
                shown.push(row);
            }
        }
        handles.extend(found);
        if shown.len() > PAGE_SIZE || exhausted {
            break;
        }
    }
    let next = (shown.len() > PAGE_SIZE).then(|| shown[PAGE_SIZE - 1].id);
    shown.truncate(PAGE_SIZE);
    Ok(TranscriptPage {
        rows: shown,
        handles,
        next,
    })
}

/// The page of transcripts the pager's `cursor` names: up to a page and
/// one more of the transcripts about objects the viewer can see, after
/// or before the cursor (the closest ones, newest first), cut as
/// `AphrontCursorPagerView` cuts them.
pub(crate) async fn load_transcript_paged<S: WebState>(
    state: &S,
    scope: &Scope,
    cursor: Option<crate::search_page::PageCursor>,
) -> Result<
    (
        phab_conduit::pager::Paged<herald::TranscriptRow>,
        TranscriptPage,
    ),
    PageError,
> {
    use crate::search_page::PageCursor;
    let mut shown = Vec::new();
    let mut handles = std::collections::HashMap::new();
    let id = |cursor: PageCursor| {
        i64::try_from(cursor.id()).map_err(|_| PageError::Fallback("an unusual cursor"))
    };
    let (mut bound, backward) = match cursor {
        None => (None, false),
        Some(after @ PageCursor::After(_)) => (Some(id(after)?), false),
        Some(before @ PageCursor::Before(_)) => (Some(id(before)?), true),
    };
    loop {
        let rows = if backward {
            herald::transcripts_above(state.database(), bound.unwrap_or(0), PAGE_SIZE + 1).await?
        } else {
            herald::transcripts(state.database(), bound, PAGE_SIZE + 1).await?
        };
        let exhausted = rows.len() <= PAGE_SIZE;
        bound = rows.last().map(|row| row.id);
        if rows.iter().any(|row| row.object_phid.is_empty()) {
            return Err(PageError::Fallback("a transcript without object"));
        }
        let objects: Vec<Phid> = rows
            .iter()
            .map(|row| Phid::new(row.object_phid.as_str()))
            .collect();
        let found = load_handles(state, scope, &objects).await?;
        for row in rows {
            let object = Phid::new(row.object_phid.as_str());
            if found
                .get(&object)
                .is_some_and(|handle| handle.uri.is_some())
            {
                shown.push(row);
            }
        }
        handles.extend(found);
        if shown.len() > PAGE_SIZE || exhausted {
            break;
        }
    }
    shown.truncate(PAGE_SIZE + 1);
    if backward {
        shown.reverse();
    }
    let paged = crate::search_page::PageCursor::paging(cursor, PAGE_SIZE)
        .pager()
        .slice(shown);
    let page = TranscriptPage {
        rows: paged.items.clone(),
        handles,
        next: paged.next.as_ref().map(|row| row.id),
    };
    Ok((paged, page))
}

/// `GET /herald/transcript/` and `/herald/transcript/query/all/`.
pub(crate) async fn transcripts<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: Style,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    let path = uri.path();
    if style == Style::Phabricator {
        let key = (path == "/herald/transcript/query/all/").then_some("all");
        return super::search::render_transcripts(
            state.as_ref(),
            &viewer,
            &headers,
            path,
            key,
            query.as_deref(),
        )
        .await;
    }
    viewer.require_application(&*state, APPLICATION).await?;
    if path != "/herald/transcript/" && path != "/herald/transcript/query/all/" {
        return Err(PageError::Fallback("a saved search query"));
    }
    let after = cursor(query.as_deref())?;
    if path == "/herald/transcript/"
        && harbormaster_web::has_named_queries(
            state.database(),
            &viewer.user.phid,
            "HeraldTranscriptSearchEngine",
        )
        .await?
    {
        return Err(PageError::Fallback("saved search queries"));
    }
    let state = state.as_ref();
    let scope = Scope::new(state, &viewer);
    let TranscriptPage {
        rows: shown,
        handles,
        next,
    } = load_transcript_page(state, &scope, after).await?;
    let items = shown
        .iter()
        .map(|row| {
            #[allow(clippy::cast_possible_truncation)]
            let milliseconds = (1000.0 * row.duration) as i64;
            TranscriptItem {
                id: row.id,
                dry_run: row.dry_run,
                object_html: harbormaster::handle(&handles, &Phid::new(row.object_phid.as_str()))
                    .link_html(),
                duration: format!("{} ms", thousands(milliseconds)),
                date: crate::time::format_utc(row.time),
            }
        })
        .collect();
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(TranscriptList {
        shell: Shell::for_user(state.config(), &viewer, "Herald Transcripts", current),
        items,
        next,
    })
    .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_grouped() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1_000), "1,000");
        assert_eq!(thousands(1_234_567), "1,234,567");
        assert_eq!(thousands(-1_234), "-1,234");
    }

    #[test]
    fn only_the_cursor_is_ported() {
        assert_eq!(cursor(Some("after=5")).unwrap(), Some(5));
        assert!(cursor(Some("ruleTypes[0]=global")).is_err());
    }
}
