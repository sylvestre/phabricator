//! The mention edges of revisions in the texts of other applications'
//! editors (`edit::mentions`), through the planner Differential registers
//! for the projects editor, against a test database.

use phab_conduit::{Context, Envelope, HttpRequest, Mode, Registry, Response, call};
use phab_core::Config;
use phab_db::testing::TestDatabase;
use serde_json::{Value, json};

const TOKEN: &str = "api-mnmnmnmnmnmnmnmnmnmnmnmnmnmn";
const NOW: i64 = 1_700_000_000;

const DATABASES: &[&str] = &[
    "differential",
    "audit",
    "repository",
    "project",
    "user",
    "policy",
    "spaces",
    "conduit",
    "auth",
    "herald",
    "worker",
    "harbormaster",
    "search",
];

async fn setup() -> Option<(TestDatabase, Context)> {
    let test_db = TestDatabase::create(DATABASES).await?;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (phid, userName, realName, dateCreated, dateModified, \
               conduitCertificate, isSystemAgent, isDisabled, isAdmin, isEmailVerified, isApproved, \
               accountSecret, isEnrolledInMultiFactor, isMailingList) VALUES \
             ('PHID-USER-alice', 'alice', 'Alice', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0), \
             ('PHID-USER-bob', 'bob', 'Bob', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0); \
             INSERT INTO `{{ns}}_conduit`.conduit_token \
               (objectPHID, tokenType, token, expires, dateCreated, dateModified) VALUES \
             ('PHID-USER-alice', 'api', '{TOKEN}', NULL, 1, 1); \
             INSERT INTO `{{ns}}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, isMembershipLocked, icon, \
               color, mailKey, primarySlug, hasWorkboard, hasMilestones, hasSubprojects, \
               projectPath, projectDepth, projectPathKey, properties, subtype) VALUES \
             (1, 'Build Reviewers', 'PHID-PROJ-build', 'PHID-USER-bob', 5, 5, '0', 'users', \
               'users', 'users', 0, 'project', 'blue', 'k', 'build_reviewers', 0, 0, 0, 'aaaa', 0, \
               'aaaa', '[]', 'default'); \
             INSERT INTO `{{ns}}_project`.project_slug (id, projectPHID, slug, dateCreated, \
               dateModified) VALUES (1, 'PHID-PROJ-build', 'build_reviewers', 5, 5); \
             INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES \
             (1, 'Open', 'PHID-DREV-1', 'needs-review', '', '', 'PHID-USER-bob', 1, 1, '{{}}', \
               'k', 'users', 'users', NULL, '{{}}', 'PHID-DIFF-1'), \
             (2, 'Hidden', 'PHID-DREV-2', 'needs-review', '', '', 'PHID-USER-bob', 1, 1, \
               '{{}}', 'k', 'admin', 'admin', NULL, '{{}}', 'PHID-DIFF-2')"
        ))
        .await;
    let context = Context {
        database: test_db.database().clone(),
        config: Config::default(),
        hostname: "web1".to_owned(),
    };
    Some((test_db, context))
}

async fn call(context: &Context, method: &str, params: Value) -> Response {
    let mut registry = Registry::default();
    phab_app_differential::register(&mut registry);
    phab_app_project::register(&mut registry);
    let mut params = params;
    params["__conduit__"] = json!({"token": TOKEN});
    let body: String = form_urlencoded::Serializer::new(String::new())
        .append_pair("params", &params.to_string())
        .finish();
    let http = HttpRequest {
        body,
        ..HttpRequest::default()
    };
    call::dispatch(context, &registry, method, &http, Mode::Serve, NOW)
        .await
        .response
}

async fn rows(test_db: &TestDatabase, sql: &str) -> Vec<String> {
    let sql = sql.replace("{ns}", test_db.database().namespace());
    phab_db::sqlx::query(&sql)
        .fetch_all(test_db.database().pool())
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"))
        .iter()
        .map(|row| phab_db::rows::text(row, "value").expect("value"))
        .collect()
}

/// The transactions of a table: type, values and metadata, the group ID
/// replaced by `G`.
fn transactions(table: &str) -> String {
    format!(
        "SELECT CONCAT_WS(' | ', objectPHID, transactionType, oldValue, newValue, \
           REPLACE(metadata, SUBSTRING(metadata, \
             LOCATE('\"core.groupID\":\"', metadata) + 16, 32), 'G')) AS value \
         FROM {table} ORDER BY id"
    )
}

#[tokio::test]
async fn mentions_revisions_in_project_descriptions() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    let describe = |text: &str| json!({"objectIdentifier": 1, "transactions": [{"type": "description", "value": text}]});
    // Projects aren't subscribable: @bob has no effect. D1 gets a mention
    // edge; D2, which alice can't see, none.
    let response = call(
        &context,
        "project.edit",
        describe("Ask @bob about D1 and D2."),
    )
    .await;
    assert!(
        matches!(
            response,
            Response::Envelope(Envelope {
                error_code: None,
                ..
            })
        ),
        "{response:?}"
    );
    assert_eq!(
        rows(
            &test_db,
            &transactions("`{ns}_project`.project_transaction")
        )
        .await,
        [
            r#"PHID-PROJ-build | core:customfield | null | "Ask @bob about D1 and D2." | {"customfield:key":"std:project:internal:description","core.groupID":"G"}"#,
            r#"PHID-PROJ-build | core:edge | [] | ["PHID-DREV-1"] | {"edge:type":52,"core.groupID":"G"}"#,
        ]
    );
    assert_eq!(
        rows(
            &test_db,
            &transactions("`{ns}_differential`.differential_transaction")
        )
        .await,
        [
            r#"PHID-DREV-1 | core:edge | [] | ["PHID-PROJ-build"] | {"edge:type":51,"core.groupID":"G"}"#
        ]
    );
    assert_eq!(
        rows(
            &test_db,
            "SELECT CONCAT_WS(' ', src, type, dst) AS value FROM `{ns}_project`.edge \
             UNION ALL SELECT CONCAT_WS(' ', src, type, dst) AS value \
             FROM `{ns}_differential`.edge",
        )
        .await,
        [
            "PHID-PROJ-build 52 PHID-DREV-1",
            "PHID-DREV-1 51 PHID-PROJ-build"
        ]
    );
    // The project's publish task, then D1's.
    assert_eq!(
        rows(
            &test_db,
            "SELECT objectPHID AS value FROM `{ns}_worker`.worker_activetask ORDER BY id",
        )
        .await,
        ["PHID-PROJ-build", "PHID-DREV-1"]
    );
    // Embedded files would be attached: left to PHP.
    assert!(matches!(
        call(&context, "project.edit", describe("See {F1}.")).await,
        Response::Fallback(_)
    ));

    test_db.drop_databases().await;
}
