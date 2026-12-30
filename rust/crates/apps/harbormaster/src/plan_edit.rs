//! `harbormaster.buildplan.edit` (`HarbormasterBuildPlanEditConduitAPIMethod`):
//! the transactions of `HarbormasterBuildPlanEditEngine` on an existing
//! plan, applied as `HarbormasterBuildPlanEditor` does (no mail, no feed,
//! no Herald; the publish task indexes the plan).
//!
//! Ported edit types: `name` and the plan behaviors (`behavior.<key>`),
//! once each, and new plans with a name ([`create()`]); unknown types and
//! values the parameter types refuse get PHP's exception, before the
//! editor's policy check, whose exception viewers who can't edit the plan
//! get when its edit policy is a global one. Left to PHP: the other types
//! (policies, projects, subscribers), empty names of new plans, plans the
//! viewer can't see, edit policies PHP would explain with other objects,
//! and several validation errors at once. An edit without effect is saved all the same (the plan row and
//! the publish task), as every editor of plans continues on no effect. Unknown plans get
//! `newObjectFromIdentifier()`'s exception.
//!
//! The web pages of plans apply their transactions with the same editor
//! and a web content source ([`edit_plan()`]): enabling or disabling a
//! plan (`HarbormasterPlanDisableController`), one behavior
//! (`HarbormasterPlanBehaviorController`) and the name and policies, from
//! the edit form (`HarbormasterPlanEditController`; the caller validates
//! the policies).
//!
//! The subscription controllers (`PhabricatorSubscriptionsEditController`,
//! `PhabricatorSubscriptionsMuteController`) apply the actor's
//! `core:subscribers` or "muted by" `core:edge` transaction with the same
//! editor ([`follow_plan()`]), which needs only the view capability; a
//! subscription without effect saves the plan and queues the publish task
//! without a transaction, a mute without effect is left to PHP.

use phab_conduit::edit::{self, Identifier, Planned, Publication, RawTransaction};
use phab_conduit::{ApiRequest, Application, Method, MethodError, MethodFuture};
use phab_core::{PhidType, php};
use phab_db::editor::{CONDUIT_SOURCE, WEB_SOURCE};
use serde_json::{Map, Value, json};

use crate::plan::BEHAVIORS;
use crate::storage::{self, Plan};

/// The PHID type of build plans.
const PLAN: PhidType = PhidType::new(*b"HMCP");
/// The byte length of the `name` column (`sort128`).
const NAME_LENGTH: usize = 128;
/// `PhabricatorHarbormasterApplication`.
const APPLICATION_CLASS: &str = "PhabricatorHarbormasterApplication";
/// `HarbormasterCreatePlansCapability` and its default policy.
const CAN_CREATE_PLANS: (&str, &str) = ("harbormaster.plans", "admin");
/// The application's default policies of new plans
/// (`initializeNewBuildPlan()`).
const DEFAULT_VIEW: (&str, &str) = ("harbomaster.plan.default.view", "users");
const DEFAULT_EDIT: (&str, &str) = ("harbormaster.plan.default.edit", "admin");
/// `HarbormasterBuildPlanBehavior::getTransactionMetadataKey()`.
const BEHAVIOR_KEY: &str = "behavior-key";

fn unsupported(what: &'static str) -> MethodError {
    MethodError::Unsupported(what)
}

/// `PhabricatorProjectObjectHasProjectEdgeType` and its inverse.
const TAG_EDGE: (i64, i64) = (41, 42);

/// What the subscription controllers do for the actor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Follow {
    /// Subscribes (`true`) or unsubscribes the actor.
    Subscribe(bool),
    /// Mutes (`true`) or unmutes the plan for the actor.
    Mute(bool),
}

/// The statuses of `HarbormasterBuildPlanStatusTransaction`.
const STATUSES: &[&str] = &["disabled", "active"];

/// One transaction of the request.
enum Change {
    Name(String),
    /// A behavior, by its index in [`BEHAVIORS`], and the option (null
    /// when the web form posts none).
    Behavior(usize, Option<String>),
    /// `harbormaster:status`, which only the web pages send.
    Status(String),
    /// `core:view-policy`, which only the edit form sends here.
    ViewPolicy(String),
    /// `core:edit-policy`, which only the edit form sends here.
    EditPolicy(String),
}

/// A transaction of the web pages of plans.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanChange {
    /// `harbormaster:status`: `active` or `disabled`.
    Status(&'static str),
    /// `behavior`, of the behavior with this key, to this option (`None`:
    /// the form posted none, `getStr()`'s null).
    Behavior(String, Option<String>),
    /// `harbormaster:name`, which the edit form sends.
    Name(String),
    /// The edit form's name and the policies it changes (`None` when the
    /// post keeps the plan's), which the caller validated
    /// (`validatePolicyTransaction()`).
    Form {
        /// `harbormaster:name`.
        name: String,
        /// `core:view-policy`.
        view_policy: Option<String>,
        /// `core:edit-policy`.
        edit_policy: Option<String>,
    },
}

/// The transactions of the request, as the edit types build them.
fn changes(raw: &[RawTransaction]) -> Result<Vec<Change>, MethodError> {
    edit::check_unique(
        &raw.iter()
            .map(|xaction| xaction.kind.as_str())
            .collect::<Vec<_>>(),
    )?;
    raw.iter()
        .map(|xaction| {
            let kind = xaction.kind.as_str();
            if kind == "name" {
                return Ok(Change::Name(edit::string(kind, &xaction.value)?));
            }
            let behavior = kind
                .strip_prefix("behavior.")
                .and_then(|key| BEHAVIORS.iter().position(|(known, _, _)| *known == key))
                .ok_or_else(|| unsupported("transactions not ported"))?;
            Ok(Change::Behavior(
                behavior,
                Some(edit::string(kind, &xaction.value)?),
            ))
        })
        .collect()
}

/// `newObjectFromIdentifier()` with `CAN_VIEW`, then `CAN_EDIT`, which
/// every transaction needs (`applyCapabilityChecks()`). `missing()` is the
/// error of a plan which doesn't exist.
async fn load_plan(
    request: &ApiRequest<'_>,
    identifier: Identifier,
    missing: impl FnOnce() -> MethodError,
) -> Result<Plan, MethodError> {
    let plan = load_visible_plan(request, identifier, missing).await?;
    require_edit(request, &plan).await?;
    Ok(plan)
}

/// `newObjectFromIdentifier()` with `CAN_VIEW`.
async fn load_visible_plan(
    request: &ApiRequest<'_>,
    identifier: Identifier,
    missing: impl FnOnce() -> MethodError,
) -> Result<Plan, MethodError> {
    let database = &request.context.database;
    let (column, value) = match identifier {
        Identifier::Id(id) => ("id", id.to_string()),
        Identifier::Phid(phid) => ("phid", phid),
    };
    let found: Vec<Plan> = storage::load_where(database, column, &[value]).await?;
    if found.is_empty() {
        return Err(missing());
    }
    crate::visibility::visible_plans(request, found)
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| unsupported("plans the viewer can't see"))
}

/// `CAN_EDIT` on the plan, which the editor requires (PHP's policy
/// exception names the plan's special rules: left to PHP).
async fn require_edit(request: &ApiRequest<'_>, plan: &Plan) -> Result<(), MethodError> {
    let can_edit = crate::web::can_edit_plans(request, std::slice::from_ref(plan)).await?;
    if !can_edit.first().copied().unwrap_or(false) {
        // The editor's `requireCapabilities()`.
        return Err(crate::writes::edit_rejection(request, plan)?);
    }
    Ok(())
}

/// The list edit types of the engine's projects and subscribers.
const LIST_TYPES: [&str; 6] = [
    "projects.add",
    "projects.remove",
    "projects.set",
    "subscribers.add",
    "subscribers.remove",
    "subscribers.set",
];

/// `getConduitEditTypesFromFields()` of `HarbormasterBuildPlanEditEngine`:
/// the name, the behaviors, the policies, then the projects and
/// subscribers.
fn conduit_types() -> Vec<String> {
    let mut types = vec!["name".to_owned()];
    types.extend(
        BEHAVIORS
            .iter()
            .map(|(key, _, _)| format!("behavior.{key}")),
    );
    types.extend(["view", "edit"].map(str::to_owned));
    types.extend(LIST_TYPES.map(str::to_owned));
    types
}

/// What `getConduitTransactions()` raises before the editor runs, which it
/// does before the editor's `CAN_EDIT` check: a type the engine doesn't
/// have, then the first value its parameter type refuses, in order. The
/// check stops at the policies, whose values Rust doesn't read.
fn check_conduit_values(raw: &[RawTransaction]) -> Result<(), MethodError> {
    let types = conduit_types();
    edit::check_types(raw, &types.iter().map(String::as_str).collect::<Vec<_>>())?;
    for xaction in raw {
        let kind = xaction.kind.as_str();
        if LIST_TYPES.contains(&kind) {
            edit::list_value(kind, &xaction.value)?;
        } else if kind == "name" || kind.starts_with("behavior.") {
            edit::string(kind, &xaction.value)?;
        } else {
            // A policy value, which PHP checks (with the values after it)
            // before the edit capability: Rust doesn't, and never writes
            // policies (`changes()`), so PHP answers before Rust could
            // show the edit rejection instead of PHP's value error.
            return Err(unsupported(
                "policy values PHP checks before the edit policy",
            ));
        }
    }
    Ok(())
}

/// The values of the transactions, the plan as they leave it, and the
/// validation errors, in the order of the editor's types (the name, then
/// the behaviors).
fn plan_changes(
    plan: &Plan,
    changes: Vec<Change>,
) -> Result<(Vec<Planned>, Plan, Vec<String>), MethodError> {
    let mut edited = plan.clone();
    let mut transactions = Vec::new();
    let mut errors = Vec::new();
    for change in changes {
        match change {
            Change::Name(name) => {
                if name.len() > NAME_LENGTH {
                    return Err(unsupported("names longer than their column"));
                }
                transactions.push(Planned::new(
                    PLAN,
                    "harbormaster:name",
                    (json!(plan.name), json!(name)),
                ));
                edited.name = name;
            }
            Change::Status(status) => {
                if !STATUSES.contains(&status.as_str()) {
                    errors.push(format!(
                        "Status \"{status}\" is not a valid build plan status. Valid statuses \
                         are: {}.",
                        STATUSES.join(", ")
                    ));
                }
                transactions.push(Planned::new(
                    PLAN,
                    "harbormaster:status",
                    (json!(plan.status), json!(status)),
                ));
                edited.status = status;
            }
            Change::ViewPolicy(policy) => {
                transactions.push(Planned::new(
                    PLAN,
                    "core:view-policy",
                    (json!(plan.view_policy), json!(policy)),
                ));
                edited.view_policy = policy;
            }
            Change::EditPolicy(policy) => {
                transactions.push(Planned::new(
                    PLAN,
                    "core:edit-policy",
                    (json!(plan.edit_policy), json!(policy)),
                ));
                edited.edit_policy = policy;
            }
            Change::Behavior(index, value) => {
                let (key, options, _) = BEHAVIORS[index];
                let storage_key = format!("behavior.{key}");
                let stored = plan.properties.get(&storage_key);
                let old = crate::plan::behavior(plan, key)?;
                // `$old === $new` skips the check: a null option is valid
                // only while the property is unset.
                let same = stored.unwrap_or(&Value::Null) == &json!(value);
                // A null option reads as "" in the message.
                let option = value.as_deref().unwrap_or_default();
                if !same && !options.contains(&option) {
                    errors.push(format!(
                        "Value \"{option}\" is not a valid option for behavior \"{key}\". \
                         Valid options are: {}.",
                        options.join(", ")
                    ));
                }
                let mut planned = Planned::new(PLAN, "behavior", (json!(old), json!(value)));
                planned.metadata.insert(BEHAVIOR_KEY.to_owned(), json!(key));
                // The editor drops a transaction without effect (the
                // option the plan already has, its default included)
                // before `applyInternalEffects()`: the property stays unset.
                if planned.has_effect() {
                    edited.properties.insert(storage_key, json!(value));
                }
                transactions.push(planned);
            }
        }
    }
    Ok((transactions, edited, errors))
}

/// `harbormaster.buildplan.edit`.
pub struct BuildPlanEdit;

impl BuildPlanEdit {
    async fn run(request: &ApiRequest<'_>) -> Result<Value, MethodError> {
        let raw = edit::raw_transactions(request)?;
        let Some(identifier) = edit::identifier(request)? else {
            return create(request, &raw).await;
        };
        let actor = crate::writes::actor(request)?;
        // `newObjectFromIdentifier()`'s exception quotes the identifier.
        let missing = || edit::missing_object(request, &identifier);
        let plan = load_visible_plan(request, identifier.clone(), missing).await?;
        check_conduit_values(&raw)?;
        require_edit(request, &plan).await?;
        let changes = changes(&raw)?;
        let publication = write(request, (actor, CONDUIT_SOURCE), &plan, changes).await?;
        Ok(publication.response(plan.id))
    }
}

/// `harbormaster.buildplan.edit` without an identifier: a plan with a
/// name and behaviors, as the edit engine creates it for an actor who may
/// create plans (`requireCreateCapability()`), with the application's
/// default policies. Its `core:create`, name and behavior transactions are
/// written, with no policy transaction (Conduit sends no policy); a plan
/// without a name gets PHP's required error (new objects don't drop it).
/// Other types, other orders and actors who may not create plans (PHP's
/// policy exception) are left to PHP.
async fn create(request: &ApiRequest<'_>, raw: &[RawTransaction]) -> Result<Value, MethodError> {
    let actor = crate::writes::actor(request)?;
    let changes = changes(raw)?;
    // The name first, then behaviors: their transactions follow in this
    // order.
    if changes
        .iter()
        .skip(1)
        .any(|change| !matches!(change, Change::Behavior(..)))
        || matches!(changes.first(), Some(Change::Behavior(..)))
    {
        return Err(unsupported("new plans with other transactions"));
    }
    let context = request.context;
    let applications = phab_policy::ApplicationPolicies::from_config(&context.config);
    let policy = |(capability, default): (&'static str, &'static str)| {
        applications
            .custom_policy(
                APPLICATION_CLASS,
                phab_policy::Capability(capability),
                default,
            )
            .to_owned()
    };
    let may_create = phab_app_project::policy::has_custom_application_capability(
        &context.database,
        &context.config,
        &request.viewer,
        (
            APPLICATION_CLASS,
            phab_policy::Capability(CAN_CREATE_PLANS.0),
            CAN_CREATE_PLANS.1,
        ),
        request.now,
    )
    .await
    .map_err(MethodError::internal)?;
    if !may_create {
        return Err(unsupported("actors who may not create plans"));
    }
    let policies = (policy(DEFAULT_VIEW), policy(DEFAULT_EDIT));
    // `initializeNewBuildPlan()`: an empty name, no behavior set.
    let blank = Plan {
        id: 0,
        phid: phab_core::Phid::new(""),
        name: String::new(),
        status: "active".to_owned(),
        auto_key: None,
        view_policy: policies.0.clone(),
        edit_policy: policies.1.clone(),
        properties: Map::new(),
        dates: (0, 0),
    };
    let (planned, edited, mut errors) = plan_changes(&blank, changes)?;
    // The name's required error, which new plans don't drop; the name
    // validates first.
    if edited.name.is_empty() {
        errors.insert(0, "You must choose a name for your build plan.".to_owned());
    }
    match errors.as_slice() {
        [] => {}
        [_] => return Err(edit::validation_error(&errors)),
        _ => return Err(unsupported("several validation errors")),
    }
    // The name's transaction is written by `insert_plan()`; the behaviors
    // with an effect follow it.
    let behaviors: Vec<Planned> = planned
        .into_iter()
        .skip(1)
        .filter(Planned::has_effect)
        .collect();
    let (id, publication) = insert_plan(
        request,
        (actor, CONDUIT_SOURCE),
        &edited.name,
        policies,
        (None, &[]),
        (behaviors, &edited.properties),
    )
    .await?;
    Ok(publication.response(id))
}

/// Applies `change` to the plan `id` as the web pages do, with a web
/// content source. The validation errors of a behavior are PHP's
/// [`validation_error()`](phab_conduit::edit::validation_error), which
/// its dialog raises as an exception; other validation errors and what is
/// not ported are [`MethodError::Unsupported`], before anything is
/// written.
pub async fn edit_plan(
    request: &ApiRequest<'_>,
    id: i64,
    change: PlanChange,
) -> Result<(), MethodError> {
    let actor = crate::writes::actor(request)?;
    let missing = || unsupported("plans the viewer can't see");
    let plan = load_plan(request, Identifier::Id(id), missing).await?;
    // The behavior dialog doesn't catch the editor's validation exception.
    let raises = matches!(change, PlanChange::Behavior(..));
    let changes = match change {
        PlanChange::Status(status) => vec![Change::Status(status.to_owned())],
        PlanChange::Name(name) => vec![Change::Name(name)],
        PlanChange::Form {
            name,
            view_policy,
            edit_policy,
        } => {
            // The form's fields, in order.
            let mut changes = vec![Change::Name(name)];
            changes.extend(view_policy.map(Change::ViewPolicy));
            changes.extend(edit_policy.map(Change::EditPolicy));
            changes
        }
        PlanChange::Behavior(key, option) => {
            let index = BEHAVIORS
                .iter()
                .position(|(known, _, _)| *known == key)
                .ok_or_else(|| unsupported("behaviors not ported"))?;
            vec![Change::Behavior(index, option)]
        }
    };
    match write(request, (actor, WEB_SOURCE), &plan, changes).await {
        Err(error @ MethodError::Conduit { .. })
            if raises && phab_conduit::edit::validation_messages(&error).is_some() =>
        {
            Err(error)
        }
        Err(MethodError::Conduit { .. }) => Err(unsupported("edits PHP refuses")),
        other => other.map(|_| ()),
    }
}

/// What the creation form of a plan posts
/// (`HarbormasterBuildPlanEditEngine`), and the policies the form
/// started with (`initializeNewBuildPlan()`: the application's default
/// view and edit policies of plans).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPlan {
    /// `name`.
    pub name: String,
    /// `policy.view`.
    pub view_policy: String,
    /// `policy.edit`.
    pub edit_policy: String,
    /// The view policy the form started with.
    pub default_view_policy: String,
    /// The edit policy the form started with.
    pub default_edit_policy: String,
    /// Whether the form posted the policies: a post without them has no
    /// policy transactions (their null values have no effect on the new
    /// plan's defaults).
    pub posted_policies: bool,
    /// The tags (`projectPHIDs`), which the caller checked: their
    /// `core:edge` transaction comes last, with the edges and their
    /// inverses.
    pub tags: Vec<String>,
}

/// The post of the creation form of a plan, as
/// `PhabricatorEditEngine::buildEditResponse()` applies it with the plan
/// editor and a web content source: the plan's row (active, no
/// properties), then its `core:create` transaction, the name and the two
/// policies, each marked `core.create` (and `core.default` when the
/// policy is the one the form started with); the publish task follows.
/// The caller checks the actor may create plans and set the policies.
/// Returns the new plan's ID.
///
/// # Errors
///
/// [`MethodError::Unsupported`], before anything is written, for empty
/// names (PHP's error on the form) and names longer than their column.
pub async fn create_plan_from_web(
    request: &ApiRequest<'_>,
    new: NewPlan,
) -> Result<i64, MethodError> {
    edit::require_writes(request)?;
    let actor = crate::writes::actor(request)?;
    if new.name.is_empty() {
        return Err(unsupported("empty names"));
    }
    let defaults = (
        new.view_policy == new.default_view_policy,
        new.edit_policy == new.default_edit_policy,
    );
    let policies = (new.view_policy, new.edit_policy);
    let (id, _) = insert_plan(
        request,
        (actor, WEB_SOURCE),
        &new.name,
        policies,
        (new.posted_policies.then_some(defaults), &new.tags),
        (Vec::new(), &Map::new()),
    )
    .await?;
    Ok(id)
}

/// Writes a new plan named `name` with `policies` (view, edit): its row
/// (active, no properties), its `core:create` and name transactions, then,
/// when `policy_transactions` says which policy is the default, the
/// policy transactions; each is marked `core.create`. The publish task
/// follows. Returns the plan's ID and its publication.
async fn insert_plan(
    request: &ApiRequest<'_>,
    (actor, source): (String, &'static str),
    name: &str,
    (view_policy, edit_policy): (String, String),
    (policy_transactions, tags): (Option<(bool, bool)>, &[String]),
    (behaviors, properties): (Vec<Planned>, &Map<String, Value>),
) -> Result<(i64, Publication), MethodError> {
    if name.len() > NAME_LENGTH {
        return Err(unsupported("names longer than their column"));
    }
    let created = |mut planned: Planned, is_default: bool| {
        if is_default {
            planned
                .metadata
                .insert("core.default".to_owned(), json!(true));
        }
        planned
            .metadata
            .insert("core.create".to_owned(), json!(true));
        planned
    };
    let mut transactions = vec![
        created(
            Planned::new(PLAN, "core:create", (Value::Null, Value::Null)),
            false,
        ),
        created(
            Planned::new(PLAN, "harbormaster:name", (json!(""), json!(name))),
            false,
        ),
    ];
    transactions.extend(behaviors.into_iter().map(|planned| created(planned, false)));
    if let Some((view_default, edit_default)) = policy_transactions {
        transactions.push(created(
            Planned::new(PLAN, "core:view-policy", (Value::Null, json!(view_policy))),
            view_default,
        ));
        transactions.push(created(
            Planned::new(PLAN, "core:edit-policy", (Value::Null, json!(edit_policy))),
            edit_default,
        ));
    }
    if !tags.is_empty() {
        let mut planned = Planned::new(PLAN, "core:edge", (json!([]), json!(tags)));
        planned
            .metadata
            .insert("edge:type".to_owned(), json!(TAG_EDGE.0));
        transactions.push(created(planned, false));
    }
    let database = &request.context.database;
    let phid = phab_core::Phid::generate(PLAN, None).into_string();
    let mut publication = Publication::new(database, actor, phid.clone(), transactions).await?;
    publication.content_source = source;
    publication.is_new_object = true;
    let now = request.now;
    let table = database.table("harbormaster", "harbormaster_buildplan");
    let mut transaction = database.pool().begin().await?;
    let inserted = phab_db::sqlx::query(&format!(
        "INSERT INTO {table} (phid, name, planStatus, dateCreated, dateModified, planAutoKey, \
         viewPolicy, editPolicy, properties) VALUES (?, ?, 'active', ?, ?, NULL, ?, ?, ?)"
    ))
    .bind(&phid)
    .bind(name)
    .bind(now)
    .bind(now)
    .bind(&view_policy)
    .bind(&edit_policy)
    .bind(if properties.is_empty() {
        "[]".to_owned()
    } else {
        php::json_encode(&Value::Object(properties.clone()))
    })
    .execute(&mut *transaction)
    .await?;
    let table = database.table("harbormaster", "harbormaster_buildplantransaction");
    publication
        .write_transactions(&mut transaction, &table, now)
        .await?;
    // `applyExternalEffects()` of the tags: the edges, then their inverses.
    for (seq, tag) in tags.iter().enumerate() {
        let seq = i64::try_from(seq).map_err(MethodError::internal)?;
        phab_db::editor::insert_edge(
            &mut transaction,
            database,
            (&phid, TAG_EDGE.0, tag),
            seq,
            now,
        )
        .await?;
    }
    for tag in tags {
        phab_db::editor::insert_edge(&mut transaction, database, (tag, TAG_EDGE.1, &phid), 0, now)
            .await?;
    }
    publication
        .schedule(&mut transaction, database, now)
        .await?;
    transaction.commit().await?;
    let id = i64::try_from(inserted.last_insert_id()).map_err(MethodError::internal)?;
    Ok((id, publication))
}

/// Plans `changes` on `plan` and writes them.
async fn write(
    request: &ApiRequest<'_>,
    (actor, source): (String, &'static str),
    plan: &Plan,
    changes: Vec<Change>,
) -> Result<Publication, MethodError> {
    // An empty name is a missing field error, which Conduit's editor drops
    // (`setContinueOnMissingFields()`) and the web forms show.
    if source != CONDUIT_SOURCE
        && changes
            .iter()
            .any(|change| matches!(change, Change::Name(name) if name.is_empty()))
    {
        return Err(unsupported("empty names on edits"));
    }
    let (transactions, edited, errors) = plan_changes(plan, changes)?;
    match errors.as_slice() {
        [] => {}
        [_] => return Err(edit::validation_error(&errors)),
        _ => return Err(unsupported("several validation errors")),
    }
    let transactions: Vec<Planned> = transactions
        .into_iter()
        .filter(Planned::has_effect)
        .collect();
    // Conduit's editor and the web controllers' continue on no effect
    // (`setContinueOnNoEffect()`): they save the plan and queue the
    // publish task anyway.

    let database = &request.context.database;
    let mut publication =
        Publication::new(database, actor, plan.phid.as_str().to_owned(), transactions).await?;
    publication.content_source = source;
    let now = request.now;
    let mut transaction = database.pool().begin().await?;
    save_plan(&mut transaction, database, plan.id, &edited, now).await?;
    let table = database.table("harbormaster", "harbormaster_buildplantransaction");
    publication
        .write_transactions(&mut transaction, &table, now)
        .await?;
    publication
        .schedule(&mut transaction, database, now)
        .await?;
    transaction.commit().await?;
    Ok(publication)
}

/// The plan's `save()`: Lisk saves every column; only these change. The
/// properties were read as a dictionary, which a list (but an empty one)
/// is not.
async fn save_plan(
    transaction: &mut phab_db::sqlx::MySqlConnection,
    database: &phab_db::Database,
    id: i64,
    edited: &Plan,
    now: i64,
) -> Result<(), MethodError> {
    let table = database.table("harbormaster", "harbormaster_buildplan");
    let stored = phab_db::sqlx::query(&format!(
        "SELECT properties FROM {table} WHERE id = ? FOR UPDATE"
    ))
    .bind(id)
    .fetch_one(&mut *transaction)
    .await?;
    let is_dictionary = match phab_db::rows::json(&stored, "properties")? {
        Value::Object(_) => true,
        Value::Array(list) => list.is_empty(),
        _ => false,
    };
    if !is_dictionary {
        return Err(unsupported("plan properties which are not a dictionary"));
    }
    phab_db::sqlx::query(&format!(
        "UPDATE {table} SET name = ?, planStatus = ?, viewPolicy = ?, editPolicy = ?, \
         properties = ?, dateModified = ? WHERE id = ?"
    ))
    .bind(&edited.name)
    .bind(&edited.status)
    .bind(&edited.view_policy)
    .bind(&edited.edit_policy)
    .bind(php::json_encode(&php::round_trip(&Value::Object(
        edited.properties.clone(),
    ))))
    .bind(now)
    .bind(id)
    .execute(&mut *transaction)
    .await?;
    Ok(())
}

/// The destinations of the plan's edges of a type, newest first, read on
/// the editor's connection after the plan's row lock.
async fn destinations(
    connection: &mut phab_db::sqlx::MySqlConnection,
    database: &phab_db::Database,
    phid: &str,
    edge_type: i64,
) -> Result<Vec<String>, MethodError> {
    let sources = [phab_core::Phid::new(phid)];
    Ok(
        phab_db::edges::load_edges_in(connection, database, &sources, &[edge_type], None)
            .await?
            .into_iter()
            .map(|edge| edge.dst.as_str().to_owned())
            .collect(),
    )
}

/// A follow's transaction and the edges it adds and removes.
type FollowChange = (Planned, (Vec<String>, Vec<String>));

/// The transaction of `follow` by `actor`, given the plan's subscribers
/// and who muted it (newest first), and the edges it adds and removes:
/// `None` for a subscription without effect, which the controller's
/// editor drops (`setContinueOnNoEffect(true)`).
fn plan_follow(
    follow: Follow,
    actor: &str,
    (subscribers, muted): (&[String], &[String]),
) -> Result<Option<FollowChange>, MethodError> {
    let actor_list = vec![actor.to_owned()];
    match follow {
        Follow::Subscribe(subscribe) => {
            // `getPHIDList()`: the old list, the actor added last or
            // removed; a subscriber who subscribes again keeps their place.
            let old = subscribers.to_vec();
            let mut new: Vec<String> = old
                .iter()
                .filter(|phid| subscribe || *phid != actor)
                .cloned()
                .collect();
            if subscribe && !new.iter().any(|phid| phid == actor) {
                new.push(actor.to_owned());
            }
            if new == old {
                return Ok(None);
            }
            let edges = if subscribe {
                (actor_list, Vec::new())
            } else {
                (Vec::new(), actor_list)
            };
            let planned = Planned::new(PLAN, "core:subscribers", (json!(old), json!(new)));
            Ok(Some((planned, edges)))
        }
        Follow::Mute(mute) => {
            if muted.iter().any(|phid| phid == actor) == mute {
                return Err(unsupported("mutes without effect"));
            }
            // The slim values of edge transactions: the removed and the
            // added PHIDs (`getModernOldEdgeTransactionData()`).
            let (values, edges) = if mute {
                ((json!([]), json!([actor])), (actor_list, Vec::new()))
            } else {
                ((json!([actor]), json!([])), (Vec::new(), actor_list))
            };
            let mut planned = Planned::new(PLAN, "core:edge", values);
            planned
                .metadata
                .insert("edge:type".to_owned(), json!(phab_db::edges::MUTED_BY));
            Ok(Some((planned, edges)))
        }
    }
}

/// `follow` of the plan `id` by the actor, as the subscription controllers
/// apply it with `HarbormasterBuildPlanEditor` and a web content source:
/// the plan saved, the transaction, its edges (`applyExternalEffects()`)
/// and the publish task (no mail, no feed). The view capability is
/// enough: subscribing or muting oneself needs no other
/// (`getLegacyRequiredCapabilities()`). Plans the actor can't see and
/// mutes without effect are [`MethodError::Unsupported`], before anything
/// is written. As PHP's editor (`openTransaction()`,
/// `beginReadLocking()`, the reload), the subscribers and mutes are read
/// under the plan's row lock: two posts at once write one transaction.
pub async fn follow_plan(
    request: &ApiRequest<'_>,
    id: i64,
    follow: Follow,
) -> Result<(), MethodError> {
    edit::require_writes(request)?;
    let actor = crate::writes::actor(request)?;
    let missing = || unsupported("plans the viewer can't see");
    let plan = load_visible_plan(request, Identifier::Id(id), missing).await?;
    let database = &request.context.database;
    let phid = plan.phid.as_str();
    let now = request.now;
    let mut transaction = database.pool().begin().await?;
    // The lock first (`SELECT ... FOR UPDATE`), then the edges.
    save_plan(&mut transaction, database, plan.id, &plan, now).await?;
    let subscribers = destinations(
        &mut transaction,
        database,
        phid,
        phab_db::edges::OBJECT_HAS_SUBSCRIBER,
    )
    .await?;
    let muted = destinations(&mut transaction, database, phid, phab_db::edges::MUTED_BY).await?;
    let planned = plan_follow(follow, &actor, (&subscribers, &muted))?;
    let (transactions, edges) = match planned {
        Some((planned, edges)) => (vec![planned], Some(edges)),
        None => (Vec::new(), None),
    };
    let mut publication = Publication::new(database, actor, phid.to_owned(), transactions).await?;
    publication.content_source = WEB_SOURCE;
    let table = database.table("harbormaster", "harbormaster_buildplantransaction");
    publication
        .write_transactions(&mut transaction, &table, now)
        .await?;
    if let Some((added, removed)) = edges {
        match follow {
            Follow::Subscribe(_) => {
                phab_db::editor::save_subscription_edges(
                    &mut transaction,
                    database,
                    phid,
                    (&added, &removed),
                    now,
                )
                .await?;
            }
            Follow::Mute(_) => {
                phab_db::editor::save_edges(
                    &mut transaction,
                    database,
                    (phid, phab_db::edges::MUTED_BY, phab_db::edges::MUTED),
                    (&removed, &added),
                    now,
                )
                .await?;
            }
        }
    }
    publication
        .schedule(&mut transaction, database, now)
        .await?;
    transaction.commit().await?;
    Ok(())
}

impl Method for BuildPlanEdit {
    fn name(&self) -> &'static str {
        "harbormaster.buildplan.edit"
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
    use phab_core::Phid;
    use serde_json::Map;

    use super::*;

    fn plan(properties: Map<String, Value>) -> Plan {
        Plan {
            id: 1,
            phid: Phid::new("PHID-HMCP-1"),
            name: "Build".to_owned(),
            status: "active".to_owned(),
            auto_key: None,
            view_policy: "users".to_owned(),
            edit_policy: "users".to_owned(),
            properties,
            dates: (1, 1),
        }
    }

    #[test]
    fn plans_subscriptions_and_mutes_like_the_controllers() {
        let list = |items: &[&str]| {
            items
                .iter()
                .map(|item| (*item).to_owned())
                .collect::<Vec<_>>()
        };
        let subscribers = list(&["PHID-USER-b", "PHID-USER-a"]);
        let muted = list(&["PHID-USER-a"]);
        let follows = (subscribers.as_slice(), muted.as_slice());
        // Subscribing appends the actor; again, nothing.
        let (planned, edges) = plan_follow(Follow::Subscribe(true), "PHID-USER-c", follows)
            .unwrap()
            .unwrap();
        assert_eq!(planned.kind, "core:subscribers");
        assert_eq!(planned.old, json!(["PHID-USER-b", "PHID-USER-a"]));
        assert_eq!(
            planned.new,
            json!(["PHID-USER-b", "PHID-USER-a", "PHID-USER-c"])
        );
        assert_eq!(edges, (list(&["PHID-USER-c"]), Vec::new()));
        assert!(
            plan_follow(Follow::Subscribe(true), "PHID-USER-a", follows)
                .unwrap()
                .is_none()
        );
        assert!(
            plan_follow(Follow::Subscribe(false), "PHID-USER-c", follows)
                .unwrap()
                .is_none()
        );
        let (planned, edges) = plan_follow(Follow::Subscribe(false), "PHID-USER-b", follows)
            .unwrap()
            .unwrap();
        assert_eq!(planned.new, json!(["PHID-USER-a"]));
        assert_eq!(edges, (Vec::new(), list(&["PHID-USER-b"])));
        // Mutes: the slim edge values; without effect, PHP's.
        let (planned, edges) = plan_follow(Follow::Mute(true), "PHID-USER-b", follows)
            .unwrap()
            .unwrap();
        assert_eq!(
            (planned.kind.as_str(), &planned.old, &planned.new),
            ("core:edge", &json!([]), &json!(["PHID-USER-b"]))
        );
        assert_eq!(planned.metadata.get("edge:type"), Some(&json!(68)));
        assert_eq!(edges, (list(&["PHID-USER-b"]), Vec::new()));
        let (planned, _) = plan_follow(Follow::Mute(false), "PHID-USER-a", follows)
            .unwrap()
            .unwrap();
        assert_eq!(
            (&planned.old, &planned.new),
            (&json!(["PHID-USER-a"]), &json!([]))
        );
        assert!(plan_follow(Follow::Mute(true), "PHID-USER-a", follows).is_err());
        assert!(plan_follow(Follow::Mute(false), "PHID-USER-b", follows).is_err());
    }

    #[test]
    fn plans_behaviors_like_php() {
        let (transactions, edited, errors) = plan_changes(
            &plan(Map::new()),
            vec![
                Change::Behavior(0, Some("never".to_owned())),
                Change::Behavior(1, Some("always".to_owned())),
            ],
        )
        .unwrap();
        assert_eq!(errors.len(), 0);
        assert_eq!(transactions[0].old, json!("always"));
        assert_eq!(transactions[0].new, json!("never"));
        assert_eq!(
            transactions[0].metadata,
            json!({"behavior-key": "hold-drafts"})
                .as_object()
                .unwrap()
                .clone()
        );
        assert!(!transactions[1].has_effect());
        assert_eq!(
            Value::Object(edited.properties),
            json!({"behavior.hold-drafts": "never"})
        );

        let (_, _, errors) = plan_changes(
            &plan(Map::new()),
            vec![Change::Behavior(4, Some("x".to_owned()))],
        )
        .unwrap();
        assert_eq!(
            errors,
            [
                "Value \"x\" is not a valid option for behavior \"runnable\". Valid options are: \
              edit, view."
            ]
        );
        // A stored value, valid or not, may be set again.
        let mut stored = Map::new();
        stored.insert("behavior.runnable".to_owned(), json!("x"));
        let (transactions, _, errors) = plan_changes(
            &plan(stored),
            vec![Change::Behavior(4, Some("x".to_owned()))],
        )
        .unwrap();
        assert_eq!(errors.len(), 0);
        assert_eq!(transactions[0].old, json!("edit"));
    }
}
