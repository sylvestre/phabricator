//! `differential.revision.edit` setting Mozilla's Bugzilla bug ID as a
//! user who isn't an administrator, whose bug PHP checks with BMO
//! (`DifferentialBugzillaBugIDValidator`), against a test database and a
//! fake BMO.

use phab_conduit::{Context, Envelope, HttpRequest, Mode, Registry, Response, call};
use phab_core::{Config, hash};
use phab_db::testing::TestDatabase;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Alice's token: her BMO account is user 42.
const ALICE: &str = "api-aaaaaaaaaaaaaaaaaaaaaaaaaaaa";
/// Bob's token: he has no BMO account.
const BOB: &str = "api-bbbbbbbbbbbbbbbbbbbbbbbbbbbb";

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
    "file",
];

/// A BMO answering `check_bug` for user 42, with the automation key in the
/// header: yes for bug 1002, no for 1003, 404 for 1004 and 500 for 1005.
async fn bmo() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut buffer = [0u8; 1024];
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    match socket.read(&mut buffer).await {
                        Ok(0) | Err(_) => return,
                        Ok(read) => request.extend_from_slice(&buffer[..read]),
                    }
                }
                let request = String::from_utf8_lossy(&request).to_lowercase();
                let path = request.split(' ').nth(1).unwrap_or("");
                let has_key = request.contains("\r\nx-bugzilla-api-key: secret\r\n")
                    && request.contains("\r\naccept: application/json\r\n")
                    && request.contains("\r\nuser-agent: phabricator\r\n");
                let (status, body) = match path {
                    _ if !has_key => ("401 Unauthorized", r#"{"error":true}"#),
                    "/rest/phabbugz/check_bug/1002/42" => ("200 OK", r#"{"result":"1"}"#),
                    "/rest/phabbugz/check_bug/1003/42" => ("200 OK", r#"{"result":"0"}"#),
                    "/rest/phabbugz/check_bug/1005/42" => {
                        ("500 Internal Server Error", r#"{"error":true}"#)
                    }
                    _ => ("404 Not Found", r#"{"error":true}"#),
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                     Connection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    format!("http://{address}")
}

async fn edit(context: &Context, token: &str, params: Value) -> Response {
    let mut registry = Registry::default();
    phab_app_differential::register(&mut registry);
    let mut params = params;
    params["__conduit__"] = json!({"token": token});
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
        "differential.revision.edit",
        &http,
        Mode::Serve,
        1_700_000_000,
    )
    .await
    .response
}

/// Alice and Bob, neither an administrator; Alice's BMO account, with an
/// older identifier first; D2, Alice's, which anyone may edit.
async fn setup() -> Option<(TestDatabase, Context)> {
    let test_db = TestDatabase::create(DATABASES).await?;
    let (old, new) = (hash::digest_for_index(b"7"), hash::digest_for_index(b"42"));
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (phid, userName, realName, dateCreated, dateModified, \
               conduitCertificate, isSystemAgent, isDisabled, isAdmin, isEmailVerified, isApproved, \
               accountSecret, isEnrolledInMultiFactor, isMailingList) VALUES \
             ('PHID-USER-bob', 'bob', 'Bob', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0), \
             ('PHID-USER-alice', 'alice', 'Alice', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0); \
             INSERT INTO `{{ns}}_conduit`.conduit_token \
               (objectPHID, tokenType, token, expires, dateCreated, dateModified) VALUES \
             ('PHID-USER-bob', 'api', '{BOB}', NULL, 1, 1), \
             ('PHID-USER-alice', 'api', '{ALICE}', NULL, 1, 1); \
             INSERT INTO `{{ns}}_auth`.auth_providerconfig (phid, providerClass, providerType, \
               providerDomain, isEnabled, shouldAllowLogin, shouldAllowRegistration, \
               shouldAllowLink, shouldAllowUnlink, shouldTrustEmails, properties, dateCreated, \
               dateModified, shouldAutoLogin) VALUES \
             ('PHID-AUTH-bmo', 'PhabricatorBMOAuthProvider', 'bmo', 'bmo.test', 1, 1, 1, 1, 1, \
               0, '[]', 1, 1, 0); \
             INSERT INTO `{{ns}}_user`.user_externalaccount (phid, userPHID, accountType, \
               accountDomain, accountID, dateCreated, dateModified, emailVerified, properties, \
               providerConfigPHID) VALUES \
             ('PHID-XUSR-alice', 'PHID-USER-alice', 'bmo', 'bmo.test', '42', 1, 1, 0, '[]', \
               'PHID-AUTH-bmo'); \
             INSERT INTO `{{ns}}_user`.user_externalaccountidentifier (phid, \
               externalAccountPHID, providerConfigPHID, identifierHash, identifierRaw, \
               dateCreated, dateModified) VALUES \
             ('PHID-XIDT-old', 'PHID-XUSR-alice', 'PHID-AUTH-bmo', '{old}', '7', 1, 1), \
             ('PHID-XIDT-new', 'PHID-XUSR-alice', 'PHID-AUTH-bmo', '{new}', '42', 1, 1); \
             INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES \
             (2, 'Other', 'PHID-DREV-2', 'needs-review', '', '', 'PHID-USER-alice', 1, 1, \
               '{{}}', 'k', 'users', 'users', NULL, '{{}}', 'PHID-DIFF-2'); \
             INSERT INTO `{{ns}}_differential`.differential_diff (id, phid, revisionID, \
               authorPHID, repositoryPHID, sourceControlSystem, sourceControlPath, lintStatus, \
               unitStatus, lineCount, dateCreated, dateModified, viewPolicy) VALUES \
             (2, 'PHID-DIFF-2', 2, 'PHID-USER-alice', NULL, 'git', '/', 0, 0, 1, 1, 1, \
               'PHID-USER-alice')"
        ))
        .await;
    let mut config = Config::default();
    let Value::Object(values) = json!({
        "bugzilla.url": bmo().await,
        "bugzilla.automation_api_key": "secret",
    }) else {
        unreachable!()
    };
    config.push_layer("test", values);
    let context = Context {
        database: test_db.database().clone(),
        config,
        hostname: "web1".to_owned(),
    };
    Some((test_db, context))
}

async fn values(test_db: &TestDatabase, sql: &str) -> Vec<String> {
    let sql = sql.replace("{ns}", test_db.database().namespace());
    phab_db::sqlx::query(&sql)
        .fetch_all(test_db.database().pool())
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"))
        .iter()
        .map(|row| phab_db::rows::text(row, "value").expect("a value"))
        .collect()
}

fn set_bug(bug: &str) -> Value {
    json!({"objectIdentifier": "D2", "transactions": [
        {"type": "bugzilla.bug-id", "value": bug},
    ]})
}

async fn stored_bug(test_db: &TestDatabase) -> Vec<String> {
    values(
        test_db,
        "SELECT fieldValue AS value FROM `{ns}_differential`.differential_customfieldstorage",
    )
    .await
}

#[tokio::test]
async fn sets_bugs_bmo_confirms() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    // BMO says yes, for the newest identifier of Alice's account.
    let response = edit(&context, ALICE, set_bug("1002")).await;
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
    assert_eq!(stored_bug(&test_db).await, ["1002"]);
    // Every other answer is PHP's validation error.
    let refused = |error: &str| {
        Response::Envelope(Envelope::error(
            "ERR-CONDUIT-CORE",
            format!("Validation errors:\n  - {error}"),
        ))
    };
    for (bug, error) in [
        (
            "1003",
            "Bugzilla Bug ID:  You do not have permission to view this bug or the bug does not \
             exist.",
        ),
        ("1004", "Bugzilla Bug ID: 1004 does not exist (404)."),
        (
            "1005",
            "Bugzilla Bug ID: Bugzilla responded with a 500 error.",
        ),
        (" #word", "Bugzilla Bug ID must be a valid bug number"),
    ] {
        assert_eq!(
            edit(&context, ALICE, set_bug(bug)).await,
            refused(error),
            "{bug}"
        );
    }
    // Bob has no BMO account.
    let no_account = refused("This transaction's user's account ID could not be found.");
    assert_eq!(edit(&context, BOB, set_bug("1002")).await, no_account);
    // Nor has Alice without the provider configuration's account.
    test_db
        .execute("UPDATE `{ns}_user`.user_externalaccount SET providerConfigPHID = 'PHID-AUTH-x'")
        .await;
    assert_eq!(edit(&context, ALICE, set_bug("1002")).await, no_account);
    assert_eq!(stored_bug(&test_db).await, ["1002"]);
    test_db.drop_databases().await;
}

#[tokio::test]
async fn leaves_bmo_failures_to_php() {
    let Some((test_db, mut context)) = setup().await else {
        return;
    };
    // BMO doesn't answer.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let closed = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let Value::Object(values) = json!({"bugzilla.url": closed}) else {
        unreachable!()
    };
    context.config.push_layer("down", values);
    assert!(matches!(
        edit(&context, ALICE, set_bug("1002")).await,
        Response::Fallback(_)
    ));
    // An empty bug passes without BMO, unless bugs are required.
    let params = set_bug("");
    assert!(matches!(
        edit(&context, ALICE, params.clone()).await,
        Response::Envelope(Envelope {
            error_code: None,
            ..
        })
    ));
    let Value::Object(values) = json!({"bugzilla.require_bugs": true}) else {
        unreachable!()
    };
    context.config.push_layer("required", values);
    assert_eq!(
        edit(&context, ALICE, params).await,
        Response::Envelope(Envelope::error(
            "ERR-CONDUIT-CORE",
            "Validation errors:\n  - Bugzilla Bug ID is required"
        ))
    );
    assert_eq!(stored_bug(&test_db).await, [""]);
    test_db.drop_databases().await;
}
