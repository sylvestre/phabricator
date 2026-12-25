//! `HarbormasterTargetEngine::buildTargets()` when something must be
//! created (`harbormaster.queryautotargets`, which `arc` and libmozdata's
//! lint and coverage uploads call): the autoplan and its missing steps
//! (`generateBuildStepMap()`), the diff's automatic buildable
//! (`HarbormasterBuildable::createOrLoadExisting()`), then the autoplan's
//! build (`applyPlan()`) with its `HarbormasterBuildWorker` task run in
//! process, which creates the targets and runs their
//! `HarbormasterTargetWorker` tasks in process too.
//!
//! The run is planned first, over the rows as they would be, so that
//! anything left to PHP is known before any row is written; then the rows
//! are saved, and the run planned again over them and written
//! ([`Sim::run_in_process()`]).

use phab_conduit::Context;
use phab_core::{Phid, PhidType};
use phab_db::sqlx::MySqlConnection;
use phab_db::{Database, rows as db_rows};
use serde_json::{Map, json};

use super::rows::{self, BuildRow, BuildableRow, StepRow};
use super::sim::{Sim, status};
use super::{EngineError, check_config, unsupported, write};
use crate::storage::Plan;

/// `HarbormasterBuildArcanistAutoplan::PLANKEY`.
pub const PLAN_KEY: &str = "arcanist";

/// What `buildTargets()` must create, as the Conduit method found it.
#[derive(Debug, Clone)]
pub struct Autobuild<'a> {
    /// The viewer, who initiates the build.
    pub actor: &'a str,
    /// The diff.
    pub diff_phid: &'a str,
    /// `getHarbormasterContainerPHID()`: the diff's revision.
    pub container_phid: Option<&'a str>,
    /// The autoplan, when it exists.
    pub plan: Option<&'a Plan>,
    /// The view and edit policies of a new plan
    /// (`initializeNewBuildPlan()`).
    pub new_plan_policies: (&'a str, &'a str),
    /// The steps to create: their autotarget key and implementation, in
    /// the order the keys were asked.
    pub new_steps: &'a [(&'a str, &'a str)],
    /// The diff's automatic buildable, when it exists.
    pub buildable_phid: Option<&'a str>,
}

/// A new target: its step implementation and PHID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewTarget {
    /// The implementation class.
    pub class_name: String,
    /// The target's PHID.
    pub phid: String,
}

/// The rows of the plan and steps as `generateBuildStepMap()` leaves them:
/// the plan, and its steps newest first (as `HarbormasterBuildStepQuery`
/// loads them), the new ones with the PHIDs given.
async fn planned_steps(
    context: &Context,
    spec: &Autobuild<'_>,
    (plan, step_phids): (&Plan, &[String]),
) -> Result<Vec<StepRow>, EngineError> {
    let mut steps: Vec<StepRow> = spec
        .new_steps
        .iter()
        .zip(step_phids)
        .rev()
        .map(|((key, class), phid)| StepRow {
            phid: phid.clone(),
            class_name: (*class).to_owned(),
            name: Some((*key).to_owned()),
            details: json!([]),
        })
        .collect();
    if spec.plan.is_some() {
        steps.extend(rows::steps_of(&context.database, plan.phid.as_str()).await?);
    }
    Ok(steps)
}

/// `initializeNewBuildPlan()` named and keyed as an autoplan.
fn new_plan(spec: &Autobuild<'_>, phid: Phid, now: i64) -> Plan {
    Plan {
        id: 0,
        phid,
        name: PLAN_KEY.to_owned(),
        status: "active".to_owned(),
        auto_key: Some(PLAN_KEY.to_owned()),
        view_policy: spec.new_plan_policies.0.to_owned(),
        edit_policy: spec.new_plan_policies.1.to_owned(),
        properties: Map::new(),
        dates: (now, now),
    }
}

/// `initializeNewBuild()` as `applyPlan()` saves it.
fn new_build(
    spec: &Autobuild<'_>,
    (id, phid): (i64, &str),
    buildable: &str,
    plan: &Plan,
) -> BuildRow {
    BuildRow {
        id,
        phid: phid.to_owned(),
        buildable_phid: buildable.to_owned(),
        plan_phid: plan.phid.as_str().to_owned(),
        status: status::PENDING.to_owned(),
        generation: 0,
        parameters: "[]".to_owned(),
        initiator: Some(spec.actor.to_owned()),
        plan_auto_key: Some(PLAN_KEY.to_owned()),
    }
}

/// The buildable as `createOrLoadExisting()` returns it: the existing
/// one, or a new one, preparing (`phid` and ID 0 until it is saved).
async fn buildable_row(
    context: &Context,
    spec: &Autobuild<'_>,
    phid: &str,
) -> Result<BuildableRow, EngineError> {
    if let Some(existing) = spec.buildable_phid {
        return rows::buildable_by_phid(&context.database, existing)
            .await?
            .ok_or_else(|| EngineError::Failed("the buildable went missing".to_owned()));
    }
    Ok(BuildableRow {
        id: 0,
        phid: phid.to_owned(),
        object_phid: spec.diff_phid.to_owned(),
        container_phid: spec.container_phid.map(str::to_owned),
        status: "preparing".to_owned(),
        is_manual: false,
    })
}

/// Plans the run over rows as they would be: what is left to PHP is an
/// error before anything is written.
async fn plan_run(context: &Context, spec: &Autobuild<'_>, now: i64) -> Result<(), EngineError> {
    let plan = match spec.plan {
        Some(plan) => plan.clone(),
        None => new_plan(spec, Phid::new("PHID-HMCP-planned"), now),
    };
    let step_phids: Vec<String> = (0..spec.new_steps.len())
        .map(|index| format!("PHID-HMCS-planned{index}"))
        .collect();
    let steps = planned_steps(context, spec, (&plan, &step_phids)).await?;
    let buildable = buildable_row(context, spec, "PHID-HMBB-planned").await?;
    let build = new_build(spec, (0, "PHID-HMBD-planned"), &buildable.phid, &plan);
    let mut sim = Sim::for_new_build(&context.database, buildable, build, (plan, steps), now)
        .await?
        .ok_or_else(|| unsupported("buildables whose object doesn't load"))?;
    sim.run_in_process()?;
    write::check(context, &sim.ops, now).await
}

/// Creates what `buildTargets()` creates for `spec` at `now`, and runs the
/// build in process: the new targets.
///
/// # Errors
///
/// [`EngineError::Unsupported`] before anything is written when a part of
/// the run is left to PHP; database errors.
pub async fn create(
    context: &Context,
    spec: &Autobuild<'_>,
    now: i64,
) -> Result<Vec<NewTarget>, EngineError> {
    check_config(&context.config)?;
    plan_run(context, spec, now).await?;
    let database = &context.database;
    let mut transaction = database.pool().begin().await?;
    let connection = &mut *transaction;
    // `generateBuildStepMap()`: the plan, then its new steps.
    let plan = if let Some(plan) = spec.plan {
        plan.clone()
    } else {
        insert_plan(connection, database, spec, now).await?
    };
    for (key, class) in spec.new_steps {
        let phid = Phid::generate(PhidType::new(*b"HMCS"), None);
        phab_db::sqlx::query(&format!(
            "INSERT INTO {} (phid, buildPlanPHID, className, details, dateCreated, \
             dateModified, sequence, name, description, stepAutoKey) VALUES (?, ?, ?, '[]', ?, \
             ?, 0, ?, '', ?)",
            database.table("harbormaster", "harbormaster_buildstep")
        ))
        .bind(phid.as_str())
        .bind(plan.phid.as_str())
        .bind(class)
        .bind(now)
        .bind(now)
        .bind(key)
        .bind(key)
        .execute(&mut *connection)
        .await?;
    }
    // `createOrLoadExisting()`.
    let buildable_phid = if let Some(phid) = spec.buildable_phid {
        phid.to_owned()
    } else {
        insert_buildable(connection, database, spec, now).await?
    };
    // `applyPlan()`: the pending build; the steps' `willStartBuild()` do
    // nothing for autotargets.
    let build_phid = Phid::generate(PhidType::new(*b"HMBD"), None).into_string();
    let build_id = phab_db::sqlx::query(&format!(
        "INSERT INTO {} (phid, buildablePHID, buildPlanPHID, buildStatus, dateCreated, \
         dateModified, buildGeneration, planAutoKey, buildParameters, initiatorPHID) VALUES \
         (?, ?, ?, 'pending', ?, ?, 0, ?, '[]', ?)",
        database.table("harbormaster", "harbormaster_build")
    ))
    .bind(&build_phid)
    .bind(&buildable_phid)
    .bind(plan.phid.as_str())
    .bind(now)
    .bind(now)
    .bind(PLAN_KEY)
    .bind(spec.actor)
    .execute(&mut *connection)
    .await?
    .last_insert_id();
    transaction.commit().await?;
    let build_id = i64::try_from(build_id).unwrap_or(i64::MAX);
    // The build worker, in process, over the rows just saved.
    let build = rows::build_by_id(database, build_id)
        .await?
        .ok_or_else(|| EngineError::Failed("the new build went missing".to_owned()))?;
    let mut sim = Sim::load_build(database, &build, now)
        .await?
        .ok_or_else(|| EngineError::Failed("the new build doesn't load".to_owned()))?;
    sim.run_in_process()?;
    write::apply(context, &sim.ops, now).await?;
    // `HarbormasterBuildTargetQuery::withBuildPHIDs()` of the new build.
    let found = phab_db::sqlx::query(&format!(
        "SELECT phid, className FROM {} WHERE buildPHID = ? ORDER BY id DESC",
        database.table("harbormaster", "harbormaster_buildtarget")
    ))
    .bind(&build_phid)
    .fetch_all(database.pool())
    .await?;
    found
        .iter()
        .map(|row| {
            Ok(NewTarget {
                class_name: db_rows::text(row, "className")?,
                phid: db_rows::text(row, "phid")?,
            })
        })
        .collect::<Result<_, phab_db::DbError>>()
        .map_err(EngineError::from)
}

/// The autoplan's row, with the application's default policies.
async fn insert_plan(
    connection: &mut MySqlConnection,
    database: &Database,
    spec: &Autobuild<'_>,
    now: i64,
) -> Result<Plan, EngineError> {
    let phid = Phid::generate(PhidType::new(*b"HMCP"), None);
    let id = phab_db::sqlx::query(&format!(
        "INSERT INTO {} (phid, name, planStatus, dateCreated, dateModified, planAutoKey, \
         viewPolicy, editPolicy, properties) VALUES (?, ?, 'active', ?, ?, ?, ?, ?, '[]')",
        database.table("harbormaster", "harbormaster_buildplan")
    ))
    .bind(phid.as_str())
    .bind(PLAN_KEY)
    .bind(now)
    .bind(now)
    .bind(PLAN_KEY)
    .bind(spec.new_plan_policies.0)
    .bind(spec.new_plan_policies.1)
    .execute(&mut *connection)
    .await?
    .last_insert_id();
    let mut plan = new_plan(spec, phid, now);
    plan.id = i64::try_from(id).unwrap_or(i64::MAX);
    Ok(plan)
}

/// The diff's automatic buildable (`createOrLoadExisting()`), preparing:
/// its PHID.
async fn insert_buildable(
    connection: &mut MySqlConnection,
    database: &Database,
    spec: &Autobuild<'_>,
    now: i64,
) -> Result<String, EngineError> {
    let phid = Phid::generate(PhidType::new(*b"HMBB"), None).into_string();
    phab_db::sqlx::query(&format!(
        "INSERT INTO {} (phid, buildablePHID, containerPHID, buildableStatus, dateCreated, \
         dateModified, isManualBuildable) VALUES (?, ?, ?, 'preparing', ?, ?, 0)",
        database.table("harbormaster", "harbormaster_buildable")
    ))
    .bind(&phid)
    .bind(spec.diff_phid)
    .bind(spec.container_phid)
    .bind(now)
    .bind(now)
    .execute(&mut *connection)
    .await?;
    Ok(phid)
}
