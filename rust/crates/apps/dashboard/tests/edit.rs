//! `dashboard.panel.edit` and `portal.edit` against a test database.

use phab_conduit::{Context, Envelope, HttpRequest, Mode, Registry, Response, call};
use phab_core::Config;
use phab_db::testing::TestDatabase;
use serde_json::{Value, json};

const TOKEN: &str = "api-dededededededededededededede";
const NOW: i64 = 1_700_000_000;

const SEED: &str = "\
    INSERT INTO `{ns}_user`.user (phid, userName, realName, dateCreated, dateModified, \
      conduitCertificate, isSystemAgent, isDisabled, isAdmin, isEmailVerified, isApproved, \
      accountSecret, isEnrolledInMultiFactor, isMailingList) VALUES \
    ('PHID-USER-alice', 'alice', 'Alice', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0); \
    INSERT INTO `{ns}_conduit`.conduit_token \
      (objectPHID, tokenType, token, expires, dateCreated, dateModified) VALUES \
    ('PHID-USER-alice', 'api', 'TOKEN', NULL, 1, 1); \
    INSERT INTO `{ns}_dashboard`.dashboard_panel (id, phid, name, panelType, viewPolicy, \
      editPolicy, isArchived, properties, dateCreated, dateModified, authorPHID) VALUES \
    (1, 'PHID-DSHP-1', 'Notes', 'text', 'users', 'users', 0, '{\"text\":\"a/b\"}', 1, 1, \
      'PHID-USER-alice'), \
    (2, 'PHID-DSHP-2', 'Locked', 'text', 'users', 'admin', 0, '{}', 1, 1, 'PHID-USER-alice'); \
    INSERT INTO `{ns}_dashboard`.dashboard_portal (id, phid, name, status, viewPolicy, \
      editPolicy, properties, dateCreated, dateModified) VALUES \
    (1, 'PHID-PRTL-1', 'Home', 'active', 'users', 'users', '[]', 1, 1)";

async fn setup() -> Option<(TestDatabase, Context)> {
    let test_db = TestDatabase::create(&[
        "dashboard",
        "user",
        "policy",
        "spaces",
        "conduit",
        "auth",
        "worker",
        "project",
        "herald",
        "differential",
        "repository",
        "audit",
        "harbormaster",
    ])
    .await?;
    test_db.execute(&SEED.replace("TOKEN", TOKEN)).await;
    let context = Context {
        database: test_db.database().clone(),
        config: Config::default(),
        hostname: "web1".to_owned(),
    };
    Some((test_db, context))
}

async fn call(context: &Context, method: &str, params: Value) -> Response {
    let mut registry = Registry::default();
    phab_app_dashboard::register(&mut registry);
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
        .expect("rows")
        .iter()
        .map(|row| phab_db::rows::text(row, "value").expect("value"))
        .collect()
}

/// An edit without effect is saved all the same (the editor continues on
/// no effect): the row's `dateModified` and a publish task, without a
/// transaction.
async fn saves_edits_without_effect(test_db: &TestDatabase, context: &Context) {
    let rename = |id: Value, name: Value| json!({"objectIdentifier": id, "transactions": [{"type": "name", "value": name}]});
    test_db
        .execute("UPDATE `{ns}_dashboard`.dashboard_portal SET dateModified = 1")
        .await;
    let response = call(context, "portal.edit", rename(json!(1), json!("Start"))).await;
    let Response::Envelope(Envelope {
        error_code: None,
        result,
        ..
    }) = response
    else {
        panic!("{response:?}");
    };
    assert_eq!(result["transactions"], json!([]), "{result}");
    assert_eq!(
        rows(
            test_db,
            "SELECT CONCAT_WS(' | ', name, dateModified) AS value \
             FROM `{ns}_dashboard`.dashboard_portal",
        )
        .await,
        [format!("Start | {NOW}")]
    );
    assert_eq!(
        rows(
            test_db,
            "SELECT CAST(COUNT(*) AS CHAR) AS value FROM `{ns}_dashboard`.dashboard_portaltransaction",
        )
        .await,
        ["1"]
    );
    let tasks = rows(
        test_db,
        "SELECT objectPHID AS value FROM `{ns}_worker`.worker_activetask ORDER BY id",
    )
    .await;
    assert_eq!(tasks, ["PHID-DSHP-1", "PHID-PRTL-1", "PHID-PRTL-1"]);
}

#[tokio::test]
async fn renames_panels_and_portals() {
    let Some((test_db, context)) = setup().await else {
        return;
    };

    let rename = |id: Value, name: Value| json!({"objectIdentifier": id, "transactions": [{"type": "name", "value": name}]});
    let response = call(
        &context,
        "dashboard.panel.edit",
        rename(json!("PHID-DSHP-1"), json!("Daily notes")),
    )
    .await;
    let Response::Envelope(Envelope {
        result,
        error_code: None,
        ..
    }) = response
    else {
        panic!("expected an answer, got {response:?}");
    };
    assert_eq!(result["object"], json!({"id": 1, "phid": "PHID-DSHP-1"}));
    assert_eq!(
        rows(
            &test_db,
            "SELECT CONCAT_WS(' | ', name, properties, dateModified) AS value \
             FROM `{ns}_dashboard`.dashboard_panel WHERE id = 1",
        )
        .await,
        [format!("Daily notes | {{\"text\":\"a\\/b\"}} | {NOW}")]
    );
    assert_eq!(
        rows(
            &test_db,
            "SELECT CONCAT_WS(' | ', objectPHID, transactionType, oldValue, newValue) AS value \
             FROM `{ns}_dashboard`.dashboard_paneltransaction",
        )
        .await,
        ["PHID-DSHP-1 | dashpanel:name | \"Notes\" | \"Daily notes\""]
    );

    let response = call(&context, "portal.edit", rename(json!("1"), json!("Start"))).await;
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
            "SELECT CONCAT_WS(' | ', p.name, p.properties, x.transactionType, x.newValue) \
               AS value FROM `{ns}_dashboard`.dashboard_portal p \
             JOIN `{ns}_dashboard`.dashboard_portaltransaction x ON x.objectPHID = p.phid",
        )
        .await,
        ["Start | [] | name | \"Start\""]
    );
    let tasks = rows(
        &test_db,
        "SELECT objectPHID AS value FROM `{ns}_worker`.worker_activetask ORDER BY id",
    )
    .await;
    assert_eq!(tasks, ["PHID-DSHP-1", "PHID-PRTL-1"]);

    // Validation errors.
    assert_eq!(
        call(&context, "portal.edit", rename(json!(1), json!(""))).await,
        Response::Envelope(Envelope::error(
            "ERR-CONDUIT-CORE",
            "Validation errors:\n  - Portals must have a title."
        ))
    );
    saves_edits_without_effect(&test_db, &context).await;

    // Left to PHP: a panel alice can't edit, texts with files without the
    // files application (which finds the files the actor can see),
    // monograms and malformed PHIDs.
    for (method, params) in [
        ("dashboard.panel.edit", rename(json!(2), json!("X"))),
        (
            "dashboard.panel.edit",
            json!({"objectIdentifier": 1, "transactions": [{"type": "text", "value": "{F1}"}]}),
        ),
        ("portal.edit", rename(json!("PHID-X-1"), json!("Start"))),
        ("portal.edit", rename(json!("K1"), json!("Start"))),
    ] {
        let response = call(&context, method, params.clone()).await;
        assert!(
            matches!(response, Response::Fallback(_)),
            "{method} {params}: {response:?}"
        );
    }

    test_db.drop_databases().await;
}

#[tokio::test]
async fn refuses_unknown_panels_and_portals() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    let rename = |id: Value, name: Value| json!({"objectIdentifier": id, "transactions": [{"type": "name", "value": name}]});
    // Objects which don't exist (`newObjectFromIdentifier()`), whatever
    // the transactions.
    for (method, id, error) in [
        (
            "dashboard.panel.edit",
            json!(9),
            "No object exists with ID \"9\".",
        ),
        (
            "portal.edit",
            json!("09"),
            "No object exists with ID \"09\".",
        ),
        (
            "portal.edit",
            json!("PHID-DSHP-1"),
            "No object exists with PHID \"PHID-DSHP-1\".",
        ),
    ] {
        assert_eq!(
            call(&context, method, rename(id, json!([]))).await,
            Response::Envelope(Envelope::error("ERR-CONDUIT-CORE", error))
        );
    }
    test_db.drop_databases().await;
}

#[tokio::test]
async fn edits_the_text_of_text_panels() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    let text = |value: &str| json!({"objectIdentifier": "PHID-DSHP-1", "transactions": [{"type": "text", "value": value}]});
    let response = call(&context, "dashboard.panel.edit", text("Hello")).await;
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
            "SELECT CONCAT_WS(' | ', properties, dateModified) AS value \
             FROM `{ns}_dashboard`.dashboard_panel WHERE id = 1",
        )
        .await,
        [format!("{{\"text\":\"Hello\"}} | {NOW}")]
    );
    // Conduit's value is a string: no remarkup metadata.
    assert_eq!(
        rows(
            &test_db,
            "SELECT CONCAT_WS(' | ', objectPHID, transactionType, oldValue, newValue, \
               REPLACE(metadata, SUBSTRING(metadata, \
                 LOCATE('\"core.groupID\":\"', metadata) + 16, 32), 'G')) AS value \
             FROM `{ns}_dashboard`.dashboard_paneltransaction",
        )
        .await,
        [r#"PHID-DSHP-1 | text.text | "a\/b" | "Hello" | {"core.groupID":"G"}"#]
    );

    test_db.drop_databases().await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn mentions_revisions_in_panel_texts() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    // D1 alice sees, D2 she doesn't; panel 3 is a query panel.
    test_db
        .execute(
            "INSERT INTO `{ns}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES \
             (1, 'Open', 'PHID-DREV-1', 'needs-review', '', '', 'PHID-USER-bob', 1, 1, '{}', \
               'k', 'users', 'users', NULL, '{}', 'PHID-DIFF-1'), \
             (2, 'Hidden', 'PHID-DREV-2', 'needs-review', '', '', 'PHID-USER-bob', 1, 1, '{}', \
               'k', 'admin', 'admin', NULL, '{}', 'PHID-DIFF-2'); \
             INSERT INTO `{ns}_dashboard`.dashboard_panel (id, phid, name, panelType, \
               viewPolicy, editPolicy, isArchived, properties, dateCreated, dateModified, \
               authorPHID) VALUES (3, 'PHID-DSHP-3', 'Query', 'query', 'users', 'users', 0, \
               '{\"class\":\"DifferentialRevisionSearchEngine\",\"key\":\"all\"}', 1, 1, \
               'PHID-USER-alice')",
        )
        .await;
    let text = |id: i64, value: &str| json!({"objectIdentifier": id, "transactions": [{"type": "text", "value": value}]});
    // Mentioned users have no effect on panels; D1 gets a mention edge,
    // D2, which alice can't see, none.
    let response = call(
        &context,
        "dashboard.panel.edit",
        text(1, "Ask @bob about D1 and D2."),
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
    let metadata = |sql: &str| {
        format!(
            "SELECT CONCAT_WS(' | ', objectPHID, transactionType, oldValue, newValue, \
               contentSource, REPLACE(metadata, SUBSTRING(metadata, \
                 LOCATE('\"core.groupID\":\"', metadata) + 16, 32), 'G')) AS value {sql}"
        )
    };
    assert_eq!(
        rows(
            &test_db,
            &metadata("FROM `{ns}_dashboard`.dashboard_paneltransaction ORDER BY id"),
        )
        .await,
        [
            r#"PHID-DSHP-1 | text.text | "a\/b" | "Ask @bob about D1 and D2." | {"source":"conduit","params":[]} | {"core.groupID":"G"}"#,
            r#"PHID-DSHP-1 | core:edge | [] | ["PHID-DREV-1"] | {"source":"conduit","params":[]} | {"edge:type":52,"core.groupID":"G"}"#,
        ]
    );
    // The inverse edit: D1's transaction, in the panel's group.
    assert_eq!(
        rows(
            &test_db,
            &metadata("FROM `{ns}_differential`.differential_transaction ORDER BY id"),
        )
        .await,
        [
            r#"PHID-DREV-1 | core:edge | [] | ["PHID-DSHP-1"] | {"source":"conduit","params":[]} | {"edge:type":51,"core.groupID":"G"}"#
        ]
    );
    assert_eq!(
        rows(
            &test_db,
            "SELECT CONCAT_WS(' ', src, type, dst, seq) AS value FROM `{ns}_dashboard`.edge \
             UNION ALL SELECT CONCAT_WS(' ', src, type, dst, seq) AS value \
             FROM `{ns}_differential`.edge",
        )
        .await,
        [
            "PHID-DSHP-1 52 PHID-DREV-1 0",
            "PHID-DREV-1 51 PHID-DSHP-1 0"
        ]
    );
    assert_eq!(
        rows(
            &test_db,
            "SELECT CAST(dateModified AS CHAR) AS value \
             FROM `{ns}_differential`.differential_revision ORDER BY id",
        )
        .await,
        [NOW.to_string(), "1".to_owned()]
    );
    // The panel's publish task, then D1's.
    assert_eq!(
        rows(
            &test_db,
            "SELECT objectPHID AS value FROM `{ns}_worker`.worker_activetask ORDER BY id",
        )
        .await,
        ["PHID-DSHP-1", "PHID-DREV-1"]
    );
    // Mentioned again: the edge exists, no new transaction.
    call(&context, "dashboard.panel.edit", text(1, "D1 again.")).await;
    assert_eq!(
        rows(
            &test_db,
            "SELECT CAST(COUNT(*) AS CHAR) AS value \
             FROM `{ns}_differential`.differential_transaction",
        )
        .await,
        ["1"]
    );
    // Files are left to PHP; a query panel has no text field.
    assert!(matches!(
        call(&context, "dashboard.panel.edit", text(1, "{F1}")).await,
        Response::Fallback(_)
    ));
    let response = call(&context, "dashboard.panel.edit", text(3, "Hello")).await;
    assert!(
        matches!(
            &response,
            Response::Envelope(Envelope {
                error_code: Some(code),
                error_info: Some(info),
                ..
            }) if code == "ERR-CONDUIT-CORE" && info == "Transaction with key \"0\" has invalid \
               type \"text\". This type is not recognized. Valid types are: name, class, key, \
               limit, view, edit."
        ),
        "{response:?}"
    );

    test_db.drop_databases().await;
}
