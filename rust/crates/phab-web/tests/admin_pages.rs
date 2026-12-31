//! The read pages of Mail, Auth's administration, the remaining settings
//! panels, People and Applications in the Phabricator style, and what they
//! leave to PHP.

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
const ROOT: &str = "phsid=root-token; phab_ui=rust";
const BASE: &str = "http://phab-rust-1.tail153c3.ts.net/";
const ALICE_PHID: &str = "PHID-USER-smtgbo5evsea6efnaz7m";
const BOB_PHID: &str = "PHID-USER-gjsswwcaxvzc2p3qhkkk";
const ROOT_PHID: &str = "PHID-USER-p2ejxxxls4jnndhjs4qb";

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

/// The favicons PHP cached on the development stack, whose base URI the
/// tests use: the digest of each size and its file.
const FAVICONS: [(&str, &str); 5] = [
    (
        "rlz5Kl3aNWTG",
        "aarjkklqvchw7j3fmdon/PHID-FILE-ukuptf7mu2d7ojvfle53",
    ),
    (
        "4YJAagoVgHnE",
        "65kh2v6u2hhwx7dbdljs/PHID-FILE-ngpu4n5ecsrgqt7bthn7",
    ),
    (
        "HOwbjDXUTk8Z",
        "vqrfn3sb3hrxsnm4g22h/PHID-FILE-zdqkg6q7k62kvc4favop",
    ),
    (
        "wAK4LaieqDA3",
        "q2glasthlaewivizfmzz/PHID-FILE-4t2j45ojvgpjlhvg2qvf",
    ),
    (
        "oQN1m8g4aPca",
        "ujylftwqntenhqjwru4c/PHID-FILE-4namtmkuazl6ee44a4ws",
    ),
];

/// `alice` and `bob`, and `root`, an administrator, with sessions for
/// alice and root.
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
        "cache",
        "dashboard",
        "conduit",
        "herald",
        "metamta",
        "worker",
        "config",
        "system",
    ])
    .await?;
    let favicons = FAVICONS
        .iter()
        .map(|(digest, file)| {
            let key = format!("phabricator:favicon(oHV60zx87RP0,{digest},8)");
            format!(
                "('{}', '{key}', 'raw', '{BASE}file/data/{file}/favicon', 1, NULL)",
                hash::digest_for_index(key.as_bytes())
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    let caches = [ALICE_PHID, ROOT_PHID]
        .iter()
        .map(|phid| {
            format!(
                "('{phid}', 'y_FPXujT93U3', 'user.profile.image.uri.v1', \
                 'WjGBis3NO3aU,{BASE}file/data/{phid}/profile.png', 'user.profile'), \
                 ('{phid}', '{count_index}', 'user.notification.count.v1', '0', \
                 'user.notification.count')",
                count_index = hash::digest_for_index(b"user.notification.count.v1"),
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (id, phid, userName, realName, dateCreated, \
               dateModified, conduitCertificate, isSystemAgent, isDisabled, isAdmin, \
               isEmailVerified, isApproved, accountSecret, isEnrolledInMultiFactor, \
               isMailingList, availabilityCache, availabilityCacheTTL) VALUES \
             (4, '{ALICE_PHID}', 'alice', 'Alice Liddell', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0, \
               '{{\"until\":null}}', {ttl}), \
             (5, '{BOB_PHID}', 'bob', 'Bob Builder', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0, \
               '{{\"until\":null}}', {ttl}), \
             (1, '{ROOT_PHID}', 'root', 'Root', 1, 1, 'c', 0, 0, 1, 1, 1, 's', 0, 0, \
               '{{\"until\":null}}', {ttl}); \
             INSERT INTO `{{ns}}_user`.user_cache (userPHID, cacheIndex, cacheKey, cacheData, \
               cacheType) VALUES {caches}; \
             INSERT INTO `{{ns}}_cache`.cache_general (cacheKeyHash, cacheKey, cacheFormat, \
               cacheData, cacheCreated, cacheExpires) VALUES {favicons}; \
             INSERT INTO `{{ns}}_cache`.cache_general (cacheKeyHash, cacheKey, cacheFormat, \
               cacheData, cacheCreated, cacheExpires) VALUES \
             ('{issues}', 'phabricator.setup.issue-keys', 'raw', '[]', {issues_created}, NULL); \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, dateModified) \
             VALUES ('session.digest', '{DIGEST_KEY_HEX}', 1, 1), ('csrf', '6b3379', 1, 1); \
             INSERT INTO `{{ns}}_user`.phabricator_session \
               (userPHID, type, sessionKey, sessionStart, sessionExpires, phid, isPartial) VALUES \
             ('{ALICE_PHID}', 'web', '{alice}', 1, {expires}, 'PHID-SSSN-1', 0), \
             ('{ROOT_PHID}', 'web', '{root}', 1, {expires}, 'PHID-SSSN-2', 0)",
            alice = session_key("alice-token"),
            root = session_key("root-token"),
            expires = NOW + 29 * 86_400,
            ttl = NOW + 86_400,
            issues = hash::digest_for_index(b"phabricator.setup.issue-keys"),
            issues_created = NOW - 10,
        ))
        .await;
    Some(test_db)
}

async fn get(test_db: &TestDatabase, path: &str, cookie: &str) -> Response {
    let mut config = Config::default();
    config.push_layer(
        "test",
        serde_json::Map::from_iter([
            ("phabricator.base-uri".to_owned(), serde_json::json!(BASE)),
            (
                "security.alternate-file-domain".to_owned(),
                serde_json::json!(BASE),
            ),
            ("phabricator.timezone".to_owned(), serde_json::json!("UTC")),
        ]),
    );
    let state = Arc::new(State {
        database: test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        config,
    });
    let request = Request::get(path).header(header::COOKIE, cookie);
    phab_web::router::<State>()
        .layer(axum::Extension(Arc::clone(&state)))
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

/// The Phabricator-style page at `path` for `cookie`'s viewer, which must
/// contain each of `expected`.
async fn assert_page(test_db: &TestDatabase, path: &str, cookie: &str, expected: &[&str]) {
    let response = get(test_db, path, cookie).await;
    let status = response.status();
    let headers = response.headers().clone();
    let page = text(response).await;
    assert_eq!(status, StatusCode::OK, "{path}: {headers:?} {page}");
    assert_eq!(headers["x-phab-style"], "phabricator");
    for expected in expected {
        if !page.contains(expected) {
            let start = page.find("phabricator-standard-page-body").unwrap_or(0);
            panic!("{path}: {expected}: {}", &page[start..]);
        }
    }
}

/// PHP's refusal (a policy exception's page, served with `200` as PHP
/// does) at `path` for
/// `cookie`'s viewer, which must contain each of `expected`.
async fn assert_refused(test_db: &TestDatabase, path: &str, cookie: &str, expected: &[&str]) {
    let response = get(test_db, path, cookie).await;
    let status = response.status();
    let page = text(response).await;
    assert_eq!(status, StatusCode::OK, "{path}: {page}");
    assert!(page.contains("You Shall Not Pass"), "{path}: {page}");
    for expected in expected {
        assert!(page.contains(expected), "{path}: {expected}: {page}");
    }
}

#[tokio::test]
async fn auth_administration_renders_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_auth`.auth_providerconfig (id, phid, providerClass, providerType, \
               providerDomain, isEnabled, shouldAllowLogin, shouldAllowRegistration, \
               shouldAllowLink, shouldAllowUnlink, shouldTrustEmails, properties, dateCreated, \
               dateModified, shouldAutoLogin) VALUES \
             (1, 'PHID-AUTH-1', 'PhabricatorBMOAuthProvider', 'bmo', 'bugzilla.mozilla.org', \
               1, 1, 0, 1, 1, 1, '{\"oauth:app:secret\":\"hidden-secret\"}', 1, 1, 0), \
             (2, 'PHID-AUTH-2', 'PhabricatorPasswordAuthProvider', 'password', 'self', \
               0, 1, 0, 0, 0, 0, '[]', 1, 1, 0); \
             INSERT INTO `{ns}_auth`.auth_message (id, phid, messageKey, messageText, \
               dateCreated, dateModified) VALUES \
             (1, 'PHID-AMSG-1', 'auth.login', 'Welcome to **here**.', 1, 1)",
        )
        .await;
    assert_page(
        &test_db,
        "/auth/",
        ROOT,
        &[
            r#"<a href="/auth/config/view/1/" class="phui-oi-link" title="BMO">BMO</a>"#,
            "bugzilla.mozilla.org",
            r#"<a href="/auth/config/view/2/" class="phui-oi-link" title="Username/Password">"#,
        ],
    )
    .await;
    let response = get(&test_db, "/auth/config/view/1/", ROOT).await;
    let page = text(response).await;
    assert!(page.contains("Trust Email Addresses"), "{page}");
    assert!(!page.contains("hidden-secret"), "{page}");
    assert_page(
        &test_db,
        "/auth/message/1/",
        ROOT,
        &[
            "Welcome to <strong>here</strong>.",
            "Login Screen Instructions",
        ],
    )
    .await;
    assert_page(
        &test_db,
        "/auth/message/edit/1/",
        ROOT,
        &["Edit Auth Message", "Welcome to **here**."],
    )
    .await;
    // The lists are anyone's; the rest needs "Can Manage Auth Providers",
    // checked before the object is loaded (no 404 for alice).
    assert_page(&test_db, "/auth/", ALICE, &["BMO"]).await;
    assert_page(
        &test_db,
        "/auth/message/",
        ALICE,
        &["Login Screen Instructions"],
    )
    .await;
    for path in [
        "/auth/config/view/1/",
        "/auth/config/view/99/",
        "/auth/message/1/",
        "/auth/message/auth.login/",
        "/auth/message/edit/1/",
        "/auth/message/edit/",
    ] {
        assert_refused(
            &test_db,
            path,
            ALICE,
            &["You do not have permission to manage authentication providers."],
        )
        .await;
    }
    let response = get(&test_db, "/auth/config/view/99/", ROOT).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = get(&test_db, "/auth/message/auth.login/", ROOT).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    for (path, reason) in [
        ("/auth/?x=1", "a query string"),
        ("/auth/message/edit/1/?x=1", "a query string"),
    ] {
        let response = get(&test_db, path, ROOT).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    test_db.drop_databases().await;
}

#[tokio::test]
async fn mail_renders_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_metamta`.metamta_mail (id, phid, actorPHID, parameters, status, \
               message, relatedPHID, dateCreated, dateModified) VALUES \
             (1, 'PHID-MTAM-1', '{BOB_PHID}', \
               '{{\"from\":\"{BOB_PHID}\",\"to\":[\"{ALICE_PHID}\"],\"subject\":\"Hi <you>\",\
                 \"sensitive\":false,\"body\":\"Hello <you>\",\
                 \"headers.sent\":[[\"X-B\",\"2\"],[\"X-A\",\"1\"]],\
                 \"actors.sent\":{{\"{ALICE_PHID}\":{{\"deliverable\":true,\"reasons\":[]}}}}}}', \
               'sent', NULL, NULL, {NOW}, {NOW}), \
             (2, 'PHID-MTAM-2', '{ROOT_PHID}', '{{\"to\":[\"{ALICE_PHID}\"]}}', 'queued', \
               NULL, NULL, {NOW}, {NOW}), \
             (3, 'PHID-MTAM-3', '{ROOT_PHID}', '{{\"to\":[\"PHID-PROJ-1\"]}}', 'queued', \
               NULL, NULL, {NOW}, {NOW}), \
             (4, 'PHID-MTAM-4', '{ROOT_PHID}', \
               '{{\"to\":[\"{ALICE_PHID}\"],\"attachments\":[{{\"filePHID\":\"PHID-FILE-1\"}}]}}', \
               'sent', NULL, NULL, {NOW}, {NOW}), \
             (5, 'PHID-MTAM-5', 'PHID-APPS-PhabricatorHarbormasterApplication', \
               '{{\"from\":\"PHID-APPS-PhabricatorHarbormasterApplication\",\
                 \"to\":[\"{ALICE_PHID}\"],\"subject\":\"Build failed\",\"sensitive\":false,\
                 \"body\":\"B1 failed\"}}', \
               'void', NULL, NULL, {NOW}, {NOW}); \
             INSERT INTO `{{ns}}_metamta`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-MTAM-1', 57, '{ALICE_PHID}', 1, 0), ('PHID-MTAM-2', 57, '{ALICE_PHID}', 1, 0), \
             ('PHID-MTAM-5', 57, '{ALICE_PHID}', 1, 0)"
        ))
        .await;
    assert_page(
        &test_db,
        "/mail/",
        ALICE,
        &[
            r#"<span class="phui-oi-objname" data-sigil="ungrabbable">Mail 2</span> <a href="/mail/detail/2/" class="phui-oi-link" title="<em>Content Redacted</em>"><em>Content Redacted</em></a>"#,
            r#"<a href="/mail/detail/1/" class="phui-oi-link" title="Hi &lt;you&gt;">Hi &lt;you&gt;</a>"#,
            r#"<span class="visual-only phui-icon-view phui-font-fa fa-clock-o blue""#,
            r#"<input type="hidden" name="recipientPHIDs[]" value="PHID-USER-smtgbo5evsea6efnaz7m" />"#,
        ],
    )
    .await;
    assert_page(
        &test_db,
        "/mail/detail/1/",
        ALICE,
        &[
            r#"<span class="phui-tag-core "><span class="visual-only phui-icon-view phui-font-fa fa-envelope" data-meta="0_"#,
            r#"<a class="policy-link" href="/policy/explain/PHID-MTAM-1/view/" data-sigil="workflow">No One</a>"#,
            r#"<dt class="phui-property-list-key">From </dt><dd class="phui-property-list-value"><a href="/p/bob/" class="phui-handle phui-link-person">bob</a> </dd>"#,
            r#"<div style="white-space: pre-wrap">Hello &lt;you&gt;</div>"#,
            r#"<div class="phui-property-list-properties-wrap phui-property-list-stacked"><dl class="phui-property-list-properties"><dt class="phui-property-list-key">X-A </dt><dd class="phui-property-list-value">1 </dd><dt class="phui-property-list-key">X-B </dt>"#,
            r#"<td class="phui-status-item-target"><span class="visual-only phui-icon-view phui-font-fa fa-check green" data-meta="0_"#,
            r#"<strong>None</strong></td><td class="phui-status-item-note">No special rules affected this mail.</td>"#,
            r#"<dt class="phui-property-list-key"> </dt><dd class="phui-property-list-value"><em>Delivery reasons are listed from weakest to strongest.</em> </dd>"#,
        ],
    )
    .await;
    // Mail an application sent: its handle links the application, and the
    // application's PHID is among those who may see it as itself (only
    // projects expand), so root may not.
    assert_page(
        &test_db,
        "/mail/detail/5/",
        ALICE,
        &[
            r#"<dt class="phui-property-list-key">From </dt><dd class="phui-property-list-value"><a href="/harbormaster/" class="phui-handle">Harbormaster</a> </dd>"#,
        ],
    )
    .await;
    // Mail 2 isn't root's: its sender isn't among those who may see it, and
    // PHP shows its policy exception.
    for path in [
        "/mail/detail/2/",
        "/mail/detail/5/",
        "/mail/?after=2",
        "/mail/?before=2",
    ] {
        assert_refused(
            &test_db,
            path,
            ROOT,
            &[
                "<title>You Shall Not Pass: Restricted MetaMTA Mail</title>",
                "The mail sender and message recipients can always see the mail.",
            ],
        )
        .await;
    }
    let response = get(&test_db, "/mail/detail/9/", ROOT).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    for (path, reason) in [
        ("/mail/detail/3/", "mail to projects"),
        ("/mail/detail/4/", "the files attached to a mail"),
        ("/mail/?before=x", "an unusual cursor"),
        ("/mail/?before=9", "a cursor which doesn't exist"),
        ("/mail/?after=1&before=2", "two cursors"),
        ("/mail/?query=x", "a search query"),
        ("/mail/?after=3", "mail to projects"),
        ("/mail/query/abcdef/", "a saved search query"),
        ("/mail/detail/1/?x=1", "a query string"),
    ] {
        let response = get(&test_db, path, ALICE).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    test_db.drop_databases().await;
}

#[tokio::test]
async fn creating_users_and_application_policies_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    assert_page(
        &test_db,
        "/people/create/",
        ROOT,
        &["Account Type", r#"value="bot""#, r#"value="list""#],
    )
    .await;
    assert_page(&test_db, "/people/new/bot/", ROOT, &["Create New Bot"]).await;
    for path in ["/people/create/", "/people/new/bot/"] {
        let response = get(&test_db, path, ALICE).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
    }
    let response = get(&test_db, "/people/new/bogus/", ROOT).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_page(
        &test_db,
        "/applications/edit/PhabricatorHeraldApplication/",
        ROOT,
        &["Edit Policies: Herald", "Save Policies"],
    )
    .await;
    let response = get(
        &test_db,
        "/applications/edit/PhabricatorNoSuchApplication/",
        ROOT,
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = get(
        &test_db,
        "/applications/panel/PhabricatorHeraldApplication/storage/",
        ROOT,
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    test_db.drop_databases().await;
}
