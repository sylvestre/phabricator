//! The panels of a dashboard (`/dashboard/adjust/{add|remove|move}/`,
//! `PhabricatorDashboardAdjustController`): adding a panel to a column,
//! removing one and moving one, each a `panels` transaction of the Rust
//! dashboard editor with a web content source, whose value is the panel
//! list `PhabricatorDashboardPanelRefList::toDictionary()` makes.
//!
//! The add and remove dialogs post PHP's fields (`contextPHID`,
//! `panelKey`, `columnKey` and the add dialog's `panelPHIDs[]`), so the
//! replay of a post Rust leaves to PHP is PHP's. The move is the Ajax
//! request of the dashboard's drag and drop: any request with a valid CSRF
//! token (`validateCSRF()`), answered with an empty Ajax response. The
//! arrange mode opens the dialogs with `JX.Workflow`: both dialogs (the
//! add dialog with PHP's panel tokenizer, [`panel_chooser`]) and both posts
//! are answered with PHP's JSON ([`super::dialogs`]), and the dialogs are
//! PHP's pages in the Phabricator style.
//!
//! Left to PHP (`421`, before writing): dashboards the viewer can see but
//! not edit (PHP's policy exception), workflow requests which end in a 404, invalid
//! CSRF tokens, Quicksand requests, the add dialog's errors (no panel, a
//! panel the viewer can't see), moves without a panel or a column (which
//! PHP fails on), and every edit the editor leaves to PHP. Edits without
//! effect are saved all the same, as PHP's editor continues on no effect.
//!
//! The modern add dialog has no tokenizer: a panel monogram typed in its
//! `rust.panel` input shows the dialog again with that panel chosen.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Router, routing};
use phab_app_dashboard::edit::{Change, Target};
use phab_app_dashboard::storage::{self, Dashboard, Panel, PanelRef};
use phab_core::Phid;
use serde_json::{Value, json};

use super::dialogs;
use super::edit::{apply, visible};
use super::lists::parse_panel_monogram;
use crate::diff_html::escape;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::views::Dialog;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::{project_edit, workflow};

/// The form of PHP's dialogs choosing a panel (`appendForm()`): the
/// instructions (the add dialog's, which marks the tokenizer "Required"),
/// then the tokenizer of one panel (`PhabricatorDashboardPanelDatasource`)
/// named `field`.
pub(super) fn panel_chooser(
    viewer: &WebUser,
    field: &str,
    instructions: Option<&str>,
) -> crate::phui::views::LazyHtml {
    panel_chooser_marked(viewer, field, instructions, None)
}

/// [`panel_chooser()`], the tokenizer marked with `error` (`setError()`
/// of a string) instead of "Required".
pub(super) fn panel_chooser_marked(
    viewer: &WebUser,
    field: &str,
    instructions: Option<&str>,
    error: Option<&str>,
) -> crate::phui::views::LazyHtml {
    use crate::phui::form::Control;

    let user_name = viewer.user.user_name.clone();
    let tokenizer = Control::EditTokenizer {
        label: "Panel".to_owned(),
        name: field.to_owned(),
        datasource: "PhabricatorDashboardPanelDatasource".to_owned(),
        placeholder: "Type a panel name...".to_owned(),
        tokens: Vec::new(),
        limit: Some(1),
        initial: Vec::new(),
    };
    let controls = match instructions {
        Some(text) => vec![
            Control::Instructions(format!("<p>{}</p>", escape(text))),
            match error {
                Some(error) => Control::Error(Box::new(tokenizer), error.to_owned()),
                None => Control::Required(Box::new(tokenizer)),
            },
        ],
        None => vec![tokenizer],
    };
    let remarkup = instructions.is_some();
    crate::phui::views::LazyHtml(Arc::new(move |resources| {
        if remarkup {
            // `PHUIRemarkupView` of the instructions.
            resources.require("phabricator-remarkup-css");
        }
        crate::phui::form::layout_view(resources, &user_name, &controls)
    }))
}

/// The dialog choosing a panel, as a page.
#[derive(Template)]
#[template(path = "dashboard_panel_choose.html")]
pub(crate) struct ChoosePage {
    shell: Shell,
    title: &'static str,
    error: Option<String>,
    paragraphs: Vec<&'static str>,
    action: String,
    hidden: Vec<(&'static str, String)>,
    /// The tokenizer's name: `panelPHIDs` or `panelPHID`.
    field: &'static str,
    /// The chosen panel: its PHID and name.
    chosen: Option<(String, String)>,
    typed: String,
    submit: &'static str,
    cancel: String,
}

/// What a panel dialog shows: its title, paragraphs, tokenizer name and
/// submit button.
pub(super) struct Chooser {
    pub(super) title: &'static str,
    pub(super) paragraphs: Vec<&'static str>,
    pub(super) field: &'static str,
    pub(super) submit: &'static str,
}

/// The panel `phid`, if the viewer sees it.
async fn visible_panel<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &str,
) -> Result<Option<Panel>, PageError> {
    let panels = storage::load_panels(state.database(), &[Phid::new(phid)]).await?;
    Ok(visible(state, viewer, panels)
        .await?
        .map(|(panel, _)| panel))
}

/// The dialog choosing a panel: with `rust.panel` typed, the panel it
/// names is chosen.
pub(super) async fn choose_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (request, chooser): (&LoginRequest, Chooser),
    hidden: Vec<(&'static str, String)>,
    cancel: String,
) -> Result<Response, PageError> {
    let posted = request
        .array(chooser.field)
        .into_iter()
        .map(|(_, value)| value)
        .next();
    let mut chosen = match posted {
        Some(phid) => visible_panel(state, viewer, &phid)
            .await?
            .map(|panel| (phid, format!("{} {}", panel.monogram(), panel.name))),
        None => None,
    };
    let typed = request.str("rust.panel").unwrap_or_default().trim();
    let mut error = None;
    if !typed.is_empty() {
        let found = match parse_panel_monogram(typed) {
            Some(id) => {
                let panels = storage::load_panels_by_ids(state.database(), &[id]).await?;
                visible(state, viewer, panels)
                    .await?
                    .map(|(panel, _)| panel)
            }
            None => None,
        };
        match found {
            Some(panel) => {
                chosen = Some((
                    panel.phid.to_string(),
                    format!("{} {}", panel.monogram(), panel.name),
                ));
            }
            None => error = Some(format!("{typed} is not a panel you can see.")),
        }
    }
    let path = request
        .uri
        .path_and_query()
        .map_or("/", |path| path.as_str());
    Ok(Page(ChoosePage {
        shell: Shell::for_user(state.config(), viewer, chooser.title, path),
        title: chooser.title,
        typed: if error.is_some() {
            typed.to_owned()
        } else {
            String::new()
        },
        error,
        paragraphs: chooser.paragraphs,
        action: request.uri.path().to_owned(),
        hidden,
        field: chooser.field,
        chosen,
        submit: chooser.submit,
        cancel,
    })
    .into_response())
}

/// The posted panel of an add dialog (`head(getArr())`), if the viewer
/// sees it; PHP shows its errors otherwise.
pub(super) async fn posted_panel<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    field: &str,
) -> Result<Panel, PageError> {
    let phid = posted_panel_phid(request, field)
        .ok_or(PageError::Fallback("add dialogs without a panel"))?;
    visible_panel(state, viewer, &phid)
        .await?
        .ok_or(PageError::Fallback("panels the viewer can't see"))
}

/// The posted panel PHID of an add dialog (`head(getArr())`), when it is
/// truthy.
pub(super) fn posted_panel_phid(request: &LoginRequest, field: &str) -> Option<String> {
    request
        .array(field)
        .into_iter()
        .map(|(_, value)| value)
        .next()
        .filter(|phid| phab_core::php::is_truthy_str(phid))
}

/// A panel placed on the dashboard, with its column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Placed {
    pub(super) panel_phid: String,
    pub(super) panel_key: String,
    pub(super) column_key: &'static str,
}

/// `getPanelRefs()`, in the order of the configuration.
pub(super) fn panel_refs(dashboard: &Dashboard) -> Vec<Placed> {
    let columns = dashboard.columns();
    let mut placed: Vec<Placed> = Vec::new();
    // Refs are kept in the order of the configuration, not of the columns.
    let configured: Vec<&str> = dashboard
        .layout_config
        .get("panels")
        .map(|panels| match panels {
            Value::Array(list) => list.iter().collect::<Vec<_>>(),
            Value::Object(map) => map.values().collect(),
            _ => Vec::new(),
        })
        .unwrap_or_default()
        .into_iter()
        .filter_map(|panel| panel.get("panelKey").and_then(Value::as_str))
        .collect();
    let find = |key: &str| {
        columns.iter().find_map(|column| {
            column
                .panels
                .iter()
                .find(|panel: &&PanelRef| panel.panel_key == key)
                .map(|panel| (column.key, panel))
        })
    };
    for key in configured {
        if placed.iter().any(|known| known.panel_key == key) {
            continue;
        }
        if let Some((column_key, panel)) = find(key) {
            placed.push(Placed {
                panel_phid: panel.panel_phid.to_string(),
                panel_key: panel.panel_key.clone(),
                column_key,
            });
        }
    }
    placed
}

/// `toDictionary()`.
pub(super) fn to_dictionary(refs: &[Placed]) -> Value {
    Value::Array(
        refs.iter()
            .map(|placed| {
                json!({
                    "panelKey": placed.panel_key,
                    "panelPHID": placed.panel_phid,
                    "columnKey": placed.column_key,
                })
            })
            .collect(),
    )
}

/// `movePanelRef()`: the target in `column`, after `after` or first.
fn move_ref(
    refs: &[Placed],
    target: &Placed,
    column: &'static str,
    after: Option<&str>,
) -> Vec<Placed> {
    let target = Placed {
        column_key: column,
        ..target.clone()
    };
    let mut results = Vec::new();
    if after.is_none() {
        results.push(target.clone());
    }
    for placed in refs {
        if placed.panel_key == target.panel_key {
            continue;
        }
        results.push(placed.clone());
        if after == Some(placed.panel_key.as_str()) {
            results.push(target.clone());
        }
    }
    results
}

/// The dashboard of `contextPHID`, which the viewer must see and edit.
async fn context_dashboard<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<Dashboard, PageError> {
    let phid = request.str("contextPHID").unwrap_or_default();
    let dashboards = if phid.is_empty() {
        Vec::new()
    } else {
        storage::load_dashboards(state.database(), &[Phid::new(phid)]).await?
    };
    match visible(state, viewer, dashboards).await? {
        Some((dashboard, true)) => Ok(dashboard),
        Some((_, false)) => Err(PageError::Fallback("dashboards the viewer can't edit")),
        None => Err(PageError::NotFound),
    }
}

/// `validateCSRF()`: the token of the request or of its header.
pub(super) fn has_valid_csrf<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<bool, PageError> {
    let token = request
        .str("__csrf__")
        .or_else(|| request.header(axum::http::HeaderName::from_static("x-phabricator-csrf")))
        .unwrap_or_default();
    viewer.is_valid_csrf_token(token, state.now())
}

/// What a request selects: a panel, a column and a panel to follow.
type Selection<'a> = (Option<Placed>, Option<&'static str>, Option<&'a str>);

/// The panel (`panelKey`), column (`columnKey`) and panel to move after
/// (`afterKey`) of the request: PHP answers 404 for those the dashboard
/// doesn't have.
fn selection<'a>(
    request: &'a LoginRequest,
    refs: &[Placed],
    columns: &[&'static str],
) -> Result<Selection<'a>, PageError> {
    let nonempty = |name: &str| request.str(name).filter(|value| !value.is_empty());
    let panel_ref = match nonempty("panelKey") {
        Some(key) => Some(
            refs.iter()
                .find(|placed| placed.panel_key == key)
                .ok_or(PageError::NotFound)?
                .clone(),
        ),
        None => None,
    };
    let column_key = match nonempty("columnKey") {
        Some(key) => Some(
            *columns
                .iter()
                .find(|column| **column == key)
                .ok_or(PageError::NotFound)?,
        ),
        None => None,
    };
    let after_key = nonempty("afterKey");
    if after_key.is_some_and(|key| !refs.iter().any(|placed| placed.panel_key == key)) {
        return Err(PageError::NotFound);
    }
    Ok((panel_ref, column_key, after_key))
}

/// The handle name of panel `phid` (`getFullName()`): its monogram and
/// name, or the names of the handles of panels the viewer can't see and
/// of those which don't exist.
async fn panel_handle_name<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &str,
) -> Result<String, PageError> {
    let panels = storage::load_panels(state.database(), &[Phid::new(phid)]).await?;
    if panels.is_empty() {
        return Ok("Unknown Object (Panel)".to_owned());
    }
    Ok(match visible(state, viewer, panels).await? {
        Some((panel, _)) => format!("{} {}", panel.monogram(), panel.name),
        None => "Restricted Panel".to_owned(),
    })
}

/// `GET|POST /dashboard/adjust/{op}/`.
pub(crate) async fn adjust<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(op): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let request = LoginRequest::new(method, uri, headers, &body);
    let result = adjust_as(state.as_ref(), &viewer, &op, &request).await;
    crate::project_edit_page::workflow_result(&request, result)
}

/// [`adjust()`] once the request is read.
#[expect(
    clippy::too_many_lines,
    reason = "PHP's controller, whose three operations share their checks"
)]
async fn adjust_as<S: WebState>(
    state: &S,
    viewer: &WebUser,
    op: &str,
    request: &LoginRequest,
) -> Result<Response, PageError> {
    let uri = &request.uri;
    let dashboard = context_dashboard(state, viewer, request).await?;
    let done = dashboard.uri();
    let refs = panel_refs(&dashboard);
    let columns: Vec<&'static str> = dashboard
        .columns()
        .iter()
        .map(|column| column.key)
        .collect();
    let (panel_ref, column_key, after_key) = selection(request, &refs, &columns)?;
    // `newEditDialog()`'s hidden inputs.
    let hidden = vec![
        ("contextPHID", dashboard.phid.to_string()),
        (
            "panelKey",
            panel_ref
                .as_ref()
                .map(|placed| placed.panel_key.clone())
                .unwrap_or_default(),
        ),
        ("columnKey", column_key.unwrap_or_default().to_owned()),
    ];
    let id = dashboard.id;
    match op {
        "add" => {
            let typed = request
                .str("rust.panel")
                .is_some_and(|typed| !typed.trim().is_empty());
            if typed && workflow::is_workflow(request) {
                return Err(PageError::Fallback("workflow posts with Rust's own input"));
            }
            let posting = !typed && dialogs::is_form_post(state, viewer, request).await?;
            // `handleAddRequest()`'s error when no panel is posted: the
            // dialog again, its tokenizer marked "Required".
            let missing = posting && posted_panel_phid(request, "panelPHIDs").is_none();
            if missing && !dialogs::is_php_markup(request) {
                return Err(PageError::Fallback("add dialogs without a panel"));
            }
            if posting && !missing {
                let panel = posted_panel(state, viewer, request, "panelPHIDs").await?;
                let mut refs = refs;
                refs.push(Placed {
                    panel_phid: panel.phid.to_string(),
                    panel_key: phab_core::random::random_characters(8),
                    column_key: column_key.unwrap_or(columns[0]),
                });
                let change = Change::DashboardPanels(to_dictionary(&refs));
                apply(state, viewer, (Target::Dashboard, id), change).await?;
                return dialogs::redirect(state, viewer, request, &done).await;
            }
            if dialogs::is_php_markup(request) {
                let dialog = Dialog {
                    hidden: vec![
                        dialogs::hidden("contextPHID", Some(dashboard.phid.as_str())),
                        dialogs::hidden("panelKey", None),
                        dialogs::hidden("columnKey", column_key),
                    ],
                    width_form: true,
                    children: Some(panel_chooser_marked(
                        viewer,
                        "panelPHIDs",
                        Some("Choose a panel to add to this dashboard:"),
                        missing.then_some("Required"),
                    )),
                    errors: if missing {
                        vec!["You must choose a panel to add to the dashboard.".to_owned()]
                    } else {
                        Vec::new()
                    },
                    submit: Some("Add Panel".to_owned()),
                    ..dialogs::new_dialog(request, "Add Panel", done.clone())
                };
                return dialogs::answer(state, viewer, request, &dialog, || {
                    crate::fallback_response("the dialog choosing a panel")
                })
                .await;
            }
            let chooser = Chooser {
                title: "Add Panel",
                paragraphs: vec!["Choose a panel to add to this dashboard:"],
                field: "panelPHIDs",
                submit: "Add Panel",
            };
            choose_dialog(state, viewer, (request, chooser), hidden, done).await
        }
        "remove" => {
            let target = panel_ref.ok_or(PageError::NotFound)?;
            if dialogs::is_form_post(state, viewer, request).await? {
                let refs: Vec<Placed> = refs
                    .into_iter()
                    .filter(|placed| placed.panel_key != target.panel_key)
                    .collect();
                let change = Change::DashboardPanels(to_dictionary(&refs));
                apply(state, viewer, (Target::Dashboard, id), change).await?;
                return dialogs::redirect(state, viewer, request, &done).await;
            }
            let name = panel_handle_name(state, viewer, &target.panel_phid).await?;
            let strong = |text: &str| format!("<strong>{}</strong>", escape(text));
            let dialog = Dialog {
                hidden: vec![
                    dialogs::hidden("contextPHID", Some(dashboard.phid.as_str())),
                    dialogs::hidden("panelKey", Some(&target.panel_key)),
                    dialogs::hidden("columnKey", column_key),
                ],
                paragraphs: vec![format!(
                    "Remove panel {} from dashboard {}?",
                    strong(&name),
                    strong(&dashboard.name)
                )],
                submit: Some("Remove Panel".to_owned()),
                ..dialogs::new_dialog(request, "Remove Dashboard Panel", done.clone())
            };
            dialogs::answer(state, viewer, request, &dialog, || {
                let paragraph = format!("Remove panel {name} from dashboard {}?", dashboard.name);
                project_edit::dialog_page(
                    state,
                    viewer,
                    uri,
                    (
                        "Remove Dashboard Panel",
                        vec![paragraph],
                        Some("Remove Panel"),
                    ),
                    hidden,
                    done,
                )
                .into_response()
            })
            .await
        }
        "move" => {
            if !has_valid_csrf(state, viewer, request)? {
                return Err(PageError::Fallback("invalid CSRF tokens"));
            }
            let target = panel_ref.ok_or(PageError::Fallback("moves without a panel"))?;
            let column = column_key.ok_or(PageError::Fallback("moves without a column"))?;
            let moved = move_ref(&refs, &target, column, after_key);
            let change = Change::DashboardPanels(to_dictionary(&moved));
            apply(state, viewer, (Target::Dashboard, id), change).await?;
            Ok(crate::diffusion::ajax_response(&json!([])))
        }
        _ => Err(PageError::NotFound),
    }
}

/// PHP's routes of the panel adjustments.
pub(crate) fn routes<S: WebState>() -> Router<Arc<S>> {
    Router::new().route(
        "/dashboard/adjust/{op}/",
        routing::get(adjust::<S>).post(adjust::<S>),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placed(key: &str, column: &'static str) -> Placed {
        Placed {
            panel_phid: format!("PHID-DSHP-{key}"),
            panel_key: key.to_owned(),
            column_key: column,
        }
    }

    #[test]
    fn moves_panels_like_php() {
        let refs = vec![
            placed("a", "left"),
            placed("b", "left"),
            placed("c", "right"),
        ];
        let keys = |refs: Vec<Placed>| {
            refs.into_iter()
                .map(|placed| format!("{}:{}", placed.panel_key, placed.column_key))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            keys(move_ref(&refs, &refs[0], "right", Some("c"))),
            ["b:left", "c:right", "a:right"]
        );
        assert_eq!(
            keys(move_ref(&refs, &refs[2], "left", None)),
            ["c:left", "a:left", "b:left"]
        );
        // After itself: PHP drops it.
        assert_eq!(
            keys(move_ref(&refs, &refs[1], "left", Some("b"))),
            ["a:left", "c:right"]
        );
    }
}
