//! The Harbormaster queries as `PhabricatorCursorPagedPolicyAwareQuery`
//! runs them: a `WHERE` built from the constraints, the builtin order, and
//! the policy-aware paging of [`pager::execute`].

use std::fmt::Write;
use std::marker::PhantomData;

use phab_conduit::order::{self, Column};
use phab_conduit::pager::{self, Direction, Paged, Paging, PolicyAwareQuery};
use phab_conduit::search::{self, BuiltinOrder, Clauses, Orderable, Orders, SavedQuery};
use phab_conduit::{ApiRequest, MethodError};
use phab_db::rows;
use serde_json::{Map, Value, json};

use crate::storage::{self, Object};

/// The orderable `name` of build plans (`'reverse' => true`).
const PLAN_NAME: Column = Column::new("plan.name").ascending();

/// The builtin orders of `HarbormasterBuildPlanQuery`.
const PLAN_ORDERS: &[BuiltinOrder] = &[
    BuiltinOrder {
        key: "name",
        aliases: &[],
        vector: &["name", "id"],
    },
    search::ID_ORDERS[0],
    search::ID_ORDERS[1],
];

/// The orderable columns of `HarbormasterBuildPlanQuery`.
const PLAN_ORDERABLE: &[Orderable] = &[
    search::ID_COLUMN,
    Orderable {
        key: "name",
        unique: false,
        ferret: false,
    },
];

/// A builtin order (`getBuiltinOrders()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Order {
    /// `newest` (alias `created`), the default: by decreasing ID.
    Newest,
    /// `oldest`: by increasing ID.
    Oldest,
    /// `name`, which only build plans have: by name, then ID.
    Name,
}

impl Order {
    /// The order of a search (`order`, else the saved query's, else the
    /// first builtin one), as [`Orders::resolve()`] reads it. `with_name`
    /// for `HarbormasterBuildPlanQuery`, whose `name` comes first.
    pub(crate) fn resolve(
        params: &Map<String, Value>,
        saved: &SavedQuery,
        query_class: &'static str,
        with_name: bool,
    ) -> Result<Self, MethodError> {
        let orders = if with_name {
            Orders {
                query_class,
                builtins: PLAN_ORDERS,
                orderable: PLAN_ORDERABLE,
            }
        } else {
            Orders::ids(query_class)
        };
        let order = orders.resolve(
            params.get("order"),
            saved.order(&orders),
            false,
            search::has_cursor_in(params),
        )?;
        Ok(match order.key {
            "name" => Self::Name,
            "oldest" => Self::Oldest,
            _ => Self::Newest,
        })
    }

    fn columns(self, id: Column) -> Vec<Column> {
        match self {
            Self::Newest => vec![id],
            Self::Oldest => vec![id.reversed()],
            Self::Name => vec![PLAN_NAME, id],
        }
    }
}

/// A query on the rows of `T`.
pub(crate) struct Query<'a, T> {
    pub(crate) request: &'a ApiRequest<'a>,
    /// The constraints' conditions.
    pub(crate) clauses: Clauses,
    pub(crate) order: Order,
    pub(crate) marker: PhantomData<fn() -> T>,
}

impl<'a, T: Object> Query<'a, T> {
    pub(crate) fn new(request: &'a ApiRequest<'a>, clauses: Clauses, order: Order) -> Self {
        Self {
            request,
            clauses,
            order,
            marker: PhantomData,
        }
    }

    /// `newPagingMapFromPartialObject()`: the values of the order's
    /// columns for the row with ID `id`.
    async fn paging_values(&self, id: u64) -> Result<Vec<Value>, MethodError> {
        if self.order != Order::Name {
            return Ok(vec![json!(id)]);
        }
        let database = &self.request.context.database;
        let sql = format!(
            "SELECT name FROM {} WHERE id = ?",
            database.table("harbormaster", T::TABLE)
        );
        let row = phab_db::sqlx::query(&sql)
            .bind(id)
            .fetch_optional(database.pool())
            .await?
            .ok_or_else(|| MethodError::internal("the cursor's row vanished"))?;
        Ok(vec![json!(rows::text(&row, "name")?), json!(id)])
    }

    /// `executeWithCursorPager()`: the page `paging` asks for, with the
    /// cursors around it.
    pub(crate) async fn page(&self, paging: &Paging) -> Result<Paged<T>, MethodError> {
        let (start, direction) = paging.start();
        let found = pager::execute(self, start, direction, paging.size.value + 1).await?;
        Ok(paging.pager().slice(found))
    }

    /// `execute()` without a limit.
    pub(crate) async fn all(&self) -> Result<Vec<T>, MethodError> {
        let rows = self.load(None, None, Direction::Forward, None).await?;
        T::visible(self.request, rows).await
    }
}

impl<T: Object> PolicyAwareQuery for Query<'_, T> {
    type Row = T;

    const CURSOR_ID_CONDITION: Option<&'static str> = Some(T::CURSOR_ID_CONDITION);

    fn query_class(&self) -> &'static str {
        T::QUERY_CLASS
    }

    fn id(row: &T) -> u64 {
        u64::try_from(row.id()).unwrap_or_default()
    }

    const CURSOR_RAISES_POLICY_EXCEPTIONS: bool = T::CURSOR_RAISES_POLICY_EXCEPTIONS;

    async fn load(
        &self,
        ids: Option<&[u64]>,
        after: Option<u64>,
        direction: Direction,
        limit: Option<usize>,
    ) -> Result<Vec<T>, MethodError> {
        // A cursor's own query has none of the constraints.
        let mut clauses = match ids {
            Some(ids) => {
                let mut clauses = Clauses::default();
                clauses.in_list(T::ID.sql, ids.iter().map(|id| json!(id)));
                clauses
            }
            None => self.clauses.clone(),
        };
        let columns = self.order.columns(T::ID);
        let reversed = direction == Direction::Backward;
        if let Some(after) = after {
            let values = self.paging_values(after).await?;
            if let Some((sql, binds)) = order::paging_clause(&columns, &values, reversed) {
                clauses.condition(sql, binds);
            }
        }
        let mut tail = order::order_by(&columns, reversed);
        if let Some(limit) = limit {
            let _ = write!(tail, " LIMIT {limit}");
        }
        storage::select(&self.request.context.database, &clauses, &tail).await
    }

    async fn filter(&self, rows: Vec<T>) -> Result<Vec<T>, MethodError> {
        T::visible(self.request, rows).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use phab_conduit::pager::core_error;

    fn resolve(
        order: Value,
        saved: &SavedQuery,
        query_class: &'static str,
        with_name: bool,
    ) -> Result<Order, MethodError> {
        let mut params = Map::new();
        params.insert("order".to_owned(), order);
        Order::resolve(&params, saved, query_class, with_name)
    }

    #[test]
    fn orders() {
        let none = SavedQuery::default();
        assert_eq!(resolve(Value::Null, &none, "Q", false), Ok(Order::Newest));
        assert_eq!(resolve(Value::Null, &none, "Q", true), Ok(Order::Name));
        assert_eq!(
            resolve(json!("created"), &none, "Q", false),
            Ok(Order::Newest)
        );
        assert_eq!(resolve(json!("name"), &none, "Q", true), Ok(Order::Name));
        assert_eq!(
            resolve(json!(["-id"]), &none, "Q", false),
            Ok(Order::Oldest)
        );
        assert_eq!(
            resolve(json!(["name", "id"]), &none, "Q", true),
            Ok(Order::Name)
        );
        assert_eq!(
            resolve(json!("name"), &none, "Q", false),
            Err(core_error(
                "Query \"Q\" does not support a builtin order \"name\". Supported orders are: \
                 newest, created, oldest."
                    .to_owned()
            ))
        );
        assert_eq!(
            resolve(json!("x"), &none, "P", true),
            Err(core_error(
                "Query \"P\" does not support a builtin order \"x\". Supported orders are: \
                 name, newest, created, oldest."
                    .to_owned()
            ))
        );
        assert_eq!(
            resolve(json!(["name"]), &none, "P", true),
            Err(core_error(
                "Order vector \"name\" is invalid: the last column in an order must be a column \
                 with unique values, but \"name\" is not unique."
                    .to_owned()
            ))
        );
        // The saved order, unless the request names one.
        let saved = SavedQuery {
            key: Some("k".to_owned()),
            parameters: [("order".to_owned(), json!("oldest"))]
                .into_iter()
                .collect(),
        };
        assert_eq!(resolve(Value::Null, &saved, "Q", false), Ok(Order::Oldest));
        assert_eq!(
            resolve(json!("newest"), &saved, "Q", false),
            Ok(Order::Newest)
        );
        assert_eq!(
            order::order_by(&Order::Name.columns(Column::new("plan.id")), false),
            " ORDER BY plan.name ASC, plan.id DESC"
        );
    }
}
