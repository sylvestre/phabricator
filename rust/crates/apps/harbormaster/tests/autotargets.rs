//! `harbormaster.queryautotargets` when `HarbormasterTargetEngine` must
//! create something, against a test database: the autoplan and its steps,
//! the diff's buildable, the build, and its worker tasks run in process.
//!
//! Alice calls. Diff 1 belongs to her open revision, which has a Git
//! repository; diff 2 to Bob, without revision; diff 3 to her revision
//! too, with a buildable whose HTTP build passed.

// One database, several scenarios: creating schemas is slow.
#![allow(clippy::too_many_lines)]

use phab_conduit::{Context, Envelope, HttpRequest, Mode, Registry, Response, call};
use phab_core::Config;
use phab_db::testing::TestDatabase;
use serde_json::{Value, json};

const TOKEN: &str = "api-atatatatatatatatatatatatatat";
const NOW: i64 = 1_700_000_000;

const DATABASES: &[&str] = &[
    "harbormaster",
    "differential",
    "repository",
    "project",
    "user",
    "policy",
    "spaces",
    "conduit",
    "auth",
    "worker",
    "file",
    "herald",
];

const SEED: &str = "\
    INSERT INTO `{ns}_user`.user (phid, userName, realName, dateCreated, dateModified, \
      conduitCertificate, isSystemAgent, isDisabled, isAdmin, isEmailVerified, isApproved, \
      accountSecret, isEnrolledInMultiFactor, isMailingList) VALUES \
    ('PHID-USER-alice', 'alice', 'Alice', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0); \
    INSERT INTO `{ns}_conduit`.conduit_token \
      (objectPHID, tokenType, token, expires, dateCreated, dateModified) VALUES \
    ('PHID-USER-alice', 'api', 'TOKEN', NULL, 1, 1); \
    INSERT INTO `{ns}_repository`.repository (id, phid, name, callsign, repositorySlug, \
      versionControlSystem, details, dateCreated, dateModified, viewPolicy, editPolicy, \
      pushPolicy) VALUES \
    (1, 'PHID-REPO-git', 'Git', 'GIT', 'git', 'git', \
      '{\"remote-uri\":\"https:\\\\/\\\\/example.test\\\\/git\"}', 1, 1, 'users', 'admin', \
      'admin'); \
    INSERT INTO `{ns}_differential`.differential_revision (id, title, phid, status, \
      summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
      viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES \
    (1, 'Open', 'PHID-DREV-open', 'needs-review', '', '', 'PHID-USER-alice', 1, 1, '{}', 'k', \
      'users', 'users', 'PHID-REPO-git', '{}', 'PHID-DIFF-3'); \
    INSERT INTO `{ns}_differential`.differential_diff (id, phid, revisionID, authorPHID, \
      lintStatus, unitStatus, lineCount, dateCreated, dateModified, viewPolicy) VALUES \
    (1, 'PHID-DIFF-1', 1, 'PHID-USER-alice', 0, 0, 1, 1, 1, 'users'), \
    (2, 'PHID-DIFF-2', NULL, 'PHID-USER-bob', 0, 0, 1, 1, 1, 'users'), \
    (3, 'PHID-DIFF-3', 1, 'PHID-USER-alice', 0, 0, 1, 1, 1, 'users'); \
    INSERT INTO `{ns}_harbormaster`.harbormaster_buildplan (id, phid, name, planStatus, \
      dateCreated, dateModified, planAutoKey, viewPolicy, editPolicy, properties) VALUES \
    (1, 'PHID-HMCP-1', 'Try', 'active', 1, 1, NULL, 'users', 'admin', '[]'); \
    INSERT INTO `{ns}_harbormaster`.harbormaster_buildable (id, phid, buildablePHID, \
      containerPHID, buildableStatus, dateCreated, dateModified, isManualBuildable) VALUES \
    (1, 'PHID-HMBB-3', 'PHID-DIFF-3', 'PHID-DREV-open', 'passed', 10, 11, 0); \
    INSERT INTO `{ns}_harbormaster`.harbormaster_build (id, phid, buildablePHID, \
      buildPlanPHID, buildStatus, dateCreated, dateModified, buildGeneration, planAutoKey, \
      buildParameters, initiatorPHID) VALUES \
    (1, 'PHID-HMBD-1', 'PHID-HMBB-3', 'PHID-HMCP-1', 'passed', 1, 1, 1, NULL, '[]', NULL)";

fn config() -> Config {
    let mut config = Config::default();
    if let Value::Object(map) = json!({
        "phabricator.base-uri": "http://phabricator.test/",
    }) {
        config.push_layer("test", map);
    }
    config
}

async fn call(context: &Context, params: Value) -> Response {
    let mut registry = Registry::default();
    phab_app_harbormaster::register(&mut registry);
    let mut params = params;
    params["__conduit__"] = json!({"token": TOKEN});
    let body: String = form_urlencoded::Serializer::new(String::new())
        .append_pair("params", &params.to_string())
        .finish();
    let http = HttpRequest {
        body,
        ..HttpRequest::default()
    };
    call::dispatch(
        context,
        &registry,
        "harbormaster.queryautotargets",
        &http,
        Mode::Serve,
        NOW,
    )
    .await
    .response
}

async fn answer(context: &Context, params: Value) -> Value {
    match call(context, params.clone()).await {
        Response::Envelope(Envelope {
            result,
            error_code: None,
            ..
        }) => result,
        other => panic!("{params}: expected an answer, got {other:?}"),
    }
}

/// The rows `sql` selects, as one `line` column each.
async fn lines(test_db: &TestDatabase, sql: &str) -> Vec<String> {
    let sql = sql.replace("{ns}", test_db.database().namespace());
    phab_db::sqlx::query(&sql)
        .fetch_all(test_db.database().pool())
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"))
        .iter()
        .map(|row| phab_db::rows::text(row, "line").expect("a line"))
        .collect()
}

#[tokio::test]
async fn creates_autotargets() {
    let Some(test_db) = TestDatabase::create(DATABASES).await else {
        return;
    };
    test_db.execute(&SEED.replace("TOKEN", TOKEN)).await;
    let context = Context {
        database: test_db.database().clone(),
        config: config(),
        hostname: "web1".to_owned(),
    };

    // Nothing exists: the plan, the lint step, the buildable, the build,
    // its lint target (waiting), and both tasks, run and archived.
    let first = answer(
        &context,
        json!({"objectPHID": "PHID-DIFF-1", "targetKeys": ["arcanist.lint"]}),
    )
    .await;
    let lint = first["targetMap"]["arcanist.lint"]
        .as_str()
        .expect("a lint target")
        .to_owned();
    assert!(lint.starts_with("PHID-HMBT-"), "{first}");
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', id, name, planStatus, planAutoKey, viewPolicy, editPolicy, \
               properties, dateCreated) AS line \
             FROM `{ns}_harbormaster`.harbormaster_buildplan ORDER BY id",
        )
        .await,
        [
            "1 Try active users admin [] 1".to_owned(),
            "2 arcanist active arcanist users admin [] 1700000000".to_owned(),
        ]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', id, className, details, sequence, name, description, \
               stepAutoKey) AS line FROM `{ns}_harbormaster`.harbormaster_buildstep ORDER BY id",
        )
        .await,
        ["1 HarbormasterArcLintBuildStepImplementation [] 0 arcanist.lint  arcanist.lint"]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', id, buildablePHID, containerPHID, buildableStatus, \
               isManualBuildable) AS line FROM `{ns}_harbormaster`.harbormaster_buildable \
             ORDER BY id",
        )
        .await,
        [
            "1 PHID-DIFF-3 PHID-DREV-open passed 0",
            "2 PHID-DIFF-1 PHID-DREV-open preparing 0",
        ]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', id, buildStatus, buildGeneration, planAutoKey, \
               buildParameters, initiatorPHID) AS line \
             FROM `{ns}_harbormaster`.harbormaster_build WHERE id > 1 ORDER BY id",
        )
        .await,
        ["2 building 1 arcanist [] PHID-USER-alice"]
    );
    let targets = lines(
        &test_db,
        "SELECT CONCAT_WS(' ', id, phid, name, className, details, targetStatus, \
           dateStarted, IFNULL(dateCompleted, '-'), buildGeneration) AS line \
         FROM `{ns}_harbormaster`.harbormaster_buildtarget ORDER BY id",
    )
    .await;
    assert_eq!(
        targets,
        [format!(
            "1 {lint} arcanist.lint HarbormasterArcLintBuildStepImplementation [] \
             target/waiting 1700000000 - 1"
        )]
    );
    let variables = lines(
        &test_db,
        "SELECT variables AS line FROM `{ns}_harbormaster`.harbormaster_buildtarget",
    )
    .await;
    let variables: Value = serde_json::from_str(&variables[0]).expect("variables");
    assert_eq!(
        variables["repository.uri"],
        json!("https://example.test/git")
    );
    assert_eq!(variables["build.id"], json!("2"));
    assert_eq!(variables["initiator.phid"], json!("PHID-USER-alice"));
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', t.id, t.taskClass, t.priority, t.objectPHID, \
               IFNULL(t.leaseOwner, '-'), t.result, t.duration, t.archivedEpoch, d.data) AS line \
             FROM `{ns}_worker`.worker_archivetask t JOIN `{ns}_worker`.worker_taskdata d \
             ON d.id = t.dataID ORDER BY t.id",
        )
        .await,
        [
            format!("1 HarbormasterTargetWorker 2000 {lint} - 0 0 1700000000 {{\"targetID\":1}}"),
            format!(
                "2 HarbormasterBuildWorker 2000 {} - 0 0 1700000000 {{\"buildID\":2}}",
                lines(
                    &test_db,
                    "SELECT phid AS line FROM `{ns}_harbormaster`.harbormaster_build WHERE id = 2",
                )
                .await[0]
            ),
        ]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CAST(id AS CHAR) AS line FROM `{ns}_worker`.worker_activetask",
        )
        .await,
        Vec::<String>::new()
    );

    // Asked again, with the unit key too: the build exists, but the unit
    // step doesn't (PHP creates it and returns no target for it).
    assert!(matches!(
        call(
            &context,
            json!({"objectPHID": "PHID-DIFF-1", "targetKeys": ["arcanist.lint", "arcanist.unit"]}),
        )
        .await,
        Response::Fallback { .. }
    ));
    // The lint key alone: the existing target.
    assert_eq!(
        answer(
            &context,
            json!({"objectPHID": "PHID-DIFF-1", "targetKeys": ["arcanist.lint"]}),
        )
        .await,
        json!({"targetMap": {"arcanist.lint": lint}})
    );

    // Diff 3's buildable passed: the autobuild makes it building (no
    // revision edit: the buildable is building), and the unit step is
    // created on the existing plan.
    let third = answer(
        &context,
        json!({"objectPHID": "PHID-DIFF-3", "targetKeys": ["arcanist.unit", "arcanist.lint"]}),
    )
    .await;
    let map = third["targetMap"].as_object().expect("a map");
    assert_eq!(
        map.keys().map(String::as_str).collect::<Vec<_>>(),
        ["arcanist.unit", "arcanist.lint"]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', id, buildableStatus) AS line \
             FROM `{ns}_harbormaster`.harbormaster_buildable WHERE id = 1",
        )
        .await,
        ["1 building"]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', id, name) AS line FROM `{ns}_harbormaster`.harbormaster_buildstep \
             ORDER BY id",
        )
        .await,
        ["1 arcanist.lint", "2 arcanist.unit"]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', name, targetStatus) AS line \
             FROM `{ns}_harbormaster`.harbormaster_buildtarget WHERE id > 1 ORDER BY id",
        )
        .await,
        [
            "arcanist.unit target/waiting",
            "arcanist.lint target/waiting"
        ]
    );

    // Bob's diff without revision: the buildable's edit policy is his.
    assert!(matches!(
        call(
            &context,
            json!({"objectPHID": "PHID-DIFF-2", "targetKeys": ["arcanist.lint"]}),
        )
        .await,
        Response::Fallback { .. }
    ));
    test_db.drop_databases().await;
}

/// The autoplan gets the application's default view policy of new plans,
/// read under PHP's misspelled key (`harbomaster.plan.default.view`).
#[tokio::test]
async fn new_autoplans_take_the_default_view_policy() {
    let Some(test_db) = TestDatabase::create(DATABASES).await else {
        return;
    };
    test_db.execute(&SEED.replace("TOKEN", TOKEN)).await;
    let mut config = config();
    if let Value::Object(map) = json!({"phabricator.application-settings": {
        "PHID-APPS-PhabricatorHarbormasterApplication": {"policy": {
            "harbomaster.plan.default.view": "admin",
        }}
    }}) {
        config.push_layer("settings", map);
    }
    let context = Context {
        database: test_db.database().clone(),
        config,
        hostname: "web1".to_owned(),
    };
    answer(
        &context,
        json!({"objectPHID": "PHID-DIFF-1", "targetKeys": ["arcanist.lint"]}),
    )
    .await;
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', id, viewPolicy, editPolicy) AS line \
             FROM `{ns}_harbormaster`.harbormaster_buildplan WHERE id = 2",
        )
        .await,
        ["2 admin admin"]
    );
}
