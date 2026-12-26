//! The edit form of commits (`/diffusion/commit/edit/<id>/`,
//! `DiffusionCommitEditController`, the form of `DiffusionCommitEditEngine`
//! through `PhabricatorEditEngine::buildEditResponse()`), written by the
//! Rust `diffusion.commit.edit` editor with a web content source.
//!
//! PHP's form has three tokenizers: `auditors`, `projectPHIDs` and
//! `subscriberPHIDs`, with their `.initial` values (the audit actions are
//! comment actions, not form fields). Each becomes an edge transaction
//! (`PhabricatorPHIDListEditField` with `setUseEdgeTransactions()`): what
//! the post adds to and removes from its initial value. PHP's editor
//! drops those without effect (`setContinueOnNoEffect()`); Rust sends the
//! editor those which change the commit, in the order of PHP's fields, and
//! none for an edit without effect, which the editor still saves and
//! publishes. Auditors which the post both adds and removes make one
//! `{"+": ..., "-": ...}` transaction, as `DiffusionCommitAuditorsTransaction`
//! takes it (`auditors.edit`, which the editor accepts from the web only).
//! The Rust form posts the same fields, so the replay of a post Rust leaves
//! to PHP is PHP's own form post.
//!
//! Left to PHP (`421`, before writing): commits of other version control
//! systems, workflow (Ajax) requests, invalid CSRF tokens, posts which
//! aren't edit form posts, form parameters, the comment form
//! (`comment/`) and the other edit actions, changes to the tags or the
//! subscribers which both add and remove, and every edit the editor leaves to PHP (packages, projects with watchers,
//! the errors PHP shows on the form...).
//!
//! As on the revision form, the Rust form lists the tokens as checkboxes
//! and adds names typed in its own `rust.add.*` inputs: such a post shows
//! the form again with the names added, and doesn't write.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_differential::commit::{self as differential_commit, Commit};
use phab_core::Phid;
use phab_db::editor::WEB_SOURCE;
use phab_db::{edges, rows};
use serde_json::{Map, Value, json};

use super::APPLICATION;
use crate::error::PageError;
use crate::harbormaster::{self, Scope};
use crate::login::request::LoginRequest;
use crate::response::Page;
use crate::revision_edit::{self, Token, TokenField};
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;
use crate::{actions, project_edit, web_edit};

/// The edit engine (`ENGINECONST`), for the submit cookie.
const ENGINE_KEY: &str = "diffusion.commit";

/// The tokenizers of the form: their key, the Conduit edit type of their
/// transactions, their label and whether they take only projects.
const LISTS: [(&str, &str, &str, bool); 3] = [
    ("auditors", "auditors", "Auditors", false),
    ("projectPHIDs", "projects", "Tags", true),
    ("subscriberPHIDs", "subscribers", "Subscribers", false),
];

#[derive(Template)]
#[template(path = "diffusion_commit_edit.html")]
pub(crate) struct EditPage {
    shell: Shell,
    heading: String,
    action: String,
    error: Option<String>,
    lists: Vec<TokenField>,
    cancel: String,
}

/// The tokenizers' values and initial values.
type Lists = [(Vec<String>, Vec<String>); 3];

/// The commit `id`, if the viewer sees it: PHP answers 404 for the others.
async fn visible<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: &str,
) -> Result<(i64, Commit), PageError> {
    viewer.require_application(state, APPLICATION).await?;
    // `(?P<id>[0-9]\d*)`; other paths are no route of PHP's.
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(PageError::NotFound);
    }
    let id: i64 = id
        .parse()
        .map_err(|_| PageError::Fallback("unusual commit IDs"))?;
    let database = state.database();
    let sql = format!(
        "SELECT phid FROM {} WHERE id = ?",
        database.table("repository", "repository_commit")
    );
    let phid = phab_db::sqlx::query(&sql)
        .bind(id)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .map(|row| rows::text(&row, "phid"))
        .transpose()?
        .ok_or(PageError::NotFound)?;
    let phid = Phid::new(phid);
    let commit = differential_commit::load_visible_by_phids(
        database,
        state.config(),
        &viewer.user.viewer(),
        std::slice::from_ref(&phid),
        state.now(),
    )
    .await
    .map_err(project_edit::internal)?
    .remove(&phid)
    .ok_or(PageError::NotFound)?;
    Ok((id, commit))
}

/// The commit's auditors (`getAuditorPHIDsForEdit()`, the audit requests
/// in the order `needAuditRequests()` loads them), tags (oldest first, as
/// `PhabricatorProjectsEditEngineExtension` reverses the edges) and
/// subscribers, as the form starts with them.
async fn current_lists<S: WebState>(state: &S, commit: &Commit) -> Result<Lists, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT auditorPHID FROM {} WHERE commitPHID IN (?)",
        database.table("repository", "repository_auditrequest")
    );
    let auditors: Vec<String> = phab_db::sqlx::query(&sql)
        .bind(commit.phid.as_str())
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .iter()
        .map(|row| rows::text(row, "auditorPHID"))
        .collect::<Result<_, _>>()?;
    let phids = std::slice::from_ref(&commit.phid);
    let destinations = |edge_type| async move {
        Ok::<Vec<String>, PageError>(
            edges::load_destination_phids(database, phids, &[edge_type], None)
                .await?
                .iter()
                .map(ToString::to_string)
                .collect(),
        )
    };
    let mut projects = destinations(edges::OBJECT_HAS_PROJECT).await?;
    projects.reverse();
    let subscribers = destinations(edges::OBJECT_HAS_SUBSCRIBER).await?;
    Ok([
        (auditors.clone(), auditors),
        (projects.clone(), projects),
        (subscribers.clone(), subscribers),
    ])
}

/// The tokenizers as posted, with their `.initial` values.
fn posted_lists(request: &LoginRequest) -> Lists {
    LISTS.map(|(key, ..)| {
        let initial = request
            .array(&format!("{key}.initial"))
            .into_iter()
            .map(|(_, value)| value)
            .collect();
        (revision_edit::list(request, key), initial)
    })
}

/// The editor's transactions for the posted lists, in the order of PHP's
/// fields (none for an edit without effect), or why PHP must answer.
fn transactions(current: &Lists, posted: &Lists) -> Result<Vec<Value>, PageError> {
    let mut transactions = Vec::new();
    for ((_, edit_type, ..), (posted, (current, _))) in
        LISTS.iter().zip(posted.iter().zip(current.iter()))
    {
        match revision_edit::list_change(edit_type, posted, current) {
            Ok(Some(transaction)) => transactions.push(transaction),
            Ok(None) => {}
            // One transaction with `+` and `-`, which only the web's
            // auditor edit type says.
            Err("list changes which add and remove") if *edit_type == "auditors" => {
                let (value, initial) = posted;
                let mut added: Vec<&String> = Vec::new();
                for phid in value.iter().filter(|phid| !initial.contains(phid)) {
                    if !added.contains(&phid) {
                        added.push(phid);
                    }
                }
                let mut removed: Vec<&String> = Vec::new();
                for phid in initial.iter().filter(|phid| !value.contains(phid)) {
                    if !removed.contains(&phid) {
                        removed.push(phid);
                    }
                }
                transactions.push(json!({
                    "type": "auditors.edit",
                    "value": {"+": added, "-": removed},
                }));
            }
            Err(reason) => return Err(PageError::Fallback(reason)),
        }
    }
    // An edit without effect still saves the commit and publishes the
    // edit (the editor continues on no effect): the subscribers set to
    // themselves, a transaction the editor drops, as the form's are.
    if transactions.is_empty() {
        let (subscribers, _) = &current[2];
        transactions.push(json!({"type": "subscribers.set", "value": subscribers}));
    }
    Ok(transactions)
}

/// Adds the names typed in the `rust.add.*` inputs to the tokenizers.
async fn add_names<S: WebState>(
    state: &S,
    viewer: &WebUser,
    lists: &mut Lists,
    typed: &[String; 3],
) -> Result<(), PageError> {
    for ((_, _, label, projects_only), (typed, (values, _))) in
        LISTS.iter().zip(typed.iter().zip(lists.iter_mut()))
    {
        let names = actions::names(typed);
        if *projects_only && let Some(name) = names.iter().find(|name| !name.is_project) {
            return Err(PageError::Invalid(format!(
                "{label} are projects: {} is not a #hashtag.",
                name.name
            )));
        }
        for (phid, _) in actions::resolve(state, viewer, &names).await? {
            if !values.iter().any(|known| known == phid.as_str()) {
                values.push(phid.to_string());
            }
        }
    }
    Ok(())
}

async fn page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (id, commit, uri): (i64, &Commit, &Uri),
    lists: Lists,
    (error, typed): (Option<String>, [String; 3]),
) -> Result<EditPage, PageError> {
    let phids: Vec<Phid> = lists
        .iter()
        .flat_map(|(values, _)| values)
        .map(Phid::new)
        .collect();
    let scope = Scope::new(state, viewer);
    let handles = harbormaster::load_handles(state, &scope, &phids).await?;
    let fields = LISTS
        .iter()
        .zip(lists)
        .zip(typed)
        .map(
            |(((key, _, label, _), (values, initial)), adding)| TokenField {
                key,
                label,
                tokens: values
                    .into_iter()
                    .map(|value| {
                        let phid = Phid::new(value.as_str());
                        let label = harbormaster::handle(&handles, &phid).full_name.clone();
                        Token { value, label }
                    })
                    .collect(),
                initial,
                adding,
            },
        )
        .collect();
    // `getObjectEditTitleText()`.
    let heading = format!("Edit Commit: {}", commit.name());
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(EditPage {
        shell: Shell::for_user(state.config(), viewer, &heading, current),
        heading,
        action: format!("/diffusion/commit/edit/{id}/"),
        error,
        lists: fields,
        cancel: commit.uri(),
    })
}

/// Runs the Rust editor on commit `id` as the viewer.
async fn apply<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: i64,
    transactions: Vec<Value>,
) -> Result<(), PageError> {
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let context = web_edit::context(state);
    let mut params = Map::new();
    params.insert("objectIdentifier".to_owned(), json!(id));
    params.insert("transactions".to_owned(), Value::Array(transactions));
    let request = web_edit::request(state, &context, viewer, params);
    phab_app_diffusion::commit_edit::apply(&request, WEB_SOURCE)
        .await
        .map_err(project_edit::method_error)?;
    Ok(())
}

/// `GET|POST /diffusion/commit/edit/{id}/`.
pub(crate) async fn edit<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    super::require_login_at(&viewer, &id)?;
    let state = state.as_ref();
    if uri.query().is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("edit forms with parameters"));
    }
    let (id, commit) = visible(state, &viewer, &id).await?;
    let current = current_lists(state, &commit).await?;
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    // The form of a Mercurial commit reads only the database: Rust draws
    // it in the Phabricator style; its saves (Herald may read the
    // commit's changes from the working copy, which needs `hg`), and
    // Subversion commits, are PHP's.
    let form_only =
        !request.is_post() && Style::from_headers(request.headers()) == Style::Phabricator;
    match commit.repository.vcs.as_str() {
        "git" => {}
        "hg" if form_only => {}
        _ => return Err(PageError::Fallback("commits of other repositories")),
    }
    if form_only {
        if let Some(reason) = crate::phui::page::unsupported_request(uri.query()) {
            return Err(PageError::Fallback(reason));
        }
        return render_phabricator(state, &viewer, (&request, uri.path()), &commit, current).await;
    }
    if !request.is_post() {
        let page = page(
            state,
            &viewer,
            (id, &commit, &uri),
            current,
            (None, Default::default()),
        )
        .await?;
        return Ok(Page(page).into_response());
    }
    web_edit::check_form_post(state, &viewer, &request)?;
    if !request.bool("editEngine") {
        // PHP shows the form again.
        return Err(PageError::Fallback("posts which aren't edit form posts"));
    }
    let mut posted = posted_lists(&request);
    let typed = LISTS.map(|(key, ..)| {
        request
            .str(&format!("rust.add.{key}"))
            .unwrap_or_default()
            .to_owned()
    });
    if typed.iter().any(|typed| !typed.trim().is_empty()) {
        // The Rust form's additions: shown, not written.
        let (error, typed) = match add_names(state, &viewer, &mut posted, &typed).await {
            Ok(()) => (None, Default::default()),
            Err(PageError::Invalid(message)) => (Some(message), typed),
            Err(error) => return Err(error),
        };
        let page = page(state, &viewer, (id, &commit, &uri), posted, (error, typed)).await?;
        return Ok(Page(page).into_response());
    }
    let transactions = transactions(&current, &posted)?;
    apply(state, &viewer, id, transactions).await?;
    // `newEditResponse()`.
    let mut request = request;
    request.set_submit_cookie(state.config(), ENGINE_KEY, state.now());
    Ok(request.redirect(state.config(), &commit.uri()))
}

/// The datasources of the tokenizers of [`LISTS`] and their placeholders.
const DATASOURCES: [(&str, &str); 3] = [
    (
        "DiffusionAuditorDatasource",
        "Type a user, project or package name...",
    ),
    ("PhabricatorProjectDatasource", "Type a project name..."),
    (
        "PhabricatorMetaMTAMailableDatasource",
        "Type a user, project, package, or mailing list name...",
    ),
];

/// The form of `DiffusionCommitEditEngine` in the Phabricator style
/// (`buildEditResponse()`, an engine which isn't configurable): the
/// auditors, tags and subscribers, under the Diffusion, commit and "Edit"
/// crumbs.
async fn render_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (request, path): (&LoginRequest, &str),
    commit: &Commit,
    lists: Lists,
) -> Result<Response, PageError> {
    use crate::phui::edit_page::{self, EditPage};
    use crate::phui::form::Control;
    use crate::phui::views::Crumb;

    let mut controls = Vec::new();
    for (((key, _, label, _), (datasource, placeholder)), (values, initial)) in
        LISTS.iter().zip(DATASOURCES).zip(lists)
    {
        let tokens = crate::revision_edit_page::tokens(state, viewer, &values).await?;
        controls.push(Control::EditTokenizer {
            label: (*label).to_owned(),
            name: (*key).to_owned(),
            datasource: datasource.to_owned(),
            placeholder: placeholder.to_owned(),
            tokens,
            limit: None,
            initial,
        });
    }
    controls.push(Control::SubmitCancel {
        value: "Save Changes".to_owned(),
        cancel_uri: commit.uri(),
    });
    let diffusion = &super::search::DIFFUSION;
    let name = commit.name();
    let edit = EditPage {
        title: format!("Edit Commit: {name}"),
        application: diffusion,
        required: &[],
        crumbs: vec![
            Crumb {
                name: diffusion.name.to_owned(),
                href: Some("/diffusion/".to_owned()),
                icon: Some(diffusion.icon.to_owned()),
            },
            Crumb {
                name,
                href: Some(commit.uri()),
                icon: None,
            },
            Crumb {
                name: "Edit".to_owned(),
                href: None,
                icon: None,
            },
        ],
        application_menu: Vec::new(),
        configure: None,
        action: path.to_owned(),
        hidden: Vec::new(),
        controls,
        errors: Vec::new(),
    };
    edit_page::render(state, viewer, request.headers(), edit).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    fn lists(values: [(&[&str], &[&str]); 3]) -> Lists {
        values.map(|(value, initial)| (strings(value), strings(initial)))
    }

    #[test]
    fn only_lists_which_change_make_transactions() {
        let current = lists([
            (&["PHID-USER-a"], &["PHID-USER-a"]),
            (&[], &[]),
            (&["PHID-USER-b"], &["PHID-USER-b"]),
        ]);
        let posted = lists([
            (&["PHID-USER-a", "PHID-USER-c"], &["PHID-USER-a"]),
            (&[], &[]),
            (&[], &["PHID-USER-b"]),
        ]);
        assert_eq!(
            transactions(&current, &posted).unwrap(),
            vec![
                json!({"type": "auditors.add", "value": ["PHID-USER-c"]}),
                json!({"type": "subscribers.remove", "value": ["PHID-USER-b"]}),
            ]
        );
        assert_eq!(
            transactions(&current, &current).unwrap(),
            vec![json!({"type": "subscribers.set", "value": ["PHID-USER-b"]})]
        );
        // Auditors added and removed: the web's own `+`/`-` transaction.
        let both = lists([(&["PHID-USER-c"], &["PHID-USER-a"]), (&[], &[]), (&[], &[])]);
        assert_eq!(
            transactions(&current, &both).unwrap(),
            vec![json!({
                "type": "auditors.edit",
                "value": {"+": ["PHID-USER-c"], "-": ["PHID-USER-a"]},
            })]
        );
        // Tags and subscribers which add and remove stay PHP's.
        let tags = lists([(&[], &[]), (&["PHID-PROJ-c"], &["PHID-PROJ-a"]), (&[], &[])]);
        assert!(transactions(&current, &tags).is_err());
    }
}
