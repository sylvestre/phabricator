//! `PhabricatorEditEngineConfigurationEditor`: the transactions of the
//! edit engine forms (`search_editengineconfiguration`), as the form
//! management pages apply them, with `setContinueOnNoEffect(true)`. A
//! form without ID (the builtin form, or a new one) is inserted; a stored
//! one is reloaded, locked and saved again with every column, as Lisk
//! does, even when no transaction has an effect. The editor sends no mail
//! and publishes no feed story: the publish task follows.

use phab_conduit::MethodError;
use phab_conduit::edit::{Planned, Publication};
use phab_core::{Phid, PhidType, php};
use phab_db::Database;
use phab_db::sqlx::MySqlConnection;
use serde_json::{Map, Value, json};

use phab_app_differential::edit::mentions::{self, Mentions};

use super::{FORM_COLUMNS, Form};

/// `PhabricatorEditEngineConfigurationPHIDType::TYPECONST`.
const FORM: PhidType = PhidType::new(*b"FORM");

/// A transaction of the editor.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Change {
    /// `editengine.config.disable`.
    Disable(bool),
    /// `editengine.config.default.create`.
    DefaultCreate(bool),
    /// `editengine.config.isedit`.
    IsEdit(bool),
    /// `editengine.order.create`.
    CreateOrder(i64),
    /// `editengine.order.edit`.
    EditOrder(i64),
    /// `editengine.config.order`: the field keys, in order.
    FieldOrder(Vec<String>),
    /// `editengine.config.locks`: the lock of each field, by key.
    Locks(Vec<(String, String)>),
    /// `editengine.config.name`.
    Name(String),
    /// `editengine.config.preamble`, with its `remarkup.control`
    /// metadata.
    Preamble(String, Value),
    /// `core:view-policy`.
    ViewPolicy(String),
    /// `editengine.config.subtype`.
    Subtype(String),
    /// `editengine.config.default`: the default value of the field with
    /// this key (`field.key`), the form having none yet.
    Default(String, Value),
    /// A change of the edit form whose posted value is the one the form
    /// started with: its transaction gets `core.default`
    /// (`setIsDefaultTransaction()`).
    FromDefault(Box<Self>),
}

/// `$old !== $new`, which compares arrays with their order and types:
/// the JSON PHP would encode them to.
fn differs(old: &Value, new: &Value) -> bool {
    php::json_encode(&php::round_trip(old)) != php::json_encode(&php::round_trip(new))
}

/// `setProperty()`: the properties as a map, `[]` becoming one.
fn set_property(form: &mut Form, key: &str, value: Value) {
    let mut map = match &form.properties {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };
    map.insert(key.to_owned(), value);
    form.properties = Value::Object(map);
}

/// The posted locks as PHP's array: keys `0`, `1`, ... in order make a
/// list.
fn locks_value(locks: &[(String, String)]) -> Value {
    if !locks.is_empty()
        && locks
            .iter()
            .enumerate()
            .all(|(index, (key, _))| *key == index.to_string())
    {
        Value::Array(locks.iter().map(|(_, value)| json!(value)).collect())
    } else {
        Value::Object(
            locks
                .iter()
                .map(|(key, value)| (key.clone(), json!(value)))
                .collect(),
        )
    }
}

/// The old and new values of `change` on `form`, and the transaction
/// type; applies it to `form` when it has an effect
/// (`applyInternalEffects()`).
#[expect(
    clippy::too_many_lines,
    reason = "one arm per transaction type, as the editor's"
)]
fn plan(form: &mut Form, change: &Change, is_new: bool) -> Option<Planned> {
    if let Change::FromDefault(inner) = change {
        let mut planned = plan(form, inner, is_new)?;
        planned
            .metadata
            .insert("core.default".to_owned(), json!(true));
        return Some(planned);
    }
    let flag = |value: bool| json!(i64::from(value));
    let (kind, old, new) = match change {
        Change::Disable(value) => (
            "editengine.config.disable",
            flag(form.is_disabled),
            flag(*value),
        ),
        Change::DefaultCreate(value) => (
            "editengine.config.default.create",
            flag(form.is_default),
            flag(*value),
        ),
        Change::IsEdit(value) => ("editengine.config.isedit", flag(form.is_edit), flag(*value)),
        Change::CreateOrder(value) => (
            "editengine.order.create",
            json!(form.create_order),
            json!(value),
        ),
        Change::EditOrder(value) => (
            "editengine.order.edit",
            json!(form.edit_order),
            json!(value),
        ),
        Change::FieldOrder(keys) => (
            "editengine.config.order",
            form.property("order").cloned().unwrap_or(json!([])),
            json!(keys),
        ),
        Change::Locks(locks) => (
            "editengine.config.locks",
            form.property("locks").cloned().unwrap_or(json!([])),
            locks_value(locks),
        ),
        // A new form has no name yet; builtin ones have theirs.
        Change::Name(name) => (
            "editengine.config.name",
            if is_new && form.builtin_key.is_none() {
                Value::Null
            } else {
                json!(form.name)
            },
            json!(name),
        ),
        Change::Subtype(subtype) => (
            "editengine.config.subtype",
            json!(form.subtype),
            json!(subtype),
        ),
        // `getFieldDefault()`.
        Change::Default(key, value) => (
            "editengine.config.default",
            form.property("defaults")
                .and_then(|defaults| defaults.get(key))
                .cloned()
                .unwrap_or(Value::Null),
            value.clone(),
        ),
        // Unwrapped at the top of the function.
        Change::FromDefault(_) => return None,
        Change::Preamble(text, _) => (
            "editengine.config.preamble",
            form.property("preamble").cloned().unwrap_or(Value::Null),
            json!(text),
        ),
        // A new object's policy is `null` before the transaction.
        Change::ViewPolicy(policy) => (
            "core:view-policy",
            if is_new {
                Value::Null
            } else {
                json!(form.view_policy)
            },
            json!(policy),
        ),
    };
    if !differs(&old, &new) {
        return None;
    }
    match change {
        Change::Disable(value) => form.is_disabled = *value,
        Change::DefaultCreate(value) => form.is_default = *value,
        Change::IsEdit(value) => form.is_edit = *value,
        Change::CreateOrder(value) => form.create_order = *value,
        Change::EditOrder(value) => form.edit_order = *value,
        Change::FieldOrder(_) => set_property(form, "order", new.clone()),
        Change::Locks(_) => set_property(form, "locks", new.clone()),
        Change::Name(name) => form.name.clone_from(name),
        Change::Preamble(text, _) => set_property(form, "preamble", json!(text)),
        Change::ViewPolicy(policy) => form.view_policy.clone_from(policy),
        Change::Subtype(subtype) => form.subtype.clone_from(subtype),
        Change::Default(key, value) => {
            // `setFieldDefault()`: the defaults as a map.
            let mut defaults = match form.property("defaults") {
                Some(Value::Object(map)) => map.clone(),
                _ => Map::new(),
            };
            defaults.insert(key.clone(), value.clone());
            set_property(form, "defaults", Value::Object(defaults));
        }
        Change::FromDefault(_) => {}
    }
    let mut planned = Planned::new(FORM, kind, (php::round_trip(&old), php::round_trip(&new)));
    if let Change::Default(key, _) = change {
        planned.metadata.insert("field.key".to_owned(), json!(key));
    }
    if let Change::Preamble(_, control) = change {
        planned
            .metadata
            .insert("remarkup.control".to_owned(), control.clone());
    }
    Some(planned)
}

/// Reloads the stored form `id`, locked.
async fn reload(
    connection: &mut MySqlConnection,
    database: &Database,
    id: i64,
) -> Result<Form, MethodError> {
    let row = phab_db::sqlx::query(&format!(
        "SELECT {FORM_COLUMNS} FROM {} WHERE id = ? FOR UPDATE",
        database.table("search", "search_editengineconfiguration")
    ))
    .bind(id)
    .fetch_optional(&mut *connection)
    .await?
    .ok_or(MethodError::Unsupported("forms deleted meanwhile"))?;
    Form::from_row(&row).map_err(|_| MethodError::Unsupported("forms PHP would read otherwise"))
}

/// Saves `form`: inserted without ID, every column updated with one.
/// Returns its ID and PHID.
async fn save(
    connection: &mut MySqlConnection,
    database: &Database,
    form: &Form,
    now: i64,
) -> Result<(i64, Phid), MethodError> {
    let table = database.table("search", "search_editengineconfiguration");
    let properties = php::json_encode(&php::round_trip(&form.properties));
    if let (Some(id), Some(phid)) = (form.id, &form.phid) {
        phab_db::sqlx::query(&format!(
            "UPDATE {table} SET engineKey = ?, builtinKey = ?, name = ?, viewPolicy = ?, \
             properties = ?, isDisabled = ?, isDefault = ?, isEdit = ?, createOrder = ?, \
             editOrder = ?, subtype = ?, dateModified = ? WHERE id = ?"
        ))
        .bind(&form.engine_key)
        .bind(form.builtin_key.as_deref())
        .bind(&form.name)
        .bind(&form.view_policy)
        .bind(properties)
        .bind(form.is_disabled)
        .bind(form.is_default)
        .bind(form.is_edit)
        .bind(form.create_order)
        .bind(form.edit_order)
        .bind(&form.subtype)
        .bind(now)
        .bind(id)
        .execute(&mut *connection)
        .await?;
        return Ok((id, phid.clone()));
    }
    let phid = form
        .phid
        .clone()
        .unwrap_or_else(|| Phid::generate(FORM, None));
    let inserted = phab_db::sqlx::query(&format!(
        "INSERT INTO {table} (phid, engineKey, builtinKey, name, viewPolicy, properties, \
         isDisabled, isDefault, dateCreated, dateModified, isEdit, createOrder, editOrder, \
         subtype) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
    ))
    .bind(phid.as_str())
    .bind(&form.engine_key)
    .bind(form.builtin_key.as_deref())
    .bind(&form.name)
    .bind(&form.view_policy)
    .bind(properties)
    .bind(form.is_disabled)
    .bind(form.is_default)
    .bind(now)
    .bind(now)
    .bind(form.is_edit)
    .bind(form.create_order)
    .bind(form.edit_order)
    .bind(&form.subtype)
    .execute(&mut *connection)
    .await?;
    let id = i64::try_from(inserted.last_insert_id()).map_err(MethodError::internal)?;
    Ok((id, phid))
}

/// Applies `changes` to `form` as `actor` from `source`; `create` adds
/// the `core:create` transaction of an edit form creating the form
/// (and the `core.create` metadata of every transaction). Returns the
/// form's ID.
///
/// # Errors
///
/// Database failures.
pub(crate) async fn apply(
    database: &Database,
    form: &Form,
    (changes, create): (&[Change], bool),
    (actor, source): (&str, &'static str),
    now: i64,
) -> Result<i64, MethodError> {
    apply_mentioning(
        database,
        form,
        (changes, create),
        (actor, source),
        (now, None),
    )
    .await
}

/// [`apply()`], with the remarkup texts of the edit (the new preamble)
/// whose references to revisions and commits get mention edges, after the
/// edit's own transactions (`expandRemarkupBlockTransactions()`), and the
/// inverse edits of their targets once it is committed.
pub(crate) async fn apply_mentioning(
    database: &Database,
    form: &Form,
    (changes, create): (&[Change], bool),
    (actor, source): (&str, &'static str),
    (now, texts): (i64, Option<(&phab_conduit::ApiRequest<'_>, &[&str])>),
) -> Result<i64, MethodError> {
    // A new form's PHID, which the mention edges need before it is saved.
    let mut form = form.clone();
    if form.id.is_none() && form.phid.is_none() && texts.is_some() {
        form.phid = Some(Phid::generate(FORM, None));
    }
    let mentions = match (texts, &form.phid) {
        (Some((request, texts)), Some(phid)) => {
            Mentions::plan(request, (phid.as_str(), actor, source), texts).await?
        }
        _ => None,
    };
    let mut transaction = database.pool().begin().await?;
    let mut form = match form.id {
        Some(id) => reload(&mut transaction, database, id).await?,
        None => form,
    };
    let is_new = form.id.is_none();
    let mut planned = Vec::new();
    if create {
        planned.push(Planned::new(
            FORM,
            "core:create",
            (Value::Null, Value::Null),
        ));
    }
    // Every old value is read before any transaction applies; the changes
    // never touch the same column twice.
    let mut working = form.clone();
    for change in changes {
        if let Some(xaction) = plan(&mut working, change, is_new) {
            planned.push(xaction);
        }
    }
    form = working;
    if let Some(mentions) = &mentions {
        let mut planned_edge =
            Planned::new(FORM, "core:edge", (json!([]), json!(mentions.phids())));
        planned_edge
            .metadata
            .insert("edge:type".to_owned(), json!(mentions::EDGE_TYPE));
        planned.push(planned_edge);
    }
    if create {
        for xaction in &mut planned {
            xaction
                .metadata
                .insert("core.create".to_owned(), json!(true));
        }
    }
    let (id, phid) = save(&mut transaction, database, &form, now).await?;
    let mut publication =
        Publication::new(database, actor.to_owned(), phid.into_string(), planned).await?;
    publication.content_source = source;
    publication.is_new_object = is_new;
    let transactions = database.table("search", "search_editengineconfigurationtransaction");
    publication
        .write_transactions(&mut transaction, &transactions, now)
        .await?;
    if let (Some(mentions), Some((request, _))) = (&mentions, texts) {
        mentions
            .write_edges(request, publication.object.as_str(), &mut transaction)
            .await?;
    }
    publication
        .schedule(&mut transaction, database, now)
        .await?;
    transaction.commit().await?;
    if let (Some(mentions), Some((request, _))) = (&mentions, texts) {
        let mut connection = database.pool().acquire().await?;
        let origin = mentions::Origin {
            object: &publication.object,
            actor: &publication.actor,
            content_source: publication.content_source,
            group_id: &publication.group_id,
        };
        mentions
            .write_inverse_edits(request, origin, &mut connection)
            .await?;
        mentions.queue_publishing(request, &mut connection).await?;
    }
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form() -> Form {
        Form {
            id: None,
            phid: None,
            engine_key: "differential.revision".to_owned(),
            builtin_key: Some("default".to_owned()),
            name: "Create Revision".to_owned(),
            view_policy: "users".to_owned(),
            properties: json!([]),
            is_disabled: false,
            is_default: true,
            is_edit: true,
            create_order: 0,
            edit_order: 0,
            subtype: "default".to_owned(),
        }
    }

    #[test]
    fn plans_flags_as_integers_and_drops_no_effect() {
        let mut form = form();
        assert!(plan(&mut form, &Change::IsEdit(true), false).is_none());
        let planned = plan(&mut form, &Change::Disable(true), false).unwrap();
        assert_eq!((planned.old, planned.new), (json!(0), json!(1)));
        assert!(form.is_disabled);
    }

    #[test]
    fn compares_lists_and_maps_in_order() {
        let mut form = form();
        let locks = vec![
            ("title".to_owned(), "locked".to_owned()),
            ("summary".to_owned(), "hidden".to_owned()),
        ];
        let planned = plan(&mut form, &Change::Locks(locks), false).unwrap();
        assert_eq!(planned.old, json!([]));
        assert_eq!(
            form.properties,
            json!({"locks": {"title": "locked", "summary": "hidden"}})
        );
        let swapped = vec![
            ("summary".to_owned(), "hidden".to_owned()),
            ("title".to_owned(), "locked".to_owned()),
        ];
        assert!(plan(&mut form, &Change::Locks(swapped), false).is_some());
        assert!(plan(&mut form, &Change::Locks(Vec::new()), false).is_some());
        // An empty map is PHP's empty array.
        assert!(plan(&mut form, &Change::Locks(Vec::new()), false).is_none());
    }
}
