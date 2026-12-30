//! The settings PHP's pages call with Ajax: `/settings/adjust/`,
//! `/settings/timezone/<offset>/` and `/settings/issue/`, against a test
//! database.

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
use serde_json::{Map, Value, json};
use tower::ServiceExt;

const NOW: i64 = 1_700_000_000;
const DIGEST_KEY_HEX: &str = "00112233445566778899aabbccddeeff";
const ACCOUNT_SECRET: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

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

/// alice, whose address is verified, and bob, whose isn't.
async fn setup() -> Option<TestDatabase> {
    let test_db = TestDatabase::create(&[
        "user", "auth", "worker", "spaces", "project", "policy", "herald", "search",
    ])
    .await?;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (phid, userName, realName, dateCreated, dateModified, \
               conduitCertificate, isSystemAgent, isDisabled, isAdmin, isEmailVerified, isApproved, \
               accountSecret, isEnrolledInMultiFactor, isMailingList) VALUES \
             ('PHID-USER-alice', 'alice', 'Alice', 1, 1, 'c', 0, 0, 0, 1, 1, '{ACCOUNT_SECRET}', \
               0, 0), \
             ('PHID-USER-bob', 'bob', 'Bob', 1, 1, 'c', 0, 0, 0, 0, 1, '{ACCOUNT_SECRET}', 0, 0); \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, dateModified) \
             VALUES ('session.digest', '{DIGEST_KEY_HEX}', 1, 1), ('csrf', '6b3379', 1, 1); \
             INSERT INTO `{{ns}}_user`.phabricator_session \
               (userPHID, type, sessionKey, sessionStart, sessionExpires, phid, isPartial) VALUES \
             ('PHID-USER-alice', 'web', '{alice}', 1, {expires}, 'PHID-SSSN-1', 0), \
             ('PHID-USER-bob', 'web', '{bob}', 1, {expires}, 'PHID-SSSN-2', 0)",
            alice = session_key("alice-token"),
            bob = session_key("bob-token"),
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
    values.insert("phabricator.timezone".to_owned(), json!("UTC"));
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

async fn token(test_db: &TestDatabase, user: &str) -> String {
    let Outcome::Done(key) = csrf::load_key(test_db.database()).await.unwrap() else {
        panic!("no CSRF key");
    };
    let secret = CsrfSecret::for_session(
        &Phid::new(format!("PHID-USER-{user}")),
        ACCOUNT_SECRET,
        &session_key(&format!("{user}-token")),
    );
    csrf::new_token(&secret, &key, NOW).unwrap()
}

async fn post(test_db: &TestDatabase, path: &str, user: &str, pairs: &[(&str, &str)]) -> Response {
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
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
    let bytes = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    text
}

fn fallback(response: &Response) -> Option<&str> {
    (response.status() == StatusCode::MISDIRECTED_REQUEST)
        .then(|| response.headers()[FALLBACK_HEADER].to_str().unwrap())
}

async fn preferences(test_db: &TestDatabase, user: &str) -> Value {
    let sql = format!(
        "SELECT preferences FROM {} WHERE userPHID = ?",
        test_db.database().table("user", "user_preferences")
    );
    let found: Option<Vec<u8>> = phab_db::sqlx::query_scalar(&sql)
        .bind(format!("PHID-USER-{user}"))
        .fetch_optional(test_db.database().pool())
        .await
        .unwrap();
    found.map_or(Value::Null, |bytes| serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn settings_are_adjusted() {
    let Some(test_db) = setup().await else {
        return;
    };
    let csrf = token(&test_db, "alice").await;
    let body = text(
        post(
            &test_db,
            "/settings/adjust/",
            "alice",
            &[
                ("__ajax__", "1"),
                ("__csrf__", &csrf),
                ("key", "time.offset.ignore"),
                ("value", "-60"),
            ],
        )
        .await,
    )
    .await;
    assert_eq!(body, r#"for (;;);{"error":null,"payload":[]}"#);
    assert_eq!(
        preferences(&test_db, "alice").await,
        json!({"time.offset.ignore": "-60"})
    );
    let response = post(
        &test_db,
        "/settings/adjust/",
        "alice",
        &[
            ("__ajax__", "1"),
            ("__csrf__", &csrf),
            ("key", "filetree.visible"),
            ("value", "1"),
        ],
    )
    .await;
    // No setting has the key: PHP's validation error.
    assert_eq!(
        text(response).await,
        "for (;;);{\"error\":{\"code\":\"PhabricatorApplicationTransactionValidationException\",\
         \"info\":\"Validation errors:\\n  - There is no known application setting with key \
         \\\"filetree.visible\\\".\"},\"payload\":null}"
    );
    // A setting PHP has and Rust's editor doesn't know.
    let response = post(
        &test_db,
        "/settings/adjust/",
        "alice",
        &[
            ("__ajax__", "1"),
            ("__csrf__", &csrf),
            ("key", "app-pinned"),
            ("value", "1"),
        ],
    )
    .await;
    assert_eq!(fallback(&response), Some("settings Rust doesn't know"));
    let response = post(
        &test_db,
        "/settings/adjust/",
        "alice",
        &[("__ajax__", "1"), ("key", "time.offset.ignore")],
    )
    .await;
    assert!(fallback(&response).is_some());

    // The time zone dialog: a calibrated offset, a conflict, its form.
    let page = text(post(&test_db, "/settings/timezone/0/", "alice", &[]).await).await;
    assert!(page.contains("Timezone Calibrated"), "{page}");
    assert!(page.contains("in agreement (UTC+0)"), "{page}");
    let page = text(post(&test_db, "/settings/timezone/-60/", "alice", &[]).await).await;
    assert!(page.contains("Adjust Timezone"), "{page}");
    assert!(
        page.contains("Your browser timezone (UTC+1) differs"),
        "{page}"
    );
    assert!(
        page.contains("<option value=\"Europe/Paris\">Europe/Paris</option>"),
        "{page}"
    );
    assert!(
        page.contains("<option value=\"ignore\" selected>"),
        "{page}"
    );
    let page = text(
        post(
            &test_db,
            "/settings/timezone/-60/",
            "alice",
            &[
                ("__form__", "1"),
                ("__csrf__", &csrf),
                ("timezone", "ignore"),
            ],
        )
        .await,
    )
    .await;
    assert!(page.contains("Conflict Ignored"), "{page}");
    assert_eq!(
        preferences(&test_db, "alice").await,
        json!({"time.offset.ignore": -60})
    );
    let page = text(
        post(
            &test_db,
            "/settings/timezone/-60/",
            "alice",
            &[
                ("__form__", "1"),
                ("__csrf__", &csrf),
                ("timezone", "Europe/Paris"),
            ],
        )
        .await,
    )
    .await;
    assert!(page.contains("Timezone Calibrated"), "{page}");
    assert_eq!(
        preferences(&test_db, "alice").await,
        json!({"timezone": "Europe/Paris"})
    );
    // A zone of another offset is not saved.
    let page = text(
        post(
            &test_db,
            "/settings/timezone/300/",
            "alice",
            &[
                ("__form__", "1"),
                ("__csrf__", &csrf),
                ("timezone", "Europe/Paris"),
            ],
        )
        .await,
    )
    .await;
    assert!(page.contains("Adjust Timezone"), "{page}");
    let response = post(&test_db, "/settings/timezone/x/", "alice", &[]).await;
    assert_eq!(fallback(&response), Some("offsets which aren't numbers"));
    test_db.drop_databases().await;
}

/// `JX.Request` (the formation columns, the time zone check, the search
/// scope menu) sends the token in the `X-Phabricator-Csrf` header only:
/// `validateCSRF()` reads it when `__csrf__` is empty.
#[tokio::test]
async fn adjustments_read_the_token_of_the_header() {
    let Some(test_db) = setup().await else {
        return;
    };
    let csrf = token(&test_db, "alice").await;
    let adjust = |pairs: Vec<(&'static str, &'static str)>, header: Option<String>| {
        let body = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(pairs)
            .finish();
        let mut request = Request::post("/settings/adjust/")
            .header(header::COOKIE, "phsid=alice-token; phab_ui=rust")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header("X-Phabricator-Via", "/D1");
        if let Some(token) = header {
            request = request.header("X-Phabricator-Csrf", token);
        }
        request.body(Body::from(body)).unwrap()
    };
    let body = text(
        send(
            &test_db,
            adjust(
                vec![
                    ("__ajax__", "1"),
                    ("key", "time.offset.ignore"),
                    ("value", "-60"),
                ],
                Some(csrf.clone()),
            ),
        )
        .await,
    )
    .await;
    assert_eq!(body, r#"for (;;);{"error":null,"payload":[]}"#);
    assert_eq!(
        preferences(&test_db, "alice").await,
        json!({"time.offset.ignore": "-60"})
    );
    // An empty field (`empty()`) reads the header too.
    let body = text(
        send(
            &test_db,
            adjust(
                vec![
                    ("__ajax__", "1"),
                    ("__csrf__", "0"),
                    ("key", "time.offset.ignore"),
                    ("value", "60"),
                ],
                Some(csrf.clone()),
            ),
        )
        .await,
    )
    .await;
    assert_eq!(body, r#"for (;;);{"error":null,"payload":[]}"#);
    assert_eq!(
        preferences(&test_db, "alice").await,
        json!({"time.offset.ignore": "60"})
    );
    // A field which isn't empty is the token, even if the header's is
    // valid; a bad header, or none, is PHP's, and nothing is written.
    for (pairs, header) in [
        (
            vec![
                ("__ajax__", "1"),
                ("__csrf__", "B@bad"),
                ("key", "time.offset.ignore"),
                ("value", "1"),
            ],
            Some(csrf.clone()),
        ),
        (
            vec![
                ("__ajax__", "1"),
                ("key", "time.offset.ignore"),
                ("value", "1"),
            ],
            Some("B@bad".to_owned()),
        ),
        (
            vec![
                ("__ajax__", "1"),
                ("key", "time.offset.ignore"),
                ("value", "1"),
            ],
            None,
        ),
        // Not an Ajax call: still PHP's, with the header.
        (
            vec![("key", "time.offset.ignore"), ("value", "1")],
            Some(csrf.clone()),
        ),
    ] {
        let response = send(&test_db, adjust(pairs, header)).await;
        assert!(fallback(&response).is_some());
    }
    assert_eq!(
        preferences(&test_db, "alice").await,
        json!({"time.offset.ignore": "60"})
    );
    // The file tree's column (`PHUIXFormationColumnView`): internal
    // settings, stored as posted.
    for (key, value) in [("nav-collapsed", "1"), ("filetree.width", "312")] {
        let body = text(
            send(
                &test_db,
                adjust(
                    vec![("__ajax__", "1"), ("key", key), ("value", value)],
                    Some(csrf.clone()),
                ),
            )
            .await,
        )
        .await;
        assert_eq!(body, r#"for (;;);{"error":null,"payload":[]}"#);
    }
    assert_eq!(
        preferences(&test_db, "alice").await,
        json!({"time.offset.ignore": "60", "nav-collapsed": "1", "filetree.width": "312"})
    );
    // `wip/people-tail-5`: the search scope, with PHP's options (All
    // Documents, Current Application, global queries); other values are
    // refused by PHP.
    let body = text(
        send(
            &test_db,
            adjust(
                vec![
                    ("__ajax__", "1"),
                    ("key", "search-scope"),
                    ("value", "application"),
                ],
                Some(csrf.clone()),
            ),
        )
        .await,
    )
    .await;
    assert_eq!(body, r#"for (;;);{"error":null,"payload":[]}"#);
    assert_eq!(
        preferences(&test_db, "alice").await["search-scope"],
        json!("application")
    );
    let response = send(
        &test_db,
        adjust(
            vec![
                ("__ajax__", "1"),
                ("key", "search-scope"),
                ("value", "nope"),
            ],
            Some(csrf.clone()),
        ),
    )
    .await;
    assert_eq!(fallback(&response), Some("settings PHP refuses"));
}

#[tokio::test]
async fn setup_issues_are_listed() {
    let Some(test_db) = setup().await else {
        return;
    };
    let body = text(post(&test_db, "/settings/issue/", "alice", &[("__ajax__", "1")]).await).await;
    assert_eq!(
        body,
        "for (;;);{\"error\":null,\"payload\":{\"content\":\"\\u003cdiv \
         class=\\\"phabricator-notification-header\\\"\\u003e\\u003ca \
         href=\\\"\\/settings\\/user\\/alice\\/page\\/email\\/\\\"\\u003eAccount Setup \
         Issues\\u003c\\/a\\u003e\\u003c\\/div\\u003e\\u003cdiv class=\\\"phabricator-notification \
         no-notifications\\\"\\u003eYou have no account setup issues.\\u003c\\/div\\u003e\",\
         \"number\":0}}"
    );
    let body = text(
        post(
            &test_db,
            "/settings/issue/",
            "bob",
            &[("__ajax__", "1"), ("__metablock__", "3")],
        )
        .await,
    )
    .await;
    let answer: Value = serde_json::from_str(body.strip_prefix("for (;;);").unwrap()).unwrap();
    assert_eq!(answer["payload"]["number"], json!(1));
    assert!(
        answer["payload"]["content"].as_str().unwrap().contains(
            "<div class=\"phabricator-notification phabricator-notification-unread\" \
                 data-sigil=\"notification\" data-meta=\"3_0\"><strong>Primary Email \
                 Unverified:</strong> Your primary email"
        ),
        "{answer}"
    );
    assert_eq!(
        answer["javelin_metadata"],
        json!([{"href": "/settings/user/bob/page/email/"}])
    );
    assert!(answer["javelin_resources"].is_array(), "{answer}");
    let response = post(&test_db, "/settings/issue/", "alice", &[]).await;
    assert!(fallback(&response).is_some());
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
