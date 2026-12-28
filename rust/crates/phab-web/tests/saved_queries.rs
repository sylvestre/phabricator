//! Saving, renaming, deleting, pinning and ordering the saved queries of
//! search engines (`/search/edit/`, `/search/delete/`, `/search/default/`,
//! `/search/order/`) against a test database.

// One database, many checks.
#![allow(clippy::too_many_lines)]

use std::sync::Arc;

use axum::body::{self, Body};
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
const DIGEST_KEY_HEX: &str = "00112233445566778899aabbccddeeff";
const ACCOUNT_SECRET: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const ENGINE: &str = "DifferentialRevisionSearchEngine";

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
}

fn session_key(token: &str) -> String {
    hash::hmac_sha256(token.as_bytes(), &hex::decode(DIGEST_KEY_HEX).unwrap()).unwrap()
}

/// alice and admin; two saved Differential queries, one of Maniphest;
/// alice's named query 1, the builtin row 2 and bob's query 3.
async fn setup() -> Option<TestDatabase> {
    let test_db = TestDatabase::create(&[
        "user",
        "auth",
        "search",
        "application",
        "policy",
        "project",
        "spaces",
    ])
    .await?;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (phid, userName, realName, dateCreated, dateModified, \
               conduitCertificate, isSystemAgent, isDisabled, isAdmin, isEmailVerified, isApproved, \
               accountSecret, isEnrolledInMultiFactor, isMailingList) VALUES \
             ('PHID-USER-alice', 'alice', 'Alice', 1, 1, 'c', 0, 0, 0, 1, 1, '{ACCOUNT_SECRET}', \
               0, 0), \
             ('PHID-USER-admin', 'admin', 'Admin', 1, 1, 'c', 0, 0, 1, 1, 1, '{ACCOUNT_SECRET}', \
               0, 0); \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, dateModified) \
             VALUES ('session.digest', '{DIGEST_KEY_HEX}', 1, 1), ('csrf', '6b3379', 1, 1); \
             INSERT INTO `{{ns}}_user`.phabricator_session \
               (userPHID, type, sessionKey, sessionStart, sessionExpires, phid, isPartial) VALUES \
             ('PHID-USER-alice', 'web', '{alice}', 1, {expires}, 'PHID-SSSN-1', 0), \
             ('PHID-USER-admin', 'web', '{admin}', 1, {expires}, 'PHID-SSSN-2', 0); \
             INSERT INTO `{{ns}}_search`.search_savedquery (engineClassName, parameters, \
               dateCreated, dateModified, queryKey) VALUES \
             ('{ENGINE}', '{{}}', 1, 1, 'aaaaaaaaaaaa'), ('{ENGINE}', '{{}}', 1, 1, 'bbbbbbbbbbbb'), \
             ('ManiphestTaskSearchEngine', '{{}}', 1, 1, 'mmmmmmmmmmmm'); \
             INSERT INTO `{{ns}}_search`.search_namedquery (id, userPHID, engineClassName, \
               queryName, queryKey, dateCreated, dateModified, isBuiltin, isDisabled, sequence) \
             VALUES \
             (1, 'PHID-USER-alice', '{ENGINE}', 'Mine', 'bbbbbbbbbbbb', 1, 1, 0, 0, 0), \
             (2, 'PHID-USER-alice', '{ENGINE}', 'Active', 'active', 1, 1, 1, 0, 16777216), \
             (3, 'PHID-USER-bob', '{ENGINE}', 'Bob''s', 'bbbbbbbbbbbb', 1, 1, 0, 0, 0)",
            alice = session_key("alice-token"),
            admin = session_key("admin-token"),
            expires = NOW + 29 * 86_400,
        ))
        .await;
    Some(test_db)
}

async fn send(test_db: &TestDatabase, request: Request<Body>) -> Response {
    let mut config = Config::default();
    let mut values = Map::new();
    values.insert(
        "phabricator.base-uri".to_owned(),
        json!("http://phabricator.test/"),
    );
    config.push_layer("test", values);
    let state = Arc::new(State {
        database: test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        config,
    });
    phab_web::router::<State>()
        .layer(axum::middleware::map_request(modern_style))
        .with_state(state)
        .oneshot(request)
        .await
        .unwrap()
}

async fn get(test_db: &TestDatabase, path: &str, user: &str) -> Response {
    let request = Request::get(path)
        .header(header::COOKIE, format!("phsid={user}-token; phab_ui=rust"))
        .body(Body::empty())
        .unwrap();
    send(test_db, request).await
}

/// Posts a form with `__form__` and a valid CSRF token.
async fn post(test_db: &TestDatabase, path: &str, user: &str, pairs: &[(&str, &str)]) -> Response {
    let Outcome::Done(key) = csrf::load_key(test_db.database()).await.unwrap() else {
        panic!("no CSRF key");
    };
    let secret = CsrfSecret::for_session(
        &Phid::new(format!("PHID-USER-{user}")),
        ACCOUNT_SECRET,
        &session_key(&format!("{user}-token")),
    );
    let token = csrf::new_token(&secret, &key, NOW).unwrap();
    let mut all = vec![("__form__", "1"), ("__csrf__", token.as_str())];
    all.extend_from_slice(pairs);
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(&all)
        .finish();
    let request = Request::post(path)
        .header(header::COOKIE, format!("phsid={user}-token; phab_ui=rust"))
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap();
    send(test_db, request).await
}

async fn text(response: Response) -> String {
    let status = response.status();
    let reason = response
        .headers()
        .get(FALLBACK_HEADER)
        .map(|value| value.to_str().unwrap().to_owned());
    let bytes = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert_eq!(status, StatusCode::OK, "{text} {reason:?}");
    text
}

fn fallback(response: &Response) -> Option<&str> {
    (response.status() == StatusCode::MISDIRECTED_REQUEST)
        .then(|| response.headers()[FALLBACK_HEADER].to_str().unwrap())
}

fn redirected(response: &Response, to: &str) {
    assert_eq!(response.status(), StatusCode::FOUND, "{response:?}");
    assert_eq!(response.headers()[header::LOCATION], to);
}

async fn rows(test_db: &TestDatabase, sql: &str) -> Vec<String> {
    let sql = sql.replace("{ns}", test_db.database().namespace());
    phab_db::sqlx::query_scalar::<_, Vec<u8>>(&sql)
        .fetch_all(test_db.database().pool())
        .await
        .unwrap()
        .into_iter()
        .map(|bytes| String::from_utf8(bytes).unwrap())
        .collect()
}

async fn named_queries(test_db: &TestDatabase) -> Vec<String> {
    rows(
        test_db,
        "SELECT CONCAT_WS(' ', id, CAST(userPHID AS CHAR), queryKey, queryName, isBuiltin, \
         isDisabled, dateModified) FROM `{ns}_search`.search_namedquery ORDER BY id",
    )
    .await
}

const MANAGE: &str = "http://phabricator.test/differential/query/edit/";

#[tokio::test]
async fn queries_are_saved_renamed_and_deleted() {
    let Some(test_db) = setup().await else {
        return;
    };
    let page = text(get(&test_db, "/search/edit/key/aaaaaaaaaaaa/", "alice").await).await;
    assert!(
        page.contains("<h1 id=\"dialog-title\">Save Query</h1>"),
        "{page}"
    );
    assert!(
        page.contains("href=\"/differential/query/aaaaaaaaaaaa/\""),
        "{page}"
    );
    assert!(!page.contains("global"), "{page}");
    let page = text(get(&test_db, "/search/edit/key/aaaaaaaaaaaa/", "admin").await).await;
    assert!(page.contains("name=\"global\""), "{page}");
    let response = get(&test_db, "/search/edit/key/zzzzzzzzzzzz/", "alice").await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = get(&test_db, "/search/edit/key/mmmmmmmmmmmm/", "alice").await;
    assert_eq!(
        fallback(&response),
        Some("queries of search engines not ported")
    );

    let path = "/search/edit/key/aaaaaaaaaaaa/";
    redirected(
        &post(&test_db, path, "alice", &[("name", "Reviews")]).await,
        MANAGE,
    );
    let response = post(&test_db, path, "alice", &[("name", "Again")]).await;
    assert_eq!(fallback(&response), Some("queries saved twice"));
    let response = post(&test_db, path, "admin", &[("name", "")]).await;
    assert_eq!(fallback(&response), Some("queries without a name"));
    redirected(
        &post(
            &test_db,
            path,
            "admin",
            &[("name", "Everyone's"), ("global", "1")],
        )
        .await,
        MANAGE,
    );
    // A non-admin's "global" is ignored.
    test_db
        .execute("DELETE FROM `{ns}_search`.search_namedquery WHERE queryName = 'Reviews'")
        .await;
    redirected(
        &post(
            &test_db,
            path,
            "alice",
            &[("name", "Reviews"), ("global", "1")],
        )
        .await,
        MANAGE,
    );

    let page = text(get(&test_db, "/search/edit/id/1/", "alice").await).await;
    assert!(page.contains("Edit Saved Query"), "{page}");
    assert!(page.contains("value=\"Mine\""), "{page}");
    assert_eq!(
        get(&test_db, "/search/edit/id/3/", "alice").await.status(),
        StatusCode::NOT_FOUND
    );
    redirected(
        &post(
            &test_db,
            "/search/edit/id/1/",
            "alice",
            &[("name", "Mine, renamed")],
        )
        .await,
        MANAGE,
    );

    let page = text(get(&test_db, "/search/delete/id/1/", "alice").await).await;
    assert!(page.contains("Really Delete Query?"), "{page}");
    // Without `__dialog__`, PHP shows the dialog again.
    let page = text(post(&test_db, "/search/delete/id/1/", "alice", &[]).await).await;
    assert!(page.contains("Really Delete Query?"), "{page}");
    let page = text(get(&test_db, "/search/delete/id/2/", "alice").await).await;
    assert!(page.contains("Disable Query?"), "{page}");
    redirected(
        &post(
            &test_db,
            "/search/delete/id/2/",
            "alice",
            &[("__dialog__", "1")],
        )
        .await,
        MANAGE,
    );
    redirected(
        &post(
            &test_db,
            "/search/delete/id/1/",
            "alice",
            &[("__dialog__", "1")],
        )
        .await,
        MANAGE,
    );
    assert_eq!(
        named_queries(&test_db).await,
        [
            "2 PHID-USER-alice active Active 1 1 1700000000",
            "3 PHID-USER-bob bbbbbbbbbbbb Bob's 0 0 1",
            "5 scope.global aaaaaaaaaaaa Everyone's 0 0 1700000000",
            "6 PHID-USER-alice aaaaaaaaaaaa Reviews 0 0 1700000000",
        ]
    );
    // A global query: alice sees it but may not delete it, which raises
    // PHP's policy exception; bob's query she can't see at all.
    assert_eq!(
        get(&test_db, "/search/delete/id/5/", "alice")
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&test_db, "/search/delete/id/3/", "alice")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn queries_are_pinned() {
    let Some(test_db) = setup().await else {
        return;
    };
    let path = format!("/search/default/bbbbbbbbbbbb/{ENGINE}/");
    let page = text(get(&test_db, &path, "alice").await).await;
    assert!(page.contains("Set Default Query"), "{page}");
    redirected(&post(&test_db, &path, "alice", &[]).await, MANAGE);
    let path = format!("/search/default/active/{ENGINE}/");
    redirected(&post(&test_db, &path, "alice", &[]).await, MANAGE);
    assert_eq!(
        rows(
            &test_db,
            "SELECT CONCAT_WS(' ', engineClassName, CAST(scopePHID AS CHAR), properties) \
             FROM `{ns}_search`.search_namedqueryconfig",
        )
        .await,
        [format!(
            "{ENGINE} PHID-USER-alice {{\"pinned\":\"active\"}}"
        )]
    );
    // A builtin query without a row.
    let path = format!("/search/default/all/{ENGINE}/");
    redirected(&post(&test_db, &path, "alice", &[]).await, MANAGE);
    assert_eq!(
        rows(
            &test_db,
            "SELECT properties FROM `{ns}_search`.search_namedqueryconfig",
        )
        .await,
        ["{\"pinned\":\"all\"}"]
    );
    let path = format!("/search/default/nope/{ENGINE}/");
    assert_eq!(
        post(&test_db, &path, "alice", &[]).await.status(),
        StatusCode::NOT_FOUND
    );
    let path = "/search/default/bbbbbbbbbbbb/ManiphestTaskSearchEngine/";
    assert_eq!(
        fallback(&post(&test_db, path, "alice", &[]).await),
        Some("queries of search engines not ported")
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn builtin_queries_are_disabled_by_key() {
    let Some(test_db) = setup().await else {
        return;
    };
    let path = format!("/search/delete/key/authored/{ENGINE}/");
    // Builtin queries are global: alice may not edit them.
    assert_eq!(
        get(&test_db, &path, "alice").await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post(&test_db, &path, "alice", &[("__dialog__", "1")])
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let page = text(get(&test_db, &path, "admin").await).await;
    assert!(
        page.contains("Disable built-in query &#34;Authored&#34;?")
            || page.contains("Disable built-in query &quot;Authored&quot;?"),
        "{page}"
    );
    redirected(
        &post(&test_db, &path, "admin", &[("__dialog__", "1")]).await,
        MANAGE,
    );
    assert_eq!(
        rows(
            &test_db,
            "SELECT CONCAT_WS(' ', CAST(userPHID AS CHAR), queryKey, queryName, isBuiltin, \
             isDisabled, sequence) FROM `{ns}_search`.search_namedquery WHERE id > 3",
        )
        .await,
        ["scope.global authored Authored 1 1 16777219"]
    );
    assert_eq!(
        fallback(&post(&test_db, &path, "admin", &[("__dialog__", "1")]).await),
        Some("PHP's unhandled exceptions")
    );
    let path = format!("/search/delete/key/nope/{ENGINE}/");
    assert_eq!(
        get(&test_db, &path, "admin").await.status(),
        StatusCode::NOT_FOUND
    );
    // Only administrators have the approval queue.
    let path = "/search/delete/key/approval/PhabricatorPeopleSearchEngine/";
    assert_eq!(
        get(&test_db, path, "alice").await.status(),
        StatusCode::NOT_FOUND
    );
    text(get(&test_db, path, "admin").await).await;
    test_db.drop_databases().await;
}

#[tokio::test]
async fn loading_the_order_page_is_phps_csrf_exception() {
    let Some(test_db) = setup().await else {
        return;
    };
    let before = rows(
        &test_db,
        "SELECT CONCAT(id, ' ', queryKey) FROM `{ns}_search`.search_namedquery",
    )
    .await;
    // Not a post, so no token: `AphrontMalformedRequestException`, which
    // the error pages draw with the service's state (`tests/styles.rs`).
    for engine in [ENGINE, "NoSuchSearchEngine"] {
        let request = Request::get(format!("/search/order/{engine}/"))
            .header(header::COOKIE, "phsid=alice-token; phab_ui=rust")
            .body(Body::empty())
            .unwrap();
        let response = send_phabricator_style(&test_db, request).await;
        assert_eq!(fallback(&response), Some("invalid CSRF tokens"));
    }
    // A visitor, the login page.
    let request = Request::get(format!("/search/order/{ENGINE}/"))
        .body(Body::empty())
        .unwrap();
    let response = send_phabricator_style(&test_db, request).await;
    assert_ne!(fallback(&response), Some("invalid CSRF tokens"));
    // Nothing is saved.
    let after = rows(
        &test_db,
        "SELECT CONCAT(id, ' ', queryKey) FROM `{ns}_search`.search_namedquery",
    )
    .await;
    assert_eq!(after, before);
    test_db.drop_databases().await;
}

#[tokio::test]
async fn queries_are_ordered() {
    let Some(test_db) = setup().await else {
        return;
    };
    let path = "/search/order/PhabricatorProjectSearchEngine/";
    test_db
        .execute(
            "UPDATE `{ns}_search`.search_namedquery SET engineClassName = \
             'PhabricatorProjectSearchEngine' WHERE id IN (1, 2, 3)",
        )
        .await;
    let response = post(&test_db, path, "alice", &[("order", "all, active,nope")]).await;
    assert_eq!(
        text(response).await,
        "for (;;);{\"error\":null,\"payload\":null}"
    );
    // alice's query first, then her builtin row (global), then the other
    // builtin queries as new global rows; "all" and "active" moved first.
    assert_eq!(
        rows(
            &test_db,
            "SELECT CONCAT_WS(' ', id, CAST(userPHID AS CHAR), queryKey, queryName, isBuiltin, \
             sequence, dateModified) FROM `{ns}_search`.search_namedquery ORDER BY sequence, id",
        )
        .await,
        [
            "3 PHID-USER-bob bbbbbbbbbbbb Bob's 0 0 1",
            "4 scope.global all All 1 1 1700000000",
            "2 PHID-USER-alice active Active 1 2 1700000000",
            "1 PHID-USER-alice bbbbbbbbbbbb Mine 0 3 1700000000",
            "5 scope.global joined Joined 1 4 1700000000",
            "6 scope.global watching Watching 1 5 1700000000",
        ]
    );
    // Mozilla's builtin keys are longer than the column: PHP fails on the
    // first, after saving the queries before it.
    let order = format!("/search/order/{ENGINE}/");
    assert_eq!(
        fallback(&post(&test_db, &order, "alice", &[("order", "all")]).await),
        Some("PHP's unhandled exceptions")
    );
    assert_eq!(
        rows(
            &test_db,
            &format!(
                "SELECT CONCAT_WS(' ', CAST(userPHID AS CHAR), queryKey, queryName, isBuiltin, \
                 sequence) FROM `{{ns}}_search`.search_namedquery WHERE engineClassName = \
                 '{ENGINE}' ORDER BY sequence"
            ),
        )
        .await,
        [
            "scope.global all All Revisions 1 1",
            "scope.global active Active Revisions 1 2"
        ]
    );
    let response = post(
        &test_db,
        "/search/order/ManiphestTaskSearchEngine/",
        "alice",
        &[],
    )
    .await;
    assert_eq!(
        fallback(&response),
        Some("queries of search engines not ported")
    );
    let request = Request::post(path)
        .header(header::COOKIE, "phsid=alice-token; phab_ui=rust")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from("__csrf__=B%40bad&order=all"))
        .unwrap();
    assert_eq!(
        fallback(&send(&test_db, request).await),
        Some("invalid CSRF tokens")
    );
    test_db.drop_databases().await;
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

/// `/search/`'s key of a query of the fulltext engine.
fn search_key(serialized: &str) -> String {
    hash::digest_for_index(
        format!("PhabricatorSearchApplicationSearchEngine{serialized}").as_bytes(),
    )
}

async fn saved_queries(test_db: &TestDatabase) -> Vec<String> {
    rows(
        test_db,
        "SELECT CONCAT_WS(' ', queryKey, engineClassName, parameters, dateCreated, dateModified) \
         FROM `{ns}_search`.search_savedquery WHERE engineClassName LIKE 'PhabricatorSearch%' \
         ORDER BY id",
    )
    .await
}

#[tokio::test]
async fn primary_searches_save_queries() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_search`.search_savedquery (engineClassName, parameters, \
               dateCreated, dateModified, queryKey) VALUES \
             ('PhabricatorSearchApplicationSearchEngine', '{\"types\":[\"USER\"]}', 5, 5, \
               'ssssssssssss')",
        )
        .await;
    let search = |pairs: &'static [(&'static str, &'static str)]| {
        let test_db = &test_db;
        async move { post(test_db, "/search/", "alice", pairs).await }
    };

    let all = search_key("a:1:{s:5:\"query\";s:5:\"crash\";}");
    let to_all = format!("http://phabricator.test/search/query/{all}/#R");
    let pairs = &[
        ("query", "crash"),
        ("search:primary", "true"),
        ("search:scope", "all"),
        ("search:application", ""),
    ];
    redirected(&search(pairs).await, &to_all);
    // A repeated search saves nothing.
    redirected(&search(pairs).await, &to_all);
    let open =
        search_key("a:2:{s:8:\"statuses\";a:1:{i:0;s:4:\"open\";}s:5:\"query\";s:5:\"crash\";}");
    redirected(
        &search(&[
            ("query", "crash"),
            ("search:primary", "true"),
            ("search:scope", "open"),
        ])
        .await,
        &format!("http://phabricator.test/search/query/{open}/#R"),
    );
    let revisions = search_key(
        "a:3:{s:5:\"types\";a:1:{i:0;s:4:\"DREV\";}s:8:\"statuses\";a:1:{i:0;s:4:\"open\";}\
         s:5:\"query\";s:5:\"crash\";}",
    );
    redirected(
        &search(&[
            ("query", "crash"),
            ("search:primary", "true"),
            ("search:scope", "application"),
            ("search:application", "PhabricatorDifferentialApplication"),
        ])
        .await,
        &format!("http://phabricator.test/search/query/{revisions}/#R"),
    );
    // Applications without document types search everything.
    redirected(
        &search(&[
            ("query", "crash"),
            ("search:primary", "true"),
            ("search:scope", "application"),
            ("search:application", "PhabricatorHarbormasterApplication"),
        ])
        .await,
        &to_all,
    );
    let users =
        search_key("a:2:{s:5:\"types\";a:1:{i:0;s:4:\"USER\";}s:5:\"query\";s:5:\"crash\";}");
    redirected(
        &search(&[
            ("query", "crash"),
            ("search:primary", "true"),
            ("search:scope", "ssssssssssss"),
        ])
        .await,
        &format!("http://phabricator.test/search/query/{users}/#R"),
    );
    assert_eq!(
        saved_queries(&test_db).await,
        [
            "ssssssssssss PhabricatorSearchApplicationSearchEngine {\"types\":[\"USER\"]} 5 5"
                .to_owned(),
            format!(
                "{all} PhabricatorSearchApplicationSearchEngine {{\"query\":\"crash\"}} {NOW} {NOW}"
            ),
            format!(
                "{open} PhabricatorSearchApplicationSearchEngine \
                 {{\"statuses\":[\"open\"],\"query\":\"crash\"}} {NOW} {NOW}"
            ),
            format!(
                "{revisions} PhabricatorSearchApplicationSearchEngine \
                 {{\"types\":[\"DREV\"],\"statuses\":[\"open\"],\"query\":\"crash\"}} {NOW} {NOW}"
            ),
            // The copy keeps the creation date of the query it copies.
            format!(
                "{users} PhabricatorSearchApplicationSearchEngine \
                 {{\"types\":[\"USER\"],\"query\":\"crash\"}} 5 {NOW}"
            ),
        ]
    );

    // Jumps, and what goes to PHP.
    redirected(
        &search(&[
            ("query", "f"),
            ("search:primary", "true"),
            ("search:scope", "all"),
        ])
        .await,
        "http://phabricator.test/feed/",
    );
    redirected(
        &search(&[
            ("query", ""),
            ("search:primary", "true"),
            ("search:scope", "all"),
        ])
        .await,
        "http://phabricator.test/search/query/advanced/",
    );
    redirected(
        &search(&[
            ("query", "u alice"),
            ("search:primary", "true"),
            ("search:scope", "all"),
        ])
        .await,
        "http://phabricator.test/p/alice/",
    );
    // The search page's own post saves the query with its form's fields.
    let response = post(
        &test_db,
        "/search/",
        "alice",
        &[("query", "crash"), ("search:scope", "all")],
    )
    .await;
    let location = response.headers()[header::LOCATION].to_str().unwrap();
    let key = location
        .strip_prefix("http://phabricator.test/search/query/")
        .and_then(|rest| rest.strip_suffix("/#R"))
        .unwrap_or_else(|| panic!("{location}"));
    assert_eq!(
        saved_queries(&test_db).await.last().unwrap(),
        &format!(
            "{key} PhabricatorSearchApplicationSearchEngine {{\"query\":\"crash\",\
             \"statuses\":[],\"types\":[],\"authorPHIDs\":[],\"ownerPHIDs\":[],\
             \"subscriberPHIDs\":[],\"projectPHIDs\":[]}} {NOW} {NOW}"
        )
    );
    // A saved query of another engine as scope, an empty scope and a post
    // without a CSRF token (PHP checks none): redirects, nothing new saved.
    let saved = saved_queries(&test_db).await.len();
    for pairs in [
        &[
            ("query", "crash"),
            ("search:primary", "true"),
            ("search:scope", "mmmmmmmmmmmm"),
        ][..],
        &[("query", "crash"), ("search:primary", "true")][..],
    ] {
        let response = post(&test_db, "/search/", "alice", pairs).await;
        assert_eq!(response.status(), StatusCode::FOUND, "{pairs:?}");
    }
    let request = Request::post("/search/")
        .header(header::COOKIE, "phsid=alice-token; phab_ui=rust")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(
            "__form__=1&query=crash&search%3Aprimary=true&search%3Ascope=all",
        ))
        .unwrap();
    redirected(
        &send(&test_db, request).await,
        &format!("http://phabricator.test/search/query/{all}/#R"),
    );
    assert_eq!(saved_queries(&test_db).await.len(), saved);
}

/// Posts a form like [`post()`], in the Phabricator style.
async fn post_phabricator_style(
    test_db: &TestDatabase,
    path: &str,
    pairs: &[(&str, &str)],
) -> Response {
    let Outcome::Done(key) = csrf::load_key(test_db.database()).await.unwrap() else {
        panic!("no CSRF key");
    };
    let secret = CsrfSecret::for_session(
        &Phid::new("PHID-USER-alice"),
        ACCOUNT_SECRET,
        &session_key("alice-token"),
    );
    let token = csrf::new_token(&secret, &key, NOW).unwrap();
    let mut all = vec![("__form__", "1"), ("__csrf__", token.as_str())];
    all.extend_from_slice(pairs);
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(&all)
        .finish();
    let request = Request::post(path)
        .header(header::COOKIE, "phsid=alice-token; phab_ui=rust")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap();
    let mut config = Config::default();
    let mut values = Map::new();
    values.insert(
        "phabricator.base-uri".to_owned(),
        json!("http://phabricator.test/"),
    );
    config.push_layer("test", values);
    let state = Arc::new(State {
        database: test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        config,
    });
    phab_web::router::<State>()
        .with_state(state)
        .oneshot(request)
        .await
        .unwrap()
}

#[tokio::test]
async fn the_saved_queries_page_lists_the_builtin_queries() {
    let Some(test_db) = setup().await else {
        return;
    };
    // The fixture's named queries and pins: only the builtins are left.
    test_db
        .execute("DELETE FROM `{ns}_search`.search_namedquery")
        .await;
    test_db
        .execute("DELETE FROM `{ns}_search`.search_namedqueryconfig")
        .await;
    // A post shows the page too: PHP reads nothing of it. Past the checks
    // of the queries, the page's chrome needs the profile images PHP
    // caches, which the fixture lacks; the parity corpus
    // (`differential-saved-queries-alice`) compares the page itself.
    for response in [
        post_phabricator_style(&test_db, "/differential/query/edit/", &[]).await,
        post_phabricator_style(&test_db, "/differential/query/edit/", &[("__csrf__", "x")]).await,
    ] {
        assert_eq!(fallback(&response), Some("profile images PHP must cache"));
    }
}

#[tokio::test]
async fn the_revision_search_form_saves_its_query() {
    let Some(test_db) = setup().await else {
        return;
    };
    let pairs = [
        ("query", ""),
        ("authorPHIDs[]", "viewer()"),
        ("statuses[]", "open()"),
        ("statuses[]", "abandoned"),
        ("createdStart", ""),
        ("createdEnd", ""),
        ("order", "updated"),
        ("bucket", "none"),
        ("__submit__", ""),
    ];
    let parameters = "{\"responsiblePHIDs\":[],\"authorPHIDs\":[\"viewer()\"],\
                      \"reviewerPHIDs\":[],\"repositoryPHIDs\":[],\
                      \"statuses\":[\"open()\",\"abandoned\"],\"createdStart\":\"\",\
                      \"createdEnd\":\"\",\"modifiedStart\":null,\"modifiedEnd\":null,\
                      \"affectedPaths\":[],\"query\":\"\",\"ids\":[],\"phids\":[],\
                      \"subscriberPHIDs\":[],\"projectPHIDs\":[],\"order\":\"updated\",\
                      \"bucket\":\"none\"}";
    // PHP's key: the digest of the engine and the serialized parameters.
    let serialized = "a:17:{s:16:\"responsiblePHIDs\";a:0:{}s:11:\"authorPHIDs\";\
                      a:1:{i:0;s:8:\"viewer()\";}s:13:\"reviewerPHIDs\";a:0:{}\
                      s:15:\"repositoryPHIDs\";a:0:{}s:8:\"statuses\";\
                      a:2:{i:0;s:6:\"open()\";i:1;s:9:\"abandoned\";}s:12:\"createdStart\";\
                      s:0:\"\";s:10:\"createdEnd\";s:0:\"\";s:13:\"modifiedStart\";N;\
                      s:11:\"modifiedEnd\";N;s:13:\"affectedPaths\";a:0:{}s:5:\"query\";\
                      s:0:\"\";s:3:\"ids\";a:0:{}s:5:\"phids\";a:0:{}s:15:\"subscriberPHIDs\";\
                      a:0:{}s:12:\"projectPHIDs\";a:0:{}s:5:\"order\";s:7:\"updated\";\
                      s:6:\"bucket\";s:4:\"none\";}";
    let key = hash::digest_for_index(format!("{ENGINE}{serialized}").as_bytes());
    redirected(
        &post_phabricator_style(&test_db, "/differential/query/advanced/", &pairs).await,
        &format!("http://phabricator.test/differential/query/{key}/#R"),
    );
    assert_eq!(
        rows(
            &test_db,
            &format!(
                "SELECT CONCAT_WS(' ', parameters, dateCreated, dateModified) \
                 FROM `{{ns}}_search`.search_savedquery WHERE queryKey = '{key}'"
            ),
        )
        .await,
        [format!("{parameters} {NOW} {NOW}")]
    );
    // A fulltext query, a username (its user's PHID, after the PHIDs),
    // an alias and a function are saved as PHP's search fields read them.
    let pairs = [
        ("query", "crash"),
        ("subscribers[]", "alice"),
        ("subscribers[]", "PHID-PROJ-1"),
        ("reviewers[]", "members(PHID-PROJ-1)"),
        ("authorPHIDs[]", "nobody"),
    ];
    let response = post_phabricator_style(&test_db, "/differential/query/all/", &pairs).await;
    assert_eq!(response.status(), StatusCode::FOUND, "{response:?}");
    let location = response.headers()[header::LOCATION].to_str().unwrap();
    let key = location
        .trim_start_matches("http://phabricator.test/differential/query/")
        .trim_end_matches("/#R");
    assert_eq!(
        rows(
            &test_db,
            &format!(
                "SELECT parameters FROM `{{ns}}_search`.search_savedquery \
                 WHERE queryKey = '{key}'"
            ),
        )
        .await,
        ["{\"responsiblePHIDs\":[],\"authorPHIDs\":[],\
          \"reviewerPHIDs\":[\"members(PHID-PROJ-1)\"],\"repositoryPHIDs\":[],\
          \"statuses\":[],\"createdStart\":null,\"createdEnd\":null,\
          \"modifiedStart\":null,\"modifiedEnd\":null,\"affectedPaths\":[],\
          \"query\":\"crash\",\"ids\":[],\"phids\":[],\
          \"subscriberPHIDs\":[\"PHID-PROJ-1\",\"PHID-USER-alice\"],\
          \"projectPHIDs\":[],\"order\":null,\"bucket\":null}"]
    );
    for (path, pairs, reason) in [
        (
            "/differential/",
            &[("projectPHIDs[]", "Some Slug")][..],
            "search tokens Rust doesn't evaluate",
        ),
        (
            "/differential/query/all/",
            &[("authorPHIDs[]", "alice"), ("authorPHIDs[]", "bob")][..],
            "search tokens Rust doesn't evaluate",
        ),
        (
            "/differential/query/all/",
            &[("authorPHIDs", "alice")][..],
            "search form parameters Rust doesn't read",
        ),
    ] {
        assert_eq!(
            fallback(&post_phabricator_style(&test_db, path, pairs).await),
            Some(reason),
            "{path}"
        );
    }
    // The same save in the modern style: the redirect is the same.
    let response = post(&test_db, "/differential/", "alice", &pairs).await;
    assert_eq!(fallback(&response), None);
    assert_eq!(response.status(), StatusCode::FOUND);
}

#[tokio::test]
async fn the_revision_advanced_search_posted_without_form_renders_in_the_modern_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    // Not a form post: PHP saves the query the request makes and shows
    // its form; the modern style shows its own form, filled with it.
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs([
            ("authorPHIDs[]", "viewer()"),
            ("statuses[]", "open()"),
            ("statuses[]", "abandoned"),
            ("order", "updated"),
        ])
        .finish();
    let request = Request::post("/differential/query/advanced/")
        .header(header::COOKIE, "phsid=alice-token; phab_ui=rust")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap();
    let response = send(&test_db, request).await;
    assert_eq!(fallback(&response), None);
    let page = text(response).await;
    assert!(
        page.contains("<h1>Revisions: Advanced Search</h1>"),
        "{page}"
    );
    assert!(
        page.contains("<input type=\"text\" name=\"authorPHIDs\" value=\"viewer()\">"),
        "{page}"
    );
    assert!(
        page.contains("<input type=\"text\" name=\"statuses\" value=\"open(), abandoned\">"),
        "{page}"
    );
    assert!(
        page.contains("<option value=\"updated\" selected>Date Updated (Latest First)</option>"),
        "{page}"
    );
    assert!(
        page.contains("<option value=\"none\" selected>No Bucketing</option>"),
        "{page}"
    );
    // The form posts back as a form, to the same path.
    assert!(
        page.contains("<input type=\"hidden\" name=\"__form__\" value=\"1\">"),
        "{page}"
    );
    assert!(
        page.contains("action=\"/differential/query/advanced/\""),
        "{page}"
    );
    // The query is saved, as PHP saves it.
    let saved = rows(
        &test_db,
        "SELECT queryKey FROM `{ns}_search`.search_savedquery \
         WHERE parameters LIKE '%\"authorPHIDs\":[\"viewer()\"]%'",
    )
    .await;
    assert_eq!(saved.len(), 1, "{saved:?}");
    assert!(
        page.contains(&format!(
            "<a href=\"/differential/query/{}/\">Show Results</a>",
            saved[0]
        )),
        "{page}"
    );
    // A fulltext query reads as a saved query's key: still PHP's.
    let body = "query=crash";
    let request = Request::post("/differential/query/advanced/")
        .header(header::COOKIE, "phsid=alice-token; phab_ui=rust")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap();
    assert_eq!(
        fallback(&send(&test_db, request).await),
        Some("requests which aren't form posts")
    );
}

/// Sends `request` in the Phabricator style (no style cookie).
async fn send_phabricator_style(test_db: &TestDatabase, request: Request<Body>) -> Response {
    let mut config = Config::default();
    let mut values = Map::new();
    values.insert(
        "phabricator.base-uri".to_owned(),
        json!("http://phabricator.test/"),
    );
    config.push_layer("test", values);
    let state = Arc::new(State {
        database: test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        config,
    });
    phab_web::router::<State>()
        .with_state(state)
        .oneshot(request)
        .await
        .unwrap()
}

/// A workflow request of `JX.Workflow`: an Ajax post, with the dialog's
/// form fields when `submit`.
async fn workflow(test_db: &TestDatabase, path: &str, submit: bool) -> Response {
    let Outcome::Done(key) = csrf::load_key(test_db.database()).await.unwrap() else {
        panic!("no CSRF key");
    };
    let secret = CsrfSecret::for_session(
        &Phid::new("PHID-USER-alice"),
        ACCOUNT_SECRET,
        &session_key("alice-token"),
    );
    let token = csrf::new_token(&secret, &key, NOW).unwrap();
    let mut pairs = vec![
        ("__wflow__", "true"),
        ("__ajax__", "true"),
        ("__metablock__", "1"),
    ];
    if submit {
        pairs.extend([("__form__", "1"), ("__dialog__", "1")]);
    }
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(&pairs)
        .finish();
    let request = Request::post(path)
        .header(header::COOKIE, "phsid=alice-token; phab_ui=rust")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header("X-Phabricator-Csrf", token)
        .body(Body::from(body))
        .unwrap();
    send_phabricator_style(test_db, request).await
}

#[tokio::test]
async fn workflow_dialogs_have_phps_answers() {
    let Some(test_db) = setup().await else {
        return;
    };
    // The pinning dialog to a workflow request, and its post (the pages
    // in the Phabricator style need the chrome's caches; the corpora
    // `saved-query-pages*.json` compare them with PHP's).
    let path = format!("/search/default/active/{ENGINE}/");
    let answer = text(workflow(&test_db, &path, false).await).await;
    assert!(
        answer.starts_with("for (;;);{\"error\":null,\"payload\":{\"dialog\":"),
        "{answer}"
    );
    let answer = text(workflow(&test_db, &path, true).await).await;
    assert!(
        answer.contains(r#""redirect":"http:\/\/phabricator.test\/differential\/query\/edit\/""#),
        "{answer}"
    );
    assert_eq!(
        rows(
            &test_db,
            "SELECT properties FROM `{ns}_search`.search_namedqueryconfig",
        )
        .await,
        ["{\"pinned\":\"active\"}"]
    );
    // PHP's 404 page, which the error pages draw with the service's
    // state (`tests/styles.rs`), and without it leave to PHP.
    let path = format!("/search/default/nope/{ENGINE}/");
    assert_eq!(
        fallback(&workflow(&test_db, &path, false).await),
        Some("a page without its Phabricator style")
    );
    test_db.drop_databases().await;
}
