//! `/herald/disable/<id>/<action>/` (`HeraldDisableController`), whose
//! post runs the Rust rule editor ([`phab_app_herald::editor`]); the
//! curtain opens and posts it as a workflow ([`crate::workflow`]).

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_herald::editor::{Change, Target};

use super::APPLICATION;
use super::rule::{can_edit, hidden_rule_error, visible_rules};
use super::search::HERALD_DIALOG;
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::Scope;
use crate::login::request::LoginRequest;
use crate::phui::views::{Crumb, Dialog, LazyHtml};
use crate::project_edit::DialogPage;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::viewer::{UsersOnly, WebUser};
use crate::{web_edit, workflow};

/// `GET|POST /herald/disable/{id}/{action}/`: "Really disable this
/// rule?", or enable it for any other action; the post disables or enables
/// it and goes back to the rule (`setContinueOnNoEffect(true)`: a post
/// without effect saves the rule all the same).
pub(crate) async fn disable<S: WebState>(
    State(state): State<Arc<S>>,
    UsersOnly(viewer): UsersOnly,
    Path((id, action)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    // `(?P<id>[1-9]\d*)/(?P<action>\w+)/`.
    let id: i64 = id
        .strip_prefix(|first: char| ('1'..='9').contains(&first))
        .filter(|rest| rest.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|_| id.parse().ok())
        .ok_or(PageError::NotFound)?;
    if action.is_empty()
        || !action
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return Err(PageError::NotFound);
    }
    viewer.require_application(&*state, APPLICATION).await?;
    let state = state.as_ref();
    let rule = phab_app_herald::web::load_rules(
        state.database(),
        &phab_app_herald::web::RuleFilter {
            ids: Some(&[id]),
            ..phab_app_herald::web::RuleFilter::default()
        },
    )
    .await?
    .pop()
    .ok_or(PageError::NotFound)?;
    let scope = Scope::new(state, &viewer);
    // `requireCapabilities()` with `executeOne()` raises the policy
    // exception, and so does the global rules capability.
    let object_rule = rule.is_object_rule();
    let rule = visible_rules(state, &scope, vec![rule])
        .await?
        .pop()
        .ok_or_else(|| hidden_rule_error(object_rule))?;
    if !can_edit(state, &scope, &rule).await? {
        return Err(super::rule::edit_rejection(state, &viewer, &rule).await);
    }
    let is_disable = action == "disable";
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    // The Rust editor writes global and personal rules: the posts about
    // object rules are PHP's, their dialogs Rust's.
    if rule.is_object_rule() && request.is_post() {
        return Err(PageError::Fallback("writes of object Herald rules"));
    }
    let is_workflow = workflow::is_workflow(&request);
    let next = format!("/{}", rule.monogram());
    if is_workflow && request.is_post() && request.exists("__form__") {
        workflow::check_post(state, &viewer, &request, true).await?;
        let change = Change::Disable(is_disable);
        super::edit::apply(state, &viewer, Target::Rule(rule.id), change).await?;
        return workflow::redirect(state, &viewer, &request, Some(&next)).await;
    }
    if request.is_post() && !is_workflow {
        web_edit::check_form_post(state, &viewer, &request)?;
        let change = Change::Disable(is_disable);
        super::edit::apply(state, &viewer, Target::Rule(rule.id), change).await?;
        return Ok(request.redirect(state.config(), &next));
    }
    let (title, body, button) = if is_disable {
        (
            "Really disable this rule?",
            "This rule will no longer activate.",
            "Disable Rule",
        )
    } else {
        (
            "Really enable this rule?",
            "This rule will become active again.",
            "Enable Rule",
        )
    };
    let dialog = Dialog {
        title: title.to_owned(),
        children: Some(LazyHtml(Arc::new(move |_| escape(body)))),
        submit: Some(button.to_owned()),
        cancel_uri: next,
        cancel_text: "Cancel".to_owned(),
        ..Dialog::default()
    };
    if is_workflow {
        return workflow::dialog(state, &viewer, &request, &dialog).await;
    }
    if crate::style::Style::from_headers(request.headers()) == crate::style::Style::Phabricator {
        if uri.query().is_some() {
            return Err(PageError::Fallback("query parameters"));
        }
        return phabricator_dialog(state, &viewer, request.headers(), &dialog).await;
    }
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(DialogPage::new(
        Shell::for_user(state.config(), &viewer, title, current),
        title,
        vec![body],
        uri.path().to_owned(),
        Some(button),
        format!("/{}", rule.monogram()),
    ))
    .into_response())
}

/// PHP's dialog as a page in the Phabricator style, under the
/// application's crumb.
pub(crate) async fn phabricator_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    dialog: &Dialog,
) -> Result<Response, PageError> {
    let crumbs = vec![Crumb {
        name: "Herald".to_owned(),
        href: Some("/herald/".to_owned()),
        icon: Some(HERALD_DIALOG.icon.to_owned()),
    }];
    crate::revision_edit_page::application_dialog_page(
        state,
        viewer,
        headers,
        dialog,
        (&HERALD_DIALOG, crumbs),
    )
    .await
}
