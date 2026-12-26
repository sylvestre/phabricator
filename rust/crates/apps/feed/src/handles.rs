//! Handles for feed titles (`PhabricatorHandleQuery` as the viewer): what a
//! title shows of the users, revisions, projects and commits it names.

use std::collections::HashMap;

use phab_app_differential::{commit, storage};
use phab_app_project as project;
use phab_core::{Config, Phid, PhidType};
use phab_db::{Database, DbError, rows};
use phab_policy::Viewer;

use crate::story::StoryError;

/// What a title shows of an object (`PhabricatorObjectHandle`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handle {
    /// `getLinkName()`: the username for users, the full name otherwise.
    pub name: String,
    /// `getName()`: a project's name, a commit's monogram; the link name
    /// otherwise.
    pub short_name: String,
    /// `getFullName()`: "username (Real Name)" for users; the link name
    /// otherwise.
    pub full_name: String,
    /// `getURI()`; `None` for objects the viewer can't see or which don't
    /// exist.
    pub uri: Option<String>,
}

impl Handle {
    /// A handle for an object the viewer may not see: "Restricted User".
    fn restricted(type_name: &str) -> Self {
        Self::named(format!("Restricted {type_name}"), None)
    }

    /// A handle whose names are all `name`.
    fn named(name: String, uri: Option<String>) -> Self {
        Self {
            short_name: name.clone(),
            full_name: name.clone(),
            name,
            uri,
        }
    }

    /// A handle for an object which doesn't exist.
    fn unknown(type_name: &str) -> Self {
        Self::named(format!("Unknown Object ({type_name})"), None)
    }
}

/// `getTypeName()` of the PHID types titles name.
fn type_name(phid_type: PhidType) -> Option<&'static str> {
    match phid_type {
        PhidType::USER => Some("User"),
        PhidType::REVISION => Some("Differential Revision"),
        PhidType::PROJECT => Some("Project"),
        PhidType::COMMIT => Some("Diffusion Commit"),
        PhidType::FILE => Some("File"),
        _ => None,
    }
}

/// Whether [`load_handles()`] knows the type of this object: a user, a
/// revision or a project.
pub fn is_supported(phid: &Phid) -> bool {
    !matches!(phid.phid_type(), PhidType::COMMIT | PhidType::FILE)
        && type_name(phid.phid_type()).is_some()
}

fn by_type(phids: &[Phid], phid_type: PhidType) -> Vec<Phid> {
    let mut found: Vec<Phid> = phids
        .iter()
        .filter(|phid| phid.phid_type() == phid_type)
        .cloned()
        .collect();
    found.sort();
    found.dedup();
    found
}

/// The handles of `phids` as `viewer` sees them. Objects of other types
/// than users, revisions and projects are [`StoryError::Unsupported`].
pub async fn load_handles(
    database: &Database,
    config: &Config,
    viewer: &Viewer,
    phids: &[Phid],
    now: i64,
) -> Result<HashMap<Phid, Handle>, StoryError> {
    if !phids.iter().all(is_supported) {
        return Err(StoryError::Unsupported(
            "feed title names an object whose handle is not ported",
        ));
    }
    load(database, config, viewer, phids, now).await
}

/// Whether [`load_title_handles()`] knows the type of this object: a user,
/// a revision, a project, a commit or a file.
pub fn is_title_handle(phid: &Phid) -> bool {
    type_name(phid.phid_type()).is_some()
}

/// [`load_handles()`], commits and files too.
pub async fn load_title_handles(
    database: &Database,
    config: &Config,
    viewer: &Viewer,
    phids: &[Phid],
    now: i64,
) -> Result<HashMap<Phid, Handle>, StoryError> {
    load(database, config, viewer, phids, now).await
}

#[expect(
    clippy::too_many_lines,
    reason = "one block per type of handle, in the order PHP loads them"
)]
async fn load(
    database: &Database,
    config: &Config,
    viewer: &Viewer,
    phids: &[Phid],
    now: i64,
) -> Result<HashMap<Phid, Handle>, StoryError> {
    if !phids
        .iter()
        .all(|phid| type_name(phid.phid_type()).is_some())
    {
        return Err(StoryError::Unsupported(
            "feed title names an object whose handle is not ported",
        ));
    }
    let mut handles = HashMap::new();

    // Users can be seen by everyone who can log in.
    for user in
        phab_auth::user::load_users_by_phid(database, &by_type(phids, PhidType::USER)).await?
    {
        // `PhabricatorUser::getFullName()`.
        let full_name = if user.real_name.is_empty() {
            user.user_name.clone()
        } else {
            format!("{} ({})", user.user_name, user.real_name)
        };
        handles.insert(
            user.phid.clone(),
            Handle {
                uri: Some(format!("/p/{}/", user.user_name)),
                short_name: user.user_name.clone(),
                full_name,
                name: user.user_name,
            },
        );
    }

    let revisions = storage::load_revisions(database, &by_type(phids, PhidType::REVISION)).await?;
    let loaded: Vec<Phid> = revisions
        .iter()
        .map(|revision| revision.phid.clone())
        .collect();
    let visible = storage::visible_revisions(database, config, viewer, revisions, now)
        .await
        .map_err(|error| match error {
            storage::VisibilityError::Loader(error) => StoryError::Loader(error),
            storage::VisibilityError::Policy(error) => StoryError::Policy(error),
        })?;
    for revision in visible {
        let full_name = format!("D{}: {}", revision.id, revision.title);
        handles.insert(
            revision.phid.clone(),
            Handle {
                name: full_name.clone(),
                short_name: format!("D{}", revision.id),
                full_name,
                uri: Some(format!("/D{}", revision.id)),
            },
        );
    }
    for phid in loaded {
        handles
            .entry(phid)
            .or_insert_with(|| Handle::restricted("Differential Revision"));
    }

    let projects =
        project::storage::load_by_phid(database, &by_type(phids, PhidType::PROJECT)).await?;
    let loaded: Vec<Phid> = projects
        .iter()
        .map(|project| project.phid.clone())
        .collect();
    let (visible, graph) =
        project::policy::visible_projects(database, config, viewer, projects, now)
            .await
            .map_err(|error| match error {
                project::policy::VisibilityError::Database(error) => StoryError::Database(error),
                project::policy::VisibilityError::Loader(error) => StoryError::Loader(error),
                project::policy::VisibilityError::Policy(error) => StoryError::Policy(error),
            })?;
    for project in &visible {
        handles.insert(
            project.phid.clone(),
            Handle::named(
                project.display_name(graph.parent(project)),
                Some(project.uri()),
            ),
        );
    }
    for phid in loaded {
        handles
            .entry(phid)
            .or_insert_with(|| Handle::restricted("Project"));
    }

    load_commits(database, config, viewer, phids, now, &mut handles).await?;

    // `PhabricatorFileFilePHIDType`: "F<id>: <name>"; files the viewer
    // can't see are restricted.
    let file_phids = by_type(phids, PhidType::FILE);
    for file in crate::story::visible_files(database, config, viewer, &file_phids, now).await? {
        let full_name = format!("F{}: {}", file.id, file.name);
        handles.insert(
            file.phid.clone(),
            Handle {
                name: full_name.clone(),
                short_name: format!("F{}", file.id),
                full_name,
                uri: Some(format!("/F{}", file.id)),
            },
        );
    }
    for file in phab_app_files::load_by_phids(database, &file_phids).await? {
        handles
            .entry(file.phid)
            .or_insert_with(|| Handle::restricted("File"));
    }

    for phid in phids {
        if !handles.contains_key(phid) {
            let name = type_name(phid.phid_type()).expect("types are checked above");
            handles.insert(phid.clone(), Handle::unknown(name));
        }
    }
    Ok(handles)
}

/// The handles of the commits among `phids`, into `handles`.
async fn load_commits(
    database: &Database,
    config: &Config,
    viewer: &Viewer,
    phids: &[Phid],
    now: i64,
    handles: &mut HashMap<Phid, Handle>,
) -> Result<(), StoryError> {
    // `PhabricatorRepositoryCommitPHIDType`: the monogram, the full name
    // with the summary; the commits of repositories the viewer can't see
    // are restricted.
    let commit_phids = by_type(phids, PhidType::COMMIT);
    let commits = commit::load_visible_by_phids(database, config, viewer, &commit_phids, now)
        .await
        .map_err(StoryError::from)?;
    let rewritten = commit::rewritten_to(database, commits.values()).await?;
    for (phid, found) in &commits {
        let (name, full_name) = found.handle_names(rewritten.get(phid).map(String::as_str));
        handles.insert(
            phid.clone(),
            Handle {
                name: full_name.clone(),
                short_name: name,
                full_name,
                uri: Some(found.uri()),
            },
        );
    }
    let hidden: Vec<Phid> = commit_phids
        .into_iter()
        .filter(|phid| !commits.contains_key(phid))
        .collect();
    if !hidden.is_empty() {
        // Commits which exist in a repository which exists are hidden by
        // its policy; others are unknown. Commits whose repository is
        // gone are PHP's.
        let sql = format!(
            "SELECT c.phid, r.id AS repository FROM {} c LEFT JOIN {} r \
             ON r.id = c.repositoryID WHERE c.phid IN ({})",
            database.table("repository", "repository_commit"),
            database.table("repository", "repository"),
            phab_db::placeholders(hidden.len())
        );
        let found = phab_db::bind_all(phab_db::sqlx::query(&sql), hidden.iter().map(Phid::as_str))
            .fetch_all(database.pool())
            .await
            .map_err(DbError::from)?;
        for row in &found {
            if rows::opt_int(row, "repository")?.is_none() {
                return Err(StoryError::Unsupported(
                    "feed title names a commit without repository",
                ));
            }
            handles.insert(
                Phid::new(rows::text(row, "phid")?),
                Handle::restricted("Diffusion Commit"),
            );
        }
    }
    Ok(())
}
