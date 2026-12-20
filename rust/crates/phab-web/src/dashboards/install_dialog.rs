//! The "Add Panel to Dashboard" dialog of
//! `PhabricatorDashboardQueryPanelInstallController`
//! (`/dashboard/panel/install/<engine>/[<query>/]`), in PHP's markup: the
//! panel's name (the named query's, until a post gives one) and a
//! tokenizer of one dashboard, the engine and query as hidden inputs,
//! canceling to the query's results (`getQueryResultsPageURI()`). A post
//! PHP refuses (no name, no dashboard, one the viewer can't edit) shows
//! it again with PHP's errors; nothing is written. Engines Rust doesn't
//! know, named queries it can't name and dashboards which don't exist
//! (PHP's unhandled exception) are left to PHP.

use std::sync::Arc;

use axum::response::{IntoResponse, Response};
use phab_core::Phid;

use super::dialogs;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::modern_dialog::{DialogField, ModernDialog};
use crate::phui::form::Control;
use crate::phui::views::LazyHtml;
use crate::state::WebState;
use crate::viewer::WebUser;

/// What the dialog shows: the name, its error (`true` is "Required"
/// without a message), the dashboard posted, its error, and the errors
/// above the form.
pub(super) struct Shown {
    pub(super) name: Option<String>,
    pub(super) name_error: Option<&'static str>,
    pub(super) dashboard: Option<String>,
    pub(super) dashboard_error: Option<&'static str>,
    pub(super) errors: Vec<String>,
}

/// The marker of an error which is `true` (`setError(true)`).
pub(super) const REQUIRED: &str = "";

/// The name `loadEnabledNamedQueries()` gives `query` of `engine`: a
/// saved query's, or the builtin query's unless it is disabled.
pub(super) async fn query_name<S: WebState>(
    state: &S,
    viewer: &WebUser,
    engine: &crate::search_engines::SearchEngine,
    query: &str,
) -> Result<Option<String>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT queryName, isBuiltin, isDisabled FROM {} WHERE engineClassName = ? AND \
         userPHID IN (?, 'scope.global') AND queryKey = ?",
        database.table("search", "search_namedquery")
    );
    // `queryName` is binary (`utf8mb4_bin`): bytes, which are UTF-8.
    let rows = phab_db::sqlx::query_as::<_, (Vec<u8>, bool, bool)>(&sql)
        .bind(engine.class)
        .bind(viewer.user.phid.as_str())
        .bind(query)
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let builtin = engine
        .builtin_queries(viewer.user.is_admin)
        .into_iter()
        .find(|(key, _)| *key == query)
        .map(|(_, name)| name.to_owned());
    Ok(match rows.as_slice() {
        [] => builtin,
        [(_, true, disabled)] => builtin.filter(|_| !disabled),
        [(name, false, _)] => Some(String::from_utf8_lossy(name).into_owned()),
        _ => return Err(PageError::Fallback("named queries saved twice")),
    })
}

/// The dialog of `engine` and `query`.
pub(super) async fn respond<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    (engine, query): (&str, Option<&str>),
    shown: Shown,
) -> Result<Response, PageError> {
    if crate::workflow::is_quicksand(request) {
        return Err(PageError::Fallback("a workflow request"));
    }
    let Some(found) = crate::search_engines::find(engine) else {
        return Err(PageError::Fallback("search engines Rust doesn't know"));
    };
    let cancel = format!("{}query/{}/", found.uri, query.unwrap_or_default());
    let dashboards: Vec<String> = shown.dashboard.into_iter().collect();
    if dashboards
        .iter()
        .any(|phid| Phid::new(phid).phid_type() != phab_app_dashboard::storage::DASHBOARD)
    {
        return Err(PageError::Fallback("tokens Rust can't describe"));
    }
    if !dialogs::is_php_markup(request) {
        // The modern style: the dashboard by its PHID, as the modern menu
        // item form takes it.
        let short = |error: Option<&'static str>| match error {
            Some(REQUIRED) | None => None,
            Some(message) => Some(message.to_owned()),
        };
        let name = DialogField {
            error: short(shown.name_error),
            ..DialogField::text("Name", "name", shown.name.unwrap_or_default())
        };
        let dashboard = DialogField {
            error: short(shown.dashboard_error),
            hint: Some("The dashboard's PHID (PHID-DSHB-...).".to_owned()),
            ..DialogField::text("Dashboard", "dashboardPHIDs", dashboards.join(", "))
        };
        let title = "Add Panel to Dashboard".to_owned();
        let mut hidden = vec![("engine".to_owned(), engine.to_owned())];
        if let Some(query) = query {
            hidden.push(("query".to_owned(), query.to_owned()));
        }
        let dialog = ModernDialog::new(state, viewer, &request.uri, title, cancel)
            .action(request.uri.path())
            .errors(shown.errors)
            .hidden(hidden)
            .field(name)
            .field(dashboard)
            .submit("Add Panel");
        return Ok(dialog.response());
    }
    let tokens = crate::profile_menu::dashboard_tokens(state, viewer, &dashboards).await?;
    let with_error = |control: Control, error: Option<&'static str>| match error {
        Some(REQUIRED) => Control::Required(Box::new(control)),
        Some(message) => Control::Error(Box::new(control), message.to_owned()),
        None => control,
    };
    let controls = vec![
        with_error(
            Control::Text {
                label: "Name".to_owned(),
                name: "name".to_owned(),
                value: shown.name,
                placeholder: None,
            },
            shown.name_error,
        ),
        with_error(
            Control::EditTokenizer {
                label: "Dashboard".to_owned(),
                name: "dashboardPHIDs".to_owned(),
                datasource: "PhabricatorDashboardDatasource".to_owned(),
                placeholder: "Type a dashboard name...".to_owned(),
                tokens,
                limit: Some(1),
                initial: Vec::new(),
            },
            shown.dashboard_error,
        ),
    ];
    let mut dialog = dialogs::new_dialog(request, "Add Panel to Dashboard", cancel);
    dialog.errors = shown.errors;
    dialog.width_form = true;
    dialog.hidden = vec![
        dialogs::hidden("engine", Some(engine)),
        dialogs::hidden("query", query),
    ];
    let user_name = viewer.user.user_name.clone();
    dialog.children = Some(LazyHtml(Arc::new(move |resources| {
        crate::phui::form::layout_view(resources, &user_name, &controls)
    })));
    dialog.submit = Some("Add Panel".to_owned());
    dialogs::answer(state, viewer, request, &dialog, || {
        PageError::Fallback("the dialog adding query panels").into_response()
    })
    .await
}
