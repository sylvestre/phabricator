//! Review Helper's request dialog (`/reviewhelper/request/<id>/`) and the
//! feedback on its comments (`/reviewhelper/feedback/`) against a test
//! database and a stand-in of the service, which records what it gets.

// Each test fills its database, then checks several requests.
#![allow(clippy::too_many_lines)]

use std::sync::{Arc, Mutex};

use axum::body::{self, Body, Bytes};
use axum::http::{HeaderMap, Request, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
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

/// A request the stand-in got: the path, the headers the service reads
/// and the body.
type Sent = (String, Vec<(String, String)>, String);

/// The requests the stand-in got.
type Recorded = Arc<Mutex<Vec<Sent>>>;

struct State {
    database: Database,
    config: Config,
    remarkup: phab_remarkup::Engine,
    /// `WebState::check_service_uris()`: off for the plain HTTP stand-in.
    check_uris: bool,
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

    fn check_service_uris(&self) -> bool {
        self.check_uris
    }
}

/// The stand-in of Review Helper: `/ok/...` queues, `/status/422/...`
/// refuses, `/list/...` answers a list.
async fn service() -> (String, Recorded) {
    let recorded: Recorded = Arc::default();
    let log = Arc::clone(&recorded);
    let app = axum::Router::new().fallback(move |uri: Uri, headers: HeaderMap, body: Bytes| {
        let log = Arc::clone(&log);
        async move {
            let kept = ["content-type", "authorization", "user-agent", "origin"]
                .iter()
                .filter_map(|name| {
                    let value = headers.get(*name)?.to_str().ok()?;
                    Some(((*name).to_owned(), value.to_owned()))
                })
                .collect();
            let path = uri.path().to_owned();
            log.lock().unwrap().push((
                path.clone(),
                kept,
                String::from_utf8_lossy(&body).into_owned(),
            ));
            if path.starts_with("/status/422/") {
                (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    r#"{"error_message":"Rejected by the stand-in"}"#,
                )
                    .into_response()
            } else if path.starts_with("/list/") {
                "[]".into_response()
            } else {
                r#"{"message":"Queued","status":"queued","extra":{}}"#.into_response()
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{address}"), recorded)
}

fn config(url: &str) -> Config {
    let mut config = Config::default();
    let mut values = Map::new();
    values.insert(
        "phabricator.base-uri".to_owned(),
        json!("http://phabricator.test/"),
    );
    values.insert("reviewhelper.url".to_owned(), json!(url));
    values.insert("reviewhelper.auth-key".to_owned(), json!("sekrit"));
    config.push_layer("test", values);
    config
}

fn session_key(token: &str) -> String {
    hash::hmac_sha256(token.as_bytes(), &hex::decode(DIGEST_KEY_HEX).unwrap()).unwrap()
}

/// alice's D1 (open, two diffs, bob reviews it, carol is subscribed) and
/// D2 (closed), and an inline comment of bob's on D1.
async fn setup() -> Option<TestDatabase> {
    let test_db = TestDatabase::create(&[
        "user",
        "auth",
        "differential",
        "project",
        "policy",
        "spaces",
        "repository",
        "conduit",
    ])
    .await?;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (id, phid, userName, realName, dateCreated, \
               dateModified, conduitCertificate, isSystemAgent, isDisabled, isAdmin, \
               isEmailVerified, isApproved, accountSecret, isEnrolledInMultiFactor, \
               isMailingList) VALUES \
             (11, 'PHID-USER-alice', 'alice', 'Alice', 1, 1, 'c', 0, 0, 0, 1, 1, \
               '{ACCOUNT_SECRET}', 0, 0), \
             (12, 'PHID-USER-bob', 'bob', 'Bob', 1, 1, 'c', 0, 0, 0, 1, 1, '{ACCOUNT_SECRET}', \
               0, 0), \
             (13, 'PHID-USER-carol', 'carol', 'Carol', 1, 1, 'c', 0, 0, 0, 1, 1, \
               '{ACCOUNT_SECRET}', 0, 0); \
             INSERT INTO `{{ns}}_conduit`.conduit_token \
               (objectPHID, tokenType, token, expires, dateCreated, dateModified) VALUES \
             ('PHID-USER-alice', 'api', 'api-alicealicealicealicealiceali', NULL, 1, 1), \
             ('PHID-USER-bob', 'api', 'api-bobbobbobbobbobbobbobbobbobb', NULL, 1, 1); \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, dateModified) \
             VALUES ('session.digest', '{DIGEST_KEY_HEX}', 1, 1), ('csrf', '6b3379', 1, 1); \
             INSERT INTO `{{ns}}_user`.phabricator_session \
               (userPHID, type, sessionKey, sessionStart, sessionExpires, phid, isPartial) VALUES \
             ('PHID-USER-alice', 'web', '{alice}', 1, {expires}, 'PHID-SSSN-1', 0), \
             ('PHID-USER-bob', 'web', '{bob}', 1, {expires}, 'PHID-SSSN-2', 0), \
             ('PHID-USER-carol', 'web', '{carol}', 1, {expires}, 'PHID-SSSN-3', 0); \
             INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, properties, activeDiffPHID) VALUES \
             (1, 'Open', 'PHID-DREV-one', 'needs-review', '', '', 'PHID-USER-alice', 1600000000, \
               1, '{{}}', 'k', 'users', 'users', '{{}}', 'PHID-DIFF-3'), \
             (2, 'Landed', 'PHID-DREV-two', 'published', '', '', 'PHID-USER-alice', 1600000000, \
               1, '{{}}', 'k', 'users', 'users', '{{}}', 'PHID-DIFF-4'); \
             INSERT INTO `{{ns}}_differential`.differential_diff (id, phid, revisionID, \
               authorPHID, repositoryPHID, sourceControlBaseRevision, lintStatus, unitStatus, \
               lineCount, dateCreated, dateModified, viewPolicy) VALUES \
             (2, 'PHID-DIFF-2', 1, 'PHID-USER-alice', NULL, 'abc', 0, 0, 3, 1, 1, 'users'), \
             (3, 'PHID-DIFF-3', 1, 'PHID-USER-alice', NULL, 'abc', 0, 0, 3, 1, 1, 'users'), \
             (4, 'PHID-DIFF-4', 2, 'PHID-USER-alice', NULL, 'abc', 0, 0, 3, 1, 1, 'users'); \
             INSERT INTO `{{ns}}_differential`.differential_reviewer (revisionPHID, \
               reviewerPHID, reviewerStatus, dateCreated, dateModified, options) VALUES \
             ('PHID-DREV-one', 'PHID-USER-bob', 'added', 1, 1, '{{}}'); \
             INSERT INTO `{{ns}}_differential`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-DREV-one', 21, 'PHID-USER-carol', 1, 0); \
             INSERT INTO `{{ns}}_differential`.differential_transaction_comment (id, phid, \
               transactionPHID, authorPHID, viewPolicy, editPolicy, commentVersion, content, \
               contentSource, isDeleted, dateCreated, dateModified, revisionPHID, changesetID, \
               isNewFile, lineNumber, lineLength, hasReplies, attributes) VALUES \
             (7, 'PHID-XCMT-7', 'PHID-XACT-DREV-7', 'PHID-USER-bob', 'public', 'PHID-USER-bob', \
               1, 'Nit', '{{}}', 0, 1, 1, 'PHID-DREV-one', 5, 1, 1, 0, 0, '{{}}')",
            alice = session_key("alice-token"),
            bob = session_key("bob-token"),
            carol = session_key("carol-token"),
            expires = NOW + 29 * 86_400,
        ))
        .await;
    Some(test_db)
}

/// Sends `request` with `url` as `reviewhelper.url`; a `check:` prefix
/// turns on the check of service URIs, which the plain HTTP stand-in fails.
async fn send(test_db: &TestDatabase, url: &str, request: Request<Body>) -> Response {
    let (url, check_uris) = match url.strip_prefix("check:") {
        Some(url) => (url, true),
        None => (url, false),
    };
    let config = config(url);
    let state = Arc::new(State {
        database: test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        config,
        check_uris,
    });
    phab_web::router::<State>()
        .layer(axum::middleware::map_request(modern_style))
        .with_state(state)
        .oneshot(request)
        .await
        .unwrap()
}

async fn csrf_token(test_db: &TestDatabase, user: &str) -> String {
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

async fn get(test_db: &TestDatabase, url: &str, path: &str, user: &str) -> Response {
    let request = Request::get(path)
        .header(header::COOKIE, format!("phsid={user}-token; phab_ui=rust"))
        .body(Body::empty())
        .unwrap();
    send(test_db, url, request).await
}

async fn post(
    test_db: &TestDatabase,
    url: &str,
    path: &str,
    user: &str,
    pairs: &[(&str, &str)],
) -> Response {
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish();
    let request = Request::post(path)
        .header(header::COOKIE, format!("phsid={user}-token; phab_ui=rust"))
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap();
    send(test_db, url, request).await
}

async fn text(response: Response) -> String {
    assert_eq!(response.status(), StatusCode::OK, "{response:?}");
    let bytes = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn fallback(response: &Response) -> Option<&str> {
    (response.status() == StatusCode::MISDIRECTED_REQUEST)
        .then(|| response.headers()[FALLBACK_HEADER].to_str().unwrap())
}

fn taken(recorded: &Recorded) -> Vec<Sent> {
    std::mem::take(&mut *recorded.lock().unwrap())
}

#[tokio::test]
async fn reviews_are_requested_like_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    let (base, recorded) = service().await;
    let ok = format!("{base}/ok/");

    let page = text(get(&test_db, &ok, "/reviewhelper/request/1/", "alice").await).await;
    assert!(page.contains("<p>Queued</p>"), "{page}");
    let headers = vec![
        ("content-type".to_owned(), "application/json".to_owned()),
        ("authorization".to_owned(), "Bearer sekrit".to_owned()),
        ("user-agent".to_owned(), "Phabricator".to_owned()),
        ("origin".to_owned(), "http://phabricator.test".to_owned()),
    ];
    assert_eq!(
        taken(&recorded),
        [(
            "/ok/request".to_owned(),
            headers,
            r#"{"revision_id":"1","diff_id":"3","user_id":"11","user_name":"alice","acting_capacity":"author","revision_created_at":"2020-09-13T12:26:40+00:00"}"#
                .to_owned(),
        )]
    );
    text(get(&test_db, &ok, "/reviewhelper/request/1/", "bob").await).await;
    text(get(&test_db, &ok, "/reviewhelper/request/1/", "carol").await).await;
    let bodies: Vec<Value> = taken(&recorded)
        .iter()
        .map(|(_, _, body)| serde_json::from_str(body).unwrap())
        .collect();
    assert_eq!(bodies[0]["acting_capacity"], json!("reviewer:added"));
    assert_eq!(bodies[1]["acting_capacity"], json!("participant"));

    // A closed revision asks first; the form posts back.
    let page = text(get(&test_db, &ok, "/reviewhelper/request/2/", "alice").await).await;
    assert!(page.contains("Revision is Closed"), "{page}");
    assert_eq!(taken(&recorded), []);
    let token = csrf_token(&test_db, "alice").await;
    let page = text(
        post(
            &test_db,
            &ok,
            "/reviewhelper/request/2/",
            "alice",
            &[("__form__", "1"), ("__csrf__", &token)],
        )
        .await,
    )
    .await;
    assert!(page.contains("<p>Queued</p>"), "{page}");
    assert_eq!(taken(&recorded).len(), 1);

    // What PHP answers itself, before anything is sent.
    let response = get(
        &test_db,
        &ok,
        "/reviewhelper/request/9/?__ajax__=1",
        "alice",
    )
    .await;
    assert_eq!(
        fallback(&response),
        Some("workflow requests PHP answers with an error")
    );
    let response = get(&test_db, &ok, "/reviewhelper/request/9/", "alice").await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(taken(&recorded), []);

    // PHP's workflow asks once and gets the dialog as JSON.
    let response = get(
        &test_db,
        &ok,
        "/reviewhelper/request/1/?__ajax__=1&__wflow__=true",
        "alice",
    )
    .await;
    let body = text(response).await;
    assert!(body.starts_with("for (;;);"), "{body}");
    assert!(body.contains("Queued"), "{body}");
    assert_eq!(taken(&recorded).len(), 1);

    // The service's refusal, a list, and no service.
    let refused = format!("{base}/status/422/");
    let page = text(get(&test_db, &refused, "/reviewhelper/request/1/", "alice").await).await;
    assert!(page.contains("<li>Rejected by the stand-in</li>"), "{page}");
    let list = format!("{base}/list/");
    let page = text(get(&test_db, &list, "/reviewhelper/request/1/", "alice").await).await;
    assert!(
        page.contains("The AI review service returned an unexpected or malformed response."),
        "{page}"
    );
    let page = text(get(&test_db, "", "/reviewhelper/request/1/", "alice").await).await;
    assert!(
        page.contains("Review Helper service is not configured."),
        "{page}"
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn feedback_is_sent_like_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    let (base, recorded) = service().await;
    let ok = format!("{base}/ok/");
    let token = csrf_token(&test_db, "alice").await;
    let send = |pairs: Vec<(&'static str, String)>| {
        let test_db = &test_db;
        let ok = ok.clone();
        async move {
            let pairs: Vec<(&str, &str)> = pairs
                .iter()
                .map(|(key, value)| (*key, value.as_str()))
                .collect();
            post(test_db, &ok, "/reviewhelper/feedback/", "alice", &pairs).await
        }
    };
    let body = text(
        send(vec![
            ("__ajax__", "1".to_owned()),
            ("__csrf__", token.clone()),
            ("commentID", "7".to_owned()),
            ("feedbackType", "up".to_owned()),
        ])
        .await,
    )
    .await;
    assert_eq!(
        body,
        r#"for (;;);{"error":null,"payload":{"message":"Queued","status":"queued","extra":[]}}"#
    );
    assert_eq!(
        taken(&recorded)[0].2,
        r#"{"comment_id":"7","feedback_type":"up","user_id":"11","user_name":"alice","acting_capacity":"author"}"#
    );
    // As the feedback buttons' `JX.Request` posts it: the token in the
    // header only, which `hasCSRF()` reads.
    let request = Request::post("/reviewhelper/feedback/")
        .header(header::COOKIE, "phsid=alice-token; phab_ui=rust")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header("X-Phabricator-Csrf", token.as_str())
        .body(Body::from("__ajax__=true&commentID=7&feedbackType=down"))
        .unwrap();
    let body = text(crate::send(&test_db, &ok, request).await).await;
    assert_eq!(
        body,
        r#"for (;;);{"error":null,"payload":{"message":"Queued","status":"queued","extra":[]}}"#
    );
    assert_eq!(taken(&recorded).len(), 1);

    // PHP's web requests reset a URL its validator refuses (plain HTTP)
    // to the default: the service isn't configured, and nothing is sent.
    let checked = format!("check:{ok}");
    let body = text(
        post(
            &test_db,
            &checked,
            "/reviewhelper/feedback/",
            "alice",
            &[
                ("__ajax__", "1"),
                ("__csrf__", token.as_str()),
                ("commentID", "7"),
                ("feedbackType", "up"),
            ],
        )
        .await,
    )
    .await;
    assert_eq!(
        body,
        r#"for (;;);{"error":"Review Helper service is not configured.","payload":null}"#
    );
    assert_eq!(taken(&recorded).len(), 0);

    let body = text(
        send(vec![
            ("__ajax__", "1".to_owned()),
            ("__csrf__", token.clone()),
            ("commentID", "7".to_owned()),
            ("feedbackType", "sideways".to_owned()),
        ])
        .await,
    )
    .await;
    assert_eq!(
        body,
        r#"for (;;);{"error":"Invalid feedback type.","payload":null}"#
    );
    let body = text(
        send(vec![
            ("__ajax__", "1".to_owned()),
            ("__csrf__", token.clone()),
            ("feedbackType", "down".to_owned()),
        ])
        .await,
    )
    .await;
    assert_eq!(
        body,
        r#"for (;;);{"error":"Missing comment ID.","payload":null}"#
    );
    let response = send(vec![
        ("__ajax__", "1".to_owned()),
        ("commentID", "7".to_owned()),
        ("feedbackType", "up".to_owned()),
    ])
    .await;
    assert!(fallback(&response).is_some());
    let response = send(vec![
        ("__ajax__", "1".to_owned()),
        ("__csrf__", token.clone()),
        ("commentID", "99".to_owned()),
        ("feedbackType", "up".to_owned()),
    ])
    .await;
    assert_eq!(
        fallback(&response),
        Some("inline comments which don't load")
    );
    assert_eq!(taken(&recorded), []);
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

/// Calls `reviewhelper.request` as `token`, with `url` as
/// `reviewhelper.url` (`check:` as in [`send()`]).
async fn conduit(
    test_db: &TestDatabase,
    url: &str,
    token: &str,
    params: Value,
) -> phab_conduit::Response {
    let (url, check_uris) = match url.strip_prefix("check:") {
        Some(url) => (url, true),
        None => (url, false),
    };
    let mut registry = phab_conduit::Registry::default();
    registry.register(if check_uris {
        phab_web::ReviewHelperRequest::new()
    } else {
        phab_web::ReviewHelperRequest::without_uri_checks()
    });
    let context = phab_conduit::Context {
        database: test_db.database().clone(),
        config: config(url),
        hostname: "web1".to_owned(),
    };
    let mut params = params;
    params["__conduit__"] = json!({"token": token});
    let body = form_urlencoded::Serializer::new(String::new())
        .append_pair("params", &params.to_string())
        .finish();
    let http = phab_conduit::HttpRequest {
        body,
        ..phab_conduit::HttpRequest::default()
    };
    phab_conduit::call::dispatch(
        &context,
        &registry,
        "reviewhelper.request",
        &http,
        phab_conduit::Mode::Serve,
        NOW,
    )
    .await
    .response
}

/// The result of a call, or its error code and text.
fn outcome(response: phab_conduit::Response) -> Result<Value, (String, String)> {
    match response {
        phab_conduit::Response::Envelope(phab_conduit::Envelope {
            result,
            error_code: None,
            ..
        }) => Ok(result),
        phab_conduit::Response::Envelope(phab_conduit::Envelope {
            error_code: Some(code),
            error_info: Some(info),
            ..
        }) => Err((code, info)),
        other => panic!("expected an envelope, got {other:?}"),
    }
}

#[tokio::test]
async fn conduit_requests_reviews_like_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    let (base, recorded) = service().await;
    let ok = format!("{base}/ok/");
    let alice = "api-alicealicealicealicealiceali";
    let bob = "api-bobbobbobbobbobbobbobbobbobb";

    assert_eq!(
        outcome(conduit(&test_db, &ok, alice, json!({"revisionID": 1})).await),
        Ok(json!({"message": "Queued", "status": "queued", "extra": []}))
    );
    assert_eq!(
        taken(&recorded)[0].2,
        r#"{"revision_id":"1","diff_id":"3","user_id":"11","user_name":"alice","acting_capacity":"author","revision_created_at":"2020-09-13T12:26:40+00:00"}"#
    );
    // Form fields are strings; a closed revision isn't confirmed.
    outcome(conduit(&test_db, &ok, bob, json!({"revisionID": "2"})).await).unwrap();
    let body: Value = serde_json::from_str(&taken(&recorded)[0].2).unwrap();
    assert_eq!(body["acting_capacity"], Value::Null);

    assert_eq!(
        outcome(conduit(&test_db, &ok, alice, json!({"revisionID": 9})).await),
        Err((
            "ERR-REVISION-NOT-FOUND".to_owned(),
            "Revision D9 not found or not visible.".to_owned()
        ))
    );
    let refused = format!("{base}/status/422/");
    assert_eq!(
        outcome(conduit(&test_db, &refused, alice, json!({"revisionID": 1})).await),
        Err((
            "ERR-SERVICE-ERROR".to_owned(),
            "Rejected by the stand-in".to_owned()
        ))
    );
    let list = format!("{base}/list/");
    assert_eq!(
        outcome(conduit(&test_db, &list, alice, json!({"revisionID": 1})).await),
        Err((
            "ERR-SERVICE-ERROR".to_owned(),
            "The AI review service returned an unexpected or malformed response.".to_owned()
        ))
    );
    // PHP resets the plain HTTP URL its validator refuses.
    let checked = format!("check:{ok}");
    assert_eq!(
        outcome(conduit(&test_db, &checked, alice, json!({"revisionID": 1})).await),
        Err((
            "ERR-SERVICE-ERROR".to_owned(),
            "Review Helper service is not configured.".to_owned()
        ))
    );
    assert_eq!(taken(&recorded).len(), 2);

    // A private revision is ineligible, but for its author's new ones.
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_revision SET viewPolicy = 'PHID-USER-alice' \
             WHERE id = 1",
        )
        .await;
    assert_eq!(
        outcome(conduit(&test_db, &ok, alice, json!({"revisionID": 1})).await),
        Err((
            "ERR-INELIGIBLE-REVISION".to_owned(),
            "This revision is not eligible for AI review.".to_owned()
        ))
    );
    assert_eq!(taken(&recorded).len(), 0);

    // No revision ID, or `null`: no revision.
    for params in [json!({}), json!({"revisionID": null})] {
        assert_eq!(
            outcome(conduit(&test_db, &ok, alice, params.clone()).await),
            Err((
                "ERR-REVISION-NOT-FOUND".to_owned(),
                "Revision D0 not found or not visible.".to_owned()
            )),
            "{params}"
        );
    }
    // Strings which aren't numbers make PHP's query throw (`%Ld`), before
    // anything is sent.
    for params in [json!({"revisionID": "1x"}), json!({"revisionID": "D1"})] {
        assert_eq!(
            outcome(conduit(&test_db, &ok, alice, params.clone()).await),
            Err((
                "ERR-CONDUIT-CORE".to_owned(),
                "Expected a numeric scalar or null for %Ld conversion. Query: r.id IN (%Ld)"
                    .to_owned()
            )),
            "{params}"
        );
    }
    // What PHP answers itself: numbers in other syntaxes, lists.
    for params in [json!({"revisionID": "1e0"}), json!({"revisionID": [1]})] {
        let response = conduit(&test_db, &ok, alice, params.clone()).await;
        assert!(
            matches!(response, phab_conduit::Response::Fallback(_)),
            "{params}: {response:?}"
        );
    }
    assert_eq!(taken(&recorded).len(), 0);
    test_db.drop_databases().await;
}
