//! `/diffusion/picture/<id>/` (`DiffusionRepositoryProfilePictureController`):
//! the repository's picture. Rust saves the choice of the default picture
//! (`PHID-VOID`: the repository saved without a picture, no transaction),
//! after PHP's checks (the repository's 404, the policy exceptions of its
//! view and edit capabilities, the CSRF token).
//!
//! A file which doesn't exist gets PHP's unhandled exception page (its
//! controller calls `isTransformableImage()` on null).
//!
//! Left to PHP (`421`): the form, also after a post without a choice or
//! without `__form__` (it loads the builtin images with
//! `PhabricatorFile::loadBuiltin()`, which writes the files it lacks, with
//! new random keys: two PHP runs differ), uploads and every other picture
//! (a thumbnail made with PHP's image library, which Rust can't make byte
//! for byte), files the viewer can't see, workflow requests.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;

use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::state::WebState;
use crate::style::Style;

/// `PhabricatorPHIDConstants::PHID_VOID`: the form's choice of the default
/// picture.
const PHID_VOID: &str = "PHID-VOID-00000000000000000000";

/// The fields of requests PHP answers otherwise.
const UNSUPPORTED_FIELDS: &[&str] = &[
    "__quicksand__",
    "__ajax__",
    "__wflow__",
    "__metablock__",
    "__hisec__",
    "__dialog__",
];

/// Whether the file `phid` exists, whoever may see it.
async fn file_exists<S: WebState>(state: &S, phid: &str) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} WHERE phid = ?",
        database.table("file", "file")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(phid)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some())
}

/// `GET|POST /diffusion/picture/{id}/`.
pub(crate) async fn picture<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    Path(id): Path<String>,
    (method, style): (Method, Style),
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    super::require_login_at(&viewer, &id)?;
    let state = state.as_ref();
    // A plain `GET` of the form, in the Phabricator style.
    let plain_get = method == Method::GET
        && body.is_empty()
        && uri.query().is_none()
        && style == Style::Phabricator;
    let page_headers = headers.clone();
    let request = LoginRequest::new(method, uri, headers, &body);
    if UNSUPPORTED_FIELDS.iter().any(|field| request.exists(field)) {
        return Err(PageError::Fallback("Ajax and workflow requests"));
    }
    let repository = super::repository_form::editable(state, &viewer, &id).await?;
    let is_form_post = crate::project_edit_page::is_form_post_in(state, &viewer, &request, || {
        crate::error_pages::Controller::new(&super::dialogs::DIFFUSION_DIALOG, "/diffusion/")
    })
    .await?;
    if !is_form_post {
        if plain_get {
            return form(state, &viewer, &page_headers, &repository).await;
        }
        return Err(PageError::Fallback(
            "the repository picture form (builtin images)",
        ));
    }
    match request.str("phid") {
        Some(PHID_VOID) => {}
        // A file which doesn't exist: PHP calls `isTransformableImage()`
        // on the null its query gives. Nothing is written.
        Some(phid) if !phid.is_empty() && !file_exists(state, phid).await? => {
            return Err(PageError::Unhandled(Box::new(
                crate::error_pages::Unhandled {
                    class: "Error",
                    message: "Call to a member function isTransformableImage() on null".to_owned(),
                    controller: crate::error_pages::Controller::new(
                        &super::dialogs::DIFFUSION_DIALOG,
                        "/diffusion/",
                    ),
                    node_ids: 0,
                    metadata: Vec::new(),
                },
            )));
        }
        _ => {
            return Err(PageError::Fallback(
                "repository pictures (image transforms)",
            ));
        }
    }
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let database = state.database();
    let table = database.table("repository", "repository");
    // `setProfileImagePHID(null)` and `save()`: Lisk saves every column,
    // `details` serialized again by `json_encode()`.
    let row = phab_db::sqlx::query(&format!("SELECT details FROM {table} WHERE id = ?"))
        .bind(repository.id)
        .fetch_one(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let details = phab_db::rows::opt_text(&row, "details")?.unwrap_or_default();
    let details = match serde_json::from_str::<serde_json::Value>(&details) {
        Ok(value) => phab_core::php::json_encode(&phab_core::php::round_trip(&value)),
        Err(_) => return Err(PageError::Fallback("repository details which aren't JSON")),
    };
    let sql = format!(
        "UPDATE {table} SET profileImagePHID = NULL, details = ?, dateModified = ? WHERE id = ?"
    );
    phab_db::sqlx::query(&sql)
        .bind(details)
        .bind(state.now())
        .bind(repository.id)
        .execute(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    Ok(request.redirect(state.config(), &repository.uri()))
}

/// `getBuiltinFileKey()`'s names of the builtin pictures, in the
/// controller's order.
const BUILTINS: [&str; 15] = [
    "repo/repo-git.png",
    "repo/repo-svn.png",
    "repo/repo-hg.png",
    "repo/building.png",
    "repo/cloud.png",
    "repo/commit.png",
    "repo/database.png",
    "repo/desktop.png",
    "repo/gears.png",
    "repo/globe.png",
    "repo/locked.png",
    "repo/microchip.png",
    "repo/mobile.png",
    "repo/repo.png",
    "repo/servers.png",
];

/// The picture form in the Phabricator style: a form per builtin picture,
/// then the default one, and the upload form. A repository with a picture
/// (PHP offers it first, as "Current Picture", if it is an image it can
/// transform) and builtin images PHP hasn't stored yet
/// (`PhabricatorFile::loadBuiltin()` writes them) are PHP's.
#[expect(
    clippy::too_many_lines,
    reason = "the controller's choices, forms and boxes, in PHP's order"
)]
async fn form<S: WebState>(
    state: &S,
    viewer: &crate::viewer::WebUser,
    headers: &HeaderMap,
    repository: &phab_app_differential::repository::Repository,
) -> Result<Response, PageError> {
    use crate::phui::Resources;
    use crate::phui::form::Control;
    use crate::phui::views::{Crumb, Header, ObjectBox};
    use crate::project_picture::{Choice, FORMATS, buttons};

    let config = state.config();
    let database = state.database();
    let table = database.table("repository", "repository");
    let row = phab_db::sqlx::query(&format!(
        "SELECT profileImagePHID FROM {table} WHERE id = ?"
    ))
    .bind(repository.id)
    .fetch_one(database.pool())
    .await
    .map_err(phab_db::DbError::from)?;
    if phab_db::rows::opt_text(&row, "profileImagePHID")?.is_some_and(|phid| !phid.is_empty()) {
        return Err(PageError::Fallback("repositories with a picture"));
    }
    let names: Vec<&str> = std::iter::once("repo/code.png").chain(BUILTINS).collect();
    let keys = names
        .iter()
        .map(|name| phab_app_project::typeahead::builtin_file_key(name))
        .collect::<Result<Vec<_>, _>>()
        .map_err(crate::harbormaster::internal)?;
    let files = phab_app_files::load_builtins(database, &keys).await?;
    let file = |key: &String| {
        files
            .get(key)
            .ok_or(PageError::Fallback("a builtin image PHP would create"))
    };
    let default_uri = file(&keys[0])?.best_uri(config);
    // `$images[$phid] = ...`: one choice per file.
    let mut choices: Vec<Choice> = Vec::new();
    for key in &keys[1..] {
        let builtin = file(key)?;
        let phid = builtin.phid.as_str().to_owned();
        let uri = builtin.best_uri(config);
        match choices.iter_mut().find(|choice| choice.phid == phid) {
            Some(choice) => choice.uri = uri,
            None => choices.push(Choice {
                phid,
                uri,
                tip: "Builtin Image",
            }),
        }
    }
    choices.push(Choice {
        phid: PHID_VOID.to_owned(),
        uri: default_uri,
        tip: "Default Picture",
    });
    let chrome = crate::phui::page::Chrome::load(state, viewer, headers).await?;
    let mut resources = Resources::new(0);
    resources.require("people-profile-css");
    resources.init_behavior("phabricator-tooltips");
    let csrf = viewer.csrf_token.clone();
    let buttons = buttons(&mut resources, &csrf, &choices);
    let controls = vec![Control::Markup {
        label: "Use Picture".to_owned(),
        html: buttons.concat(),
    }];
    let done_uri = repository.uri();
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
            cancel_uri: done_uri.clone(),
        },
    ];
    let header = Header {
        icon: Some("fa-camera-retro".to_owned()),
        ..Header::new("Edit Repository Picture")
    };
    let mut form_box = ObjectBox::new();
    form_box.header_text = Some("Edit Picture".to_owned());
    form_box.background = Some("phui-box-blue-property".to_owned());
    let layout_name = user_name.clone();
    form_box.children = Box::new(move |resources: &mut Resources| {
        crate::phui::form::layout_view(resources, &layout_name, &controls)
    });
    let mut upload_box = ObjectBox::new();
    upload_box.header_text = Some("Upload New Picture".to_owned());
    upload_box.background = Some("phui-box-blue-property".to_owned());
    let upload_csrf = csrf.clone();
    upload_box.children = Box::new(move |resources: &mut Resources| {
        crate::phui::form::form_view_encoded(
            resources,
            (&upload_csrf, &user_name),
            (None, Some("multipart/form-data")),
            &[],
            &upload,
        )
    });
    let header = header.render(&mut resources);
    let footer = format!(
        "{}{}",
        form_box.render(&mut resources),
        upload_box.render(&mut resources)
    );
    let body = crate::phui::views::two_column_footer(&mut resources, &header, &footer);
    let diffusion = &super::search::DIFFUSION;
    let page = crate::phui::page::Page {
        title: "Edit Picture".to_owned(),
        application: diffusion,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: diffusion.name.to_owned(),
                href: Some("/diffusion/".to_owned()),
                icon: Some(diffusion.icon.to_owned()),
            },
            Crumb {
                name: repository.name.clone(),
                href: Some(done_uri),
                icon: None,
            },
            Crumb {
                name: "Edit Picture".to_owned(),
                href: None,
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: None,
        application_menu: Vec::new(),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(crate::phui::page::html_response(
        config,
        headers,
        state.now(),
        html,
    ))
}
