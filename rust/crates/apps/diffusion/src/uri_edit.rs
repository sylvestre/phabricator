//! `diffusion.uri.edit` (`DiffusionURIEditConduitAPIMethod`): the
//! transactions of `DiffusionURIEditEngine` on an existing repository URI,
//! applied as `DiffusionURIEditor` does: the URI row, the transactions,
//! then `applyFinalEffects()`, which saves the repository with the
//! `remote-uri` of its Observe URI, rebuilds `repository_uriindex` from
//! the normalized URIs of its enabled URIs and clears the `needs-update`
//! status message; then the publish task (no mail, no feed, no Herald).
//!
//! `PhabricatorRepositoryURIQuery` ignores the rows of the builtin URIs
//! repository hosting left (Bug 2077950 removed hosting): they are
//! unknown URIs, as for PHP.
//!
//! Ported edit types: `uri`, `io`, `display` and `disable`, once each, on
//! URIs of Git repositories (the web form creates URIs too:
//! [`create_from_web()`]). Left to PHP: creating URIs from Conduit, the `repository`
//! type, URIs `PhutilURI` may read differently (see
//! [`crate::remote_uri`]), repositories served by a cluster, empty URIs,
//! URIs and repositories the viewer can't see or edit. Conduit gets `newObjectFromIdentifier()`'s
//! exception for unknown URIs. Edits without effect save the URI as PHP's
//! editors do (Conduit's and the web pages' continue on no effect).

use phab_app_differential::repository;
use phab_conduit::edit::{self, Identifier, Planned, Publication, RawTransaction};
use phab_conduit::{ApiRequest, Application, Method, MethodError, MethodFuture};
use phab_core::{Phid, PhidType, php};
use phab_db::editor::CONDUIT_SOURCE;
use phab_db::sqlx::mysql::MySqlRow;
use phab_db::{Database, rows};
use serde_json::{Map, Value, json};

use crate::import::repository::{STATUS_NEEDS_UPDATE, write_status_message};
use crate::remote_uri::{self, RemoteUri};

/// `PhabricatorRepositoryURIPHIDType::TYPECONST`.
const URI_PHID_TYPE: PhidType = PhidType::new(*b"RURI");
/// `getAvailableIOTypeOptions()`.
const IO_TYPES: [&str; 4] = ["default", "none", "observe", "mirror"];
/// `getAvailableDisplayTypeOptions()`.
const DISPLAY_TYPES: [&str; 3] = ["default", "always", "never"];
/// `PhabricatorRepositoryURI::IO_OBSERVE`.
const IO_OBSERVE: &str = "observe";

fn unsupported(what: &'static str) -> MethodError {
    MethodError::Unsupported(what)
}

/// One transaction of the request.
#[derive(Debug, Clone, PartialEq)]
enum Change {
    Uri(String),
    Io(String),
    Display(String),
    Disable(bool),
}

/// The transactions of the request, as the edit types build them.
fn changes(request: &ApiRequest<'_>, raw: &[RawTransaction]) -> Result<Vec<Change>, MethodError> {
    edit::check_unique(
        &raw.iter()
            .map(|xaction| xaction.kind.as_str())
            .collect::<Vec<_>>(),
    )?;
    raw.iter()
        .map(|xaction| {
            let kind = xaction.kind.as_str();
            let text = || edit::string(kind, &xaction.value);
            Ok(match kind {
                "uri" => Change::Uri(text()?),
                "io" => Change::Io(text()?),
                "display" => Change::Display(text()?),
                "disable" => {
                    Change::Disable(edit::boolean(kind, &xaction.value, request.strictly_typed)?)
                }
                _ => return Err(unsupported("transactions not ported")),
            })
        })
        .collect()
}

/// A `repository_uri` row.
#[derive(Debug, Clone, PartialEq)]
struct UriRow {
    id: i64,
    phid: String,
    uri: String,
    io: String,
    display: String,
    disabled: bool,
}

const URI_COLUMNS: &str = "id, phid, uri, ioType, displayType, isDisabled";

/// `PhabricatorRepositoryURIQuery::buildWhereClauseParts()`: the rows of
/// the builtin URIs hosting left are ignored.
const NOT_BUILTIN: &str = "builtinProtocol IS NULL";

impl UriRow {
    fn from_row(row: &MySqlRow) -> Result<Self, MethodError> {
        Ok(Self {
            id: rows::int(row, "id")?,
            phid: rows::text(row, "phid")?,
            uri: rows::text(row, "uri")?,
            io: rows::text(row, "ioType")?,
            display: rows::text(row, "displayType")?,
            disabled: rows::int(row, "isDisabled")? != 0,
        })
    }

    /// `getEffectiveIOType()`.
    fn effective_io(&self) -> &str {
        if self.io == "default" {
            "none"
        } else {
            &self.io
        }
    }

    /// `getEffectiveURI()`.
    fn effective_uri(&self) -> Result<RemoteUri, MethodError> {
        RemoteUri::parse(&self.uri)
            .map(RemoteUri::effective)
            .ok_or(unsupported("URIs PhutilURI may read differently"))
    }
}

/// The columns of the repository the edit reads and writes.
#[derive(Debug, Clone, PartialEq)]
struct RepositoryRow {
    id: i64,
    phid: String,
    details: Map<String, Value>,
    /// `git` or `hg`.
    vcs: String,
}

/// The URI and its repository, with `CAN_VIEW` on the repository (the
/// URI's query) and `CAN_EDIT`, which the URI's extended policy requires.
async fn load(
    request: &ApiRequest<'_>,
    identifier: Identifier,
    missing: impl FnOnce() -> MethodError,
) -> Result<(UriRow, RepositoryRow), MethodError> {
    let context = request.context;
    let database = &context.database;
    let table = database.table("repository", "repository_uri");
    let (column, value) = match identifier {
        Identifier::Id(id) => ("id", id.to_string()),
        Identifier::Phid(phid) => ("phid", phid),
    };
    let sql = format!(
        "SELECT {URI_COLUMNS}, repositoryPHID FROM {table} WHERE {column} = ? AND {NOT_BUILTIN}"
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(value)
        .fetch_optional(database.pool())
        .await?
        .ok_or_else(missing)?;
    let uri = UriRow::from_row(&row)?;
    let repository_phid = rows::text(&row, "repositoryPHID")?;
    let repository = load_repository(request, repository_phid).await?;
    Ok((uri, repository))
}

/// The repository of a URI, which the viewer must see and edit: a Git
/// repository not served by a cluster.
async fn load_repository(
    request: &ApiRequest<'_>,
    repository_phid: String,
) -> Result<RepositoryRow, MethodError> {
    let context = request.context;
    let database = &context.database;
    let found = repository::load(database, &[Phid::new(repository_phid)]).await?;
    let visible = repository::visible(
        database,
        &context.config,
        &request.viewer,
        found,
        request.now,
    )
    .await
    .map_err(MethodError::internal)?;
    let found = visible
        .into_iter()
        .next()
        .ok_or(unsupported("URIs of repositories the viewer can't see"))?;
    if !repository::can_edit(
        database,
        &context.config,
        &request.viewer,
        &found,
        request.now,
    )
    .await
    .map_err(MethodError::internal)?
    {
        return Err(unsupported("URIs of repositories the viewer can't edit"));
    }
    let sql = format!(
        "SELECT id, phid, versionControlSystem, details, almanacServicePHID FROM {} WHERE id = ?",
        database.table("repository", "repository")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(found.id)
        .fetch_one(database.pool())
        .await?;
    let vcs = rows::text(&row, "versionControlSystem")?;
    if vcs != "git" && vcs != "hg" {
        return Err(unsupported("URIs of Subversion repositories"));
    }
    if rows::opt_text(&row, "almanacServicePHID")?.is_some_and(|phid| !phid.is_empty()) {
        return Err(unsupported("repositories served by a cluster"));
    }
    let details = match rows::json(&row, "details")? {
        Value::Object(details) => details,
        Value::Array(list) if list.is_empty() => Map::new(),
        _ => return Err(unsupported("repository details which are not a dictionary")),
    };
    Ok(RepositoryRow {
        id: rows::int(&row, "id")?,
        phid: rows::text(&row, "phid")?,
        details,
        vcs,
    })
}

/// `PhabricatorRepositoryURIQuery::withRepositories()`: the URIs of the
/// repository, newest first.
async fn repository_uris(
    database: &Database,
    repository_phid: &str,
) -> Result<Vec<UriRow>, MethodError> {
    let sql = format!(
        "SELECT {URI_COLUMNS} FROM {} WHERE repositoryPHID = ? AND {NOT_BUILTIN} ORDER BY id DESC",
        database.table("repository", "repository_uri")
    );
    phab_db::sqlx::query(&sql)
        .bind(repository_phid)
        .fetch_all(database.pool())
        .await?
        .iter()
        .map(UriRow::from_row)
        .collect()
}

/// The validation error of a new I/O type (`validateTransaction()` of
/// `TYPE_IO`).
fn io_error(edited: &UriRow, others: &[UriRow], new: &str) -> Option<String> {
    if !IO_TYPES.contains(&new) {
        return Some(format!(
            "Value \"{new}\" is not a valid IO setting for this URI. Available types for \
             this URI are: {}.",
            IO_TYPES.join(", ")
        ));
    }
    if new != IO_OBSERVE {
        return None;
    }
    // Observe: no other Observe URI.
    others
        .iter()
        .filter(|uri| uri.id != edited.id)
        .any(|uri| uri.effective_io() == IO_OBSERVE)
        .then(|| {
            "You can not set this URI to use Observe IO because another URI for this repository \
             is already configured in Observe IO mode. A repository can not observe two \
             different remotes simultaneously. Turn off IO for the other URI first."
                .to_owned()
        })
}

/// The values of the transactions, the URI as they leave it, and the
/// validation errors.
fn plan(
    row: &UriRow,
    others: &[UriRow],
    changes: Vec<Change>,
) -> Result<(Vec<Planned>, UriRow, Vec<String>), MethodError> {
    let mut edited = row.clone();
    let mut transactions = Vec::new();
    // `validateTransaction()` runs for each type in the order of
    // `getTransactionTypes()`: the URI's, the I/O's, the display's.
    let mut ranked: Vec<(usize, Vec<String>)> = Vec::new();
    for change in changes {
        let rank = match &change {
            Change::Uri(_) => 0,
            Change::Io(_) => 1,
            Change::Display(_) => 2,
            Change::Disable(_) => 3,
        };
        let mut errors = Vec::new();
        let (kind, old, new) = match change {
            Change::Uri(uri) => {
                // An empty URI is a missing field error, which Conduit's
                // editor drops (`setContinueOnMissingFields()`), without
                // checking the URI; the web forms show it.
                if uri.chars().count() > 255 {
                    return Err(unsupported("URIs longer than their column"));
                }
                if uri != row.uri && !uri.is_empty() {
                    let error = remote_uri::validation_error(&uri)
                        .ok_or(unsupported("URIs PhutilURI may read differently"))?;
                    errors.extend(error);
                }
                edited.uri.clone_from(&uri);
                ("diffusion.uri.uri", json!(row.uri), json!(uri))
            }
            Change::Io(io) => {
                errors.extend(io_error(row, others, &io));
                edited.io.clone_from(&io);
                ("diffusion.uri.io", json!(row.io), json!(io))
            }
            Change::Display(display) => {
                if !DISPLAY_TYPES.contains(&display.as_str()) {
                    errors.push(format!(
                        "Value \"{display}\" is not a valid display setting for this URI. \
                         Available types for this URI are: {}.",
                        DISPLAY_TYPES.join(", ")
                    ));
                }
                edited.display.clone_from(&display);
                ("diffusion.uri.display", json!(row.display), json!(display))
            }
            Change::Disable(disabled) => {
                edited.disabled = disabled;
                (
                    "diffusion.uri.disable",
                    json!(i64::from(row.disabled)),
                    json!(i64::from(disabled)),
                )
            }
        };
        transactions.push(Planned::new(URI_PHID_TYPE, kind, (old, new)));
        ranked.push((rank, errors));
    }
    ranked.sort_by_key(|(rank, _)| *rank);
    let errors = ranked.into_iter().flat_map(|(_, errors)| errors).collect();
    Ok((transactions, edited, errors))
}

/// What `applyFinalEffects()` writes: the repository's details and the
/// URI index.
struct FinalEffects {
    details: Map<String, Value>,
    index: Vec<String>,
}

/// `applyFinalEffects()` once `edited` is saved.
fn final_effects(
    repository: &RepositoryRow,
    uris: &[UriRow],
    base: &RemoteUri,
) -> Result<FinalEffects, MethodError> {
    let mut details = repository.details.clone();
    // `PhutilURI` of an empty URI prints nothing, and normalizes to the
    // void domain.
    let remote = match uris.iter().find(|uri| uri.io == IO_OBSERVE) {
        Some(observe) if observe.uri.is_empty() => json!(""),
        Some(observe) => json!(observe.effective_uri()?.to_uri_string()),
        None => Value::Null,
    };
    details.insert("remote-uri".to_owned(), remote);
    // getURINormalizerDomainMap().
    let domains = [("<base-uri>", base.domain.to_ascii_lowercase())];
    let index = uris
        .iter()
        .filter(|uri| !uri.disabled)
        .map(|uri| {
            if uri.uri.is_empty() {
                return Ok("<void>/".to_owned());
            }
            let display = uri.effective_uri()?.to_uri_string();
            let normalized = if repository.vcs == "hg" {
                remote_uri::normalized_hg(&display, &domains)
            } else {
                remote_uri::normalized_git(&display, &domains)
            };
            normalized.ok_or(unsupported("URIs PhutilURI may read differently"))
        })
        .collect::<Result<_, _>>()?;
    Ok(FinalEffects { details, index })
}

/// Writes the edit: the URI (inserted when its ID is 0) and its
/// transactions, then the final effects. Returns the URI's ID.
async fn write(
    database: &Database,
    (publication, edited): (&Publication, &UriRow),
    (repository, effects): (&RepositoryRow, &FinalEffects),
    now: i64,
) -> Result<i64, MethodError> {
    let mut transaction = database.pool().begin().await?;
    let mut id = edited.id;
    if id == 0 {
        // A new URI (`initializeNewURI()` and the transactions' values).
        let inserted = phab_db::sqlx::query(&format!(
            "INSERT INTO {} (phid, repositoryPHID, uri, builtinProtocol, builtinIdentifier, \
             ioType, displayType, isDisabled, dateCreated, dateModified, credentialPHID) \
             VALUES (?, ?, ?, NULL, NULL, ?, ?, ?, ?, ?, NULL)",
            database.table("repository", "repository_uri")
        ))
        .bind(&edited.phid)
        .bind(&repository.phid)
        .bind(&edited.uri)
        .bind(&edited.io)
        .bind(&edited.display)
        .bind(i64::from(edited.disabled))
        .bind(now)
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        id = i64::try_from(inserted.last_insert_id()).map_err(MethodError::internal)?;
    } else {
        // Lisk saves every column; only these change.
        phab_db::sqlx::query(&format!(
            "UPDATE {} SET uri = ?, ioType = ?, displayType = ?, isDisabled = ?, \
             dateModified = ? WHERE id = ?",
            database.table("repository", "repository_uri")
        ))
        .bind(&edited.uri)
        .bind(&edited.io)
        .bind(&edited.display)
        .bind(i64::from(edited.disabled))
        .bind(now)
        .bind(edited.id)
        .execute(&mut *transaction)
        .await?;
    }
    let table = database.table("repository", "repository_uritransaction");
    publication
        .write_transactions(&mut transaction, &table, now)
        .await?;
    transaction.commit().await?;

    // applyFinalEffects(): the repository, then the index.
    phab_db::sqlx::query(&format!(
        "UPDATE {} SET details = ?, dateModified = ? WHERE id = ?",
        database.table("repository", "repository")
    ))
    .bind(php::json_encode(&php::round_trip(&Value::Object(
        effects.details.clone(),
    ))))
    .bind(now)
    .bind(repository.id)
    .execute(database.pool())
    .await?;
    let table = database.table("repository", "repository_uriindex");
    let mut transaction = database.pool().begin().await?;
    phab_db::sqlx::query(&format!("DELETE FROM {table} WHERE repositoryPHID = ?"))
        .bind(&repository.phid)
        .execute(&mut *transaction)
        .await?;
    if !effects.index.is_empty() {
        let sql = format!(
            "INSERT INTO {table} (repositoryPHID, repositoryURI) VALUES {}",
            vec!["(?, ?)"; effects.index.len()].join(", ")
        );
        let mut query = phab_db::sqlx::query(&sql);
        for uri in &effects.index {
            query = query.bind(&repository.phid).bind(uri);
        }
        query.execute(&mut *transaction).await?;
    }
    transaction.commit().await?;
    write_status_message(
        database,
        repository.id,
        (STATUS_NEEDS_UPDATE, None),
        &json!([]),
        now,
    )
    .await?;
    let mut connection = database.pool().acquire().await?;
    publication.schedule(&mut connection, database, now).await?;
    Ok(id)
}

/// A URI of a repository as `PhabricatorRepository::getURIs()` attaches
/// it, for the web pages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachedUri {
    /// The row ID.
    pub id: i64,
    /// The URI PHID.
    pub phid: String,
    /// The `uri` column.
    pub uri: String,
    /// `ioType`, as stored (`default` included).
    pub io: String,
    /// `displayType`, as stored.
    pub display: String,
    /// `isDisabled`.
    pub disabled: bool,
    /// `getDisplayURI()` and its protocol, `None` for URIs `PhutilURI` may
    /// read differently.
    pub display_uri: Option<(String, String)>,
}

impl AttachedUri {
    /// `getEffectiveIOType()`.
    pub fn effective_io(&self) -> &str {
        if self.io == "default" {
            "none"
        } else {
            &self.io
        }
    }

    /// `getEffectiveDisplayType()`: the default is `never`.
    pub fn effective_display(&self) -> &str {
        if self.display == "default" {
            "never"
        } else {
            &self.display
        }
    }
}

/// The URIs of the repository `phid` (newest first), as `getURIs()`
/// attaches them.
///
/// # Errors
///
/// [`MethodError::Unsupported`] for Subversion repositories.
pub async fn attached_uris(
    database: &Database,
    phid: &str,
) -> Result<Vec<AttachedUri>, MethodError> {
    let sql = format!(
        "SELECT versionControlSystem FROM {} WHERE phid = ?",
        database.table("repository", "repository")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(phid)
        .fetch_optional(database.pool())
        .await?
        .ok_or(unsupported("unknown repositories"))?;
    if !matches!(
        rows::text(&row, "versionControlSystem")?.as_str(),
        "git" | "hg"
    ) {
        return Err(unsupported("URIs of Subversion repositories"));
    }
    let uris = repository_uris(database, phid).await?;
    Ok(uris
        .into_iter()
        .map(|uri| {
            let display_uri = uri
                .effective_uri()
                .ok()
                .map(|parsed| (parsed.to_uri_string(), parsed.protocol.clone()));
            AttachedUri {
                id: uri.id,
                phid: uri.phid,
                uri: uri.uri,
                io: uri.io,
                display: uri.display,
                disabled: uri.disabled,
                display_uri,
            }
        })
        .collect())
}

/// The post of the creation form of a URI of the repository
/// `repository_phid` (`DiffusionURIEditEngine` with a web content
/// source): its URI, I/O and display types, on a URI
/// `initializeNewURI()` makes (default I/O and display types, enabled).
/// The transactions are `core:create` and those with an effect, each
/// marked `core.create`; then the final effects and the publish task, as
/// for edits. Returns the new URI's ID, or PHP's validation errors
/// (nothing is written).
///
/// # Errors
///
/// [`MethodError::Unsupported`], before anything is written, for what is
/// left to PHP as on edits (repositories the viewer can't see or edit,
/// other than Git or served by a cluster, URIs `PhutilURI` may read
/// differently or longer than their column).
pub async fn create_from_web(
    request: &ApiRequest<'_>,
    repository_phid: &str,
    (uri, io, display): (String, String, String),
) -> Result<Result<i64, Vec<String>>, MethodError> {
    let created = create(
        request,
        (repository_phid, false),
        uri,
        vec![Change::Io(io), Change::Display(display)],
        phab_db::editor::WEB_SOURCE,
    )
    .await?;
    Ok(created.map(|(id, _)| id))
}

/// `diffusion.uri.edit` without an object: a URI created from its
/// `repository`, `uri` and other transactions, in this order (as
/// `DiffusionURIEditEngine` lists its fields), each once. The
/// `diffusion.uri.repository` transaction is written after `core:create`.
/// A missing repository or URI, an empty URI (a missing field error PHP
/// drops, creating a URI without one) and other orders are left to PHP.
async fn create_from_conduit(
    request: &ApiRequest<'_>,
    raw: &[RawTransaction],
) -> Result<Value, MethodError> {
    edit::check_types(raw, &["repository", "uri", "io", "display", "disable"])?;
    let (repository, rest) = match raw {
        [repository, rest @ ..] if repository.kind == "repository" => (repository, rest),
        [uri] if uri.kind == "uri" => return Err(without_repository(request, &uri.value)?),
        _ => return Err(unsupported("new URIs without a repository first")),
    };
    let repository_phid = edit::string("repository", &repository.value)?;
    let mut changes = changes(request, rest)?.into_iter();
    let Some(Change::Uri(uri)) = changes.next() else {
        return Err(unsupported("new URIs without a URI second"));
    };
    if uri.is_empty() {
        return Err(unsupported("new URIs without a URI"));
    }
    match create(
        request,
        (&repository_phid, true),
        uri,
        changes.collect(),
        CONDUIT_SOURCE,
    )
    .await?
    {
        Ok((id, publication)) => Ok(publication.response(id)),
        Err(errors) => Err(edit::validation_error(&errors)),
    }
}

/// A new URI given only its `uri`: PHP's validation errors, the missing
/// repository's (`TYPE_REPOSITORY` validates first) then the URI's.
/// Empty URIs and URIs Rust doesn't read are left to PHP.
fn without_repository(request: &ApiRequest<'_>, value: &Value) -> Result<MethodError, MethodError> {
    let uri = edit::string("uri", value)?;
    edit::require_writes(request)?;
    edit::actor(request)?;
    if uri.is_empty() {
        return Err(unsupported("new URIs without a URI"));
    }
    let uri_error = remote_uri::validation_error(&uri)
        .ok_or(unsupported("URIs PhutilURI may read differently"))?;
    let mut errors = vec![
        "When creating a repository URI, you must specify which repository the URI will belong \
         to."
        .to_owned(),
    ];
    errors.extend(uri_error);
    Ok(edit::validation_error(&errors))
}

/// A URI of the repository `repository_phid` (with its
/// `diffusion.uri.repository` transaction when the flag says so), its URI
/// `uri` and the `others` changes, on a URI `initializeNewURI()` makes
/// (default I/O and display types, enabled), with the content source
/// `source`. The transactions are `core:create` and those with an effect,
/// each marked `core.create`; then the final effects and the publish task,
/// as for edits. Returns the new URI's ID and the publication, or PHP's
/// validation error (nothing is written).
async fn create(
    request: &ApiRequest<'_>,
    (repository_phid, repository_transaction): (&str, bool),
    uri: String,
    others: Vec<Change>,
    source: &'static str,
) -> Result<Result<(i64, Publication), Vec<String>>, MethodError> {
    edit::require_writes(request)?;
    let actor = edit::actor(request)?;
    let repository = load_repository(request, repository_phid.to_owned()).await?;
    let config = &request.context.config;
    let base = config
        .base_uri()
        .ok()
        .and_then(RemoteUri::parse)
        .ok_or(unsupported("base URIs PhutilURI may read differently"))?;
    let uris = repository_uris(&request.context.database, &repository.phid).await?;
    let new = UriRow {
        id: 0,
        phid: Phid::generate(URI_PHID_TYPE, None).into_string(),
        uri: String::new(),
        io: "default".to_owned(),
        display: "default".to_owned(),
        disabled: false,
    };
    let mut errors = Vec::new();
    if uri.is_empty() {
        errors.push("A repository URI must have a nonempty URI.".to_owned());
    } else if uri.chars().count() > 255 {
        return Err(unsupported("URIs longer than their column"));
    } else {
        let error = remote_uri::validation_error(&uri)
            .ok_or(unsupported("URIs PhutilURI may read differently"))?;
        errors.extend(error);
    }
    if others.iter().any(|change| matches!(change, Change::Uri(_))) {
        return Err(unsupported("several URI transactions"));
    }
    let (mut transactions, mut edited, more) = plan(&new, &uris, others)?;
    errors.extend(more);
    if !errors.is_empty() {
        return Ok(Err(errors));
    }
    edited.uri.clone_from(&uri);
    // A new object's URI is null before its transaction.
    transactions.insert(
        0,
        Planned::new(
            URI_PHID_TYPE,
            "diffusion.uri.uri",
            (Value::Null, json!(uri)),
        ),
    );
    if repository_transaction {
        transactions.insert(
            0,
            Planned::new(
                URI_PHID_TYPE,
                "diffusion.uri.repository",
                (Value::Null, json!(repository.phid)),
            ),
        );
    }
    transactions.insert(
        0,
        Planned::new(URI_PHID_TYPE, "core:create", (Value::Null, Value::Null)),
    );
    let transactions: Vec<Planned> = transactions
        .into_iter()
        .filter(|planned| planned.kind == "core:create" || planned.has_effect())
        .map(|mut planned| {
            planned
                .metadata
                .insert("core.create".to_owned(), json!(true));
            planned
        })
        .collect();
    let mut saved = vec![edited.clone()];
    saved.extend(uris);
    let effects = final_effects(&repository, &saved, &base)?;
    let database = &request.context.database;
    let mut publication =
        Publication::new(database, actor, edited.phid.clone(), transactions).await?;
    publication.content_source = source;
    publication.is_new_object = true;
    let id = write(
        database,
        (&publication, &edited),
        (&repository, &effects),
        request.now,
    )
    .await?;
    Ok(Ok((id, publication)))
}

/// Applies the transactions of `request` (its `objectIdentifier` and
/// `transactions`, as `diffusion.uri.edit` reads them) on an existing
/// repository URI, with the content source `source`
/// (`phab_db::editor::CONDUIT_SOURCE` or `WEB_SOURCE`), for the web forms
/// which make the same edits.
///
/// # Errors
///
/// [`MethodError::Unsupported`], before anything is written, for what is
/// left to PHP, and PHP's validation errors.
pub async fn apply(request: &ApiRequest<'_>, source: &'static str) -> Result<Value, MethodError> {
    UriEdit::run(request, source).await
}

/// `diffusion.uri.edit`.
pub struct UriEdit;

impl UriEdit {
    async fn run(request: &ApiRequest<'_>, source: &'static str) -> Result<Value, MethodError> {
        let raw = edit::raw_transactions(request)?;
        let Some(identifier) = edit::identifier(request)? else {
            if source != CONDUIT_SOURCE {
                return Err(unsupported("creating repository URIs"));
            }
            return create_from_conduit(request, &raw).await;
        };
        edit::require_writes(request)?;
        let actor = edit::actor(request)?;
        // Conduit gets `newObjectFromIdentifier()`'s exception, which
        // quotes the identifier; the web pages leave it to PHP.
        let missing = || {
            if source == CONDUIT_SOURCE {
                edit::missing_object(request, &identifier)
            } else {
                unsupported("unknown URIs")
            }
        };
        let (row, repository) = load(request, identifier.clone(), missing).await?;
        // `DiffusionURIEditEngine`'s fields, the same for every URI.
        edit::check_types(&raw, &["repository", "uri", "io", "display", "disable"])?;
        let config = &request.context.config;
        let base = config
            .base_uri()
            .ok()
            .and_then(RemoteUri::parse)
            .ok_or(unsupported("base URIs PhutilURI may read differently"))?;
        let uris = repository_uris(&request.context.database, &repository.phid).await?;
        let changes = changes(request, &raw)?;
        if source != CONDUIT_SOURCE
            && changes
                .iter()
                .any(|change| matches!(change, Change::Uri(uri) if uri.is_empty()))
        {
            return Err(unsupported("empty URIs on edits"));
        }
        let (transactions, edited, errors) = plan(&row, &uris, changes)?;
        if !errors.is_empty() {
            return Err(edit::validation_error(&errors));
        }
        let transactions: Vec<Planned> = transactions
            .into_iter()
            .filter(Planned::has_effect)
            .collect();
        // Conduit's editor and the web pages' continue on no effect
        // (`setContinueOnNoEffect()`): they save the URI, apply the final
        // effects and queue the publish task anyway.
        let saved: Vec<UriRow> = uris
            .iter()
            .map(|uri| {
                if uri.id == edited.id {
                    edited.clone()
                } else {
                    uri.clone()
                }
            })
            .collect();
        let effects = final_effects(&repository, &saved, &base)?;

        let database = &request.context.database;
        let mut publication =
            Publication::new(database, actor, row.phid.clone(), transactions).await?;
        publication.content_source = source;
        write(
            database,
            (&publication, &edited),
            (&repository, &effects),
            request.now,
        )
        .await?;
        Ok(publication.response(row.id))
    }
}

impl Method for UriEdit {
    fn name(&self) -> &'static str {
        "diffusion.uri.edit"
    }

    fn params(&self) -> &'static [&'static str] {
        &["transactions", "objectIdentifier"]
    }

    fn application(&self) -> Option<Application> {
        Some(crate::APPLICATION)
    }

    fn execute<'a>(&'a self, request: &'a ApiRequest<'a>) -> MethodFuture<'a> {
        Box::pin(Self::run(request, CONDUIT_SOURCE))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uri(id: i64, io: &str) -> UriRow {
        UriRow {
            id,
            phid: format!("PHID-RURI-{id}"),
            uri: "https://example.com/x.git".to_owned(),
            io: io.to_owned(),
            display: "default".to_owned(),
            disabled: false,
        }
    }

    #[test]
    fn checks_io_types_like_php() {
        let edited = uri(1, "default");
        assert_eq!(io_error(&edited, &[uri(2, "mirror")], "observe"), None);
        assert_eq!(io_error(&edited, &[uri(1, "observe")], "observe"), None);
        assert!(
            io_error(&edited, &[uri(2, "observe")], "observe")
                .is_some_and(|error| error.contains("observe two different remotes"))
        );
        assert_eq!(io_error(&edited, &[uri(2, "readwrite")], "observe"), None);
        assert!(
            io_error(&edited, &[], "readwrite")
                .is_some_and(|error| error.contains("default, none, observe, mirror"))
        );
    }
}
