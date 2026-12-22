//! What every `*.search` method shares
//! (`PhabricatorApplicationSearchEngine::buildConduitResponse()`): reading
//! constraints with the Conduit parameter types, the attachments asked
//! for, the builtin `newest` and `oldest` orders, and the response.
//!
//! The parameter types follow `ConduitParameterType`: `strict` is
//! `ConduitAPIRequest::getIsStrictlyTyped()`, false when parameters came
//! as form fields, where integers and booleans may be strings.

use serde_json::{Map, Value, json};

use crate::pager::{self, Paged, Paging};
use crate::{ApiRequest, MethodError};

/// `raiseValidationException()`.
fn invalid(key: &str, message: &str) -> MethodError {
    pager::core_error(format!("Error while reading \"{key}\": {message}"))
}

/// The `constraints` of a request, which must all be in `valid` (the keys
/// of `getValidConstraintKeys()`, aliases included).
#[derive(Debug, Default)]
pub struct Constraints {
    entries: Map<String, Value>,
}

impl Constraints {
    /// Reads `constraints`: a map (or an empty list, which PHP decodes the
    /// same way); an unknown key is an error.
    pub fn parse(value: Option<&Value>, valid: &[&str]) -> Result<Self, MethodError> {
        let entries: Vec<(String, &Value)> = match value {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Object(map)) => map
                .iter()
                .map(|(key, value)| (key.clone(), value))
                .collect(),
            Some(Value::Array(list)) => list
                .iter()
                .enumerate()
                .map(|(index, value)| (index.to_string(), value))
                .collect(),
            Some(_) => return Err(MethodError::Unsupported("constraints which are not a map")),
        };
        if let Some((key, _)) = entries
            .iter()
            .find(|(key, _)| !valid.contains(&key.as_str()))
        {
            return Err(pager::core_error(format!(
                "Constraint \"{key}\" is not a valid constraint for this query."
            )));
        }
        Ok(Self {
            entries: entries
                .into_iter()
                .map(|(key, value)| (key, value.clone()))
                .collect(),
        })
    }

    /// The value of a constraint, by key or alias (the first given).
    pub fn get(&self, keys: &[&str]) -> Option<(&str, &Value)> {
        keys.iter()
            .find_map(|key| self.entries.get_key_value(*key))
            .map(|(key, value)| (key.as_str(), value))
    }

    /// Whether any of these constraints is given.
    pub fn has(&self, keys: &[&str]) -> bool {
        self.get(keys).is_some()
    }
}

/// `ConduitListParameterType`: a list, nonempty unless `allow_empty`.
pub fn list<'v>(
    key: &str,
    value: &'v Value,
    allow_empty: bool,
) -> Result<&'v [Value], MethodError> {
    match value {
        Value::Array(list) if list.is_empty() && !allow_empty => Err(invalid(
            key,
            "Expected a nonempty list, but value is an empty list.",
        )),
        Value::Array(list) => Ok(list),
        // PHP decodes {"0": ...} into a list.
        Value::Object(map)
            if map
                .keys()
                .all(|key| key.bytes().all(|b| b.is_ascii_digit())) =>
        {
            Err(MethodError::Unsupported("constraint lists sent as objects"))
        }
        Value::Object(_) => Err(invalid(key, "Expected a list, but value is an object.")),
        _ => Err(invalid(key, "Expected a list, but value is not a list.")),
    }
}

/// `parseStringValue()`.
pub fn string(key: &str, value: &Value) -> Result<String, MethodError> {
    value
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| invalid(key, "Expected string, got something else."))
}

/// `parseIntValue()`.
pub fn int(key: &str, value: &Value, strict: bool) -> Result<i64, MethodError> {
    match value {
        Value::Number(number) if !number.is_f64() => number
            .as_i64()
            .ok_or(MethodError::Unsupported("huge integers")),
        Value::String(text)
            if !strict && !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) =>
        {
            text.parse().map_err(|_| invalid(key, "Integer overflow."))
        }
        _ => Err(invalid(key, "Expected integer, got something else.")),
    }
}

/// `parseBoolValue()`.
pub fn bool(key: &str, value: &Value, strict: bool) -> Result<bool, MethodError> {
    match value {
        Value::Bool(value) => Ok(*value),
        Value::String(text) if !strict => match text.to_lowercase().as_str() {
            "0" | "false" => Ok(false),
            "1" | "true" => Ok(true),
            _ => Err(invalid(
                key,
                "Expected boolean (true or false), got something else.",
            )),
        },
        _ => Err(invalid(
            key,
            "Expected boolean (true or false), got something else.",
        )),
    }
}

/// `ConduitStringListParameterType` and `ConduitPHIDListParameterType`.
pub fn string_list(
    key: &str,
    value: &Value,
    allow_empty: bool,
) -> Result<Vec<String>, MethodError> {
    list(key, value, allow_empty)?
        .iter()
        .enumerate()
        .map(|(index, item)| string(&format!("{key}[{index}]"), item))
        .collect()
}

/// `ConduitIntListParameterType`.
pub fn int_list(key: &str, value: &Value, strict: bool) -> Result<Vec<i64>, MethodError> {
    list(key, value, false)?
        .iter()
        .enumerate()
        .map(|(index, item)| int(&format!("{key}[{index}]"), item, strict))
        .collect()
}

/// PHIDs of one type as given, for the parameter types which also take
/// names and functions (`ConduitUserListParameterType`, `viewer()`):
/// those are resolved by PHP.
pub fn plain_phids(list: &[Value], prefix: &str) -> Result<Vec<String>, MethodError> {
    list.iter()
        .map(|phid| {
            phid.as_str()
                .filter(|phid| phid.starts_with(prefix))
                .map(str::to_owned)
        })
        .collect::<Option<Vec<_>>>()
        .ok_or(MethodError::Unsupported(
            "constraint values which are not PHIDs",
        ))
}

/// `ConduitEpochParameterType`: a positive integer.
pub fn epoch(key: &str, value: &Value, strict: bool) -> Result<i64, MethodError> {
    if !matches!(value, Value::Number(_) | Value::String(_)) {
        return Err(MethodError::Unsupported("unusual epochs"));
    }
    let epoch = int(key, value, strict)?;
    if epoch <= 0 {
        return Err(invalid(
            key,
            &format!("Epoch timestamp must be larger than 0, got {epoch}."),
        ));
    }
    Ok(epoch)
}

/// `queryKey`: saved and builtin queries are left to PHP.
pub fn check_query_key(request: &ApiRequest<'_>) -> Result<(), MethodError> {
    match request.value("queryKey") {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(key)) if key.is_empty() => Ok(()),
        Some(_) => Err(MethodError::Unsupported("saved or builtin queries")),
    }
}

/// The query `buildConduitResponse()` starts from: an empty
/// `PhabricatorSavedQuery` without `queryKey`, the engine's
/// `buildSavedQueryFromBuiltin()` for a builtin key, or the
/// `search_savedquery` row of another key. The request's constraints are
/// then set over its parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SavedQuery {
    /// `getQueryKey()`, which the response echoes (`query.queryKey`).
    pub key: Option<String>,
    /// The parameters, by search field key.
    pub parameters: Map<String, Value>,
}

/// A search field of an engine whose saved value Conduit can read as a
/// constraint: its field key (the saved parameter), its Conduit key, and
/// whether its datasource evaluates `viewer()` (user fields).
#[derive(Debug, Clone, Copy)]
pub struct SavedField {
    /// The field key, which names the saved parameter.
    pub key: &'static str,
    /// The key of the constraint.
    pub conduit: &'static str,
    /// Whether `viewer()` stands for the viewer's PHID in the field.
    pub viewer: bool,
    /// Why a saved value of the field is left to PHP, if it is.
    pub unported: Option<&'static str>,
}

impl SavedField {
    /// A field whose Conduit key is its key.
    pub const fn new(key: &'static str) -> Self {
        Self {
            key,
            conduit: key,
            viewer: false,
            unported: None,
        }
    }

    /// A field with another Conduit key.
    pub const fn conduit(key: &'static str, conduit: &'static str) -> Self {
        Self {
            key,
            conduit,
            viewer: false,
            unported: None,
        }
    }

    /// A user field: `viewer()` is the viewer.
    #[must_use]
    pub const fn users(mut self) -> Self {
        self.viewer = true;
        self
    }

    /// A date field, whose saved value is text PHP parses
    /// (`PhabricatorTime::parseLocalTime()`): left to PHP.
    #[must_use]
    pub const fn dates(self) -> Self {
        self.unported("saved queries with dates")
    }

    /// A field whose saved value is left to PHP.
    #[must_use]
    pub const fn unported(mut self, reason: &'static str) -> Self {
        self.unported = Some(reason);
        self
    }
}

/// Whether a saved value is empty, so that its field adds no condition
/// (`if ($map[...])` of `buildQueryFromParameters()`; three-state fields
/// keep `false`).
fn is_empty_value(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        Value::Array(list) => list.is_empty(),
        Value::Object(map) => map.is_empty(),
        _ => false,
    }
}

/// `(int)` of a saved `limit`; `None` for values Rust doesn't cast.
fn saved_limit(value: &Value) -> Option<i64> {
    match value {
        Value::Null | Value::Bool(false) => Some(0),
        Value::Bool(true) => Some(1),
        Value::Number(number) => number.as_i64(),
        Value::String(text) => pager::intval(text),
        _ => None,
    }
}

impl SavedQuery {
    /// The query of the request's `queryKey`. `builtin` gives the
    /// parameters of the engine's builtin query of a key
    /// (`buildSavedQueryFromBuiltin()`), or `None` when the key isn't one
    /// of `getBuiltinQueries()` for the viewer. Another key loads its
    /// `search_savedquery` row (`PhabricatorSavedQueryQuery`, which any
    /// viewer sees); a key nobody saved is PHP's exception. A row of
    /// another engine is left to PHP (its fields read what they know of
    /// it).
    pub async fn load(
        request: &ApiRequest<'_>,
        engine_class: &str,
        builtin: impl FnOnce(&str) -> Option<Vec<(&'static str, Value)>>,
    ) -> Result<Self, MethodError> {
        Self::load_in(request, &request.params, engine_class, builtin).await
    }

    /// [`Self::load()`] for the parameters `params` of a call the method
    /// makes itself.
    pub async fn load_in(
        request: &ApiRequest<'_>,
        params: &Map<String, Value>,
        engine_class: &str,
        builtin: impl FnOnce(&str) -> Option<Vec<(&'static str, Value)>>,
    ) -> Result<Self, MethodError> {
        let key = match params.get("queryKey") {
            None | Some(Value::Null) => return Ok(Self::default()),
            Some(Value::String(key)) if key.is_empty() => return Ok(Self::default()),
            Some(Value::String(key)) => key.clone(),
            Some(_) => return Err(MethodError::Unsupported("query keys which are not strings")),
        };
        if let Some(parameters) = builtin(&key) {
            return Ok(Self {
                key: Some(key),
                parameters: parameters
                    .into_iter()
                    .map(|(name, value)| (name.to_owned(), value))
                    .collect(),
            });
        }
        let database = &request.context.database;
        let sql = format!(
            "SELECT engineClassName, parameters, queryKey FROM {} WHERE queryKey = ?",
            database.table("search", "search_savedquery")
        );
        let row = phab_db::sqlx::query(&sql)
            .bind(key.as_str())
            .fetch_optional(database.pool())
            .await?;
        let Some(row) = row else {
            return Err(pager::core_error(format!(
                "Query key \"{key}\" does not correspond to a valid query."
            )));
        };
        if phab_db::rows::text(&row, "engineClassName")? != engine_class {
            return Err(MethodError::Unsupported(
                "saved queries of another search engine",
            ));
        }
        let parameters = match serde_json::from_str(&phab_db::rows::text(&row, "parameters")?) {
            Ok(Value::Object(map)) => map,
            // PHP decodes an empty list as an empty map.
            Ok(Value::Array(list)) if list.is_empty() => Map::new(),
            _ => return Err(MethodError::Unsupported("unusual saved query parameters")),
        };
        // getPageSize(): a saved limit this large stays the page size of a
        // call without one (setPagerLimitForConduit()).
        if params.get("limit").is_none_or(Value::is_null)
            && parameters
                .get("limit")
                .is_some_and(|limit| saved_limit(limit).is_none_or(|limit| limit >= 0xffff))
        {
            return Err(MethodError::Unsupported("saved queries with a huge limit"));
        }
        Ok(Self {
            key: Some(phab_db::rows::text(&row, "queryKey")?),
            parameters,
        })
    }

    /// A parameter, unless empty.
    pub fn parameter(&self, key: &str) -> Option<&Value> {
        self.parameters
            .get(key)
            .filter(|value| !is_empty_value(value))
    }

    /// The constraints to read: the request's, over the saved parameters
    /// of `fields` which aren't empty, as Conduit constraints (the
    /// request's come first, in their order). Without saved parameters,
    /// the request's value as it is.
    pub fn constraints(
        &self,
        request: &ApiRequest<'_>,
        fields: &[SavedField],
    ) -> Result<Option<Value>, MethodError> {
        self.constraints_in(request, &request.params, fields)
    }

    /// [`Self::constraints()`] for the parameters `params` of a call the
    /// method makes itself.
    pub fn constraints_in(
        &self,
        request: &ApiRequest<'_>,
        params: &Map<String, Value>,
        fields: &[SavedField],
    ) -> Result<Option<Value>, MethodError> {
        let given = params.get("constraints");
        let saved: Vec<(&SavedField, &Value)> = fields
            .iter()
            .filter_map(|field| Some((field, self.parameter(field.key)?)))
            .collect();
        if saved.is_empty() {
            return Ok(given.cloned());
        }
        let mut merged = match given {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(map)) => map.clone(),
            Some(Value::Array(list)) if list.is_empty() => Map::new(),
            // PHP's errors name the request's keys: left as they are.
            Some(other) => return Ok(Some(other.clone())),
        };
        let viewer = request.viewer.phid.as_ref().map(|phid| phid.as_str());
        for (field, value) in saved {
            if merged.contains_key(field.conduit) {
                continue;
            }
            if let Some(reason) = field.unported {
                return Err(MethodError::Unsupported(reason));
            }
            let value = match (field.viewer, value, viewer) {
                (true, Value::Array(list), Some(viewer)) => Value::Array(
                    list.iter()
                        .map(|item| match item.as_str() {
                            Some("viewer()") => json!(viewer),
                            _ => item.clone(),
                        })
                        .collect(),
                ),
                _ => value.clone(),
            };
            merged.insert(field.conduit.to_owned(), value);
        }
        Ok(Some(Value::Object(merged)))
    }

    /// The saved `order`, when it is one of the builtin orders' keys or
    /// aliases (`buildQueryFromSavedQuery()` takes the first builtin order
    /// otherwise).
    pub fn order(&self, orders: &Orders) -> Option<&str> {
        self.parameter("order")
            .and_then(Value::as_str)
            .filter(|order| orders.builtin(order).is_some())
    }

    /// Sets `query.queryKey` of a response.
    pub fn echo(&self, response: &mut Value) {
        response["query"]["queryKey"] = json!(self.key);
    }
}

/// A builtin order of a query (`getBuiltinOrders()`): its key, its
/// aliases and its order vector.
#[derive(Debug, Clone, Copy)]
pub struct BuiltinOrder {
    /// The key.
    pub key: &'static str,
    /// The other keys naming it.
    pub aliases: &'static [&'static str],
    /// The order vector.
    pub vector: &'static [&'static str],
}

/// An orderable column (`getOrderableColumns()`): its key, whether its
/// values are unique, and whether it is a Ferret column (dropped from the
/// vector of a query without fulltext constraint).
#[derive(Debug, Clone, Copy)]
pub struct Orderable {
    /// The order key.
    pub key: &'static str,
    /// `'unique'`.
    pub unique: bool,
    /// `'requires-ferret'`.
    pub ferret: bool,
}

/// The `newest` and `oldest` orders every query has.
pub const ID_ORDERS: &[BuiltinOrder] = &[
    BuiltinOrder {
        key: "newest",
        aliases: &["created"],
        vector: &["id"],
    },
    BuiltinOrder {
        key: "oldest",
        aliases: &[],
        vector: &["-id"],
    },
];

/// The `relevance` order of queries with a Ferret engine.
pub const RELEVANCE: BuiltinOrder = BuiltinOrder {
    key: "relevance",
    aliases: &[],
    vector: &["rank", "fulltext-modified", "id"],
};

/// The builtin orders of a query with a Ferret engine but no other
/// order.
pub const ID_FERRET_ORDERS: &[BuiltinOrder] = &[ID_ORDERS[0], ID_ORDERS[1], RELEVANCE];

/// The orderable columns of such a query.
pub const ID_FERRET_COLUMNS: &[Orderable] = &[
    ID_COLUMN,
    FERRET_COLUMNS[0],
    FERRET_COLUMNS[1],
    FERRET_COLUMNS[2],
];

/// The `id` column.
pub const ID_COLUMN: Orderable = Orderable {
    key: "id",
    unique: true,
    ferret: false,
};

/// The Ferret columns, after `id` in `getOrderableColumns()`.
pub const FERRET_COLUMNS: [Orderable; 3] = [
    Orderable {
        key: "rank",
        unique: false,
        ferret: true,
    },
    Orderable {
        key: "fulltext-created",
        unique: false,
        ferret: true,
    },
    Orderable {
        key: "fulltext-modified",
        unique: false,
        ferret: true,
    },
];

/// The orders of a query: `setOrder()` and `setOrderVector()`, as
/// `setQueryOrderForConduit()` calls them.
#[derive(Debug, Clone, Copy)]
pub struct Orders {
    /// The PHP class of the query, for its errors.
    pub query_class: &'static str,
    /// `getBuiltinOrders()`, in their order: the first is the one
    /// `buildQueryFromSavedQuery()` picks.
    pub builtins: &'static [BuiltinOrder],
    /// `getOrderableColumns()`, in their order.
    pub orderable: &'static [Orderable],
}

/// How a query is ordered: the builtin order its effective vector is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedOrder {
    /// The key of the builtin order.
    pub key: &'static str,
}

impl Orders {
    /// The orders of a query which only has `newest` and `oldest`.
    pub const fn ids(query_class: &'static str) -> Self {
        Self {
            query_class,
            builtins: ID_ORDERS,
            orderable: &[ID_COLUMN],
        }
    }

    /// The orders of a query with a Ferret engine and no other order.
    pub const fn ids_and_relevance(query_class: &'static str) -> Self {
        Self {
            query_class,
            builtins: ID_FERRET_ORDERS,
            orderable: ID_FERRET_COLUMNS,
        }
    }

    /// The builtin order named by a key or an alias.
    pub fn builtin(&self, name: &str) -> Option<&'static BuiltinOrder> {
        self.builtins
            .iter()
            .find(|order| order.key == name || order.aliases.contains(&name))
    }

    /// The order of a query: the request's `order` (a builtin order's key
    /// or alias, or an order vector), else the saved query's, else the
    /// first builtin order. `fulltext` is whether the query has a Ferret
    /// constraint, and `cursor` whether it starts from a cursor.
    ///
    /// An order vector is checked like `setOrderVector()`; one which is
    /// not, once its Ferret columns are dropped (`getQueryableOrderVector()`),
    /// the vector of a builtin order is left to PHP, as are Ferret orders
    /// of fulltext queries and Ferret vectors with a cursor (PHP reads the
    /// cursor's ranking columns).
    pub fn resolve(
        &self,
        order: Option<&Value>,
        saved: Option<&str>,
        fulltext: bool,
        cursor: bool,
    ) -> Result<ResolvedOrder, MethodError> {
        let vector: Vec<String> = match order {
            None | Some(Value::Null) => {
                let order = saved
                    .and_then(|name| self.builtin(name))
                    .unwrap_or(&self.builtins[0]);
                order.vector.iter().map(|item| (*item).to_owned()).collect()
            }
            Some(Value::String(name)) => self.named(name)?,
            Some(Value::Number(number)) if !number.is_f64() => self.named(&number.to_string())?,
            Some(Value::Bool(value)) => self.named(if *value { "1" } else { "" })?,
            Some(Value::Array(list)) => self.vector(
                list.iter()
                    .enumerate()
                    .map(|(index, item)| (index.to_string(), item)),
            )?,
            Some(Value::Object(map)) => {
                self.vector(map.iter().map(|(key, item)| (key.clone(), item)))?
            }
            Some(_) => return Err(MethodError::Unsupported("unusual orders")),
        };
        let has_ferret = vector.iter().any(|item| {
            self.column(item.trim_start_matches('-'))
                .is_some_and(|column| column.ferret)
        });
        if has_ferret && fulltext {
            return Err(MethodError::Unsupported("the relevance order"));
        }
        if has_ferret && cursor {
            return Err(MethodError::Unsupported(
                "the relevance order with a cursor",
            ));
        }
        let queryable = |vector: &[&str]| -> Vec<String> {
            vector
                .iter()
                .filter(|item| {
                    fulltext
                        || !self
                            .column(item.trim_start_matches('-'))
                            .is_some_and(|column| column.ferret)
                })
                .map(|item| (*item).to_owned())
                .collect()
        };
        let wanted = queryable(&vector.iter().map(String::as_str).collect::<Vec<_>>());
        // A Ferret order is another builtin order without its Ferret
        // columns.
        self.builtins
            .iter()
            .filter(|order| {
                order.vector.iter().all(|item| {
                    !self
                        .column(item.trim_start_matches('-'))
                        .is_some_and(|column| column.ferret)
                })
            })
            .find(|order| queryable(order.vector) == wanted)
            .map(|order| ResolvedOrder { key: order.key })
            .ok_or(MethodError::Unsupported("order vectors not ported"))
    }

    fn column(&self, key: &str) -> Option<&Orderable> {
        self.orderable.iter().find(|column| column.key == key)
    }

    /// `setOrder()`.
    fn named(&self, name: &str) -> Result<Vec<String>, MethodError> {
        match self.builtin(name) {
            Some(order) => Ok(order.vector.iter().map(|item| (*item).to_owned()).collect()),
            None => Err(pager::core_error(format!(
                "Query \"{}\" does not support a builtin order \"{name}\". Supported orders \
                 are: {}.",
                self.query_class,
                self.builtins
                    .iter()
                    .flat_map(|order| std::iter::once(&order.key).chain(order.aliases))
                    .copied()
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
        }
    }

    /// `PhabricatorQueryOrderVector::newFromVector()` and
    /// `setOrderVector()`'s checks.
    fn vector<'v>(
        &self,
        items: impl Iterator<Item = (String, &'v Value)>,
    ) -> Result<Vec<String>, MethodError> {
        let items: Vec<(String, &Value)> = items.collect();
        if items.is_empty() {
            return Err(pager::core_error(
                "An order vector must not be empty.".to_owned(),
            ));
        }
        let mut vector: Vec<String> = Vec::new();
        let mut keys: Vec<&str> = Vec::new();
        for (key, item) in &items {
            let Some(scalar) = item.as_str() else {
                let kind = match item {
                    Value::Null => "NULL",
                    Value::Bool(_) => "boolean",
                    Value::Number(number) if number.is_f64() => "double",
                    Value::Number(_) => "integer",
                    _ => "array",
                };
                return Err(pager::core_error(format!(
                    "Value with key \"{key}\" in order vector is not a string (it has type \
                     \"{kind}\"). An order vector must contain only strings."
                )));
            };
            let order_key = scalar.strip_prefix('-').unwrap_or(scalar);
            if keys.contains(&order_key) {
                if items.iter().any(|(_, item)| !item.is_string()) {
                    return Err(MethodError::Unsupported(
                        "order vectors with values of other types",
                    ));
                }
                let given: Vec<&str> = items.iter().filter_map(|(_, item)| item.as_str()).collect();
                return Err(pager::core_error(format!(
                    "Order vector \"{}\" specifies order \"{order_key}\" twice. Each component \
                     of an ordering must be unique.",
                    given.join(", ")
                )));
            }
            keys.push(order_key);
            vector.push(scalar.to_owned());
        }
        let mut unique = Vec::new();
        for key in &keys {
            let Some(column) = self.column(key) else {
                return Err(pager::core_error(format!(
                    "This query (\"{}\") does not support sorting by order key \"{key}\". \
                     Supported orders are: {}.",
                    self.query_class,
                    self.orderable
                        .iter()
                        .map(|column| column.key)
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            };
            unique.push((*key, column.unique));
        }
        let as_string = vector.join(", ");
        if let Some((last, false)) = unique.last() {
            return Err(pager::core_error(format!(
                "Order vector \"{as_string}\" is invalid: the last column in an order must be a \
                 column with unique values, but \"{last}\" is not unique."
            )));
        }
        if let Some((key, _)) = unique[..unique.len() - 1]
            .iter()
            .find(|(_, is_unique)| *is_unique)
        {
            return Err(pager::core_error(format!(
                "Order vector \"{as_string}\" is invalid: only the last column in an order may \
                 be unique, but \"{key}\" is a unique column and not the last column in the \
                 order."
            )));
        }
        Ok(vector)
    }
}

/// The attachments asked for, in the order of the request:
/// `array_select_keys()` keeps the keys which are attachments, whatever
/// their value.
pub fn requested_attachments(
    value: Option<&Value>,
    known: &[&'static str],
) -> Result<Vec<&'static str>, MethodError> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(list)) if list.is_empty() => Ok(Vec::new()),
        Some(Value::Object(map)) => Ok(map
            .keys()
            .filter_map(|key| known.iter().find(|known| **known == key))
            .copied()
            .collect()),
        Some(_) => Err(MethodError::Unsupported("attachments which are not a map")),
    }
}

/// The builtin orders every query has: `newest` (alias `created`), the
/// default, and `oldest`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdOrder {
    /// By decreasing ID.
    Newest,
    /// By increasing ID.
    Oldest,
}

impl IdOrder {
    /// The `order` parameter. `supported` lists the query's builtin orders
    /// and aliases for PHP's error, in its order; the other orders it
    /// names, and order vectors, are left to PHP.
    pub fn parse(
        value: Option<&Value>,
        query_class: &str,
        supported: &[&str],
    ) -> Result<Self, MethodError> {
        let key = match value {
            None | Some(Value::Null) => return Ok(Self::Newest),
            Some(Value::String(key)) => key.as_str(),
            Some(_) => return Err(MethodError::Unsupported("order vectors")),
        };
        match key {
            "newest" | "created" => Ok(Self::Newest),
            "oldest" => Ok(Self::Oldest),
            other if supported.contains(&other) => {
                Err(MethodError::Unsupported("an order not ported"))
            }
            other => Err(pager::core_error(format!(
                "Query \"{query_class}\" does not support a builtin order \"{other}\". \
                 Supported orders are: {}.",
                supported.join(", ")
            ))),
        }
    }

    /// The order of a query whose builtin orders are `newest` and
    /// `oldest` (and `relevance` with a Ferret engine, which is `newest`
    /// without fulltext constraint): the request's
    /// `order`, else the saved query's, as [`Orders::resolve()`] reads
    /// them. `fulltext` is whether the query has a Ferret constraint.
    pub fn resolve(
        request: &ApiRequest<'_>,
        saved: &SavedQuery,
        orders: &Orders,
        fulltext: bool,
    ) -> Result<Self, MethodError> {
        let order = orders.resolve(
            request.value("order"),
            saved.order(orders),
            fulltext,
            has_cursor(request),
        )?;
        Ok(if order.key == "oldest" {
            Self::Oldest
        } else {
            Self::Newest
        })
    }

    /// Whether going forward means decreasing IDs.
    pub fn descending(self) -> bool {
        self == Self::Newest
    }
}

/// Whether the request pages from a cursor (`after` or `before`), as
/// `executeWithCursorPager()` reads them.
pub fn has_cursor(request: &ApiRequest<'_>) -> bool {
    has_cursor_in(&request.params)
}

/// [`has_cursor()`] for the parameters of a call the method makes itself.
pub fn has_cursor_in(params: &Map<String, Value>) -> bool {
    ["after", "before"].iter().any(|key| {
        params
            .get(*key)
            .is_some_and(|value| !matches!(value, Value::Null | Value::Bool(false)) && value != "")
    })
}

/// The `ORDER BY` and the cursor condition of a query in ID order:
/// `(comparison, direction)`, like `id < ?` and `DESC`.
pub fn id_paging(order: IdOrder, direction: pager::Direction) -> (&'static str, &'static str) {
    if order.descending() == (direction == pager::Direction::Forward) {
        ("<", "DESC")
    } else {
        (">", "ASC")
    }
}

/// The joins and conditions of a query, with the values they bind, built
/// up like `buildJoinClauseParts()` and `buildWhereClauseParts()`.
#[derive(Debug, Default, Clone)]
pub struct Clauses {
    joins: Vec<String>,
    join_binds: Vec<Value>,
    conditions: Vec<String>,
    binds: Vec<Value>,
}

impl Clauses {
    /// Adds a join and the values its placeholders bind.
    pub fn join(&mut self, sql: String, binds: impl IntoIterator<Item = Value>) {
        self.joins.push(sql);
        self.join_binds.extend(binds);
    }

    /// Adds a condition and the values its placeholders bind.
    pub fn condition(&mut self, sql: impl Into<String>, binds: impl IntoIterator<Item = Value>) {
        self.conditions.push(sql.into());
        self.binds.extend(binds);
    }

    /// Adds `column IN (...)`.
    pub fn in_list(&mut self, column: &str, values: impl IntoIterator<Item = Value>) {
        let values: Vec<Value> = values.into_iter().collect();
        self.condition(
            format!("{column} IN ({})", phab_db::placeholders(values.len())),
            values,
        );
    }

    /// Whether the query joins other tables, and so must group its rows.
    pub fn has_joins(&self) -> bool {
        !self.joins.is_empty()
    }

    /// The query: `select` (`SELECT ... FROM ...`), the joins, the
    /// conditions (each in parentheses, like `%LA`), then `tail` (`GROUP
    /// BY`, `ORDER BY`, `LIMIT`).
    pub fn sql(&self, select: &str, tail: &str) -> String {
        let mut sql = select.to_owned();
        for join in &self.joins {
            sql.push(' ');
            sql.push_str(join);
        }
        if !self.conditions.is_empty() {
            sql.push_str(" WHERE ");
            let conditions: Vec<String> = self
                .conditions
                .iter()
                .map(|condition| format!("({condition})"))
                .collect();
            sql.push_str(&conditions.join(" AND "));
        }
        sql.push_str(tail);
        sql
    }

    /// Binds the values of the joins, then of the conditions, to `query`.
    pub fn bind<'q>(
        &'q self,
        mut query: phab_db::sqlx::query::Query<
            'q,
            phab_db::sqlx::MySql,
            phab_db::sqlx::mysql::MySqlArguments,
        >,
    ) -> phab_db::sqlx::query::Query<'q, phab_db::sqlx::MySql, phab_db::sqlx::mysql::MySqlArguments>
    {
        for bind in self.join_binds.iter().chain(&self.binds) {
            query = match bind {
                Value::String(text) => query.bind(text.as_str()),
                other => query.bind(other.as_i64()),
            };
        }
        query
    }
}

/// JSON values of strings, for [`Clauses`].
pub fn strings(values: &[String]) -> Vec<Value> {
    values.iter().map(|value| json!(value)).collect()
}

/// The response: `data`, empty `maps`, the saved query's `queryKey`, and
/// the cursor of the page, whose `after` and `before` are the IDs of
/// `page`'s neighbours.
pub fn response<T>(
    request: &ApiRequest<'_>,
    saved: &SavedQuery,
    data: &[Value],
    paging: &Paging,
    page: &Paged<T>,
    id: impl Fn(&T) -> String,
) -> Value {
    json!({
        "data": data,
        "maps": {},
        "query": {"queryKey": saved.key},
        "cursor": {
            "limit": paging.size.shown,
            "after": page.next.as_ref().map(&id),
            "before": page.previous.as_ref().map(&id),
            "order": request.value("order").cloned().unwrap_or(Value::Null),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(message: &str) -> MethodError {
        pager::core_error(message.to_owned())
    }

    #[test]
    fn constraints_must_be_known() {
        let value = json!({"ids": [1], "nope": 1});
        assert_eq!(
            Constraints::parse(Some(&value), &["ids"]).unwrap_err(),
            error("Constraint \"nope\" is not a valid constraint for this query.")
        );
        let value = json!(["x"]);
        assert_eq!(
            Constraints::parse(Some(&value), &["ids"]).unwrap_err(),
            error("Constraint \"0\" is not a valid constraint for this query.")
        );
        let value = json!({"username": ["a"]});
        let constraints = Constraints::parse(Some(&value), &["usernames", "username"]).unwrap();
        assert_eq!(
            constraints
                .get(&["usernames", "username"])
                .map(|(key, _)| key),
            Some("username")
        );
    }

    #[test]
    fn values_parse_like_php() {
        assert_eq!(int("k", &json!("12"), false), Ok(12));
        assert_eq!(
            int("k", &json!("12"), true),
            Err(error(
                "Error while reading \"k\": Expected integer, got something else."
            ))
        );
        assert_eq!(bool("k", &json!("TRUE"), false), Ok(true));
        assert_eq!(
            bool("k", &json!(1), false),
            Err(error(
                "Error while reading \"k\": Expected boolean (true or false), got something else."
            ))
        );
        assert_eq!(
            string_list("k", &json!(["a", 1]), false),
            Err(error(
                "Error while reading \"k[1]\": Expected string, got something else."
            ))
        );
        assert_eq!(
            string_list("k", &json!([]), false),
            Err(error(
                "Error while reading \"k\": Expected a nonempty list, but value is an empty list."
            ))
        );
        assert_eq!(string_list("k", &json!([]), true), Ok(vec![]));
        assert_eq!(
            epoch("k", &json!(0), true),
            Err(error(
                "Error while reading \"k\": Epoch timestamp must be larger than 0, got 0."
            ))
        );
    }

    #[test]
    fn id_orders() {
        let supported = ["newest", "created", "oldest", "relevance"];
        assert_eq!(IdOrder::parse(None, "Q", &supported), Ok(IdOrder::Newest));
        assert_eq!(
            IdOrder::parse(Some(&json!("oldest")), "Q", &supported),
            Ok(IdOrder::Oldest)
        );
        assert!(matches!(
            IdOrder::parse(Some(&json!("relevance")), "Q", &supported),
            Err(MethodError::Unsupported(_))
        ));
        assert_eq!(
            IdOrder::parse(Some(&json!("x")), "Q", &supported),
            Err(error(
                "Query \"Q\" does not support a builtin order \"x\". Supported orders are: \
                 newest, created, oldest, relevance."
            ))
        );
    }

    /// `DifferentialRevisionQuery`'s orders.
    const REVISIONS: Orders = Orders {
        query_class: "DifferentialRevisionQuery",
        builtins: &[
            BuiltinOrder {
                key: "newest",
                aliases: &["created", "order-created"],
                vector: &["id"],
            },
            ID_ORDERS[1],
            RELEVANCE,
            BuiltinOrder {
                key: "updated",
                aliases: &["order-modified"],
                vector: &["updated", "id"],
            },
            BuiltinOrder {
                key: "outdated",
                aliases: &[],
                vector: &["-updated", "-id"],
            },
        ],
        orderable: &[
            Orderable {
                key: "updated",
                unique: false,
                ferret: false,
            },
            ID_COLUMN,
            FERRET_COLUMNS[0],
            FERRET_COLUMNS[1],
            FERRET_COLUMNS[2],
        ],
    };

    fn key(order: Value, fulltext: bool, cursor: bool) -> Result<&'static str, MethodError> {
        REVISIONS
            .resolve(Some(&order), None, fulltext, cursor)
            .map(|order| order.key)
    }

    #[test]
    fn orders_and_vectors_like_php() {
        assert_eq!(
            REVISIONS.resolve(None, None, false, false).map(|o| o.key),
            Ok("newest")
        );
        assert_eq!(
            REVISIONS
                .resolve(None, Some("outdated"), false, false)
                .map(|o| o.key),
            Ok("outdated")
        );
        assert_eq!(key(json!("order-modified"), false, false), Ok("updated"));
        assert_eq!(key(json!(["-id"]), false, false), Ok("oldest"));
        assert_eq!(
            key(json!({"a": "updated", "b": "id"}), false, false),
            Ok("updated")
        );
        assert_eq!(
            key(json!(["-updated", "-id"]), false, false),
            Ok("outdated")
        );
        // The Ferret columns are dropped without a fulltext constraint.
        assert_eq!(key(json!("relevance"), false, false), Ok("newest"));
        assert_eq!(
            key(json!(["fulltext-modified", "-id"]), false, false),
            Ok("oldest")
        );
        for (order, fulltext, cursor) in [
            (json!("relevance"), true, false),
            (json!("relevance"), false, true),
            (json!(["-updated", "id"]), false, false),
            (json!(1.5), false, false),
        ] {
            assert!(
                matches!(
                    key(order.clone(), fulltext, cursor),
                    Err(MethodError::Unsupported(_))
                ),
                "{order}"
            );
        }
        for (order, message) in [
            (
                json!("nope"),
                "Query \"DifferentialRevisionQuery\" does not support a builtin order \"nope\". \
                 Supported orders are: newest, created, order-created, oldest, relevance, \
                 updated, order-modified, outdated.",
            ),
            (
                json!(3),
                "Query \"DifferentialRevisionQuery\" does not support a builtin order \"3\". \
                 Supported orders are: newest, created, order-created, oldest, relevance, \
                 updated, order-modified, outdated.",
            ),
            (json!([]), "An order vector must not be empty."),
            (
                json!(["id", 3]),
                "Value with key \"1\" in order vector is not a string (it has type \
                 \"integer\"). An order vector must contain only strings.",
            ),
            (
                json!(["id", "-id"]),
                "Order vector \"id, -id\" specifies order \"id\" twice. Each component of an \
                 ordering must be unique.",
            ),
            (
                json!(["title", "id"]),
                "This query (\"DifferentialRevisionQuery\") does not support sorting by order \
                 key \"title\". Supported orders are: updated, id, rank, fulltext-created, \
                 fulltext-modified.",
            ),
            (
                json!(["-updated"]),
                "Order vector \"-updated\" is invalid: the last column in an order must be a \
                 column with unique values, but \"updated\" is not unique.",
            ),
            (
                json!(["id", "updated"]),
                "Order vector \"id, updated\" is invalid: the last column in an order must be \
                 a column with unique values, but \"updated\" is not unique.",
            ),
        ] {
            assert_eq!(key(order, false, false), Err(error(message)));
        }
    }

    #[test]
    fn unique_columns_come_last() {
        const USERS: Orders = Orders {
            query_class: "PhabricatorPeopleQuery",
            builtins: ID_FERRET_ORDERS,
            orderable: &[
                ID_COLUMN,
                Orderable {
                    key: "username",
                    unique: true,
                    ferret: false,
                },
            ],
        };
        assert_eq!(
            USERS.resolve(Some(&json!(["id", "username"])), None, false, false),
            Err(error(
                "Order vector \"id, username\" is invalid: only the last column in an order \
                 may be unique, but \"id\" is a unique column and not the last column in the \
                 order."
            ))
        );
        assert!(matches!(
            USERS.resolve(Some(&json!(["username"])), None, false, false),
            Err(MethodError::Unsupported(_))
        ));
    }

    #[test]
    fn saved_orders_must_be_builtin() {
        let saved = |order: Value| SavedQuery {
            key: Some("x".to_owned()),
            parameters: [("order".to_owned(), order)].into_iter().collect(),
        };
        assert_eq!(
            saved(json!("order-modified")).order(&REVISIONS),
            Some("order-modified")
        );
        assert_eq!(saved(json!("bogus")).order(&REVISIONS), None);
        assert_eq!(saved(json!("")).order(&REVISIONS), None);
        assert_eq!(saved(json!(["id"])).order(&REVISIONS), None);
    }

    #[test]
    fn saved_limits() {
        assert_eq!(saved_limit(&json!("100000")), Some(100_000));
        assert_eq!(saved_limit(&json!(null)), Some(0));
        assert_eq!(saved_limit(&json!("12abc")), Some(12));
        assert_eq!(saved_limit(&json!("1e9")), None);
    }
}
