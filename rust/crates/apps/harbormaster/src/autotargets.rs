//! `harbormaster.queryautotargets`
//! (`HarbormasterQueryAutotargetsConduitAPIMethod`): the autotargets of a
//! diff, which `arc diff` and libmozdata's lint and coverage uploads
//! report results to.
//!
//! `HarbormasterTargetEngine::buildTargets()` creates the autoplan, its
//! steps, the buildable and the build when they are missing, and runs the
//! build in process ([`crate::engine::autobuild`]). Left to PHP: objects
//! named by monograms or other than diffs, diffs the viewer can't see, new
//! steps of a plan whose build exists already, builds the viewer may not
//! create (diffs without a revision, of another author: the policy
//! exception follows writes), runs which edit the revision, and targets of
//! unknown implementations.

use std::collections::HashMap;

use phab_conduit::pager::{self, Direction, core_error};
use phab_conduit::search::Clauses;
use phab_conduit::{ApiRequest, Application, Method, MethodError, MethodFuture};
use phab_core::{Phid, PhidType};
use serde_json::{Map, Value, json};

use crate::engine::{EngineError, autobuild};
use crate::query::{Order, Query};
use crate::storage::{Build, Buildable, Plan, Step, Target};
use crate::visibility;

/// `HarbormasterArcLintBuildStepImplementation::STEPKEY`.
pub const LINT_KEY: &str = "arcanist.lint";

/// `HarbormasterArcUnitBuildStepImplementation::STEPKEY`.
pub const UNIT_KEY: &str = "arcanist.unit";

/// `HarbormasterBuildArcanistAutoplan::PLANKEY`, the plan of both.
const PLAN_KEY: &str = "arcanist";

/// `PhabricatorObjectQuery::withNames(array($phid))->executeOne()` for a
/// diff PHID: `Ok(None)` when it doesn't exist.
async fn load_diff(request: &ApiRequest<'_>, phid: &str) -> Result<Option<Phid>, MethodError> {
    let database = &request.context.database;
    let sql = format!(
        "SELECT id FROM {} WHERE phid = ?",
        database.table("differential", "differential_diff")
    );
    if phab_db::sqlx::query(&sql)
        .bind(phid)
        .fetch_optional(database.pool())
        .await?
        .is_none()
    {
        return Ok(None);
    }
    let phid = Phid::new(phid);
    if !visibility::buildable_objects(request, std::slice::from_ref(&phid))
        .await?
        .contains_key(&phid)
    {
        return Err(MethodError::Unsupported("a diff the viewer can't see"));
    }
    Ok(Some(phid))
}

/// The `targetKeys` parameter, which defaults to an empty list.
fn target_keys(value: Option<&Value>) -> Result<Vec<String>, MethodError> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(keys)) => keys
            .iter()
            .map(|key| key.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
            .ok_or(MethodError::Unsupported(
                "target keys which are not strings",
            )),
        Some(_) => Err(MethodError::Unsupported("target keys which are not a list")),
    }
}

/// `getAutosteps()`: every key must be an autotarget step key.
fn check_keys(keys: &[String]) -> Result<(), MethodError> {
    for key in keys {
        match key.as_str() {
            LINT_KEY | UNIT_KEY => {}
            // mpull() files the implementations without a key under "".
            "" => return Err(MethodError::Unsupported("an empty autotarget key")),
            other => {
                return Err(core_error(format!(
                    "No build step provides autotarget \"{other}\"!"
                )));
            }
        }
    }
    Ok(())
}

/// The autoplan, when it exists, and its steps
/// (`HarbormasterBuildPlanQuery::withPlanAutoKeys()->needBuildSteps()`).
async fn autoplan(request: &ApiRequest<'_>) -> Result<Option<(Plan, Vec<Step>)>, MethodError> {
    let mut clauses = Clauses::default();
    clauses.condition("plan.planAutoKey = ?", [json!(PLAN_KEY)]);
    let Some(plan) = Query::<Plan>::new(request, clauses, Order::Newest)
        .all()
        .await?
        .into_iter()
        .next()
    else {
        return Ok(None);
    };
    let mut clauses = Clauses::default();
    clauses.condition("step.buildPlanPHID = ?", [json!(plan.phid.as_str())]);
    let steps: Vec<Step> = Query::<Step>::new(request, clauses, Order::Newest)
        .all()
        .await?;
    Ok(Some((plan, steps)))
}

/// The implementation of an autotarget key (`getAutosteps()`).
fn implementation(key: &str) -> &'static str {
    if key == LINT_KEY {
        "HarbormasterArcLintBuildStepImplementation"
    } else {
        "HarbormasterArcUnitBuildStepImplementation"
    }
}

/// `HarbormasterBuildable::createOrLoadExisting()` when it exists: the
/// newest automatic buildable of the diff.
async fn buildable(
    request: &ApiRequest<'_>,
    diff: &Phid,
) -> Result<Option<Buildable>, MethodError> {
    let mut clauses = Clauses::default();
    clauses.condition("buildable.buildablePHID = ?", [json!(diff.as_str())]);
    clauses.condition("buildable.isManualBuildable = ?", [json!(0)]);
    let query = Query::<Buildable>::new(request, clauses, Order::Newest);
    Ok(pager::execute(&query, None, Direction::Forward, 1)
        .await?
        .into_iter()
        .next())
}

/// `generateBuildTargetMap()` when the build exists: the targets of the
/// current generation of each build, by step key; `None` without build.
async fn target_map(
    request: &ApiRequest<'_>,
    buildable: &Buildable,
    plan: &Plan,
) -> Result<Option<HashMap<String, Phid>>, MethodError> {
    let mut clauses = Clauses::default();
    clauses.condition("b.buildablePHID = ?", [json!(buildable.phid.as_str())]);
    clauses.condition("b.buildPlanPHID = ?", [json!(plan.phid.as_str())]);
    let builds = Query::<Build>::new(request, clauses, Order::Newest)
        .all()
        .await?;
    if builds.is_empty() {
        return Ok(None);
    }
    let mut clauses = Clauses::default();
    clauses.in_list(
        "target.buildPHID",
        builds.iter().map(|build| json!(build.phid.as_str())),
    );
    // needBuildTargets(): the targets oldest first, grouped by build.
    let mut targets: HashMap<Phid, Vec<Target>> = HashMap::new();
    for target in Query::<Target>::new(request, clauses, Order::Oldest)
        .all()
        .await?
    {
        targets
            .entry(target.build_phid.clone())
            .or_default()
            .push(target);
    }
    let mut map = HashMap::new();
    for build in &builds {
        for target in targets.get(&build.phid).into_iter().flatten() {
            if target.generation != build.generation {
                continue;
            }
            let (_, key) = crate::step_implementation(&target.class_name).ok_or(
                MethodError::Unsupported("targets of unknown implementations"),
            )?;
            if let Some(key) = key {
                map.insert(key.to_owned(), target.phid.clone());
            }
        }
    }
    Ok(Some(map))
}

/// The diff's revision PHID (`getHarbormasterContainerPHID()`) and author.
async fn diff_row(
    request: &ApiRequest<'_>,
    diff: &Phid,
) -> Result<(Option<String>, Option<String>), MethodError> {
    let database = &request.context.database;
    let row = phab_db::sqlx::query(&format!(
        "SELECT revision.phid AS revisionPHID, diff.authorPHID FROM {} diff LEFT JOIN {} revision \
         ON revision.id = diff.revisionID WHERE diff.phid = ?",
        database.table("differential", "differential_diff"),
        database.table("differential", "differential_revision")
    ))
    .bind(diff.as_str())
    .fetch_one(database.pool())
    .await?;
    Ok((
        phab_db::rows::opt_text(&row, "revisionPHID")?,
        phab_db::rows::opt_text(&row, "authorPHID")?,
    ))
}

/// `buildTargets()`: the targets by step key, created with their plan,
/// steps, buildable and build when they are missing.
async fn build_targets(
    request: &ApiRequest<'_>,
    diff: &Phid,
    keys: &[String],
) -> Result<HashMap<String, Phid>, MethodError> {
    let plan = autoplan(request).await?;
    // `getAutosteps()` in the order asked, then the steps the plan lacks.
    let mut new_steps: Vec<(&str, &str)> = Vec::new();
    for key in keys {
        let exists = plan.as_ref().is_some_and(|(_, steps)| {
            steps
                .iter()
                .any(|step| step.auto_key.as_deref() == Some(key.as_str()))
        });
        if !exists && !new_steps.iter().any(|(new, _)| new == key) {
            new_steps.push((key.as_str(), implementation(key)));
        }
    }
    let buildable = buildable(request, diff).await?;
    if let (Some((plan, _)), Some(buildable)) = (&plan, &buildable)
        && let Some(map) = target_map(request, buildable, plan).await?
    {
        if !new_steps.is_empty() {
            return Err(MethodError::Unsupported(
                "new steps of an autoplan whose build exists",
            ));
        }
        return Ok(map);
    }
    // `requireCapability(CAN_EDIT)` on the buildable: a diff's revision
    // gives it the most open policy, which every user has; a diff without
    // one, its author.
    let (container, author) = diff_row(request, diff).await?;
    let actor = crate::writes::actor(request)?;
    let actor = actor.as_str();
    if container.is_none() && author.as_deref() != Some(actor) {
        return Err(MethodError::Unsupported(
            "autotargets of diffs without a revision, by another author",
        ));
    }
    let applications = phab_policy::ApplicationPolicies::from_config(&request.context.config);
    let policy = |(capability, default): (&'static str, &'static str)| {
        applications
            .custom_policy(
                crate::APPLICATION.class,
                phab_policy::Capability(capability),
                default,
            )
            .to_owned()
    };
    let policies = (
        policy(("harbormaster.plan.default.view", "users")),
        policy(("harbormaster.plan.default.edit", "admin")),
    );
    let spec = autobuild::Autobuild {
        actor,
        diff_phid: diff.as_str(),
        container_phid: container.as_deref(),
        plan: plan.as_ref().map(|(plan, _)| plan),
        new_plan_policies: (&policies.0, &policies.1),
        new_steps: &new_steps,
        buildable_phid: buildable.as_ref().map(|buildable| buildable.phid.as_str()),
    };
    let created = autobuild::create(request.context, &spec, request.now)
        .await
        .map_err(|error| match error {
            EngineError::Unsupported(_) => {
                MethodError::Unsupported("autotargets whose build runs code left to PHP")
            }
            EngineError::Database(error) => MethodError::from(error),
            other => MethodError::internal(other.to_string()),
        })?;
    let mut map = HashMap::new();
    for target in created {
        let (_, key) = crate::step_implementation(&target.class_name).ok_or(
            MethodError::Unsupported("targets of unknown implementations"),
        )?;
        if let Some(key) = key {
            map.insert(key.to_owned(), Phid::new(target.phid));
        }
    }
    Ok(map)
}

/// `harbormaster.queryautotargets`.
pub struct QueryAutotargets;

impl Method for QueryAutotargets {
    fn name(&self) -> &'static str {
        "harbormaster.queryautotargets"
    }

    fn params(&self) -> &'static [&'static str] {
        &["objectPHID", "targetKeys"]
    }

    fn application(&self) -> Option<Application> {
        Some(crate::APPLICATION)
    }

    fn execute<'a>(&'a self, request: &'a ApiRequest<'a>) -> MethodFuture<'a> {
        Box::pin(async move {
            let name = match request.value("objectPHID") {
                Some(Value::String(name))
                    if Phid::new(name.as_str()).phid_type() == PhidType::DIFF =>
                {
                    name
                }
                _ => return Err(MethodError::Unsupported("autotargets of other objects")),
            };
            let Some(diff) = load_diff(request, name).await? else {
                return Err(core_error(format!("No such object \"{name}\" exists.")));
            };
            let keys = target_keys(request.value("targetKeys"))?;
            if keys.is_empty() {
                return Ok(json!({"targetMap": []}));
            }
            check_keys(&keys)?;
            let targets = build_targets(request, &diff, &keys).await?;
            // array_select_keys(): in the order asked, each key once.
            let mut map = Map::new();
            for key in &keys {
                if let Some(phid) = targets.get(key) {
                    map.insert(key.clone(), json!(phid.as_str()));
                }
            }
            let map = if map.is_empty() {
                json!([])
            } else {
                Value::Object(map)
            };
            Ok(json!({"targetMap": map}))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        assert_eq!(target_keys(None), Ok(vec![]));
        assert!(target_keys(Some(&json!("x"))).is_err());
        assert_eq!(check_keys(&[LINT_KEY.to_owned()]), Ok(()));
        assert_eq!(
            check_keys(&["x".to_owned()]),
            Err(core_error(
                "No build step provides autotarget \"x\"!".to_owned()
            ))
        );
    }
}
