//! A project's picture form (`GET /project/picture/<id>/`,
//! `PhabricatorProjectEditPictureController`) in the Phabricator style: a
//! button per picture the project may take (the current one, the builtin
//! images, the default picture), each a form of its own, the "Use Icon and
//! Color" form posted to `/file/compose/` first, the icon composer's form
//! and the upload form. Its posts are
//! [`crate::project_members::picture()`]'s.
//!
//! The builtin images are the files of PHP's
//! `resources/builtin/projects/v3/`, in the order `FileFinder` lists them:
//! `find`'s, which is the order the file system gives the directory's
//! entries. Rust reads the same directory of PHP's tree (the app volume it
//! mounts, as it reads Celerity's map), so it lists them as `find` does in
//! PHP's container.
//!
//! Left to PHP (`421`): forms whose builtin images don't exist yet
//! (`PhabricatorFile::loadBuiltin()` writes them, with random keys and
//! PHIDs, and the icon and color one with PHP's image library), a builtin
//! directory Rust can't list as `find` does (unreadable, with
//! subdirectories or names which aren't UTF-8), current pictures whose
//! visibility Rust can't tell, and what [`ProjectMenu`] refuses
//! (subprojects, milestones, spaces).

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_project::{Project, typeahead as projects};
use serde_json::json;
use std::path::PathBuf;

use crate::error::PageError;
use crate::phui::form::{self, Control};
use crate::phui::page::{self, Chrome, Page, SideNav};
use crate::phui::views::ObjectBox;
use crate::phui::{Attrs, Resources, javelin_tag, phutil_tag};
use crate::project_profile::ProjectMenu;
use crate::project_search::PROJECTS;
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorPHIDConstants::PHID_VOID`: the choice of the default
/// picture.
const PHID_VOID: &str = "PHID-VOID-00000000000000000000";

/// `PhabricatorFile::getTransformableImageFormats()`: PHP's `gd` has
/// JPEG, PNG and GIF.
pub(crate) const FORMATS: &str = "jpg, png, gif";

/// The reason of the builtin directories Rust can't list as `find` does.
const UNLISTED: &str = "builtin project images Rust can't list as PHP";

/// The builtin directory of PHP's tree: next to the configuration
/// (`PHAB_CONFIG_DIR`, `conf/local`), else the checkout's, where the tests
/// run.
fn builtin_root() -> PathBuf {
    let config = std::env::var_os("PHAB_CONFIG_DIR").map_or_else(
        || PathBuf::from("/app/phabricator/conf/local"),
        PathBuf::from,
    );
    let installed = config.join("../../resources/builtin/projects/v3");
    // Debug builds and tests run from the checkout read its tree; release
    // builds read only the installed one.
    #[cfg(debug_assertions)]
    if !installed.is_dir() {
        return PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../resources/builtin/projects/v3"
        ));
    }
    installed
}

/// `FileFinder($root)->withType('f')->withFollowSymlinks(true)->find()`:
/// `find -L . -type f`, which prints a directory's entries in the order
/// the file system reads them (`readdir()`), as `read_dir()` does. Links
/// are followed (a broken one is no file); `None` for what `find` would
/// list otherwise (subdirectories, which it walks) or Rust can't name.
pub(crate) fn list_builtins(root: &std::path::Path) -> Option<Vec<String>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(root).ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name().into_string().ok()?;
        match std::fs::metadata(entry.path()) {
            Ok(metadata) if metadata.is_file() => names.push(name),
            Ok(metadata) if metadata.is_dir() => return None,
            Ok(_) => {}
            // `find -L` reports a link it can't follow as a link.
            Err(_) if entry.file_type().ok()?.is_symlink() => {}
            Err(_) => return None,
        }
    }
    Some(names)
}

/// A picture the form offers: the PHID its form posts, its URI and its
/// tooltip.
pub(crate) struct Choice {
    pub(crate) phid: String,
    pub(crate) uri: String,
    pub(crate) tip: &'static str,
}

/// `$images[$phid] = ...`: a PHID already offered keeps its place.
fn offer(choices: &mut Vec<Choice>, choice: Choice) {
    if let Some(known) = choices.iter_mut().find(|known| known.phid == choice.phid) {
        *known = choice;
    } else {
        choices.push(choice);
    }
}

/// `getDisplayIconComposeColor()` of a project which is no milestone.
fn compose_color(color: &str) -> &str {
    match color {
        "grey" => "charcoal",
        "checkered" => "backdrop",
        color => color,
    }
}

/// `getDisplayColor()`: a milestone's is its parent's `getColor()`, which
/// is "disabled" for archived projects.
pub(crate) fn display_color<'a>(project: &'a Project, parent: Option<&'a Project>) -> &'a str {
    let display = crate::project_profile::member_source(project, parent);
    if display.is_archived() {
        "disabled"
    } else {
        &display.color
    }
}

/// What the form shows: its pictures in PHP's order, whether the first is
/// the current one, and the "Use Icon and Color" form's icon, color and
/// picture.
struct Pictures {
    choices: Vec<Choice>,
    has_current: bool,
    compose: (String, String, String),
}

async fn pictures<S: WebState>(
    state: &S,
    viewer: &WebUser,
    project: &Project,
    parent: Option<&Project>,
) -> Result<Pictures, PageError> {
    let database = state.database();
    let config = state.config();
    let key = |name: &str| {
        projects::builtin_file_key(name)
            .map_err(|_| PageError::Fallback("builtin image keys Rust can't compute"))
    };
    let icons = projects::Icons::load(config);
    // `getIconImage($project->getIcon())`: the default picture.
    let default_name = icons.builtin_image(project).ok_or(PageError::Fallback(
        "a project icon image which is not a string",
    ))?;
    let default_key = key(&default_name)?;
    let names = list_builtins(&builtin_root()).ok_or(PageError::Fallback(UNLISTED))?;
    let mut keys = names
        .iter()
        .map(|name| key(&format!("projects/v3/{name}")))
        .collect::<Result<Vec<_>, _>>()?;
    let Some(serde_json::Value::String(compose_icon)) = icons.display_icon(project) else {
        return Err(PageError::Fallback("a project icon which is not a string"));
    };
    let compose_color = compose_color(display_color(project, parent)).to_owned();
    let compose_key = projects::compose_icon_file_key(&compose_icon, &compose_color)
        .map_err(|_| PageError::Fallback("builtin image keys Rust can't compute"))?;
    keys.push(default_key.clone());
    keys.push(compose_key.clone());
    let builtins = phab_app_files::load_builtins(database, &keys).await?;
    let builtin = |key: &str| {
        builtins
            .get(key)
            .ok_or(PageError::Fallback("builtin images PHP must write"))
    };
    let default_uri = builtin(&default_key)?.best_uri(config);
    let compose_uri = builtin(&compose_key)?.best_uri(config);

    let mut choices = Vec::new();
    let mut has_current = false;
    let current = projects::load_profile_images(database, std::slice::from_ref(&project.phid))
        .await?
        .remove(&project.phid);
    if let Some(current) = current
        && let Some(file) = crate::people_picture::visible_file(state, viewer, &current).await?
        && crate::people_picture::is_transformable(&file, config)
    {
        has_current = true;
        choices.push(Choice {
            phid: current.as_str().to_owned(),
            uri: file.best_uri(config),
            tip: "Current Picture",
        });
    }
    for key in &keys[..names.len()] {
        let file = builtin(key)?;
        offer(
            &mut choices,
            Choice {
                phid: file.phid.as_str().to_owned(),
                uri: file.best_uri(config),
                tip: "Builtin Image",
            },
        );
    }
    offer(
        &mut choices,
        Choice {
            phid: PHID_VOID.to_owned(),
            uri: default_uri,
            tip: "Default Picture",
        },
    );
    Ok(Pictures {
        choices,
        has_current,
        compose: (compose_icon, compose_color, compose_uri),
    })
}

/// The page of the form, in the Phabricator style.
#[expect(
    clippy::too_many_lines,
    reason = "PHP builds the page in one method, whose order the metadata and IDs follow"
)]
pub(crate) async fn form<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    id: i64,
) -> Result<Response, PageError> {
    let config = state.config();
    let menu = ProjectMenu::load(state, viewer, id, "project.manage").await?;
    let project = menu.project();
    let Pictures {
        choices,
        has_current,
        compose: (compose_icon, compose_color, compose_uri),
    } = pictures(state, viewer, project, menu.parent()).await?;
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    resources.require("people-profile-css");
    resources.init_behavior("phabricator-tooltips");
    let csrf = viewer.csrf_token.clone();
    let mut buttons = buttons(&mut resources, &csrf, &choices);
    let mut controls = Vec::new();
    if has_current && !buttons.is_empty() {
        controls.push(Control::Markup {
            label: "Current Picture".to_owned(),
            html: buttons.remove(0),
        });
    }
    // `renderDefaultForm()`.
    let default_form = {
        let image = image(&compose_uri);
        let button = javelin_tag(
            &mut resources,
            "button",
            Attrs::new()
                .with("class", "button-grey profile-image-button")
                .with("sigil", "has-tooltip")
                .with("meta", json!({ "tip": "Use Icon and Color", "size": 300 })),
            Some(&image),
        );
        let inputs: String = [
            ("projectPHID", project.phid.as_str()),
            ("icon", compose_icon.as_str()),
            ("color", compose_color.as_str()),
        ]
        .iter()
        .map(|(name, value)| hidden(name, value))
        .collect();
        page::form(
            &mut resources,
            &csrf,
            Attrs::new()
                .with("class", "profile-image-form")
                .with("method", "POST")
                .with("action", "/file/compose/"),
            &format!("{inputs}{button}"),
        )
    };
    controls.push(Control::Markup {
        label: "Use Picture".to_owned(),
        html: format!("{default_form}{}", buttons.concat()),
    });
    let launch_id = resources.unique_id();
    let input_id = resources.unique_id();
    resources.init_behavior_with(
        "launch-icon-composer",
        json!({ "launchID": launch_id, "inputID": input_id }),
    );
    let compose_button = javelin_tag(
        &mut resources,
        "button",
        Attrs::new()
            .with("class", "button-grey")
            .with("id", launch_id.as_str())
            .with("sigil", "icon-composer"),
        Some("Choose Icon and Color..."),
    );
    let compose_input = javelin_tag(
        &mut resources,
        "input",
        Attrs::new()
            .with("type", "hidden")
            .with("id", input_id.as_str())
            .with("name", "phid"),
        None,
    );
    let compose_form = page::form(
        &mut resources,
        &csrf,
        Attrs::new()
            .with("class", "profile-image-form")
            .with("method", "POST"),
        &format!("{compose_input}{compose_button}"),
    );
    controls.push(Control::Markup {
        label: "Custom".to_owned(),
        html: compose_form,
    });
    let manage_uri = format!("/project/manage/{id}/");
    let user_name = viewer.user.user_name.clone();
    let upload = vec![
        Control::Captioned(
            Box::new(Control::Required(Box::new(Control::File {
                label: "Upload Picture".to_owned(),
                name: "picture".to_owned(),
            }))),
            crate::diff_html::escape(&format!("Supported formats: {FORMATS}")),
        ),
        Control::SubmitCancel {
            value: "Upload Picture".to_owned(),
            cancel_uri: manage_uri,
        },
    ];
    let mut form_box = ObjectBox::new();
    form_box.header_text = Some("Edit Project Picture".to_owned());
    let layout_name = user_name.clone();
    form_box.children = Box::new(move |resources: &mut Resources| {
        form::layout_view(resources, &layout_name, &controls)
    });
    let mut upload_box = ObjectBox::new();
    upload_box.header_text = Some("Upload New Picture".to_owned());
    let upload_csrf = csrf.clone();
    upload_box.children = Box::new(move |resources: &mut Resources| {
        form::form_view_encoded(
            resources,
            (&upload_csrf, &user_name),
            (None, Some("multipart/form-data")),
            &[],
            &upload,
        )
    });
    // `newNavigation()`, before the page renders: the menu's picture item.
    resources.require("people-picture-menu-item-css");
    let body = format!(
        "{}{}",
        form_box.render(&mut resources),
        upload_box.render(&mut resources)
    );
    let page = Page {
        title: "Edit Project Picture".to_owned(),
        application: &PROJECTS,
        crumb_actions: Vec::new(),
        crumbs: Vec::new(),
        crumbs_border: false,
        nav: Some(SideNav {
            items: menu.items.clone(),
            profile_menu: true,
        }),
        application_menu: menu.items.clone(),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}

fn image(uri: &str) -> String {
    phutil_tag(
        "img",
        &Attrs::new()
            .with("height", "50")
            .with("width", "50")
            .with("src", uri),
        None,
    )
}

fn hidden(name: &str, value: &str) -> String {
    phutil_tag(
        "input",
        &Attrs::new()
            .with("type", "hidden")
            .with("name", name)
            .with("value", value),
        None,
    )
}

/// A form per picture, each drawn as PHP builds it, before the page: a
/// hidden `phid` and the picture's button with its tooltip.
pub(crate) fn buttons(resources: &mut Resources, csrf: &str, choices: &[Choice]) -> Vec<String> {
    choices
        .iter()
        .map(|choice| {
            let image = image(&choice.uri);
            let button = javelin_tag(
                resources,
                "button",
                Attrs::new()
                    .with("class", "button-grey profile-image-button")
                    .with("sigil", "has-tooltip")
                    .with("meta", json!({ "tip": choice.tip, "size": 300 })),
                Some(&image),
            );
            page::form(
                resources,
                csrf,
                Attrs::new()
                    .with("class", "profile-image-form")
                    .with("method", "POST"),
                &format!("{}{button}", hidden("phid", &choice.phid)),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_are_listed_in_the_directorys_order() {
        let root = builtin_root();
        let names = list_builtins(&root).expect("the checkout's builtin images");
        let read: Vec<String> = std::fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, read);
        assert!(names.iter().any(|name| name == "briefcase.png"));
    }

    #[test]
    fn directories_and_broken_links_are_listed_as_find_lists_them() {
        let dir = std::env::temp_dir().join(format!("phab-builtins-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.png"), b"a").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.join("missing.png"), dir.join("broken.png")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.join("a.png"), dir.join("link.png")).unwrap();
        let mut names = list_builtins(&dir).unwrap();
        names.sort();
        assert_eq!(names, ["a.png", "link.png"]);
        std::fs::create_dir(dir.join("sub")).unwrap();
        assert_eq!(list_builtins(&dir), None);
        assert_eq!(list_builtins(&dir.join("none")), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn archived_projects_and_their_milestones_display_as_disabled() {
        let project = |id: i64, status: &str, color: &str, milestone: Option<i64>| Project {
            id,
            phid: phab_core::Phid::new(format!("PHID-PROJ-{id}")),
            name: format!("P{id}"),
            status: status.to_owned(),
            icon: "project".to_owned(),
            color: color.to_owned(),
            view_policy: "users".to_owned(),
            edit_policy: "users".to_owned(),
            join_policy: "users".to_owned(),
            parent_phid: milestone.map(|_| phab_core::Phid::new("PHID-PROJ-1")),
            milestone_number: milestone,
            primary_slug: None,
            space_phid: None,
        };
        let parent = project(1, "100", "blue", None);
        assert_eq!(display_color(&parent, None), "disabled");
        let milestone = project(2, "0", "red", Some(1));
        assert_eq!(display_color(&milestone, Some(&parent)), "disabled");
        let active = project(1, "0", "blue", None);
        assert_eq!(display_color(&milestone, Some(&active)), "blue");
        assert_eq!(display_color(&active, None), "blue");
    }

    #[test]
    fn compose_colors_as_php() {
        assert_eq!(compose_color("grey"), "charcoal");
        assert_eq!(compose_color("checkered"), "backdrop");
        assert_eq!(compose_color("blue"), "blue");
    }
}
