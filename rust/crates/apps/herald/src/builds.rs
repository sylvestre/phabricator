//! The builds Herald's "Run build plans" action queues
//! (`HarbormasterBuildRequest`), which the editor starts once the rules
//! applied: `HarbormasterBuildable::applyBuildPlans()`, the buildable of
//! the object (`createOrLoadExisting()`), then for each request a pending
//! build of its plan initiated by the rule (`applyPlan()`), each step's
//! `willStartBuild()` and the build's `HarbormasterBuildWorker` task.
//!
//! The rows are Lisk's: no transaction of their own, the IDs from MySQL.

use phab_core::{Phid, PhidType, php};
use phab_db::sqlx::MySqlConnection;
use phab_db::{Database, DbError, rows, worker};
use serde_json::json;

/// The steps whose `willStartBuild()` does nothing (the base class's).
/// `HarbormasterAbortOlderBuildsBuildStepImplementation` aborts other
/// builds, which is left to PHP.
pub const INERT_STEPS: &[&str] = &[
    "HarbormasterHTTPRequestBuildStepImplementation",
    "HarbormasterWaitForPreviousBuildStepImplementation",
    "HarbormasterArcUnitBuildStepImplementation",
    "HarbormasterArcLintBuildStepImplementation",
];

/// `HarbormasterBuildWorker`.
const BUILD_WORKER: &str = "HarbormasterBuildWorker";

/// A build plan as `applyBuildPlans()` reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// The plan's PHID.
    pub phid: String,
    /// `isDisabled()`: its status is `disabled`.
    pub disabled: bool,
    /// `getPlanAutoKey()`.
    pub auto_key: Option<String>,
    /// Whether every step starts a build without effect.
    pub inert: bool,
}

/// The plans `phids`, in no particular order; those which don't exist are
/// missing.
///
/// # Errors
///
/// Database errors.
pub async fn load_plans(database: &Database, phids: &[String]) -> Result<Vec<Plan>, DbError> {
    if phids.is_empty() {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT phid, planStatus, planAutoKey FROM {} WHERE phid IN ({})",
        database.table("harbormaster", "harbormaster_buildplan"),
        phab_db::placeholders(phids.len())
    );
    let found = phab_db::bind_all(phab_db::sqlx::query(&sql), phids.iter().map(String::as_str))
        .fetch_all(database.pool())
        .await?;
    let mut plans = Vec::new();
    for row in &found {
        let phid = rows::text(row, "phid")?;
        let sql = format!(
            "SELECT className FROM {} WHERE buildPlanPHID = ?",
            database.table("harbormaster", "harbormaster_buildstep")
        );
        let steps = phab_db::sqlx::query(&sql)
            .bind(&phid)
            .fetch_all(database.pool())
            .await?;
        let mut inert = true;
        for step in &steps {
            inert &= INERT_STEPS.contains(&rows::text(step, "className")?.as_str());
        }
        plans.push(Plan {
            phid,
            disabled: rows::text(row, "planStatus")? == "disabled",
            auto_key: rows::opt_text(row, "planAutoKey")?,
            inert,
        });
    }
    Ok(plans)
}

/// `createOrLoadExisting()`: the newest automatic buildable of `object`,
/// or a new one contained by `container`, preparing builds.
///
/// # Errors
///
/// Database errors.
pub async fn create_or_load_buildable(
    connection: &mut MySqlConnection,
    database: &Database,
    (object, container): (&str, &str),
    now: i64,
) -> Result<String, DbError> {
    let sql = format!(
        "SELECT phid FROM {} WHERE buildablePHID = ? AND isManualBuildable = 0 ORDER BY id DESC \
         LIMIT 1",
        database.table("harbormaster", "harbormaster_buildable")
    );
    if let Some(row) = phab_db::sqlx::query(&sql)
        .bind(object)
        .fetch_optional(&mut *connection)
        .await?
    {
        return rows::text(&row, "phid");
    }
    let phid = Phid::generate(PhidType::new(*b"HMBB"), None);
    phab_db::sqlx::query(&format!(
        "INSERT INTO {} (phid, buildablePHID, containerPHID, buildableStatus, dateCreated, \
         dateModified, isManualBuildable) VALUES (?, ?, ?, 'preparing', ?, ?, 0)",
        database.table("harbormaster", "harbormaster_buildable")
    ))
    .bind(phid.as_str())
    .bind(object)
    .bind(container)
    .bind(now)
    .bind(now)
    .execute(&mut *connection)
    .await?;
    Ok(phid.as_str().to_owned())
}

/// `applyPlan()`: a pending build of `plan` on the buildable `buildable`,
/// initiated by `initiator`, without parameters, and its task. The plan's
/// steps must be [`Plan::inert`].
///
/// # Errors
///
/// Database errors.
pub async fn apply_plan(
    connection: &mut MySqlConnection,
    database: &Database,
    (buildable, plan): (&str, &Plan),
    initiator: Option<&str>,
    now: i64,
) -> Result<i64, DbError> {
    let build_phid = Phid::generate(PhidType::new(*b"HMBD"), None);
    let inserted = phab_db::sqlx::query(&format!(
        "INSERT INTO {} (phid, buildablePHID, buildPlanPHID, buildStatus, dateCreated, \
         dateModified, buildGeneration, planAutoKey, buildParameters, initiatorPHID) VALUES \
         (?, ?, ?, 'pending', ?, ?, 0, ?, '[]', ?)",
        database.table("harbormaster", "harbormaster_build")
    ))
    .bind(build_phid.as_str())
    .bind(buildable)
    .bind(&plan.phid)
    .bind(now)
    .bind(now)
    .bind(plan.auto_key.as_deref())
    .bind(initiator)
    .execute(&mut *connection)
    .await?;
    let build_id = i64::try_from(inserted.last_insert_id()).unwrap_or(i64::MAX);
    // The ID Lisk set after the insert, an integer.
    let data = php::json_encode(&json!({ "buildID": build_id }));
    let task = worker::Task {
        class: BUILD_WORKER,
        data: &data,
        priority: worker::PRIORITY_DEFAULT,
        object_phid: Some(build_phid.as_str()),
    };
    worker::schedule_task(connection, database, task, now).await?;
    Ok(build_id)
}

/// `applyBuildPlans()` of `requests` (each a plan and the rule which
/// asked for it, in order) on `object`, contained by `container`: nothing
/// without requests; disabled plans are skipped.
///
/// # Errors
///
/// Database errors.
pub async fn apply_build_plans(
    connection: &mut MySqlConnection,
    database: &Database,
    (object, container): (&str, &str),
    requests: &[(Plan, String)],
    now: i64,
) -> Result<(), DbError> {
    if requests.is_empty() {
        return Ok(());
    }
    let buildable =
        create_or_load_buildable(connection, database, (object, container), now).await?;
    for (plan, initiator) in requests {
        if plan.disabled {
            continue;
        }
        apply_plan(
            connection,
            database,
            (&buildable, plan),
            Some(initiator.as_str()),
            now,
        )
        .await?;
    }
    Ok(())
}
