//! Revoking temporary tokens (`/auth/token/revoke/<id|all>/`) and
//! unlinking external accounts (`/auth/unlink/<id>/`) against a test
//! database.
//!
//! Root (1) and Alice (2) are users; each has two sessions. Root has
//! one-time login, password reset and other tokens, live and expired;
//! Root has a BMO account and a password account, Alice a BMO account.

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
use serde_json::{Map, json};
use tower::ServiceExt;

const NOW: i64 = 1_700_000_000;
/// A user's `accountSecret`, which fills its `binary(64)` column.
const ACCOUNT_SECRET: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const DIGEST_KEY_HEX: &str = "00112233445566778899aabbccddeeff";

const ROOT: (&str, &str) = ("PHID-USER-root", "root-token");
const ALICE: (&str, &str) = ("PHID-USER-alice", "alice-token");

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

async fn csrf_token(test_db: &TestDatabase, (phid, token): (&str, &str)) -> String {
    let Outcome::Done(key) = csrf::load_key(test_db.database()).await.unwrap() else {
        panic!("no CSRF key");
    };
    let secret = CsrfSecret::for_session(&Phid::new(phid), ACCOUNT_SECRET, &session_key(token));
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
        .layer(axum::middleware::map_request(modern_style))
        .with_state(state)
        .oneshot(request)
        .await
        .unwrap()
}

fn cookie((_, token): (&str, &str)) -> String {
    format!("phsid={token}; phab_ui=rust")
}

/// Posts a dialog as `who`, with `__form__` and a valid CSRF token.
async fn post(
    test_db: &TestDatabase,
    who: (&str, &str),
    path: &str,
    pairs: &[(&str, &str)],
) -> Response {
    let token = csrf_token(test_db, who).await;
    let mut all = vec![
        ("__form__", "1"),
        ("__dialog__", "1"),
        ("__csrf__", token.as_str()),
    ];
    all.extend_from_slice(pairs);
    post_raw(test_db, who, path, &all).await
}

async fn post_raw(
    test_db: &TestDatabase,
    who: (&str, &str),
    path: &str,
    pairs: &[(&str, &str)],
) -> Response {
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish();
    let request = Request::post(path)
        .header(header::COOKIE, cookie(who))
        .header(header::HOST, "phabricator.test")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap();
    send(test_db, request).await
}

async fn text(response: Response) -> String {
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8_lossy(&body).into_owned()
}

/// Gets a page as `who`: its status and body.
async fn get(test_db: &TestDatabase, who: (&str, &str), path: &str) -> (StatusCode, String) {
    let request = Request::get(path)
        .header(header::COOKIE, cookie(who))
        .header(header::HOST, "phabricator.test")
        .body(Body::empty())
        .unwrap();
    let response = send(test_db, request).await;
    let status = response.status();
    (status, text(response).await)
}

/// The dialog at `path`, which must answer 200.
async fn dialog(test_db: &TestDatabase, who: (&str, &str), path: &str) -> String {
    let (status, body) = get(test_db, who, path).await;
    assert_eq!(status, StatusCode::OK, "{path}: {body}");
    body
}

fn fallback_reason(response: &Response) -> &str {
    assert_eq!(
        response.status(),
        StatusCode::MISDIRECTED_REQUEST,
        "{response:?}"
    );
    response.headers()[FALLBACK_HEADER].to_str().unwrap()
}

fn location(response: &Response) -> &str {
    assert_eq!(response.status(), StatusCode::FOUND, "{response:?}");
    response.headers()[header::LOCATION].to_str().unwrap()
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

async fn setup() -> Option<TestDatabase> {
    let test_db = TestDatabase::create(&[
        "user",
        "policy",
        "spaces",
        "conduit",
        "auth",
        "file",
        "application",
        "project",
    ])
    .await?;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (id, phid, userName, realName, dateCreated, \
               dateModified, conduitCertificate, isSystemAgent, isDisabled, isAdmin, \
               isEmailVerified, isApproved, accountSecret, isEnrolledInMultiFactor, \
               isMailingList) VALUES \
             (1, 'PHID-USER-root', 'root', 'Root', 1, 1, 'c', 0, 0, 1, 1, 1, '{secret}', 0, 0), \
             (2, 'PHID-USER-alice', 'alice', 'Alice', 1, 1, 'c', 0, 0, 0, 1, 1, '{secret}', 0, 0); \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, dateModified) \
             VALUES ('session.digest', '{DIGEST_KEY_HEX}', 1, 1), ('csrf', '6b3379', 1, 1); \
             INSERT INTO `{{ns}}_user`.phabricator_session \
               (userPHID, type, sessionKey, sessionStart, sessionExpires, phid, isPartial) VALUES \
             ('PHID-USER-root', 'web', '{root}', 1699000000, {expires}, 'PHID-SSSN-1', 0), \
             ('PHID-USER-root', 'conduit', 'other', 1699000000, {expires}, 'PHID-SSSN-2', 0), \
             ('PHID-USER-alice', 'web', '{alice}', 1699000000, {expires}, 'PHID-SSSN-3', 0), \
             ('PHID-USER-alice', 'web', 'other2', 1699000000, {expires}, 'PHID-SSSN-4', 0); \
             INSERT INTO `{{ns}}_auth`.auth_temporarytoken (id, tokenResource, tokenType, \
               tokenExpires, tokenCode, userPHID, properties) VALUES \
             (1, 'PHID-USER-root', 'login:onetime', {live}, 'a', NULL, '{{}}'), \
             (2, 'PHID-USER-root', 'login:password', {live}, 'b', NULL, '{{}}'), \
             (3, 'PHID-USER-root', 'login:onetime', {dead}, 'c', NULL, '{{}}'), \
             (4, 'PHID-USER-root', 'mfa:sync', {live}, 'd', NULL, '{{}}'), \
             (5, 'PHID-USER-alice', 'login:onetime', {live}, 'e', NULL, '{{}}'); \
             INSERT INTO `{{ns}}_auth`.auth_providerconfig (id, phid, providerClass, \
               providerType, providerDomain, isEnabled, shouldAllowLogin, \
               shouldAllowRegistration, shouldAllowLink, shouldAllowUnlink, shouldTrustEmails, \
               properties, dateCreated, dateModified, shouldAutoLogin) VALUES \
             (1, 'PHID-AUTH-bmo', 'PhabricatorBMOAuthProvider', 'bmo', 'bugzilla.mozilla.org', \
               1, 1, 1, 1, 1, 0, '{{}}', 1, 1, 0), \
             (2, 'PHID-AUTH-pass', 'PhabricatorPasswordAuthProvider', 'password', 'self', \
               1, 1, 1, 0, 0, 0, '{{}}', 1, 1, 0); \
             INSERT INTO `{{ns}}_user`.user_externalaccount (id, phid, userPHID, accountType, \
               accountDomain, accountSecret, accountID, displayName, dateCreated, dateModified, \
               username, realName, email, emailVerified, accountURI, profileImagePHID, \
               properties, providerConfigPHID) VALUES \
             (1, 'PHID-XUSR-root', 'PHID-USER-root', 'bmo', 'bugzilla.mozilla.org', 's', '11', \
               'Root', 1, 1, 'root', 'Root', 'root@example.com', 1, NULL, NULL, '{{\"a\":1}}', \
               'PHID-AUTH-bmo'), \
             (2, 'PHID-XUSR-rootp', 'PHID-USER-root', 'password', 'self', 's', '12', \
               NULL, 1, 1, NULL, NULL, NULL, 0, NULL, NULL, '[]', 'PHID-AUTH-pass'), \
             (3, 'PHID-XUSR-alice', 'PHID-USER-alice', 'bmo', 'bugzilla.mozilla.org', 's', '13', \
               'Alice', 1, 1, 'alice', 'Alice', 'alice@example.com', 1, NULL, NULL, '[]', \
               'PHID-AUTH-bmo')",
            secret = ACCOUNT_SECRET,
            root = session_key(ROOT.1),
            alice = session_key(ALICE.1),
            expires = NOW + 29 * 86_400,
            live = NOW + 86_400,
            dead = NOW - 10,
        ))
        .await;
    Some(test_db)
}

async fn expiries(test_db: &TestDatabase) -> Vec<String> {
    lines(
        test_db,
        "SELECT CONCAT_WS(' ', id, tokenExpires) AS line FROM `{ns}_auth`.auth_temporarytoken \
         ORDER BY id",
    )
    .await
}

async fn sessions(test_db: &TestDatabase) -> Vec<String> {
    lines(
        test_db,
        "SELECT phid AS line FROM `{ns}_user`.phabricator_session ORDER BY id",
    )
    .await
}

async fn accounts(test_db: &TestDatabase) -> Vec<String> {
    lines(
        test_db,
        "SELECT CONCAT_WS(' ', id, IFNULL(userPHID, '-'), IFNULL(username, '-'), \
           emailVerified, properties, dateModified) AS line \
         FROM `{ns}_user`.user_externalaccount ORDER BY id",
    )
    .await
}

#[tokio::test]
async fn revokes_temporary_tokens_like_php() {
    let _ = tracing_subscriber::fmt().with_test_writer().try_init();
    let Some(test_db) = setup().await else {
        return;
    };
    let panel = "http://phabricator.test/settings/user/root/page/tokens/";
    let live = (NOW + 86_400).to_string();

    // The dialogs: a confirmation, or no matching token.
    let page = dialog(&test_db, ROOT, "/auth/token/revoke/1/").await;
    assert!(page.contains("Revoke Token?"), "{page}");
    for path in [
        "/auth/token/revoke/3/",
        "/auth/token/revoke/4/",
        "/auth/token/revoke/5/",
        "/auth/token/revoke/x/",
    ] {
        let page = dialog(&test_db, ROOT, path).await;
        assert!(page.contains("No Matching Tokens"), "{path}: {page}");
    }
    let page = dialog(&test_db, ROOT, "/auth/token/revoke/all/").await;
    assert!(page.contains("Revoke Tokens?"), "{page}");
    // A form post without `__dialog__` asks again; a bad token is PHP's.
    let token = csrf_token(&test_db, ROOT).await;
    let response = post_raw(
        &test_db,
        ROOT,
        "/auth/token/revoke/1/",
        &[("__form__", "1"), ("__csrf__", &token)],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = post_raw(
        &test_db,
        ROOT,
        "/auth/token/revoke/1/",
        &[("__form__", "1"), ("__dialog__", "1"), ("__csrf__", "nope")],
    )
    .await;
    assert_eq!(fallback_reason(&response), "an invalid CSRF token");
    assert_eq!(expiries(&test_db).await[0], format!("1 {live}"));

    let response = post(&test_db, ROOT, "/auth/token/revoke/1/", &[]).await;
    assert_eq!(location(&response), panel);
    let response = post(&test_db, ROOT, "/auth/token/revoke/all/", &[]).await;
    assert_eq!(location(&response), panel);
    let gone = (NOW - 1).to_string();
    assert_eq!(
        expiries(&test_db).await,
        [
            format!("1 {gone}"),
            format!("2 {gone}"),
            format!("3 {}", NOW - 10),
            format!("4 {live}"),
            format!("5 {live}"),
        ]
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn unlinks_external_accounts_like_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    // Other users' accounts are PHP's policy exception; missing ones 404.
    let response = post(&test_db, ROOT, "/auth/unlink/3/", &[]).await;
    assert_eq!(
        fallback_reason(&response),
        "external accounts of other users"
    );
    let (status, _) = get(&test_db, ROOT, "/auth/unlink/9/").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // Passwords are permanent; Alice's only account is her last one.
    let page = dialog(&test_db, ROOT, "/auth/unlink/2/").await;
    assert!(page.contains("Permanent Account Link"), "{page}");
    assert!(
        page.contains("&#34;Username/Password&#34; accounts"),
        "{page}"
    );
    let page = dialog(&test_db, ALICE, "/auth/unlink/3/").await;
    assert!(page.contains("Last Valid Account"), "{page}");

    // A dialog post deletes the account and ends Root's other sessions.
    let response = post(&test_db, ROOT, "/auth/unlink/1/", &[]).await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/settings/panel/external/"
    );
    let rows = accounts(&test_db).await;
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(
        sessions(&test_db).await,
        ["PHID-SSSN-1", "PHID-SSSN-3", "PHID-SSSN-4"]
    );

    // Any other request, a GET included, unlinks after the high security
    // check, which lets users without factors through.
    test_db
        .execute("UPDATE `{ns}_auth`.auth_providerconfig SET shouldAllowLogin = 0 WHERE id = 1")
        .await;
    let (status, _) = get(&test_db, ALICE, "/auth/unlink/3/").await;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(accounts(&test_db).await[1], format!("3 - - 0 [] {NOW}"));
    assert_eq!(sessions(&test_db).await, ["PHID-SSSN-1", "PHID-SSSN-3"]);
    test_db.drop_databases().await;
}

async fn modern_style(mut request: axum::extract::Request) -> axum::extract::Request {
    request.headers_mut().append(
        axum::http::header::COOKIE,
        axum::http::HeaderValue::from_static("phab_style=modern"),
    );
    request
}
