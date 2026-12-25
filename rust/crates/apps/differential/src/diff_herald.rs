//! The Herald rules of new diffs (`HeraldDifferentialDiffAdapter`), which
//! `DifferentialDiffEditor::validateTransaction()` runs on the diff it is
//! about to create (`TYPE_DIFF_CREATE`): the first "Block diff with
//! message" effect rejects it with a validation error. Nothing is written:
//! PHP applies no effect, marks no rule as applied and saves no transcript
//! (the rules are meant to keep secrets out of storage).

use phab_app_herald::engine::{self, Adapter, HeraldError, Subject};
use phab_conduit::MethodError;
use phab_db::phpser::{Key, Value as Php};
use phab_db::{Database, edges, rows};
use phab_diff::Include;
use phab_diff::build::NewChangeset;

use crate::edit::herald_author_projects;

/// The content type of the adapter's rules.
const CONTENT_TYPE: &str = "differential.diff";

/// The fields the adapter offers (`getFields()`) which Rust computes:
/// all of them. `new-object` isn't one (a single event adapter).
pub(crate) const FIELDS: &[&str] = &[
    "differential.diff.author",
    "differential.diff.author.projects",
    "differential.diff.repository",
    "differential.diff.repository.projects",
    "differential.diff.new",
    "differential.diff.affected",
    "differential.diff.content",
    "differential.diff.old",
    "comment.content",
    "herald.acting-user",
    "contentsource",
    "always",
    "rule",
];

/// The actions of global diff rules (`getActions()`).
pub(crate) const ACTIONS: &[&str] = &["differential.block", "nothing"];

/// `DifferentialBlockHeraldAction::ACTIONCONST`.
const BLOCK: &str = "differential.block";

struct DiffAdapter;

impl Adapter for DiffAdapter {
    fn has_field(&self, key: &str) -> bool {
        FIELDS.contains(&key)
    }

    fn has_action(&self, action: &str) -> bool {
        ACTIONS.contains(&action)
    }
}

/// What the rules read of the diff being created (the clone
/// `updateDiffFromDict()` fills).
pub(crate) struct NewDiff<'a> {
    /// `authorPHID`: the actor.
    pub(crate) author: &'a str,
    /// `repositoryPHID` as the transaction gives it, before
    /// `applyFinalEffects()` looks a repository up.
    pub(crate) repository_phid: Option<&'a str>,
    /// `sourceControlPath`.
    pub(crate) source_control_path: Option<&'a str>,
    /// The changesets `newFromRawChanges()` attached, in order.
    pub(crate) changesets: &'a [NewChangeset],
    /// Whether the hunks' texts stand for bytes (a diff which isn't
    /// UTF-8).
    pub(crate) bytes: bool,
}

/// Runs the diff rules on `diff` as `validateTransaction()` does, with the
/// Conduit content source both creation paths have (the web form calls
/// `differential.createrawdiff`). Returns the validation error of a block,
/// `None` when no rule blocks the diff.
///
/// # Errors
///
/// [`MethodError::Unsupported`], before anything is written, for rules
/// Rust doesn't evaluate as PHP: other rule types or repetition policies
/// (which PHP's adapter doesn't offer), fields, conditions and actions not
/// ported, block messages which aren't strings, diffs which aren't UTF-8,
/// paths of Subversion repositories or of URIs.
pub(crate) async fn check(
    database: &Database,
    diff: &NewDiff<'_>,
) -> Result<Option<String>, MethodError> {
    let unsupported = |error: HeraldError| match error {
        HeraldError::Unsupported(what) => MethodError::Unsupported(what),
        other => MethodError::internal(other),
    };
    let rules = engine::load_rules(database, CONTENT_TYPE)
        .await
        .map_err(unsupported)?;
    if rules.is_empty() {
        return Ok(None);
    }
    // The adapter supports global rules repeating every time: other rows
    // (only the database can make them) would read where the rule applied
    // to a diff without a PHID, and the author of a personal rule.
    if rules
        .iter()
        .any(|rule| rule.rule_type != "global" || rule.repetition_policy != "every")
    {
        return Err(MethodError::Unsupported(
            "Herald diff rules other than global ones repeating every time",
        ));
    }
    engine::check_supported(&rules, &DiffAdapter).map_err(unsupported)?;
    if diff.bytes {
        return Err(MethodError::Unsupported(
            "Herald diff rules on diffs which aren't UTF-8",
        ));
    }
    let used = engine::fields_used(&rules);
    let values = values(database, diff, &used).await?;
    // getPHID() of a diff not saved yet; the transcript isn't saved.
    let subject = Subject {
        phid: String::new(),
        content_type: CONTENT_TYPE.to_owned(),
        name: "New Diff".to_owned(),
        applied_transaction_phids: Some(Vec::new()),
    };
    let evaluation = engine::evaluate(&rules, &subject, &values);
    if let Some(what) = evaluation.unsupported {
        return Err(MethodError::Unsupported(what));
    }
    let Some(effect) = evaluation
        .effects
        .iter()
        .find(|effect| effect.action == BLOCK)
    else {
        return Ok(None);
    };
    let Some(rule) = rules.iter().find(|rule| rule.phid == effect.rule_phid) else {
        return Err(MethodError::internal("an effect without its rule"));
    };
    // `strlen()` of the target: PHP 8 warns about anything but a string.
    let Php::Str(message) = &effect.target else {
        return Err(MethodError::Unsupported("unusual Herald block messages"));
    };
    let message = if message.is_empty() {
        "(None.)".to_owned()
    } else {
        String::from_utf8_lossy(message).into_owned()
    };
    Ok(Some(format!(
        "Creation of this diff was rejected by Herald rule H{}.\n  Rule: {}\nReason: {message}",
        rule.id, rule.name
    )))
}

/// The values of the fields of `used`.
async fn values(
    database: &Database,
    diff: &NewDiff<'_>,
    used: &[String],
) -> Result<Vec<(String, Php)>, MethodError> {
    // loadRepository(): the repository of the PHID, as the omnipotent
    // viewer sees it.
    let repository = match diff
        .repository_phid
        .filter(|phid| !phid.is_empty() && *phid != "0")
    {
        Some(phid) => {
            let sql = format!(
                "SELECT phid, versionControlSystem FROM {} WHERE phid = ?",
                database.table("repository", "repository")
            );
            match phab_db::sqlx::query(&sql)
                .bind(phid)
                .fetch_optional(database.pool())
                .await?
            {
                Some(row) => Some((
                    rows::text(&row, "phid")?,
                    rows::text(&row, "versionControlSystem")?,
                )),
                None => None,
            }
        }
        None => None,
    };
    let mut values = Vec::new();
    for field in used {
        let value = match field.as_str() {
            "differential.diff.author" => Php::str(diff.author),
            "differential.diff.author.projects" => {
                herald_author_projects(database, diff.author).await?
            }
            "differential.diff.repository" => repository
                .as_ref()
                .map_or(Php::Null, |(phid, _)| Php::str(phid)),
            "differential.diff.repository.projects" => match &repository {
                Some((phid, _)) => Php::list(
                    edges::load_edges(
                        database,
                        &[phab_core::Phid::new(phid)],
                        &[edges::OBJECT_HAS_PROJECT],
                        None,
                    )
                    .await?
                    .into_iter()
                    .map(|edge| Php::str(edge.dst.as_str())),
                ),
                None => Php::list([]),
            },
            "differential.diff.affected" => {
                let paths = paths(diff, repository.as_ref())?;
                Php::list(paths.iter().map(|path| Php::str(path)))
            }
            "differential.diff.content" => content(diff, repository.as_ref(), true, true)?,
            "differential.diff.new" => content(diff, repository.as_ref(), true, false)?,
            "differential.diff.old" => content(diff, repository.as_ref(), false, true)?,
            // getAppliedTransactions() is empty: no comment.
            "comment.content" => Php::list([]),
            // The editor sets no acting user on this adapter; other rules'
            // results are the engine's, not a value.
            "herald.acting-user" | "rule" => Php::Null,
            "contentsource" => Php::str("conduit"),
            "always" => Php::Bool(true),
            _ => continue,
        };
        values.push((field.clone(), value));
    }
    Ok(values)
}

/// `getAbsoluteRepositoryPathForChangeset()` of each changeset, in order.
fn paths(
    diff: &NewDiff<'_>,
    repository: Option<&(String, String)>,
) -> Result<Vec<String>, MethodError> {
    let Some((_, system)) = repository else {
        return Ok(diff
            .changesets
            .iter()
            .map(|changeset| format!("/{}", changeset.filename.trim_start_matches('/')))
            .collect());
    };
    if system == "svn" {
        return Err(MethodError::Unsupported(
            "Herald diff fields of Subversion repositories",
        ));
    }
    // getAbsoluteRepositoryPath(): the path of the diff's
    // `sourceControlPath` (a URI's), then the file's.
    // Only paths `parse_url()` keeps as they are: not `//host/...` (an
    // authority to PHP), nor control characters (which it turns into `_`).
    let base = match diff.source_control_path {
        None | Some("") => "/",
        Some(path)
            if path.starts_with('/')
                && !path.starts_with("//")
                && !path.contains(['?', '#'])
                && !path.chars().any(char::is_control) =>
        {
            path
        }
        Some(_) => return Err(MethodError::Unsupported("Herald diff fields of URI paths")),
    };
    Ok(diff
        .changesets
        .iter()
        .map(|changeset| {
            format!(
                "{}/{}",
                base.trim_end_matches('/'),
                changeset.filename.trim_start_matches('/')
            )
        })
        .collect())
}

/// `loadContentWithMask()`: each changeset's hunks' kept lines, the hunks
/// joined by newlines, by path (a later changeset of the same path
/// replaces the earlier's content in its place, as PHP's assignment).
fn content(
    diff: &NewDiff<'_>,
    repository: Option<&(String, String)>,
    added: bool,
    removed: bool,
) -> Result<Php, MethodError> {
    let mask = Include {
        added,
        removed,
        context: false,
    };
    let paths = paths(diff, repository)?;
    let mut entries: Vec<(Key, Php)> = Vec::new();
    for (path, changeset) in paths.iter().zip(diff.changesets) {
        let content: Vec<String> = changeset
            .hunks
            .iter()
            .map(|hunk| {
                hunk.content(mask)
                    .into_iter()
                    .map(|(_, line)| line)
                    .collect()
            })
            .collect();
        let key = Key::from(path.as_str());
        let value = Php::str(&content.join("\n"));
        match entries.iter_mut().find(|(existing, _)| *existing == key) {
            Some(entry) => entry.1 = value,
            None => entries.push((key, value)),
        }
    }
    Ok(Php::Array(entries))
}

#[cfg(test)]
mod tests {
    use super::*;
    use phab_diff::Hunk;
    use serde_json::json;

    fn changeset(filename: &str, changes: &str) -> NewChangeset {
        NewChangeset {
            old_file: None,
            filename: filename.to_owned(),
            change_type: 2,
            file_type: 1,
            metadata: None,
            old_properties: json!([]),
            new_properties: json!([]),
            away_paths: json!([]),
            add_lines: 1,
            del_lines: 1,
            hunks: vec![Hunk {
                old_offset: 1,
                old_len: 2,
                new_offset: 1,
                new_len: 2,
                changes: changes.to_owned(),
            }],
        }
    }

    fn diff<'a>(changesets: &'a [NewChangeset], base: Option<&'a str>) -> NewDiff<'a> {
        NewDiff {
            author: "PHID-USER-a",
            repository_phid: None,
            source_control_path: base,
            changesets,
            bytes: false,
        }
    }

    #[test]
    fn paths_without_a_repository_ignore_the_base() {
        let changesets = [changeset("/a/b.txt", " x\n-y\n+z\n")];
        let new = diff(&changesets, Some("/trunk/"));
        assert_eq!(paths(&new, None).unwrap(), vec!["/a/b.txt".to_owned()]);
        let git = ("PHID-REPO-x".to_owned(), "git".to_owned());
        assert_eq!(
            paths(&new, Some(&git)).unwrap(),
            vec!["/trunk/a/b.txt".to_owned()]
        );
        let svn = ("PHID-REPO-x".to_owned(), "svn".to_owned());
        assert!(paths(&new, Some(&svn)).is_err());
        let uri = diff(&changesets, Some("svn://host/trunk"));
        assert!(paths(&uri, Some(&git)).is_err());
        // `parse_url()` reads an authority, or turns control characters
        // into `_`: PHP's.
        let authority = diff(&changesets, Some("//host/secret"));
        assert!(paths(&authority, Some(&git)).is_err());
        let control = diff(&changesets, Some("/trunk\x01/"));
        assert!(paths(&control, Some(&git)).is_err());
    }

    #[test]
    fn content_keeps_the_masked_lines_and_the_last_changeset_of_a_path() {
        let changesets = [
            changeset("a.txt", " x\n-old\n+new\n"),
            changeset("b.txt", " y\n-gone\n+here\n"),
            changeset("a.txt", " x\n-older\n+newer\n"),
        ];
        let new = diff(&changesets, None);
        let added = content(&new, None, true, false).unwrap();
        assert_eq!(
            added,
            Php::Array(vec![
                (Key::from("/a.txt"), Php::str("newer\n")),
                (Key::from("/b.txt"), Php::str("here\n")),
            ])
        );
        let removed = content(&new, None, false, true).unwrap();
        assert_eq!(
            removed,
            Php::Array(vec![
                (Key::from("/a.txt"), Php::str("older\n")),
                (Key::from("/b.txt"), Php::str("gone\n")),
            ])
        );
    }
}
