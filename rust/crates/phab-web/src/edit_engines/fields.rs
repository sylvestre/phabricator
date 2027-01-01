//! The fields of the forms of an engine (`getFieldsForConfig()`), which
//! the dialogs ordering, locking and hiding them list: the engine's
//! fields for a new object, from `catalog/editengine.json`
//! (`rust/scripts/generate-catalogs.php editengine`), then the form's
//! configuration (`applyConfigurationToFields()`): its locks, its field
//! order and its preamble.
//!
//! The fields depend on the configuration the catalog records (custom
//! fields, subtypes): another configuration, other engines, forms with a
//! subtype and unusual locks or orders are left to PHP.

use std::collections::HashMap;
use std::sync::OnceLock;

use phab_core::Config;
use serde::Deserialize;
use serde_json::{Map, Value};

use super::Form;
use crate::error::PageError;

/// `PhabricatorEditEngineConfiguration::LOCK_*`.
const LOCK_VISIBLE: &str = "visible";
const LOCK_LOCKED: &str = "locked";
const LOCK_HIDDEN: &str = "hidden";

/// A field of a form (`PhabricatorEditField`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct Field {
    pub(crate) key: String,
    pub(crate) label: Option<String>,
    /// `getIsFormField()`.
    pub(crate) form: bool,
    /// `getIsReorderable()`.
    pub(crate) reorderable: bool,
    /// `getIsLockable()`.
    pub(crate) lockable: bool,
    /// `getIsHidden()`.
    pub(crate) hidden: bool,
    /// `getIsLocked()`.
    pub(crate) locked: bool,
    /// `getIsDefaultable()`.
    #[serde(default)]
    pub(crate) defaultable: bool,
    /// The field's class.
    #[serde(default)]
    pub(crate) class: String,
}

impl Field {
    /// The header of the field in the reorder dialog: its label, or its
    /// key when it has none.
    pub(crate) fn reorder_header(&self) -> &str {
        self.label.as_deref().unwrap_or(&self.key)
    }

    /// The label of the field in the lock dialog: its label, or its key
    /// when the label is empty (`strlen()`).
    pub(crate) fn lock_label(&self) -> &str {
        match &self.label {
            Some(label) if !label.is_empty() => label,
            _ => &self.key,
        }
    }

    /// The lock the dialog selects (`hidden`, then `locked`, else
    /// `visible`).
    pub(crate) fn lock(&self) -> &'static str {
        if self.hidden {
            LOCK_HIDDEN
        } else if self.locked {
            LOCK_LOCKED
        } else {
            LOCK_VISIBLE
        }
    }
}

#[derive(Deserialize)]
struct Catalog {
    config: Map<String, Value>,
    engines: HashMap<String, Vec<Field>>,
}

fn catalog() -> Option<&'static Catalog> {
    static CATALOG: OnceLock<Option<Catalog>> = OnceLock::new();
    CATALOG
        .get_or_init(|| serde_json::from_str(include_str!("../../catalog/editengine.json")).ok())
        .as_ref()
}

/// The keys of an order (`getStrList()` saved it): a list of strings.
fn order_keys(order: Option<&Value>) -> Result<Vec<&str>, PageError> {
    let unusual = || PageError::Fallback("unusual field orders");
    let values: Vec<&Value> = match order {
        None => Vec::new(),
        Some(Value::Array(list)) => list.iter().collect(),
        Some(Value::Object(map)) if map.is_empty() => Vec::new(),
        Some(_) => return Err(unusual()),
    };
    values
        .into_iter()
        .map(|value| value.as_str().ok_or_else(unusual))
        .collect()
}

/// `getFieldsForConfig()` of `form`, in the form's order.
pub(crate) fn for_form(config: &Config, form: &Form) -> Result<Vec<Field>, PageError> {
    let catalog = catalog().ok_or(PageError::Fallback("a catalog of fields Rust can't read"))?;
    for (key, value) in &catalog.config {
        if config.value(key).is_some_and(|set| set != value) {
            return Err(PageError::Fallback(
                "configuration the catalog of fields doesn't describe",
            ));
        }
    }
    if form.subtype != "default" {
        return Err(PageError::Fallback("forms with a subtype"));
    }
    let mut fields = catalog
        .engines
        .get(&form.engine_key)
        .ok_or(PageError::Fallback("the fields of an engine not ported"))?
        .clone();
    let locks = match form.property("locks") {
        None => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(Value::Array(list)) if list.is_empty() => Map::new(),
        Some(_) => return Err(PageError::Fallback("unusual field locks")),
    };
    for field in &mut fields {
        match locks.get(&field.key) {
            None => {}
            // PHP's `switch` compares loosely.
            Some(Value::String(lock)) => match lock.as_str() {
                LOCK_LOCKED => {
                    field.hidden = false;
                    field.locked |= field.lockable;
                }
                LOCK_HIDDEN => {
                    field.hidden = true;
                    field.locked &= !field.lockable;
                }
                LOCK_VISIBLE => {
                    field.hidden = false;
                    field.locked &= !field.lockable;
                }
                _ => {}
            },
            Some(_) => return Err(PageError::Fallback("unusual field locks")),
        }
    }
    // `reorderFields()`: the fixed fields, those of the order, the rest.
    let order = order_keys(form.property("order"))?;
    let (mut ordered, mut rest): (Vec<Field>, Vec<Field>) =
        fields.into_iter().partition(|field| !field.reorderable);
    for key in order {
        if let Some(index) = rest.iter().position(|field| field.key == key) {
            ordered.push(rest.remove(index));
        }
    }
    ordered.append(&mut rest);
    // The preamble's instructions come first.
    if form
        .property("preamble")
        .and_then(Value::as_str)
        .is_some_and(|preamble| !preamble.is_empty())
    {
        ordered.insert(
            0,
            Field {
                key: "config.preamble".to_owned(),
                label: None,
                form: true,
                reorderable: false,
                lockable: false,
                hidden: false,
                locked: false,
                // `PhabricatorInstructionsEditField`, whose value is null.
                defaultable: false,
                class: "PhabricatorInstructionsEditField".to_owned(),
            },
        );
    }
    Ok(ordered)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn form(engine: &str, properties: Value) -> Form {
        let mut form = Form::new(&Config::default(), &super::super::ENGINES[2]);
        form.engine_key = engine.to_owned();
        form.properties = properties;
        form
    }

    #[test]
    fn the_catalog_reads() {
        assert!(catalog().is_some());
    }

    #[test]
    fn applies_locks_and_order() {
        let fields = for_form(
            &Config::default(),
            &form(
                "transactions.editengine.config",
                json!({"locks": {"name": "hidden", "preamble": "locked", "nope": "hidden"},
                       "order": ["policy.view", "nope", "name"]}),
            ),
        )
        .unwrap();
        let summary: Vec<(&str, &str)> = fields
            .iter()
            .map(|field| (field.key.as_str(), field.lock()))
            .collect();
        assert_eq!(
            summary,
            [
                ("policy.view", "visible"),
                ("name", "hidden"),
                ("preamble", "locked")
            ]
        );
    }

    #[test]
    fn leaves_unusual_forms_to_php() {
        let config = Config::default();
        for properties in [
            json!({"locks": {"name": true}}),
            json!({"locks": "x"}),
            json!({"order": "name"}),
            json!({"order": [1]}),
        ] {
            assert!(
                for_form(
                    &config,
                    &form("transactions.editengine.config", properties.clone())
                )
                .is_err(),
                "{properties}"
            );
        }
        assert!(for_form(&config, &form("calendar.export", json!([]))).is_err());
    }
}
