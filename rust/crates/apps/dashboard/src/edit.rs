//! `dashboard.panel.edit` and `portal.edit`: the `name` transactions of
//! `PhabricatorDashboardPanelEditEngine` and
//! `PhabricatorDashboardPortalEditEngine` on existing panels and portals,
//! applied as their editors do (no mail, no feed, no Herald; the publish
//! task indexes the object). The web forms and actions make the same
//! writes with a web content source ([`apply()`]), and also archive or
//! activate panels (`dashpanel:archive`, as
//! `PhabricatorDashboardPanelArchiveController` does) and dashboards
//! (`dashboard:status`, `PhabricatorDashboardArchiveController`). The
//! dashboard edit form changes a dashboard's name, icon and layout mode
//! (`dashboard:name`, `dashboard:icon`, `dashboard:layoutmode`), the
//! adjust controller its panels (`panels`), and the tab controller the
//! tabs of a tab panel (`tabs.tabs`). As the web forms do
//! (`setContinueOnNoEffect()`), the transactions without effect are
//! dropped: PHP compares the values with `!==`, so the order of keys
//! matters. An edit with none left is still saved and published, but for
//! archiving panels, whose controller doesn't continue on no effect.
//!
//! Ported edit types: `name`, and a text panel's `text` (the revisions
//! and commits it references get mention edges, `mentions`; panels aren't
//! subscribable, so mentioned users have no effect); the web forms also
//! change the tags of dashboards and portals. A query panel's `text` gets
//! PHP's type error. Left to PHP: creating panels and portals through
//! Conduit, the other types (policies, projects, the fields of other panel
//! types), texts which embed files, panels
//! and portals the viewer can't see or edit (PHP raises policy
//! exceptions), and panels archived or activated again (PHP raises its
//! no-effect exception).

use phab_app_differential::edit::mentions::{self, Mentions, Origin};
use phab_conduit::edit::{self, Identifier, Planned, Publication, RawTransaction};
use phab_conduit::{ApiRequest, Application, Method, MethodError, MethodFuture};
use phab_core::{Phid, PhidType, php};
use phab_db::rows;
use serde_json::{Map, Value, json};

use crate::storage::{self, DASHBOARD, PANEL, PORTAL, Policied};

/// `getColumnMaximumByteLength('name')` of panels (`sort255`) and portals
/// (`text255`).
const NAME_LENGTH: usize = 255;

fn unsupported(what: &'static str) -> MethodError {
    MethodError::Unsupported(what)
}

/// The kind of object an edit changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// A panel (`PhabricatorDashboardPanelTransactionEditor`).
    Panel,
    /// A portal (`PhabricatorDashboardPortalEditor`).
    Portal,
    /// A dashboard (`PhabricatorDashboardTransactionEditor`).
    Dashboard,
}

impl Target {
    fn kind(self) -> &'static Kind {
        match self {
            Self::Panel => &PANELS,
            Self::Portal => &PORTALS,
            Self::Dashboard => &DASHBOARDS,
        }
    }
}

/// The transaction of an edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Renames a panel or a portal.
    Name(String),
    /// Archives (`true`) or activates a panel.
    PanelArchived(bool),
    /// Sets the status of a dashboard: `active` or `archived`.
    DashboardStatus(&'static str),
    /// The fields of the dashboard edit form: the name, the icon, the
    /// layout mode and the policies, each a transaction when it changes.
    Dashboard {
        /// `dashboard:name`.
        name: String,
        /// `dashboard:icon`.
        icon: String,
        /// `dashboard:layoutmode`.
        layout: String,
        /// `core:view-policy` and `core:edit-policy`.
        policies: Policies,
        /// The tags (`projectPHIDs`).
        tags: TagChange,
    },
    /// The fields of the panel edit form: the name, a text panel's text
    /// and the policies, each a transaction when it changes.
    Panel {
        /// `dashpanel:name`.
        name: String,
        /// `text.text`, for text panels: null (`None`) when the form was
        /// posted without it.
        text: Option<Option<String>>,
        /// The fields of query panels.
        query: Option<QueryFields>,
        /// `core:view-policy` and `core:edit-policy`.
        policies: Policies,
    },
    /// The fields of the portal edit form Rust writes: the name and the
    /// policies, each a transaction when it changes.
    Portal {
        /// `name`.
        name: String,
        /// `core:view-policy` and `core:edit-policy`.
        policies: Policies,
        /// The tags (`projectPHIDs`).
        tags: TagChange,
    },
    /// Sets the panels of a dashboard (`panels`): the list of panel
    /// specifications `PhabricatorDashboardPanelRefList::toDictionary()`
    /// makes.
    DashboardPanels(Value),
    /// Sets the tabs of a tab panel (`tabs.tabs`), encoded as PHP encodes
    /// the array.
    PanelTabs(Value),
    /// Sets the text of a text panel (`text.text`) through Conduit, whose
    /// string value has no remarkup metadata.
    PanelText(String),
}

/// A change of the tags of a dashboard or a portal: the `core:edge`
/// transaction of `PhabricatorProjectObjectHasProjectEdgeType` the
/// projects field of the edit form makes (`+` and `-` operations, as it
/// reads them against the `.initial` values), as the tags it adds and
/// removes; each list holds PHIDs of the project type, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TagChange {
    /// The tags added: the posted ones which the object doesn't have yet.
    pub added: Vec<String>,
    /// The tags removed: those the object has which the form showed and
    /// no longer posts.
    pub removed: Vec<String>,
}

impl TagChange {
    /// Whether it changes nothing.
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }
}

/// `PhabricatorProjectObjectHasProjectEdgeType` and its inverse.
const TAG_EDGE: (i64, i64) = (41, 42);

/// Checks that `applyProjectConflictRules()` keeps the tags `tags` (the
/// object's once the edit applies) as they are: each is a project which
/// doesn't exist (PHP keeps such PHIDs) or a root project which isn't a
/// milestone, so no tag is the ancestor or a sibling milestone of another.
///
/// # Errors
///
/// [`MethodError::Unsupported`] for other projects.
async fn check_tags(request: &ApiRequest<'_>, tags: &[String]) -> Result<(), MethodError> {
    if tags.is_empty() {
        return Ok(());
    }
    let database = &request.context.database;
    let sql = format!(
        "SELECT phid FROM {} WHERE phid IN ({}) AND (parentProjectPHID IS NOT NULL OR \
         milestoneNumber IS NOT NULL)",
        database.table("project", "project"),
        phab_db::placeholders(tags.len())
    );
    let nested = phab_db::bind_all(phab_db::sqlx::query(&sql), tags.iter().map(String::as_str))
        .fetch_optional(database.pool())
        .await?;
    if nested.is_some() {
        return Err(unsupported("tags which are subprojects or milestones"));
    }
    Ok(())
}

/// The tags of `object`, in the order of their edges.
async fn current_tags(request: &ApiRequest<'_>, object: &str) -> Result<Vec<String>, MethodError> {
    let database = &request.context.database;
    Ok(
        phab_db::edges::load_edges(database, &[Phid::new(object)], &[TAG_EDGE.0], None)
            .await?
            .into_iter()
            .map(|edge| edge.dst.as_str().to_owned())
            .collect(),
    )
}

/// The `core:edge` transaction of a tag change, last of the edit form's
/// (the projects field is an extension's), and the tags once it applies.
async fn plan_tags(
    request: &ApiRequest<'_>,
    (object, phid_type): (Option<&str>, PhidType),
    tags: &TagChange,
) -> Result<Option<Planned>, MethodError> {
    if tags.is_empty() {
        return Ok(None);
    }
    if tags
        .added
        .iter()
        .chain(&tags.removed)
        .any(|phid| !phid.starts_with("PHID-PROJ-") && !phid.starts_with("PHID-USER-"))
    {
        return Err(unsupported("tags which aren't projects or users"));
    }
    let mut all = match object {
        Some(object) => current_tags(request, object).await?,
        None => Vec::new(),
    };
    if tags.removed.iter().any(|phid| !all.contains(phid))
        || tags.added.iter().any(|phid| all.contains(phid))
    {
        return Err(unsupported("tag changes without effect"));
    }
    all.retain(|phid| !tags.removed.contains(phid));
    all.extend(tags.added.iter().cloned());
    check_tags(request, &all).await?;
    let mut planned = Planned::new(
        phid_type,
        "core:edge",
        (json!(tags.removed), json!(tags.added)),
    );
    planned
        .metadata
        .insert("edge:type".to_owned(), json!(TAG_EDGE.0));
    Ok(Some(planned))
}

/// The fields of a query panel's form, as PHP reads them from a post:
/// the search engine (`class`), the query (`key`) and the limit
/// (`getInt('limit')`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryFields {
    /// `query.application`.
    pub class: String,
    /// `search.query`.
    pub key: String,
    /// `search.limit`, as posted: `generateNewValue()` makes `0` null.
    pub limit: i64,
}

impl QueryFields {
    /// The limit `generateNewValue()` writes.
    fn limit_value(&self) -> Value {
        if self.limit == 0 {
            Value::Null
        } else {
            json!(self.limit)
        }
    }

    /// The errors of the `validateTransactions()` of the query fields of
    /// a panel whose properties are `old`, in PHP's order: an unknown
    /// search engine, a negative limit. A value which doesn't change
    /// isn't checked.
    fn errors(&self, old: &Map<String, Value>) -> Vec<String> {
        let mut errors = Vec::new();
        let unchanged = |key: &str, new: &Value| old.get(key).is_some_and(|old| old == new);
        if !unchanged("class", &json!(self.class)) && !SEARCH_ENGINES.contains(&self.class.as_str())
        {
            errors.push(format!(
                "Application search engine class \"{}\" is unknown. Query panels must use a \
                 known search engine class.",
                self.class
            ));
        }
        if !unchanged("limit", &self.limit_value()) && self.limit < 0 {
            errors.push(LIMIT_ERROR.to_owned());
        }
        errors
    }
}

/// The message of [`QueryFields`]' error about the search engine.
pub const UNKNOWN_ENGINE_ERROR: &str = "Application search engine class ";

/// The message of [`QueryFields`]' error about the limit.
pub const LIMIT_ERROR: &str = "Query result limit must be empty, or at least 1.";

/// The view and edit policies a form posts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policies {
    /// `policy.view`.
    pub view: String,
    /// `policy.edit`.
    pub edit: String,
    /// Whether the caller checked the view policy, a project the actor
    /// keeps seeing the object with (`validatePolicyTransaction()`) or
    /// "public" on a public install, so the editor sets it too.
    pub view_kept: bool,
    /// Whether the caller checked the edit policy, a project the actor
    /// keeps editing the object with.
    pub edit_kept: bool,
}

impl Policies {
    /// The policies `view` and `edit`, none of them checked.
    #[must_use]
    pub fn new(view: String, edit: String) -> Self {
        Self {
            view,
            edit,
            view_kept: false,
            edit_kept: false,
        }
    }

    /// Whether Rust sets the view policy: [`is_settable_policy()`], or
    /// one the caller checked.
    fn sets_view(&self, actor: &phab_policy::Viewer) -> bool {
        self.view_kept || is_settable_policy(&self.view, actor)
    }

    /// Whether Rust sets the edit policy, as [`Self::sets_view()`].
    fn sets_edit(&self, actor: &phab_policy::Viewer) -> bool {
        self.edit_kept || is_settable_policy(&self.edit, actor)
    }
}

/// Whether Rust sets `policy` from a form: all users, the actor alone,
/// or the administrators when the actor is one. The actor keeps seeing
/// and editing the object with any of them, which PHP's validation
/// checks; other policies (projects, custom policies, public) are left
/// to PHP.
pub fn is_settable_policy(policy: &str, actor: &phab_policy::Viewer) -> bool {
    policy == "users"
        || (policy == "admin" && actor.is_admin)
        || actor
            .phid
            .as_ref()
            .is_some_and(|phid| phid.as_str() == policy)
}

/// The policies a form changes which Rust doesn't set.
fn check_policies(
    request: &ApiRequest<'_>,
    object: &Edited,
    policies: &Policies,
) -> Result<(), MethodError> {
    let changed = [
        (
            object.view_policy.as_str(),
            policies.view.as_str(),
            policies.sets_view(&request.viewer),
        ),
        (
            object.edit_policy.as_str(),
            policies.edit.as_str(),
            policies.sets_edit(&request.viewer),
        ),
    ];
    for (old, new, sets) in changed {
        if old != new && !sets {
            return Err(unsupported("policies Rust doesn't set"));
        }
    }
    Ok(())
}

/// `scrambleFileSecrets()` of a new view policy: the secrets of the
/// object's attached files whose own policy is neither public nor "All
/// Users" change, which Rust doesn't do; such edits are left to PHP.
async fn check_scrambled_files(
    request: &ApiRequest<'_>,
    object: &Edited,
    policies: &Policies,
) -> Result<(), MethodError> {
    if object.view_policy == policies.view {
        return Ok(());
    }
    let database = &request.context.database;
    let sql = format!(
        "SELECT 1 FROM {} attachment JOIN {} file ON file.phid = attachment.filePHID \
         WHERE attachment.objectPHID = ? AND file.viewPolicy NOT IN ('public', 'users') LIMIT 1",
        database.table("file", "file_attachment"),
        database.table("file", "file")
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(object.phid.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    if found.is_some() {
        return Err(unsupported(
            "view policies of objects with files to scramble",
        ));
    }
    Ok(())
}

/// The policy transactions of a form, from `object`'s policies.
fn policy_transactions(
    kind: &Kind,
    object: &Edited,
    policies: Policies,
) -> Vec<(Planned, &'static str, ColumnValue)> {
    vec![
        (
            Planned::new(
                kind.phid_type,
                "core:view-policy",
                (json!(object.view_policy), json!(policies.view)),
            ),
            "viewPolicy",
            ColumnValue::Text(policies.view),
        ),
        (
            Planned::new(
                kind.phid_type,
                "core:edit-policy",
                (json!(object.edit_policy), json!(policies.edit)),
            ),
            "editPolicy",
            ColumnValue::Text(policies.edit),
        ),
    ]
}

/// `text.text`'s metadata: the remarkup control's, which the forms post
/// empty (`{}`, an empty array once PHP decodes it).
fn remarkup_metadata(planned: &mut Planned) {
    planned
        .metadata
        .insert("remarkup.control".to_owned(), json!([]));
}

/// The mention edges of the texts of an edit of `object`, as
/// `expandRemarkupBlockTransactions()` adds them after the edit's own
/// transactions, with their `core:edge` transaction.
async fn plan_mentions(
    request: &ApiRequest<'_>,
    (object, phid_type): (&str, PhidType),
    (actor, source): (&str, &'static str),
    texts: &[&str],
) -> Result<Option<(Mentions, Planned)>, MethodError> {
    let Some(mentions) = Mentions::plan(request, (object, actor, source), texts).await? else {
        return Ok(None);
    };
    let mut planned = Planned::new(phid_type, "core:edge", (json!([]), json!(mentions.phids())));
    planned
        .metadata
        .insert("edge:type".to_owned(), json!(mentions::EDGE_TYPE));
    Ok(Some((mentions, planned)))
}

/// The files the texts of an edit of `object` (none when it creates it)
/// embed, as `newFileTransaction()` adds them after the mention edges.
async fn plan_files(
    request: &ApiRequest<'_>,
    object: Option<&str>,
    texts: &[&str],
) -> Result<Option<phab_conduit::files::FileEdit>, MethodError> {
    let changes: Vec<phab_conduit::files::RemarkupChange<'_>> = texts
        .iter()
        .map(|new| phab_conduit::files::RemarkupChange { old: None, new })
        .collect();
    phab_conduit::files::plan(request, object, &changes, &[]).await
}

/// The inverse edits of `mentions` once the edit is committed, then the
/// sub-editors' publish tasks, which follow the object's.
async fn write_mentions(
    request: &ApiRequest<'_>,
    mentions: Option<&Mentions>,
    publication: &Publication,
) -> Result<(), MethodError> {
    let Some(mentions) = mentions else {
        return Ok(());
    };
    let mut connection = request.context.database.pool().acquire().await?;
    let origin = Origin {
        object: &publication.object,
        actor: &publication.actor,
        content_source: publication.content_source,
        group_id: &publication.group_id,
    };
    mentions
        .write_inverse_edits(request, origin, &mut connection)
        .await?;
    mentions.queue_publishing(request, &mut connection).await
}

/// What differs between panels, portals and dashboards.
struct Kind {
    /// The PHID type.
    phid_type: PhidType,
    /// The table of the objects.
    table: &'static str,
    /// The table of their transactions.
    transactions: &'static str,
    /// The column Lisk serializes as JSON, which it encodes again.
    serialized: &'static str,
    /// The column of the archived state: `isArchived` or `status`.
    state: &'static str,
    /// The name transaction, where it is ported.
    name_type: Option<&'static str>,
    /// The object, in the validation errors.
    noun: &'static str,
}

const PANELS: Kind = Kind {
    phid_type: PANEL,
    table: "dashboard_panel",
    transactions: "dashboard_paneltransaction",
    serialized: "properties",
    state: "isArchived",
    name_type: Some("dashpanel:name"),
    noun: "Panel",
};

const PORTALS: Kind = Kind {
    phid_type: PORTAL,
    table: "dashboard_portal",
    transactions: "dashboard_portaltransaction",
    serialized: "properties",
    state: "status",
    name_type: Some("name"),
    noun: "Portal",
};

const DASHBOARDS: Kind = Kind {
    phid_type: DASHBOARD,
    table: "dashboard",
    transactions: "dashboard_transaction",
    serialized: "layoutConfig",
    state: "status",
    name_type: None,
    noun: "Dashboard",
};

/// The edited object.
struct Edited {
    id: i64,
    phid: Phid,
    name: String,
    /// `isArchived` as a boolean, or the `status`.
    state: Value,
    /// A dashboard's icon.
    icon: Option<String>,
    /// The serialized column, decoded.
    serialized: Value,
    view_policy: String,
    edit_policy: String,
}

impl Policied for Edited {
    fn phid(&self) -> &Phid {
        &self.phid
    }
    fn view_policy(&self) -> &str {
        &self.view_policy
    }
    fn edit_policy(&self) -> &str {
        &self.edit_policy
    }
}

/// The name of the request, its only transaction.
fn name(raw: &[RawTransaction]) -> Result<String, MethodError> {
    match raw {
        [xaction] if xaction.kind == "name" => edit::string("name", &xaction.value),
        [] => Err(unsupported("empty transaction lists")),
        _ => Err(unsupported("transactions not ported")),
    }
}

/// `newObjectFromIdentifier()` with `CAN_VIEW`, then `CAN_EDIT`, which
/// the transactions need (`applyCapabilityChecks()`; the archive
/// controllers query with both). An object which doesn't exist is left to
/// PHP.
async fn load(
    request: &ApiRequest<'_>,
    kind: &Kind,
    identifier: Identifier,
) -> Result<Edited, MethodError> {
    load_or(request, kind, identifier, || unsupported("unknown objects")).await
}

/// [`load()`], with `missing()` the error of an object which doesn't
/// exist.
async fn load_or(
    request: &ApiRequest<'_>,
    kind: &Kind,
    identifier: Identifier,
    missing: impl FnOnce() -> MethodError,
) -> Result<Edited, MethodError> {
    let context = request.context;
    let database = &context.database;
    let (column, value) = match identifier {
        Identifier::Id(id) => ("id", id.to_string()),
        Identifier::Phid(phid) => ("phid", phid),
    };
    let icon = if kind.phid_type == DASHBOARD {
        "icon"
    } else {
        "NULL"
    };
    let sql = format!(
        "SELECT id, phid, name, {} AS state, {icon} AS icon, {} AS serialized, viewPolicy, \
         editPolicy FROM {} WHERE {column} = ?",
        kind.state,
        kind.serialized,
        database.table("dashboard", kind.table)
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(value)
        .fetch_optional(database.pool())
        .await?
        .ok_or_else(missing)?;
    let state = if kind.state == "isArchived" {
        json!(rows::flag(&row, "state")?)
    } else {
        json!(rows::text(&row, "state")?)
    };
    let found = Edited {
        id: rows::int(&row, "id")?,
        phid: Phid::new(rows::text(&row, "phid")?),
        name: rows::text(&row, "name")?,
        state,
        icon: rows::opt_text(&row, "icon")?,
        // Lisk decodes what it can, and keeps `null` otherwise.
        serialized: rows::json(&row, "serialized").unwrap_or(Value::Null),
        view_policy: rows::text(&row, "viewPolicy")?,
        edit_policy: rows::text(&row, "editPolicy")?,
    };
    let visible = storage::visible(
        database,
        &context.config,
        &request.viewer,
        vec![found],
        request.now,
    )
    .await
    .map_err(MethodError::internal)?;
    let found = visible
        .into_iter()
        .next()
        .ok_or_else(|| unsupported("objects the viewer can't see"))?;
    let can_edit = storage::can_edit(
        database,
        &context.config,
        &request.viewer,
        &found,
        request.now,
    )
    .await
    .map_err(MethodError::internal)?;
    if !can_edit {
        return Err(unsupported("objects the viewer can't edit"));
    }
    Ok(found)
}

/// The errors of the name transaction's `validateTransactions()`.
fn name_errors(kind: &Kind, name: &str) -> Vec<String> {
    // Dashboards say "name", panels and portals "title".
    let required = if kind.phid_type == DASHBOARD {
        "Dashboards must have a name.".to_owned()
    } else {
        format!("{}s must have a title.", kind.noun)
    };
    if name.is_empty() {
        vec![required]
    } else if name.len() > NAME_LENGTH {
        vec![format!(
            "{} names must not be longer than {NAME_LENGTH} characters.",
            kind.noun
        )]
    } else {
        Vec::new()
    }
}

/// The value of the column an edit sets.
enum ColumnValue {
    Text(String),
    Int(i64),
    /// The new value of the serialized column.
    Json(Value),
}

/// Whether two values are identical (`===`) once PHP decodes them: the
/// same keys and values, in the same order.
fn identical(left: &Value, right: &Value) -> bool {
    php::json_encode(&php::round_trip(left)) == php::json_encode(&php::round_trip(right))
}

/// `getRawLayoutConfig()` (or a panel's properties): the serialized
/// column as a PHP array, which a key is set on.
fn raw_map(serialized: &Value) -> Result<Map<String, Value>, MethodError> {
    match serialized {
        Value::Object(map) => Ok(map.clone()),
        Value::Array(list) if list.is_empty() => Ok(Map::new()),
        // Keys PHP numbers itself, to which a string key is added.
        Value::Array(_) => Err(unsupported("unusual serialized configurations")),
        // `is_array()` fails: PHP starts from an empty array.
        _ => Ok(Map::new()),
    }
}

/// `PhabricatorDashboardLayoutMode::getLayoutModeMap()`'s keys.
pub const LAYOUT_MODES: [&str; 4] = [
    "layout-mode-full",
    "layout-mode-half-and-half",
    "layout-mode-third-and-thirds",
    "layout-mode-thirds-and-third",
];

/// The serialized column of `object` with `key` set to `value`.
fn with_key(object: &Edited, key: &str, value: Value) -> Result<ColumnValue, MethodError> {
    let mut map = raw_map(&object.serialized)?;
    map.insert(key.to_owned(), value);
    Ok(ColumnValue::Json(Value::Object(map)))
}

/// `PhabricatorDashboardPanelsTransaction::validateTransactions()` of the
/// shape of a new panel list (the panels it adds are checked by
/// [`check_added_panels()`]): what it refuses is left to PHP.
fn check_panel_list(config: &Value, panels: &Value) -> Result<(), MethodError> {
    let Value::Array(specs) = panels else {
        return Err(unsupported("panel lists which are not lists"));
    };
    let columns: Vec<&'static str> = storage::panel_columns(config)
        .iter()
        .map(|column| column.key)
        .collect();
    let mut seen: Vec<&str> = Vec::new();
    for spec in specs {
        let Some(spec) = spec.as_object() else {
            return Err(unsupported("panel specifications which are not maps"));
        };
        let field = |key: &str| spec.get(key).and_then(Value::as_str);
        let (Some(key), Some(_), Some(column)) =
            (field("panelKey"), field("panelPHID"), field("columnKey"))
        else {
            return Err(unsupported("unusual panel specifications"));
        };
        if spec.len() != 3 || key.is_empty() || seen.contains(&key) {
            return Err(unsupported("unusual panel specifications"));
        }
        seen.push(key);
        if !columns.contains(&column) {
            return Err(unsupported("panels in unknown columns"));
        }
    }
    Ok(())
}

/// The transactions of `change` on `object`, each with the column it sets
/// and its value, in the order of PHP's fields.
#[expect(clippy::too_many_lines, reason = "one arm per change, in PHP's order")]
fn plan(
    kind: &Kind,
    object: &Edited,
    change: Change,
) -> Result<Vec<(Planned, &'static str, ColumnValue)>, MethodError> {
    let one = |planned, column, value| Ok(vec![(planned, column, value)]);
    match change {
        Change::Name(name) => {
            let name_type = kind
                .name_type
                .ok_or_else(|| unsupported("dashboard names"))?;
            let errors = name_errors(kind, &name);
            if !errors.is_empty() {
                return Err(edit::validation_error(&errors));
            }
            let planned =
                Planned::new(kind.phid_type, name_type, (json!(object.name), json!(name)));
            one(planned, "name", ColumnValue::Text(name))
        }
        Change::PanelArchived(archived) if kind.state == "isArchived" => {
            let planned = Planned::new(
                kind.phid_type,
                "dashpanel:archive",
                (object.state.clone(), json!(archived)),
            );
            one(planned, "isArchived", ColumnValue::Int(i64::from(archived)))
        }
        Change::DashboardStatus(status) if kind.phid_type == DASHBOARD => {
            let planned = Planned::new(
                kind.phid_type,
                "dashboard:status",
                (object.state.clone(), json!(status)),
            );
            one(planned, "status", ColumnValue::Text(status.to_owned()))
        }
        Change::Dashboard {
            name,
            icon,
            layout,
            policies,
            ..
        } if kind.phid_type == DASHBOARD => {
            let errors = name_errors(kind, &name);
            if !errors.is_empty() {
                return Err(edit::validation_error(&errors));
            }
            let old_layout = raw_map(&object.serialized)?
                .get("layoutMode")
                .cloned()
                .unwrap_or(Value::Null);
            if old_layout != json!(layout) && !LAYOUT_MODES.contains(&layout.as_str()) {
                return Err(unsupported("unknown layout modes"));
            }
            let old_icon = object.icon.clone().unwrap_or_default();
            Ok([
                (
                    Planned::new(
                        kind.phid_type,
                        "dashboard:name",
                        (json!(object.name), json!(name)),
                    ),
                    "name",
                    ColumnValue::Text(name),
                ),
                (
                    Planned::new(
                        kind.phid_type,
                        "dashboard:icon",
                        (json!(old_icon), json!(icon)),
                    ),
                    "icon",
                    ColumnValue::Text(icon),
                ),
                (
                    Planned::new(
                        kind.phid_type,
                        "dashboard:layoutmode",
                        (php::round_trip(&old_layout), json!(layout)),
                    ),
                    kind.serialized,
                    with_key(object, "layoutMode", json!(layout))?,
                ),
            ]
            .into_iter()
            .chain(policy_transactions(kind, object, policies))
            .collect())
        }
        Change::Panel {
            name,
            text,
            query,
            policies,
        } if kind.phid_type == PANEL => {
            let mut errors = name_errors(kind, &name);
            let mut properties = raw_map(&object.serialized)?;
            if let Some(query) = &query {
                errors.extend(query.errors(&properties));
            }
            if !errors.is_empty() {
                return Err(edit::validation_error(&errors));
            }
            let mut planned = vec![(
                Planned::new(
                    kind.phid_type,
                    "dashpanel:name",
                    (json!(object.name), json!(name)),
                ),
                "name",
                ColumnValue::Text(name),
            )];
            if let Some(text) = text {
                let old = raw_map(&object.serialized)?
                    .get("text")
                    .cloned()
                    .unwrap_or(Value::Null);
                let new = json!(text);
                let mut xaction = Planned::new(
                    kind.phid_type,
                    "text.text",
                    (php::round_trip(&old), new.clone()),
                );
                if text.is_some() {
                    remarkup_metadata(&mut xaction);
                } else {
                    // Without `text_metadata`, the control's metadata is
                    // null.
                    xaction
                        .metadata
                        .insert("remarkup.control".to_owned(), Value::Null);
                }
                planned.push((xaction, kind.serialized, with_key(object, "text", new)?));
            }
            if let Some(query) = query {
                // Each property transaction sets its key on the panel's
                // properties, which the last one saves.
                for (xaction_type, key, value) in [
                    ("query.application", "class", json!(query.class)),
                    ("search.query", "key", json!(query.key)),
                    ("search.limit", "limit", query.limit_value()),
                ] {
                    let old = properties.get(key).cloned().unwrap_or(Value::Null);
                    if identical(&old, &value) {
                        continue;
                    }
                    properties.insert(key.to_owned(), value.clone());
                    planned.push((
                        Planned::new(kind.phid_type, xaction_type, (php::round_trip(&old), value)),
                        kind.serialized,
                        ColumnValue::Json(Value::Object(properties.clone())),
                    ));
                }
            }
            planned.extend(policy_transactions(kind, object, policies));
            Ok(planned)
        }
        Change::Portal { name, policies, .. } if kind.phid_type == PORTAL => {
            let errors = name_errors(kind, &name);
            if !errors.is_empty() {
                return Err(edit::validation_error(&errors));
            }
            let mut planned = vec![(
                Planned::new(kind.phid_type, "name", (json!(object.name), json!(name))),
                "name",
                ColumnValue::Text(name),
            )];
            planned.extend(policy_transactions(kind, object, policies));
            Ok(planned)
        }
        Change::DashboardPanels(panels) if kind.phid_type == DASHBOARD => {
            check_panel_list(&object.serialized, &panels)?;
            let old = raw_map(&object.serialized)?
                .get("panels")
                .cloned()
                .unwrap_or(Value::Null);
            let value = with_key(object, "panels", panels.clone())?;
            let values = (php::round_trip(&old), php::round_trip(&panels));
            let planned = Planned::new(kind.phid_type, "panels", values);
            one(planned, kind.serialized, value)
        }
        Change::PanelText(text) if kind.phid_type == PANEL => {
            let old = raw_map(&object.serialized)?
                .get("text")
                .cloned()
                .unwrap_or(Value::Null);
            let value = with_key(object, "text", json!(text))?;
            let values = (php::round_trip(&old), json!(text));
            let planned = Planned::new(kind.phid_type, "text.text", values);
            one(planned, kind.serialized, value)
        }
        Change::PanelTabs(config) if kind.phid_type == PANEL => {
            let old = raw_map(&object.serialized)?
                .get("config")
                .cloned()
                .unwrap_or(Value::Null);
            let value = with_key(object, "config", config.clone())?;
            let values = (php::round_trip(&old), php::round_trip(&config));
            let planned = Planned::new(kind.phid_type, "tabs.tabs", values);
            one(planned, kind.serialized, value)
        }
        _ => Err(unsupported("transactions not ported")),
    }
}

/// `validateTransactions()` of the panels a panel list adds: each must be
/// a panel the actor sees.
async fn check_added_panels(
    request: &ApiRequest<'_>,
    object: &Edited,
    panels: &Value,
) -> Result<(), MethodError> {
    let old: Vec<Phid> = storage::panel_columns(&object.serialized)
        .into_iter()
        .flat_map(|column| column.panels)
        .map(|panel| panel.panel_phid)
        .collect();
    let mut added: Vec<Phid> = Vec::new();
    for spec in panels.as_array().into_iter().flatten() {
        if let Some(phid) = spec.get("panelPHID").and_then(Value::as_str) {
            let phid = Phid::new(phid);
            if !old.contains(&phid) && !added.contains(&phid) {
                added.push(phid);
            }
        }
    }
    if added.is_empty() {
        return Ok(());
    }
    let context = request.context;
    let found = storage::load_panels(&context.database, &added).await?;
    let visible = storage::visible(
        &context.database,
        &context.config,
        &request.viewer,
        found,
        request.now,
    )
    .await
    .map_err(MethodError::internal)?;
    if visible.len() == added.len() {
        Ok(())
    } else {
        // PHP's validation error.
        Err(unsupported("panels the actor can't see"))
    }
}

/// Applies `change` to the object of `target` which `identifier` names,
/// as its editor does, with the content source `source`
/// (`phab_db::editor::CONDUIT_SOURCE` or `WEB_SOURCE`); the answer is
/// `buildConduitResponse()`'s.
///
/// # Errors
///
/// [`MethodError::Unsupported`], before anything is written, for what
/// is left to PHP (objects the viewer can't see or edit, panels archived
/// or activated again), and PHP's validation errors.
pub async fn apply(
    request: &ApiRequest<'_>,
    target: Target,
    identifier: Identifier,
    change: Change,
    source: &'static str,
) -> Result<Value, MethodError> {
    let kind = target.kind();
    edit::require_writes(request)?;
    let actor = edit::actor(request)?;
    let object = load(request, kind, identifier).await?;
    match &change {
        Change::DashboardPanels(panels) => check_added_panels(request, &object, panels).await?,
        Change::Dashboard { policies, .. }
        | Change::Panel { policies, .. }
        | Change::Portal { policies, .. } => {
            check_policies(request, &object, policies)?;
            check_scrambled_files(request, &object, policies).await?;
        }
        _ => {}
    }
    write(request, (kind, object), change, (actor, source)).await
}

/// Whether `panels` would be written as the dashboard `identifier`'s
/// panel list by [`apply()`], but for the panels it adds (which must be
/// panels the actor sees): a check before a write which a panel list
/// follows, like a new panel's.
///
/// # Errors
///
/// [`MethodError::Unsupported`] for what [`apply()`] leaves to PHP.
pub async fn check_panels(
    request: &ApiRequest<'_>,
    identifier: Identifier,
    panels: &Value,
) -> Result<(), MethodError> {
    let object = load(request, &DASHBOARDS, identifier).await?;
    check_panel_list(&object.serialized, panels)?;
    raw_map(&object.serialized)?;
    Ok(())
}

/// What a new panel holds, by type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewPanelType {
    /// A text panel and its text (`text.text`).
    Text(String),
    /// A tab panel, without tabs.
    Tabs,
    /// A query panel and its fields.
    Query(QueryFields),
}

impl NewPanelType {
    /// `getPanelTypeKey()`.
    fn key(&self) -> &'static str {
        match self {
            Self::Text(_) => "text",
            Self::Tabs => "tabs",
            Self::Query(_) => "query",
        }
    }
}

/// An object the create forms of the edit engines make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewObject {
    /// `PhabricatorDashboard::initializeNewDashboard()` and the dashboard
    /// edit form's fields.
    Dashboard {
        /// `dashboard:name`.
        name: String,
        /// `dashboard:icon`.
        icon: String,
        /// `dashboard:layoutmode`.
        layout: String,
        /// `core:view-policy` and `core:edit-policy`.
        policies: Policies,
        /// The tags (`projectPHIDs`), PHIDs of the project type.
        tags: Vec<String>,
    },
    /// `PhabricatorDashboardPanel::initializeNewPanel()` of a type and the
    /// panel edit form's fields.
    Panel {
        /// `dashpanel:name`.
        name: String,
        /// The panel type, and its fields.
        panel_type: NewPanelType,
        /// `core:view-policy` and `core:edit-policy`.
        policies: Policies,
    },
    /// `PhabricatorDashboardPortal::initializeNewPortal()` (the most open
    /// view policy, editable by all users) and the portal edit form's
    /// fields.
    Portal {
        /// `name`.
        name: String,
        /// `core:view-policy` and `core:edit-policy`.
        policies: Policies,
        /// The tags (`projectPHIDs`), PHIDs of the project type.
        tags: Vec<String>,
    },
}

/// A creation transaction: `core.default` when the field's value is the
/// one the form started with, then `core.create`, as the edit engine and
/// the editor set them.
fn created(mut planned: Planned, is_default: bool) -> Planned {
    if is_default {
        planned
            .metadata
            .insert("core.default".to_owned(), json!(true));
    }
    planned
        .metadata
        .insert("core.create".to_owned(), json!(true));
    planned
}

/// The validation errors of the fields of `new` before its policies':
/// the name's, then a query panel's.
pub fn field_errors(new: &NewObject) -> Vec<String> {
    let (kind, name) = match new {
        NewObject::Dashboard { name, .. } => (&DASHBOARDS, name),
        NewObject::Panel { name, .. } => (&PANELS, name),
        NewObject::Portal { name, .. } => (&PORTALS, name),
    };
    let mut errors = name_errors(kind, name);
    if let NewObject::Panel {
        panel_type: NewPanelType::Query(query),
        ..
    } = new
    {
        errors.extend(query.errors(&Map::new()));
    }
    errors
}

/// Creates `new` as `PhabricatorEditEngine::buildEditResponse()` does on
/// a create form's post: the object's row, its `core:create` transaction
/// and the transactions of the fields with an effect (each marked
/// `core.create`, and `core.default` when the field kept the form's
/// initial value), saved by the object's editor with the content source
/// `source`, and the publish task. Returns the new object's ID and PHID.
///
/// # Errors
///
/// [`MethodError::Unsupported`], before anything is written, for what is
/// left to PHP (policies Rust doesn't set, texts with references, unknown
/// layout modes), and PHP's validation errors.
#[expect(
    clippy::too_many_lines,
    reason = "the transactions of each object type, in order"
)]
pub async fn create(
    request: &ApiRequest<'_>,
    new: NewObject,
    source: &'static str,
) -> Result<(i64, Phid), MethodError> {
    edit::require_writes(request)?;
    let actor = edit::actor(request)?;
    let most_open = if request.context.config.allow_public() {
        "public"
    } else {
        "users"
    };
    let (kind, name, policies) = match &new {
        NewObject::Dashboard { name, policies, .. } => (&DASHBOARDS, name, policies),
        NewObject::Panel { name, policies, .. } => (&PANELS, name, policies),
        NewObject::Portal { name, policies, .. } => (&PORTALS, name, policies),
    };
    // The edit policy the form starts with: the actor's for dashboards
    // and panels, all users for portals.
    let default_edit = match &new {
        NewObject::Portal { .. } => "users".to_owned(),
        _ => actor.clone(),
    };
    let errors = field_errors(&new);
    if !errors.is_empty() {
        return Err(edit::validation_error(&errors));
    }
    if !policies.sets_view(&request.viewer) || !policies.sets_edit(&request.viewer) {
        return Err(unsupported("policies Rust doesn't set"));
    }
    let policy_transactions = |phid_type| {
        [
            created(
                Planned::new(
                    phid_type,
                    "core:view-policy",
                    (Value::Null, json!(policies.view)),
                ),
                policies.view == most_open,
            ),
            created(
                Planned::new(
                    phid_type,
                    "core:edit-policy",
                    (Value::Null, json!(policies.edit)),
                ),
                policies.edit == default_edit,
            ),
        ]
    };
    let create = |phid_type| {
        created(
            Planned::new(phid_type, "core:create", (Value::Null, Value::Null)),
            false,
        )
    };
    let named = |phid_type, name_type| {
        created(
            Planned::new(phid_type, name_type, (json!(""), json!(name))),
            false,
        )
    };

    let database = &request.context.database;
    let phid = Phid::generate(kind.phid_type, None);
    let now = request.now;
    let table = database.table("dashboard", kind.table);
    let insert_sql = match &new {
        NewObject::Dashboard { .. } => format!(
            "INSERT INTO {table} (phid, name, layoutConfig, viewPolicy, editPolicy, \
             dateCreated, dateModified, status, authorPHID, icon) \
             VALUES (?, ?, ?, ?, ?, ?, ?, 'active', ?, ?)"
        ),
        NewObject::Panel { .. } => format!(
            "INSERT INTO {table} (phid, name, panelType, viewPolicy, editPolicy, \
             isArchived, properties, dateCreated, dateModified, authorPHID) \
             VALUES (?, ?, ?, ?, ?, 0, ?, ?, ?, ?)"
        ),
        NewObject::Portal { .. } => format!(
            "INSERT INTO {table} (phid, name, viewPolicy, editPolicy, status, properties, \
             dateCreated, dateModified) VALUES (?, ?, ?, ?, 'active', '[]', ?, ?)"
        ),
    };
    let (transactions, insert) = match &new {
        NewObject::Dashboard { icon, layout, .. } => {
            if !LAYOUT_MODES.contains(&layout.as_str()) {
                return Err(unsupported("unknown layout modes"));
            }
            let mut transactions = vec![create(DASHBOARD), named(DASHBOARD, "dashboard:name")];
            // `initializeNewDashboard()`'s icon: the same icon has no
            // effect.
            if icon != "fa-dashboard" {
                transactions.push(created(
                    Planned::new(
                        DASHBOARD,
                        "dashboard:icon",
                        (json!("fa-dashboard"), json!(icon)),
                    ),
                    false,
                ));
            }
            transactions.push(created(
                Planned::new(
                    DASHBOARD,
                    "dashboard:layoutmode",
                    (Value::Null, json!(layout)),
                ),
                false,
            ));
            transactions.extend(policy_transactions(DASHBOARD));
            let layout_config = php::json_encode(&json!({ "layoutMode": layout }));
            let insert = phab_db::sqlx::query(&insert_sql)
                .bind(phid.as_str().to_owned())
                .bind(name.clone())
                .bind(layout_config)
                .bind(policies.view.clone())
                .bind(policies.edit.clone())
                .bind(now)
                .bind(now)
                .bind(actor.clone())
                .bind(icon.clone());
            (transactions, insert)
        }
        NewObject::Panel { panel_type, .. } => {
            let mut transactions = vec![create(PANEL), named(PANEL, "dashpanel:name")];
            let properties = match panel_type {
                NewPanelType::Text(text) => {
                    let mut xaction = Planned::new(PANEL, "text.text", (Value::Null, json!(text)));
                    remarkup_metadata(&mut xaction);
                    // The form starts with an empty text.
                    transactions.push(created(xaction, text.is_empty()));
                    json!({ "text": text })
                }
                NewPanelType::Tabs => json!([]),
                NewPanelType::Query(query) => {
                    let mut properties = Map::new();
                    // The form starts with an empty engine and query, and
                    // no limit; a limit of 0 has no effect.
                    for (xaction_type, key, value, is_default) in [
                        ("query.application", "class", json!(query.class), false),
                        (
                            "search.query",
                            "key",
                            json!(query.key),
                            query.key.is_empty(),
                        ),
                        ("search.limit", "limit", query.limit_value(), false),
                    ] {
                        if value.is_null() {
                            continue;
                        }
                        properties.insert(key.to_owned(), value.clone());
                        transactions.push(created(
                            Planned::new(PANEL, xaction_type, (Value::Null, value)),
                            is_default,
                        ));
                    }
                    Value::Object(properties)
                }
            };
            transactions.extend(policy_transactions(PANEL));
            let insert = phab_db::sqlx::query(&insert_sql)
                .bind(phid.as_str().to_owned())
                .bind(name.clone())
                .bind(panel_type.key())
                .bind(policies.view.clone())
                .bind(policies.edit.clone())
                .bind(php::json_encode(&properties))
                .bind(now)
                .bind(now)
                .bind(actor.clone());
            (transactions, insert)
        }
        NewObject::Portal { .. } => {
            let mut transactions = vec![create(PORTAL), named(PORTAL, "name")];
            transactions.extend(policy_transactions(PORTAL));
            let insert = phab_db::sqlx::query(&insert_sql)
                .bind(phid.as_str().to_owned())
                .bind(name.clone())
                .bind(policies.view.clone())
                .bind(policies.edit.clone())
                .bind(now)
                .bind(now);
            (transactions, insert)
        }
    };

    let mut transactions = transactions;
    let tags = match &new {
        NewObject::Dashboard { tags, .. } | NewObject::Portal { tags, .. } => TagChange {
            added: tags.clone(),
            removed: Vec::new(),
        },
        NewObject::Panel { .. } => TagChange::default(),
    };
    let tagged = plan_tags(request, (None, kind.phid_type), &tags).await?;
    transactions.extend(
        tagged
            .iter()
            .cloned()
            .map(|planned| created(planned, false)),
    );
    let texts: Vec<&str> = match &new {
        NewObject::Panel {
            panel_type: NewPanelType::Text(text),
            ..
        } => vec![text.as_str()],
        _ => Vec::new(),
    };
    let mentions = plan_mentions(
        request,
        (phid.as_str(), kind.phid_type),
        (&actor, source),
        &texts,
    )
    .await?
    .map(|(mentions, planned)| {
        // `applyTransactions()` marks every transaction of a new object.
        transactions.push(created(planned, false));
        mentions
    });
    let files = plan_files(request, None, &texts).await?;
    transactions.extend(
        files
            .as_ref()
            .map(|edit| created(edit.planned(kind.phid_type), false)),
    );
    let mut publication = Publication::new(
        database,
        actor.clone(),
        phid.as_str().to_owned(),
        transactions,
    )
    .await?;
    publication.content_source = source;
    publication.is_new_object = true;
    let mut transaction = database.pool().begin().await?;
    let inserted = insert.execute(&mut *transaction).await?;
    let id = i64::try_from(inserted.last_insert_id()).map_err(MethodError::internal)?;
    let transactions = database.table("dashboard", kind.transactions);
    publication
        .write_transactions(&mut transaction, &transactions, now)
        .await?;
    if tagged.is_some() {
        let types = (phid.as_str(), TAG_EDGE.0, TAG_EDGE.1);
        let lists = (tags.removed.as_slice(), tags.added.as_slice());
        phab_db::editor::save_edges(&mut transaction, database, types, lists, now).await?;
    }
    if let Some(mentions) = &mentions {
        mentions
            .write_edges(request, phid.as_str(), &mut transaction)
            .await?;
    }
    if let Some(files) = &files {
        let attacher = publication.actor.as_str();
        files
            .write(&mut transaction, database, (phid.as_str(), attacher), now)
            .await?;
    }
    publication
        .schedule(&mut transaction, database, now)
        .await?;
    transaction.commit().await?;
    write_mentions(request, mentions.as_ref(), &publication).await?;
    Ok((id, phid))
}

/// The classes of `PhabricatorApplicationSearchEngine::getAllEngines()`
/// (every concrete search engine of `src/` and `moz-extensions/src/`),
/// which `query.application` takes.
const SEARCH_ENGINES: [&str; 51] = [
    "AlmanacBindingSearchEngine",
    "AlmanacDeviceSearchEngine",
    "AlmanacInterfaceSearchEngine",
    "AlmanacNamespaceSearchEngine",
    "AlmanacNetworkSearchEngine",
    "AlmanacServiceSearchEngine",
    "DifferentialChangesetSearchEngine",
    "DifferentialDiffSearchEngine",
    "DifferentialRevisionSearchEngine",
    "DiffusionInternalCommitSearchEngine",
    "DiffusionRepositoryIdentitySearchEngine",
    "DiffusionSyncLogSearchEngine",
    "HarbormasterArtifactSearchEngine",
    "HarbormasterBuildableSearchEngine",
    "HarbormasterBuildLogSearchEngine",
    "HarbormasterBuildPlanSearchEngine",
    "HarbormasterBuildSearchEngine",
    "HarbormasterBuildStepSearchEngine",
    "HarbormasterBuildTargetSearchEngine",
    "HeraldRuleSearchEngine",
    "HeraldTranscriptSearchEngine",
    "HeraldWebhookSearchEngine",
    "PhabricatorAppSearchEngine",
    "PhabricatorAuthInviteSearchEngine",
    "PhabricatorAuthSSHKeySearchEngine",
    "PhabricatorCalendarEventSearchEngine",
    "PhabricatorCalendarExportSearchEngine",
    "PhabricatorCalendarImportLogSearchEngine",
    "PhabricatorCalendarImportSearchEngine",
    "PhabricatorCommitSearchEngine",
    "PhabricatorConduitLogSearchEngine",
    "PhabricatorConduitSearchEngine",
    "PhabricatorDashboardPanelSearchEngine",
    "PhabricatorDashboardPortalSearchEngine",
    "PhabricatorDashboardSearchEngine",
    "PhabricatorEditEngineConfigurationSearchEngine",
    "PhabricatorEditEngineSearchEngine",
    "PhabricatorFeedSearchEngine",
    "PhabricatorFeedTransactionSearchEngine",
    "PhabricatorFileSearchEngine",
    "PhabricatorFlagSearchEngine",
    "PhabricatorMetaMTAMailSearchEngine",
    "PhabricatorNotificationSearchEngine",
    "PhabricatorPeopleLogSearchEngine",
    "PhabricatorPeopleSearchEngine",
    "PhabricatorProjectSearchEngine",
    "PhabricatorRepositorySearchEngine",
    "PhabricatorSearchApplicationSearchEngine",
    "PhabricatorSpacesNamespaceSearchEngine",
    "PhabricatorUserPreferencesSearchEngine",
    "PhabricatorWorkerBulkJobSearchEngine",
];

/// Creates a query panel and adds it to the first column of a dashboard
/// as `PhabricatorDashboardQueryPanelInstallController` does: a panel of
/// `initializeNewPanel()` (the most open view policy, editable by the
/// actor) with its `query.application`, `search.query` and
/// `dashpanel:name` transactions, then the dashboard's `panels`
/// transaction (`newPanelRef()` with the key `panel_key`), each with its
/// editor and the content source `source`. Everything is checked before
/// the panel is written. Returns the panel's ID.
///
/// # Errors
///
/// [`MethodError::Unsupported`], before anything is written, for what is
/// left to PHP: dashboards the actor can't see or edit, and what
/// [`apply()`] leaves to PHP; PHP's validation errors (an unknown search
/// engine, a name too long), then the no-effect error of an empty query
/// (`Transactions have no effect:`).
pub async fn install_query_panel(
    request: &ApiRequest<'_>,
    (engine, query, name): (&str, &str, &str),
    (dashboard, panels): (&Phid, &(dyn Fn(&str) -> Value + Sync)),
    source: &'static str,
) -> Result<i64, MethodError> {
    edit::require_writes(request)?;
    let actor = edit::actor(request)?;
    // `validateTransactions()`: the name's errors come before the
    // engine's; then `filterTransactions()`, which refuses an empty query.
    let mut errors = name_errors(&PANELS, name);
    if !SEARCH_ENGINES.contains(&engine) {
        errors.push(format!(
            "Application search engine class \"{engine}\" is unknown. Query panels must use \
             a known search engine class."
        ));
    }
    if !errors.is_empty() {
        return Err(edit::validation_error(&errors));
    }
    if query.is_empty() {
        return Err(phab_conduit::pager::core_error(
            "Transactions have no effect:\n  - Transaction (of type \"search.query\") has no \
             effect."
                .to_owned(),
        ));
    }
    let target = Identifier::Phid(dashboard.as_str().to_owned());
    check_panels(request, target.clone(), &panels("PHID-DSHP-new")).await?;

    let database = &request.context.database;
    let phid = Phid::generate(PANEL, None);
    let transactions = vec![
        Planned::new(PANEL, "query.application", (Value::Null, json!(engine))),
        Planned::new(PANEL, "search.query", (Value::Null, json!(query))),
        Planned::new(PANEL, "dashpanel:name", (json!(""), json!(name))),
    ];
    let view_policy = if request.context.config.allow_public() {
        "public"
    } else {
        "users"
    };
    let mut publication = Publication::new(
        database,
        actor.clone(),
        phid.as_str().to_owned(),
        transactions,
    )
    .await?;
    publication.content_source = source;
    publication.is_new_object = true;
    let now = request.now;
    let table = database.table("dashboard", PANELS.table);
    let mut transaction = database.pool().begin().await?;
    let inserted = phab_db::sqlx::query(&format!(
        "INSERT INTO {table} (phid, name, panelType, viewPolicy, editPolicy, isArchived, \
         properties, dateCreated, dateModified, authorPHID) \
         VALUES (?, ?, 'query', ?, ?, 0, ?, ?, ?, ?)"
    ))
    .bind(phid.as_str())
    .bind(name)
    .bind(view_policy)
    .bind(&actor)
    .bind(php::json_encode(&json!({ "class": engine, "key": query })))
    .bind(now)
    .bind(now)
    .bind(&actor)
    .execute(&mut *transaction)
    .await?;
    let id = i64::try_from(inserted.last_insert_id()).map_err(MethodError::internal)?;
    let transactions = database.table("dashboard", PANELS.transactions);
    publication
        .write_transactions(&mut transaction, &transactions, now)
        .await?;
    publication
        .schedule(&mut transaction, database, now)
        .await?;
    transaction.commit().await?;
    apply(
        request,
        Target::Dashboard,
        target,
        Change::DashboardPanels(panels(phid.as_str())),
        source,
    )
    .await?;
    Ok(id)
}

/// Saves the row as Lisk does, every column: the serialized one is encoded
/// again.
async fn update_row(
    connection: &mut phab_db::sqlx::MySqlConnection,
    (kind, table, id): (&Kind, &str, i64),
    mut sets: Vec<(&'static str, ColumnValue)>,
    now: i64,
) -> Result<(), MethodError> {
    if !sets.iter().any(|(column, _)| *column == kind.serialized) {
        let serialized = phab_db::sqlx::query(&format!(
            "SELECT {} AS serialized FROM {table} WHERE id = ? FOR UPDATE",
            kind.serialized
        ))
        .bind(id)
        .fetch_one(&mut *connection)
        .await?;
        sets.push((
            kind.serialized,
            ColumnValue::Json(rows::json(&serialized, "serialized")?),
        ));
    }
    let assignments: Vec<String> = sets
        .iter()
        .map(|(column, _)| format!("{column} = ?"))
        .collect();
    let update = format!(
        "UPDATE {table} SET {}, dateModified = ? WHERE id = ?",
        assignments.join(", ")
    );
    let mut query = phab_db::sqlx::query(&update);
    for (_, value) in sets {
        query = match value {
            ColumnValue::Text(text) => query.bind(text),
            ColumnValue::Int(number) => query.bind(number),
            ColumnValue::Json(value) => query.bind(php::json_encode(&php::round_trip(&value))),
        };
    }
    query.bind(now).bind(id).execute(&mut *connection).await?;
    Ok(())
}

/// The text a panel edit sets, whose remarkup changes are expanded before
/// the transactions without effect are dropped.
fn panel_text(kind: &Kind, change: &Change) -> Option<String> {
    let text = match change {
        Change::Panel {
            text: Some(Some(text)),
            ..
        }
        | Change::PanelText(text)
            if kind.phid_type == PANEL =>
        {
            text
        }
        _ => return None,
    };
    Some(text.clone())
}

/// Writes `change` on `object`: its transactions with an effect, as
/// `setContinueOnNoEffect()` keeps them, and the object even when none
/// is left.
async fn write(
    request: &ApiRequest<'_>,
    (kind, object): (&Kind, Edited),
    change: Change,
    (actor, source): (String, &'static str),
) -> Result<Value, MethodError> {
    // `PhabricatorDashboardPanelArchiveController`'s editor doesn't
    // continue on no effect: PHP raises its exception.
    let continues = !matches!(change, Change::PanelArchived(_));
    let text = panel_text(kind, &change);
    let tags = match &change {
        Change::Dashboard { tags, .. } | Change::Portal { tags, .. } => tags.clone(),
        _ => TagChange::default(),
    };
    let planned: Vec<_> = plan(kind, &object, change)?
        .into_iter()
        .filter(|(planned, ..)| !identical(&planned.old, &planned.new))
        .collect();
    // An edit of nothing with an effect is saved all the same (the row,
    // its `dateModified`, and the publish task, which indexes the object).
    if planned.is_empty() && !continues {
        return Err(unsupported("edits without effect"));
    }

    let database = &request.context.database;
    let mut sets: Vec<(&'static str, ColumnValue)> = Vec::new();
    let mut transactions = Vec::new();
    for (planned, column, value) in planned {
        sets.retain(|(known, _)| *known != column);
        sets.push((column, value));
        transactions.push(planned);
    }
    let object_phid = object.phid.as_str().to_owned();
    let tagged = plan_tags(request, (Some(&object_phid), kind.phid_type), &tags).await?;
    transactions.extend(tagged.iter().cloned());
    let texts: Vec<&str> = text.as_deref().into_iter().collect();
    let mentions = plan_mentions(
        request,
        (&object_phid, kind.phid_type),
        (&actor, source),
        &texts,
    )
    .await?
    .map(|(mentions, planned)| {
        transactions.push(planned);
        mentions
    });
    let files = plan_files(request, Some(&object_phid), &texts).await?;
    transactions.extend(files.as_ref().map(|edit| edit.planned(kind.phid_type)));
    let mut publication = Publication::new(
        database,
        actor,
        object.phid.as_str().to_owned(),
        transactions,
    )
    .await?;
    publication.content_source = source;
    let now = request.now;
    let table = database.table("dashboard", kind.table);
    let mut transaction = database.pool().begin().await?;
    update_row(&mut transaction, (kind, &table, object.id), sets, now).await?;
    let transactions = database.table("dashboard", kind.transactions);
    publication
        .write_transactions(&mut transaction, &transactions, now)
        .await?;
    if tagged.is_some() {
        let types = (object_phid.as_str(), TAG_EDGE.0, TAG_EDGE.1);
        let lists = (tags.removed.as_slice(), tags.added.as_slice());
        phab_db::editor::save_edges(&mut transaction, database, types, lists, now).await?;
    }
    if let Some(mentions) = &mentions {
        mentions
            .write_edges(request, &object_phid, &mut transaction)
            .await?;
    }
    if let Some(files) = &files {
        let attacher = publication.actor.as_str();
        files
            .write(&mut transaction, database, (&object_phid, attacher), now)
            .await?;
    }
    publication
        .schedule(&mut transaction, database, now)
        .await?;
    transaction.commit().await?;
    write_mentions(request, mentions.as_ref(), &publication).await?;
    Ok(publication.response(object.id))
}

/// Renames a panel or a portal.
async fn rename(request: &ApiRequest<'_>, target: Target) -> Result<Value, MethodError> {
    let raw = edit::raw_transactions(request)?;
    let Some(identifier) = edit::identifier(request)? else {
        return Err(unsupported("creating panels and portals"));
    };
    edit::require_writes(request)?;
    let actor = edit::actor(request)?;
    let kind = target.kind();
    // `newObjectFromIdentifier()`'s exception quotes the identifier.
    let missing = || edit::missing_object(request, &identifier);
    let object = load_or(request, kind, identifier.clone(), missing).await?;
    let change = match raw.as_slice() {
        // A text panel's `text` field (`PhabricatorDashboardTextPanelType`);
        // other panels have no such type.
        [xaction] if xaction.kind == "text" && target == Target::Panel => {
            match panel_type(request, object.id).await?.as_str() {
                "text" => {}
                // The fields of `PhabricatorDashboardQueryPanelType`.
                "query" => {
                    edit::check_types(&raw, &["name", "class", "key", "limit", "view", "edit"])?;
                    return Err(unsupported("transactions not ported"));
                }
                _ => return Err(unsupported("transactions not ported")),
            }
            let text = xaction
                .value
                .as_str()
                .ok_or_else(|| unsupported("texts which are not strings"))?;
            Change::PanelText(text.to_owned())
        }
        _ => Change::Name(name(&raw)?),
    };
    let source = phab_db::editor::CONDUIT_SOURCE;
    write(request, (kind, object), change, (actor, source)).await
}

/// The type of the panel `id`.
async fn panel_type(request: &ApiRequest<'_>, id: i64) -> Result<String, MethodError> {
    let database = &request.context.database;
    let sql = format!(
        "SELECT panelType FROM {} WHERE id = ?",
        database.table("dashboard", "dashboard_panel")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(id)
        .fetch_one(database.pool())
        .await?;
    Ok(rows::text(&row, "panelType")?)
}

/// `dashboard.panel.edit`.
pub struct PanelEdit;

impl Method for PanelEdit {
    fn name(&self) -> &'static str {
        "dashboard.panel.edit"
    }

    fn params(&self) -> &'static [&'static str] {
        &["transactions", "objectIdentifier"]
    }

    fn application(&self) -> Option<Application> {
        Some(crate::APPLICATION)
    }

    fn execute<'a>(&'a self, request: &'a ApiRequest<'a>) -> MethodFuture<'a> {
        Box::pin(rename(request, Target::Panel))
    }
}

/// `portal.edit`.
pub struct PortalEdit;

impl Method for PortalEdit {
    fn name(&self) -> &'static str {
        "portal.edit"
    }

    fn params(&self) -> &'static [&'static str] {
        &["transactions", "objectIdentifier"]
    }

    fn application(&self) -> Option<Application> {
        Some(crate::APPLICATION)
    }

    fn execute<'a>(&'a self, request: &'a ApiRequest<'a>) -> MethodFuture<'a> {
        Box::pin(rename(request, Target::Portal))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_names_like_php() {
        assert_eq!(name_errors(&PANELS, ""), ["Panels must have a title."]);
        assert_eq!(
            name_errors(&PORTALS, &"x".repeat(256)),
            ["Portal names must not be longer than 255 characters."]
        );
        assert_eq!(name_errors(&PORTALS, &"x".repeat(255)).len(), 0);
    }
}
