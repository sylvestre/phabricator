//! The reviewer, responsible, subscriber and project constraints of
//! `differential.revision.search`, its saved and builtin queries, orders
//! and cursors, against a test database.

use phab_conduit::{Context, Envelope, HttpRequest, Mode, Registry, Response, call};
use phab_core::Config;
use phab_db::testing::TestDatabase;
use serde_json::{Value, json};

const TOKEN: &str = "api-rrrrrrrrrrrrrrrrrrrrrrrrrrrr";

const DATABASES: &[&str] = &[
    "differential",
    "repository",
    "project",
    "user",
    "policy",
    "spaces",
    "conduit",
    "auth",
    "search",
];

async fn query(context: &Context, constraints: Value) -> Response {
    search(context, json!({"constraints": constraints})).await
}

/// A call with `params`.
async fn search(context: &Context, mut params: Value) -> Response {
    let mut registry = Registry::default();
    phab_app_differential::register(&mut registry);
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
        "differential.revision.search",
        &http,
        Mode::Shadow,
        1_700_000_000,
    )
    .await
    .response
}

/// The IDs of the revisions found, in order.
async fn ids(context: &Context, constraints: Value) -> Vec<i64> {
    match query(context, constraints.clone()).await {
        Response::Envelope(Envelope {
            result,
            error_code: None,
            ..
        }) => result["data"]
            .as_array()
            .expect("data")
            .iter()
            .map(|revision| revision["id"].as_i64().expect("id"))
            .collect(),
        other => panic!("{constraints}: expected an answer, got {other:?}"),
    }
}

/// Revisions `(id, author)`.
const REVISIONS: &[(i64, &str)] = &[
    (1, "alice"),
    (2, "bob"),
    (3, "carol"),
    (4, "dave"),
    (5, "alice"),
];

/// Reviewers `(revision, reviewer, status)`.
const REVIEWERS: &[(i64, &str, &str)] = &[
    (1, "PHID-USER-bob", "added"),
    (1, "PHID-PROJ-front", "added"),
    (2, "PHID-USER-carol", "resigned"),
    (3, "PHID-USER-alice", "accepted"),
];

/// Edges `(revision, type, destination)`: subscribers (21) and projects
/// (41).
const EDGES: &[(i64, i64, &str)] = &[
    (4, 21, "PHID-USER-carol"),
    (5, 21, "PHID-USER-bob"),
    (4, 41, "PHID-PROJ-secure"),
    (5, 41, "PHID-PROJ-secure"),
    (5, 41, "PHID-PROJ-other"),
    (5, 41, "PHID-PROJ-parent"),
];

/// Projects `(id, PHID, parent)`.
const PROJECTS: &[(i64, &str, &str)] = &[
    (1, "PHID-PROJ-front", "NULL"),
    (2, "PHID-PROJ-secure", "NULL"),
    (3, "PHID-PROJ-other", "NULL"),
    (4, "PHID-PROJ-parent", "NULL"),
    (5, "PHID-PROJ-child", "'PHID-PROJ-parent'"),
];

async fn setup() -> Option<(TestDatabase, Context)> {
    let test_db = TestDatabase::create(DATABASES).await?;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (phid, userName, realName, dateCreated, dateModified, \
               conduitCertificate, isSystemAgent, isDisabled, isAdmin, isEmailVerified, isApproved, \
               accountSecret, isEnrolledInMultiFactor, isMailingList) VALUES \
             ('PHID-USER-bob', 'bob', 'Bob', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0); \
             INSERT INTO `{{ns}}_conduit`.conduit_token \
               (objectPHID, tokenType, token, expires, dateCreated, dateModified) VALUES \
             ('PHID-USER-bob', 'api', '{TOKEN}', NULL, 1, 1); \
             INSERT INTO `{{ns}}_project`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-PROJ-front', 60, 'PHID-USER-dave', 1, 0)"
        ))
        .await;
    for (id, author) in REVISIONS {
        test_db
            .execute(&format!(
                "INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, \
                   status, summary, testPlan, authorPHID, dateCreated, dateModified, attached, \
                   mailKey, viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) \
                 VALUES ({id}, 'R{id}', 'PHID-DREV-{id}', 'needs-review', '', '', \
                   'PHID-USER-{author}', {id}, {id}, '{{}}', 'k', 'users', 'users', NULL, '{{}}', \
                   'PHID-DIFF-{id}'); \
                 INSERT INTO `{{ns}}_differential`.differential_diff (id, phid, revisionID, \
                   authorPHID, lintStatus, unitStatus, lineCount, dateCreated, dateModified, \
                   viewPolicy) VALUES \
                 ({id}, 'PHID-DIFF-{id}', {id}, 'PHID-USER-{author}', 0, 0, 1, 1, 1, 'users')"
            ))
            .await;
    }
    for (revision, reviewer, status) in REVIEWERS {
        test_db
            .execute(&format!(
                "INSERT INTO `{{ns}}_differential`.differential_reviewer (revisionPHID, \
                   reviewerPHID, reviewerStatus, dateCreated, dateModified, options) VALUES \
                 ('PHID-DREV-{revision}', '{reviewer}', '{status}', 1, 1, '{{}}')"
            ))
            .await;
    }
    for (revision, edge_type, destination) in EDGES {
        test_db
            .execute(&format!(
                "INSERT INTO `{{ns}}_differential`.edge (src, type, dst, dateCreated, seq) VALUES \
                 ('PHID-DREV-{revision}', {edge_type}, '{destination}', 1, 0)"
            ))
            .await;
    }
    for (id, phid, parent) in PROJECTS {
        test_db
            .execute(&format!(
                "INSERT INTO `{{ns}}_project`.project (id, name, phid, authorPHID, dateCreated, \
                   dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
                   hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
                   projectPathKey, properties, subtype, parentProjectPHID, milestoneNumber, \
                   primarySlug) VALUES \
                 ({id}, 'P{id}', '{phid}', 'PHID-USER-x', 1, 1, '0', 'users', 'users', 'users', \
                   'fa-x', 'blue', 'k', 0, 0, 0, 'p{id}', 0, 'k{id:03}', '{{}}', 'default', \
                   {parent}, NULL, NULL)"
            ))
            .await;
    }
    let context = Context {
        database: test_db.database().clone(),
        config: Config::default(),
        hostname: "web1".to_owned(),
    };
    Some((test_db, context))
}

#[tokio::test]
async fn finds_reviewed_revisions() {
    let Some((test_db, context)) = setup().await else {
        return;
    };

    assert_eq!(
        ids(&context, json!({"reviewerPHIDs": ["PHID-USER-bob"]})).await,
        [1]
    );
    // Reviewers who resigned don't count.
    assert_eq!(
        ids(&context, json!({"reviewerPHIDs": ["PHID-USER-carol"]})).await,
        [0_i64; 0]
    );
    assert_eq!(
        ids(
            &context,
            json!({"reviewerPHIDs": ["PHID-PROJ-front", "PHID-USER-alice"]})
        )
        .await,
        [3, 1]
    );
    assert_eq!(
        ids(
            &context,
            json!({"reviewerPHIDs": ["PHID-USER-alice"], "authorPHIDs": ["PHID-USER-carol"]})
        )
        .await,
        [3]
    );

    test_db.drop_databases().await;
}

#[tokio::test]
async fn finds_what_users_are_responsible_for() {
    let Some((test_db, context)) = setup().await else {
        return;
    };

    // Authored, or reviewed directly or by a project they are a member of.
    assert_eq!(
        ids(&context, json!({"responsiblePHIDs": ["PHID-USER-dave"]})).await,
        [4, 1]
    );
    assert_eq!(
        ids(&context, json!({"responsiblePHIDs": ["PHID-USER-alice"]})).await,
        [5, 3, 1]
    );
    // A union of the revisions they or the authors wrote, and those they
    // review which the authors wrote.
    assert_eq!(
        ids(
            &context,
            json!({"responsiblePHIDs": ["PHID-USER-alice"], "authorPHIDs": ["PHID-USER-bob"]})
        )
        .await,
        [5, 2, 1]
    );
    assert_eq!(
        ids(
            &context,
            json!({"responsiblePHIDs": ["PHID-USER-dave"], "reviewerPHIDs": ["PHID-USER-bob"]})
        )
        .await,
        [1]
    );

    test_db.drop_databases().await;
}

#[tokio::test]
async fn finds_subscribed_and_tagged_revisions() {
    let Some((test_db, context)) = setup().await else {
        return;
    };

    // Any of the subscribers.
    assert_eq!(
        ids(
            &context,
            json!({"subscribers": ["PHID-USER-carol", "PHID-USER-bob"]})
        )
        .await,
        [5, 4]
    );
    // Every project.
    assert_eq!(
        ids(&context, json!({"projects": ["PHID-PROJ-secure"]})).await,
        [5, 4]
    );
    assert_eq!(
        ids(
            &context,
            json!({"projects": ["PHID-PROJ-secure", "PHID-PROJ-other"]})
        )
        .await,
        [5]
    );
    assert_eq!(
        ids(&context, json!({"projects": ["PHID-PROJ-front"]})).await,
        [0_i64; 0]
    );
    // Empty user and project lists are no constraint.
    assert_eq!(
        ids(&context, json!({"subscribers": [], "projects": []})).await,
        [5, 4, 3, 2, 1]
    );

    test_db.drop_databases().await;
}

#[tokio::test]
async fn leaves_the_rest_to_php() {
    let Some((test_db, context)) = setup().await else {
        return;
    };

    let Response::Envelope(envelope) = query(&context, json!({"reviewerPHIDs": []})).await else {
        panic!("expected an error");
    };
    assert_eq!(envelope.error_code.as_deref(), Some("ERR-CONDUIT-CORE"));
    for constraints in [
        // Its subproject would match too.
        json!({"projects": ["PHID-PROJ-parent"]}),
        json!({"projects": ["other"]}),
        json!({"reviewerPHIDs": ["none()"]}),
        json!({"responsiblePHIDs": ["viewer()"]}),
        json!({"subscribers": ["carol"]}),
    ] {
        assert!(
            matches!(
                query(&context, constraints.clone()).await,
                Response::Fallback(_)
            ),
            "{constraints}"
        );
    }

    test_db.drop_databases().await;
}

/// The `aiChange` field (`DifferentialAIChangeSearchEngineExtension`):
/// `none` without the property, else its status for the active diff.
#[tokio::test]
async fn returns_the_ai_change() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    let pending = json!({
        "mozilla.ai-change": {
            "kind": "merge-conflict", "changeDiffID": 2, "changeDiffPHID": "PHID-DIFF-2",
            "baseDiffID": 1, "summary": "Kept the beta API.", "confidence": "high",
            "details": null, "requesterPHID": "PHID-USER-bob", "requestEpoch": 1_700_000_000,
            "approverPHID": null, "approvalEpoch": null,
        }
    });
    let mut approved = pending.clone();
    approved["mozilla.ai-change"]["changeDiffPHID"] = json!("PHID-DIFF-3");
    approved["mozilla.ai-change"]["approverPHID"] = json!("PHID-USER-alice");
    approved["mozilla.ai-change"]["approvalEpoch"] = json!(1_700_000_100);
    let mut lapsed = pending.clone();
    lapsed["mozilla.ai-change"]["changeDiffPHID"] = json!("PHID-DIFF-1");
    for (id, properties) in [(2, &pending), (3, &approved), (4, &lapsed)] {
        test_db
            .execute(&format!(
                "UPDATE `{{ns}}_differential`.differential_revision SET properties = \
                 '{properties}' WHERE id = {id}"
            ))
            .await;
    }
    let Response::Envelope(Envelope {
        result,
        error_code: None,
        ..
    }) = query(&context, json!({"ids": [1, 2, 3, 4]})).await
    else {
        panic!("expected an answer");
    };
    let found: Vec<(i64, Value)> = result["data"]
        .as_array()
        .expect("data")
        .iter()
        .map(|revision| {
            let fields = revision["fields"].as_object().expect("fields");
            // The extension's field comes last.
            assert_eq!(
                fields.keys().next_back().map(String::as_str),
                Some("aiChange")
            );
            (revision["id"].as_i64().unwrap(), fields["aiChange"].clone())
        })
        .collect();
    let stored = |status: &str, approver: Value, epoch: Value| {
        json!({
            "status": status, "kind": "merge-conflict", "changeDiffID": 2, "baseDiffID": 1,
            "requesterPHID": "PHID-USER-bob", "requestEpoch": 1_700_000_000,
            "approverPHID": approver, "approvalEpoch": epoch,
        })
    };
    let none = json!({
        "status": "none", "kind": null, "changeDiffID": null, "baseDiffID": null,
        "requesterPHID": null, "requestEpoch": null, "approverPHID": null,
        "approvalEpoch": null,
    });
    assert_eq!(
        found,
        vec![
            (4, stored("lapsed", Value::Null, Value::Null)),
            (
                3,
                stored("approved", json!("PHID-USER-alice"), json!(1_700_000_100))
            ),
            (2, stored("pending", Value::Null, Value::Null)),
            (1, none),
        ]
    );
    test_db.drop_databases().await;
}

/// The result of a call, or its error.
async fn result(context: &Context, params: Value) -> Result<Value, String> {
    match search(context, params.clone()).await {
        Response::Envelope(Envelope {
            result,
            error_code: None,
            ..
        }) => Ok(result),
        Response::Envelope(Envelope {
            error_info: Some(info),
            ..
        }) => Err(info),
        other => panic!("{params}: expected an envelope, got {other:?}"),
    }
}

fn found(result: &Value) -> Vec<i64> {
    result["data"]
        .as_array()
        .expect("data")
        .iter()
        .map(|revision| revision["id"].as_i64().expect("id"))
        .collect()
}

#[tokio::test]
async fn saved_and_builtin_queries_orders_and_cursors() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_search`.search_savedquery (engineClassName, parameters, \
               dateCreated, dateModified, queryKey) VALUES \
             ('DifferentialRevisionSearchEngine', \
               '{\"authorPHIDs\":[\"viewer()\"],\"statuses\":[\"open()\"],\"query\":\"\",\"order\":\"oldest\"}', \
               1, 1, 'savedsaved01'), \
             ('DifferentialRevisionSearchEngine', '{\"createdStart\":\"2020-01-01\"}', 1, 1, \
               'savedsaved02'), \
             ('PhabricatorProjectSearchEngine', '[]', 1, 1, 'savedsaved03')",
        )
        .await;

    // A saved query: bob's open revisions, its order and its key echoed.
    let saved = result(&context, json!({"queryKey": "savedsaved01"}))
        .await
        .expect("saved");
    assert_eq!(found(&saved), [2]);
    assert_eq!(saved["query"], json!({"queryKey": "savedsaved01"}));
    // The request's constraints replace the saved ones.
    let replaced = result(
        &context,
        json!({"queryKey": "savedsaved01", "constraints": {"authorPHIDs": []}}),
    )
    .await
    .expect("replaced");
    assert_eq!(found(&replaced), [1, 2, 3, 4, 5]);
    // Builtin queries.
    let authored = result(&context, json!({"queryKey": "authored"}))
        .await
        .expect("authored");
    assert_eq!(found(&authored), [2]);
    assert_eq!(authored["query"], json!({"queryKey": "authored"}));
    // `-id` is the ascending order.
    let all = result(&context, json!({"queryKey": "all", "order": ["-id"]}))
        .await
        .expect("all");
    assert_eq!(found(&all), [1, 2, 3, 4, 5]);
    assert_eq!(all["cursor"]["order"], json!(["-id"]));
    // Relevance without a fulltext query is the ID order, cursors too.
    let relevance = result(&context, json!({"order": "relevance", "after": " 3"}))
        .await
        .expect("relevance");
    assert_eq!(found(&relevance), [2, 1]);

    for (params, message) in [
        (
            json!({"queryKey": "nosuchkey"}),
            "Query key \"nosuchkey\" does not correspond to a valid query.",
        ),
        (
            json!({"after": "2abc"}),
            "Expected a numeric scalar or null for %Ld conversion. Query: r.id IN (%Ld)",
        ),
        (
            json!({"order": ["id", "id"]}),
            "Order vector \"id, id\" specifies order \"id\" twice. Each component of an \
             ordering must be unique.",
        ),
    ] {
        assert_eq!(
            result(&context, params.clone()).await,
            Err(message.to_owned()),
            "{params}"
        );
    }
    // Saved dates, other engines' keys and fulltext relevance are PHP's.
    for params in [
        json!({"queryKey": "savedsaved02"}),
        json!({"queryKey": "savedsaved03"}),
        json!({"order": "relevance", "constraints": {"query": "R1"}}),
    ] {
        assert!(
            matches!(
                search(&context, params.clone()).await,
                Response::Fallback(_)
            ),
            "{params}"
        );
    }

    test_db.drop_databases().await;
}
