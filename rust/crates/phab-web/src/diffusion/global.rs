//! The Diffusion pages about every repository: `/diffusion/lint/`
//! (`DiffusionLintController` without a repository), the viewer's lint
//! messages by branch and code (and with a repository, `<repository>/lint/`,
//! the codes of a branch), and `/diffusion/external/`
//! (`DiffusionExternalController`), which finds a commit by its hash.
//! Other owners, the details of a code (`?lint=`), and externals found by
//! their repository URI (`?uri=`) are PHP's.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_differential::repository::{self, Repository};
use phab_db::rows;

use super::APPLICATION;
use super::uri::{self, Target};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::{self, Scope, internal};
use crate::state::WebState;
use crate::style::Style;
use crate::system::{Body, Link, PageBuilder, Property, Section, Table};
use crate::viewer::WebUser;

/// The repositories with these IDs the viewer can see, by ID.
async fn visible_repositories<S: WebState>(
    state: &S,
    viewer: &WebUser,
    ids: &[i64],
) -> Result<HashMap<i64, Repository>, PageError> {
    let database = state.database();
    let loaded = repository::load_by_ids(database, ids).await?;
    Ok(repository::visible(
        database,
        state.config(),
        &viewer.user.viewer(),
        loaded,
        state.now(),
    )
    .await
    .map_err(internal)?
    .into_iter()
    .map(|repository| (repository.id, repository))
    .collect())
}

/// `ArcanistLintSeverity::getStringForSeverity()`.
fn severity_name(severity: &str) -> Option<&'static str> {
    Some(match severity {
        "advice" => "Advice",
        "autofix" => "Auto-Fix",
        "warning" => "Warning",
        "error" => "Error",
        "disabled" => "Disabled",
        _ => return None,
    })
}

/// A `generateURI()` with the `lint` parameter, which `PhutilURI` encodes
/// with `rawurlencode()`.
fn lint_uri(repository: &Repository, action: &str, code: Option<&str>) -> String {
    let base = uri::generate(repository, action, Target::default());
    match code {
        Some(code) => format!(
            "{base}?lint={}",
            String::from_utf8_lossy(&phab_remarkup::uri::rawurlencode(code.as_bytes()))
        ),
        None => base,
    }
}

/// The repository of each branch of the lint codes, by branch ID.
async fn branch_repositories<S: WebState>(
    state: &S,
    codes: &[phab_db::sqlx::mysql::MySqlRow],
) -> Result<HashMap<i64, i64>, PageError> {
    let database = state.database();
    let mut branch_ids: Vec<i64> = codes
        .iter()
        .map(|row| rows::int(row, "branchID"))
        .collect::<Result<_, _>>()?;
    branch_ids.sort_unstable();
    branch_ids.dedup();
    let mut branches: HashMap<i64, i64> = HashMap::new();
    if !branch_ids.is_empty() {
        let sql = format!(
            "SELECT id, repositoryID FROM {} WHERE id IN ({})",
            database.table("repository", "repository_branch"),
            phab_db::placeholders(branch_ids.len())
        );
        for row in phab_db::bind_all(phab_db::sqlx::query(&sql), branch_ids.iter().copied())
            .fetch_all(database.pool())
            .await
            .map_err(phab_db::DbError::from)?
        {
            branches.insert(rows::int(&row, "id")?, rows::int(&row, "repositoryID")?);
        }
    }
    Ok(branches)
}

/// `/diffusion/lint/` in the Phabricator style: the filter of owners (the
/// viewer) and the table of the codes, `rows` (HTML cells), under "All
/// Lint".
#[expect(
    clippy::too_many_lines,
    reason = "PHP renders the page in one method: the form, the table, the page"
)]
async fn phabricator_lint<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    rows: Vec<Vec<String>>,
) -> Result<Response, PageError> {
    use crate::phui::form::{Control, Token};
    use crate::phui::layout::Table;
    use crate::phui::page::{self, Chrome};
    use crate::phui::views::{Crumb, Header, ObjectBox};
    use crate::phui::{Resources, div};

    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    let user = &viewer.user;
    // A logged-out visitor's PHID is `null`: the token of a handle which
    // doesn't load, without an icon.
    let owner = Token {
        key: user.phid.as_str().to_owned(),
        value: if viewer.is_anonymous() {
            "Unknown Object (????)".to_owned()
        } else if user.real_name.is_empty() {
            user.user_name.clone()
        } else {
            format!("{} ({})", user.user_name, user.real_name)
        },
        icon: (!viewer.is_anonymous()).then(|| "fa-user".to_owned()),
        color: Some("blue".to_owned()),
        kind: "object",
    };
    let controls = [
        Control::EditTokenizer {
            label: "Owner".to_owned(),
            name: "owner".to_owned(),
            datasource: "PhabricatorPeopleDatasource".to_owned(),
            placeholder: "Type a username...".to_owned(),
            tokens: vec![owner],
            limit: Some(1),
            initial: Vec::new(),
        },
        Control::Submit {
            value: "Filter".to_owned(),
        },
    ];
    // `PHUITwoColumnView` renders its footer, then its header: the
    // filter (`AphrontListFilterView`), then the table's box.
    let form = crate::phui::form::get_form_view(&mut resources, &user.user_name, &controls);
    resources.require("aphront-list-filter-view-css");
    let filter = div(
        "aphront-list-filter-wrap",
        &div(
            "aphront-list-filter-view",
            &div("aphront-list-filter-view-content", &form),
        ),
    );
    let table = Table {
        headers: [
            "Problems",
            "Files",
            "Repository",
            "Severity",
            "Code",
            "Name",
            "Example",
        ]
        .map(str::to_owned)
        .to_vec(),
        column_classes: vec!["n", "n", "", "", "pri", "", ""],
        zebra: true,
        rows: rows
            .into_iter()
            .map(|row| row.into_iter().map(Some).collect())
            .collect(),
        ..Table::default()
    };
    let mut table_box = ObjectBox::new();
    table_box.header_text = Some("Lint".to_owned());
    table_box.background = Some("phui-box-blue-property".to_owned());
    table_box.collapsed = true;
    table_box.children = Box::new(move |resources: &mut Resources| table.render(resources));
    let footer = format!("{filter}{}", table_box.render(&mut resources));
    let header = Header {
        icon: Some("fa-code".to_owned()),
        ..Header::new("All Lint")
    }
    .render(&mut resources);
    let body =
        crate::phui::views::two_column_with_footer(&mut resources, &[], "", "", &header, &footer);
    let diffusion = &super::search::DIFFUSION;
    let page = page::Page {
        title: "Lint".to_owned(),
        application: diffusion,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: diffusion.name.to_owned(),
                href: Some("/diffusion/".to_owned()),
                icon: Some(diffusion.icon.to_owned()),
            },
            Crumb {
                name: "All Lint".to_owned(),
                href: None,
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: None,
        application_menu: Vec::new(),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, state.config(), &page, &body, headers)?;
    Ok(page::html_response(
        state.config(),
        headers,
        state.now(),
        html,
    ))
}

/// `GET /diffusion/lint/`: the codes of the viewer's lint messages, most
/// frequent first (`loadLintCodes()`).
pub(crate) async fn lint<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    headers: HeaderMap,
    uri: Uri,
) -> Result<axum::response::Response, PageError> {
    viewer.require_application(&*state, APPLICATION).await?;
    if uri.query().is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("lint of another owner or code"));
    }
    let state = state.as_ref();
    let database = state.database();
    let sql = format!(
        "SELECT branchID, code, MAX(severity) AS maxSeverity, MAX(name) AS maxName, \
         MAX(description) AS maxDescription, COUNT(DISTINCT path) AS files, COUNT(*) AS n \
         FROM {} WHERE 1 = 1 AND authorPHID IN (?) GROUP BY branchID, code ORDER BY n DESC",
        database.table("repository", "repository_lintmessage")
    );
    let codes = phab_db::sqlx::query(&sql)
        .bind(viewer.user.phid.as_str())
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let branches = branch_repositories(state, &codes).await?;
    let mut repository_ids: Vec<i64> = branches.values().copied().collect();
    repository_ids.sort_unstable();
    repository_ids.dedup();
    let repositories = visible_repositories(state, &viewer, &repository_ids).await?;
    let mut table_rows = Vec::new();
    for row in &codes {
        let Some(repository) = branches
            .get(&rows::int(row, "branchID")?)
            .and_then(|id| repositories.get(id))
        else {
            continue;
        };
        let code = rows::text(row, "code")?;
        let severity = severity_name(&rows::text(row, "maxSeverity")?)
            .ok_or(PageError::Fallback("an unknown lint severity"))?;
        table_rows.push(vec![
            format!(
                "<a href=\"{}\">{}</a>",
                escape(&lint_uri(repository, "lint", Some(&code))),
                rows::int(row, "n")?
            ),
            format!(
                "<a href=\"{}\">{}</a>",
                escape(&lint_uri(repository, "browse", Some(&code))),
                rows::int(row, "files")?
            ),
            format!(
                "<a href=\"{}\">{}</a>",
                escape(&lint_uri(repository, "lint", None)),
                escape(&repository.display_name())
            ),
            severity.to_owned(),
            escape(&code),
            escape(&rows::text(row, "maxName")?),
            escape(&rows::text(row, "maxDescription")?),
        ]);
    }
    if style == Style::Phabricator {
        return phabricator_lint(state, &viewer, &headers, table_rows).await;
    }
    let scope = Scope::new(state, &viewer);
    let owner =
        harbormaster::load_handles(state, &scope, std::slice::from_ref(&viewer.user.phid)).await?;
    let owner_html = harbormaster::handle(&owner, &viewer.user.phid).short_link_html();
    Ok(PageBuilder::new("All Lint")
        .title("Lint")
        .icon("fa-code")
        .section(Section::untitled(Body::Html(format!(
            "<p>Owner: {owner_html}</p>"
        ))))
        .section(Section::new(
            "Lint",
            Body::Table(Table {
                headers: vec![
                    "Problems",
                    "Files",
                    "Repository",
                    "Severity",
                    "Code",
                    "Name",
                    "Example",
                ],
                rows: table_rows,
                empty: "No data available.".to_owned(),
            }),
        ))
        .build(state, &viewer, &uri)
        .into_response())
}

/// The lint commit of the page's branch, and the lint codes of its path
/// (`loadLintCodes()` with a `DiffusionRequest`).
async fn branch_lint_codes<S: WebState>(
    state: &S,
    context: &super::Context,
) -> Result<(String, Vec<phab_db::sqlx::mysql::MySqlRow>), PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id, lintCommit FROM {} WHERE repositoryID = ? AND name = ?",
        database.table("repository", "repository_branch")
    );
    let branch = phab_db::sqlx::query(&sql)
        .bind(context.repository.id)
        .bind(&context.branch)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .ok_or(PageError::Fallback("a branch without lint"))?;
    let lint_commit = rows::opt_text(&branch, "lintCommit")?
        .filter(|commit| !commit.is_empty())
        .ok_or(PageError::Fallback("a branch without a lint commit"))?;
    let mut conditions = vec!["branchID = ?".to_owned()];
    let mut values = vec![rows::int(&branch, "id")?.to_string()];
    if !context.path.is_empty() {
        let path = format!("/{}", context.path);
        if path.ends_with('/') {
            conditions.push("path LIKE ?".to_owned());
            values.push(format!("{}%", phab_db::like_escape(&path)));
        } else {
            conditions.push("path = ?".to_owned());
            values.push(path);
        }
    }
    let sql = format!(
        "SELECT branchID, code, MAX(severity) AS maxSeverity, MAX(name) AS maxName, \
         MAX(description) AS maxDescription, COUNT(DISTINCT path) AS files, COUNT(*) AS n \
         FROM {} WHERE {} GROUP BY branchID, code ORDER BY n DESC",
        database.table("repository", "repository_lintmessage"),
        conditions.join(" AND ")
    );
    let codes = phab_db::bind_all(phab_db::sqlx::query(&sql), values)
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    Ok((lint_commit, codes))
}

/// `<repository>/lint/<blob>` in the Phabricator style:
/// `DiffusionLintController` formats its header with `pht('Lint: %s')`
/// of `renderPathLinks()`, an array: PHP's `RuntimeException` ("Array to
/// string conversion"), after `loadLintCodes()`. Rust raises it when the
/// branch has no lint codes at the path (no branch row, or no messages),
/// which the controller reads without failing on the way; codes, whose
/// severities PHP names (and may throw on), stay PHP's.
pub(crate) async fn phabricator_repository_lint<S: WebState>(
    state: &S,
    context: &super::Context,
    query: Option<&str>,
) -> Result<Response, PageError> {
    for (key, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        match key.as_ref() {
            "lint" if value.is_empty() => {}
            "lint" => return Err(PageError::Fallback("the details of a lint code")),
            _ => return Err(PageError::Fallback("a query string the pages don't read")),
        }
    }
    let database = state.database();
    let sql = format!(
        "SELECT id FROM {} WHERE repositoryID = ? AND name = ?",
        database.table("repository", "repository_branch")
    );
    let branch = phab_db::sqlx::query(&sql)
        .bind(context.repository.id)
        .bind(&context.branch)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    if let Some(branch) = branch {
        let mut conditions = vec!["branchID = ?".to_owned()];
        let mut values = vec![rows::int(&branch, "id")?.to_string()];
        if !context.path.is_empty() {
            let path = format!("/{}", context.path);
            if path.ends_with('/') {
                conditions.push("path LIKE ?".to_owned());
                values.push(format!("{}%", phab_db::like_escape(&path)));
            } else {
                conditions.push("path = ?".to_owned());
                values.push(path);
            }
        }
        let sql = format!(
            "SELECT 1 FROM {} WHERE {} LIMIT 1",
            database.table("repository", "repository_lintmessage"),
            conditions.join(" AND ")
        );
        let any = phab_db::bind_all(phab_db::sqlx::query(&sql), values)
            .fetch_optional(database.pool())
            .await
            .map_err(phab_db::DbError::from)?;
        if any.is_some() {
            return Err(PageError::Fallback("lint codes of a branch"));
        }
    }
    let mut controller =
        crate::error_pages::Controller::new(&super::dialogs::DIFFUSION_DIALOG, "/diffusion/");
    controller.required = super::CONTEXT_RESOURCES;
    Err(crate::error_pages::Unhandled::raised(
        "RuntimeException",
        "Array to string conversion",
        controller,
    ))
}

/// `GET <repository>/lint/<blob>`: the codes of the lint messages of the
/// page's branch and path, most frequent first (`loadLintCodes()` with a
/// `DiffusionRequest`). The details of a code (`?lint=<code>`) and
/// branches without lint (PHP fails on them) are PHP's.
pub(crate) async fn repository_lint<S: WebState>(
    state: &S,
    viewer: &WebUser,
    context: super::Context,
    query: Option<&str>,
) -> Result<Response, PageError> {
    for (key, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        match key.as_ref() {
            "lint" if value.is_empty() => {}
            "lint" => return Err(PageError::Fallback("the details of a lint code")),
            _ => return Err(PageError::Fallback("a query string the pages don't read")),
        }
    }
    let (lint_commit, codes) = branch_lint_codes(state, &context).await?;
    let with_lint = |action: &str, code: &str| {
        let base = context.uri(action, super::Link::default());
        format!(
            "{base}?{}",
            form_urlencoded::Serializer::new(String::new())
                .append_pair("lint", code)
                .finish()
        )
    };
    let mut total = 0;
    let mut table_rows = Vec::new();
    for row in &codes {
        let code = rows::text(row, "code")?;
        let count = rows::int(row, "n")?;
        total += count;
        let severity = severity_name(&rows::text(row, "maxSeverity")?)
            .ok_or(PageError::Fallback("an unknown lint severity"))?;
        table_rows.push(vec![
            format!(
                "<a href=\"{}\">{count}</a>",
                escape(&with_lint("lint", &code))
            ),
            format!(
                "<a href=\"{}\">{}</a>",
                escape(&with_lint("browse", &code)),
                rows::int(row, "files")?
            ),
            severity.to_owned(),
            escape(&code),
            escape(&rows::text(row, "maxName")?),
            escape(&rows::text(row, "maxDescription")?),
        ]);
    }
    let repository = &context.repository;
    let properties = vec![
        Property::html(
            "Lint Commit",
            format!(
                "<a href=\"{}\">{}</a>",
                escape(&repository.commit_uri(&lint_commit)),
                escape(&repository.format_commit_name(&lint_commit))
            ),
        ),
        Property::text("Total Messages", &crate::system::thousands(total)),
    ];
    let page = PageBuilder::new("Lint")
        .title(context.title("Lint"))
        .icon("fa-code")
        .section(Section::untitled(Body::Html(format!(
            "<p>Lint: {}</p>",
            context.path_links_html("lint")
        ))))
        .section(Section::untitled(Body::Properties(properties)))
        .section(Section::new(
            "Lint",
            Body::Table(Table {
                headers: vec!["Problems", "Files", "Severity", "Code", "Name", "Example"],
                rows: table_rows,
                empty: "No data available.".to_owned(),
            }),
        ))
        .side(Link::new("View As List", with_lint("lint", "")).icon("fa-list"))
        .side(
            Link::new(
                "View History",
                context.uri("history", super::Link::default()),
            )
            .icon("fa-clock-o"),
        )
        .side(
            Link::new(
                "Browse Content",
                context.uri("browse", super::Link::default()),
            )
            .icon("fa-files-o"),
        );
    let current = context.current.parse().unwrap_or_default();
    Ok(page.build(state, viewer, &current).into_response())
}

/// "Unresolvable External" in the Phabricator style: the warning that no
/// commit has the hash, under the "External" crumb.
async fn phabricator_unknown_external<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    id: &str,
) -> Result<Response, PageError> {
    use crate::phui::page::{self, Chrome};
    use crate::phui::views::Crumb;

    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = crate::phui::Resources::new(0);
    let body = format!(
        "<p>{}</p>",
        crate::diff_html::escape(&format!(
            "This external (\"{id}\") does not appear in any tracked repository. It may exist \
             in an untracked repository that Diffusion does not know about."
        ))
    );
    let content = crate::phui::layout::info_view_icon(
        &mut resources,
        "warning",
        Some("Unknown External"),
        Some(&body),
    );
    let diffusion = &super::search::DIFFUSION;
    let page = page::Page {
        title: "Unresolvable External".to_owned(),
        application: diffusion,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: diffusion.name.to_owned(),
                href: Some("/diffusion/".to_owned()),
                icon: Some(diffusion.icon.to_owned()),
            },
            Crumb {
                name: "External".to_owned(),
                href: None,
                icon: None,
            },
        ],
        crumbs_border: false,
        nav: None,
        application_menu: Vec::new(),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, state.config(), &page, &content, headers)?;
    Ok(page::html_response(
        state.config(),
        headers,
        state.now(),
        html,
    ))
}

/// `GET /diffusion/external/`: the commit with the hash `id`, as a
/// redirect to its browse page, or the commits sharing it.
#[expect(
    clippy::too_many_lines,
    reason = "PHP's controller reads the request, loads the commits and answers in one method"
)]
pub(crate) async fn external<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    viewer.require_application(&*state, APPLICATION).await?;
    let state = state.as_ref();
    let mut id = String::new();
    for (key, value) in form_urlencoded::parse(query.as_deref().unwrap_or("").as_bytes()) {
        match key.as_ref() {
            "id" => id = value.into_owned(),
            "uri" if value.is_empty() => {}
            "uri" => return Err(PageError::Fallback("an external with a repository URI")),
            _ => return Err(PageError::Fallback("a query string")),
        }
    }
    let database = state.database();
    let sql = format!(
        "SELECT repositoryID, commitIdentifier, summary FROM {} WHERE commitIdentifier = ? \
         ORDER BY id",
        database.table("repository", "repository_commit")
    );
    let commits = phab_db::sqlx::query(&sql)
        .bind(&id)
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let mut ids: Vec<i64> = commits
        .iter()
        .map(|row| rows::int(row, "repositoryID"))
        .collect::<Result<_, _>>()?;
    ids.sort_unstable();
    ids.dedup();
    let repositories = visible_repositories(state, &viewer, &ids).await?;
    // PHP indexes the repositories the viewer sees by ID, and fails on the
    // first commit of another (`$repositories[$id]`: the warning its error
    // handler throws). The order of `loadAllWhere()`'s rows is MySQL's:
    // only when every such commit is of the same repository is the
    // message known.
    let mut hidden: Vec<i64> = ids
        .iter()
        .copied()
        .filter(|id| !repositories.contains_key(id))
        .collect();
    hidden.dedup();
    match hidden.as_slice() {
        [] => {}
        [id] => {
            // A page's controller raised it (a `GET`: no token to check),
            // which PHP shows visitors as users.
            let mut response = crate::error_pages::Unhandled::raised(
                "RuntimeException",
                &format!("Undefined array key {id}"),
                crate::error_pages::Controller::new(
                    &super::dialogs::DIFFUSION_DIALOG,
                    "/diffusion/",
                ),
            )
            .into_response();
            response
                .extensions_mut()
                .insert(crate::error_pages::RaisedOnPage);
            return crate::error_pages::shown_to_visitors(Ok(response));
        }
        _ => {
            return Err(PageError::Fallback(
                "commits of several repositories the viewer can't see",
            ));
        }
    }
    let mut found = Vec::new();
    for row in &commits {
        let repository =
            repositories
                .get(&rows::int(row, "repositoryID")?)
                .ok_or(PageError::Fallback(
                    "a commit of a repository the viewer can't see",
                ))?;
        let identifier = rows::text(row, "commitIdentifier")?;
        let branch = repository.default_branch().unwrap_or_default();
        let browse = uri::generate(
            repository,
            "browse",
            Target {
                branch: &branch,
                commit: &identifier,
                ..Target::default()
            },
        );
        found.push((
            browse,
            repository.commit_uri(&identifier),
            rows::text(row, "summary")?,
        ));
    }
    if style == Style::Phabricator {
        return match found.as_slice() {
            [] => phabricator_unknown_external(state, &viewer, &headers, &id).await,
            [(browse, ..)] => Ok(super::redirect(state.config(), browse)),
            _ => Err(PageError::Fallback("an external matching several commits")),
        };
    }
    let page = PageBuilder::new("Unresolvable External");
    let page = match found.as_slice() {
        [] => page.section(Section::new(
            "Unknown External",
            Body::Notice(format!(
                "This external (\"{id}\") does not appear in any tracked repository. It may \
                 exist in an untracked repository that Diffusion does not know about."
            )),
        )),
        [(browse, ..)] => return Ok(super::redirect(state.config(), browse)),
        _ => page
            .section(Section::untitled(Body::Notice(
                "This external reference matches multiple known commits.".to_owned(),
            )))
            .section(Section::new(
                "Multiple Matching Commits",
                Body::Table(Table {
                    headers: vec!["Commit", "Description"],
                    rows: found
                        .iter()
                        .map(|(browse, name, summary)| {
                            vec![
                                format!("<a href=\"{}\">{}</a>", escape(browse), escape(name)),
                                escape(summary),
                            ]
                        })
                        .collect(),
                    empty: String::new(),
                }),
            )),
    };
    Ok(page.build(state, &viewer, &uri).into_response())
}
