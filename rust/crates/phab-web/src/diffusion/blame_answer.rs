//! `blame/<blob>` (`DiffusionBlameController`) as PHP's file pages load
//! it in the Phabricator style: the commit of each line, and for each
//! commit the "Skip Past This Commit" link, the author's picture, the
//! commit and revision links with their tooltips (`javelin_tag()`s whose
//! metadata the answer carries), and the epoch the source view shades the
//! lines by.
//!
//! The blame is `diffusion.blame` with PHP's timeout
//! ([`phab_app_diffusion::blame::web_blame()`]): from the immutable cache,
//! or from Git, read up to [`BLAME_OUTPUT_CAP`] bytes, then cached as PHP
//! caches it. Left to PHP: paths Git doesn't blame (PHP fails on the
//! epochs of no commit), blame Git takes more
//! than PHP's 15 seconds to give or larger than the cap, authors whose
//! picture Rust can't give (an avatar PHP would compose), and handles
//! Rust doesn't load.

use std::collections::HashMap;
use std::time::Duration;

use axum::http::HeaderMap;
use axum::response::Response;
use phab_core::{Phid, PhidType};
use phab_db::{edges, rows};
use serde_json::{Map, json};

use super::commits::{self, Commit, Identifiers};
use super::{Context, Link};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::{internal, method_error};
use crate::phui::views::Icon;
use crate::phui::{Attrs, Resources, javelin_tag, javelin_tag_lazy};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `$blame_timeout`.
const BLAME_TIMEOUT: Duration = Duration::from_secs(15);

/// How much of `git blame`'s output Rust reads: each line of the file
/// with its commit (about 50 bytes a line with `-s -l`). Anyone may ask
/// blame of any path, visitors of public repositories included: past
/// what the source engine's 8 MiB of short lines gives, PHP answers.
const BLAME_OUTPUT_CAP: usize = 24 * 1024 * 1024;

/// What a handle shows in blame: its name, URI and picture.
struct Handle {
    name: String,
    uri: String,
    image: Option<String>,
}

/// The handles of the commit authors and revision authors
/// (`loadHandles()`): users and repository identities.
async fn load_handles<S: WebState>(
    state: &S,
    phids: &[Phid],
) -> Result<HashMap<Phid, Handle>, PageError> {
    let database = state.database();
    let config = state.config();
    let mut handles = HashMap::new();
    let users: Vec<Phid> = phids
        .iter()
        .filter(|phid| phid.phid_type() == PhidType::USER)
        .cloned()
        .collect();
    let identities: Vec<String> = phids
        .iter()
        .filter(|phid| phid.as_str().starts_with("PHID-RIDT-"))
        .map(|phid| phid.as_str().to_owned())
        .collect();
    if users.len() + identities.len() != phids.len() {
        return Err(PageError::Fallback("blame handles Rust doesn't load"));
    }
    for user in phab_auth::user::load_users_by_phid(database, &users).await? {
        let image = crate::profile_images::uri(database, config, &user)
            .await?
            .ok_or(PageError::Fallback("profile pictures PHP would compose"))?;
        handles.insert(
            user.phid.clone(),
            Handle {
                name: user.user_name.clone(),
                uri: format!("/p/{}/", user.user_name),
                image: Some(image),
            },
        );
    }
    if !identities.is_empty() {
        // `PhabricatorRepositoryIdentityPHIDType`: the raw name and the
        // default avatar (`celerity_get_resource_uri()`, before the
        // answer's postprocessor is set).
        let avatar = crate::profile_images::default_uri(config).ok_or(PageError::Fallback(
            "resources missing from the Celerity map",
        ))?;
        let sql = format!(
            "SELECT id, phid, identityNameRaw FROM {} WHERE phid IN ({})",
            database.table("repository", "repository_identity"),
            phab_db::placeholders(identities.len())
        );
        let found = phab_db::bind_all(phab_db::sqlx::query(&sql), &identities)
            .fetch_all(database.pool())
            .await
            .map_err(phab_db::DbError::from)?;
        for row in &found {
            handles.insert(
                Phid::new(rows::text(row, "phid")?),
                Handle {
                    name: rows::text(row, "identityNameRaw")?,
                    uri: format!("/diffusion/identity/view/{}/", rows::int(row, "id")?),
                    image: Some(avatar.clone()),
                },
            );
        }
    }
    if phids.iter().any(|phid| !handles.contains_key(phid)) {
        return Err(PageError::Fallback("blame handles of objects not found"));
    }
    Ok(handles)
}

/// `GET|POST /source/<x>/blame/<blob>` in the Phabricator style.
#[expect(
    clippy::too_many_lines,
    reason = "the controller's steps, in PHP's order"
)]
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    context: &Context,
    (headers, block): (&HeaderMap, Option<&String>),
) -> Result<Response, PageError> {
    let zone = crate::hovercard::viewer_time_zone(state, viewer).await?;
    let block = crate::hovercard::metadata_block(block)?;
    let commit = context.commit().await?;
    let mut params = Map::new();
    params.insert(
        "repository".to_owned(),
        json!(context.repository.phid.as_str()),
    );
    params.insert("branch".to_owned(), json!(context.branch));
    params.insert("commit".to_owned(), json!(commit));
    params.insert("path".to_owned(), json!(context.path));
    let request = context.scope.request_with(params);
    let blame = phab_app_diffusion::blame::web_blame(
        &request,
        &context.path,
        BLAME_TIMEOUT,
        BLAME_OUTPUT_CAP,
    )
    .await
    .map_err(method_error)?
    .unwrap_or_default();
    // PHP fails on `min()` of no epochs. An empty file's blame is one line
    // of the commit "", which names no commit.
    if blame.is_empty() {
        return Err(PageError::Fallback("a path Git doesn't blame"));
    }
    // In the order lines name them, each once.
    let mut seen = std::collections::HashSet::new();
    let identifiers: Vec<&str> = blame
        .iter()
        .map(String::as_str)
        .filter(|identifier| seen.insert(*identifier))
        .collect();
    // PHP's array keys: an identifier of digits alone would be an integer.
    if identifiers.iter().any(|identifier| {
        !identifier.is_empty() && identifier.bytes().all(|byte| byte.is_ascii_digit())
    }) {
        return Err(PageError::Fallback(
            "commit identifiers PHP reads as numbers",
        ));
    }
    let database = state.database();
    let owned: Vec<String> = identifiers.iter().map(|&id| id.to_owned()).collect();
    let loaded = commits::load(database, context.repository.id, Identifiers::Exact(&owned)).await?;
    let by_hash: HashMap<&str, &Commit> = loaded
        .iter()
        .map(|commit| (commit.identifier.as_str(), commit))
        .collect();

    // `loadRevisionMapForCommits()`: the first revision of each commit the
    // viewer sees, in the order of the edges.
    let commit_phids: Vec<Phid> = loaded.iter().map(|commit| commit.phid.clone()).collect();
    let revision_edges =
        edges::load_edges(database, &commit_phids, &[edges::COMMIT_HAS_REVISION], None).await?;
    let revision_phids: Vec<Phid> = revision_edges.iter().map(|edge| edge.dst.clone()).collect();
    let revisions =
        phab_app_differential::storage::load_revisions(database, &revision_phids).await?;
    let revisions = phab_app_differential::storage::visible_revisions(
        database,
        state.config(),
        &viewer.user.viewer(),
        revisions,
        state.now(),
    )
    .await
    .map_err(internal)?;
    let revisions: HashMap<&Phid, _> = revisions
        .iter()
        .map(|revision| (&revision.phid, revision))
        .collect();
    // The first visible revision of each commit, in the edges' order,
    // looked up once rather than for each line.
    let mut revision_by_commit = HashMap::new();
    for edge in &revision_edges {
        if let Some(revision) = revisions.get(&edge.dst).copied() {
            revision_by_commit.entry(&edge.src).or_insert(revision);
        }
    }
    let revision_of = |commit: &Commit| revision_by_commit.get(&commit.phid).copied();

    // A commit without an author adds no handle PHP would show.
    let mut handle_phids: Vec<Phid> = loaded
        .iter()
        .filter_map(Commit::author_display_phid)
        .collect();
    for revision in revisions.values() {
        handle_phids.push(
            revision
                .author_phid
                .clone()
                .ok_or(PageError::Fallback("revisions without an author"))?,
        );
    }
    handle_phids.sort();
    handle_phids.dedup();
    let handles = load_handles(state, &handle_phids).await?;
    let date = |epoch: i64| crate::hovercard::date(epoch, &zone, state.now());

    let base = context.uri(
        "browse",
        Link {
            commit: Some(&context.stable().await?.hash),
            ..Link::default()
        },
    );
    let mut resources = Resources::new(block);
    resources.require("diffusion-repository-css");
    resources.init_behavior("phabricator-tooltips");
    let mut map = Map::new();
    let mut epochs = Vec::new();
    for identifier in identifiers {
        let skip = javelin_tag_lazy(
            &mut resources,
            "a",
            Attrs::new()
                .with("href", format!("{base}?before={identifier}"))
                .with("sigil", "has-tooltip")
                .with(
                    "meta",
                    json!({"tip": "Skip Past This Commit", "align": "E", "size": 300}),
                ),
            |resources| Some(Icon::new("fa-backward").render(resources)),
        );
        let commit = by_hash.get(identifier).copied();
        let revision = commit.and_then(revision_of);
        let author = commit
            .and_then(Commit::author_display_phid)
            .and_then(|phid| handles.get(&phid));
        let author_link = match author {
            None => javelin_tag(
                &mut resources,
                "span",
                Attrs::new().with("class", "phabricator-source-blame-author"),
                None,
            ),
            Some(handle) => javelin_tag(
                &mut resources,
                "a",
                Attrs::new()
                    .with("class", "phabricator-source-blame-author")
                    .with(
                        "style",
                        handle
                            .image
                            .as_ref()
                            .map(|image| format!("background-image: url({image});")),
                    )
                    .with("href", handle.uri.clone())
                    .with("sigil", "has-tooltip")
                    .with(
                        "meta",
                        json!({"tip": handle.name, "align": "E", "size": "auto"}),
                    ),
                None,
            ),
        };
        let mut info = author_link;
        if let Some(commit) = commit {
            // `renderCommitTooltip()`: the author's name when their handle
            // was loaded.
            let summary = commit.summary.trim();
            let tip = match commit
                .author_phid
                .as_ref()
                .and_then(|phid| handle_phids.contains(phid).then(|| &handles[phid]))
            {
                Some(handle) if phab_core::php::is_truthy_str(&handle.name) => {
                    format!("{summary}\n{} \u{b7} {}", date(commit.epoch)?, handle.name)
                }
                _ => format!("{summary}\n{}", date(commit.epoch)?),
            };
            info.push_str(&javelin_tag(
                &mut resources,
                "a",
                Attrs::new()
                    .with("href", context.repository.commit_uri(&commit.identifier))
                    .with("sigil", "has-tooltip")
                    .with("meta", json!({"tip": tip, "align": "E", "size": 600})),
                Some(&escape(&super::local_name(
                    &context.repository,
                    &commit.identifier,
                ))),
            ));
        }
        if let Some(revision) = revision {
            let author = revision
                .author_phid
                .as_ref()
                .and_then(|phid| handles.get(phid))
                .map(|handle| handle.name.clone())
                .unwrap_or_default();
            let tip = format!(
                "D{} {}\n{} \u{b7} {author}",
                revision.id,
                revision.title,
                date(revision.date_modified)?
            );
            let link = javelin_tag(
                &mut resources,
                "a",
                Attrs::new()
                    .with("href", format!("/D{}", revision.id))
                    .with("sigil", "has-tooltip")
                    .with("meta", json!({"tip": tip, "align": "E", "size": 600})),
                Some(&format!("D{}", revision.id)),
            );
            info = format!("{info} \u{b7} {link}");
        }
        // `getEpoch()` is the column's string; a commit not imported is 0.
        let epoch = match commit {
            Some(commit) => (commit.epoch, json!(commit.epoch.to_string())),
            None => (0, json!(0)),
        };
        map.insert(
            identifier.to_owned(),
            json!({"skip": skip, "info": info, "epoch": epoch.1}),
        );
        epochs.push(epoch);
    }
    // `min()` and `max()` keep the first of equal values, as they are.
    let pick = |better: fn(i64, i64) -> bool| {
        let mut best = &epochs[0];
        for epoch in &epochs[1..] {
            if better(epoch.0, best.0) {
                best = epoch;
            }
        }
        best.1.clone()
    };
    let payload = json!({
        "blame": blame,
        "map": map,
        "epoch": {
            "min": pick(|a, b| a < b),
            "max": pick(|a, b| a > b),
        },
    });
    super::services::resources_answer(state, headers, &resources, payload)
}
