//! The relationship dialog of revisions and its source against a test
//! database: the dialog, the rows the Rust editor writes for its posts,
//! and what it leaves to PHP.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use phab_auth::Outcome;
use phab_auth::csrf::{self, CsrfSecret};
use phab_core::{Config, Phid, hash};
use phab_db::Database;
use phab_db::testing::TestDatabase;
use phab_web::{FALLBACK_HEADER, WebState};
use serde_json::{Map, json};
use tower::ServiceExt;

const NOW: i64 = 1_700_000_000;
/// A user's `accountSecret`, which fills its `binary(64)` column.
const ACCOUNT_SECRET: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const DIGEST_KEY_HEX: &str = "00112233445566778899aabbccddeeff";
const BOB: &str = "phsid=bob-token; phab_ui=rust";
const WEB_SOURCE: &str = r#"{"source":"web","params":[]}"#;
/// The base URI of the install whose page chrome PHP cached (the favicons'
/// keys name it).
const CHROME_BASE: &str = "http://phab-rust-1.tail153c3.ts.net/";
const PATH: &str = "/search/rel/revision.has-parent/PHID-DREV-1/";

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
    "draft",
    "search",
    "file",
    "calendar",
    "cache",
];

struct State {
    database: Database,
    config: Config,
    remarkup: phab_remarkup::Engine,
}

impl WebState for State {
    fn database(&self) -> &Database {
        &self.database
    }

    fn config(&self) -> &Config {
        &self.config
    }

    fn now(&self) -> i64 {
        NOW
    }

    fn remarkup(&self) -> &phab_remarkup::Engine {
        &self.remarkup
    }

    fn php(&self) -> Option<&phab_web::php::PhpConduit> {
        None
    }

    fn hostname(&self) -> Option<&str> {
        Some("web1")
    }
}

fn session_key(token: &str) -> String {
    hash::hmac_sha256(token.as_bytes(), &hex::decode(DIGEST_KEY_HEX).unwrap()).unwrap()
}

fn config() -> Config {
    let mut config = Config::default();
    let mut values = Map::new();
    values.insert(
        "phabricator.base-uri".to_owned(),
        json!("http://phabricator.test/"),
    );
    config.push_layer("test", values);
    config
}

/// Alice's revisions D1 and D2 and Bob's D3, which Bob edits, and D4, which only
/// Alice sees.
async fn setup() -> Option<TestDatabase> {
    let test_db = TestDatabase::create(DATABASES).await?;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (phid, userName, realName, dateCreated, dateModified, \
               conduitCertificate, isSystemAgent, isDisabled, isAdmin, isEmailVerified, \
               isApproved, accountSecret, isEnrolledInMultiFactor, isMailingList) VALUES \
             ('PHID-USER-alice', 'alice', 'Alice', 1, 1, 'c', 0, 0, 0, 1, 1, '{secret}', 0, 0), \
             ('PHID-USER-bob', 'bob', 'Bob', 1, 1, 'c', 0, 0, 0, 1, 1, '{secret}', 0, 0), \
             ('PHID-USER-dave', 'dave', 'Dave', 1, 1, 'c', 0, 0, 0, 1, 1, '{secret}', 0, 0); \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, dateModified) \
             VALUES ('session.digest', '{DIGEST_KEY_HEX}', 1, 1), ('csrf', '6b3379', 1, 1); \
             INSERT INTO `{{ns}}_user`.phabricator_session \
               (userPHID, type, sessionKey, sessionStart, sessionExpires, phid, isPartial, \
                highSecurityUntil) VALUES \
             ('PHID-USER-bob', 'web', '{bob}', 1699000000, {expires}, 'PHID-SSSN-1', 0, NULL); \
             INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES \
             (1, 'Open', 'PHID-DREV-1', 'needs-review', 'Old summary.', 'Ran it.', \
               'PHID-USER-alice', 1, 1, '{{}}', 'k', 'users', 'users', NULL, '{{}}', \
               'PHID-DIFF-1'), \
             (2, 'Second', 'PHID-DREV-2', 'needs-review', '', '', 'PHID-USER-alice', 1, 1, \
               '{{}}', 'k', 'users', 'users', NULL, '{{}}', 'PHID-DIFF-2'), \
             (3, 'Third', 'PHID-DREV-3', 'published', '', '', 'PHID-USER-bob', 1, 1, '{{}}', \
               'k', 'users', 'users', NULL, '{{}}', 'PHID-DIFF-3'), \
             (4, 'Hidden', 'PHID-DREV-4', 'needs-review', '', '', 'PHID-USER-alice', 1, 1, \
               '{{}}', 'k', 'PHID-USER-alice', 'PHID-USER-alice', NULL, '{{}}', 'PHID-DIFF-4'); \
             INSERT INTO `{{ns}}_differential`.differential_revision_fdocument (objectPHID, \
               isClosed, authorPHID, ownerPHID, epochCreated, epochModified) VALUES \
             ('PHID-DREV-1', 0, 'PHID-USER-alice', NULL, 1, 9), \
             ('PHID-DREV-2', 0, 'PHID-USER-alice', NULL, 1, 1), \
             ('PHID-DREV-3', 1, 'PHID-USER-bob', NULL, 1, 5), \
             ('PHID-DREV-4', 0, 'PHID-USER-alice', NULL, 1, 3); \
             INSERT INTO `{{ns}}_differential`.differential_reviewer (revisionPHID, \
               reviewerPHID, reviewerStatus, dateCreated, dateModified, options) VALUES \
             ('PHID-DREV-1', 'PHID-USER-bob', 'added', 1, 1, '{{}}'); \
             INSERT INTO `{{ns}}_project`.project (name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
               hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
               projectPathKey, properties, subtype, primarySlug) VALUES \
             ('Build', 'PHID-PROJ-build', 'x', 1, 1, '0', 'users', 'users', 'users', 'fa-x', \
               'blue', 'k', 0, 0, 0, 'a', 0, 'k001', '{{}}', 'default', 'build'); \
             INSERT INTO `{{ns}}_project`.project_slug (slug, projectPHID, dateCreated, \
               dateModified) VALUES ('build', 'PHID-PROJ-build', 1, 1)",
            secret = ACCOUNT_SECRET,
            bob = session_key("bob-token"),
            expires = NOW + 29 * 86_400,
        ))
        .await;
    Some(test_db)
}

/// A CSRF token of Bob's session.
async fn csrf_token(test_db: &TestDatabase) -> String {
    let Outcome::Done(key) = csrf::load_key(test_db.database()).await.unwrap() else {
        panic!("no CSRF key");
    };
    let secret = CsrfSecret::for_session(
        &Phid::new("PHID-USER-bob"),
        ACCOUNT_SECRET,
        &session_key("bob-token"),
    );
    csrf::new_token(&secret, &key, NOW).unwrap()
}

/// Indexes the revision `phid` with its title, as the indexer does.
async fn index(test_db: &TestDatabase, phid: &str, title: &str, modified: i64) {
    use phab_app_search::ferret::{self, Document};
    let corpus = ferret::build(&[("titl".to_owned(), title.to_owned())]).unwrap();
    let document = Document {
        object_phid: phid.to_owned(),
        is_closed: phid == "PHID-DREV-3",
        epoch_created: 1,
        epoch_modified: modified,
        author_phid: Some("PHID-USER-alice".to_owned()),
        owner_phid: None,
    };
    ferret::write(
        test_db.database(),
        phab_app_search::object::Kind::Revision.ferret(),
        &document,
        &corpus,
    )
    .await
    .unwrap();
}

async fn send(test_db: &TestDatabase, request: Request<Body>) -> Response {
    send_in(test_db, request, true).await
}

/// Sends `request` in the modern style, or else in the Phabricator style
/// (PHP's markup and error pages).
async fn send_in(test_db: &TestDatabase, request: Request<Body>, modern: bool) -> Response {
    send_configured(test_db, request, modern, Map::new()).await
}

/// [`send_in()`] with the configuration values `values` on top.
async fn send_configured(
    test_db: &TestDatabase,
    request: Request<Body>,
    modern: bool,
    values: Map<String, serde_json::Value>,
) -> Response {
    let mut config = config();
    let mut values = values;
    if !modern {
        // The install whose favicons and profile images `cache_chrome()`
        // caches, as PHP composed them.
        for key in ["phabricator.base-uri", "security.alternate-file-domain"] {
            values
                .entry(key.to_owned())
                .or_insert_with(|| json!(CHROME_BASE));
        }
    }
    config.push_layer("extra", values);
    let state = Arc::new(State {
        database: test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        config,
    });
    let router = phab_web::router::<State>();
    let router = if modern {
        router.layer(axum::middleware::map_request(modern_style))
    } else {
        // The service's state, with which the error pages draw PHP's.
        router.layer(axum::Extension(Arc::clone(&state)))
    };
    router.with_state(state).oneshot(request).await.unwrap()
}

async fn body(response: Response) -> String {
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8_lossy(&body).into_owned()
}

async fn get(test_db: &TestDatabase, path: &str) -> Response {
    let request = Request::get(path)
        .header(header::COOKIE, BOB)
        .header(header::HOST, "phabricator.test")
        .body(Body::empty())
        .unwrap();
    send(test_db, request).await
}

async fn post(test_db: &TestDatabase, path: &str, fields: &[(&str, &str)]) -> Response {
    let request = Request::post(path)
        .header(header::COOKIE, BOB)
        .header(header::HOST, "phabricator.test")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(
            form_urlencoded::Serializer::new(String::new())
                .extend_pairs(fields)
                .finish(),
        ))
        .unwrap();
    send(test_db, request).await
}

/// Posts PHP's form: `__form__`, a CSRF token and `fields`.
async fn save(test_db: &TestDatabase, path: &str, fields: &[(&str, &str)]) -> Response {
    let token = csrf_token(test_db).await;
    let mut all = vec![("__form__", "1"), ("__csrf__", token.as_str())];
    all.extend_from_slice(fields);
    post(test_db, path, &all).await
}

fn fallback_reason(response: &Response) -> &str {
    assert_eq!(
        response.status(),
        StatusCode::MISDIRECTED_REQUEST,
        "{response:?}"
    );
    response.headers()[FALLBACK_HEADER].to_str().unwrap()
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

/// The "depends on" edges of revisions (5) and their inverse (6).
async fn edges(test_db: &TestDatabase) -> Vec<String> {
    lines(
        test_db,
        "SELECT CONCAT_WS(' ', type, src, dst) AS line FROM `{ns}_differential`.edge \
         WHERE type IN (5, 6) ORDER BY type, src, dst",
    )
    .await
}

/// The edge transactions: object, values, content source and metadata
/// without the group ID.
async fn edge_transactions(test_db: &TestDatabase) -> Vec<String> {
    lines(
        test_db,
        "SELECT CONCAT_WS(' ', objectPHID, oldValue, newValue, contentSource, \
           REPLACE(metadata, SUBSTRING(metadata, LOCATE('core.groupID', metadata) + 15, 32), \
             'G')) AS line \
         FROM `{ns}_differential`.differential_transaction \
         WHERE transactionType = 'core:edge' ORDER BY id",
    )
    .await
}

#[tokio::test]
async fn the_dialog_shows_the_related_revisions() {
    let Some(test_db) = setup().await else {
        return;
    };
    let response = get(&test_db, PATH).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = body(response).await;
    for expected in [
        "<h1 id=\"dialog-title\">Edit Parent Revisions</h1>",
        "Current Parent Revisions",
        r#"name="rust.add""#,
    ] {
        assert!(page.contains(expected), "{expected} in {page}");
    }
    // Rust's own post isn't PHP's form post.
    assert!(!page.contains("__form__"), "{page}");

    // Monograms typed in come back in the confirmation, PHP's form.
    let response = post(
        &test_db,
        PATH,
        &[("rust.initial", ""), ("rust.add", "D2, d3")],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = body(response).await;
    for expected in [
        r#"<input type="hidden" name="__form__" value="1">"#,
        r#"<input type="hidden" name="phids" value="PHID-DREV-2;PHID-DREV-3">"#,
        r#"<a href="/D2">D2: Second</a>"#,
        "Save Parent Revisions</button>",
    ] {
        assert!(page.contains(expected), "{expected} in {page}");
    }
    assert!(!page.contains("initialPHIDs"), "{page}");
    // Names which aren't revisions Bob sees, and the revision itself.
    for (typed, error) in [
        ("D4", "No revision is named D4."),
        ("D1", "A revision can not be related to itself."),
        ("alice", "alice is not a revision, like D123."),
    ] {
        let response = post(&test_db, PATH, &[("rust.add", typed)]).await;
        assert_eq!(response.status(), StatusCode::OK);
        let page = body(response).await;
        assert!(page.contains(error), "{error} in {page}");
    }
    // PHP's workflow requests, commits and other objects go to PHP.
    let response = get(&test_db, &format!("{PATH}?__ajax__=true&__wflow__=true")).await;
    assert_eq!(fallback_reason(&response), "a workflow request");
    let response = get(&test_db, "/search/rel/revision.has-commit/PHID-DREV-1/").await;
    assert_eq!(fallback_reason(&response), "commit relationships");
    let response = get(&test_db, "/search/rel/task.has-parent/PHID-TASK-1/").await;
    assert_eq!(fallback_reason(&response), "relationships of other objects");
    // Unknown keys, and revisions Bob can't see.
    let response = get(&test_db, "/search/rel/task.has-parent/PHID-DREV-1/").await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = get(&test_db, "/search/rel/revision.has-parent/PHID-DREV-4/").await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn posts_are_written_as_php_writes_them() {
    let Some(test_db) = setup().await else {
        return;
    };
    let response = save(&test_db, PATH, &[("phids", "PHID-DREV-2")]).await;
    assert_eq!(
        response.status(),
        StatusCode::FOUND,
        "{:?}",
        response.headers()
    );
    assert_eq!(
        response.headers()[header::LOCATION],
        "http://phabricator.test/D1"
    );
    assert_eq!(
        edges(&test_db).await,
        ["5 PHID-DREV-1 PHID-DREV-2", "6 PHID-DREV-2 PHID-DREV-1"]
    );
    // The dialog now selects D2, whose removal is posted against its
    // initial PHIDs; D3 is added at the same time.
    let page = body(get(&test_db, PATH).await).await;
    assert!(
        page.contains(r#"name="rust.keep[]" value="PHID-DREV-2" checked> D2: Second"#),
        "{page}"
    );
    assert!(
        page.contains(r#"name="rust.initial" value="PHID-DREV-2""#),
        "{page}"
    );
    let response = save(
        &test_db,
        PATH,
        &[("phids", "PHID-DREV-3"), ("initialPHIDs", "PHID-DREV-2")],
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        edges(&test_db).await,
        ["5 PHID-DREV-1 PHID-DREV-3", "6 PHID-DREV-3 PHID-DREV-1"]
    );
    // A child goes the other way.
    let children = "/search/rel/revision.has-child/PHID-DREV-1/";
    let response = save(&test_db, children, &[("phids", "PHID-DREV-2")]).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        edges(&test_db).await,
        [
            "5 PHID-DREV-1 PHID-DREV-3",
            "5 PHID-DREV-2 PHID-DREV-1",
            "6 PHID-DREV-1 PHID-DREV-2",
            "6 PHID-DREV-3 PHID-DREV-1",
        ]
    );
    for line in edge_transactions(&test_db).await {
        assert!(line.contains(WEB_SOURCE), "{line}");
    }
}

#[tokio::test]
async fn posts_rust_does_not_write_go_to_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_differential`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-DREV-2', 5, 'PHID-DREV-1', 1, 0), ('PHID-DREV-1', 6, 'PHID-DREV-2', 1, 0)",
        )
        .await;
    // A revision the viewer can't see: PHP's policy exception.
    let response = save(&test_db, PATH, &[("phids", "PHID-DREV-4")]).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    for (fields, reason) in [
        (
            vec![("phids", "PHID-TASK-1")],
            "relationships with other objects",
        ),
        (
            vec![
                ("phids", "PHID-DREV-3"),
                ("__wflow__", "true"),
                ("__quicksand__", "true"),
            ],
            "workflow requests without Ajax",
        ),
    ] {
        let response = save(&test_db, PATH, &fields).await;
        assert_eq!(fallback_reason(&response), reason, "{fields:?}");
    }
    // PHP's refusals, as modern dialogs; nothing written.
    for (phid, expected) in [
        (
            "PHID-DREV-9",
            "<h1 id=\"dialog-title\">Invalid Relationship</h1>",
        ),
        (
            "PHID-DREV-1",
            "<h1 id=\"dialog-title\">Invalid Relationship</h1>",
        ),
        // D2 depends on D1 already.
        (
            "PHID-DREV-2",
            "<h1 id=\"dialog-title\">Circular Dependency</h1>",
        ),
    ] {
        let response = save(&test_db, PATH, &[("phids", phid)]).await;
        assert_eq!(response.status(), StatusCode::OK, "{phid}");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = String::from_utf8_lossy(&body);
        assert!(body.contains(expected), "{body}");
        assert!(body.contains("<a href=\"/D1\">Cancel</a>"), "{body}");
    }
    let response = post(
        &test_db,
        PATH,
        &[
            ("__form__", "1"),
            ("__csrf__", "nope"),
            ("phids", "PHID-DREV-3"),
        ],
    )
    .await;
    assert_eq!(fallback_reason(&response), "invalid CSRF tokens");
    assert_eq!(edge_transactions(&test_db).await, Vec::<String>::new());
    // The dialog's form, which `JX.Workflow` posts from PHP's pages: the
    // edge written, and PHP's JSON redirect to the revision.
    let response = save(
        &test_db,
        PATH,
        &[
            ("phids", "PHID-DREV-3"),
            ("__ajax__", "true"),
            ("__wflow__", "true"),
            ("__metablock__", "1"),
        ],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = body(response).await;
    assert!(
        page.starts_with("for (;;);")
            && page.contains(r#""redirect":"http:\/\/phabricator.test\/D1""#),
        "{page}"
    );
    assert_eq!(edge_transactions(&test_db).await.len(), 2);
}

#[tokio::test]
async fn the_source_lists_revisions_like_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    let source = "/search/source/revision.has-parent/PHID-DREV-1/";
    let payload = |body: String| -> serde_json::Value {
        let json = body.strip_prefix("for (;;);").expect("the shield");
        serde_json::from_str(json).unwrap()
    };
    let fields = [
        ("__ajax__", "1"),
        ("filter", "all"),
        ("query", ""),
        ("exclude", "PHID-DREV-1"),
    ];
    let response = post(&test_db, source, &fields).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/plain; charset=UTF-8"
    );
    let text = body(response).await;
    assert!(text.contains(r#""uri":"\/D3""#), "{text}");
    assert_eq!(
        payload(text),
        json!({"error": null, "payload": [
            {"phid": "PHID-DREV-3", "name": "D3: Third", "uri": "/D3"},
            {"phid": "PHID-DREV-2", "name": "D2: Second", "uri": "/D2"},
        ]})
    );
    // "Created By Me" and "All Open Objects" select the open documents.
    let response = post(&test_db, source, &[("filter", "created")]).await;
    assert_eq!(payload(body(response).await)["payload"], json!([]));
    let response = post(&test_db, source, &[("filter", "open")]).await;
    let names: Vec<serde_json::Value> = payload(body(response).await)["payload"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["name"].clone())
        .collect();
    assert_eq!(names, [json!("D2: Second"), json!("D1: Open")]);
    // Queries are fulltext searches (`wip/differential-tail-7`): the
    // revision the query names first, which isn't excluded, then the
    // documents found, by rank, then modification, the excluded and the
    // hidden ones dropped. (Queries of many ngrams, such as PHIDs, keep the
    // test server's optimizer busy for minutes: the parity corpus has them.)
    for (phid, title, modified) in [
        ("PHID-DREV-1", "Open crash", 9),
        ("PHID-DREV-2", "Second crash", 1),
        ("PHID-DREV-3", "Third crash", 5),
        ("PHID-DREV-4", "Hidden crash", 3),
    ] {
        index(&test_db, phid, title, modified).await;
    }
    let names = |text: String| -> Vec<serde_json::Value> {
        payload(text)["payload"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["name"].clone())
            .collect()
    };
    for (query, filter, expected) in [
        ("crash", "all", vec!["D3: Third", "D2: Second"]),
        ("CRASH", "open", vec!["D2: Second"]),
        ("crash", "created", vec![]),
        ("D3", "all", vec!["D3: Third"]),
        ("d1", "all", vec!["D1: Open"]),
        ("D1\n", "all", vec!["D1: Open"]),
        ("D4", "all", vec![]),
        ("D01", "all", vec![]),
        ("second", "all", vec!["D2: Second"]),
    ] {
        let response = post(
            &test_db,
            source,
            &[
                ("query", query),
                ("filter", filter),
                ("exclude", "PHID-DREV-1"),
            ],
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK, "{query}");
        let found = names(body(response).await);
        let expected: Vec<serde_json::Value> =
            expected.into_iter().map(|name| json!(name)).collect();
        assert_eq!(found, expected, "{query} {filter}");
    }
    // A query PHP's compiler rejects is PHP's.
    let response = post(&test_db, source, &[("query", "\"crash")]).await;
    assert_eq!(fallback_reason(&response), "a query PHP's compiler rejects");
    // The modern style leaves revisions which don't load to PHP.
    let hidden = "/search/source/revision.has-parent/PHID-DREV-4/";
    let response = post(&test_db, hidden, &[]).await;
    assert_eq!(fallback_reason(&response), "relationships which don't load");
}

/// Two repositories, Bob sees the first, and their commits with their
/// documents: Alice's open one, Bob's closed one, a hidden one.
async fn add_commits(test_db: &TestDatabase) {
    test_db
        .execute(
            "INSERT INTO `{ns}_repository`.repository (id, phid, name, callsign, \
               versionControlSystem, details, dateCreated, dateModified, viewPolicy, editPolicy, \
               pushPolicy) VALUES \
             (1, 'PHID-REPO-vct', 'Tools', 'VCT', 'git', '{}', 1, 1, 'users', 'users', 'users'), \
             (2, 'PHID-REPO-hidden', 'Hidden', 'HID', 'git', '{}', 1, 1, 'no-one', 'no-one', \
               'no-one'); \
             INSERT INTO `{ns}_repository`.repository_commit (id, repositoryID, phid, \
               commitIdentifier, epoch, auditStatus, summary, importStatus, authorPHID) VALUES \
             (1, 1, 'PHID-CMIT-1', 'abcdef0123456789abcdef0123456789abcdef01', 1, 'none', \
               'Fix the crash', 15, 'PHID-USER-alice'), \
             (2, 1, 'PHID-CMIT-2', 'bbbbbb0123456789abcdef0123456789abcdef01', 1, 'none', \
               'Land it', 15, 'PHID-USER-bob'), \
             (3, 2, 'PHID-CMIT-3', 'cccccc0123456789abcdef0123456789abcdef01', 1, 'none', \
               'Secret', 15, 'PHID-USER-bob'); \
             INSERT INTO `{ns}_repository`.repository_commit_fdocument (objectPHID, isClosed, \
               authorPHID, ownerPHID, epochCreated, epochModified) VALUES \
             ('PHID-CMIT-1', 0, 'PHID-USER-alice', NULL, 1, 1), \
             ('PHID-CMIT-2', 1, 'PHID-USER-bob', NULL, 1, 2), \
             ('PHID-CMIT-3', 0, 'PHID-USER-bob', NULL, 1, 3)",
        )
        .await;
}

#[tokio::test]
async fn the_commit_source_lists_commits_like_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    add_commits(&test_db).await;
    let source = "/search/source/revision.has-commit/PHID-DREV-1/";
    let found = |text: String| -> Vec<serde_json::Value> {
        let json = text.strip_prefix("for (;;);").expect("the shield");
        let answer: serde_json::Value = serde_json::from_str(json).unwrap();
        assert!(answer["error"].is_null(), "{answer}");
        answer["payload"].as_array().unwrap().clone()
    };
    // Every commit document Bob sees, newest first, as the handles.
    let response = source_post(&test_db, source, &[("query", ""), ("filter", "all")]).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        found(body(response).await),
        [
            json!({"phid": "PHID-CMIT-2", "name": "rVCTbbbbbb012345: Land it",
                   "uri": "/rVCTbbbbbb0123456789abcdef0123456789abcdef01"}),
            json!({"phid": "PHID-CMIT-1", "name": "rVCTabcdef012345: Fix the crash",
                   "uri": "/rVCTabcdef0123456789abcdef0123456789abcdef01"}),
        ]
    );
    let names = |text: String| -> Vec<String> {
        found(text)
            .iter()
            .map(|item| item["name"].as_str().unwrap().to_owned())
            .collect()
    };
    for (query, filter, exclude, expected) in [
        // "Created By Me" and "All Open Objects" select open documents.
        ("", "created", "", vec![]),
        ("", "open", "", vec!["rVCTabcdef012345: Fix the crash"]),
        (
            "",
            "all",
            "PHID-CMIT-2",
            vec!["rVCTabcdef012345: Fix the crash"],
        ),
        // The commit the query names comes first, excluded or not.
        (
            "rVCTbbbbbb0",
            "open",
            "PHID-CMIT-2",
            vec!["rVCTbbbbbb012345: Land it"],
        ),
        (
            "PHID-CMIT-1",
            "created",
            "",
            vec!["rVCTabcdef012345: Fix the crash"],
        ),
        // Hidden commits, and names of other objects, name nothing.
        ("cccccc0", "created", "", vec![]),
        ("PHID-CMIT-3", "created", "", vec![]),
        ("PHID-DREV-2", "created", "", vec![]),
    ] {
        let response = source_post(
            &test_db,
            source,
            &[("query", query), ("filter", filter), ("exclude", exclude)],
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK, "{query}");
        assert_eq!(names(body(response).await), expected, "{query} {filter}");
    }
    // What PHP's unanchored commit pattern accepts which isn't a name.
    let response = source_post(&test_db, source, &[("query", "fix abcdef0")]).await;
    assert_eq!(
        fallback_reason(&response),
        "commit names Rust doesn't look up"
    );
    // The revisions a commit's dialog finds stay PHP's.
    let response = source_post(
        &test_db,
        "/search/source/commit.has-revision/PHID-CMIT-1/",
        &[],
    )
    .await;
    assert_eq!(fallback_reason(&response), "commit relationships");
}

#[tokio::test]
async fn the_commit_dialog_is_phps() {
    let Some(test_db) = setup().await else {
        return;
    };
    cache_chrome(&test_db).await;
    add_commits(&test_db).await;
    // D1 has Alice's commit and the hidden one.
    test_db
        .execute(
            "INSERT INTO `{ns}_differential`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-DREV-1', 31, 'PHID-CMIT-1', 1, 0), ('PHID-DREV-1', 31, 'PHID-CMIT-3', 1, 0)",
        )
        .await;
    let path = "/search/rel/revision.has-commit/PHID-DREV-1/";
    let request = Request::get(path)
        .header(header::COOKIE, BOB)
        .header(header::HOST, "phabricator.test")
        .body(Body::empty())
        .unwrap();
    let response = send_in(&test_db, request, false).await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{:?}",
        response.headers()
    );
    let page = body(response).await;
    for expected in [
        "<title>Edit Related Commits</title>",
        r#"<select id="UQ0_0"><option value="created" selected="selected">Created By Me</option><option value="open">All Open Objects</option>"#,
        "&quot;name&quot;:&quot;rVCTabcdef012345: Fix the crash&quot;",
        "&quot;name&quot;:&quot;Restricted Diffusion Commit&quot;,&quot;uri&quot;:null",
        "\\/search\\/source\\/revision.has-commit\\/PHID-DREV-1\\/",
    ] {
        assert!(page.contains(expected), "{expected} in {page}");
    }
    assert!(!page.contains("Assigned to Me"), "{page}");
    // The modern style's dialog is for revisions only.
    let response = get(&test_db, path).await;
    assert_eq!(fallback_reason(&response), "commit relationships");
}

/// The selector's post in the Phabricator style, as the dialog's
/// `JX.Request` sends it: `__ajax__`, the metadata block, the CSRF token.
async fn source_post(test_db: &TestDatabase, path: &str, extra: &[(&str, &str)]) -> Response {
    source_post_configured(test_db, path, extra, Map::new()).await
}

/// [`source_post()`] with the configuration values `values`.
async fn source_post_configured(
    test_db: &TestDatabase,
    path: &str,
    extra: &[(&str, &str)],
    values: Map<String, serde_json::Value>,
) -> Response {
    let token = csrf_token(test_db).await;
    let mut fields = vec![
        ("__ajax__", "true"),
        ("__metablock__", "1"),
        ("query", "D2"),
        ("filter", "all"),
        ("__csrf__", token.as_str()),
    ];
    fields.extend_from_slice(extra);
    let request = Request::post(path)
        .header(header::COOKIE, BOB)
        .header(header::HOST, "phabricator.test")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(
            form_urlencoded::Serializer::new(String::new())
                .extend_pairs(&fields)
                .finish(),
        ))
        .unwrap();
    send_configured(test_db, request, false, values).await
}

/// The Ajax error of an answer without payload, as JSON.
fn ajax_error(text: &str) -> serde_json::Value {
    let answer: serde_json::Value =
        serde_json::from_str(text.strip_prefix("for (;;);").expect("the shield")).unwrap();
    assert!(answer["payload"].is_null(), "{answer}");
    answer["error"].clone()
}

/// The favicons PHP composes once per install, and Bob's profile image,
/// which PHP caches: the page chrome of the error pages reads them.
async fn cache_chrome(test_db: &TestDatabase) {
    let favicons = [
        (
            "rlz5Kl3aNWTG",
            "aarjkklqvchw7j3fmdon/PHID-FILE-ukuptf7mu2d7ojvfle53",
        ),
        (
            "4YJAagoVgHnE",
            "65kh2v6u2hhwx7dbdljs/PHID-FILE-ngpu4n5ecsrgqt7bthn7",
        ),
        (
            "HOwbjDXUTk8Z",
            "vqrfn3sb3hrxsnm4g22h/PHID-FILE-zdqkg6q7k62kvc4favop",
        ),
        (
            "wAK4LaieqDA3",
            "q2glasthlaewivizfmzz/PHID-FILE-4t2j45ojvgpjlhvg2qvf",
        ),
        (
            "oQN1m8g4aPca",
            "ujylftwqntenhqjwru4c/PHID-FILE-4namtmkuazl6ee44a4ws",
        ),
    ]
    .iter()
    .map(|(digest, file)| {
        let key = format!("phabricator:favicon(oHV60zx87RP0,{digest},8)");
        format!(
            "('{}', '{key}', 'raw', '{CHROME_BASE}file/data/{file}/favicon', 1, NULL)",
            hash::digest_for_index(key.as_bytes())
        )
    })
    .collect::<Vec<_>>()
    .join(", ");
    // `PhabricatorUserProfileImageCacheType::getCacheVersion()` of a user
    // without a picture on this install.
    let version = hash::digest_for_index(&phab_db::phpser::serialize(
        &phab_db::phpser::Value::list([
            phab_db::phpser::Value::str(CHROME_BASE),
            phab_db::phpser::Value::from(None::<&str>),
            phab_db::phpser::Value::from(None::<&str>),
        ]),
    ));
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user_cache (userPHID, cacheIndex, cacheKey, cacheData, \
               cacheType) VALUES \
             ('PHID-USER-bob', 'y_FPXujT93U3', 'user.profile.image.uri.v1', \
               '{version},{CHROME_BASE}file/data/bob/profile.png', 'user.profile'), \
             ('PHID-USER-bob', '{count_index}', 'user.notification.count.v1', '0', \
               'user.notification.count'); \
             INSERT INTO `{{ns}}_cache`.cache_general (cacheKeyHash, cacheKey, cacheFormat, \
               cacheData, cacheCreated, cacheExpires) VALUES {favicons}",
            count_index = hash::digest_for_index(b"user.notification.count.v1"),
        ))
        .await;
}

/// `page` with its CSRF tokens (`B@...`) replaced.
fn without_tokens(page: &str) -> String {
    let mut out = String::with_capacity(page.len());
    let mut rest = page;
    while let Some(start) = rest.find("B@") {
        out.push_str(&rest[..start]);
        out.push_str("B@token");
        rest = rest[start + 2..].trim_start_matches(|c: char| c.is_ascii_alphanumeric());
    }
    out.push_str(rest);
    out
}

/// The 404 page of a selector's post, drawn by Rust.
async fn not_found_page(response: Response) -> String {
    assert_eq!(response.status(), StatusCode::NOT_FOUND, "{response:?}");
    assert!(response.headers().get(FALLBACK_HEADER).is_none());
    let page = body(response).await;
    assert!(page.contains("<title>404 Not Found</title>"), "{page}");
    page
}

#[tokio::test]
async fn viewers_who_cant_use_differential_get_404s() {
    let Some(test_db) = setup().await else {
        return;
    };
    cache_chrome(&test_db).await;
    test_db
        .execute(
            "INSERT INTO `{ns}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES \
             (5, 'Locked', 'PHID-DREV-5', 'needs-review', '', '', 'PHID-USER-alice', 1, 1, \
               '{}', 'k', 'users', 'PHID-USER-alice', NULL, '{}', 'PHID-DIFF-5')",
        )
        .await;
    let only_admins = |application: &str| {
        let mut values = Map::new();
        values.insert(
            "phabricator.application-settings".to_owned(),
            json!({ application: {"policy": {"view": "admin"}} }),
        );
        values
    };
    // PHP's object query loads no revision for a viewer who can't use
    // Differential: a hidden, a visible and a missing revision are the
    // same 404, without the policy exception or the revision's ID.
    let mut pages = Vec::new();
    for phid in ["PHID-DREV-4", "PHID-DREV-5", "PHID-DREV-404"] {
        let response = source_post_configured(
            &test_db,
            &format!("/search/source/revision.has-parent/{phid}/"),
            &[],
            only_admins("PHID-APPS-PhabricatorDifferentialApplication"),
        )
        .await;
        let page = not_found_page(response).await;
        assert!(!page.contains("PhabricatorPolicyException"), "{page}");
        assert!(!page.contains("D5"), "{page}");
        // The search form's CSRF tokens aside (each has its own salt).
        pages.push(without_tokens(&page));
    }
    assert_eq!(pages[0], pages[1]);
    assert_eq!(pages[1], pages[2]);
    // The same for commits and Diffusion, from the relationship dialog: a
    // commit of a repository no one sees is the 404 of a missing one.
    test_db
        .execute(
            "INSERT INTO `{ns}_repository`.repository (id, phid, name, callsign, \
               versionControlSystem, details, dateCreated, dateModified, viewPolicy, editPolicy, \
               pushPolicy) VALUES \
             (1, 'PHID-REPO-hidden', 'Hidden', 'HID', 'git', '{}', 1, 1, 'no-one', 'no-one', \
               'no-one'); \
             INSERT INTO `{ns}_repository`.repository_commit (repositoryID, phid, \
               commitIdentifier, epoch, auditStatus, summary, importStatus) VALUES \
             (1, 'PHID-CMIT-hidden', 'abcdef0123456789abcdef0123456789abcdef01', 1, 'none', \
               'Secret', 15)",
        )
        .await;
    let response = send_configured(
        &test_db,
        Request::get("/search/rel/commit.has-revision/PHID-CMIT-hidden/")
            .header(header::COOKIE, BOB)
            .header(header::HOST, "phabricator.test")
            .body(Body::empty())
            .unwrap(),
        false,
        only_admins("PHID-APPS-PhabricatorDiffusionApplication"),
    )
    .await;
    let page = not_found_page(response).await;
    assert!(!page.contains("You Shall Not Pass"), "{page}");
}

#[tokio::test]
async fn the_source_of_revisions_which_dont_load_answers_like_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    // D5, which Bob sees but only Alice edits.
    test_db
        .execute(
            "INSERT INTO `{ns}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES \
             (5, 'Locked', 'PHID-DREV-5', 'needs-review', '', '', 'PHID-USER-alice', 1, 1, \
               '{}', 'k', 'users', 'PHID-USER-alice', NULL, '{}', 'PHID-DIFF-5')",
        )
        .await;
    // A revision Bob can't see: `executeOne()`'s policy exception, which
    // `PhabricatorAjaxRequestExceptionHandler` answers with its message.
    let response = source_post(
        &test_db,
        "/search/source/revision.has-parent/PHID-DREV-4/",
        &[],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let error = ajax_error(&body(response).await);
    assert_eq!(
        error,
        json!({
            "code": "PhabricatorPolicyException",
            "info": "[You Shall Not Pass: Restricted Differential Revision] (Can View) You do not \
                     have permission to view this object. // alice (Alice) can take this action. \
                     The owner of a revision can always view and edit it. If a revision \
                     belongs to a repository, other users must be able to view the repository in \
                     order to view the revision.",
        })
    );
    // One he sees but can't edit: the `CAN_EDIT` exception.
    let response = source_post(
        &test_db,
        "/search/source/revision.has-child/PHID-DREV-5/",
        &[],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let error = ajax_error(&body(response).await);
    assert_eq!(error["code"], "PhabricatorPolicyException");
    let info = error["info"].as_str().unwrap();
    assert!(
        info.starts_with(
            "[You Shall Not Pass: D5] (Can Edit) You do not have permission to edit \
                          this object. // "
        ),
        "{info}"
    );
    // A revision which doesn't exist, and a relationship which doesn't:
    // PHP's 404 page, in the request's metadata block.
    cache_chrome(&test_db).await;
    for path in [
        "/search/source/revision.has-parent/PHID-DREV-404/",
        "/search/source/revision.has-nothing/PHID-DREV-1/",
    ] {
        not_found_page(source_post(&test_db, path, &[]).await).await;
    }
    // A workflow request gets the exception's dialog.
    let response = source_post(
        &test_db,
        "/search/source/revision.has-parent/PHID-DREV-4/",
        &[("__wflow__", "true")],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let text = body(response).await;
    assert!(
        text.contains("You Shall Not Pass: Restricted Differential Revision"),
        "{text}"
    );
    assert!(text.contains(r#""dialog":"#), "{text}");
    // A Quicksand request stays PHP's.
    let response = source_post(
        &test_db,
        "/search/source/revision.has-parent/PHID-DREV-4/",
        &[("__quicksand__", "true")],
    )
    .await;
    assert_eq!(fallback_reason(&response), "Quicksand requests");
    // A commit PHP's query hides stays PHP's.
    let response = source_post(
        &test_db,
        "/search/source/commit.has-revision/PHID-CMIT-x/",
        &[],
    )
    .await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
}

/// Asks for the modern style, which these tests check: the Phabricator
/// style hands the modern pages to PHP.
async fn modern_style(mut request: axum::extract::Request) -> axum::extract::Request {
    request.headers_mut().append(
        axum::http::header::COOKIE,
        axum::http::HeaderValue::from_static("phab_style=modern"),
    );
    request
}

#[tokio::test]
async fn edits_without_effect_save_the_revision() {
    let Some(test_db) = setup().await else {
        return;
    };
    // Nothing selected or unselected, then a parent D1 has already: PHP's
    // editor drops the edge transaction and saves the revision anyway.
    test_db
        .execute(
            "INSERT INTO `{ns}_differential`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-DREV-1', 5, 'PHID-DREV-3', 1, 0), ('PHID-DREV-3', 6, 'PHID-DREV-1', 1, 0)",
        )
        .await;
    for fields in [
        vec![("phids", "")],
        vec![("phids", "PHID-DREV-3"), ("initialPHIDs", "")],
    ] {
        let response = save(&test_db, PATH, &fields).await;
        assert_eq!(response.status(), StatusCode::FOUND, "{fields:?}");
    }
    assert_eq!(edge_transactions(&test_db).await, Vec::<String>::new());
}

/// How many times the Ferret engine's ranked select ran on this test's
/// revision documents: the executions of its prepared statements
/// (`performance_schema.prepared_statements_instances`, while the pool's
/// connections live; their text is cut at 1,024 bytes).
async fn ranked_selects(test_db: &TestDatabase) -> i64 {
    let pattern = format!(
        "%AS _ft_rank%FROM `{}_differential`.`differential_revision_fdocument` ft_doc%",
        test_db.database().namespace()
    );
    phab_db::sqlx::query_scalar::<_, i64>(
        "SELECT CAST(COALESCE(SUM(COUNT_EXECUTE), 0) AS SIGNED) FROM \
         performance_schema.prepared_statements_instances WHERE SQL_TEXT LIKE ?",
    )
    .bind(pattern)
    .fetch_one(test_db.database().pool())
    .await
    .unwrap()
}

#[tokio::test]
async fn searches_past_hidden_revisions_run_the_engine_once() {
    let Some(test_db) = setup().await else {
        return;
    };
    // 99 revisions Bob sees, newest first, then 51 he doesn't: PHP pages
    // past the hidden ones one at a time (`need - count`); each page used
    // to run the engine's whole select again.
    let mut values = Vec::new();
    for id in 10..160 {
        let policy = if id < 109 { "users" } else { "PHID-USER-alice" };
        values.push(format!(
            "({id}, 'Zebra {id}', 'PHID-DREV-z{id}', 'needs-review', '', '', 'PHID-USER-alice', \
             1, 1, '{{}}', 'k', '{policy}', '{policy}', NULL, '{{}}', 'PHID-DIFF-z{id}')"
        ));
    }
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES {}",
            values.join(", ")
        ))
        .await;
    for id in 10..160 {
        index(
            &test_db,
            &format!("PHID-DREV-z{id}"),
            &format!("Zebra {id}"),
            1000 - id,
        )
        .await;
    }
    let before = ranked_selects(&test_db).await;
    let fields = [
        ("__ajax__", "1"),
        ("filter", "all"),
        ("query", "zebra"),
        ("exclude", "PHID-DREV-1"),
    ];
    let response = post(
        &test_db,
        "/search/source/revision.has-parent/PHID-DREV-1/",
        &fields,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let text = body(response).await;
    let payload: serde_json::Value =
        serde_json::from_str(text.strip_prefix("for (;;);").unwrap()).unwrap();
    let names: Vec<&str> = payload["payload"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 99, "{text}");
    assert_eq!(names[0], "D10: Zebra 10");
    assert_eq!(names[98], "D108: Zebra 108");
    // Before: 52 selects, one for each page.
    assert_eq!(ranked_selects(&test_db).await - before, 1);
}

#[tokio::test]
async fn ajax_policy_errors_with_a_custom_policys_rules_stay_phps() {
    let Some(test_db) = setup().await else {
        return;
    };
    // D5, which Bob sees but only Alice edits.
    test_db
        .execute(
            "INSERT INTO `{ns}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES \
             (5, 'Locked', 'PHID-DREV-5', 'needs-review', '', '', 'PHID-USER-alice', 1, 1, \
               '{}', 'k', 'users', 'PHID-USER-alice', NULL, '{}', 'PHID-DIFF-5')",
        )
        .await;
    // A custom edit policy, whose rules PHP renders with their handles'
    // hovercards as it raises the exception: PHP's.
    test_db
        .execute(
            r#"INSERT INTO `{ns}_policy`.policy (phid, rules, defaultAction, dateCreated,
               dateModified) VALUES
             ('PHID-PLCY-admins',
               '[{"action":"allow","rule":"PhabricatorAdministratorsPolicyRule","value":null}]',
               'deny', 1, 1);
             UPDATE `{ns}_differential`.differential_revision SET editPolicy = 'PHID-PLCY-admins'
               WHERE id = 5"#,
        )
        .await;
    let response = source_post(
        &test_db,
        "/search/source/revision.has-child/PHID-DREV-5/",
        &[],
    )
    .await;
    assert_eq!(
        fallback_reason(&response),
        "policy exceptions of Ajax requests with a custom policy's rules"
    );
}

/// The commit edges of revisions (31) and their inverse (32), in both
/// databases.
async fn commit_edges(test_db: &TestDatabase) -> Vec<String> {
    lines(
        test_db,
        "SELECT CONCAT_WS(' ', 'differential', type, src, dst) AS line \
         FROM `{ns}_differential`.edge WHERE type IN (31, 32) \
         UNION ALL SELECT CONCAT_WS(' ', 'repository', type, src, dst) AS line \
         FROM `{ns}_repository`.edge WHERE type IN (31, 32) ORDER BY line",
    )
    .await
}

async fn assert_nothing_written(test_db: &TestDatabase) {
    assert_eq!(commit_edges(test_db).await, Vec::<String>::new());
    assert_eq!(edge_transactions(test_db).await, Vec::<String>::new());
}

/// "Edit Related Commits" posted (`revision.has-commit`, which nginx routes
/// to Rust since `wip/differential-tail-9`): PHP's CSRF check, its policy
/// exception for a hidden commit added or removed, its edit rejection, and
/// the edges and transaction of an addition.
#[tokio::test]
async fn commit_posts_are_checked_and_written_as_php_writes_them() {
    let Some(test_db) = setup().await else {
        return;
    };
    add_commits(&test_db).await;
    test_db
        .execute(
            "INSERT INTO `{ns}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES \
             (5, 'Read only', 'PHID-DREV-5', 'needs-review', '', '', 'PHID-USER-alice', 1, 1, \
               '{}', 'k', 'users', 'PHID-USER-alice', NULL, '{}', 'PHID-DIFF-5')",
        )
        .await;
    let path = "/search/rel/revision.has-commit/PHID-DREV-1/";
    // A bad CSRF token: PHP refuses it.
    let response = post(
        &test_db,
        path,
        &[
            ("__form__", "1"),
            ("__csrf__", "nope"),
            ("phids", "PHID-CMIT-1"),
        ],
    )
    .await;
    assert_eq!(fallback_reason(&response), "invalid CSRF tokens");
    assert_nothing_written(&test_db).await;
    // A commit Bob can't see, added: PHP's policy exception.
    let response = save(&test_db, path, &[("phids", "PHID-CMIT-3")]).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let page = body(response).await;
    assert!(page.contains("Restricted Diffusion Commit"), "{page}");
    assert_nothing_written(&test_db).await;
    // A revision Bob sees but can't edit: PHP's edit rejection.
    let response = save(
        &test_db,
        "/search/rel/revision.has-commit/PHID-DREV-5/",
        &[("phids", "PHID-CMIT-1")],
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_nothing_written(&test_db).await;
    // An addition: the edge and its inverse, and the revision's edge
    // transaction.
    let response = save(&test_db, path, &[("phids", "PHID-CMIT-1")]).await;
    assert_eq!(
        response.status(),
        StatusCode::FOUND,
        "{:?}",
        response.headers()
    );
    assert_eq!(
        response.headers()[header::LOCATION],
        "http://phabricator.test/D1"
    );
    assert_eq!(
        commit_edges(&test_db).await,
        [
            "differential 31 PHID-DREV-1 PHID-CMIT-1",
            "repository 32 PHID-CMIT-1 PHID-DREV-1",
        ]
    );
    let transactions = edge_transactions(&test_db).await;
    assert_eq!(transactions.len(), 1, "{transactions:?}");
    assert!(
        transactions[0].starts_with(r#"PHID-DREV-1 [] ["PHID-CMIT-1"] "#)
            && transactions[0].contains(WEB_SOURCE)
            && transactions[0].contains(r#""edge:type":31"#),
        "{transactions:?}"
    );
    // A hidden commit D1 has, removed: PHP's policy exception; nothing
    // more written.
    test_db
        .execute(
            "INSERT INTO `{ns}_differential`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-DREV-1', 31, 'PHID-CMIT-3', 1, 0)",
        )
        .await;
    let response = save(
        &test_db,
        path,
        &[
            ("phids", "PHID-CMIT-1"),
            ("initialPHIDs", "PHID-CMIT-1, PHID-CMIT-3"),
        ],
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(body(response).await.contains("Restricted Diffusion Commit"));
    assert_eq!(
        commit_edges(&test_db).await,
        [
            "differential 31 PHID-DREV-1 PHID-CMIT-1",
            "differential 31 PHID-DREV-1 PHID-CMIT-3",
            "repository 32 PHID-CMIT-1 PHID-DREV-1",
        ]
    );
    assert_eq!(edge_transactions(&test_db).await.len(), 1);
    test_db.drop_databases().await;
}
