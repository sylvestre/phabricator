//! The repository home (`/source/<x>/`, `/diffusion/<x>/`) in the
//! Phabricator style: `DiffusionRepositoryController` as PHP renders it,
//! for repositories whose page shows why there is nothing to browse ("No
//! Default Branch", "No Such Branch", "Empty Repository"): the profile
//! header with the search form, the action bar ("Locate File", the
//! actions and "Clone"), the description and the warning. The two-column
//! view renders its footer before its header, so the header's metadata
//! comes last.
//!
//! Left to PHP (`421`), on top of what [`super::Context`] and the chrome
//! leave it: query strings, branches with content (the browse table, the
//! README and the branch menu), branches other than the default one (the
//! header's branch tag), repositories importing, in read-only mode, in a
//! space, with a profile image or a view policy other than "All Users" or
//! public, and repositories the viewer flagged.

use axum::http::HeaderMap;
use axum::response::Response;
use phab_core::php as core_php;
use serde_json::{Value, json};

use super::search::DIFFUSION;
use super::{Context, Link};
use crate::error::PageError;
use crate::phui::page::{self, Chrome, Page};
use crate::phui::views::{Action, Button, Crumb, Header, Icon, ObjectBox, Tag};
use crate::phui::{Attrs, Resources, TagView, div, javelin_tag, phutil_tag};
use crate::state::WebState;
use crate::viewer::WebUser;

/// The header's status tag (`buildHeaderView()`): icon, color and name.
fn status(context: &Context) -> Result<(&'static str, &'static str, &'static str), PageError> {
    let repository = &context.repository;
    let detail = |key: &str| repository.detail(key).is_some_and(core_php::is_truthy);
    Ok(if !repository.is_tracked() {
        // `setStatus()` turns "dark" into indigo.
        ("fa-ban", "indigo", "Inactive")
    } else if detail("read-only") {
        return Err(PageError::Fallback("repositories in read-only mode"));
    } else if detail("importing") {
        return Err(PageError::Fallback("a repository still importing"));
    } else if detail("herald-disabled") {
        ("fa-minus", "bluegrey", "Publishing Disabled")
    } else {
        ("fa-check", "bluegrey", "Active")
    })
}

/// `renderPolicyName()` of the view policies Rust names.
fn view_policy(context: &Context) -> Result<(&'static str, &'static str), PageError> {
    match context
        .repository
        .subject()
        .policies
        .get(&phab_policy::Capability::VIEW)
        .map(String::as_str)
    {
        Some("users") | None => Ok(("fa-users", "All Users")),
        Some("public") => Ok(("fa-globe", "Public (No Login Required)")),
        _ => Err(PageError::Fallback("view policies Rust can't describe")),
    }
}

/// Why the page has nothing to browse: the warning's title and message.
/// `None` when the branch has content.
async fn empty_reason<S: WebState>(
    state: &S,
    context: &Context,
) -> Result<Option<(&'static str, String)>, PageError> {
    if super::home::branch_exists(state, context).await? {
        return Ok(None);
    }
    if !super::home::has_commits(state, context).await? {
        return Ok(Some((
            "Empty Repository",
            "This repository does not have any commits yet.".to_owned(),
        )));
    }
    let default = context.default_branch();
    Ok(Some(if default == context.branch {
        (
            "No Default Branch",
            format!(
                "This repository is configured with default branch \"{default}\"  but there is \
                 no branch with that name in this repository."
            ),
        )
    } else {
        (
            "No Such Branch",
            format!(
                "There is no branch named \"{}\" in this repository.",
                context.branch
            ),
        )
    }))
}

/// The URI of the repository's profile image: the builtin one, as PHP
/// created it.
pub(crate) async fn profile_image<S: WebState>(
    state: &S,
    context: &Context,
) -> Result<String, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT profileImagePHID FROM {} WHERE id = ?",
        database.table("repository", "repository")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(context.repository.id)
        .fetch_one(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    if phab_db::rows::opt_text(&row, "profileImagePHID")?.is_some() {
        return Err(PageError::Fallback("repository images"));
    }
    let key = phab_app_project::typeahead::builtin_file_key("repo/code.png")
        .map_err(|error| PageError::Internal(Box::new(error)))?;
    phab_app_files::load_builtins(database, std::slice::from_ref(&key))
        .await?
        .get(&key)
        .map(|file| file.best_uri(state.config()))
        .ok_or(PageError::Fallback("a builtin image PHP would create"))
}

/// Whether the viewer flagged the repository, which PHP's action list
/// shows as "Remove Flag".
async fn is_flagged<S: WebState>(
    state: &S,
    viewer: &WebUser,
    context: &Context,
) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} WHERE ownerPHID = ? AND objectPHID = ? LIMIT 1",
        database.table("flag", "flag")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(viewer.user.phid.as_str())
        .bind(context.repository.phid.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some())
}

/// `renderSearchForm()`: the "Pattern Search" form of the header.
fn search_form(resources: &mut Resources, viewer: &WebUser, context: &Context) -> String {
    resources.require("diffusion-icons-css");
    resources.require("diffusion-css");
    let action = context.uri(
        "browse",
        Link {
            path: Some("/"),
            ..Link::default()
        },
    );
    let input = javelin_tag(
        resources,
        "input",
        Attrs::new()
            .with("type", "text")
            .with("id", "diffusion-search-input")
            .with("name", "grep")
            .with("class", "diffusion-search-input")
            .with("sigil", "diffusion-search-input")
            .with("placeholder", "Pattern Search"),
        None,
    );
    let form = page::form(
        resources,
        &viewer.csrf_token,
        Attrs::new()
            .with("method", "GET")
            .with("action", action)
            .with("sigil", "diffusion-search-form")
            .with("class", "diffusion-search-form")
            .with("id", "diffusion-search-form"),
        &input,
    );
    div("diffusion-search-form-view", &form)
}

/// `buildLocateFile()`: the "Locate File" typeahead, whose behavior loads
/// the paths.
fn locate_file(resources: &mut Resources, context: &Context) -> String {
    resources.init_behavior_with(
        "diffusion-locate-file",
        json!({
            "controlID": "locate-control",
            "inputID": "locate-input",
            "browseBaseURI": context.uri("browse", Link::default()),
            "uri": context.uri("pathtree", Link::default()),
        }),
    );
    let input = phutil_tag(
        "input",
        &Attrs::new()
            .with("type", "text")
            .with("placeholder", "Locate File")
            .with("autocomplete", "off")
            .with("id", "locate-input"),
        None,
    );
    let control = phutil_tag(
        "div",
        &Attrs::new()
            .with("style", "position: relative;")
            .with("id", "locate-control"),
        Some(&input),
    );
    div(
        "phui-box diffusion-profile-locate",
        &div(
            "phui-form-view",
            &div(
                "aphront-form-control grouped aphront-form-control-typeahead \
                 aphront-form-control-nolabel",
                &div("aphront-form-input", &control),
            ),
        ),
    )
}

/// The repository home in the Phabricator style.
#[expect(
    clippy::too_many_lines,
    reason = "PHP renders it in one method, whose order the metadata follows"
)]
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    context: Context,
    query: Option<&str>,
) -> Result<Response, PageError> {
    if let Some(reason) = page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("query parameters"));
    }
    let repository = &context.repository;
    if repository.subject().space.clone().flatten().is_some() {
        return Err(PageError::Fallback("repositories in spaces"));
    }
    let status = status(&context)?;
    let policy = view_policy(&context)?;
    if context.default_branch() != context.branch {
        return Err(PageError::Fallback("a branch other than the default one"));
    }
    let Some((empty_title, empty_message)) = empty_reason(state, &context).await? else {
        return Err(PageError::Fallback("a repository home with content"));
    };
    if is_flagged(state, viewer, &context).await? {
        return Err(PageError::Fallback("flagged objects"));
    }
    if viewer
        .can_see_applications(state, &["PhabricatorFlagsApplication"])
        .await?
        .contains(&false)
    {
        return Err(PageError::Fallback("viewers who can't use flags"));
    }
    let image = profile_image(state, &context).await?;
    let description = match repository
        .detail("description")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
    {
        Some(text) => Some(
            crate::remarkup::render_phui(state, &viewer.user.viewer(), &[text])
                .await?
                .remove(0),
        ),
        None => None,
    };
    let chrome = Chrome::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    // `loadDiffusionContext()`, then the controller.
    resources.require("diffusion-repository-css");
    resources.require("diffusion-css");
    let search = search_form(&mut resources, viewer, &context);
    let locate = locate_file(&mut resources, &context);

    // `PHUITwoColumnView`: the (empty) columns, the footer, the header.
    let base = repository.uri();
    let actions = [
        Action {
            icon: Some("fa-cogs".to_owned()),
            ..Action::link("Manage Repository", format!("{base}manage/"))
        },
        Action {
            icon: Some("fa-flag".to_owned()),
            workflow: true,
            ..Action::link(
                "Flag For Later",
                format!("/flag/edit/{}/", repository.phid.as_str()),
            )
        },
    ];
    let actions_button = Button {
        tag: "a",
        text: Some("Actions".to_owned()),
        icon: Some(Icon::new("fa-bars")),
        color: Some("grey"),
        ..Button::default()
    }
    .class("mmr")
    .dropdown_menu(&mut resources, &actions);
    let mut clone_button = Button {
        text: Some("Clone".to_owned()),
        icon: Some(Icon::new("fa-download")),
        color: Some("green"),
        ..Button::link(context.uri("clone", Link::default()))
    };
    clone_button.view.workflow = true;
    let right = format!(
        "{}{}",
        actions_button.render(&mut resources),
        clone_button.render(&mut resources)
    );
    resources.require("phui-left-right-css");
    let bar = TagView {
        classes: vec!["diffusion-action-bar".to_owned()],
        ..TagView::default()
    }
    .render(
        &mut resources,
        "div",
        Attrs::new().with("class", "phui-left-right-view"),
        Some(&div(
            "phui-lr-container",
            &format!(
                "{}{}",
                div("phui-left-view", &locate),
                div("phui-right-view", &right)
            ),
        )),
    );
    let mut footer = bar;
    if let Some(mut description) = description {
        crate::remarkup::number_marks(&mut resources, &mut description);
        let mut description_box = ObjectBox::new();
        description_box
            .classes
            .push("diffusion-profile-description".to_owned());
        description_box.children = Box::new(move |resources: &mut Resources| {
            resources.require("phui-property-list-view-css");
            div(
                "phui-property-list-section",
                &div(
                    "phui-property-list-text-content",
                    &div("phabricator-remarkup", &description),
                ),
            )
        });
        footer.push_str(&description_box.render(&mut resources));
    }
    footer.push_str(&crate::phui::layout::info_view_icon(
        &mut resources,
        "warning",
        Some(empty_title),
        Some(&crate::diff_html::escape(&empty_message)),
    ));
    let header = Header {
        profile: true,
        image: Some((
            image,
            Some(format!("/diffusion/picture/{}/", repository.id)),
        )),
        action_items: vec![search],
        status: Some(Tag {
            name: status.2.to_owned(),
            icon: Some(status.0.to_owned()),
            color: Some(status.1.to_owned()),
            view: TagView::default(),
        }),
        policy: Some((
            repository.phid.as_str().to_owned(),
            policy.0.to_owned(),
            policy.1.to_owned(),
        )),
        classes: vec!["diffusion-profile-header".to_owned()],
        ..Header::new(repository.name.clone())
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column_footer(&mut resources, &header, &footer);
    let page = Page {
        title: format!("{} \u{b7} {}", repository.name, repository.display_name()),
        application: &DIFFUSION,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: DIFFUSION.name.to_owned(),
                href: Some("/diffusion/".to_owned()),
                icon: Some(DIFFUSION.icon.to_owned()),
            },
            Crumb {
                name: format!("{} ({})", repository.name, context.branch),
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
