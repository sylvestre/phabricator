//! The workflow (Ajax) requests of the profile menus' configure page
//! against a test database: the dialogs hiding and pinning items as
//! PHP's JSON, their posts and the drag-and-drop reordering answered
//! with a JSON redirect, and the dialogs as PHP's pages in the
//! Phabricator style.

// One database, many scenarios: creating schemas is slow.
#![allow(clippy::too_many_lines)]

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
use serde_json::{Map, Value, json};
use tower::ServiceExt;

const NOW: i64 = 1_700_000_000;
/// A user's `accountSecret`, which fills its `binary(64)` column.
const ACCOUNT_SECRET: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const DIGEST_KEY_HEX: &str = "00112233445566778899aabbccddeeff";
const BOB: &str = "phsid=bob-token; phab_ui=rust";

const DATABASES: &[&str] = &[
    "user",
    "auth",
    "feed",
    "project",
    "policy",
    "spaces",
    "file",
    "search",
    "flag",
    "application",
    "cache",
    "dashboard",
    "conduit",
    "herald",
    "worker",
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

/// Bob has a session and two personal items on the home menu, a link
/// (901) and a divider (902).
async fn setup() -> Option<TestDatabase> {
    let test_db = TestDatabase::create(DATABASES).await?;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (id, phid, userName, realName, dateCreated, \
               dateModified, conduitCertificate, isSystemAgent, isDisabled, isAdmin, \
               isEmailVerified, isApproved, accountSecret, isEnrolledInMultiFactor, \
               isMailingList) VALUES \
             (1, 'PHID-USER-bob', 'bob', 'Bob', 1, 1, 'c', 0, 0, 0, 1, 1, '{secret}', 0, 0); \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, dateModified) \
             VALUES ('session.digest', '{DIGEST_KEY_HEX}', 1, 1), ('csrf', '6b3379', 1, 1); \
             INSERT INTO `{{ns}}_user`.phabricator_session \
               (userPHID, type, sessionKey, sessionStart, sessionExpires, phid, isPartial, \
                highSecurityUntil) VALUES \
             ('PHID-USER-bob', 'web', '{bob}', 1699000000, {expires}, 'PHID-SSSN-1', 0, NULL); \
             INSERT INTO `{{ns}}_search`.search_profilepanelconfiguration (id, phid, \
               profilePHID, menuItemKey, builtinKey, menuItemOrder, visibility, \
               menuItemProperties, dateCreated, dateModified, customPHID) VALUES \
             (901, 'PHID-PANL-901', 'PHID-APPS-PhabricatorHomeApplication', 'link', NULL, 1, \
               'visible', '{{\"name\":\"Mine\",\"uri\":\"/D1\"}}', 1, 1, 'PHID-USER-bob'), \
             (902, 'PHID-PANL-902', 'PHID-APPS-PhabricatorHomeApplication', 'divider', NULL, 2, \
               'visible', '[]', 1, 1, 'PHID-USER-bob'), \
             (903, 'PHID-PANL-903', 'PHID-PRTL-1', 'link', NULL, 1, 'visible', \
               '{{\"name\":\"Docs\",\"uri\":\"/D1\"}}', 1, 1, NULL); \
             INSERT INTO `{{ns}}_dashboard`.dashboard_portal (id, phid, name, status, \
               viewPolicy, editPolicy, properties, dateCreated, dateModified) VALUES \
             (1, 'PHID-PRTL-1', 'Home', 'active', 'users', 'users', '[]', 5, 5)",
            secret = ACCOUNT_SECRET,
            bob = session_key("bob-token"),
            expires = NOW + 29 * 86_400,
        ))
        .await;
    Some(test_db)
}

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

async fn send(test_db: &TestDatabase, request: Request<Body>) -> Response {
    let config = config();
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

/// Posts `pairs` as Bob, with `csrf_header` as `X-Phabricator-Csrf`, as
/// `JX.Request` sends it.
fn post(path: &str, pairs: &[(&str, &str)], csrf_header: Option<&str>) -> Request<Body> {
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish();
    let mut request = Request::post(path)
        .header(header::COOKIE, BOB)
        .header(header::HOST, "phabricator.test")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    if let Some(token) = csrf_header {
        request = request.header("X-Phabricator-Csrf", token);
    }
    request.body(Body::from(body)).unwrap()
}

/// `JX.Workflow` opening a dialog: no form, the token in a header.
async fn open(test_db: &TestDatabase, path: &str, extra: &[(&str, &str)]) -> Response {
    let token = csrf_token(test_db).await;
    let mut pairs = vec![
        ("__wflow__", "true"),
        ("__ajax__", "true"),
        ("__metablock__", "4"),
    ];
    pairs.extend_from_slice(extra);
    send(test_db, post(path, &pairs, Some(&token))).await
}

/// `JX.Workflow` submitting a dialog: its form, as the browser posts it.
async fn submit(test_db: &TestDatabase, path: &str, token: &str) -> Response {
    let pairs = [
        ("__csrf__", token),
        ("__form__", "1"),
        ("__dialog__", "1"),
        ("__wflow__", "true"),
        ("__ajax__", "true"),
        ("__metablock__", "5"),
    ];
    send(test_db, post(path, &pairs, None)).await
}

/// The JSON of an Ajax answer, without its shield.
async fn ajax(response: Response) -> Value {
    assert_eq!(response.status(), StatusCode::OK, "{response:?}");
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    let json = body.strip_prefix("for (;;);").expect("a shielded answer");
    serde_json::from_str(json).unwrap()
}

fn fallback_reason(response: &Response) -> &str {
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    response.headers()[FALLBACK_HEADER].to_str().unwrap()
}

async fn items(test_db: &TestDatabase) -> Vec<String> {
    let sql = format!(
        "SELECT CONCAT_WS(' ', id, menuItemKey, IFNULL(menuItemOrder, '-'), visibility) AS line \
         FROM `{}_search`.search_profilepanelconfiguration ORDER BY id",
        test_db.database().namespace()
    );
    phab_db::sqlx::query(&sql)
        .fetch_all(test_db.database().pool())
        .await
        .unwrap()
        .iter()
        .map(|row| phab_db::rows::text(row, "line").unwrap())
        .collect()
}

#[tokio::test]
async fn configure_page_workflows_answer_like_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    let done = "http://phabricator.test/home/menu/configure/custom/";

    // Opening the dialog: the standalone dialog, in the request's block.
    let answer = ajax(open(&test_db, "/home/menu/hide/901/", &[]).await).await;
    let dialog = answer["payload"]["dialog"].as_str().unwrap();
    assert!(
        dialog.contains(
            "class=\"aphront-dialog-view  aphront-dialog-view-standalone\" role=\"dialog\""
        ),
        "{dialog}"
    );
    assert!(dialog.contains("Delete this menu item?"), "{dialog}");
    assert!(dialog.contains("data-meta=\"4_0\""), "{dialog}");
    assert!(answer["javelin_resources"].is_array(), "{answer}");
    // Bob doesn't edit the global items (PHP's 404).
    let global = open(&test_db, "/home/menu/hide/home.launcher/", &[]).await;
    assert_eq!(
        fallback_reason(&global),
        "a page without its Phabricator style"
    );

    // Submitting it: the item goes, and the answer is the redirect.
    let token = csrf_token(&test_db).await;
    let answer = ajax(submit(&test_db, "/home/menu/hide/901/", &token).await).await;
    assert_eq!(
        answer,
        json!({"error": null, "payload": {"redirect": done, "close": null}})
    );
    assert_eq!(
        items(&test_db).await,
        ["902 divider 2 visible", "903 link 1 visible"]
    );

    // Dragging: the token in the header.
    let answer =
        ajax(open(&test_db, "/home/menu/reorder/custom/", &[("order", "902")]).await).await;
    assert_eq!(answer["payload"]["redirect"], done);
    assert_eq!(
        items(&test_db).await,
        ["902 divider 1 visible", "903 link 1 visible"]
    );

    // A bad token, and Quicksand, are PHP's.
    let bad = submit(&test_db, "/home/menu/hide/902/", "nope").await;
    assert_eq!(fallback_reason(&bad), "invalid CSRF tokens");
    let pairs = [
        ("__wflow__", "true"),
        ("__ajax__", "true"),
        ("order", "902"),
    ];
    let unsigned = send(&test_db, post("/home/menu/reorder/custom/", &pairs, None)).await;
    assert_eq!(fallback_reason(&unsigned), "invalid CSRF tokens");
    let quicksand = open(&test_db, "/home/menu/hide/902/", &[("__quicksand__", "1")]).await;
    assert_eq!(fallback_reason(&quicksand), "Quicksand requests");

    // Without Ajax, the dialog is PHP's page, in the chrome, which needs
    // the caches PHP fills (the parity corpora compare the page itself).
    let page = send(&test_db, post("/home/menu/hide/902/", &[], None)).await;
    assert_eq!(fallback_reason(&page), "profile images PHP must cache");
    assert_eq!(
        items(&test_db).await,
        ["902 divider 1 visible", "903 link 1 visible"]
    );

    // Portals answer the same way, to their global items.
    let answer = ajax(open(&test_db, "/portal/view/1/hide/903/", &[]).await).await;
    let dialog = answer["payload"]["dialog"].as_str().unwrap();
    assert!(dialog.contains("Delete this menu item?"), "{dialog}");
    let answer = ajax(submit(&test_db, "/portal/view/1/hide/903/", &token).await).await;
    assert_eq!(
        answer["payload"]["redirect"],
        "http://phabricator.test/portal/view/1/configure/global/"
    );
    assert_eq!(items(&test_db).await, ["902 divider 1 visible"]);

    test_db.drop_databases().await;
}
