//! `/subscriptions/list/<phid>/` (`PhabricatorSubscriptionsListController`):
//! the subscribers of a revision, as a page for direct links; and
//! `/subscriptions/transaction/{add|rem}/<phid>/`
//! (`PhabricatorSubscriptionsTransactionController`), the subscribers a
//! revision transaction added or removed. PHP's pages open them as dialogs
//! (Ajax requests), which stay with PHP, as do the subscribers of other
//! objects.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_differential::storage;
use phab_core::Phid;
use phab_db::edges;
use serde_json::Value;

use crate::error::PageError;
use crate::harbormaster::{Handle, Scope, handle, link_html, load_handles};
use crate::login::request::LoginRequest;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::viewer::WebUser;

#[derive(Template)]
#[template(path = "subscribers.html")]
pub(crate) struct SubscriberList {
    shell: Shell,
    /// The title, as HTML.
    heading_html: String,
    object_uri: String,
    object_name: String,
    /// Each subscriber's link.
    subscribers: Vec<String>,
}

/// `PhabricatorSubscriptionsApplication`, as the chrome of its dialogs'
/// pages, whose titles name no application.
const SUBSCRIPTIONS_DIALOG: crate::phui::page::Application = crate::phui::page::Application {
    class: "PhabricatorSubscriptionsApplication",
    name: "",
    icon: "fa-puzzle-piece",
    glyph: "",
    searchable: false,
    help: &[],
};

/// The application's controllers, as their policy exceptions draw them:
/// the application has no URI, so its crumb is a `span`.
pub(crate) fn controller() -> crate::error_pages::Controller {
    crate::error_pages::Controller {
        application: &SUBSCRIPTIONS_DIALOG,
        crumbs: vec![crate::phui::views::Crumb {
            name: "Subscriptions".to_owned(),
            href: Some(String::new()),
            icon: Some(SUBSCRIPTIONS_DIALOG.icon.to_owned()),
        }],
        required: &[],
        crumb_actions: Vec::new(),
        crumbs_border: false,
    }
}

/// The dialog of `PhabricatorSubscriptionsEditController::buildErrorResponse()`:
/// `message` (text) with a "Cancel" button to the object's URI.
pub(crate) fn error_dialog(
    (title, message): (&str, &'static str),
    cancel_uri: String,
) -> crate::phui::views::Dialog {
    use crate::phui::views::{Dialog, LazyHtml};

    Dialog {
        title: title.to_owned(),
        children: Some(LazyHtml(Arc::new(move |_| {
            crate::diff_html::escape(message)
        }))),
        cancel_uri,
        cancel_text: "Cancel".to_owned(),
        ..Dialog::default()
    }
}

/// `PhabricatorSubscriptionsEditController::buildErrorResponse()`, as a
/// page: a dialog of `message` (text) with a "Cancel" button to the
/// object's URI.
pub(crate) async fn error_dialog_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (title, message): (&str, &'static str),
    cancel_uri: String,
) -> Result<Response, PageError> {
    use crate::phui::views::Crumb;

    let dialog = error_dialog((title, message), cancel_uri);
    // The application has no URI: its crumb is a `span`.
    let crumbs = vec![Crumb {
        name: "Subscriptions".to_owned(),
        href: Some(String::new()),
        icon: Some(SUBSCRIPTIONS_DIALOG.icon.to_owned()),
    }];
    crate::revision_edit_page::application_dialog_page(
        state,
        viewer,
        headers,
        &dialog,
        (&SUBSCRIPTIONS_DIALOG, crumbs),
    )
    .await
}

/// `SubscriptionListDialogBuilder` in the Phabricator style: the
/// subscribers, users with their profile image, as a page.
async fn phabricator_list<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    (object_uri, title_html): (String, Option<String>),
    subscribers: &[Phid],
) -> Result<Response, PageError> {
    use crate::phui::views::{Crumb, Dialog, LazyHtml, ObjectBox, ObjectItem, ObjectList};

    if subscribers.iter().any(|phid| {
        !phid.as_str().starts_with("PHID-USER-") && !phid.as_str().starts_with("PHID-PROJ-")
    }) {
        return Err(PageError::Fallback(
            "subscribers other than users and projects",
        ));
    }
    let database = state.database();
    let users = phab_auth::user::load_users_by_phid(database, subscribers).await?;
    let projects = ProjectSubscribers::load(state, viewer, subscribers).await?;
    // `PhabricatorHandleQuery` groups the handles by type, in the order
    // each type first appears.
    let mut grouped: Vec<&Phid> = Vec::with_capacity(subscribers.len());
    for phid in subscribers {
        if grouped
            .iter()
            .any(|seen| seen.phid_type() == phid.phid_type())
        {
            continue;
        }
        grouped.extend(
            subscribers
                .iter()
                .filter(|other| other.phid_type() == phid.phid_type()),
        );
    }
    let mut items = Vec::new();
    for phid in grouped {
        if phid.as_str().starts_with("PHID-PROJ-") {
            items.push(projects.item(phid));
            continue;
        }
        let Some(user) = users.iter().find(|user| user.phid == *phid) else {
            // The handle of a user who doesn't exist.
            items.push(ObjectItem {
                header: "Unknown Object (User)".to_owned(),
                ..ObjectItem::default()
            });
            continue;
        };
        if user.is_mailing_list || !user.is_approved || !user.is_email_verified {
            return Err(PageError::Fallback("subscribers Rust can't describe"));
        }
        let image = crate::profile_images::uri(database, state.config(), user)
            .await?
            .ok_or(PageError::Fallback("profile images PHP must cache"))?;
        items.push(ObjectItem {
            header: if user.real_name.is_empty() {
                user.user_name.clone()
            } else {
                format!("{} ({})", user.user_name, user.real_name)
            },
            href: Some(format!("/p/{}/", user.user_name)),
            disabled: user.is_disabled,
            image_uri: Some(image),
            ..ObjectItem::default()
        });
    }
    let list = ObjectList {
        items,
        ..ObjectList::default()
    };
    let dialog = Dialog {
        title: "Subscribers".to_owned(),
        width_form: true,
        object_list: true,
        children: Some(LazyHtml(Arc::new(move |resources| {
            let mut view = ObjectBox::new();
            view.object_list = Some(list.clone());
            view.render(resources)
        }))),
        cancel_uri: object_uri,
        cancel_text: "Close".to_owned(),
        ..Dialog::default()
    };
    if crate::workflow::is_workflow(request) {
        return crate::workflow::dialog_titled(
            state,
            viewer,
            request,
            &dialog,
            title_html.as_deref(),
        )
        .await;
    }
    // The application has no URI: its crumb is a `span`.
    let crumbs = vec![Crumb {
        name: "Subscriptions".to_owned(),
        href: Some(String::new()),
        icon: Some(SUBSCRIPTIONS_DIALOG.icon.to_owned()),
    }];
    crate::revision_edit_page::application_dialog_page_titled(
        state,
        viewer,
        request.headers(),
        &dialog,
        (&SUBSCRIPTIONS_DIALOG, crumbs),
        title_html.as_deref(),
    )
    .await
}

/// The project subscribers of a list, as their handles show them: the
/// projects the viewer sees, with their profile image; "Restricted
/// Project" for the others, "Unknown Object (Project)" for those which
/// don't exist (without a link or an image).
struct ProjectSubscribers {
    visible: std::collections::HashMap<Phid, (String, String, String, bool)>,
    existing: std::collections::HashSet<Phid>,
}

impl ProjectSubscribers {
    async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        subscribers: &[Phid],
    ) -> Result<Self, PageError> {
        let phids: Vec<Phid> = subscribers
            .iter()
            .filter(|phid| phid.as_str().starts_with("PHID-PROJ-"))
            .cloned()
            .collect();
        let mut found = Self {
            visible: std::collections::HashMap::new(),
            existing: std::collections::HashSet::new(),
        };
        if phids.is_empty() {
            return Ok(found);
        }
        let database = state.database();
        let projects = phab_app_project::storage::load_by_phid(database, &phids).await?;
        found.existing = projects
            .iter()
            .map(|project| project.phid.clone())
            .collect();
        let (projects, graph) = phab_app_project::policy::visible_projects(
            database,
            state.config(),
            &viewer.user.viewer(),
            projects,
            state.now(),
        )
        .await
        .map_err(|error| PageError::Internal(Box::new(error)))?;
        let images = crate::datasource::project_images(state, viewer, &projects).await?;
        for project in &projects {
            let image = images
                .get(&project.phid)
                .cloned()
                .ok_or(PageError::Fallback("a project image Rust can't find"))?;
            found.visible.insert(
                project.phid.clone(),
                (
                    project.display_name(graph.parent(project)),
                    project.uri(),
                    image,
                    project.is_archived(),
                ),
            );
        }
        Ok(found)
    }

    /// `buildBody()`'s item of the project `phid`: archived projects are
    /// closed, not disabled.
    fn item(&self, phid: &Phid) -> crate::phui::views::ObjectItem {
        use crate::phui::views::ObjectItem;
        match self.visible.get(phid) {
            Some((name, uri, image, _)) => ObjectItem {
                header: name.clone(),
                href: Some(uri.clone()),
                image_uri: Some(image.clone()),
                ..ObjectItem::default()
            },
            None => ObjectItem {
                header: if self.existing.contains(phid) {
                    "Restricted Project".to_owned()
                } else {
                    "Unknown Object (Project)".to_owned()
                },
                ..ObjectItem::default()
            },
        }
    }
}

/// The refusals of a post: PHP's 404 page and explained policy exceptions
/// of a workflow request in the Phabricator style are Rust's
/// ([`crate::error_pages::workflow_result()`]); PHP draws the others
/// (`421`).
fn workflow_refusals(
    (method, headers): (&Method, &HeaderMap),
    workflow: bool,
    result: Result<Response, PageError>,
) -> Result<Response, PageError> {
    match result {
        Err(
            error
            @ (PageError::NotFound | PageError::NotFoundRequiring(_) | PageError::Rejected(_)),
        ) if *method == Method::POST
            && workflow
            && crate::style::Style::from_headers(headers) == crate::style::Style::Phabricator =>
        {
            Err(error)
        }
        Err(error) if *method == Method::POST && !matches!(error, PageError::Fallback(_)) => {
            Err(PageError::Fallback("refusals of workflow requests"))
        }
        result => result,
    }
}

/// Whether a request is a workflow request, from its parts.
fn is_workflow_request(method: &Method, uri: &Uri, headers: &HeaderMap, body: &Bytes) -> bool {
    crate::workflow::is_workflow(&LoginRequest::new(
        method.clone(),
        uri.clone(),
        headers.clone(),
        body,
    ))
}

/// `GET /subscriptions/list/<phid>/`, and the workflow requests of the
/// dialog (Ajax posts, in either style).
pub(crate) async fn list<S: WebState>(
    state: State<Arc<S>>,
    crate::viewer::PublicPostViewer(viewer): crate::viewer::PublicPostViewer,
    phid: Path<String>,
    query: RawQuery,
    style: crate::style::Style,
    (method, headers, uri): (Method, HeaderMap, Uri),
    body: Bytes,
) -> Result<Response, PageError> {
    let workflow = is_workflow_request(&method, &uri, &headers, &body);
    let result = list_page(
        state,
        viewer,
        phid,
        query,
        style,
        (method.clone(), headers.clone(), uri),
        body,
    )
    .await;
    workflow_refusals((&method, &headers), workflow, result)
}

async fn list_page<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(phid): Path<String>,
    RawQuery(query): RawQuery,
    style: crate::style::Style,
    (method, headers, uri): (Method, HeaderMap, Uri),
    body: Bytes,
) -> Result<Response, PageError> {
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    // The controller never reads `isFormPost()`: a post which isn't a
    // workflow request gets the page of a GET.
    let workflow = request.is_post() && crate::workflow::is_workflow(&request);
    let style = if workflow {
        crate::style::Style::Phabricator
    } else {
        style
    };
    if style == crate::style::Style::Phabricator {
        if let Some(reason) = crate::phui::page::unsupported_request(query.as_deref()) {
            return Err(PageError::Fallback(reason));
        }
        if query.as_deref().is_some_and(|query| !query.is_empty()) {
            return Err(PageError::Fallback("query parameters"));
        }
    }
    if form_urlencoded::parse(query.as_deref().unwrap_or("").as_bytes())
        .any(|(key, _)| key == "__ajax__" || key == "__dialog__")
    {
        return Err(PageError::Fallback("the subscribers dialog"));
    }
    if !phid.starts_with("PHID-DREV-") {
        return Err(PageError::Fallback("subscribers of an object not ported"));
    }
    viewer
        .require_application(&*state, "PhabricatorDifferentialApplication")
        .await?;
    let database = state.database();
    let phid = Phid::new(phid);
    let revision = storage::load_revisions(database, std::slice::from_ref(&phid))
        .await?
        .pop()
        .ok_or(PageError::NotFound)?;
    let revision = crate::revision::visible_or_rejected(state.as_ref(), &viewer, revision, || {
        crate::error_pages::Controller::new(&SUBSCRIPTIONS_DIALOG, "")
    })
    .await?;
    // `loadSubscribersForPHID()`: the newest first.
    let subscribers: Vec<Phid> = edges::load_edges(
        database,
        std::slice::from_ref(&phid),
        &[edges::OBJECT_HAS_SUBSCRIBER],
        None,
    )
    .await?
    .into_iter()
    .map(|edge| edge.dst)
    .collect();
    if style == crate::style::Style::Phabricator {
        return phabricator_list(
            state.as_ref(),
            &viewer,
            &request,
            (format!("/D{}", revision.id), None),
            &subscribers,
        )
        .await;
    }
    let scope = Scope::new(state.as_ref(), &viewer);
    let handles = load_handles(state.as_ref(), &scope, &subscribers).await?;
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(SubscriberList {
        shell: Shell::for_user(state.config(), &viewer, "Subscribers", current),
        heading_html: "Subscribers".to_owned(),
        object_uri: format!("/D{}", revision.id),
        object_name: format!("D{}: {}", revision.id, revision.title),
        subscribers: subscriber_links(state.as_ref(), &handles, &subscribers).await?,
    })
    .into_response())
}

/// The subscribers as `SubscriptionListDialogBuilder` lists them, under
/// `getFullName()`: users as "username (Real Name)", or their username
/// without a real name.
async fn subscriber_links<S: WebState>(
    state: &S,
    handles: &std::collections::HashMap<Phid, Handle>,
    subscribers: &[Phid],
) -> Result<Vec<String>, PageError> {
    let users: Vec<&Phid> = subscribers
        .iter()
        .filter(|phid| phid.as_str().starts_with("PHID-USER-"))
        .collect();
    let mut real_names = std::collections::HashMap::new();
    if !users.is_empty() {
        let database = state.database();
        let sql = format!(
            "SELECT phid, realName FROM {} WHERE phid IN ({})",
            database.table("user", "user"),
            phab_db::placeholders(users.len())
        );
        let found = phab_db::bind_all(
            phab_db::sqlx::query(&sql),
            users.iter().map(|phid| phid.as_str()),
        )
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
        for row in &found {
            real_names.insert(
                phab_db::rows::text(row, "phid")?,
                phab_db::rows::text(row, "realName")?,
            );
        }
    }
    Ok(subscribers
        .iter()
        .map(|subscriber| {
            let handle = handle(handles, subscriber);
            match real_names.get(subscriber.as_str()) {
                Some(real_name) if !real_name.is_empty() => link_html(
                    &format!("{} ({real_name})", handle.name),
                    handle.uri.as_deref(),
                    handle.closed,
                ),
                _ => handle.link_html(),
            }
        })
        .collect())
}

/// The values of a list of PHIDs PHP's `array_diff()` reads: a list, or a
/// map's values.
fn phid_values(value: &Value) -> Option<Vec<String>> {
    let values: Vec<&Value> = match value {
        Value::Array(list) => list.iter().collect(),
        Value::Object(map) => map.values().collect(),
        _ => return None,
    };
    values
        .into_iter()
        .map(|value| value.as_str().map(str::to_owned))
        .collect()
}

/// `GET /subscriptions/transaction/{add|rem}/<phid>/`: the subscribers a
/// revision transaction added or removed.
pub(crate) async fn transaction<S: WebState>(
    state: State<Arc<S>>,
    viewer: WebUser,
    style: crate::style::Style,
    path: Path<(String, String)>,
    (method, uri, headers): (Method, Uri, HeaderMap),
    query: RawQuery,
    body: Bytes,
) -> Result<Response, PageError> {
    let workflow = is_workflow_request(&method, &uri, &headers, &body);
    let result = transaction_page(
        state,
        viewer,
        style,
        path,
        (method.clone(), uri, headers.clone()),
        query,
        body,
    )
    .await;
    workflow_refusals((&method, &headers), workflow, result)
}

async fn transaction_page<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    style: crate::style::Style,
    Path((kind, phid)): Path<(String, String)>,
    (method, uri, headers): (Method, Uri, HeaderMap),
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Result<Response, PageError> {
    if crate::transactions::is_ajax(query.as_deref()) {
        return Err(PageError::Fallback("the subscribers dialog"));
    }
    let request = LoginRequest::new(method, uri.clone(), headers.clone(), &body);
    let workflow = request.is_post();
    if workflow && !crate::workflow::is_workflow(&request) {
        return Err(PageError::Fallback("posts which aren't workflow requests"));
    }
    let is_phabricator = workflow || style == crate::style::Style::Phabricator;
    if is_phabricator {
        if let Some(reason) = crate::phui::page::unsupported_request(query.as_deref()) {
            return Err(PageError::Fallback(reason));
        }
        if query.as_deref().is_some_and(|query| !query.is_empty()) {
            return Err(PageError::Fallback("query parameters"));
        }
    }
    let (transaction, revision) =
        crate::transactions::load_in(state.as_ref(), &viewer, &phid, || {
            crate::error_pages::Controller::new(&SUBSCRIPTIONS_DIALOG, "")
        })
        .await?;
    let (Some(old), Some(new)) = (
        phid_values(&transaction.old_value),
        phid_values(&transaction.new_value),
    ) else {
        return Err(PageError::Fallback(
            "transactions which aren't subscriber lists",
        ));
    };
    let (changed, verb): (Vec<String>, &str) = match kind.as_str() {
        "add" => (
            new.into_iter().filter(|phid| !old.contains(phid)).collect(),
            "added",
        ),
        "rem" => (
            old.into_iter().filter(|phid| !new.contains(phid)).collect(),
            "removed",
        ),
        _ => return Err(PageError::NotFound),
    };
    let subscribers: Vec<Phid> = changed
        .iter()
        .map(|phid| Phid::new(phid.as_str()))
        .collect();
    if is_phabricator {
        // `array_diff()` keeps duplicates, the handles don't.
        let mut unique = subscribers.clone();
        let mut seen = std::collections::HashSet::new();
        unique.retain(|phid| seen.insert(phid.clone()));
        let handles = crate::page_handles::PageHandles::load(
            state.as_ref(),
            &viewer,
            std::slice::from_ref(&transaction.author_phid),
        )
        .await?;
        let author = handles.link(
            &mut crate::phui::Resources::new(0),
            &transaction.author_phid,
            false,
        )?;
        return phabricator_list(
            state.as_ref(),
            &viewer,
            &request,
            (
                format!("/D{}", revision.id),
                Some(format!(
                    "All {} subscribers {verb} by {author}",
                    subscribers.len()
                )),
            ),
            &unique,
        )
        .await;
    }
    let mut phids = subscribers.clone();
    phids.push(transaction.author_phid.clone());
    let scope = Scope::new(state.as_ref(), &viewer);
    let handles = load_handles(state.as_ref(), &scope, &phids).await?;
    let author = handle(&handles, &transaction.author_phid).link_html();
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(SubscriberList {
        shell: Shell::for_user(state.config(), &viewer, "Subscribers", current),
        heading_html: format!("All {} subscribers {verb} by {author}", subscribers.len()),
        object_uri: format!("/D{}", revision.id),
        object_name: format!("D{}: {}", revision.id, revision.title),
        subscribers: subscriber_links(state.as_ref(), &handles, &subscribers).await?,
    })
    .into_response())
}
