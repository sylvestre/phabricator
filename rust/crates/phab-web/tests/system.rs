//! The read-only pages of Applications, Config, Daemons, Conduit, Policy,
//! Spaces, `MetaMTA`, Help, Search and Home, against a test database.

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
use tower::ServiceExt;

const NOW: i64 = 1_700_000_000;
const DIGEST_KEY_HEX: &str = "00112233445566778899aabbccddeeff";
const ALICE: &str = "phsid=alice-token; phab_ui=rust";
const ROOT: &str = "phsid=root-token; phab_ui=rust";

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

/// `alice`, and `root`, an administrator, with their sessions.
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
        "config",
        "worker",
        "daemon",
        "metamta",
        "application",
        "conduit",
        "herald",
        "cache",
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
             ('PHID-USER-root', 'web', '{root}', 1, {expires}, 'PHID-SSSN-2', 0)",
            alice = session_key("alice-token"),
            root = session_key("root-token"),
            expires = NOW + 29 * 86_400,
        ))
        .await;
    Some(test_db)
}

async fn send(
    test_db: &TestDatabase,
    config: Config,
    request: axum::http::request::Builder,
    cookie: &str,
) -> Response {
    let state = Arc::new(State {
        database: test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        config,
    });
    phab_web::router::<State>()
        .layer(axum::middleware::map_request(modern_style))
        .with_state(state)
        .oneshot(
            request
                .header(header::COOKIE, cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn get(test_db: &TestDatabase, path: &str, cookie: &str) -> Response {
    send(test_db, Config::default(), Request::get(path), cookie).await
}

async fn text(response: Response) -> String {
    let bytes = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// The page at `path`, which must answer 200.
async fn page(test_db: &TestDatabase, path: &str, cookie: &str) -> String {
    let response = get(test_db, path, cookie).await;
    let status = response.status();
    let body = text(response).await;
    assert_eq!(status, StatusCode::OK, "{path}: {body}");
    body
}

fn fallback_reason(response: &Response) -> &str {
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    response.headers()[FALLBACK_HEADER].to_str().unwrap()
}

async fn applications_list_and_detail(test_db: &TestDatabase) {
    let launcher = page(test_db, "/applications/", ALICE).await;
    assert!(
        launcher.contains("<h2>Core Applications</h2>"),
        "{launcher}"
    );
    assert!(launcher.contains("<a href=\"/differential/\">Differential</a>"));
    assert!(launcher.contains("href=\"/applications/view/PhabricatorDifferentialApplication/\""));
    // Applications which aren't launchable are only in "All".
    assert!(!launcher.contains(">Policy</"));
    let all = page(test_db, "/applications/query/all/", ALICE).await;
    assert!(all.contains("<strong>Policy</strong>"), "{all}");
    // Moz-extensions applications are extensions.
    assert!(all.contains("<span class=\"tag\">Extension</span>"));

    let detail = page(
        test_db,
        "/applications/view/PhabricatorDifferentialApplication/",
        ALICE,
    )
    .await;
    assert!(
        detail.contains("<li class=\"tag\">Installed</li>"),
        "{detail}"
    );
    assert!(detail.contains("<dt>Can Use Application</dt>"));
    assert!(detail.contains(
        "<a href=\"/policy/explain/PHID-APPS-PhabricatorDifferentialApplication/edit/\">\
         <span class=\"fa fa-eye\" aria-hidden=\"true\"></span> Administrators</a>"
    ));
    assert!(detail.contains("<dt>Default View Policy</dt>"));
    // Alice can't configure it.
    assert!(detail.contains("<span class=\"hm-disabled\" aria-disabled=\"true\"><span class=\"fa fa-pencil\" aria-hidden=\"true\"></span> Edit Policies</span>"));

    let response = get(test_db, "/applications/view/NoSuchApplication/", ALICE).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = get(
        test_db,
        "/applications/view/PhabricatorFilesApplication/",
        ALICE,
    )
    .await;
    assert_eq!(
        fallback_reason(&response),
        "an application configuration panel"
    );
    let response = get(test_db, "/applications/query/abcdef/", ALICE).await;
    assert_eq!(fallback_reason(&response), "a saved application query");
}

async fn policies_of_applications_are_explained(test_db: &TestDatabase) {
    let explain = page(
        test_db,
        "/policy/explain/PHID-APPS-PhabricatorDifferentialApplication/view/",
        ALICE,
    )
    .await;
    assert!(
        explain.contains("Policy Details: Differential"),
        "{explain}"
    );
    assert!(explain.contains("<strong>Can View:</strong> All Users"));
    assert!(explain.contains("<li>Logged in users can take this action.</li>"));
    let response = get(
        test_db,
        "/policy/explain/PHID-APPS-PhabricatorDifferentialApplication/nope/",
        ALICE,
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = get(test_db, "/policy/explain/PHID-CMIT-x/view/", ALICE).await;
    assert_eq!(
        fallback_reason(&response),
        "the policies of an object not ported"
    );
}

async fn configuration_is_for_administrators(test_db: &TestDatabase) {
    for path in [
        "/config/",
        "/config/settings/",
        "/daemon/",
        "/daemon/task/1/",
    ] {
        let response = get(test_db, path, ALICE).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
    }
    test_db
        .execute(
            "INSERT INTO `{ns}_config`.config_entry (phid, namespace, configKey, value, \
               isDeleted, dateCreated, dateModified) VALUES \
             ('PHID-CONF-1', 'default', 'auth.email-domains', '[\"example.com\"]', 0, 1, 1)",
        )
        .await;
    let console = page(test_db, "/config/", ROOT).await;
    assert!(
        console.contains("<a href=\"/config/settings/\">Settings</a>"),
        "{console}"
    );

    let core = page(test_db, "/config/settings/", ROOT).await;
    assert!(core.contains(">auth.email-domains</a>"), "{core}");
    assert!(core.contains("<span class=\"tag\">Editable</span>"));
    assert!(!core.contains(">phabricator.base-uri</a>"));
    let advanced = page(test_db, "/config/settings/advanced/", ROOT).await;
    assert!(advanced.contains(">phabricator.base-uri</a>"));
    assert!(!advanced.contains(">auth.email-domains</a>"));

    let option = page(test_db, "/config/edit/auth.email-domains/", ROOT).await;
    assert!(
        option.contains("<h2>Current Configuration</h2>"),
        "{option}"
    );
    assert!(option.contains("<td>Database</td><td><pre>example.com</pre></td>"));
    assert!(option.contains("<td>Local Config</td><td><em>(No Value Configured)</em></td>"));
    assert!(option.contains("<td>Global Default</td><td><pre></pre></td>"));
    let locked = page(test_db, "/config/edit/phabricator.base-uri/", ROOT).await;
    assert!(locked.contains("<li class=\"tag\">Locked</li>"));

    let response = send(
        test_db,
        Config::default(),
        Request::post("/config/edit/auth.email-domains/"),
        ROOT,
    )
    .await;
    assert_eq!(fallback_reason(&response), "a form");
    let response = get(test_db, "/config/edit/no.such-option/", ROOT).await;
    assert_eq!(
        fallback_reason(&response),
        "an unknown configuration option"
    );
}

async fn the_daemon_console_and_tasks(test_db: &TestDatabase) {
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_worker`.worker_taskdata (id, data) VALUES (1, '17'); \
             INSERT INTO `{{ns}}_worker`.worker_activetask (id, taskClass, leaseOwner, \
               leaseExpires, failureCount, dataID, priority, dateCreated, dateModified) VALUES \
             (3, 'PhabricatorMetaMTAWorker', '1:2:3', {lease}, 2, 1, 2000, 1, 1), \
             (4, 'FeedPublisherWorker', NULL, NULL, 0, 1, 1000, 1, 1); \
             INSERT INTO `{{ns}}_worker`.worker_archivetask (id, taskClass, leaseOwner, \
               leaseExpires, failureCount, dataID, priority, result, duration, dateCreated, \
               dateModified, archivedEpoch) VALUES \
             (2, 'PhabricatorSearchWorker', NULL, NULL, 0, 1, 2000, 0, 1500, {recent}, \
               {recent}, {recent})",
            lease = NOW + 125,
            recent = NOW - 60,
        ))
        .await;
    let console = page(test_db, "/daemon/", ROOT).await;
    assert!(
        console.contains("<td>PhabricatorSearchWorker</td><td>1</td><td>1,500 us</td><td>0 s</td>"),
        "{console}"
    );
    assert!(console.contains("<td>PhabricatorMetaMTAWorker</td><td>1</td>"));
    assert!(
        console.contains("<td>3</td><td>PhabricatorMetaMTAWorker</td><td>1:2:3</td><td>2 m</td>")
    );
    assert!(console.contains("There are no upcoming event triggers."));

    let task = page(test_db, "/daemon/task/3/", ROOT).await;
    assert!(
        task.contains("<dt>Task Status</dt><dd>Queued</dd>"),
        "{task}"
    );
    assert!(task.contains("<dt>Lease Status</dt><dd>Leased</dd>"));
    assert!(task.contains("<dt>Lease Expires</dt><dd>2 m, 5 s</dd>"));
    assert!(task.contains("./bin/mail show-outbound --id 17"));
    assert!(task.contains("<dt>Maximum Retries</dt><dd>250</dd>"));
    assert!(task.contains("<dt>Retries After</dt><dd>30 s, 1 m, 2 m"));
    let archived = page(test_db, "/daemon/task/2/", ROOT).await;
    assert!(archived.contains("<dt>Task Status</dt><dd>Complete</dd>"));
    assert!(archived.contains("<dt>Duration</dt><dd>1,500 us</dd>"));
    let missing = page(test_db, "/daemon/task/99/", ROOT).await;
    assert!(missing.contains("Task 99 Missing"));

    let bulk = page(test_db, "/daemon/bulk/query/all/", ALICE).await;
    assert!(bulk.contains("No bulk jobs found."));
}

async fn conduit_methods(test_db: &TestDatabase) {
    let list = page(test_db, "/conduit/", ALICE).await;
    assert!(list.contains("<h2>conduit</h2>"), "{list}");
    assert!(list.contains("<a href=\"/conduit/method/conduit.ping/\">conduit.ping</a>"));
    let modern_has_deprecated = list.contains("<span class=\"tag\">Deprecated</span>");
    let all = page(test_db, "/conduit/query/all/", ALICE).await;
    assert!(all.contains("<span class=\"tag\">Deprecated</span>"));
    assert!(!modern_has_deprecated);

    let method = page(test_db, "/conduit/method/conduit.ping/", ALICE).await;
    assert!(method.contains("API Method: conduit.ping"), "{method}");
    assert!(method.contains("<dt>Returns</dt><dd>string</dd>"));
    assert!(method.contains("<strong>ERR-CONDUIT-CORE:</strong>"));
    assert!(method.contains("href=\"/rust-ui/off?next=%2Fconduit%2Fmethod%2Fconduit.ping%2F\""));
    // A method with engine documentation: the modern page, which links
    // to PHP's documentation pages.
    let search = page(
        test_db,
        "/conduit/method/differential.revision.search/",
        ALICE,
    )
    .await;
    assert!(
        search.contains("API Method: differential.revision.search"),
        "{search}"
    );
    assert!(search.contains("<h2>Engine Documentation</h2>"), "{search}");
    assert!(
        search.contains(
            "href=\"/rust-ui/off?next=%2Fconduit%2Fmethod%2Fdifferential.revision.search%2F\""
        ),
        "{search}"
    );
    // A query string changes nothing on the modern page.
    let ping = page(test_db, "/conduit/method/conduit.ping/?x=1", ALICE).await;
    assert!(ping.contains("API Method: conduit.ping"), "{ping}");
    assert!(!ping.contains("Engine Documentation"), "{ping}");
    let response = get(test_db, "/conduit/method/no.such.method/", ALICE).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

async fn spaces_mail_help_and_search(test_db: &TestDatabase) {
    let spaces = page(test_db, "/spaces/", ALICE).await;
    assert!(spaces.contains("No spaces found."), "{spaces}");
    test_db
        .execute(
            "INSERT INTO `{ns}_spaces`.spaces_namespace (id, phid, namespaceName, viewPolicy, \
               editPolicy, isDefaultNamespace, dateCreated, dateModified, description, \
               isArchived) VALUES \
             (1, 'PHID-SPCE-1', 'Everyone', 'users', 'admin', 1, 1, 1, 'For **all**.', 0); \
             INSERT INTO `{ns}_metamta`.metamta_mail (id, phid, actorPHID, parameters, status, \
               message, relatedPHID, dateCreated, dateModified) VALUES \
             (1, 'PHID-MTAM-1', 'PHID-USER-root', \
               '{\"to\":[\"PHID-USER-alice\"],\"subject\":\"Hi\",\"sensitive\":false,\
                 \"body\":\"Hello <you>\",\"headers.sent\":[[\"X-B\",\"2\"],[\"X-A\",\"1\"]],\
                 \"actors.sent\":{\"PHID-USER-alice\":{\"deliverable\":true,\"reasons\":[]}}}', \
               'sent', NULL, NULL, 1, 1), \
             (2, 'PHID-MTAM-2', 'PHID-USER-root', '{\"to\":[\"PHID-USER-root\"]}', 'queued', \
               NULL, NULL, 1, 1)",
        )
        .await;
    let space = page(test_db, "/S1", ALICE).await;
    assert!(
        space.contains("<dt>Default Space</dt><dd>Yes</dd>"),
        "{space}"
    );
    assert!(space.contains("For <strong>all</strong>."));
    assert!(space.contains("<span class=\"hm-disabled\" aria-disabled=\"true\"><span class=\"fa fa-pencil\" aria-hidden=\"true\"></span> Edit Space</span>"));

    let mail = page(test_db, "/mail/detail/1/", ALICE).await;
    assert!(mail.contains("Hi</h1>"), "{mail}");
    assert!(mail.contains("<pre class=\"remarkup-wrap\">Hello &lt;you&gt;</pre>"));
    assert!(mail.contains("<dt>X-A</dt><dd>1</dd>\n    <dt>X-B</dt><dd>2</dd>"));
    assert!(mail.contains("<dt>Delivery</dt><dd>Delivered</dd>"));
    assert!(mail.contains("<strong>None</strong> No special rules affected this mail."));
    let response = get(test_db, "/mail/detail/2/", ALICE).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let redacted = page(test_db, "/mail/detail/2/", ROOT).await;
    assert!(redacted.contains("Content Redacted</h1>"));

    let help = page(
        test_db,
        "/help/documentation/PhabricatorDifferentialApplication/",
        ALICE,
    )
    .await;
    assert!(help.contains(">Differential User Guide</a>"), "{help}");
    let keys = page(
        test_db,
        "/help/keyboardshortcut/?keys=%5B%7B%22keys%22%3A%5B%22j%22%5D%2C%22description%22%3A%22Next%22%7D%5D",
        ALICE,
    )
    .await;
    assert!(
        keys.contains("<td><kbd>j</kbd></td><td>Next</td>"),
        "{keys}"
    );
    assert!(keys.contains("<h2>Global Shortcuts</h2>"));

    let response = get(test_db, "/search/?query=f", ALICE).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(response.headers()[header::LOCATION], "/feed/");
    let response = send(
        test_db,
        base_config(),
        Request::get("/search/?query=%40ROOT"),
        ALICE,
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        response.headers()[header::LOCATION],
        "http://phabricator.test/p/root/"
    );
    let response = send(
        test_db,
        base_config(),
        Request::get("/search/?query=%40nobody"),
        ALICE,
    )
    .await;
    // No jump: a fulltext search, whose results are drawn in the
    // Phabricator style only (`tests/fulltext.rs`).
    assert_eq!(fallback_reason(&response), "a fulltext search");
    let response = get(test_db, "/search/?query=D5", ALICE).await;
    assert_eq!(fallback_reason(&response), "a fulltext search");
    let response = get(test_db, "/search/?query=", ALICE).await;
    assert_eq!(fallback_reason(&response), "a fulltext search");
    let response = get(test_db, "/search/?jump=no", ALICE).await;
    assert_eq!(fallback_reason(&response), "the search page");
}

async fn handles_are_shown(test_db: &TestDatabase) {
    test_db
        .execute(
            "INSERT INTO `{ns}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES \
             (7, 'Fix <it>', 'PHID-DREV-7', 'published', '', '', 'PHID-USER-alice', 1, 1, '{}', \
               'k', 'users', 'users', NULL, '{}', 'PHID-DIFF-7'), \
             (8, 'Hidden', 'PHID-DREV-8', 'needs-review', '', '', 'PHID-USER-root', 1, 1, '{}', \
               'k', 'PHID-USER-root', 'PHID-USER-root', NULL, '{}', 'PHID-DIFF-8')",
        )
        .await;
    let revision = page(test_db, "/search/handle/PHID-DREV-7/", ALICE).await;
    for expected in [
        "Handle: PHID-DREV-7</h1>",
        "<dt>PHID Type</dt><dd>DREV</dd>",
        "<dt>Object Name</dt><dd>D7</dd>",
        "<dt>Full Name</dt><dd>D7: Fix &lt;it&gt;</dd>",
        r#"<a href="/D7" class="remarkup-object-closed">D7: Fix &lt;it&gt;</a>"#,
    ] {
        assert!(revision.contains(expected), "{expected} in {revision}");
    }
    let user = page(test_db, "/search/handle/PHID-USER-root/", ALICE).await;
    assert!(
        user.contains("<dt>Full Name</dt><dd>root (Root)</dd>"),
        "{user}"
    );
    for (path, reason) in [
        (
            "/search/handle/PHID-DREV-8/",
            "handles of objects the viewer can't see",
        ),
        ("/search/handle/PHID-TASK-1/", "handles of other objects"),
        (
            "/search/handle/PHID-DREV-7/?__ajax__=true",
            "a workflow request",
        ),
    ] {
        let response = get(test_db, path, ALICE).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    handles_of_files_diffs_and_rules(test_db).await;
}

/// The handles of files, diffs and Herald rules (`wip/system-tail-3`):
/// their names, icons and links, as PHP's handle page shows them.
async fn handles_of_files_diffs_and_rules(test_db: &TestDatabase) {
    test_db
        .execute(
            "INSERT INTO `{ns}_file`.file (id, phid, name, mimeType, byteSize, storageEngine, \
               storageFormat, storageHandle, dateCreated, dateModified, authorPHID, secretKey, \
               metadata, mailKey, viewPolicy, isPartial, isDeleted, ttl, isExplicitUpload) VALUES \
             (31, 'PHID-FILE-31', 'notes.txt', 'text/plain', 5, 'blob', 'raw', '1', 1, 1, \
               'PHID-USER-alice', 'key31xxxxxxxxxxxxxxx', '{}', 'k', 'users', 0, 0, NULL, 1); \
             INSERT INTO `{ns}_differential`.differential_diff (id, phid, revisionID, \
               authorPHID, repositoryPHID, sourceMachine, sourcePath, sourceControlSystem, \
               sourceControlBaseRevision, sourceControlPath, lintStatus, unitStatus, lineCount, \
               branch, bookmark, creationMethod, description, dateCreated, dateModified, \
               repositoryUUID, viewPolicy, commitPHID) VALUES \
             (7, 'PHID-DIFF-7', 7, 'PHID-USER-alice', NULL, NULL, NULL, NULL, NULL, NULL, 0, \
               0, 0, NULL, NULL, 'web', NULL, 1, 1, NULL, 'users', NULL), \
             (31, 'PHID-DIFF-31', NULL, 'PHID-USER-alice', NULL, NULL, NULL, NULL, NULL, \
               NULL, 0, 0, 0, NULL, NULL, 'web', NULL, 1, 1, NULL, 'users', NULL), \
             (32, 'PHID-DIFF-32', NULL, 'PHID-USER-root', NULL, NULL, NULL, NULL, NULL, \
               NULL, 0, 0, 0, NULL, NULL, 'web', NULL, 1, 1, NULL, 'PHID-USER-root', NULL); \
             INSERT INTO `{ns}_herald`.herald_rule (id, name, phid, authorPHID, \
               contentType, mustMatchAll, configVersion, dateCreated, dateModified, repetitionPolicy, \
               ruleType, isDisabled, triggerObjectPHID) VALUES \
             (31, 'Watch <it>', 'PHID-HRUL-31', 'PHID-USER-alice', 'differential', 1, 38, \
               1, 1, 'every', 'personal', 0, NULL)",
        )
        .await;
    for (path, expected) in [
        (
            "/search/handle/PHID-FILE-31/",
            &[
                "<dt>PHID Type</dt><dd>FILE</dd>",
                "<dt>Full Name</dt><dd>F31: notes.txt</dd>",
                r#"<dt>Link</dt><dd><a href="/F31">F31: notes.txt</a></dd>"#,
            ][..],
        ),
        (
            "/search/handle/PHID-DIFF-31/",
            &[
                "<dt>PHID Type</dt><dd>DIFF</dd>",
                "<dt>Full Name</dt><dd>Diff 31</dd>",
            ][..],
        ),
        (
            "/search/handle/PHID-HRUL-31/",
            &[
                "<dt>PHID Type</dt><dd>HRUL</dd>",
                "<dt>Full Name</dt><dd>H31 Watch &lt;it&gt;</dd>",
            ][..],
        ),
    ] {
        let body = page(test_db, path, ALICE).await;
        for expected in expected {
            assert!(body.contains(expected), "{expected} in {body}");
        }
    }
    // A diff the viewer can't see is PHP's.
    let response = get(test_db, "/search/handle/PHID-DIFF-32/", ALICE).await;
    assert_eq!(
        fallback_reason(&response),
        "handles of objects the viewer can't see"
    );
}

async fn the_home_page_and_its_menu(test_db: &TestDatabase) {
    let home = page(test_db, "/", ALICE).await;
    assert!(home.contains("<h2>Recent Activity</h2>"), "{home}");
    assert!(home.contains("<h2>Active Repositories</h2>"));
    assert!(home.contains("<a href=\"/applications/\"><span class=\"fa fa-ellipsis-h\" aria-hidden=\"true\"></span> More Applications</a>"));
    assert!(home.contains("<a href=\"/differential/\">Differential</a>"));
    // Config is pinned for administrators only.
    assert!(!home.contains("<a href=\"/config/\">Config</a>"));
    let admin_home = page(test_db, "/", ROOT).await;
    assert!(
        admin_home.contains("<a href=\"/config/\">Config</a>"),
        "{admin_home}"
    );
    // `/home/` is the same page.
    let other = page(test_db, "/home/", ALICE).await;
    assert!(other.contains("<h2>Recent Activity</h2>"), "{other}");
    // Administrators may edit the global menu: both modes are listed.
    let modes = page(test_db, "/home/menu/configure/", ROOT).await;
    assert!(modes.contains("Personal Menu Items"), "{modes}");
    assert!(
        modes.contains("<a href=\"/home/menu/configure/global/\">Global Menu Items</a>"),
        "{modes}"
    );

    test_db
        .execute(
            "INSERT INTO `{ns}_search`.search_profilepanelconfiguration (phid, profilePHID, \
               menuItemKey, builtinKey, menuItemOrder, visibility, menuItemProperties, \
               customPHID, dateCreated, dateModified) VALUES \
             ('PHID-PANL-1', 'PHID-APPS-PhabricatorHomeApplication', 'dashboard', NULL, 1, \
               'default', '{}', NULL, 1, 1)",
        )
        .await;
    // A customized menu: the menu and its default item, as
    // `/home/menu/view/` shows them.
    let home = page(test_db, "/", ALICE).await;
    assert!(home.contains("<nav class=\"portal-menu\""), "{home}");
    assert!(
        home.contains("<li class=\"portal-label\">Favorites</li>"),
        "{home}"
    );
    // Other query parameters than the bucket are ignored.
    let again = page(test_db, "/?x=1", ALICE).await;
    assert!(again.contains("<nav class=\"portal-menu\""), "{again}");
}

/// The activity logs of People: the list for administrators, an entry
/// for the users it concerns.
async fn activity_logs(test_db: &TestDatabase) {
    test_db
        .execute(
            "INSERT INTO `{ns}_user`.user_log (id, actorPHID, userPHID, action, oldValue, \
               newValue, details, remoteAddr, session, dateCreated, dateModified) VALUES \
             (1, NULL, 'PHID-USER-alice', 'login', 'null', 'null', '{}', '10.0.0.1', \
               'abcdef123456', 1700000000, 1700000000), \
             (2, 'PHID-USER-root', 'PHID-USER-alice', 'mystery', 'null', 'null', '{}', \
               '10.0.0.2', NULL, 1700000100, 1700000100), \
             (3, 'PHID-USER-root', 'PHID-USER-root', 'logout', 'null', 'null', '{}', \
               '10.0.0.3', NULL, 1700000200, 1700000200)",
        )
        .await;
    let list = page(test_db, "/people/logs/", ROOT).await;
    let newest = list.find("/people/logs/3/").expect("log 3");
    let oldest = list.find("/people/logs/1/").expect("log 1");
    assert!(newest < oldest, "{list}");
    assert!(
        list.contains("<a href=\"/people/logs/1/\">Login</a>"),
        "{list}"
    );
    assert!(list.contains(">mystery</a>"), "{list}");
    assert!(
        list.contains("<a href=\"/people/logs/?ip=10.0.0.2#R\">10.0.0.2</a>"),
        "{list}"
    );
    assert!(list.contains("<td>abcdef</td>"), "{list}");
    let query = page(test_db, "/people/logs/query/all/", ROOT).await;
    assert!(
        query.contains("<a href=\"/people/logs/2/\">mystery</a>"),
        "{query}"
    );
    for path in ["/people/logs/", "/people/logs/query/all/"] {
        assert_eq!(
            get(test_db, path, ALICE).await.status(),
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        fallback_reason(&get(test_db, "/people/logs/query/abc/", ROOT).await),
        "a saved activity log query"
    );
    // The advanced search is the Phabricator style's (`styles.rs`).
    assert_eq!(
        fallback_reason(&get(test_db, "/people/logs/query/advanced/", ROOT).await),
        "a saved activity log query"
    );
    assert_eq!(
        fallback_reason(&get(test_db, "/people/logs/?ip=10.0.0.1", ROOT).await),
        "a query string"
    );

    // Alice sees the entries about her; the address of Root's action on
    // her account is his.
    let entry = page(test_db, "/people/logs/1/", ALICE).await;
    assert!(entry.contains("Activity Log 1"), "{entry}");
    assert!(
        entry.contains("<dt>Remote Address</dt><dd>10.0.0.1</dd>"),
        "{entry}"
    );
    assert!(!entry.contains("Acting User"), "{entry}");
    let entry = page(test_db, "/people/logs/2/", ALICE).await;
    assert!(
        entry.contains("<dt>Acting User</dt><dd><a href=\"/p/root/\">root</a></dd>"),
        "{entry}"
    );
    assert!(!entry.contains("10.0.0.2"), "{entry}");
    // Spaces exist, but logs have no space: the policy exception.
    assert_eq!(
        get(test_db, "/people/logs/3/", ALICE).await.status(),
        StatusCode::FORBIDDEN
    );
    let entry = page(test_db, "/people/logs/3/", ROOT).await;
    assert!(
        entry.contains("<dt>Event Type</dt><dd>Logout</dd>"),
        "{entry}"
    );
    assert_eq!(
        get(test_db, "/people/logs/9/", ROOT).await.status(),
        StatusCode::NOT_FOUND
    );
}

/// Posts a form as alice, with `__form__` and a valid CSRF token unless
/// `token` is given.
async fn post_as_alice(
    test_db: &TestDatabase,
    path: &str,
    pairs: &[(&str, &str)],
    token: Option<&str>,
) -> Response {
    post_as(test_db, "alice", path, pairs, token).await
}

async fn post_as(
    test_db: &TestDatabase,
    user: &str,
    path: &str,
    pairs: &[(&str, &str)],
    token: Option<&str>,
) -> Response {
    let Outcome::Done(key) = csrf::load_key(test_db.database()).await.unwrap() else {
        panic!("no CSRF key");
    };
    let secret = CsrfSecret::for_session(
        &Phid::new(format!("PHID-USER-{user}")),
        &"a".repeat(64),
        &session_key(&format!("{user}-token")),
    );
    let valid = csrf::new_token(&secret, &key, NOW).unwrap();
    let mut all = vec![("__form__", "1"), ("__csrf__", token.unwrap_or(&valid))];
    all.extend_from_slice(pairs);
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(&all)
        .finish();
    let config = Config::default();
    let state = Arc::new(State {
        database: test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        config,
    });
    phab_web::router::<State>()
        .layer(axum::middleware::map_request(modern_style))
        .with_state(state)
        .oneshot(
            Request::post(path)
                .header(header::COOKIE, format!("phsid={user}-token; phab_ui=rust"))
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap()
}

fn base_config() -> Config {
    let mut config = Config::default();
    let serde_json::Value::Object(values) = serde_json::json!({
        "phabricator.base-uri": "http://phabricator.test/",
    }) else {
        unreachable!();
    };
    config.push_layer("test", values);
    config
}

async fn small_system_pages(test_db: &TestDatabase) {
    // `accountSecret` is a `binary(64)`: the forms' CSRF tokens need all of it.
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_user`.user SET accountSecret = '{}' WHERE userName IN ('alice', 'root')",
            "a".repeat(64)
        ))
        .await;
    // Object names.
    let response = send(
        test_db,
        base_config(),
        Request::get("/object/@alice/"),
        ALICE,
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        response.headers()[header::LOCATION],
        "http://phabricator.test/p/alice/"
    );
    let response = send(
        test_db,
        base_config(),
        Request::get("/object/@nobody/"),
        ALICE,
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    // Mozilla's install has no application naming `T5`: PHP's 404.
    let response = get(test_db, "/object/T5/", ALICE).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = get(test_db, "/object/@alice/?__ajax__=1", ALICE).await;
    assert_eq!(fallback_reason(&response), "a query string");

    // Read-only mode explanations.
    let config = page(test_db, "/readonly/config/", ALICE).await;
    assert!(
        config.contains("Administrative Read-Only Mode</h1>"),
        "{config}"
    );
    assert!(config.contains("<tt>cluster.read-only</tt>"));
    assert!(!config.contains("Cluster Database Status"));
    let severed = page(test_db, "/readonly/severed/", ROOT).await;
    assert!(severed.contains("served from a replica database"));
    assert!(severed.contains("<a href=\"/config/cluster/databases/\">Cluster Database Status</a>"));
    assert!(severed.contains(">Panic!</a>"));
    let response = get(test_db, "/readonly/other/", ALICE).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = get(test_db, "/readonly/config/?__wflow__=1", ALICE).await;
    assert_eq!(fallback_reason(&response), "a workflow request");

    // The choosers of PHP's pages.
    let response = post_as_alice(
        test_db,
        "/services/encoding/",
        &[("encoding", "UTF-8")],
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        text(response).await,
        "for (;;);{\"error\":null,\"payload\":{\"encoding\":\"UTF-8\"}}"
    );
    let response = post_as_alice(test_db, "/services/highlight/", &[], None).await;
    assert_eq!(
        text(response).await,
        "for (;;);{\"error\":null,\"payload\":{\"highlight\":null}}"
    );
    let response = post_as_alice(test_db, "/services/viewas/", &[("engine", "a/b")], None).await;
    assert_eq!(
        text(response).await,
        "for (;;);{\"error\":null,\"payload\":{\"engine\":\"a\\/b\"}}"
    );
    let response = post_as_alice(test_db, "/services/encoding/", &[], Some("bad")).await;
    assert_eq!(fallback_reason(&response), "an invalid CSRF token");
    let response =
        post_as_alice(test_db, "/services/encoding/", &[("encoding[]", "x")], None).await;
    assert_eq!(fallback_reason(&response), "an array parameter");
    // The choosers are modern dialogs posting the same form; the encodings
    // are those PHP's mbstring lists.
    let response = get(test_db, "/services/encoding/?encoding=UTF-8", ALICE).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(
        page.contains("<option value=\"UTF-8\" selected>UTF-8</option>"),
        "{page}"
    );
    let response = get(test_db, "/services/highlight/?highlight=c", ALICE).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(
        page.contains("<h1 id=\"dialog-title\">Select Syntax Highlighting</h1>"),
        "{page}"
    );
    assert!(
        page.contains("<option value=\"c\" selected>C</option>"),
        "{page}"
    );
    assert!(
        page.contains("<button type=\"submit\">Choose Highlighting</button>"),
        "{page}"
    );
}

/// The choosers' dialogs, to PHP's workflow.
async fn chooser_dialogs(test_db: &TestDatabase) {
    let workflow = |path: &'static str| {
        send(
            test_db,
            base_config(),
            Request::get(path).header(header::HOST, "phabricator.test"),
            ALICE,
        )
    };
    let response = workflow(
        "/services/viewas/?__wflow__=true&__ajax__=true&options=source,+void&engine=source",
    )
    .await;
    let status = response.status();
    let body = text(response).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let answer: serde_json::Value = serde_json::from_str(&body["for (;;);".len()..]).unwrap();
    let dialog = answer["payload"]["dialog"].as_str().unwrap();
    assert!(
        dialog.contains(
            "<option value=\"\">(Use Default)</option><option selected=\"selected\" \
             value=\"source\">View as Source</option></select>"
        ),
        "{dialog}"
    );
    let response = workflow("/services/highlight/?__wflow__=true&__ajax__=true").await;
    let body = text(response).await;
    assert!(body.contains("Choose Highlighting"), "{body}");
    assert!(body.contains("Brainf*ck"), "{body}");
    let response = workflow("/services/encoding/?__wflow__=true&__ajax__=true").await;
    let body = text(response).await;
    let json: serde_json::Value =
        serde_json::from_str(body.strip_prefix("for (;;);").expect("Ajax")).expect("JSON");
    let dialog = json["payload"]["dialog"].as_str().expect("a dialog");
    assert!(dialog.contains("Choose Encoding"), "{dialog}");
    assert!(
        dialog.contains("<option value=\"7bit\">7bit</option><option value=\"8bit\">8bit</option>"),
        "{dialog}"
    );
}

async fn robots_favicon_and_typeahead_help(test_db: &TestDatabase) {
    let robots = send(
        test_db,
        base_config(),
        Request::get("/robots.txt").header(header::HOST, "phabricator.test"),
        ALICE,
    )
    .await;
    assert_eq!(robots.status(), StatusCode::OK);
    assert_eq!(robots.headers()["x-phab-style"], "phabricator");
    assert_eq!(
        robots.headers()[header::CACHE_CONTROL],
        "max-age=7200, public"
    );
    assert_eq!(
        robots.headers()[header::CONTENT_TYPE],
        "text/plain; charset=utf-8"
    );
    assert_eq!(
        text(robots).await,
        "User-Agent: *\nDisallow: /diffusion/\nDisallow: /source/\nCrawl-delay: 1\n"
    );
    let other = send(
        test_db,
        base_config(),
        Request::get("/robots.txt").header(header::HOST, "elsewhere.test"),
        ALICE,
    )
    .await;
    assert_eq!(fallback_reason(&other), "another site");
    let favicon = send(
        test_db,
        base_config(),
        Request::get("/favicon.ico").header(header::HOST, "phabricator.test"),
        ALICE,
    )
    .await;
    assert_eq!(fallback_reason(&favicon), "a favicon template PHP creates");

    // Typeahead function help.
    let help = page(
        test_db,
        "/typeahead/help/DifferentialReviewerDatasource/",
        ALICE,
    )
    .await;
    assert!(help.contains("Typeahead Function Help"), "{help}");
    assert!(help.contains("Select a blocking reviewer."));
    let help = page(
        test_db,
        "/typeahead/help/PhabricatorPeopleDatasource/",
        ALICE,
    )
    .await;
    assert!(!help.contains("blocking"));
    // Composite datasources: their components' functions, sorted.
    let help = page(
        test_db,
        "/typeahead/help/PhabricatorProjectLogicalDatasource/",
        ALICE,
    )
    .await;
    let any = help.find("<strong>any(</strong>").expect(&help);
    let viewerprojects = help.find("<strong>viewerprojects()</strong>").expect(&help);
    assert!(any < viewerprojects, "{help}");
    assert!(help.contains("Not Tagged With Any Projects"), "{help}");
    // Classes PHP doesn't know and custom field proxies without
    // parameters are PHP's 404, the test datasource PHP's unhandled
    // warning (`wip/system-tail-5`).
    for class in [
        "ManiphestTaskPriorityDatasource",
        "NoSuchDatasource",
        "PhabricatorCustomFieldApplicationSearchDatasource",
    ] {
        let response = get(test_db, &format!("/typeahead/help/{class}/"), ALICE).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{class}");
        assert!(response.headers().get(FALLBACK_HEADER).is_none(), "{class}");
    }
    let response = get(
        test_db,
        "/typeahead/help/PhabricatorTypeaheadTestNumbersDatasource/",
        ALICE,
    )
    .await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(response.headers().get(FALLBACK_HEADER).is_none());
    let warning = String::from_utf8(
        body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        warning.contains(
            "<div class=\"exception-message\">Undefined array key &quot;description&quot;</div>"
        ),
        "{warning}"
    );
    assert!(
        warning.contains("Unhandled Exception (&quot;RuntimeException&quot;)"),
        "{warning}"
    );
    // A redirect Rust answers to a `GET` is marked as its pages are
    // (`wip/system-tail-5`), so the parity scripts compare it.
    let response = get(test_db, "/object/@alice/", ALICE).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(response.headers()["x-phab-style"], "phabricator");
    let response = get(
        test_db,
        "/typeahead/help/PhabricatorPeopleDatasource/?parameters=%7B%7D",
        ALICE,
    )
    .await;
    assert_eq!(fallback_reason(&response), "datasource parameters");
}

async fn daemon_logs_and_bulk_jobs(test_db: &TestDatabase) {
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_daemon`.daemon_log (id, daemon, host, pid, argv, \
               explicitArgv, dateCreated, dateModified, status, runningAsUser, daemonID) VALUES \
             (1, 'PhabricatorTaskmasterDaemon', 'web1', 42, '[\"--trace\",\"x\"]', '[]', 1, \
               {fresh}, 'run', 'phd', 'd1'), \
             (2, 'PhabricatorTriggerDaemon', 'web1', 43, '[]', '[]', 1, 1, 'dead', 'phd', 'd2'); \
             INSERT INTO `{{ns}}_worker`.worker_bulkjob (id, phid, authorPHID, jobTypeKey, \
               status, parameters, size, isSilent, dateCreated, dateModified) VALUES \
             (1, 'PHID-BULK-1', 'PHID-USER-alice', 'transaction.edit', 'confirm', \
               '{{\"doneURI\":\"/differential/\"}}', 3, 0, 1, 1), \
             (2, 'PHID-BULK-2', 'PHID-USER-root', 'transaction.edit', 'complete', \
               '{{\"doneURI\":\"/differential/\"}}', 2, 0, 1, 1), \
             (3, 'PHID-BULK-3', 'PHID-USER-root', 'export', 'running', '[]', 1, 0, 1, 1); \
             INSERT INTO `{{ns}}_worker`.worker_bulktask (bulkJobPHID, objectPHID, status, \
               data) VALUES \
             ('PHID-BULK-2', 'PHID-DREV-1', 'done', '[]'), \
             ('PHID-BULK-2', 'PHID-DREV-2', 'fail', '[]')",
            fresh = NOW - 60,
        ))
        .await;
    let response = get(test_db, "/daemon/log/", ALICE).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let logs = page(test_db, "/daemon/log/", ROOT).await;
    assert!(
        logs.contains("<a href=\"/daemon/log/1/\">PhabricatorTaskmasterDaemon</a>"),
        "{logs}"
    );
    assert!(logs.contains("Dead"));
    let log = page(test_db, "/daemon/log/1/", ROOT).await;
    assert!(log.contains("<dt>Running as</dt><dd>phd</dd>"), "{log}");
    assert!(log.contains("--trace\nx</textarea>"));
    assert!(log.contains("reported a status update recently (within 6 m)."));
    let response = get(test_db, "/daemon/log/9/", ROOT).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    test_db
        .execute("UPDATE `{ns}_daemon`.daemon_log SET dateModified = 1 WHERE id = 1")
        .await;
    let response = get(test_db, "/daemon/log/", ROOT).await;
    assert_eq!(fallback_reason(&response), "daemon statuses PHP updates");

    let job = page(test_db, "/daemon/bulk/view/1/", ROOT).await;
    assert!(job.contains("<dt>Status</dt><dd>Confirming</dd>"), "{job}");
    assert!(job.contains("href=\"/daemon/bulk/monitor/1/\""));
    let export = page(test_db, "/daemon/bulk/view/3/", ROOT).await;
    assert!(export.contains("Exporting Data..."), "{export}");

    let confirm = page(test_db, "/daemon/bulk/monitor/1/", ALICE).await;
    assert!(confirm.contains("Confirm Bulk Job"), "{confirm}");
    assert!(confirm.contains("affect 3 object(s)."));
    assert!(confirm.contains("<tt>phabricator/ $ ./bin/bulk make-silent --id 1</tt>"));
    let waiting = page(test_db, "/daemon/bulk/monitor/1/", ROOT).await;
    assert!(waiting.contains("Waiting For Confirmation"));
    let response = post_as_alice(test_db, "/daemon/bulk/monitor/1/", &[], None).await;
    assert_eq!(fallback_reason(&response), "starting a bulk job");
    let complete = page(test_db, "/daemon/bulk/monitor/2/", ALICE).await;
    assert!(complete.contains("Bulk Job 2: Complete"), "{complete}");
    assert!(complete.contains("Done: 1, Failed: 1"));
    assert!(complete.contains("name=\"done\""));
    let response = post_as_alice(test_db, "/daemon/bulk/monitor/2/", &[("done", "1")], None).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(response.headers()[header::LOCATION], "/differential/");
}

async fn conduit_logs_and_mail_lists(test_db: &TestDatabase) {
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_conduit`.conduit_methodcalllog (id, connectionID, method, \
               error, duration, dateCreated, dateModified, callerPHID) VALUES \
             (1, NULL, 'conduit.ping', '', 1234, {NOW}, {NOW}, 'PHID-USER-alice'), \
             (2, NULL, 'user.whoami', 'ERR-CONDUIT-CORE', 5, {NOW}, {NOW}, 'PHID-USER-root'); \
             INSERT INTO `{{ns}}_metamta`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-MTAM-1', 57, 'PHID-USER-alice', 1, 0)"
        ))
        .await;
    let mine = page(test_db, "/conduit/log/", ALICE).await;
    assert!(mine.contains("<td>conduit.ping</td>"), "{mine}");
    assert!(!mine.contains("user.whoami"));
    assert!(mine.contains("1,234 us"));
    let all = page(test_db, "/conduit/log/query/all/", ALICE).await;
    assert!(all.contains("ERR-CONDUIT-CORE"), "{all}");
    let view = page(test_db, "/conduit/log/view/anything/", ALICE).await;
    assert!(view.contains("<td>conduit.ping</td>"));
    let response = get(test_db, "/conduit/log/query/abcdef/", ALICE).await;
    assert_eq!(fallback_reason(&response), "a saved call log query");

    let inbox = page(test_db, "/mail/", ALICE).await;
    assert!(inbox.contains("Mail 1: Hi"), "{inbox}");
    let outbox = page(test_db, "/mail/query/outbox/", ALICE).await;
    assert!(
        outbox.contains("No results found for this query."),
        "{outbox}"
    );
    let outbox = page(test_db, "/mail/query/outbox/", ROOT).await;
    assert!(outbox.contains("Mail 2: Content Redacted"), "{outbox}");
    // Mail 1 has no `from`: its actor isn't among those who may see it.
    assert!(!outbox.contains("Mail 1: Hi"));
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

/// Alice archives the space S2, twice.
async fn space_archives(test_db: &TestDatabase) {
    let response = post_as_alice(test_db, "/spaces/archive/2/", &[], None).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        lines(
            test_db,
            "SELECT CONCAT_WS(' ', namespaceName, isArchived, dateModified) AS line \
             FROM `{ns}_spaces`.spaces_namespace WHERE id = 2",
        )
        .await,
        [format!("Crew 1 {NOW}")]
    );
    assert_eq!(
        lines(
            test_db,
            "SELECT CONCAT_WS(' ', transactionType, oldValue, newValue, authorPHID, \
               contentSource) AS line \
             FROM `{ns}_spaces`.spaces_namespacetransaction ORDER BY id",
        )
        .await,
        [
            "spaces:name \"Team\" \"Crew\" PHID-USER-alice {\"source\":\"web\",\"params\":[]}",
            "spaces:archive \"0\" 1 PHID-USER-alice {\"source\":\"web\",\"params\":[]}",
        ]
    );
    assert_eq!(
        lines(
            test_db,
            "SELECT CONCAT(COUNT(*)) AS line FROM `{ns}_worker`.worker_activetask \
             WHERE taskClass = 'PhabricatorApplicationTransactionPublishWorker' \
             AND objectPHID = 'PHID-SPCE-2'",
        )
        .await,
        ["3"]
    );
    // Archiving an archived space: `"1" !== 1`, an effect for PHP.
    let response = post_as_alice(test_db, "/spaces/archive/2/", &[], None).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        lines(
            test_db,
            "SELECT CONCAT_WS(' ', transactionType, oldValue, newValue) AS line \
             FROM `{ns}_spaces`.spaces_namespacetransaction ORDER BY id DESC LIMIT 1",
        )
        .await,
        ["spaces:archive \"1\" 1"]
    );
}

async fn space_forms(test_db: &TestDatabase) {
    // Past the tasks the daemon console's check inserted with their IDs,
    // below those of `spaces_are_created()`.
    test_db
        .execute(
            "INSERT INTO `{ns}_worker`.lisk_counter (counterName, counterValue) \
             VALUES ('worker_activetask', 50) \
             ON DUPLICATE KEY UPDATE counterValue = GREATEST(counterValue, 50)",
        )
        .await;
    test_db
        .execute(
            "INSERT INTO `{ns}_spaces`.spaces_namespace (id, phid, namespaceName, viewPolicy, \
               editPolicy, isDefaultNamespace, dateCreated, dateModified, description, \
               isArchived) VALUES \
             (2, 'PHID-SPCE-2', 'Team', 'users', 'users', NULL, 1, 1, 'Ours.', 0)",
        )
        .await;
    let form = page(test_db, "/spaces/edit/2/", ALICE).await;
    assert!(form.contains("name=\"name\" value=\"Team\""), "{form}");
    assert!(form.contains("<option value=\"users\" selected>All Users</option>"));
    let unchanged = [
        ("description", "Ours."),
        ("viewPolicy", "users"),
        ("editPolicy", "users"),
    ];
    let mut fields = vec![("name", "Team")];
    fields.extend(unchanged);
    // Without effect: the space is saved all the same, without a
    // transaction, and its publish task queued.
    let response = post_as_alice(test_db, "/spaces/edit/2/", &fields, None).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(response.headers()[header::LOCATION], "/S2");
    assert_eq!(
        lines(
            test_db,
            "SELECT CONCAT_WS(' ', namespaceName, dateModified) AS line \
             FROM `{ns}_spaces`.spaces_namespace WHERE id = 2",
        )
        .await,
        [format!("Team {NOW}")]
    );
    let response = post_as_alice(
        test_db,
        "/spaces/edit/2/",
        &[
            ("name", "Team"),
            ("description", "Theirs,\r\nsee {F1}."),
            ("viewPolicy", "users"),
            ("editPolicy", "users"),
        ],
        None,
    )
    .await;
    assert_eq!(fallback_reason(&response), "description changes");
    let mut fields = vec![("name", "")];
    fields.extend(unchanged);
    let response = post_as_alice(test_db, "/spaces/edit/2/", &fields, None).await;
    // PHP's refusal on the modern form, nothing written.
    assert_eq!(response.status(), StatusCode::OK);
    let refused = text(response).await;
    assert!(
        refused.contains("<li>Spaces must have a name.</li>"),
        "{refused}"
    );
    assert!(
        refused.contains("Name <span class=\"error\">Required</span></label>"),
        "{refused}"
    );

    let mut fields = vec![("name", "Crew")];
    fields.extend(unchanged);
    let response = post_as_alice(test_db, "/spaces/edit/2/", &fields, None).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(response.headers()[header::LOCATION], "/S2");
    space_archives(test_db).await;
    let dialog = page(test_db, "/spaces/activate/2/", ALICE).await;
    assert!(dialog.contains("Activate Space: Crew"), "{dialog}");
    let response = post_as_alice(test_db, "/spaces/archive/1/", &[], None).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let response = get(test_db, "/spaces/edit/99/", ALICE).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    // `requireApplicationCapability()`'s policy exception.
    let response = get(test_db, "/spaces/create/", ALICE).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    spaces_are_created(test_db).await;
}

/// Root creates a space: the row, its transactions and the publish task.
async fn spaces_are_created(test_db: &TestDatabase) {
    // Past the tasks the daemon console's check inserted with their IDs.
    test_db
        .execute(
            "UPDATE `{ns}_worker`.lisk_counter SET counterValue = 100 \
             WHERE counterName = 'worker_activetask'",
        )
        .await;
    let form = page(test_db, "/spaces/create/", ROOT).await;
    assert!(form.contains("<h1>Create Space</h1>"), "{form}");
    assert!(form.contains("action=\"/spaces/create/\""), "{form}");
    assert!(!form.contains("default space"), "{form}");
    let fields = [
        ("name", "Ops"),
        ("description", ""),
        ("viewPolicy", "users"),
        ("editPolicy", "admin"),
    ];
    let response = post_as(test_db, "root", "/spaces/create/", &fields, None).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let location = response.headers()[header::LOCATION].to_str().unwrap();
    let id = location.trim_start_matches("/S");
    assert_eq!(
        lines(
            test_db,
            &format!(
                "SELECT CONCAT_WS(' ', namespaceName, viewPolicy, editPolicy, \
                 IFNULL(isDefaultNamespace, 'null'), isArchived, dateCreated) AS line \
                 FROM `{{ns}}_spaces`.spaces_namespace WHERE id = {id}"
            ),
        )
        .await,
        [format!("Ops users admin null 0 {NOW}")]
    );
    assert_eq!(
        lines(
            test_db,
            "SELECT CONCAT_WS(' ', x.transactionType, x.oldValue, x.newValue, x.authorPHID) \
               AS line FROM `{ns}_spaces`.spaces_namespacetransaction x \
               JOIN `{ns}_spaces`.spaces_namespace s ON s.phid = x.objectPHID \
             WHERE s.namespaceName = 'Ops' ORDER BY x.id",
        )
        .await,
        [
            "spaces:name null \"Ops\" PHID-USER-root",
            "core:view-policy null \"users\" PHID-USER-root",
            "core:edit-policy null \"admin\" PHID-USER-root",
        ]
    );
    let refused: &[(&[(&str, &str)], &str)] = &[
        (
            &[
                ("name", "No"),
                ("description", ""),
                ("viewPolicy", "no-one"),
                ("editPolicy", "admin"),
            ],
            MODERN_REFUSAL,
        ),
        (
            &[
                ("name", "No"),
                ("description", "Text,\r\nsee {F1}."),
                ("viewPolicy", "users"),
                ("editPolicy", "admin"),
            ],
            "description changes",
        ),
        (
            &[
                ("name", ""),
                ("description", ""),
                ("viewPolicy", "users"),
                ("editPolicy", "admin"),
            ],
            MODERN_REFUSAL,
        ),
        (
            &[
                ("name", "No"),
                ("description", ""),
                ("viewPolicy", "obj.x"),
                ("editPolicy", "admin"),
            ],
            "policies not ported",
        ),
    ];
    for (fields, reason) in refused {
        let response = post_as(test_db, "root", "/spaces/create/", fields, None).await;
        if *reason == MODERN_REFUSAL {
            modern_refusal(response, "<h1>Create Space</h1>").await;
            continue;
        }
        assert_eq!(fallback_reason(&response), *reason, "{fields:?}");
    }
}

/// The cases of the space forms which show the modern form again with
/// PHP's errors.
const MODERN_REFUSAL: &str = "the modern form's errors";

/// The modern form again with PHP's errors, nothing written.
async fn modern_refusal(response: Response, title: &str) {
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(
        page.contains("<ul class=\"errors\" role=\"alert\">"),
        "{page}"
    );
    assert!(page.contains(title), "{page}");
}

/// One set of databases for every page: creating them is what makes
/// these tests slow.
#[tokio::test]
async fn system_pages() {
    let Some(test_db) = setup().await else {
        return;
    };
    applications_list_and_detail(&test_db).await;
    policies_of_applications_are_explained(&test_db).await;
    configuration_is_for_administrators(&test_db).await;
    the_daemon_console_and_tasks(&test_db).await;
    conduit_methods(&test_db).await;
    handles_are_shown(&test_db).await;
    spaces_mail_help_and_search(&test_db).await;
    the_home_page_and_its_menu(&test_db).await;
    activity_logs(&test_db).await;
    small_system_pages(&test_db).await;
    chooser_dialogs(&test_db).await;
    robots_favicon_and_typeahead_help(&test_db).await;
    daemon_logs_and_bulk_jobs(&test_db).await;
    conduit_logs_and_mail_lists(&test_db).await;
    space_forms(&test_db).await;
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
