//! `file.search`: `PhabricatorFileSearchEngine` through
//! `buildConduitResponse()`.
//!
//! Ported: the `authorPHIDs`, `explicit`, `createdStart`, `createdEnd`,
//! `name` (the file name ngrams), `ids` and `phids` constraints, the `newest` and `oldest` orders, paging
//! and the fields. Visibility follows `PhabricatorFileQuery::loadPage()`
//! for files attached to revisions, diffs, repositories and projects, the
//! objects of applications which register an [`ObjectChecker`]
//! (Harbormaster's build logs), and thumbnails of visible files. Left to
//! PHP: names with more than 16 ngrams (PHP joins 16 of them, chosen at
//! random) or text Rust doesn't lowercase as PHP, files attached to other
//! objects or chains of thumbnails deeper than four. Saved and
//! builtin queries and the vectors of the builtin orders are ported.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Mutex, OnceLock};

use phab_app_differential::{repository, storage};
use phab_conduit::pager::{self, Direction, Paging, PolicyAwareQuery};
use phab_conduit::search::{self, Clauses, Constraints, IdOrder, Orders, SavedField, SavedQuery};
use phab_conduit::{ApiRequest, Application, Method, MethodError, MethodFuture};
use phab_core::{Phid, PhidType};
use phab_db::{Database, rows};
use phab_policy::{POLICY_NOONE, POLICY_PUBLIC, POLICY_USER};
use serde_json::{Map, Value, json};

use crate::File;

/// `PhabricatorFilesApplication`.
pub const APPLICATION: Application = Application {
    class: "PhabricatorFilesApplication",
    name: "Files",
};

const QUERY_CLASS: &str = "PhabricatorFileQuery";

const VALID_CONSTRAINTS: &[&str] = &[
    "authorPHIDs",
    "explicit",
    "createdStart",
    "createdEnd",
    "name",
    "ids",
    "phids",
];

const ORDERS: Orders = Orders::ids(QUERY_CLASS);

/// `PhabricatorFileSearchEngine`.
const ENGINE: &str = "PhabricatorFileSearchEngine";

/// The search fields whose saved values Conduit reads.
const SAVED_FIELDS: &[SavedField] = &[
    SavedField::new("authorPHIDs").users(),
    SavedField::new("explicit"),
    SavedField::new("createdStart").dates(),
    SavedField::new("createdEnd").dates(),
    SavedField::new("name"),
    SavedField::new("ids"),
    SavedField::new("phids"),
    SavedField::conduit("subscriberPHIDs", "subscribers").users(),
];

/// `buildSavedQueryFromBuiltin()` of the builtin queries the viewer has.
fn builtin(viewer: &phab_policy::Viewer, key: &str) -> Option<Vec<(&'static str, Value)>> {
    match key {
        "all" => Some(Vec::new()),
        // Only for a logged-in viewer.
        "authored" => Some(vec![
            ("authorPHIDs", json!([viewer.phid.as_ref()?.as_str()])),
            ("explicit", json!(true)),
        ]),
        _ => None,
    }
}

/// The ported constraints.
#[derive(Debug, Default)]
struct Filters {
    authors: Option<Vec<String>>,
    explicit: Option<bool>,
    created: (Option<i64>, Option<i64>),
    ids: Option<Vec<i64>>,
    phids: Option<Vec<String>>,
    name: Option<NameNgrams>,
}

/// `withNameNgrams()`: the ngrams of the name joined
/// (`buildNgramsJoinClause()`), and its tokens matched with `LIKE`
/// (`buildNgramsWhereClause()`).
#[derive(Debug)]
struct NameNgrams {
    ngrams: Vec<String>,
    tokens: Vec<String>,
}

impl NameNgrams {
    /// `withNgramsConstraint()` of `value`: nothing for the empty string.
    fn new(value: &str) -> Result<Option<Self>, MethodError> {
        use phab_app_search::text;
        if value.is_empty() {
            return Ok(None);
        }
        let unsupported = |error: text::Unsupported| MethodError::Unsupported(error.0);
        // Values shorter than three characters join no ngram.
        let ngrams = if value.chars().count() < 3 {
            Vec::new()
        } else {
            text::substring_ngrams(value).map_err(unsupported)?
        };
        if ngrams.len() > 16 {
            return Err(MethodError::Unsupported(
                "file name searches with more than 16 ngrams",
            ));
        }
        Ok(Some(Self {
            ngrams,
            tokens: text::ngram_tokens(value).map_err(unsupported)?,
        }))
    }
}

impl Filters {
    fn parse(constraints: &Constraints, strict: bool) -> Result<Self, MethodError> {
        let mut filters = Self::default();
        if let Some((key, value)) = constraints.get(&["name"]) {
            filters.name = NameNgrams::new(&search::string(key, value)?)?;
        }
        if let Some((key, value)) = constraints.get(&["authorPHIDs"]) {
            let list = search::list(key, value, true)?;
            let authors = search::plain_phids(list, "PHID-USER-")?;
            filters.authors = Some(authors).filter(|authors| !authors.is_empty());
        }
        if let Some((key, value)) = constraints.get(&["explicit"]) {
            filters.explicit = Some(search::bool(key, value, strict)?);
        }
        if let Some((key, value)) = constraints.get(&["createdStart"]) {
            filters.created.0 = Some(search::epoch(key, value, strict)?);
        }
        if let Some((key, value)) = constraints.get(&["createdEnd"]) {
            filters.created.1 = Some(search::epoch(key, value, strict)?);
        }
        if let Some((key, value)) = constraints.get(&["ids"]) {
            filters.ids = Some(search::int_list(key, value, strict)?);
        }
        if let Some((key, value)) = constraints.get(&["phids"]) {
            filters.phids = Some(search::string_list(key, value, false)?);
        }
        Ok(filters)
    }

    fn add_conditions(&self, database: &Database, clauses: &mut Clauses) {
        // The engine's query never shows deleted files.
        clauses.condition("isDeleted = 0", []);
        if let Some(authors) = &self.authors {
            clauses.in_list("authorPHID", search::strings(authors));
        }
        if let Some(explicit) = self.explicit {
            clauses.condition("isExplicitUpload = ?", [json!(i64::from(explicit))]);
        }
        if let Some(start) = self.created.0 {
            clauses.condition("dateCreated >= ?", [json!(start)]);
        }
        if let Some(end) = self.created.1 {
            clauses.condition("dateCreated <= ?", [json!(end)]);
        }
        if let Some(ids) = &self.ids {
            clauses.in_list("id", ids.iter().map(|id| json!(id)));
        }
        if let Some(phids) = &self.phids {
            clauses.in_list("phid", search::strings(phids));
        }
        if let Some(name) = &self.name {
            // A join per ngram in PHP, grouped by file: the files which
            // have every ngram.
            let table = database.table("file", "file_filename_ngrams");
            for ngram in &name.ngrams {
                clauses.condition(
                    format!("id IN (SELECT objectID FROM {table} WHERE ngram = ?)"),
                    [json!(ngram)],
                );
            }
            for token in &name.tokens {
                clauses.condition(
                    "name LIKE ?",
                    [json!(format!("%{}%", phab_db::like_escape(token)))],
                );
            }
        }
    }
}

/// Objects of other applications files may be attached to, whose
/// visibility the caller knows (this crate can't load them): their PHID
/// types (`HMCL`) and those the viewer can see.
#[derive(Debug, Clone, Default)]
pub struct OtherObjects {
    /// The four letters of the PHID types the caller checked.
    pub types: Vec<&'static str>,
    /// The objects of those types the viewer can see.
    pub visible: HashSet<Phid>,
}

impl OtherObjects {
    fn checks(&self, phid: &Phid) -> bool {
        phid.as_str()
            .get(5..9)
            .is_some_and(|code| self.types.contains(&code))
    }
}

/// What an [`ObjectChecker`] returns: the objects the viewer can see.
pub type VisibleFuture<'a> =
    Pin<Box<dyn Future<Output = Result<HashSet<Phid>, MethodError>> + Send + 'a>>;

/// The objects of these PHIDs, all of the checker's PHID type, the
/// request's viewer can see, as their application's query filters them.
/// Applications which depend on this one register theirs (Harbormaster:
/// the build logs archived into files), so `PhabricatorFileQuery`'s
/// attached objects of their types are checked wherever files load.
pub type ObjectChecker = for<'a> fn(&'a ApiRequest<'a>, Vec<Phid>) -> VisibleFuture<'a>;

static CHECKER: OnceLock<(&'static str, ObjectChecker)> = OnceLock::new();

/// Registers the checker of the objects of the PHID type `phid_type` (its
/// four letters), once; later calls are ignored.
pub fn set_object_checker(phid_type: &'static str, checker: ObjectChecker) {
    let _ = CHECKER.set((phid_type, checker));
}

/// The registered checker of `phid`'s type, if any.
fn checker_of(phid: &Phid) -> Option<ObjectChecker> {
    let (phid_type, checker) = CHECKER.get()?;
    (phid.as_str().get(5..9) == Some(*phid_type)).then_some(*checker)
}

/// The objects of these PHIDs the viewer can see: revisions, diffs,
/// repositories and projects, and the `others` the caller checked; other
/// objects are left to PHP.
async fn visible_objects(
    request: &ApiRequest<'_>,
    phids: &[Phid],
    others: &OtherObjects,
) -> Result<HashSet<Phid>, MethodError> {
    let context = request.context;
    let database = &context.database;
    let of_type = |phid_type| -> Vec<Phid> {
        phids
            .iter()
            .filter(|phid| phid.phid_type() == phid_type)
            .cloned()
            .collect()
    };
    if phids.iter().any(|phid| {
        !matches!(
            phid.phid_type(),
            PhidType::REVISION | PhidType::DIFF | PhidType::REPOSITORY | PhidType::PROJECT
        ) && !others.checks(phid)
            && checker_of(phid).is_none()
    }) {
        return Err(MethodError::Unsupported("files attached to other objects"));
    }
    let mut visible: HashSet<Phid> = phids
        .iter()
        .filter(|phid| others.visible.contains(*phid))
        .cloned()
        .collect();
    // The objects of a registered checker's type the caller didn't check.
    let registered: Vec<Phid> = phids
        .iter()
        .filter(|phid| !others.checks(phid) && checker_of(phid).is_some())
        .cloned()
        .collect();
    if let Some(checker) = registered.first().and_then(checker_of) {
        visible.extend(checker(request, registered).await?);
    }
    let revisions = storage::load_revisions(database, &of_type(PhidType::REVISION)).await?;
    for revision in storage::visible_revisions(
        database,
        &context.config,
        &request.viewer,
        revisions,
        request.now,
    )
    .await
    .map_err(MethodError::internal)?
    {
        visible.insert(revision.phid);
    }
    // Diffs (the raw files of their changesets): `DifferentialDiffQuery`,
    // which hides the diffs of revisions the viewer can't see.
    for (_, phid) in
        phab_app_differential::diff_search::visible_diffs(request, &of_type(PhidType::DIFF)).await?
    {
        visible.insert(phid);
    }
    let repositories = repository::load(database, &of_type(PhidType::REPOSITORY)).await?;
    for repo in repository::visible(
        database,
        &context.config,
        &request.viewer,
        repositories,
        request.now,
    )
    .await
    .map_err(MethodError::internal)?
    {
        visible.insert(repo.phid);
    }
    let projects =
        phab_app_project::storage::load_by_phid(database, &of_type(PhidType::PROJECT)).await?;
    if !projects.is_empty() {
        let (projects, _) = phab_app_project::policy::visible_projects(
            database,
            &context.config,
            &request.viewer,
            projects,
            request.now,
        )
        .await
        .map_err(MethodError::internal)?;
        visible.extend(projects.into_iter().map(|project| project.phid));
    }
    Ok(visible)
}

/// `describeAutomaticCapability(CAN_VIEW)` of files.
pub const VIEW_SPECIAL_RULES: [&str; 3] = [
    "The user who uploaded a file can always view and edit it.",
    "Files attached to objects are visible to users who can view those objects.",
    "Thumbnails are visible only to users who can view the original file.",
];

/// The `PhabricatorPolicyException` `executeOne()` raises for a file the
/// viewer can't see, which Conduit answers with its message: the handle
/// of a hidden file ("Restricted File"), the opaque explanation of its
/// view policy and the file's special rules. A thumbnail rejected with
/// its original (`loadPage()`'s `didRejectResult()`) gets the same
/// exception, about the thumbnail's own policy (`rejectObject()` with
/// `getPolicy(CAN_VIEW)`), even one which would let the viewer see it.
/// Policies Rust can't explain are left to PHP.
pub async fn view_exception(request: &ApiRequest<'_>, file: &File) -> MethodError {
    let database = &request.context.database;
    let explanation = match phab_conduit::edit::opaque_policy_explanation(
        database,
        file.view_policy_of(&request.context.config),
    )
    .await
    {
        Ok(Some(explanation)) => explanation,
        Ok(None) => return MethodError::Unsupported("view policies Rust can't explain"),
        Err(error) => return error,
    };
    let mut details = vec![explanation.as_str()];
    details.extend(VIEW_SPECIAL_RULES);
    phab_conduit::edit::policy_exception(
        &request.context.config,
        "Restricted File",
        (
            "Can View",
            "You do not have permission to view this object.",
        ),
        &details,
    )
}

/// `PhabricatorEmbedFileRemarkupRule::loadObjects()` for the editor: the
/// files with these IDs the actor can see, deleted ones included (its query
/// doesn't call `withIsDeleted()`).
pub fn embedded_files<'a>(
    request: &'a ApiRequest<'a>,
    ids: Vec<i64>,
) -> phab_conduit::files::FilesFuture<'a> {
    Box::pin(async move {
        let files = crate::load_by_ids(&request.context.database, &ids).await?;
        Ok(visible_files(request, files)
            .await?
            .into_iter()
            .map(|file| (file.id, file.phid.as_str().to_owned()))
            .collect())
    })
}

/// `PhabricatorFileQuery::loadPage()` and the policy filter: a file is
/// visible through its policy, its author, an attached object the viewer
/// can see, or its original when it is a thumbnail (which also needs the
/// original to be visible).
pub async fn visible_files(
    request: &ApiRequest<'_>,
    candidates: Vec<File>,
) -> Result<Vec<File>, MethodError> {
    visible_files_with(request, candidates, &OtherObjects::default()).await
}

/// How many thumbnails of thumbnails [`visible_files_with()`] follows
/// before it leaves the file to PHP (a file which is a transform of
/// itself, through others, would never end).
const THUMBNAIL_DEPTH: usize = 4;

/// [`visible_files()`], with attached objects of other applications the
/// caller checked.
pub async fn visible_files_with(
    request: &ApiRequest<'_>,
    candidates: Vec<File>,
    others: &OtherObjects,
) -> Result<Vec<File>, MethodError> {
    let workspace = Workspace::default();
    visible_files_at(request, candidates, others, &HashSet::new(), &workspace, 0).await
}

/// [`visible_files_with()`] as `PhabricatorObjectQuery` loads files, for
/// handles: the PHIDs it asks are "in flight" while `PhabricatorFileQuery`
/// loads them, so the thumbnails whose chain of originals comes back to one
/// of them are rejected (the original isn't loaded again).
pub async fn visible_objects_with(
    request: &ApiRequest<'_>,
    candidates: Vec<File>,
    others: &OtherObjects,
) -> Result<Vec<File>, MethodError> {
    let in_flight: HashSet<Phid> = candidates.iter().map(|file| file.phid.clone()).collect();
    let workspace = Workspace::default();
    visible_files_at(request, candidates, others, &in_flight, &workspace, 0).await
}

/// The files `PhabricatorObjectQuery` put in the query workspace of one
/// `PhabricatorFileQuery` (the originals of thumbnails its pages loaded and
/// the viewer sees): a later page's thumbnails find them there, whatever is
/// in flight.
#[derive(Default)]
pub struct Workspace(Mutex<HashSet<Phid>>);

impl Workspace {
    fn contains(&self, phid: &Phid) -> bool {
        self.0.lock().is_ok_and(|loaded| loaded.contains(phid))
    }

    fn extend(&self, phids: impl IntoIterator<Item = Phid>) {
        if let Ok(mut loaded) = self.0.lock() {
            loaded.extend(phids);
        }
    }
}

/// [`visible_files_with()`] for thumbnails `depth` transforms below the
/// files asked. PHP loads a thumbnail's original through
/// `PhabricatorObjectQuery`, that is with `PhabricatorFileQuery` again:
/// the original of a thumbnail which is itself a thumbnail (the previews
/// of the favicons PHP composes, thumbnails of thumbnails the file list
/// shows) is visible only when its own original is, and so on; an
/// original the viewer can't see rejects its thumbnails. An original
/// already in the workspace is visible; one `in_flight` (asked by an
/// object query above, the originals of the same page among them) isn't
/// loaded again, so its thumbnails are rejected.
fn visible_files_at<'a>(
    request: &'a ApiRequest<'a>,
    candidates: Vec<File>,
    others: &'a OtherObjects,
    in_flight: &'a HashSet<Phid>,
    workspace: &'a Workspace,
    depth: usize,
) -> Pin<Box<dyn Future<Output = Result<Vec<File>, MethodError>> + Send + 'a>> {
    Box::pin(async move {
        let (originals, visible_originals) =
            visible_originals(request, &candidates, others, in_flight, workspace, depth).await?;
        visible_with_originals(request, candidates, others, &originals, &visible_originals).await
    })
}

/// The originals of `candidates`' thumbnails (by thumbnail) and those of
/// them the viewer sees, as `loadPage()` loads them: from the workspace,
/// else with an object query (not those in flight).
async fn visible_originals<'a>(
    request: &'a ApiRequest<'a>,
    candidates: &[File],
    others: &'a OtherObjects,
    in_flight: &'a HashSet<Phid>,
    workspace: &'a Workspace,
    depth: usize,
) -> Result<(HashMap<Phid, Phid>, HashSet<Phid>), MethodError> {
    let database = &request.context.database;
    let originals = crate::originals(database, candidates).await?;
    let mut visible_originals = HashSet::new();
    let mut to_load: Vec<Phid> = Vec::new();
    for phid in originals.values() {
        if phid.phid_type() == PhidType::VOID || to_load.contains(phid) {
            continue;
        }
        if workspace.contains(phid) {
            visible_originals.insert(phid.clone());
        } else if !in_flight.contains(phid) {
            to_load.push(phid.clone());
        }
    }
    let original_files = crate::load_by_phids(database, &to_load).await?;
    if !original_files.is_empty() {
        if depth >= THUMBNAIL_DEPTH {
            return Err(MethodError::Unsupported(
                "thumbnails of thumbnails, too deep",
            ));
        }
        let mut deeper = in_flight.clone();
        deeper.extend(to_load);
        let loaded: Vec<Phid> = visible_files_at(
            request,
            original_files,
            others,
            &deeper,
            workspace,
            depth + 1,
        )
        .await?
        .into_iter()
        .map(|file| file.phid)
        .collect();
        workspace.extend(loaded.iter().cloned());
        visible_originals.extend(loaded);
    }
    Ok((originals, visible_originals))
}

/// `loadPage()`'s own rejections: the thumbnails of `rows` whose original
/// the viewer can't see leave the page before the policy filter, so the
/// page `execute()` counts (and pages after) is shorter.
async fn without_rejected_thumbnails(
    request: &ApiRequest<'_>,
    rows: Vec<File>,
    workspace: &Workspace,
) -> Result<Vec<File>, MethodError> {
    let others = OtherObjects::default();
    let (originals, visible) =
        visible_originals(request, &rows, &others, &HashSet::new(), workspace, 0).await?;
    Ok(rows
        .into_iter()
        .filter(|file| {
            originals.get(&file.phid).is_none_or(|original| {
                original.phid_type() == PhidType::VOID || visible.contains(original)
            })
        })
        .collect())
}

/// The rest of [`visible_files_at()`], once the originals the viewer can
/// see are known.
async fn visible_with_originals(
    request: &ApiRequest<'_>,
    candidates: Vec<File>,
    others: &OtherObjects,
    originals: &HashMap<Phid, Phid>,
    visible_originals: &HashSet<Phid>,
) -> Result<Vec<File>, MethodError> {
    let database = &request.context.database;
    let mut kept = Vec::new();
    let mut thumbnails = HashSet::new();
    for file in candidates {
        match originals.get(&file.phid) {
            // PHID-VOID marks builtin thumbnails.
            Some(original) if original.phid_type() != PhidType::VOID => {
                if !visible_originals.contains(original) {
                    continue;
                }
                thumbnails.insert(file.phid.clone());
            }
            _ => {}
        }
        kept.push(file);
    }
    // Only the files their policy (or their original) doesn't show need
    // their attachments: a file the viewer sees anyway is kept whatever it
    // is attached to, so attachments to objects this crate can't check
    // don't send it to PHP.
    let by_policy: HashSet<Phid> = crate::visible(
        database,
        &request.context.config,
        &request.viewer,
        kept.clone(),
        &thumbnails,
        request.now,
    )
    .await
    .map_err(MethodError::internal)?
    .into_iter()
    .map(|file| file.phid)
    .collect();
    let hidden: Vec<File> = kept
        .iter()
        .filter(|file| !by_policy.contains(&file.phid))
        .cloned()
        .collect();
    let attachments = crate::attached_objects(database, &hidden).await?;
    let mut objects: Vec<Phid> = attachments.values().flatten().cloned().collect();
    objects.sort();
    objects.dedup();
    let visible = visible_objects(request, &objects, others).await?;
    let mut granted = thumbnails;
    for file in &kept {
        if attachments
            .get(&file.phid)
            .is_some_and(|objects| objects.iter().any(|phid| visible.contains(phid)))
        {
            granted.insert(file.phid.clone());
        }
    }
    crate::visible(
        database,
        &request.context.config,
        &request.viewer,
        kept,
        &granted,
        request.now,
    )
    .await
    .map_err(MethodError::internal)
}

/// `PhabricatorFileQuery` with the ported constraints.
struct Files<'a> {
    request: &'a ApiRequest<'a>,
    filters: Filters,
    order: IdOrder,
    workspace: Workspace,
}

impl PolicyAwareQuery for Files<'_> {
    type Row = File;

    const CURSOR_ID_CONDITION: Option<&'static str> = Some("f.id IN (%Ld)");

    fn query_class(&self) -> &'static str {
        QUERY_CLASS
    }

    fn id(row: &File) -> u64 {
        u64::try_from(row.id).unwrap_or_default()
    }

    const CURSOR_RAISES_POLICY_EXCEPTIONS: bool = true;

    async fn load(
        &self,
        ids: Option<&[u64]>,
        after: Option<u64>,
        direction: Direction,
        limit: Option<usize>,
    ) -> Result<Vec<File>, MethodError> {
        let database = &self.request.context.database;
        let mut clauses = Clauses::default();
        // A cursor's own query has none of the constraints.
        if let Some(ids) = ids {
            clauses.in_list("id", ids.iter().map(|id| json!(id)));
        } else {
            self.filters.add_conditions(database, &mut clauses);
        }
        let (comparison, order) = search::id_paging(self.order, direction);
        if let Some(after) = after {
            clauses.condition(format!("id {comparison} ?"), [json!(after)]);
        }
        let mut tail = format!(" ORDER BY id {order}");
        if let Some(limit) = limit {
            let _ = write!(tail, " LIMIT {limit}");
        }
        let sql = clauses.sql(
            &format!("SELECT id FROM {}", database.table("file", "file")),
            &tail,
        );
        let page: Vec<i64> = clauses
            .bind(phab_db::sqlx::query(&sql))
            .fetch_all(database.pool())
            .await?
            .iter()
            .map(|row| rows::int(row, "id"))
            .collect::<Result<_, _>>()?;
        let mut loaded: HashMap<i64, File> = crate::load_by_ids(database, &page)
            .await?
            .into_iter()
            .map(|file| (file.id, file))
            .collect();
        let rows: Vec<File> = page.iter().filter_map(|id| loaded.remove(id)).collect();
        if ids.is_some() {
            // The cursor's row: `filter_cursor()` rejects it.
            return Ok(rows);
        }
        without_rejected_thumbnails(self.request, rows, &self.workspace).await
    }

    async fn filter(&self, rows: Vec<File>) -> Result<Vec<File>, MethodError> {
        let others = OtherObjects::default();
        visible_files_at(
            self.request,
            rows,
            &others,
            &HashSet::new(),
            &self.workspace,
            0,
        )
        .await
    }

    /// The cursor's file, with a workspace of its own (PHP's cursor query
    /// is another `PhabricatorFileQuery`).
    async fn filter_cursor(&self, rows: Vec<File>) -> Result<Vec<File>, MethodError> {
        visible_files(self.request, rows).await
    }
}

/// `dateCreated` and `dateModified` of files.
async fn load_dates(
    database: &Database,
    files: &[File],
) -> Result<HashMap<i64, (i64, i64)>, MethodError> {
    if files.is_empty() {
        return Ok(HashMap::new());
    }
    let sql = format!(
        "SELECT id, dateCreated, dateModified FROM {} WHERE id IN ({})",
        database.table("file", "file"),
        phab_db::placeholders(files.len())
    );
    phab_db::bind_all(phab_db::sqlx::query(&sql), files.iter().map(|file| file.id))
        .fetch_all(database.pool())
        .await?
        .iter()
        .map(|row| {
            Ok((
                rows::int(row, "id")?,
                (
                    rows::int(row, "dateCreated")?,
                    rows::int(row, "dateModified")?,
                ),
            ))
        })
        .collect::<Result<_, phab_db::DbError>>()
        .map_err(Into::into)
}

/// One result: `getFieldValuesForConduit()` and the extensions' fields.
fn result(request: &ApiRequest<'_>, file: &File, dates: (i64, i64)) -> Result<Value, MethodError> {
    let config = &request.context.config;
    let most_open = if config.allow_public() {
        POLICY_PUBLIC
    } else {
        POLICY_USER
    };
    let view = if file.is_builtin() || file.metadata_truthy("profile") {
        most_open.to_owned()
    } else {
        file.view_policy.clone()
    };
    Ok(json!({
        "id": file.id,
        "type": "FILE",
        "phid": file.phid.as_str(),
        "fields": {
            "name": file.name,
            "uri": config
                .uri(&format!("/{}", file.monogram()))
                .map_err(MethodError::internal)?,
            "dataURI": file.view_uri(config),
            "size": file.byte_size,
            "alt": {
                "custom": file.custom_alt_text(),
                "default": file.default_alt_text(config),
            },
            "dateCreated": dates.0,
            "dateModified": dates.1,
            "policy": {"view": view, "edit": POLICY_NOONE},
        },
        "attachments": Map::new(),
    }))
}

/// `file.search`.
pub struct FileSearch;

impl Method for FileSearch {
    fn name(&self) -> &'static str {
        "file.search"
    }

    fn params(&self) -> &'static [&'static str] {
        &[
            "queryKey",
            "constraints",
            "attachments",
            "order",
            "before",
            "after",
            "limit",
        ]
    }

    fn application(&self) -> Option<Application> {
        Some(APPLICATION)
    }

    fn execute<'a>(&'a self, request: &'a ApiRequest<'a>) -> MethodFuture<'a> {
        Box::pin(async move {
            let saved =
                SavedQuery::load(request, ENGINE, |key| builtin(&request.viewer, key)).await?;
            let constraints = Constraints::parse(
                saved.constraints(request, SAVED_FIELDS)?.as_ref(),
                VALID_CONSTRAINTS,
            )?;
            let filters = Filters::parse(&constraints, request.strictly_typed)?;
            search::requested_attachments(request.value("attachments"), &[])?;
            let order = IdOrder::resolve(request, &saved, &ORDERS, false)?;
            let paging = Paging::for_search(
                request.value("limit"),
                request.value("after"),
                request.value("before"),
            )?;
            let query = Files {
                request,
                filters,
                order,
                workspace: Workspace::default(),
            };
            let (start, direction) = paging.start();
            let found = pager::execute(&query, start, direction, paging.size.value + 1).await?;
            let page = paging.pager().slice(found);
            let dates = load_dates(&request.context.database, &page.items).await?;
            let data: Vec<Value> = page
                .items
                .iter()
                .map(|file| {
                    let dates = dates
                        .get(&file.id)
                        .copied()
                        .ok_or_else(|| MethodError::internal("file row vanished"))?;
                    result(request, file, dates)
                })
                .collect::<Result<_, _>>()?;
            Ok(search::response(
                request,
                &saved,
                &data,
                &paging,
                &page,
                |file| file.id.to_string(),
            ))
        })
    }
}
