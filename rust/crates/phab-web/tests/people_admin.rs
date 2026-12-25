//! The administration dialogs of People against a test database: disabling,
//! disapproving, approving, empowering, renaming and the profile form.
//!
//! Root (1) is an administrator; Alice (2) and Carol (3) are users; Dave
//! (4) waits for approval. Root has a second session in high security.

// Few databases, many scenarios: creating schemas is slow.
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
const WEB_SOURCE: &str = r#"{"source":"web","params":[]}"#;

const ROOT: (&str, &str) = ("PHID-USER-root", "root-token");
const ROOT_HISEC: (&str, &str) = ("PHID-USER-root", "hisec-token");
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
    values.insert("security.hmac-key".to_owned(), json!("hmac"));
    config.push_layer("test", values);
    config
}

async fn setup() -> Option<TestDatabase> {
    let test_db = TestDatabase::create(&[
        "user",
        "policy",
        "spaces",
        "conduit",
        "auth",
        "herald",
        "worker",
        "search",
        "file",
        "project",
        "application",
        "metamta",
        "cache",
    ])
    .await?;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (id, phid, userName, realName, dateCreated, \
               dateModified, conduitCertificate, isSystemAgent, isDisabled, isAdmin, \
               isEmailVerified, isApproved, accountSecret, isEnrolledInMultiFactor, \
               isMailingList) VALUES \
             (1, 'PHID-USER-root', 'root', 'Root', 1, 1, 'c', 0, 0, 1, 1, 1, '{secret}', 0, 0), \
             (2, 'PHID-USER-alice', 'alice', 'Alice', 1, 1, 'c', 0, 0, 0, 1, 1, '{secret}', 0, 0), \
             (3, 'PHID-USER-carol', 'carol', 'Carol', 1, 1, 'c', 0, 0, 0, 1, 1, '{secret}', 0, 0), \
             (4, 'PHID-USER-dave', 'dave', 'Dave', 1, 1, 'c', 0, 0, 0, 1, 0, '{secret}', 0, 0); \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, dateModified) \
             VALUES ('session.digest', '{DIGEST_KEY_HEX}', 1, 1), ('csrf', '6b3379', 1, 1); \
             INSERT INTO `{{ns}}_user`.phabricator_session \
               (userPHID, type, sessionKey, sessionStart, sessionExpires, phid, isPartial, \
                highSecurityUntil) VALUES \
             ('PHID-USER-root', 'web', '{root}', 1699000000, {expires}, 'PHID-SSSN-1', 0, NULL), \
             ('PHID-USER-root', 'web', '{hisec}', 1699000000, {expires}, 'PHID-SSSN-2', 0, \
               {hisec_until}), \
             ('PHID-USER-alice', 'web', '{alice}', 1699000000, {expires}, 'PHID-SSSN-3', 0, NULL)",
            secret = ACCOUNT_SECRET,
            root = session_key(ROOT.1),
            hisec = session_key(ROOT_HISEC.1),
            alice = session_key(ALICE.1),
            expires = NOW + 29 * 86_400,
            hisec_until = NOW + 600,
        ))
        .await;
    Some(test_db)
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

/// The transactions of a user: type, values, metadata without the group
/// ID, author and content source.
async fn transactions(test_db: &TestDatabase, user: &str) -> Vec<String> {
    lines(
        test_db,
        &format!(
            "SELECT CONCAT_WS(' ', transactionType, oldValue, newValue, \
               REPLACE(metadata, SUBSTRING(metadata, LOCATE('\"core.groupID\":\"', metadata) + \
               16, 32), 'G'), authorPHID, contentSource) AS line \
             FROM `{{ns}}_user`.user_transaction WHERE objectPHID = '{user}' ORDER BY id"
        ),
    )
    .await
}

/// `isDisabled isAdmin isApproved` of a user.
async fn flags(test_db: &TestDatabase, id: i64) -> String {
    lines(
        test_db,
        &format!(
            "SELECT CONCAT_WS(' ', isDisabled, isAdmin, isApproved) AS line \
             FROM `{{ns}}_user`.user WHERE id = {id}"
        ),
    )
    .await
    .remove(0)
}

async fn disabling(test_db: &TestDatabase) {
    let page = dialog(test_db, ROOT, "/people/disable/2/").await;
    assert!(page.contains("Disable User?"), "{page}");
    assert!(
        page.contains("Disable <strong>alice</strong>? They will"),
        "{page}"
    );
    assert!(page.contains("href=\"/people/manage/2/\""), "{page}");
    let response = post(test_db, ROOT, "/people/disable/2/", &[]).await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/people/manage/2/"
    );
    assert_eq!(flags(test_db, 2).await, "1 0 1");
    assert_eq!(
        transactions(test_db, "PHID-USER-alice").await,
        vec![format!(
            r#"user.disable false true {{"core.groupID":"G"}} PHID-USER-root {WEB_SOURCE}"#
        )]
    );
    let page = dialog(test_db, ROOT, "/people/disable/2/").await;
    assert!(page.contains("Enable <strong>alice</strong>?"), "{page}");
    let response = post(test_db, ROOT, "/people/disable/2/", &[]).await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/people/manage/2/"
    );
    assert_eq!(flags(test_db, 2).await, "0 0 1");

    // Nobody disables themself: a dialog, for posts too.
    let page = dialog(test_db, ROOT, "/people/disable/1/").await;
    assert!(page.contains("Something Stays Your Hand"), "{page}");
    assert!(page.contains(">Curses!</a>"), "{page}");
    let response = post(test_db, ROOT, "/people/disable/1/", &[]).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(flags(test_db, 1).await, "0 1 1");

    // "Can Disable Users" is for administrators; PHP explains the policy.
    let (status, _) = get(test_db, ALICE, "/people/disable/3/").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let response = post(test_db, ALICE, "/people/disable/3/", &[]).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(flags(test_db, 3).await, "0 0 1");
    // Without a valid CSRF token, nothing is written.
    let response = post_raw(
        test_db,
        ROOT,
        "/people/disable/3/",
        &[("__form__", "1"), ("__csrf__", "nope")],
    )
    .await;
    assert_eq!(fallback_reason(&response), "invalid CSRF tokens");
    // Posts which aren't form posts show the dialog, as PHP does.
    let response = post_raw(test_db, ROOT, "/people/disable/3/", &[("x", "1")]).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(text(response).await.contains("Disable User?"));
    assert_eq!(flags(test_db, 3).await, "0 0 1");
    let (status, _) = get(test_db, ROOT, "/people/disable/99/").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

async fn approvals(test_db: &TestDatabase) {
    let page = dialog(test_db, ALICE, "/people/disapprove/4/").await;
    assert!(page.contains("No Permission"), "{page}");
    assert!(page.contains("Only administrators can disapprove users."));
    let response = post(test_db, ALICE, "/people/disapprove/4/", &[]).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = dialog(test_db, ROOT, "/people/disapprove/3/").await;
    assert!(page.contains("Already Approved"), "{page}");
    let page = dialog(test_db, ROOT, "/people/disapprove/4/").await;
    assert!(page.contains("Disable <strong>dave</strong>?"), "{page}");
    assert!(page.contains("href=\"/people/query/approval/\""), "{page}");

    // Approving: for administrators; the post mails the user.
    let (status, _) = get(test_db, ALICE, "/people/approve/4/").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let page = dialog(test_db, ROOT, "/people/approve/4/via/profile/").await;
    assert!(page.contains("Confirm Approval"), "{page}");
    assert!(page.contains("Allow <strong>dave</strong> to access this server?"));
    assert!(page.contains("href=\"/people/manage/4/\""), "{page}");
    let page = dialog(test_db, ROOT, "/people/approve/4/").await;
    assert!(page.contains("href=\"/people/query/approval/\""), "{page}");
    let page = dialog(test_db, ROOT, "/people/approve/3/").await;
    assert!(page.contains("Already Approved"), "{page}");

    // Disapproving disables, as the omnipotent user acting as Root.
    let response = post(test_db, ROOT, "/people/disapprove/4/", &[]).await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/people/query/approval/"
    );
    assert_eq!(flags(test_db, 4).await, "1 0 0");
    assert_eq!(
        transactions(test_db, "PHID-USER-dave").await,
        vec![format!(
            r#"user.disable false true {{"core.groupID":"G"}} PHID-USER-root {WEB_SOURCE}"#
        )]
    );
}

/// The mail rows: parameters and recipients.
async fn mails(test_db: &TestDatabase) -> Vec<String> {
    lines(
        test_db,
        "SELECT CONCAT_WS(' ', m.parameters, m.status, \
           (SELECT GROUP_CONCAT(e.dst ORDER BY e.seq) FROM `{ns}_metamta`.edge e \
            WHERE e.src = m.phid AND e.type = 57)) AS line \
         FROM `{ns}_metamta`.metamta_mail m ORDER BY m.id",
    )
    .await
}

async fn approving(test_db: &TestDatabase) {
    test_db
        .execute("UPDATE `{ns}_user`.user SET isApproved = 0, isDisabled = 0 WHERE id = 4")
        .await;
    let response = post(test_db, ROOT, "/people/approve/4/via/profile/", &[]).await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/people/manage/4/"
    );
    assert_eq!(flags(test_db, 4).await, "0 0 1");
    assert_eq!(
        transactions(test_db, "PHID-USER-dave")
            .await
            .last()
            .unwrap(),
        "user.approve false true {\"core.groupID\":\"G\"} PHID-USER-root {\"source\":\"web\",\"params\":[]}"
    );
    assert_eq!(
        mails(test_db).await.last().unwrap(),
        "{\"sensitive\":true,\"mustEncrypt\":false,\"to\":[\"PHID-USER-dave\"],\"cc\":[\"PHID-USER-root\"],\"subject\":\"[Phabricator] Phabricator Account \\\"dave\\\" Approved\",\"force\":true,\"body\":\"Your Phabricator account (dave) has been approved by root. You can login here:\\n\\n  http:\\/\\/phabricator.test\\/\\n\\n\"} queued PHID-USER-dave,PHID-USER-root"
    );
}

async fn empowering(test_db: &TestDatabase) {
    // `Aphront403Response`, before any write.
    let (status, _) = get(test_db, ALICE, "/people/empower/3/").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let response = post(test_db, ALICE, "/people/empower/3/", &[]).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let page = dialog(test_db, ROOT, "/people/empower/3/").await;
    assert!(page.contains("Make Administrator?"), "{page}");
    assert!(page.contains("Empower <strong>carol</strong> as an administrator?"));

    // A session in high security signs the edit: PHP's.
    let response = post(test_db, ROOT_HISEC, "/people/empower/3/", &[]).await;
    assert_eq!(fallback_reason(&response), "edits signed with MFA");
    let response = post(test_db, ROOT, "/people/empower/3/", &[]).await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/people/manage/3/"
    );
    assert_eq!(flags(test_db, 3).await, "0 1 1");
    assert_eq!(
        transactions(test_db, "PHID-USER-carol").await,
        vec![format!(
            r#"user.admin false true {{"core.groupID":"G"}} PHID-USER-root {WEB_SOURCE}"#
        )]
    );
    let page = dialog(test_db, ROOT, "/people/empower/3/").await;
    assert!(page.contains("Remove as Administrator?"), "{page}");

    // Nobody changes their own status: the dialog shows the error.
    let response = post(test_db, ROOT, "/people/empower/1/", &[]).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(
        page.contains("After a time, your efforts fail. You can not adjust your own status"),
        "{page}"
    );
    assert_eq!(flags(test_db, 1).await, "0 1 1");

    // With a factor, PHP prompts for it.
    test_db
        .execute(
            "INSERT INTO `{ns}_auth`.auth_factorprovider (phid, providerFactorKey, status, \
               properties, dateCreated, dateModified, name) VALUES \
             ('PHID-FPRV-on', 'totp', 'active', '{}', 1, 1, ''); \
             INSERT INTO `{ns}_auth`.auth_factorconfig (phid, userPHID, factorName, \
               factorSecret, properties, dateCreated, dateModified, factorProviderPHID) VALUES \
             ('PHID-AFTR-1', 'PHID-USER-root', '', '', '{}', 1, 1, 'PHID-FPRV-on')",
        )
        .await;
    let response = post(test_db, ROOT, "/people/empower/3/", &[]).await;
    assert_eq!(fallback_reason(&response), "a multi-factor prompt");
    assert_eq!(flags(test_db, 3).await, "0 1 1");
}

async fn renaming(test_db: &TestDatabase) {
    let page = dialog(test_db, ALICE, "/people/rename/3/").await;
    assert!(
        page.contains("You can not change usernames because you are not an administrator."),
        "{page}"
    );
    assert!(page.contains(">Okay</a>"), "{page}");
    assert!(!page.contains("name=\"username\""), "{page}");

    let page = dialog(test_db, ROOT, "/people/rename/3/").await;
    assert!(page.contains("<dd>carol</dd>"), "{page}");
    assert!(
        page.contains("<input type=\"text\" name=\"username\" value=\"carol\">"),
        "{page}"
    );
    let response = post(test_db, ROOT, "/people/rename/3/", &[("username", "bad.")]).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(page.contains("can not end with a period"), "{page}");
    assert!(page.contains("value=\"bad.\""), "{page}");
    let response = post(test_db, ROOT, "/people/rename/3/", &[("username", "ALICE")]).await;
    let page = text(response).await;
    assert!(
        page.contains("Another user already has the username &#34;ALICE&#34;."),
        "{page}"
    );
    let response = post(test_db, ROOT, "/people/rename/3/", &[]).await;
    assert!(text(response).await.contains("New username is required."));
    // The same name: PHP's unhandled exception, which only the
    // Phabricator style draws (`tests/styles.rs`).
    let response = post(test_db, ROOT, "/people/rename/3/", &[("username", "carol")]).await;
    assert_eq!(fallback_reason(&response), "PHP's unhandled exceptions");
    // Renames try MFA: Root's factor (from `empowering()`) is a prompt.
    let response = post(
        test_db,
        ROOT,
        "/people/rename/3/",
        &[("username", "caroline")],
    )
    .await;
    assert_eq!(fallback_reason(&response), "a multi-factor prompt");
    test_db
        .execute("DELETE FROM `{ns}_auth`.auth_factorconfig")
        .await;
    let response = post(
        test_db,
        ROOT,
        "/people/rename/3/",
        &[("username", "caroline")],
    )
    .await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/people/manage/3/"
    );
    assert_eq!(
        transactions(test_db, "PHID-USER-carol")
            .await
            .last()
            .unwrap(),
        "user.rename \"carol\" \"caroline\" {\"core.groupID\":\"G\"} PHID-USER-root {\"source\":\"web\",\"params\":[]}"
    );
    assert_eq!(
        mails(test_db).await.last().unwrap(),
        "{\"sensitive\":true,\"mustEncrypt\":false,\"subject\":\"[Phabricator] Username Changed\",\"body\":\"root (Root) has changed your Phabricator username.\\n\\n  Old Username: carol\\n  New Username: caroline\\n\",\"to\":[\"PHID-USER-carol\"],\"force\":true} queued PHID-USER-carol"
    );
    let tokens = lines(
        test_db,
        "SELECT GROUP_CONCAT(token ORDER BY token) AS line FROM `{ns}_user`.user_nametoken \
         WHERE userID = 3",
    )
    .await;
    assert_eq!(tokens, ["carol,caroline"]);
    let response = post(test_db, ALICE, "/people/rename/3/", &[("username", "x")]).await;
    assert_eq!(response.status(), StatusCode::OK);
}

async fn welcoming(test_db: &TestDatabase) {
    let page = dialog(test_db, ALICE, "/people/welcome/3/").await;
    assert!(page.contains("Not an Administrator"), "{page}");
    let (status, _) = get(test_db, ROOT, "/people/welcome/99/").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    test_db
        .execute(
            "INSERT INTO `{ns}_user`.user_email (userPHID, address, isVerified, isPrimary, \
               verificationCode, dateCreated, dateModified, phid) VALUES \
             ('PHID-USER-carol', 'carol@example.com', 1, 1, 'vcode', 1, 1, 'PHID-EADR-1')",
        )
        .await;
    // The form in the modern style: PHP's texts and the message field.
    let page = dialog(test_db, ROOT, "/people/welcome/3/").await;
    assert!(
        page.contains("<h1 id=\"dialog-title\">Send Welcome Email</h1>"),
        "{page}"
    );
    assert!(
        page.contains("This workflow will send this user (&#34;"),
        "{page}"
    );
    assert!(
        page.contains("name=\"message\" rows=\"6\"></textarea>"),
        "{page}"
    );
    assert!(
        page.contains("<button type=\"submit\">Send Email</button>"),
        "{page}"
    );
    let response = post(test_db, ROOT, "/people/welcome/3/", &[("message", "")]).await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/people/manage/3/"
    );
    let token = lines(
        test_db,
        "SELECT CONCAT_WS(' ', tokenResource, tokenType, tokenExpires, tokenCode, properties) \
         AS line FROM `{ns}_auth`.auth_temporarytoken",
    )
    .await;
    let mail = mails(test_db).await.pop().unwrap();
    let key = mail
        .split("login\\/once\\/welcome\\/3\\/")
        .nth(1)
        .unwrap()
        .split("\\/")
        .next()
        .unwrap()
        .to_owned();
    assert_eq!(key.len(), 32, "{mail}");
    let code =
        hash::weak_digest(format!("{key}:{ACCOUNT_SECRET}:vcode").as_bytes(), b"hmac").unwrap();
    assert_eq!(
        token,
        [format!(
            "PHID-USER-carol login:onetime {} {code} {{\"force-full-session\":false}}",
            NOW + 86_400
        )]
    );
    let expected = format!(
        "{{\"sensitive\":true,\"mustEncrypt\":false,\"subject\":\"[Phabricator] Welcome to \
         Phabricator\",\"body\":\"Welcome to Phabricator!\\n\\nroot (Root) has created an account \
         for you.\\n\\n    Username: caroline\\n\\nTo log in to your account for the first time, \
         follow this link:\\n\\n  \
         http:\\/\\/phabricator.test\\/login\\/once\\/welcome\\/3\\/{key}\\/1\\/\\n\\nAfter you \
         set up your account, you can log in again in the future by going here:\\n\\n  \
         http:\\/\\/phabricator.test\\/\\n\\nLove,\\nPhabricator\",\"to\":[\"PHID-USER-carol\"],\
         \"force\":true}} queued PHID-USER-carol"
    );
    assert_eq!(mail, expected);
    // A custom message, its remarkup rendered as text, before the link.
    let response = post(
        test_db,
        ROOT,
        "/people/welcome/3/",
        &[("message", "Hi **there**, see [[ /x | the docs ]].")],
    )
    .await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/people/manage/3/"
    );
    let mail = mails(test_db).await.pop().unwrap();
    assert_ne!(mail, expected);
    assert!(mail.contains("Hi **there**, see the docs"), "{mail}");
    assert!(!mail.contains("[["), "{mail}");
}

/// Posts as `JX.Workflow` does, as `who`: `pairs` with the workflow's
/// parameters, the CSRF token in `X-Phabricator-Csrf`.
async fn workflow(
    test_db: &TestDatabase,
    who: (&str, &str),
    path: &str,
    pairs: &[(&str, &str)],
) -> Response {
    let token = csrf_token(test_db, who).await;
    let mut all = vec![
        ("__wflow__", "true"),
        ("__ajax__", "true"),
        ("__metablock__", "1"),
    ];
    all.extend_from_slice(pairs);
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(&all)
        .finish();
    let request = Request::post(path)
        .header(header::COOKIE, cookie(who))
        .header(header::HOST, "phabricator.test")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header("X-Phabricator-Csrf", token)
        .body(Body::from(body))
        .unwrap();
    send(test_db, request).await
}

/// The payload of PHP's JSON answer to a workflow request.
async fn payload(response: Response) -> serde_json::Value {
    assert_eq!(response.status(), StatusCode::OK, "{response:?}");
    let body = text(response).await;
    let json = body.strip_prefix("for (;;);").expect("PHP's JSON prefix");
    serde_json::from_str::<serde_json::Value>(json).unwrap()["payload"].clone()
}

/// The dialog of a workflow answer.
async fn workflow_dialog(
    test_db: &TestDatabase,
    who: (&str, &str),
    path: &str,
    pairs: &[(&str, &str)],
) -> String {
    let payload = payload(workflow(test_db, who, path, pairs).await).await;
    payload["dialog"].as_str().expect("a dialog").to_owned()
}

/// The dialogs of the "Manage" page's workflow links, and their posts.
async fn workflows(test_db: &TestDatabase) {
    const SUBMIT: &[(&str, &str)] = &[("__form__", "1"), ("__dialog__", "1")];
    // Opening a dialog writes nothing and answers PHP's JSON.
    let before = flags(test_db, 3).await;
    let dialog = workflow_dialog(test_db, ROOT, "/people/disable/3/", &[]).await;
    assert!(
        dialog.contains("aphront-dialog-view-standalone"),
        "{dialog}"
    );
    assert!(
        dialog.contains("Disable <strong>caroline</strong>?"),
        "{dialog}"
    );
    assert_eq!(flags(test_db, 3).await, before);
    // Its form's post writes, then redirects.
    let answer = payload(workflow(test_db, ROOT, "/people/disable/3/", SUBMIT).await).await;
    assert_eq!(
        answer,
        json!({"redirect": "http://phabricator.test/people/manage/3/", "close": null})
    );
    assert!(flags(test_db, 3).await.starts_with('1'));
    // A post without a form shows the dialog, here the enable one.
    let dialog = workflow_dialog(test_db, ROOT, "/people/disable/3/", &[]).await;
    assert!(
        dialog.contains("Enable <strong>caroline</strong>?"),
        "{dialog}"
    );
    payload(workflow(test_db, ROOT, "/people/disable/3/", SUBMIT).await).await;
    assert_eq!(flags(test_db, 3).await, before);
    // Validation errors in the dialog.
    let dialog = workflow_dialog(test_db, ROOT, "/people/empower/1/", SUBMIT).await;
    assert!(dialog.contains("phui-info-severity-error"), "{dialog}");
    // The rename form, and the deletion dialog's command.
    let dialog = workflow_dialog(test_db, ROOT, "/people/rename/3/", &[]).await;
    assert!(dialog.contains("Old Username"), "{dialog}");
    assert!(dialog.contains(r#"name="username""#), "{dialog}");
    let dialog = workflow_dialog(test_db, ROOT, "/people/delete/3/", &[]).await;
    assert!(dialog.contains("aphront-dialog-view-command"), "{dialog}");
    // PHP's errors (a 403, a 404) and invalid tokens go to PHP.
    let response = workflow(test_db, ALICE, "/people/empower/3/", &[]).await;
    assert!(fallback_reason(&response).contains("error"));
    let response = workflow(test_db, ROOT, "/people/disable/99/", &[]).await;
    assert!(fallback_reason(&response).contains("error"));
    let response = workflow(
        test_db,
        ROOT,
        "/people/disable/3/",
        &[("__form__", "1"), ("__csrf__", "nope")],
    )
    .await;
    assert!(fallback_reason(&response).contains("CSRF"));
    assert_eq!(flags(test_db, 3).await, before);
}

async fn deleting(test_db: &TestDatabase) {
    let (status, _) = get(test_db, ALICE, "/people/delete/3/").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let page = dialog(test_db, ROOT, "/people/delete/3/").await;
    assert!(
        page.contains("<tt>phabricator/ $ ./bin/remove destroy @carol"),
        "{page}"
    );
    assert!(page.contains(">Close</a>"), "{page}");
    let (status, _) = get(test_db, ROOT, "/people/delete/99/").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

async fn profiles(test_db: &TestDatabase) {
    let page = dialog(test_db, ALICE, "/people/editprofile/2/").await;
    assert!(page.contains("Edit Profile: alice (Alice)"), "{page}");
    assert!(
        page.contains("<input type=\"text\" name=\"user:realname\" value=\"Alice\">"),
        "{page}"
    );
    assert!(
        page.contains("<option value=\"person\" selected>User</option>"),
        "{page}"
    );
    let (status, _) = get(test_db, ROOT, "/people/editprofile/2/").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let response = post(test_db, ALICE, "/people/editprofile/2/", &[]).await;
    assert_eq!(
        fallback_reason(&response),
        "profile posts without every field"
    );
    let fields = |title: &'static str, blurb: &'static str| {
        [
            ("user:realname", "Alice Liddell"),
            ("user:title", title),
            ("user:icon", "person"),
            ("user:blurb", blurb),
        ]
    };
    let response = post(
        test_db,
        ALICE,
        "/people/editprofile/2/",
        &fields("", "See D1."),
    )
    .await;
    assert_eq!(
        fallback_reason(&response),
        // Without Differential's planner of mentions, which the server
        // registers.
        "texts with references"
    );
    // Real name and title change; the icon and the blurb don't. The profile
    // row is created, the name tokens follow the new name.
    let response = post(
        test_db,
        ALICE,
        "/people/editprofile/2/",
        &fields("Tester", ""),
    )
    .await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/people/manage/2/"
    );
    let rows = transactions(test_db, "PHID-USER-alice").await;
    assert_eq!(
        rows[rows.len() - 2..],
        [
            format!(
                "core:customfield \"Alice\" \"Alice Liddell\" \
                 {{\"customfield:key\":\"user:realname\",\"core.groupID\":\"G\"}} \
                 PHID-USER-alice {WEB_SOURCE}"
            ),
            format!(
                "core:customfield \"\" \"Tester\" \
                 {{\"customfield:key\":\"user:title\",\"core.groupID\":\"G\"}} \
                 PHID-USER-alice {WEB_SOURCE}"
            ),
        ]
    );
    let profile = lines(
        test_db,
        "SELECT CONCAT_WS(' ', title, icon, dateCreated, dateModified) AS line \
         FROM `{ns}_user`.user_profile WHERE userPHID = 'PHID-USER-alice'",
    )
    .await;
    assert_eq!(profile, [format!("Tester person {NOW} {NOW}")]);
    let tokens = lines(
        test_db,
        "SELECT GROUP_CONCAT(token ORDER BY token) AS line FROM `{ns}_user`.user_nametoken \
         WHERE userID = 2",
    )
    .await;
    assert_eq!(tokens, ["alice,liddell"]);
    // Nothing changes: the profile is saved anyway, without transactions.
    let count = rows.len();
    let response = post(
        test_db,
        ALICE,
        "/people/editprofile/2/",
        &fields("Tester", ""),
    )
    .await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/people/manage/2/"
    );
    assert_eq!(transactions(test_db, "PHID-USER-alice").await.len(), count);
    // A browser's line breaks, which `getStr()` normalizes: the title
    // changes, to the same text as PHP's.
    let response = post(
        test_db,
        ALICE,
        "/people/editprofile/2/",
        &fields("Tester\r\nof\rthings", ""),
    )
    .await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/people/manage/2/"
    );
    let profile = lines(
        test_db,
        "SELECT REPLACE(title, '\\n', '|') AS line \
         FROM `{ns}_user`.user_profile WHERE userPHID = 'PHID-USER-alice'",
    )
    .await;
    assert_eq!(profile, ["Tester|of|things"]);
    let (status, _) = get(test_db, ALICE, "/people/editprofile/99/").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

async fn pictures(test_db: &TestDatabase) {
    const VOID: &str = "PHID-VOID-00000000000000000000";
    test_db
        .execute(
            "UPDATE `{ns}_user`.user SET profileImagePHID = 'PHID-FILE-old' WHERE id = 2; \
             DELETE FROM `{ns}_worker`.worker_activetask",
        )
        .await;
    let response = post(
        test_db,
        ALICE,
        "/people/picture/2/",
        &[("phid", "PHID-FILE-x")],
    )
    .await;
    // A file which doesn't exist: PHP's unhandled exception.
    assert_eq!(fallback_reason(&response), "PHP's unhandled exceptions");
    // Another user's picture: PHP's policy exception.
    let response = post(test_db, ROOT, "/people/picture/2/", &[("phid", VOID)]).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let page = text(response).await;
    assert!(
        page.contains("<h1>You Shall Not Pass: alice</h1>"),
        "{page}"
    );
    let response = post_raw(test_db, ALICE, "/people/picture/2/", &[("phid", VOID)]).await;
    assert_eq!(fallback_reason(&response), "the profile picture form");
    // The form is drawn in the Phabricator style only.
    let request = Request::get("/people/picture/2/")
        .header(header::COOKIE, cookie(ALICE))
        .body(Body::empty())
        .unwrap();
    let response = send(test_db, request).await;
    assert_eq!(fallback_reason(&response), "the profile picture form");
    let response = post(test_db, ALICE, "/people/picture/2/", &[("phid", VOID)]).await;
    assert_eq!(location(&response), "http://phabricator.test/p/alice/");
    assert_eq!(
        lines(
            test_db,
            "SELECT CONCAT(IFNULL(profileImagePHID, 'NULL'), ' ', dateModified > 1) AS line \
             FROM `{ns}_user`.user WHERE id = 2"
        )
        .await,
        ["NULL 1"]
    );
    assert_eq!(
        lines(
            test_db,
            "SELECT GROUP_CONCAT(token ORDER BY token) AS line FROM `{ns}_user`.user_nametoken \
             WHERE userID = 2"
        )
        .await,
        ["alice,liddell"]
    );
    assert_eq!(
        lines(
            test_db,
            "SELECT taskClass AS line FROM `{ns}_worker`.worker_activetask"
        )
        .await,
        ["PhabricatorSearchWorker"]
    );
    let response = post(test_db, ALICE, "/people/picture/99/", &[("phid", VOID)]).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn people_admin_dialogs() {
    let Some(test_db) = setup().await else {
        return;
    };
    disabling(&test_db).await;
    approvals(&test_db).await;
    approving(&test_db).await;
    empowering(&test_db).await;
    renaming(&test_db).await;
    deleting(&test_db).await;
    workflows(&test_db).await;
    welcoming(&test_db).await;
    profiles(&test_db).await;
    pictures(&test_db).await;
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
