//! `PhabricatorProjectTransactionEditor`: what `project.edit` and
//! `project.create` write.
//!
//! An edit is planned first: the checks PHP's editor makes, the old and new
//! values of the transactions, Herald and the publish task. Anything not
//! ported is [`MethodError::Unsupported`] there, before anything is
//! written. Then one MySQL transaction writes the rows PHP's editor does:
//! the project, its datasource tokens, the transactions, the hashtags, the
//! member edges and their materialization, the Herald transcript and the
//! `PhabricatorApplicationTransactionPublishWorker` task, so mail, feed
//! stories and search indexing still come from PHP's daemons.
//!
//! Ported transactions: the name, icon, color, additional hashtags,
//! members, watchers and silenced members of root projects, which are neither milestones
//! nor parents, archived or not (whose old color is "disabled", as
//! `getColor()` reads it), and the status (`project:status`) and the
//! membership lock (`project:locked`) the web actions set. Edits come from Conduit or from the web
//! forms and actions ([`Source`]), which only differ by their content
//! source. An edit of an existing project without effect is saved and
//! published all the same, with no transaction, as every editor of
//! projects continues on no effect (`setContinueOnNoEffect(true)`). Left
//! to PHP: everything else, with custom fields (the
//! description), spaces, Herald rules about projects, names and
//! hashtags which are not printable ASCII (PHP lowercases them with
//! `mbstring`), and validation errors whose message depends on the
//! translation (hashtags) or which PHP drops (empty names on edits).

use phab_app_herald::engine::{self, HeraldError, Subject};
use phab_conduit::files::RemarkupChange;
use phab_conduit::remarkup::{MentionOrigin, ObjectMentions};
use phab_conduit::{ApiRequest, MethodError, edit};
use phab_core::{Phid, PhidType, hash, php, random};
use phab_db::editor::{self as db_editor, CONDUIT_SOURCE, TransactionRow};
use phab_db::sqlx::MySqlConnection;
use phab_db::{Database, edges, rows, worker};
use phab_policy::Capability;
use serde_json::{Map, Value, json};

use crate::policy;
use crate::search::{self, IconSet};
use crate::storage::Project;

/// `PhabricatorProjectMaterializedMemberEdgeType`.
const MATERIALIZED_MEMBER: i64 = edges::PROJECT_MATERIALIZED_MEMBER;
/// `PhabricatorProjectApplication`.
pub(crate) const APPLICATION_CLASS: &str = "PhabricatorProjectApplication";
/// `PhabricatorProjectHeraldAdapter::getAdapterContentType()`.
const HERALD_CONTENT_TYPE: &str = "PhabricatorProjectHeraldAdapter";
/// The description's field key (`getFieldKey()` of the internal standard
/// field).
const DESCRIPTION_KEY: &str = "std:project:internal:description";
/// The byte length of the `name` column (`sort128`).
const NAME_LENGTH: usize = 128;

/// `PhabricatorObjectHasWatcherEdgeType`.
const OBJECT_HAS_WATCHER: i64 = crate::storage::OBJECT_HAS_WATCHER;
/// `PhabricatorWatcherHasObjectEdgeType`.
const WATCHER_HAS_OBJECT: i64 = 48;
/// `PhabricatorProjectSilencedEdgeType`, which has no inverse.
const SILENCED: i64 = 61;
/// The content source of web requests (`PhabricatorWebContentSource`).
const WEB_SOURCE: &str = r#"{"source":"web","params":[]}"#;

/// Where an edit comes from (`setContentSource()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// `project.edit` and `project.create`.
    Conduit,
    /// The web forms and actions (`setContentSourceFromRequest()`).
    Web,
}

impl Source {
    /// The serialized content source of the transactions.
    fn content_source(self) -> &'static str {
        match self {
            Self::Conduit => CONDUIT_SOURCE,
            Self::Web => WEB_SOURCE,
        }
    }

    /// The `via` mail stamp.
    fn via(self) -> &'static str {
        match self {
            Self::Conduit => "conduit",
            Self::Web => "web",
        }
    }
}

/// What a list transaction does (`+`, `-` or `=`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    /// `members.add`.
    Add,
    /// `members.remove`.
    Remove,
    /// `members.set`.
    Set,
}

/// One transaction of the request, as the edit engine, `project.create`
/// or a web action builds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// `core:create`.
    Create,
    /// `project:name`.
    Name(String),
    /// `project:icon`.
    Icon(String),
    /// `project:color`.
    Color(String),
    /// `project:slugs`, as given.
    Slugs(Vec<String>),
    /// The member edge transaction.
    Members(Operation, Vec<String>),
    /// The watcher edge transaction (`PhabricatorProjectWatchController`).
    Watchers(Operation, Vec<String>),
    /// The silenced member edge transaction
    /// (`PhabricatorProjectSilenceController`).
    Silenced(Operation, Vec<String>),
    /// `project:status`: `PhabricatorProjectStatus::STATUS_ACTIVE` (0) or
    /// `STATUS_ARCHIVED` (100) (`PhabricatorProjectArchiveController`).
    Status(i64),
    /// `project:locked`: 1 locks the membership, 0 unlocks it
    /// (`PhabricatorProjectLockController`).
    Locked(i64),
    /// `project:image`: the picture's file PHID, or none for the default
    /// picture (`PhabricatorProjectEditPictureController`); only the
    /// default picture is ported.
    Image(Option<String>),
    /// `core:view-policy`, which the caller validated
    /// (`validatePolicyTransaction()`).
    ViewPolicy(String),
    /// `core:edit-policy`, which the caller validated.
    EditPolicy(String),
    /// `core:join-policy`, which PHP doesn't validate.
    JoinPolicy(String),
    /// The description (`PhabricatorProjectDescriptionField`, a
    /// `core:customfield` transaction); `None` empties it (the form's
    /// empty value, which `readValueFromRequest()` reads as null).
    Description(Option<String>),
    /// The mention edges the description adds (a `core:edge` transaction
    /// of `PhabricatorObjectMentionsObjectEdgeType`), which the editor
    /// plans itself (`expandRemarkupBlockTransactions()`).
    Mentions(Vec<String>),
    /// The files the description embeds (the implicit `core:file`
    /// transaction), which the editor plans itself
    /// (`newFileTransaction()`).
    Files(phab_conduit::files::FileEdit),
}

impl Change {
    /// The edge type of an edge transaction, and its inverse if it has one.
    fn edge_types(&self) -> Option<(i64, Option<i64>)> {
        match self {
            Self::Members(..) => Some((edges::PROJECT_HAS_MEMBER, Some(edges::MEMBER_OF_PROJECT))),
            Self::Watchers(..) => Some((OBJECT_HAS_WATCHER, Some(WATCHER_HAS_OBJECT))),
            Self::Silenced(..) => Some((SILENCED, None)),
            Self::Mentions(..) => Some((edges::OBJECT_MENTIONS_OBJECT, None)),
            _ => None,
        }
    }
}

/// The project an edit applies to: `None` creates one.
pub(crate) struct Target {
    pub(crate) project: Option<Project>,
}

/// What the methods answer with, once the edit is written.
pub(crate) struct Outcome {
    pub(crate) id: i64,
    pub(crate) phid: String,
    pub(crate) name: String,
    pub(crate) icon: String,
    pub(crate) color: String,
    pub(crate) transactions: Vec<String>,
}

/// What a project row needs beyond [`Project`], for edits.
struct Extra {
    is_membership_locked: bool,
    has_subprojects: bool,
    profile_image: Option<String>,
}

/// The edge lists of a project before the edit.
#[derive(Default)]
struct Lists {
    members: Vec<String>,
    watchers: Vec<String>,
    silenced: Vec<String>,
}

/// A transaction once its values are known.
struct Planned {
    phid: String,
    kind: &'static str,
    old: Value,
    new: Value,
    /// For edges: the removed and the added members.
    edge: Option<(Vec<String>, Vec<String>)>,
    change: Change,
    /// `setIsDefaultTransaction()`: the web form's value was the field's
    /// default (`core.default`).
    default: bool,
}

/// The project as the edit leaves it.
struct State {
    id: Option<i64>,
    phid: String,
    name: String,
    icon: String,
    color: String,
    primary_slug: Option<String>,
    /// Hashtags, as `updateDatasourceTokens()` reads them when the project
    /// is saved: before this edit's hashtags.
    slugs: Vec<String>,
    view_policy: String,
    edit_policy: String,
    join_policy: String,
    /// `status`, as Lisk reads it.
    status: String,
    is_membership_locked: bool,
    /// `profileImagePHID`.
    profile_image: Option<String>,
    /// The parent's name of a milestone, which `getDisplayName()` shows.
    milestone_parent: Option<String>,
    /// The stored description, `None` without a row
    /// (`getOldValueForApplicationTransactions()`).
    description: Option<String>,
}

/// The planned edit.
struct Plan {
    actor: String,
    source: Source,
    state: State,
    transactions: Vec<Planned>,
    /// The description's mention edges, with their inverse edits.
    mentions: Option<Box<dyn ObjectMentions>>,
    group_id: String,
    transcript: engine::TranscriptRow,
    herald_header: String,
    worker_data: String,
}

fn unsupported(what: &'static str) -> MethodError {
    MethodError::Unsupported(what)
}

/// Text PHP and Rust lowercase and split alike: printable ASCII.
fn is_plain(text: &str) -> bool {
    text.bytes().all(|byte| (b' '..=b'~').contains(&byte))
}

/// `PhabricatorSlug::normalizeProjectSlug()` of plain text.
fn normalize_slug(slug: &str) -> String {
    search::valid_slug(slug).unwrap_or_else(|| "_".to_owned())
}

/// `PhabricatorProjectTransactionEditor::normalizeSlugs()`.
pub(crate) fn normalize_slugs(slugs: &[String]) -> Vec<String> {
    let mut normal: Vec<String> = Vec::new();
    for slug in slugs {
        let slug = normalize_slug(slug);
        if !normal.contains(&slug) {
            normal.push(slug);
        }
    }
    normal
}

/// `PhabricatorTypeaheadDatasource::tokenizeString()` of plain text.
fn tokenize(text: &str) -> Vec<String> {
    let lowered = text.to_ascii_lowercase();
    let mut tokens: Vec<String> = Vec::new();
    for token in lowered
        .trim_matches([' ', '\t', '\n', '\r', '\0', '\x0b'])
        .split(|character: char| character.is_ascii_whitespace() || "[]()-\x0b".contains(character))
    {
        if !token.is_empty() && !tokens.iter().any(|known| known == token) {
            tokens.push(token.to_owned());
        }
    }
    tokens
}

/// `getHeraldRuleMonograms()`: `<1>, <2>` is `["H1", "H2"]`; PHP unsets
/// what is not a rule, so a list with holes is a JSON object.
fn herald_monograms(header: &str) -> Value {
    let mut map = Map::new();
    let mut holes = false;
    for (index, item) in header
        .split([',', ' '])
        .filter(|part| !part.is_empty())
        .enumerate()
    {
        let item = item.trim_matches(['<', '>']);
        if item.is_empty() || !item.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        holes |= index != map.len();
        map.insert(index.to_string(), json!(format!("H{item}")));
    }
    if holes {
        Value::Object(map)
    } else {
        Value::Array(map.into_iter().map(|(_, value)| value).collect())
    }
}

/// `getPHIDList()`/`getEdgeTransactionNewValue()`: the old PHIDs a set
/// keeps, the set's, the added ones, less the removed ones.
fn new_list(old: &[String], operation: Operation, phids: &[String]) -> Vec<String> {
    let mut result: Vec<String> = Vec::new();
    for phid in old {
        if (operation != Operation::Set || phids.contains(phid)) && !result.contains(phid) {
            result.push(phid.clone());
        }
    }
    match operation {
        Operation::Remove => result.retain(|phid| !phids.contains(phid)),
        Operation::Add | Operation::Set => {
            for phid in phids {
                if !result.contains(phid) {
                    result.push(phid.clone());
                }
            }
        }
    }
    result
}

/// The items of `from` which are not in `other`, in order.
fn minus(from: &[String], other: &[String]) -> Vec<String> {
    from.iter()
        .filter(|item| !other.contains(item))
        .cloned()
        .collect()
}

/// Whether project custom fields are configured: they change the fields,
/// and the edit types.
pub(crate) fn has_custom_fields(request: &ApiRequest<'_>) -> bool {
    let config = &request.context.config;
    config.value("projects.fields").is_some()
        || config
            .value("projects.custom-field-definitions")
            .is_some_and(php::is_truthy)
}

/// Whether anything installed changes what the editor does in ways not
/// ported: custom fields, spaces, Herald rules about projects.
async fn check_environment(request: &ApiRequest<'_>) -> Result<(), MethodError> {
    let context = request.context;
    if has_custom_fields(request) {
        return Err(unsupported("project custom fields"));
    }
    let database = &context.database;
    let sql = format!(
        "SELECT id FROM {} LIMIT 1",
        database.table("spaces", "spaces_namespace")
    );
    if phab_db::sqlx::query(&sql)
        .fetch_optional(database.pool())
        .await?
        .is_some()
    {
        return Err(unsupported("projects in spaces"));
    }
    let rules = engine::load_rules(database, HERALD_CONTENT_TYPE)
        .await
        .map_err(|error| match error {
            HeraldError::Unsupported(what) => MethodError::Unsupported(what),
            other => MethodError::internal(other),
        })?;
    if !rules.is_empty() {
        return Err(unsupported("Herald rules about projects"));
    }
    Ok(())
}

/// `requireApplicationCapability()` or `requireCreateCapability()`:
/// `project.create`, which PHP checks before anything else.
pub(crate) async fn check_create_capability(request: &ApiRequest<'_>) -> Result<(), MethodError> {
    let context = request.context;
    let allowed = policy::has_application_capability(
        &context.database,
        &context.config,
        &request.viewer,
        (APPLICATION_CLASS, Capability("project.create")),
        request.now,
    )
    .await
    .map_err(MethodError::internal)?;
    if allowed {
        Ok(())
    } else {
        Err(unsupported("projects the actor may not create"))
    }
}

/// `PhabricatorProjectLockTransaction::validateTransactions()`:
/// `requireApplicationCapability()` of `project.can.lock`, which only
/// administrators have by default; PHP raises a policy exception
/// otherwise.
async fn check_lock_capability(request: &ApiRequest<'_>) -> Result<(), MethodError> {
    let context = request.context;
    let allowed = policy::has_custom_application_capability(
        &context.database,
        &context.config,
        &request.viewer,
        (
            APPLICATION_CLASS,
            Capability("project.can.lock"),
            phab_policy::POLICY_ADMIN,
        ),
        request.now,
    )
    .await
    .map_err(MethodError::internal)?;
    if allowed {
        Ok(())
    } else {
        Err(unsupported("locking projects without the capability"))
    }
}

/// The slugs of a project, in ID order (`needSlugs()`).
async fn load_slugs(database: &Database, project: &str) -> Result<Vec<String>, MethodError> {
    let sql = format!(
        "SELECT slug FROM {} WHERE projectPHID = ? ORDER BY id",
        database.table("project", "project_slug")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(project)
        .fetch_all(database.pool())
        .await?
        .iter()
        .map(|row| rows::text(row, "slug"))
        .collect::<Result<_, _>>()?)
}

/// The project owning `slug`, if any.
async fn slug_owner(database: &Database, slug: &str) -> Result<Option<String>, MethodError> {
    let sql = format!(
        "SELECT projectPHID FROM {} WHERE slug = ?",
        database.table("project", "project_slug")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(slug)
        .fetch_optional(database.pool())
        .await?
        .map(|row| rows::text(&row, "projectPHID"))
        .transpose()?)
}

/// The columns of an edited project [`Project`] doesn't have.
async fn load_extra(database: &Database, project: &Project) -> Result<Extra, MethodError> {
    let sql = format!(
        "SELECT isMembershipLocked, hasSubprojects, profileImagePHID FROM {} WHERE id = ?",
        database.table("project", "project")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(project.id)
        .fetch_one(database.pool())
        .await?;
    Ok(Extra {
        is_membership_locked: rows::flag(&row, "isMembershipLocked")?,
        has_subprojects: rows::flag(&row, "hasSubprojects")?,
        profile_image: rows::opt_text(&row, "profileImagePHID")?,
    })
}

/// The validation errors of the name, which `validateTransactions()`
/// raises in this order.
async fn name_errors(
    database: &Database,
    (is_new, object): (bool, Option<&str>),
    name: Option<&str>,
) -> Result<Vec<String>, MethodError> {
    let Some(name) = name else {
        // `isEmptyTextTransaction()` of the current name.
        return Ok(if is_new {
            vec!["Projects must have a name.".to_owned()]
        } else {
            Vec::new()
        });
    };
    let mut errors = Vec::new();
    // `setContinueOnMissingFields()` drops the error of an empty name on
    // edits: the project is renamed to nothing, whose hashtag is empty.
    if name.is_empty() && is_new {
        errors.push("Projects must have a name.".to_owned());
    }
    let normal = search::valid_slug(name);
    if normal.is_none() {
        errors.push("Project names must contain at least one letter or number.".to_owned());
    }
    let slug = normal.unwrap_or_else(|| "_".to_owned());
    if let Some(owner) = slug_owner(database, &slug).await?
        && Some(owner.as_str()) != object
    {
        errors.push(format!(
            "Project name generates the same hashtag (\"#{slug}\") as another existing \
             project. Choose a unique name."
        ));
    }
    Ok(errors)
}

/// Whether renaming `project` to `name` raises no validation error, as
/// [`validate()`] checks names (web forms which show other errors first).
pub async fn is_valid_rename(
    database: &Database,
    project: &Project,
    name: &str,
) -> Result<bool, MethodError> {
    if !is_plain(name) || name.len() > NAME_LENGTH {
        return Ok(false);
    }
    let object = project.phid.as_str();
    Ok(name_errors(database, (false, Some(object)), Some(name))
        .await?
        .is_empty())
}

/// The errors of a `project:slugs` transaction (`validateTransactions()`
/// of its last one), worded by `PhabricatorUSEnglishTranslation`:
/// invalid hashtags, or else hashtags of other projects. Several hashtags
/// of other projects are listed in the order MySQL returns them, left to
/// PHP.
async fn slug_errors(
    database: &Database,
    object: Option<&str>,
    slugs: &[String],
) -> Result<Vec<String>, MethodError> {
    if !slugs.iter().all(|slug| is_plain(slug)) {
        return Err(unsupported("hashtags which are not printable ASCII"));
    }
    let invalid: Vec<&str> = slugs
        .iter()
        .filter(|slug| search::valid_slug(slug).is_none())
        .map(String::as_str)
        .collect();
    match invalid.as_slice() {
        [] => {}
        [slug] => {
            return Ok(vec![format!(
                "Hashtags must contain at least one letter or number. The hashtag \"{slug}\" is \
                 not valid."
            )]);
        }
        _ => {
            return Ok(vec![format!(
                "Hashtags must contain at least one letter or number. These hashtags are \
                 invalid: {}.",
                invalid.join(", ")
            )]);
        }
    }
    let mut used = Vec::new();
    for slug in normalize_slugs(slugs) {
        if let Some(owner) = slug_owner(database, &slug).await?
            && Some(owner.as_str()) != object
        {
            used.push(slug);
        }
    }
    match used.as_slice() {
        [] => Ok(Vec::new()),
        [slug] => Ok(vec![format!(
            "Project hashtag \"{slug}\" is already used by another project."
        )]),
        _ => Err(unsupported("several hashtags of other projects")),
    }
}

/// Whether `phid` is a user PHID of the usual shape.
fn is_user_phid(phid: &str) -> bool {
    phid.strip_prefix("PHID-USER-").is_some_and(|random| {
        !random.is_empty()
            && random
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    })
}

/// Whether every one of `phids` is a user who exists.
async fn users_exist(database: &Database, phids: &[String]) -> Result<bool, MethodError> {
    let mut unique: Vec<&str> = phids.iter().map(String::as_str).collect();
    unique.sort_unstable();
    unique.dedup();
    if !unique.iter().all(|phid| is_user_phid(phid)) {
        return Ok(false);
    }
    if unique.is_empty() {
        return Ok(true);
    }
    let sql = format!(
        "SELECT phid FROM {} WHERE phid IN ({})",
        database.table("user", "user"),
        phab_db::placeholders(unique.len())
    );
    let found = phab_db::bind_all(phab_db::sqlx::query(&sql), unique.iter().copied())
        .fetch_all(database.pool())
        .await?
        .len();
    Ok(found == unique.len())
}

/// `getLegacyRequiredEdgeCapabilities()` of a member edit: joining needs
/// `CAN_JOIN`, leaving nothing (`CAN_EDIT` for locked projects), anything
/// else `CAN_EDIT`.
fn member_capability(
    actor: &str,
    (removed, added): (&[String], &[String]),
    locked: bool,
) -> Option<Capability> {
    let only_actor = |list: &[String]| list.len() == 1 && list[0] == actor;
    if only_actor(added) && removed.is_empty() {
        Some(Capability::JOIN)
    } else if only_actor(removed) && added.is_empty() {
        locked.then_some(Capability::EDIT)
    } else {
        Some(Capability::EDIT)
    }
}

/// `applyCapabilityChecks()` on an existing project. Editors can always
/// join.
async fn check_capabilities(
    request: &ApiRequest<'_>,
    project: &Project,
    capabilities: &[Capability],
) -> Result<(), MethodError> {
    let context = request.context;
    let has = |capability| {
        policy::has_capability(
            &context.database,
            &context.config,
            &request.viewer,
            project,
            capability,
            request.now,
        )
    };
    let can_edit = if capabilities.is_empty() {
        true
    } else {
        has(Capability::EDIT).await.map_err(MethodError::internal)?
    };
    for capability in capabilities {
        let allowed = match *capability {
            Capability::JOIN => {
                can_edit || has(Capability::JOIN).await.map_err(MethodError::internal)?
            }
            _ => can_edit,
        };
        if !allowed {
            return Err(unsupported("edits the actor may not make"));
        }
    }
    Ok(())
}

/// A new transaction PHID of projects.
fn transaction_phid() -> String {
    Phid::generate(PhidType::TRANSACTION, Some(PhidType::PROJECT)).into_string()
}

/// The values of a transaction (`adjustTransactionValues()`) and whether
/// it has an effect, against the project before the edit.
fn plan_transaction(
    change: Change,
    state: &State,
    (slugs, lists): (&[String], &Lists),
    is_new: bool,
) -> (Planned, bool) {
    let string_or_null = |value: Option<&String>| value.map_or(Value::Null, |text| json!(text));
    let (kind, old, new, edge) = match &change {
        Change::Create => ("core:create", Value::Null, Value::Null, None),
        Change::Name(name) => {
            let old = if is_new { None } else { Some(&state.name) };
            ("project:name", string_or_null(old), json!(name), None)
        }
        Change::Icon(icon) => ("project:icon", json!(state.icon), json!(icon), None),
        // `generateOldValue()`: the column as Lisk reads it, and the
        // lock as an integer.
        Change::Status(status) => ("project:status", json!(state.status), json!(status), None),
        Change::Locked(locked) => (
            "project:locked",
            json!(i64::from(state.is_membership_locked)),
            json!(locked),
            None,
        ),
        Change::Image(image) => (
            "project:image",
            json!(state.profile_image),
            json!(image),
            None,
        ),
        Change::ViewPolicy(policy) | Change::EditPolicy(policy) | Change::JoinPolicy(policy) => {
            let (kind, old) = match change {
                Change::ViewPolicy(_) => ("core:view-policy", &state.view_policy),
                Change::EditPolicy(_) => ("core:edit-policy", &state.edit_policy),
                _ => ("core:join-policy", &state.join_policy),
            };
            // `getTransactionOldValue()`: none for a new object.
            let old = if is_new { Value::Null } else { json!(old) };
            (kind, old, json!(policy), None)
        }
        // `getApplicationTransactionHasEffect()`: `!==`, so an empty
        // description is an effect without a row.
        Change::Description(text) => (
            "core:customfield",
            json!(state.description),
            json!(text),
            None,
        ),
        // `getColor()`: archived projects are "disabled".
        Change::Color(color) => {
            let old = if state.status == crate::storage::STATUS_ARCHIVED {
                "disabled"
            } else {
                state.color.as_str()
            };
            ("project:color", json!(old), json!(color), None)
        }
        Change::Slugs(given) => {
            // `generateOldValue()`: the hashtags but the primary one.
            let mut old: Vec<String> = Vec::new();
            for slug in slugs {
                if Some(slug) != state.primary_slug.as_ref() && !old.contains(slug) {
                    old.push(slug.clone());
                }
            }
            (
                "project:slugs",
                json!(old),
                json!(normalize_slugs(given)),
                None,
            )
        }
        Change::Members(operation, phids)
        | Change::Watchers(operation, phids)
        | Change::Silenced(operation, phids) => {
            let old = match change {
                Change::Members(..) => &lists.members,
                Change::Watchers(..) => &lists.watchers,
                _ => &lists.silenced,
            };
            let new = new_list(old, *operation, phids);
            let removed = minus(old, &new);
            let added = minus(&new, old);
            (
                "core:edge",
                json!(removed),
                json!(added),
                Some((removed, added)),
            )
        }
        // Its edges are written by the mentions' planner.
        Change::Mentions(phids) => ("core:edge", json!([]), json!(phids), None),
        // Its attachments are written with the edges.
        Change::Files(edit) => ("core:file", edit.old_value(), edit.new_value(), None),
    };
    let effect = match (&change, &edge) {
        (Change::Create, _) => true,
        (_, Some((removed, added))) => !removed.is_empty() || !added.is_empty(),
        _ => old != new,
    };
    let planned = Planned {
        phid: transaction_phid(),
        kind,
        old,
        new,
        edge,
        change,
        default: false,
    };
    (planned, effect)
}

/// The `state` of the publish task (`getWorkerState()`).
fn worker_state(
    plan_state: &State,
    (actor, source): (&str, Source),
    is_new: bool,
    header: &str,
) -> Value {
    let stamp =
        |kind: &str, key: &str, value: Value| json!({"type": kind, "key": key, "value": value});
    let stamps = vec![
        stamp("string", "application", json!("Projects")),
        stamp("string", "phid", json!(plan_state.phid)),
        stamp("string", "object-type", json!("PROJ")),
        stamp("phid", "actor", json!(actor)),
        stamp("string", "via", json!(source.via())),
        stamp("bool", "silent", Value::Null),
        stamp("bool", "encrypted", json!([])),
        stamp("bool", "new", json!(is_new)),
        // Projects aren't subscribable: mentions are never computed.
        stamp("phid", "mention", Value::Null),
        stamp("string", "herald", herald_monograms(header)),
        stamp("phid", "removed", json!([])),
        // Without spaces, the stamp has no value.
        stamp("phid", "space", Value::Null),
    ];
    json!({
        "parentMessageID": null,
        "isNewObject": is_new,
        "heraldEmailPHIDs": [],
        "heraldForcedEmailPHIDs": [],
        "heraldHeader": header,
        "mailToPHIDs": [actor],
        "mailCCPHIDs": [],
        "feedNotifyPHIDs": [actor],
        "feedRelatedPHIDs": [plan_state.phid, actor],
        "feedShouldPublish": true,
        "mailShouldSend": true,
        "mustEncrypt": [],
        "mailStamps": stamps,
        "mailUnexpandablePHIDs": [],
        "mailMutedPHIDs": [],
        "webhookMap": [],
        "silent": null,
        "sendHistory": false,
        "excludeMailRecipientPHIDs": [],
        "custom": [],
        "custom.encoding": [],
    })
}

/// `loadXHeraldRulesHeader()`.
async fn saved_header(database: &Database, phid: &str) -> Result<Option<String>, MethodError> {
    let sql = format!(
        "SELECT header FROM {} WHERE phid = ?",
        database.table("herald", "herald_savedheader")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(phid)
        .fetch_optional(database.pool())
        .await?
        .map(|row| rows::text(&row, "header"))
        .transpose()?)
}

/// The project before the edit, for a new one
/// (`PhabricatorProject::initializeNewProject()`).
fn new_state(request: &ApiRequest<'_>) -> Result<State, MethodError> {
    let config = &request.context.config;
    let (icon, color) = IconSet::load(config).default_keys();
    let (Some(icon), Some(color)) = (icon, color) else {
        return Err(unsupported("icon sets without defaults"));
    };
    let applications = phab_policy::ApplicationPolicies::from_config(config);
    let policy = |capability: &'static str| {
        applications
            .policy(APPLICATION_CLASS, Capability(capability), false)
            .to_owned()
    };
    Ok(State {
        id: None,
        phid: Phid::generate(PhidType::PROJECT, None).into_string(),
        name: String::new(),
        icon,
        color,
        primary_slug: None,
        slugs: Vec::new(),
        view_policy: policy("project.default.view"),
        edit_policy: policy("project.default.edit"),
        join_policy: policy("project.default.join"),
        status: crate::storage::STATUS_ACTIVE.to_owned(),
        is_membership_locked: false,
        profile_image: None,
        milestone_parent: None,
        description: None,
    })
}

/// The view and edit policies of a new project
/// (`initializeNewProject()`: `project.default.view`, `project.default.edit`).
pub(crate) fn new_project_policies(request: &ApiRequest<'_>) -> (String, String) {
    let applications = phab_policy::ApplicationPolicies::from_config(&request.context.config);
    let policy = |capability: &'static str| {
        applications
            .policy(APPLICATION_CLASS, Capability(capability), false)
            .to_owned()
    };
    (
        policy("project.default.view"),
        policy("project.default.edit"),
    )
}

/// Whether the transactions `changes` of a new project (from Conduit)
/// raise no validation error of their own: `false` when they do, an
/// error for what is left to PHP.
pub(crate) async fn new_project_is_valid(
    request: &ApiRequest<'_>,
    changes: &[Change],
) -> Result<bool, MethodError> {
    let state = new_state(request)?;
    match validate(
        (&request.context.database, Source::Conduit),
        (true, None),
        &state,
        changes,
    )
    .await
    {
        Ok(()) => Ok(true),
        Err(error) if edit::validation_messages(&error).is_some() => Ok(false),
        Err(error) => Err(error),
    }
}

/// `validateTransaction()` in the order of the editor's types, and what
/// the rows need: the errors PHP raises, or what is left to it.
async fn validate(
    (database, source): (&Database, Source),
    (is_new, object): (bool, Option<&str>),
    state: &State,
    changes: &[Change],
) -> Result<(), MethodError> {
    let name = changes.iter().find_map(|change| match change {
        Change::Name(name) => Some(name.as_str()),
        _ => None,
    });
    if let Some(name) = name
        && (!is_plain(name) || name.len() > NAME_LENGTH)
    {
        return Err(unsupported("names which are not short printable ASCII"));
    }
    if !(is_new || is_plain(&state.name) && state.slugs.iter().all(|slug| is_plain(slug))) {
        return Err(unsupported(
            "projects whose names or hashtags aren't printable ASCII",
        ));
    }
    // `project:name` validates before `project:slugs` (the modular types
    // by class name), and the errors of every type are raised together.
    let mut errors = name_errors(database, (is_new, object), name).await?;
    for change in changes {
        match change {
            Change::Slugs(given) => errors.extend(slug_errors(database, object, given).await?),
            // The edge editor checks the members' PHID type, not that they
            // exist: a user PHID nobody has is written as any other
            // (Conduit; the web forms' tokenizers are left as they were).
            Change::Members(_, phids) if source == Source::Conduit => {
                if !phids.iter().all(|phid| is_user_phid(phid)) {
                    return Err(unsupported("members which are not users"));
                }
            }
            Change::Members(_, phids) | Change::Watchers(_, phids) | Change::Silenced(_, phids) => {
                if !users_exist(database, phids).await? {
                    return Err(unsupported("members which are not users"));
                }
            }
            Change::Icon(value) | Change::Color(value) if value.len() > 32 => {
                return Err(unsupported("icons and colors longer than their column"));
            }
            // `validateTransactions()` loads the file and checks it is a
            // viewable image; pictures are thumbnails PHP makes.
            Change::Image(Some(_)) => {
                return Err(unsupported("project pictures other than the default one"));
            }
            _ => {}
        }
    }
    if !errors.is_empty() {
        return Err(edit::validation_error(&errors));
    }
    // A new primary hashtag must be free; MySQL refuses it otherwise.
    if let Some(name) = name {
        let slug = normalize_slug(name);
        let sql = format!(
            "SELECT phid FROM {} WHERE primarySlug = ?",
            database.table("project", "project")
        );
        let owner = phab_db::sqlx::query(&sql)
            .bind(&slug)
            .fetch_optional(database.pool())
            .await?
            .map(|row| rows::text(&row, "phid"))
            .transpose()?;
        if owner.is_some_and(|owner| Some(owner.as_str()) != object) {
            return Err(unsupported("primary hashtags of other projects"));
        }
    }
    Ok(())
}

/// Whether `changes` are the web actions which subprojects, milestones and
/// parents take as root projects do: members, watchers, silenced members,
/// the status, the lock and the default picture. Their forms (and
/// `project.edit`) have other fields, left to PHP.
fn is_hierarchy_edit(changes: &[Change]) -> bool {
    changes.iter().all(|change| {
        matches!(
            change,
            Change::Members(..)
                | Change::Watchers(..)
                | Change::Silenced(..)
                | Change::Status(_)
                | Change::Locked(_)
                | Change::Image(None)
        )
    })
}

/// An existing project before the edit, with its hashtags, its members
/// and the columns [`Project`] doesn't have. Subprojects, milestones and
/// parents are left to PHP but for [`is_hierarchy_edit()`], and members of
/// parents and milestones (PHP's validation error) always.
async fn existing_state(
    database: &Database,
    project: &Project,
    changes: &[Change],
) -> Result<(State, Vec<String>, Lists, Extra), MethodError> {
    let in_hierarchy = is_hierarchy_edit(changes);
    if (project.parent_phid.is_some() || project.is_milestone()) && !in_hierarchy {
        return Err(unsupported("subprojects and milestones"));
    }
    let extra = load_extra(database, project).await?;
    if extra.has_subprojects && !in_hierarchy {
        return Err(unsupported("projects with subprojects"));
    }
    let edits_members = changes
        .iter()
        .any(|change| matches!(change, Change::Members(..)));
    if edits_members && (extra.has_subprojects || project.is_milestone()) {
        // `validateAllTransactions()`: members of parents are their
        // subprojects', members of milestones their parent's.
        return Err(unsupported("members of parents and milestones"));
    }
    let milestone_parent = match &project.parent_phid {
        Some(parent) if project.is_milestone() => Some(
            crate::storage::load_by_phid(database, std::slice::from_ref(parent))
                .await?
                .pop()
                .ok_or_else(|| unsupported("milestones whose parent doesn't exist"))?
                .name,
        ),
        _ => None,
    };
    let phid = project.phid.as_str();
    let slugs = load_slugs(database, phid).await?;
    let mut lists = Lists::default();
    for (edge_type, list) in [
        (edges::PROJECT_HAS_MEMBER, &mut lists.members),
        (OBJECT_HAS_WATCHER, &mut lists.watchers),
        (SILENCED, &mut lists.silenced),
    ] {
        *list = edges::load_destination_phids(
            database,
            std::slice::from_ref(&project.phid),
            &[edge_type],
            None,
        )
        .await?
        .into_iter()
        .map(Phid::into_string)
        .collect();
    }
    let state = State {
        id: Some(project.id),
        phid: phid.to_owned(),
        name: project.name.clone(),
        icon: project.icon.clone(),
        color: project.color.clone(),
        primary_slug: project.primary_slug.clone(),
        slugs: slugs.clone(),
        view_policy: project.view_policy.clone(),
        edit_policy: project.edit_policy.clone(),
        join_policy: project.join_policy.clone(),
        status: project.status.clone(),
        is_membership_locked: extra.is_membership_locked,
        profile_image: extra.profile_image.clone(),
        milestone_parent,
        description: load_description(database, phid).await?,
    };
    Ok((state, slugs, lists, extra))
}

/// The stored description of `project`.
async fn load_description(
    database: &Database,
    project: &str,
) -> Result<Option<String>, MethodError> {
    let sql = format!(
        "SELECT fieldValue FROM {} WHERE objectPHID = ? AND fieldIndex = ?",
        database.table("project", "project_customfieldstorage")
    );
    match phab_db::sqlx::query(&sql)
        .bind(project)
        .bind(hash::digest_for_index(DESCRIPTION_KEY.as_bytes()))
        .fetch_optional(database.pool())
        .await?
    {
        Some(row) => Ok(Some(rows::text(&row, "fieldValue")?)),
        None => Ok(None),
    }
}

/// Plans the edit of `target` by `changes`.
/// The descriptions of the edit, whose remarkup changes are expanded
/// before the transactions without effect are dropped. Projects aren't
/// subscribable: mentioned users have no effect; referenced revisions and
/// commits get mention edges, and embedded files are referenced
/// (`newFileTransaction()`, [`plan()`]).
fn remarkup_texts(changes: &[Change]) -> Result<Vec<String>, MethodError> {
    let mut texts = Vec::new();
    for change in changes {
        match change {
            Change::Description(Some(text)) => texts.push(text.clone()),
            // The curtain's attach and detach dialogs' explicit transaction,
            // alone.
            Change::Files(edit) if !edit.implicit && changes.len() == 1 => {}
            Change::Mentions(_) | Change::Files(_) => {
                return Err(unsupported("transactions not ported"));
            }
            _ => {}
        }
    }
    Ok(texts)
}

/// `expandSupportTransactions()` for the descriptions: the mention edges
/// and the files they embed (`core:file`), after the edit's own.
async fn support_changes(
    request: &ApiRequest<'_>,
    (origin, object): ((&str, &str, &str), Option<&str>),
    descriptions: &[String],
) -> Result<(Option<Box<dyn ObjectMentions>>, Vec<Change>), MethodError> {
    let texts: Vec<&str> = descriptions.iter().map(String::as_str).collect();
    let mut changes = Vec::new();
    let mentions = phab_conduit::remarkup::plan_mentions(request, origin, &texts).await?;
    if let Some(mentions) = &mentions {
        changes.push(Change::Mentions(mentions.phids()));
    }
    // The description is a custom field, whose remarkup blocks have no old
    // value: every file it embeds is referenced, unless the project has it.
    let remarkup: Vec<RemarkupChange<'_>> = texts
        .iter()
        .map(|new| RemarkupChange { old: None, new })
        .collect();
    if let Some(edit) = phab_conduit::files::plan(request, object, &remarkup, &[]).await? {
        changes.push(Change::Files(edit));
    }
    Ok((mentions, changes))
}

#[expect(clippy::too_many_lines, reason = "the editor's steps, in PHP's order")]
async fn plan(
    request: &ApiRequest<'_>,
    target: Target,
    changes: Vec<Change>,
    (source, defaults): (Source, &[bool]),
) -> Result<Plan, MethodError> {
    let context = request.context;
    let database = &context.database;
    let actor = request
        .viewer
        .phid
        .as_ref()
        .map(|phid| phid.as_str().to_owned())
        .ok_or_else(|| unsupported("edits by the omnipotent user"))?;
    check_environment(request).await?;
    let descriptions = remarkup_texts(&changes)?;

    // At most one transaction of each type: PHP merges or repeats them.
    // Colors and icons are repeated: each transaction's old value is the
    // project's before the edit, and the last applies.
    for (index, change) in changes.iter().enumerate() {
        let same = |other: &Change| std::mem::discriminant(other) == std::mem::discriminant(change);
        let repeats = matches!(change, Change::Color(_) | Change::Icon(_));
        if !repeats && changes[..index].iter().any(same) {
            return Err(unsupported("several transactions of one type"));
        }
    }
    let is_new = target.project.is_none();
    let (mut state, slugs, lists, extra) = match &target.project {
        None => (new_state(request)?, Vec::new(), Lists::default(), None),
        Some(project) => {
            let (state, slugs, lists, extra) = existing_state(database, project, &changes).await?;
            (state, slugs, lists, Some(extra))
        }
    };
    let object = target.project.as_ref().map(|project| project.phid.as_str());

    validate((database, source), (is_new, object), &state, &changes).await?;
    if changes
        .iter()
        .any(|change| matches!(change, Change::Locked(_)))
    {
        check_lock_capability(request).await?;
    }

    let mut transactions = Vec::new();
    let mut capabilities = Vec::new();
    for (index, change) in changes.into_iter().enumerate() {
        let (mut planned, effect) = plan_transaction(change, &state, (&slugs, &lists), is_new);
        planned.default = defaults.get(index).copied().unwrap_or(false);
        if let Some(extra) = &extra {
            let capability = match (&planned.change, &planned.edge) {
                // See PHI1024: watching needs no capability, and members
                // only silence themselves.
                // `TYPE_FILE` needs no capability either.
                (Change::Watchers(..) | Change::Silenced(..) | Change::Files(_), _) => None,
                (_, Some((removed, added))) => {
                    member_capability(&actor, (removed, added), extra.is_membership_locked)
                }
                (_, None) => Some(Capability::EDIT),
            };
            capabilities.extend(capability);
        }
        if effect {
            transactions.push(planned);
        }
    }
    if let Some(project) = &target.project {
        check_capabilities(request, project, &capabilities).await?;
    }
    let mentions = {
        let origin = (state.phid.as_str(), actor.as_str(), source.content_source());
        let support = support_changes(request, (origin, object), &descriptions).await?;
        let (mentions, support) = support;
        for change in support {
            let (planned, _) = plan_transaction(change, &state, (&slugs, &lists), is_new);
            transactions.push(planned);
        }
        mentions
    };

    // applyInternalEffects().
    for planned in &transactions {
        match &planned.change {
            Change::Name(name) => {
                state.name.clone_from(name);
                state.primary_slug = Some(normalize_slug(name));
            }
            Change::Icon(icon) => state.icon.clone_from(icon),
            Change::Color(color) => state.color.clone_from(color),
            Change::Status(status) => state.status = status.to_string(),
            Change::Locked(locked) => state.is_membership_locked = *locked != 0,
            Change::Image(image) => state.profile_image.clone_from(image),
            Change::ViewPolicy(policy) => state.view_policy.clone_from(policy),
            Change::EditPolicy(policy) => state.edit_policy.clone_from(policy),
            Change::JoinPolicy(policy) => state.join_policy.clone_from(policy),
            _ => {}
        }
    }

    let applied: Vec<String> = transactions
        .iter()
        .map(|planned| planned.phid.clone())
        .collect();
    let (transcript, herald_header, worker_data) =
        publication(database, &state, (&actor, source, is_new), applied).await?;
    Ok(Plan {
        actor,
        source,
        state,
        transactions,
        mentions,
        group_id: random::random_characters(32),
        transcript,
        herald_header,
        worker_data,
    })
}

/// Herald, with no rule to evaluate, and the publish task's data.
async fn publication(
    database: &Database,
    state: &State,
    (actor, source, is_new): (&str, Source, bool),
    applied: Vec<String>,
) -> Result<(engine::TranscriptRow, String, String), MethodError> {
    let subject = Subject {
        phid: state.phid.clone(),
        content_type: HERALD_CONTENT_TYPE.to_owned(),
        name: format!("Project {}", state.name),
        applied_transaction_phids: Some(applied.clone()),
    };
    let evaluation = engine::evaluate(&[], &subject, &[]);
    let transcript = evaluation.transcript(&subject, &[]);
    let saved = if is_new {
        None
    } else {
        saved_header(database, &state.phid).await?
    };
    let herald_header = engine::combine_headers(saved.as_deref(), &engine::rules_header(&[]));
    let worker_data = php::json_encode(&json!({
        "objectPHID": state.phid,
        "actorPHID": actor,
        "xactionPHIDs": applied,
        "state": worker_state(state, (actor, source), is_new, &herald_header),
    }));
    Ok((transcript, herald_header, worker_data))
}

/// `PhabricatorProjectTransactionEditor::addSlug()`.
async fn add_slug(
    connection: &mut MySqlConnection,
    database: &Database,
    (project, slug, force): (&str, &str, bool),
    now: i64,
) -> Result<(), MethodError> {
    let slug = normalize_slug(slug);
    let table = database.table("project", "project_slug");
    let current = if force {
        phab_db::sqlx::query(&format!(
            "SELECT id FROM {table} WHERE slug = ? AND projectPHID = ?"
        ))
        .bind(&slug)
        .bind(project)
        .fetch_optional(&mut *connection)
        .await?
    } else {
        phab_db::sqlx::query(&format!("SELECT id FROM {table} WHERE slug = ?"))
            .bind(&slug)
            .fetch_optional(&mut *connection)
            .await?
    };
    if current.is_none() {
        phab_db::sqlx::query(&format!(
            "INSERT INTO {table} (projectPHID, slug, dateCreated, dateModified) VALUES (?, ?, ?, ?)"
        ))
        .bind(project)
        .bind(&slug)
        .bind(now)
        .bind(now)
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}

/// `removeSlugs()`: the literal and the normalized hashtags.
async fn remove_slugs(
    connection: &mut MySqlConnection,
    database: &Database,
    project: &str,
    slugs: &[String],
) -> Result<(), MethodError> {
    if slugs.is_empty() {
        return Ok(());
    }
    let mut all = slugs.to_vec();
    all.extend(normalize_slugs(slugs));
    phab_db::bind_all(
        phab_db::sqlx::query(&format!(
            "DELETE FROM {} WHERE projectPHID = ? AND slug IN ({})",
            database.table("project", "project_slug"),
            phab_db::placeholders(all.len())
        ))
        .bind(project),
        all.iter().map(String::as_str),
    )
    .execute(&mut *connection)
    .await?;
    Ok(())
}

/// A project as `materializeProject()` reads it.
struct Material {
    id: i64,
    phid: String,
    parent: Option<String>,
    is_milestone: bool,
    path: String,
    depth: i64,
}

/// The project `phid` as [`Material`], if it exists.
async fn load_material(
    connection: &mut MySqlConnection,
    database: &Database,
    phid: &str,
) -> Result<Option<Material>, MethodError> {
    let row = phab_db::sqlx::query(&format!(
        "SELECT id, phid, parentProjectPHID, milestoneNumber, projectPath, projectDepth FROM {} \
         WHERE phid = ?",
        database.table("project", "project")
    ))
    .bind(phid)
    .fetch_optional(&mut *connection)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(Material {
        id: rows::int(&row, "id")?,
        phid: rows::text(&row, "phid")?,
        parent: rows::opt_text(&row, "parentProjectPHID")?,
        is_milestone: rows::opt_int(&row, "milestoneNumber")?.is_some(),
        path: rows::text(&row, "projectPath")?,
        depth: rows::int(&row, "projectDepth")?,
    }))
}

/// `qsprintf()`'s `%>`: `escapeStringForLikeClause()`, then `%`.
fn like_prefix(text: &str) -> String {
    let mut pattern = String::with_capacity(text.len() + 1);
    for character in text.chars() {
        if matches!(character, '\\' | '%' | '_') {
            pattern.push('\\');
        }
        pattern.push(character);
    }
    pattern.push('%');
    pattern
}

/// `PhabricatorProjectsMembershipIndexEngineExtension::rematerialize()`:
/// the project, then its ancestors from its parent up.
async fn rematerialize(
    connection: &mut MySqlConnection,
    database: &Database,
    phid: &str,
) -> Result<(), MethodError> {
    let mut chain = Vec::new();
    let mut next = Some(phid.to_owned());
    while let Some(current) = next.take() {
        if chain.iter().any(|known: &Material| known.phid == current) || chain.len() > 16 {
            return Err(unsupported("project graphs which loop"));
        }
        let material = load_material(connection, database, &current)
            .await?
            .ok_or_else(|| unsupported("projects whose ancestors don't exist"))?;
        next.clone_from(&material.parent);
        chain.push(material);
    }
    for material in &chain {
        materialize_project(connection, database, material).await?;
    }
    Ok(())
}

/// The projects whose members are `project`'s materialized members, and
/// whether it is a parent.
async fn sources(
    connection: &mut MySqlConnection,
    database: &Database,
    project: &Material,
) -> Result<(Vec<String>, bool), MethodError> {
    let projects = database.table("project", "project");
    let phid = project.phid.as_str();
    Ok(if project.is_milestone {
        (vec![project.parent.clone().unwrap_or_default()], false)
    } else {
        // `withAncestorProjectPHIDs()`, `withIsMilestone(false)` and
        // `withHasSubprojects(false)`, as the omnipotent viewer.
        let pattern = like_prefix(&project.path);
        let descendants: Vec<String> = phab_db::sqlx::query(&format!(
            "SELECT phid FROM {projects} WHERE (projectPath LIKE ? AND projectDepth > ?) AND \
             parentProjectPHID IS NOT NULL AND milestoneNumber IS NULL AND hasSubprojects = 0 \
             ORDER BY id DESC"
        ))
        .bind(&pattern)
        .bind(project.depth)
        .fetch_all(&mut *connection)
        .await?
        .iter()
        .map(|row| rows::text(row, "phid"))
        .collect::<Result<_, _>>()?;
        if descendants.is_empty() {
            (vec![phid.to_owned()], false)
        } else {
            (descendants, true)
        }
    })
}

/// `PhabricatorProjectsMembershipIndexEngineExtension::materializeProject()`:
/// the materialized members of a project are its members, its parent's for
/// a milestone, or those of its descendants which are neither milestones
/// nor parents for a parent.
async fn materialize_project(
    connection: &mut MySqlConnection,
    database: &Database,
    project: &Material,
) -> Result<(), MethodError> {
    let projects = database.table("project", "project");
    let edge = database.table("project", "edge");
    let phid = project.phid.as_str();
    let (sources, has_subprojects) = sources(connection, database, project).await?;
    let has_milestones = phab_db::sqlx::query(&format!(
        "SELECT id FROM {projects} WHERE parentProjectPHID = ? AND milestoneNumber IS NOT NULL \
         LIMIT 1"
    ))
    .bind(phid)
    .fetch_optional(&mut *connection)
    .await?
    .is_some();
    let have: Vec<String> = phab_db::sqlx::query(&format!(
        "SELECT dst FROM {edge} WHERE src = ? AND type = ?"
    ))
    .bind(phid)
    .bind(MATERIALIZED_MEMBER)
    .fetch_all(&mut *connection)
    .await?
    .iter()
    .map(|row| rows::text(row, "dst"))
    .collect::<Result<_, _>>()?;
    let sql = format!(
        "SELECT dst, dateCreated, seq FROM {edge} WHERE src IN ({}) AND type = ?",
        phab_db::placeholders(sources.len())
    );
    let rows_found = phab_db::bind_all(
        phab_db::sqlx::query(&sql),
        sources.iter().map(String::as_str),
    )
    .bind(edges::PROJECT_HAS_MEMBER)
    .fetch_all(&mut *connection)
    .await?;
    // `ipull($want_rows, null, 'dst')`: the first position of each member,
    // with its last row.
    let mut want: Vec<(String, i64, i64)> = Vec::new();
    for row in &rows_found {
        let found = (
            rows::text(row, "dst")?,
            rows::int(row, "dateCreated")?,
            rows::int(row, "seq")?,
        );
        match want.iter_mut().find(|(dst, _, _)| *dst == found.0) {
            Some(known) => *known = found,
            None => want.push(found),
        }
    }
    let removed: Vec<&String> = have
        .iter()
        .filter(|dst| !want.iter().any(|(wanted, _, _)| wanted == *dst))
        .collect();
    if !removed.is_empty() {
        phab_db::bind_all(
            phab_db::sqlx::query(&format!(
                "DELETE FROM {edge} WHERE src = ? AND type = ? AND dst IN ({})",
                phab_db::placeholders(removed.len())
            ))
            .bind(phid)
            .bind(MATERIALIZED_MEMBER),
            removed.iter().map(|dst| dst.as_str()),
        )
        .execute(&mut *connection)
        .await?;
    }
    for (dst, created, seq) in want.iter().filter(|(dst, _, _)| !have.contains(dst)) {
        phab_db::sqlx::query(&format!(
            "INSERT IGNORE INTO {edge} (src, type, dst, dateCreated, seq) VALUES (?, ?, ?, ?, ?)"
        ))
        .bind(phid)
        .bind(MATERIALIZED_MEMBER)
        .bind(dst)
        .bind(created)
        .bind(seq)
        .execute(&mut *connection)
        .await?;
    }
    for (column, value) in [
        ("hasSubprojects", has_subprojects),
        ("hasMilestones", has_milestones),
    ] {
        phab_db::sqlx::query(&format!("UPDATE {projects} SET {column} = ? WHERE id = ?"))
            .bind(value)
            .bind(project.id)
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}

/// The project row: inserted (`initializeNewProject()` then `save()`) or
/// updated. Returns its ID.
async fn write_project(
    connection: &mut MySqlConnection,
    database: &Database,
    plan: &Plan,
    now: i64,
) -> Result<i64, MethodError> {
    let state = &plan.state;
    let table = database.table("project", "project");
    if let Some(id) = state.id {
        phab_db::sqlx::query(&format!(
            "UPDATE {table} SET name = ?, primarySlug = ?, icon = ?, color = ?, status = ?, \
             viewPolicy = ?, editPolicy = ?, joinPolicy = ?, isMembershipLocked = ?, \
             profileImagePHID = ?, dateModified = ? WHERE id = ?"
        ))
        .bind(&state.name)
        .bind(state.primary_slug.as_deref())
        .bind(&state.icon)
        .bind(&state.color)
        .bind(&state.status)
        .bind(&state.view_policy)
        .bind(&state.edit_policy)
        .bind(&state.join_policy)
        .bind(state.is_membership_locked)
        .bind(state.profile_image.as_deref())
        .bind(now)
        .bind(id)
        .execute(&mut *connection)
        .await?;
        return Ok(id);
    }
    let path_key: String = hash::digest_for_index(state.phid.as_bytes())
        .chars()
        .take(4)
        .collect();
    let id = phab_db::sqlx::query(&format!(
        "INSERT INTO {table} (name, phid, authorPHID, dateCreated, dateModified, status, \
         viewPolicy, editPolicy, joinPolicy, isMembershipLocked, profileImagePHID, icon, color, \
         mailKey, primarySlug, parentProjectPHID, hasWorkboard, hasMilestones, hasSubprojects, \
         milestoneNumber, projectPath, projectDepth, projectPathKey, properties, spacePHID, \
         subtype) VALUES (?, ?, ?, ?, ?, '0', ?, ?, ?, 0, NULL, ?, ?, ?, ?, NULL, 0, 0, 0, NULL, \
         ?, 0, ?, '[]', NULL, 'default')"
    ))
    .bind(&state.name)
    .bind(&state.phid)
    .bind(&plan.actor)
    .bind(now)
    .bind(now)
    .bind(&state.view_policy)
    .bind(&state.edit_policy)
    .bind(&state.join_policy)
    .bind(&state.icon)
    .bind(&state.color)
    .bind(random::random_characters(20))
    .bind(state.primary_slug.as_deref())
    .bind(&path_key)
    .bind(&path_key)
    .execute(&mut *connection)
    .await?
    .last_insert_id();
    i64::try_from(id).map_err(MethodError::internal)
}

/// `updateDatasourceTokens()`: the hashtags the project had when it was
/// saved, and its name.
async fn write_tokens(
    connection: &mut MySqlConnection,
    database: &Database,
    (id, state): (i64, &State),
) -> Result<(), MethodError> {
    let table = database.table("project", "project_datasourcetoken");
    let mut strings = state.slugs.clone();
    // `getDisplayName()`.
    strings.push(match &state.milestone_parent {
        Some(parent) => format!("{parent} ({})", state.name),
        None => state.name.clone(),
    });
    let tokens = tokenize(&strings.join(" "));
    phab_db::sqlx::query(&format!("DELETE FROM {table} WHERE projectID = ?"))
        .bind(id)
        .execute(&mut *connection)
        .await?;
    if !tokens.is_empty() {
        let sql = format!(
            "INSERT INTO {table} (projectID, token) VALUES {}",
            vec!["(?, ?)"; tokens.len()].join(", ")
        );
        let mut query = phab_db::sqlx::query(&sql);
        for token in &tokens {
            query = query.bind(id).bind(token.as_str());
        }
        query.execute(&mut *connection).await?;
    }
    Ok(())
}

/// The transcript and the saved header (`HeraldEngine::applyEffects()`
/// with no rules).
async fn write_herald(
    request: &ApiRequest<'_>,
    connection: &mut MySqlConnection,
    plan: &Plan,
) -> Result<(), MethodError> {
    let database = &request.context.database;
    let transcript = &plan.transcript;
    phab_db::sqlx::query(&format!(
        "INSERT INTO {} (phid, time, host, duration, objectPHID, dryRun, objectTranscript, \
         ruleTranscripts, conditionTranscripts, applyTranscripts, garbageCollected) VALUES \
         (?, ?, ?, ?, ?, 0, ?, ?, ?, ?, 0)",
        database.table("herald", "herald_transcript")
    ))
    .bind(Phid::generate(PhidType::HERALD_TRANSCRIPT, None).as_str())
    .bind(request.now)
    .bind(&request.context.hostname)
    .bind(transcript.duration)
    .bind(&transcript.object_phid)
    .bind(&transcript.object_transcript)
    .bind(&transcript.rule_transcripts)
    .bind(&transcript.condition_transcripts)
    .bind(&transcript.apply_transcripts)
    .execute(&mut *connection)
    .await?;
    phab_db::sqlx::query(&format!(
        "INSERT INTO {} (phid, header) VALUES (?, ?) ON DUPLICATE KEY UPDATE header = \
         VALUES(header)",
        database.table("herald", "herald_savedheader")
    ))
    .bind(&plan.state.phid)
    .bind(&plan.herald_header)
    .execute(&mut *connection)
    .await?;
    Ok(())
}

/// `PhabricatorEdgeEditor::save()` of the project's edges of a type, and
/// of their inverses when the type has one.
async fn save_edges(
    connection: &mut MySqlConnection,
    database: &Database,
    (project, edge_type, inverse): (&str, i64, Option<i64>),
    (removed, added): (&[String], &[String]),
    now: i64,
) -> Result<(), MethodError> {
    if let Some(inverse) = inverse {
        let types = (project, edge_type, inverse);
        db_editor::save_edges(connection, database, types, (removed, added), now).await?;
        return Ok(());
    }
    for dst in removed {
        db_editor::delete_edge(connection, database, (project, edge_type, dst)).await?;
    }
    for (seq, dst) in (0..).zip(added) {
        let edge = (project, edge_type, dst.as_str());
        db_editor::insert_edge(connection, database, edge, seq, now).await?;
    }
    Ok(())
}

/// The transaction rows, with their metadata.
async fn write_transactions(
    connection: &mut MySqlConnection,
    database: &Database,
    plan: &Plan,
    now: i64,
) -> Result<(), MethodError> {
    let project = plan.state.phid.as_str();
    let table = database.table("project", "project_transaction");
    // `applyTransactions()` marks every transaction of an edit with a
    // `core:create` one, before it sets the group.
    let create = plan
        .transactions
        .iter()
        .any(|planned| matches!(planned.change, Change::Create));
    for planned in &plan.transactions {
        let mut metadata = match &planned.change {
            Change::Files(edit) => edit.metadata(),
            _ => serde_json::Map::new(),
        };
        if let Some((edge_type, _)) = planned.change.edge_types() {
            metadata.insert("edge:type".to_owned(), json!(edge_type));
        }
        if matches!(planned.change, Change::Description(_)) {
            metadata.insert("customfield:key".to_owned(), json!(DESCRIPTION_KEY));
        }
        // The edit engine marks it before the editor marks the edit.
        if planned.default {
            metadata.insert("core.default".to_owned(), json!(true));
        }
        if create {
            metadata.insert("core.create".to_owned(), json!(true));
        }
        metadata.insert("core.groupID".to_owned(), json!(plan.group_id));
        let metadata = Value::Object(metadata);
        let (old, new, metadata) = (
            php::json_encode(&planned.old),
            php::json_encode(&planned.new),
            php::json_encode(&metadata),
        );
        let row = TransactionRow {
            phid: &planned.phid,
            author: &plan.actor,
            object: project,
            kind: planned.kind,
            old: &old,
            new: &new,
            metadata: &metadata,
            content_source: plan.source.content_source(),
        };
        db_editor::insert_transaction(&mut *connection, &table, row, now).await?;
    }
    Ok(())
}

/// Writes the planned edit in one transaction, in PHP's order. Returns the
/// project ID.
/// The mention edges, then the file attachments.
async fn write_support(
    request: &ApiRequest<'_>,
    connection: &mut MySqlConnection,
    plan: &Plan,
    now: i64,
) -> Result<(), MethodError> {
    let project = plan.state.phid.as_str();
    if let Some(mentions) = &plan.mentions {
        mentions.write_edges(request, project, connection).await?;
    }
    for planned in &plan.transactions {
        if let Change::Files(edit) = &planned.change {
            let database = &request.context.database;
            edit.write(connection, database, (project, &plan.actor), now)
                .await?;
        }
    }
    Ok(())
}

/// `applyApplicationTransactionExternalEffects()` of the description: an
/// emptied description (null) deletes the row.
async fn save_description(
    connection: &mut MySqlConnection,
    database: &Database,
    project: &str,
    text: Option<&str>,
) -> Result<(), MethodError> {
    let table = database.table("project", "project_customfieldstorage");
    let index = hash::digest_for_index(DESCRIPTION_KEY.as_bytes());
    match text {
        None => {
            phab_db::sqlx::query(&format!(
                "DELETE FROM {table} WHERE objectPHID = ? AND fieldIndex = ?"
            ))
            .bind(project)
            .bind(index)
            .execute(&mut *connection)
            .await?;
        }
        Some(text) => {
            phab_db::sqlx::query(&format!(
                "INSERT INTO {table} (objectPHID, fieldIndex, fieldValue) VALUES (?, ?, ?) ON \
                 DUPLICATE KEY UPDATE fieldValue = VALUES(fieldValue)"
            ))
            .bind(project)
            .bind(index)
            .bind(text)
            .execute(&mut *connection)
            .await?;
        }
    }
    Ok(())
}

async fn write(request: &ApiRequest<'_>, plan: &Plan) -> Result<i64, MethodError> {
    let database = &request.context.database;
    let now = request.now;
    let mut transaction = database.pool().begin().await?;
    let connection = &mut *transaction;
    let state = &plan.state;
    let project = state.phid.as_str();

    let id = write_project(connection, database, plan, now).await?;
    write_tokens(connection, database, (id, state)).await?;

    write_transactions(connection, database, plan, now).await?;

    // applyExternalEffects(), in the order of the transactions.
    let mut materialize = false;
    for planned in &plan.transactions {
        match (&planned.change, &planned.edge) {
            (Change::Name(name), _) => {
                if let Some(old) = planned.old.as_str() {
                    add_slug(connection, database, (project, old, false), now).await?;
                }
                add_slug(connection, database, (project, name, false), now).await?;
            }
            (Change::Slugs(_), _) => {
                let list = |value: &Value| -> Vec<String> {
                    value
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                };
                let (old, new) = (list(&planned.old), list(&planned.new));
                for slug in minus(&new, &old) {
                    add_slug(connection, database, (project, &slug, true), now).await?;
                }
                remove_slugs(connection, database, project, &minus(&old, &new)).await?;
            }
            (change, Some((removed, added))) => {
                let Some((edge_type, inverse)) = change.edge_types() else {
                    continue;
                };
                let types = (project, edge_type, inverse);
                save_edges(connection, database, types, (removed, added), now).await?;
                materialize |= edge_type == edges::PROJECT_HAS_MEMBER;
            }
            (Change::Description(text), _) => {
                save_description(connection, database, project, text.as_deref()).await?;
            }
            _ => {}
        }
    }

    write_support(request, connection, plan, now).await?;

    // applyFinalEffects().
    if materialize {
        rematerialize(connection, database, project).await?;
    }
    phab_db::sqlx::query(&format!(
        "UPDATE {} SET spacePHID = NULL WHERE parentProjectPHID = ? AND milestoneNumber IS NOT \
         NULL",
        database.table("project", "project")
    ))
    .bind(project)
    .execute(&mut *connection)
    .await?;

    write_herald(request, connection, plan).await?;
    let task = worker::Task {
        class: "PhabricatorApplicationTransactionPublishWorker",
        data: &plan.worker_data,
        priority: worker::PRIORITY_ALERTS,
        object_phid: Some(project),
    };
    worker::schedule_task(connection, database, task, now).await?;
    transaction.commit().await?;
    // didCommitTransactions(): the inverse edits of the mentions, whose
    // publish tasks follow the project's.
    if let Some(mentions) = &plan.mentions {
        let mut connection = database.pool().acquire().await?;
        let origin = MentionOrigin {
            object: project,
            actor: &plan.actor,
            content_source: plan.source.content_source(),
            group_id: &plan.group_id,
        };
        mentions
            .write_inverse_edits(request, origin, &mut connection)
            .await?;
        mentions.queue_publishing(request, &mut connection).await?;
    }
    Ok(id)
}

/// Applies `changes` to `target` as `PhabricatorProjectTransactionEditor`
/// does.
pub(crate) async fn apply(
    request: &ApiRequest<'_>,
    target: Target,
    changes: Vec<Change>,
    source: Source,
) -> Result<Outcome, MethodError> {
    apply_with_defaults(request, target, changes, (source, &[])).await
}

/// [`apply()`] of a web form's transactions, `defaults` telling, for each
/// change, whether the form posted the field's default value
/// (`setIsDefaultTransaction()`, `core.default`).
pub(crate) async fn apply_with_defaults(
    request: &ApiRequest<'_>,
    target: Target,
    changes: Vec<Change>,
    (source, defaults): (Source, &[bool]),
) -> Result<Outcome, MethodError> {
    let plan = plan(request, target, changes, (source, defaults)).await?;
    let id = write(request, &plan).await?;
    Ok(Outcome {
        id,
        phid: plan.state.phid.clone(),
        name: plan.state.name.clone(),
        icon: plan.state.icon.clone(),
        color: plan.state.color.clone(),
        transactions: plan
            .transactions
            .iter()
            .map(|planned| planned.phid.clone())
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn escapes_like_prefixes_like_php() {
        assert_eq!(like_prefix("ab_c%d\\"), "ab\\_c\\%d\\\\%");
        assert_eq!(like_prefix("aaaa"), "aaaa%");
    }

    #[test]
    fn tokenizes_like_php() {
        assert_eq!(
            tokenize("build_reviewers Build (Reviewers) [x]-y"),
            list(&["build_reviewers", "build", "reviewers", "x", "y"])
        );
        assert_eq!(tokenize("  "), Vec::<String>::new());
    }

    #[test]
    fn normalizes_slugs_like_php() {
        assert_eq!(
            normalize_slugs(&list(&["Foo Bar", "foo_bar", "??", "."])),
            list(&["foo_bar", "_", "dot"])
        );
    }

    #[test]
    fn lists_monograms_like_php() {
        assert_eq!(herald_monograms("none"), json!([]));
        assert_eq!(herald_monograms("<1>, <2>, none"), json!(["H1", "H2"]));
        assert_eq!(herald_monograms("none, <3>"), json!({"1": "H3"}));
    }

    #[test]
    fn edits_member_lists_like_php() {
        let old = list(&["a", "b"]);
        assert_eq!(
            new_list(&old, Operation::Add, &list(&["c", "a"])),
            list(&["a", "b", "c"])
        );
        assert_eq!(
            new_list(&old, Operation::Remove, &list(&["a"])),
            list(&["b"])
        );
        assert_eq!(
            new_list(&old, Operation::Set, &list(&["c", "b"])),
            list(&["b", "c"])
        );
    }

    #[test]
    fn requires_capabilities_like_php() {
        let me = "PHID-USER-me";
        let none: &[String] = &[];
        let only_me = list(&[me]);
        assert_eq!(
            member_capability(me, (none, &only_me), false),
            Some(Capability::JOIN)
        );
        assert_eq!(member_capability(me, (&only_me, none), false), None);
        assert_eq!(
            member_capability(me, (&only_me, none), true),
            Some(Capability::EDIT)
        );
        assert_eq!(
            member_capability(me, (none, &list(&["PHID-USER-x"])), false),
            Some(Capability::EDIT)
        );
        assert_eq!(
            member_capability(me, (none, none), false),
            Some(Capability::EDIT)
        );
    }
}
