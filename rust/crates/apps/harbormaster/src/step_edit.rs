//! `harbormaster.step.edit` (`HarbormasterBuildStepEditAPIMethod`): the
//! transactions of `HarbormasterBuildStepEditEngine` on an existing step,
//! applied as `HarbormasterBuildStepEditor` does (no mail, no feed, no
//! Herald).
//!
//! The engine builds no field of its own: its edit types are the custom
//! fields of the step implementation (`HarbormasterBuildStepCoreCustomField`,
//! `custom.<key>`; `PhabricatorAuthMFAEditEngineExtension`, which would add
//! `mfa`, is disabled). A field transaction (`core:customfield`)
//! sets `details[<key>]`; the field reads its value from the step, never
//! from storage, so the old value is always null, every transaction has
//! an effect, and the only validation error, a required field left empty,
//! is a missing field error, which edits drop. Ported: the text and select
//! fields of the implementations of this install, and edits without
//! transactions. Left to PHP: creations from Conduit, unknown
//! implementations, and steps the viewer can't see or edit. The web form
//! (`HarbormasterStepEditController`) edits and creates steps with its
//! own transactions: [`edit_step_from_web()`] and
//! [`create_step_from_web()`].

use phab_conduit::edit::{self, Planned, Publication, RawTransaction};
use phab_conduit::{ApiRequest, Application, Method, MethodError, MethodFuture};
use phab_core::{PhidType, php};
use serde_json::{Map, Value, json};

use crate::object_edit;
use crate::storage::Step;

/// The PHID type of build steps.
const STEP: PhidType = PhidType::new(*b"HMCS");
/// `PhabricatorTransactions::TYPE_CUSTOMFIELD`.
const CUSTOM_FIELD: &str = "core:customfield";
/// `HarbormasterBuildStepCoreCustomField::getStandardCustomFieldNamespace()`.
const NAMESPACE: &str = "harbormaster:core";

fn unsupported(what: &'static str) -> MethodError {
    MethodError::Unsupported(what)
}

/// The fields of `HarbormasterHTTPRequestBuildStepImplementation`
/// (`getFieldSpecifications()`, then the `builtin.wait-for-message` field
/// of the implementations which support waiting for a message; its
/// header has no edit type), by raw key: `text` and `select` fields,
/// whose edit types read a string (`ConduitStringParameterType`).
const HTTP_REQUEST_FIELDS: &[&str] = &[
    "uri",
    "method",
    "content_type",
    "http_body",
    "builtin.wait-for-message",
];

/// The custom fields of an implementation, in order; `None` for the
/// implementations this install doesn't have.
fn fields(class: &str) -> Option<&'static [&'static str]> {
    match class {
        "HarbormasterHTTPRequestBuildStepImplementation" => Some(HTTP_REQUEST_FIELDS),
        "HarbormasterAbortOlderBuildsBuildStepImplementation"
        | "HarbormasterArcLintBuildStepImplementation"
        | "HarbormasterArcUnitBuildStepImplementation"
        | "HarbormasterWaitForPreviousBuildStepImplementation" => Some(&[]),
        _ => None,
    }
}

/// The edit types of the engine for a step of an implementation with
/// these fields (`getModernFieldKey()`: the fields are not builtin).
fn edit_types(fields: &[&str]) -> Vec<String> {
    fields.iter().map(|key| format!("custom.{key}")).collect()
}

/// The transactions of the request and the details they leave.
fn plan_changes(
    fields: &[&str],
    details: &Map<String, Value>,
    raw: &[RawTransaction],
) -> Result<(Vec<Planned>, Map<String, Value>), MethodError> {
    let mut details = details.clone();
    let mut transactions = Vec::new();
    for xaction in raw {
        let kind = xaction.kind.as_str();
        let Some(key) = kind
            .strip_prefix("custom.")
            .and_then(|key| fields.iter().find(|known| **known == key))
        else {
            unreachable!("the types were checked");
        };
        let value = edit::string(kind, &xaction.value)?;
        let mut planned = Planned::new(STEP, CUSTOM_FIELD, (Value::Null, json!(value)));
        planned.metadata.insert(
            "customfield:key".to_owned(),
            json!(format!("std:{NAMESPACE}:{key}")),
        );
        transactions.push(planned);
        details.insert((*key).to_owned(), json!(value));
    }
    Ok((transactions, details))
}

/// Whether the viewer can edit the step's plan, whose policies the step
/// has.
async fn can_edit(request: &ApiRequest<'_>, step: &Step) -> Result<bool, MethodError> {
    let plans = crate::web::plans_by_phid(request, std::slice::from_ref(&step.plan_phid)).await?;
    let Some(plan) = plans.get(&step.plan_phid) else {
        return Ok(false);
    };
    let can_edit = crate::web::can_edit_plans(request, std::slice::from_ref(plan)).await?;
    Ok(can_edit.first().copied().unwrap_or(false))
}

/// The post of `HarbormasterStepDeleteController`: `$step->delete()`,
/// which deletes the row alone (its transactions stay). The actor must be
/// able to edit the step; the request must allow writes.
pub async fn delete_step(request: &ApiRequest<'_>, step: &Step) -> Result<(), MethodError> {
    if !can_edit(request, step).await? {
        return Err(unsupported("steps the viewer can't edit"));
    }
    let database = &request.context.database;
    phab_db::sqlx::query(&format!(
        "DELETE FROM {} WHERE id = ?",
        database.table("harbormaster", "harbormaster_buildstep")
    ))
    .bind(step.id)
    .execute(database.pool())
    .await?;
    Ok(())
}

/// What the edit form of a step posts (`HarbormasterStepEditController`),
/// as PHP's request reads it.
#[derive(Debug, Clone, Default)]
pub struct StepForm {
    /// `getStr('name')`.
    pub name: Option<String>,
    /// `getStr('description')`.
    pub description: Option<String>,
    /// `getArr('dependsOn')`.
    pub depends_on: Vec<String>,
    /// `getStr()` of each custom field (`std:harbormaster:core:<key>`),
    /// by raw key; empty values are `None` (`readValueFromRequest()`).
    pub fields: Map<String, Value>,
}

/// The fields of the implementations whose specification marks them
/// required (`'required' => true`).
fn is_required(class: &str, key: &str) -> bool {
    class == "HarbormasterHTTPRequestBuildStepImplementation" && key == "uri"
}

/// The transactions of the edit form of step `id`: the description, the
/// dependencies, the name (`TYPE_DESCRIPTION`, `TYPE_DEPENDS_ON`,
/// `TYPE_NAME`, in the controller's order), then a field transaction for
/// each custom field, whose old value is always null. Applied with
/// `setContinueOnNoEffect(true)` and a web content source.
///
/// # Errors
///
/// [`MethodError::Unsupported`], before anything is written, for what is
/// left to PHP: steps the viewer can't see or edit, unknown
/// implementations, required fields left empty (PHP's error on the
/// form) and a missing name or description. Dependencies are written as
/// posted: PHP doesn't check them.
pub async fn edit_step_from_web(
    request: &ApiRequest<'_>,
    id: i64,
    form: StepForm,
) -> Result<(), MethodError> {
    edit::require_writes(request)?;
    let step: Step = object_edit::load_object(request, &edit::Identifier::Id(id)).await?;
    if !can_edit(request, &step).await? {
        return Err(unsupported("steps the viewer can't edit"));
    }
    let fields =
        fields(&step.class_name).ok_or_else(|| unsupported("unknown step implementations"))?;
    let (Some(name), Some(description)) = (form.name, form.description) else {
        return Err(unsupported("posts without a name or a description"));
    };
    let current: Vec<String> = match step.details.get("dependsOn") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(list)) => list
            .iter()
            .map(|phid| phid.as_str().map(str::to_owned))
            .collect::<Option<_>>()
            .ok_or_else(|| unsupported("unusual step dependencies"))?,
        Some(_) => return Err(unsupported("unusual step dependencies")),
    };
    let mut details = step.details.clone();
    if current != form.depends_on {
        details.insert("dependsOn".to_owned(), json!(form.depends_on));
    }
    let mut transactions = vec![
        Planned::new(
            STEP,
            "harbormaster:step:description",
            (json!(step.description), json!(description)),
        ),
        Planned::new(
            STEP,
            "harbormaster:step:depends",
            (json!(current), json!(form.depends_on)),
        ),
        Planned::new(
            STEP,
            "harbormaster:step:name",
            (json!(step.name), json!(name)),
        ),
    ];
    for key in fields {
        let value = form.fields.get(*key).cloned().unwrap_or(Value::Null);
        if value.is_null() && is_required(&step.class_name, key) {
            return Err(unsupported("required fields left empty"));
        }
        let mut planned = Planned::new(STEP, CUSTOM_FIELD, (Value::Null, value.clone()));
        planned.metadata.insert(
            "customfield:key".to_owned(),
            json!(format!("std:{NAMESPACE}:{key}")),
        );
        if planned.has_effect() {
            details.insert((*key).to_owned(), value);
        }
        transactions.push(planned);
    }
    // `setContinueOnNoEffect(true)`: what has no effect is dropped, and
    // the step is saved even when nothing is left.
    let transactions: Vec<Planned> = transactions
        .into_iter()
        .filter(Planned::has_effect)
        .collect();

    let actor = crate::writes::actor(request)?;
    let database = &request.context.database;
    let mut publication =
        Publication::new(database, actor, step.phid.as_str().to_owned(), transactions).await?;
    publication.content_source = phab_db::editor::WEB_SOURCE;
    let now = request.now;
    let table = database.table("harbormaster", "harbormaster_buildstep");
    let mut transaction = database.pool().begin().await?;
    object_edit::lock_row(&mut transaction, &table, step.id, &["details"]).await?;
    phab_db::sqlx::query(&format!(
        "UPDATE {table} SET name = ?, description = ?, details = ?, dateModified = ? \
         WHERE id = ?"
    ))
    .bind(&name)
    .bind(&description)
    .bind(php::json_encode(&php::round_trip(&Value::Object(details))))
    .bind(now)
    .bind(step.id)
    .execute(&mut *transaction)
    .await?;
    let table = database.table("harbormaster", "harbormaster_buildsteptransaction");
    publication
        .write_transactions(&mut transaction, &table, now)
        .await?;
    publication
        .schedule(&mut transaction, database, now)
        .await?;
    transaction.commit().await?;
    Ok(())
}

/// Whether the implementation `class` creates steps from the creation form:
/// it is one of this install's, and doesn't require autotargeting
/// (`shouldRequireAutotargeting()`, the Arcanist steps, which only
/// applications create).
pub fn can_create_manually(class: &str) -> bool {
    fields(class).is_some()
        && !matches!(
            class,
            "HarbormasterArcLintBuildStepImplementation"
                | "HarbormasterArcUnitBuildStepImplementation"
        )
}

/// The post of the creation form of a step of implementation `class` in
/// `plan` (`/harbormaster/step/new/<plan>/<class>/`,
/// `HarbormasterStepEditController` with `TYPE_CREATE`): the transactions
/// of [`edit_step_from_web()`], every old value null, after a create
/// transaction; the new row has PHP's defaults (sequence 0, no automatic
/// key) and the details the transactions set. Returns the new step's ID.
///
/// # Errors
///
/// [`MethodError::Unsupported`], before anything is written, for what is
/// left to PHP: plans the viewer can't edit, implementations which
/// aren't created by hand, required fields left empty (PHP's error on the
/// form), and posts without a name or a description. Dependencies are
/// written as posted: PHP doesn't check them.
pub async fn create_step_from_web(
    request: &ApiRequest<'_>,
    plan: &crate::storage::Plan,
    class: &str,
    form: StepForm,
) -> Result<i64, MethodError> {
    edit::require_writes(request)?;
    let can_edit = crate::web::can_edit_plans(request, std::slice::from_ref(plan)).await?;
    if !can_edit.first().copied().unwrap_or(false) {
        return Err(unsupported("plans the viewer can't edit"));
    }
    if !can_create_manually(class) {
        return Err(unsupported("implementations which aren't created by hand"));
    }
    let fields = fields(class).ok_or_else(|| unsupported("unknown step implementations"))?;
    let (Some(name), Some(description)) = (form.name, form.description) else {
        return Err(unsupported("posts without a name or a description"));
    };
    let mut transactions = vec![
        Planned::new(STEP, "harbormaster:step:create", (Value::Null, json!(true))),
        Planned::new(
            STEP,
            "harbormaster:step:description",
            (Value::Null, json!(description)),
        ),
        Planned::new(
            STEP,
            "harbormaster:step:depends",
            (Value::Null, json!(form.depends_on)),
        ),
        Planned::new(STEP, "harbormaster:step:name", (Value::Null, json!(name))),
    ];
    let mut details = Map::new();
    details.insert("dependsOn".to_owned(), json!(form.depends_on));
    for key in fields {
        let value = form.fields.get(*key).cloned().unwrap_or(Value::Null);
        if value.is_null() {
            if is_required(class, key) {
                return Err(unsupported("required fields left empty"));
            }
            // Without effect: dropped.
            continue;
        }
        let mut planned = Planned::new(STEP, CUSTOM_FIELD, (Value::Null, value.clone()));
        planned.metadata.insert(
            "customfield:key".to_owned(),
            json!(format!("std:{NAMESPACE}:{key}")),
        );
        details.insert((*key).to_owned(), value);
        transactions.push(planned);
    }

    let actor = crate::writes::actor(request)?;
    let database = &request.context.database;
    let phid = phab_core::Phid::generate(STEP, None).into_string();
    let mut publication = Publication::new(database, actor, phid.clone(), transactions).await?;
    publication.content_source = phab_db::editor::WEB_SOURCE;
    publication.is_new_object = true;
    let now = request.now;
    let table = database.table("harbormaster", "harbormaster_buildstep");
    let mut transaction = database.pool().begin().await?;
    let inserted = phab_db::sqlx::query(&format!(
        "INSERT INTO {table} (phid, buildPlanPHID, className, details, sequence, dateCreated, \
         dateModified, name, description, stepAutoKey) VALUES (?, ?, ?, ?, 0, ?, ?, ?, ?, NULL)"
    ))
    .bind(&phid)
    .bind(plan.phid.as_str())
    .bind(class)
    .bind(php::json_encode(&Value::Object(details)))
    .bind(now)
    .bind(now)
    .bind(&name)
    .bind(&description)
    .execute(&mut *transaction)
    .await?;
    let table = database.table("harbormaster", "harbormaster_buildsteptransaction");
    publication
        .write_transactions(&mut transaction, &table, now)
        .await?;
    publication
        .schedule(&mut transaction, database, now)
        .await?;
    transaction.commit().await?;
    i64::try_from(inserted.last_insert_id()).map_err(MethodError::internal)
}

/// `harbormaster.step.edit`.
pub struct StepEdit;

impl StepEdit {
    async fn run(request: &ApiRequest<'_>) -> Result<Value, MethodError> {
        let raw = edit::raw_transactions(request)?;
        let Some(identifier) = edit::identifier(request)? else {
            // A new step has no implementation, hence no custom fields: no
            // edit type is valid (`requireCreateCapability()` needs a user,
            // as the engine's create policy is "All Users").
            if raw.is_empty() || request.viewer.phid.is_none() {
                return Err(unsupported("creating build steps"));
            }
            edit::check_types(&raw, &[])?;
            return Err(MethodError::internal(
                "a type check which passed without types",
            ));
        };
        let step: Step = object_edit::load_object(request, &identifier).await?;
        let fields =
            fields(&step.class_name).ok_or_else(|| unsupported("unknown step implementations"))?;
        let types = edit_types(fields);
        edit::check_types(&raw, &types.iter().map(String::as_str).collect::<Vec<_>>())?;
        let (transactions, details) = plan_changes(fields, &step.details, &raw)?;
        let actor = crate::writes::actor(request)?;
        // Field transactions need `CAN_EDIT`, and so do edits without
        // transactions (`applyCapabilityChecks()`).
        if !can_edit(request, &step).await? {
            return Err(unsupported("steps the viewer can't edit"));
        }

        let database = &request.context.database;
        let publication =
            Publication::new(database, actor, step.phid.as_str().to_owned(), transactions).await?;
        let now = request.now;
        let table = database.table("harbormaster", "harbormaster_buildstep");
        let mut transaction = database.pool().begin().await?;
        // Lisk saves every column; only these change, once `details`
        // encodes back as it is stored.
        object_edit::lock_row(&mut transaction, &table, step.id, &["details"]).await?;
        phab_db::sqlx::query(&format!(
            "UPDATE {table} SET details = ?, dateModified = ? WHERE id = ?"
        ))
        .bind(php::json_encode(&php::round_trip(&Value::Object(details))))
        .bind(now)
        .bind(step.id)
        .execute(&mut *transaction)
        .await?;
        let table = database.table("harbormaster", "harbormaster_buildsteptransaction");
        publication
            .write_transactions(&mut transaction, &table, now)
            .await?;
        publication
            .schedule(&mut transaction, database, now)
            .await?;
        transaction.commit().await?;
        Ok(publication.response(step.id))
    }
}

impl Method for StepEdit {
    fn name(&self) -> &'static str {
        "harbormaster.step.edit"
    }

    fn params(&self) -> &'static [&'static str] {
        &["transactions", "objectIdentifier"]
    }

    fn application(&self) -> Option<Application> {
        Some(crate::APPLICATION)
    }

    fn execute<'a>(&'a self, request: &'a ApiRequest<'a>) -> MethodFuture<'a> {
        Box::pin(Self::run(request))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(kind: &str, value: Value) -> RawTransaction {
        RawTransaction {
            kind: kind.to_owned(),
            value,
        }
    }

    #[test]
    fn lists_edit_types_like_php() {
        assert_eq!(
            edit_types(HTTP_REQUEST_FIELDS),
            [
                "custom.uri",
                "custom.method",
                "custom.content_type",
                "custom.http_body",
                "custom.builtin.wait-for-message",
            ]
        );
        assert_eq!(edit_types(&[]), Vec::<String>::new());
    }

    #[test]
    fn plans_field_transactions() {
        let mut details = Map::new();
        details.insert("uri".to_owned(), json!("https://a"));
        details.insert("dependsOn".to_owned(), json!([]));
        let (transactions, details) = plan_changes(
            HTTP_REQUEST_FIELDS,
            &details,
            &[
                raw("custom.uri", json!("https://b")),
                raw("custom.builtin.wait-for-message", json!("wait")),
            ],
        )
        .unwrap();
        assert_eq!(transactions.len(), 2);
        assert_eq!(transactions[0].old, Value::Null);
        assert_eq!(transactions[0].new, json!("https://b"));
        assert_eq!(
            Value::Object(transactions[1].metadata.clone()),
            json!({"customfield:key": "std:harbormaster:core:builtin.wait-for-message"})
        );
        assert_eq!(
            Value::Object(details),
            json!({"uri": "https://b", "dependsOn": [], "builtin.wait-for-message": "wait"})
        );
    }
}
