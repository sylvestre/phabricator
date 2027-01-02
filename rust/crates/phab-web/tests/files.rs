//! The Files pages and file data against one test database.
//!
//! F1 is a text file anyone sees, F2 a PNG only its author (Root) sees, F3
//! a download, F4 a partial upload and F5 a deleted file. The expected
//! headers are those of `PhabricatorFileDataController` and
//! `AphrontFileResponse`.

// The checks share one database, so each page's are one long function.
#![allow(clippy::too_many_lines)]

use std::io::Read as _;
use std::sync::Arc;

use axum::body::{self, Body};
use axum::http::{Request, StatusCode};
use axum::response::Response;
use phab_core::{Config, hash};
use phab_db::Database;
use phab_db::testing::TestDatabase;
use phab_web::{FALLBACK_HEADER, WebState};
use serde_json::json;
use tower::ServiceExt;

const NOW: i64 = 1_700_000_000;
const DIGEST_KEY_HEX: &str = "00112233445566778899aabbccddeeff";

const ALICE: &str = "phsid=alice-token";
const ROOT: &str = "phsid=root-token";

/// The bytes of F2: a PNG signature and some more.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest-of-image";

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

    fn mime_command(&self) -> Option<phab_app_files::mime::MimeCommand> {
        phab_app_files::mime::MimeCommand::parse("/usr/bin/file --brief --mime")
    }
}

fn session_key(token: &str) -> String {
    hash::hmac_sha256(token.as_bytes(), &hex::decode(DIGEST_KEY_HEX).unwrap()).unwrap()
}

async fn setup() -> Option<TestDatabase> {
    let test_db = TestDatabase::create(&[
        "user",
        "auth",
        "differential",
        "project",
        "policy",
        "spaces",
        "repository",
        "file",
        "harbormaster",
        "search",
        "worker",
        "herald",
        "draft",
    ])
    .await?;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (phid, userName, realName, dateCreated, dateModified, \
               conduitCertificate, isSystemAgent, isDisabled, isAdmin, isEmailVerified, isApproved, \
               accountSecret, isEnrolledInMultiFactor, isMailingList) VALUES \
             ('PHID-USER-alice', 'alice', 'Alice', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0), \
             ('PHID-USER-root', 'root', 'Root', 1, 1, 'c', 0, 0, 1, 1, 1, 's', 0, 0); \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, dateModified) \
             VALUES ('session.digest', '{DIGEST_KEY_HEX}', 1, 1), ('csrf', '6b3379', 1, 1); \
             INSERT INTO `{{ns}}_user`.phabricator_session \
               (userPHID, type, sessionKey, sessionStart, sessionExpires, phid, isPartial) VALUES \
             ('PHID-USER-alice', 'web', '{alice}', 1, {expires}, 'PHID-SSSN-1', 0), \
             ('PHID-USER-root', 'web', '{root}', 1, {expires}, 'PHID-SSSN-3', 0); \
             INSERT INTO `{{ns}}_file`.file_storageblob (id, data, dateCreated, dateModified) VALUES \
             (1, 'hello world, hello files', 1, 1), (2, UNHEX('{png}'), 1, 1), \
             (3, 'PK-binary', 1, 1); \
             INSERT INTO `{{ns}}_file`.file (id, phid, name, mimeType, byteSize, storageEngine, \
               storageFormat, storageHandle, dateCreated, dateModified, authorPHID, secretKey, \
               metadata, mailKey, viewPolicy, isPartial, isDeleted, ttl, isExplicitUpload) VALUES \
             (1, 'PHID-FILE-1', 'notes \"v1\".txt', 'text/plain; charset=us-ascii', 24, 'blob', \
               'raw', '1', 100, 100, 'PHID-USER-alice', 'key1xxxxxxxxxxxxxxxx', '{{}}', 'k', \
               'users', 0, 0, NULL, 1), \
             (2, 'PHID-FILE-2', 'shot.png', 'image/png', {png_len}, 'blob', 'raw', '2', 200, 200, \
               'PHID-USER-root', 'key2xxxxxxxxxxxxxxxx', \
               '{{\"width\":640,\"height\":480,\"canCDN\":1}}', 'k', 'no-one', 0, 0, NULL, 1), \
             (3, 'PHID-FILE-3', 'a.zip', 'application/zip', 9, 'blob', 'raw', '3', 300, 300, \
               'PHID-USER-root', 'key3xxxxxxxxxxxxxxxx', '{{}}', 'k', 'users', 0, 0, {ttl}, 0), \
             (4, 'PHID-FILE-4', 'half.bin', 'application/octet-stream', 9, 'chunks', 'raw', \
               'h', 400, 400, 'PHID-USER-root', 'key4xxxxxxxxxxxxxxxx', '{{}}', 'k', 'users', 1, \
               0, NULL, 1), \
             (5, 'PHID-FILE-5', 'gone.txt', 'text/plain', 24, 'blob', 'raw', '1', 500, 500, \
               'PHID-USER-root', 'key5xxxxxxxxxxxxxxxx', '{{}}', 'k', 'users', 0, 1, NULL, 1)",
            alice = session_key("alice-token"),
            root = session_key("root-token"),
            expires = NOW + 29 * 86_400,
            png = hex::encode(PNG),
            png_len = PNG.len(),
            ttl = NOW + 3600,
        ))
        .await;
    Some(test_db)
}

fn config() -> Config {
    let mut config = Config::default();
    if let serde_json::Value::Object(map) = json!({"phabricator.base-uri": "http://phab.test/"}) {
        config.push_layer("test", map);
    }
    config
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

async fn get(test_db: &TestDatabase, path: &str, headers: &[(&str, &str)]) -> Response {
    let mut request = Request::get(path);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    send(test_db, request.body(Body::empty()).unwrap()).await
}

async fn bytes(response: Response) -> Vec<u8> {
    body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec()
}

fn header_value<'a>(response: &'a Response, name: &str) -> Option<&'a str> {
    response
        .headers()
        .get(name)
        .map(|value| value.to_str().unwrap())
}

async fn fallback(test_db: &TestDatabase, path: &str, headers: &[(&str, &str)]) -> String {
    let response = get(test_db, path, headers).await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST, "{path}");
    response.headers()[FALLBACK_HEADER]
        .to_str()
        .unwrap()
        .to_owned()
}

async fn page(test_db: &TestDatabase, path: &str, cookie: &str) -> String {
    let response = get(test_db, path, &[("cookie", cookie)]).await;
    let status = response.status();
    let reason = header_value(&response, FALLBACK_HEADER).map(str::to_owned);
    let text = String::from_utf8(bytes(response).await).unwrap();
    assert_eq!(status, StatusCode::OK, "{path}: {reason:?} {text}");
    text
}

const CSP: &str = "default-src 'self' http://phab.test; img-src 'self' http://phab.test data:; \
     style-src 'self' http://phab.test 'unsafe-inline'; script-src 'self' http://phab.test; \
     connect-src 'self'; frame-src 'self'; frame-ancestors 'none'; object-src 'none'; \
     form-action 'self'; base-uri 'none'";

async fn file_data(test_db: &TestDatabase) {
    // A text file shown in the browser: compressed, so PHP sends no
    // length (the service's server adds one; nginx frames PHP's answer
    // in chunks instead).
    let response = get(
        test_db,
        "/file/data/key1xxxxxxxxxxxxxxxx/PHID-FILE-1/notes_v1_.txt",
        &[],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let names: Vec<&str> = response
        .headers()
        .keys()
        .map(axum::http::HeaderName::as_str)
        .collect();
    assert_eq!(
        names,
        [
            "x-frame-options",
            "content-security-policy",
            "referrer-policy",
            "content-type",
            "accept-ranges",
            "cache-control",
            "expires",
            "x-content-type-options",
            "content-length",
        ]
    );
    assert_eq!(
        header_value(&response, "content-type"),
        Some("text/plain; charset=utf-8")
    );
    assert_eq!(header_value(&response, "x-frame-options"), Some("Deny"));
    assert_eq!(
        header_value(&response, "content-security-policy"),
        Some(CSP)
    );
    assert_eq!(
        header_value(&response, "cache-control"),
        Some("max-age=2592000, private")
    );
    assert_eq!(
        header_value(&response, "expires"),
        Some("Thu, 14 Dec 2023 22:13:20 GMT")
    );
    assert_eq!(bytes(response).await, b"hello world, hello files");

    // With gzip, as zlib.output_compression answers; HSTS over HTTPS.
    let response = get(
        test_db,
        "/file/data/@instance/key1xxxxxxxxxxxxxxxx/PHID-FILE-1/x/y",
        &[
            ("accept-encoding", "deflate, gzip"),
            ("x-forwarded-proto", "https"),
        ],
    )
    .await;
    assert_eq!(header_value(&response, "content-encoding"), Some("gzip"));
    assert_eq!(header_value(&response, "vary"), Some("Accept-Encoding"));
    assert_eq!(
        header_value(&response, "strict-transport-security"),
        Some("max-age=0; includeSubdomains; preload")
    );
    let mut text = String::new();
    flate2::read::GzDecoder::new(&bytes(response).await[..])
        .read_to_string(&mut text)
        .unwrap();
    assert_eq!(text, "hello world, hello files");

    // A download without a session: the file's own type and its name.
    let response = get(
        test_db,
        "/file/download/key1xxxxxxxxxxxxxxxx/PHID-FILE-1/notes_v1_.txt",
        &[],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        header_value(&response, "content-type"),
        Some("text/plain; charset=us-ascii")
    );
    assert_eq!(
        header_value(&response, "x-download-options"),
        Some("noopen")
    );
    assert_eq!(
        header_value(&response, "content-disposition"),
        Some(r#"attachment; filename="notes \"v1\".txt""#)
    );
    // With a session, PHP asks first.
    assert_eq!(
        fallback(
            test_db,
            "/file/download/key1xxxxxxxxxxxxxxxx/PHID-FILE-1/notes_v1_.txt",
            &[("cookie", ALICE)],
        )
        .await,
        "the download dialog"
    );
    // The dialog to a workflow request: its form posts to the absolute
    // download URI, so it carries no CSRF token (`phabricator_form()`).
    let response = get(
        test_db,
        "/file/download/key1xxxxxxxxxxxxxxxx/PHID-FILE-1/notes_v1_.txt?__wflow__=true&__ajax__=true",
        &[("cookie", ALICE)],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let text = String::from_utf8(bytes(response).await).unwrap();
    assert!(text.starts_with("for (;;);"), "{text}");
    assert!(
        text.contains(
            r#"action=\"http:\/\/phab.test\/file\/download\/key1xxxxxxxxxxxxxxxx\/PHID-FILE-1\/notes_v1_.txt\""#
        ),
        "{text}"
    );
    assert!(
        text.contains(
            r"Download file \u003cstrong\u003enotes &quot;v1&quot;.txt\u003c\/strong\u003e (24 B)?"
        ),
        "{text}"
    );
    assert!(!text.contains("__csrf__"), "{text}");
    // Its post downloads, without a CSRF token: nothing is written.
    let response = send(
        test_db,
        Request::post("/file/download/key1xxxxxxxxxxxxxxxx/PHID-FILE-1/notes_v1_.txt")
            .header("cookie", ALICE)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        header_value(&response, "content-disposition"),
        Some(r#"attachment; filename="notes \"v1\".txt""#)
    );
    assert_eq!(bytes(response).await, b"hello world, hello files");
    // ...but not for Git LFS.
    let response = get(
        test_db,
        "/file/download/key1xxxxxxxxxxxxxxxx/PHID-FILE-1/notes_v1_.txt",
        &[("cookie", ALICE), ("x-phabricator-request-type", "git-lfs")],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    // A viewable image whatever its policy: the key is the check. Images
    // aren't compressed, may go to a CDN and take ranges.
    let response = get(
        test_db,
        "/file/data/key2xxxxxxxxxxxxxxxx/PHID-FILE-2/shot.png",
        &[("accept-encoding", "gzip")],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header_value(&response, "content-type"), Some("image/png"));
    assert_eq!(
        header_value(&response, "content-length"),
        Some(PNG.len().to_string().as_str())
    );
    assert_eq!(header_value(&response, "content-encoding"), None);
    assert_eq!(
        header_value(&response, "cache-control"),
        Some("max-age=2592000, public")
    );
    assert_eq!(bytes(response).await, PNG);
    let response = get(
        test_db,
        "/file/data/key2xxxxxxxxxxxxxxxx/PHID-FILE-2/shot.png",
        &[("range", "bytes=1-3")],
    )
    .await;
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        header_value(&response, "content-range"),
        Some(format!("bytes 1-3/{}", PNG.len()).as_str())
    );
    assert_eq!(header_value(&response, "content-length"), Some("3"));
    assert_eq!(bytes(response).await, b"PNG");
    let response = get(
        test_db,
        "/file/data/key2xxxxxxxxxxxxxxxx/PHID-FILE-2/shot.png",
        &[("range", "bytes=20-")],
    )
    .await;
    assert_eq!(
        header_value(&response, "content-range"),
        Some(format!("bytes 20-{}/{}", PNG.len() - 1, PNG.len()).as_str())
    );
    assert_eq!(bytes(response).await, &PNG[20..]);
    assert_eq!(
        fallback(
            test_db,
            "/file/data/key2xxxxxxxxxxxxxxxx/PHID-FILE-2/shot.png",
            &[("range", "bytes=99-")],
        )
        .await,
        "an unusual Range"
    );

    // A file browsers don't show is downloaded, here without compression.
    let response = get(
        test_db,
        "/file/data/key3xxxxxxxxxxxxxxxx/PHID-FILE-3/a.zip",
        &[("accept-encoding", "gzip")],
    )
    .await;
    assert_eq!(
        header_value(&response, "content-type"),
        Some("application/zip")
    );
    assert_eq!(header_value(&response, "content-length"), Some("9"));
    assert_eq!(
        header_value(&response, "content-disposition"),
        Some("attachment; filename=\"a.zip\"")
    );

    // PHP's dialogs and 404s.
    for (path, reason) in [
        (
            "/file/data/wrongxxxxxxxxxxxxxxx/PHID-FILE-1/x",
            "a file URI with a wrong key",
        ),
        (
            "/file/data/key4xxxxxxxxxxxxxxxx/PHID-FILE-4/x",
            "a partial upload",
        ),
        (
            "/file/data/key5xxxxxxxxxxxxxxxx/PHID-FILE-5/x",
            "an unknown file",
        ),
        (
            "/file/data/key1xxxxxxxxxxxxxxxx/PHID-FILE-9/x",
            "an unknown file",
        ),
        (
            "/file/data/key1xxxxxxxxxxxxxxxx",
            "a file URI PHP doesn't route",
        ),
    ] {
        assert_eq!(fallback(test_db, path, &[]).await, reason, "{path}");
    }
    let response = send(
        test_db,
        Request::put("/file/download/key1xxxxxxxxxxxxxxxx/PHID-FILE-1/x")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
}

async fn file_pages(test_db: &TestDatabase) {
    let page_text = page(test_db, "/F1", ALICE).await;
    assert!(
        page_text.contains("notes &#34;v1&#34;.txt</h1>"),
        "{page_text}"
    );
    assert!(
        page_text.contains("<pre class=\"file-text\">hello world, hello files</pre>"),
        "{page_text}"
    );
    assert!(
        page_text.contains("<dt>Mime Type</dt><dd>text/plain; charset=us-ascii</dd>"),
        "{page_text}"
    );
    assert!(
        page_text.contains("<dt>Storage Format</dt><dd>Raw Data</dd>"),
        "{page_text}"
    );
    assert!(
        page_text.contains(
            "href=\"http://phab.test/file/data/key1xxxxxxxxxxxxxxxx/PHID-FILE-1/notes_v1_.txt\""
        ),
        "{page_text}"
    );
    // Alice wrote it, so she may edit it.
    assert!(page_text.contains("href=\"/file/edit/1/\""), "{page_text}");
    assert!(page_text.contains("<h2>Size</h2>"), "{page_text}");

    // Root's image: hidden from Alice (PHP's policy page), shown to Root.
    assert_eq!(
        get(test_db, "/F2", &[("cookie", ALICE)]).await.status(),
        StatusCode::FORBIDDEN
    );
    let page_text = page(test_db, "/F2", ROOT).await;
    assert!(
        page_text.contains("<img src=\"http://phab.test/file/data/"),
        "{page_text}"
    );
    assert!(page_text.contains("640px × 480px"), "{page_text}");
    assert!(
        page_text.contains("<dt>Attributes</dt><dd>Image, Can CDN</dd>"),
        "{page_text}"
    );
    let page_text = page(test_db, "/file/view/3/", ROOT).await;
    assert!(
        page_text.contains("<li class=\"tag\">Temporary</li>"),
        "{page_text}"
    );
    assert!(page_text.contains("Download File"), "{page_text}");

    let response = get(test_db, "/file/info/PHID-FILE-1/", &[("cookie", ALICE)]).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        header_value(&response, "location"),
        Some("http://phab.test/F1")
    );
    let response = get(test_db, "/F5", &[("cookie", ALICE)]).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    // The lists: Root's explicit uploads, then everything Alice sees.
    let list = page(test_db, "/file/", ROOT).await;
    assert!(list.contains("<h1>Authored</h1>"), "{list}");
    assert!(list.contains("/file/info/PHID-FILE-2/"), "{list}");
    assert!(!list.contains("/file/info/PHID-FILE-3/"), "{list}");
    assert!(!list.contains("/file/info/PHID-FILE-1/"), "{list}");
    let list = page(test_db, "/file/query/all/", ALICE).await;
    assert!(list.contains("/file/info/PHID-FILE-1/"), "{list}");
    assert!(list.contains("/file/info/PHID-FILE-3/"), "{list}");
    assert!(!list.contains("/file/info/PHID-FILE-2/"), "{list}");
    assert!(!list.contains("PHID-FILE-5"), "{list}");
    assert!(
        list.contains("Uploaded by <a href=\"/p/alice/\">alice</a> on 1970-01-01 00:01 UTC"),
        "{list}"
    );
    assert_eq!(
        fallback(test_db, "/file/query/abcdef/", &[("cookie", ALICE)]).await,
        "a saved file query"
    );
    assert_eq!(
        fallback(test_db, "/file/?authorPHIDs=x", &[("cookie", ALICE)]).await,
        "a search query"
    );

    // Root's image is hidden from Alice, until it is a thumbnail of F1.
    assert_eq!(
        get(test_db, "/file/transforms/2/", &[("cookie", ALICE)])
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    test_db
        .execute(
            "INSERT INTO `{ns}_file`.file_transformedfile (originalPHID, transform, \
               transformedPHID, dateCreated, dateModified) VALUES \
             ('PHID-FILE-1', 'thumbgrid', 'PHID-FILE-2', 1, 1)",
        )
        .await;
    let page_text = page(test_db, "/file/transforms/2/", ROOT).await;
    assert!(page_text.contains("shot.png Transforms"), "{page_text}");
    assert!(
        page_text.contains(
            "<td>thumbgrid</td><td><a href=\"/F1\">F1: notes &quot;v1&quot;.txt</a></td>"
        ),
        "{page_text}"
    );
    assert!(
        page_text
            .contains("/file/xform/thumbgrid/PHID-FILE-2/key2xxxxxxxxxxxxxxxx/?regenerate=true"),
        "{page_text}"
    );
    assert!(
        page_text.contains("Profile (400px × 400px) (Image will be Public)"),
        "{page_text}"
    );
    let page_text = page(test_db, "/file/transforms/1/", ALICE).await;
    assert!(
        page_text.contains("This file was not created by transforming another file."),
        "{page_text}"
    );
    assert!(
        page_text.contains("<td><a href=\"/F2\">F2: shot.png</a></td>"),
        "{page_text}"
    );
    assert!(!page_text.contains("Regenerate"), "{page_text}");
    assert!(page_text.contains("<em>No</em>"), "{page_text}");
    let response = get(test_db, "/file/transforms/99/", &[("cookie", ALICE)]).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

/// `/file/xform/...`, once `file_pages()` made F2 the thumbnail of F1.
async fn transforms_made(test_db: &TestDatabase) {
    // No session needed: the key is the check.
    let response = get(
        test_db,
        "/file/xform/thumbgrid/PHID-FILE-1/key1xxxxxxxxxxxxxxxx/",
        &[],
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        header_value(&response, "location"),
        Some("http://phab.test/file/data/key2xxxxxxxxxxxxxxxx/PHID-FILE-2/shot.png")
    );
    assert_eq!(header_value(&response, "cache-control"), Some("no-store"));
    let response = get(
        test_db,
        "/file/xform/@instance/thumbgrid/PHID-FILE-1/key1xxxxxxxxxxxxxxxx/",
        &[],
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    for (path, reason) in [
        (
            "/file/xform/preview/PHID-FILE-1/key1xxxxxxxxxxxxxxxx/",
            "a transform not made yet",
        ),
        (
            "/file/xform/thumbgrid/PHID-FILE-1/key1xxxxxxxxxxxxxxxx/?regenerate=true",
            "a transform to regenerate",
        ),
        (
            "/file/xform/thumbgrid/PHID-FILE-1/wrong/",
            "a transform URI with a wrong key",
        ),
        (
            "/file/xform/thumbgrid/PHID-FILE-9/key1xxxxxxxxxxxxxxxx/",
            "an unknown file",
        ),
        (
            "/file/xform/thumbgrid/PHID-FILE-1/",
            "a transform URI PHP doesn't route",
        ),
    ] {
        assert_eq!(fallback(test_db, path, &[]).await, reason, "{path}");
    }
    transforms_set_anonymous_sessions(test_db).await;
}

/// `wip/system-tail-5`: `willBeginExecution()` gives a request without a
/// session cookie an anonymous session, set as a cookie on the hosts which
/// may set cookies: on a public install, the token Rust makes; a private
/// install's is PHP's; a session cookie, or another host, sets none.
async fn transforms_set_anonymous_sessions(test_db: &TestDatabase) {
    let path = "/file/xform/thumbgrid/PHID-FILE-1/key1xxxxxxxxxxxxxxxx/";
    let send_public = |public: bool, host: &'static str, cookie: Option<&'static str>| async move {
        let mut config = config();
        config.push_layer(
            "public",
            serde_json::Map::from_iter([("policy.allow-public".to_owned(), json!(public))]),
        );
        let state = Arc::new(State {
            database: test_db.database().clone(),
            remarkup: phab_web::remarkup::new_engine(&config),
            config,
        });
        let mut request = Request::get(path).header("host", host);
        if let Some(cookie) = cookie {
            request = request.header("cookie", cookie);
        }
        phab_web::router::<State>()
            .layer(axum::Extension(Arc::clone(&state)))
            .with_state(state)
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap()
    };
    let response = send_public(true, "phab.test", None).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let cookie = header_value(&response, "set-cookie").unwrap_or_default();
    assert!(cookie.starts_with("phsid=A%2F"), "{cookie}");
    assert!(cookie.contains("domain=phab.test"), "{cookie}");
    for (public, host, cookie) in [
        (true, "phab.test", Some("phsid=A%2Fsomething")),
        (true, "files.elsewhere.test", None),
        (false, "phab.test", Some("phsid=A%2Fsomething")),
    ] {
        let response = send_public(public, host, cookie).await;
        assert_eq!(response.status(), StatusCode::FOUND, "{host} {cookie:?}");
        assert!(
            header_value(&response, "set-cookie").is_none(),
            "{host} {cookie:?}"
        );
    }
    let response = send_public(false, "phab.test", None).await;
    assert_eq!(
        header_value(&response, FALLBACK_HEADER),
        Some("the anonymous session of a private install")
    );
}

/// The `markup` of an Ajax answer of `/file/document/...`.
async fn document_markup(test_db: &TestDatabase, request: Request<Body>) -> String {
    let response = send(test_db, request).await;
    let reason = header_value(&response, FALLBACK_HEADER).map(str::to_owned);
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let text = String::from_utf8(bytes(response).await).unwrap();
    let json: serde_json::Value =
        serde_json::from_str(text.strip_prefix("for (;;);").unwrap()).unwrap();
    assert_eq!(json["error"], serde_json::Value::Null, "{text}");
    json["payload"]["markup"].as_str().unwrap().to_owned()
}

/// An Ajax request of PHP's file page (`JX.Request`).
fn ajax(path: &str, cookie: &str) -> Request<Body> {
    Request::post(path)
        .header("cookie", cookie)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from("__ajax__=true&__metablock__=3"))
        .unwrap()
}

/// `/file/document/...`: the Ajax answers and the standalone page.
async fn documents(test_db: &TestDatabase) {
    let markup = document_markup(test_db, ajax("/file/document/hexdump/PHID-FILE-1/", ALICE)).await;
    assert_eq!(
        markup,
        "<div class=\"document-engine-hexdump PhabricatorMonospaced\">00000000  \
         68 65 6c 6c 6f 20 77 6f  72 6c 64 2c 20 68 65 6c  hello world, hel\n00000010  \
         6c 6f 20 66 69 6c 65 73                           lo files        </div>"
    );
    let markup = document_markup(test_db, ajax("/file/document/void/PHID-FILE-1/", ALICE)).await;
    assert_eq!(
        markup,
        "<div class=\"document-engine-message\">No document engine can render the contents \
         of this file.</div>"
    );
    let markup = document_markup(test_db, ajax("/file/document/image/PHID-FILE-2/", ROOT)).await;
    assert_eq!(
        markup,
        "<div class=\"document-engine-image\"><a href=\"http://phab.test/file/data/\
         key2xxxxxxxxxxxxxxxx/PHID-FILE-2/shot.png\" rel=\"noreferrer\"><img alt=\"shot.png \
         (480\u{d7}640 px, 21 B)\" src=\"http://phab.test/file/data/key2xxxxxxxxxxxxxxxx/\
         PHID-FILE-2/shot.png\" /></a></div>"
    );
    // A notebook (of Markdown, which doesn't go to Pygments).
    let notebook =
        r#"{"nbformat": 4, "cells": [{"cell_type": "markdown", "source": ["x = 1 < 2, ", "y"]}]}"#;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_file`.file_storageblob (id, data, dateCreated, dateModified) \
             VALUES (6, '{notebook}', 1, 1); \
             INSERT INTO `{{ns}}_file`.file (id, phid, name, mimeType, byteSize, storageEngine, \
               storageFormat, storageHandle, dateCreated, dateModified, authorPHID, secretKey, \
               metadata, mailKey, viewPolicy, isPartial, isDeleted, ttl, isExplicitUpload) VALUES \
             (6, 'PHID-FILE-6', 'a.ipynb', 'application/json', {}, 'blob', 'raw', '6', 600, \
               600, 'PHID-USER-alice', 'key6xxxxxxxxxxxxxxxx', '{{}}', 'k', 'users', 0, 0, \
               NULL, 1)",
            notebook.len()
        ))
        .await;
    let markup = document_markup(test_db, ajax("/file/document/jupyter/PHID-FILE-6/", ALICE)).await;
    assert_eq!(
        markup,
        "<div class=\"document-engine-jupyter\"><table class=\"jupyter-notebook\"><tr><td \
         class=\"jupyter-label\"></td><td><div class=\"jupyter-cell-markdown\">x = 1 &lt; 2, \
         y</div></td></tr></table></div>"
    );
    // Text which isn't JSON can't be a notebook, nor text an image: PHP's
    // error.
    for engine in ["jupyter", "image"] {
        let markup = document_markup(
            test_db,
            ajax(&format!("/file/document/{engine}/PHID-FILE-1/"), ALICE),
        )
        .await;
        assert!(
            markup.starts_with("<div class=\"document-engine-error\">")
                && markup.ends_with(&format!(
                    " The engine (&quot;{engine}&quot;) is unknown, or unable to render this \
                     document.</div>"
                )),
            "{markup}"
        );
    }
    // The source engine highlights the text.
    let markup = document_markup(test_db, ajax("/file/document/source/PHID-FILE-1/", ALICE)).await;
    assert!(markup.contains("hello world, hello files"), "{markup}");
    // A file which doesn't exist: PHP's error.
    let markup =
        document_markup(test_db, ajax("/file/document/source/PHID-FILE-404/", ALICE)).await;
    assert!(
        markup.ends_with(
            " This file (&quot;PHID-FILE-404&quot;) does not exist or could not be loaded.</div>"
        ),
        "{markup}"
    );
    // Text which isn't JSON: PHP explains it with `PhutilJSONParser`'s
    // message, over the text.
    let markup = document_markup(test_db, ajax("/file/document/json/PHID-FILE-1/", ALICE)).await;
    assert!(
        markup.contains(
            "<div class=\"document-engine-error\">This document is not valid JSON: Parse error \
             on line 1 at column 0: Expected one of: &#039;STRING&#039;, &#039;NUMBER&#039;, \
             &#039;NULL&#039;, &#039;TRUE&#039;, &#039;FALSE&#039;, &#039;{&#039;, \
             &#039;[&#039;</div>"
        ) && markup.contains("hello world, hello files"),
        "{markup}"
    );

    // The standalone page.
    let page_text = page(test_db, "/file/document/source/PHID-FILE-1/", ALICE).await;
    assert!(page_text.contains("<h1>Document</h1>"), "{page_text}");
    assert!(
        page_text.contains("<pre class=\"file-text\">hello world, hello files</pre>"),
        "{page_text}"
    );
    let page_text = page(test_db, "/file/document/image/PHID-FILE-1/", ALICE).await;
    assert!(
        page_text.contains(
            "The engine (&quot;image&quot;) is unknown, or unable to render this document."
        ),
        "{page_text}"
    );
    let page_text = page(test_db, "/file/document/source/PHID-FILE-9/", ALICE).await;
    assert!(
        page_text
            .contains("This file (&quot;PHID-FILE-9&quot;) does not exist or could not be loaded."),
        "{page_text}"
    );
    assert_eq!(
        fallback(
            test_db,
            "/file/document/source/PHID-FILE-1/?encode=latin1",
            &[("cookie", ALICE)]
        )
        .await,
        "encoding and highlighting settings"
    );
}

/// A CSRF token of the session `token` of `phid`.
async fn csrf_token(test_db: &TestDatabase, phid: &str, token: &str) -> String {
    use phab_auth::csrf::{self, CsrfSecret};
    let phab_auth::Outcome::Done(key) = csrf::load_key(test_db.database()).await.unwrap() else {
        panic!("no CSRF key");
    };
    // `accountSecret` is a `binary(64)`: "s", padded with zeros.
    let account_secret = format!("s{}", "\0".repeat(63));
    let secret = CsrfSecret::for_session(
        &phab_core::Phid::new(phid),
        &account_secret,
        &session_key(token),
    );
    csrf::new_token(&secret, &key, NOW).unwrap()
}

/// Posts `pairs` as the session `cookie`.
async fn post_form(
    test_db: &TestDatabase,
    path: &str,
    cookie: &str,
    pairs: &[(&str, &str)],
) -> Response {
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish();
    send(
        test_db,
        Request::post(path)
            .header("cookie", cookie)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap(),
    )
    .await
}

/// The curtain's dialogs, with F1 attached to Alice and F3 referenced.
async fn curtain_dialogs(test_db: &TestDatabase) {
    test_db
        .execute(
            "INSERT INTO `{ns}_file`.file_attachment (objectPHID, filePHID, attacherPHID, \
               attachmentMode, dateCreated, dateModified) VALUES \
             ('PHID-USER-alice', 'PHID-FILE-1', NULL, 'attach', 1, 1), \
             ('PHID-USER-alice', 'PHID-FILE-3', NULL, 'reference', 2, 2)",
        )
        .await;
    let list = page(test_db, "/file/ui/curtain/list/PHID-USER-alice/", ALICE).await;
    assert!(list.contains("<h1>Referenced Files</h1>"), "{list}");
    let (newest, oldest) = (
        list.find("F3: a.zip").unwrap(),
        list.find("F1: notes &#34;v1&#34;.txt").unwrap(),
    );
    assert!(newest < oldest, "{list}");
    let response = get(
        test_db,
        "/file/ui/curtain/list/PHID-USER-nobody/",
        &[("cookie", ALICE)],
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        fallback(
            test_db,
            "/file/ui/curtain/list/PHID-PSTE-x/",
            &[("cookie", ALICE)]
        )
        .await,
        "objects of a type Rust doesn't load"
    );
    // A post shows the list again, as PHP's controller does.
    let response = post_form(
        test_db,
        "/file/ui/curtain/list/PHID-USER-alice/",
        ALICE,
        &[("x", "1")],
    )
    .await;
    assert_eq!(header_value(&response, FALLBACK_HEADER), None);
    assert_eq!(response.status(), StatusCode::OK);

    let dialog = page(
        test_db,
        "/file/ui/detach/PHID-USER-alice/PHID-FILE-1/",
        ALICE,
    )
    .await;
    assert!(
        dialog.contains(
            "<p>Detach the file <strong><a href=\"/F1\">F1: notes &quot;v1&quot;.txt</a>\
             </strong> from the object <strong><a href=\"/p/alice/\">alice</a></strong>?</p>"
        ),
        "{dialog}"
    );
    assert!(dialog.contains("<button type=\"submit\">Detach File</button>"));
    let dialog = page(
        test_db,
        "/file/ui/detach/PHID-USER-alice/PHID-FILE-3/",
        ALICE,
    )
    .await;
    assert!(dialog.contains("but not attached to it, so it can not be detached."));
    let dialog = page(
        test_db,
        "/file/ui/detach/PHID-USER-root/PHID-FILE-1/",
        ALICE,
    )
    .await;
    assert!(dialog.contains("is not attached to the object"), "{dialog}");
    let token = csrf_token(test_db, "PHID-USER-alice", "alice-token").await;
    let form = [
        ("__form__", "1"),
        ("__dialog__", "1"),
        ("__csrf__", token.as_str()),
    ];
    let response = post_form(
        test_db,
        "/file/ui/detach/PHID-USER-alice/PHID-FILE-1/",
        ALICE,
        &form,
    )
    .await;
    assert_eq!(
        header_value(&response, FALLBACK_HEADER),
        Some("detaching files through the object's editor")
    );
    let response = post_form(
        test_db,
        "/file/ui/detach/PHID-USER-alice/PHID-FILE-1/",
        ALICE,
        &[("__form__", "1"), ("__dialog__", "1"), ("__csrf__", "nope")],
    )
    .await;
    assert_eq!(
        header_value(&response, FALLBACK_HEADER),
        Some("invalid CSRF tokens")
    );
    // PHP's workflow: users' links show their availability (PHP's); the
    // confirmed post goes to PHP.
    assert_eq!(
        fallback(
            test_db,
            "/file/ui/detach/PHID-USER-alice/PHID-FILE-1/?__wflow__=true&__ajax__=true",
            &[("cookie", ALICE)]
        )
        .await,
        "files attached to users"
    );
    let mut workflow = form.to_vec();
    workflow.extend([("__wflow__", "true"), ("__ajax__", "true")]);
    let response = post_form(
        test_db,
        "/file/ui/detach/PHID-USER-alice/PHID-FILE-1/",
        ALICE,
        &workflow,
    )
    .await;
    assert_eq!(
        header_value(&response, FALLBACK_HEADER),
        Some("files attached to users")
    );

    let path = "/file/ui/curtain/attach/PHID-USER-alice/PHID-FILE-3/";
    let dialog = page(test_db, path, ALICE).await;
    assert!(
        dialog.contains("Do you want to attach the file"),
        "{dialog}"
    );
    let response = post_form(test_db, path, ALICE, &form).await;
    assert_eq!(response.status(), StatusCode::OK);
    let dialog = String::from_utf8(bytes(response).await).unwrap();
    assert!(dialog.contains("Confirm File Attachment"), "{dialog}");
    assert!(
        dialog.contains("<input type=\"hidden\" name=\"confirm\" value=\"1\">"),
        "{dialog}"
    );
    let mut confirmed = form.to_vec();
    confirmed.push(("confirm", "1"));
    let response = post_form(test_db, path, ALICE, &confirmed).await;
    assert_eq!(
        header_value(&response, FALLBACK_HEADER),
        Some("attaching files through the object's editor")
    );
    let dialog = page(
        test_db,
        "/file/ui/curtain/attach/PHID-USER-alice/PHID-FILE-1/",
        ALICE,
    )
    .await;
    assert!(
        dialog.contains("is already attached to the object"),
        "{dialog}"
    );
    let response = get(
        test_db,
        "/file/ui/curtain/attach/PHID-USER-root/PHID-FILE-1/",
        &[("cookie", ALICE)],
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    // The attachment of a file which no longer exists (a temporary file
    // the collector deleted): its detach dialog is the policy exception
    // of the rejected attachment, which has no PHID ("Unknown Object
    // (VOID)").
    test_db
        .execute(
            "INSERT INTO `{ns}_file`.file_attachment (objectPHID, filePHID, attacherPHID, \
               attachmentMode, dateCreated, dateModified) VALUES \
             ('PHID-USER-alice', 'PHID-FILE-missing', NULL, 'attach', 3, 3); \
             INSERT INTO `{ns}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES \
             (1, 'Secret', 'PHID-DREV-1', 'needs-review', '', '', 'PHID-USER-root', 1, 1, \
               '{}', 'k', 'PHID-USER-root', 'PHID-USER-root', NULL, '{}', 'PHID-DIFF-1')",
        )
        .await;
    let response = get(
        test_db,
        "/file/ui/detach/PHID-USER-alice/PHID-FILE-missing/",
        &[("cookie", ALICE)],
    )
    .await;
    assert_eq!(header_value(&response, FALLBACK_HEADER), None);
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let dialog = String::from_utf8(bytes(response).await).unwrap();
    assert!(dialog.contains("Unknown Object (VOID)"), "{dialog}");
    // Its policy (`getMostOpenPolicy()`): `styles.rs`.
    // A file which exists and which Alice can't see (Root's F6),
    // referenced by a revision she sees: it may be visible through other
    // objects, PHP's.
    test_db
        .execute(
            "INSERT INTO `{ns}_file`.file_attachment (objectPHID, filePHID, attacherPHID, \
               attachmentMode, dateCreated, dateModified) VALUES \
             ('PHID-DREV-3', 'PHID-FILE-96', NULL, 'reference', 4, 4); \
             INSERT INTO `{ns}_file`.file (id, phid, name, mimeType, byteSize, storageEngine, \
               storageFormat, storageHandle, dateCreated, dateModified, authorPHID, secretKey, \
               metadata, mailKey, viewPolicy, isPartial, isDeleted, ttl, isExplicitUpload) \
             VALUES (96, 'PHID-FILE-96', 'secret.txt', 'text/plain', 24, 'blob', 'raw', '1', 600, \
               600, 'PHID-USER-root', 'key96xxxxxxxxxxxxxxx', '{}', 'k', 'no-one', 0, 0, NULL, 1); \
             INSERT INTO `{ns}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES \
             (3, 'Open', 'PHID-DREV-3', 'needs-review', '', '', 'PHID-USER-root', 1, 1, \
               '{}', 'k', 'users', 'users', NULL, '{}', 'PHID-DIFF-3')",
        )
        .await;
    assert_eq!(
        fallback(
            test_db,
            "/file/ui/detach/PHID-DREV-3/PHID-FILE-96/",
            &[("cookie", ALICE)]
        )
        .await,
        "files visible through their objects"
    );
    test_db
        .execute(
            "DELETE FROM `{ns}_file`.file_attachment WHERE filePHID = 'PHID-FILE-96'; \
             DELETE FROM `{ns}_file`.file WHERE id = 96; \
             DELETE FROM `{ns}_differential`.differential_revision WHERE id = 3",
        )
        .await;
    // An object the viewer can't see: its policy exception, as
    // `executeOne()` raises it; one which doesn't exist: 404.
    for path in [
        "/file/ui/curtain/list/PHID-DREV-1/",
        "/file/ui/detach/PHID-DREV-1/PHID-FILE-1/",
        "/file/ui/curtain/attach/PHID-DREV-1/PHID-FILE-1/",
    ] {
        let response = get(test_db, path, &[("cookie", ALICE)]).await;
        assert_eq!(header_value(&response, FALLBACK_HEADER), None, "{path}");
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
    }
    let response = get(
        test_db,
        "/file/ui/curtain/list/PHID-DREV-2/",
        &[("cookie", ALICE)],
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    // Spaces: a project in one Alice can't see isn't loaded at all
    // (`buildSpacesWhereClause()`): 404, not the policy exception.
    // Revisions have no space in this fork: the hidden revision's
    // exception stays (the spaces query once failed on them).
    test_db
        .execute(
            "INSERT INTO `{ns}_spaces`.spaces_namespace (id, phid, namespaceName, viewPolicy, \
               editPolicy, isDefaultNamespace, dateCreated, dateModified, description, \
               isArchived) VALUES \
             (1, 'PHID-SPCE-default', 'Default', 'users', 'users', 1, 1, 1, '', 0), \
             (2, 'PHID-SPCE-secret', 'Secret', 'no-one', 'no-one', NULL, 1, 1, '', 0); \
             INSERT INTO `{ns}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
               hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
               projectPathKey, properties, subtype, primarySlug, spacePHID) VALUES \
             (91, 'Spaced', 'PHID-PROJ-spaced', 'x', 1, 1, '0', 'users', 'users', 'users', \
               'project', 'blue', 'k', 0, 0, 0, 'c', 0, 'k091', '{}', 'default', 'spaced', \
               'PHID-SPCE-secret')",
        )
        .await;
    for (path, status) in [
        (
            "/file/ui/curtain/list/PHID-PROJ-spaced/",
            StatusCode::NOT_FOUND,
        ),
        ("/file/ui/curtain/list/PHID-DREV-1/", StatusCode::FORBIDDEN),
    ] {
        let response = get(test_db, path, &[("cookie", ALICE)]).await;
        assert_eq!(header_value(&response, FALLBACK_HEADER), None, "{path}");
        assert_eq!(response.status(), status, "{path}");
    }
    test_db
        .execute(
            "DELETE FROM `{ns}_spaces`.spaces_namespace; \
             DELETE FROM `{ns}_project`.project WHERE id = 91",
        )
        .await;
    // A build log of a target the viewer can't see is dropped, not
    // rejected: 404 too, the log existing or not.
    let response = get(
        test_db,
        "/file/ui/curtain/list/PHID-HMCL-x/",
        &[("cookie", ALICE)],
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    test_db
        .execute(
            "DELETE FROM `{ns}_file`.file_attachment WHERE filePHID = 'PHID-FILE-missing'; \
             DELETE FROM `{ns}_differential`.differential_revision WHERE id = 1",
        )
        .await;
}

/// The icon picker.
async fn icon_sets(test_db: &TestDatabase) {
    let dialog = page(test_db, "/file/iconset/dashboards/select/", ALICE).await;
    assert!(dialog.contains("Choose Dashboard Icon"), "{dialog}");
    assert!(
        dialog.contains("Choose &quot;Apple Blueberry&quot; Icon"),
        "{dialog}"
    );
    let dialog = page(test_db, "/file/iconset/projects/select/?icon=tag", ALICE).await;
    assert!(
        dialog.contains("<button class=\"icon-button selected\" name=\"icon\" value=\"tag\""),
        "{dialog}"
    );
    assert!(!dialog.contains("value=\"milestone\""), "{dialog}");
    let response = get(test_db, "/file/iconset/nope/select/", &[("cookie", ALICE)]).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        fallback(
            test_db,
            "/file/iconset/calendar/select/",
            &[("cookie", ALICE)]
        )
        .await,
        "the Calendar icons"
    );

    // A chosen icon: PHP's Ajax answer.
    let token = csrf_token(test_db, "PHID-USER-alice", "alice-token").await;
    let response = post_form(
        test_db,
        "/file/iconset/people/select/",
        ALICE,
        &[
            ("__form__", "1"),
            ("__csrf__", token.as_str()),
            ("__ajax__", "true"),
            ("__wflow__", "true"),
            ("__metablock__", "7"),
            ("icon", "spy"),
        ],
    )
    .await;
    let reason = header_value(&response, FALLBACK_HEADER).map(str::to_owned);
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let text = String::from_utf8(bytes(response).await).unwrap();
    assert!(
        text.starts_with(
            "for (;;);{\"error\":null,\"payload\":{\"value\":\"spy\",\"display\":\"\\u003cspan\\u003e\
             \\u003cspan class=\\\"visual-only phui-icon-view phui-font-fa fa-user-secret\\\" \
             data-meta=\\\"7_0\\\" aria-hidden=\\\"true\\\"\\u003e\\u003c\\/span\\u003e Spy\\u003c\\/span\\u003e\"},\
             \"javelin_metadata\":[[]],\"javelin_resources\":["
        ),
        "{text}"
    );
    let response = post_form(
        test_db,
        "/file/iconset/people/select/",
        ALICE,
        &[("__form__", "1"), ("__csrf__", "nope"), ("icon", "spy")],
    )
    .await;
    assert_eq!(
        header_value(&response, FALLBACK_HEADER),
        Some("invalid CSRF tokens")
    );
}

/// The rows of a query of one string column (`CONCAT_WS('|', ...)`).
async fn rows_of(test_db: &TestDatabase, sql: &str) -> Vec<String> {
    use phab_db::sqlx::Row as _;
    let sql = sql.replace("{ns}", test_db.database().namespace());
    phab_db::sqlx::query(&sql)
        .fetch_all(test_db.database().pool())
        .await
        .unwrap()
        .iter()
        .map(|row| String::from_utf8(row.get::<Vec<u8>, _>(0)).unwrap())
        .collect()
}

/// Deleting F3, Root's download.
async fn deletes(test_db: &TestDatabase) {
    let dialog = page(test_db, "/file/delete/3/", ROOT).await;
    assert!(dialog.contains("Really delete file?"), "{dialog}");
    assert!(
        dialog.contains("<p>Permanently delete \"a.zip\"? This action can not be undone.</p>"),
        "{dialog}"
    );
    // Alice can see it, not edit it: the policy exception.
    assert_eq!(
        get(test_db, "/file/delete/3/", &[("cookie", ALICE)])
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let response = get(test_db, "/file/delete/5/", &[("cookie", ROOT)]).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = post_form(
        test_db,
        "/file/delete/3/",
        ROOT,
        &[("__form__", "1"), ("__csrf__", "nope")],
    )
    .await;
    assert_eq!(
        header_value(&response, FALLBACK_HEADER),
        Some("invalid CSRF tokens")
    );

    let token = csrf_token(test_db, "PHID-USER-root", "root-token").await;
    let response = post_form(
        test_db,
        "/file/delete/3/",
        ROOT,
        &[("__form__", "1"), ("__csrf__", token.as_str())],
    )
    .await;
    let reason = header_value(&response, FALLBACK_HEADER).map(str::to_owned);
    assert_eq!(response.status(), StatusCode::FOUND, "{reason:?}");
    assert_eq!(
        header_value(&response, "location"),
        Some("http://phab.test/file/")
    );
    assert_eq!(
        rows_of(
            test_db,
            "SELECT CONCAT_WS('|', isDeleted, metadata, dateModified) \
             FROM `{ns}_file`.file WHERE id = 3"
        )
        .await,
        [format!("1|[]|{NOW}")]
    );
    let transactions = rows_of(
        test_db,
        "SELECT CONCAT_WS('|', authorPHID, transactionType, oldValue, newValue, contentSource) \
         FROM `{ns}_file`.file_transaction WHERE objectPHID = 'PHID-FILE-3'",
    )
    .await;
    assert_eq!(
        transactions,
        ["PHID-USER-root|file:delete|\"active\"|true|{\"source\":\"web\",\"params\":[]}"]
    );
    let tasks = rows_of(
        test_db,
        "SELECT CONCAT_WS('|', t.taskClass, t.priority, d.data) FROM `{ns}_worker`.worker_activetask t \
         JOIN `{ns}_worker`.worker_taskdata d ON d.id = t.dataID ORDER BY t.id",
    )
    .await;
    assert_eq!(tasks.len(), 2, "{tasks:?}");
    assert_eq!(
        tasks[0],
        "FileDeletionWorker|3000|{\"objectPHID\":\"PHID-FILE-3\"}"
    );
    assert!(
        tasks[1].starts_with(
            "PhabricatorApplicationTransactionPublishWorker|1000|{\"objectPHID\":\"PHID-FILE-3\",\
             \"actorPHID\":\"PHID-USER-root\",\"xactionPHIDs\":[\"PHID-XACT-FILE-"
        ),
        "{tasks:?}"
    );
    assert!(
        tasks[1].contains(
            "\"mailToPHIDs\":[\"PHID-USER-root\",\"PHID-USER-root\"],\"mailCCPHIDs\":[],\
             \"feedNotifyPHIDs\":[\"PHID-USER-root\"],\"feedRelatedPHIDs\":[\"PHID-FILE-3\",\
             \"PHID-USER-root\"],\"feedShouldPublish\":true,\"mailShouldSend\":true"
        ),
        "{tasks:?}"
    );
    // Deleted now.
    let response = get(test_db, "/file/delete/3/", &[("cookie", ROOT)]).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

/// Editing F1, Alice's text file.
async fn edits(test_db: &TestDatabase) {
    // Attached to a user, F1 would need a policy Rust doesn't load.
    test_db
        .execute("DELETE FROM `{ns}_file`.file_attachment WHERE objectPHID = 'PHID-USER-alice'")
        .await;
    let form = page(test_db, "/file/edit/1/", ALICE).await;
    assert!(form.contains("Edit File: notes &#34;v1&#34;.txt"), "{form}");
    assert!(form.contains("name=\"policy.view\""), "{form}");
    assert_eq!(
        get(test_db, "/file/edit/2/", &[("cookie", ALICE)])
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fallback(test_db, "/file/edit/5/", &[("cookie", ROOT)]).await,
        "deleted files"
    );
    let token = csrf_token(test_db, "PHID-USER-alice", "alice-token").await;
    let post = |pairs: Vec<(&'static str, String)>| {
        let token = token.clone();
        async move {
            let mut all = vec![
                ("__form__", "1".to_owned()),
                ("__csrf__", token),
                ("editEngine", "true".to_owned()),
            ];
            all.extend(pairs);
            let pairs: Vec<(&str, &str)> = all
                .iter()
                .map(|(key, value)| (*key, value.as_str()))
                .collect();
            post_form(test_db, "/file/edit/1/", ALICE, &pairs).await
        }
    };
    let fields = |name: &str, alt: &str, policy: &str| {
        vec![
            ("name", name.to_owned()),
            ("alt", alt.to_owned()),
            ("policy.view", policy.to_owned()),
        ]
    };

    // Without effect: the file is saved all the same (its row and a
    // publish task), without a transaction.
    let response = post(fields("notes \"v1\".txt", "", "users")).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        rows_of(
            test_db,
            "SELECT CONCAT(COUNT(*)) FROM `{ns}_file`.file_transaction \
             WHERE objectPHID = 'PHID-FILE-1'"
        )
        .await,
        ["0"]
    );
    assert_eq!(
        rows_of(
            test_db,
            "SELECT CONCAT(COUNT(*)) FROM `{ns}_worker`.worker_activetask \
             WHERE objectPHID = 'PHID-FILE-1' \
             AND taskClass = 'PhabricatorApplicationTransactionPublishWorker'"
        )
        .await,
        ["1"]
    );
    // The form's subscribers: `+` and `-` against the posted initial
    // tokens; others than users, users who don't exist and tokens which
    // aren't the subscribers any more are PHP's.
    let subscribers = |phids: &[&str], initial: &[&str]| {
        let mut pairs = fields("notes \"v1\".txt", "", "users");
        pairs.extend(
            phids
                .iter()
                .map(|phid| ("subscriberPHIDs[]", (*phid).to_owned())),
        );
        pairs.extend(
            initial
                .iter()
                .map(|phid| ("subscriberPHIDs.initial[]", (*phid).to_owned())),
        );
        pairs
    };
    for (phids, initial, reason) in [
        (
            &["PHID-PROJ-x"][..],
            &[][..],
            "subscribers other than users",
        ),
        (
            &["PHID-USER-nobody"][..],
            &[][..],
            "subscribers who don't exist",
        ),
        (&[][..], &["PHID-USER-root"][..], "subscriber changes"),
    ] {
        let response = post(subscribers(phids, initial)).await;
        assert_eq!(header_value(&response, FALLBACK_HEADER), Some(reason));
    }
    // More tokens than PHP's `max_input_vars` reads: PHP's, at once (40,000:
    // the test router keeps axum's 2 MiB body limit, the server 32 MiB).
    let started = std::time::Instant::now();
    let many: Vec<String> = (0..40_000).map(|_| "PHID-USER-root".to_owned()).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let response = post(subscribers(&[], &many[..])).await;
    assert_eq!(
        header_value(&response, FALLBACK_HEADER),
        Some("more tokens than PHP reads")
    );
    let response = post(subscribers(&many[..], &[])).await;
    assert_eq!(
        header_value(&response, FALLBACK_HEADER),
        Some("more tokens than PHP reads")
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    let subscriber_rows = || {
        rows_of(
            test_db,
            "SELECT CONCAT_WS('|', oldValue, newValue) FROM `{ns}_file`.file_transaction \
             WHERE objectPHID = 'PHID-FILE-1' AND transactionType = 'core:subscribers' \
             ORDER BY id",
        )
    };
    let edges = || {
        rows_of(
            test_db,
            "SELECT dst FROM `{ns}_file`.edge WHERE src = 'PHID-FILE-1' AND type = 21",
        )
    };
    let response = post(subscribers(&["PHID-USER-root"], &[])).await;
    let reason = header_value(&response, FALLBACK_HEADER).map(str::to_owned);
    assert_eq!(response.status(), StatusCode::FOUND, "{reason:?}");
    assert_eq!(subscriber_rows().await, ["[]|[\"PHID-USER-root\"]"]);
    assert_eq!(edges().await, ["PHID-USER-root"]);
    // Posted again from the same form: without effect.
    let response = post(subscribers(&["PHID-USER-root"], &["PHID-USER-root"])).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(subscriber_rows().await.len(), 1);
    // Removed: Root stays in "Cc" and is the "removed" stamp.
    let response = post(subscribers(&[], &["PHID-USER-root"])).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        subscriber_rows().await,
        ["[]|[\"PHID-USER-root\"]", "[\"PHID-USER-root\"]|[]"]
    );
    assert_eq!(edges().await, Vec::<String>::new());
    let data = rows_of(
        test_db,
        "SELECT d.data FROM `{ns}_worker`.worker_activetask t \
         JOIN `{ns}_worker`.worker_taskdata d ON d.id = t.dataID \
         WHERE t.objectPHID = 'PHID-FILE-1' ORDER BY t.id DESC LIMIT 1",
    )
    .await;
    let data: serde_json::Value = serde_json::from_str(&data[0]).unwrap();
    assert_eq!(data["state"]["mailCCPHIDs"], json!(["PHID-USER-root"]));
    assert_eq!(data["state"]["feedNotifyPHIDs"], json!(["PHID-USER-alice"]));
    let removed = data["state"]["mailStamps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|stamp| stamp["key"] == "removed")
        .unwrap()
        .clone();
    assert_eq!(removed["value"], json!(["PHID-USER-root"]));
    // Root back, then swapped for Alice: the edge editor numbers the new
    // edges, the subscribed first (`PhabricatorSubscriptionsEditor::save()`).
    for (phids, initial) in [
        (&["PHID-USER-root"][..], &[][..]),
        (&["PHID-USER-alice"][..], &["PHID-USER-root"][..]),
    ] {
        let response = post(subscribers(phids, initial)).await;
        assert_eq!(response.status(), StatusCode::FOUND);
    }
    assert_eq!(
        rows_of(
            test_db,
            "SELECT CONCAT_WS('|', type, dst, seq) FROM `{ns}_file`.edge \
             WHERE src = 'PHID-FILE-1' ORDER BY type",
        )
        .await,
        ["21|PHID-USER-alice|0", "23|PHID-USER-root|1"]
    );
    let response = post(subscribers(&[], &["PHID-USER-alice"])).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    // An empty name: PHP's form again with its error, which the
    // Phabricator style draws (`tests/styles.rs`) and the modern style
    // leaves to PHP; nothing written.
    let response = post(fields("", "", "users")).await;
    assert_eq!(
        header_value(&response, FALLBACK_HEADER),
        Some("edits PHP refuses")
    );
    assert_eq!(
        rows_of(test_db, "SELECT name FROM `{ns}_file`.file WHERE id = 1").await,
        ["notes \"v1\".txt"]
    );

    let response = post(fields("renamed.txt", "A note", "users")).await;
    let reason = header_value(&response, FALLBACK_HEADER).map(str::to_owned);
    assert_eq!(response.status(), StatusCode::FOUND, "{reason:?}");
    assert_eq!(
        header_value(&response, "location"),
        Some("http://phab.test/F1")
    );
    assert_eq!(
        rows_of(
            test_db,
            "SELECT CONCAT_WS('|', name, metadata) FROM `{ns}_file`.file WHERE id = 1"
        )
        .await,
        ["renamed.txt|{\"alt\":\"A note\"}"]
    );
    assert_eq!(
        rows_of(
            test_db,
            "SELECT CONCAT_WS('|', transactionType, oldValue, newValue) \
             FROM `{ns}_file`.file_transaction WHERE objectPHID = 'PHID-FILE-1' \
             AND transactionType LIKE 'file:%' ORDER BY id"
        )
        .await,
        [
            "file:name|\"notes \\\"v1\\\".txt\"|\"renamed.txt\"",
            "file:alt|null|\"A note\""
        ]
    );
    // Removing the alternate text removes the key.
    let response = post(fields("renamed.txt", "", "users")).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        rows_of(
            test_db,
            "SELECT CONCAT_WS('|', name, metadata) FROM `{ns}_file`.file WHERE id = 1"
        )
        .await,
        ["renamed.txt|[]"]
    );

    // View policies: "public" keeps the secret key, a policy narrower
    // than users makes a new one (`scrambleFileSecrets()`).
    let policy_row = || {
        rows_of(
            test_db,
            "SELECT CONCAT_WS('|', viewPolicy, secretKey) FROM `{ns}_file`.file WHERE id = 1",
        )
    };
    for (policy, scrambled) in [("public", false), ("no-one", true), ("users", false)] {
        let before = policy_row().await;
        let response = post(fields("renamed.txt", "", policy)).await;
        let reason = header_value(&response, FALLBACK_HEADER).map(str::to_owned);
        assert_eq!(response.status(), StatusCode::FOUND, "{policy}: {reason:?}");
        let after = policy_row().await;
        let (_, old_key) = before[0].split_once('|').unwrap();
        let (new_policy, new_key) = after[0].split_once('|').unwrap();
        assert_eq!(new_policy, policy);
        assert_eq!(
            new_key != old_key,
            scrambled,
            "{policy}: {before:?} {after:?}"
        );
        assert_eq!(new_key.len(), 20);
    }
    assert_eq!(
        rows_of(
            test_db,
            "SELECT CONCAT_WS('|', oldValue, newValue) FROM `{ns}_file`.file_transaction \
             WHERE objectPHID = 'PHID-FILE-1' AND transactionType = 'core:view-policy' ORDER BY id"
        )
        .await,
        [
            "\"users\"|\"public\"",
            "\"public\"|\"no-one\"",
            "\"no-one\"|\"users\""
        ]
    );
}

/// The payload of an Ajax answer.
async fn payload(response: Response) -> serde_json::Value {
    let reason = header_value(&response, FALLBACK_HEADER).map(str::to_owned);
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let text = String::from_utf8(bytes(response).await).unwrap();
    let json: serde_json::Value =
        serde_json::from_str(text.strip_prefix("for (;;);").unwrap()).unwrap();
    assert_eq!(json["error"], serde_json::Value::Null, "{text}");
    json["payload"].clone()
}

/// Drag and drop uploads, and the upload dialog's answer.
async fn uploads(test_db: &TestDatabase) {
    test_db
        .execute(
            "INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, dateModified) \
             VALUES ('file.integrity', 'f00d', 1, 1)",
        )
        .await;
    let token = csrf_token(test_db, "PHID-USER-alice", "alice-token").await;
    // A small file: no chunks.
    let response = post_form(
        test_db,
        "/file/dropupload/",
        ALICE,
        &[
            ("__csrf__", token.as_str()),
            ("name", "drop.txt"),
            ("length", "10"),
            ("allocate", "1"),
            ("__ajax__", "true"),
        ],
    )
    .await;
    assert_eq!(
        payload(response).await,
        json!({"upload": true, "filePHID": null})
    );

    // The data itself, as the body.
    let path = format!("/file/dropupload/?name=drop.txt&__csrf__={token}&__ajax__=true");
    let request = |body: &'static str, cookie: &str| {
        Request::post(path.as_str())
            .header("cookie", cookie)
            .body(Body::from(body))
            .unwrap()
    };
    if std::path::Path::new("/usr/bin/file").exists() {
        let answer = payload(send(test_db, request("hello drop", ALICE)).await).await;
        let phid = answer["phid"].as_str().unwrap().to_owned();
        assert!(phid.starts_with("PHID-FILE-"), "{answer}");
        let id = answer["id"].as_i64().unwrap();
        let rows = rows_of(
            test_db,
            &format!(
                "SELECT CONCAT_WS('|', name, mimeType, authorPHID, viewPolicy, isExplicitUpload, \
                 byteSize) FROM `{{ns}}_file`.file WHERE id = {id}"
            ),
        )
        .await;
        assert_eq!(
            rows,
            ["drop.txt|text/plain|PHID-USER-alice|PHID-USER-alice|1|10"]
        );
        let key = rows_of(
            test_db,
            &format!("SELECT secretKey FROM `{{ns}}_file`.file WHERE id = {id}"),
        )
        .await
        .remove(0);
        assert_eq!(
            answer,
            json!({
                "id": id,
                "phid": phid,
                "uri": format!("http://phab.test/file/data/{key}/{phid}/drop.txt"),
            })
        );

        // The dialog's answer.
        let dialog_token = csrf_token(test_db, "PHID-USER-alice", "alice-token").await;
        let response = post_form(
            test_db,
            "/file/uploaddialog/",
            ALICE,
            &[
                ("__form__", "1"),
                ("__dialog__", "1"),
                ("__csrf__", dialog_token.as_str()),
                ("__ajax__", "true"),
                ("filePHIDs", &format!("{phid}, PHID-FILE-9")),
            ],
        )
        .await;
        // The dialog reads the file back: its ID is a string, as Lisk gives it.
        let mut answer = answer;
        answer["id"] = json!(answer["id"].to_string());
        assert_eq!(payload(response).await, json!({"files": [answer]}));
    }
    // Without a token, PHP throws.
    let response = send(
        test_db,
        Request::post("/file/dropupload/?name=x.txt")
            .header("cookie", ALICE)
            .body(Body::from("x"))
            .unwrap(),
    )
    .await;
    assert_eq!(
        header_value(&response, FALLBACK_HEADER),
        Some("invalid CSRF tokens")
    );
    let response = post_form(
        test_db,
        "/file/uploaddialog/single/",
        ALICE,
        &[
            ("__form__", "1"),
            ("__dialog__", "1"),
            ("__csrf__", token.as_str()),
        ],
    )
    .await;
    assert_eq!(
        header_value(&response, FALLBACK_HEADER),
        Some("the upload dialog's page")
    );
}

/// The upload form and its multipart post.
async fn form_uploads(test_db: &TestDatabase) {
    let form = page(test_db, "/file/upload/", ALICE).await;
    assert!(form.contains("enctype=\"multipart/form-data\""), "{form}");
    assert!(form.contains("name=\"viewPolicy\""), "{form}");
    let token = csrf_token(test_db, "PHID-USER-alice", "alice-token").await;
    let multipart = |name: &str, filename: &str, data: &str| {
        format!(
            "--B0\r\nContent-Disposition: form-data; name=\"__form__\"\r\n\r\n1\r\n\
             --B0\r\nContent-Disposition: form-data; name=\"__csrf__\"\r\n\r\n{token}\r\n\
             --B0\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\n\
             Content-Type: text/plain\r\n\r\n{data}\r\n\
             --B0\r\nContent-Disposition: form-data; name=\"name\"\r\n\r\n{name}\r\n\
             --B0\r\nContent-Disposition: form-data; name=\"viewPolicy\"\r\n\r\nusers\r\n\
             --B0--\r\n"
        )
    };
    let post = |body: String| {
        Request::post("/file/upload/")
            .header("cookie", ALICE)
            .header("content-type", "multipart/form-data; boundary=B0")
            .body(Body::from(body))
            .unwrap()
    };
    // Without a file: the modern form again with PHP's error and the
    // posted name (escaped), nothing written.
    let response = send(test_db, post(multipart("<b>x</b>", "", ""))).await;
    assert_eq!(header_value(&response, FALLBACK_HEADER), None);
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&bytes);
    assert!(
        body.contains("<li>You must select a file to upload.</li>"),
        "{body}"
    );
    assert!(
        body.contains("File <span class=\"error\">Required</span>"),
        "{body}"
    );
    assert!(
        body.contains("value=\"&#60;b&#62;x&#60;/b&#62;\""),
        "{body}"
    );
    if !std::path::Path::new("/usr/bin/file").exists() {
        return;
    }
    let response = send(test_db, post(multipart("", "form.txt", "uploaded by form"))).await;
    let reason = header_value(&response, FALLBACK_HEADER).map(str::to_owned);
    assert_eq!(response.status(), StatusCode::FOUND, "{reason:?}");
    let location = header_value(&response, "location").unwrap().to_owned();
    let id = location.strip_prefix("http://phab.test/F").unwrap();
    assert_eq!(
        rows_of(
            test_db,
            &format!(
                "SELECT CONCAT_WS('|', name, mimeType, viewPolicy, byteSize, isExplicitUpload) \
                 FROM `{{ns}}_file`.file WHERE id = {id}"
            ),
        )
        .await,
        ["form.txt|text/plain|users|16|1"]
    );
}

/// The comment panel of PHP's lightbox (`/file/thread/<phid>/`), after
/// the edits above: the file's name, its empty timeline and the comment form with the viewer's
/// draft; comments and files with comments go to PHP.
async fn lightboxes(test_db: &TestDatabase) {
    test_db
        .execute(
            "INSERT INTO `{ns}_draft`.draft (authorPHID, draftKey, draft, metadata, dateCreated, \
               dateModified) VALUES ('PHID-USER-alice', 'PHID-FILE-1', 'Half <written>', '[]', 1, \
               1)",
        )
        .await;
    let panel = payload(send(test_db, ajax("/file/thread/PHID-FILE-1/", ALICE)).await).await;
    let panel = panel.as_str().unwrap();
    assert!(
        panel.starts_with(
            "<div class=\"phui-comment-panel\"><div class=\"phui-comment-panel-header\">renamed.txt</div><div class=\"phui-timeline-view\""
        ),
        "{panel}"
    );
    assert!(
        panel.contains(
            "<form class=\"lightbox-comment-form\" action=\"/file/thread/PHID-FILE-1/\" \
             method=\"POST\" data-sigil=\"lightbox-comment-form workflow\">"
        ),
        "{panel}"
    );
    assert!(panel.contains("Half &lt;written&gt;</textarea>"), "{panel}");
    assert!(panel.contains(">Comment</button>"), "{panel}");

    let post = |phid: &str, body: &'static str| {
        Request::post(format!("/file/thread/{phid}/"))
            .header("cookie", ALICE)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap()
    };
    let response = send(test_db, post("PHID-FILE-1", "__ajax__=1&comment=Nice")).await;
    assert_eq!(
        header_value(&response, FALLBACK_HEADER),
        Some("lightbox comments")
    );
    let response = send(test_db, post("PHID-FILE-5", "__ajax__=1")).await;
    assert_eq!(
        header_value(&response, FALLBACK_HEADER),
        Some("files which don't load")
    );
    test_db
        .execute(
            "INSERT INTO `{ns}_file`.file_transaction (phid, authorPHID, objectPHID, viewPolicy, \
               editPolicy, commentPHID, commentVersion, transactionType, oldValue, newValue, \
               contentSource, metadata, dateCreated, dateModified) VALUES ('PHID-XACT-FILE-1', \
               'PHID-USER-alice', 'PHID-FILE-1', 'public', 'PHID-USER-alice', 'PHID-XCMT-1', 1, \
               'core:comment', 'null', 'null', '{}', '{}', 1, 1)",
        )
        .await;
    let response = send(test_db, post("PHID-FILE-1", "__ajax__=1")).await;
    assert_eq!(
        header_value(&response, FALLBACK_HEADER),
        Some("files with comments")
    );
}

#[tokio::test]
async fn files() {
    let Some(test_db) = setup().await else {
        return;
    };
    file_data(&test_db).await;
    file_pages(&test_db).await;
    transforms_made(&test_db).await;
    documents(&test_db).await;
    curtain_dialogs(&test_db).await;
    icon_sets(&test_db).await;
    deletes(&test_db).await;
    edits(&test_db).await;
    uploads(&test_db).await;
    form_uploads(&test_db).await;
    lightboxes(&test_db).await;
    test_db.drop_databases().await;
}

/// Thumbnails of thumbnails (`wip/files-tail-5`, as PHP writes them for
/// the previews of composed favicons): visible when their original is,
/// down the chain, unless an original is in flight (which also ends a
/// chain that loops).
#[tokio::test]
async fn thumbnails_of_thumbnails() {
    let Some(database) = setup().await else {
        return;
    };
    let test_db = &database;
    test_db
        .execute(
            "INSERT INTO `{ns}_file`.file (id, phid, name, mimeType, byteSize, storageEngine, \
               storageFormat, storageHandle, dateCreated, dateModified, authorPHID, secretKey, \
               metadata, mailKey, viewPolicy, isPartial, isDeleted, ttl, isExplicitUpload) VALUES \
             (20, 'PHID-FILE-20', 'preview-shot.png', 'image/png', 9, 'blob', 'raw', '2', 2000, \
               2000, NULL, 'key20xxxxxxxxxxxxxxx', '{\"width\":64,\"height\":64}', 'k', \
               'no-one', 0, 0, NULL, 0), \
             (21, 'PHID-FILE-21', 'secret.png', 'image/png', 9, 'blob', 'raw', '2', 2100, \
               2100, 'PHID-USER-root', 'key21xxxxxxxxxxxxxxx', '{}', 'k', 'no-one', 0, 0, \
               NULL, 1), \
             (22, 'PHID-FILE-22', 'preview-secret.png', 'image/png', 9, 'blob', 'raw', '2', \
               2200, 2200, NULL, 'key22xxxxxxxxxxxxxxx', '{}', 'k', 'users', 0, 0, NULL, 0), \
             (23, 'PHID-FILE-23', 'thumbgrid-preview-secret.png', 'image/png', 9, 'blob', \
               'raw', '2', 2300, 2300, NULL, 'key23xxxxxxxxxxxxxxx', '{}', 'k', 'users', 0, 0, \
               NULL, 0), \
             (24, 'PHID-FILE-24', 'a.png', 'image/png', 9, 'blob', 'raw', '2', 2400, 2400, \
               NULL, 'key24xxxxxxxxxxxxxxx', '{}', 'k', 'users', 0, 0, NULL, 0), \
             (25, 'PHID-FILE-25', 'b.png', 'image/png', 9, 'blob', 'raw', '2', 2500, 2500, \
               NULL, 'key25xxxxxxxxxxxxxxx', '{}', 'k', 'users', 0, 0, NULL, 0); \
             INSERT INTO `{ns}_file`.file_transformedfile (originalPHID, transform, \
               transformedPHID, dateCreated, dateModified) VALUES \
             ('PHID-FILE-1', 'thumbgrid', 'PHID-FILE-2', 1, 1), \
             ('PHID-FILE-2', 'preview', 'PHID-FILE-20', 1, 1), \
             ('PHID-FILE-21', 'preview', 'PHID-FILE-22', 1, 1), \
             ('PHID-FILE-22', 'thumbgrid', 'PHID-FILE-23', 1, 1)",
        )
        .await;
    // F20: a thumbnail of F2 (a thumbnail of alice's F1), whatever its own
    // policy says.
    let page_text = page(test_db, "/F20", ALICE).await;
    assert!(page_text.contains("preview-shot.png"), "{page_text}");
    // On a page with F2 and F1, PHP's object query has F1 in flight while
    // it loads F2 for F20: F2's original isn't loaded again, so F20 isn't
    // listed; handles of F1 and F20 together reject F20 the same way.
    let list = page(test_db, "/file/query/all/", ALICE).await;
    assert!(list.contains("/file/info/PHID-FILE-2/"), "{list}");
    assert!(!list.contains("/file/info/PHID-FILE-20/"), "{list}");
    assert!(!list.contains("/file/info/PHID-FILE-23/"), "{list}");
    let transforms = page(test_db, "/file/transforms/2/", ALICE).await;
    assert!(transforms.contains("href=\"/F1\""), "{transforms}");
    assert!(!transforms.contains("href=\"/F20\""), "{transforms}");
    // F23: a thumbnail of F22, whose original alice can't see, though
    // both policies let her: the policy exception.
    let response = get(test_db, "/F23", &[("cookie", ALICE)]).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let text = String::from_utf8(bytes(response).await).unwrap();
    assert!(
        text.contains("You Shall Not Pass: Restricted File"),
        "{text}"
    );
    test_db
        .execute(
            "INSERT INTO `{ns}_file`.file_transformedfile (originalPHID, transform, \
               transformedPHID, dateCreated, dateModified) VALUES \
             ('PHID-FILE-25', 'preview', 'PHID-FILE-24', 1, 1), \
             ('PHID-FILE-24', 'preview', 'PHID-FILE-25', 1, 1)",
        )
        .await;
    // F24's original F25 is loaded with F25 in flight, F25's with F24 and
    // F25: F24 isn't loaded again, the loop rejects both (PHP's policy
    // exception of a thumbnail).
    let response = get(test_db, "/F24", &[("cookie", ALICE)]).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    database.drop_databases().await;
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
