//! `diffusion.repository.edit` against a test database.
//!
//! Alice, who calls, edits repository 1; repository 2 has the callsign
//! `OTHER` and the short name `other`; she can see repository 3 but not
//! edit it; repository 4 publishes, without saying so in its details.

// One fixture, many scenarios: creating schemas is slow.
#![allow(clippy::too_many_lines)]

use phab_conduit::{Context, Envelope, HttpRequest, Mode, Registry, Response, call};
use phab_core::Config;
use phab_db::testing::TestDatabase;
use serde_json::{Value, json};

const TOKEN: &str = "api-rererererererererererererere";
const NOW: i64 = 1_700_000_000;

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
      pushPolicy, localPath, almanacServicePHID) VALUES \
    (1, 'PHID-REPO-one', 'One', 'ONE', NULL, 'git', \
      '{\"tracking-enabled\":true,\"default-branch\":\"main\",\"remote-uri\":\"a/b\"}', 1, 1, \
      'users', 'users', 'users', '/var/repo/1/', NULL), \
    (2, 'PHID-REPO-two', 'Two', 'OTHER', 'other', 'git', '[]', 1, 1, 'users', 'users', \
      'users', '/var/repo/2/', NULL), \
    (3, 'PHID-REPO-three', 'Three', 'THREE', NULL, 'git', '{}', 1, 1, 'users', 'admin', \
      'users', '/var/repo/3/', NULL), \
    (4, 'PHID-REPO-four', 'Four', NULL, NULL, 'git', '{\"tracking-enabled\":\"active\"}', 1, 1, \
      'users', 'users', 'users', '/var/repo/4/', NULL); \
    INSERT INTO `{ns}_repository`.repository_statusmessage (repositoryID, statusType, \
      statusCode, parameters, epoch, messageCount) VALUES \
    (1, 'needs-update', 'okay', '[]', 5, 1), (1, 'fetch', 'okay', '[]', 5, 1)";

async fn setup() -> Option<(TestDatabase, Context)> {
    let test_db = TestDatabase::create(&[
        "repository",
        "user",
        "policy",
        "spaces",
        "conduit",
        "auth",
        "worker",
        "project",
        "herald",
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

async fn call(context: &Context, params: Value) -> Response {
    let mut registry = Registry::default();
    phab_app_diffusion::register(&mut registry);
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
        "diffusion.repository.edit",
        &http,
        Mode::Serve,
        NOW,
    )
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

fn edit(id: Value, transactions: Value) -> Value {
    Value::Object(
        [
            ("objectIdentifier".to_owned(), id),
            ("transactions".to_owned(), transactions),
        ]
        .into_iter()
        .collect(),
    )
}

fn error(message: &str) -> Response {
    Response::Envelope(Envelope::error(
        "ERR-CONDUIT-CORE",
        format!("Validation errors:\n  - {message}"),
    ))
}

#[tokio::test]
async fn edits_repositories() {
    let Some((test_db, context)) = setup().await else {
        return;
    };

    let response = call(
        &context,
        edit(
            json!("PHID-REPO-one"),
            json!([
                {"type": "name", "value": "One!"},
                {"type": "callsign", "value": "UNO"},
                {"type": "shortName", "value": "one"},
                {"type": "description", "value": "The first one."},
                {"type": "status", "value": "inactive"},
                {"type": "publish", "value": false},
            ]),
        ),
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
    assert_eq!(result["object"], json!({"id": 1, "phid": "PHID-REPO-one"}));
    assert_eq!(result["transactions"].as_array().map(Vec::len), Some(6));
    assert_eq!(
        rows(
            &test_db,
            "SELECT CONCAT_WS(' | ', name, callsign, repositorySlug, details, dateModified) \
               AS value FROM `{ns}_repository`.repository WHERE id = 1",
        )
        .await,
        [format!(
            "One! | UNO | one | {{\"tracking-enabled\":\"inactive\",\"default-branch\":\"main\",\
             \"remote-uri\":\"a\\/b\",\"description\":\"The first one.\",\
             \"newly-initialized\":false,\"herald-disabled\":1}} | {NOW}"
        )]
    );
    assert_eq!(
        rows(
            &test_db,
            "SELECT CONCAT_WS(' | ', transactionType, oldValue, newValue) AS value \
             FROM `{ns}_repository`.repository_transaction ORDER BY id",
        )
        .await,
        [
            "repo:name | \"One\" | \"One!\"",
            "repo:callsign | \"ONE\" | \"UNO\"",
            "repo:slug | null | \"one\"",
            "repo:description | null | \"The first one.\"",
            "repo:activate | true | \"inactive\"",
            "repo:notify | 1 | 0",
        ]
    );
    // The needs-update message is cleared.
    assert_eq!(
        rows(
            &test_db,
            "SELECT statusType AS value FROM `{ns}_repository`.repository_statusmessage",
        )
        .await,
        ["fetch"]
    );
    assert_eq!(
        rows(
            &test_db,
            "SELECT objectPHID AS value FROM `{ns}_worker`.worker_activetask",
        )
        .await,
        ["PHID-REPO-one"]
    );

    // Removing the callsign and the short name; the status always has an
    // effect.
    let response = call(
        &context,
        edit(
            json!(1),
            json!([
                {"type": "callsign", "value": ""},
                {"type": "shortName", "value": ""},
                {"type": "status", "value": "inactive"},
            ]),
        ),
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
            "SELECT CONCAT_WS(' | ', IFNULL(callsign, 'NULL'), IFNULL(repositorySlug, 'NULL')) \
               AS value FROM `{ns}_repository`.repository WHERE id = 1",
        )
        .await,
        ["NULL | NULL"]
    );

    // Publishing a repository which publishes has no effect: PHP drops the
    // transaction before it applies, so `herald-disabled` stays unset.
    let response = call(
        &context,
        edit(
            json!(4),
            json!([
                {"type": "name", "value": "Four!"},
                {"type": "description", "value": ""},
                {"type": "status", "value": "active"},
                {"type": "publish", "value": true},
            ]),
        ),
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
    assert_eq!(result["transactions"].as_array().map(Vec::len), Some(3));
    assert_eq!(
        rows(
            &test_db,
            "SELECT CONCAT_WS(' | ', name, details) AS value \
             FROM `{ns}_repository`.repository WHERE id = 4",
        )
        .await,
        [
            "Four! | {\"tracking-enabled\":\"active\",\"description\":\"\",\
          \"newly-initialized\":false}"
        ]
    );
    assert_eq!(
        rows(
            &test_db,
            "SELECT transactionType AS value FROM `{ns}_repository`.repository_transaction \
             WHERE objectPHID = 'PHID-REPO-four' ORDER BY id",
        )
        .await,
        ["repo:name", "repo:description", "repo:activate"]
    );

    // Validation errors.
    for (transaction, message) in [
        (
            json!({"type": "callsign", "value": "OTHER"}),
            "The selected callsign (\"OTHER\") is already in use by another repository. \
             Choose a unique callsign.",
        ),
        (
            json!({"type": "callsign", "value": "lower"}),
            "The callsign \"lower\" is not a valid repository callsign. Callsigns may only \
             contain UPPERCASE letters.",
        ),
        (
            json!({"type": "shortName", "value": "other"}),
            "The selected repository short name is already in use by another repository. \
             Choose a unique short name.",
        ),
        (
            json!({"type": "shortName", "value": "123"}),
            "The name \"123\" is not a valid repository short name. Repository short names may \
             not contain only numbers.",
        ),
        (
            json!({"type": "status", "value": "dormant"}),
            "Repository status \"dormant\" is not valid. Valid statuses are: active, inactive.",
        ),
    ] {
        assert_eq!(
            call(&context, edit(json!(1), json!([transaction.clone()]))).await,
            error(message),
            "{transaction}"
        );
    }
    assert_eq!(
        call(
            &context,
            edit(json!(1), json!([{"type": "publish", "value": "yes"}]))
        )
        .await,
        Response::Envelope(Envelope::error(
            "ERR-CONDUIT-CORE",
            "Exception when processing transaction of type \"publish\": Error while reading \
             \"value\": Expected boolean (true or false), got something else."
        ))
    );

    // An edit without effect saves the repository anyway.
    let response = call(
        &context,
        edit(json!(1), json!([{"type": "name", "value": "One!"}])),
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
    assert_eq!(result["transactions"], json!([]));

    // Left to PHP.
    for params in [
        edit(json!(1), json!([{"type": "name", "value": ""}])),
        edit(
            json!(1),
            json!([{"type": "description", "value": "See D12."}]),
        ),
        edit(
            json!(1),
            json!([{"type": "description", "value": "See {F1}."}]),
        ),
        edit(
            json!(1),
            json!([{"type": "symbolLanguages", "value": ["c"]}]),
        ),
        json!({"transactions": [{"type": "name", "value": "New"}]}),
    ] {
        let response = call(&context, params.clone()).await;
        assert!(
            matches!(response, Response::Fallback(_)),
            "{params}: {response:?}"
        );
    }

    test_db.drop_databases().await;
}

#[tokio::test]
async fn names_repositories_by_monogram() {
    let Some((test_db, context)) = setup().await else {
        return;
    };

    // `R<id>` and `r<callsign>` name repositories, which are then loaded
    // by PHID.
    for (identifier, id, phid) in [("R1", 1, "PHID-REPO-one"), ("rOTHER", 2, "PHID-REPO-two")] {
        let response = call(
            &context,
            edit(
                json!(identifier),
                json!([{"type": "name", "value": "Renamed"}]),
            ),
        )
        .await;
        let Response::Envelope(Envelope {
            result,
            error_code: None,
            ..
        }) = response
        else {
            panic!("expected an answer for {identifier}, got {response:?}");
        };
        assert_eq!(result["object"], json!({"id": id, "phid": phid}));
    }
    assert_eq!(
        rows(
            &test_db,
            "SELECT name AS value FROM `{ns}_repository`.repository WHERE id IN (1, 2) \
             ORDER BY id",
        )
        .await,
        ["Renamed", "Renamed"]
    );

    // A monogram naming no repository, before the transactions are read.
    for identifier in ["R9", "rNOPE"] {
        let response = call(
            &context,
            edit(json!(identifier), json!([{"type": "nope", "value": "x"}])),
        )
        .await;
        assert_eq!(
            response,
            Response::Envelope(Envelope::error(
                "ERR-CONDUIT-CORE",
                format!("Monogram \"{identifier}\" does not identify a valid object."),
            )),
            "{identifier}"
        );
    }
    // Repository 3, which Alice can't edit: unknown types first
    // (`getConduitTransactions()`), then the editor's policy exception,
    // even for an empty list.
    let types = "space, vcs, name, callsign, shortName, description, encoding, status, \
                 defaultBranch, fetchRefs, permanentRefs, trackOnly, stagingAreaURI, \
                 symbolLanguages, symbolRepositoryPHIDs, publish, copyTimeLimit, view, edit, \
                 projects.add, projects.remove, projects.set";
    assert_eq!(
        call(
            &context,
            edit(
                json!("R3"),
                json!([{"type": "name", "value": "X"}, {"type": "subscribers.add", "value": []}])
            ),
        )
        .await,
        Response::Envelope(Envelope::error(
            "ERR-CONDUIT-CORE",
            format!(
                "Transaction with key \"1\" has invalid type \"subscribers.add\". This type is \
                 not recognized. Valid types are: {types}."
            ),
        ))
    );
    for transactions in [json!([{"type": "name", "value": "X"}]), json!([])] {
        assert_eq!(
            call(&context, edit(json!("R3"), transactions.clone())).await,
            Response::Envelope(Envelope::error(
                "ERR-CONDUIT-CORE",
                "[You Shall Not Pass: rTHREE] (Can Edit) You do not have permission to edit \
                 this object. // Administrators can take this action."
            )),
            "{transactions}"
        );
    }
    // Types Rust doesn't write stay PHP's, as their values are checked
    // before the policy.
    let response = call(
        &context,
        edit(json!(3), json!([{"type": "view", "value": "users"}])),
    )
    .await;
    assert!(matches!(response, Response::Fallback(_)), "{response:?}");
    assert_eq!(
        rows(
            &test_db,
            "SELECT name AS value FROM `{ns}_repository`.repository WHERE id = 3",
        )
        .await,
        ["Three"]
    );

    test_db.drop_databases().await;
}
