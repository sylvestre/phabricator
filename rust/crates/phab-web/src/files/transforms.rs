//! `/file/transforms/<id>/` (`PhabricatorFileTransformListController`):
//! the file a file was made from, and the thumbnails of
//! `PhabricatorFileThumbnailTransform` it supports, with the links which
//! make them again (`/file/xform/...`, which PHP serves).

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::Uri;
use phab_app_files::{self as files, File};
use phab_core::Phid;
use phab_db::{DbError, rows};

use super::{APPLICATION, load_visible};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::{self, Scope};
use crate::response::Page;
use crate::state::WebState;
use crate::system::{Body, PageBuilder, Section, SystemPage, Table};
use crate::viewer::WebUser;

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

/// `GET /file/transforms/{id}/`.
pub(crate) async fn transforms<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(id): Path<i64>,
    uri: Uri,
) -> Result<Page<SystemPage>, PageError> {
    let state = state.as_ref();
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

    let source_rows = sources
        .iter()
        .map(|(transform, phid)| {
            vec![
                escape(transform),
                harbormaster::handle(&handles, phid).link_html(),
            ]
        })
        .collect();
    let supported = can_transform(&file, config);
    let transform_rows = TRANSFORMS
        .iter()
        .map(|(name, key)| {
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
            let made = made_by_key
                .iter()
                .find(|(known, _)| known == key)
                .map_or_else(
                    || "<em>None</em>".to_owned(),
                    |(_, phid)| harbormaster::handle(&handles, phid).link_html(),
                );
            vec![escape(name), escape(key), can_apply, made, view]
        })
        .collect();

    let title = format!("{} Transforms", file.name);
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
        .build(state, &viewer, &uri))
}
