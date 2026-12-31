//! `user.search`'s `relevance` order against a test database.

use phab_conduit::{Context, Envelope, HttpRequest, Mode, Registry, Response, call};
use phab_core::Config;
use phab_db::testing::TestDatabase;
use serde_json::{Value, json};

const TOKEN: &str = "api-uuuuuuuuuuuuuuuuuuuuuuuuuuuu";

fn config() -> Config {
    let mut config = Config::default();
    if let Value::Object(map) = json!({"phabricator.base-uri": "http://phabricator.test/"}) {
        config.push_layer("test", map);
    }
    config
}

async fn search(context: &Context, params: Value) -> Response {
    let mut registry = Registry::default();
    phab_app_people::register(&mut registry);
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
        "user.search",
        &http,
        Mode::Shadow,
        1_700_000_000,
    )
    .await
    .response
}

/// The IDs of the users of an answer, and its `after` cursor.
async fn ids(context: &Context, params: Value) -> (Vec<i64>, Value) {
    match search(context, params.clone()).await {
        Response::Envelope(Envelope {
            result,
            error_code: None,
            ..
        }) => (
            result["data"]
                .as_array()
                .expect("data")
                .iter()
                .map(|user| user["id"].as_i64().expect("an ID"))
                .collect(),
            result["cursor"]["after"].clone(),
        ),
        other => panic!("{params}: expected an answer, got {other:?}"),
    }
}

/// Users `(id, name, title corpus, full corpus, epochModified)`: the
/// documents of the users whose title has the term "al" rank 3 (term and
/// stem), the others 0.
const USERS: &[(i64, &str, &str, &str, i64)] = &[
    (1, "alfa", " al fa ", " al fa ", 10),
    (2, "bob", " bob ", " bob al ", 30),
    (3, "alba", " al ba ", " al ba ", 20),
    (4, "cal", " c al ", " c al ", 20),
    (5, "dan", " dan ", " dan ", 40),
];

async fn setup() -> Option<(TestDatabase, Context)> {
    let test_db =
        TestDatabase::create(&["user", "conduit", "project", "policy", "spaces", "search"]).await?;
    for (id, name, title, full, modified) in USERS {
        test_db
            .execute(&format!(
                "INSERT INTO `{{ns}}_user`.user (id, phid, userName, realName, dateCreated, \
                   dateModified, conduitCertificate, isSystemAgent, isDisabled, isAdmin, \
                   isEmailVerified, isApproved, accountSecret, isEnrolledInMultiFactor, \
                   isMailingList) VALUES \
                 ({id}, 'PHID-USER-{name}', '{name}', '{name}', 1, 1, 'c', 0, 0, 0, 1, 1, \
                   's', 0, 0); \
                 INSERT INTO `{{ns}}_user`.user_user_fdocument (id, objectPHID, isClosed, \
                   authorPHID, ownerPHID, epochCreated, epochModified) VALUES \
                 ({id}, 'PHID-USER-{name}', 0, NULL, NULL, 1, {modified}); \
                 INSERT INTO `{{ns}}_user`.user_user_ffield (documentID, fieldKey, rawCorpus, \
                   termCorpus, normalCorpus) VALUES \
                 ({id}, 'titl', '{title}', '{title}', '{title}'), \
                 ({id}, 'full', '{full}', '{full}', '{full}'); \
                 INSERT INTO `{{ns}}_user`.user_user_fngrams (documentID, ngram) VALUES \
                 ({id}, ' al'), ({id}, 'al ')"
            ))
            .await;
    }
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_conduit`.conduit_token \
               (objectPHID, tokenType, token, expires, dateCreated, dateModified) VALUES \
             ('PHID-USER-bob', 'api', '{TOKEN}', NULL, 1, 1)"
        ))
        .await;
    let context = Context {
        database: test_db.database().clone(),
        config: config(),
        hostname: "web1".to_owned(),
    };
    Some((test_db, context))
}

/// `wip/people-tail-5`: the users the query matches by relevance (the rank
/// of their title, then their document's modification date, then newest
/// first), a page of them with PHP's `after` cursor (the last ID); other
/// pages of the order are PHP's.
#[tokio::test]
async fn orders_by_relevance() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    let query = json!({"query": "al"});
    // Newest first without the order; "dan" doesn't match.
    assert_eq!(
        ids(&context, json!({"constraints": query})).await,
        (vec![4, 3, 2, 1], Value::Null)
    );
    assert_eq!(
        ids(
            &context,
            json!({"constraints": query, "order": "relevance"})
        )
        .await,
        (vec![4, 3, 1, 2], Value::Null)
    );
    assert_eq!(
        ids(
            &context,
            json!({"constraints": query, "order": "relevance", "limit": 2})
        )
        .await,
        (vec![4, 3], json!("3"))
    );
    // Other constraints still apply.
    assert_eq!(
        ids(
            &context,
            json!({
                "constraints": {"query": "al", "usernames": ["alfa", "bob"]},
                "order": "relevance",
            })
        )
        .await,
        (vec![1, 2], Value::Null)
    );
    for params in [
        json!({"constraints": query, "order": "relevance", "after": "3"}),
        json!({"constraints": query, "order": ["rank", "id"]}),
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

/// More matches than Rust ranks in memory (a thousand): PHP's, which
/// orders them in SQL.
#[tokio::test]
async fn too_many_matches_are_phps() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    let ids: Vec<i64> = (100..1100).collect();
    let values =
        |row: &dyn Fn(i64) -> String| ids.iter().map(|id| row(*id)).collect::<Vec<_>>().join(", ");
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (id, phid, userName, realName, dateCreated, \
               dateModified, conduitCertificate, isSystemAgent, isDisabled, isAdmin, \
               isEmailVerified, isApproved, accountSecret, isEnrolledInMultiFactor, \
               isMailingList) VALUES {}; \
             INSERT INTO `{{ns}}_user`.user_user_fdocument (id, objectPHID, isClosed, \
               authorPHID, ownerPHID, epochCreated, epochModified) VALUES {}; \
             INSERT INTO `{{ns}}_user`.user_user_ffield (documentID, fieldKey, rawCorpus, \
               termCorpus, normalCorpus) VALUES {}; \
             INSERT INTO `{{ns}}_user`.user_user_fngrams (documentID, ngram) VALUES {}",
            values(&|id| format!(
                "({id}, 'PHID-USER-u{id}', 'u{id}', 'u{id}', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0)"
            )),
            values(&|id| format!("({id}, 'PHID-USER-u{id}', 0, NULL, NULL, 1, 1)")),
            values(&|id| format!(
                "({id}, 'titl', ' al ', ' al ', ' al '), ({id}, 'full', ' al ', ' al ', ' al ')"
            )),
            values(&|id| format!("({id}, ' al'), ({id}, 'al ')")),
        ))
        .await;
    // 1,004 users have the term.
    let params = json!({"constraints": {"query": "al"}, "order": "relevance", "limit": 1});
    let answer = search(&context, params.clone()).await;
    assert!(
        matches!(answer, Response::Fallback(_)),
        "{params}: {answer:?}"
    );
    test_db.drop_databases().await;
}

/// `wip/people-tail-6`: the "Has MFA" constraint (`mfa`) of administrators,
/// given and saved; other viewers get PHP's error for the constraint, and
/// their saved queries' `mfa` (saved by an administrator) is no condition.
#[tokio::test]
async fn administrators_find_users_with_mfa() {
    let Some((test_db, context)) = setup().await else {
        return;
    };
    test_db
        .execute(
            "UPDATE `{ns}_user`.user SET isEnrolledInMultiFactor = 1 WHERE id IN (1, 4); \
             INSERT INTO `{ns}_search`.search_savedquery (engineClassName, parameters, \
               dateCreated, dateModified, queryKey) VALUES ('PhabricatorPeopleSearchEngine', \
               '{\"mfa\":true}', 1, 1, 'mfasavedqry1'), ('PhabricatorPeopleSearchEngine', \
               '{\"mfa\":false,\"usernames\":[\"bob\",\"dan\",\"cal\"]}', 1, 1, \
               'nomfasaved00')",
        )
        .await;
    let refused = search(&context, json!({"constraints": {"mfa": true}})).await;
    match refused {
        Response::Envelope(Envelope {
            error_info: Some(info),
            ..
        }) => assert_eq!(
            info,
            "Constraint \"mfa\" is not a valid constraint for this query."
        ),
        other => panic!("expected PHP's error, got {other:?}"),
    }
    assert_eq!(
        ids(&context, json!({"queryKey": "mfasavedqry1"})).await,
        (vec![5, 4, 3, 2, 1], Value::Null)
    );
    test_db
        .execute("UPDATE `{ns}_user`.user SET isAdmin = 1 WHERE userName = 'bob'")
        .await;
    assert_eq!(
        ids(&context, json!({"constraints": {"mfa": true}})).await,
        (vec![4, 1], Value::Null)
    );
    assert_eq!(
        ids(&context, json!({"constraints": {"mfa": false}})).await,
        (vec![5, 3, 2], Value::Null)
    );
    assert_eq!(
        ids(&context, json!({"queryKey": "mfasavedqry1"})).await,
        (vec![4, 1], Value::Null)
    );
    assert_eq!(
        ids(&context, json!({"queryKey": "nomfasaved00"})).await,
        (vec![5, 2], Value::Null)
    );
    // The request's constraint wins over the saved one.
    assert_eq!(
        ids(
            &context,
            json!({"queryKey": "mfasavedqry1", "constraints": {"mfa": false}})
        )
        .await,
        (vec![5, 3, 2], Value::Null)
    );
    test_db.drop_databases().await;
}
