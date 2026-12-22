//! The repository home (`/source/<x>/`, `/diffusion/<x>/`) in the
//! Phabricator style: `DiffusionRepositoryController` as PHP renders it:
//! the profile header with the search form (and the branch tag of a
//! branch other than the default one), the action bar ("Locate File", the
//! branch menu, the actions and "Clone") and the description; then, for a
//! branch with content, the listing of its root in a box
//! ([`super::browse_page`]) and its README, with the tabs, or else why
//! there is nothing to browse ("No Default Branch", "No Such Branch",
//! "Empty Repository"). The two-column view renders its footer before its
//! header, so the header's metadata comes last.
//!
//! Left to PHP (`421`), on top of what [`super::Context`], the chrome and
//! the listing ([`super::browse_page::listing()`]) leave it: query
//! strings, repositories importing, in read-only mode, in a space, with a
//! profile image or a view policy other than "All Users" or public, and
//! repositories the viewer flagged.

use axum::http::HeaderMap;
use axum::response::Response;
use phab_core::php as core_php;
use serde_json::{Value, json};

use super::phabricator::{self, Last};
use super::{Context, Link};
use crate::error::PageError;
use crate::phui::page::{self, Chrome};
use crate::phui::views::{Action, Button, Header, Icon, ObjectBox, Tag};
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

/// The icon and short name (`getShortName()`) of the view policies Rust
/// names in the header.
fn view_policy(context: &Context) -> Result<(&'static str, &'static str), PageError> {
    match context
        .repository
        .subject()
        .policies
        .get(&phab_policy::Capability::VIEW)
        .map(String::as_str)
    {
        Some("users") | None => Ok(("fa-users", "All Users")),
        Some("public") => Ok(("fa-globe", "Public")),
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

/// `renderSearchForm()`: the "Pattern Search" form of the header, which
/// searches `path`, with the request's `grep` as its value (none without
/// one; an empty `?grep=` is an empty value).
pub(super) fn search_form(
    resources: &mut Resources,
    viewer: &WebUser,
    context: &Context,
    (path, grep): (&str, Option<&str>),
) -> String {
    resources.require("diffusion-icons-css");
    resources.require("diffusion-css");
    let action = context.uri(
        "browse",
        Link {
            path: Some(path),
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
            .with("placeholder", "Pattern Search")
            .with("value", grep.map(str::to_owned)),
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

/// What `buildNormalContent()` shows of a branch with content: the
/// listing of its root, its README and its branches.
struct Content {
    stable: super::Stable,
    paths: Vec<Value>,
    readme: Option<super::browse_page::Readme>,
    /// The open branches, and whether there are more than the menu
    /// shows.
    branches: (Vec<String>, bool),
}

/// `getBranchLimit()`.
const BRANCH_LIMIT: usize = 15;

impl Content {
    async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        context: &Context,
    ) -> Result<Self, PageError> {
        let stable = context.stable().await?;
        let result = context
            .call(
                &phab_app_diffusion::query::Query(phab_app_diffusion::browse_query::BrowseQuery),
                json!({
                    "commit": context.commit().await?,
                    "path": context.path,
                    "limit": super::PAGE_SIZE + 1,
                }),
            )
            .await?;
        let paths = super::browse_page::listing(state, context, &result).await?;
        let readme = super::browse_page::readme(state, viewer, context, &stable, &paths).await?;
        let found = context
            .call(
                &phab_app_diffusion::query::Query(phab_app_diffusion::branch_query::BranchQuery),
                json!({"closed": false, "limit": BRANCH_LIMIT + 1}),
            )
            .await?;
        let mut branches: Vec<String> = found
            .as_array()
            .map(|found| {
                found
                    .iter()
                    .filter_map(|branch| branch.get("shortName")?.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let more = branches.len() > BRANCH_LIMIT;
        branches.truncate(BRANCH_LIMIT);
        Ok(Self {
            stable,
            paths,
            readme,
            branches: (branches, more),
        })
    }

    /// `buildBranchList()`: the "Branch" menu, none without branches.
    fn branch_button(&self, resources: &mut Resources, context: &Context) -> Option<Button> {
        let (branches, more) = &self.branches;
        if branches.is_empty() {
            return None;
        }
        let mut actions: Vec<Action> = branches
            .iter()
            .map(|branch| Action {
                icon: Some("fa-code-fork".to_owned()),
                ..Action::link(
                    branch.clone(),
                    context.uri(
                        "browse",
                        Link {
                            branch: Some(branch),
                            ..Link::default()
                        },
                    ),
                )
            })
            .collect();
        if *more {
            actions.push(Action {
                kind: Some("type-divider"),
                ..Action::default()
            });
            actions.push(Action {
                icon: Some("fa-external-link".to_owned()),
                ..Action::link(
                    "See More Branches",
                    context.uri("branches", Link::default()),
                )
            });
        }
        Some(
            Button {
                tag: "a",
                text: Some(format!("Branch: {}", context.branch)),
                icon: Some(Icon::new("fa-code-fork")),
                color: Some("grey"),
                ..Button::default()
            }
            .class("mmr")
            .dropdown_menu(resources, &actions),
        )
    }

    /// The browse table in its box, then the README.
    fn render(self, resources: &mut Resources, context: &Context) -> String {
        let repository = &context.repository;
        let browse_uri = context.uri("browse", Link::default());
        let name = if context.branch.is_empty() {
            repository.name.clone()
        } else {
            format!("{} ({})", repository.name, context.branch)
        };
        let header = phutil_tag(
            "a",
            &Attrs::new()
                .with("href", browse_uri)
                .with("class", "diffusion-view-browse-header"),
            Some(&crate::diff_html::escape(&name)),
        );
        let mut browse_box = ObjectBox::new();
        browse_box.header = Some(Header {
            text_html: Some(header),
            ..Header::default()
        });
        browse_box.background = Some("phui-box-blue-property".to_owned());
        browse_box.collapsed = true;
        browse_box.classes.push("diffusion-mobile-view".to_owned());
        let Self {
            stable,
            paths,
            readme,
            ..
        } = self;
        browse_box.children = Box::new(move |resources: &mut Resources| {
            super::browse_page::browse_table(resources, context, &stable, &paths)
        });
        let mut html = browse_box.render(resources);
        if let Some(readme) = readme {
            html.push_str(&super::browse_page::readme_box(resources, readme));
        }
        html
    }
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
    let empty = empty_reason(state, &context).await?;
    let normal = match empty {
        Some(_) => None,
        None => Some(Content::load(state, viewer, &context).await?),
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
            crate::remarkup::render_phui_views(state, &viewer.user.viewer(), &[text])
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
    let search = search_form(&mut resources, viewer, &context, ("/", None));
    let locate = locate_file(&mut resources, &context);
    // `buildNormalContent()`: the branch menu renders now.
    let branch_button = normal.as_ref().and_then(|normal| {
        resources.require("diffusion-icons-css");
        normal.branch_button(&mut resources, &context)
    });
    Chrome::will_render(&mut resources);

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
            // `PhabricatorFlagsUIEventListener`: no flags for a
            // logged-out visitor.
            disabled: viewer.is_anonymous(),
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
        "{}{}{}",
        branch_button
            .map(|button| button.render(&mut resources))
            .unwrap_or_default(),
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
    match (&empty, normal) {
        (Some((title, message)), _) => footer.push_str(&crate::phui::layout::info_view_icon(
            &mut resources,
            "warning",
            Some(title),
            Some(&crate::diff_html::escape(message)),
        )),
        (None, Some(normal)) => footer.push_str(&normal.render(&mut resources, &context)),
        (None, None) => {}
    }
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
            ..Tag::default()
        }),
        policy: Some((
            repository.phid.as_str().to_owned(),
            policy.0.to_owned(),
            policy.1.to_owned(),
        )),
        tags: if context.default_branch() == context.branch {
            Vec::new()
        } else {
            vec![phabricator::branch_tag(&context)]
        },
        classes: vec!["diffusion-profile-header".to_owned()],
        ..Header::new(repository.name.clone())
    }
    .render(&mut resources);
    // The tabs show only when the page has content.
    let body = if empty.is_none() {
        let tabs = phabricator::tabs(&mut resources, &context, "code");
        crate::phui::views::two_column_tabs(&mut resources, &header, &tabs, &footer)
    } else {
        crate::phui::views::two_column_footer(&mut resources, &header, &footer)
    };
    let crumbs = phabricator::crumbs(&context, &Last::Home);
    let title = repository.name.clone();
    phabricator::render(
        state,
        headers,
        &chrome,
        &mut resources,
        (&context, &title, crumbs, Vec::new()),
        &body,
    )
}
