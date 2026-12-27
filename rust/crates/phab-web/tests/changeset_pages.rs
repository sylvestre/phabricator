//! The diff and changeset pages of Differential, the revision page's
//! other diffs, raw diffs and "changes since the last action", against a
//! test database; the Ajax answers of `/differential/changeset/` against
//! what PHP answers (`tests/oracle/changeset.json`, made by
//! `tests/oracle/changeset.php`).

use std::sync::Arc;

use axum::body::{self, Body};
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use base64::Engine as _;
use phab_auth::Outcome;
use phab_auth::csrf::{self, CsrfSecret};
use phab_core::{Config, Phid, hash};
use phab_db::Database;
use phab_db::testing::TestDatabase;
use phab_web::searchfox::Trees;
use phab_web::{FALLBACK_HEADER, WebState};
use serde_json::{Value, json};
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

    fn searchfox_trees(&self) -> &Trees {
        static TREES: std::sync::OnceLock<Trees> = std::sync::OnceLock::new();
        TREES.get_or_init(|| Trees::parse(""))
    }
}

fn session_key(token: &str) -> String {
    hash::hmac_sha256(token.as_bytes(), &hex_key()).unwrap()
}

fn hex_key() -> Vec<u8> {
    (0..DIGEST_KEY_HEX.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&DIGEST_KEY_HEX[index..index + 2], 16).unwrap())
        .collect()
}

fn config() -> Config {
    let mut config = Config::default();
    if let Value::Object(map) = json!({
        "phabricator.base-uri": "http://phab.test/",
        "storage.mysql-engine.max-size": 1_000_000,
        // Comparisons show their text as is, whatever Pygments the host
        // has.
        "pygments.enabled": false,
    }) {
        config.push_layer("test", map);
    }
    config
}

/// Alice with session `alice-token`; D1 (by Alice) with diffs 7 and 9,
/// diff 8 without a revision, and the tables as later schema patches
/// made them (quickstart.sql predates them).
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
        "draft",
        "cache",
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
               ('file.integrity', '{DIGEST_KEY_HEX}', 1, 1); \
             INSERT INTO `{{ns}}_user`.phabricator_session \
               (userPHID, type, sessionKey, sessionStart, sessionExpires, phid, isPartial) VALUES \
             ('PHID-USER-alice', 'web', '{alice}', 1, {expires}, 'PHID-SSSN-1', 0); \
             DROP TABLE IF EXISTS `{{ns}}_differential`.differential_changeset_parse_cache; \
             CREATE TABLE `{{ns}}_differential`.differential_changeset_parse_cache ( \
               id INT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY, \
               cacheIndex BINARY(12) NOT NULL, cache LONGBLOB NOT NULL, \
               dateCreated INT UNSIGNED NOT NULL, UNIQUE KEY `key_cacheIndex` (cacheIndex)); \
             DROP TABLE IF EXISTS `{{ns}}_differential`.differential_viewstate; \
             CREATE TABLE `{{ns}}_differential`.differential_viewstate ( \
               id INT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY, \
               viewerPHID VARBINARY(64) NOT NULL, objectPHID VARBINARY(64) NOT NULL, \
               viewState LONGTEXT NOT NULL, dateCreated INT UNSIGNED NOT NULL, \
               dateModified INT UNSIGNED NOT NULL, \
               UNIQUE KEY `key_viewer` (viewerPHID, objectPHID)); \
             INSERT INTO `{{ns}}_repository`.repository (id, phid, name, callsign, \
               versionControlSystem, details, dateCreated, dateModified, viewPolicy, editPolicy, \
               pushPolicy, repositorySlug) VALUES \
             (1, 'PHID-REPO-git', 'project', 'PROJECT', 'git', '{{}}', 1, 1, 'users', 'users', \
               'users', 'project'); \
             INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, properties, activeDiffPHID, repositoryPHID) VALUES \
             (1, 'Fix it', 'PHID-DREV-one', 'needs-review', '', '', 'PHID-USER-alice', 1, 1, \
               '{{}}', 'k', 'users', 'users', '{{}}', 'PHID-DIFF-nine', 'PHID-REPO-git'); \
             INSERT INTO `{{ns}}_differential`.differential_diff (id, phid, revisionID, \
               authorPHID, repositoryPHID, sourceControlBaseRevision, lintStatus, unitStatus, \
               lineCount, dateCreated, dateModified, viewPolicy) VALUES \
             (7, 'PHID-DIFF-seven', 1, 'PHID-USER-alice', 'PHID-REPO-git', 'abc', 0, 0, 3, 1, 1, \
               'users'), \
             (8, 'PHID-DIFF-eight', NULL, 'PHID-USER-alice', NULL, 'abc', 0, 0, 3, 1, 1, \
               'users'), \
             (9, 'PHID-DIFF-nine', 1, 'PHID-USER-alice', 'PHID-REPO-git', 'abc', 0, 0, 3, 2, 2, \
               'users'); \
             INSERT INTO `{{ns}}_differential`.differential_changeset (id, phid, diffID, oldFile, \
               filename, awayPaths, changeType, fileType, metadata, oldProperties, newProperties, \
               addLines, delLines, dateCreated, dateModified) VALUES \
             (10, 'PHID-DCHG-ten', 7, 'src/a.c', 'src/a.c', '[]', 2, 1, '{{}}', '[]', '[]', 1, 1, 1, \
               1), \
             (11, 'PHID-DCHG-eleven', 8, NULL, 'src/b.c', '[]', 1, 1, '{{}}', '[]', '[]', 1, 0, \
               1, 1), \
             (12, 'PHID-DCHG-twelve', 9, 'src/a.c', 'src/a.c', '[]', 2, 1, '{{}}', '[]', '[]', 1, 1, \
               1, 1); \
             INSERT INTO `{{ns}}_differential`.differential_hunk (id, changesetID, oldOffset, \
               oldLen, newOffset, newLen, dataType, dataEncoding, dataFormat, data, dateCreated, \
               dateModified) VALUES \
             (21, 10, 1, 2, 1, 2, 'text', 'utf8', 'byte', ' int x;\\n-int y = 1;\\n+int y = 2;\\n', \
               1, 1), \
             (22, 11, 0, 0, 1, 1, 'text', 'utf8', 'byte', '+int z;\\n', 1, 1), \
             (23, 12, 1, 2, 1, 2, 'text', 'utf8', 'byte', ' int x;\\n-int y = 1;\\n+int y = 3;\\n', \
               1, 1)",
            alice = session_key("alice-token"),
            expires = NOW + 29 * 86_400,
        ))
        .await;
    Some(test_db)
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

async fn get(test_db: &TestDatabase, path: &str) -> Response {
    let request = Request::get(path)
        .header(header::COOKIE, "phsid=alice-token")
        .body(Body::empty())
        .unwrap();
    send(test_db, request).await
}

async fn text(response: Response) -> String {
    let bytes = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn fallback_reason(response: &Response) -> String {
    assert_eq!(
        response.status(),
        StatusCode::MISDIRECTED_REQUEST,
        "{response:?}"
    );
    response.headers()[FALLBACK_HEADER]
        .to_str()
        .unwrap()
        .to_owned()
}

fn location(response: &Response) -> &str {
    assert_eq!(response.status(), StatusCode::FOUND, "{response:?}");
    response.headers()[header::LOCATION].to_str().unwrap()
}

#[tokio::test]
async fn revisions_show_one_of_their_diffs() {
    let Some(test_db) = setup().await else {
        return;
    };
    // The newest diff by default, another one with `?id=`.
    let page = text(get(&test_db, "/D1").await).await;
    assert!(page.contains("<h2>Diff 9</h2>"), "{page}");
    assert!(
        page.contains("<span class=\"bright\"><span class=\"hl-number\">3</span>"),
        "{page}"
    );
    let page = text(get(&test_db, "/D1?id=7").await).await;
    assert!(page.contains("<h2>Diff 7</h2>"), "{page}");
    assert!(
        page.contains("<a class=\"hm-button\" href=\"/D1?id=7&amp;download=true\">"),
        "{page}"
    );
    assert!(
        page.contains("<span class=\"bright\"><span class=\"hl-number\">2</span>"),
        "{page}"
    );
    // A diff of another revision, or none, is the newest one.
    let page = text(get(&test_db, "/D1?id=8").await).await;
    assert!(page.contains("<h2>Diff 9</h2>"), "{page}");
    // A comparison: what changed between the new files of diffs 7 and 9,
    // drawn in the modern style.
    let page = text(get(&test_db, "/D1?vs=7").await).await;
    assert!(page.contains("<h2>Diff 9</h2>"), "{page}");
    assert!(
        page.contains("Showing the changes between Diff 7 and Diff 9."),
        "{page}"
    );
    assert!(
        page.contains("href=\"/D1?id=9\">Show the diff alone</a>"),
        "{page}"
    );
    // The left side is diff 7's new file (`y = 2`), the right diff 9's.
    assert!(
        page.contains("<span class=\"bright\"><span class=\"hl-number\">2</span>"),
        "{page}"
    );
    assert!(
        page.contains("<span class=\"bright\"><span class=\"hl-number\">3</span>"),
        "{page}"
    );
    assert!(!page.contains("int y = 1"), "{page}");
    // Inline comments on the new files of both diffs show on their side;
    // one on the old side of diff 9, which isn't shown, doesn't.
    test_db
        .execute(
            "INSERT INTO `{ns}_differential`.differential_transaction_comment (phid, \
               transactionPHID, authorPHID, viewPolicy, editPolicy, commentVersion, content, \
               contentSource, isDeleted, dateCreated, dateModified, revisionPHID, changesetID, \
               isNewFile, lineNumber, lineLength, fixedState, hasReplies, replyToCommentPHID, \
               attributes) VALUES \
             ('PHID-XCMT-a', 'PHID-XACT-a', 'PHID-USER-alice', 'public', 'PHID-USER-alice', 1, \
               'Now <three>', '{}', 0, 1, 1, 'PHID-DREV-one', 12, 1, 2, 0, NULL, 0, NULL, '{}'), \
             ('PHID-XCMT-b', 'PHID-XACT-b', 'PHID-USER-alice', 'public', 'PHID-USER-alice', 1, \
               'Was two', '{}', 0, 1, 1, 'PHID-DREV-one', 10, 1, 2, 0, NULL, 0, NULL, '{}'), \
             ('PHID-XCMT-c', 'PHID-XACT-c', 'PHID-USER-alice', 'public', 'PHID-USER-alice', 1, \
               'Old side', '{}', 0, 1, 1, 'PHID-DREV-one', 12, 0, 2, 0, NULL, 0, NULL, '{}')",
        )
        .await;
    let page = text(get(&test_db, "/D1?vs=7").await).await;
    assert!(page.contains("Now &lt;three&gt;"), "{page}");
    assert!(!page.contains("<three>"), "{page}");
    assert!(page.contains("Was two"), "{page}");
    assert!(!page.contains("Old side"), "{page}");
    // The raw diff of a comparison stays with PHP.
    let response = get(&test_db, "/D1?vs=7&download=true").await;
    assert_eq!(fallback_reason(&response), "comparisons between diffs");
    let page = text(get(&test_db, "/D1?vs=8").await).await;
    assert!(page.contains("<h2>Diff 9</h2>"), "{page}");
    let response = get(&test_db, "/D1?id=1x").await;
    assert_eq!(fallback_reason(&response), "unusual diff IDs");
    // The history form's Base radio, which has no value: `(int) "on"`.
    // The pages differ only by their CSRF tokens (salted on each page)
    // and the request URI the menu's link keeps.
    let without_tokens = |page: String| {
        page.replace("%2FD1%3Fvs%3Don%26id%3D9", "%2FD1%3Fid%3D9")
            .split("B@")
            .map(|part| part.trim_start_matches(|c: char| c.is_ascii_alphanumeric()))
            .collect::<Vec<_>>()
            .join("B@")
    };
    let page = text(get(&test_db, "/D1?vs=on&id=9").await).await;
    let plain = text(get(&test_db, "/D1?id=9").await).await;
    assert!(page.contains("<h2>Diff 9</h2>"), "{page}");
    assert_eq!(without_tokens(page), without_tokens(plain));
    test_db.drop_databases().await;
}

#[tokio::test]
async fn new_changes_show_why_everything_is_shown() {
    let Some(test_db) = setup().await else {
        return;
    };
    // No action of Alice yet.
    let page = text(get(&test_db, "/D1/new/").await).await;
    assert!(page.contains("<strong>No Actions</strong>"), "{page}");
    assert!(
        page.contains("Showing all changes because you have never taken an action"),
        "{page}"
    );
    assert!(page.contains("<h2>Diff 9</h2>"), "{page}");

    // Alice commented after both updates.
    test_db
        .execute(
            "INSERT INTO `{ns}_differential`.differential_transaction (phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, \
               oldValue, newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             ('PHID-XACT-DREV-1', 'PHID-USER-alice', 'PHID-DREV-one', 'public', \
               'PHID-USER-alice', NULL, 0, 'differential:update', 'null', '\"PHID-DIFF-seven\"', \
               '{}', '{}', 5, 5), \
             ('PHID-XACT-DREV-2', 'PHID-USER-alice', 'PHID-DREV-one', 'public', \
               'PHID-USER-alice', NULL, 0, 'differential:update', '\"PHID-DIFF-seven\"', \
               '\"PHID-DIFF-nine\"', '{}', '{}', 10, 10), \
             ('PHID-XACT-DREV-3', 'PHID-USER-alice', 'PHID-DREV-one', 'public', \
               'PHID-USER-alice', NULL, 0, 'core:subscribers', '[]', '[]', '{}', '{}', 20, 20)",
        )
        .await;
    let page = text(get(&test_db, "/D1/new/").await).await;
    assert!(
        page.contains("<strong>No Recent Updates</strong>"),
        "{page}"
    );

    // The diff changed since: a comparison with the diff of Alice's last
    // action.
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_transaction SET dateCreated = 30 \
             WHERE phid = 'PHID-XACT-DREV-2'",
        )
        .await;
    let response = get(&test_db, "/D1/new/").await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(page.contains("<h2>Diff 9</h2>"), "{page}");
    assert!(
        page.contains("Showing the changes between Diff 7 and Diff 9."),
        "{page}"
    );

    // `id` and `vs` don't go with `/new/`.
    for path in ["/D1/new/?vs=7", "/D1/new/?id=7"] {
        assert_eq!(
            get(&test_db, path).await.status(),
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    test_db.drop_databases().await;
}

#[tokio::test]
async fn raw_diffs_are_stored_and_redirected_to() {
    let Some(test_db) = setup().await else {
        return;
    };
    let response = get(&test_db, "/D1?download=true&id=7").await;
    let location = location(&response).to_owned();
    assert_eq!(
        response.headers()[header::CACHE_CONTROL].to_str().unwrap(),
        "no-store"
    );
    assert_eq!(
        response.headers()[header::CONTENT_TYPE].to_str().unwrap(),
        "text/html; charset=UTF-8"
    );
    assert_eq!(
        response.headers()["referrer-policy"].to_str().unwrap(),
        "no-referrer"
    );
    let name = format!("D1.{}.diff", NOW + 86_400);
    assert!(
        location.starts_with("http://phab.test/file/data/") && location.ends_with(&name),
        "{location}"
    );

    let database = test_db.database();
    let row = phab_db::sqlx::query(&format!(
        "SELECT f.phid, f.name, f.mimeType, f.ttl, f.viewPolicy, f.authorPHID, b.data FROM {} f \
         JOIN {} b ON b.id = f.storageHandle",
        database.table("file", "file"),
        database.table("file", "file_storageblob")
    ))
    .fetch_one(database.pool())
    .await
    .unwrap();
    let column = |name: &str| phab_db::rows::opt_text(&row, name).unwrap();
    assert_eq!(column("name").as_deref(), Some(name.as_str()));
    assert_eq!(column("mimeType").as_deref(), Some("text/plain"));
    assert_eq!(column("viewPolicy").as_deref(), Some("no-one"));
    assert_eq!(column("authorPHID"), None);
    assert_eq!(
        phab_db::rows::opt_int(&row, "ttl").unwrap(),
        Some(NOW + 86_400)
    );
    let data: Vec<u8> = phab_db::sqlx::Row::try_get(&row, "data").unwrap();
    assert_eq!(
        String::from_utf8(data).unwrap(),
        "diff --git a/src/a.c b/src/a.c\n--- a/src/a.c\n+++ b/src/a.c\n@@ -1,2 +1,2 @@\n int \
         x;\n-int y = 1;\n+int y = 2;\n\n"
    );
    let file_phid = column("phid").unwrap();
    let attached = phab_db::sqlx::query(&format!(
        "SELECT objectPHID, attachmentMode FROM {} WHERE filePHID = ?",
        database.table("file", "file_attachment")
    ))
    .bind(&file_phid)
    .fetch_one(database.pool())
    .await
    .unwrap();
    assert_eq!(
        phab_db::rows::text(&attached, "objectPHID").unwrap(),
        "PHID-DREV-one"
    );
    assert_eq!(
        phab_db::rows::text(&attached, "attachmentMode").unwrap(),
        "attach"
    );

    // Without a repository, a unified diff.
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_diff SET repositoryPHID = NULL WHERE id = 7",
        )
        .await;
    let response = get(&test_db, "/D1?download=true&id=7").await;
    assert_eq!(response.status(), StatusCode::FOUND, "{response:?}");
    let data: Vec<u8> = phab_db::sqlx::query_scalar(&format!(
        "SELECT b.data FROM {} f JOIN {} b ON b.id = f.storageHandle ORDER BY f.id DESC LIMIT 1",
        database.table("file", "file"),
        database.table("file", "file_storageblob")
    ))
    .fetch_one(database.pool())
    .await
    .unwrap();
    assert_eq!(
        String::from_utf8(data).unwrap(),
        format!(
            "Index: src/a.c\n{}\n--- src/a.c\n+++ src/a.c\n@@ -1,2 +1,2 @@\n int x;\n-int y = \
             1;\n+int y = 2;\n",
            "=".repeat(67)
        )
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn diffs_show_their_changesets_or_go_to_their_revision() {
    let Some(test_db) = setup().await else {
        return;
    };
    let response = get(&test_db, "/differential/diff/7/").await;
    assert_eq!(location(&response), "http://phab.test/D1?id=7");

    let page = text(get(&test_db, "/differential/diff/8/?revisionID=1").await).await;
    assert!(page.contains("<h1>Diff 8</h1>"), "{page}");
    assert!(
        page.contains("<option value=\"1\" selected>D1 Fix it</option>"),
        "{page}"
    );
    assert!(
        page.contains("<a href=\"/differential/changeset/?ref=11\">src/b.c</a>"),
        "{page}"
    );
    assert!(page.contains("int</span> z;"), "{page}");

    for (path, status) in [
        ("/differential/diff/99/", StatusCode::NOT_FOUND),
        ("/differential/diff/x/", StatusCode::NOT_FOUND),
    ] {
        assert_eq!(get(&test_db, path).await.status(), status, "{path}");
    }
    // Another user's diff without a revision, which they may not see.
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_diff SET authorPHID = 'PHID-USER-bob', \
             viewPolicy = 'PHID-USER-bob' WHERE id = 8",
        )
        .await;
    assert_eq!(
        get(&test_db, "/differential/diff/8/").await.status(),
        StatusCode::MISDIRECTED_REQUEST
    );

    // The list of changesets.
    for path in [
        "/differential/diff/7/changesets/",
        "/differential/diff/7/changesets/query/all/",
    ] {
        let page = text(get(&test_db, path).await).await;
        assert!(
            page.contains("<a href=\"/differential/changeset/?ref=10\">src/a.c</a>"),
            "{page}"
        );
        assert!(page.contains("<td>Modified</td>"), "{page}");
    }
    let response = get(&test_db, "/differential/diff/7/changesets/query/abc123/").await;
    assert_eq!(fallback_reason(&response), "saved changeset queries");
    let response = get(&test_db, "/differential/diff/7/changesets/?diffPHIDs=x").await;
    assert_eq!(fallback_reason(&response), "a search query");
    test_db.drop_databases().await;
}

/// A CSRF token of Alice's session.
async fn csrf_token(test_db: &TestDatabase) -> String {
    let Outcome::Done(key) = csrf::load_key(test_db.database()).await.unwrap() else {
        panic!("no CSRF key");
    };
    // `accountSecret` is a `binary(64)`: "s", padded.
    let account_secret = format!("s{}", "\0".repeat(63));
    let secret = CsrfSecret::for_session(
        &Phid::new("PHID-USER-alice"),
        &account_secret,
        &session_key("alice-token"),
    );
    csrf::new_token(&secret, &key, NOW).unwrap()
}

#[tokio::test]
async fn the_attach_form_redirects_to_the_revision_edit_form() {
    let Some(test_db) = setup().await else {
        return;
    };
    let token: String =
        form_urlencoded::byte_serialize(csrf_token(&test_db).await.as_bytes()).collect();
    let post = |path: &str, form: String| {
        Request::post(path)
            .header(header::COOKIE, "phsid=alice-token")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(form))
            .unwrap()
    };
    for (form, expected) in [
        ("revisionID=1", "/differential/revision/attach/8/to/1/"),
        ("revisionID=", "/differential/revision/attach/8/to/"),
        ("", "/differential/revision/attach/8/to/"),
        // `(int)` of the value.
        ("revisionID=1x", "/differential/revision/attach/8/to/1/"),
        ("revisionID=x1", "/differential/revision/attach/8/to/"),
    ] {
        let request = post(
            "/differential/diff/8/",
            format!("__form__=1&__csrf__={token}&{form}"),
        );
        let response = send(&test_db, request).await;
        assert_eq!(response.status(), StatusCode::FOUND, "{form}");
        assert_eq!(location(&response), format!("http://phab.test{expected}"));
    }
    // A diff of a revision redirects to the revision.
    let request = post(
        "/differential/diff/7/",
        format!("__form__=1&__csrf__={token}&revisionID=1"),
    );
    assert_eq!(
        location(&send(&test_db, request).await),
        "http://phab.test/D1?id=7"
    );
    for (form, reason) in [
        ("revisionID=1".to_owned(), "posts which aren't form posts"),
        (
            "__form__=1&__csrf__=nope&revisionID=1".to_owned(),
            "invalid CSRF tokens",
        ),
        (
            format!("__form__=1&__csrf__={token}&revisionID=1e3"),
            "unusual revision IDs",
        ),
    ] {
        let response = send(&test_db, post("/differential/diff/8/", form)).await;
        assert_eq!(fallback_reason(&response), reason);
    }
    test_db.drop_databases().await;
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one file stored, found again, reused and refused"
)]
async fn raw_files_are_stored_and_redirected_to() {
    let Some(test_db) = setup().await else {
        return;
    };
    let database = test_db.database();
    let response = get(&test_db, "/differential/changeset/?view=new&ref=10").await;
    let stored = location(&response).to_owned();
    assert_eq!(
        response.headers()[header::CONTENT_TYPE].to_str().unwrap(),
        "text/html; charset=UTF-8"
    );
    assert!(
        stored.starts_with("http://phab.test/file/data/") && stored.ends_with("/src_a.c"),
        "{stored}"
    );
    let file = |side: &'static str| {
        let sql = format!(
            "SELECT f.phid, f.name, f.mimeType, f.ttl, f.viewPolicy, f.authorPHID,              f.isExplicitUpload, b.data FROM {} f JOIN {} b ON b.id = f.storageHandle WHERE              f.phid = (SELECT JSON_UNQUOTE(JSON_EXTRACT(metadata, '$.\"raw:{side}:phid\"')) FROM              {} WHERE id = 10)",
            database.table("file", "file"),
            database.table("file", "file_storageblob"),
            database.table("differential", "differential_changeset"),
        );
        async move {
            phab_db::sqlx::query(&sql)
                .fetch_one(database.pool())
                .await
                .unwrap()
        }
    };
    let row = file("new").await;
    let column = |name: &str| phab_db::rows::opt_text(&row, name).unwrap();
    assert_eq!(column("name").as_deref(), Some("src/a.c"));
    assert_eq!(column("mimeType").as_deref(), Some("text/plain"));
    assert_eq!(column("viewPolicy").as_deref(), Some("no-one"));
    assert_eq!(column("authorPHID"), None);
    assert_eq!(
        phab_db::rows::opt_int(&row, "isExplicitUpload").unwrap(),
        Some(0)
    );
    assert_eq!(
        phab_db::rows::opt_int(&row, "ttl").unwrap(),
        Some(NOW + 86_400)
    );
    let data: Vec<u8> = phab_db::sqlx::Row::try_get(&row, "data").unwrap();
    assert_eq!(data, b"int x;\nint y = 2;\n");
    let file_phid = column("phid").unwrap();
    assert!(stored.contains(&format!("/{file_phid}/")), "{stored}");
    let attached = phab_db::sqlx::query(&format!(
        "SELECT objectPHID FROM {} WHERE filePHID = ? AND attachmentMode = 'attach'",
        database.table("file", "file_attachment")
    ))
    .bind(&file_phid)
    .fetch_one(database.pool())
    .await
    .unwrap();
    assert_eq!(
        phab_db::rows::text(&attached, "objectPHID").unwrap(),
        "PHID-DIFF-seven"
    );
    let changeset = phab_db::sqlx::query(&format!(
        "SELECT metadata, dateModified FROM {} WHERE id = 10",
        database.table("differential", "differential_changeset")
    ))
    .fetch_one(database.pool())
    .await
    .unwrap();
    assert_eq!(
        phab_db::rows::text(&changeset, "metadata").unwrap(),
        format!("{{\"raw:new:phid\":\"{file_phid}\"}}")
    );
    assert_eq!(phab_db::rows::int(&changeset, "dateModified").unwrap(), NOW);

    // Asked again: the stored file, nothing written.
    let again = get(&test_db, "/differential/changeset/?view=new&ref=10").await;
    assert_eq!(location(&again), stored);
    let count = |table: &'static str| {
        let sql = format!(
            "SELECT COUNT(*) AS n FROM {}",
            database.table("file", table)
        );
        async move {
            let row = phab_db::sqlx::query(&sql)
                .fetch_one(database.pool())
                .await
                .unwrap();
            phab_db::rows::int(&row, "n").unwrap()
        }
    };
    assert_eq!(count("file").await, 1);

    // The old side; then the comparison's old side is the other
    // changeset's new side, whose content the first file has: its storage
    // is reused.
    let old = get(&test_db, "/differential/changeset/?view=old&ref=10").await;
    assert_ne!(location(&old), stored);
    let row = file("old").await;
    let data: Vec<u8> = phab_db::sqlx::Row::try_get(&row, "data").unwrap();
    assert_eq!(data, b"int x;\nint y = 1;\n");
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_hunk SET data = ' int x;\\n-int y =              1;\\n+int y = 2;\\n' WHERE id = 23",
        )
        .await;
    let versus = get(&test_db, "/differential/changeset/?view=old&ref=10/12").await;
    location(&versus);
    assert_eq!(count("file").await, 3);
    assert_eq!(count("file_storageblob").await, 2);

    // A changeset the viewer can't see, a comparison with one which
    // doesn't exist.
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_diff SET viewPolicy = 'no-one',              authorPHID = 'PHID-USER-other' WHERE id = 8",
        )
        .await;
    for path in [
        "/differential/changeset/?view=new&ref=11",
        "/differential/changeset/?view=new&ref=10/99",
    ] {
        assert_eq!(
            get(&test_db, path).await.status(),
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    assert_eq!(count("file").await, 3);
    test_db.drop_databases().await;
}

#[tokio::test]
async fn changesets_are_shown_alone() {
    let Some(test_db) = setup().await else {
        return;
    };
    let page = text(get(&test_db, "/differential/changeset/?ref=10").await).await;
    assert!(page.contains("<h1>Changeset View</h1>"), "{page}");
    assert!(page.contains("<a href=\"/D1\">D1</a>"), "{page}");
    assert!(
        page.contains("<span class=\"bright\"><span class=\"hl-number\">2</span>"),
        "{page}"
    );

    for (path, reason) in [
        (
            "/differential/changeset/?ref=10/12",
            "the standalone page of comparisons",
        ),
        (
            "/differential/changeset/?ref=10&view=both",
            "unknown views of a changeset",
        ),
        (
            "/differential/changeset/?ref=10&range=0-2",
            "ranges of a changeset",
        ),
        (
            "/differential/changeset/?ref=10&renderer=1up",
            "view state changes",
        ),
    ] {
        let response = get(&test_db, path).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    for path in [
        "/differential/changeset/",
        "/differential/changeset/?ref=99",
    ] {
        assert_eq!(
            get(&test_db, path).await.status(),
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    test_db.drop_databases().await;
}

/// A changeset of the oracle, with its hunks and parse cache, in diff 7.
async fn insert_oracle_case(test_db: &TestDatabase, case: &Value) {
    let database = test_db.database();
    let changeset = &case["changeset"];
    let id = changeset["id"].as_i64().unwrap();
    for table in [
        "differential_changeset",
        "differential_hunk",
        "differential_changeset_parse_cache",
    ] {
        let column = match table {
            "differential_changeset" => "id",
            "differential_hunk" => "changesetID",
            _ => "1",
        };
        if column == "1" {
            phab_db::sqlx::query(&format!(
                "DELETE FROM {}",
                database.table("differential", table)
            ))
            .execute(database.pool())
            .await
            .unwrap();
        } else {
            phab_db::sqlx::query(&format!(
                "DELETE FROM {} WHERE {column} = ?",
                database.table("differential", table)
            ))
            .bind(id)
            .execute(database.pool())
            .await
            .unwrap();
        }
    }
    phab_db::sqlx::query(&format!(
        "INSERT INTO {} (id, phid, diffID, oldFile, filename, awayPaths, changeType, fileType, \
         metadata, oldProperties, newProperties, addLines, delLines, dateCreated, dateModified) \
         VALUES (?, ?, 7, ?, ?, ?, ?, 1, ?, '[]', '[]', ?, ?, 1, 1)",
        database.table("differential", "differential_changeset")
    ))
    .bind(id)
    .bind(format!("PHID-DCHG-oracle{id}"))
    .bind(changeset["oldFile"].as_str())
    .bind(changeset["filename"].as_str().unwrap())
    .bind(changeset["awayPaths"].to_string())
    .bind(changeset["changeType"].as_i64().unwrap())
    .bind(changeset["metadata"].to_string())
    .bind(changeset["addLines"].as_i64().unwrap())
    .bind(changeset["delLines"].as_i64().unwrap())
    .execute(database.pool())
    .await
    .unwrap();
    for hunk in case["hunks"].as_array().unwrap() {
        phab_db::sqlx::query(&format!(
            "INSERT INTO {} (changesetID, oldOffset, oldLen, newOffset, newLen, dataType, \
             dataEncoding, dataFormat, data, dateCreated, dateModified) VALUES (?, ?, ?, ?, ?, \
             'text', ?, 'byte', ?, 1, 1)",
            database.table("differential", "differential_hunk")
        ))
        .bind(id)
        .bind(hunk["oldOffset"].as_i64().unwrap())
        .bind(hunk["oldLen"].as_i64().unwrap())
        .bind(hunk["newOffset"].as_i64().unwrap())
        .bind(hunk["newLen"].as_i64().unwrap())
        .bind(hunk["dataEncoding"].as_str())
        .bind(hunk["changes"].as_str().unwrap().as_bytes())
        .execute(database.pool())
        .await
        .unwrap();
    }
    let cache = base64::engine::general_purpose::STANDARD
        .decode(case["cache"].as_str().unwrap())
        .unwrap();
    phab_db::sqlx::query(&format!(
        "INSERT INTO {} (cacheIndex, cache, dateCreated) VALUES (?, ?, 1)",
        database.table("differential", "differential_changeset_parse_cache")
    ))
    .bind(hash::digest_for_index(id.to_string().as_bytes()))
    .bind(cache)
    .execute(database.pool())
    .await
    .unwrap();
}

fn ajax_path(reference: &str, range: Option<&str>) -> String {
    let mut path = format!(
        "/differential/changeset/?ref={reference}&device=2up&__ajax__=true&__wflow__=true&\
         __metablock__=3"
    );
    if let Some(range) = range {
        path.push_str("&range=");
        path.extend(form_urlencoded::byte_serialize(range.as_bytes()));
    }
    path
}

#[tokio::test]
async fn ajax_answers_are_php_ones() {
    let Some(test_db) = setup().await else {
        return;
    };
    let oracle: Vec<Value> = serde_json::from_str(include_str!("oracle/changeset.json")).unwrap();
    for case in &oracle {
        let name = case["name"].as_str().unwrap();
        insert_oracle_case(&test_db, case).await;
        let id = case["changeset"]["id"].as_i64().unwrap();
        let path = ajax_path(&id.to_string(), case["range"].as_str());
        let response = get(&test_db, &path).await;
        assert_eq!(response.status(), StatusCode::OK, "{name}: {response:?}");
        assert_eq!(
            response.headers()[header::CONTENT_TYPE].to_str().unwrap(),
            "text/plain; charset=UTF-8",
            "{name}"
        );
        let answer = text(response).await;
        assert_eq!(answer, case["answer"].as_str().unwrap(), "{name}");
    }
    test_db.drop_databases().await;
}

#[tokio::test]
async fn ranges_without_rows_render_nothing() {
    let Some(test_db) = setup().await else {
        return;
    };
    let oracle: Vec<Value> = serde_json::from_str(include_str!("oracle/changeset.json")).unwrap();
    insert_oracle_case(&test_db, &oracle[0]).await;
    // In either renderer (`wrapChangeInTable()` of no rows).
    for path in [
        ajax_path("101", Some("0-0/1-1")),
        ajax_path("101", Some("0-0")).replace("device=2up", "device=1up"),
    ] {
        let (changeset, _) = ajax_answer(&test_db, &path).await;
        assert_eq!(changeset, "", "{path}");
    }
    test_db.drop_databases().await;
}

#[tokio::test]
async fn ajax_requests_rust_cannot_answer_go_to_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    let oracle: Vec<Value> = serde_json::from_str(include_str!("oracle/changeset.json")).unwrap();
    let case = &oracle[0];
    insert_oracle_case(&test_db, case).await;
    let reason = |path: String| {
        let test_db = &test_db;
        async move { fallback_reason(&get(test_db, &path).await) }
    };

    // The unified renderer, picked by the device or the viewer.
    let path = ajax_path("101", None).replace("device=2up", "device=1up");
    let (_, answer) = ajax_answer(&test_db, &path).await;
    assert_eq!(answer["payload"]["rendererKey"], json!("1up"));
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_viewstate (viewerPHID, objectPHID, \
               viewState, dateCreated, dateModified) VALUES ('PHID-USER-alice', \
               'PHID-DREV-one', '{{\"changesets\":{{\"{hash}\":{{\"renderer\":{{\"101\":\
               {{\"value\":\"1up\",\"epoch\":5}}}}}}}}}}', 1, 1)",
            hash = hash::digest_for_index(b"src/main.c")
        ))
        .await;
    let (changeset, answer) = ajax_answer(&test_db, &ajax_path("101", None)).await;
    assert_eq!(answer["payload"]["rendererKey"], json!("1up"));
    assert!(changeset.contains("diff-1up"), "{changeset}");
    test_db
        .execute("DELETE FROM `{ns}_differential`.differential_viewstate")
        .await;

    // Inline comments with policies PHP's query filters, or deleted ones.
    test_db
        .execute(
            "INSERT INTO `{ns}_differential`.differential_transaction_comment (phid, \
               transactionPHID, authorPHID, viewPolicy, editPolicy, commentVersion, content, \
               contentSource, isDeleted, dateCreated, dateModified, isNewFile, lineNumber, \
               lineLength, hasReplies, attributes, changesetID, revisionPHID) VALUES \
             ('PHID-XCMT-1', 'PHID-XACT-DREV-1', 'PHID-USER-alice', 'PHID-USER-alice', \
               'PHID-USER-alice', 1, 'Hm', '{}', 0, 30, 30, 1, 2, 0, 0, '{}', 101, \
               'PHID-DREV-one')",
        )
        .await;
    assert_eq!(
        reason(ajax_path("101", None)).await,
        "inline comments with custom policies"
    );
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_transaction_comment SET viewPolicy = \
             'public', isDeleted = 1",
        )
        .await;
    assert_eq!(
        reason(ajax_path("101", None)).await,
        "deleted inline comments"
    );
    // A suggestion on line 0, whose context PHP reads from the end.
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_transaction_comment SET isDeleted = 0, \
             lineNumber = 0, attributes = '{\"inline.state\":{\"text\":\"Hm\",\
             \"hasSuggestion\":true,\"suggestionText\":\"int y;\"}}'",
        )
        .await;
    assert_eq!(
        reason(ajax_path("101", None)).await,
        "inline comments on unusual lines"
    );
    test_db
        .execute("DELETE FROM `{ns}_differential`.differential_transaction_comment")
        .await;

    // Posts without a valid CSRF token.
    let request = Request::post("/differential/changeset/")
        .header(header::COOKIE, "phsid=alice-token")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from("ref=101&__ajax__=true&__csrf__=nope"))
        .unwrap();
    assert_eq!(
        fallback_reason(&send(&test_db, request).await),
        "invalid CSRF tokens"
    );
    // `JX.Workflow` sends the token in the header only, as browsers load
    // changesets: `validateCSRF()` reads it there.
    let token = csrf_token(&test_db).await;
    for (header_token, ok) in [(token.as_str(), true), ("nope", false)] {
        let request = Request::post("/differential/changeset/")
            .header(header::COOKIE, "phsid=alice-token")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header("X-Phabricator-Csrf", header_token)
            .body(Body::from(
                "ref=101&device=2up&__ajax__=true&__wflow__=true&__metablock__=1",
            ))
            .unwrap();
        let response = send(&test_db, request).await;
        if ok {
            assert_eq!(response.status(), StatusCode::OK, "{response:?}");
        } else {
            assert_eq!(fallback_reason(&response), "invalid CSRF tokens");
        }
    }
    test_db.drop_databases().await;
}

#[tokio::test]
async fn view_state_changes_are_saved_like_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    let oracle: Vec<Value> = serde_json::from_str(include_str!("oracle/changeset.json")).unwrap();
    let case = &oracle[0];
    insert_oracle_case(&test_db, case).await;
    let reason = |path: String| {
        let test_db = &test_db;
        async move { fallback_reason(&get(test_db, &path).await) }
    };
    // Requests which change the view state: the renderer, hiding and the
    // encoding are saved as PHP saves them, then rendered.
    let path = format!("{}&encoding=latin1", ajax_path("101", None));
    let (_, answer) = ajax_answer(&test_db, &path).await;
    assert_eq!(answer["payload"]["characterEncoding"], json!("latin1"));
    test_db
        .execute("DELETE FROM `{ns}_differential`.differential_viewstate")
        .await;
    let path = format!("{}&renderer=1up", ajax_path("101", None));
    let (changeset, answer) = ajax_answer(&test_db, &path).await;
    assert_eq!(answer["payload"]["rendererKey"], json!("1up"));
    assert!(changeset.contains("diff-1up"), "{changeset}");
    let stored = || async {
        let database = test_db.database();
        phab_db::sqlx::query_scalar::<_, String>(&format!(
            "SELECT CAST(viewState AS CHAR) FROM {} WHERE viewerPHID = 'PHID-USER-alice' AND objectPHID = \
             'PHID-DREV-one'",
            database.table("differential", "differential_viewstate")
        ))
        .fetch_one(database.pool())
        .await
        .unwrap()
    };
    let hash = hash::digest_for_index(b"src/main.c");
    assert_eq!(
        stored().await,
        format!(
            "{{\"changesets\":{{\"{hash}\":{{\"renderer\":{{\"101\":{{\"value\":\"1up\",\
             \"epoch\":{NOW},\"diffID\":7,\"changesetID\":101}}}}}}}}}}"
        )
    );
    let path = format!("{}&hidden=1&discard=1", ajax_path("101", None));
    let response = get(&test_db, &path).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        text(response).await,
        "for (;;);{\"error\":null,\"payload\":null}"
    );
    assert!(stored().await.contains("\"hidden\":{\"101\":{\"value\":1,"));
    test_db
        .execute("DELETE FROM `{ns}_differential`.differential_viewstate")
        .await;
    // A language the viewer picks skips PHP's cache.
    let path = format!("{}&highlight=c", ajax_path("101", None));
    let (_, answer) = ajax_answer(&test_db, &path).await;
    assert_eq!(answer["payload"]["highlight"], json!("c"));
    assert!(
        stored()
            .await
            .contains("\"highlight\":{\"101\":{\"value\":\"c\",")
    );
    test_db
        .execute("DELETE FROM `{ns}_differential`.differential_viewstate")
        .await;
    // Not on the standalone page or comparisons.
    let path = "/differential/changeset/?ref=101&renderer=1up".to_owned();
    assert_eq!(reason(path).await, "view state changes");

    test_db.drop_databases().await;
}

#[tokio::test]
async fn changesets_without_a_cache_are_parsed_like_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    // PHP parses the changeset again when it has no cache, as Rust does
    // without writing one.
    let oracle: Vec<Value> = serde_json::from_str(include_str!("oracle/changeset.json")).unwrap();
    for case in &oracle {
        let name = case["name"].as_str().unwrap();
        insert_oracle_case(&test_db, case).await;
        test_db
            .execute("DELETE FROM `{ns}_differential`.differential_changeset_parse_cache")
            .await;
        let id = case["changeset"]["id"].as_i64().unwrap();
        let response = get(
            &test_db,
            &ajax_path(&id.to_string(), case["range"].as_str()),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK, "{name}: {response:?}");
        assert_eq!(
            text(response).await,
            case["answer"].as_str().unwrap(),
            "{name}"
        );
    }
    test_db.drop_databases().await;
}

/// The changeset of the inline comment tests: the oracle's `src/main.c`
/// (changeset 101 of D1, by alice), with bob, carol, and a comment of
/// each kind.
async fn insert_inline_comments(test_db: &TestDatabase) {
    let oracle: Vec<Value> = serde_json::from_str(include_str!("oracle/changeset.json")).unwrap();
    insert_oracle_case(test_db, &oracle[0]).await;
    test_db
        .execute(
            "INSERT INTO `{ns}_user`.user (phid, userName, realName, dateCreated, dateModified, \
               conduitCertificate, isSystemAgent, isDisabled, isAdmin, isEmailVerified, \
               isApproved, accountSecret, isEnrolledInMultiFactor, isMailingList) VALUES \
             ('PHID-USER-bob', 'bob', 'Bob', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0), \
             ('PHID-USER-carol', 'carol', 'Carol', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0); \
             INSERT INTO `{ns}_differential`.differential_transaction_comment (id, phid, \
               transactionPHID, authorPHID, viewPolicy, editPolicy, commentVersion, content, \
               contentSource, isDeleted, dateCreated, dateModified, isNewFile, lineNumber, \
               lineLength, fixedState, hasReplies, replyToCommentPHID, attributes, changesetID, \
               revisionPHID) VALUES \
             (1, 'PHID-XCMT-bob', 'PHID-XACT-DREV-1', 'PHID-USER-bob', 'public', \
               'PHID-USER-bob', 1, 'Why **this**?', '{}', 0, 30, 30, 1, 2, 0, NULL, 0, NULL, \
               '{\"editing\":false}', 101, 'PHID-DREV-one'), \
             (2, 'PHID-XCMT-reply', NULL, 'PHID-USER-alice', 'public', 'PHID-USER-alice', 1, \
               'Fixed.', '{}', 0, 31, 31, 1, 2, 0, 'draft', 0, 'PHID-XCMT-bob', \
               '{\"editing\":false}', 101, 'PHID-DREV-one'), \
             (3, 'PHID-XCMT-void', NULL, 'PHID-USER-alice', 'public', 'PHID-USER-alice', 1, '', \
               '{}', 0, 32, 32, 1, 3, 0, 'draft', 0, NULL, '{\"editing\":true}', 101, \
               'PHID-DREV-one'), \
             (4, 'PHID-XCMT-carol', NULL, 'PHID-USER-carol', 'public', 'PHID-USER-carol', 1, \
               'Not mine.', '{}', 0, 33, 33, 1, 4, 0, NULL, 0, NULL, '{\"editing\":false}', \
               101, 'PHID-DREV-one'), \
             (5, 'PHID-XCMT-code', NULL, 'PHID-USER-alice', 'public', 'PHID-USER-alice', 1, \
               'Like this:\n```lang=c\nint x = <1>;\n```', '{}', 0, 34, 34, 1, 5, 0, 'draft', \
               0, NULL, '{\"editing\":false}', 101, 'PHID-DREV-one')",
        )
        .await;
}

/// The answer's changeset and metadata.
async fn ajax_answer(test_db: &TestDatabase, path: &str) -> (String, Value) {
    let response = get(test_db, path).await;
    let status = response.status();
    let body = text(response).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let answer: Value =
        serde_json::from_str(body.strip_prefix("for (;;);").expect("an Ajax answer")).unwrap();
    let changeset = answer["payload"]["changeset"].as_str().unwrap().to_owned();
    (changeset, answer)
}

#[tokio::test]
async fn inline_comments_show_like_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_inline_comments(&test_db).await;
    let (changeset, answer) = ajax_answer(&test_db, &ajax_path("101", None)).await;
    // Bob's published comment, which Alice (the author) may mark done,
    // then Alice's draft reply; not her void draft, nor Carol's draft.
    let bob = "<tr class=\"inline\" data-sigil=\"inline-row\" data-meta=\"3_8\"><td \
               class=\"n\"></td><td class=\"left\"></td><td class=\"n\"><a href=\"#\" \
               class=\"reveal-inline\" data-sigil=\"reveal-inline\" \
               data-mustcapture=\"1\"><span class=\"visual-only phui-icon-view phui-font-fa \
               fa-comment\" data-sigil=\"has-tooltip\" data-meta=\"3_6\" \
               aria-hidden=\"true\"></span></a></td><td class=\"copy\"></td><td \
               colspan=\"2\" id=\"anchor-inline-1\"><a name=\"inline-1\" id=\"inline-1\" \
               class=\"differential-inline-comment-anchor\"></a><div \
               class=\"differential-inline-comment inline-comment-element \
               viewer-is-object-owner\" data-sigil=\"differential-inline-comment\" \
               data-meta=\"3_7\"><div class=\"differential-inline-comment-head grouped\" \
               data-sigil=\"differential-inline-header\"><div \
               class=\"inline-head-left\">bob<span class=\"phui-tag-view phui-tag-type-shade \
               phui-tag-red phui-tag-slim phui-tag-shade mml inline-draft-text\"><span \
               class=\"phui-tag-core \">Unsubmitted</span></span></div><div \
               class=\"inline-head-right\"><label class=\"differential-inline-done-label \" \
               data-sigil=\"differential-inline-done-label\"><span \
               class=\"differential-inline-done-spinner \"></span><input type=\"checkbox\" \
               class=\"differential-inline-done\" data-sigil=\"differential-inline-done\" \
               />Done</label><span class=\"phui-button-bar phui-button-bar-borderless \
               inline-button-divider\"><a class=\"button button-grey dropdown icon-last \
               phui-button-default \" role=\"button\" \
               data-sigil=\"inline-action-dropdown\"><span class=\"aural-only\">Inline \
               Actions</span><span class=\"caret\"></span></a></span></div></div><div \
               class=\"differential-inline-comment-content\"><div \
               class=\"phabricator-remarkup\"><p>Why <strong>this</strong>?</p></div></div></div><div \
               class=\"differential-inline-summary\"><strong>bob:</strong> Why \
               **this**?</div></td></tr>";
    assert!(changeset.contains(bob), "{changeset}");
    let reply = changeset.find("id=\"anchor-inline-2\"").expect("the reply");
    assert!(changeset.find("id=\"anchor-inline-1\"").unwrap() < reply);
    assert!(
        changeset.contains(
            "class=\"differential-inline-comment inline-comment-element \
             inline-comment-is-reply viewer-is-object-owner inline-is-done \
             inline-state-is-draft inline-state-is-draft\""
        ),
        "{changeset}"
    );
    assert!(!changeset.contains("inline-3\""), "{changeset}");
    assert!(!changeset.contains("Not mine"), "{changeset}");
    // A draft's code block, which PHP highlights as it marks the draft
    // up (Pygments is off here).
    assert!(
        changeset.contains(
            "<div class=\"phabricator-remarkup\"><p>Like this:</p>\n\n<div \
             class=\"remarkup-code-block\" data-code-lang=\"c\" \
             data-sigil=\"remarkup-code-block\"><pre class=\"remarkup-code\">int x = \
             &lt;1&gt;;</pre></div></div>"
        ),
        "{changeset}"
    );
    // The comments render after the rows (the "show more" links are the
    // first metadata), and their metadata keep PHP's types: strings read
    // from MySQL.
    let metadata = &answer["javelin_metadata"].as_array().unwrap()[6..];
    assert_eq!(
        metadata[0],
        json!({"tip": "Expand", "align": "E", "size": 275})
    );
    assert_eq!(metadata[1]["id"], json!("1"));
    assert_eq!(metadata[1]["number"], json!("2"));
    assert_eq!(metadata[1]["changesetID"], json!("101"));
    assert_eq!(metadata[1]["snippet"], json!("bob: Why **this**?"));
    assert_eq!(
        metadata[1]["menuItems"][3],
        json!({"label": "View Raw Remarkup", "icon": "fa-code", "action": "raw",
               "uri": "/transactions/raw/PHID-XACT-DREV-1/"})
    );
    assert_eq!(metadata[2], json!({"hidden": false}));
    assert_eq!(metadata[4]["isDraft"], json!(true));
    assert_eq!(metadata[4]["isDraftDone"], json!(true));
    assert_eq!(metadata[4]["menuItems"][0]["label"], json!("Edit Comment"));
    assert!(
        answer["javelin_resources"]
            .as_array()
            .is_some_and(|list| !list.is_empty())
    );

    // Bob collapsed his comment: its row is hidden. Without the cache
    // (which PHP stored for a render without comments), Rust parses.
    test_db
        .execute(
            "CREATE TABLE IF NOT EXISTS `{ns}_differential`.differential_hiddencomment ( \
               id INT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY, \
               userPHID VARBINARY(64) NOT NULL, commentID INT UNSIGNED NOT NULL); \
             INSERT INTO `{ns}_differential`.differential_hiddencomment (userPHID, commentID) \
             VALUES ('PHID-USER-alice', 1); \
             DELETE FROM `{ns}_differential`.differential_changeset_parse_cache",
        )
        .await;
    let (changeset, answer) = ajax_answer(&test_db, &ajax_path("101", None)).await;
    assert!(
        changeset.contains(
            "<tr class=\"inline inline-hidden\" data-sigil=\"inline-row\" data-meta=\"3_8\">"
        ),
        "{changeset}"
    );
    assert_eq!(answer["javelin_metadata"][8], json!({"hidden": true}));
    test_db.drop_databases().await;
}

#[tokio::test]
async fn lint_messages_and_coverage_show_like_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_inline_comments(&test_db).await;
    // Diff 7's build reports two lint messages on `src/main.c` (one without
    // a description, which PHP drops as void) and coverage from two unit
    // results, which merge.
    test_db
        .execute(
            "DELETE FROM `{ns}_differential`.differential_transaction_comment; \
             INSERT INTO `{ns}_harbormaster`.harbormaster_buildable (id, phid, buildablePHID, \
               containerPHID, buildableStatus, dateCreated, dateModified, isManualBuildable) \
             VALUES (1, 'PHID-HMBB-1', 'PHID-DIFF-seven', 'PHID-DREV-one', 'failed', 1, 1, 0); \
             INSERT INTO `{ns}_harbormaster`.harbormaster_build (id, phid, buildablePHID, \
               buildPlanPHID, buildStatus, dateCreated, dateModified, buildGeneration, \
               planAutoKey, buildParameters, initiatorPHID) VALUES \
             (1, 'PHID-HMBD-1', 'PHID-HMBB-1', 'PHID-HMCP-1', 'failed', 1, 1, 0, NULL, '{}', \
               'PHID-USER-alice'); \
             INSERT INTO `{ns}_harbormaster`.harbormaster_buildtarget (id, phid, buildPHID, \
               buildStepPHID, className, details, variables, dateCreated, dateModified, \
               targetStatus, name, dateStarted, dateCompleted, buildGeneration) VALUES \
             (1, 'PHID-HMBT-1', 'PHID-HMBD-1', 'PHID-HMCS-1', \
               'HarbormasterHTTPRequestBuildStepImplementation', '{}', '{}', 1, 1, \
               'target/failed', 'Lint', NULL, NULL, 0); \
             INSERT INTO `{ns}_harbormaster`.harbormaster_buildlintmessage (buildTargetPHID, \
               path, line, characterOffset, code, severity, name, properties, dateCreated, \
               dateModified) VALUES \
             ('PHID-HMBT-1', 'src/main.c', 71, 0, 'E1', 'error', 'Bad <thing>', \
               '{\"description\":\"Use **less**.\"}', 1, 1), \
             ('PHID-HMBT-1', 'src/main.c', 3, 0, 'W1', 'warning', 'Void', '[]', 1, 1); \
             INSERT INTO `{ns}_harbormaster`.harbormaster_buildunitmessage (buildTargetPHID, \
               engine, namespace, name, result, duration, properties, dateCreated, dateModified, \
               nameIndex) VALUES \
             ('PHID-HMBT-1', '', '', 'a', 'pass', NULL, \
               '{\"coverage\":{\"src/main.c\":\"NNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNCUNNN\"}}', 1, 1, \
               'aaaaaaaaaaaa'), \
             ('PHID-HMBT-1', '', '', 'b', 'pass', NULL, \
               '{\"coverage\":{\"src/main.c\":\"NNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNNC\"}}', 1, 1, 'bbbbbbbbbbbb')",
        )
        .await;
    let (changeset, answer) = ajax_answer(&test_db, &ajax_path("101", None)).await;
    // The synthetic comment: no anchor, author or actions.
    assert!(
        changeset.contains(
            "<td colspan=\"2\"><a class=\"differential-inline-comment-anchor\"></a><div \
             class=\"differential-inline-comment inline-comment-element \
             viewer-is-object-owner differential-inline-comment-synthetic\" \
             data-sigil=\"differential-inline-comment\" data-meta=\"3_7\"><div \
             class=\"differential-inline-comment-head grouped\" \
             data-sigil=\"differential-inline-header\"><div class=\"inline-head-left\">Lint: \
             Bad &lt;thing&gt;</div><div class=\"inline-head-right\"></div></div><div \
             class=\"differential-inline-comment-content\"><div \
             class=\"phabricator-remarkup\"><p>Use <strong>less</strong>.</p></div></div></div>"
        ),
        "{changeset}"
    );
    assert!(!changeset.contains("Lint: Void"), "{changeset}");
    let metadata = &answer["javelin_metadata"][7];
    assert_eq!(metadata["id"], json!(null));
    assert_eq!(metadata["phid"], json!(null));
    assert_eq!(metadata["number"], json!("71"));
    assert_eq!(metadata["length"], json!(0));
    assert_eq!(metadata["isSynthetic"], json!(true));
    assert_eq!(metadata["menuItems"], json!([]));
    // Merged coverage: line 71 covered by the first report, 72 by the
    // second, the others not instrumented, past the reports too.
    assert!(
        changeset.contains(
            "<td class=\"new\" colspan=\"1\" data-copy-mode=\"copy-r\">  return value_70 \
             &lt;<span class=\"bright\">= 1 &amp;&amp; argc &gt; 0</span>;\n</td><td \
             class=\"cov cov-C\"></td></tr>"
        ),
        "{changeset}"
    );
    assert!(
        changeset.contains(
            "data-copy-mode=\"copy-r\">  value_79++;\n</td><td class=\"cov cov-N\"></td></tr>"
        ),
        "{changeset}"
    );
    assert_eq!(
        answer["payload"]["coverage"],
        json!({"differential-mcoverage-803c5170888b8642f2a97e5e9423d399": "100%"})
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn suggestions_show_as_unified_diffs() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_inline_comments(&test_db).await;
    // Bob suggests another line 2: the diff of the lines around it, with
    // the context PHP keeps (the closest line saying something on either
    // side), in the unified renderer's simple mode.
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_transaction_comment SET attributes = \
             '{\"editing\":false,\"inline.state\":{\"text\":\"Why **this**?\",\
             \"hasSuggestion\":true,\"suggestionText\":\"// header two\\\\n\"}}' WHERE id = 1",
        )
        .await;
    let (changeset, _) = ajax_answer(&test_db, &ajax_path("101", None)).await;
    let view = "<div class=\"differential-inline-comment-content\"><div \
                class=\"inline-suggestion-view PhabricatorMonospaced\"><table \
                class=\"diff-1up-simple-table\"><tr><td class=\"right\" \
                data-copy-mode=\"copy-unified\">#include &lt;stdio.h&gt;\n</td></tr><tr><td \
                class=\"left old\"><span data-aural=\"1\" class=\"aural-only\">- </span>";
    assert!(changeset.contains(view), "{changeset}");
    assert!(
        changeset.contains(
            "<td class=\"right new\" data-copy-mode=\"copy-unified\"><span data-aural=\"1\" \
             class=\"aural-only\">+ </span>"
        ),
        "{changeset}"
    );
    assert!(
        changeset.contains(
            "<tr><td class=\"right\" data-copy-mode=\"copy-unified\">// header comment \
             3\n</td></tr></table></div><div class=\"phabricator-remarkup\"><p>Why \
             <strong>this</strong>?</p></div>"
        ),
        "{changeset}"
    );
    // A suggestion which changes nothing shows no diff.
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_transaction_comment SET attributes = \
             '{\"inline.state\":{\"text\":\"Why **this**?\",\"hasSuggestion\":true,\
             \"suggestionText\":\"// header comment 2\\\\n\"}}' WHERE id = 1",
        )
        .await;
    let (changeset, _) = ajax_answer(&test_db, &ajax_path("101", None)).await;
    assert!(!changeset.contains("inline-suggestion-view"), "{changeset}");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn unified_changesets_show_like_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_inline_comments(&test_db).await;
    let path = ajax_path("101", None).replace("device=2up", "device=1up");
    let (changeset, answer) = ajax_answer(&test_db, &path).await;
    // Unchanged lines once, numbered on both sides; removed lines, then
    // added ones, with their aural signs.
    assert!(
        changeset.starts_with(
            "<table class=\"differential-diff remarkup-code PhabricatorMonospaced diff-1up\" \
             data-sigil=\"differential-diff\"><colgroup><col class=\"num\" /><col \
             class=\"num\" /><col class=\"copy\" /><col class=\"unified\" /></colgroup>"
        ),
        "{changeset}"
    );
    assert!(
        changeset.contains(
            "<tr><td id=\"C101OL1\" class=\"n\" data-n=\"1\"></td><td id=\"C101NL1\" \
             class=\"right n\" data-n=\"1\"></td><td class=\"copy\"></td><td \
             class=\"right\" data-copy-mode=\"copy-unified\">#include &lt;stdio.h&gt;\n</td></tr>"
        ),
        "{changeset}"
    );
    assert!(
        changeset.contains(
            "<td class=\"left old n\"></td><td class=\"copy\"></td><td class=\"left \
             old\"><span data-aural=\"1\" class=\"aural-only\">- </span>"
        ),
        "{changeset}"
    );
    // Bob's comment on the right, then Alice's reply: one per row, without
    // pairs.
    assert!(
        changeset.contains(
            "</td></tr><tr class=\"inline\" data-sigil=\"inline-row\" data-meta=\"3_8\"><td \
             class=\"n\"></td><td class=\"n\"><a href=\"#\" class=\"reveal-inline\" \
             data-sigil=\"reveal-inline\" data-mustcapture=\"1\"><span class=\"visual-only \
             phui-icon-view phui-font-fa fa-comment\" data-sigil=\"has-tooltip\" \
             data-meta=\"3_6\" aria-hidden=\"true\"></span></a></td><td \
             class=\"copy\"></td><td colspan=\"2\" id=\"anchor-inline-1\"><a \
             name=\"inline-1\""
        ),
        "{changeset}"
    );
    assert_eq!(answer["payload"]["rendererKey"], json!("1up"));
    assert_eq!(
        answer["payload"]["undoTemplates"]["l"],
        json!(
            "<table><tr class=\"inline\" data-sigil=\"inline-row\"><td class=\"n\"></td><td \
             class=\"n\"></td><td class=\"copy\"></td><td colspan=\"2\"><div \
             class=\"differential-inline-undo\">Changes discarded. <a href=\"#\" \
             data-sigil=\"differential-inline-comment-undo\">Undo</a></div></td></tr></table>"
        )
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn comparisons_are_parsed_like_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    // Diff 9's `src/a.c` against diff 7's: the line both diffs change
    // differs ("2" against "3"), and it is a line the originals changed,
    // so it isn't a "rebase" line.
    let response = get(&test_db, &ajax_path("12/10", None)).await;
    assert_eq!(response.status(), StatusCode::OK, "{response:?}");
    let answer: Value = serde_json::from_str(
        text(response)
            .await
            .strip_prefix("for (;;);")
            .expect("an Ajax answer"),
    )
    .unwrap();
    let changeset = answer["payload"]["changeset"].as_str().unwrap();
    assert!(
        changeset.contains(
            "<td id=\"C10NL1\" class=\" n\" data-n=\"1\"></td><td class=\"\" \
             data-copy-mode=\"copy-l\">int x;\n</td>"
        ),
        "{changeset}"
    );
    assert!(
        changeset.contains(
            "<td id=\"C10NL2\" class=\"old n\" data-n=\"2\"></td><td class=\"old\" \
             data-copy-mode=\"copy-l\">int y = <span class=\"bright\">2</span>;\n</td>"
        ),
        "{changeset}"
    );
    assert!(
        changeset.contains(
            "<td id=\"C12NL2\" class=\"new n\" data-n=\"2\"></td><td class=\"copy\"></td><td \
             class=\"new\" colspan=\"2\" data-copy-mode=\"copy-r\">int y = <span \
             class=\"bright\">3</span>;\n</td>"
        ),
        "{changeset}"
    );
    assert_eq!(answer["payload"]["isHidden"], json!(false));

    // A changeset against its own old file: the new file on the left.
    let response = get(&test_db, &ajax_path("12/-1", None)).await;
    let changeset = text(response).await;
    assert!(changeset.contains("id=\\\"C12NL2\\\""), "{changeset}");
    assert!(changeset.contains("id=\\\"C12OL2\\\""), "{changeset}");
    assert!(!changeset.contains("rebase"), "{changeset}");

    // Alice's draft on the new file of diff 7 shows on the left of the
    // comparison, whose line IDs are diff 7's new lines.
    test_db
        .execute(
            "INSERT INTO `{ns}_differential`.differential_transaction_comment (id, phid, \
               transactionPHID, authorPHID, viewPolicy, editPolicy, commentVersion, content, \
               contentSource, isDeleted, dateCreated, dateModified, isNewFile, lineNumber, \
               lineLength, hasReplies, attributes, changesetID, revisionPHID) VALUES \
             (5, 'PHID-XCMT-1', NULL, 'PHID-USER-alice', 'public', 'PHID-USER-alice', 1, 'Hm', \
               '{}', 0, 30, 30, 1, 2, 0, 0, '{}', 10, 'PHID-DREV-one')",
        )
        .await;
    let (changeset, answer) = ajax_answer(&test_db, &ajax_path("12/10", None)).await;
    assert!(
        changeset.contains(
            "</td></tr><tr class=\"inline\" data-sigil=\"inline-row\" data-meta=\"3_2\"><td \
             class=\"n\"><a href=\"#\" class=\"reveal-inline\""
        ),
        "{changeset}"
    );
    assert!(
        changeset.contains("<td class=\"left\" id=\"anchor-inline-5\">"),
        "{changeset}"
    );
    assert_eq!(answer["javelin_metadata"][1]["on_right"], json!(false));
    assert_eq!(answer["javelin_metadata"][1]["changesetID"], json!("10"));
    assert_eq!(answer["javelin_metadata"][1]["isGhost"], Value::Null);

    // A changeset which doesn't load, on either side: PHP's 404, Ajax or
    // not.
    for reference in ["12/99", "99/12", "99"] {
        let response = get(&test_db, &ajax_path(reference, None)).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{reference}");
        assert!(
            response.headers().get("x-phab-fallback").is_none(),
            "{reference}"
        );
    }
    // What isn't ported goes to PHP: unusual references.
    assert_eq!(
        fallback_reason(&get(&test_db, &ajax_path("12/-2", None)).await),
        "unusual changeset references"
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
