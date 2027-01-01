//! Repository creation for users who may create repositories
//! (`DiffusionRepositoryEditController` without an ID), in the Phabricator
//! style: the "Choose Repository Type" page (`buildVCSTypeResponse()`, at
//! `/diffusion/edit/` and `/diffusion/edit/form/default/`) and the Git
//! repository's creation form (`?vcs=git`), the builtin form of
//! `DiffusionRepositoryEditEngine` with its first page's fields.
//!
//! Left to PHP (`421`): the creation posts, Mercurial (`?vcs=hg`, by rule),
//! other query strings, other form keys and the editor's actions
//! (`nocreate/`...), configured repository forms, installs with Spaces or
//! without Projects (other fields), builtin images PHP hasn't stored yet
//! (`PhabricatorFile::loadBuiltin()` writes them) and the modern style.

use axum::http::HeaderMap;
use axum::response::Response;

use crate::error::PageError;
use crate::phui::form::Control;
use crate::phui::page::{self, Chrome};
use crate::phui::views::{Crumb, Header, ObjectBox};
use crate::phui::{Attrs, Resources, TagView, div, phutil_tag};
use crate::state::WebState;
use crate::viewer::WebUser;

/// The `getRepositoryTypeMap()` entries: key, image, header, subheader.
const TYPES: [(&str, &str, &str, &str); 2] = [
    (
        "git",
        "repo/repo-git.png",
        "Create Git Repository",
        "Create a new Git repository.",
    ),
    (
        "hg",
        "repo/repo-hg.png",
        "Create Mercurial Repository",
        "Create a new Mercurial repository.",
    ),
];

/// `PhabricatorEditEngineConfiguration` rows of the repository engine: a
/// configured form changes the creation form (its name, defaults, locks).
async fn has_configured_forms<S: WebState>(state: &S) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} WHERE engineKey = ? LIMIT 1",
        database.table("search", "search_editengineconfiguration")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind("diffusion.repository")
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some())
}

/// The creation page at `path` (`/diffusion/edit/` or
/// `/diffusion/edit/form/default/`) with the request's `query`, for a
/// user who may create repositories.
pub(super) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    query: Option<&str>,
) -> Result<Response, PageError> {
    if let Some(reason) = page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    if has_configured_forms(state).await? {
        return Err(PageError::Fallback("configured repository forms"));
    }
    match query.filter(|query| !query.is_empty()) {
        None => chooser(state, viewer, headers, path).await,
        Some("vcs=git") => form(state, viewer, headers, path).await,
        Some("vcs=hg") => Err(PageError::Fallback("Mercurial repositories")),
        Some(_) => Err(PageError::Fallback("creation pages with parameters")),
    }
}

/// `PHUIActionPanelView` of an image.
fn action_panel(
    resources: &mut Resources,
    (href, image, header, subheader): (&str, &str, &str, &str),
) -> String {
    resources.require("phui-action-panel-css");
    let icon = phutil_tag(
        "span",
        &Attrs::new().with("class", "phui-action-panel-icon"),
        Some(&phutil_tag(
            "img",
            &Attrs::new()
                .with("class", "phui-action-panel-image")
                .with("src", image),
            None,
        )),
    );
    let header = phutil_tag(
        "span",
        &Attrs::new().with("class", "phui-action-panel-header"),
        Some(&crate::diff_html::escape(header)),
    );
    let subheader = phutil_tag(
        "span",
        &Attrs::new().with("class", "phui-action-panel-subheader"),
        Some(&crate::diff_html::escape(subheader)),
    );
    let row = phutil_tag(
        "span",
        &Attrs::new().with("class", "phui-action-panel-row"),
        Some(&format!("{icon}{subheader}")),
    );
    let table = phutil_tag(
        "span",
        &Attrs::new().with("class", "phui-action-panel-table"),
        Some(&row),
    );
    let link = phutil_tag(
        "a",
        &Attrs::new()
            .with("href", href)
            .with("class", "phui-action-panel-hitarea"),
        Some(&format!("{header}{table}")),
    );
    TagView::default().render(
        resources,
        "div",
        Attrs::new().with("class", "phui-action-panel"),
        Some(&link),
    )
}

/// `AphrontMultiColumnView` with a fluid layout, its columns rendered
/// after its resource, as PHP renders its children.
fn multi_column(resources: &mut Resources, columns: &[(&str, &str, &str, &str)]) -> String {
    resources.require("aphront-multi-column-view-css");
    let count = columns.len();
    let mut inner = String::new();
    for (index, column) in columns.iter().enumerate() {
        let panel = action_panel(resources, *column);
        let (outer, class) = if index + 1 == count {
            (
                "aphront-multi-column-column-outer aphront-multi-colum-column-outer-last",
                "aphront-multi-column-column aphront-multi-column-column-last",
            )
        } else {
            (
                "aphront-multi-column-column-outer",
                "aphront-multi-column-column",
            )
        };
        inner.push_str(&div(outer, &div(class, &panel)));
    }
    let inner = div(
        &format!("aphront-multi-column-inner grouped aphront-multi-column-{count}-up"),
        &inner,
    );
    let outer = div(
        "aphront-multi-column-outer aphront-multi-column-fluid",
        &inner,
    );
    format!(
        "<div class=\"aphront-multi-column-view\" \
         data-sigil=\"aphront-multi-column-view\">{outer}</div>"
    )
}

fn crumbs(title: &str) -> Vec<Crumb> {
    let diffusion = &super::search::DIFFUSION;
    vec![
        Crumb {
            name: diffusion.name.to_owned(),
            href: Some("/diffusion/".to_owned()),
            icon: Some(diffusion.icon.to_owned()),
        },
        Crumb {
            name: title.to_owned(),
            href: None,
            icon: None,
        },
    ]
}

/// `buildVCSTypeResponse()`.
async fn chooser<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
) -> Result<Response, PageError> {
    let config = state.config();
    let names = [TYPES[0].1, TYPES[1].1, "repo/repo.png"];
    let keys = names
        .iter()
        .map(|name| phab_app_project::typeahead::builtin_file_key(name))
        .collect::<Result<Vec<_>, _>>()
        .map_err(crate::harbormaster::internal)?;
    let files = phab_app_files::load_builtins(state.database(), &keys).await?;
    let uris = keys
        .iter()
        .map(|key| files.get(key).map(|file| file.best_uri(config)))
        .collect::<Option<Vec<_>>>()
        .ok_or(PageError::Fallback("a builtin image PHP would create"))?;
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    // The controller's `require_celerity_resource()`.
    resources.require("diffusion-css");
    let hrefs: Vec<String> = TYPES
        .iter()
        .map(|(key, ..)| format!("{path}?vcs={key}"))
        .collect();
    let types: Vec<(&str, &str, &str, &str)> = TYPES
        .iter()
        .zip(&hrefs)
        .zip(&uris)
        .map(|(((_, _, header, subheader), href), image)| {
            (href.as_str(), image.as_str(), *header, *subheader)
        })
        .collect();
    // `PHUIBoxView` (`phui-box-css` before its content), around the types.
    resources.require("phui-box-css");
    let layout = multi_column(&mut resources, &types);
    let layout = div("phui-box diffusion-create-repo", &layout);
    let hints = multi_column(
        &mut resources,
        &[(
            "https://secure.phabricator.com/diviner/find/?name=Diffusion%20User%20Guide%3A%20\
             Existing%20Repositories&type=article&jump=1",
            &uris[2],
            "Import or Observe an Existing Repository",
            "Review the documentation describing how to import or observe an existing \
             repository.",
        )],
    );
    // `PHUILauncherView`.
    let launcher = TagView::default().render(
        &mut resources,
        "div",
        Attrs::new().with("class", "phui-launcher-view"),
        Some(&format!("{layout}{hints}")),
    );
    let body = crate::phui::views::two_column_without_header(&mut resources, &launcher);
    let view = page::Page {
        title: "Choose Repository Type".to_owned(),
        application: &super::search::DIFFUSION,
        crumb_actions: Vec::new(),
        crumbs: crumbs("Create Repository"),
        crumbs_border: true,
        nav: None,
        application_menu: Vec::new(),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, config, &view, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}

/// The creation form of a Git repository: the builtin form's fields of
/// the first page, empty, and the `vcs` context parameter.
async fn form<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
) -> Result<Response, PageError> {
    let config = state.config();
    if crate::hovercard::spaces_exist(state).await? {
        return Err(PageError::Fallback("repository creation with Spaces"));
    }
    if !phab_policy::ApplicationPolicies::from_config(config)
        .is_installed("PhabricatorProjectApplication")
    {
        return Err(PageError::Fallback("repository creation without Projects"));
    }
    let chunk_threshold = phab_app_files::storage::Engines::from_config(config)
        .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?
        .chunk_threshold();
    let text = |label: &str, name: &str, required: bool| Control::EditText {
        label: label.to_owned(),
        name: name.to_owned(),
        value: None,
        required,
        caption: None,
    };
    let controls = vec![
        text("Name", "name", true),
        text("Callsign", "callsign", false),
        text("Short Name", "shortName", false),
        Control::Remarkup {
            label: "Description".to_owned(),
            name: "description".to_owned(),
            value: String::new(),
            required: false,
            chunk_threshold,
        },
        Control::EditTokenizer {
            label: "Tags".to_owned(),
            name: "projectPHIDs".to_owned(),
            datasource: "PhabricatorProjectDatasource".to_owned(),
            placeholder: "Type a project name...".to_owned(),
            tokens: Vec::new(),
            limit: None,
            initial: Vec::new(),
        },
        Control::SubmitCancel {
            value: "Create Repository".to_owned(),
            cancel_uri: "/diffusion/".to_owned(),
        },
    ];
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    let title = "Create Repository";
    let mut form_box = ObjectBox::new();
    form_box.header = Some(Header::new(title));
    form_box.background = Some("phui-box-white-config".to_owned());
    let user_name = viewer.user.user_name.clone();
    let csrf = viewer.csrf_token.clone();
    let action = path.to_owned();
    form_box.children = Box::new(move |resources: &mut Resources| {
        crate::phui::form::form_view_with(
            resources,
            &csrf,
            &user_name,
            Some(&action),
            &[("editEngine", "true"), ("vcs", "git")],
            &controls,
        )
    });
    let footer = form_box.render(&mut resources);
    let body = crate::phui::views::two_column_without_header(&mut resources, &footer);
    let view = page::Page {
        title: title.to_owned(),
        application: &super::search::DIFFUSION,
        crumb_actions: Vec::new(),
        crumbs: crumbs(title),
        crumbs_border: true,
        nav: None,
        application_menu: Vec::new(),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, config, &view, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}
