//! The two styles of the pages (`phab_web::style`): the switch, the
//! fallback of the pages without a Phabricator-style rendering, and both
//! renderings of the converted pages.

use std::sync::Arc;

use axum::body::{self, Body};
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use phab_core::{Config, hash};
use phab_db::Database;
use phab_db::testing::TestDatabase;
use phab_web::searchfox::Trees;
use phab_web::{FALLBACK_HEADER, WebState};
use tower::ServiceExt;

const NOW: i64 = 1_700_000_000;
const DIGEST_KEY_HEX: &str = "00112233445566778899aabbccddeeff";
const ALICE: &str = "phsid=alice-token; phab_ui=rust";
const ALICE_MODERN: &str = "phsid=alice-token; phab_ui=rust; phab_style=modern";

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

    fn searchfox_trees(&self) -> &Trees {
        static TREES: std::sync::OnceLock<Trees> = std::sync::OnceLock::new();
        TREES.get_or_init(|| Trees::parse(""))
    }
}

fn session_key(token: &str) -> String {
    hash::hmac_sha256(token.as_bytes(), &hex::decode(DIGEST_KEY_HEX).unwrap()).unwrap()
}

/// User `alice`, with the session `alice-token`, and a revision of hers.
async fn setup() -> Option<TestDatabase> {
    let test_db = TestDatabase::create(&[
        "user",
        "auth",
        "feed",
        "differential",
        "project",
        "policy",
        "spaces",
        "repository",
        "file",
        "harbormaster",
        "search",
        "flag",
        "application",
    ])
    .await?;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (phid, userName, realName, dateCreated, dateModified, \
               conduitCertificate, isSystemAgent, isDisabled, isAdmin, isEmailVerified, isApproved, \
               accountSecret, isEnrolledInMultiFactor, isMailingList) VALUES \
             ('PHID-USER-alice', 'alice', 'Alice <A>', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0); \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, dateModified) \
             VALUES ('session.digest', '{DIGEST_KEY_HEX}', 1, 1), ('csrf', '6b3379', 1, 1); \
             INSERT INTO `{{ns}}_user`.phabricator_session \
               (userPHID, type, sessionKey, sessionStart, sessionExpires, phid, isPartial) VALUES \
             ('PHID-USER-alice', 'web', '{alice}', 1, {expires}, 'PHID-SSSN-1', 0); \
             INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, properties, activeDiffPHID) VALUES \
             (1, 'One <b>', 'PHID-DREV-one', 'needs-review', '', '', 'PHID-USER-alice', 1, \
               {modified}, '{{}}', 'k', 'users', 'users', '{{}}', '')",
            alice = session_key("alice-token"),
            expires = NOW + 29 * 86_400,
            modified = NOW - 3_600,
        ))
        .await;
    Some(test_db)
}

async fn get(test_db: &TestDatabase, path: &str, cookie: Option<&str>) -> Response {
    let _ = tracing_subscriber::fmt().with_test_writer().try_init();
    let mut config = Config::default();
    config.push_layer(
        "test",
        serde_json::Map::from_iter([(
            "phabricator.base-uri".to_owned(),
            serde_json::json!("http://phabricator.test/"),
        )]),
    );
    let state = Arc::new(State {
        database: test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        config,
    });
    let mut request = Request::get(path);
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    phab_web::router::<State>()
        .with_state(state)
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

async fn text(response: Response) -> String {
    let bytes = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn fallback_reason(response: &Response) -> &str {
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    response.headers()[FALLBACK_HEADER].to_str().unwrap()
}

#[tokio::test]
async fn the_switch_sets_the_cookie_and_stays_on_the_site() {
    let Some(test_db) = setup().await else {
        return;
    };
    let response = get(
        &test_db,
        "/rust-ui/style/modern?next=%2Fflag%2F",
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::LOCATION], "/flag/");
    assert_eq!(
        response.headers()[header::SET_COOKIE],
        "phab_style=modern; Path=/; Max-Age=31536000; SameSite=Lax; HttpOnly"
    );
    let response = get(
        &test_db,
        "/rust-ui/style/phabricator?next=https%3A%2F%2Fevil.example",
        Some(ALICE_MODERN),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::LOCATION], "/");
    assert_eq!(
        response.headers()[header::SET_COOKIE],
        "phab_style=; Path=/; Max-Age=0; SameSite=Lax; HttpOnly"
    );
    // Not a page: the same in both styles.
    let response = get(&test_db, "/rust-ui/on?next=%2Fflag%2F", None).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    test_db.drop_databases().await;
}

#[tokio::test]
async fn pages_without_a_phabricator_rendering_go_to_php_by_default() {
    let Some(test_db) = setup().await else {
        return;
    };
    for cookie in [ALICE, "phsid=alice-token; phab_style=phabricator"] {
        let response = get(&test_db, "/flag/", Some(cookie)).await;
        assert_eq!(
            fallback_reason(&response),
            "a page without its Phabricator style"
        );
    }
    // Error pages are modern pages too: PHP shows its own.
    let response = get(&test_db, "/D99", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "a page without its Phabricator style"
    );
    // Other fallbacks keep their reason.
    let response = get(&test_db, "/flag/", None).await;
    assert_eq!(fallback_reason(&response), "logged out");

    let response = get(&test_db, "/flag/", Some(ALICE_MODERN)).await;
    let status = response.status();
    let page = text(response).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains(
            r#"<a href="/rust-ui/style/phabricator?next=%2Fflag%2F">Switch to the Phabricator style</a>"#
        ),
        "{page}"
    );
    test_db.drop_databases().await;
}
