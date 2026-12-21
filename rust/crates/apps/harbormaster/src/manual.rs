//! Running a build plan manually (`HarbormasterPlanRunController`): a new
//! manual buildable of the object, its `build` message, then
//! `HarbormasterBuildable::applyPlan()`: a pending build of the plan
//! initiated by the actor, each step's `willStartBuild()` (nothing for the
//! steps Rust knows), and the build's `HarbormasterBuildWorker` task.
//!
//! The rows are Lisk's: no transaction, the IDs from MySQL.

use phab_core::{Phid, PhidType, php};
use phab_db::{Database, DbError, rows, worker};
use serde_json::json;

/// The steps whose `willStartBuild()` does nothing (the base class's).
/// `HarbormasterAbortOlderBuildsBuildStepImplementation` aborts other
/// builds, which is left to PHP.
const INERT_STEPS: &[&str] = &[
    "HarbormasterHTTPRequestBuildStepImplementation",
    "HarbormasterWaitForPreviousBuildStepImplementation",
    "HarbormasterArcUnitBuildStepImplementation",
    "HarbormasterArcLintBuildStepImplementation",
];

/// Whether every step of the plan `plan` starts a build without effect.
///
/// # Errors
///
/// Database errors.
pub async fn steps_are_inert(database: &Database, plan: &Phid) -> Result<bool, DbError> {
    let sql = format!(
        "SELECT className FROM {} WHERE buildPlanPHID = ?",
        database.table("harbormaster", "harbormaster_buildstep")
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(plan.as_str())
        .fetch_all(database.pool())
        .await?;
    for row in &found {
        if !INERT_STEPS.contains(&rows::text(row, "className")?.as_str()) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Runs the plan `plan` on the buildable PHID `buildable` contained by
/// `container`, as `actor`, at `now`: the new buildable's ID, which the
/// controller redirects to (`/B<id>`).
///
/// # Errors
///
/// Database errors.
pub async fn run(
    database: &Database,
    (actor, plan): (&str, &Phid),
    (buildable, container): (&str, &str),
    now: i64,
) -> Result<i64, DbError> {
    let mut transaction = database.pool().begin().await?;
    let connection = &mut *transaction;
    // `initializeNewBuildable()->setIsManualBuildable(true)`, saved.
    let buildable_phid = Phid::generate(PhidType::new(*b"HMBB"), None);
    let inserted = phab_db::sqlx::query(&format!(
        "INSERT INTO {} (phid, buildablePHID, containerPHID, buildableStatus, dateCreated, \
         dateModified, isManualBuildable) VALUES (?, ?, ?, 'preparing', ?, ?, 1)",
        database.table("harbormaster", "harbormaster_buildable")
    ))
    .bind(buildable_phid.as_str())
    .bind(buildable)
    .bind(container)
    .bind(now)
    .bind(now)
    .execute(&mut *connection)
    .await?;
    let buildable_id = i64::try_from(inserted.last_insert_id()).unwrap_or(i64::MAX);
    // `sendMessage(BUILDABLE_BUILD, false)`: the message, no task.
    phab_db::sqlx::query(&format!(
        "INSERT INTO {} (authorPHID, receiverPHID, type, isConsumed, dateCreated, \
         dateModified) VALUES (?, ?, 'build', 0, ?, ?)",
        database.table("harbormaster", "harbormaster_buildmessage")
    ))
    .bind(actor)
    .bind(buildable_phid.as_str())
    .bind(now)
    .bind(now)
    .execute(&mut *connection)
    .await?;
    // `applyPlan()`: the pending build, without parameters.
    let build_phid = Phid::generate(PhidType::new(*b"HMBD"), None);
    let inserted = phab_db::sqlx::query(&format!(
        "INSERT INTO {} (phid, buildablePHID, buildPlanPHID, buildStatus, dateCreated, \
         dateModified, buildGeneration, planAutoKey, buildParameters, initiatorPHID) VALUES \
         (?, ?, ?, 'pending', ?, ?, 0, NULL, '[]', ?)",
        database.table("harbormaster", "harbormaster_build")
    ))
    .bind(build_phid.as_str())
    .bind(buildable_phid.as_str())
    .bind(plan.as_str())
    .bind(now)
    .bind(now)
    .bind(actor)
    .execute(&mut *connection)
    .await?;
    let build_id = i64::try_from(inserted.last_insert_id()).unwrap_or(i64::MAX);
    // The ID Lisk set after the insert, an integer.
    let data = php::json_encode(&json!({ "buildID": build_id }));
    let task = worker::Task {
        class: crate::engine::BUILD_WORKER,
        data: &data,
        priority: worker::PRIORITY_DEFAULT,
        object_phid: Some(build_phid.as_str()),
    };
    worker::schedule_task(connection, database, task, now).await?;
    transaction.commit().await?;
    Ok(buildable_id)
}
