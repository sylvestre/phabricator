//! Profile menus (`PhabricatorProfileMenuEngine`): the stored items
//! (`search_profilepanelconfiguration`) merged into the builtin ones and
//! sorted (`loadItems()`), the menus a dashboard appears in, and the
//! writes of `PhabricatorProfileMenuEditor` ([`apply()`], [`delete()`]).

use phab_core::{Phid, PhidType, php};
use phab_db::sqlx::MySqlConnection;
use phab_db::sqlx::mysql::MySqlRow;
use phab_db::{Database, DbError, rows};
use serde_json::{Map, Value, json};

/// `PhabricatorDividerProfileMenuItem::MENUITEMKEY`.
pub const DIVIDER: &str = "divider";
/// `PhabricatorLabelProfileMenuItem::MENUITEMKEY`.
pub const LABEL: &str = "label";
/// `PhabricatorLinkProfileMenuItem::MENUITEMKEY`.
pub const LINK: &str = "link";
/// `PhabricatorDashboardProfileMenuItem::MENUITEMKEY`.
pub const DASHBOARD: &str = "dashboard";
/// `PhabricatorManageProfileMenuItem::MENUITEMKEY`.
pub const MANAGE_MENU: &str = "menu.manage";
/// `PhabricatorDashboardPortalMenuItem::MENUITEMKEY`.
pub const MANAGE_PORTAL: &str = "portal";

/// The item types PHP has (`PhabricatorProfileMenuItem::getAllMenuItems()`),
/// by class name: stored items of other types are dropped.
pub const ITEM_TYPES: &[&str] = &[
    "application",
    "portal",
    "dashboard",
    "divider",
    "editengine",
    "home.launcher.menu",
    "home.dashboard",
    "label",
    "link",
    "menu.manage",
    "motivator",
    "people.commits",
    "people.details",
    "people.manage",
    "people.picture",
    "people.revisions",
    "project.details",
    "project.manage",
    "project.members",
    "project.picture",
    "project",
    "project.subprojects",
];

/// `PhabricatorProfileMenuEngine::ITEM_MANAGE`.
pub const ITEM_MANAGE: &str = "item.configure";
/// `PhabricatorProfileMenuEngine::ITEM_CUSTOM_DIVIDER`.
pub const ITEM_CUSTOM_DIVIDER: &str = "engine.divider";

/// `PhabricatorProfileMenuItemPHIDType::TYPECONST`.
pub const ITEM: PhidType = PhidType::new(*b"PANL");

/// `PhabricatorProfileMenuItemAffectsObjectEdgeType::EDGECONST`.
const ITEM_AFFECTS_OBJECT: i64 = 70;

/// `PhabricatorProfileMenuItemConfiguration::VISIBILITY_VISIBLE`.
pub const VISIBLE: &str = "visible";
/// `VISIBILITY_DEFAULT`.
pub const DEFAULT: &str = "default";
/// `VISIBILITY_DISABLED`.
pub const DISABLED: &str = "disabled";

/// A menu item (`PhabricatorProfileMenuItemConfiguration`), stored or
/// builtin.
#[derive(Debug, Clone, PartialEq)]
pub struct MenuItem {
    /// The row ID; `None` for builtin items without a stored version.
    pub id: Option<i64>,
    /// The row PHID, for stored items.
    pub phid: Option<Phid>,
    /// The menu's object.
    pub profile_phid: Phid,
    /// The item type, like `dashboard`.
    pub menu_item_key: String,
    /// The key of the builtin item it is, or stores changes to.
    pub builtin_key: Option<String>,
    /// `menuItemOrder`.
    pub order: Option<i64>,
    /// `visible`, `default` or `disabled`.
    pub visibility: String,
    /// `menuItemProperties`, decoded.
    pub properties: Map<String, Value>,
    /// The user of a personal item.
    pub custom_phid: Option<Phid>,
    /// Builtin head items go before the others.
    pub is_head: bool,
    /// Builtin tail items go after the others.
    pub is_tail: bool,
}

impl MenuItem {
    fn from_row(row: &MySqlRow) -> Result<Self, DbError> {
        Ok(Self {
            id: Some(rows::int(row, "id")?),
            phid: Some(Phid::new(rows::text(row, "phid")?)),
            profile_phid: Phid::new(rows::text(row, "profilePHID")?),
            menu_item_key: rows::text(row, "menuItemKey")?,
            builtin_key: rows::opt_text(row, "builtinKey")?,
            order: rows::opt_int(row, "menuItemOrder")?,
            visibility: rows::text(row, "visibility")?,
            properties: match rows::json(row, "menuItemProperties") {
                Ok(Value::Object(map)) => map,
                _ => Map::new(),
            },
            custom_phid: rows::opt_phid(row, "customPHID")?
                .filter(|phid| !phid.as_str().is_empty()),
            is_head: false,
            is_tail: false,
        })
    }

    fn builtin(profile: &Phid, key: &str, menu_item_key: &str, order: i64) -> Self {
        Self {
            id: None,
            phid: None,
            profile_phid: profile.clone(),
            menu_item_key: menu_item_key.to_owned(),
            builtin_key: Some(key.to_owned()),
            order: Some(order),
            visibility: VISIBLE.to_owned(),
            properties: Map::new(),
            custom_phid: None,
            is_head: false,
            is_tail: true,
        }
    }

    /// `getMenuItemProperty()` as a string, if it is one.
    pub fn property(&self, key: &str) -> Option<&str> {
        self.properties.get(key).and_then(Value::as_str)
    }

    /// `getItemIdentifier()`: the ID, or the builtin key.
    pub fn identifier(&self) -> String {
        match self.id {
            Some(id) => id.to_string(),
            None => self.builtin_key.clone().unwrap_or_default(),
        }
    }

    /// `matchesIdentifier()`: the ID, or the builtin key.
    pub fn matches_identifier(&self, identifier: &str) -> bool {
        if identifier.is_empty() {
            return false;
        }
        // `(int)` casts: a missing ID is 0, a huge number saturates.
        let by_id = identifier.bytes().all(|byte| byte.is_ascii_digit()) && {
            let digits = identifier.trim_start_matches('0');
            let number = if digits.is_empty() {
                0
            } else {
                digits.parse::<i64>().unwrap_or(i64::MAX)
            };
            number == self.id.unwrap_or(0)
        };
        by_id || self.builtin_key.as_deref() == Some(identifier)
    }

    /// `canHideMenuItem()`: the management items and the items of the
    /// object itself can't be hidden.
    pub fn can_hide(&self) -> bool {
        !matches!(
            self.menu_item_key.as_str(),
            MANAGE_MENU
                | MANAGE_PORTAL
                | "home.launcher.menu"
                | "project.details"
                | "project.manage"
                | "project.picture"
                | "people.details"
                | "people.manage"
                | "people.picture"
        )
    }

    /// `isDisabled()`.
    pub fn is_disabled(&self) -> bool {
        self.can_hide() && self.visibility == DISABLED
    }

    /// `isDefault()`.
    pub fn is_default(&self) -> bool {
        self.visibility == DEFAULT
    }

    /// `getSortVector()`.
    fn sort_vector(&self) -> (i64, i64, i64, i64, i64) {
        let position = if self.is_head {
            0
        } else if self.is_tail {
            2
        } else {
            1
        };
        (
            i64::from(self.custom_phid.is_none()),
            position,
            i64::from(self.order.is_none()),
            self.order.unwrap_or(0),
            self.id.unwrap_or(0),
        )
    }
}

/// A builtin item of a menu (`getBuiltinProfileItems()`).
#[derive(Debug, Clone)]
pub struct Builtin {
    /// `builtinKey`.
    pub key: String,
    /// The item type.
    pub menu_item_key: String,
    /// Its default properties.
    pub properties: Map<String, Value>,
    /// `setIsHeadItem()`.
    pub head: bool,
    /// `setIsTailItem()`.
    pub tail: bool,
}

impl Builtin {
    /// A builtin item of type `menu_item_key`, neither head nor tail.
    pub fn new(key: impl Into<String>, menu_item_key: &str) -> Self {
        Self {
            key: key.into(),
            menu_item_key: menu_item_key.to_owned(),
            properties: Map::new(),
            head: false,
            tail: false,
        }
    }

    /// `newDividerItem()`.
    pub fn divider(key: &str) -> Self {
        Self::new(key, DIVIDER).tail()
    }

    /// `newManageItem()`.
    pub fn manage() -> Self {
        Self::new(ITEM_MANAGE, MANAGE_MENU).tail()
    }

    /// Sorted before the other items.
    #[must_use]
    pub fn head(mut self) -> Self {
        self.head = true;
        self
    }

    /// Sorted after the other items.
    #[must_use]
    pub fn tail(mut self) -> Self {
        self.tail = true;
        self
    }

    /// With the property `key`.
    #[must_use]
    pub fn property(mut self, key: &str, value: Value) -> Self {
        self.properties.insert(key.to_owned(), value);
        self
    }
}

/// What `loadItems()` loads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// `MODE_COMBINED`: the menu as it shows, global and personal items.
    Combined,
    /// `MODE_GLOBAL`: the items everyone sees.
    Global,
    /// `MODE_CUSTOM`: the viewer's own items.
    Custom,
}

impl Mode {
    /// The mode of the configuration routes: `global` or `custom`.
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "global" => Some(Self::Global),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }

    /// The key of the routes.
    pub fn key(self) -> &'static str {
        match self {
            Self::Combined => "combined",
            Self::Global => "global",
            Self::Custom => "custom",
        }
    }
}

/// `loadItems($mode)` of the menu of `profile`: the builtin items of the
/// mode (`builtins` for the global ones; menus have no builtin personal
/// items), the stored items replacing the builtin ones they store changes
/// to, sorted, with a divider between personal and global items in
/// combined mode. `custom` is the engine's custom PHID; stored items of
/// the types in `disabled` are dropped (`shouldEnableForObject()`), and so
/// are stored items of other builtin keys and of unknown types, as PHP
/// does.
pub async fn load_items(
    database: &Database,
    profile: &Phid,
    builtins: Vec<Builtin>,
    (mode, custom): (Mode, Option<&Phid>),
    disabled: &[&str],
) -> Result<Vec<MenuItem>, DbError> {
    let builtins = if mode == Mode::Custom {
        Vec::new()
    } else {
        builtins
    };
    let mut items: Vec<MenuItem> = Vec::new();
    for (order, builtin) in (1..).zip(builtins) {
        let mut item = MenuItem::builtin(profile, &builtin.key, &builtin.menu_item_key, order);
        item.properties = builtin.properties;
        item.is_head = builtin.head;
        item.is_tail = builtin.tail;
        items.push(item);
    }

    let custom_condition = match (mode, custom) {
        (Mode::Global, _) | (Mode::Combined, None) => "customPHID IS NULL".to_owned(),
        (Mode::Combined, Some(_)) => "(customPHID IN (?) OR customPHID IS NULL)".to_owned(),
        (Mode::Custom, Some(_)) => "customPHID IN (?)".to_owned(),
        (Mode::Custom, None) => return Ok(Vec::new()),
    };
    let sql = format!(
        "SELECT id, phid, profilePHID, menuItemKey, builtinKey, menuItemOrder, visibility, \
         menuItemProperties, customPHID FROM {} \
         WHERE profilePHID = ? AND {custom_condition} ORDER BY id DESC",
        database.table("search", "search_profilepanelconfiguration"),
    );
    let mut query = phab_db::sqlx::query(&sql).bind(profile.as_str());
    if mode != Mode::Global
        && let Some(custom) = custom
    {
        query = query.bind(custom.as_str());
    }
    let stored: Vec<MenuItem> = query
        .fetch_all(database.pool())
        .await?
        .iter()
        .map(MenuItem::from_row)
        .collect::<Result<_, _>>()?;
    for mut stored in stored {
        let key = stored.menu_item_key.as_str();
        if !ITEM_TYPES.contains(&key) || disabled.contains(&key) {
            continue;
        }
        match stored.builtin_key.clone() {
            Some(key) => {
                // Rows come newest first and the last one wins, like PHP.
                if let Some(builtin) = items
                    .iter_mut()
                    .find(|item| item.builtin_key.as_deref() == Some(&key))
                {
                    stored.is_head = builtin.is_head;
                    stored.is_tail = builtin.is_tail;
                    *builtin = stored;
                }
            }
            None => items.push(stored),
        }
    }
    items.sort_by_key(MenuItem::sort_vector);

    if mode == Mode::Combined {
        // `arrangeItems()`.
        let mut list = Vec::with_capacity(items.len() + 1);
        let (mut seen_custom, mut seen_global) = (false, false);
        for item in items {
            if item.custom_phid.is_some() {
                seen_custom = true;
            } else {
                if seen_custom && !seen_global {
                    let mut divider = MenuItem::builtin(profile, ITEM_CUSTOM_DIVIDER, DIVIDER, 0);
                    divider.order = None;
                    divider.is_tail = false;
                    list.push(divider);
                }
                seen_global = true;
            }
            list.push(item);
        }
        items = list;
    }
    Ok(items)
}

/// The builtin items of a portal (`PhabricatorDashboardPortalProfileMenuEngine`):
/// a divider, "Edit Menu" and "Manage Portal".
pub fn portal_builtins() -> Vec<Builtin> {
    vec![
        Builtin::divider("tail"),
        Builtin::manage(),
        Builtin::new("manage", MANAGE_PORTAL).tail(),
    ]
}

/// `PhabricatorDashboardPortalProfileMenuEngine::loadItems(MODE_COMBINED)`.
pub async fn portal_items(database: &Database, portal: &Phid) -> Result<Vec<MenuItem>, DbError> {
    load_items(
        database,
        portal,
        portal_builtins(),
        (Mode::Combined, None),
        &[],
    )
    .await
}

/// The items of any menu which point to `object` (`withAffectedObjectPHIDs()`),
/// global or personal to `custom` (`withCustomPHIDs(..., true)`), by ID.
pub async fn items_affecting(
    database: &Database,
    object: &Phid,
    custom: Option<&Phid>,
) -> Result<Vec<MenuItem>, DbError> {
    let custom_condition = if custom.is_some() {
        "(config.customPHID IN (?) OR config.customPHID IS NULL)"
    } else {
        "config.customPHID IS NULL"
    };
    let sql = format!(
        "SELECT config.id, config.phid, config.profilePHID, config.menuItemKey, \
         config.builtinKey, config.menuItemOrder, config.visibility, config.menuItemProperties, \
         config.customPHID FROM {} config JOIN {} affected ON affected.src = config.phid \
         AND affected.type = ? WHERE {custom_condition} AND affected.dst = ? \
         ORDER BY config.id DESC",
        database.table("search", "search_profilepanelconfiguration"),
        database.table("search", "edge"),
    );
    let mut query = phab_db::sqlx::query(&sql).bind(ITEM_AFFECTS_OBJECT);
    if let Some(custom) = custom {
        query = query.bind(custom.as_str());
    }
    query
        .bind(object.as_str())
        .fetch_all(database.pool())
        .await?
        .iter()
        .map(MenuItem::from_row)
        .collect()
}

/// A transaction of `PhabricatorProfileMenuEditor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// `profilepanel.visibility`: `visible`, `default` or `disabled`.
    Visibility(&'static str),
    /// `profilepanel.order`.
    Order(i64),
}

/// Inserts `item` as a new row, with `order`, `visibility` and
/// `properties`: its ID and its new PHID.
async fn insert_item(
    connection: &mut MySqlConnection,
    database: &Database,
    item: &MenuItem,
    (order, visibility, properties): (Option<i64>, &str, &Map<String, Value>),
    now: i64,
) -> Result<(i64, Phid), phab_conduit::MethodError> {
    let phid = Phid::generate(ITEM, None);
    let properties = php::json_encode(&php::round_trip(&Value::Object(properties.clone())));
    let inserted = phab_db::sqlx::query(&format!(
        "INSERT INTO {} (phid, profilePHID, menuItemKey, builtinKey, menuItemOrder, \
         visibility, menuItemProperties, dateCreated, dateModified, customPHID) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        database.table("search", "search_profilepanelconfiguration")
    ))
    .bind(phid.as_str())
    .bind(item.profile_phid.as_str())
    .bind(&item.menu_item_key)
    .bind(item.builtin_key.as_deref())
    .bind(order)
    .bind(visibility)
    .bind(properties)
    .bind(now)
    .bind(now)
    .bind(item.custom_phid.as_ref().map(Phid::as_str))
    .execute(&mut *connection)
    .await?;
    let id =
        i64::try_from(inserted.last_insert_id()).map_err(phab_conduit::MethodError::internal)?;
    Ok((id, phid))
}

/// A stored item, reloaded and locked as the editor does (Lisk reads
/// integers as strings).
struct Stored {
    phid: Phid,
    order: Option<String>,
    visibility: String,
    properties: Value,
}

async fn reload(
    connection: &mut MySqlConnection,
    database: &Database,
    id: i64,
) -> Result<Stored, phab_conduit::MethodError> {
    let row = phab_db::sqlx::query(&format!(
        "SELECT phid, CAST(menuItemOrder AS CHAR) AS menuItemOrder, visibility, \
         menuItemProperties FROM {} WHERE id = ? FOR UPDATE",
        database.table("search", "search_profilepanelconfiguration")
    ))
    .bind(id)
    .fetch_optional(&mut *connection)
    .await?
    .ok_or(phab_conduit::MethodError::Unsupported(
        "items deleted meanwhile",
    ))?;
    Ok(Stored {
        phid: Phid::new(rows::text(&row, "phid")?),
        order: rows::opt_text(&row, "menuItemOrder")?,
        visibility: rows::text(&row, "visibility")?,
        properties: rows::json(&row, "menuItemProperties")?,
    })
}

/// Saves every column of the stored item `id`, as Lisk does: the
/// properties are encoded again.
async fn update_item(
    connection: &mut MySqlConnection,
    database: &Database,
    id: i64,
    (order, visibility, properties): (Option<String>, &str, &Value),
    now: i64,
) -> Result<(), phab_conduit::MethodError> {
    phab_db::sqlx::query(&format!(
        "UPDATE {} SET menuItemOrder = ?, visibility = ?, menuItemProperties = ?, \
         dateModified = ? WHERE id = ?",
        database.table("search", "search_profilepanelconfiguration")
    ))
    .bind(order)
    .bind(visibility)
    .bind(php::json_encode(&php::round_trip(properties)))
    .bind(now)
    .bind(id)
    .execute(&mut *connection)
    .await?;
    Ok(())
}

/// Saves a builtin item for the first time, with `change` applied: its
/// ID, its new PHID and the old value of the change, which PHP keeps as
/// it built it (an integer order).
async fn insert_builtin(
    connection: &mut MySqlConnection,
    database: &Database,
    item: &MenuItem,
    change: Change,
    now: i64,
) -> Result<(i64, Phid, Value), phab_conduit::MethodError> {
    let old = match change {
        Change::Visibility(_) => json!(item.visibility),
        Change::Order(_) => json!(item.order),
    };
    let (visibility, order) = match change {
        Change::Visibility(value) => (value.to_owned(), item.order),
        Change::Order(value) => (item.visibility.clone(), Some(value)),
    };
    let values = (order, visibility.as_str(), &item.properties);
    let (id, phid) = insert_item(connection, database, item, values, now).await?;
    Ok((id, phid, old))
}

/// Reloads the stored item `id` and saves it with `change` applied: its
/// PHID and the old value.
async fn update_stored(
    connection: &mut MySqlConnection,
    database: &Database,
    id: i64,
    change: Change,
    now: i64,
) -> Result<(i64, Phid, Value), phab_conduit::MethodError> {
    let stored = reload(connection, database, id).await?;
    let old = match change {
        Change::Visibility(_) => json!(stored.visibility),
        Change::Order(_) => json!(stored.order),
    };
    let (visibility, order) = match change {
        Change::Visibility(value) => (value.to_owned(), stored.order),
        Change::Order(value) => (stored.visibility, Some(value.to_string())),
    };
    let values = (order, visibility.as_str(), &stored.properties);
    update_item(connection, database, id, values, now).await?;
    Ok((id, stored.phid, old))
}

/// Applies `change` to `item` as `PhabricatorProfileMenuEditor` does with
/// `setContinueOnNoEffect(true)`, acting as `actor` from `source`: a
/// builtin item without a stored version is saved as a new row, a stored
/// one is reloaded and saved again (every column, as Lisk does), even when
/// the transaction has no effect and is dropped; the publish task follows
/// (it indexes the item). Returns the item's ID.
///
/// # Errors
///
/// Database failures.
pub async fn apply(
    database: &Database,
    item: &MenuItem,
    change: Change,
    (actor, source): (&str, &'static str),
    now: i64,
) -> Result<i64, phab_conduit::MethodError> {
    let mut transaction = database.pool().begin().await?;
    let is_new = item.id.is_none();
    let (id, phid, old) = match item.id {
        None => insert_builtin(&mut transaction, database, item, change, now).await?,
        Some(id) => update_stored(&mut transaction, database, id, change, now).await?,
    };
    let (kind, new) = match change {
        Change::Visibility(value) => ("profilepanel.visibility", json!(value)),
        Change::Order(value) => ("profilepanel.order", json!(value)),
    };
    let planned = phab_conduit::edit::Planned::new(ITEM, kind, (old, new));
    let planned = if planned.has_effect() {
        vec![planned]
    } else {
        Vec::new()
    };
    let mut publication = phab_conduit::edit::Publication::new(
        database,
        actor.to_owned(),
        phid.as_str().to_owned(),
        planned,
    )
    .await?;
    publication.content_source = source;
    publication.is_new_object = is_new;
    let transactions = database.table("search", "search_profilepanelconfigurationtransaction");
    publication
        .write_transactions(&mut transaction, &transactions, now)
        .await?;
    publication
        .schedule(&mut transaction, database, now)
        .await?;
    transaction.commit().await?;
    Ok(id)
}

/// `PhabricatorProfileMenuItemConfigurationTransaction::TYPE_PROPERTY`.
const TYPE_PROPERTY: &str = "profilepanel.property";

/// Saves the item form of `item` (`PhabricatorProfileMenuEditEngine`) as
/// `PhabricatorProfileMenuEditor` does with `setContinueOnNoEffect(true)`,
/// acting as `actor` from `source`. `fields` are the posted values of the
/// form's fields, by property key, in the order of the fields, each with
/// whether it is the value the form started with; each makes a
/// `profilepanel.property` transaction (with the key as `property.key`
/// metadata, and `core.default` for those), dropped when the value doesn't
/// change. An item without ID
/// (a new item, or a builtin item saved for the first time) is inserted,
/// after a `core:create` transaction and with `core.create` metadata on
/// every transaction; a stored one is reloaded and saved again, even
/// without effect. The publish task follows (it indexes the item, and
/// writes the edges to the objects it points to). Returns the item's ID.
///
/// # Errors
///
/// Database failures.
pub async fn save_form(
    database: &Database,
    item: &MenuItem,
    fields: &[(String, Value, bool)],
    (actor, source): (&str, &'static str),
    now: i64,
) -> Result<i64, phab_conduit::MethodError> {
    let mut transaction = database.pool().begin().await?;
    let is_new = item.id.is_none();
    let stored = match item.id {
        Some(id) => Some(reload(&mut transaction, database, id).await?),
        None => None,
    };
    let mut properties = match &stored {
        Some(stored) => match &stored.properties {
            Value::Object(map) => map.clone(),
            _ => Map::new(),
        },
        None => item.properties.clone(),
    };

    let mut planned = Vec::new();
    if is_new {
        planned.push(phab_conduit::edit::Planned::new(
            ITEM,
            "core:create",
            (Value::Null, Value::Null),
        ));
    }
    // The old values are those of the object before any transaction
    // applies (`adjustTransactionValues()`).
    let mut effects = Vec::new();
    for (key, value, is_default) in fields {
        let old = properties.get(key).map_or(Value::Null, php::round_trip);
        let mut xaction =
            phab_conduit::edit::Planned::new(ITEM, TYPE_PROPERTY, (old, value.clone()));
        if !xaction.has_effect() {
            continue;
        }
        xaction
            .metadata
            .insert("property.key".to_owned(), json!(key));
        if *is_default {
            xaction
                .metadata
                .insert("core.default".to_owned(), json!(true));
        }
        planned.push(xaction);
        effects.push((key.clone(), value.clone()));
    }
    for (key, value) in effects {
        properties.insert(key, value);
    }
    if is_new {
        for xaction in &mut planned {
            xaction
                .metadata
                .insert("core.create".to_owned(), json!(true));
        }
    }

    let (id, phid) = if let (Some(id), Some(stored)) = (item.id, stored) {
        let values = (
            stored.order,
            stored.visibility.as_str(),
            &Value::Object(properties),
        );
        update_item(&mut transaction, database, id, values, now).await?;
        (id, stored.phid)
    } else {
        let values = (item.order, item.visibility.as_str(), &properties);
        insert_item(&mut transaction, database, item, values, now).await?
    };
    let mut publication = phab_conduit::edit::Publication::new(
        database,
        actor.to_owned(),
        phid.as_str().to_owned(),
        planned,
    )
    .await?;
    publication.content_source = source;
    publication.is_new_object = is_new;
    let transactions = database.table("search", "search_profilepanelconfigurationtransaction");
    publication
        .write_transactions(&mut transaction, &transactions, now)
        .await?;
    publication
        .schedule(&mut transaction, database, now)
        .await?;
    transaction.commit().await?;
    Ok(id)
}

/// `PhabricatorDashboardInstallWorkflow::installDashboard()`: a new
/// `dashboard` item (`initializeNewItem()`, visible, without order) with
/// the `dashboardPHID` property, saved by `PhabricatorProfileMenuEditor`
/// without transactions (`setContinueOnNoEffect(true)`,
/// `setContinueOnMissingFields(true)`), acting as `actor` from `source`;
/// the publish task follows. `item` is the new item. Returns its ID.
///
/// # Errors
///
/// Database failures.
pub async fn install(
    database: &Database,
    item: &MenuItem,
    (actor, source): (&str, &'static str),
    now: i64,
) -> Result<i64, phab_conduit::MethodError> {
    let mut transaction = database.pool().begin().await?;
    let values = (item.order, item.visibility.as_str(), &item.properties);
    let (id, phid) = insert_item(&mut transaction, database, item, values, now).await?;
    let mut publication = phab_conduit::edit::Publication::new(
        database,
        actor.to_owned(),
        phid.as_str().to_owned(),
        Vec::new(),
    )
    .await?;
    publication.content_source = source;
    publication.is_new_object = true;
    publication
        .schedule(&mut transaction, database, now)
        .await?;
    transaction.commit().await?;
    Ok(id)
}

/// `$configuration->delete()`: the row only, without transactions.
///
/// # Errors
///
/// Database failures.
pub async fn delete(database: &Database, id: i64) -> Result<(), DbError> {
    phab_db::sqlx::query(&format!(
        "DELETE FROM {} WHERE id = ?",
        database.table("search", "search_profilepanelconfiguration")
    ))
    .bind(id)
    .execute(database.pool())
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(id: i64, key: &str, builtin: Option<&str>, order: Option<i64>) -> MenuItem {
        MenuItem {
            id: Some(id),
            builtin_key: builtin.map(str::to_owned),
            order,
            is_tail: false,
            ..MenuItem::builtin(&Phid::new("PHID-PRTL-1"), "x", key, 0)
        }
    }

    #[test]
    fn tail_items_go_last_and_unordered_items_after_ordered_ones() {
        let mut head = stored(9, "project.picture", Some("project.picture"), Some(9));
        head.is_head = true;
        let mut items = [
            MenuItem::builtin(&Phid::new("PHID-PRTL-1"), "tail", DIVIDER, 1),
            stored(5, DASHBOARD, None, None),
            stored(6, LINK, None, Some(9)),
            stored(7, LABEL, None, Some(2)),
            head,
        ];
        items.sort_by_key(MenuItem::sort_vector);
        let keys: Vec<String> = items.iter().map(MenuItem::identifier).collect();
        assert_eq!(keys, ["9", "7", "6", "5", "tail"]);
    }

    #[test]
    fn management_items_cannot_be_hidden() {
        let mut item = stored(1, MANAGE_PORTAL, Some("manage"), None);
        item.visibility = DISABLED.to_owned();
        assert!(!item.is_disabled());
        item.menu_item_key = "project.details".to_owned();
        assert!(!item.is_disabled());
        item.menu_item_key = LINK.to_owned();
        assert!(item.is_disabled());
    }

    #[test]
    fn matches_identifiers_like_php() {
        let item = stored(12, LINK, None, None);
        assert!(item.matches_identifier("12"));
        assert!(item.matches_identifier("012"));
        assert!(!item.matches_identifier("12a"));
        assert!(!item.matches_identifier(""));
        let builtin = MenuItem::builtin(&Phid::new("PHID-PRTL-1"), "tail", DIVIDER, 1);
        assert!(builtin.matches_identifier("tail"));
        // `(int)null === 0`.
        assert!(builtin.matches_identifier("0"));
    }
}
