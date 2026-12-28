//! Harbormaster (`PhabricatorHarbormasterApplication`): the read-only
//! Conduit methods, `harbormaster.*.search` and the legacy
//! `harbormaster.querybuildables`, `harbormaster.querybuilds` and
//! `harbormaster.queryautotargets`, and the writes of build systems:
//! `harbormaster.sendmessage` and `harbormaster.createartifact`.
//!
//! Harbormaster objects inherit their policies along a chain: a buildable
//! from the object it builds (a diff or a commit), a build from its
//! buildable, a target from its build, artifacts and logs from their
//! target; a step from its build plan, which has policies of its own.
//! `harbormaster.buildplan.edit` edits plans ([`plan_edit`]),
//! `harbormaster.step.edit` the custom fields of steps ([`step_edit`]);
//! `harbormaster.build.edit` and `harbormaster.buildable.edit` have no
//! field (their commands are messages, sent by `sendmessage`; the MFA
//! extension is disabled) and only save their object ([`object_edit`]). The write methods queue the
//! build workers' tasks, which [`engine`] runs. [`web`] is what the web
//! pages read.

pub mod artifact;
pub mod autotargets;
pub mod build;
pub mod buildable;
mod constraints;
pub mod drafts;
pub mod engine;
pub mod manual;
pub mod message;
pub mod object_edit;
pub mod plan;
pub mod plan_edit;
mod query;
pub mod step_edit;
mod storage;
pub mod target;
mod visibility;
pub mod web;
mod writes;

use phab_conduit::{ApiRequest, Application, MethodError, Registry};
use phab_core::Config;
use phab_core::phid::phid_type_of;
use phab_policy::{POLICY_PUBLIC, POLICY_USER};
use serde_json::{Map, Value, json};

/// `PhabricatorHarbormasterApplication`.
pub const APPLICATION: Application = Application {
    class: "PhabricatorHarbormasterApplication",
    name: "Harbormaster",
};

/// The build logs of these PHIDs the viewer can see, for the files their
/// logs are archived into (`PhabricatorFileQuery`'s attached objects):
/// none when the viewer can't see Harbormaster, as
/// `PhabricatorObjectQuery`'s application checks drop them.
fn visible_logs<'a>(
    request: &'a phab_conduit::ApiRequest<'a>,
    phids: Vec<phab_core::Phid>,
) -> phab_app_files::search::VisibleFuture<'a> {
    Box::pin(async move {
        if !can_see_harbormaster(request).await? {
            return Ok(std::collections::HashSet::new());
        }
        Ok(web::logs_by_phid(request, &phids)
            .await?
            .into_iter()
            .map(|log| log.phid)
            .collect())
    })
}

/// Whether the request's viewer can see Harbormaster
/// (`isClassInstalledForViewer()`).
async fn can_see_harbormaster(request: &ApiRequest<'_>) -> Result<bool, MethodError> {
    can_see_application(request, APPLICATION.class).await
}

/// Whether the request's viewer can see the application `class`
/// (`isClassInstalledForViewer()`).
pub(crate) async fn can_see_application(
    request: &ApiRequest<'_>,
    class: &str,
) -> Result<bool, MethodError> {
    let context = request.context;
    let subject = phab_policy::ApplicationPolicies::from_config(&context.config)
        .subject(class, context.config.allow_public());
    let facts = phab_policy::loader::load_facts(
        &context.database,
        &context.config,
        &request.viewer,
        &[&subject],
        &phab_policy::loader::NoExtendedObjects,
        request.now,
    )
    .await?;
    Ok(phab_policy::filter::can_see_application(
        &request.viewer,
        class,
        &facts,
    )?)
}

/// Registers the Harbormaster methods, and the visibility of the build
/// logs files are attached to.
pub fn register(registry: &mut Registry) {
    phab_app_files::search::set_object_checker("HMCL", visible_logs);
    registry.register(buildable::BuildableSearch);
    registry.register(buildable::QueryBuildables);
    registry.register(build::BuildSearch);
    registry.register(build::QueryBuilds);
    registry.register(plan::BuildPlanSearch);
    registry.register(plan::StepSearch);
    registry.register(plan_edit::BuildPlanEdit);
    registry.register(step_edit::StepEdit);
    registry.register(object_edit::BuildEdit);
    registry.register(object_edit::BuildableEdit);
    registry.register(target::TargetSearch);
    registry.register(target::ArtifactSearch);
    registry.register(target::LogSearch);
    registry.register(autotargets::QueryAutotargets);
    registry.register(message::SendMessage);
    registry.register(artifact::CreateArtifact);
}

/// The parameters of every `*.search` method
/// (`PhabricatorSearchEngineAPIMethod::defineParamTypes()`).
const SEARCH_PARAMS: &[&str] = &[
    "queryKey",
    "constraints",
    "attachments",
    "order",
    "before",
    "after",
    "limit",
];

/// `PhabricatorPolicies::getMostOpenPolicy()`.
fn most_open(config: &Config) -> &'static str {
    if config.allow_public() {
        POLICY_PUBLIC
    } else {
        POLICY_USER
    }
}

/// `PhabricatorEnv::getProductionURI()` of a path.
fn production_uri(request: &ApiRequest<'_>, path: &str) -> Result<String, MethodError> {
    let config = &request.context.config;
    let base = match config.nonempty_string("phabricator.production-uri") {
        Some(uri) => uri,
        None => config.base_uri().map_err(MethodError::internal)?,
    };
    Ok(format!("{}{path}", base.trim_end_matches('/')))
}

/// `PhabricatorEnv::getURI()` of a path.
fn uri(request: &ApiRequest<'_>, path: &str) -> Result<String, MethodError> {
    request
        .context
        .config
        .uri(path)
        .map_err(MethodError::internal)
}

/// One result of a search (`buildConduitResponse()`): `fields` are the
/// object's own, followed by `dateCreated` and `dateModified`
/// (`PhabricatorLiskSearchEngineExtension`) and `policy`
/// (`PhabricatorPolicySearchEngineExtension`).
fn search_result(
    id: i64,
    phid: &str,
    mut fields: Map<String, Value>,
    dates: (i64, i64),
    policy: Value,
    attachments: Map<String, Value>,
) -> Value {
    fields.insert("dateCreated".to_owned(), json!(dates.0));
    fields.insert("dateModified".to_owned(), json!(dates.1));
    fields.insert("policy".to_owned(), policy);
    let mut result = Map::new();
    result.insert("id".to_owned(), json!(id));
    result.insert("type".to_owned(), json!(phid_type_of(phid).as_str()));
    result.insert("phid".to_owned(), json!(phid));
    result.insert("fields".to_owned(), Value::Object(fields));
    result.insert("attachments".to_owned(), Value::Object(attachments));
    Value::Object(result)
}

/// `HarbormasterBuildStepImplementation::getImplementation()`: the
/// implementations of this install, by class, with `getName()` and
/// `getBuildStepAutotargetStepKey()`.
fn step_implementation(class: &str) -> Option<(&'static str, Option<&'static str>)> {
    Some(match class {
        "HarbormasterAbortOlderBuildsBuildStepImplementation" => ("Abort Older Builds", None),
        "HarbormasterArcLintBuildStepImplementation" => {
            ("Arcanist Lint Results", Some(autotargets::LINT_KEY))
        }
        "HarbormasterArcUnitBuildStepImplementation" => {
            ("Arcanist Unit Results", Some(autotargets::UNIT_KEY))
        }
        "HarbormasterHTTPRequestBuildStepImplementation" => ("Make HTTP Request", None),
        "HarbormasterWaitForPreviousBuildStepImplementation" => {
            ("Wait for Previous Commits to Build", None)
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn implementations() {
        assert_eq!(
            step_implementation("HarbormasterArcUnitBuildStepImplementation"),
            Some(("Arcanist Unit Results", Some("arcanist.unit")))
        );
        assert_eq!(step_implementation("Nope"), None);
    }
}
