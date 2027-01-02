//! Logged-out visitors of a public install (`policy.allow-public`).
//!
//! Files F1 to F4 have the view policies "public", "users", a project's and
//! "no-one". A visitor gets from Rust only what PHP shows them: the public
//! objects (`styles.rs` draws F1 for them, with the caches the page needs);
//! everything else, and every page PHP draws only for users, goes to PHP
//! (a `421`, without a cookie), which shows its login page.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use phab_core::{Config, hash};
use phab_db::Database;
use phab_db::testing::TestDatabase;
use phab_web::{FALLBACK_HEADER, WebState};
use serde_json::json;
use tower::ServiceExt;

const NOW: i64 = 1_700_000_000;
const DIGEST_KEY_HEX: &str = "00112233445566778899aabbccddeeff";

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

/// Alice (session `alice-token`), member of project `PHID-PROJ-team`, and
/// the four files.
async fn setup() -> Option<TestDatabase> {
    let test_db = TestDatabase::create(&[
        "flag",
        "application",
        "cache",
        "calendar",
        "dashboard",
        "conduit",
        "audit",
        "worker",
        "config",
        "system",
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
        "herald",
        "draft",
    ])
    .await?;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (phid, userName, realName, dateCreated, dateModified, \
               conduitCertificate, isSystemAgent, isDisabled, isAdmin, isEmailVerified, isApproved, \
               accountSecret, isEnrolledInMultiFactor, isMailingList) VALUES \
             ('PHID-USER-alice', 'alice', 'Alice', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0); \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, dateModified) \
             VALUES ('session.digest', '{DIGEST_KEY_HEX}', 1, 1), ('csrf', '6b3379', 1, 1), \
               ('csrf.alternate', '7c4480', 1, 1); \
             INSERT INTO `{{ns}}_user`.phabricator_session \
               (userPHID, type, sessionKey, sessionStart, sessionExpires, phid, isPartial) VALUES \
             ('PHID-USER-alice', 'web', '{alice}', 1, {expires}, 'PHID-SSSN-1', 0); \
             INSERT INTO `{{ns}}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, \
               mailKey, isMembershipLocked, profileImagePHID, projectPath, projectDepth, \
               projectPathKey, hasWorkboard, hasMilestones, hasSubprojects, spacePHID, \
               properties, subtype) VALUES \
             (1, 'team', 'PHID-PROJ-team', 'PHID-USER-alice', 1, 1, 0, 'users', 'users', \
               'users', 'project', 'blue', 'k', 0, NULL, 'team', 0, 'aaaa', 0, 0, 0, NULL, \
               '{{}}', 'default'); \
             INSERT INTO `{{ns}}_project`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-PROJ-team', 60, 'PHID-USER-alice', 1, 0); \
             INSERT INTO `{{ns}}_file`.file_storageblob (id, data, dateCreated, dateModified) \
             VALUES (1, 'hello', 1, 1); \
             INSERT INTO `{{ns}}_file`.file (id, phid, name, mimeType, byteSize, storageEngine, \
               storageFormat, storageHandle, dateCreated, dateModified, authorPHID, secretKey, \
               metadata, mailKey, viewPolicy, isPartial, isDeleted, ttl, isExplicitUpload) VALUES \
             (1, 'PHID-FILE-1', 'public.txt', 'text/plain', 5, 'blob', 'raw', '1', 1, 1, \
               'PHID-USER-alice', 'key1xxxxxxxxxxxxxxxx', '{{}}', 'k', 'public', 0, 0, NULL, 1), \
             (2, 'PHID-FILE-2', 'users.txt', 'text/plain', 5, 'blob', 'raw', '1', 1, 1, \
               'PHID-USER-alice', 'key2xxxxxxxxxxxxxxxx', '{{}}', 'k', 'users', 0, 0, NULL, 1), \
             (3, 'PHID-FILE-3', 'team.txt', 'text/plain', 5, 'blob', 'raw', '1', 1, 1, \
               'PHID-USER-alice', 'key3xxxxxxxxxxxxxxxx', '{{}}', 'k', 'PHID-PROJ-team', 0, 0, \
               NULL, 1), \
             (4, 'PHID-FILE-4', 'nobody.txt', 'text/plain', 5, 'blob', 'raw', '1', 1, 1, \
               'PHID-USER-alice', 'key4xxxxxxxxxxxxxxxx', '{{}}', 'k', 'no-one', 0, 0, NULL, 1)",
            alice = session_key("alice-token"),
            expires = NOW + 29 * 86_400,
        ))
        .await;
    Some(test_db)
}

fn config(allow_public: bool) -> Config {
    let mut config = Config::default();
    if let serde_json::Value::Object(map) = json!({
        "phabricator.base-uri": "http://phab.test/",
        "policy.allow-public": allow_public,
    }) {
        config.push_layer("test", map);
    }
    config
}

async fn send(
    test_db: &TestDatabase,
    allow_public: bool,
    method: Method,
    path: &str,
    cookie: Option<&str>,
) -> Response {
    let config = config(allow_public);
    let state = Arc::new(State {
        database: test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        config,
    });
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "phab.test");
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    phab_web::router::<State>()
        .layer(axum::Extension(Arc::clone(&state)))
        .with_state(state)
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

async fn get(test_db: &TestDatabase, path: &str, cookie: Option<&str>) -> Response {
    send(test_db, true, Method::GET, path, cookie).await
}

fn fallback_reason(response: &Response) -> Option<&str> {
    (response.status() == StatusCode::MISDIRECTED_REQUEST)
        .then(|| response.headers()[FALLBACK_HEADER].to_str().unwrap())
}

fn set_cookies(response: &Response) -> Vec<String> {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|value| value.to_str().unwrap().to_owned())
        .collect()
}

/// "users", a project's and "no-one": PHP's login page, with PHP's cookie.
async fn restricted_objects(test_db: &TestDatabase) {
    for path in ["/F2", "/F3", "/F4"] {
        let response = get(test_db, path, None).await;
        assert_eq!(fallback_reason(&response), Some("logged out"), "{path}");
        assert!(set_cookies(&response).is_empty(), "{path}");
    }
    // A file which doesn't exist is PHP's 404 (`wip/logged-out-7`), which
    // needs the favicon PHP caches once: PHP's here, without a cookie.
    let response = get(test_db, "/F5", None).await;
    assert_eq!(
        fallback_reason(&response),
        Some("a favicon template PHP creates")
    );
    assert!(set_cookies(&response).is_empty(), "/F5");
}

/// The pages PHP draws only for users, and the other ways a visitor goes
/// to PHP.
async fn other_pages_are_php(test_db: &TestDatabase) {
    for path in [
        "/people/",
        "/settings/",
        "/notification/",
        "/flag/",
        "/conduit/",
        "/file/",
        "/herald/",
        "/project/",
        "/project/view/1/",
        "/differential/query/active/",
        "/differential/?authors=alice",
        "/P1",
        "/T1",
        "/D1/new/",
        "/F1?download=true",
    ] {
        let response = get(test_db, path, None).await;
        assert!(
            response.status() == StatusCode::MISDIRECTED_REQUEST
                || response.status() == StatusCode::NOT_FOUND
                || response.status() == StatusCode::METHOD_NOT_ALLOWED,
            "{path}: {}",
            response.status()
        );
        assert!(set_cookies(&response).is_empty(), "{path}");
    }
    // Forms: PHP checks the anonymous CSRF token.
    let response = send(test_db, true, Method::POST, "/F1", None).await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    // The modern style is drawn for users only.
    let response = get(test_db, "/F1", Some("phab_style=modern")).await;
    assert_eq!(fallback_reason(&response), Some("logged out"));
    // An install which isn't public shows the login page everywhere.
    for path in ["/", "/F1", "/feed/", "/p/alice/"] {
        let response = send(test_db, false, Method::GET, path, None).await;
        assert_eq!(fallback_reason(&response), Some("logged out"), "{path}");
        assert!(set_cookies(&response).is_empty(), "{path}");
    }
}

/// What the pages of a public install ask as a visitor's browser does
/// (typeaheads, policy dialogs as workflow requests, fulltext searches):
/// Rust's, with the visitor as viewer; PHP's on a private install.
#[expect(
    clippy::too_many_lines,
    reason = "one request per kind, on both installs"
)]
async fn search_requests_of_visitors(test_db: &TestDatabase) {
    let path = "/typeahead/class/PhabricatorPeopleDatasource/?q=al&raw=al&__ajax__=true";
    let response = get(test_db, path, None).await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{:?}",
        response.headers()
    );
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    assert!(body.contains("PHID-USER-alice"), "{body}");
    let response = send(test_db, false, Method::GET, path, None).await;
    assert_eq!(fallback_reason(&response), Some("logged out"));
    // The build plan typeahead too: PHP's login page on a private install.
    let response = send(
        test_db,
        false,
        Method::GET,
        "/typeahead/class/HarbormasterBuildPlanDatasource/?__ajax__=true",
        None,
    )
    .await;
    assert_eq!(fallback_reason(&response), Some("logged out"));
    // The policy dialog of a file the visitor can't see: PHP's policy
    // exception, the "Login Required" dialog for a visitor with a session
    // (`wip/logged-out-7`), PHP's without one.
    let response = send(
        test_db,
        true,
        Method::POST,
        "/policy/explain/PHID-FILE-2/view/?__wflow__=true&__ajax__=true",
        None,
    )
    .await;
    assert_ne!(response.status(), StatusCode::OK);
    let response = post_form(
        test_db,
        true,
        "/policy/explain/PHID-FILE-2/view/",
        (
            Some("phsid=A/visitortoken"),
            "__wflow__=true&__ajax__=true&__metablock__=1",
        ),
        &[],
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{:?}",
        response.headers().get(FALLBACK_HEADER)
    );
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    assert!(body.contains("Login Required"), "{body}");
    assert!(!body.contains("users.txt"), "{body}");
    // A file "no one" may see, attached to a public project: the visitor
    // sees it through the project, as `PhabricatorFileQuery` lets them, and
    // gets its policy dialog (`wip/logged-out-7`).
    test_db
        .execute(
            "INSERT INTO `{ns}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, \
               mailKey, isMembershipLocked, profileImagePHID, projectPath, projectDepth, \
               projectPathKey, hasWorkboard, hasMilestones, hasSubprojects, spacePHID, \
               properties, subtype) VALUES \
             (2, 'open', 'PHID-PROJ-open', 'PHID-USER-alice', 1, 1, 0, 'public', 'users', \
               'users', 'project', 'blue', 'k', 0, NULL, 'open', 0, 'bbbb', 0, 0, 0, NULL, \
               '{}', 'default'); \
             INSERT INTO `{ns}_file`.file_attachment (objectPHID, filePHID, attacherPHID, \
               attachmentMode, dateCreated, dateModified) VALUES \
             ('PHID-PROJ-open', 'PHID-FILE-4', NULL, 'attach', 1, 1)",
        )
        .await;
    let response = post_form(
        test_db,
        true,
        "/policy/explain/PHID-FILE-4/view/",
        (
            Some("phsid=A/visitortoken"),
            "__wflow__=true&__ajax__=true&__metablock__=1",
        ),
        &[],
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{:?}",
        response.headers().get(FALLBACK_HEADER)
    );
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    assert!(
        body.contains("Files attached to objects are visible"),
        "{body}"
    );
    assert!(body.contains("F4"), "{body}");
    assert!(!body.contains("Login Required"), "{body}");
    let response = send(
        test_db,
        false,
        Method::POST,
        "/policy/explain/PHID-FILE-1/view/?__wflow__=true&__ajax__=true",
        None,
    )
    .await;
    assert_eq!(fallback_reason(&response), Some("logged out"));
}

#[tokio::test]
async fn logged_out_visitors() {
    let Some(test_db) = setup().await else {
        return;
    };
    restricted_objects(&test_db).await;
    other_pages_are_php(&test_db).await;
    search_requests_of_visitors(&test_db).await;
    test_db.drop_databases().await;
}

/// A visitor's post of `body`, with the session cookie `cookie` and the
/// headers `headers`.
async fn post_form(
    test_db: &TestDatabase,
    allow_public: bool,
    path: &str,
    (cookie, body): (Option<&str>, &str),
    headers: &[(&str, &str)],
) -> Response {
    let config = config(allow_public);
    let state = Arc::new(State {
        database: test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        config,
    });
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, "phab.test")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    phab_web::router::<State>()
        .layer(axum::Extension(Arc::clone(&state)))
        .with_state(state)
        .oneshot(request.body(Body::from(body.to_owned())).unwrap())
        .await
        .unwrap()
}

/// A visitor's workflow request on a page PHP shows only to users (the
/// project dialogs), or whose controller raises a policy exception (the
/// lock dialog's capability): the login controller's "Login Required"
/// dialog, the `X-Phabricator-Via` page becoming the `next_uri` cookie.
/// PHP answers form posts without Ajax, restricted parameters and private
/// installs ([`visitors_without_a_session_and_stale_tokens`] has visitors
/// without a session and the dialog's posts with a token which isn't
/// theirs).
#[tokio::test]
async fn login_required_dialogs_of_visitors() {
    const WORKFLOW: &str = "__wflow__=true&__ajax__=true&__metablock__=1";
    const SESSION: &str = "phsid=A/visitortoken";
    const VIA: (&str, &str) = ("X-Phabricator-Via", "/project/view/1/");
    let Some(test_db) = setup().await else {
        return;
    };
    for path in [
        "/project/update/1/join/",
        "/project/watch/1/",
        "/project/members/1/add/",
        "/project/lock/1/",
        "/people/invite/",
        "/people/invite/query/all/",
        // The relationship dialogs and selectors (`wip/differential-tail-9`).
        "/search/rel/revision.has-child/PHID-DREV-1/",
        "/search/rel/revision.has-commit/PHID-DREV-1/",
        "/search/source/revision.has-parent/PHID-DREV-1/",
    ] {
        let response = post_form(&test_db, true, path, (Some(SESSION), WORKFLOW), &[VIA]).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(
            set_cookies(&response),
            ["next_uri=1700000000%2C%2Fproject%2Fview%2F1%2F; path=/; domain=phab.test; HttpOnly"],
            "{path}"
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = String::from_utf8(body.to_vec()).unwrap();
        assert!(body.starts_with("for (;;);{"), "{path}: {body}");
        assert!(body.contains("Login Required"), "{path}: {body}");
        assert!(
            body.contains("You must log in to take this action."),
            "{path}: {body}"
        );
        let action = format!("action=\\\"{}\\\"", path.replace('/', "\\/"));
        assert!(body.contains(&action), "{path}: {body}");
    }
    // Without the via header: no cookie.
    let response = post_form(
        &test_db,
        true,
        "/project/silence/1/",
        (Some(SESSION), WORKFLOW),
        &[],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(set_cookies(&response), Vec::<String>::new());
    for (allow_public, cookie, body, reason) in [
        (true, Some(SESSION), "__form__=1&__dialog__=1", "logged out"),
        (
            true,
            Some(SESSION),
            "__wflow__=true&__ajax__=true&code=1",
            "a restricted parameter",
        ),
        (false, Some(SESSION), WORKFLOW, "logged out"),
    ] {
        let response = post_form(
            &test_db,
            allow_public,
            "/project/update/1/join/",
            (cookie, body),
            &[VIA],
        )
        .await;
        assert_eq!(fallback_reason(&response), Some(reason), "{body}");
    }
    test_db.drop_databases().await;
}

/// The rows of `phabricator_session`.
async fn session_count(test_db: &TestDatabase) -> i64 {
    let sql = format!(
        "SELECT COUNT(*) FROM `{}_user`.phabricator_session",
        test_db.database().namespace()
    );
    phab_db::sqlx::query_scalar(&sql)
        .fetch_one(test_db.database().pool())
        .await
        .unwrap()
}

/// `wip/logged-out-8`: a visitor without a session cookie (a crawler, or
/// a browser's first request) gets the "Login Required" dialog with the
/// anonymous session `willBeginExecution()` makes first (an `A/` token of
/// 40 characters, as `establishSession()` without a user: no row), its
/// cookie before the `next_uri` one, the dialog's CSRF token its own; the
/// dialog's post with a token which isn't the visitor's session's (none,
/// a stale one, a visitor without a session) gets `validateCSRF()`'s
/// exception, in a dialog or as an Ajax error. Nothing is written.
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the dialog's answers, then its posts' exceptions"
)]
async fn visitors_without_a_session_and_stale_tokens() {
    const WORKFLOW: &str = "__wflow__=true&__ajax__=true&__metablock__=1";
    const SESSION: &str = "phsid=A/visitortoken";
    const VIA: (&str, &str) = ("X-Phabricator-Via", "/project/view/1/");
    let Some(test_db) = setup().await else {
        return;
    };
    let before = session_count(&test_db).await;
    for path in [
        "/project/update/1/join/",
        "/subscriptions/add/PHID-DREV-1/",
        "/flag/edit/PHID-DREV-1/",
        "/file/delete/1/",
    ] {
        let response = post_form(&test_db, true, path, (None, WORKFLOW), &[VIA]).await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "{path}: {:?}",
            response.headers().get(FALLBACK_HEADER)
        );
        let cookies = set_cookies(&response);
        assert_eq!(cookies.len(), 2, "{path}: {cookies:?}");
        let token = cookies[0]
            .strip_prefix("phsid=A%2F")
            .and_then(|rest| rest.split(';').next())
            .unwrap_or_else(|| panic!("{path}: {cookies:?}"));
        assert_eq!(token.len(), 40, "{path}: {cookies:?}");
        assert!(
            cookies[0].ends_with("; path=/; domain=phab.test; HttpOnly"),
            "{path}: {cookies:?}"
        );
        assert_eq!(
            cookies[1],
            "next_uri=1700000000%2C%2Fproject%2Fview%2F1%2F; path=/; domain=phab.test; HttpOnly",
            "{path}"
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = String::from_utf8(body.to_vec()).unwrap();
        assert!(body.contains("Login Required"), "{path}: {body}");
        assert!(body.contains("__csrf__"), "{path}: {body}");
    }
    for (cookie, body, workflow) in [
        (
            Some(SESSION),
            format!("{WORKFLOW}&__form__=1&__dialog__=1"),
            true,
        ),
        (
            Some(SESSION),
            format!("{WORKFLOW}&__form__=1&__dialog__=1&__csrf__=B@stale"),
            true,
        ),
        (None, format!("{WORKFLOW}&__form__=1&__dialog__=1"), true),
        (
            Some(SESSION),
            "__ajax__=true&__metablock__=1&__form__=1".to_owned(),
            false,
        ),
    ] {
        let response = post_form(
            &test_db,
            true,
            "/subscriptions/add/PHID-DREV-1/",
            (cookie, &body),
            &[VIA],
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "{body}: {:?}",
            response.headers().get(FALLBACK_HEADER)
        );
        // No `next_uri`: the exception comes first.
        let cookies = set_cookies(&response);
        assert_eq!(
            cookies.len(),
            usize::from(cookie.is_none()),
            "{body}: {cookies:?}"
        );
        let page = String::from_utf8(
            axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(page.starts_with("for (;;);{"), "{body}: {page}");
        assert!(
            page.contains("save some data to permanent storage"),
            "{page}"
        );
        assert!(page.contains("This was an Ajax request."), "{body}: {page}");
        let had = if body.contains("__csrf__") {
            "This request had an invalid CSRF token."
        } else {
            "This request had no CSRF token."
        };
        assert!(page.contains(had), "{body}: {page}");
        assert_eq!(page.contains("\"dialog\""), workflow, "{body}: {page}");
    }
    // A capability the visitor lacks on a public controller (the lock
    // dialog's policy exception): PHP's login controller throws its CSRF
    // exception inside `handleThrowable()`, an aggregate exception (500)
    // PHP answers.
    for cookie in [None, Some(SESSION)] {
        let response = post_form(
            &test_db,
            true,
            "/project/lock/1/",
            (
                cookie,
                &format!("{WORKFLOW}&__form__=1&__dialog__=1&__csrf__=B@stale"),
            ),
            &[VIA],
        )
        .await;
        assert_eq!(
            fallback_reason(&response),
            Some("invalid CSRF tokens"),
            "{cookie:?}"
        );
    }
    assert_eq!(session_count(&test_db).await, before);
    test_db.drop_databases().await;
}

/// Diffusion's controllers PHP shows only to users (`shouldAllowPublic()`
/// false: path trees, URI and repository edit routes, commit and identity
/// edits, the repository picture): a visitor's Ajax request gets the
/// "Login Required" dialog before the repository loads (none exists
/// here); paths PHP's routes don't match there (the public catch-all, an
/// identifier `/diffusion/` doesn't take, an ID which isn't a number) and
/// private installs are PHP's.
#[tokio::test]
async fn diffusion_login_routes_of_visitors() {
    const SESSION: &str = "phsid=A/visitortoken";
    let Some(test_db) = setup().await else {
        return;
    };
    for path in [
        "/diffusion/1/pathtree/master/",
        "/source/vct/pathtree/",
        "/diffusion/VCT/uri/view/12/",
        "/diffusion/1/uri/disable/3/",
        "/diffusion/1/uri/edit/",
        "/diffusion/1/uri/edit/4/",
        "/diffusion/1/uri/edit/form/default/",
        "/diffusion/1/edit/activate/",
        "/diffusion/1/edit/publish/",
        "/diffusion/commit/edit/7/",
        "/diffusion/identity/edit/2/",
        "/diffusion/picture/1/",
        "/diffusion/edit/1/",
        "/diffusion/edit/1/page/basics/",
        "/diffusion/edit/1/page/nowhere/",
        // Repository creation, the sync log, symbols and identity forms.
        "/diffusion/edit/",
        "/diffusion/edit/nocreate/",
        "/diffusion/edit/form/default/",
        "/diffusion/synclog/",
        "/diffusion/synclog/query/all/",
        "/diffusion/synclog/query/advanced/",
        "/diffusion/symbol/main/",
        "/diffusion/identity/edit/form/default/",
    ] {
        let response = get(&test_db, &format!("{path}?__ajax__=true"), Some(SESSION)).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = String::from_utf8(body.to_vec()).unwrap();
        assert!(body.contains("Login Required"), "{path}: {body}");
    }
    for (allow_public, path) in [
        (true, "/diffusion/1/uri/view/x/"),
        (true, "/diffusion/1/edit/other/"),
        (true, "/diffusion/1/uri/edit/4/form/"),
        (true, "/diffusion/abc/pathtree/"),
        (true, "/diffusion/commit/edit/abc/"),
        (true, "/diffusion/identity/edit/form/default/page/x/"),
        (false, "/diffusion/edit/nocreate/"),
        (false, "/diffusion/1/pathtree/master/"),
        (false, "/diffusion/edit/1/page/basics/"),
    ] {
        let response = send(
            &test_db,
            allow_public,
            Method::GET,
            &format!("{path}?__ajax__=true"),
            Some(SESSION),
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::MISDIRECTED_REQUEST,
            "{path}: {:?}",
            response.headers()
        );
    }
    test_db.drop_databases().await;
}

/// `wip/search-tail-6`: the query pages of Harbormaster's engines without
/// pages (and, `wip/search-tail-7`, of diffs), which PHP has no route for: a visitor's Ajax request gets the
/// "Login Required" dialog, as PHP answers it; posts are PHP's.
#[tokio::test]
async fn harbormaster_engines_without_pages_of_visitors() {
    const SESSION: &str = "phsid=A/visitortoken";
    let Some(test_db) = setup().await else {
        return;
    };
    for path in [
        "/harbormaster/artifact/query/all/",
        "/harbormaster/log/query/advanced/",
        "/harbormaster/step/query/edit/",
        "/harbormaster/target/query/x/",
        // `wip/search-tail-7`: the query pages of diffs.
        "/differential/diff/query/all/",
        "/differential/diff/query/edit/",
    ] {
        let response = get(&test_db, &format!("{path}?__ajax__=true"), Some(SESSION)).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = String::from_utf8(body.to_vec()).unwrap();
        assert!(body.contains("Login Required"), "{path}: {body}");
    }
    test_db.drop_databases().await;
}

/// The paths of [`login_required_dialogs_of_users_only_pages()`].
const USERS_ONLY_WORKFLOWS: &[&str] = &[
    "/people/disable/1/",
    "/people/disapprove/1/",
    "/people/approve/1/via/profile/",
    "/people/empower/1/",
    "/people/rename/1/",
    "/people/delete/1/",
    "/people/welcome/1/",
    "/people/editprofile/1/",
    "/people/picture/99/",
    // `wip/people-tail-6`: the creation forms (an unknown type too) and
    // the invite form.
    "/people/create/",
    "/people/new/standard/",
    "/people/new/bot/",
    "/people/new/bogus/",
    "/people/invite/send/",
    "/herald/disable/1/disable/",
    "/herald/edit/",
    "/herald/edit/1/",
    "/herald/new/",
    "/herald/test/",
    "/herald/webhook/edit/",
    "/project/1/item/hide/project.members/",
    "/project/1/item/edit/1/",
    "/harbormaster/step/delete/1/",
    "/harbormaster/step/edit/1/",
    "/harbormaster/build/abort/1/",
    "/harbormaster/build/restart/1/buildable/",
    "/harbormaster/buildable/1/restart/",
    "/harbormaster/plan/edit/1/",
    "/harbormaster/plan/disable/1/",
    "/harbormaster/plan/run/1/",
    "/harbormaster/plan/behavior/1/arc-lint/",
    "/transactions/editengine/projects.project/disable/default/",
    "/transactions/editengine/projects.project/sort/edit/",
    "/transactions/editengine/projects.project/edit/1/",
    "/differential/revision/edit/1/",
    "/differential/revision/edit/1/comment/",
    "/differential/revision/update/1/",
    "/differential/diff/create/",
    "/subscriptions/add/PHID-DREV-1/",
    "/subscriptions/mute/PHID-DREV-1/",
    // `wip/search-tail-4`: commits and build plans, which nginx now
    // sends to Rust for this answer (users' go back to PHP).
    "/subscriptions/add/PHID-CMIT-1/",
    "/subscriptions/delete/PHID-HMCP-1/",
    "/subscriptions/mute/PHID-CMIT-1/",
    "/subscriptions/mute/PHID-HMCP-1/",
    "/notification/panel/",
    "/notification/clear/",
    "/settings/user/alice/",
    "/settings/user/alice/page/display/",
    "/settings/adjust/",
    "/settings/timezone/60/",
    // `wip/people-tail-4`: every panel key (those Rust leaves to PHP
    // and PHP's 404s), the settings list's queries and the global
    // defaults.
    "/settings/user/alice/page/password/",
    "/settings/user/alice/page/bogus/",
    "/settings/user/alice/page/search/",
    "/settings/query/all/",
    "/settings/query/advanced/",
    "/settings/builtin/global/",
    "/settings/builtin/global/page/display/",
    // `wip/logged-out-8`: Files' users-only controllers, flags and the
    // custom policy dialog.
    "/file/delete/1/",
    "/file/edit/1/",
    "/file/upload/",
    "/file/uploaddialog/",
    "/file/uploaddialog/single/",
    "/file/dropupload/",
    "/file/iconset/project/select/",
    "/file/ui/detach/PHID-DREV-1/PHID-FILE-1/",
    "/file/ui/curtain/attach/PHID-DREV-1/PHID-FILE-1/",
    "/flag/edit/PHID-DREV-1/",
    "/flag/delete/1/",
    "/policy/edit/object/PHID-DREV-1/",
    "/policy/edit/type/DIFF/",
    "/policy/edit/object/PHID-DREV-1/PHID-PLCY-1/",
    // `wip/search-tail-6`: the saved queries' controllers.
    "/search/default/all/PhabricatorFileSearchEngine/",
    "/search/order/PhabricatorFileSearchEngine/",
    "/search/edit/key/all/",
    "/search/edit/id/1/",
    "/search/delete/id/1/",
    "/search/delete/key/all/PhabricatorFileSearchEngine/",
];

/// `wip/logged-out-7`: the other controllers PHP shows only to users
/// (people's administration dialogs and forms, Herald's rule forms, a
/// project's menu items, Harbormaster's forms and commands, edit engines'
/// form pages, the revision and diff forms, subscriptions, notifications
/// and settings) give a visitor's workflow request the "Login Required"
/// dialog before anything is loaded, objects which don't exist included;
/// a visitor's build page post and form posts without Ajax stay PHP's.
#[tokio::test]
async fn login_required_dialogs_of_users_only_pages() {
    const WORKFLOW: &str = "__wflow__=true&__ajax__=true&__metablock__=1";
    const SESSION: &str = "phsid=A/visitortoken";
    const VIA: (&str, &str) = ("X-Phabricator-Via", "/D1");
    let Some(test_db) = setup().await else {
        return;
    };
    for path in USERS_ONLY_WORKFLOWS {
        let response = post_form(&test_db, true, path, (Some(SESSION), WORKFLOW), &[VIA]).await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "{path}: {:?}",
            response.headers().get(FALLBACK_HEADER)
        );
        assert_eq!(
            set_cookies(&response),
            ["next_uri=1700000000%2C%2FD1; path=/; domain=phab.test; HttpOnly"],
            "{path}"
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = String::from_utf8(body.to_vec()).unwrap();
        assert!(body.contains("Login Required"), "{path}: {body}");
        let action = format!("action=\\\"{}\\\"", path.replace('/', "\\/"));
        assert!(body.contains(&action), "{path}: {body}");
    }
    for (path, body, reason) in [
        (
            "/people/disable/1/",
            "__form__=1&__dialog__=1",
            "logged out",
        ),
        ("/harbormaster/build/1/0/", WORKFLOW, "posts to build pages"),
    ] {
        let response = post_form(&test_db, true, path, (Some(SESSION), body), &[VIA]).await;
        assert_eq!(fallback_reason(&response), Some(reason), "{path}");
    }
    test_db.drop_databases().await;
}

/// `wip/diffusion-tail-4`: the policy dialogs of commits and repositories
/// a visitor can't see are PHP's policy exception, its login page (the
/// "Login Required" dialog of a workflow request), before the capability
/// is read. `styles.rs` draws the pages (`visitors_get_the_policies_and_
/// handles_of_commits_and_repositories`).
#[tokio::test]
async fn commits_and_repositories_of_visitors() {
    const WORKFLOW: &str = "__wflow__=true&__ajax__=true&__metablock__=1";
    const SESSION: &str = "phsid=A/visitortoken";
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_repository`.repository (id, phid, name, callsign, \
               repositorySlug, versionControlSystem, details, dateCreated, dateModified, \
               viewPolicy, editPolicy, pushPolicy, localPath) VALUES \
             (1, 'PHID-REPO-open', 'Open', NULL, NULL, 'git', \
               '{\"tracking-enabled\":\"active\"}', 1, 1, 'public', 'users', 'no-one', \
               '/nowhere/1/'), \
             (2, 'PHID-REPO-closed', 'Closed <secret>', NULL, NULL, 'git', \
               '{\"tracking-enabled\":\"active\"}', 1, 1, 'users', 'users', 'no-one', \
               '/nowhere/2/'); \
             INSERT INTO `{ns}_repository`.repository_commit (id, repositoryID, phid, \
               commitIdentifier, epoch, auditStatus, summary, importStatus, authorPHID) VALUES \
             (1, 1, 'PHID-CMIT-open', 'aaaa2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c', 1, 'none', \
               'Open commit', 1035, NULL), \
             (2, 2, 'PHID-CMIT-closed', 'bbbb2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c', 1, 'none', \
               'Secret commit', 1035, NULL)",
        )
        .await;
    let body = |response: Response| async move {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    };
    for path in [
        "/policy/explain/PHID-CMIT-closed/view/",
        "/policy/explain/PHID-REPO-closed/view/",
        "/policy/explain/PHID-REPO-closed/diffusion.push/",
    ] {
        // The login page of a page load: PHP's here (this install lacks
        // what Rust's login page draws; `styles.rs` draws it), not the
        // policy dialog's own fallback.
        for cookie in [None, Some(SESSION)] {
            let response = get(&test_db, path, cookie).await;
            assert_eq!(
                fallback_reason(&response),
                Some("logged out"),
                "{path} {cookie:?}"
            );
        }
        let response = post_form(&test_db, true, path, (Some(SESSION), WORKFLOW), &[]).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let dialog = body(response).await;
        assert!(dialog.contains("Login Required"), "{path}: {dialog}");
    }
    // A private install: PHP's login page everywhere.
    for path in [
        "/policy/explain/PHID-CMIT-closed/view/",
        "/search/handle/PHID-CMIT-open/",
    ] {
        let response = send(&test_db, false, Method::GET, path, None).await;
        assert_eq!(fallback_reason(&response), Some("logged out"), "{path}");
    }
    test_db.drop_databases().await;
}
