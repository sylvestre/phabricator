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
//! matters.
//!
//! Ported edit types: `name`. Left to PHP: creating panels and portals,
//! the other types (policies, projects, the fields of panel types), panels
//! and portals the viewer can't see or edit (PHP raises policy
//! exceptions), and edits without effect.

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
    /// The fields of the dashboard edit form which Rust writes: the name,
    /// the icon and the layout mode, each a transaction when it changes.
    Dashboard {
        /// `dashboard:name`.
        name: String,
        /// `dashboard:icon`.
        icon: String,
        /// `dashboard:layoutmode`.
        layout: String,
    },
    /// Sets the panels of a dashboard (`panels`): the list of panel
    /// specifications `PhabricatorDashboardPanelRefList::toDictionary()`
    /// makes.
    DashboardPanels(Value),
    /// Sets the tabs of a tab panel (`tabs.tabs`), encoded as PHP encodes
    /// the array.
    PanelTabs(Value),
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
/// controllers query with both).
async fn load(
    request: &ApiRequest<'_>,
    kind: &Kind,
    identifier: Identifier,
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
        .ok_or_else(|| unsupported("unknown objects"))?;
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
        Change::Dashboard { name, icon, layout } if kind.phid_type == DASHBOARD => {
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
            Ok(vec![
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
            ])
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
/// is left to PHP (objects the viewer can't see or edit, edits without
/// effect), and PHP's validation errors.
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
    if let Change::DashboardPanels(panels) = &change {
        check_added_panels(request, &object, panels).await?;
    }
    write(request, (kind, object), change, (actor, source)).await
}

/// Writes `change` on `object`: its transactions with an effect, as
/// `setContinueOnNoEffect()` keeps them.
async fn write(
    request: &ApiRequest<'_>,
    (kind, object): (&Kind, Edited),
    change: Change,
    (actor, source): (String, &'static str),
) -> Result<Value, MethodError> {
    let planned: Vec<_> = plan(kind, &object, change)?
        .into_iter()
        .filter(|(planned, ..)| !identical(&planned.old, &planned.new))
        .collect();
    if planned.is_empty() {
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
    // Lisk saves every column: the serialized one is encoded again.
    if !sets.iter().any(|(column, _)| *column == kind.serialized) {
        let serialized = phab_db::sqlx::query(&format!(
            "SELECT {} AS serialized FROM {table} WHERE id = ? FOR UPDATE",
            kind.serialized
        ))
        .bind(object.id)
        .fetch_one(&mut *transaction)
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
    query
        .bind(now)
        .bind(object.id)
        .execute(&mut *transaction)
        .await?;
    let transactions = database.table("dashboard", kind.transactions);
    publication
        .write_transactions(&mut transaction, &transactions, now)
        .await?;
    publication
        .schedule(&mut transaction, database, now)
        .await?;
    transaction.commit().await?;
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
    let object = load(request, kind, identifier).await?;
    let name = name(&raw)?;
    let source = phab_db::editor::CONDUIT_SOURCE;
    write(request, (kind, object), Change::Name(name), (actor, source)).await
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
