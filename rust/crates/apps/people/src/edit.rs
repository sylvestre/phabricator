//! `user.edit` (`UserEditConduitAPIMethod`), the transactions of
//! `PhabricatorUserEditEngine` through `buildConduitResponse()`, and the
//! deprecated `user.enable` and `user.disable`
//! (`UserEnableConduitAPIMethod`, `UserDisableConduitAPIMethod`), which
//! call `user.edit` once per user. All are applied by [`crate::editor`].
//!
//! Ported: `disabled` and `approved` with boolean values and the `title`
//! custom field (`PhabricatorUserTitleField`) with a string, once each, on
//! users given by ID or PHID, and the exceptions of unknown users and of
//! values their parameter type refuses, users named `@<username>`, and
//! the policy exception of creating users (which no one may do through
//! Conduit). Left to PHP: the other custom field transactions
//! (`realName`, `icon`, `blurb`), `mfa` and other monograms.
//! `user.enable`/`user.disable` calls which fail on a user after the first
//! write the users before it, as PHP does, then answer the error.

use phab_conduit::{ApiRequest, Method, MethodError, MethodFuture, edit};
use phab_core::php;
use serde_json::{Value, json};

use crate::APPLICATION;
use crate::editor::{self, Change, Identifier};

fn unsupported(what: &'static str) -> MethodError {
    MethodError::Unsupported(what)
}

/// The ported transactions of the request: their types and raw values.
fn transactions<'a>(request: &'a ApiRequest<'_>) -> Result<Vec<(&'a str, &'a Value)>, MethodError> {
    let Some(Value::Array(transactions)) = request.value("transactions") else {
        return Err(unsupported("unusual transaction lists"));
    };
    transactions
        .iter()
        .map(
            |transaction| match (transaction.get("type"), transaction.get("value")) {
                (Some(Value::String(kind)), Some(value))
                    if matches!(kind.as_str(), "disabled" | "approved" | "title") =>
                {
                    Ok((kind.as_str(), value))
                }
                (Some(Value::String(_)), Some(_)) => Err(unsupported("transactions not ported")),
                _ => Err(unsupported("unusual transactions")),
            },
        )
        .collect()
}

/// The transactions, as the edit types build them once their parameter
/// type (`ConduitBoolParameterType`) reads the values, after the user is
/// loaded (`getConduitTransactions()`).
fn changes(request: &ApiRequest<'_>, raw: &[(&str, &Value)]) -> Result<Vec<Change>, MethodError> {
    raw.iter()
        .map(|(kind, value)| {
            // The title field's `ConduitStringParameterType`: a value which
            // isn't a string is its validation exception.
            if *kind == "title" {
                let title = edit::string(kind, value)?;
                return Ok(Change::Field("user:title", title));
            }
            let value = edit::boolean(kind, value, request.strictly_typed)?;
            Ok(match *kind {
                "disabled" => Change::Disabled(value),
                _ => Change::Approved(value),
            })
        })
        .collect()
}

/// `newObjectFromIdentifier()`: a user by ID or PHID.
async fn load_user(
    request: &ApiRequest<'_>,
    identifier: &Value,
) -> Result<editor::EditedUser, MethodError> {
    let database = &request.context.database;
    let (found, missing) = match identifier {
        Value::Number(number) => match number.as_i64() {
            Some(id) => (
                editor::load_user(database, Identifier::Id(id)).await?,
                edit::Identifier::Id(id),
            ),
            None => return Err(unsupported("identifiers other than IDs and PHIDs")),
        },
        Value::String(text) if text.bytes().all(|byte| byte.is_ascii_digit()) => {
            match text.parse() {
                Ok(id) => (
                    editor::load_user(database, Identifier::Id(id)).await?,
                    edit::Identifier::Id(id),
                ),
                Err(_) => return Err(unsupported("IDs beyond integers")),
            }
        }
        Value::String(text) if text.starts_with("PHID-USER-") => (
            editor::load_user(database, Identifier::Phid(text)).await?,
            edit::Identifier::Phid(text.clone()),
        ),
        // `@<username>`: `PhabricatorPeopleUserPHIDType::loadNamedObjects()`
        // queries the lowercased name, and keeps the users whose lowercased
        // name is the same.
        Value::String(text) if text.len() > 1 && text.starts_with('@') && text.is_ascii() => {
            let name = text[1..].to_ascii_lowercase();
            let found = editor::load_user(database, Identifier::Username(&name))
                .await?
                .filter(|user| user.user_name().to_ascii_lowercase() == name);
            return found.ok_or_else(|| {
                phab_conduit::pager::core_error(format!(
                    "Monogram \"{text}\" does not identify a valid object."
                ))
            });
        }
        Value::String(text) if edit::names_no_object(text) => {
            return Err(phab_conduit::pager::core_error(format!(
                "Monogram \"{text}\" does not identify a valid object."
            )));
        }
        _ => return Err(unsupported("identifiers other than IDs and PHIDs")),
    };
    // `newObjectFromIdentifier()`'s exception.
    found.ok_or_else(|| edit::missing_object(request, &missing))
}

/// `user.edit`.
pub struct UserEdit;

impl UserEdit {
    async fn run(request: &ApiRequest<'_>) -> Result<Value, MethodError> {
        editor::check_environment(request).await?;
        // The list's shape first; its types once the user is loaded.
        edit::raw_transactions(request)?;
        let Some(identifier) = request
            .value("objectIdentifier")
            .filter(|value| php::is_truthy(value))
        else {
            // `requireCreateCapability()`: `getCreateNewObjectPolicy()` is
            // "no one", which administrators don't pass either.
            if request.viewer.phid.is_none() {
                return Err(unsupported("creating users"));
            }
            return Err(edit::policy_exception(
                &request.context.config,
                "Unknown Object (????)",
                (
                    "Can Edit",
                    "You do not have permission to edit this object.",
                ),
                &["By default, no one can take this action."],
            ));
        };
        let user = load_user(request, identifier).await?;
        let raw = transactions(request)?;
        let changes = changes(request, &raw)?;
        let plan = editor::plan(request, user, &changes).await?;
        editor::write(request, &plan).await?;
        let transactions: Vec<Value> = plan
            .transaction_phids()
            .into_iter()
            .map(|phid| json!({"phid": phid}))
            .collect();
        Ok(json!({
            "object": {"id": plan.user_id(), "phid": plan.user_phid()},
            "transactions": transactions,
        }))
    }
}

impl Method for UserEdit {
    fn name(&self) -> &'static str {
        "user.edit"
    }

    fn params(&self) -> &'static [&'static str] {
        &["transactions", "objectIdentifier"]
    }

    fn application(&self) -> Option<phab_conduit::Application> {
        Some(APPLICATION)
    }

    fn execute<'a>(&'a self, request: &'a ApiRequest<'a>) -> MethodFuture<'a> {
        Box::pin(Self::run(request))
    }
}

/// `ERR-PERMISSIONS` of `user.enable` and `user.disable`.
const ERR_PERMISSIONS: &str = "ERR-PERMISSIONS";
/// `ERR-BAD-PHID` of `user.enable` and `user.disable`.
const ERR_BAD_PHID: &str = "ERR-BAD-PHID";
/// Their `defineErrorTypes()`.
const TOGGLE_ERRORS: &[(&str, &str)] = &[
    (ERR_PERMISSIONS, "Only admins can call this method."),
    (ERR_BAD_PHID, "Non existent user PHID."),
];

fn conduit_error(code: &str) -> MethodError {
    MethodError::Conduit {
        code: code.to_owned(),
        info: None,
    }
}

/// `user.enable` and `user.disable`: `user.edit` with a `disabled`
/// transaction on each user, in order.
async fn toggle(request: &ApiRequest<'_>, disabled: bool) -> Result<Value, MethodError> {
    if !request.viewer.is_admin {
        return Err(conduit_error(ERR_PERMISSIONS));
    }
    let phids: Vec<&str> = match request.value("phids") {
        Some(Value::Array(list)) if !list.is_empty() => list
            .iter()
            .map(Value::as_str)
            .collect::<Option<_>>()
            .ok_or_else(|| unsupported("PHIDs which are not strings"))?,
        // `loadAllWhere()`'s `%Ls` refuses empty lists, and other values.
        Some(Value::Array(_)) => {
            return Err(phab_conduit::pager::core_error(
                "Array for %Ls conversion is empty. Query: SELECT * FROM %s WHERE phid IN (%Ls) %Q"
                    .to_owned(),
            ));
        }
        _ => return Err(unsupported("PHID lists which are not lists")),
    };
    let database = &request.context.database;
    let sql = format!(
        "SELECT COUNT(*) AS found FROM {} WHERE phid IN ({})",
        database.table("user", "user"),
        phab_db::placeholders(phids.len())
    );
    let row = phab_db::bind_all(phab_db::sqlx::query(&sql), phids.iter().copied())
        .fetch_one(database.pool())
        .await?;
    let found = phab_db::rows::int(&row, "found")?;
    if usize::try_from(found).ok() != Some(phids.len()) {
        return Err(conduit_error(ERR_BAD_PHID));
    }

    editor::check_environment(request).await?;
    let changes = [Change::Disabled(disabled)];
    let mut plans = Vec::with_capacity(phids.len());
    for (index, phid) in phids.iter().enumerate() {
        let planned = match editor::load_user(database, Identifier::Phid(phid)).await? {
            Some(user) => editor::plan(request, user, &changes).await,
            None => Err(unsupported("users deleted meanwhile")),
        };
        match planned {
            Ok(plan) => plans.push(plan),
            // PHP has applied the edits of the users before, one by one,
            // then fails.
            Err(error @ MethodError::Conduit { .. }) if index > 0 => {
                for plan in &plans {
                    editor::write(request, plan).await?;
                }
                return Err(error);
            }
            Err(error) => return Err(error),
        }
    }
    for plan in &plans {
        editor::write(request, plan).await?;
    }
    Ok(Value::Null)
}

/// `user.enable`.
pub struct UserEnable;

impl Method for UserEnable {
    fn name(&self) -> &'static str {
        "user.enable"
    }

    fn params(&self) -> &'static [&'static str] {
        &["phids"]
    }

    fn application(&self) -> Option<phab_conduit::Application> {
        Some(APPLICATION)
    }

    fn error_types(&self) -> &'static [(&'static str, &'static str)] {
        TOGGLE_ERRORS
    }

    fn execute<'a>(&'a self, request: &'a ApiRequest<'a>) -> MethodFuture<'a> {
        Box::pin(toggle(request, false))
    }
}

/// `user.disable`.
pub struct UserDisable;

impl Method for UserDisable {
    fn name(&self) -> &'static str {
        "user.disable"
    }

    fn params(&self) -> &'static [&'static str] {
        &["phids"]
    }

    fn application(&self) -> Option<phab_conduit::Application> {
        Some(APPLICATION)
    }

    fn error_types(&self) -> &'static [(&'static str, &'static str)] {
        TOGGLE_ERRORS
    }

    fn execute<'a>(&'a self, request: &'a ApiRequest<'a>) -> MethodFuture<'a> {
        Box::pin(toggle(request, true))
    }
}
