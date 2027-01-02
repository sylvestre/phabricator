//! The Diffusion pages against one test database and the working copy
//! `scripts/seed-dev-git-repo.sh` builds.
//!
//! GIT (R1) is the working copy, visible to users; SEC (R3) the same
//! working copy, visible to administrators only; HG (R2) a Mercurial
//! repository; R7 the working copy again, with the short name "slugged".
//! Commits C2 and C5 are imported and published; C3 is not on a permanent
//! ref, C1 needs an audit, C4 is not imported.

// The checks share one database, so each page's are one long function.
#![allow(clippy::too_many_lines)]

use std::path::Path;
use std::sync::Arc;

use axum::body::{self, Body};
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use phab_core::{Config, hash};
use phab_db::Database;
use phab_db::testing::TestDatabase;
use phab_web::{FALLBACK_HEADER, WebState};
use serde_json::json;
use tower::ServiceExt;

const NOW: i64 = 1_794_700_000;
const DIGEST_KEY_HEX: &str = "00112233445566778899aabbccddeeff";

const ALICE: &str = "phsid=alice-token";
const ROOT: &str = "phsid=root-token";

const C1: &str = "d61f24fe3e14bb3307532a9bc02968d7462cb336";
const C2: &str = "85948bd7ad4beca2df6fabad0d7f08b90365eff5";
const C3: &str = "59965686ade70d003a571d2352862b01b4c3c3b8";
const C4: &str = "20fb56cd8ff000f2f791dc647906b4c5a9bef267";
const C5: &str = "81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4";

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
        phab_app_files::mime::MimeCommand::parse("file --brief --mime")
    }
}

/// The failed checks: the pages are slow to set up, so one run reports
/// every failure.
static FAILURES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn fail(message: String) {
    FAILURES.lock().unwrap().push(message);
}

macro_rules! check {
    ($condition:expr, $page:expr) => {
        if !$condition {
            fail(format!(
                "line {}: {}\n{}",
                line!(),
                stringify!($condition),
                $page
            ));
        }
    };
    ($condition:expr) => {
        if !$condition {
            fail(format!("line {}: {}", line!(), stringify!($condition)));
        }
    };
}

macro_rules! check_eq {
    ($left:expr, $right:expr) => {{
        let (left, right) = (&$left, &$right);
        if left != right {
            fail(format!(
                "line {}: {} == {}: {left:?} != {right:?}",
                line!(),
                stringify!($left),
                stringify!($right)
            ));
        }
    }};
}

struct Fixture {
    test_db: TestDatabase,
    _directory: tempfile::TempDir,
}

/// A CSRF token of the session `token` of `phid`.
async fn csrf_token(fixture: &Fixture, phid: &str, token: &str) -> String {
    use phab_auth::csrf::{self, CsrfSecret};
    let phab_auth::Outcome::Done(key) = csrf::load_key(fixture.test_db.database()).await.unwrap()
    else {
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

fn session_key(token: &str) -> String {
    hash::hmac_sha256(token.as_bytes(), &hex::decode(DIGEST_KEY_HEX).unwrap()).unwrap()
}

fn seed_repository(directory: &Path) {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/seed-dev-git-repo.sh");
    let output = std::process::Command::new("sh")
        .arg(script)
        .arg(directory)
        .output()
        .expect("running seed-dev-git-repo.sh");
    assert!(
        output.status.success(),
        "seed-dev-git-repo.sh: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn setup() -> Option<Fixture> {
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
        "audit",
        "cache",
        "search",
        "daemon",
        "worker",
        "herald",
        "draft",
    ])
    .await?;
    let directory = tempfile::tempdir().expect("a temporary directory");
    let copy = directory.path().join("2");
    seed_repository(&copy);
    // localPath is unique: each repository spells the path its own way.
    let base = copy.display().to_string();
    let (git, hg, secret, slugged) = (
        format!("{base}/"),
        format!("{base}/."),
        format!("{base}/./"),
        format!("{base}/./."),
    );
    let master = hash::digest_for_index(b"master");
    let commit_value = serde_json::json!({
        "description": "Add a.txt and a link",
        "summary": "Add a.txt and a link",
        "authorName": "alice <alice@example.com>",
        "authorPHID": "PHID-USER-alice",
        "committerName": "",
        "committerPHID": null,
    })
    .to_string();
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
             ('PHID-USER-root', 'web', '{root}', 1, {expires}, 'PHID-SSSN-2', 0); \
             INSERT INTO `{{ns}}_repository`.repository (id, phid, name, callsign, \
               repositorySlug, versionControlSystem, details, dateCreated, dateModified, \
               viewPolicy, editPolicy, pushPolicy, localPath) VALUES \
             (1, 'PHID-REPO-git', 'Git', 'GIT', NULL, 'git', \
               '{{\"tracking-enabled\":\"active\",\"description\":\"The **test** repository\"}}', \
               1, 1, 'users', 'admin', 'admin', '{git}'), \
             (2, 'PHID-REPO-hg', 'Hg', 'HG', NULL, 'hg', '{{}}', 1, 1, 'users', 'admin', 'admin', \
               '{hg}'), \
             (3, 'PHID-REPO-secret', 'Secret', 'SEC', NULL, 'git', '{{}}', 1, 1, 'admin', 'admin', \
               'admin', '{secret}'), \
             (7, 'PHID-REPO-slugged', 'Slugged', NULL, 'slugged', 'git', '{{}}', 1, 1, 'users', \
               'admin', 'admin', '{slugged}'); \
             INSERT INTO `{{ns}}_repository`.repository_refcursor (id, phid, repositoryPHID, \
               refType, refNameHash, refNameRaw, refNameEncoding, isPermanent) VALUES \
             (1, 'PHID-RREF-1', 'PHID-REPO-git', 'branch', '{master}', 'master', 'utf8', 1), \
             (2, 'PHID-RREF-2', 'PHID-REPO-secret', 'branch', '{master}', 'master', 'utf8', 1), \
             (3, 'PHID-RREF-3', 'PHID-REPO-slugged', 'branch', '{master}', 'master', 'utf8', 1); \
             INSERT INTO `{{ns}}_repository`.repository_refposition (cursorID, commitIdentifier, \
               isClosed) VALUES (1, '{C5}', 0), (2, '{C5}', 0), (3, '{C5}', 0); \
             INSERT INTO `{{ns}}_repository`.repository_commit (id, repositoryID, phid, \
               commitIdentifier, epoch, auditStatus, summary, importStatus, authorPHID) VALUES \
             (10, 1, 'PHID-CMIT-2', '{C2}', 1794600100, 'none', 'Add a.txt and a link', 1035, \
               'PHID-USER-alice'), \
             (11, 1, 'PHID-CMIT-5', '{C5}', 1794600400, 'none', 'Merge branch ''feature''', 1035, \
               NULL), \
             (12, 1, 'PHID-CMIT-3', '{C3}', 1794600200, 'none', 'Add b.txt', 11, NULL), \
             (13, 1, 'PHID-CMIT-1', '{C1}', 1794600000, 'needs-audit', 'Add the README', 1035, \
               NULL); \
             INSERT INTO `{{ns}}_repository`.repository_commitdata (commitID, authorName, \
               commitMessage, commitDetails) VALUES \
             (10, 'alice <alice@example.com>', 'Add a.txt and a link\n\nSee D1.', \
               '{{\"authorPHID\":\"PHID-USER-alice\",\"authorEpoch\":1794600100}}'), \
             (11, 'alice <alice@example.com>', 'Merge branch ''feature''', '{{}}'), \
             (12, 'alice <alice@example.com>', 'Add b.txt', '{{}}'), \
             (13, 'alice <alice@example.com>', 'Add the README', '{{}}'); \
             INSERT INTO `{{ns}}_repository`.repository_path (id, path, pathHash) VALUES \
             (1, '/README', MD5('/README')), (2, '/dir/a.txt', MD5('/dir/a.txt')), \
             (3, '/link', MD5('/link')), (4, '/dir/b.txt', MD5('/dir/b.txt')), \
             (5, '/dir', MD5('/dir')); \
             INSERT INTO `{{ns}}_repository`.repository_pathchange (repositoryID, pathID, \
               commitID, targetPathID, targetCommitID, changeType, fileType, isDirect, \
               commitSequence) VALUES \
             (1, 1, 10, NULL, NULL, 2, 1, 1, 2), (1, 2, 10, NULL, NULL, 1, 1, 1, 2), \
             (1, 3, 10, NULL, NULL, 1, 5, 1, 2), (1, 5, 10, NULL, NULL, 10, 4, 0, 2), \
             (1, 4, 11, NULL, NULL, 1, 1, 1, 5); \
             INSERT INTO `{{ns}}_audit`.audit_transaction (phid, authorPHID, objectPHID, \
               viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, oldValue, \
               newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             ('PHID-XACT-CMIT-1', 'PHID-APPS-x', 'PHID-CMIT-2', 'users', 'users', NULL, 0, \
               'audit:commit', 'null', '{value}', '{{}}', '{{}}', 1794600100, 1794600100); \
             INSERT INTO `{{ns}}_repository`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-CMIT-2', 32, 'PHID-DREV-1', 1, 0); \
             INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, properties, repositoryPHID, activeDiffPHID) VALUES \
             (1, 'Add a.txt', 'PHID-DREV-1', 'published', '', '', 'PHID-USER-alice', 1, 1, \
               '{{}}', 'k', 'users', 'users', '{{}}', 'PHID-REPO-git', 'PHID-DIFF-1'), \
             (2, 'Edit the README', 'PHID-DREV-2', 'needs-review', '', '', 'PHID-USER-alice', 1, \
               {NOW}, '{{}}', 'k', 'users', 'users', '{{}}', 'PHID-REPO-git', 'PHID-DIFF-2'); \
             INSERT INTO `{{ns}}_differential`.differential_affectedpath (repositoryID, pathID, \
               revisionID) VALUES (1, 1, 2); \
             INSERT INTO `{{ns}}_repository`.repository_parents (childCommitID, parentCommitID) \
               VALUES (11, 12), (12, 10), (10, 13); \
             INSERT INTO `{{ns}}_repository`.repository_summary (repositoryID, size, lastCommitID, \
               epoch) VALUES (1, 4, 11, 1794600400); \
             INSERT INTO `{{ns}}_repository`.repository_statusmessage (repositoryID, statusType, \
               statusCode, parameters, epoch, messageCount) VALUES \
             (1, 'init', 'okay', '{{}}', {NOW}, 0), (1, 'fetch', 'okay', '{{}}', {NOW}, 0); \
             INSERT INTO `{{ns}}_daemon`.daemon_log (daemon, host, pid, argv, explicitArgv, \
               dateCreated, dateModified, status, daemonID) VALUES \
             ('PhabricatorRepositoryPullLocalDaemon', 'h', 1, '[]', '[]', 1, {NOW}, 'run', 'd1')",
            alice = session_key("alice-token"),
            root = session_key("root-token"),
            expires = NOW + 29 * 86_400,
            value = commit_value.replace('\'', "''"),
        ))
        .await;
    Some(Fixture {
        test_db,
        _directory: directory,
    })
}

async fn get_with(
    fixture: &Fixture,
    path: &str,
    cookie: &str,
    user_agent: Option<&str>,
) -> Response {
    let config = Config::default();
    let state = Arc::new(State {
        database: fixture.test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        config,
    });
    let mut request = Request::get(path).header(header::COOKIE, cookie);
    if let Some(agent) = user_agent {
        request = request.header(header::USER_AGENT, agent);
    }
    phab_web::router::<State>()
        .layer(axum::middleware::map_request(modern_style))
        .with_state(state)
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

async fn get(fixture: &Fixture, path: &str, cookie: &str) -> Response {
    get_with(fixture, path, cookie, None).await
}

async fn post(fixture: &Fixture, path: &str, body: &str) -> Response {
    post_with(fixture, path, body, None).await
}

/// Posts `body` as Alice, with `csrf` in `X-Phabricator-Csrf` as
/// `JX.Request` and `JX.Workflow` send it.
async fn post_with(fixture: &Fixture, path: &str, body: &str, csrf: Option<&str>) -> Response {
    let config = Config::default();
    let state = Arc::new(State {
        database: fixture.test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        config,
    });
    let mut request = Request::post(path)
        .header(header::COOKIE, ALICE)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    if let Some(csrf) = csrf {
        request = request.header("X-Phabricator-Csrf", csrf);
    }
    let request = request.body(Body::from(body.to_owned())).unwrap();
    phab_web::router::<State>()
        .layer(axum::middleware::map_request(modern_style))
        .with_state(state)
        .oneshot(request)
        .await
        .unwrap()
}

/// The payload of an `AphrontAjaxResponse`.
async fn payload(fixture: &Fixture, path: &str) -> serde_json::Value {
    let text = page(fixture, path, ALICE).await;
    let Some(json) = text.strip_prefix("for (;;);") else {
        fail(format!("{path}: no JSON shield: {text}"));
        return serde_json::Value::Null;
    };
    let envelope: serde_json::Value = serde_json::from_str(json).unwrap();
    envelope["payload"].clone()
}

async fn page(fixture: &Fixture, path: &str, cookie: &str) -> String {
    let response = get(fixture, path, cookie).await;
    let status = response.status();
    let reason = response
        .headers()
        .get(FALLBACK_HEADER)
        .map(|value| value.to_str().unwrap().to_owned());
    let bytes = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    if status != StatusCode::OK {
        fail(format!("{path} as {cookie}: {status} {reason:?} {text}"));
    }
    text
}

async fn fallback(fixture: &Fixture, path: &str) -> String {
    let response = get(fixture, path, ALICE).await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST, "{path}");
    response.headers()[FALLBACK_HEADER]
        .to_str()
        .unwrap()
        .to_owned()
}

async fn redirect(fixture: &Fixture, path: &str) -> String {
    let response = get(fixture, path, ALICE).await;
    if response.status() != StatusCode::FOUND {
        fail(format!(
            "{path}: {} instead of a redirect",
            response.status()
        ));
    }
    response
        .headers()
        .get(header::LOCATION)
        .map(|value| value.to_str().unwrap().to_owned())
        .unwrap_or_default()
}

async fn home_and_policies(fixture: &Fixture) {
    let page = page(fixture, "/diffusion/GIT/", ALICE).await;
    check!(
        page.contains("<title>Git · rGIT · Phabricator</title>"),
        page
    );
    check!(page.contains("Active"), page);
    check!(page.contains("The <strong>test</strong> repository"), page);
    // The top directory of master, and the README.
    check!(page.contains("<h2><a href=\"/diffusion/GIT/browse/master/\">Git (master)</a></h2>"));
    check!(
        page.contains("href=\"/diffusion/GIT/browse/master/dir/\""),
        page
    );
    check!(page.contains("data-path=\"dir/\""), page);
    check!(page.contains("data-path=\"README\""), page);
    check!(page.contains("data-lastmodified=\"/diffusion/GIT/lastmodified/master/;"));
    check!(page.contains("href=\"/diffusion/GIT/history/master/README\""));
    check!(page.contains("<h2>README</h2>"), page);
    check!(page.contains("Hello"), page);
    // The branches to switch to.
    check!(page.contains("Branch: master"), page);
    check!(
        page.contains("href=\"/diffusion/GIT/browse/feature/\""),
        page
    );
    check!(page.contains("href=\"/diffusion/GIT/clone/\""), page);
    check!(page.contains("aria-current=\"page\"><span class=\"fa fa-code\""));

    // An unknown branch.
    let page = self::page(fixture, "/diffusion/GIT/repository/nope/", ALICE).await;
    check!(page.contains("No Such Branch"), page);
    check!(
        page.contains("There is no branch named ") && page.contains("nope"),
        page
    );

    // The canonical URI is the callsign's, or the short name's.
    check_eq!(redirect(fixture, "/diffusion/1/").await, "/diffusion/GIT/");
    check_eq!(
        redirect(fixture, "/diffusion/7/browse/master/README").await,
        "/source/slugged/browse/master/README"
    );
    let page = self::page(fixture, "/source/slugged/", ALICE).await;
    check!(
        page.contains("href=\"/source/slugged/browse/master/dir/\""),
        page
    );

    // A repository the viewer can't see: the policy exception.
    let response = get(fixture, "/diffusion/SEC/", ALICE).await;
    check_eq!(response.status(), StatusCode::FORBIDDEN);
    let page = self::page(fixture, "/diffusion/SEC/", ROOT).await;
    check!(page.contains("Secret"), page);
    check_eq!(
        get(fixture, "/diffusion/NOPE/", ALICE).await.status(),
        StatusCode::NOT_FOUND
    );
    check_eq!(
        get(fixture, "/source/nope/", ALICE).await.status(),
        StatusCode::NOT_FOUND
    );

    // What PHP serves.
    check_eq!(
        fallback(fixture, "/diffusion/HG/").await,
        "Mercurial repositories"
    );
    // PHP no longer serves repositories (Bug 2077950): a Git client gets
    // the pages, and the repository's default controller the other paths.
    let response = get_with(fixture, "/diffusion/GIT/info/refs", ALICE, Some("git/2.43")).await;
    check_eq!(response.status(), StatusCode::FOUND);
    check_eq!(response.headers()[header::LOCATION], "/diffusion/GIT/");
    check_eq!(
        get_with(fixture, "/diffusion/GIT/", ALICE, Some("git/2.43"))
            .await
            .status(),
        StatusCode::OK
    );
    fallback(fixture, "/diffusion/GIT/manage/uris/").await;
    fallback(fixture, "/diffusion/GIT/browse/master/?grep=Hello").await;
    fallback(fixture, "/diffusion/GIT/browse/master/README?view=raw").await;
}

/// `DiffusionRepositoryDefaultController`: the paths no other route takes
/// redirect to the repository, after its canonical path.
async fn catch_all(fixture: &Fixture) {
    for (path, location) in [
        ("/diffusion/GIT", "/diffusion/GIT/"),
        ("/diffusion/1", "/diffusion/GIT/"),
        ("/diffusion/1/foo", "/diffusion/GIT/foo"),
        ("/diffusion/GIT/foo/bar", "/diffusion/GIT/"),
        ("/diffusion/GIT/manage", "/diffusion/GIT/"),
        ("/diffusion/GIT/edit/", "/diffusion/GIT/"),
        ("/diffusion/GIT/edit/dangerous/", "/diffusion/GIT/"),
        ("/diffusion/GIT/uri/credential/1/edit/", "/diffusion/GIT/"),
        ("/diffusion/GIT/commit/ABC/", "/diffusion/GIT/"),
        ("/diffusion/GIT/clone/x", "/diffusion/GIT/"),
        ("/diffusion/7", "/source/slugged/"),
        ("/source/slugged", "/source/slugged/"),
        ("/source/slugged.git", "/source/slugged/"),
        // The canonical path first, as PHP's `getCanonicalPath()`.
        (
            "/source/slugged.git/info/refs?service=git-upload-pack",
            "/source/slugged/info/refs",
        ),
        ("/source/slugged/info/refs", "/source/slugged/"),
        ("/source/GIT/x", "/diffusion/GIT/x"),
        // Mercurial repositories redirect too.
        ("/diffusion/HG", "/diffusion/HG/"),
        ("/diffusion/HG/x", "/diffusion/HG/"),
    ] {
        let found = redirect(fixture, path).await;
        check!(found == location, format!("{path}: {found}"));
    }
    check_eq!(
        get(fixture, "/diffusion/SEC", ALICE).await.status(),
        StatusCode::FORBIDDEN
    );
    check_eq!(
        get(fixture, "/diffusion/NOPE/x", ALICE).await.status(),
        StatusCode::NOT_FOUND
    );
    check_eq!(
        get(fixture, "/source/nope.git", ALICE).await.status(),
        StatusCode::NOT_FOUND
    );
    // What PHP answers otherwise: Ajax requests (JSON), posts, paths nginx
    // normalizes.
    check_eq!(
        fallback(fixture, "/diffusion/GIT/x?__ajax__=1").await,
        "an Ajax request"
    );
    check_eq!(
        fallback(fixture, "/diffusion/GIT/a%20b").await,
        "a path nginx normalizes"
    );
    check_eq!(
        fallback(fixture, "/diffusion/GIT/x/../y").await,
        "a path nginx normalizes"
    );
    let response = post(fixture, "/diffusion/GIT/foo", "x=1").await;
    check_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    let response = post(fixture, "/diffusion/GIT", "x=1").await;
    check_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
}

async fn browse(fixture: &Fixture) {
    let page = page(fixture, "/diffusion/GIT/browse/master/dir/", ALICE).await;
    check!(
        page.contains("<title>dir · rGIT · Phabricator</title>"),
        page
    );
    check!(page.contains("b.txt"), page);
    check!(!page.contains("a.txt"), page);
    check!(
        page.contains("href=\"/diffusion/GIT/history/master/dir/\""),
        page
    );
    check!(
        page.contains("<a href=\"/diffusion/GIT/browse/master/\">rGIT</a>"),
        page
    );
    check!(
        page.contains(&format!("href=\"/rGIT{C5}\">{}</a>", &C5[..12])),
        page
    );

    // A file, with its lines and the open revisions touching it.
    let page = self::page(fixture, "/diffusion/GIT/browse/master/README$2", ALICE).await;
    check!(
        page.contains("<title>README · rGIT · Phabricator</title>"),
        page
    );
    check!(
        page.contains(&format!(
            "<tr class=\"diffusion-selected\"><th class=\"phabricator-source-blame-skip\" \
             data-blame=\"skip\"></th><th class=\"phabricator-source-blame-info\" \
             data-blame=\"info\" data-blame-lines=\"2\"></th><th class=\"n\"><a \
             href=\"/diffusion/GIT/browse/master/README;{C5}$2\">2</a></th><td \
             class=\"code\">World</td></tr>"
        )),
        page
    );
    check!(page.contains("Recent Open Revisions"), page);
    check!(page.contains("<a href=\"/D2\">Edit the README</a>"), page);
    check!(
        page.contains("href=\"/diffusion/GIT/change/master/README\""),
        page
    );

    // A tag, and a path deleted at the commit.
    let page = self::page(fixture, "/diffusion/GIT/browse/master/;v2", ALICE).await;
    check!(page.contains("<dt>Tag</dt><dd>v2</dd>"), page);
    check!(page.contains("Version 2"), page);
    check!(page.contains("Back to HEAD"), page);
    // Git says the path doesn't exist at the commit, which PHP rethrows.
    fallback(fixture, "/diffusion/GIT/browse/master/dir/a.txt").await;
}

async fn history_and_refs(fixture: &Fixture) {
    let page = page(fixture, "/diffusion/GIT/history/master/", ALICE).await;
    check!(
        page.contains("<title>History · rGIT · Phabricator</title>"),
        page
    );
    for commit in [C5, C4, C3, C2, C1] {
        check!(
            page.contains(&format!("href=\"/rGIT{commit}\"")),
            "{commit}: {page}"
        );
    }
    check!(page.contains("Add a.txt and a link"), page);
    // C4 is not imported.
    check!(page.contains("<em>Discovering…</em>"), page);
    check!(page.contains("Revisions: <a href=\"/D1\""), page);
    check!(
        page.contains("Author: <a href=\"/p/alice/\">alice</a>"),
        page
    );
    check!(page.contains("Audit Required"), page);
    check!(page.contains("2026-11-13"), page);

    let page = self::page(fixture, "/diffusion/GIT/history/master/README", ALICE).await;
    check!(page.contains(&format!("href=\"/rGIT{C2}\"")), page);
    check!(!page.contains(&format!("href=\"/rGIT{C4}\"")), page);

    let page = self::page(fixture, "/diffusion/GIT/branches/", ALICE).await;
    let master = page.find(">master</a>").unwrap_or(usize::MAX);
    let feature = page.find(">feature</a>").unwrap_or(0);
    check!(master < feature, page);
    check!(page.contains("title=\"Default Branch\""), page);
    check!(page.contains("Merge branch "), page);
    check!(
        page.contains("href=\"/diffusion/GIT/compare/?head=feature\""),
        page
    );

    let page = self::page(fixture, "/diffusion/GIT/tags/", ALICE).await;
    check!(
        page.contains("href=\"/diffusion/GIT/history/master/;v1\">v1</a>"),
        page
    );
    check!(page.contains("Version 2"), page);
    check!(
        page.contains("href=\"/diffusion/GIT/browse/master/;v2\""),
        page
    );
}

async fn commits(fixture: &Fixture) {
    let page = page(fixture, &format!("/rGIT{C2}"), ALICE).await;
    check!(page.contains("Add a.txt and a link</h1>"), page);
    check!(page.contains("See <a"), page);
    check!(
        page.contains(
            "<a href=\"/p/alice/\">alice</a> <span class=\"muted\">Authored on 2026-11-13"
        )
    );
    check!(
        page.contains("<dt>Differential Revision</dt><dd><a href=\"/D1\""),
        page
    );
    check!(
        page.contains(&format!("<dt>Parents</dt><dd><a href=\"/rGIT{C1}\"")),
        page
    );
    check!(page.contains("tag: v2"), page);
    check!(
        page.contains("data-php-fragment=\"/diffusion/GIT/commit/"),
        page
    );
    check!(page.contains("committed <a href"), page);
    check!(page.contains("Changes (3)"), page);
    check!(page.contains("data-path=\"dir/a.txt\""), page);
    check!(page.contains("World"), page);
    // A short hash names the same commit.
    let short = self::page(fixture, &format!("/rGIT{}", &C2[..12]), ALICE).await;
    check!(short.contains("Add a.txt and a link</h1>"), short);

    let page = self::page(fixture, &format!("/rGIT{C5}"), ALICE).await;
    check!(page.contains("Merged Changes"), page);
    check!(page.contains(&format!("href=\"/rGIT{C3}\"")), page);
    check!(page.contains("data-path=\"dir/b.txt\""), page);

    check_eq!(
        redirect(fixture, &format!("/R1:{C2}")).await,
        format!("/rGIT{C2}")
    );
    check_eq!(
        redirect(fixture, &format!("/source/slugged/commit/{C2}")).await,
        format!("/R7:{C2}")
    );
    check_eq!(
        fallback(fixture, &format!("/rGIT{C3}")).await,
        "an unpublished commit"
    );
    check_eq!(
        fallback(fixture, &format!("/rGIT{C1}")).await,
        "a commit with audits"
    );
    fallback(fixture, &format!("/rGIT{C4}")).await;
    // The raw diff: stored once PHP has made the integrity key.
    check_eq!(
        fallback(fixture, &format!("/rGIT{C2}?diff=1")).await,
        "an HMAC key PHP has not made yet"
    );
    fixture
        .test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
             dateModified) VALUES ('file.integrity', '{DIGEST_KEY_HEX}', 1, 1)"
        ))
        .await;
    for path in [
        format!("/rGIT{C2}?diff=1"),
        format!("/diffusion/GIT/commit/{C2}/?offset=2&diff=1"),
    ] {
        let location = redirect(fixture, &path).await;
        check!(
            location.contains("/file/data/") && location.ends_with("/file"),
            location
        );
    }
    let database = fixture.test_db.database();
    let files = phab_db::sqlx::query(&format!(
        "SELECT f.name, f.mimeType, f.viewPolicy, f.ttl, a.objectPHID, b.data FROM {} f JOIN {} \
         a ON a.filePHID = f.phid JOIN {} b ON b.id = f.storageHandle ORDER BY f.id",
        database.table("file", "file"),
        database.table("file", "file_attachment"),
        database.table("file", "file_storageblob"),
    ))
    .fetch_all(database.pool())
    .await
    .unwrap();
    check_eq!(files.len(), 2);
    for row in &files {
        let column = |name: &str| phab_db::rows::opt_text(row, name).unwrap();
        check_eq!(column("name"), Some(String::new()));
        check_eq!(column("viewPolicy"), Some("no-one".to_owned()));
        check_eq!(column("objectPHID"), Some("PHID-REPO-git".to_owned()));
        check_eq!(
            phab_db::rows::opt_int(row, "ttl").unwrap(),
            Some(NOW + 2 * 86_400)
        );
        let data: Vec<u8> = phab_db::sqlx::Row::try_get(row, "data").unwrap();
        check!(String::from_utf8_lossy(&data).starts_with("diff --git "));
    }
    check_eq!(
        fallback(fixture, &format!("/R1:{C2}?diff=1")).await,
        "raw diffs of a commit through another URI"
    );
    // The pages below insert files of their own.
    fixture
        .test_db
        .execute(
            "DELETE FROM `{ns}_file`.file; DELETE FROM `{ns}_file`.file_storageblob; \
             DELETE FROM `{ns}_file`.file_attachment; ALTER TABLE `{ns}_file`.file \
             AUTO_INCREMENT = 1; ALTER TABLE `{ns}_file`.file_storageblob AUTO_INCREMENT = 1",
        )
        .await;
    check_eq!(
        get(fixture, &format!("/rSEC{C2}"), ALICE).await.status(),
        StatusCode::FORBIDDEN
    );
}

async fn scripts(fixture: &Fixture) {
    // The last change of directory entries; the graph cache answers for
    // dir/a.txt from the imported changes, where Git would name C4.
    let modified = payload(
        fixture,
        "/diffusion/GIT/lastmodified/master/?paths=%5B%22README%22%2C%22dir%2Fa.txt%22%5D&__ajax__=1",
    )
    .await;
    // PHP loads the repository before it reads `paths`: a missing or hidden
    // one is its 404 or policy error whatever the paths say.
    check_eq!(
        get(
            fixture,
            "/diffusion/NOPE/lastmodified/master/?paths=nope&__ajax__=1",
            ALICE
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    let commit = format!("<a href=\"/rGIT{C2}\">rGIT{}</a>", &C2[..12]);
    check_eq!(modified["README"]["commit"], json!(commit));
    check_eq!(modified["dir/a.txt"]["commit"], json!(commit));
    check!(
        modified["README"]["details"]
            .as_str()
            .unwrap_or_default()
            .contains("Add a.txt and a link</a></span>\u{a0}</div>")
    );
    let response = post(
        fixture,
        "/diffusion/GIT/lastmodified/master/",
        "__csrf__=nope&paths=%5B%22README%22%5D",
    )
    .await;
    check_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    // `JX.Workflow` sends the token in the header; a bad one is PHP's,
    // and so is a bad header when the field is there.
    let token = csrf_token(fixture, "PHID-USER-alice", "alice-token").await;
    for (body, header, status) in [
        (
            "paths=%5B%22README%22%5D&__wflow__=true",
            Some(token.as_str()),
            StatusCode::OK,
        ),
        (
            "paths=%5B%22README%22%5D&__wflow__=true",
            Some("nope"),
            StatusCode::MISDIRECTED_REQUEST,
        ),
        (
            "__csrf__=nope&paths=%5B%22README%22%5D",
            Some(token.as_str()),
            StatusCode::MISDIRECTED_REQUEST,
        ),
        (
            "paths=%5B%22README%22%5D",
            None,
            StatusCode::MISDIRECTED_REQUEST,
        ),
    ] {
        let response =
            post_with(fixture, "/diffusion/GIT/lastmodified/master/", body, header).await;
        if response.status() != status {
            fail(format!(
                "{body} {header:?}: {} != {status}",
                response.status()
            ));
        }
    }
    visitors_last_modified(fixture).await;

    // The branches and tags of a commit.
    let branches = payload(fixture, &format!("/diffusion/GIT/commit/{C2}/branches/")).await;
    let branches = branches.as_str().unwrap_or_default();
    check!(
        branches.contains(&format!(
            "href=\"/diffusion/GIT/browse/feature/;{C2}\">feature</a>"
        )),
        branches
    );
    check!(branches.contains(">master</a>"), branches);
    let tags = payload(
        fixture,
        &format!("/diffusion/GIT/commit/{C2}/tags/?__ajax__=1"),
    )
    .await;
    check_eq!(
        tags,
        json!("<a href=\"/diffusion/GIT/browse/master/;v2\">v2</a>")
    );
    check_eq!(
        payload(fixture, &format!("/diffusion/GIT/commit/{C5}/tags/")).await,
        json!("None")
    );

    // Blame, with the revision of C2.
    let blame = payload(fixture, "/diffusion/GIT/blame/master/README").await;
    check_eq!(blame["blame"], json!([C1, C2]));
    let info = blame["map"][C2]["info"].as_str().unwrap_or_default();
    check!(info.contains(&format!("href=\"/rGIT{C2}\"")), info);
    check!(info.contains("<a href=\"/D1\""), info);
    check!(info.contains("href=\"/p/alice/\""), info);
    check!(
        blame["map"][C1]["skip"]
            .as_str()
            .unwrap_or_default()
            .contains(&format!("?before={C1}")),
        blame
    );
    check_eq!(
        blame["epoch"],
        json!({"min": 1_794_600_000, "max": 1_794_600_100})
    );

    // The paths of "Locate File".
    check_eq!(
        payload(fixture, "/diffusion/GIT/pathtree/master/").await,
        json!({"tree": {"README": 1, "dir/": {"b.txt": 1}, "link": 1}})
    );
    let home = page(fixture, "/diffusion/GIT/", ALICE).await;
    check!(
        home.contains("data-pathtree=\"/diffusion/GIT/pathtree/master/\""),
        home
    );

    // The file page loads its blame, unless it's off.
    let file = page(fixture, "/diffusion/GIT/browse/master/README", ALICE).await;
    check!(
        file.contains("data-blame-uri=\"/diffusion/GIT/blame/master/README;"),
        file
    );
    check!(file.contains("data-blame-lines=\"2\""), file);
    check!(file.contains("Hide Blame"), file);
    let file = page(
        fixture,
        "/diffusion/GIT/browse/master/README?blame=off",
        ALICE,
    )
    .await;
    check!(!file.contains("data-blame-uri"), file);
    check!(file.contains("Show Blame"), file);

    // The graph of the history of a branch, but not of a path.
    let history = page(fixture, "/diffusion/GIT/history/master/", ALICE).await;
    check!(history.contains("data-graph-count=\"2\""), history);
    check!(
        history.contains("data-graph=\"{&#34;line&#34;:&#34;^&#34;,&#34;split&#34;:[1]"),
        history
    );
    let history = page(fixture, "/diffusion/GIT/history/master/README", ALICE).await;
    check!(!history.contains("data-graph=\""), history);
}

/// `wip/logged-out-8`: a logged-out visitor of a public install posts the
/// paths of a public repository's directory page; PHP's controller checks
/// no token, so a post without a session (a crawler's; the answer sets
/// PHP's anonymous session) or with a token which isn't the session's
/// gets the same columns. Nothing is written.
async fn visitors_last_modified(fixture: &Fixture) {
    fixture
        .test_db
        .execute(
            "UPDATE `{ns}_repository`.repository SET viewPolicy = 'public' WHERE id = 1; \
             INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1)",
        )
        .await;
    let mut config = Config::default();
    if let serde_json::Value::Object(map) = json!({
        "phabricator.base-uri": "http://phab.test/",
        "policy.allow-public": true,
    }) {
        config.push_layer("test", map);
    }
    let state = Arc::new(State {
        database: fixture.test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        config,
    });
    for (cookie, body) in [
        (None, "paths=%5B%22README%22%5D&__wflow__=true"),
        (
            Some("phsid=A%2Fvisitor"),
            "paths=%5B%22README%22%5D&__wflow__=true&__csrf__=B@stale",
        ),
        (Some("phsid=A%2Fvisitor"), "paths=%5B%22README%22%5D"),
    ] {
        let mut request = Request::post("/diffusion/GIT/lastmodified/master/")
            .header(header::HOST, "phab.test")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        if let Some(cookie) = cookie {
            request = request.header(header::COOKIE, cookie);
        }
        let response = phab_web::router::<State>()
            .layer(axum::Extension(Arc::clone(&state)))
            .with_state(Arc::clone(&state))
            .oneshot(request.body(Body::from(body)).unwrap())
            .await
            .unwrap();
        if response.status() != StatusCode::OK {
            fail(format!(
                "visitor {cookie:?} {body}: {} {:?}",
                response.status(),
                response.headers().get(FALLBACK_HEADER)
            ));
            continue;
        }
        let sets_session = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .any(|line| line.to_str().unwrap_or_default().starts_with("phsid=A%2F"));
        check_eq!(sets_session, cookie.is_none());
        let text = body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&text);
        check!(text.contains("Add a.txt and a link"), text);
    }
    fixture
        .test_db
        .execute(
            "UPDATE `{ns}_repository`.repository SET viewPolicy = 'users' WHERE id = 1; \
             DELETE FROM `{ns}_auth`.auth_hmackey WHERE keyName = 'csrf.alternate'",
        )
        .await;
}

async fn change_and_compare(fixture: &Fixture) {
    let page = page(fixture, "/diffusion/GIT/change/master/README", ALICE).await;
    check!(
        page.contains("<title>README · rGIT · Phabricator</title>"),
        page
    );
    check!(
        page.contains(&format!("href=\"/rGIT{C2}\">{}</a>", &C2[..12])),
        page
    );
    check!(page.contains("World"), page);
    check!(
        page.contains(&format!(
            "href=\"/diffusion/GIT/history/master/README;{C2}\""
        )),
        page
    );

    let page = self::page(
        fixture,
        "/diffusion/GIT/compare/?head=master&against=feature",
        ALICE,
    )
    .await;
    check!(
        page.contains("Changes on <em>master</em> but not <em>feature</em>"),
        page
    );
    check!(page.contains(&format!("href=\"/rGIT{C5}\"")), page);
    check!(page.contains(&format!("href=\"/rGIT{C4}\"")), page);
    check!(!page.contains(&format!("href=\"/rGIT{C3}\"")), page);
    check!(page.contains("data-graph="), page);
    check!(
        page.contains("href=\"/diffusion/GIT/compare/?head=feature&#38;against=master\""),
        page
    );
    let page = self::page(
        fixture,
        "/diffusion/GIT/compare/?head=feature&against=master",
        ALICE,
    )
    .await;
    check!(page.contains("Up To Date"), page);
    // A default the viewer must confirm, as PHP's dialog.
    let page = self::page(fixture, "/diffusion/GIT/compare/?head=feature", ALICE).await;
    check!(page.contains("Compare Against"), page);
    check!(page.contains("name=\"against\" value=\"master\""), page);
    // `?commit=`, which PHP's links write and its controller ignores.
    let page = self::page(
        fixture,
        &format!("/diffusion/GIT/compare/?head=feature&commit={C2}"),
        ALICE,
    )
    .await;
    check!(page.contains("name=\"against\" value=\"master\""), page);
    let page = self::page(fixture, "/diffusion/GIT/browse/master/dir/", ALICE).await;
    check!(
        page.contains("href=\"/diffusion/GIT/compare/?head=master\""),
        page
    );
}

async fn list_and_manage(fixture: &Fixture) {
    let page = page(fixture, "/diffusion/", ALICE).await;
    check!(page.contains("<a href=\"/diffusion/GIT/\">Git</a>"), page);
    check!(page.contains("4 Commits"), page);
    check!(
        page.contains(&format!("{}: Merge branch &#39;feature&#39;", &C5[..12]))
            || page.contains(&format!("{}: Merge branch &#x27;feature&#x27;", &C5[..12])),
        page
    );
    // Inactive repositories are in "All", and Secret only for admins.
    check!(!page.contains("Slugged"), page);
    let page = self::page(fixture, "/diffusion/query/all/", ALICE).await;
    check!(
        page.contains("<a href=\"/source/slugged/\">Slugged</a>"),
        page
    );
    check!(page.contains("No Commits"), page);
    check!(!page.contains("Secret"), page);
    let page = self::page(fixture, "/diffusion/query/all/", ROOT).await;
    check!(page.contains("Secret"), page);
    fallback(fixture, "/diffusion/query/abcdef/").await;
    fallback(fixture, "/diffusion/?status=open").await;

    let page = self::page(fixture, "/diffusion/GIT/manage/", ALICE).await;
    check!(
        page.contains("<title>Basics · rGIT · Phabricator</title>"),
        page
    );
    check!(page.contains("Repository Active"), page);
    check!(page.contains("<dt>Callsign</dt><dd>GIT</dd>"), page);
    check!(page.contains("Found Binary <tt>git</tt>"), page);
    check!(page.contains("Pull Daemon Running"), page);
    check!(page.contains("Task Daemon Not Running"), page);
    check!(page.contains("Working Copy OK"), page);
    check!(page.contains("Updates OK"), page);
    check!(page.contains("Fully Imported"), page);
    check!(page.contains("The <strong>test</strong> repository"), page);
    // Alice can't edit the repository.
    check!(
        page.contains("<span class=\"muted\"><span class=\"fa fa-pencil\""),
        page
    );
    let page = self::page(fixture, "/diffusion/GIT/manage/policies/", ALICE).await;
    check!(page.contains("All Users</a>"), page);
    check!(page.contains("Administrators</a>"), page);
    // The push policy went with repository hosting (Bug 2077950).
    check!(!page.contains("Pushable By"), page);
    let page = self::page(fixture, "/diffusion/GIT/manage/branches/", ALICE).await;
    check!(
        page.contains("<dt>Default Branch</dt><dd><em>master</em></dd>"),
        page
    );
    check!(page.contains("<em>All Branches</em>"), page);
    let page = self::page(fixture, "/diffusion/GIT/manage/limits/", ALICE).await;
    check!(page.contains("<em>Default (900 Seconds)</em>"), page);
    check!(!page.contains("Filesize Limit"), page);
    fallback(fixture, "/diffusion/GIT/manage/uris/").await;
    fallback(fixture, "/diffusion/GIT/manage/history/").await;
    check_eq!(
        get(fixture, "/diffusion/GIT/manage/nope/", ALICE)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

async fn commit_list(fixture: &Fixture) {
    let page = page(fixture, "/diffusion/commit/query/all/", ALICE).await;
    let names: Vec<usize> = [C5, C3, C2, C1]
        .iter()
        .map(|hash| {
            page.find(&format!("<span class=\"muted\">rGIT{}</span>", &hash[..12]))
                .unwrap_or_else(|| panic!("{hash}: {page}"))
        })
        .collect();
    check!(names.windows(2).all(|pair| pair[0] < pair[1]), page);
    check!(page.contains(&format!("<a href=\"/rGIT{C2}\">")), page);
    check!(
        page.contains("Author: <a href=\"/p/alice/\">alice</a>"),
        page
    );
    check!(page.contains("Revisions: <a href=\"/D1\""), page);
    check!(page.contains("Auditors: <em>None</em>"), page);
    check!(page.contains("Audit Required"), page);
    check!(!page.contains("Ready to Audit"), page);

    let page = self::page(fixture, "/diffusion/commit/query/authored/", ALICE).await;
    check!(page.contains(&format!("rGIT{}", &C2[..12])), page);
    check!(!page.contains(&format!("rGIT{}", &C1[..12])), page);
    let page = self::page(fixture, "/diffusion/commit/query/audited/", ALICE).await;
    check!(page.contains("No commits found."), page);
    let page = self::page(fixture, "/diffusion/commit/", ALICE).await;
    check!(
        page.contains("None of your commits are waiting on audit."),
        page
    );
    check!(!page.contains("rGIT"), page);

    // An audit of Alice's, and a commit of a repository she can't see.
    fixture
        .test_db
        .execute(
            "INSERT INTO `{ns}_repository`.repository_auditrequest (auditorPHID, commitPHID, \
               auditStatus, auditReasons) VALUES ('PHID-USER-alice', 'PHID-CMIT-1', \
               'audit-required', '[]'); \
             INSERT INTO `{ns}_repository`.repository_commit (id, repositoryID, phid, \
               commitIdentifier, epoch, auditStatus, summary, importStatus, authorPHID) VALUES \
             (20, 3, 'PHID-CMIT-secret', 'aaaabbbbccccdddd', 1794600500, 'needs-audit', \
               'Secret work', 1035, 'PHID-USER-alice')",
        )
        .await;
    let page = self::page(fixture, "/diffusion/commit/", ALICE).await;
    let ready = page.find("Ready to Audit").expect("the group");
    let commit = page
        .find(&format!("rGIT{}", &C1[..12]))
        .expect("the commit");
    check!(ready < commit, page);
    check!(
        page.contains("Auditors: <a href=\"/p/alice/\">alice</a>"),
        page
    );
    check!(!page.contains("Secret work"), page);
    let page = self::page(fixture, "/diffusion/commit/query/audited/", ALICE).await;
    check!(page.contains(&format!("rGIT{}", &C1[..12])), page);
    let page = self::page(fixture, "/diffusion/commit/query/all/", ROOT).await;
    check!(page.contains("rSECaaaabbbbcccc"), page);
    check!(page.contains("Secret work"), page);

    fallback(fixture, "/diffusion/commit/query/abcdef/").await;
    fallback(fixture, "/diffusion/commit/?authors=alice").await;

    // The commits Alice wrote, on her profile: by import, newest first.
    let page = self::page(fixture, "/people/commits/1/", ALICE).await;
    check!(page.contains("Recent Commits"), page);
    check!(page.contains(&format!("rGIT{}", &C2[..12])), page);
    check!(!page.contains(&format!("rGIT{}", &C1[..12])), page);
    check!(!page.contains("Secret work"), page);
    let page = self::page(fixture, "/people/commits/1/", ROOT).await;
    let secret = page.find("Secret work").expect("the secret commit");
    let public = page
        .find(&format!("rGIT{}", &C2[..12]))
        .expect("the commit");
    check!(secret < public, page);
    let page = self::page(fixture, "/people/commits/2/", ALICE).await;
    check!(!page.contains("rGIT"), page);
    check_eq!(
        get(fixture, "/people/commits/99/", ALICE).await.status(),
        StatusCode::NOT_FOUND
    );
}

async fn identities(fixture: &Fixture) {
    fixture
        .test_db
        .execute(
            "INSERT INTO `{ns}_repository`.repository_identity (id, phid, dateCreated, \
               dateModified, automaticGuessedUserPHID, manuallySetUserPHID, \
               currentEffectiveUserPHID, identityNameHash, identityNameRaw, \
               identityNameEncoding, authorPHID, emailAddress) VALUES \
             (1, 'PHID-RIDT-alice', 1, 1, 'PHID-USER-alice', NULL, 'PHID-USER-alice', \
               'aaaaaaaaaaaa', 'alice <alice@example.com>', 'utf8', 'x', 'alice@example.com'), \
             (2, 'PHID-RIDT-else', 1, 1, NULL, 'unassigned()', NULL, 'bbbbbbbbbbbb', \
               'Someone <someone@example.com>', 'utf8', 'x', 'someone@example.com'), \
             (3, 'PHID-RIDT-latin', 1, 1, NULL, NULL, NULL, 'cccccccccccc', 'Ren\\xe9', \
               'latin1', 'x', NULL)",
        )
        .await;
    let page = page(fixture, "/diffusion/identity/view/1/", ALICE).await;
    check!(
        page.contains("alice &lt;alice@example.com&gt;</h1>")
            || page.contains("alice &#60;alice@example.com&#62;</h1>"),
        page
    );
    check!(
        page.contains("<dt>Email Address</dt><dd>alice@example.com</dd>"),
        page
    );
    check!(
        page.contains("<dt>Effective User</dt><dd><a href=\"/p/alice/\">alice</a></dd>"),
        page
    );
    check!(
        page.contains("<dt>Assigned To</dt><dd><em>None</em></dd>"),
        page
    );
    check!(page.contains("Assigned</span>"), page);
    check!(page.contains("/diffusion/identity/edit/1/"), page);
    let page = self::page(fixture, "/diffusion/identity/view/2/", ALICE).await;
    check!(page.contains("<em>Explicitly Unassigned</em>"), page);
    check!(page.contains("Unassigned</span>"), page);
    check_eq!(
        fallback(fixture, "/diffusion/identity/view/3/").await,
        "an identity in another encoding"
    );
    check_eq!(
        get(fixture, "/diffusion/identity/view/9/", ALICE)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    fixture
        .test_db
        .execute("DELETE FROM `{ns}_repository`.repository_identity WHERE id = 3")
        .await;
    let page = self::page(fixture, "/diffusion/identity/", ALICE).await;
    let second = page.find("Someone").expect("identity 2");
    let first = page.find("Matches User: alice").expect("identity 1");
    check!(second < first, page);
    check!(page.contains("Explicitly Unassigned"), page);
    check!(page.contains("href=\"/diffusion/identity/view/1/\""), page);
    self::page(fixture, "/diffusion/identity/query/all/", ALICE).await;
    fallback(fixture, "/diffusion/identity/query/abcdef/").await;
    fallback(fixture, "/diffusion/identity/?match=alice").await;
}

async fn lint_and_external(fixture: &Fixture) {
    let page = page(fixture, "/diffusion/lint/", ALICE).await;
    check!(page.contains("No data available."), page);
    fixture
        .test_db
        .execute(
            "INSERT INTO `{ns}_repository`.repository_branch (id, repositoryID, name, \
               lintCommit, dateCreated, dateModified) VALUES (1, 1, 'master', NULL, 1, 1), \
               (2, 3, 'master', NULL, 1, 1); \
             INSERT INTO `{ns}_repository`.repository_lintmessage (branchID, path, line, \
               authorPHID, code, severity, name, description) VALUES \
             (1, '/a', 1, 'PHID-USER-alice', 'E1', 'error', 'Bad', 'Very <bad>'), \
             (1, '/b', 1, 'PHID-USER-alice', 'E1', 'warning', 'Bad', 'x'), \
             (2, '/a', 1, 'PHID-USER-alice', 'S1', 'error', 'Secret', 'x'), \
             (1, '/c', 1, 'PHID-USER-root', 'R1', 'error', 'Root', 'x')",
        )
        .await;
    let page = self::page(fixture, "/diffusion/lint/", ALICE).await;
    check!(
        page.contains("<td><a href=\"/diffusion/GIT/lint/?lint=E1\">2</a></td>"),
        page
    );
    check!(
        page.contains("<td><a href=\"/diffusion/GIT/browse/?lint=E1\">2</a></td>"),
        page
    );
    check!(page.contains("<td>Warning</td>"), page);
    // MAX() of the descriptions, as PHP shows them.
    check!(page.contains("<td>x</td>") && !page.contains("Very"), page);
    check!(!page.contains("Secret") && !page.contains("Root"), page);
    fallback(fixture, "/diffusion/lint/?lint=E1").await;

    check_eq!(
        redirect(fixture, &format!("/diffusion/external/?id={C2}")).await,
        format!("/diffusion/GIT/browse/master/;{C2}")
    );
    let page = self::page(fixture, "/diffusion/external/?id=nope", ALICE).await;
    check!(
        page.contains("This external (&#34;nope&#34;) does not appear"),
        page
    );
    // A commit of a repository the viewer can't see: PHP's warning
    // (`$repositories[3]`) as its unhandled exception, which the error
    // pages draw (`styles.rs`).
    check_eq!(
        fallback(fixture, "/diffusion/external/?id=aaaabbbbccccdddd").await,
        "PHP's unhandled exceptions"
    );
    fallback(fixture, "/diffusion/external/?uri=x&id=y").await;
}

/// A request with a base URI configured, which the URI pages and the Ajax
/// answers' resources need.
async fn send_with_base(fixture: &Fixture, request: Request<Body>) -> Response {
    send_configured(fixture, request, serde_json::Map::new()).await
}

/// [`send_with_base()`] with the configuration values `values` too.
async fn send_configured(
    fixture: &Fixture,
    request: Request<Body>,
    mut values: serde_json::Map<String, serde_json::Value>,
) -> Response {
    let mut config = Config::default();
    values.insert(
        "phabricator.base-uri".to_owned(),
        json!("http://phabricator.test/"),
    );
    config.push_layer("test", values);
    let state = Arc::new(State {
        database: fixture.test_db.database().clone(),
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

/// The status, the fallback reason and the body of a request.
async fn answer(fixture: &Fixture, request: Request<Body>) -> (StatusCode, String, String) {
    let response = send_with_base(fixture, request).await;
    let status = response.status();
    let reason = response
        .headers()
        .get(FALLBACK_HEADER)
        .map(|value| value.to_str().unwrap().to_owned())
        .unwrap_or_default();
    let bytes = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, reason, String::from_utf8(bytes.to_vec()).unwrap())
}

fn get_request(path: &str) -> Request<Body> {
    Request::get(path)
        .header(header::COOKIE, ALICE)
        .body(Body::empty())
        .unwrap()
}

fn ajax_request(path: &str, body: &str) -> Request<Body> {
    Request::post(path)
        .header(header::COOKIE, ALICE)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body.to_owned()))
        .unwrap()
}

/// The clone dialog, the URI page, the refs table and a repository's
/// lint.
async fn uris_refs_and_lint(fixture: &Fixture) {
    let (status, _, page) = answer(fixture, get_request("/diffusion/GIT/clone/")).await;
    check_eq!(status, StatusCode::OK);
    check!(page.contains("Repository has no URIs set."), page);
    fixture
        .test_db
        .execute(
            "INSERT INTO `{ns}_repository`.repository_uri (id, phid, repositoryPHID, uri, \
               builtinProtocol, builtinIdentifier, ioType, displayType, isDisabled, dateCreated, \
               dateModified, credentialPHID) VALUES \
             (100, 'PHID-RURI-observe', 'PHID-REPO-git', 'https://example.com/git.git', NULL, \
               NULL, 'observe', 'always', 0, 1, 1, NULL), \
             (101, 'PHID-RURI-mirror', 'PHID-REPO-git', 'ssh://git@example.com:22/x', NULL, \
               NULL, 'mirror', 'default', 0, 1, 1, NULL), \
             (102, 'PHID-RURI-builtin', 'PHID-REPO-git', 'ssh://callsign', 'ssh', 'callsign', \
               'default', 'default', 1, 1, 1, NULL)",
        )
        .await;
    let (_, _, page) = answer(fixture, get_request("/diffusion/GIT/clone/")).await;
    check!(page.contains("https://example.com/git.git"), page);
    check!(!page.contains("example.com/x"), page);
    check!(
        page.contains("href=\"/diffusion/GIT/repository/master/\""),
        page
    );

    let (status, _, page) = answer(fixture, get_request("/diffusion/GIT/uri/view/100/")).await;
    check_eq!(status, StatusCode::OK);
    check!(page.contains("rGIT: URI 100"), page);
    check!(page.contains("Observe") && page.contains("Visible"), page);
    // Credentials went with Passphrase (Bug 2077950).
    check!(!page.contains("Credential"), page);
    check!(page.contains("Disable URI"), page);
    let (_, _, page) = answer(fixture, get_request("/diffusion/GIT/uri/view/101/")).await;
    check!(page.contains("ssh://git@example.com/x<"), page);
    check!(page.contains("Mirror") && page.contains("Hidden"), page);
    // `PhabricatorRepositoryURIQuery` ignores the rows of builtin URIs.
    for path in [
        "/diffusion/GIT/uri/view/102/",
        "/diffusion/GIT/uri/view/999/",
    ] {
        let (status, ..) = answer(fixture, get_request(path)).await;
        check_eq!(status, StatusCode::NOT_FOUND);
    }
    fixture
        .test_db
        .execute(
            "INSERT INTO `{ns}_repository`.repository_uritransaction (phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, \
               oldValue, newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             ('PHID-XACT-RURI-1', 'PHID-USER-root', 'PHID-RURI-mirror', 'users', 'users', NULL, \
               0, 'diffusion.uri.io', '\"none\"', '\"mirror\"', '{}', '{}', 1, 1)",
        )
        .await;
    let (status, reason, _) = answer(fixture, get_request("/diffusion/GIT/uri/view/101/")).await;
    check_eq!(status, StatusCode::MISDIRECTED_REQUEST);
    check_eq!(reason, "URIs with transactions");
    // Alice can't edit the repository: PHP's policy exception.
    let (status, ..) = answer(fixture, get_request("/diffusion/GIT/uri/edit/100/")).await;
    check_eq!(status, StatusCode::FORBIDDEN);
    // No route takes it: the catch-all's redirect.
    check_eq!(
        redirect(fixture, "/diffusion/GIT/uri/view/x/").await,
        "/diffusion/GIT/"
    );

    let page = self::page(fixture, "/diffusion/GIT/refs/master/", ALICE).await;
    check!(page.contains("Ref &#34;master&#34;"), page);
    check!(
        page.contains(&format!("href=\"/rGIT{C5}\">{}</a>", &C5[..12])),
        page
    );
    check!(page.contains("<td>Open</td>"), page);

    // The branch of the lint messages has no lint commit yet.
    check_eq!(
        fallback(fixture, "/diffusion/GIT/lint/").await,
        "a branch without a lint commit"
    );
    fixture
        .test_db
        .execute(&format!(
            "UPDATE `{{ns}}_repository`.repository_branch SET lintCommit = '{C5}' WHERE id = 1"
        ))
        .await;
    let page = self::page(fixture, "/diffusion/GIT/lint/", ALICE).await;
    check!(
        page.contains("<td><a href=\"/diffusion/GIT/lint/master/?lint=E1\">2</a></td>"),
        page
    );
    check!(
        page.contains("<td><a href=\"/diffusion/GIT/browse/master/?lint=E1\">2</a></td>"),
        page
    );
    check!(page.contains("R1") && !page.contains("Secret"), page);
    check!(page.contains("<dd>3</dd>") || page.contains(">3<"), page);
    let page = self::page(fixture, "/diffusion/GIT/lint/master/b", ALICE).await;
    check!(!page.contains("R1"), page);
    check_eq!(
        fallback(fixture, "/diffusion/GIT/lint/?lint=E1").await,
        "the details of a lint code"
    );
    // The policy exception of a repository Alice can't see.
    check_eq!(
        get(fixture, "/diffusion/SEC/lint/", ALICE).await.status(),
        StatusCode::FORBIDDEN
    );
}

/// The Ajax endpoints: documents, inline diffs and the path services.
async fn ajax_endpoints(fixture: &Fixture) {
    fixture
        .test_db
        .execute(
            "INSERT INTO `{ns}_file`.file_storageblob (id, data, dateCreated, dateModified) \
               VALUES (1, 'hello', 1, 1); \
             INSERT INTO `{ns}_file`.file (id, phid, name, mimeType, byteSize, storageEngine, \
               storageFormat, storageHandle, dateCreated, dateModified, authorPHID, secretKey, \
               metadata, mailKey, viewPolicy, isPartial, isDeleted, ttl, isExplicitUpload) VALUES \
             (1, 'PHID-FILE-readme', 'README', 'text/plain', 5, 'blob', 'raw', '1', 1, 1, \
               'PHID-USER-alice', 'key1xxxxxxxxxxxxxxxx', '{}', 'k', 'users', 0, 0, NULL, 0)",
        )
        .await;
    let document = "/diffusion/GIT/document/master/README";
    let (status, reason, text) = answer(
        fixture,
        ajax_request(
            document,
            "__ajax__=1&__metablock__=2&as=hexdump&filePHID=PHID-FILE-readme",
        ),
    )
    .await;
    check_eq!(status, StatusCode::OK);
    check_eq!(reason, "");
    check!(
        text.starts_with(
            "for (;;);{\"error\":null,\"payload\":{\"markup\":\"\\u003cdiv \
             class=\\\"document-engine-hexdump PhabricatorMonospaced\\\"\\u003e00000000  68 65"
        ),
        text
    );
    check!(text.contains("\"javelin_resources\":[\"http:"), text);
    let (status, found, _) = answer(
        fixture,
        ajax_request(document, "as=hexdump&filePHID=PHID-FILE-readme"),
    )
    .await;
    check_eq!(status, StatusCode::MISDIRECTED_REQUEST);
    check_eq!(found, "the standalone document page");
    // The source engine, and PHP's error for a file which doesn't exist.
    for (body, expected) in [
        ("__ajax__=1&as=source&filePHID=PHID-FILE-readme", "hello"),
        (
            "__ajax__=1&as=hexdump&filePHID=PHID-FILE-nope",
            "PHID-FILE-nope&quot;) does not exist or could not be loaded.",
        ),
    ] {
        let (status, found, text) = answer(fixture, ajax_request(document, body)).await;
        check_eq!(status, StatusCode::OK);
        check_eq!(found, "");
        check!(text.contains(expected), text);
    }

    check_eq!(
        redirect(fixture, "/diffusion/GIT/diff/?ref=master/dir/a.txt;abc").await,
        "/diffusion/GIT/change/master/dir/a.txt;abc"
    );
    check_eq!(
        redirect(fixture, "/diffusion/GIT/diff/?ref=master/README&view=r").await,
        "/diffusion/GIT/browse/master/README?view=raw"
    );
    let (status, ..) = answer(
        fixture,
        ajax_request("/diffusion/GIT/diff/", "__ajax__=1&ref=master/README"),
    )
    .await;
    check_eq!(status, StatusCode::MISDIRECTED_REQUEST);

    let (status, _, text) = answer(
        fixture,
        ajax_request(
            "/diffusion/services/path/complete/",
            "__ajax__=1&repositoryPHID=PHID-REPO-git&q=%2Fdir%2Fa",
        ),
    )
    .await;
    check_eq!(status, StatusCode::OK);
    check!(
        text.starts_with(&format!(
            "for (;;);{{\"error\":null,\"payload\":[[\"\\/dir\\/b.txt\",null,\"{}\"]],",
            &md5_of("dir/b.txt")[..7]
        )),
        text
    );
    let (status, reason, text) = answer(
        fixture,
        ajax_request(
            "/diffusion/services/path/validate/",
            "__ajax__=1&repositoryPHID=PHID-REPO-git&path=%2Fdir%2Fb.txt",
        ),
    )
    .await;
    check_eq!((status, reason), (StatusCode::OK, String::new()));
    check!(text.contains("\"payload\":{\"valid\":true}"), text);
    let (status, reason, text) = answer(
        fixture,
        ajax_request(
            "/diffusion/services/path/validate/",
            "__ajax__=1&repositoryPHID=PHID-REPO-git&path=%2Fdir",
        ),
    )
    .await;
    check!(
        text.contains("\"payload\":{\"valid\":true}"),
        format!("{status} {reason} {text}")
    );
    for body in [
        "__ajax__=1&q=%2F",
        "__ajax__=1&repositoryPHID=PHID-REPO-hg&q=%2F",
        "__ajax__=1&repositoryPHID=PHID-REPO-secret&q=%2F",
    ] {
        let (status, ..) = answer(
            fixture,
            ajax_request("/diffusion/services/path/complete/", body),
        )
        .await;
        check_eq!(status, StatusCode::MISDIRECTED_REQUEST);
    }
}

fn md5_of(text: &str) -> String {
    use md5::Digest as _;
    hex::encode(md5::Md5::digest(text.as_bytes()))
}

/// The logs of hosted repositories, which PHP removed with repository
/// hosting (Bug 2077950): Rust has no page for them (nginx sends them to
/// PHP, and the router answers what it doesn't know with a `421`).
async fn logs(fixture: &Fixture) {
    for path in [
        "/diffusion/pushlog/",
        "/diffusion/pushlog/query/all/",
        "/diffusion/pushlog/view/1/",
        "/diffusion/pulllog/",
        "/diffusion/pulllog/query/all/",
    ] {
        fallback(fixture, path).await;
    }
}

/// The rows `sql` selects, as one `line` column each.
async fn lines(fixture: &Fixture, sql: &str) -> Vec<String> {
    let database = fixture.test_db.database();
    let sql = sql.replace("{ns}", database.namespace());
    phab_db::sqlx::query(&sql)
        .fetch_all(database.pool())
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"))
        .iter()
        .map(|row| phab_db::rows::text(row, "line").expect("a line"))
        .collect()
}

/// A request as root; a form post when `pairs` is given, with `__form__`
/// and a valid CSRF token.
fn root_request(path: &str, pairs: Option<&[(&str, &str)]>, token: &str) -> Request<Body> {
    let Some(pairs) = pairs else {
        return Request::get(path)
            .header(header::COOKIE, ROOT)
            .body(Body::empty())
            .unwrap();
    };
    let mut all = vec![("__form__", "1"), ("__csrf__", token)];
    all.extend_from_slice(pairs);
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(&all)
        .finish();
    Request::post(path)
        .header(header::COOKIE, ROOT)
        .header(header::HOST, "phabricator.test")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap()
}

/// The repository writes of the management pages, as root.
async fn edits(fixture: &Fixture) {
    // The token of the dialog's form.
    let (_, _, dialog) = answer(
        fixture,
        root_request("/diffusion/GIT/edit/activate/", None, ""),
    )
    .await;
    let marker = "name=\"__csrf__\" value=\"";
    let start = dialog.find(marker).expect("a CSRF token") + marker.len();
    let token = &dialog[start..start + dialog[start..].find('"').unwrap()];
    let (status, reason, _) = answer(fixture, get_request("/diffusion/GIT/edit/activate/")).await;
    check_eq!((status, reason), (StatusCode::FORBIDDEN, String::new()));
    for (path, text) in [
        ("/diffusion/GIT/edit/activate/", "Deactivate Repository"),
        ("/diffusion/GIT/edit/publish/", "Disable Publishing"),
        ("/diffusion/GIT/edit/update/", "Schedule Update"),
        ("/diffusion/GIT/edit/delete/", "./bin/remove destroy rGIT"),
        ("/diffusion/GIT/uri/disable/100/", "Disable URI"),
    ] {
        let (status, _, page) = answer(fixture, root_request(path, None, token)).await;
        check_eq!(status, StatusCode::OK);
        check!(page.contains(text), page);
    }
    // The rows of builtin URIs are unknown URIs (Bug 2077950).
    for path in [
        "/diffusion/GIT/uri/disable/102/",
        "/diffusion/GIT/uri/disable/999/",
        "/diffusion/GIT/uri/edit/102/",
    ] {
        let (status, ..) = answer(fixture, root_request(path, None, token)).await;
        check_eq!((path, status), (path, StatusCode::NOT_FOUND));
    }
    // The dangerous and enormous changes dialogs went with hosting: the
    // repository default controller redirects them, and leaves their posts
    // to PHP.
    for path in [
        "/diffusion/GIT/edit/dangerous/",
        "/diffusion/GIT/edit/enormous/",
    ] {
        let (status, ..) = answer(fixture, root_request(path, None, token)).await;
        check_eq!((path, status), (path, StatusCode::FOUND));
        let (status, reason, _) =
            answer(fixture, root_request(path, Some(&[("x", "1")]), token)).await;
        check_eq!(
            (status, reason),
            (StatusCode::MISDIRECTED_REQUEST, "a form post".to_owned())
        );
    }
    let (status, reason, _) = answer(
        fixture,
        root_request("/diffusion/GIT/edit/activate/", Some(&[]), "nope"),
    )
    .await;
    check_eq!(
        (status, reason),
        (
            StatusCode::MISDIRECTED_REQUEST,
            "invalid CSRF tokens".to_owned()
        )
    );

    for path in [
        "/diffusion/GIT/edit/activate/",
        "/diffusion/GIT/edit/publish/",
        "/diffusion/GIT/edit/update/",
    ] {
        let response = send_with_base(fixture, root_request(path, Some(&[]), token)).await;
        if response.status() != StatusCode::FOUND {
            let reason = response.headers().get(FALLBACK_HEADER).cloned();
            fail(format!("{path}: {reason:?}"));
            continue;
        }
        check_eq!(response.status(), StatusCode::FOUND);
        check_eq!(
            response
                .headers()
                .get(header::LOCATION)
                .map(|value| value.to_str().unwrap().to_owned())
                .unwrap_or_default(),
            "http://phabricator.test/diffusion/GIT/manage/basics/"
        );
    }
    check_eq!(
        lines(
            fixture,
            "SELECT CONCAT_WS(' ', transactionType, oldValue, newValue, authorPHID, \
               contentSource) AS line FROM `{ns}_repository`.repository_transaction \
             WHERE objectPHID = 'PHID-REPO-git' ORDER BY id"
        )
        .await,
        [
            "repo:activate true \"inactive\" PHID-USER-root {\"source\":\"web\",\"params\":[]}",
            "repo:notify 1 0 PHID-USER-root {\"source\":\"web\",\"params\":[]}",
        ]
    );
    check_eq!(
        lines(
            fixture,
            "SELECT details AS line FROM `{ns}_repository`.repository WHERE id = 1"
        )
        .await,
        [
            "{\"tracking-enabled\":\"inactive\",\"description\":\"The **test** repository\",\
             \"newly-initialized\":false,\"herald-disabled\":1}"
        ]
    );
    check_eq!(
        lines(
            fixture,
            "SELECT statusCode AS line FROM `{ns}_repository`.repository_statusmessage \
             WHERE repositoryID = 1 AND statusType = 'needs-update'"
        )
        .await,
        ["okay"]
    );

    let response = send_with_base(
        fixture,
        root_request("/diffusion/GIT/uri/disable/101/", Some(&[]), token),
    )
    .await;
    check_eq!(response.status(), StatusCode::FOUND);
    check_eq!(
        lines(
            fixture,
            "SELECT CONCAT_WS(' ', isDisabled, (SELECT CONCAT_WS(' ', transactionType, \
               oldValue, newValue, contentSource) FROM \
               `{ns}_repository`.repository_uritransaction WHERE objectPHID = u.phid \
               ORDER BY id DESC LIMIT 1)) AS line FROM `{ns}_repository`.repository_uri u \
             WHERE id = 101"
        )
        .await,
        ["1 diffusion.uri.disable 0 1 {\"source\":\"web\",\"params\":[]}"]
    );

    let (status, _, page) = answer(
        fixture,
        root_request("/diffusion/GIT/uri/edit/100/", None, token),
    )
    .await;
    check_eq!(status, StatusCode::OK);
    check!(
        page.contains("Edit Repository URI 100")
            && page.contains("value=\"https://example.com/git.git\"")
            && page.contains("<option value=\"observe\" selected>Observe: Copy from a remote."),
        page
    );
    let fields = [
        ("editEngine", "true"),
        ("uri", "https://example.com/git.git"),
        ("io", "observe"),
        ("display", "never"),
    ];
    // Without `editEngine`, the form again, as a get shows it.
    let (status, reason, page) = answer(
        fixture,
        root_request("/diffusion/GIT/uri/edit/100/", Some(&fields[1..]), token),
    )
    .await;
    check_eq!((status, reason), (StatusCode::OK, String::new()));
    check!(page.contains("name=\"editEngine\" value=\"true\""), page);
    let response = send_with_base(
        fixture,
        root_request("/diffusion/GIT/uri/edit/100/", Some(&fields), token),
    )
    .await;
    check_eq!(response.status(), StatusCode::FOUND);
    check_eq!(
        lines(
            fixture,
            "SELECT CONCAT_WS(' ', u.displayType, x.transactionType, x.oldValue, x.newValue) \
               AS line FROM `{ns}_repository`.repository_uri u JOIN \
               `{ns}_repository`.repository_uritransaction x ON x.objectPHID = u.phid \
             WHERE u.id = 100"
        )
        .await,
        ["never diffusion.uri.display \"always\" \"never\""]
    );
    // Without effect, the URI is saved all the same (the editor continues
    // on no effect), without a transaction.
    let (status, ..) = answer(
        fixture,
        root_request("/diffusion/GIT/uri/edit/100/", Some(&fields), token),
    )
    .await;
    check_eq!(status, StatusCode::FOUND);
    check_eq!(
        lines(
            fixture,
            "SELECT CAST(COUNT(*) AS CHAR) AS line \
             FROM `{ns}_repository`.repository_uritransaction x \
             JOIN `{ns}_repository`.repository_uri u ON x.objectPHID = u.phid \
             WHERE u.id = 100"
        )
        .await,
        ["1"]
    );
    // The creation form, the modern style's.
    let (status, _, page) = answer(
        fixture,
        root_request("/diffusion/GIT/uri/edit/", None, token),
    )
    .await;
    check_eq!(status, StatusCode::OK);
    check!(page.contains("<h1>Create Repository URI</h1>"), page);
}

/// The Basics page of the repository edit form, as root.
async fn repository_form(fixture: &Fixture) {
    let (_, _, page) = answer(fixture, root_request("/diffusion/edit/1/", None, "")).await;
    let marker = "name=\"__csrf__\" value=\"";
    let start = page.find(marker).expect("a CSRF token") + marker.len();
    let token = &page[start..start + page[start..].find('"').unwrap()];
    check!(
        page.contains("Edit Repository: Git") && page.contains("value=\"GIT\""),
        page
    );
    let (status, reason, _) = answer(fixture, get_request("/diffusion/edit/1/")).await;
    check_eq!((status, reason), (StatusCode::FORBIDDEN, String::new()));
    // The engine loads the repository with its edit capability before it
    // selects the page: Alice's policy exception on the pages Rust doesn't
    // draw too.
    for path in [
        "/diffusion/edit/1/page/policies/",
        "/diffusion/edit/1/page/symbols/",
    ] {
        let (status, reason, _) = answer(fixture, get_request(path)).await;
        check_eq!((status, reason), (StatusCode::FORBIDDEN, String::new()));
    }
    // Creation: "Can Create Repositories" (administrators by default)
    // before anything else; posts and the forms of those who may create
    // repositories stay PHP's.
    for path in [
        "/diffusion/edit/",
        "/diffusion/edit/?vcs=git",
        "/diffusion/edit/form/default/",
        "/diffusion/edit/nocreate/",
    ] {
        let (status, reason, page) = answer(fixture, get_request(path)).await;
        check_eq!((status, reason), (StatusCode::FORBIDDEN, String::new()));
        check!(
            page.contains("You do not have permission to create new repositories."),
            page
        );
        let (status, reason, _) = answer(fixture, root_request(path, None, "")).await;
        check_eq!(
            (status, reason),
            (
                StatusCode::MISDIRECTED_REQUEST,
                "Diffusion pages Rust doesn't draw".to_owned()
            )
        );
    }
    let (status, reason, _) = answer(fixture, ajax_request("/diffusion/edit/", "vcs=git")).await;
    check_eq!(
        (status, reason),
        (
            StatusCode::MISDIRECTED_REQUEST,
            "Diffusion pages Rust doesn't draw".to_owned()
        )
    );
    let fields = [
        ("editEngine", "true"),
        ("name", "Git"),
        ("callsign", "GIT"),
        ("shortName", ""),
        ("description", "The new **test** repository"),
        ("description_metadata", "{}"),
    ];
    for (path, reason) in [
        (
            "/diffusion/edit/1/page/policies/",
            "the pages of the repository form whose fields Rust doesn't write",
        ),
        (
            "/diffusion/edit/1/page/limits/",
            "a form without one of its fields",
        ),
    ] {
        let (status, why, _) = answer(fixture, root_request(path, Some(&fields), token)).await;
        check_eq!(
            (status, why),
            (StatusCode::MISDIRECTED_REQUEST, reason.to_owned())
        );
    }
    // PHP's 404 for a repository which doesn't exist, as for one the
    // viewer can't see: PHP's, so that they look alike.
    let (status, reason, _) = answer(
        fixture,
        root_request("/diffusion/edit/9/", Some(&fields), token),
    )
    .await;
    check_eq!(
        (status, reason),
        (
            StatusCode::MISDIRECTED_REQUEST,
            "repositories the viewer can't see".to_owned()
        )
    );
    // The pages Rust doesn't draw: the same for a repository which
    // doesn't exist and for one Alice can't see (R3).
    for path in [
        "/diffusion/edit/9/page/nowhere/",
        "/diffusion/edit/3/page/nowhere/",
    ] {
        let (status, reason, _) = answer(fixture, get_request(path)).await;
        check_eq!(
            (path, status, reason),
            (
                path,
                StatusCode::MISDIRECTED_REQUEST,
                "repositories the viewer can't see".to_owned()
            )
        );
    }
    let tagged = [&fields[..], &[("projectPHIDs[]", "PHID-PROJ-x")]].concat();
    let (status, why, _) = answer(
        fixture,
        root_request("/diffusion/edit/1/", Some(&tagged), token),
    )
    .await;
    check_eq!(
        (status, why),
        (
            StatusCode::MISDIRECTED_REQUEST,
            "tags PHP refuses".to_owned()
        )
    );
    // A callsign PHP refuses: PHP's form again with its errors, which the
    // Phabricator style draws (`tests/styles.rs` has no repository the
    // viewer edits; the parity corpus `diffusion-repository-form` compares
    // the page) and the modern style draws on its form; nothing written.
    let lowercase = [
        ("editEngine", "true"),
        ("name", "Git"),
        ("callsign", "git"),
        ("shortName", ""),
        ("description", "Edited"),
        ("description_metadata", "{}"),
    ];
    let (status, why, page) = answer(
        fixture,
        root_request("/diffusion/edit/1/", Some(&lowercase), token),
    )
    .await;
    check_eq!((status, why), (StatusCode::OK, String::new()));
    check!(
        page.contains("<ul class=\"errors\" role=\"alert\">")
            && page.contains("Callsign <span class=\"error\">Invalid</span>")
            && page.contains("name=\"callsign\" value=\"git\""),
        page
    );
    check_eq!(
        lines(
            fixture,
            "SELECT CONCAT_WS(' ', callsign, details LIKE '%Edited%') AS line \
             FROM `{ns}_repository`.repository WHERE id = 1"
        )
        .await,
        ["GIT 0"]
    );
    let response = send_with_base(
        fixture,
        root_request("/diffusion/edit/1/page/basics/", Some(&fields), token),
    )
    .await;
    check_eq!(response.status(), StatusCode::FOUND);
    check_eq!(
        response
            .headers()
            .get(header::LOCATION)
            .map(|value| value.to_str().unwrap().to_owned())
            .unwrap_or_default(),
        "http://phabricator.test/diffusion/GIT/manage/basics/"
    );
    check_eq!(
        lines(
            fixture,
            "SELECT CONCAT_WS(' ', transactionType, oldValue, newValue, \
               JSON_EXTRACT(metadata, '$.\"remarkup.control\"'), contentSource) AS line \
             FROM `{ns}_repository`.repository_transaction \
             WHERE objectPHID = 'PHID-REPO-git' AND transactionType = 'repo:description'"
        )
        .await,
        [
            "repo:description \"The **test** repository\" \"The new **test** repository\" [] \
             {\"source\":\"web\",\"params\":[]}"
        ]
    );
    // Without effect, the repository is saved all the same, without a
    // transaction.
    let (status, why, _) = answer(
        fixture,
        root_request("/diffusion/edit/1/", Some(&fields), token),
    )
    .await;
    check_eq!((status, why), (StatusCode::FOUND, String::new()));
    check_eq!(
        lines(
            fixture,
            "SELECT CONCAT(COUNT(*)) AS line FROM `{ns}_repository`.repository_transaction \
             WHERE objectPHID = 'PHID-REPO-git' AND transactionType = 'repo:description'"
        )
        .await,
        ["1"]
    );
}

/// The Limits, Branches, Staging Area and Text Encoding pages of the
/// repository form, as root.
async fn repository_form_pages(fixture: &Fixture) {
    let (_, _, page) = answer(fixture, root_request("/diffusion/edit/1/", None, "")).await;
    let marker = "name=\"__csrf__\" value=\"";
    let start = page.find(marker).expect("a CSRF token") + marker.len();
    let token = &page[start..start + page[start..].find('"').unwrap()];
    // The other pages in a modern dialog: their fields, as text.
    let (status, why, page) = answer(
        fixture,
        root_request("/diffusion/edit/1/page/branches/", None, ""),
    )
    .await;
    check_eq!((status, why), (StatusCode::OK, String::new()));
    check!(
        page.contains("name=\"defaultBranch\"")
            && page.contains("<textarea id=\"dialog-field-2\" name=\"fetchRefs\" rows=\"6\">")
            && page.contains("WARNING: The &#34;Track Only&#34; feature is deprecated.")
            && page.contains("<input type=\"hidden\" name=\"editEngine\" value=\"true\">"),
        page
    );
    let post = |path: &'static str, fields: Vec<(&'static str, &'static str)>| {
        let token = token.to_owned();
        async move {
            let mut all = vec![("editEngine", "true")];
            all.extend(fields);
            send_with_base(fixture, root_request(path, Some(&all), &token)).await
        }
    };
    let location = |response: &Response| {
        response
            .headers()
            .get(header::LOCATION)
            .map(|value| value.to_str().unwrap().to_owned())
            .unwrap_or_default()
    };
    let response = post(
        "/diffusion/edit/1/page/limits/",
        vec![("copyTimeLimit", "900")],
    )
    .await;
    check_eq!(response.status(), StatusCode::FOUND);
    check_eq!(
        location(&response),
        "http://phabricator.test/diffusion/GIT/manage/limits/"
    );
    let response = post(
        "/diffusion/edit/1/page/branches/",
        vec![
            ("defaultBranch", "main"),
            ("fetchRefs", "refs/heads/*\nrefs/tags/*"),
            ("permanentRefs", "main, release"),
            ("trackOnly", ""),
        ],
    )
    .await;
    check_eq!(response.status(), StatusCode::FOUND);
    check_eq!(
        location(&response),
        "http://phabricator.test/diffusion/GIT/manage/branches/"
    );
    let response = post(
        "/diffusion/edit/1/page/encoding/",
        vec![("encoding", "latin1")],
    )
    .await;
    check_eq!(
        location(&response),
        "http://phabricator.test/diffusion/GIT/manage/basics/"
    );
    let response = post(
        "/diffusion/edit/1/page/staging/",
        vec![("stagingAreaURI", "https://stage.example.com/git.git")],
    )
    .await;
    check_eq!(
        location(&response),
        "http://phabricator.test/diffusion/GIT/manage/staging/"
    );
    check_eq!(
        lines(
            fixture,
            "SELECT CONCAT_WS(' ', transactionType, oldValue, newValue) AS line \
             FROM `{ns}_repository`.repository_transaction \
             WHERE objectPHID = 'PHID-REPO-git' AND transactionType IN ('limit.copy', \
               'repo:default-branch', 'fetch-refs', 'repo:autoclose-only', \
               'repo:track-only', 'repo:encoding', 'repo:staging-uri') ORDER BY id"
        )
        .await,
        [
            "limit.copy null 900",
            "repo:default-branch null \"main\"",
            "fetch-refs [] [\"refs\\/heads\\/*\",\"refs\\/tags\\/*\"]",
            "repo:autoclose-only [] [\"main\",\"release\"]",
            "repo:encoding null \"latin1\"",
            "repo:staging-uri null \"https:\\/\\/stage.example.com\\/git.git\"",
        ]
    );
    let details = lines(
        fixture,
        "SELECT details AS line FROM `{ns}_repository`.repository WHERE id = 1",
    )
    .await;
    check!(
        details[0].contains("\"limit.copy\":900")
            && details[0].contains("\"close-commits-filter\":{\"main\":true,\"release\":true}")
            && !details[0].contains("branch-filter"),
        details[0]
    );
    // PHP's validation errors: the modern dialog again with the posted
    // values, the errors and the fields' short messages (`tests/styles.rs`
    // and the parity scenarios check the Phabricator style's); nothing
    // written.
    for (path, fields) in [
        (
            "/diffusion/edit/1/page/limits/",
            vec![("copyTimeLimit", "12abc")],
        ),
        (
            "/diffusion/edit/1/page/encoding/",
            vec![("encoding", "nonsense")],
        ),
        (
            "/diffusion/edit/1/page/staging/",
            vec![("stagingAreaURI", "file:///tmp/x")],
        ),
        (
            "/diffusion/edit/1/page/branches/",
            vec![
                ("defaultBranch", "main"),
                ("fetchRefs", "a:b"),
                ("permanentRefs", "glob(r*)"),
                ("trackOnly", ""),
            ],
        ),
    ] {
        let response = post(path, fields).await;
        let why = response
            .headers()
            .get(FALLBACK_HEADER)
            .map(|value| value.to_str().unwrap().to_owned())
            .unwrap_or_default();
        check_eq!((response.status(), why), (StatusCode::OK, String::new()));
        let bytes = body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let page = String::from_utf8_lossy(&bytes);
        check!(
            page.contains("<ul class=\"errors\" role=\"alert\">")
                && page.contains("<span class=\"error\">Invalid</span>"),
            page
        );
    }
    // What PHP answers: regular expressions PHP doesn't compile, lists
    // posted as arrays with keys.
    for (path, fields, reason) in [
        (
            "/diffusion/edit/1/page/branches/",
            vec![
                ("defaultBranch", "main"),
                ("fetchRefs", ""),
                ("permanentRefs", "regexp(/(/)"),
                ("trackOnly", ""),
            ],
            "ref rules with regular expressions",
        ),
        (
            "/diffusion/edit/1/page/branches/",
            vec![
                ("defaultBranch", "main"),
                ("fetchRefs[x]", "a"),
                ("permanentRefs", ""),
                ("trackOnly", ""),
            ],
            "string lists posted as arrays",
        ),
    ] {
        let response = post(path, fields).await;
        let why = response
            .headers()
            .get(FALLBACK_HEADER)
            .map(|value| value.to_str().unwrap().to_owned())
            .unwrap_or_default();
        check_eq!(
            (response.status(), why),
            (StatusCode::MISDIRECTED_REQUEST, reason.to_owned())
        );
    }
    // The limit the repository has: saved all the same.
    let response = post(
        "/diffusion/edit/1/page/limits/",
        vec![("copyTimeLimit", "900")],
    )
    .await;
    check_eq!(response.status(), StatusCode::FOUND);
}

/// The commit edit form, as root.
async fn commit_edits(fixture: &Fixture) {
    let (status, _, form) = answer(
        fixture,
        root_request("/diffusion/commit/edit/10/", None, ""),
    )
    .await;
    check_eq!(status, StatusCode::OK);
    check!(form.contains("Edit Commit: rGIT85948bd7ad4b"), form);
    check!(!form.contains("name=\"auditors.initial[]\""), form);
    let marker = "name=\"__csrf__\" value=\"";
    let start = form.find(marker).expect("a CSRF token") + marker.len();
    let token = &form[start..start + form[start..].find('"').unwrap()];
    for (path, status) in [
        ("/diffusion/commit/edit/999/", StatusCode::NOT_FOUND),
        (
            "/diffusion/commit/edit/10/comment/",
            StatusCode::MISDIRECTED_REQUEST,
        ),
        (
            "/diffusion/commit/edit/10/?x=1",
            StatusCode::MISDIRECTED_REQUEST,
        ),
    ] {
        let (got, ..) = answer(fixture, root_request(path, None, token)).await;
        check_eq!((path, got), (path, status));
    }
    // A Rust form's addition shows the form again.
    let (status, _, again) = answer(
        fixture,
        root_request(
            "/diffusion/commit/edit/10/",
            Some(&[
                ("editEngine", "true"),
                ("rust.add.subscriberPHIDs", "alice"),
            ]),
            token,
        ),
    )
    .await;
    check_eq!(status, StatusCode::OK);
    check!(
        again.contains("name=\"subscriberPHIDs[]\" value=\"PHID-USER-alice\" checked"),
        again
    );
    // Without effect: saved all the same.
    let (status, reason, _) = answer(
        fixture,
        root_request(
            "/diffusion/commit/edit/10/",
            Some(&[("editEngine", "true")]),
            token,
        ),
    )
    .await;
    check_eq!((status, reason), (StatusCode::FOUND, String::new()));
    // Both adding and removing: PHP.
    let response = send_with_base(
        fixture,
        root_request(
            "/diffusion/commit/edit/10/",
            Some(&[
                ("editEngine", "true"),
                ("auditors[]", "PHID-USER-root"),
                ("subscriberPHIDs[]", "PHID-USER-alice"),
            ]),
            token,
        ),
    )
    .await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    check_eq!((response.status(), reason), (StatusCode::FOUND, None));
    check_eq!(
        response
            .headers()
            .get(header::LOCATION)
            .map(|value| value.to_str().unwrap().to_owned())
            .unwrap_or_default(),
        format!("http://phabricator.test/rGIT{C2}")
    );
    check_eq!(
        lines(
            fixture,
            "SELECT CONCAT_WS(' ', transactionType, newValue, contentSource) AS line FROM \
             `{ns}_audit`.audit_transaction WHERE objectPHID = 'PHID-CMIT-2' AND \
             transactionType != 'audit:commit' ORDER BY id"
        )
        .await,
        [
            "diffusion.commit.auditors {\"PHID-USER-root\":\"requested\"} \
             {\"source\":\"web\",\"params\":[]}",
            "core:subscribers [\"PHID-USER-alice\"] {\"source\":\"web\",\"params\":[]}",
            "diffusion.commit.state \"needs-audit\" {\"source\":\"web\",\"params\":[]}",
        ]
    );
    let (status, _, form) = answer(
        fixture,
        root_request("/diffusion/commit/edit/10/", None, ""),
    )
    .await;
    check_eq!(status, StatusCode::OK);
    check!(
        form.contains("name=\"auditors.initial[]\" value=\"PHID-USER-root\""),
        form
    );
}

/// `wip/diffusion-tail-9`: the commit page's comment form, as root, on C2
/// which `commit_edits()` left with root as its requested auditor: an
/// acceptance with a comment, the "has draft" edge and draft purged; an
/// action root can no longer take is dropped (a comment alone is saved,
/// nothing at all is PHP's "Empty Comment" dialog); the auditors, by audit
/// request ID; what PHP explains or Rust doesn't write is PHP's.
async fn commit_comments(fixture: &Fixture) {
    let token = csrf_token(fixture, "PHID-USER-root", "root-token").await;
    let path = "/diffusion/commit/edit/10/comment/";
    let written = "SELECT CONCAT_WS(' ', transactionType, newValue, contentSource, \
                   metadata LIKE '{\"remarkup.control\":[],\"core.groupID\":%') AS line \
                   FROM `{ns}_audit`.audit_transaction WHERE objectPHID = 'PHID-CMIT-2' AND \
                   transactionType NOT IN ('audit:commit', 'diffusion.commit.auditors', \
                   'core:subscribers') ORDER BY id";
    let before = lines(fixture, written).await;
    let accept = r#"[{"type":"accept","value":true,"initialValue":null}]"#;
    for (fields, reason) in [
        (
            vec![("__preview__", "1"), ("comment", "x")],
            "comment previews",
        ),
        (
            vec![("__continue__", "1"), ("comment", "x")],
            "comments continued past a dialog",
        ),
        (
            vec![(
                "editengine.actions",
                r#"[{"type":"subscriberPHIDs","value":[],"initialValue":[]}]"#,
            )],
            "comment actions not ported",
        ),
        (
            vec![
                ("editengine.actions", accept),
                (
                    "comment_metadata",
                    r#"{"attachedFilePHIDs":["PHID-FILE-x"]}"#,
                ),
            ],
            "comments with unusual metadata",
        ),
        (
            vec![(
                "editengine.actions",
                r#"[{"type":"auditors","value":["PHID-USER-root"],"initialValue":{"1":"PHID-USER-root"}}]"#,
            )],
            "actions without effect",
        ),
        (vec![("comment", "")], "empty comments"),
    ] {
        let (status, why, _) = answer(fixture, root_request(path, Some(&fields), &token)).await;
        check_eq!(
            (status, why),
            (StatusCode::MISDIRECTED_REQUEST, reason.to_owned())
        );
    }
    check_eq!(lines(fixture, written).await, before.clone());
    fixture
        .test_db
        .execute(
            "INSERT INTO `{ns}_draft`.draft_versioneddraft (objectPHID, authorPHID, version, \
               properties, dateCreated, dateModified) VALUES \
             ('PHID-CMIT-2', 'PHID-USER-root', 1, '{}', 1, 1), \
             ('PHID-CMIT-2', 'PHID-USER-alice', 1, '{}', 1, 1); \
             INSERT INTO `{ns}_repository`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-CMIT-2', 64, 'PHID-USER-root', 1, 0)",
        )
        .await;
    let response = send_with_base(
        fixture,
        root_request(
            path,
            Some(&[
                ("editengine.actions", accept),
                ("comment", "Fine."),
                ("comment_metadata", "{}"),
            ]),
            &token,
        ),
    )
    .await;
    check_eq!(
        (
            response.status(),
            response.headers().get(FALLBACK_HEADER).cloned()
        ),
        (StatusCode::FOUND, None)
    );
    check_eq!(
        response
            .headers()
            .get(header::LOCATION)
            .map(|value| value.to_str().unwrap().to_owned())
            .unwrap_or_default(),
        format!("http://phabricator.test/rGIT{C2}")
    );
    let web = r#"{"source":"web","params":[]}"#;
    let mut expected = before.clone();
    expected.extend([
        format!("diffusion.commit.accept true {web} 0"),
        format!("core:comment null {web} 1"),
        format!("diffusion.commit.state \"audited\" {web} 0"),
    ]);
    check_eq!(lines(fixture, written).await, expected.clone());
    check_eq!(
        lines(
            fixture,
            "SELECT CONCAT_WS(' ', objectPHID, authorPHID) AS line FROM \
             `{ns}_draft`.draft_versioneddraft UNION ALL SELECT CONCAT_WS(' ', src, dst) FROM \
             `{ns}_repository`.edge WHERE type = 64"
        )
        .await,
        ["PHID-CMIT-2 PHID-USER-alice"]
    );
    // Root has accepted: the action is dropped, the comment saved alone
    // (without `comment_metadata`, a null `remarkup.control`).
    let (status, why, _) = answer(
        fixture,
        root_request(
            path,
            Some(&[("editengine.actions", accept), ("comment", "Again.")]),
            &token,
        ),
    )
    .await;
    check_eq!((status, why), (StatusCode::FOUND, String::new()));
    expected.push(format!("core:comment null {web} 0"));
    check_eq!(lines(fixture, written).await, expected.clone());
    check!(
        lines(
            fixture,
            "SELECT metadata AS line FROM `{ns}_audit`.audit_transaction WHERE \
             objectPHID = 'PHID-CMIT-2' AND transactionType = 'core:comment' ORDER BY id DESC \
             LIMIT 1"
        )
        .await
        .first()
        .is_some_and(|metadata| metadata.starts_with(r#"{"remarkup.control":null,"core.groupID":"#)),
        "a null remarkup.control"
    );
    // Nothing else: PHP's "Empty Comment" dialog.
    let (status, why, _) = answer(
        fixture,
        root_request(path, Some(&[("editengine.actions", accept)]), &token),
    )
    .await;
    check_eq!(
        (status, why),
        (StatusCode::MISDIRECTED_REQUEST, "empty comments".to_owned())
    );
    // The auditors, by audit request ID: root removed (Alice wrote C2,
    // PHP refuses her as an auditor).
    let (status, why, _) = answer(
        fixture,
        root_request(
            path,
            Some(&[(
                "editengine.actions",
                r#"[{"type":"auditors","value":[],"initialValue":{"1":"PHID-USER-root"}}]"#,
            )]),
            &token,
        ),
    )
    .await;
    check_eq!((status, why), (StatusCode::FOUND, String::new()));
    check_eq!(
        lines(
            fixture,
            "SELECT CONCAT_WS(' ', auditorPHID, auditStatus) AS line FROM \
             `{ns}_repository`.repository_auditrequest WHERE commitPHID = 'PHID-CMIT-2' \
             ORDER BY id"
        )
        .await,
        Vec::<String>::new()
    );
}

/// `wip/search-tail-6`: the curtain's subscription actions on a Git
/// commit, through `PhabricatorAuditEditor` with a web content source:
/// root subscribes to C5, unsubscribes, mutes it and unmutes it; Alice,
/// the author of C2, is subscribed automatically (PHP's dialog, nothing
/// written); the custom policy dialog of a commit has the subscribers
/// rule; commits of Mercurial repositories are PHP's.
async fn commit_follows(fixture: &Fixture) {
    let token = csrf_token(fixture, "PHID-USER-root", "root-token").await;
    let follows = "SELECT CONCAT_WS(' ', transactionType, oldValue, newValue, contentSource, \
                   metadata LIKE '%\"edge:type\":68%') AS line FROM `{ns}_audit`.audit_transaction \
                   WHERE objectPHID = 'PHID-CMIT-5' ORDER BY id";
    let edges = "SELECT CONCAT_WS(' ', src, type, dst) AS line FROM `{ns}_repository`.edge \
                 WHERE src = 'PHID-CMIT-5' ORDER BY line";
    let web = r#"{"source":"web","params":[]}"#;
    let post = |path: &'static str| root_request(path, Some(&[]), &token);
    // Without a valid CSRF token: nothing written.
    for path in [
        "/subscriptions/add/PHID-CMIT-5/",
        "/subscriptions/mute/PHID-CMIT-5/",
    ] {
        let (status, ..) = answer(fixture, root_request(path, Some(&[]), "B@x")).await;
        check!(status != StatusCode::FOUND, path);
    }
    check_eq!(lines(fixture, follows).await, Vec::<String>::new());
    let (status, reason, _) = answer(fixture, post("/subscriptions/add/PHID-CMIT-5/")).await;
    check_eq!((status, reason), (StatusCode::FOUND, String::new()));
    check_eq!(
        lines(fixture, follows).await,
        [format!(r#"core:subscribers [] ["PHID-USER-root"] {web} 0"#)]
    );
    check_eq!(
        lines(fixture, edges).await,
        ["PHID-CMIT-5 21 PHID-USER-root"]
    );
    let response = send_with_base(fixture, post("/subscriptions/delete/PHID-CMIT-5/")).await;
    check_eq!(
        response
            .headers()
            .get(header::LOCATION)
            .map(|value| value.to_str().unwrap().to_owned())
            .unwrap_or_default(),
        format!("http://phabricator.test/rGIT{C5}")
    );
    check_eq!(
        lines(fixture, edges).await,
        ["PHID-CMIT-5 23 PHID-USER-root"]
    );
    let (status, _, dialog) = answer(
        fixture,
        root_request("/subscriptions/mute/PHID-CMIT-5/", None, ""),
    )
    .await;
    check_eq!(status, StatusCode::OK);
    check!(dialog.contains("Mute Notifications"), dialog);
    // Two mutes at once: the second, under the commit's row lock, finds
    // the commit changed and goes to PHP; one transaction.
    let lock = "SELECT id FROM `{ns}_repository`.repository_commit WHERE id = 11 FOR UPDATE";
    let ((status, reason, _), (other, other_reason, _)) = while_locked(fixture, lock, async {
        tokio::join!(
            answer(fixture, post("/subscriptions/mute/PHID-CMIT-5/")),
            answer(fixture, post("/subscriptions/mute/PHID-CMIT-5/"))
        )
    })
    .await;
    let mut statuses = [(status, reason), (other, other_reason)];
    statuses.sort();
    check_eq!(
        statuses,
        [
            (StatusCode::FOUND, String::new()),
            (
                StatusCode::MISDIRECTED_REQUEST,
                "commits which changed during the edit".to_owned()
            )
        ]
    );
    let written = lines(fixture, follows).await;
    check_eq!(written.len(), 3);
    check_eq!(
        written.get(2).cloned().unwrap_or_default(),
        format!(r#"core:edge [] ["PHID-USER-root"] {web} 1"#)
    );
    check!(
        lines(fixture, edges)
            .await
            .contains(&"PHID-CMIT-5 68 PHID-USER-root".to_owned()),
        "muted"
    );
    let (status, _, _) = answer(fixture, post("/subscriptions/mute/PHID-CMIT-5/")).await;
    check_eq!(status, StatusCode::FOUND);
    check_eq!(
        lines(fixture, follows)
            .await
            .get(3)
            .cloned()
            .unwrap_or_default(),
        format!(r#"core:edge ["PHID-USER-root"] [] {web} 1"#)
    );
    // Alice wrote C2: PHP's "Automatically Subscribed" dialog.
    let alice_token = csrf_token(fixture, "PHID-USER-alice", "alice-token").await;
    let body = format!("__form__=1&__csrf__={alice_token}");
    let request = Request::post("/subscriptions/add/PHID-CMIT-2/")
        .header(header::COOKIE, ALICE)
        .header(header::HOST, "phabricator.test")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap();
    let (status, reason, dialog) = answer(fixture, request).await;
    check_eq!((status, reason), (StatusCode::OK, String::new()));
    check!(dialog.contains("Automatically Subscribed"), dialog);
    // The custom policy dialog of a commit.
    let (status, _, dialog) = answer(
        fixture,
        root_request("/policy/edit/object/PHID-CMIT-5/", None, ""),
    )
    .await;
    check_eq!(status, StatusCode::OK);
    check!(
        dialog.contains("PhabricatorSubscriptionsSubscribersPolicyRule"),
        dialog
    );
    let (status, ..) = answer(
        fixture,
        root_request("/policy/edit/object/PHID-CMIT-none/", None, ""),
    )
    .await;
    check_eq!(status, StatusCode::NOT_FOUND);
    hidden_commit_follows(fixture, &token).await;
}

/// A commit Alice can't see (of the repository only administrators see)
/// and a viewer who can't use Diffusion: PHP's, nothing written.
async fn hidden_commit_follows(fixture: &Fixture, root_token: &str) {
    let all = "SELECT CONCAT_WS(' ', objectPHID, transactionType) AS line \
               FROM `{ns}_audit`.audit_transaction ORDER BY id";
    let before = lines(fixture, all).await;
    let alice_token = csrf_token(fixture, "PHID-USER-alice", "alice-token").await;
    let alice = |path: &str| {
        Request::post(path)
            .header(header::COOKIE, ALICE)
            .header(header::HOST, "phabricator.test")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!("__form__=1&__csrf__={alice_token}")))
            .unwrap()
    };
    for path in [
        "/subscriptions/add/PHID-CMIT-secret/",
        "/subscriptions/mute/PHID-CMIT-secret/",
    ] {
        let (status, reason, _) = answer(fixture, alice(path)).await;
        check_eq!(
            (status, reason),
            (
                StatusCode::MISDIRECTED_REQUEST,
                "subscriptions to objects the viewer can't see".to_owned()
            )
        );
    }
    let request = Request::get("/policy/edit/object/PHID-CMIT-secret/")
        .header(header::COOKIE, ALICE)
        .body(Body::empty())
        .unwrap();
    let (status, reason, _) = answer(fixture, request).await;
    check_eq!(
        (status, reason),
        (
            StatusCode::MISDIRECTED_REQUEST,
            "policies of objects the viewer can't see".to_owned()
        )
    );
    let mut hidden = serde_json::Map::new();
    hidden.insert(
        "phabricator.application-settings".to_owned(),
        json!({"PHID-APPS-PhabricatorDiffusionApplication": {"policy": {"view": "no-one"}}}),
    );
    for (path, expected) in [
        (
            "/subscriptions/add/PHID-CMIT-5/",
            "subscriptions to objects of applications the viewer can't use",
        ),
        (
            "/subscriptions/mute/PHID-CMIT-5/",
            "subscriptions to objects of applications the viewer can't use",
        ),
        (
            "/policy/edit/object/PHID-CMIT-5/",
            "policies of objects of applications the viewer can't use",
        ),
    ] {
        let request = if path.starts_with("/policy/") {
            root_request(path, None, "")
        } else {
            root_request(path, Some(&[]), root_token)
        };
        let response = send_configured(fixture, request, hidden.clone()).await;
        check_eq!(
            (
                response.status(),
                response
                    .headers()
                    .get(FALLBACK_HEADER)
                    .map(|value| value.to_str().unwrap().to_owned())
                    .unwrap_or_default()
            ),
            (StatusCode::MISDIRECTED_REQUEST, expected.to_owned())
        );
    }
    check_eq!(lines(fixture, all).await, before);
}

/// Runs `work` while a transaction holds the row lock of `lock` (a
/// `SELECT ... FOR UPDATE`), released once two of the test's statements
/// wait for a lock or `work` is done, so that concurrent posts read what
/// they read before locking at the same time.
async fn while_locked<F: std::future::Future>(fixture: &Fixture, lock: &str, work: F) -> F::Output {
    let database = fixture.test_db.database();
    let namespace = database.namespace().to_owned();
    let mut holder = database.pool().begin().await.unwrap();
    phab_db::sqlx::query(&lock.replace("{ns}", &namespace))
        .execute(&mut *holder)
        .await
        .unwrap();
    let done = std::sync::atomic::AtomicBool::new(false);
    let work = async {
        let output = work.await;
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        output
    };
    let release = async {
        let waiting = format!(
            "SELECT COUNT(*) AS waiting FROM information_schema.INNODB_TRX \
             WHERE trx_state = 'LOCK WAIT' AND trx_query LIKE '%{namespace}%'"
        );
        for _ in 0..1500 {
            if done.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            let row = phab_db::sqlx::query(&waiting)
                .fetch_one(&mut *holder)
                .await
                .unwrap();
            if phab_db::rows::int(&row, "waiting").unwrap() >= 2 {
                break;
            }
            phab_db::sqlx::query("DO SLEEP(0.02)")
                .execute(&mut *holder)
                .await
                .unwrap();
        }
        holder.commit().await.unwrap();
    };
    tokio::join!(work, release).0
}

/// The identity edit form, as root: identities 1 (alice, guessed) and 2
/// (explicitly unassigned) of [`identities()`].
async fn identity_edits(fixture: &Fixture) {
    let (status, _, form) = answer(
        fixture,
        root_request("/diffusion/identity/edit/2/", None, ""),
    )
    .await;
    check_eq!(status, StatusCode::OK);
    check!(
        form.contains("Edit Identity: Someone &lt;someone@example.com&gt;")
            || form.contains("Edit Identity: Someone &#60;someone@example.com&#62;"),
        form
    );
    check!(
        form.contains("value=\"unassigned()\" checked> Explicitly Unassigned"),
        form
    );
    let marker = "name=\"__csrf__\" value=\"";
    let start = form.find(marker).expect("a CSRF token") + marker.len();
    let token = &form[start..start + form[start..].find('"').unwrap()];
    for (path, status) in [
        ("/diffusion/identity/edit/9/", StatusCode::NOT_FOUND),
        ("/diffusion/identity/edit/", StatusCode::OK),
        (
            "/diffusion/identity/edit/2/?x=1",
            StatusCode::MISDIRECTED_REQUEST,
        ),
    ] {
        let (got, ..) = answer(fixture, root_request(path, None, token)).await;
        check_eq!((path, got), (path, status));
    }
    let (status, _, again) = answer(
        fixture,
        root_request(
            "/diffusion/identity/edit/2/",
            Some(&[
                ("editEngine", "true"),
                ("rust.add.manuallySetUserPHID", "alice"),
            ]),
            token,
        ),
    )
    .await;
    check_eq!(status, StatusCode::OK);
    check!(again.contains("value=\"PHID-USER-alice\" checked>"), again);
    // Without effect: saved all the same.
    let (status, reason, _) = answer(
        fixture,
        root_request(
            "/diffusion/identity/edit/2/",
            Some(&[
                ("editEngine", "true"),
                ("manuallySetUserPHID", "unassigned()"),
            ]),
            token,
        ),
    )
    .await;
    check_eq!((status, reason), (StatusCode::FOUND, String::new()));
    let (status, reason, _) = answer(
        fixture,
        root_request(
            "/diffusion/identity/edit/2/",
            Some(&[
                ("editEngine", "true"),
                ("manuallySetUserPHID", "nobody-has-it"),
            ]),
            token,
        ),
    )
    .await;
    check_eq!(
        (status, reason),
        (
            StatusCode::MISDIRECTED_REQUEST,
            "assignees named by usernames no user has".to_owned()
        )
    );
    // An assignee who isn't a user: the form again with PHP's error.
    let (status, _, page) = answer(
        fixture,
        root_request(
            "/diffusion/identity/edit/2/",
            Some(&[
                ("editEngine", "true"),
                ("manuallySetUserPHID", "PHID-USER-nobody"),
            ]),
            token,
        ),
    )
    .await;
    check_eq!(status, StatusCode::OK);
    check!(
        page.contains("User &#34;PHID-USER-nobody&#34; is not a valid user."),
        page
    );
    let response = send_with_base(
        fixture,
        root_request(
            "/diffusion/identity/edit/2/",
            Some(&[
                ("editEngine", "true"),
                ("manuallySetUserPHID[]", "PHID-USER-root"),
            ]),
            token,
        ),
    )
    .await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    check_eq!((response.status(), reason), (StatusCode::FOUND, None));
    check_eq!(
        response
            .headers()
            .get(header::LOCATION)
            .map(|value| value.to_str().unwrap().to_owned())
            .unwrap_or_default(),
        "http://phabricator.test/diffusion/identity/view/2/"
    );
    // Identity 1 has no assignee: clearing it has no effect, and saves it
    // all the same.
    let response = send_with_base(
        fixture,
        root_request(
            "/diffusion/identity/edit/1/",
            Some(&[("editEngine", "true"), ("manuallySetUserPHID", "")]),
            token,
        ),
    )
    .await;
    check_eq!(response.status(), StatusCode::FOUND);
    let response = send_with_base(
        fixture,
        root_request(
            "/diffusion/identity/edit/1/",
            Some(&[
                ("editEngine", "true"),
                ("manuallySetUserPHID", "unassigned()"),
            ]),
            token,
        ),
    )
    .await;
    check_eq!(response.status(), StatusCode::FOUND);
    check_eq!(
        lines(
            fixture,
            "SELECT CONCAT_WS(' ', id, IFNULL(manuallySetUserPHID, '-'), \
               IFNULL(currentEffectiveUserPHID, '-'), emailAddress, dateModified) AS line \
             FROM `{ns}_repository`.repository_identity ORDER BY id"
        )
        .await,
        [
            format!("1 unassigned() - alice@example.com {NOW}"),
            format!("2 PHID-USER-root PHID-USER-root someone@example.com {NOW}"),
        ]
    );
    check_eq!(
        lines(
            fixture,
            "SELECT CONCAT_WS(' ', objectPHID, transactionType, oldValue, newValue, \
               contentSource) AS line FROM `{ns}_repository`.repository_identitytransaction \
             ORDER BY id"
        )
        .await,
        [
            "PHID-RIDT-else repository:identity:assign \"unassigned()\" \"PHID-USER-root\" \
             {\"source\":\"web\",\"params\":[]}",
            "PHID-RIDT-alice repository:identity:assign null \"unassigned()\" \
             {\"source\":\"web\",\"params\":[]}",
        ]
    );
}

#[tokio::test]
async fn diffusion_pages() {
    let Some(fixture) = setup().await else {
        return;
    };
    home_and_policies(&fixture).await;
    catch_all(&fixture).await;
    browse(&fixture).await;
    history_and_refs(&fixture).await;
    commits(&fixture).await;
    scripts(&fixture).await;
    change_and_compare(&fixture).await;
    list_and_manage(&fixture).await;
    commit_list(&fixture).await;
    identities(&fixture).await;
    lint_and_external(&fixture).await;
    uris_refs_and_lint(&fixture).await;
    ajax_endpoints(&fixture).await;
    logs(&fixture).await;
    edits(&fixture).await;
    repository_form(&fixture).await;
    repository_form_pages(&fixture).await;
    commit_edits(&fixture).await;
    commit_comments(&fixture).await;
    commit_follows(&fixture).await;
    identity_edits(&fixture).await;
    let Fixture {
        test_db,
        _directory: directory,
    } = fixture;
    test_db.drop_databases().await;
    drop(directory);
    let failures = FAILURES.lock().unwrap();
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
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
