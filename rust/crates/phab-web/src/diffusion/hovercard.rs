//! The hovercards of commits (`DiffusionHovercardEngineExtension`): the
//! commit's name as the header, its message (512 glyphs at most, newlines
//! kept as `<br />`), the repository, the author and committer (users, or
//! identities without one), the commit date and the audit status.
//!
//! Only the database is read: commits of Mercurial repositories, or of
//! repositories whose working copy this host lacks, have their card too.
//! Commits load through their repository's view policy
//! (`load_visible_by_phids()`): a commit the viewer can't see keeps the
//! plain "Restricted" card. Left to PHP: installs with Spaces (the
//! header's space), commits without data (PHP truncates a null message),
//! unknown audit statuses, and authors, committers or repositories whose
//! handle Rust can't draw (users who are away, users or identities which
//! don't exist).

use std::collections::HashMap;
use std::fmt::Write as _;

use phab_core::{Phid, PhidType};
use phab_db::rows;

use super::commits::{self, Commit, Identifiers};
use crate::celerity::Resources;
use crate::diff_html::escape;
use crate::error::PageError;
use crate::hovercard::{self, Availability, Handle};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `$message_limit` of `renderHovercard()`.
const MESSAGE_GLYPHS: usize = 512;
/// `PhabricatorRepositoryIdentityPHIDType::TYPECONST`.
pub(crate) const IDENTITY: PhidType = PhidType::new(*b"RIDT");

/// What a commit's card shows.
pub(crate) struct CommitFacts {
    /// The handle's name (`formatCommitName()`, with the rewrite hint of
    /// an unreachable commit).
    name: String,
    message: String,
    repository: Handle,
    author: Option<Handle>,
    committer: Option<Handle>,
    epoch: i64,
    /// `getAuditStatusObject()->getName()`, unless "No Audits".
    audit_status: Option<&'static str>,
}

/// `DiffusionCommitAuditStatus::getName()` of the statuses other than
/// `none`.
fn audit_status_name(status: &str) -> Result<Option<&'static str>, PageError> {
    Ok(match status {
        "none" => None,
        "needs-audit" | "concern-raised" | "partially-audited" | "audited"
        | "needs-verification" => Some(commits::audit_status(status).0),
        _ => return Err(PageError::Fallback("commits of an unknown audit status")),
    })
}

/// The handles of identities (`PhabricatorRepositoryIdentityPHIDType`):
/// the raw name, linking to the identity.
pub(crate) async fn identity_handles<S: WebState>(
    state: &S,
    phids: &[Phid],
) -> Result<HashMap<Phid, Handle>, PageError> {
    let mut found = HashMap::new();
    if phids.is_empty() {
        return Ok(found);
    }
    let database = state.database();
    let sql = format!(
        "SELECT id, phid, identityNameRaw FROM {} WHERE phid IN ({})",
        database.table("repository", "repository_identity"),
        phab_db::placeholders(phids.len())
    );
    let rows = phab_db::bind_all(phab_db::sqlx::query(&sql), phids.iter().map(Phid::as_str))
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    for row in &rows {
        let phid = Phid::new(rows::text(row, "phid")?);
        found.insert(
            phid.clone(),
            Handle {
                phid,
                name: rows::text(row, "identityNameRaw")?,
                uri: format!("/diffusion/identity/view/{}/", rows::int(row, "id")?),
                closed: false,
                is_user: false,
                availability: Availability::Full,
            },
        );
    }
    Ok(found)
}

/// The commits among `phids` the viewer can see, with what their cards
/// show, by PHID.
#[expect(
    clippy::too_many_lines,
    reason = "the commits, their names, then their people, as PHP loads them"
)]
pub(crate) async fn load<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phids: &[Phid],
) -> Result<HashMap<Phid, CommitFacts>, PageError> {
    let mut found = HashMap::new();
    if phids.is_empty() {
        return Ok(found);
    }
    let database = state.database();
    let visible = phab_app_differential::commit::load_visible_by_phids(
        database,
        state.config(),
        &viewer.user.viewer(),
        phids,
        state.now(),
    )
    .await
    .map_err(crate::harbormaster::internal)?;
    if visible.is_empty() {
        return Ok(found);
    }
    // `PHUISpacesNamespaceContextView` names the commit's space.
    if hovercard::spaces_exist(state).await? {
        return Err(PageError::Fallback("commit hovercards with Spaces"));
    }
    let scope = crate::harbormaster::Scope::new(state, viewer);
    let mut handle_phids: Vec<Phid> = visible.keys().cloned().collect();
    handle_phids.extend(
        visible
            .values()
            .map(|commit| commit.repository.phid.clone()),
    );
    let names = crate::harbormaster::load_handles(state, &scope, &handle_phids).await?;

    let mut loaded: Vec<(Phid, Commit, Handle, String)> = Vec::new();
    for (phid, visible_commit) in &visible {
        let repository = &visible_commit.repository;
        let identifier = std::slice::from_ref(&visible_commit.identifier);
        let commit = commits::load(database, repository.id, Identifiers::Exact(identifier))
            .await?
            .into_iter()
            .find(|commit| commit.phid == *phid)
            .ok_or(PageError::Fallback("a commit which vanished"))?;
        let repository_handle = names
            .get(&repository.phid)
            .and_then(|handle| {
                Some(Handle {
                    phid: repository.phid.clone(),
                    name: handle.full_name.clone(),
                    uri: handle.uri.clone()?,
                    closed: handle.closed,
                    is_user: false,
                    availability: Availability::Full,
                })
            })
            .ok_or(PageError::Fallback("handles Rust can't render"))?;
        let name = names
            .get(phid)
            .map(|handle| handle.name.clone())
            .ok_or(PageError::Fallback("handles Rust can't render"))?;
        loaded.push((phid.clone(), commit, repository_handle, name));
    }

    // The people: users' handles (with their availability) and the
    // identities without a user.
    let people: Vec<Phid> = loaded
        .iter()
        .flat_map(|(_, commit, _, _)| {
            [
                commit.author_display_phid(),
                commit.committer_display_phid(),
            ]
        })
        .flatten()
        .collect();
    if people
        .iter()
        .any(|phid| !matches!(phid.phid_type(), PhidType::USER | IDENTITY))
    {
        return Err(PageError::Fallback("commit authors of other objects"));
    }
    let users: Vec<Phid> = people
        .iter()
        .filter(|phid| phid.phid_type() == PhidType::USER)
        .cloned()
        .collect();
    let identities: Vec<Phid> = people
        .iter()
        .filter(|phid| phid.phid_type() == IDENTITY)
        .cloned()
        .collect();
    let mut handles = hovercard::load_handles(state, viewer, &users).await?;
    handles.extend(identity_handles(state, &identities).await?);
    let person = |phid: Option<Phid>| -> Result<Option<Handle>, PageError> {
        phid.map(|phid| {
            handles
                .get(&phid)
                .cloned()
                .ok_or(PageError::Fallback("handles Rust can't render"))
        })
        .transpose()
    };

    for (phid, commit, repository, name) in loaded {
        let message = commit
            .message()
            .filter(|_| commit.has_data())
            .ok_or(PageError::Fallback("commits without data"))?
            .to_owned();
        let author_phid = commit.author_display_phid();
        let committer_phid = commit
            .committer_display_phid()
            .filter(|committer| Some(committer) != author_phid.as_ref());
        found.insert(
            phid,
            CommitFacts {
                name,
                message,
                repository,
                author: person(author_phid)?,
                committer: person(committer_phid)?,
                epoch: commit.epoch,
                audit_status: audit_status_name(&commit.audit_status)?,
            },
        );
    }
    Ok(found)
}

/// `phutil_escape_html_newlines()`: the escaped text with `nl2br()`'s
/// `<br />` before each line break (`\r\n`, `\n\r`, `\n`, `\r`).
fn escape_newlines(text: &str) -> String {
    let escaped = escape(text);
    let mut out = String::with_capacity(escaped.len());
    let mut chars = escaped.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' | '\n' => {
                out.push_str("<br />");
                out.push(c);
                let pair = if c == '\r' { '\n' } else { '\r' };
                if chars.peek() == Some(&pair) {
                    out.push(pair);
                    chars.next();
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// `PHUIHovercardView` with the fields of
/// `DiffusionHovercardEngineExtension`.
pub(crate) fn card(
    resources: &mut Resources,
    facts: &CommitFacts,
    zone: &jiff::tz::TimeZone,
    now: i64,
) -> Result<String, PageError> {
    resources.require("phui-hovercard-view-css");
    let message = phab_core::text::truncate(
        &facts.message,
        Some(MESSAGE_GLYPHS * 4),
        Some(MESSAGE_GLYPHS),
    );
    // The detail is a `PhutilSafeHTML`, so the header is drawn even for an
    // empty message.
    let mut body = format!(
        r#"<div class="phui-hovercard-body-header">{}</div>"#,
        escape_newlines(&message)
    );
    let mut field = |label: &str, value: &str| {
        let _ = write!(
            body,
            r#"<div class="phui-hovercard-body-item"><strong>{label}</strong>: <span>{value}</span></div>"#
        );
    };
    field("Repository", &facts.repository.plain_link());
    if let Some(author) = &facts.author {
        field("Author", &author.plain_link());
    }
    if let Some(committer) = &facts.committer {
        field("Committer", &committer.plain_link());
    }
    field(
        "Commit Date",
        &escape(&hovercard::date(facts.epoch, zone, now)?),
    );
    if let Some(status) = facts.audit_status {
        field("Audit Status", &escape(status));
    }
    // The header renders last, as the container does.
    resources.require("phui-header-view-css");
    Ok(format!(
        concat!(
            r#"<div class="phui-hovercard-wrapper "><div class="phui-hovercard-container grouped">"#,
            r#"<div class="phui-hovercard-head"><div class="phui-header-shell "><h1 class="phui-header-view">"#,
            r#"<div class="phui-header-row"><div class="phui-header-col2">"#,
            r#"<span class="phui-header-header">{name}</span></div><div class="phui-header-col3"></div>"#,
            r#"</div></h1></div></div><div class="phui-hovercard-body grouped">{body}</div></div></div>"#,
        ),
        name = escape(&facts.name),
        body = body,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newlines_are_escaped_like_nl2br() {
        assert_eq!(escape_newlines("a\nb"), "a<br />\nb");
        assert_eq!(escape_newlines("a\r\nb"), "a<br />\r\nb");
        assert_eq!(escape_newlines("a\n\rb"), "a<br />\n\rb");
        assert_eq!(escape_newlines("a\n\nb"), "a<br />\n<br />\nb");
        assert_eq!(escape_newlines("a\rb<"), "a<br />\rb&lt;");
        assert_eq!(escape_newlines(""), "");
    }

    #[test]
    fn audit_statuses_are_named_like_php() {
        assert_eq!(audit_status_name("none").ok(), Some(None));
        assert_eq!(
            audit_status_name("concern-raised").ok(),
            Some(Some("Concern Raised"))
        );
        assert!(audit_status_name("2").is_err());
    }
}
