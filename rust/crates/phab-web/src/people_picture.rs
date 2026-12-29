//! The profile picture form (`GET /people/picture/<id>/`,
//! `PhabricatorPeopleProfilePictureController`) in the Phabricator style:
//! a button per picture the user may pick (the current one, the builtin
//! images, the default picture), each a form of its own, and the upload
//! form. Its posts are [`crate::people_admin::picture()`]'s.
//!
//! Left to PHP (`421`): forms whose builtin images don't exist yet
//! (`PhabricatorFile::loadBuiltin()` writes them, with new random keys and
//! PHIDs: two runs differ), users with external accounts which have a
//! picture of their own (the provider's name and the account's policies),
//! pictures whose visibility Rust can't tell (files of other authors with
//! custom policies, transforms of files the viewer may not see), and what
//! the profile frame leaves to PHP.

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_files::File;
use phab_core::Phid;
use serde_json::json;

use crate::error::PageError;
use crate::people_profile::ProfileFrame;
use crate::phui::form::{self, Control};
use crate::phui::page::{self, Chrome};
use crate::phui::views::{Header, ObjectBox};
use crate::phui::{Attrs, Resources, javelin_tag, phutil_tag};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorPHIDConstants::PHID_VOID`: the choice of the default
/// picture.
const PHID_VOID: &str = "PHID-VOID-00000000000000000000";

/// The builtin images the form offers, in its order.
const BUILTINS: [&str; 9] = [
    "user1.png",
    "user2.png",
    "user3.png",
    "user4.png",
    "user5.png",
    "user6.png",
    "user7.png",
    "user8.png",
    "user9.png",
];

/// `PhabricatorFile::getTransformableImageFormats()`: PHP's `gd` has
/// JPEG, PNG and GIF.
const FORMATS: &str = "jpg, png, gif";

/// Whether `viewer` may see `file` by what Rust knows of the file alone:
/// builtin files and profile pictures are open to everyone
/// (`getPolicy()`), authors see theirs (`hasAutomaticCapability()`), and
/// the policies every user passes. `false` is "Rust can't tell": the file
/// may be visible through an object it is attached to.
fn plainly_visible(file: &File, viewer: &WebUser) -> bool {
    file.is_builtin()
        || file.metadata_truthy("profile")
        || file.author_phid.as_ref() == Some(&viewer.user.phid)
        || matches!(file.view_policy.as_str(), "public" | "users")
        || file.view_policy == viewer.user.phid.as_str()
}

/// `PhabricatorFileQuery` of one file for `viewer`: `None` when it doesn't
/// exist; a fallback when Rust can't tell whether the viewer sees it (or
/// PHP would reject it for the original it is a transform of).
pub(crate) async fn visible_file<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phid: &Phid,
) -> Result<Option<File>, PageError> {
    let database = state.database();
    let Some(file) = phab_app_files::load_by_phids(database, std::slice::from_ref(phid))
        .await?
        .into_iter()
        .next()
    else {
        return Ok(None);
    };
    // `willFilterPage()`: the original of a transform, the last row
    // winning (`mpull()`); a builtin's is `PHID-VOID`.
    let sql = format!(
        "SELECT originalPHID FROM {} WHERE transformedPHID = ? ORDER BY id",
        database.table("file", "file_transformedfile")
    );
    let original = column(state, &sql, phid.as_str(), "originalPHID")
        .await?
        .pop()
        .flatten();
    if let Some(original) = original.filter(|original| original != PHID_VOID) {
        let original = phab_app_files::load_by_phids(database, &[Phid::new(original)])
            .await?
            .into_iter()
            .next();
        // Who sees the original sees its transforms.
        return match original {
            Some(original) if plainly_visible(&original, viewer) => Ok(Some(file)),
            _ => Err(PageError::Fallback(
                "profile pictures transformed from files Rust can't show",
            )),
        };
    }
    if plainly_visible(&file, viewer) {
        Ok(Some(file))
    } else {
        Err(PageError::Fallback("profile pictures Rust can't show"))
    }
}

/// The nullable text `name` of the rows `sql` selects with `value` bound.
async fn column<S: WebState>(
    state: &S,
    sql: &str,
    value: &str,
    name: &str,
) -> Result<Vec<Option<String>>, PageError> {
    let database = state.database();
    let rows = phab_db::sqlx::query(sql)
        .bind(value)
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    Ok(rows
        .iter()
        .map(|row| phab_db::rows::opt_text(row, name))
        .collect::<Result<_, _>>()?)
}

/// `isTransformableImage()`: a viewable image type `gd` reads.
pub(crate) fn is_transformable(file: &File, config: &phab_core::Config) -> bool {
    file.viewable_mime_type(config).is_some_and(|mime_type| {
        ["image/gif", "image/png", "image/jpg", "image/jpeg"]
            .iter()
            .any(|prefix| mime_type.starts_with(prefix))
    })
}

/// A picture the form offers: the PHID its form posts, its URI and its
/// tooltip.
struct Choice {
    phid: String,
    uri: String,
    tip: String,
}

/// `$images[$phid] = ...`: a PHID already offered keeps its place.
fn offer(choices: &mut Vec<Choice>, choice: Choice) {
    if let Some(known) = choices.iter_mut().find(|known| known.phid == choice.phid) {
        *known = choice;
    } else {
        choices.push(choice);
    }
}

/// The pictures of `user`'s form, in PHP's order, and whether the first is
/// the current one.
async fn choices<S: WebState>(
    state: &S,
    viewer: &WebUser,
    user: &phab_auth::User,
) -> Result<(Vec<Choice>, bool), PageError> {
    let database = state.database();
    let config = state.config();
    let key = |name: &str| {
        phab_app_project::typeahead::builtin_file_key(name)
            .map_err(|_| PageError::Fallback("builtin image keys Rust can't compute"))
    };
    let mut keys = BUILTINS
        .iter()
        .map(|name| key(name))
        .collect::<Result<Vec<_>, _>>()?;
    let profile_key = key("profile.png")?;
    keys.push(profile_key.clone());
    let builtins = phab_app_files::load_builtins(database, &keys).await?;
    let builtin = |key: &str| {
        builtins
            .get(key)
            .ok_or(PageError::Fallback("builtin images PHP must write"))
    };

    // The user's default picture, as the viewer sees it, else the builtin
    // `profile.png`.
    let sql = format!(
        "SELECT defaultProfileImagePHID FROM {} WHERE phid = ?",
        database.table("user", "user")
    );
    let default_phid = column(state, &sql, user.phid.as_str(), "defaultProfileImagePHID")
        .await?
        .pop()
        .flatten();
    let default = match default_phid.filter(|phid| !phid.is_empty()) {
        Some(phid) => visible_file(state, viewer, &Phid::new(phid)).await?,
        None => None,
    };
    let default_uri = match default {
        Some(file) => file.best_uri(config),
        None => builtin(&profile_key)?.best_uri(config),
    };

    let mut choices = Vec::new();
    let mut has_current = false;
    if let Some(current) = user
        .profile_image_phid
        .as_ref()
        .filter(|phid| !phid.as_str().is_empty())
        && let Some(file) = visible_file(state, viewer, current).await?
        && is_transformable(&file, config)
    {
        has_current = true;
        choices.push(Choice {
            phid: current.as_str().to_owned(),
            uri: file.best_uri(config),
            tip: "Current Picture".to_owned(),
        });
    }
    for key in &keys[..BUILTINS.len()] {
        let file = builtin(key)?;
        offer(
            &mut choices,
            Choice {
                phid: file.phid.as_str().to_owned(),
                uri: file.best_uri(config),
                tip: "Builtin Image".to_owned(),
            },
        );
    }

    // The external accounts' pictures: an account without its own loads
    // the builtin `profile.png` (`needImages()`), and isn't offered.
    let sql = format!(
        "SELECT profileImagePHID FROM {} WHERE userPHID = ?",
        database.table("user", "user_externalaccount")
    );
    let accounts = column(state, &sql, user.phid.as_str(), "profileImagePHID").await?;
    if accounts
        .iter()
        .any(|image| image.as_deref().is_some_and(|image| !image.is_empty()))
    {
        return Err(PageError::Fallback("pictures of external accounts"));
    }
    if !accounts.is_empty() {
        builtin(&profile_key)?;
    }

    offer(
        &mut choices,
        Choice {
            phid: PHID_VOID.to_owned(),
            uri: default_uri,
            tip: "Default Picture".to_owned(),
        },
    );
    Ok((choices, has_current))
}

/// The page of the form, in the Phabricator style.
pub(crate) async fn form<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    user: phab_auth::User,
) -> Result<Response, PageError> {
    let config = state.config();
    let (choices, has_current) = choices(state, viewer, &user).await?;
    let frame = ProfileFrame::load(state, viewer, user).await?;
    let chrome = Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    resources.require("people-profile-css");
    resources.init_behavior("phabricator-tooltips");
    let csrf = viewer.csrf_token.clone();
    let mut buttons = buttons(&mut resources, &csrf, &choices);
    let name = frame.user.user_name.clone();
    let done = format!("/p/{name}/");
    let mut controls = Vec::new();
    if has_current && !buttons.is_empty() {
        controls.push(Control::Markup {
            label: "Current Picture".to_owned(),
            html: buttons.remove(0),
        });
    }
    controls.push(Control::Markup {
        label: "Use Picture".to_owned(),
        html: buttons.concat(),
    });
    // `newNavigation()`: the picture item.
    resources.require("people-picture-menu-item-css");
    // `buildProfileHeader()`.
    resources.require("project-view-css");
    let header = frame.header(&mut resources, viewer)?;
    let user_name = viewer.user.user_name.clone();
    let mut form_box = ObjectBox::new();
    form_box.header = Some(Header::new("Edit Profile Picture"));
    form_box.background = Some("phui-box-blue-property".to_owned());
    let layout_name = user_name.clone();
    form_box.children = Box::new(move |resources: &mut Resources| {
        form::layout_view(resources, &layout_name, &controls)
    });
    let form_box = form_box.render(&mut resources);
    let upload_box = upload_box(&mut resources, (csrf, user_name), done);
    let body = crate::phui::views::two_column_with_footer(
        &mut resources,
        &["project-view-home", "project-view-people-home"],
        "",
        "",
        &header,
        &format!("{form_box}{upload_box}"),
    );
    let page = frame.page(
        "Edit Profile Picture".to_owned(),
        ("Manage", Some("Edit Profile Picture")),
        crate::people_search::navigation_for(viewer),
    );
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}

/// A form per picture, each drawn as PHP builds it, before the page: a
/// hidden `phid` and the picture's button with its tooltip.
fn buttons(resources: &mut Resources, csrf: &str, choices: &[Choice]) -> Vec<String> {
    choices
        .iter()
        .map(|choice| {
            let image = phutil_tag(
                "img",
                &Attrs::new()
                    .with("height", "50")
                    .with("width", "50")
                    .with("src", choice.uri.as_str()),
                None,
            );
            let button = javelin_tag(
                resources,
                "button",
                Attrs::new()
                    .with("class", "button-grey profile-image-button")
                    .with("sigil", "has-tooltip")
                    .with("meta", json!({ "tip": choice.tip, "size": 300 })),
                Some(&image),
            );
            let input = phutil_tag(
                "input",
                &Attrs::new()
                    .with("type", "hidden")
                    .with("name", "phid")
                    .with("value", choice.phid.as_str()),
                None,
            );
            page::form(
                resources,
                csrf,
                Attrs::new()
                    .with("class", "profile-image-form")
                    .with("method", "POST"),
                &format!("{input}{button}"),
            )
        })
        .collect()
}

/// The box of the upload form (`multipart/form-data`), its file control
/// marked "Required" as PHP marks it before any post.
fn upload_box(
    resources: &mut Resources,
    (csrf, user_name): (String, String),
    done: String,
) -> String {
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
            cancel_uri: done,
        },
    ];
    let mut upload_box = ObjectBox::new();
    upload_box.header = Some(Header::new("Upload New Picture"));
    upload_box.background = Some("phui-box-blue-property".to_owned());
    upload_box.children = Box::new(move |resources: &mut Resources| {
        form::form_view_encoded(
            resources,
            (&csrf, &user_name),
            (None, Some("multipart/form-data")),
            &[],
            &upload,
        )
    });
    upload_box.render(resources)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice(phid: &str, tip: &str) -> Choice {
        Choice {
            phid: phid.to_owned(),
            uri: format!("/{phid}"),
            tip: tip.to_owned(),
        }
    }

    #[test]
    fn a_picture_offered_twice_keeps_its_place() {
        let mut choices = vec![choice("A", "Current Picture"), choice("B", "Builtin Image")];
        offer(&mut choices, choice("A", "Builtin Image"));
        offer(&mut choices, choice(PHID_VOID, "Default Picture"));
        let shown: Vec<(&str, &str)> = choices
            .iter()
            .map(|choice| (choice.phid.as_str(), choice.tip.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                ("A", "Builtin Image"),
                ("B", "Builtin Image"),
                (PHID_VOID, "Default Picture")
            ]
        );
    }
}
