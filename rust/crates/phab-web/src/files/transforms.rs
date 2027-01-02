//! `/file/transforms/<id>/` (`PhabricatorFileTransformListController`):
//! the file a file was made from, and the thumbnails of
//! `PhabricatorFileThumbnailTransform` it supports, with the links which
//! make them again (`/file/xform/...`, which PHP serves).

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_files::{self as files, File};
use phab_core::Phid;
use phab_db::{DbError, rows};

use super::{APPLICATION, load_visible};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::{self, Scope};
use crate::state::WebState;
use crate::style::Style;
use crate::system::{Body, PageBuilder, Section, Table};

/// `PhabricatorFileTransform::getAllTransforms()`: the transforms of
/// `PhabricatorFileThumbnailTransform::generateTransforms()`, the only
/// class, in their order (name, key).
const TRANSFORMS: [(&str, &str); 5] = [
    (
        "Profile (400px \u{d7} 400px) (Image will be Public)",
        "profile",
    ),
    ("Pinboard (280px \u{d7} 210px)", "pinboard"),
    ("Thumbgrid (100px)", "thumbgrid"),
    ("Preview (220px)", "preview"),
    ("Workcard (526px)", "workcard"),
];

/// `PhabricatorFileImageTransform::canApplyTransform()`: a viewable image
/// `gd` can read (`isTransformableImage()`; the image has `gd` with GIF,
/// PNG and JPEG).
fn can_transform(file: &File, config: &phab_core::Config) -> bool {
    if !file.is_viewable_image(config) {
        return false;
    }
    let Some(mime_type) = file.viewable_mime_type(config) else {
        return false;
    };
    let Some(format) = mime_type.strip_prefix("image/") else {
        return false;
    };
    ["gif", "png", "jpeg", "jpg"]
        .iter()
        .any(|prefix| format.starts_with(prefix))
}

/// The rows of `PhabricatorTransformedFile` of a file (`loadAllWhere()`,
/// by ID): the transforms it was made by, with their originals, and the
/// transform made of it for each key, the last row of a key winning
/// (`mpull(..., 'getTransformedPHID', 'getTransform')`).
async fn transformed_files(
    database: &phab_db::Database,
    phid: &Phid,
) -> Result<(Vec<(String, Phid)>, Vec<(String, Phid)>), PageError> {
    let table = database.table("file", "file_transformedfile");
    let sources = phab_db::sqlx::query(&format!(
        "SELECT transform, originalPHID FROM {table} WHERE transformedPHID = ? ORDER BY id"
    ))
    .bind(phid.as_str())
    .fetch_all(database.pool())
    .await
    .map_err(DbError::from)?;
    let sources = sources
        .iter()
        .map(|row| {
            Ok((
                rows::text(row, "transform")?,
                Phid::new(rows::text(row, "originalPHID")?),
            ))
        })
        .collect::<Result<Vec<_>, DbError>>()?;
    let made = phab_db::sqlx::query(&format!(
        "SELECT transform, transformedPHID FROM {table} WHERE originalPHID = ? ORDER BY id"
    ))
    .bind(phid.as_str())
    .fetch_all(database.pool())
    .await
    .map_err(DbError::from)?;
    let mut made_by_key: Vec<(String, Phid)> = Vec::new();
    for row in &made {
        let key = rows::text(row, "transform")?;
        let phid = Phid::new(rows::text(row, "transformedPHID")?);
        match made_by_key.iter_mut().find(|(known, _)| *known == key) {
            Some(entry) => entry.1 = phid,
            None => made_by_key.push((key, phid)),
        }
    }

    Ok((sources, made_by_key))
}

/// `PHUIHandleView` of a handle (`renderHandle()`): its link, without a
/// hovercard; a file the viewer can't see (PHP's object query rejects the
/// thumbnails whose chain of originals comes back to a handle asked) is
/// "Restricted File" with its lock.
fn handle_view(
    resources: &mut crate::phui::Resources,
    phid: &Phid,
    handle: &harbormaster::Handle,
) -> Result<String, PageError> {
    let Some(uri) = handle.uri.as_deref() else {
        // A file which doesn't exist ("Unknown Object") is PHP's.
        if phid.phid_type() != phab_core::PhidType::FILE || handle.full_name != "Restricted File" {
            return Err(PageError::Fallback(
                "a transform of a file the viewer can't see",
            ));
        }
        return Ok(crate::page_handles::restricted_link(
            resources,
            phid,
            "Restricted File",
            false,
        ));
    };
    let mut classes = String::from("phui-handle");
    if handle.closed {
        classes.push_str(" handle-status-closed");
    }
    Ok(format!(
        "<a href=\"{}\" class=\"{classes}\">{}</a>",
        escape(uri),
        escape(&handle.full_name)
    ))
}

/// The page in the Phabricator style: the header, then the boxes of the
/// tables (blue, collapsed), in the footer of a two column view.
fn phabricator_page<S: WebState>(
    state: &S,
    (chrome, viewer): (&crate::phui::page::Chrome, &crate::viewer::WebUser),
    headers: &HeaderMap,
    (file, title): (&File, &str),
    (source_rows, transform_rows): (Vec<Vec<String>>, Vec<Vec<String>>),
    mut resources: crate::phui::Resources,
) -> Result<Response, PageError> {
    use crate::phui::layout::Table;
    use crate::phui::page::{self, Page as PhuiPage};
    use crate::phui::views::{Crumb, Header, ObjectBox, two_column_footer};

    let header = Header {
        icon: Some("fa-arrows-alt".to_owned()),
        ..Header::new(title)
    }
    .render(&mut resources);
    let table_box = |resources: &mut crate::phui::Resources, name: &str, table: Table| {
        let mut table_box = ObjectBox::new();
        table_box.header_text = Some(name.to_owned());
        table_box.background = Some("phui-box-blue-property".to_owned());
        table_box.collapsed = true;
        table_box.children =
            Box::new(move |resources: &mut crate::phui::Resources| table.render(resources));
        table_box.render(resources)
    };
    let options = |rows: Vec<Vec<String>>| -> Vec<Vec<Option<String>>> {
        rows.into_iter()
            .map(|row| row.into_iter().map(Some).collect())
            .collect()
    };
    let sources = Table {
        headers: vec!["Key".to_owned(), "Source".to_owned()],
        column_classes: vec!["", "wide"],
        rows: options(source_rows),
        zebra: true,
        no_data: Some("This file was not created by transforming another file.".to_owned()),
        ..Table::default()
    };
    let transforms = Table {
        headers: ["Name", "Key", "Supported", "Transform", "View"]
            .iter()
            .map(|header| (*header).to_owned())
            .collect(),
        column_classes: vec!["wide", "", "", "", "action"],
        rows: options(transform_rows),
        zebra: true,
        ..Table::default()
    };
    let mut footer = table_box(&mut resources, "File Sources", sources);
    footer.push_str(&table_box(
        &mut resources,
        "Available Transforms",
        transforms,
    ));
    let body = two_column_footer(&mut resources, &header, &footer);
    let monogram = file.monogram();
    let files = &super::search::FILES;
    let page = PhuiPage {
        title: title.to_owned(),
        application: files,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: files.name.to_owned(),
                href: Some("/file/".to_owned()),
                icon: Some(files.icon.to_owned()),
            },
            Crumb {
                href: Some(format!("/{monogram}")),
                name: monogram,
                icon: None,
            },
            Crumb {
                name: "Transforms".to_owned(),
                href: None,
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: None,
        // A logged-out visitor's builtin queries, without "Edit Queries...".
        application_menu: super::search::ENGINE.navigation_for(viewer, None),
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

/// `GET /file/transforms/{id}/`.
pub(crate) async fn transforms<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    headers: HeaderMap,
    Path(id): Path<i64>,
    uri: Uri,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let phabricator = style == Style::Phabricator;
    // A logged-out visitor (`shouldAllowPublic()`): the Phabricator style.
    if viewer.is_anonymous() && !phabricator {
        viewer.require_logged_in()?;
    }
    viewer.require_application(state, APPLICATION).await?;
    crate::system::no_query(&uri)?;
    let database = state.database();
    let config = state.config();
    let phid = files::load_by_ids(database, &[id])
        .await?
        .into_iter()
        .next()
        .ok_or(PageError::NotFound)?
        .phid;
    let file = load_visible(state, &viewer, &phid).await?;

    let (sources, made_by_key) = transformed_files(database, &file.phid).await?;

    let mut phids: Vec<Phid> = sources.iter().map(|(_, phid)| phid.clone()).collect();
    for (_, key) in TRANSFORMS {
        if let Some((_, phid)) = made_by_key.iter().find(|(known, _)| known == key) {
            phids.push(phid.clone());
        }
    }
    let handles = harbormaster::load_handles(state, &Scope::new(state, &viewer), &phids).await?;

    // The rows' handles take the page's first metadata IDs (the locks of
    // restricted files).
    let mut resources = crate::phui::Resources::new(0);
    let mut link = |phid: &Phid| -> Result<String, PageError> {
        let handle = harbormaster::handle(&handles, phid);
        if phabricator {
            handle_view(&mut resources, phid, handle)
        } else {
            Ok(handle.link_html())
        }
    };
    let mut source_rows = Vec::new();
    for (transform, phid) in &sources {
        source_rows.push(vec![escape(transform), link(phid)?]);
    }
    let supported = can_transform(&file, config);
    let mut transform_rows = Vec::new();
    for (name, key) in TRANSFORMS {
        let (can_apply, view) = if supported {
            let href = format!("{}?regenerate=true", file.transform_uri(config, key));
            (
                "Yes".to_owned(),
                format!(
                    "<a class=\"small button button-grey\" href=\"{}\">Regenerate</a>",
                    escape(&href)
                ),
            )
        } else {
            ("<em>No</em>".to_owned(), "<em>None</em>".to_owned())
        };
        let made = match made_by_key.iter().find(|(known, _)| known == key) {
            Some((_, phid)) => link(phid)?,
            None => "<em>None</em>".to_owned(),
        };
        transform_rows.push(vec![escape(name), escape(key), can_apply, made, view]);
    }

    let title = format!("{} Transforms", file.name);
    if phabricator {
        let chrome = crate::phui::page::Chrome::load(state, &viewer, &headers).await?;
        return phabricator_page(
            state,
            (&chrome, &viewer),
            &headers,
            (&file, &title),
            (source_rows, transform_rows),
            resources,
        );
    }
    Ok(PageBuilder::new(title)
        .icon("fa-arrows-alt")
        .section(Section::new(
            "File Sources",
            Body::Table(Table {
                headers: vec!["Key", "Source"],
                rows: source_rows,
                empty: "This file was not created by transforming another file.".to_owned(),
            }),
        ))
        .section(Section::new(
            "Available Transforms",
            Body::Table(Table {
                headers: vec!["Name", "Key", "Supported", "Transform", "View"],
                rows: transform_rows,
                empty: "No data available.".to_owned(),
            }),
        ))
        .build(state, &viewer, &uri)
        .into_response())
}
