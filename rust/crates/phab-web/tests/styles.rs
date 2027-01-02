//! The two styles of the pages (`phab_web::style`): the switch, the
//! fallback of the pages without a Phabricator-style rendering, and both
//! renderings of the converted pages.

use std::fmt::Write as _;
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
const ALICE_MODERN: &str = "phsid=alice-token; phab_ui=rust; phab_style=modern";
/// The stack's base URI, which the favicon cache keys depend on.
const BASE: &str = "http://phab-rust-1.tail153c3.ts.net/";
const ALICE_PHID: &str = "PHID-USER-smtgbo5evsea6efnaz7m";
const BOB_PHID: &str = "PHID-USER-gjsswwcaxvzc2p3qhkkk";

struct State {
    database: Database,
    config: Config,
    remarkup: phab_remarkup::Engine,
    /// Rust login, on for [`get_logged_out_with()`] only.
    login: Option<phab_web::login::LoginSettings>,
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

    fn login(&self) -> Option<&phab_web::login::LoginSettings> {
        self.login.as_ref()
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

/// User `alice`, with the session `alice-token`, the caches PHP fills for
/// her pages (profile image, notification count, favicons), and D1 of
/// hers, which bob reviews.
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
        "calendar",
        "dashboard",
        "draft",
        "conduit",
        "herald",
        "audit",
        "worker",
        "config",
        "system",
        "daemon",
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
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (id, phid, userName, realName, dateCreated, \
               dateModified, conduitCertificate, isSystemAgent, isDisabled, isAdmin, \
               isEmailVerified, isApproved, accountSecret, isEnrolledInMultiFactor, \
               isMailingList, availabilityCache, availabilityCacheTTL) VALUES \
             (4, '{ALICE_PHID}', 'alice', 'Alice Liddell', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0, \
               '{{\"until\":null}}', {ttl}), \
             (5, '{BOB_PHID}', 'bob', 'Bob Builder', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0, \
               '{{\"until\":null}}', {ttl}); \
             INSERT INTO `{{ns}}_user`.user_cache (userPHID, cacheIndex, cacheKey, cacheData, \
               cacheType) VALUES \
             ('{ALICE_PHID}', 'y_FPXujT93U3', 'user.profile.image.uri.v1', \
               'WjGBis3NO3aU,{BASE}file/data/alice/profile.png', 'user.profile'), \
             ('{ALICE_PHID}', '{count_index}', 'user.notification.count.v1', '0', \
               'user.notification.count'); \
             INSERT INTO `{{ns}}_cache`.cache_general (cacheKeyHash, cacheKey, cacheFormat, \
               cacheData, cacheCreated, cacheExpires) VALUES {favicons}; \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, dateModified) \
             VALUES ('session.digest', '{DIGEST_KEY_HEX}', 1, 1), ('csrf', '6b3379', 1, 1); \
             INSERT INTO `{{ns}}_user`.phabricator_session \
               (userPHID, type, sessionKey, sessionStart, sessionExpires, phid, isPartial) VALUES \
             ('{ALICE_PHID}', 'web', '{alice}', 1, {expires}, 'PHID-SSSN-1', 0); \
             INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, properties, activeDiffPHID) VALUES \
             (1, 'One <b>', 'PHID-DREV-one', 'needs-review', '', '', '{ALICE_PHID}', 1, \
               {modified}, '{{}}', 'k', 'users', 'users', \
               '{{\"lines.added\":3,\"lines.removed\":1}}', ''); \
             INSERT INTO `{{ns}}_differential`.differential_reviewer (id, revisionPHID, \
               reviewerPHID, reviewerStatus, dateCreated, dateModified, options) VALUES \
             (1, 'PHID-DREV-one', '{BOB_PHID}', 'added', 1, 1, '{{}}')",
            alice = session_key("alice-token"),
            expires = NOW + 29 * 86_400,
            modified = NOW - 3_600,
            ttl = NOW + 86_400,
            count_index = hash::digest_for_index(b"user.notification.count.v1"),
        ))
        .await;
    Some(test_db)
}

async fn get(test_db: &TestDatabase, path: &str, cookie: Option<&str>) -> Response {
    get_configured(test_db, path, cookie, &[]).await
}

/// [`get()`] with more configuration.
async fn get_configured(
    test_db: &TestDatabase,
    path: &str,
    cookie: Option<&str>,
    more: &[(&str, serde_json::Value)],
) -> Response {
    let mut config = Config::default();
    let mut layer = serde_json::Map::from_iter([
        ("phabricator.base-uri".to_owned(), serde_json::json!(BASE)),
        (
            "security.alternate-file-domain".to_owned(),
            serde_json::json!(BASE),
        ),
        ("phabricator.timezone".to_owned(), serde_json::json!("UTC")),
    ]);
    for (key, value) in more {
        layer.insert((*key).to_owned(), value.clone());
    }
    config.push_layer("test", layer);
    let state = Arc::new(State {
        database: test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        login: None,
        config,
    });
    let mut request = Request::get(path);
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    // The service's state, with which the error pages load their chrome.
    phab_web::router::<State>()
        .layer(axum::Extension(Arc::clone(&state)))
        .with_state(state)
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

/// [`get()`] with the `Host` of the base URI, on which cookies are set.
async fn get_with_host(test_db: &TestDatabase, path: &str, cookie: &str) -> Response {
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
        login: None,
        config,
    });
    let request = Request::get(path)
        .header(header::COOKIE, cookie)
        .header(header::HOST, "phab-rust-1.tail153c3.ts.net");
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

#[track_caller]
fn fallback_reason(response: &Response) -> &str {
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    response.headers()[FALLBACK_HEADER].to_str().unwrap()
}

#[tokio::test]
async fn the_switch_sets_the_cookie_and_stays_on_the_site() {
    let Some(test_db) = setup().await else {
        return;
    };
    let response = get(
        &test_db,
        "/rust-ui/style/modern?next=%2Fflag%2F",
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::LOCATION], "/flag/");
    assert_eq!(
        response.headers()[header::SET_COOKIE],
        "phab_style=modern; Path=/; Max-Age=31536000; SameSite=Lax; HttpOnly"
    );
    let response = get(
        &test_db,
        "/rust-ui/style/phabricator?next=https%3A%2F%2Fevil.example",
        Some(ALICE_MODERN),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::LOCATION], "/");
    assert_eq!(
        response.headers()[header::SET_COOKIE],
        "phab_style=; Path=/; Max-Age=0; SameSite=Lax; HttpOnly"
    );
    // Not a page: the same in both styles.
    let response = get(&test_db, "/rust-ui/on?next=%2Fflag%2F", None).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    test_db.drop_databases().await;
}

#[tokio::test]
async fn pages_without_a_phabricator_rendering_go_to_php_by_default() {
    let Some(test_db) = setup().await else {
        return;
    };
    // The configuration console (administrators only) has no Phabricator
    // style: the configuration UI is to be replaced by `phab-cli`.
    test_db
        .execute("UPDATE `{ns}_user`.user SET isAdmin = 1 WHERE userName = 'alice'")
        .await;
    for cookie in [ALICE, "phsid=alice-token; phab_style=phabricator"] {
        let response = get(&test_db, "/config/", Some(cookie)).await;
        assert_eq!(
            fallback_reason(&response),
            "a page without its Phabricator style"
        );
    }
    // Other fallbacks keep their reason.
    let response = get(&test_db, "/config/", None).await;
    assert_eq!(fallback_reason(&response), "logged out");

    let response = get(&test_db, "/config/", Some(ALICE_MODERN)).await;
    let status = response.status();
    let page = text(response).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains(
            r#"<a href="/rust-ui/style/phabricator?next=%2Fconfig%2F">Switch to the Phabricator style</a>"#
        ),
        "{page}"
    );
    test_db.drop_databases().await;
}

/// The people and projects of [`insert_people_and_projects()`], and
/// project 3, which no one sees.
async fn insert_secret_project(test_db: &TestDatabase) {
    insert_people_and_projects(test_db).await;
    test_db
        .execute(
            "INSERT INTO `{ns}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
               hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
               projectPathKey, properties, subtype, primarySlug) VALUES \
             (3, 'Secret', 'PHID-PROJ-secret', 'x', 1, 1, '0', 'no-one', 'no-one', 'no-one', \
               'project', 'blue', 'k', 0, 0, 0, 'c', 0, 'k003', '{}', 'default', 'secret')",
        )
        .await;
}

#[tokio::test]
async fn error_pages_render_in_both_styles() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_secret_project(&test_db).await;

    // `Aphront404Response`: its dialog in a page of no application.
    let response = get(&test_db, "/D99", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(response.headers()["x-phab-style"], "phabricator");
    let page = text(response).await;
    for expected in [
        "<title>404 Not Found</title>",
        r#"<input type="hidden" id="UQ0_"#,
        r#"name="search:application" data-sigil="global-search-dropdown-app" />"#,
        concat!(
            r#"class="phabricator-standard-page-body"><form method="POST" "#,
            r#"class="aphront-dialog-view " role="dialog" data-sigil="jx-dialog">"#,
        ),
        r#"<p class="aphront-dialog-view-paragraph">You arrive at your destination, but there is nothing here.</p>"#,
        concat!(
            r#"<a href="http://phab-rust-1.tail153c3.ts.net/" class="button button-grey" "#,
            r#"name="__cancel__" data-sigil="jx-workflow-button" data-meta="0_0">"#,
            "Return to Charted Waters</a>",
        ),
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }
    let response = get(&test_db, "/D99", Some(ALICE_MODERN)).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(text(response).await.contains("<h1>404 Not Found</h1>"));

    // The policy exception of a project alice can't see, as the project
    // controllers raise it.
    let response = get(&test_db, "/project/view/3/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    for expected in [
        "<title>You Shall Not Pass: Restricted Project</title>",
        r#"name="search:application" value="PhabricatorProjectApplication""#,
        concat!(
            r#"<a href="/project/" class="phui-crumb-view phui-crumb-has-icon">"#,
            r#"<span class="visual-only phui-icon-view phui-font-fa fa-briefcase" data-meta="0_1" "#,
            r#"aria-hidden="true"></span><span class="phui-crumb-name"> Projects</span> </a>"#,
        ),
        r#"<form method="POST" class="aphront-dialog-view aphront-access-dialog" role="dialog" data-sigil="jx-dialog">"#,
        concat!(
            r#"<div class="aphront-dialog-body grouped">"#,
            r#"<div class="aphront-policy-rejection">You do not have permission to view this object.</div>"#,
            r#"<div class="aphront-capability-details">Users with the &quot;Can View&quot; capability:</div>"#,
            r#"<ul class="remarkup-list">"#,
            r#"<li class="remarkup-list-item">By default, no one can take this action.</li>"#,
            r#"<li class="remarkup-list-item"></li>"#,
            r#"<li class="remarkup-list-item">Members of a project can always view it.</li></ul></div>"#,
            r#"<div class="aphront-dialog-tail grouped"><a href="/" class="button button-grey" "#,
            r#"name="__cancel__" data-sigil="jx-workflow-button" data-meta="0_0">OK</a></div>"#,
        ),
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }
    // Its policy explanations: the same exception, which
    // `PhabricatorObjectQuery` raises in the policy controller, whatever
    // the capability (`wip/projects-tail-2`).
    for capability in ["view", "edit", "join", "nope"] {
        let path = format!("/policy/explain/PHID-PROJ-secret/{capability}/");
        let response = get(&test_db, &path, Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let page = text(response).await;
        for expected in [
            "<title>You Shall Not Pass: Restricted Project</title>",
            r#"<li class="remarkup-list-item">By default, no one can take this action.</li>"#,
            r#"<li class="remarkup-list-item">Members of a project can always view it.</li></ul></div>"#,
        ] {
            assert!(page.contains(expected), "{path}: {expected}\n{page}");
        }
        assert!(
            !page.contains(r#"<a href="/project/" class="phui-crumb-view"#),
            "{page}"
        );
    }
    // `phabricator.serious-business`.
    let response = get_configured(
        &test_db,
        "/project/edit/3/",
        Some(ALICE),
        &[("phabricator.serious-business", serde_json::json!(true))],
    )
    .await;
    assert!(
        text(response)
            .await
            .contains("<title>Access Denied: Restricted Project</title>")
    );
    let response = get(&test_db, "/project/view/3/", Some(ALICE_MODERN)).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let page = text(response).await;
    assert!(
        page.contains("<h1>You Shall Not Pass: Restricted Project</h1>"),
        "{page}"
    );
    // Ajax requests without a workflow get PHP's Ajax error, the
    // exception's message; Quicksand requests PHP's answer.
    let response = get(&test_db, "/project/view/3/?__ajax__=true", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(ajax_error(response).await, PROJECT_3_ERROR);
    let response = get(&test_db, "/project/view/3/?__quicksand__=1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "Quicksand requests");

    test_db.drop_databases().await;
}

#[tokio::test]
async fn extended_and_space_rejections_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_secret_project(&test_db).await;
    // A revision whose policy alice passes, in a repository she can't
    // see (an extended policy): rejected with its own view policy and
    // special rules (`didRejectResult()`).
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_repository`.repository (id, phid, name, callsign, \
               repositorySlug, versionControlSystem, details, dateCreated, dateModified, \
               viewPolicy, editPolicy, pushPolicy, localPath) VALUES \
             (7, 'PHID-REPO-hidden', 'Hidden', NULL, NULL, 'git', '{{}}', 1, 1, 'admin', \
               'admin', 'admin', '/nowhere/7/'); \
             INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, properties, activeDiffPHID, repositoryPHID) VALUES \
             (8, 'Hidden', 'PHID-DREV-hidden', 'needs-review', '', '', '{BOB_PHID}', 1, 1, \
               '{{}}', 'k', 'users', 'users', '{{}}', '', 'PHID-REPO-hidden')"
        ))
        .await;
    let page = text(get(&test_db, "/D8", Some(ALICE)).await).await;
    for expected in [
        "<title>You Shall Not Pass: Restricted Differential Revision</title>",
        concat!(
            r#"<li class="remarkup-list-item">Logged in users can take this action.</li>"#,
            r#"<li class="remarkup-list-item"></li>"#,
            r#"<li class="remarkup-list-item">The owner of a revision can always view and edit "#,
            r"it.If a revision belongs to a repository, other users must be able to view the ",
            r"repository in order to view the revision.</li></ul>",
        ),
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }

    // With Spaces, a project in a space alice can't see is rejected for
    // its space first (`rejectObjectFromSpace()`): no capability, no list,
    // and the handle the space hides.
    test_db
        .execute(
            "INSERT INTO `{ns}_spaces`.spaces_namespace (id, phid, namespaceName, viewPolicy, \
               editPolicy, isDefaultNamespace, dateCreated, dateModified, description, \
               isArchived) VALUES \
             (1, 'PHID-SPCE-default', 'Default', 'users', 'admin', 1, 1, 1, '', 0), \
             (2, 'PHID-SPCE-secret', 'Secret', 'no-one', 'no-one', NULL, 1, 1, '', 0); \
             UPDATE `{ns}_project`.project SET spacePHID = 'PHID-SPCE-secret' WHERE id = 3",
        )
        .await;
    let response = get(&test_db, "/project/view/3/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(
        page.contains(concat!(
            r#"<div class="aphront-dialog-body grouped">"#,
            r#"<div class="aphront-policy-rejection">This object is in a space you do not have "#,
            r"permission to access.</div></div>",
        )),
        "{page}"
    );
    assert!(
        page.contains("<title>You Shall Not Pass: Unknown Object (Project)</title>"),
        "{page}"
    );
    // In the default space, which alice sees, the policy is explained.
    test_db
        .execute("UPDATE `{ns}_project`.project SET spacePHID = NULL WHERE id = 3")
        .await;
    let page = text(get(&test_db, "/project/view/3/", Some(ALICE)).await).await;
    assert!(
        page.contains(
            "<li class=\"remarkup-list-item\">Members of a project can always view it.</li>"
        ),
        "{page}"
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn edit_policy_exceptions_and_403_pages_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    // The edit capability of an object the viewer sees, explained.
    assert_page_contains(
        &test_db,
        "/settings/user/bob/",
        &[
            "<title>You Shall Not Pass: bob</title>",
            r#"<div class="aphront-policy-rejection">You do not have permission to edit this object.</div>"#,
            r#"<li class="remarkup-list-item">By default, no one can take this action.</li><li class="remarkup-list-item"></li><li class="remarkup-list-item">Only you can edit your information.</li>"#,
        ],
    )
    .await;
    // `Aphront403Response`: the pages for administrators.
    let response = get(&test_db, "/people/logs/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let page = text(response).await;
    for expected in [
        "<title>403 Forbidden</title>",
        r#"<p class="aphront-dialog-view-paragraph">You do not have privileges to access the requested page.</p>"#,
        r#"<a href="/" class="button button-grey" name="__cancel__" data-sigil="jx-workflow-button" data-meta="0_0">Yikes!</a>"#,
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }
    test_db.drop_databases().await;
}

/// Alice's CSRF token (`accountSecret` "s", which its `binary(64)`
/// column pads with NULs).
async fn alice_csrf_token(test_db: &TestDatabase) -> String {
    let phab_auth::Outcome::Done(key) =
        phab_auth::csrf::load_key(test_db.database()).await.unwrap()
    else {
        panic!("no CSRF key");
    };
    let secret = phab_auth::csrf::CsrfSecret::for_session(
        &phab_core::Phid::new(ALICE_PHID),
        &format!("s{}", "\0".repeat(63)),
        &session_key("alice-token"),
    );
    phab_auth::csrf::new_token(&secret, &key, NOW).unwrap()
}

/// The CSRF token of the logged-out visitor whose session cookie is
/// `phsid=A%2F<token>`.
async fn visitor_csrf_token(test_db: &TestDatabase, token: &str) -> String {
    let phab_auth::Outcome::Done(key) =
        phab_auth::csrf::load_key(test_db.database()).await.unwrap()
    else {
        panic!("no CSRF key");
    };
    let phab_auth::Outcome::Done(secret) =
        phab_auth::csrf::CsrfSecret::for_logged_out(test_db.database(), &format!("A/{token}"))
            .await
            .unwrap()
    else {
        panic!("no csrf.alternate key");
    };
    phab_auth::csrf::new_token(&secret, &key, NOW).unwrap()
}

tokio::task_local! {
    /// The `Host` header [`post_as()`] sends, in [`post_on_host()`].
    static HOST: &'static str;
}

/// [`post()`] with a `Host` header, which saves that set cookies need.
async fn post_on_host(test_db: &TestDatabase, path: &str, pairs: &[(&str, &str)]) -> Response {
    HOST.scope(
        "phab-rust-1.tail153c3.ts.net",
        post(test_db, path, pairs, None),
    )
    .await
}

/// Posts `pairs` to `path` as `cookie`, with the CSRF header `JX.Request`
/// sends, in a form of `content_type`.
async fn post_as(
    test_db: &TestDatabase,
    path: &str,
    cookie: &str,
    (content_type, pairs): (&str, &[(&str, &str)]),
    csrf_header: Option<&str>,
) -> Response {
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
        login: None,
        config,
    });
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish();
    let mut request = Request::post(path)
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, content_type);
    if let Some(token) = csrf_header {
        request = request.header("X-Phabricator-Csrf", token);
    }
    if let Ok(host) = HOST.try_with(|host| *host) {
        request = request.header(header::HOST, host);
    }
    phab_web::router::<State>()
        .layer(axum::Extension(Arc::clone(&state)))
        .with_state(state)
        .oneshot(request.body(Body::from(body)).unwrap())
        .await
        .unwrap()
}

/// `page` without its CSRF tokens (`B@` and a salted digest), which are
/// made afresh each time.
fn without_csrf_tokens(page: &str) -> String {
    let mut rest = page;
    let mut out = String::new();
    while let Some(start) = rest.find("B@") {
        out.push_str(&rest[..start + 2]);
        rest = rest[start + 2..].trim_start_matches(|c: char| c.is_ascii_alphanumeric());
    }
    out.push_str(rest);
    out
}

/// The dialog of an Ajax answer (`{"dialog": ...}`), which lists the
/// resources it required.
/// The Ajax error of the policy exception of project 3, which alice
/// can't see (`PhabricatorAjaxRequestExceptionHandler`).
const PROJECT_3_ERROR: &str = "{\"code\":\"PhabricatorPolicyException\",\"info\":\"[You Shall \
     Not Pass: Restricted Project] (Can View) You do not have permission to view this object. // \
     By default, no one can take this action. Members of a project can always view it.\"}";

/// The `error` of an Ajax answer without payload, as JSON.
async fn ajax_error(response: Response) -> String {
    let body = text(response).await;
    let answer: serde_json::Value =
        serde_json::from_str(body.strip_prefix("for (;;);").expect("a shielded answer")).unwrap();
    assert!(answer["payload"].is_null(), "{answer}");
    answer["error"].to_string()
}

async fn ajax_dialog(response: Response) -> String {
    let body = text(response).await;
    let answer: serde_json::Value =
        serde_json::from_str(body.strip_prefix("for (;;);").expect("a shielded answer")).unwrap();
    assert!(answer["javelin_resources"].is_array(), "{answer}");
    answer["payload"]["dialog"].as_str().unwrap().to_owned()
}

/// [`post_as()`] of a form, as alice.
async fn post(
    test_db: &TestDatabase,
    path: &str,
    pairs: &[(&str, &str)],
    csrf_header: Option<&str>,
) -> Response {
    let form = "application/x-www-form-urlencoded";
    post_as(test_db, path, ALICE, (form, pairs), csrf_header).await
}

#[tokio::test]
async fn error_pages_of_forms_and_workflows_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_secret_project(&test_db).await;
    let token = alice_csrf_token(&test_db).await;
    // Alice doesn't edit the global home menu: PHP's 404, the same page
    // for a form's post as for a page load.
    let path = "/home/menu/hide/home.launcher/";
    let form = [("__csrf__", token.as_str()), ("__form__", "1")];
    let response = post(&test_db, path, &form, None).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(response.headers()["x-phab-style"], "phabricator");
    let page = text(response).await;
    let loaded = text(get(&test_db, path, Some(ALICE)).await).await;
    assert!(page.contains("<title>404 Not Found</title>"), "{page}");
    assert_eq!(without_csrf_tokens(&page), without_csrf_tokens(&loaded));

    // A workflow request: the 404 page is HTML all the same
    // (`Aphront404Response` isn't a dialog), its metadata in the
    // request's block.
    let opened = [
        ("__wflow__", "true"),
        ("__ajax__", "true"),
        ("__metablock__", "4"),
    ];
    let response = post(&test_db, path, &opened, Some(&token)).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let page = text(response).await;
    for expected in [
        "<title>404 Not Found</title>",
        r#"<input type="hidden" id="UQ4_"#,
        r#"name="__cancel__" data-sigil="jx-workflow-button" data-meta="4_0">"#,
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }
    assert!(!page.contains("data-meta=\"0_"), "{page}");

    // Without `__form__`, PHP checks no token before its 404.
    let response = post(&test_db, path, &opened, None).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    // What PHP may answer otherwise goes to it: a form's invalid token
    // (PHP may check it before finding nothing), Quicksand, printable
    // pages, unusual blocks, bodies which aren't forms.
    let bad = [("__csrf__", "nope"), ("__form__", "1")];
    let response = post(&test_db, path, &bad, None).await;
    assert_eq!(fallback_reason(&response), "invalid CSRF tokens");
    let quicksand = [("__csrf__", token.as_str()), ("__quicksand__", "1")];
    let response = post(&test_db, path, &quicksand, None).await;
    assert_eq!(fallback_reason(&response), "Quicksand requests");
    let print = [("__csrf__", token.as_str()), ("__print__", "1")];
    let response = post(&test_db, path, &print, None).await;
    assert_eq!(fallback_reason(&response), "printable and aural pages");
    let block = [("__csrf__", token.as_str()), ("__metablock__", "x")];
    let response = post(&test_db, path, &block, None).await;
    assert_eq!(fallback_reason(&response), "unusual metadata blocks");
    let response = post_as(&test_db, path, ALICE, ("text/plain", &form), None).await;
    assert_eq!(
        fallback_reason(&response),
        "a page without its Phabricator style"
    );
    // The modern style keeps its page.
    let modern = "application/x-www-form-urlencoded";
    let response = post_as(&test_db, path, ALICE_MODERN, (modern, &form), None).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(text(response).await.contains("<h1>404 Not Found</h1>"));

    // A policy exception: the dialog in its controller's page for a form's
    // post, as for a page load.
    let path = "/project/edit/3/";
    let response = post(&test_db, path, &form, None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    let loaded = text(get(&test_db, path, Some(ALICE)).await).await;
    assert!(
        page.contains("<title>You Shall Not Pass: Restricted Project</title>"),
        "{page}"
    );
    assert_eq!(without_csrf_tokens(&page), without_csrf_tokens(&loaded));
    // To a workflow request, the dialog standalone in `{"dialog": ...}`,
    // closed by its button.
    let response = post(&test_db, path, &opened, Some(&token)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["x-phab-style"], "phabricator");
    let dialog = ajax_dialog(response).await;
    for expected in [
        concat!(
            r#"<form method="POST" class="aphront-dialog-view aphront-access-dialog "#,
            r#"aphront-dialog-view-standalone" role="dialog" data-sigil="jx-dialog">"#,
        ),
        r#"<div class="aphront-policy-rejection">You do not have permission to view this object.</div>"#,
        r#"name="__cancel__" data-sigil="jx-workflow-button" data-meta="4_0">Close</a>"#,
    ] {
        assert!(dialog.contains(expected), "{expected}\n{dialog}");
    }
    // An Ajax request without a workflow gets PHP's Ajax error.
    let ajax = [("__ajax__", "true"), ("__metablock__", "4")];
    let response = post(&test_db, path, &ajax, Some(&token)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(ajax_error(response).await, PROJECT_3_ERROR);
    test_db.drop_databases().await;
}

/// The fields of the revision edit form for D1 as it is, with `changes`.
fn revision_form<'a>(token: &'a str, changes: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
    let mut fields = vec![
        ("__form__", "1"),
        ("__csrf__", token),
        ("editEngine", "true"),
        ("title", "One <b>"),
        ("author[0]", ALICE_PHID),
        ("summary", ""),
        ("summary_metadata", "{}"),
        ("testPlan", "Ran it."),
        ("testPlan_metadata", "{}"),
        ("reviewers[0]", BOB_PHID),
        ("reviewers.initial[]", BOB_PHID),
        ("policy.view", "users"),
        ("policy.edit", "users"),
    ];
    for &(key, value) in changes {
        match fields.iter_mut().find(|(known, _)| *known == key) {
            Some(field) => field.1 = value,
            None => fields.push((key, value)),
        }
    }
    fields
}

#[tokio::test]
async fn revision_form_errors_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_revision SET testPlan = 'Ran it.' \
             WHERE id = 1",
        )
        .await;
    let token = alice_csrf_token(&test_db).await;
    let path = "/differential/revision/edit/1/";
    // Both errors, in the order PHP validates their types (the summary's,
    // then the title's), their fields marked, the posted values kept.
    let form = revision_form(&token, &[("title", ""), ("summary", "Reviewers: bob")]);
    let response = post(&test_db, path, &form, None).await;
    assert_eq!(response.status(), StatusCode::OK, "{response:?}");
    assert_eq!(response.headers()["x-phab-style"], "phabricator");
    let page = text(response).await;
    let summary = page
        .find("The value you have entered in &quot;Summary&quot; can not be parsed")
        .expect(&page);
    let title = page.find("Revisions must have a title.").unwrap();
    assert!(summary < title);
    for expected in [
        r#"<span class="aphront-form-error">Required</span>"#,
        r#"<span class="aphront-form-error">Invalid</span>"#,
        "Reviewers: bob</textarea>",
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }
    // An empty test plan, required, after the summary's error and before
    // the title's (`wip/differential-tail-9`).
    let form = revision_form(
        &token,
        &[
            ("title", ""),
            ("summary", "Reviewers: bob"),
            ("testPlan", ""),
        ],
    );
    let response = post(&test_db, path, &form, None).await;
    assert_eq!(response.status(), StatusCode::OK, "{response:?}");
    let page = text(response).await;
    let summary = page
        .find("The value you have entered in &quot;Summary&quot; can not be parsed")
        .expect(&page);
    let test_plan = page
        .find(
            "You must provide a test plan. Describe the actions you performed to verify the \
             behavior of this change.",
        )
        .expect(&page);
    let title = page.find("Revisions must have a title.").unwrap();
    assert!(summary < test_plan && test_plan < title, "{page}");
    // Stored without one, the form posted unchanged: the same error.
    test_db
        .execute("UPDATE `{ns}_differential`.differential_revision SET testPlan = '' WHERE id = 1")
        .await;
    let form = revision_form(&token, &[("testPlan", "")]);
    let response = post(&test_db, path, &form, None).await;
    assert_eq!(response.status(), StatusCode::OK, "{response:?}");
    let page = text(response).await;
    assert!(page.contains("You must provide a test plan."), "{page}");
    assert!(!page.contains("Revisions must have a title."), "{page}");
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_revision SET testPlan = 'Ran it.' \
             WHERE id = 1",
        )
        .await;
    // A policy which doesn't exist excludes Alice: no one could see the
    // revision but its author, and she is it, so PHP explains.
    let form = revision_form(&token, &[("policy.edit", "PHID-PLCY-nope")]);
    let response = post(&test_db, path, &form, None).await;
    assert_eq!(fallback_reason(&response), "policies which don't exist");
    // A post without `editEngine` shows the form as it is.
    let form = revision_form(&token, &[("title", "Changed")]);
    let form: Vec<_> = form
        .into_iter()
        .filter(|(key, _)| *key != "editEngine")
        .collect();
    let response = post(&test_db, path, &form, None).await;
    assert_eq!(response.status(), StatusCode::OK, "{response:?}");
    let page = text(response).await;
    assert!(!page.contains(">Invalid<"), "{page}");
    assert!(
        page.contains(r#"name="title" value="One &lt;b&gt;""#),
        "{page}"
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn the_revision_list_renders_in_both_styles() {
    let Some(test_db) = setup().await else {
        return;
    };
    // PHP's page: its markup, resources and chrome.
    let response = get(&test_db, "/differential/", Some(ALICE)).await;
    let status = response.status();
    let headers = response.headers().clone();
    let page = text(response).await;
    assert_eq!(status, StatusCode::OK, "{headers:?} {page}");
    assert_eq!(headers["x-phab-style"], "phabricator");
    assert!(
        headers[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .starts_with(&format!("default-src {}", BASE.trim_end_matches('/')))
    );
    assert!(
        page.starts_with(
            "<!DOCTYPE html><html><head><meta charset=\"UTF-8\" />\
             <title>\u{2699} Query: Active Revisions</title>"
        ),
        "{page}"
    );
    for expected in [
        "/res/defaultX/phabricator/",
        "core.pkg.css\" />",
        r#"<body class="device-desktop phui-theme-blindigo application-search-view">"#,
        r#"<div class="phabricator-main-menu phabricator-main-menu-background" id="UQ0_"#,
        r#"<span class="phui-header-header">Active Revisions</span>"#,
        r#"<span class="phui-oi-objname" data-sigil="ungrabbable">D1</span> <a href="/D1" class="phui-oi-link" title="One &lt;b&gt;">One &lt;b&gt;</a>"#,
        r#"<a href="/p/bob/" class="phui-handle phui-link-person" data-sigil="hovercard" data-meta="0_"#,
        r#"<span class="differential-revision-size differential-revision-small" data-sigil="has-tooltip" data-meta="0_"#,
        r#"<span class="phui-crumb-name"> Active Revisions</span>"#,
        r#"<data data-javelin-init-kind="merge""#,
        "Create Repository",
        "Log Out alice",
    ] {
        assert!(page.contains(expected), "{expected}: {page}");
    }
    assert!(!page.contains("site-header"));
    assert!(!page.contains("rust-ui"));

    // The Rust templates.
    let response = get(&test_db, "/differential/", Some(ALICE_MODERN)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().get("x-phab-style").is_none());
    let page = text(response).await;
    assert!(page.contains("site-header"), "{page}");
    assert!(page.contains("Switch to the Phabricator style"), "{page}");

    // A query string is a search PHP saves; Quicksand is PHP's.
    for path in [
        "/differential/?bucket=action",
        "/differential/query/all/?__quicksand__=1",
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST, "{path}");
    }
    // What the chrome can't draw goes to PHP too.
    test_db
        .execute("DELETE FROM `{ns}_cache`.cache_general")
        .await;
    let response = get(&test_db, "/differential/query/active/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "a favicon template PHP creates");
    test_db.drop_databases().await;
}

/// The revision queries alice's `GET`s of `/differential/` saved, as
/// `<key> <parameters>` lines.
async fn saved_revision_queries(test_db: &TestDatabase) -> Vec<String> {
    rows(
        test_db,
        "SELECT CAST(CONCAT(queryKey, ' ', parameters) AS CHAR) AS line \
         FROM `{ns}_search`.search_savedquery \
         WHERE engineClassName = 'DifferentialRevisionSearchEngine' ORDER BY id",
    )
    .await
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the orders, then the parameters, then the restricted tokens"
)]
async fn revision_lists_read_orders_and_ignore_other_parameters_like_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    let page = |path: &'static str| {
        let test_db = &test_db;
        async move {
            let response = get(test_db, path, Some(ALICE)).await;
            let reason = response.headers().get(FALLBACK_HEADER).cloned();
            assert_eq!(response.status(), StatusCode::OK, "{path}: {reason:?}");
            text(response).await
        }
    };
    let position = |page: &str, title: &str| {
        page.find(title)
            .unwrap_or_else(|| panic!("{title}: {page}"))
    };
    // `created` is an alias of `newest` (`getBuiltinOrderAliasMap()`):
    // saved as given, run and shown as `newest`.
    let created = page("/differential/?order=created").await;
    assert!(
        position(&created, "Bug 123 - Two") < position(&created, "One &lt;b&gt;"),
        "{created}"
    );
    assert!(
        created.contains(r#"<option selected="selected" value="newest">"#),
        "{created}"
    );
    let saved = saved_revision_queries(&test_db).await;
    assert_eq!(saved.len(), 1);
    assert!(
        saved[0].contains(r#""order":"created","bucket":null}"#),
        "{saved:?}"
    );
    // An order no query has is the first builtin order; the select
    // shows none.
    let unknown = page("/differential/?order=nope").await;
    assert!(
        position(&unknown, "Bug 123 - Two") < position(&unknown, "One &lt;b&gt;"),
        "{unknown}"
    );
    assert!(
        !unknown.contains(r#"<option selected="selected" value="newest">"#),
        "{unknown}"
    );
    // `limit` and a link's own parameters: no field reads them, so the
    // query is saved without them (`?limit=` doesn't page either).
    let oldest = page("/differential/?order=oldest&limit=1&utm_source=x").await;
    assert!(
        position(&oldest, "One &lt;b&gt;") < position(&oldest, "Bug 123 - Two"),
        "{oldest}"
    );
    let saved = saved_revision_queries(&test_db).await;
    assert_eq!(saved.len(), 3, "{saved:?}");
    assert!(
        saved[2].contains(r#""order":"oldest","bucket":null}"#),
        "{saved:?}"
    );
    assert!(
        !saved[2].contains("limit") && !saved[2].contains("utm"),
        "{saved:?}"
    );
    // What the fields read and Rust doesn't run stays PHP's, before
    // anything is written.
    for (path, reason) in [
        ("/differential/?order=relevance", "orders Rust doesn't run"),
        (
            "/differential/?modifiedStart=1700000000",
            "search parameters Rust doesn't read",
        ),
        (
            "/differential/?ids%5B0%5D=1",
            "search parameters Rust doesn't read",
        ),
        (
            "/differential/?limit=1&__print__=1",
            "search parameters Rust doesn't read",
        ),
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    assert_eq!(saved_revision_queries(&test_db).await.len(), 3);

    // A repository and a project alice can't see: their policy-filtered
    // handles' tokens (`newFromHandle()`: "Restricted Repository",
    // `fa-lock`, the `disabled` color), and no revision.
    test_db
        .execute(
            "INSERT INTO `{ns}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
               hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
               projectPathKey, properties, subtype, primarySlug) VALUES \
             (3, 'Secret', 'PHID-PROJ-secret', 'x', 1, 1, '0', 'no-one', 'no-one', 'no-one', \
               'project', 'blue', 'k', 0, 0, 0, 'c', 0, 'k003', '{}', 'default', 'secret'); \
             INSERT INTO `{ns}_repository`.repository (id, phid, name, callsign, \
               repositorySlug, versionControlSystem, details, dateCreated, dateModified, \
               viewPolicy, editPolicy, pushPolicy, localPath) VALUES \
             (7, 'PHID-REPO-hidden', 'Hidden', NULL, NULL, 'git', '{}', 1, 1, 'admin', \
               'admin', 'admin', '/nowhere/7/')",
        )
        .await;
    let hidden = page("/differential/?repositoryPHIDs%5B0%5D=PHID-REPO-hidden").await;
    assert!(
        hidden.contains(concat!(
            r#"<a class="jx-tokenizer-token disabled "><span class="phui-icon-view "#,
            r#"phui-font-fa fa-lock"></span>Restricted Repository<input "#,
            r#"type="hidden" name="repositoryPHIDs[]" value="PHID-REPO-hidden" />"#,
        )),
        "{hidden}"
    );
    assert!(!hidden.contains("Bug 123 - Two"), "{hidden}");
    let secret = page("/differential/?projects=PHID-PROJ-secret").await;
    assert!(
        secret.contains(concat!(
            r#"<a class="jx-tokenizer-token disabled "><span class="phui-icon-view "#,
            r#"phui-font-fa fa-lock"></span>Restricted Project<input "#,
            r#"type="hidden" name="projectPHIDs[]" value="PHID-PROJ-secret" />"#,
        )),
        "{secret}"
    );
    assert!(!secret.contains("Secret"), "{secret}");
    // Objects which don't exist stay PHP's.
    let response = get(
        &test_db,
        "/differential/?repositoryPHIDs%5B0%5D=PHID-REPO-nosuchrepository",
        Some(ALICE),
    )
    .await;
    assert_eq!(
        fallback_reason(&response),
        "tokens of repositories the viewer can't see"
    );
    // A viewer who can't use Projects or Diffusion: PHP's handle query
    // loads nothing (`canViewerUseQueryApplication()`), "Unknown Object"
    // whether the object exists or not. PHP's, so existence isn't told.
    for (application, paths) in [
        (
            "PHID-APPS-PhabricatorProjectApplication",
            [
                "/differential/?projects=PHID-PROJ-secret",
                "/differential/?projects=PHID-PROJ-nosuchproject",
            ],
        ),
        (
            "PHID-APPS-PhabricatorDiffusionApplication",
            [
                "/differential/?repositoryPHIDs%5B0%5D=PHID-REPO-hidden",
                "/differential/?repositoryPHIDs%5B0%5D=PHID-REPO-nosuchrepository",
            ],
        ),
    ] {
        let settings = [(
            "phabricator.application-settings",
            serde_json::json!({application: {"policy": {"view": "no-one"}}}),
        )];
        for path in paths {
            let response = get_configured(&test_db, path, Some(ALICE), &settings).await;
            assert_eq!(
                fallback_reason(&response),
                "handles of applications the viewer can't use",
                "{path}"
            );
        }
    }
    test_db.drop_databases().await;
}

/// Once PHP composed bob's avatar, Rust computes the URI the cache lacks
/// (on the people list) and caches it as PHP does (`fillUserCaches()`).
async fn bob_avatar_is_cached(test_db: &TestDatabase) {
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_file`.file (id, phid, name, mimeType, byteSize, storageEngine, \
               storageFormat, storageHandle, dateCreated, dateModified, authorPHID, secretKey, \
               metadata, mailKey, viewPolicy, isPartial, isDeleted, ttl, isExplicitUpload) \
             VALUES (300, 'PHID-FILE-bobavatar', 'b.png', 'image/png', 10, 'blob', 'raw', '1', \
               1, 1, NULL, 'bobsecretxxxxxxxxxxx', '{{\"canCDN\":1,\"profile\":true}}', 'k', 'users', 0, \
               0, NULL, 0); \
             UPDATE `{{ns}}_user`.user SET defaultProfileImagePHID = 'PHID-FILE-bobavatar', \
               defaultProfileImageVersion = 'v1' WHERE phid = '{BOB_PHID}'"
        ))
        .await;
    let response = get(test_db, "/people/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let uri = format!("{BASE}file/data/bobsecretxxxxxxxxxxx/PHID-FILE-bobavatar/b.png");
    let page = text(response).await;
    assert!(page.contains(&uri), "{uri}: {page}");
    let cached = rows(
        test_db,
        &format!(
            "SELECT CAST(CONCAT_WS(' ', cacheIndex, cacheKey, cacheData, cacheType) AS CHAR) \
               AS line FROM `{{ns}}_user`.user_cache WHERE userPHID = '{BOB_PHID}'"
        ),
    )
    .await;
    // PhabricatorHash::digestForIndex(serialize(array(
    //   'http://phab-rust-1.tail153c3.ts.net/', null, null)))
    let version = phab_core::hash::digest_for_index(
        format!("a:3:{{i:0;s:{}:\"{BASE}\";i:1;N;i:2;N;}}", BASE.len()).as_bytes(),
    );
    assert_eq!(
        cached,
        [format!(
            "y_FPXujT93U3 user.profile.image.uri.v1 {version},{uri} user.profile"
        )]
    );
}

/// The favicons the general cache lost (collected after 30 days) but PHP
/// stored before: their templates' transforms give their URIs, which are
/// cached again as PHP caches them (`PhabricatorFaviconRefQuery`).
#[tokio::test]
async fn favicons_php_stored_are_cached_again() {
    let Some(test_db) = setup().await else {
        return;
    };
    // Each favicon's template: the 76x76 icon for the 64x64 ones.
    let templates = ["76x76", "120x120", "152x152", "76x76", "76x76"];
    let mut files = Vec::new();
    let mut transforms = Vec::new();
    for (index, ((digest, file), template)) in FAVICONS.iter().zip(templates).enumerate() {
        let (secret, phid) = file.split_once('/').unwrap();
        files.push(format!(
            "({id}, '{phid}', 'favicon', 'image/png', 10, 'blob', 'raw', '{id}', 1, 1, NULL, \
              '{secret}', '{{\"canCDN\":1}}', 'k', 'users', 0, 0, NULL, 0, NULL)",
            id = 100 + index,
        ));
        transforms.push(format!(
            "('PHID-FILE-tpl{template}', 'favicon(oHV60zx87RP0,{digest},8)', '{phid}', 1, 1)"
        ));
    }
    for template in ["76x76", "120x120", "152x152"] {
        let key = phab_app_project::typeahead::builtin_file_key(&format!(
            "favicon/default-{template}.png"
        ))
        .unwrap();
        files.push(format!(
            "({id}, 'PHID-FILE-tpl{template}', 'default-{template}.png', 'image/png', 10, \
              'blob', 'raw', '1', 1, 1, NULL, 'tplsecret{template}', '{{}}', 'k', 'public', \
              0, 0, NULL, 0, '{key}')",
            id = 200 + files.len(),
        ));
    }
    test_db
        .execute(&format!(
            "DELETE FROM `{{ns}}_cache`.cache_general; \
             INSERT INTO `{{ns}}_file`.file (id, phid, name, mimeType, byteSize, storageEngine, \
               storageFormat, storageHandle, dateCreated, dateModified, authorPHID, secretKey, \
               metadata, mailKey, viewPolicy, isPartial, isDeleted, ttl, isExplicitUpload, \
               builtinKey) VALUES {}; \
             INSERT INTO `{{ns}}_file`.file_transformedfile (originalPHID, transform, \
               transformedPHID, dateCreated, dateModified) VALUES {}",
            files.join(", "),
            transforms.join(", ")
        ))
        .await;
    let response = get(&test_db, "/differential/query/active/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    let mut expected = Vec::new();
    for (index, (digest, file)) in FAVICONS.into_iter().enumerate() {
        let uri = format!("{BASE}file/data/{file}/favicon");
        // The one with the unread dot is in the menu's data, escaped.
        if index < 4 {
            assert!(page.contains(&uri), "{uri}: {page}");
        }
        let key = format!("phabricator:favicon(oHV60zx87RP0,{digest},8)");
        expected.push(format!(
            "{}\t{key}\traw\t{uri}\t{NOW}\tNULL",
            hash::digest_for_index(key.as_bytes())
        ));
    }
    expected.sort();
    let mut found = rows(
        &test_db,
        "SELECT CAST(CONCAT_WS('\t', cacheKeyHash, cacheKey, cacheFormat, cacheData, \
           cacheCreated, IFNULL(cacheExpires, 'NULL')) AS CHAR) AS line \
         FROM `{ns}_cache`.cache_general",
    )
    .await;
    found.sort();
    assert_eq!(found, expected);
    // A favicon PHP must compose (no transform) is PHP's, before anything is
    // written.
    test_db
        .execute(
            "DELETE FROM `{ns}_cache`.cache_general; \
             DELETE FROM `{ns}_file`.file_transformedfile WHERE transformedPHID = \
               'PHID-FILE-4namtmkuazl6ee44a4ws'",
        )
        .await;
    let response = get(&test_db, "/differential/query/active/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "a favicon PHP composes");
    let found = rows(
        &test_db,
        "SELECT cacheKey AS line FROM `{ns}_cache`.cache_general",
    )
    .await;
    assert!(found.is_empty(), "{found:?}");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn project_profiles_render_in_both_styles() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    // Alpha's creation story: `core:create` and `project:name`, by bob.
    let key = (NOW as u64 - 7_200) << 32;
    let data = serde_json::json!({
        "objectPHID": "PHID-PROJ-alpha",
        "transactionPHIDs": {
            "PHID-XACT-PROJ-create1": "PHID-XACT-PROJ-create1",
            "PHID-XACT-PROJ-name0001": "PHID-XACT-PROJ-name0001",
        },
    })
    .to_string();
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_project`.project_transaction (phid, authorPHID, objectPHID, \
               viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, oldValue, \
               newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             ('PHID-XACT-PROJ-create1', '{BOB_PHID}', 'PHID-PROJ-alpha', 'public', \
               '{BOB_PHID}', NULL, 0, 'core:create', 'null', 'true', '{{\"source\":\"web\"}}', '{{}}', 1, 1), \
             ('PHID-XACT-PROJ-name0001', '{BOB_PHID}', 'PHID-PROJ-alpha', 'public', \
               '{BOB_PHID}', NULL, 0, 'project:name', 'null', '\"Alpha <i>\"', '{{}}', '{{}}', \
               1, 1); \
             INSERT INTO `{{ns}}_feed`.feed_storydata (id, phid, chronologicalKey, storyType, \
               storyData, authorPHID, dateCreated, dateModified) VALUES \
             (1, 'PHID-STRY-1', {key}, 'PhabricatorApplicationTransactionFeedStory', \
               '{data}', '{BOB_PHID}', 1, 1); \
             INSERT INTO `{{ns}}_feed`.feed_storyreference (objectPHID, chronologicalKey) \
             VALUES ('PHID-PROJ-alpha', {key}), ('{BOB_PHID}', {key})"
        ))
        .await;
    assert_both_styles(
        &test_db,
        "/project/profile/1/",
        "Alpha &lt;i&gt;",
        &[
            r#"<span class="phui-header-header">Alpha &lt;i&gt;<span class="phui-tag-view phui-tag-type-shade phui-tag-shade phui-tag-icon-view project-view-header-tag"><span class="phui-tag-core "><span class="visual-only phui-icon-view phui-font-fa fa-briefcase""#,
            r#"<a class="policy-link" href="/policy/explain/PHID-PROJ-alpha/view/" data-sigil="workflow">All Users</a>"#,
            r#"href="/project/watch/1/?via=profile" role="button" data-sigil="workflow">"#,
            r#"<span class="phui-header-header">Members (1)</span>"#,
            r#"<li class="phui-oi-tail"><a class="button button-grey has-icon has-text phui-button-default " href="/project/members/1/" role="button">"#,
            r#"href="/feed/?projectPHIDs=PHID-PROJ-alpha" role="button">"#,
            "</span>Today</span>",
            r#"<a href="/p/bob/" style="background-image: url(http://phab-rust-1.tail153c3.ts.net/file/data/bob/profile.png);" class="visual-only phui-icon-view phui-feed-story-actor phui-feed-story-actor-image" data-meta="0_2" aria-hidden="true"></a>"#,
            r#"<a href="/p/bob/" class="phui-handle phui-link-person" data-sigil="hovercard" data-meta="0_0">bob</a> created <a href="/tag/alpha/" class="phui-handle" data-sigil="hovercard" data-meta="0_1">Alpha &lt;i&gt;</a>.</div>"#,
            r#"<a href="/feed/"#,
            "Tue, Nov 14, 8:13 PM</a></div>",
        ],
    )
    .await;

    // The description renders in the "Details" box, before the activity.
    let index = hash::digest_for_index(b"std:project:internal:description");
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_project`.project_customfieldstorage (objectPHID, fieldIndex, \
               fieldValue) VALUES ('PHID-PROJ-alpha', '{index}', 'Hello @alice, **bold** <b>')"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/project/profile/1/",
        &[concat!(
            r#"<div class="phui-box phui-box-border phui-object-box mlt mll mlr phui-box-blue-property project-view-properties">"#,
            r#"<div class="phui-header-shell "><h1 class="phui-header-view"><div class="phui-header-row"><div class="phui-header-col2"><span class="phui-header-header">Details</span></div><div class="phui-header-col3"></div></div></h1></div>"#,
            r#"<div class="phui-property-list-section"><div class="phui-property-list-section-header">Description</div><div class="phui-property-list-text-content"><div class="phabricator-remarkup"><p>Hello <a href="/p/alice/" class="phui-tag-view phui-tag-type-person " data-sigil="hovercard" data-meta="0_4"><span class="phui-tag-core phui-tag-color-person">@alice</span></a>, <strong>bold</strong> &lt;b&gt;</p></div></div></div></div>"#,
            r#"<div class="phui-box phui-box-border phui-object-box mlt mll mlr project-view-feed">"#,
        )],
    )
    .await;

    // A story Rust doesn't draw like PHP sends the page to PHP: icons
    // read the configuration.
    test_db
        .execute(
            "UPDATE `{ns}_project`.project_transaction SET transactionType = 'project:icon' \
             WHERE phid = 'PHID-XACT-PROJ-create1'",
        )
        .await;
    let response = get(&test_db, "/project/profile/1/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "feed stories Rust can't render");
    // `/project/view/` shows the menu's default item, the "Manage" page,
    // which leaves an icon transaction without an icon to PHP, and
    // shows the description below the details.
    let response = get(&test_db, "/project/view/1/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "an unusual project transaction");
    test_db
        .execute(
            "UPDATE `{ns}_project`.project_transaction SET transactionType = 'core:create' \
             WHERE phid = 'PHID-XACT-PROJ-create1'; \
             UPDATE `{ns}_project`.project_transaction SET metadata = '{\"core.create\":true}', \
               contentSource = '{\"source\":\"web\"}' WHERE phid = 'PHID-XACT-PROJ-name0001'",
        )
        .await;
    assert_page_contains(
        &test_db,
        "/project/view/1/",
        &[r#"<div class="phui-property-list-section-header">Description</div><div class="phui-property-list-text-content"><div class="phabricator-remarkup"><p>Hello <a href="/p/alice/" class="phui-tag-view phui-tag-type-person " data-sigil="hovercard" data-meta="#],
    )
    .await;
    test_db.drop_databases().await;
}

#[tokio::test]
async fn project_members_render_in_both_styles() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_project`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-PROJ-alpha', 60, '{BOB_PHID}', 2, 0), \
             ('PHID-PROJ-alpha', 61, '{ALICE_PHID}', 1, 0); \
             INSERT INTO `{{ns}}_user`.user_profile (userPHID, title, blurb, \
               profileImagePHID, dateCreated, dateModified, icon) VALUES \
             ('{BOB_PHID}', 'Builder <b>', '', NULL, 1, 1, 'engineering')"
        ))
        .await;
    assert_both_styles(
        &test_db,
        "/project/members/1/",
        "Alpha &lt;i&gt; \u{b7} Members and Watchers",
        &[
            r#"<div class="phui-navigation-shell phui-profile-menu phui-basic-nav">"#,
            r#"<div class="people-menu-image-container"><img src="http://phab-rust-1.tail153c3.ts.net/file/data/keybxxxxxxxxxxxxxxxx/PHID-FILE-brief/briefcase.png" class="people-menu-image" /></div>"#,
            r#"<li class="phui-list-item-view phui-list-item-type-link phui-list-item-has-icon phui-list-item-selected"><a href="/project/members/1/" class="phui-list-item-href" data-sigil="">"#,
            r#"<span class="phui-header-header">Members (2)</span>"#,
            "You have disabled mail. When mail is sent to project members, you will not receive a copy.",
            // The viewer first.
            r#"title="alice (Alice Liddell)">alice (Alice Liddell)</a></div><div class="phui-oi-content"><ul class="phui-oi-attributes"><li class="phui-oi-attribute"><span class="visual-only phui-icon-view phui-font-fa fa-user" data-meta="0_0" aria-hidden="true"></span> User</li>"#,
            r#"fa-code" data-meta="0_3" aria-hidden="true"></span> Builder &lt;b&gt;</li>"#,
            r#"<a href="/project/members/1/remove/?phid=PHID-USER-gjsswwcaxvzc2p3qhkkk" class="phui-list-item-href" data-meta="0_4" data-sigil="has-tooltip">"#,
            "This project does not have any watchers.",
            r#"<ul class="phabricator-action-list-view " id="UQ0_0">"#,
            ">Leave Project</a>",
            ">Enable Mail</a>",
            r#"<li id="UQ0_10" class="phabricator-action-view phabricator-action-view-disabled phabricator-action-view-href action-has-icon" style="">"#,
            r#"<a href="/policy/explain/PHID-PROJ-alpha/join/" data-sigil="workflow">All Users</a>"#,
            r#"data-sigil="phui-dropdown-menu" data-meta="0_11">"#,
            r#"<span class="phui-crumb-name"> Members</span>"#,
        ],
    )
    .await;

    // What the page can't draw like PHP goes to PHP.
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_project`.project SET joinPolicy = '{BOB_PHID}' WHERE id = 1"
        ))
        .await;
    let response = get(&test_db, "/project/members/1/", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "join policies Rust can't describe"
    );
    // A project the viewer sees: its name, and "(Project)".
    test_db
        .execute("UPDATE `{ns}_project`.project SET joinPolicy = 'PHID-PROJ-alpha' WHERE id = 1")
        .await;
    assert_page_contains(
        &test_db,
        "/project/members/1/",
        &[r#"<a href="/policy/explain/PHID-PROJ-alpha/join/" data-sigil="workflow">Alpha &lt;i&gt;</a> (Project)"#],
    )
    .await;
    let response = get(&test_db, "/project/members/1/?__quicksand__=1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "Quicksand and Ajax requests");
    test_db.drop_databases().await;
}

/// Asserts that `path` is PHP's page in the Phabricator style, with
/// `expected` in it, and the modern page in the modern style.
async fn assert_both_styles(test_db: &TestDatabase, path: &str, title: &str, expected: &[&str]) {
    let response = get(test_db, path, Some(ALICE)).await;
    let status = response.status();
    let headers = response.headers().clone();
    let page = text(response).await;
    assert_eq!(status, StatusCode::OK, "{path}: {headers:?} {page}");
    assert_eq!(headers["x-phab-style"], "phabricator");
    assert!(
        page.starts_with(&format!(
            "<!DOCTYPE html><html><head><meta charset=\"UTF-8\" /><title>{title}</title>"
        )),
        "{path}: {page}"
    );
    for expected in expected {
        assert!(page.contains(expected), "{path}: {expected}: {page}");
    }
    assert!(!page.contains("site-header"), "{path}");

    let response = get(test_db, path, Some(ALICE_MODERN)).await;
    assert_eq!(response.status(), StatusCode::OK, "{path}");
    assert!(response.headers().get("x-phab-style").is_none());
    assert!(text(response).await.contains("site-header"), "{path}");
}

/// Bob's profile image, alice's address, the projects Alpha (alice is a
/// member; bob too, with a disabled account's handle) and Beta (archived,
/// alice watches it), and the builtin image of their icon.
async fn insert_people_and_projects(test_db: &TestDatabase) {
    let briefcase =
        phab_app_project::typeahead::builtin_file_key("projects/v3/briefcase.png").unwrap();
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user_cache (userPHID, cacheIndex, cacheKey, cacheData, \
               cacheType) VALUES \
             ('{BOB_PHID}', 'y_FPXujT93U3', 'user.profile.image.uri.v1', \
               'WjGBis3NO3aU,{BASE}file/data/bob/profile.png', 'user.profile'); \
             INSERT INTO `{{ns}}_user`.user_email (phid, userPHID, address, isVerified, \
               isPrimary, dateCreated, dateModified) VALUES \
             ('PHID-EADR-alice', '{ALICE_PHID}', 'alice@example.com', 1, 1, 1, 1); \
             INSERT INTO `{{ns}}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
               hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
               projectPathKey, properties, subtype, primarySlug) VALUES \
             (1, 'Alpha <i>', 'PHID-PROJ-alpha', 'x', 1, 1, '0', 'users', 'users', 'users', \
               'project', 'blue', 'k', 0, 0, 0, 'a', 0, 'k001', '{{}}', 'default', 'alpha'), \
             (2, 'Beta', 'PHID-PROJ-beta', 'x', 1, 1, '100', 'users', 'users', 'users', \
               'project', 'red', 'k', 0, 0, 0, 'b', 0, 'k002', '{{}}', 'default', 'beta'); \
             INSERT INTO `{{ns}}_project`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-PROJ-alpha', 60, '{ALICE_PHID}', 1, 0), \
             ('PHID-PROJ-beta', 47, '{ALICE_PHID}', 1, 0); \
             INSERT INTO `{{ns}}_file`.file (id, phid, name, mimeType, byteSize, storageEngine, \
               storageFormat, storageHandle, dateCreated, dateModified, secretKey, metadata, \
               mailKey, viewPolicy, builtinKey) VALUES \
             (1, 'PHID-FILE-brief', 'briefcase.png', 'image/png', 1, 'blob', 'raw', '1', 1, 1, \
               'keybxxxxxxxxxxxxxxxx', '{{\"builtin\":\"{briefcase}\",\"canCDN\":true}}', 'k', \
               'public', '{briefcase}')"
        ))
        .await;
}

/// `wip/people-tail-5`: people searches by creation date, and a post to
/// the advanced search which isn't a form post.
async fn dated_and_non_form_people_searches(test_db: &TestDatabase, token: &str) {
    let search = |usernames: &'static str, created: &'static str| {
        [
            ("__form__", "1"),
            ("query", ""),
            ("usernames", usernames),
            ("nameLike", ""),
            ("isDisabled", "false"),
            ("createdStart", created),
            ("order", "oldest"),
        ]
    };
    // `wip/people-tail-5`: a date (`YYYY-MM-DD` in the viewer's time zone,
    // or an epoch) is a constraint: everybody was created in 1970. Dates
    // `strtotime()` reads otherwise are PHP's.
    let mut form = search("", "2020-01-01").to_vec();
    form.push(("__csrf__", token));
    let response = post(test_db, "/people/", &form, None).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let target = response.headers()["location"].to_str().unwrap().to_owned();
    let dated = target
        .strip_prefix("http://phab-rust-1.tail153c3.ts.net")
        .and_then(|rest| rest.strip_suffix("#R"))
        .expect(&target)
        .to_owned();
    assert_page_contains(
        test_db,
        &dated,
        &[
            r#"<input type="text" name="createdStart" value="2020-01-01""#,
            "No accounts found.",
        ],
    )
    .await;
    let page = text(get(test_db, &dated, Some(ALICE)).await).await;
    assert!(!page.contains(r#"<a href="/p/bob/""#), "{page}");
    let page = text(get(test_db, "/people/?createdEnd=30000001", Some(ALICE)).await).await;
    assert!(page.contains(r#"<a href="/p/bob/""#), "{page}");
    let response = get(test_db, "/people/?createdStart=7%20days%20ago", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "dates Rust doesn't parse like PHP"
    );
    // A post which isn't a form post to the advanced search: PHP saves the
    // query of its fields as a `GET`'s and shows the form; `query` names a
    // saved query (PHP's).
    let before = rows(
        test_db,
        "SELECT CAST(COUNT(*) AS CHAR) AS line FROM `{ns}_search`.search_savedquery",
    )
    .await;
    let response = post(
        test_db,
        "/people/query/advanced/",
        &[
            ("usernames", "alice"),
            ("order", "newest"),
            ("__csrf__", "x"),
        ],
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(
        page.contains(r#"<input type="text" name="usernames" value="alice""#),
        "{page}"
    );
    let after = rows(
        test_db,
        "SELECT CAST(COUNT(*) AS CHAR) AS line FROM `{ns}_search`.search_savedquery",
    )
    .await;
    assert_ne!(before, after);
    // A multipart body (whose fields PHP reads, and Rust doesn't): PHP's,
    // before anything is saved.
    for fields in [
        vec![("usernames", "bob")],
        vec![("__form__", "1"), ("usernames", "bob"), ("__csrf__", token)],
    ] {
        let response = post_as(
            test_db,
            "/people/query/advanced/",
            ALICE,
            ("multipart/form-data; boundary=x", &fields),
            None,
        )
        .await;
        assert_eq!(fallback_reason(&response), "a body Rust doesn't read");
    }
    let unchanged = rows(
        test_db,
        "SELECT CAST(COUNT(*) AS CHAR) AS line FROM `{ns}_search`.search_savedquery",
    )
    .await;
    assert_eq!(after, unchanged);
    let response = post(
        test_db,
        "/people/query/advanced/",
        &[("query", "disabledppl1")],
        None,
    )
    .await;
    assert_eq!(
        fallback_reason(&response),
        "requests which aren't form posts"
    );
}

/// `wip/people-tail-6` review: with custom user fields, whose integer,
/// boolean and date fields add orders of their own, an order outside the
/// builtin ones is PHP's.
async fn custom_field_orders(test_db: &TestDatabase) {
    let fields = [(
        "user.custom-field-definitions",
        serde_json::json!({"mozilla:level": {"name": "Level", "type": "int"}}),
    )];
    for path in [
        "/people/?order=custom:mozilla:level",
        "/people/?order=username",
    ] {
        let response = get_configured(test_db, path, Some(ALICE), &fields).await;
        assert_eq!(
            fallback_reason(&response),
            "orders of custom user fields",
            "{path}"
        );
    }
    for path in [
        "/people/?order=oldest",
        "/people/?order=created",
        "/people/",
    ] {
        let response = get_configured(test_db, path, Some(ALICE), &fields).await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "{path}: {:?}",
            response.headers().get("x-phab-fallback")
        );
    }
}

/// `wip/people-tail-6`: people search fields given as arrays, as alice.
async fn array_people_searches(test_db: &TestDatabase) {
    // A field given as an array: PHP's exception, before anything is
    // saved; with the plain form given last (a string to PHP), arrays of
    // other keys, and `mfa` which is no field of alice's: PHP's.
    let count = "SELECT CAST(COUNT(*) AS CHAR) AS line FROM `{ns}_search`.search_savedquery";
    let before = rows(test_db, count).await;
    for path in [
        "/people/?usernames[]=alice",
        "/people/?nameLike=a&order[]=oldest",
        "/people/?username=x&username[]=alice",
        "/people/?isSystemAgent[]=1",
    ] {
        let response = get(test_db, path, Some(ALICE)).await;
        assert_eq!(
            response.status(),
            StatusCode::INTERNAL_SERVER_ERROR,
            "{path}: {:?}",
            response.headers().get("x-phab-fallback")
        );
        assert_eq!(response.headers()["x-phab-style"], "phabricator", "{path}");
        let page = text(response).await;
        assert!(
            page.contains(
                "Value passed to &quot;phutil_string_cast()&quot; is an array; arrays can not \
                 be sensibly cast to strings."
            ),
            "{path}: {page}"
        );
    }
    assert_eq!(before, rows(test_db, count).await);
    for path in [
        "/people/?usernames[]=alice&usernames=bob",
        "/people/?mfa[]=1",
        "/people/?bogus[]=1",
        "/people/?usernames[0]=alice",
    ] {
        let response = get(test_db, path, Some(ALICE)).await;
        assert_eq!(
            fallback_reason(&response),
            "search parameters Rust doesn't read",
            "{path}"
        );
    }
}

/// `wip/people-tail-6`: the orders of people searches built from the
/// request (an alias, `relevance`, orders the query doesn't have: its
/// first builtin order, newest first) and "Has MFA" (administrators'; no
/// field of other viewers, so no condition).
async fn ordered_and_mfa_people_searches(test_db: &TestDatabase) {
    for (path, selected) in [
        ("/people/?order=username", None),
        ("/people/?order=bogus&nameLike=b", None),
        ("/people/?order=created", Some("newest")),
        ("/people/?order=oldest", Some("oldest")),
        ("/people/?order=relevance", Some("relevance")),
    ] {
        let response = get(test_db, path, Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(response.headers()["x-phab-style"], "phabricator", "{path}");
        let page = text(response).await;
        assert!(page.contains(r#"<a href="/p/bob/""#), "{path}: {page}");
        match selected {
            Some(order) => assert!(
                page.contains(&format!(r#"<option selected="selected" value="{order}">"#)),
                "{path}: {page}"
            ),
            None => {
                for order in ["newest", "oldest", "relevance"] {
                    let option = format!(r#"<option selected="selected" value="{order}">"#);
                    assert!(!page.contains(&option), "{path}");
                }
            }
        }
        // Newest first, but with `oldest`.
        let (bob, alice) = (
            page.find(r#"<a href="/p/bob/""#).unwrap(),
            page.find(r#"<a href="/p/alice/""#).unwrap_or(usize::MAX),
        );
        if path != "/people/?order=bogus&nameLike=b" {
            assert_eq!(bob < alice, selected != Some("oldest"), "{path}");
        }
    }
    array_people_searches(test_db).await;
    // Alice isn't an administrator: `mfa` is no field of hers.
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_user`.user SET isEnrolledInMultiFactor = 1 WHERE phid = '{BOB_PHID}'"
        ))
        .await;
    let page = text(get(test_db, "/people/?mfa=false", Some(ALICE)).await).await;
    assert!(page.contains(r#"<a href="/p/bob/""#), "{page}");
    assert!(!page.contains("Has MFA"), "{page}");
    test_db
        .execute("UPDATE `{ns}_user`.user SET isAdmin = 1 WHERE userName = 'alice'")
        .await;
    record_setup_issues(test_db, "[]", NOW - 10).await;
    for (path, bob) in [("/people/?mfa=true", true), ("/people/?mfa=false", false)] {
        let response = get(test_db, path, Some(ALICE)).await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "{path}: {:?}",
            response.headers().get("x-phab-fallback")
        );
        let page = text(response).await;
        assert_eq!(page.contains(r#"<a href="/p/bob/""#), bob, "{path}: {page}");
        assert_eq!(
            page.contains(r#"<a href="/p/alice/""#),
            !bob,
            "{path}: {page}"
        );
        assert!(page.contains("Has MFA"), "{path}: {page}");
    }
    let response = get(test_db, "/people/?mfa[]=1", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_user`.user SET isAdmin = 0 WHERE userName = 'alice'; \
             UPDATE `{{ns}}_user`.user SET isEnrolledInMultiFactor = 0 WHERE phid = '{BOB_PHID}'"
        ))
        .await;
}

#[tokio::test]
async fn people_searches_post_from_their_forms() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    // The people's advanced search, then its form's post, which saves the
    // query and goes to its results.
    assert_both_styles(
        &test_db,
        "/people/query/advanced/",
        "\u{265f} Query: Advanced Search",
        &[
            r#"<button type="submit" name="__submit__">Search</button>"#,
            r#"<input type="text" name="usernames" value="""#,
        ],
    )
    .await;
    let token = alice_csrf_token(&test_db).await;
    let search = |usernames: &'static str, created: &'static str| {
        [
            ("__form__", "1"),
            ("query", ""),
            ("usernames", usernames),
            ("nameLike", ""),
            ("isDisabled", "false"),
            ("createdStart", created),
            ("order", "oldest"),
        ]
    };
    let mut form = search("alice, bob", "").to_vec();
    form.push(("__csrf__", token.as_str()));
    let response = post(&test_db, "/people/query/advanced/", &form, None).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let target = response.headers()["location"].to_str().unwrap().to_owned();
    let key = target
        .strip_prefix("http://phab-rust-1.tail153c3.ts.net/people/query/")
        .and_then(|rest| rest.strip_suffix("/#R"))
        .expect(&target);
    let saved = rows(
        &test_db,
        &format!(
            "SELECT parameters AS line FROM `{{ns}}_search`.search_savedquery \
             WHERE queryKey = '{key}'"
        ),
    )
    .await;
    assert!(
        saved[0].contains(r#""usernames":["alice","bob"]"#),
        "{saved:?}"
    );
    dated_and_non_form_people_searches(&test_db, &token).await;
    ordered_and_mfa_people_searches(&test_db).await;
    custom_field_orders(&test_db).await;
    // Invalid tokens' exception pages are drawn by Rust.
    let mut form = search("alice", "").to_vec();
    form.push(("__csrf__", "nope"));
    let response = post(&test_db, "/people/query/all/", &form, None).await;
    assert_eq!(response.headers()["x-phab-style"], "phabricator");
    let response = post(&test_db, "/people/", &[("usernames", "alice")], None).await;
    assert_eq!(
        fallback_reason(&response),
        "requests which aren't form posts"
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn the_people_and_project_lists_render_in_both_styles() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    for (path, title) in [
        ("/people/", "\u{265f} Query: Active"),
        ("/people/query/active/", "\u{265f} Query: Active"),
        ("/people/query/all/", "\u{265f} Query: All"),
    ] {
        let mut expected = vec![
            r#"<a href="/p/alice/"><div class="phui-oi-image" style="background-image: url(http://phab-rust-1.tail153c3.ts.net/file/data/alice/profile.png)"></div></a>"#,
            r#"<a href="/p/bob/" class="phui-oi-link" title="bob (Bob Builder)">bob (Bob Builder)</a>"#,
            r#"<li class="phui-oi-attribute">Jan 1 1970, 12:00 AM</li>"#,
            r#"<span class="phui-oi-attribute-spacer">·</span>Verified</li>"#,
            r#"<span class="phui-oi-attribute-spacer">·</span>Unverified</li>"#,
        ];
        if path != "/people/query/all/" {
            expected
                .push(r#"<option selected="selected" value="false">Hide Disabled Users</option>"#);
        }
        assert_both_styles(&test_db, path, title, &expected).await;
    }
    for (path, title) in [
        ("/project/", "Query: Joined"),
        ("/project/query/watching/", "Query: Watching"),
        ("/project/query/all/", "Query: All"),
    ] {
        let mut expected = vec![
            r#"<a href="/project/edit/form/default/" class="phui-crumbs-action" data-sigil="">"#,
            r#"<input id="UQ0_13" type="checkbox" name="icons[]" value="project" />"#,
            r#"<span class="phui-tag-view phui-tag-type-shade phui-tag-red phui-tag-shade "><span class="phui-tag-core ">Red</span></span>"#,
        ];
        match path {
            "/project/" => expected.extend([
                r#"<a href="/project/view/1/" class="phui-oi-link" title="Alpha &lt;i&gt;">Alpha &lt;i&gt;</a>"#,
                r#"<span class="phui-oi-icon-label">Member</span>"#,
            ]),
            "/project/query/watching/" => expected.push("No projects found."),
            _ => expected.extend([
                r#"<span class="phui-oi-icon-label">Archived</span>"#,
                r#"<span class="phui-oi-icon-label">Watching</span>"#,
                "phui-oi-disabled",
            ]),
        }
        assert_both_styles(&test_db, path, title, &expected).await;
    }
    // The advanced search: the form alone, of the empty query PHP saves.
    test_db
        .execute(
            "DELETE FROM `{ns}_search`.search_savedquery \
             WHERE engineClassName = 'PhabricatorProjectSearchEngine'",
        )
        .await;
    assert_both_styles(
        &test_db,
        "/project/query/advanced/",
        "Query: Advanced Search",
        &[
            r#"<button type="submit" name="__submit__">Search</button>"#,
            r#"type="checkbox" name="icons[]" value="project" />"#,
        ],
    )
    .await;
    let response = get(&test_db, "/project/query/advanced/", Some(ALICE)).await;
    assert!(!text(response).await.contains("Save Query"));
    let saved = rows(
        &test_db,
        "SELECT queryKey AS line FROM `{ns}_search`.search_savedquery \
         WHERE engineClassName = 'PhabricatorProjectSearchEngine'",
    )
    .await;
    assert_eq!(saved.len(), 1, "{saved:?}");
    // The forms of builtin queries show their query, without saving it.
    let response = get(&test_db, "/project/query/advanced/?query=all", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);

    // What the list can't draw like PHP goes to PHP.
    test_db
        .execute("DELETE FROM `{ns}_user`.user_cache WHERE cacheData LIKE '%bob%'")
        .await;
    let response = get(&test_db, "/people/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "profile images PHP must cache");
    bob_avatar_is_cached(&test_db).await;
    // The approval queue is an administrator's query: for others, a key
    // which names no query (PHP's 404).
    let response = get(&test_db, "/people/query/approval/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    // The default query with parameters is Rust's (`wip/ranking-leftovers`).
    let response = get(&test_db, "/project/?status=all", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    test_db
        .execute(
            "INSERT INTO `{ns}_search`.search_editengineconfiguration (id, phid, engineKey, \
               builtinKey, name, viewPolicy, properties, isDisabled, isDefault, dateCreated, \
               dateModified, isEdit, createOrder, editOrder, subtype) VALUES \
             (1, 'PHID-FORM-1', 'projects.project', 'default', 'Create Team', 'users', '{}', \
               0, 1, 1, 1, 0, 0, 0, 'default')",
        )
        .await;
    let response = get(&test_db, "/project/query/all/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "configured project forms");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn rust_pages_carry_the_fabrique_brand_in_both_styles() {
    let Some(test_db) = setup().await else {
        return;
    };
    let logo = phab_web::assets::uri(phab_web::assets::BRAND);
    // PHP's markup for a custom logo, with Fabrique's, from the file
    // domain.
    let response = get(&test_db, "/differential/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    let brand = format!(
        "<a class=\"phabricator-main-menu-brand\" href=\"/\">\
         <span class=\"aural-only\">Home</span>\
         <span class=\"phabricator-main-menu-eye\" style=\"background-size: 40px auto; \
         background-image: url({}{logo});\" title=\"Fabrique\"></span>\
         <span class=\"phabricator-wordmark\">Fabrique</span></a>",
        BASE.trim_end_matches('/')
    );
    assert!(page.contains(&brand), "{page}");
    assert!(!page.contains(">Phabricator</span>"), "{page}");

    let response = get(&test_db, "/differential/", Some(ALICE_MODERN)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(
        page.contains(&format!(
            "<a class=\"site-home\" href=\"/\"><img class=\"site-logo\" src=\"{logo}\" \
             width=\"28\" height=\"28\" alt=\"Fabrique\" title=\"Fabrique\">\
             <span aria-hidden=\"true\">Fabrique</span></a>"
        )),
        "{page}"
    );

    // The logo itself, under its content hash.
    let response = get(&test_db, &logo, None).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "image/svg+xml");
    assert!(text(response).await.contains("<title>Fabrique</title>"));
    test_db.drop_databases().await;
}

/// Revision stories of D1: bob's comment, which mentions alice, and his
/// new diff, with D1 tagged with Alpha.
async fn insert_revision_stories(test_db: &TestDatabase) {
    let story = |id: u64, offset: u64, transactions: &[&str]| {
        let key = ((NOW as u64 - offset) << 32) + id;
        let phids: serde_json::Map<String, serde_json::Value> = transactions
            .iter()
            .map(|phid| ((*phid).to_owned(), serde_json::json!(phid)))
            .collect();
        let data = serde_json::json!({"objectPHID": "PHID-DREV-one", "transactionPHIDs": phids});
        format!(
            "INSERT INTO `{{ns}}_feed`.feed_storydata (id, phid, chronologicalKey, storyType, \
               storyData, authorPHID, dateCreated, dateModified) VALUES \
             ({id}, 'PHID-STRY-{id}', {key}, 'PhabricatorApplicationTransactionFeedStory', \
               '{data}', '{BOB_PHID}', 1, 1); \
             INSERT INTO `{{ns}}_feed`.feed_storyreference (objectPHID, chronologicalKey) \
             VALUES ('PHID-DREV-one', {key}), ('PHID-PROJ-alpha', {key});"
        )
    };
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_transaction (phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, \
               oldValue, newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             ('PHID-XACT-DREV-comment01', '{BOB_PHID}', 'PHID-DREV-one', 'public', \
               '{BOB_PHID}', 'PHID-XCMT-comment01', 1, 'core:comment', 'null', 'null', '{{}}', \
               '{{}}', 1, 1), \
             ('PHID-XACT-DREV-update001', '{BOB_PHID}', 'PHID-DREV-one', 'public', \
               '{BOB_PHID}', NULL, 0, 'differential:update', 'null', '\"PHID-DIFF-1\"', \
               '{{}}', '{{}}', 1, 1); \
             INSERT INTO `{{ns}}_differential`.differential_transaction_comment (phid, \
               transactionPHID, authorPHID, viewPolicy, editPolicy, commentVersion, content, \
               contentSource, isDeleted, dateCreated, dateModified, revisionPHID, changesetID, \
               isNewFile, lineNumber, lineLength, fixedState, hasReplies, replyToCommentPHID, \
               attributes) VALUES \
             ('PHID-XCMT-comment01', 'PHID-XACT-DREV-comment01', '{BOB_PHID}', 'public', \
               '{BOB_PHID}', 1, 'Thanks @alice for this, see `x <y>`.\n\nA second paragraph.', '{{}}', \
               0, 1, 1, 'PHID-DREV-one', NULL, 0, 0, 0, NULL, 0, NULL, '{{}}'); \
             INSERT INTO `{{ns}}_differential`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-DREV-one', 41, 'PHID-PROJ-alpha', 1, 0); \
             {} {}",
            story(2, 7_200, &["PHID-XACT-DREV-update001"]),
            story(3, 3_600, &["PHID-XACT-DREV-comment01"]),
        ))
        .await;
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the feed, its pager and cursors, a story and the profiles"
)]
async fn the_feed_renders_in_both_styles() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    insert_revision_stories(&test_db).await;
    assert_both_styles(
        &test_db,
        "/feed/",
        "Query: All Stories",
        &[
            // The mention renders first, as PHP renders the comments as it
            // loads the stories.
            r#"<p>Thanks <a href="/p/alice/" class="phui-tag-view phui-tag-type-person " data-sigil="hovercard" data-meta="0_0"><span class="phui-tag-core phui-tag-color-person">@alice</span></a> for this, see <tt class="remarkup-monospaced">x &lt;y&gt;</tt>.</p>"#,
            // `DifferentialTransaction` renders the author and the revision
            // before it hands the title to the comment's type.
            r#"<a href="/p/bob/" class="phui-handle phui-link-person" data-sigil="hovercard" data-meta="0_3">bob</a> added a comment to <a href="/D1" class="phui-handle" data-sigil="hovercard" data-meta="0_4">D1: One &lt;b&gt;</a>.</div><div class="phui-feed-story-body phabricator-remarkup"><p>Thanks"#,
            r#"fa-cog" data-meta="0_6" aria-hidden="true"></span><a href="/feed/7301428941317734403/">Tue, Nov 14, 9:13 PM</a> · <a href="/tag/alpha/" class="phui-handle">Alpha &lt;i&gt;</a></div>"#,
            r#"data-meta="0_9">bob</a> updated the diff for <a href="/D1" class="phui-handle" data-sigil="hovercard" data-meta="0_10">D1: One &lt;b&gt;</a>.</div><div class="phui-feed-story-foot">"#,
            r#"<div class="phabricator-feed-frame"><div class="phui-box phui-box-border phui-object-box mlt mll mlr ">"#,
            r#"<label class="aphront-form-label" for="UQ0_7">Occurs After</label>"#,
            r#"<input autocomplete="off" name="rangeStart_d" value="2023-11-14" type="text" class="aphront-form-date-input" data-sigil="date-input"></input>"#,
            r#"<span class="phui-list-item-name">Transaction Logs</span>"#,
        ],
    )
    .await;
    // The next page: PHP loads the cursor's story first, which renders the
    // mention of its comment, though the page doesn't show it.
    let key = ((NOW as u64 - 3_600) << 32) + 3;
    let response = get(&test_db, &format!("/feed/?after={key}"), Some(ALICE)).await;
    let status = response.status();
    let page = text(response).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(!page.contains("added a comment to"), "{page}");
    assert!(page.contains("updated the diff for"), "{page}");
    assert!(
        page.contains(&format!(
            "&quot;data&quot;:[{{&quot;hovercardSpec&quot;:{{&quot;objectPHID&quot;:&quot;{ALICE_PHID}&quot;}}}}"
        )),
        "{page}"
    );
    // `wip/feed-tail-4`: a cursor whose story the viewer can't load (its
    // object is gone) is PHP's invalid cursor, as a cursor naming no story.
    let gone = ((NOW as u64 - 3_600) << 32) + 9;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_feed`.feed_storydata (phid, chronologicalKey, storyType, \
               storyData, authorPHID, dateCreated, dateModified) VALUES ('PHID-STRY-gone', \
               {gone}, 'PhabricatorApplicationTransactionFeedStory', \
               '{{\"objectPHID\":\"PHID-DREV-gone\",\"transactionPHIDs\":[]}}', \
               'PHID-USER-bob', 1, 1)"
        ))
        .await;
    let response = get(&test_db, &format!("/feed/?after={gone}"), Some(ALICE)).await;
    let status = response.status();
    let page = text(response).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains(&format!(
            "Cursor &quot;{gone}&quot; does not identify a valid object in query \
             &quot;PhabricatorFeedQuery&quot;."
        )),
        "{page}"
    );
    test_db
        .execute("DELETE FROM `{ns}_feed`.feed_storydata WHERE phid = 'PHID-STRY-gone'")
        .await;
    // The same for a story about a revision which exists but alice can't
    // see.
    let secret = ((NOW as u64 - 3_600) << 32) + 10;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, properties, activeDiffPHID) VALUES \
             (90, 'Secret', 'PHID-DREV-secret', 'needs-review', '', '', '{BOB_PHID}', 1, 1, \
               '{{}}', 'k', 'no-one', 'no-one', '{{}}', ''); \
             INSERT INTO `{{ns}}_differential`.differential_transaction (phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, \
               transactionType, oldValue, newValue, contentSource, metadata, dateCreated, \
               dateModified) VALUES ('PHID-XACT-DREV-secret', '{BOB_PHID}', 'PHID-DREV-secret', \
               'public', '{BOB_PHID}', NULL, 0, 'differential.revision.accept', 'null', 'true', \
               '{{}}', '{{}}', 1, 1); \
             INSERT INTO `{{ns}}_feed`.feed_storydata (phid, chronologicalKey, storyType, \
               storyData, authorPHID, dateCreated, dateModified) VALUES ('PHID-STRY-secret', \
               {secret}, 'PhabricatorApplicationTransactionFeedStory', \
               '{{\"objectPHID\":\"PHID-DREV-secret\",\"transactionPHIDs\":[\"PHID-XACT-DREV-secret\"]}}', \
               '{BOB_PHID}', 1, 1)"
        ))
        .await;
    let response = get(&test_db, &format!("/feed/?after={secret}"), Some(ALICE)).await;
    let status = response.status();
    let page = text(response).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains(&format!(
            "Cursor &quot;{secret}&quot; does not identify a valid object in query \
             &quot;PhabricatorFeedQuery&quot;."
        )),
        "{page}"
    );
    test_db
        .execute("DELETE FROM `{ns}_feed`.feed_storydata WHERE phid = 'PHID-STRY-secret'")
        .await;
    // A story alone, titled "Story", without the application's menu.
    assert_page_contains(
        &test_db,
        "/feed/7301428941317734403/",
        &[
            "<title>Story</title>",
            r#"<div class="phui-crumbs-view"><a href="/feed/" class="phui-crumb-view phui-crumb-has-icon">"#,
            r#"<span class="phui-crumb-name"> Story</span>"#,
            r#"added a comment to <a href="/D1" class="phui-handle" data-sigil="hovercard" data-meta="0_4">D1: One &lt;b&gt;</a>."#,
        ],
    )
    .await;
    let page = text(get(&test_db, "/feed/7301428941317734403/", Some(ALICE)).await).await;
    assert!(!page.contains("updated the diff for"), "{page}");
    assert!(!page.contains("Page Menu"), "{page}");
    let response = get(&test_db, "/feed/7301428941317734403/?text=1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "query parameters");
    // The project's profile shows the same stories.
    let response = get(&test_db, "/project/profile/1/", Some(ALICE)).await;
    let status = response.status();
    let page = text(response).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("updated the diff for"), "{page}");

    // Code blocks are Pygments' in PHP.
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_transaction_comment \
             SET content = '```lang=rust\nfn main() {}\n```'",
        )
        .await;
    let response = get(&test_db, "/feed/", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "remarkup Rust can't render like PHP"
    );
    // A story whose title Rust doesn't render like PHP.
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_transaction_comment \
             SET content = 'Plain words.'; \
             UPDATE `{ns}_differential`.differential_transaction \
             SET transactionType = 'differential.revision.repository' \
             WHERE phid = 'PHID-XACT-DREV-update001'",
        )
        .await;
    let response = get(&test_db, "/project/profile/1/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "feed stories Rust can't render");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn feed_stories_show_the_version_of_edited_comments_php_cached() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    insert_revision_stories(&test_db).await;
    // Bob edits his comment (version 2, at 100).
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_transaction_comment (phid, \
               transactionPHID, authorPHID, viewPolicy, editPolicy, commentVersion, content, \
               contentSource, isDeleted, dateCreated, dateModified, revisionPHID, changesetID, \
               isNewFile, lineNumber, lineLength, fixedState, hasReplies, replyToCommentPHID, \
               attributes) VALUES \
             ('PHID-XCMT-comment01v2', 'PHID-XACT-DREV-comment01', '{BOB_PHID}', 'public', \
               '{BOB_PHID}', 2, 'Edited for @bob.', '{{}}', 0, 100, 100, 'PHID-DREV-one', NULL, \
               0, 0, 0, NULL, 0, NULL, '{{}}'); \
             UPDATE `{{ns}}_differential`.differential_transaction \
             SET commentPHID = 'PHID-XCMT-comment01v2', commentVersion = 2 \
             WHERE phid = 'PHID-XACT-DREV-comment01'"
        ))
        .await;
    let key = ((NOW as u64 - 3_600) << 32) + 3;
    let database = test_db.database();
    let id: u32 = phab_db::sqlx::query_scalar(&format!(
        "SELECT id FROM {} WHERE phid = 'PHID-XACT-DREV-comment01'",
        database.table("differential", "differential_transaction")
    ))
    .fetch_one(database.pool())
    .await
    .unwrap();
    let cache = |created: i64| {
        format!(
            "DELETE FROM `{{ns}}_cache`.cache_markupcache; \
             INSERT INTO `{{ns}}_cache`.cache_markupcache (cacheKey, cacheData, metadata, \
               dateCreated, dateModified) VALUES \
             ('feed:{key}:comment/{id}@22@digest', 'a:0:{{}}', '{{}}', {created}, {created})"
        )
    };
    let original = r#"<p>Thanks <a href="/p/alice/""#;
    let edited = r#"<p>Edited for <a href="/p/bob/""#;
    // Without a cache entry, PHP renders the current version.
    let page = text(get(&test_db, "/feed/", Some(ALICE)).await).await;
    assert!(page.contains(edited) && !page.contains(original), "{page}");
    // PHP cached the story before the edit: it shows the first version,
    // on every page showing the story.
    test_db.execute(&cache(50)).await;
    for path in ["/feed/", "/project/profile/1/", &format!("/feed/{key}/")] {
        let page = text(get(&test_db, path, Some(ALICE)).await).await;
        assert!(
            page.contains(original) && !page.contains(edited),
            "{path}: {page}"
        );
    }
    // After it: the edited version.
    test_db.execute(&cache(150)).await;
    let page = text(get(&test_db, "/feed/", Some(ALICE)).await).await;
    assert!(page.contains(edited) && !page.contains(original), "{page}");
    // In the second of the edit, it could be either.
    test_db.execute(&cache(100)).await;
    let response = get(&test_db, "/feed/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "feed stories Rust can't load");
    // A removed comment has no body, whatever PHP cached.
    test_db
        .execute(&format!(
            "{}; UPDATE `{{ns}}_differential`.differential_transaction_comment \
             SET content = '', isDeleted = 1 WHERE phid = 'PHID-XCMT-comment01v2'",
            cache(50)
        ))
        .await;
    let page = text(get(&test_db, "/feed/", Some(ALICE)).await).await;
    assert!(page.contains("added a comment to"), "{page}");
    assert!(
        !page.contains(original) && !page.contains("Edited for"),
        "{page}"
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn profile_commits_and_manage_pages_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    // Bob's commits: none.
    assert_page_contains(
        &test_db,
        "/people/commits/5/",
        &[
            "<title>\u{265f} Recent Commits \u{b7} bob</title>",
            r#"<a href="/people/commits/5/" class="phui-list-item-href" data-sigil="">"#,
            r#"<span class="phui-crumb-name"> Recent Commits</span>"#,
            r#"<div class="phui-two-column-content phui-two-column-footer"><table class="diffusion-commit-graph-table"></table></div>"#,
        ],
    )
    .await;
    // Bob's "Manage" page, as alice sees it.
    assert_page_contains(
        &test_db,
        "/people/manage/5/",
        &[
            "<title>\u{265f} Manage User \u{b7} bob</title>",
            r##"<a class="button button-grey has-icon has-text phui-button-default phui-mobile-menu msl phui-header-action-link" href="#" role="button" data-sigil="phui-dropdown-menu""##,
            r#"<li id="UQ0_3" class="phabricator-action-view phabricator-action-view-disabled phabricator-action-view-href action-has-icon" style=""><a href="/people/editprofile/5/" class="phabricator-action-view-item" data-sigil="workflow">"#,
            r#"<a href="/people/disable/5/" class="phabricator-action-view-item" data-sigil="workflow">"#,
            r#"<a href="/flag/edit/PHID-USER-gjsswwcaxvzc2p3qhkkk/" class="phabricator-action-view-item" data-sigil="workflow">"#,
            r#"<div class="phui-curtain-panel-header">Referenced Files</div>"#,
            r#"<span class="phui-header-header">Details</span>"#,
            r#"<dt class="phui-property-list-key">User Since </dt>"#,
            r#"<div class="phui-timeline-event-view phui-timeline-spacer"></div><div class="phui-timeline-event-view the-worlds-end"></div>"#,
        ],
    )
    .await;
    // Alice's profile form, then bob's, which she can't edit.
    assert_page_contains(
        &test_db,
        "/people/editprofile/4/",
        &[
            "<title>\u{265f} Edit Profile</title>",
            r#"name="user:realname" value="Alice Liddell" id="UQ0_0" />"#,
            "Edit Profile: alice (Alice Liddell)",
            r#"<span class="phui-header-header">Profile</span>"#,
            r#"<a class="button button-grey has-text icon-last phui-button-default " href="/people/manage/4/" role="button">"#,
        ],
    )
    .await;
    // PHP's policy exception, a page of its own.
    let page = text(get(&test_db, "/people/editprofile/5/", Some(ALICE)).await).await;
    assert!(
        page.contains("Only you can edit your information."),
        "{page}"
    );
    assert!(!page.contains("user:realname"), "{page}");
    // A project's subprojects and milestones: none yet.
    assert_page_contains(
        &test_db,
        "/project/subprojects/1/",
        &[
            "<title>Alpha &lt;i&gt; \u{b7} Subprojects</title>",
            r#"<span class="phui-header-header"><span class="visual-only phui-icon-view phui-font-fa fa-sitemap phui-header-icon""#,
            r#"<a href="/project/warning/1/" class="phabricator-action-view-item" data-sigil="workflow">"#,
            r#"<div class="phui-curtain-panel-header">Milestones</div><div class="phui-curtain-panel-body">Milestones can be created for this project.</div>"#,
            r#"<span class="phui-header-header">Alpha &lt;i&gt; Subprojects</span>"#,
            r#"<div class="phui-info-view-body">This project has no milestones.</div>"#,
        ],
    )
    .await;
    // Users with transactions: a rename and a profile edit, grouped
    // (same author and source, within two minutes), with PHP's titles.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user_transaction (phid, authorPHID, objectPHID, \
               viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, oldValue, \
               newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             ('PHID-XACT-USER-rename01', '{ALICE_PHID}', '{BOB_PHID}', 'public', \
               '{ALICE_PHID}', NULL, 0, 'user.rename', '\"bobby<\"', '\"bob\"', \
               '{{\"source\":\"web\",\"params\":[]}}', '{{}}', 1, 1), \
             ('PHID-XACT-USER-title001', '{ALICE_PHID}', '{BOB_PHID}', 'public', \
               '{ALICE_PHID}', NULL, 0, 'core:customfield', '\"\"', '\"Builder\"', \
               '{{\"source\":\"web\",\"params\":[]}}', \
               '{{\"customfield:key\":\"user:title\"}}', 2, 2)"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/people/manage/5/",
        &[
            r#"<span class="phui-timeline-icon-fill"><span class="visual-only phui-icon-view phui-font-fa fa-pencil phui-timeline-icon" data-meta="0_3" aria-hidden="true"></span></span><a href="/p/alice/" class="phui-handle phui-link-person" data-sigil="hovercard" data-meta="0_0">alice</a> renamed this user from <span class="phui-timeline-value">bobby&lt;</span> to <span class="phui-timeline-value">bob</span>.<span class="phui-timeline-extra">"#,
            r#"<a href="/p/alice/" class="phui-handle phui-link-person" data-sigil="hovercard" data-meta="0_1">alice</a> updated this object.</div>"#,
            r#"<div class="phui-timeline-event-view phui-timeline-spacer"></div><div class="phui-timeline-event-view the-worlds-end"></div>"#,
        ],
    )
    .await;
    // Transactions not ported (a configured custom field) are PHP's.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user_transaction (phid, authorPHID, objectPHID, \
               viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, oldValue, \
               newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             ('PHID-XACT-USER-custom01', '{ALICE_PHID}', '{BOB_PHID}', 'public', \
               '{ALICE_PHID}', NULL, 0, 'core:customfield', 'null', '\"x\"', \
               '{{\"source\":\"web\",\"params\":[]}}', \
               '{{\"customfield:key\":\"std:user:mozilla\"}}', 3, 3)"
        ))
        .await;
    let response = get(&test_db, "/people/manage/5/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "a user transaction not ported");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn user_profiles_render_in_both_styles() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    insert_revision_stories(&test_db).await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_feed`.feed_storyreference (objectPHID, chronologicalKey) \
             SELECT '{BOB_PHID}', chronologicalKey FROM `{{ns}}_feed`.feed_storydata; \
             INSERT INTO `{{ns}}_user`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('{BOB_PHID}', 14, 'PHID-PROJ-alpha', 1, 0)"
        ))
        .await;
    assert_both_styles(
        &test_db,
        "/p/bob/",
        "\u{265f} bob",
        &[
            r#"<div class="people-menu-image-container"><img src="http://phab-rust-1.tail153c3.ts.net/file/data/bob/profile.png" class="people-menu-image" /></div>"#,
            r#"<a href="/people/revisions/5/" class="phui-list-item-href" data-sigil="">"#,
            r#"<div class="phui-header-shell phui-profile-header phui-header-tall people-profile-header"><h1 class="phui-header-view"><div class="phui-header-row"><div class="phui-header-col1"><span class="phui-header-image" style="background-image: url(http://phab-rust-1.tail153c3.ts.net/file/data/bob/profile.png)"></span></div><div class="phui-header-col2"><span class="phui-header-header">bob (Bob Builder)</span>"#,
            r#"<dt class="phui-property-list-key">User Since </dt><dd class="phui-property-list-value">Jan 1 1970, 12:00 AM (2810 w, 5 d) </dd>"#,
            r#"<a href="/differential/?responsiblePHIDs%5B0%5D=PHID-USER-gjsswwcaxvzc2p3qhkkk&statuses%5B0%5D=open()&order=newest&bucket=action">1</a>"#,
            "added a comment to",
            r#"href="/feed/?userPHIDs=PHID-USER-gjsswwcaxvzc2p3qhkkk" role="button">"#,
            r#"<a href="/project/view/1/" class="phui-oi-link" title="Alpha &lt;i&gt;">Alpha &lt;i&gt;</a>"#,
            r#"<a href="/p/bob/" class="phui-crumb-view phabricator-last-crumb">"#,
        ],
    )
    .await;
    // Alice may edit her picture. Without Calendar (a prototype), there is
    // no availability and no calendar.
    let response = get(&test_db, "/p/alice/", Some(ALICE)).await;
    let status = response.status();
    let page = text(response).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(!page.contains("Availability"), "{page}");
    assert!(!page.contains("calendar-profile-box"), "{page}");
    assert!(
        page.contains(
            r#"<a href="/people/picture/4/" class="phui-header-image-href"><span class="phui-header-image" style="background-image: url(http://phab-rust-1.tail153c3.ts.net/file/data/alice/profile.png)"></span><span class="phui-header-image-edit">Edit</span></a>"#
        ),
        "{page}"
    );
    assert!(
        page.contains("To begin on such a grand journey, requires but just a single step."),
        "{page}"
    );

    // Administrators get their header tag, after the status.
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_user`.user SET isAdmin = 1 \
             WHERE phid = '{BOB_PHID}'"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/p/bob/",
        &[
            r#"<span class="phui-tag-view phui-tag-type-shade phui-tag-blue phui-tag-shade "><span class="phui-tag-core ">Administrator</span></span></div>"#,
            r#"<dt class="phui-property-list-key">Roles </dt><dd class="phui-property-list-value">Administrator </dd>"#,
        ],
    )
    .await;
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_user`.user SET isAdmin = 0, isSystemAgent = 1 \
             WHERE phid = '{BOB_PHID}'"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/p/bob/",
        &[
            r#"<span class="phui-tag-view phui-tag-type-shade phui-tag-orange phui-tag-shade "><span class="phui-tag-core ">Bot</span></span>"#,
        ],
    )
    .await;
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_user`.user SET isSystemAgent = 0 WHERE phid = '{BOB_PHID}'"
        ))
        .await;

    // The blurb, after the properties.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user_profile (userPHID, title, blurb, \
               profileImagePHID, dateCreated, dateModified, icon) VALUES \
             ('{BOB_PHID}', '', 'About me', NULL, 1, 1, 'person')"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/p/bob/",
        &[
            r#"</dl></div></div><div class="phui-property-list-text-content"><div class="phabricator-remarkup"><p>About me</p></div></div></div>"#,
        ],
    )
    .await;

    // What the page can't draw like PHP goes to PHP.
    let response = get(&test_db, "/p/nobody/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "a user who doesn't exist");
    let response = get(&test_db, "/p/alice/?__x=1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "a query string");
    test_db.drop_databases().await;
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the home page in each style, then the menu's Home item"
)]
async fn the_home_page_renders_in_both_styles() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    insert_revision_stories(&test_db).await;
    assert_both_styles(
        &test_db,
        "/",
        "Home",
        &[
            r#"<body class="device-desktop phui-theme-blindigo phabricator-home">"#,
            r#"<div class="phabricator-nav has-local-nav" id="UQ0_"#,
            r#"<li class="phui-list-item-view phui-list-item-type-link phui-list-item-has-icon phui-list-item-selected"><a href="/home/menu/view/home.dashboard/" class="phui-list-item-href" data-sigil="">"#,
            r#"<div class="phui-box dashboard-view"><div class="aphront-multi-column-view" data-sigil="aphront-multi-column-view"><div class="aphront-multi-column-outer aphront-multi-column-fluid"><div class="aphront-multi-column-inner grouped aphront-multi-column-2-up"><div class="aphront-multi-column-column-outer thirds"><div class="aphront-multi-column-column mlr"><div class="homepage-panel"><div class="phui-box phui-box-border phui-object-box mlt mll mlr dashboard-box" id="UQ0_0" data-meta="0_"#,
            r#"data-sigil="dashboard-panel"><div class="phui-header-shell "><h1 class="phui-header-view"><div class="phui-header-row"><div class="phui-header-col2"><span class="phui-header-header">Active Revisions</span>"#,
            r#"href="/differential/query/active/" role="button">"#,
            r#"<h1 class="phui-oi-list-header">"#,
            r#"<a href="/D1" class="phui-oi-link" title="One &lt;b&gt;">One &lt;b&gt;</a>"#,
            r#"<span class="phui-header-header">Recent Activity</span>"#,
            "updated the diff for",
            r#"<div id="phabricator-global-drag-and-drop-upload-instructions" class="phabricator-global-upload-instructions" style="display: none;">"#,
            "global-drag-and-drop",
        ],
    )
    .await;
    // `/home/` shows the content to mobile users.
    let response = get(&test_db, "/home/", Some(ALICE)).await;
    let status = response.status();
    let page = text(response).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains(r#"<body class="device-desktop phui-theme-blindigo">"#),
        "{page}"
    );
    // The "Home" item's own page draws the same content, its item
    // selected, without the home page's class.
    let response = get(&test_db, "/home/menu/view/home.dashboard/", Some(ALICE)).await;
    let status = response.status();
    let page = text(response).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    for expected in [
        r#"<body class="device-desktop phui-theme-blindigo">"#,
        r#"phui-list-item-selected"><a href="/home/menu/view/home.dashboard/""#,
        r#"<span class="phui-header-header">Recent Activity</span>"#,
    ] {
        assert!(page.contains(expected), "{expected}: {page}");
    }
    let response = get(&test_db, "/?x=1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "a query string");

    // A dashboard item links to its page, with a pencil to the dashboard;
    // a favorite dashboard to its item's page.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_dashboard`.dashboard (id, phid, name, layoutConfig, viewPolicy, \
               editPolicy, dateCreated, dateModified, status, authorPHID, icon) VALUES \
             (2, 'PHID-DSHB-notes', 'Notes', '{{}}', 'users', 'users', 1, 1, 'active', \
               '{ALICE_PHID}', 'fa-book'), \
             (3, 'PHID-DSHB-old', 'Old', '{{}}', 'users', 'users', 1, 1, 'archived', \
               '{ALICE_PHID}', 'fa-book'); \
             INSERT INTO `{{ns}}_search`.search_profilepanelconfiguration (id, phid, \
               profilePHID, menuItemKey, builtinKey, menuItemOrder, visibility, \
               menuItemProperties, dateCreated, dateModified, customPHID) VALUES \
             (22, 'PHID-PANL-22', 'PHID-APPS-PhabricatorHomeApplication', 'dashboard', NULL, \
               NULL, 'visible', '{{\"dashboardPHID\":\"PHID-DSHB-notes\",\"name\":\"\"}}', \
               1, 1, NULL), \
             (24, 'PHID-PANL-24', 'PHID-APPS-PhabricatorFavoritesApplication', 'dashboard', \
               NULL, NULL, 'visible', '{{\"dashboardPHID\":\"PHID-DSHB-old\"}}', 1, 1, \
               '{ALICE_PHID}')"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/",
        &[
            concat!(
                r#"<li class="phui-list-item-view phui-list-item-type-link phui-list-item-has-icon phui-list-item-has-action-icon "><a href="/home/menu/view/22/" class="phui-list-item-href" data-sigil="">"#,
                r#"<span class="visual-only phui-icon-view phui-font-fa fa-book phui-list-item-icon" data-meta="0_"#,
            ),
            concat!(
                r#"<span class="phui-list-item-name">Notes</span></a><a href="/dashboard/view/2/" class="phui-list-item-action-href">"#,
                r#"<span class="visual-only phui-icon-view phui-font-fa fa-pencil phui-list-item-action-icon" data-meta="0_"#,
            ),
            r"\u003ca href=\&quot;\/favorites\/menu\/view\/24\/\&quot; class=\&quot;phabricator-action-view-item\&quot;\u003e\u003cspan class=\&quot;visual-only phui-icon-view phui-font-fa fa-ban phabricator-action-view-icon\&quot;",
            r"\u003c\/span\u003eArchived Dashboard\u003c\/a\u003e",
        ],
    )
    .await;
    // Pinned by alice as her default item, the dashboard is her home
    // page: at `/` with the `phabricator-home` class, at `/home/` without.
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_search`.search_profilepanelconfiguration SET visibility = 'default', \
             customPHID = '{ALICE_PHID}', menuItemOrder = 1 WHERE id = 22"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/",
        &[
            r#"<body class="device-desktop phui-theme-blindigo phabricator-home">"#,
            "<title>Notes</title>",
            r#"<li class="phui-list-item-view phui-list-item-type-link phui-list-item-has-icon phui-list-item-has-action-icon phui-list-item-selected"><a href="/home/menu/view/22/""#,
        ],
    )
    .await;
    let home = text(get(&test_db, "/home/", Some(ALICE)).await).await;
    assert!(
        home.contains(r#"<body class="device-desktop phui-theme-blindigo">"#)
            && home.contains("<title>Notes</title>"),
        "{home}"
    );
    test_db.drop_databases().await;
}

/// Checks that `path` renders in the Phabricator style for alice, with
/// `expected`.
async fn assert_page_contains(test_db: &TestDatabase, path: &str, expected: &[&str]) {
    let response = get(test_db, path, Some(ALICE)).await;
    let status = response.status();
    let headers = response.headers().clone();
    let page = text(response).await;
    assert_eq!(status, StatusCode::OK, "{path}: {headers:?} {page}");
    assert_eq!(headers["x-phab-style"], "phabricator");
    for expected in expected {
        assert!(page.contains(expected), "{path}: {expected}: {page}");
    }
}

/// Bob's revision D2, with a diff of two files, its creation and a comment
/// by bob; bob's profile image.
async fn insert_bobs_revision(test_db: &TestDatabase) {
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user_cache (userPHID, cacheIndex, cacheKey, cacheData, \
               cacheType) VALUES \
             ('{BOB_PHID}', 'y_FPXujT93U3', 'user.profile.image.uri.v1', \
               'WjGBis3NO3aU,{BASE}file/data/bob/profile.png', 'user.profile'); \
             INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, properties, activeDiffPHID) VALUES \
             (2, 'Bug 123 - Two', 'PHID-DREV-two', 'accepted', 'The **summary**.', '', \
               '{BOB_PHID}', 1, 1, '{{}}', 'k', 'public', 'users', '{{}}', 'PHID-DIFF-twenty'); \
             INSERT INTO `{{ns}}_differential`.differential_reviewer (id, revisionPHID, \
               reviewerPHID, reviewerStatus, dateCreated, dateModified, options) VALUES \
             (2, 'PHID-DREV-two', '{ALICE_PHID}', 'added', 1, 1, '{{}}'); \
             INSERT INTO `{{ns}}_differential`.differential_diff (id, phid, revisionID, \
               authorPHID, lintStatus, unitStatus, lineCount, dateCreated, dateModified, \
               viewPolicy) VALUES \
             (20, 'PHID-DIFF-twenty', 2, '{BOB_PHID}', 4, 4, 3, 1, 1, 'users'); \
             INSERT INTO `{{ns}}_differential`.differential_changeset (id, phid, diffID, oldFile, \
               filename, awayPaths, changeType, fileType, metadata, oldProperties, newProperties, \
               addLines, delLines, dateCreated, dateModified) VALUES \
             (21, 'PHID-DCHG-a', 20, 'src/a.c', 'src/a.c', '[]', 2, 1, '{{}}', '[]', '[]', 1, 1, \
               1, 1), \
             (22, 'PHID-DCHG-b', 20, NULL, 'src/a.h', '[]', 1, 1, '{{}}', '[]', '[]', 1, 0, 1, 1); \
             INSERT INTO `{{ns}}_differential`.differential_transaction (id, phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, \
               oldValue, newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             (30, 'PHID-XACT-DREV-create001', '{BOB_PHID}', 'PHID-DREV-two', 'public', \
               '{BOB_PHID}', NULL, 0, 'core:create', 'null', 'null', '{{\"source\":\"web\"}}', \
               '{{\"core.create\":true}}', 1, 1), \
             (31, 'PHID-XACT-DREV-comment02', '{BOB_PHID}', 'PHID-DREV-two', 'public', \
               '{BOB_PHID}', 'PHID-XCMT-comment02', 1, 'core:comment', 'null', 'null', \
               '{{\"source\":\"conduit\"}}', '{{}}', 1000, 1000); \
             INSERT INTO `{{ns}}_differential`.differential_transaction_comment (phid, \
               transactionPHID, authorPHID, viewPolicy, editPolicy, commentVersion, content, \
               contentSource, isDeleted, dateCreated, dateModified, revisionPHID, changesetID, \
               isNewFile, lineNumber, lineLength, fixedState, hasReplies, replyToCommentPHID, \
               attributes) VALUES \
             ('PHID-XCMT-comment02', 'PHID-XACT-DREV-comment02', '{BOB_PHID}', 'public', \
               '{BOB_PHID}', 1, 'Looks {{icon thumbs-up}} to me.', '{{}}', 0, 1000, 1000, \
               'PHID-DREV-two', NULL, 0, 0, 0, NULL, 0, NULL, '{{}}')"
        ))
        .await;
}

#[tokio::test]
async fn the_revision_page_renders_in_both_styles() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    // Alice reviews D2: she may accept, request changes or resign, her
    // line is highlighted and she is subscribed as a reviewer.
    assert_page_contains(
        &test_db,
        "/D2",
        &[
            r#"<optgroup label="Review Actions"><option value="accept">Accept Revision</option><option value="reject">Request Changes</option><option value="resign">Resign as Reviewer</option></optgroup><optgroup label="Revision Actions"><option value="commandeer">Commandeer Revision</option></optgroup>"#,
            r#"<tr class="phui-status-item-highlighted ">"#,
            r"fa-check-circle lightgreytext grey phabricator-action-view-icon",
            "Automatically Subscribed",
        ],
    )
    .await;
    test_db
        .execute("DELETE FROM `{ns}_differential`.differential_reviewer WHERE id = 2")
        .await;
    assert_both_styles(
        &test_db,
        "/D2",
        "\u{2699} D2 Bug 123 - Two",
        &[
            r#"class="phui-formation-view" data-sigil="phuix-formation-view" data-meta="0_"#,
            r#"<span class="phui-list-item-name">Table of Contents</span><span class="keyboard-shortcut-key">t</span>"#,
            r#"<span class="phui-crumb-name"> D2</span>"#,
            r#"class="bug-number">Bug 123</a> - Two</span>"#,
            r#"Authored by <strong><a href="/p/bob/" class="phui-handle phui-link-person">bob</a></strong>"#,
            r#"<a class="policy-link" href="/policy/explain/PHID-DREV-two/view/" data-sigil="workflow">Public</a>"#,
            "Edit Related Revisions...",
            r#"<button class="phabricator-action-view-item"><span class="visual-only phui-icon-view phui-font-fa fa-plus-circle phabricator-action-view-icon" data-meta="0_"#,
            r#"<dt class="phui-property-list-key">Reviewers </dt><dd class="phui-property-list-value"><em>None</em> </dd>"#,
            "<p>The <strong>summary</strong>.</p>",
            "created this revision.",
            r#"<span class="visual-only phui-icon-view phui-font-fa fa-thumbs-up" data-meta="0_"#,
            r#"<span class="aural-only">Comment Actions</span>"#,
            r#"<span class="phui-header-header">Revision Contents</span>"#,
            r#"<td class="right aphront-table-view-nodevice">2 lines</td>"#,
            r#"<div class="differential-loading">Loading...</div>"#,
            r#"<option value="accept">Accept Revision</option>"#,
            "<textarea name=\"comment\" class=\"remarkup-assist-textarea\" id=\"UQ0_2\">\n</textarea>",
            "differential-populate",
        ],
    )
    .await;
    // An older diff: selected in the history, and kept by the download
    // link; other parameters are PHP's.
    insert_older_diff(&test_db).await;
    assert_page_contains(
        &test_db,
        "/D2?id=19",
        &[
            r#"<a href="/D2?id=19&amp;download=true" class="phabricator-action-view-item">"#,
            r#"<tr class="alt alt-differential-update-history-new-now"><td class="pri">Diff 1</td>"#,
        ],
    )
    .await;
    for (query, reason) in [
        ("/D2?id=019", "a query string"),
        ("/D2?id=19&large=a&large=b", "a query string"),
        ("/D2?vs=19&vs=19", "a query string"),
    ] {
        let response = get(&test_db, query, Some(ALICE)).await;
        assert_eq!(fallback_reason(&response), reason, "{query}");
    }
    // `/D2/new/`: alice never acted on D2, so all the changes show, with
    // the notice after the contents' anchor; the download link keeps the
    // path, "New Changes" is disabled. With a diff ID, it is a 404, which
    // PHP draws.
    assert_page_contains(
        &test_db,
        "/D2/new/",
        &[
            r#"<a name="toc" id="toc" class="phabricator-anchor-view"></a><div class="phui-info-view phui-info-severity-warning grouped phui-info-has-icon "><div class="phui-info-view-icon">"#,
            r#"<h1 class="phui-info-view-head">No Actions</h1><div class="phui-info-view-body">Showing all changes because you have never taken an action on this revision.</div>"#,
            r#"<a href="/D2/new/?download=true" class="phabricator-action-view-item">"#,
            r#"class="phabricator-action-view phabricator-action-view-disabled phabricator-action-view-href action-has-icon" style=""><a href="/D2/new/" class="phabricator-action-view-item">"#,
        ],
    )
    .await;
    // A diff of another revision: PHP's 404.
    let response = get(&test_db, "/D2/new/?id=19", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = get(&test_db, "/D2/new/?large=true", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "a query string");

    // The viewer's flag: "Remove Red Flag" in place of "Flag For Later";
    // colors `PhabricatorFlagColor` doesn't name are PHP's.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_flag`.flag (ownerPHID, type, objectPHID, reasonPHID, color, \
               note, dateCreated, dateModified) VALUES \
             ('{ALICE_PHID}', 'DREV', 'PHID-DREV-two', '{ALICE_PHID}', 0, '', 1, 1)"
        ))
        .await;
    let response = get(&test_db, "/D2", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = text(response).await;
    assert!(body.contains("Remove Red Flag"), "{body}");
    assert!(!body.contains("Flag For Later"), "{body}");
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_flag`.flag SET color = 9 WHERE ownerPHID = '{ALICE_PHID}'"
        ))
        .await;
    let response = get(&test_db, "/D2", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "flags of unusual colors");
    test_db.drop_databases().await;
}

/// Diff 19 of D2, an older version of src/a.c.
async fn insert_older_diff(test_db: &TestDatabase) {
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_diff (id, phid, revisionID, \
               authorPHID, lintStatus, unitStatus, lineCount, dateCreated, dateModified, \
               viewPolicy) VALUES \
             (19, 'PHID-DIFF-nineteen', 2, '{BOB_PHID}', 0, 0, 1, 1, 1, 'users'); \
             INSERT INTO `{{ns}}_differential`.differential_changeset (id, phid, diffID, \
               oldFile, filename, awayPaths, changeType, fileType, metadata, oldProperties, \
               newProperties, addLines, delLines, dateCreated, dateModified) VALUES \
             (19, 'PHID-DCHG-c', 19, 'src/a.c', 'src/a.c', '[]', 2, 1, '{{}}', '[]', '[]', 1, \
               0, 1, 1)"
        ))
        .await;
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the comparison, its new changes, then the raw diffs"
)]
async fn the_revision_page_compares_diffs() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    insert_older_diff(&test_db).await;
    // Comparing the latest diff with diff 19: src/a.c against its older
    // version, src/a.h alone; the two diffs' tabs in the diff detail, the
    // history's "vs" radio on diff 19, the references of the pairs.
    assert_page_contains(
        &test_db,
        "/D2?vs=19",
        &[
            r#"<a href="/D2?vs=19&amp;download=true" class="phabricator-action-view-item">"#,
            r#"<span class="phui-list-item-name">Left (Diff 19)</span>"#,
            r#"<span class="phui-list-item-name">Right (Diff 20)</span>"#,
            r#"<input type="radio" name="vs" value="19" id="UQ0_"#,
            r#"" checked="checked" /></div></td><td class="center differential-update-history-new">"#,
            r#"<tr class="alt alt-differential-update-history-old-now"><td class="pri">Diff 1</td>"#,
            "&quot;ref&quot;:&quot;21\\/19&quot;",
            "ref=21%2F19",
            "&quot;ref&quot;:&quot;22&quot;",
        ],
    )
    .await;
    // The files both diffs change the same way are hidden, when there are
    // two or more of them.
    test_db
        .execute(
            "INSERT INTO `{ns}_differential`.differential_changeset (id, phid, diffID, \
               oldFile, filename, awayPaths, changeType, fileType, metadata, oldProperties, \
               newProperties, addLines, delLines, dateCreated, dateModified) VALUES \
             (17, 'PHID-DCHG-d', 19, NULL, 'src/b.c', '[]', 2, 1, '{\"hash.effect\":\"b\"}', \
               '[]', '[]', 1, 0, 1, 1), \
             (18, 'PHID-DCHG-e', 19, NULL, 'src/c.c', '[]', 2, 1, '{\"hash.effect\":\"c\"}', \
               '[]', '[]', 1, 0, 1, 1), \
             (23, 'PHID-DCHG-f', 20, NULL, 'src/b.c', '[]', 2, 1, '{\"hash.effect\":\"b\"}', \
               '[]', '{}', 1, 0, 1, 1), \
             (24, 'PHID-DCHG-g', 20, NULL, 'src/c.c', '[]', 2, 1, '{\"hash.effect\":\"c\"}', \
               '[]', '[]', 1, 0, 1, 1)",
        )
        .await;
    let response = get(&test_db, "/D2?vs=19", Some(ALICE)).await;
    let page = text(response).await;
    assert!(
        page.contains(
            r#"<h1 class="phui-info-view-head">Showing Only Differences</h1><div class="phui-info-view-body">This revision modifies 2 more files that are hidden because they were not modified between selected diffs and they have no inline comments.</div>"#
        ),
        "{page}"
    );
    assert!(!page.contains("src/b.c"), "{page}");
    // `/D2/new/` after alice commented on diff 19 and bob updated D2 to
    // diff 20: the two compared, with "New Changes Shown".
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_transaction (id, phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, \
               oldValue, newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             (40, 'PHID-XACT-DREV-update019', '{BOB_PHID}', 'PHID-DREV-two', 'public', \
               '{BOB_PHID}', NULL, 0, 'differential:update', 'null', '\"PHID-DIFF-nineteen\"', \
               '{{\"source\":\"conduit\"}}', '{{}}', 1, 1), \
             (41, 'PHID-XACT-DREV-alicesays', '{ALICE_PHID}', 'PHID-DREV-two', 'public', \
               '{ALICE_PHID}', NULL, 0, 'differential.revision.accept', 'null', 'null', \
               '{{\"source\":\"web\"}}', '{{}}', 500, 500), \
             (42, 'PHID-XACT-DREV-update020', '{BOB_PHID}', 'PHID-DREV-two', 'public', \
               '{BOB_PHID}', NULL, 0, 'differential:update', '\"PHID-DIFF-nineteen\"', \
               '\"PHID-DIFF-twenty\"', '{{\"source\":\"conduit\"}}', '{{}}', 600, 600)"
        ))
        .await;
    let response = get(&test_db, "/D2/new/", Some(ALICE)).await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{}",
        fallback_reason(&response)
    );
    let page = text(response).await;
    for expected in [
        r#"<div class="phui-info-view phui-info-severity-notice grouped phui-info-has-icon "><div class="phui-info-view-icon"><span class="visual-only phui-icon-view phui-font-fa fa-info-circle phui-info-icon""#,
        r#"<h1 class="phui-info-view-head">New Changes Shown</h1><div class="phui-info-view-body">Showing changes since the last action you took on this revision.</div>"#,
        r#"<span class="phui-list-item-name">Left (Diff 19)</span>"#,
        r#"<a href="/D2/new/?download=true" class="phabricator-action-view-item">"#,
    ] {
        assert!(page.contains(expected), "{expected}: {page}");
    }
    test_db
        .execute(
            "DELETE FROM `{ns}_differential`.differential_transaction WHERE id IN (40, 41, 42); \
             DELETE FROM `{ns}_differential`.differential_changeset WHERE id IN (17, 18, 23, 24)",
        )
        .await;
    // The raw diff of a comparison is PHP's.
    let response = get(&test_db, "/D2?vs=19&download=true", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "comparisons between diffs");
    // The raw diff of a diff without changesets: `DifferentialHunkQuery`'s
    // exception, PHP's page of an unhandled exception, nothing stored.
    test_db
        .execute("DELETE FROM `{ns}_differential`.differential_changeset WHERE diffID = 20")
        .await;
    let response = get(&test_db, "/D2?id=20&download=true", Some(ALICE)).await;
    assert_eq!(
        response.status(),
        StatusCode::INTERNAL_SERVER_ERROR,
        "{}",
        fallback_reason(&response)
    );
    let page = text(response).await;
    for expected in [
        "<title>Unhandled Exception (&quot;Exception&quot;)</title>",
        "You must load hunks via changesets, with withChangesets()!",
    ] {
        assert!(page.contains(expected), "{expected}: {page}");
    }
    let files: i64 = phab_db::sqlx::query_scalar(&format!(
        "SELECT COUNT(*) FROM {}",
        test_db.database().table("file", "file")
    ))
    .fetch_one(test_db.database().pool())
    .await
    .unwrap();
    assert_eq!(files, 0);
    test_db.drop_databases().await;
}

#[tokio::test]
async fn the_revision_page_shows_the_authors_actions_and_drafts() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    test_db
        .execute("DELETE FROM `{ns}_differential`.differential_reviewer WHERE id = 2")
        .await;
    // Alice's own revision: the author's actions, her comment's menu, and
    // the form's version (her latest transaction).
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_differential`.differential_revision SET authorPHID = '{ALICE_PHID}'; \
             UPDATE `{{ns}}_differential`.differential_transaction \
             SET authorPHID = '{ALICE_PHID}', editPolicy = '{ALICE_PHID}' WHERE id = 31"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/D2",
        &[
            r#"<optgroup label="Revision Actions"><option value="plan-changes">Plan Changes</option><option value="request-review">Request Review</option><option value="close">Close Revision</option><option value="abandon">Abandon Revision</option></optgroup><option value="author">Foist Upon</option><option value="reviewers">Change Reviewers</option>"#,
            r#"<input type="hidden" name="draft.version" value="31" /><input type="hidden" name="editengine.actions""#,
            // The comment's menu, in its JSON.
            r"\/transactions\/edit\/PHID-XACT-DREV-comment02\/\&quot; class=\&quot;phabricator-action-view-item\&quot; data-sigil=\&quot;transaction-edit\&quot;",
            r"action-has-icon action-item-red\&quot; style=\&quot;\&quot;\u003e\u003ca href=\&quot;\/transactions\/remove\/PHID-XACT-DREV-comment02\/",
        ],
    )
    .await;
    // Her draft fills the comment box; one with actions is PHP's.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_draft`.draft_versioneddraft (objectPHID, authorPHID, version, \
               properties, dateCreated, dateModified) VALUES \
             ('PHID-DREV-two', '{ALICE_PHID}', 31, \
               '{{\"comment\":\"Half <done>\",\"metadata\":[],\"actions\":[]}}', 1, 1)"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/D2",
        &["id=\"UQ0_2\">\nHalf &lt;done&gt;</textarea>"],
    )
    .await;
    test_db
        .execute(
            "UPDATE `{ns}_draft`.draft_versioneddraft \
             SET properties = '{\"comment\":\"\",\"actions\":[{\"type\":\"accept\"}]}'",
        )
        .await;
    let response = get(&test_db, "/D2", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "drafts with actions or attachments"
    );
    test_db
        .execute("DELETE FROM `{ns}_draft`.draft_versioneddraft")
        .await;

    test_db.drop_databases().await;
}

#[tokio::test]
async fn the_revision_page_shows_the_local_commits() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    test_db
        .execute(
            "INSERT INTO `{ns}_differential`.differential_diffproperty (diffID, name, data, \
               dateCreated, dateModified) VALUES \
             (20, 'local:commits', '{\"a\":{\"author\":\"Bob <b>\",\"time\":1000, \
               \"summary\":\"Fix it\",\"message\":\"Fix it\\\\n\\\\nBody & more\", \
               \"commit\":\"0123456789abcdef\",\"parents\":[\"p1\",\"p2\"]}}', 1, 1)",
        )
        .await;
    assert_page_contains(
        &test_db,
        "/D2",
        &[
            r##"<table class="aphront-table-view"><tr><th>Commit</th><th>Parents</th><th>Author</th><th class="wide">Summary</th><th class="date">Date</th></tr><tr><td>0123456789ab</td><td>p1<br />p2</td><td>Bob &lt;b&gt;</td><td class="wide"><div data-sigil="aphront-more-view">Fix it <a href="#" data-sigil="aphront-more-view-show-more" data-mustcapture="1" data-meta="0_"##,
            r"&quot;more&quot;:&quot;Fix it\u003cbr \/\u003e\n\u003cbr \/\u003e\nBody &amp;amp; more&quot;",
            "&quot;aphront-more&quot;:[]",
        ],
    )
    .await;
    // A value PHP would fail on is PHP's.
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_diffproperty \
             SET data = '{\"a\":{\"time\":\"yesterday\"}}'",
        )
        .await;
    let response = get(&test_db, "/D2", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "local commits PHP would not render (values of other types)"
    );

    test_db.drop_databases().await;
}

#[tokio::test]
async fn the_revision_page_shows_the_builds_of_its_diff() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    test_db
        .execute(
            "INSERT INTO `{ns}_harbormaster`.harbormaster_buildable (id, phid, buildablePHID, \
               containerPHID, buildableStatus, isManualBuildable, dateCreated, dateModified) \
             VALUES (1, 'PHID-HMBB-twenty', 'PHID-DIFF-twenty', 'PHID-DREV-two', 'failed', 0, \
               1, 1); \
             INSERT INTO `{ns}_differential`.differential_transaction (id, phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, \
               oldValue, newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             (42, 'PHID-XACT-DREV-build001', 'PHID-APPS-PhabricatorHarbormasterApplication', \
               'PHID-DREV-two', 'public', 'no-one', NULL, 0, 'harbormaster:buildable', \
               'null', '\"failed\"', '{\"source\":\"daemon\"}', \
               '{\"harbormaster:buildablePHID\":\"PHID-HMBB-twenty\"}', 4000, 4000)",
        )
        .await;
    assert_page_contains(
        &test_db,
        "/D2",
        &[
            r#"<dt class="phui-property-list-key">Build Status </dt><dd class="phui-property-list-value"><table class="phui-status-list-view "><tr class=" "><td class="phui-status-item-target"><span class="visual-only phui-icon-view phui-font-fa fa-times-circle red" data-sigil="has-tooltip" data-meta="0_"#,
            r#"<strong><a href="/B1">Buildable 1</a></strong>"#,
            r#"<span class="visual-only phui-icon-view phui-font-fa fa-times-circle phui-timeline-icon""#,
            r#"<a href="/harbormaster/" class="phui-handle" data-sigil="hovercard" data-meta="0_"#,
            r#"</a> failed remote builds in <a href="/B1" class="phui-handle">B1: Diff 20</a>!"#,
        ],
    )
    .await;

    test_db.drop_databases().await;
}

/// Whether D2's page, as alice sees it, shows its diff's "Build Status".
async fn build_status_shown(test_db: &TestDatabase) -> bool {
    let page = text(get(test_db, "/D2", Some(ALICE)).await).await;
    page.contains(r#"<dt class="phui-property-list-key">Build Status </dt>"#)
}

/// The revision warning of D2's page as alice sees it
/// (`buildRevisionWarnings()`), the hovercards' metadata IDs left out.
async fn draft_warning(test_db: &TestDatabase) -> String {
    let response = get(test_db, "/D2", Some(ALICE)).await;
    let status = response.status();
    let headers = response.headers().clone();
    let page = text(response).await;
    assert_eq!(status, StatusCode::OK, "{headers:?} {page}");
    let start = page
        .find("This draft revision will")
        .or_else(|| page.find("This is a draft revision that"))
        .unwrap_or_else(|| panic!("no draft warning: {page}"));
    let body_start = page[..start]
        .rfind(r#"<div class="phui-info-view-body">"#)
        .unwrap()
        + r#"<div class="phui-info-view-body">"#.len();
    let end = body_start + page[body_start..].find("</div>").unwrap();
    // `data-meta="0_12"` to `data-meta="M"`.
    let mut warning = String::new();
    let mut rest = &page[body_start..end];
    while let Some(at) = rest.find(r#"data-meta=""#) {
        warning.push_str(&rest[..at]);
        warning.push_str(r#"data-meta="M""#);
        let tail = &rest[at + r#"data-meta=""#.len()..];
        rest = &tail[tail.find('"').unwrap() + 1..];
    }
    warning.push_str(rest);
    warning
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one fixture, each case of the warning"
)]
async fn the_revision_page_names_the_builds_holding_a_draft() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_revision SET status = 'draft'; \
             INSERT INTO `{ns}_harbormaster`.harbormaster_buildable (id, phid, buildablePHID, \
               containerPHID, buildableStatus, isManualBuildable, dateCreated, dateModified) \
             VALUES (1, 'PHID-HMBB-twenty', 'PHID-DIFF-twenty', 'PHID-DREV-two', 'building', 0, \
               1, 1), \
             (2, 'PHID-HMBB-manual', 'PHID-DIFF-twenty', 'PHID-DREV-two', 'building', 1, 1, 1); \
             INSERT INTO `{ns}_harbormaster`.harbormaster_buildplan (id, phid, name, \
               planStatus, dateCreated, dateModified, planAutoKey, viewPolicy, editPolicy, \
               properties) VALUES \
             (1, 'PHID-HMCP-always', 'Try', 'active', 1, 1, NULL, 'users', 'users', '[]'), \
             (2, 'PHID-HMCP-never', 'Lint', 'active', 1, 1, NULL, 'users', 'users', \
               '{\"behavior.hold-drafts\":\"never\"}'), \
             (3, 'PHID-HMCP-building', 'Docs', 'active', 1, 1, NULL, 'users', 'users', \
               '{\"behavior.hold-drafts\":\"building\"}'), \
             (4, 'PHID-HMCP-secret', 'Secret', 'active', 1, 1, NULL, 'no-one', 'no-one', \
               '{\"behavior.hold-drafts\":\"never\"}'), \
             (5, 'PHID-HMCP-auto', 'Arc Lint', 'active', 1, 1, 'arcanist.lint', 'users', \
               'users', '[]')",
        )
        .await;
    let builds = |rows: &str| {
        format!(
            "DELETE FROM `{{ns}}_harbormaster`.harbormaster_build; \
             INSERT INTO `{{ns}}_harbormaster`.harbormaster_build (id, phid, buildablePHID, \
               buildPlanPHID, buildStatus, dateCreated, dateModified, buildGeneration, \
               planAutoKey, buildParameters, initiatorPHID) VALUES {rows}"
        )
    };
    let build = |id: i64, buildable: &str, plan: &str, status: &str| {
        format!(
            "({id}, 'PHID-HMBD-{id}', 'PHID-HMBB-{buildable}', 'PHID-HMCP-{plan}', '{status}', \
               1, 1, 0, NULL, '{{}}', NULL)"
        )
    };
    let link = |id: i64, name: &str| {
        format!(
            r#"<a href="/harbormaster/build/{id}/" class="phui-handle" data-sigil="hovercard" data-meta="M">Build {id}: {name}</a>"#
        )
    };
    let plain = "This is a draft revision that has not yet been submitted for review.";

    // Builds which don't hold the draft: passed, of an autoplan, of a
    // manual buildable, of a plan which never holds drafts, complete of a
    // plan which holds them while building.
    test_db
        .execute(&builds(
            &[
                build(1, "twenty", "always", "passed"),
                build(2, "twenty", "auto", "failed"),
                build(3, "manual", "always", "failed"),
                build(4, "twenty", "never", "failed"),
                build(5, "twenty", "building", "aborted"),
            ]
            .join(", "),
        ))
        .await;
    assert_eq!(draft_warning(&test_db).await, plain);

    // One build still to pass.
    test_db
        .execute(&builds(
            &[
                build(4, "twenty", "never", "building"),
                build(6, "twenty", "building", "building"),
            ]
            .join(", "),
        ))
        .await;
    assert_eq!(
        draft_warning(&test_db).await,
        format!(
            r#"This draft revision will be sent for review once this build passes: <span class="">{}</span>."#,
            link(6, "Docs")
        )
    );

    // Several, newest first; a plan alice can't see has the generic
    // options (it holds drafts) and its builds' names say "Build".
    test_db
        .execute(&builds(
            &[
                build(7, "twenty", "always", "pending"),
                build(8, "twenty", "secret", "inactive"),
            ]
            .join(", "),
        ))
        .await;
    assert_eq!(
        draft_warning(&test_db).await,
        format!(
            r#"This draft revision will be sent for review once these builds pass: <span class="">{}, {}</span>."#,
            link(8, "Build"),
            link(7, "Try")
        )
    );
    // The diff's "Build Status" is hidden then: the listener's
    // `executeOne()` raises a policy exception for the plan (PHI430).
    assert!(!build_status_shown(&test_db).await);

    // Failures: the paused build blocks; the others are left out.
    test_db
        .execute(&builds(
            &[
                build(6, "twenty", "building", "paused"),
                build(7, "twenty", "always", "pending"),
                build(9, "twenty", "always", "error"),
            ]
            .join(", "),
        ))
        .await;
    assert!(build_status_shown(&test_db).await);
    assert_eq!(
        draft_warning(&test_db).await,
        format!(
            r#"<ul class="phui-info-view-list"><li>This draft revision will not be submitted for review because 2 build(s) failed: <span class="">{}, {}</span>.</li><li>Fix build failures and update the revision.</li></ul>"#,
            link(9, "Try"),
            link(6, "Docs")
        )
    );

    // A draft held as such says so, whatever its builds.
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_revision \
             SET properties = '{\"draft.hold\":true}'",
        )
        .await;
    assert_eq!(draft_warning(&test_db).await, plain);

    test_db.drop_databases().await;
}

#[tokio::test]
async fn the_revision_page_shows_its_commits_and_how_it_landed() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    // D2 landed as rVCT abcdef012345 (authored by bob, committed by an
    // identity without an account) and was linked to a rewritten commit;
    // the closing names its commit, the update and the edge follow.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_repository`.repository (id, phid, name, callsign, \
               versionControlSystem, details, dateCreated, dateModified, viewPolicy, editPolicy, \
               pushPolicy) VALUES \
             (1, 'PHID-REPO-vct', 'Tools', 'VCT', 'git', '{{}}', 1, 1, 'users', 'users', \
               'users'); \
             INSERT INTO `{{ns}}_repository`.repository_identity (id, phid, identityNameHash, \
               identityNameRaw, identityNameEncoding, currentEffectiveUserPHID, authorPHID, \
               dateCreated, dateModified) VALUES \
             (1, 'PHID-RIDT-bob', 'h1', 'Bob <bob@example.com>', 'utf8', '{BOB_PHID}', \
               'PHID-APPS-PhabricatorDiffusionApplication', 1, 1), \
             (2, 'PHID-RIDT-someone', 'h2', 'Someone <someone@example.com>', 'utf8', NULL, \
               'PHID-APPS-PhabricatorDiffusionApplication', 1, 1); \
             INSERT INTO `{{ns}}_repository`.repository_commit (repositoryID, phid, \
               commitIdentifier, epoch, auditStatus, summary, importStatus, \
               authorIdentityPHID, committerIdentityPHID) VALUES \
             (1, 'PHID-CMIT-landed', 'abcdef0123456789abcdef0123456789abcdef01', 1, 'none', \
               'Bug 123 - Two', 15, 'PHID-RIDT-bob', 'PHID-RIDT-someone'), \
             (1, 'PHID-CMIT-gone', 'b50ab917138e4e2fb5bf04a99d8eacf540934cdb', 1, 'none', \
               'Rewritten', 3083, NULL, NULL); \
             INSERT INTO `{{ns}}_repository`.repository_commithint (repositoryPHID, \
               oldCommitIdentifier, newCommitIdentifier, hintType) VALUES \
             ('PHID-REPO-vct', 'b50ab917138e4e2fb5bf04a99d8eacf540934cdb', \
               'cd825461a99bc447c59d79f92156325664434c44', 'rewritten'); \
             INSERT INTO `{{ns}}_differential`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-DREV-two', 31, 'PHID-CMIT-gone', 1, 0), \
             ('PHID-DREV-two', 31, 'PHID-CMIT-landed', 2, 0); \
             UPDATE `{{ns}}_differential`.differential_revision SET status = 'published'; \
             INSERT INTO `{{ns}}_differential`.differential_transaction (id, phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, \
               oldValue, newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             (40, 'PHID-XACT-DREV-wrong001', 'PHID-RIDT-someone', 'PHID-DREV-two', 'public', \
               'PHID-RIDT-someone', NULL, 0, 'differential.builds.wrong', 'null', '[]', \
               '{{\"source\":\"daemon\"}}', '{{}}', 5000, 5000), \
             (41, 'PHID-XACT-DREV-update01', 'PHID-RIDT-someone', 'PHID-DREV-two', 'public', \
               'PHID-RIDT-someone', NULL, 0, 'differential:update', '\"PHID-DIFF-twenty\"', \
               '\"PHID-DIFF-twenty\"', '{{\"source\":\"daemon\"}}', \
               '{{\"isCommitUpdate\":true}}', 5000, 5000), \
             (42, 'PHID-XACT-DREV-edge0001', 'PHID-RIDT-someone', 'PHID-DREV-two', 'public', \
               'PHID-RIDT-someone', NULL, 0, 'core:edge', '[]', '[\"PHID-CMIT-landed\"]', \
               '{{\"source\":\"daemon\"}}', '{{\"edge:type\":31}}', 5000, 5000), \
             (43, 'PHID-XACT-DREV-close001', 'PHID-RIDT-someone', 'PHID-DREV-two', 'public', \
               'PHID-RIDT-someone', NULL, 0, 'differential.revision.close', 'false', 'true', \
               '{{\"source\":\"daemon\"}}', '{{\"commitPHID\":\"PHID-CMIT-landed\", \
               \"revisionMatchData\":{{\"usedURI\":true}}}}', 5000, 5000)"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/D2",
        &[
            r#"<dt class="phui-property-list-key">Commits </dt><dd class="phui-property-list-value"><a href="/rVCTabcdef0123456789abcdef0123456789abcdef01" class="phui-handle" data-sigil="hovercard" data-meta="0_0">rVCTabcdef012345: Bug 123 - Two</a><br /><a href="/rVCTb50ab917138e4e2fb5bf04a99d8eacf540934cdb" class="phui-handle handle-status-closed" data-sigil="hovercard" data-meta="0_1">rVCTb50ab917138e ♻ rVCTcd825461a99b: Rewritten</a> </dd><dt class="phui-property-list-key">Bugzilla Bug ID </dt>"#,
            r#"class="visual-only phui-timeline-image" href="/diffusion/identity/view/2/""#,
            "This revision was landed with ongoing or failed builds.",
            r#"Closed by commit <a href="/rVCTabcdef0123456789abcdef0123456789abcdef01" class="phui-handle">rVCTabcdef012345: Bug 123 - Two</a> (authored by <a href="/p/bob/" class="phui-handle phui-link-person">bob</a>, committed by <a href="/diffusion/identity/view/2/" class="phui-handle">Someone &lt;someone@example.com&gt;</a>). <span class="phui-timeline-extra-information"> · "#,
            r#"<a href="/differential/revision/closedetails/PHID-XACT-DREV-close001/" data-sigil="workflow">Explain Why</a>"#,
            "This revision was automatically updated to reflect the committed changes.",
            r#"Someone &lt;someone@example.com&gt;</a> added a commit: <a href="/rVCTabcdef0123456789abcdef0123456789abcdef01" class="phui-handle" data-sigil="hovercard""#,
        ],
    )
    .await;
    // A commit the viewer can't see: the closing names no commit.
    test_db
        .execute("UPDATE `{ns}_repository`.repository SET viewPolicy = 'no-one'")
        .await;
    let response = get(&test_db, "/D2", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "handles Rust can't render");

    test_db.drop_databases().await;
}

#[tokio::test]
async fn the_revision_page_shows_the_ai_change_box() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_revision SET status = 'needs-review', \
               properties = '{\"mozilla.ai-change\":{\"kind\":\"merge-conflict\", \
               \"summary\":\"Kept <it>.\",\"confidence\":\"low\",\"changeDiffID\":20, \
               \"changeDiffPHID\":\"PHID-DIFF-twenty\"}}'",
        )
        .await;
    assert_page_contains(
        &test_db,
        "/D2",
        &[
            "/res/defaultX/moz-extensions/3a3d5b5c/rsrc/css/differential/ai-change.css",
            r#"<div class="phui-info-view phui-info-severity-warning grouped phui-info-has-icon ai-change"><div class="phui-info-view-icon"><span class="visual-only phui-icon-view phui-font-fa fa-exclamation-triangle phui-info-icon" data-meta="0_"#,
            r#"<h1 class="phui-info-view-head">This revision has an AI merge conflict resolution to approve</h1><div class="phui-info-view-body"><p>Check the change, then use &quot;Approve AI Change&quot; in the actions below. Lando won&#039;t land this revision until someone approves it.</p><p class="ai-change-confidence-line"><span class="phui-tag-view phui-tag-type-shade phui-tag-red phui-tag-shade ai-change-confidence"><span class="phui-tag-core ">Confidence: low</span></span></p><details class="ai-change-more"><summary>Show details</summary><div class="ai-change-section"><div class="ai-change-section-title">AI summary</div><p class="ai-change-summary">Kept &lt;it&gt;.</p></div></details></div></div>"#,
            r#"<option value="ai-change.approve">Approve AI Change</option>"#,
            "I checked the AI change in Diff 20",
        ],
    )
    .await;
    // The comparison button is PHP's.
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_revision SET properties = \
               JSON_SET(properties, '$.\"mozilla.ai-change\".baseDiffID', 19)",
        )
        .await;
    let response = get(&test_db, "/D2", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "AI changes with a comparison button"
    );

    test_db.drop_databases().await;
}

#[tokio::test]
async fn the_revision_page_shows_deleted_comments() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    // Alice deleted her comment: its author may still edit and remove it,
    // and see its history, but not quote it.
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_differential`.differential_transaction SET authorPHID = \
               '{ALICE_PHID}', editPolicy = '{ALICE_PHID}', commentVersion = 2 \
             WHERE id = 31; \
             UPDATE `{{ns}}_differential`.differential_transaction_comment SET authorPHID = \
               '{ALICE_PHID}', editPolicy = '{ALICE_PHID}', commentVersion = 2, content = '', \
               isDeleted = 1"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/D2",
        &[
            r#"<span class="comment-deleted" data-sigil="transaction-comment" data-meta="0_"#,
            ">This comment has been deleted.</span>",
            "Edit Comment",
            "View Raw Remarkup",
            "View Edit History",
            "Remove Comment",
        ],
    )
    .await;
    let page = text(get(&test_db, "/D2", Some(ALICE)).await).await;
    assert!(!page.contains("Quote Comment"), "{page}");
    // Bob removed it: its version is his, and so is the edit policy. A
    // removed comment has no actions and isn't marked as edited.
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_differential`.differential_transaction SET editPolicy = \
               '{BOB_PHID}', commentVersion = 3 WHERE id = 31; \
             UPDATE `{{ns}}_differential`.differential_transaction_comment SET authorPHID = \
               '{BOB_PHID}', isDeleted = 2"
        ))
        .await;
    let page = text(get(&test_db, "/D2", Some(ALICE)).await).await;
    assert!(
        page.contains(
            ">This comment was removed by <a href=\"/p/bob/\" class=\"phui-handle \
             phui-link-person\">bob</a>.</span>"
        ),
        "{page}"
    );
    assert!(page.contains("fa-trash"), "{page}");
    for absent in [
        "View Raw Remarkup",
        "Remove Comment",
        "View Edit History",
        "Edited",
    ] {
        assert!(!page.contains(absent), "{absent}: {page}");
    }
    // A removed inline comment, which only a hand-made request makes,
    // renders otherwise.
    test_db
        .execute("UPDATE `{ns}_differential`.differential_transaction_comment SET changesetID = 1")
        .await;
    let response = get(&test_db, "/D2", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "removed comments");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn the_revision_page_shows_its_stack() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    // D3 is D2's open parent, and D2's edge transaction and Bugzilla bug
    // change show in the timeline.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, properties, activeDiffPHID) VALUES \
             (3, 'Three <i>', 'PHID-DREV-three', 'needs-review', '', '', '{BOB_PHID}', 1, 1, \
               '{{}}', 'k', 'public', 'users', '{{}}', 'PHID-DIFF-none'); \
             INSERT INTO `{{ns}}_differential`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-DREV-two', 5, 'PHID-DREV-three', 1, 0), \
             ('PHID-DREV-three', 6, 'PHID-DREV-two', 1, 0); \
             INSERT INTO `{{ns}}_differential`.differential_transaction (id, phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, \
               oldValue, newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             (40, 'PHID-XACT-DREV-edge0001', '{BOB_PHID}', 'PHID-DREV-two', 'public', \
               '{BOB_PHID}', NULL, 0, 'core:edge', '[]', '[\"PHID-DREV-three\"]', \
               '{{\"source\":\"web\"}}', '{{\"edge:type\":5}}', 2000, 2000), \
             (41, 'PHID-XACT-DREV-bug00001', '{BOB_PHID}', 'PHID-DREV-two', 'public', \
               '{BOB_PHID}', NULL, 0, 'core:customfield', '\"123\"', '\"124\"', \
               '{{\"source\":\"web\"}}', \
               '{{\"customfield:key\":\"differential:bugzilla-bug-id\"}}', 3000, 3000)"
        ))
        .await;
    let bugzilla = [("bugzilla.url", serde_json::json!("http://bmo.test"))];
    let page = text(get_configured(&test_db, "/D2", Some(ALICE), &bugzilla).await).await;
    for expected in [
        r#"<li class="phui-list-item-view phui-list-item-type-link phui-list-item-fail " data-sigil="phui-tab-view""#,
        r#"<span class="phui-list-item-name">Stack (1 Open)</span>"#,
        r#"<table class="aphront-table-view object-graph-table"><tr><th class="threads"></th><th class="graph-status">Status</th><th>Author</th><th class="wide pri object-link">Revision</th></tr>"#,
        r#"<tr class="highlighted"><td class="threads"><div data-sigil="commit-graph" data-meta="0_"#,
        r#"<span class="single-display-line-content">D3 <a href="/D3">Three &lt;i&gt;</a></span>"#,
        r"&quot;diffusion-commit-graph&quot;:[{&quot;count&quot;:1,&quot;height&quot;:34}]",
        r#"</a> added a parent revision: <a href="/D3" class="phui-handle" data-sigil="hovercard" data-meta="0_"#,
        r#"</a> changed the Bugzilla Bug ID from <a href="http://bmo.test/show_bug.cgi?id=123">123</a> to <a href="http://bmo.test/show_bug.cgi?id=124">124</a>."#,
    ] {
        assert!(page.contains(expected), "{expected} not in {page}");
    }
    // A revision of the stack alice can't see: its restricted handle, and
    // no open parent in the tab's name.
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_differential`.differential_revision SET viewPolicy = '{BOB_PHID}' \
             WHERE id = 3; \
             DELETE FROM `{{ns}}_differential`.differential_transaction WHERE id = 40"
        ))
        .await;
    let page = text(get_configured(&test_db, "/D2", Some(ALICE), &bugzilla).await).await;
    for expected in [
        r#"<span class="phui-list-item-name">Stack</span>"#,
        r#"<td class="graph-status"></td><td></td><td class="wide pri object-link"><div class="single-display-line-bounds"><span class="single-display-line-content"><span class="phui-handle"><span class="visual-only phui-icon-view phui-font-fa fa-lock lightgreytext" data-meta="0_"#,
        "Restricted Differential Revision</span></span>\u{a0}</div></td></tr>",
    ] {
        assert!(page.contains(expected), "{expected} not in {page}");
    }
    assert!(!page.contains("Three &lt;i&gt;"), "{page}");
    // Cycles are PHP's.
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_revision SET viewPolicy = 'public' \
             WHERE id = 3; \
             INSERT INTO `{ns}_differential`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-DREV-three', 5, 'PHID-DREV-two', 1, 0), \
             ('PHID-DREV-two', 6, 'PHID-DREV-three', 1, 0)",
        )
        .await;
    let response = get_configured(&test_db, "/D2", Some(ALICE), &bugzilla).await;
    assert_eq!(fallback_reason(&response), "stacks with cycles");

    test_db.drop_databases().await;
}

#[tokio::test]
async fn the_revision_page_shows_mentions_by_panels_and_hides_filtered_ones() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    // D2 is mentioned in text panels (one archived), in a panel and a
    // revision alice can't see.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, properties, activeDiffPHID) VALUES \
             (3, 'Three', 'PHID-DREV-three', 'needs-review', '', '', '{BOB_PHID}', 1, 1, \
               '{{}}', 'k', '{BOB_PHID}', 'users', '{{}}', 'PHID-DIFF-none'); \
             INSERT INTO `{{ns}}_dashboard`.dashboard_panel (id, phid, name, panelType, \
               viewPolicy, editPolicy, isArchived, properties, dateCreated, dateModified, \
               authorPHID) VALUES \
             (81, 'PHID-DSHP-readme', 'Wide: Read <Me>', 'text', 'users', 'users', 0, '{{}}', \
               1, 1, '{BOB_PHID}'), \
             (82, 'PHID-DSHP-old', 'Old', 'text', 'users', 'users', 1, '{{}}', 1, 1, \
               '{BOB_PHID}'), \
             (83, 'PHID-DSHP-secret', 'Secret', 'text', '{BOB_PHID}', 'users', 0, '{{}}', 1, 1, \
               '{BOB_PHID}'); \
             INSERT INTO `{{ns}}_differential`.differential_transaction (id, phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, \
               oldValue, newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             (40, 'PHID-XACT-DREV-ment0001', '{BOB_PHID}', 'PHID-DREV-two', 'public', \
               '{BOB_PHID}', NULL, 0, 'core:edge', '[]', '[\"PHID-DSHP-readme\"]', \
               '{{\"source\":\"web\"}}', '{{\"edge:type\":51}}', 2000, 2000), \
             (41, 'PHID-XACT-DREV-ment0002', '{BOB_PHID}', 'PHID-DREV-two', 'public', \
               '{BOB_PHID}', NULL, 0, 'core:edge', '[]', '[\"PHID-DSHP-old\"]', \
               '{{\"source\":\"web\"}}', '{{\"edge:type\":51}}', 3000, 3000), \
             (42, 'PHID-XACT-DREV-ment0003', '{BOB_PHID}', 'PHID-DREV-two', 'public', \
               '{BOB_PHID}', NULL, 0, 'core:edge', '[]', '[\"PHID-DSHP-secret\"]', \
               '{{\"source\":\"web\"}}', '{{\"edge:type\":51}}', 4000, 4000), \
             (43, 'PHID-XACT-DREV-ment0004', '{BOB_PHID}', 'PHID-DREV-two', 'public', \
               '{BOB_PHID}', NULL, 0, 'core:edge', '[]', '[\"PHID-DREV-three\"]', \
               '{{\"source\":\"web\"}}', '{{\"edge:type\":51}}', 5000, 5000)"
        ))
        .await;
    let page = text(get(&test_db, "/D2", Some(ALICE)).await).await;
    for expected in [
        r#"</a> mentioned this in <a href="/W81" class="phui-handle" data-sigil="hovercard" data-meta="0_"#,
        ">W81 Wide: Read &lt;Me&gt;</a>.",
        r#"</a> mentioned this in <a href="/W82" class="phui-handle handle-status-closed" data-sigil="hovercard" data-meta="0_"#,
    ] {
        assert!(page.contains(expected), "{expected} not in {page}");
    }
    // PHP hides the mentions by objects alice can't see.
    assert!(!page.contains("/W83"), "{page}");
    assert!(!page.contains("/D3"), "{page}");
    assert_eq!(page.matches(" mentioned this in ").count(), 2, "{page}");
    // Once she can see them, the mentions show.
    test_db
        .execute(
            "UPDATE `{ns}_dashboard`.dashboard_panel SET viewPolicy = 'users' WHERE id = 83; \
             UPDATE `{ns}_differential`.differential_revision SET viewPolicy = 'users' \
             WHERE id = 3",
        )
        .await;
    let page = text(get(&test_db, "/D2", Some(ALICE)).await).await;
    assert!(page.contains(">W83 Secret</a>."), "{page}");
    assert!(page.contains(">D3: Three</a>."), "{page}");
    // A viewer who can't use Dashboards gets every panel policy filtered
    // (`canViewerUseQueryApplication()`): PHP hides their mentions.
    let dashboards_hidden = [(
        "phabricator.application-settings",
        serde_json::json!({"PHID-APPS-PhabricatorDashboardApplication": {"policy": {"view": "no-one"}}}),
    )];
    let page = text(get_configured(&test_db, "/D2", Some(ALICE), &dashboards_hidden).await).await;
    assert!(!page.contains("/W8"), "{page}");
    assert!(page.contains(">D3: Three</a>."), "{page}");
    assert_eq!(page.matches(" mentioned this in ").count(), 1, "{page}");

    test_db.drop_databases().await;
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the page, then the older events it hides and their fallbacks"
)]
async fn the_revision_page_hides_what_came_before_the_viewers_comment() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    // Four more comments, the first of them alice's.
    for (id, author, text) in [
        (32, ALICE_PHID, "Second."),
        (33, BOB_PHID, "Third."),
        (34, BOB_PHID, "Fourth."),
        (35, BOB_PHID, "Fifth."),
    ] {
        let date = (id - 30) * 1000;
        test_db
            .execute(&format!(
                "INSERT INTO `{{ns}}_differential`.differential_transaction (id, phid, \
                   authorPHID, objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, \
                   transactionType, oldValue, newValue, contentSource, metadata, dateCreated, \
                   dateModified) VALUES \
                 ({id}, 'PHID-XACT-DREV-comment{id}', '{author}', 'PHID-DREV-two', 'public', \
                   '{author}', 'PHID-XCMT-comment{id}', 1, 'core:comment', 'null', 'null', \
                   '{{\"source\":\"web\"}}', '{{}}', {date}, {date}); \
                 INSERT INTO `{{ns}}_differential`.differential_transaction_comment (phid, \
                   transactionPHID, authorPHID, viewPolicy, editPolicy, commentVersion, content, \
                   contentSource, isDeleted, dateCreated, dateModified, revisionPHID, \
                   changesetID, isNewFile, lineNumber, lineLength, fixedState, hasReplies, \
                   replyToCommentPHID, attributes) VALUES \
                 ('PHID-XCMT-comment{id}', 'PHID-XACT-DREV-comment{id}', '{author}', 'public', \
                   '{author}', 1, '{text}', '{{}}', 0, {date}, {date}, 'PHID-DREV-two', NULL, 0, \
                   0, 0, NULL, 0, NULL, '{{}}')"
            ))
            .await;
    }
    let response = get(&test_db, "/D2", Some(ALICE)).await;
    let page = text(response).await;
    assert!(
        page.contains(
            r#"<div class="phui-timeline-older-transactions-are-hidden" data-sigil="show-older-block">Changes from before your most recent comment are hidden. <a href="/transactions/showolder/PHID-DREV-two/?after=32&amp;quoteTargetID=UQ0_2&amp;quoteRef=D2" data-mustcapture="1" data-sigil="show-older-link">Show Older Changes</a></div>"#
        ),
        "{page}"
    );
    assert!(!page.contains("created this revision."), "{page}");
    assert!(page.contains("<p>Fifth.</p>"), "{page}");

    // "Show Older Changes" (`/transactions/showolder/`): the hidden events,
    // with the page's view data, as an Ajax answer without spacers around.
    let marker = "&quot;viewData&quot;:";
    let start = page.find(marker).unwrap() + marker.len();
    let end = start + page[start..].find('}').unwrap() + 1;
    let view_data = page[start..end].replace("&quot;", "\"");
    let query = |extra: &str| {
        format!(
            "/transactions/showolder/PHID-DREV-two/?{extra}viewData={}&__ajax__=1",
            form_urlencoded::byte_serialize(view_data.as_bytes()).collect::<String>()
        )
    };
    let older = text(
        get(
            &test_db,
            &query("after=32&quoteTargetID=UQ0_2&quoteRef=D2&"),
            Some(ALICE),
        )
        .await,
    )
    .await;
    assert!(
        older.starts_with(r#"for (;;);{"error":null,"payload":{"timeline":"#),
        "{older}"
    );
    assert!(older.contains("created this revision."), "{older}");
    assert!(!older.contains("Fifth."), "{older}");
    assert!(
        !older.contains("phui-timeline-older-transactions-are-hidden"),
        "{older}"
    );
    // Before a cursor: the newer events, without the hidden ones.
    let newer = text(
        get(
            &test_db,
            &query("before=32&quoteTargetID=UQ0_2&quoteRef=D2&"),
            Some(ALICE),
        )
        .await,
    )
    .await;
    assert!(newer.contains("Fifth."), "{newer}");
    assert!(!newer.contains("created this revision."), "{newer}");
    for (path, reason) in [
        (query("after=32&"), "timelines without quote targets"),
        (
            query("before=32&after=32&quoteTargetID=UQ0_2&quoteRef=D2&"),
            "two cursors",
        ),
        (
            query("after=9999&quoteTargetID=UQ0_2&quoteRef=D2&"),
            "a cursor outside the timeline",
        ),
        (
            "/transactions/showolder/PHID-DREV-two/?quoteTargetID=UQ0_2&quoteRef=D2&viewData=x"
                .to_owned(),
            "unusual view data",
        ),
        (
            "/transactions/showolder/PHID-DREV-two/?quoteTargetID=UQ0_2&quoteRef=D2&\
             viewData=%7B%22left%22%3A%221%22%7D"
                .to_owned(),
            "unusual view data",
        ),
        (
            "/transactions/showolder/PHID-PROJ-one/?quoteTargetID=&quoteRef=&viewData=%7B%7D"
                .to_owned(),
            "timelines of objects not ported",
        ),
    ] {
        let response = get(&test_db, &path, Some(ALICE)).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    let response = get(&test_db, &query("quoteTargetID=UQ0_2&quoteRef=D2&"), None).await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    // A revision which doesn't exist: PHP's 404 (`PhabricatorObjectQuery`
    // finds nothing), not a fallback.
    let response = get(
        &test_db,
        "/transactions/showolder/PHID-DREV-nosuchrevision/?quoteTargetID=UQ0_2&quoteRef=D2&\
         viewData=%7B%7D&__ajax__=1&__wflow__=true",
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    // A viewer who can't use Differential: the controller is
    // Transactions', and `loadObjects()` filters the revision query of an
    // application she can't use, so the revision isn't found: PHP's 404,
    // not the application's policy exception.
    let differential_hidden = [(
        "phabricator.application-settings",
        serde_json::json!({"PHID-APPS-PhabricatorDifferentialApplication": {"policy": {"view": "no-one"}}}),
    )];
    let response = get_configured(
        &test_db,
        &query("quoteTargetID=UQ0_2&quoteRef=D2&__wflow__=true&"),
        Some(ALICE),
        &differential_hidden,
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = get_configured(
        &test_db,
        &query("quoteTargetID=UQ0_2&quoteRef=D2&"),
        Some(ALICE),
        &differential_hidden,
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    test_db.drop_databases().await;
}

/// PHP's markup cache entry of `comment`: `output`, with `storage`.
fn markup_cache_entry(output: &str, storage: &[(&str, &str)]) -> String {
    let safe = |html: &str| {
        format!(
            "O:14:\"PhutilSafeHTML\":1:{{s:23:\"\0PhutilSafeHTML\0content\";s:{}:\"{html}\";}}",
            html.len()
        )
    };
    let mut stored = String::new();
    for (key, html) in storage {
        let _ = write!(stored, "s:{}:\"{key}\";{}", key.len(), safe(html));
    }
    format!(
        "a:3:{{s:6:\"output\";{}s:7:\"storage\";a:{}:{{{stored}}}s:8:\"metadata\";a:0:{{}}}}",
        safe(output),
        storage.len()
    )
}

#[tokio::test]
async fn the_revision_page_shows_the_code_and_navigation_php_cached() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    test_db
        .execute(
            "DELETE FROM `{ns}_differential`.differential_reviewer; \
             UPDATE `{ns}_differential`.differential_transaction_comment \
             SET content = 'See {nav icon=tags, name=Tags}:\n```lang=rust\nfn main() {}\n```'",
        )
        .await;
    // PHP renders navigation sequences as it marks the text up: without
    // its cache, they render anew, their icon's metadata numbered before
    // the views `restore()` renders (code blocks are highlighted as PHP
    // would, with Pygments).
    assert_page_contains(
        &test_db,
        "/D2",
        &[
            "<p>See <span class=\"remarkup-nav-sequence\"><span class=\"phui-tag-view \
             phui-tag-type-shade phui-tag-grey phui-tag-shade phui-tag-icon-view \"><span \
             class=\"phui-tag-core \"><span class=\"visual-only phui-icon-view phui-font-fa \
             fa-tags\" data-meta=\"",
        ],
    )
    .await;
    let highlighted = r#"<span class="k">fn</span> <span class="nf">main</span>() {}"#;
    let nav = r#"<span class="remarkup-nav-sequence"><span class="phui-tag-view phui-tag-type-shade phui-tag-grey phui-tag-shade phui-tag-icon-view "><span class="phui-tag-core "><span class="visual-only phui-icon-view phui-font-fa fa-tags" data-meta="0_99" aria-hidden="true"></span>Tags</span></span></span>"#;
    let entry = markup_cache_entry(
        &format!(
            "<p>See \x011Z:</p>\n\n<div class=\"remarkup-code-block\" data-code-lang=\"rust\" \
             data-sigil=\"remarkup-code-block\"><pre class=\"remarkup-code\">{highlighted}</pre>\
             </div>"
        ),
        &[("\x011Z", nav)],
    );
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_cache`.cache_markupcache (cacheKey, cacheData, metadata, \
               dateCreated, dateModified) VALUES \
             ('XCMT:PHID-XCMT-comment02@22@x', X'{}', '[]', 1, 1)",
            hex::encode(entry)
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/D2",
        &[
            &format!("<p>See {nav}:</p>"),
            &format!(r#"<pre class="remarkup-code">{highlighted}</pre>"#),
        ],
    )
    .await;

    // The summary is a `PHUIRemarkupView`: a one-off, cached under the
    // digests of its text and of its options (`array('toc' => null)`).
    let summary = "Summary {nav icon=tags, name=Tags}.";
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_differential`.differential_revision SET summary = '{summary}'"
        ))
        .await;
    let response = get(&test_db, "/D2", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "one-off markup PHP hasn't cached"
    );
    let key = format!(
        "remarkup({}, {})@22@1yD0jTAH5R.U",
        hash::digest_for_index(summary.as_bytes()),
        hash::digest_for_index(b"a:1:{s:3:\"toc\";N;}")
    );
    assert!(key.ends_with(", GsQsT4XwhXMx)@22@1yD0jTAH5R.U"), "{key}");
    let entry = markup_cache_entry("<p>Summary \x011Z.</p>", &[("\x011Z", nav)]);
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_cache`.cache_markupcache (cacheKey, cacheData, metadata, \
               dateCreated, dateModified) VALUES ('{key}', X'{}', '[]', 1, 1)",
            hex::encode(entry)
        ))
        .await;
    assert_page_contains(&test_db, "/D2", &[&format!("<p>Summary {nav}.</p>")]).await;

    // The typeahead's help is a one-off whose navigation sequences PHP
    // renders as it fills the cache (`preprocessText()`): the search icon
    // takes the page's first metadata ID, and the main menu's the next
    // ones, as on PHP's first visit (a cached help keeps the icon's ID
    // and numbers the menu from 0).
    let path = "/typeahead/help/DifferentialReviewerDatasource/";
    assert_page_contains(
        &test_db,
        path,
        &[
            "<span class=\"remarkup-nav-sequence\"><span class=\"phui-tag-view \
             phui-tag-type-shade phui-tag-grey phui-tag-shade phui-tag-icon-view \"><span \
             class=\"phui-tag-core \"><span class=\"visual-only phui-icon-view phui-font-fa \
             fa-search\" data-meta=\"0_0\" aria-hidden=\"true\"></span></span></span></span>",
            "phabricator-expand-application-menu\" data-sigil=\"jx-toggle-class\" \
             data-meta=\"0_1\"",
        ],
    )
    .await;
    test_db.drop_databases().await;
}

#[tokio::test]
async fn the_revision_page_renders_custom_policies_and_repositories() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    // Alice may see D2 but only bob may edit it; it needs review, from no
    // one; it is in an untracked Git repository.
    test_db
        .execute(&format!(
            "DELETE FROM `{{ns}}_differential`.differential_reviewer; \
             INSERT INTO `{{ns}}_policy`.policy (phid, rules, defaultAction, dateCreated, \
               dateModified) VALUES \
             ('PHID-PLCY-alicesees', '[{{\"action\":\"allow\",\"rule\":\
               \"PhabricatorUsersPolicyRule\",\"value\":[\"{ALICE_PHID}\"]}}]', 'deny', 1, 1), \
             ('PHID-PLCY-bobedits', '[{{\"action\":\"allow\",\"rule\":\
               \"PhabricatorUsersPolicyRule\",\"value\":[\"{BOB_PHID}\"]}}]', 'deny', 1, 1); \
             INSERT INTO `{{ns}}_repository`.repository (id, phid, name, callsign, \
               versionControlSystem, details, dateCreated, dateModified, viewPolicy, editPolicy, \
               pushPolicy) VALUES \
             (1, 'PHID-REPO-parity', 'Parity', NULL, 'git', \
               '{{\"tracking-enabled\":\"inactive\"}}', 1, 1, 'users', 'users', 'users'); \
             UPDATE `{{ns}}_differential`.differential_revision SET status = 'needs-review', \
               viewPolicy = 'PHID-PLCY-alicesees', editPolicy = 'PHID-PLCY-bobedits', \
               repositoryPHID = 'PHID-REPO-parity'; \
             UPDATE `{{ns}}_differential`.differential_diff SET \
               repositoryPHID = 'PHID-REPO-parity', sourceControlSystem = 'git', \
               sourceControlBaseRevision = '7b22790', sourceControlPath = '/', branch = 'HEAD'; \
             UPDATE `{{ns}}_differential`.differential_changeset \
               SET metadata = '{{\"line:first\":3}}' WHERE id = 21"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/D2",
        &[
            r#"<span class="visual-only phui-icon-view phui-font-fa fa-certificate bluegrey""#,
            r#"<a class="policy-link" href="/policy/explain/PHID-DREV-two/view/" data-sigil="workflow">Custom Policy</a>"#,
            r#"<div class="phui-info-view-body">This revision needs review, but there are no reviewers specified.</div>"#,
            // Without `CAN_EDIT`: disabled edit actions, the review actions.
            r#"class="phabricator-action-view phabricator-action-view-disabled phabricator-action-view-href action-has-icon" style=""><a href="/differential/revision/edit/2/" class="phabricator-action-view-item" data-sigil="workflow""#,
            r#"<option value="+">Add Action...</option><optgroup label="Review Actions"><option value="accept">Accept Revision</option><option value="reject">Request Changes</option></optgroup></select>"#,
            // The repository and branch of the diff, its base, the paths
            // in Diffusion and the symbols.
            r#"<dt class="phui-property-list-key">Repository </dt><dd class="phui-property-list-value"><a href="/diffusion/1/" class="phui-handle handle-status-closed">R1 Parity</a> </dd><dt class="phui-property-list-key">Branch </dt><dd class="phui-property-list-value">HEAD </dd>"#,
            r#"<td class="aphront-table-view-nodevice">7b22790</td>"#,
            "&quot;showPathURI&quot;:&quot;\\/diffusion\\/1\\/browse\\/master\\/src\\/a.c$3&quot;,\
             &quot;showDirectoryURI&quot;:&quot;\\/diffusion\\/1\\/browse\\/master\\/src\\/&quot;",
            "repository-crossreference",
            "&quot;lang&quot;:&quot;c&quot;,&quot;repositories&quot;:[&quot;PHID-REPO-parity&quot;]",
        ],
    )
    .await;
    // Her policy exception on the edit form lists the custom policy's
    // rules, as `rejectObject()` does for viewers who see the object.
    assert_page_contains(
        &test_db,
        "/differential/revision/edit/2/",
        &[
            r#"<div class="aphront-policy-rejection">You do not have permission to edit this object.</div>"#,
            r#"<li class="remarkup-list-item">This object has a custom policy controlling who can take this action.</li><li class="remarkup-list-item"><div class="phui-policy-section-view-rules"><p class="policy-transaction-detail-intro">These rules are processed in order:</p>"#,
            "If no rules match, <b>deny</b> all other users.</p></div></li>",
        ],
    )
    .await;
    // In a repository, an external editor setting gives the changesets
    // editor links.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user_preferences (phid, userPHID, preferences, \
               dateCreated, dateModified, builtinKey) VALUES \
             ('PHID-PSET-alice', '{ALICE_PHID}', '{{\"editor\":\"txmt://open/?url=%f\"}}', 1, \
               1, NULL)"
        ))
        .await;
    let response = get(&test_db, "/D2", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "an external editor setting");
    test_db
        .execute("DELETE FROM `{ns}_user`.user_preferences")
        .await;
    // Without changesets, the table of contents has no data.
    test_db
        .execute("DELETE FROM `{ns}_differential`.differential_changeset")
        .await;
    assert_page_contains(
        &test_db,
        "/D2",
        &[r#"<tr class="no-data"><td colspan="2">No data available.</td></tr>"#],
    )
    .await;
    // A revision which doesn't broadcast yet is tagged as a draft, can't
    // be accepted, and its comment form says nobody is notified.
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_revision \
             SET properties = '{\"draft.broadcast\":false}'",
        )
        .await;
    let page = text(get(&test_db, "/D2", Some(ALICE)).await).await;
    assert!(page.contains("phui-tag-pink"));
    assert!(page.contains(
        "This revision is currently a draft. You can leave comments, but no one will be \
         notified until the revision is submitted for review."
    ));
    assert!(!page.contains("&quot;accept&quot;"));
    test_db.drop_databases().await;
}

#[tokio::test]
async fn the_revision_page_renders_single_user_policies() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    // A single user's view policy: the user's full name and icon.
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_differential`.differential_revision SET viewPolicy = '{ALICE_PHID}'"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/D2",
        &[
            r#"<span class="visual-only phui-icon-view phui-font-fa fa-user bluegrey""#,
            r#"<a class="policy-link" href="/policy/explain/PHID-DREV-two/view/" data-sigil="workflow">alice (Alice Liddell)</a>"#,
        ],
    )
    .await;
    // A user who doesn't exist (PHP's "Unknown Object" handle) is PHP's.
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_differential`.differential_revision \
             SET viewPolicy = 'PHID-USER-nobody', authorPHID = '{ALICE_PHID}'"
        ))
        .await;
    let response = get(&test_db, "/D2", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "policies other than global and custom ones"
    );
    test_db.drop_databases().await;
}

/// `wip/diffusion-tail-8` review: a transaction or comment whose view
/// policy is "users" is hidden from logged-out visitors by PHP's filter.
/// The revision page stops before its timeline for them ("logged out"
/// whenever a row isn't public); "Show Older Changes" reads the timeline,
/// which leaves such rows, a cursor on one, and one just past the page to
/// PHP for visitors (a signed-in viewer still gets Rust's answer).
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the page, the older events, the cursor and the page's edge"
)]
async fn visitors_leave_users_only_transactions_to_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_revision SET viewPolicy = 'public' \
             WHERE id = 2; \
             INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1)",
        )
        .await;
    let response = get_logged_out(&test_db, "/D2", None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    let marker = "&quot;viewData&quot;:";
    let start = page.find(marker).unwrap() + marker.len();
    let end = start + page[start..].find('}').unwrap() + 1;
    let view_data = page[start..end].replace("&quot;", "\"");
    let older = |extra: &str| {
        format!(
            "/transactions/showolder/PHID-DREV-two/?{extra}quoteTargetID=UQ0_2&quoteRef=D2&\
             viewData={}&__ajax__=1",
            form_urlencoded::byte_serialize(view_data.as_bytes()).collect::<String>()
        )
    };
    let response = get_logged_out(&test_db, &older(""), None).await;
    assert_eq!(
        (response.status(), response.headers().get(FALLBACK_HEADER)),
        (StatusCode::OK, None)
    );
    for (table, reason) in [
        (
            "differential_transaction_comment",
            "comments with custom policies",
        ),
        (
            "differential_transaction",
            "transactions with custom policies",
        ),
    ] {
        test_db
            .execute(&format!(
                "UPDATE `{{ns}}_differential`.{table} SET viewPolicy = 'users'"
            ))
            .await;
        let response = get_logged_out(&test_db, "/D2", None).await;
        assert_eq!(fallback_reason(&response), "logged out", "{table}");
        let response = get_logged_out(&test_db, &older(""), None).await;
        assert_eq!(fallback_reason(&response), reason, "{table}");
        let response = get(&test_db, "/D2", Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::OK, "{table}");
        let response = get(&test_db, &older(""), Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::OK, "{table}");
        test_db
            .execute(&format!(
                "UPDATE `{{ns}}_differential`.{table} SET viewPolicy = 'public'"
            ))
            .await;
    }
    // A cursor on a row visitors can't see (PHP's pager doesn't load it).
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_transaction SET viewPolicy = 'users' \
             WHERE id = 31",
        )
        .await;
    let response = get_logged_out(&test_db, &older("after=31&"), None).await;
    assert_eq!(fallback_reason(&response), "a cursor outside the timeline");
    let response = get(&test_db, &older("after=31&"), Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    // The row just past a full page (100 events): PHP's policy-aware pager skips one the
    // visitor can't see to tell whether there are older events.
    let rows = (49..=150)
        .map(|id| {
            let policy = if id == 49 { "users" } else { "public" };
            format!(
                "({id}, 'PHID-XACT-DREV-page{id:05}', '{BOB_PHID}', 'PHID-DREV-two', \
                 '{policy}', '{BOB_PHID}', NULL, 0, 'core:create', 'null', 'null', \
                 '{{\"source\":\"web\"}}', '{{\"core.create\":true}}', {id}, {id})"
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    test_db
        .execute(&format!(
            "DELETE FROM `{{ns}}_differential`.differential_transaction WHERE id IN (30, 31); \
             DELETE FROM `{{ns}}_differential`.differential_transaction_comment; \
             INSERT INTO `{{ns}}_differential`.differential_transaction (id, phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, \
               transactionType, oldValue, newValue, contentSource, metadata, dateCreated, \
               dateModified) VALUES {rows}"
        ))
        .await;
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_transaction SET viewPolicy = 'public' \
             WHERE id = 49",
        )
        .await;
    let response = get_logged_out(&test_db, &older("after=150&"), None).await;
    assert_eq!(
        (response.status(), response.headers().get(FALLBACK_HEADER)),
        (StatusCode::OK, None)
    );
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_transaction SET viewPolicy = 'users' \
             WHERE id = 49",
        )
        .await;
    let response = get_logged_out(&test_db, &older("after=150&"), None).await;
    assert_eq!(
        fallback_reason(&response),
        "transactions with custom policies"
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn visitors_paths_panel_follows_the_global_default() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_revision SET viewPolicy = 'public' \
             WHERE id = 2; \
             INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1)",
        )
        .await;
    // Without a global default, the visitor's panel is hidden, as PHP's.
    let response = get_logged_out(&test_db, "/D2", None).await;
    let reason = response
        .headers()
        .get(FALLBACK_HEADER)
        .map(|value| value.to_str().unwrap().to_owned());
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    // A global default showing it (`getUserSetting()` reads the global
    // settings for a viewer without a PHID): PHP's.
    test_db
        .execute(
            "INSERT INTO `{ns}_user`.user_preferences (phid, userPHID, preferences, \
               dateCreated, dateModified, builtinKey) VALUES \
             ('PHID-PSET-global', NULL, '{\"nav-collapsed\":true}', 1, 1, 'global')",
        )
        .await;
    let response = get_logged_out(&test_db, "/D2", None).await;
    assert_eq!(
        fallback_reason(&response),
        "a global default showing visitors the paths panel"
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn the_settings_pages_render_in_both_styles() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_conduit`.conduit_token (objectPHID, tokenType, token, expires, \
               dateCreated, dateModified) VALUES \
             ('{ALICE_PHID}', 'api', 'api-abcdefghijklmnop', NULL, {created}, 1)",
            created = NOW - 3_600,
        ))
        .await;
    let selected = |panel: &str| {
        format!(
            "phui-list-item-selected\"><a href=\"/settings/user/alice/page/{panel}/\" \
             class=\"phui-list-item-href\""
        )
    };
    let header = r#"<span class="phui-header-header">Edit Settings: alice</span>"#;
    for (path, title, expected) in [
        (
            "/settings/user/alice/",
            "Date and Time",
            vec![
                header.to_owned(),
                selected("datetime"),
                r#"<optgroup label="UTC+1">"#.to_owned(),
                r#"<option selected="selected" value="">Default (UTC)</option>"#.to_owned(),
                r#"<span class="phui-crumb-name"> Personal Settings</span>"#.to_owned(),
                r#"<input type="hidden" name="editEngine" value="true" />"#.to_owned(),
            ],
        ),
        (
            "/settings/user/alice/page/editor/",
            "External Editor",
            vec![
                selected("editor"),
                r#"<input type="text" name="editor" id="UQ0_0" />"#.to_owned(),
                "phui-object-box-collapsed".to_owned(),
                "<td class=\"center\"><tt>%f</tt></td>".to_owned(),
                "has-icon has-text disabled phui-button-default".to_owned(),
            ],
        ),
        (
            "/settings/user/alice/page/emailpreferences/",
            "Email Preferences",
            vec![
                r#"<form class="" method="POST">"#.to_owned(),
                r#"<div class="psb"><select name="mailtags[differential-comment]">"#.to_owned(),
                "aphront-form-control-static".to_owned(),
                "Save Preferences".to_owned(),
            ],
        ),
        (
            "/settings/user/alice/page/email/",
            "Email Addresses",
            vec![
                r#"<tr class="highlighted"><td class="wide">alice@example.com</td>"#.to_owned(),
                r#"<a class="button small disabled">Primary</a>"#.to_owned(),
                r#"<span class="phui-crumb-name"> Email Addresses</span>"#.to_owned(),
            ],
        ),
        (
            "/settings/user/alice/page/multifactor/",
            "Multi-Factor Auth",
            vec![
                "<td colspan=\"7\">You haven&#039;t added any authentication factors to your \
                 account yet.</td>"
                    .to_owned(),
            ],
        ),
        (
            "/settings/user/alice/page/apitokens/",
            "Conduit API Tokens",
            vec![
                r#"<a href="/conduit/token/edit/1/" data-sigil="workflow">api-abcd...</a>"#
                    .to_owned(),
                "<td class=\"right\">Never</td>".to_owned(),
                r#"role="button" tabindex="-1" data-sigil="workflow">"#.to_owned(),
            ],
        ),
        (
            "/settings/user/alice/page/sessions/",
            "Sessions",
            vec![
                r#"<a href="/p/alice/" class="phui-handle phui-link-person">alice</a>"#.to_owned(),
                r#"<a class="small button button-grey disabled">Current</a>"#.to_owned(),
            ],
        ),
    ] {
        let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
        assert_both_styles(&test_db, path, title, &expected).await;
    }
    test_db.drop_databases().await;
}

/// `PhabricatorNotificationQuery`'s cursor query has no `withUserPHIDs()`:
/// a story the viewer may see, which someone else was notified of, is a
/// valid cursor for her list; a key nobody was notified of is not.
#[tokio::test]
async fn notification_cursors_are_anyones_notifications() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    insert_revision_stories(&test_db).await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_feed`.feed_storynotification (userPHID, primaryObjectPHID, \
               chronologicalKey, hasViewed) \
             SELECT '{BOB_PHID}', 'PHID-DREV-one', chronologicalKey, 0 \
             FROM `{{ns}}_feed`.feed_storydata"
        ))
        .await;
    let sql = format!(
        "SELECT MAX(chronologicalKey) FROM {}",
        test_db.database().table("feed", "feed_storydata")
    );
    let key: u64 = phab_db::sqlx::query_scalar::<_, u64>(&sql)
        .fetch_one(test_db.database().pool())
        .await
        .unwrap();
    let error =
        "does not identify a valid object in query &quot;PhabricatorNotificationQuery&quot;";
    for path in [
        format!("/notification/?after={key}"),
        format!("/notification/query/all/?before={key}"),
        format!("/notification/query/unread/?after={key}"),
    ] {
        let response = get(&test_db, &path, Some(ALICE)).await;
        let status = response.status();
        let page = text(response).await;
        assert_eq!(status, StatusCode::OK, "{path}: {page}");
        assert!(!page.contains(error), "{path}: {page}");
        assert!(page.contains("You have no"), "{path}: {page}");
    }
    let response = get(
        &test_db,
        &format!("/notification/?after={}", key + 1),
        Some(ALICE),
    )
    .await;
    let status = response.status();
    let page = text(response).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains(error), "{page}");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn notifications_and_flags_render_in_both_styles() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    for path in ["/notification/", "/notification/query/unread/"] {
        let title = if path.ends_with("unread/") {
            "Query: Unread Notifications"
        } else {
            "Query: All Notifications"
        };
        let no_data = if path.ends_with("unread/") {
            "You have no unread notifications."
        } else {
            "You have no notifications."
        };
        assert_both_styles(
            &test_db,
            path,
            title,
            &[
                &format!(
                    r#"<div class="phui-box pm phabricator-notification-list"><div class="phabricator-notification no-notifications">{no_data}</div></div>"#
                ),
                r#"has-icon has-text disabled phui-button-default msl phui-header-action-link" href="/notification/clear/" role="button" data-sigil="workflow">"#,
                r#"type="checkbox" name="unread" value="1""#,
            ],
        )
        .await;
    }
    let response = get(&test_db, "/notification/?unread=1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "a search query");

    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_flag`.flag (ownerPHID, type, objectPHID, reasonPHID, color, \
               note, dateCreated, dateModified) VALUES \
             ('{ALICE_PHID}', 'DREV', 'PHID-DREV-one', '{ALICE_PHID}', 3, 'Read <this>', {NOW}, \
               {NOW})"
        ))
        .await;
    for path in ["/flag/", "/flag/view/all/"] {
        assert_both_styles(
            &test_db,
            path,
            "\u{2690} Query: Flagged",
            &[
                r#"<div class="phabricator-flag-icon phabricator-flag-color-3"></div>"#,
                "D1: One &lt;b&gt;",
                "Read &lt;this&gt;",
                r#"<label class="phabricator-flag-select-label"><span style="background-image: url("#,
                r#"<option selected="selected" value="0">All Object Types</option>"#,
            ],
        )
        .await;
    }
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_flag`.flag (ownerPHID, type, objectPHID, reasonPHID, color, \
               note, dateCreated, dateModified) VALUES \
             ('{ALICE_PHID}', 'PROJ', 'PHID-PROJ-alpha', '{ALICE_PHID}', 1, '', {NOW}, {NOW})"
        ))
        .await;
    let response = get(&test_db, "/flag/", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "flags of objects other than revisions"
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn file_herald_and_repository_lists_render_in_both_styles() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    let upload_target = r#"<div id="phabricator-global-drag-and-drop-upload-instructions" class="phabricator-global-upload-instructions" style="display: none;">"#;
    assert_both_styles(
        &test_db,
        "/file/",
        "\u{21ea} Query: Authored",
        &[
            "<div class=\"phui-info-view-body\">No data.</div>",
            upload_target,
            r#"<span class="phui-crumbs-action-name">Upload File</span>"#,
            r#"<option selected="selected" value="true">Show Only Manually Uploaded Files</option>"#,
        ],
    )
    .await;
    assert_both_styles(
        &test_db,
        "/file/query/all/",
        "\u{21ea} Query: All",
        &[
            r#"<span class="phui-oi-objname" data-sigil="ungrabbable">F1</span> <a href="/file/info/PHID-FILE-brief/" class="phui-oi-link" title="briefcase.png">briefcase.png</a>"#,
            "Uploaded on ",
            upload_target,
        ],
    )
    .await;
    for path in ["/herald/", "/herald/query/all/"] {
        let title = if path == "/herald/" {
            "\u{263f} Query: Authored"
        } else {
            "\u{263f} Query: All"
        };
        assert_both_styles(
            &test_db,
            path,
            title,
            &[
                "<div class=\"phui-info-view-body\">No rules found.</div>",
                r#"<span class="phui-crumbs-action-name">Create Herald Rule</span>"#,
                r#"<span class="phui-list-item-name">Test Console</span>"#,
                r#"name="contentTypes[]" value="differential""#,
            ],
        )
        .await;
    }
    for path in ["/diffusion/", "/diffusion/query/all/"] {
        let title = if path == "/diffusion/" {
            "Query: Active Repositories"
        } else {
            "Query: All Repositories"
        };
        assert_both_styles(
            &test_db,
            path,
            title,
            &[
                "<div class=\"phui-info-view-body\">No repositories found for this query.</div>",
                r#"<a href="/diffusion/edit/nocreate/" class="phui-crumbs-action phui-crumbs-action-disabled" data-sigil="workflow">"#,
                "fa-plus-square lightgreytext",
                r#"<span class="phui-list-item-name">Browse Identities</span>"#,
            ],
        )
        .await;
    }
    for path in [
        "/file/?after=0",
        "/file/?after=1&before=2",
        "/diffusion/?status=open",
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST, "{path}");
    }
    // The default query with parameters is Rust's (`wip/ranking-leftovers`).
    for path in ["/file/?order=oldest", "/herald/?order=oldest"] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
    }
    // The pager's cursor pages are Rust's.
    let response = get(&test_db, "/file/?after=1", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    // Dates as `strtotime()` reads them: "<n> days ago" too; others PHP's.
    for path in [
        "/file/?createdStart=7%20days%20ago",
        "/file/?createdStart=2%20weeks%20ago&createdEnd=2026-01-01",
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "{path}: {}",
            fallback_reason(&response)
        );
    }
    let response = get(&test_db, "/file/?createdStart=next%20monday", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "dates Rust doesn't parse like PHP"
    );
    test_db.drop_databases().await;
}

/// Workflow requests of settings panels (a click `JX.Workflow` posts):
/// the edit engine's dialog of a form panel, the page of the others in
/// the request's metadata block; unknown panel keys PHP's 404; the
/// settings list and the global defaults of users.
#[tokio::test]
async fn settings_workflows_unknown_panels_and_global_defaults_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    let token = alice_csrf_token(&test_db).await;
    let workflow = [
        ("__wflow__", "true"),
        ("__ajax__", "true"),
        ("__metablock__", "1"),
        ("__csrf__", token.as_str()),
    ];
    let response = post(
        &test_db,
        "/settings/user/alice/page/diff/",
        &workflow,
        Some(&token),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let dialog = without_csrf_tokens(&ajax_dialog(response).await);
    assert!(
        dialog.starts_with(
            "<form action=\"/settings/user/alice/page/diff/\" method=\"POST\" \
             class=\"aphront-dialog-view  aphront-dialog-view-width-full \
             aphront-dialog-view-standalone\" role=\"dialog\" data-sigil=\"jx-dialog\"><input \
             type=\"hidden\" name=\"__csrf__\" value=\"B@\" /><input type=\"hidden\" \
             name=\"__form__\" value=\"1\" /><input type=\"hidden\" name=\"__dialog__\" \
             value=\"1\" /><div class=\"aphront-dialog-head\"><div class=\"phui-header-shell \
             \"><h1 class=\"phui-header-view\"><div class=\"phui-header-row\"><div \
             class=\"phui-header-col2\"><span class=\"phui-header-header\">Diff \
             Preferences</span></div><div class=\"phui-header-col3\"></div></div></h1></div></div>\
             <div class=\"aphront-dialog-body grouped\"><div class=\"phui-form-view\"><input \
             type=\"hidden\" name=\"editEngine\" value=\"true\" /><div \
             class=\"aphront-form-instructions\">"
        ),
        "{dialog}"
    );
    assert!(
        dialog.contains("<select name=\"diff-unified\" id=\"UQ1_0\">"),
        "{dialog}"
    );
    assert!(
        dialog.ends_with(
            "</div></div><div class=\"aphront-dialog-tail grouped\"><button name=\"__submit__\" \
             type=\"submit\" data-sigil=\"__default__\" data-meta=\"1_0\">Save \
             Changes</button></div></form>"
        ),
        "{dialog}"
    );
    // A list panel: its page, in the metadata block of the request.
    let response = post(
        &test_db,
        "/settings/user/alice/page/email/",
        &workflow,
        Some(&token),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(
        page.starts_with(
            "<!DOCTYPE html><html><head><meta charset=\"UTF-8\" /><title>Email Addresses</title>"
        ),
        "{page}"
    );
    assert!(page.contains("data-meta=\"1_0\""), "{page}");
    assert!(!page.contains("data-meta=\"0_"), "{page}");
    // Anything else posted with it (a dialog's save, a panel's action) is
    // PHP's.
    let mut save = workflow.to_vec();
    save.push(("__form__", "1"));
    let response = post(
        &test_db,
        "/settings/user/alice/page/diff/",
        &save,
        Some(&token),
    )
    .await;
    assert_eq!(fallback_reason(&response), "a workflow request");
    test_db.drop_databases().await;
}

/// `wip/people-tail-5`: the `search` page of the settings edit engine (a
/// template panel outside users' menus): Date and Time selected in the
/// menu, the Search Scope form, whose options are the global queries of
/// the global search the viewer enabled; its dialog; saves of a global
/// query, and PHP's refusal of a query of the viewer's own.
#[tokio::test]
async fn the_search_settings_page_renders_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    let path = "/settings/user/alice/page/search/";
    assert_page_contains(
        &test_db,
        path,
        &[
            "<title>Search</title>",
            r#"<li class="phui-list-item-view phui-list-item-type-link phui-list-item-has-icon phui-list-item-selected"><a href="/settings/user/alice/page/datetime/" class="phui-list-item-href""#,
            r#"<a href="/settings/user/alice/page/search/" class="phui-crumb-view"><span class="phui-crumb-name"> Personal Settings</span> </a>"#,
            r#"<span class="phui-header-header">Edit Settings: alice</span>"#,
            r#"<span class="phui-header-header">Search</span>"#,
            r#"<form class="" action="/settings/user/alice/page/search/" method="POST">"#,
            "<p>Choose the default behavior of the global search in the main menu.</p>",
            r#"<label class="aphront-form-label" for="UQ0_0">Search Scope</label><div class="aphront-form-input"><select name="search-scope" id="UQ0_0"><option selected="selected" value="">Default (All Documents)</option><option value="all">All Documents</option><option value="application">Current Application</option><option value="open">Open Documents</option></select>"#,
        ],
    )
    .await;
    // A global query is offered, the viewer's own and a builtin she
    // disabled aren't.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_search`.search_namedquery (userPHID, engineClassName, \
               queryName, queryKey, dateCreated, dateModified, isBuiltin, isDisabled, sequence) \
             VALUES ('scope.global', 'PhabricatorSearchApplicationSearchEngine', 'Zebra <b>', \
               'zebra0000000', 1, 1, 0, 0, 0), \
             ('{ALICE_PHID}', 'PhabricatorSearchApplicationSearchEngine', 'Mine', \
               'mine00000000', 1, 1, 0, 0, 0), \
             ('{ALICE_PHID}', 'PhabricatorSearchApplicationSearchEngine', 'Open Documents', \
               'open', 1, 1, 1, 1, 0)"
        ))
        .await;
    assert_page_contains(
        &test_db,
        path,
        &[
            r#"<option value="application">Current Application</option><option value="zebra0000000">Zebra &lt;b&gt;</option></select>"#,
        ],
    )
    .await;
    // Its dialog, as the edit engine answers a workflow click.
    let token = alice_csrf_token(&test_db).await;
    let workflow = [
        ("__wflow__", "true"),
        ("__ajax__", "true"),
        ("__metablock__", "1"),
        ("__csrf__", token.as_str()),
    ];
    let response = post(&test_db, path, &workflow, Some(&token)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let dialog = ajax_dialog(response).await;
    assert!(
        dialog.contains(r#"<span class="phui-header-header">Search</span>"#),
        "{dialog}"
    );
    assert!(dialog.contains("<select name=\"search-scope\""), "{dialog}");
    // A save of a global query; a query of her own is PHP's refusal.
    let save = |scope: &'static str| {
        [
            ("__form__", "1"),
            (
                "__csrf__",
                Box::leak(token.clone().into_boxed_str()) as &str,
            ),
            ("editEngine", "true"),
            ("search-scope", scope),
        ]
    };
    let response = post_on_host(&test_db, path, &save("zebra0000000")).await;
    assert_eq!(response.status(), StatusCode::FOUND, "{response:?}");
    assert_eq!(
        response.headers()[header::LOCATION],
        format!("{BASE}settings/user/alice/page/search/")
    );
    let stored = || async {
        text_rows(
            &test_db,
            "SELECT CAST(preferences AS CHAR) FROM `{ns}_user`.user_preferences",
        )
        .await
    };
    let saved = stored().await;
    assert!(
        saved
            .iter()
            .any(|row| row.contains("\"search-scope\":\"zebra0000000\"")),
        "{saved:?}"
    );
    let response = post_on_host(&test_db, path, &save("mine00000000")).await;
    assert_eq!(fallback_reason(&response), "settings PHP refuses");
    assert_eq!(stored().await, saved);
    test_db.drop_databases().await;
}

/// Unknown panel keys (PHP's 404), the settings list's queries, the global
/// defaults and the invites' list of users and administrators.
/// A post of the invite form as alice, a user or an administrator
/// (`admin`): nothing written.
async fn invite_form_posts(test_db: &TestDatabase, admin: bool) {
    // `wip/people-tail-6` review: a form post of the invite form, refused
    // before anything is read or written.
    // (The test schema has no `auth_invite`: the user's log and saved
    // queries stand for what a post could write.)
    let invites = "SELECT CONCAT((SELECT COUNT(*) FROM `{ns}_user`.user_log), '/', \
                   (SELECT COUNT(*) FROM `{ns}_search`.search_savedquery)) AS line";
    let before = rows(test_db, invites).await;
    let token = alice_csrf_token(test_db).await;
    let send = [
        ("__form__", "1"),
        ("__csrf__", token.as_str()),
        ("emails", "someone@example.com"),
        ("message", ""),
    ];
    let response = post(test_db, "/people/invite/send/", &send, None).await;
    if admin {
        // An administrator's post: PHP's form, which mails invites.
        assert_eq!(fallback_reason(&response), "the invites of an install");
    } else {
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    assert_eq!(rows(test_db, invites).await, before);
}

#[tokio::test]
async fn settings_lists_global_defaults_and_invites_of_users_and_administrators() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    // Keys of no panel: the edit engine's 404; the pages of the edit
    // engine outside the menu are PHP's.
    for key in [
        "bogus",
        "notifications",
        "conpherence",
        "vcspassword",
        "password",
    ] {
        let response = get(
            &test_db,
            &format!("/settings/user/alice/page/{key}/"),
            Some(ALICE),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{key}");
        assert!(
            text(response)
                .await
                .contains("<title>404 Not Found</title>")
        );
    }
    let response = get(&test_db, "/settings/user/alice/page/extra/", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "a settings edit page outside the menu"
    );
    let response = get(&test_db, "/settings/user/alice/page/external/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "this settings panel");
    // Users' settings list: their own settings, whatever the query.
    for path in ["/settings/query/all/", "/settings/query/advanced/"] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::FOUND, "{path}");
        assert_eq!(
            response.headers()[header::LOCATION],
            format!("{BASE}settings/user/alice/")
        );
        // PHP's redirect, which the parity scripts compare.
        assert_eq!(response.headers()["x-phab-style"], "phabricator", "{path}");
    }
    // The global defaults: the policy exception of a preferences object
    // without a PHID, which only administrators edit.
    for path in [
        "/settings/builtin/global/",
        "/settings/builtin/global/page/display/",
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let page = text(response).await;
        assert!(
            page.contains("<title>You Shall Not Pass: Unknown Object (VOID)</title>"),
            "{page}"
        );
        assert!(
            page.contains(
                "<div class=\"aphront-policy-rejection\">You do not have permission to edit this \
                 object.</div><div class=\"aphront-capability-details\">Users with the &quot;Can \
                 Edit&quot; capability:</div><ul class=\"remarkup-list\"><li \
                 class=\"remarkup-list-item\">Administrators can take this action.</li><li \
                 class=\"remarkup-list-item\"></li><li class=\"remarkup-list-item\"></li></ul>"
            ),
            "{page}"
        );
    }
    // The invites' list is for administrators: users get PHP's 403; so is
    // the invite form (`wip/people-tail-6`).
    for path in [
        "/people/invite/",
        "/people/invite/query/all/",
        "/people/invite/send/",
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
        assert!(
            text(response)
                .await
                .contains("<title>403 Forbidden</title>")
        );
    }
    let response = post(
        &test_db,
        "/people/invite/",
        &[("__wflow__", "true"), ("__ajax__", "true")],
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    invite_form_posts(&test_db, false).await;
    // Administrators: their list and the settings list's other queries are
    // PHP's (the global defaults' form is Rust's since
    // `wip/people-tail-5`).
    test_db
        .execute("UPDATE `{ns}_user`.user SET isAdmin = 1 WHERE userName = 'alice'")
        .await;
    for path in ["/people/invite/", "/people/invite/send/"] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(
            fallback_reason(&response),
            "the invites of an install",
            "{path}"
        );
    }
    invite_form_posts(&test_db, true).await;
    test_db.drop_databases().await;
}

/// `wip/people-tail-5`: the empty advanced searches of the settings list
/// and of the activity logs, as an administrator (alice).
async fn administrators_empty_advanced_searches(test_db: &TestDatabase) {
    // The settings list's empty advanced search, which PHP saves; a
    // builtin's form is PHP's.
    let response = get(test_db, "/settings/query/advanced/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    for expected in [
        "<title>Query: Advanced Search</title>",
        r#"<span class="phui-crumbs-action-name">Create Global Defaults</span>"#,
        r#"<form class="" action="/settings/query/advanced/" method="POST">"#,
        r#"<select name="order""#,
    ] {
        assert!(page.contains(expected), "{expected}: {page}");
    }
    assert!(!page.contains("Personal Account Settings"), "{page}");
    assert_eq!(
        rows(
            test_db,
            "SELECT parameters AS line FROM `{ns}_search`.search_savedquery \
             WHERE engineClassName = 'PhabricatorUserPreferencesSearchEngine'",
        )
        .await,
        [r#"{"ids":[],"phids":[],"order":null}"#]
    );
    let response = get(test_db, "/settings/query/advanced/?query=all", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    // `wip/search-tail-6`: the "Saved Queries" pages of both.
    for (path, expected) in [
        ("/settings/query/edit/", r#"href="/settings/query/all/""#),
        (
            "/people/logs/query/edit/",
            r#"href="/people/logs/query/all/""#,
        ),
    ] {
        let response = get(test_db, path, Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let page = text(response).await;
        assert!(page.contains("Saved Queries</title>"), "{path}: {page}");
        assert!(page.contains(expected), "{path}: {page}");
    }
    // The activity logs' empty advanced search, saved once; a builtin's
    // form is PHP's.
    for _ in 0..2 {
        let response = get(test_db, "/people/logs/query/advanced/", Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let page = text(response).await;
        for expected in [
            "<title>\u{265f} Query: Advanced Search</title>",
            r#"<form class="" action="/people/logs/query/advanced/" method="POST">"#,
            r#"<input name="userPHIDs" class="jx-tokenizer-input""#,
        ] {
            assert!(page.contains(expected), "{expected}: {page}");
        }
    }
    assert_eq!(
        rows(
            test_db,
            "SELECT parameters AS line FROM `{ns}_search`.search_savedquery \
             WHERE engineClassName = 'PhabricatorPeopleLogSearchEngine'",
        )
        .await,
        [
            r#"{"userPHIDs":[],"actorPHIDs":[],"actions":[],"ip":"","sessions":[],"createdStart":null,"createdEnd":null,"ids":[],"phids":[],"order":null}"#
        ]
    );
    let response = get(
        test_db,
        "/people/logs/query/advanced/?query=all",
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
}

/// `wip/people-tail-5` review: what users who aren't administrators get
/// of the new pages: the global defaults' policy exception (search and
/// display), the activity logs' 403 and the settings list's redirect
/// without saving any query, and another user's search page refused,
/// page and save, nothing written.
#[tokio::test]
async fn users_get_the_refusals_of_the_new_settings_pages() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    for path in [
        "/settings/builtin/global/page/search/",
        "/settings/builtin/global/page/display/",
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let page = text(response).await;
        assert!(
            page.contains("<title>You Shall Not Pass: Unknown Object (VOID)</title>"),
            "{path}: {page}"
        );
        assert!(!page.contains("Edit Global Settings"), "{path}");
    }
    let response = get(&test_db, "/people/logs/query/advanced/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let response = get(&test_db, "/settings/query/advanced/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        response.headers()[header::LOCATION],
        format!("{BASE}settings/user/alice/")
    );
    assert_eq!(
        rows(
            &test_db,
            "SELECT CAST(COUNT(*) AS CHAR) AS line FROM `{ns}_search`.search_savedquery",
        )
        .await,
        ["0"]
    );
    let before = rows(
        &test_db,
        "SELECT CAST(COUNT(*) AS CHAR) AS line FROM `{ns}_user`.user_preferences",
    )
    .await;
    let response = get(&test_db, "/settings/user/bob/page/search/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        text(response)
            .await
            .contains("<title>You Shall Not Pass: bob</title>")
    );
    let token = alice_csrf_token(&test_db).await;
    let response = post_on_host(
        &test_db,
        "/settings/user/bob/page/search/",
        &[
            ("__form__", "1"),
            ("editEngine", "true"),
            ("search-scope", "application"),
            ("__csrf__", token.as_str()),
        ],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        text(response)
            .await
            .contains("<title>You Shall Not Pass: bob</title>")
    );
    let after = rows(
        &test_db,
        "SELECT CAST(COUNT(*) AS CHAR) AS line FROM `{ns}_user`.user_preferences",
    )
    .await;
    assert_eq!(before, after);
    test_db.drop_databases().await;
}

/// What the global defaults leave to PHP: Email Preferences, keys outside
/// the template menu, the modern style, saves and workflow requests
/// (nothing written).
async fn global_defaults_left_to_php(test_db: &TestDatabase) {
    for (path, reason) in [
        (
            "/settings/builtin/global/page/emailpreferences/",
            "global default settings",
        ),
        (
            "/settings/builtin/global/page/ssh/",
            "global default settings",
        ),
        (
            "/settings/builtin/global/page/extra/",
            "global default settings",
        ),
    ] {
        let response = get(test_db, path, Some(ALICE)).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    let response = get(test_db, "/settings/builtin/global/", Some(ALICE_MODERN)).await;
    assert_eq!(fallback_reason(&response), "global default settings");
    let token = alice_csrf_token(test_db).await;
    let before = rows(
        test_db,
        "SELECT preferences AS line FROM `{ns}_user`.user_preferences ORDER BY id",
    )
    .await;
    for fields in [
        vec![
            ("__form__", "1"),
            ("editEngine", "true"),
            ("titles", "glyph"),
            ("__csrf__", token.as_str()),
        ],
        vec![("__wflow__", "true"), ("__ajax__", "true")],
    ] {
        let response = post(
            test_db,
            "/settings/builtin/global/page/display/",
            &fields,
            None,
        )
        .await;
        assert_eq!(fallback_reason(&response), "global default settings");
    }
    let after = rows(
        test_db,
        "SELECT preferences AS line FROM `{ns}_user`.user_preferences ORDER BY id",
    )
    .await;
    assert_eq!(before, after);
}

/// `wip/people-tail-5`: the administrators' form of the global defaults:
/// the template panels' menu (no account panels, the search page), the
/// edit engine's "Global Defaults" crumb and header, the stored global
/// values (none before a save) with the settings' own defaults, and a
/// cancel button. Saves, workflow requests, the modern style, Email
/// Preferences and other keys are PHP's.
#[tokio::test]
async fn administrators_see_the_global_defaults_form() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    test_db
        .execute("UPDATE `{ns}_user`.user SET isAdmin = 1 WHERE userName = 'alice'")
        .await;
    record_setup_issues(&test_db, "[]", NOW - 10).await;
    let cancel = r#"<a class="button button-grey has-text icon-last phui-button-default " href="/settings/" role="button"><div class="phui-button-text">Cancel</div></a>"#;
    for (path, title) in [
        ("/settings/builtin/global/", "Date and Time"),
        ("/settings/builtin/global/page/datetime/", "Date and Time"),
        (
            "/settings/builtin/global/page/display/",
            "Display Preferences",
        ),
        ("/settings/builtin/global/page/search/", "Search"),
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "{path}: {:?}",
            response.headers().get("x-phab-fallback")
        );
        assert_eq!(response.headers()["x-phab-style"], "phabricator");
        let page = text(response).await;
        let key = if path == "/settings/builtin/global/" {
            "datetime"
        } else {
            path.trim_end_matches('/').rsplit('/').next().unwrap()
        };
        for expected in [
            format!("<title>{title}</title>"),
            format!(
                r#"<a href="/settings/builtin/global/page/{key}/" class="phui-crumb-view"><span class="phui-crumb-name"> Global Defaults</span> </a>"#
            ),
            r#"<span class="phui-header-header">Edit Global Settings</span>"#.to_owned(),
            format!(r#"<form class="" action="{path}" method="POST">"#),
            cancel.to_owned(),
            r#"<a href="/settings/builtin/global/page/search/" class="phui-list-item-href" data-sigil="">"#.to_owned(),
        ] {
            assert!(page.contains(&expected), "{path}: {expected}: {page}");
        }
        for absent in ["/settings/builtin/global/page/ssh/", "Edit Settings: alice"] {
            assert!(!page.contains(absent), "{path}: {absent}");
        }
    }
    administrators_empty_advanced_searches(&test_db).await;
    // The stored values, under the settings' own defaults; alice's own
    // aren't the global ones.
    test_db
        .execute(
            "INSERT INTO `{ns}_user`.user_preferences (phid, userPHID, preferences, \
               dateCreated, dateModified, builtinKey) VALUES \
             ('PHID-PSET-global', NULL, '{\"titles\":\"text\"}', 1, 1, 'global'), \
             ('PHID-PSET-alice', 'PHID-USER-alice', '{\"titles\":\"glyph\"}', 1, 1, NULL)",
        )
        .await;
    let page = text(
        get(
            &test_db,
            "/settings/builtin/global/page/display/",
            Some(ALICE),
        )
        .await,
    )
    .await;
    assert!(
        page.contains(
            r#"<option value="">Default (Use Unicode Glyphs: ⚙)</option><option value="glyph">Use Unicode Glyphs: ⚙</option><option selected="selected" value="text">"#
        ),
        "{page}"
    );
    global_defaults_left_to_php(&test_db).await;
    test_db.drop_databases().await;
}

/// The administrators' settings list (the builtin query): its search form
/// posts back to the page's own path, as PHP's `getRequestURI()`.
#[tokio::test]
async fn the_settings_list_of_administrators_posts_to_its_own_path() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    test_db
        .execute("UPDATE `{ns}_user`.user SET isAdmin = 1 WHERE userName = 'alice'")
        .await;
    record_setup_issues(&test_db, "[]", NOW - 10).await;
    for path in ["/settings/", "/settings/query/all/"] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let page = text(response).await;
        assert!(
            page.contains(&format!(
                "<form class=\"\" action=\"{path}\" method=\"POST\">"
            )),
            "{path}: {page}"
        );
    }
    test_db.drop_databases().await;
}

/// What the settings pages leave to PHP after the security review: stored
/// global defaults (PHP's exception names them) and multipart posts.
#[tokio::test]
async fn settings_stored_global_defaults_and_multipart_posts_go_to_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    // Stored global defaults: PHP's exception names them ("Settings N").
    test_db
        .execute(
            "INSERT INTO `{ns}_user`.user_preferences (phid, userPHID, preferences, \
               dateCreated, dateModified, builtinKey) VALUES ('PHID-PSET-global', NULL, \
               '{}', 1, 1, 'global')",
        )
        .await;
    for path in [
        "/settings/builtin/global/",
        "/settings/builtin/global/page/display/",
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(
            fallback_reason(&response),
            "global default settings",
            "{path}"
        );
    }
    // A multipart post (whose fields aren't read) to a list panel: PHP's,
    // which may run one of its actions.
    let response = post_as(
        &test_db,
        "/settings/user/alice/page/email/",
        ALICE,
        (
            "multipart/form-data; boundary=x",
            &[("__form__", "1"), ("new", "true")],
        ),
        None,
    )
    .await;
    assert_eq!(fallback_reason(&response), "an action of a settings panel");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn settings_pages_php_draws_differently_go_to_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    // The panels' actions and other query strings go to PHP.
    let response = get(
        &test_db,
        "/settings/user/alice/page/sessions/?x=1",
        Some(ALICE),
    )
    .await;
    assert_eq!(fallback_reason(&response), "a query string");
    let response = get(
        &test_db,
        "/settings/user/alice/page/email/?new=true",
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    // The page after a saved form (the submit cookie): PHP's notice, with
    // its icon, and the cookie cleared.
    let response = get(
        &test_db,
        "/settings/user/alice/page/editor/",
        Some(&format!("{ALICE}; phfrm=edit-engine%2Fsettings.settings")),
    )
    .await;
    assert_eq!(
        fallback_reason(&response),
        "a submit cookie on a host without cookies"
    );
    let response = get_with_host(
        &test_db,
        "/settings/user/alice/page/editor/",
        &format!("{ALICE}; phfrm=edit-engine%2Fsettings.settings"),
    )
    .await;
    assert_eq!(
        response.headers()[header::SET_COOKIE],
        "phfrm=deleted; expires=Thu, 01 Jan 1970 00:00:01 GMT; Max-Age=0; path=/; \
         domain=phab-rust-1.tail153c3.ts.net; HttpOnly"
    );
    let page = text(response).await;
    assert!(
        page.contains(
            "<div class=\"phui-info-view phui-info-severity-notice grouped \
             phui-info-has-icon \"><div class=\"phui-info-view-icon\"><span \
             class=\"visual-only phui-icon-view phui-font-fa fa-info-circle phui-info-icon\" \
             data-meta=\"0_0\" aria-hidden=\"true\"></span></div><div \
             class=\"phui-info-view-body\">Changes saved.</div></div>"
        ),
        "{page}"
    );
    // `wip/people-tail-6`: an unsafe monospaced font, PHP's form again
    // with its message, the posted values and the font marked.
    let token = alice_csrf_token(&test_db).await;
    let response = post_on_host(
        &test_db,
        "/settings/user/alice/page/display/",
        &[
            ("__form__", "1"),
            ("__csrf__", &token),
            ("editEngine", "true"),
            ("monospaced", "12px <b>"),
            ("titles", "text"),
        ],
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{:?}",
        response.headers().get("x-phab-fallback")
    );
    assert_eq!(response.headers()["x-phab-style"], "phabricator");
    let page = text(response).await;
    for expected in [
        "Monospaced font value &quot;12px &lt;b&gt;&quot; is unsafe. You may only enter \
         letters, numbers, spaces, commas, periods, hyphens, forward slashes, and double \
         quotes<",
        ">Monospaced Font<span class=\"aphront-form-error\">Invalid</span></label>",
        "<input type=\"text\" name=\"monospaced\" value=\"12px &lt;b&gt;\"",
        "<option selected=\"selected\" value=\"text\">",
    ] {
        assert!(page.contains(expected), "{expected}: {page}");
    }
    assert_eq!(page.matches(">Invalid</span></label>").count(), 1, "{page}");
    // An editor pattern which no longer validates: whether PHP warns
    // depends on its settings cache.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user_preferences (phid, userPHID, preferences, \
               dateCreated, dateModified, builtinKey) VALUES \
             ('PHID-PSET-alice', '{ALICE_PHID}', '{{\"editor\":\"nope://%f\"}}', 1, 1, NULL)"
        ))
        .await;
    let response = get(&test_db, "/settings/user/alice/page/editor/", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "an editor pattern which doesn't validate"
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn temporary_tokens_and_activity_logs_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_auth`.auth_temporarytoken (tokenResource, tokenType, \
               tokenExpires, tokenCode, userPHID, properties) VALUES \
             ('{ALICE_PHID}', 'login:onetime', 4000000000, 'a', '{ALICE_PHID}', '{{}}'), \
             ('{ALICE_PHID}', 'login:password', 1, 'b', '{ALICE_PHID}', '{{}}'), \
             ('{ALICE_PHID}', 'other<&>', 4000000000, 'c', '{ALICE_PHID}', '{{}}'); \
             INSERT INTO `{{ns}}_user`.user_log (id, actorPHID, userPHID, action, oldValue, \
               newValue, details, dateCreated, dateModified, remoteAddr, session) VALUES \
             (7, '{ALICE_PHID}', '{ALICE_PHID}', 'login', 'null', 'null', '[]', {NOW}, {NOW}, \
               '10.0.0.1', 'abcdefghij'), \
             (8, NULL, 'PHID-USER-someone', 'logout', 'null', 'null', '[]', {NOW}, {NOW}, \
               '10.0.0.9', 'zzzzzz')"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/settings/user/alice/page/tokens/",
        &[
            r#"<td class="wide">other&lt;&amp;&gt;</td>"#,
            r#"<td class="wide">Password Reset Token</td><td class="right">Expired</td><td class="action"><a class="small button button-grey disabled">Revoke</a></td>"#,
            r#"<td class="wide">One-Time Login Token</td>"#,
            r#"<a href="/auth/token/revoke/1/" class="small button button-grey" data-sigil="workflow">Revoke</a>"#,
            r#"href="/auth/token/revoke/all/" role="button" data-sigil="workflow">"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/settings/user/alice/page/activity/",
        &[
            r#"<td>7</td><td class="wide"><a href="/people/logs/7/">Login</a></td>"#,
            r#"<td>10.0.0.1</td><td class="n">abcdef</td>"#,
            r#"<div class="phui-box ml "><div class="phui-pager-view"></div></div>"#,
        ],
    )
    .await;
    // The modern style has no page for temporary tokens (by rule); the
    // activity logs are its settings table.
    let response = get(
        &test_db,
        "/settings/user/alice/page/tokens/",
        Some(ALICE_MODERN),
    )
    .await;
    assert_eq!(fallback_reason(&response), "the temporary tokens panel");
    let response = get(
        &test_db,
        "/settings/user/alice/page/activity/",
        Some(ALICE_MODERN),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(page.contains("<h2>Account Activity Logs</h2>"), "{page}");
    assert!(
        page.contains(
            "<td>7</td>\n          <td class=\"wide\"><a href=\"/people/logs/7/\">Login</a></td>"
        ),
        "{page}"
    );
    assert!(page.contains("<td>10.0.0.1</td>"), "{page}");
    assert!(page.contains("<td><code>abcdef</code></td>"), "{page}");
    assert!(!page.contains("phui-box"), "{page}");
    // Another user's entry isn't Alice's to see.
    assert!(!page.contains("/people/logs/8/"), "{page}");
    assert!(!page.contains("10.0.0.9"), "{page}");
    test_db.drop_databases().await;
}

/// A global rule naming a project alice can't see and a repository,
/// which bob subscribed to and alice muted, edited by bob; alice's
/// personal rule; a rule with a transaction not ported; an object
/// rule; a rule alice flagged.
async fn insert_herald_rules(test_db: &TestDatabase) {
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
               hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
               projectPathKey, properties, subtype, primarySlug) VALUES \
             (3, 'Hush', 'PHID-PROJ-hush', 'x', 1, 1, '0', 'no-one', 'users', 'users', \
               'project', 'red', 'k', 0, 0, 0, 'c', 0, 'k003', '{{}}', 'default', 'hush'); \
             INSERT INTO `{{ns}}_repository`.repository (id, phid, name, callsign, \
               repositorySlug, versionControlSystem, details, dateCreated, dateModified, \
               viewPolicy, editPolicy, pushPolicy) VALUES \
             (1, 'PHID-REPO-parity', 'Parity', 'PAR', NULL, 'git', \
               '{{\"tracking-enabled\":\"active\"}}', 1, 1, 'users', 'users', 'users'); \
             INSERT INTO `{{ns}}_herald`.herald_rule (id, name, authorPHID, contentType, \
               mustMatchAll, configVersion, dateCreated, dateModified, repetitionPolicy, ruleType, \
               phid, isDisabled, triggerObjectPHID) VALUES \
             (1, 'Tag <b>', '{BOB_PHID}', 'differential', 1, 38, 1, 1, 'every', 'global', \
               'PHID-HRUL-one', 0, NULL), \
             (2, 'Mine', '{ALICE_PHID}', 'differential', 0, 38, 1, 1, 'first', 'personal', \
               'PHID-HRUL-two', 0, NULL), \
             (3, 'Subscribed', '{BOB_PHID}', 'differential', 1, 38, 1, 1, 'every', 'global', \
               'PHID-HRUL-three', 0, NULL), \
             (4, 'Object', '{BOB_PHID}', 'differential', 1, 38, 1, 1, 'every', 'object', \
               'PHID-HRUL-four', 0, 'PHID-PROJ-alpha'), \
             (5, 'Flagged', '{BOB_PHID}', 'differential', 1, 38, 1, 1, 'every', 'global', \
               'PHID-HRUL-five', 0, NULL); \
             INSERT INTO `{{ns}}_herald`.herald_condition (id, ruleID, fieldName, fieldCondition, \
               value) VALUES \
             (1, 1, 'differential.revision.title', 'contains', '\"zz<b>\"'), \
             (2, 1, 'projects', 'any', '[\"PHID-PROJ-alpha\",\"PHID-PROJ-hush\"]'), \
             (3, 1, 'differential.revision.repository', 'isany', '[\"PHID-REPO-parity\"]'), \
             (4, 2, 'rule', 'conditions', '\"PHID-HRUL-one\"'), \
             (5, 3, 'always', 'unconditionally', 'null'), \
             (6, 5, 'always', 'unconditionally', 'null'); \
             INSERT INTO `{{ns}}_herald`.herald_action (id, ruleID, action, target) VALUES \
             (1, 1, 'subscribers.add', '[\"{ALICE_PHID}\"]'), \
             (2, 2, 'differential.reviewers.self.add', 'null'), \
             (3, 3, 'nothing', 'null'), \
             (4, 5, 'nothing', 'null'); \
             INSERT INTO `{{ns}}_herald`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-HRUL-one', 21, '{BOB_PHID}', 1, 0), \
             ('PHID-HRUL-one', 68, '{ALICE_PHID}', 1, 0); \
             INSERT INTO `{{ns}}_flag`.flag (ownerPHID, type, objectPHID, reasonPHID, color, \
               note, dateCreated, dateModified) VALUES \
             ('{ALICE_PHID}', 'HRUL', 'PHID-HRUL-five', '{ALICE_PHID}', 0, '', 1, 1); \
             INSERT INTO `{{ns}}_herald`.herald_ruletransaction (phid, authorPHID, objectPHID, \
               viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, oldValue, \
               newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             ('PHID-XACT-HRUL-1', '{BOB_PHID}', 'PHID-HRUL-one', 'public', '{BOB_PHID}', NULL, \
               0, 'core:create', 'null', 'null', '{{\"source\":\"web\",\"params\":[]}}', \
               '{{\"core.create\":true}}', 10, 10), \
             ('PHID-XACT-HRUL-2', '{BOB_PHID}', 'PHID-HRUL-one', 'public', '{BOB_PHID}', NULL, \
               0, 'herald:name', 'null', '\"Tag\"', '{{\"source\":\"web\",\"params\":[]}}', \
               '{{\"core.create\":true}}', 10, 10), \
             ('PHID-XACT-HRUL-3', '{BOB_PHID}', 'PHID-HRUL-one', 'public', '{BOB_PHID}', NULL, \
               0, 'herald:name', '\"Tag\"', '\"Tag <b>\"', \
               '{{\"source\":\"web\",\"params\":[]}}', '{{}}', 1000, 1000), \
             ('PHID-XACT-HRUL-4', '{BOB_PHID}', 'PHID-HRUL-three', 'public', '{BOB_PHID}', \
               NULL, 0, 'core:subscribers', '[]', '[]', '{{\"source\":\"web\",\"params\":[]}}', \
               '{{}}', 10, 10)"
        ))
        .await;
}

#[tokio::test]
async fn herald_rules_render_in_both_styles() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    insert_herald_rules(&test_db).await;
    assert_both_styles(
        &test_db,
        "/H1",
        "\u{263f} Tag &lt;b&gt;",
        &[
            r#"<span class="phui-crumb-name"> H1</span>"#,
            r#"<span class="phui-header-header"><span class="visual-only phui-icon-view phui-font-fa fa-bullhorn phui-header-icon" data-meta="0_"#,
            r#"<a class="policy-link" href="/policy/explain/PHID-HRUL-one/view/" data-sigil="workflow">All Users</a>"#,
            "Revision title contains zz&lt;b&gt;</div>",
            r#"Project tags include any of <span class=""><a href="/tag/alpha/" class="phui-handle" data-sigil="hovercard""#,
            "aria-hidden=\"true\"></span>Restricted Project</span></span></div>",
            r#"Repository is any of <span class=""><a href="/diffusion/PAR/" class="phui-handle" data-sigil="hovercard""#,
            ">rPAR Parity</a></span></div>",
            r#"Add subscribers: <span class=""><a href="/p/alice/" class="phui-handle phui-link-person" data-sigil="hovercard""#,
            // Only administrators manage global rules.
            r#"<a href="/herald/edit/1/" class="phabricator-action-view-item" data-sigil="workflow">"#,
            "Unmute Notifications",
            "Subscribe</button>",
            r#"<a href="/p/bob/" class="phui-handle phui-link-person">bob</a>"#,
            "</a> created this object.",
            r#"</a> renamed this rule from <span class="phui-timeline-value">Tag</span> to <span class="phui-timeline-value">Tag &lt;b&gt;</span>."#,
            r#"<div class="phui-timeline-event-view the-worlds-end"></div>"#,
        ],
    )
    .await;
    // The modern page doesn't render "Another Herald rule".
    assert_page_contains(
        &test_db,
        "/H2",
        &[
            r#"<dt class="phui-property-list-key">Author </dt><dd class="phui-property-list-value"><a href="/p/alice/" class="phui-handle phui-link-person">alice</a> </dd>"#,
            r#"Another Herald rule matches: <span class=""><a href="/H1" class="phui-handle" data-sigil="hovercard""#,
            "Take these actions the first time this rule matches:",
            "Automatically Subscribed",
            r#"<a href="/herald/edit/2/" class="phabricator-action-view-item">"#,
        ],
    )
    .await;
    for (path, reason) in [
        // "updated subscribers...", which only previews show.
        ("/H3", "an unusual subscribers transaction"),
        (
            "/H4",
            "object Herald rules of objects other than repositories",
        ),
        ("/H5", "flagged objects"),
        ("/H1?__x=1", "query parameters"),
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    test_db.drop_databases().await;
}

/// `wip/herald-tail-4`: the pages and edit forms of rules of the other
/// adapters (commits, Herald rules, outbound mail): their fields, the
/// value maps' names, the actions' targets; personal rules of others stay
/// hidden as before.
#[tokio::test]
async fn herald_rules_of_other_adapters_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_herald`.herald_rule (id, name, authorPHID, contentType, \
               mustMatchAll, configVersion, dateCreated, dateModified, repetitionPolicy, ruleType, \
               phid, isDisabled, triggerObjectPHID) VALUES \
             (6, 'Commits', '{BOB_PHID}', 'commit', 0, 38, 1, 1, 'first', 'global', \
               'PHID-HRUL-six', 0, NULL), \
             (7, 'Rules', '{BOB_PHID}', 'HeraldRuleAdapter', 1, 38, 1, 1, 'every', 'global', \
               'PHID-HRUL-seven', 1, NULL), \
             (8, 'My mail', '{BOB_PHID}', 'PhabricatorMailOutboundMailHeraldAdapter', 1, 38, 1, \
               1, 'every', 'personal', 'PHID-HRUL-eight', 0, NULL); \
             INSERT INTO `{{ns}}_herald`.herald_condition (id, ruleID, fieldName, fieldCondition, \
               value) VALUES \
             (1, 6, 'diffusion.commit.message', 'contains', '\"secret<b>\"'), \
             (2, 6, 'diffusion.commit.enormous', 'true', 'null'), \
             (3, 7, 'adapter', 'isany', '[\"commit\",\"differential\"]'), \
             (4, 7, 'rule-type', '!isany', '[\"personal\"]'), \
             (5, 8, 'mail.message.subject', 'contains', '\"[Request]\"'); \
             INSERT INTO `{{ns}}_herald`.herald_action (id, ruleID, action, target) VALUES \
             (1, 6, 'diffusion.auditors.add', '[\"{ALICE_PHID}\"]'), \
             (2, 6, 'comment', '\"Please **audit**.\"'), \
             (3, 7, 'nothing', 'null'), \
             (4, 8, 'routing.self.email', 'null')"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/H6",
        &[
            "Commit message contains secret&lt;b&gt;</div>",
            "Change is enormous is true",
            r#"Add auditors: <span class=""><a href="/p/alice/" class="phui-handle phui-link-person" data-sigil="hovercard""#,
            "Add comment: Please **audit**.",
            "Take these actions the first time this rule matches:",
            "When any of these conditions are met:",
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/H7",
        &[
            "Content type is any of Commits, Differential Revisions</div>",
            "Rule type is not any of Personal</div>",
        ],
    )
    .await;
    // Bob's personal rule: anyone sees it (`getMostOpenPolicy()`).
    assert_page_contains(
        &test_db,
        "/H8",
        &["Subject contains [Request]</div>", "Deliver as email."],
    )
    .await;
    // The edit forms, for administrators: the tokens of the value maps.
    test_db
        .execute("UPDATE `{ns}_user`.user SET isAdmin = 1 WHERE userName = 'alice'")
        .await;
    record_setup_issues(&test_db, "[]", NOW - 60).await;
    assert_page_contains(
        &test_db,
        "/herald/edit/7/",
        &[
            "Edit Herald Rule: Rules</title>",
            r"&quot;conditions&quot;:{&quot;0&quot;:[&quot;adapter&quot;,&quot;isany&quot;,{&quot;commit&quot;:[null,null,&quot;commit&quot;,null,&quot;Commits&quot;],&quot;differential&quot;:[null,null,&quot;differential&quot;,null,&quot;Differential Revisions&quot;]}]",
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/herald/edit/6/",
        &[
            "Edit Herald Rule: Commits</title>",
            r"[&quot;comment&quot;,&quot;Please **audit**.&quot;]",
        ],
    )
    .await;
    test_db.drop_databases().await;
}

#[tokio::test]
async fn herald_rule_timelines_and_change_details() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    insert_herald_rules(&test_db).await;
    // The older events of its timeline, as "Show Older Changes" loads
    // them: the events alone.
    let response = get(
        &test_db,
        "/transactions/showolder/PHID-HRUL-one/?__ajax__=1&__metablock__=1&viewData=%5B%5D",
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    assert!(
        body.starts_with("for (;;);{\"error\":null,\"payload\":{\"timeline\":"),
        "{body}"
    );
    assert!(body.contains("renamed this rule from"), "{body}");
    assert!(!body.contains("the-worlds-end"), "{body}");
    // A page after a cursor, a transaction of the rule: those before it,
    // without a link (the timeline fits in a page).
    let response = get(
        &test_db,
        "/transactions/showolder/PHID-HRUL-one/?__ajax__=1&__metablock__=1&after=3",
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    assert!(!body.contains("show-older-link"), "{body}");
    for path in [
        // A cursor which isn't a transaction of the rule.
        "/transactions/showolder/PHID-HRUL-one/?__ajax__=1&after=999",
        "/transactions/showolder/PHID-HRUL-four/?__ajax__=1",
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST, "{path}");
    }
    // The change details of an edit of the rule: its JSON, old and new.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_herald`.herald_ruletransaction (phid, authorPHID, objectPHID, \
               viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, oldValue, \
               newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             ('PHID-XACT-HRUL-5', '{BOB_PHID}', 'PHID-HRUL-one', 'public', '{BOB_PHID}', NULL, \
               0, 'herald:edit', '{{\"match_all\":true,\"conditions\":[]}}', \
               '{{\"match_all\":false,\"conditions\":[]}}', \
               '{{\"source\":\"web\",\"params\":[]}}', '{{}}', 2000, 2000)"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/transactions/detail/PHID-XACT-HRUL-5/",
        &[
            "<title>Change Details</title>",
            r#"<a href="/H1" class="phui-crumb-view"#,
            "&quot;match_all&quot;: true,",
            "&quot;match_all&quot;: false,",
        ],
    )
    .await;
    let response = get(
        &test_db,
        "/transactions/detail/PHID-XACT-HRUL-4/",
        Some(ALICE),
    )
    .await;
    assert_eq!(fallback_reason(&response), "change details not ported");
    test_db.drop_databases().await;
}

/// Git repositories without branches: R1, with a commit and a description
/// (no default branch), and `empty`, without commits; the builtin image of
/// repositories.
async fn insert_repositories(test_db: &TestDatabase) {
    let code = phab_app_project::typeahead::builtin_file_key("repo/code.png").unwrap();
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_repository`.repository (id, phid, name, callsign, \
               repositorySlug, versionControlSystem, details, dateCreated, dateModified, \
               viewPolicy, editPolicy, pushPolicy, localPath) VALUES \
             (1, 'PHID-REPO-parity', 'Parity <i>', NULL, NULL, 'git', \
               '{{\"tracking-enabled\":\"inactive\",\"description\":\"A **git** mirror\"}}', 1, \
               1, 'users', 'users', 'users', '/nowhere/1/'), \
             (2, 'PHID-REPO-empty', 'Empty', NULL, 'empty', 'git', \
               '{{\"tracking-enabled\":\"active\"}}', 1, 1, 'users', 'users', 'users', \
               '/nowhere/2/'); \
             INSERT INTO `{{ns}}_repository`.repository_commit (id, repositoryID, phid, \
               commitIdentifier, epoch, auditStatus, summary, importStatus, authorPHID) VALUES \
             (1, 1, 'PHID-CMIT-one', '9f1c2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c', 1, 'none', \
               'One', 1035, NULL); \
             INSERT INTO `{{ns}}_file`.file (id, phid, name, mimeType, byteSize, storageEngine, \
               storageFormat, storageHandle, dateCreated, dateModified, secretKey, metadata, \
               mailKey, viewPolicy, builtinKey) VALUES \
             (2, 'PHID-FILE-code', 'repo_code.png', 'image/png', 1, 'blob', 'raw', '2', 1, 1, \
               'keycxxxxxxxxxxxxxxxx', '{{\"builtin\":\"{code}\",\"canCDN\":true}}', 'k', \
               'public', '{code}')"
        ))
        .await;
}

/// `wip/diffusion-tail-7`'s pages: the sync logs (none), repository
/// creation (the chooser and the Git form) for an administrator, the
/// repository picture form, the Policies and Symbols pages of the
/// repository form, the identity form's builtin form; what stays PHP's.
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one fixture: each page, then what stays PHP's"
)]
async fn diffusion_tail_7_pages_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_repositories(&test_db).await;
    // Sync logs: none, the empty table; a sync event is PHP's.
    let page = text(get(&test_db, "/diffusion/synclog/", Some(ALICE)).await).await;
    for fragment in [
        "<title>Query: All Sync Logs</title>",
        r#"<th class="n">Sync</th><th>Repository</th><th>Device</th><th>From Device</th><th class="n">Version</th><th class="n">From Version</th><th class="wide right">Result</th><th class="n">Code</th><th class="right">Date</th><th class="n right">Sync Wait</th></tr><tr class="no-data"><td colspan="10">No data available.</td></tr></table>"#,
    ] {
        assert!(page.contains(fragment), "{fragment}\n{page}");
    }
    let page = text(get(&test_db, "/diffusion/synclog/query/advanced/", Some(ALICE)).await).await;
    assert!(
        page.contains("&quot;placeholder&quot;:&quot;Type a repository name...&quot;"),
        "{page}"
    );
    for path in [
        "/diffusion/synclog/?x=1",
        "/diffusion/synclog/query/nowhere/",
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST, "{path}");
    }
    let response = get(&test_db, "/diffusion/synclog/", Some(ALICE_MODERN)).await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST, "modern");
    test_db
        .execute(
            "INSERT INTO `{ns}_repository`.repository_syncevent (phid, repositoryPHID, \
               epoch, devicePHID, fromDevicePHID, deviceVersion, fromDeviceVersion, resultType, \
               resultCode, syncWait, properties) VALUES ('PHID-SYNC-a', 'PHID-REPO-parity', 1, 'PHID-ALMD-a', \
               'PHID-ALMD-b', 1, 1, 'sync', 0, 0, '{}')",
        )
        .await;
    let response = get(&test_db, "/diffusion/synclog/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "sync events");
    // Creation: alice can't create repositories (PHP's policy exception,
    // a 200 in this style, as before); as an administrator, the chooser and the Git form once
    // PHP stored the builtin images.
    let page = text(get(&test_db, "/diffusion/edit/", Some(ALICE)).await).await;
    assert!(
        page.contains("You do not have permission to create new repositories."),
        "{page}"
    );
    test_db
        .execute("UPDATE `{ns}_user`.user SET isAdmin = 1 WHERE userName = 'alice'")
        .await;
    // The chrome of administrators counts the setup issues PHP recorded.
    record_setup_issues(&test_db, "[]", NOW - 60).await;
    let response = get(&test_db, "/diffusion/edit/", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "a builtin image PHP would create"
    );
    let mut rows = Vec::new();
    for (index, name) in [
        "repo/repo-git.png",
        "repo/repo-svn.png",
        "repo/repo-hg.png",
        "repo/building.png",
        "repo/cloud.png",
        "repo/commit.png",
        "repo/database.png",
        "repo/desktop.png",
        "repo/gears.png",
        "repo/globe.png",
        "repo/locked.png",
        "repo/microchip.png",
        "repo/mobile.png",
        "repo/repo.png",
        "repo/servers.png",
    ]
    .iter()
    .enumerate()
    {
        let key = phab_app_project::typeahead::builtin_file_key(name).unwrap();
        rows.push(format!(
            "({id}, 'PHID-FILE-repo-{index}', '{file}', 'image/png', 1, 'blob', 'raw', '1', 1, \
             1, 'keyxxxxxxxxxxxxxxxxx', '{{}}', 'k', 'public', '{key}')",
            id = 100 + index,
            file = name.replace('/', "_"),
        ));
    }
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_file`.file (id, phid, name, mimeType, byteSize, storageEngine, \
               storageFormat, storageHandle, dateCreated, dateModified, secretKey, metadata, \
               mailKey, viewPolicy, builtinKey) VALUES {}",
            rows.join(", ")
        ))
        .await;
    for path in ["/diffusion/edit/", "/diffusion/edit/form/default/"] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::OK, "{response:?}");
        let page = text(response).await;
        for fragment in [
            "<title>Choose Repository Type</title>".to_owned(),
            format!(
                r#"<a href="{path}?vcs=git" class="phui-action-panel-hitarea"><span class="phui-action-panel-header">Create Git Repository</span>"#
            ),
            "repo_repo-hg.png".to_owned(),
        ] {
            assert!(page.contains(&fragment), "{fragment}\n{page}");
        }
    }
    for path in [
        "/diffusion/edit/?vcs=git",
        "/diffusion/edit/form/default/?vcs=git",
    ] {
        let page = text(get(&test_db, path, Some(ALICE)).await).await;
        let action = path.split('?').next().unwrap();
        for fragment in [
            "<title>Create Repository</title>".to_owned(),
            format!(r#"<form class="" action="{action}" method="POST">"#),
            r#"<input type="hidden" name="vcs" value="git" />"#.to_owned(),
            r#"<label class="aphront-form-label" for="UQ0_6">Tags"#.to_owned(),
        ] {
            assert!(page.contains(&fragment), "{fragment}\n{page}");
        }
    }
    for (path, reason) in [
        ("/diffusion/edit/?vcs=hg", "Mercurial repositories"),
        ("/diffusion/edit/?vcs=svn", "creation pages with parameters"),
        (
            "/diffusion/edit/nocreate/",
            "Diffusion pages Rust doesn't draw",
        ),
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    let response = get(&test_db, "/diffusion/edit/", Some(ALICE_MODERN)).await;
    assert_eq!(
        fallback_reason(&response),
        "Diffusion pages Rust doesn't draw"
    );
    // A configured creation form is PHP's.
    test_db
        .execute(
            "INSERT INTO `{ns}_search`.search_editengineconfiguration (id, phid, engineKey, \
               builtinKey, name, viewPolicy, properties, isDisabled, isDefault, dateCreated, \
               dateModified, isEdit, createOrder, editOrder, subtype) VALUES \
             (1, 'PHID-FORM-1', 'diffusion.repository', 'default', 'Create Repository', \
               'users', '{}', 0, 1, 1, 1, 1, 0, 0, 'default')",
        )
        .await;
    let response = get(&test_db, "/diffusion/edit/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "configured repository forms");
    test_db
        .execute("DELETE FROM `{ns}_search`.search_editengineconfiguration")
        .await;
    // The picture form: the builtin pictures, then the default one.
    let page = text(get(&test_db, "/diffusion/picture/1/", Some(ALICE)).await).await;
    for fragment in [
        "<title>Edit Picture</title>",
        "Edit Repository Picture</span>",
        "Supported formats: jpg, png, gif",
        "PHID-FILE-repo-14",
        "Default Picture",
    ] {
        assert!(page.contains(fragment), "{fragment}\n{page}");
    }
    let response = get(&test_db, "/diffusion/picture/1/?x=1", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    test_db
        .execute(
            "UPDATE `{ns}_repository`.repository SET profileImagePHID = 'PHID-FILE-repo-3' \
             WHERE id = 1",
        )
        .await;
    let response = get(&test_db, "/diffusion/picture/1/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "repositories with a picture");
    test_db
        .execute("UPDATE `{ns}_repository`.repository SET profileImagePHID = NULL WHERE id = 1")
        .await;
    // The Policies and Symbols pages of the repository form.
    let page = text(get(&test_db, "/diffusion/edit/1/page/policies/", Some(ALICE)).await).await;
    for fragment in [
        "<title>Edit Repository: Parity &lt;i&gt;</title>",
        r#"<label class="aphront-form-label" for="UQ0_0">Visible To</label>"#,
        r#"<label class="aphront-form-label" for="UQ0_3">Editable By</label>"#,
        r#"<input type="hidden" id="UQ0_2" name="policy.view" value="users" />"#,
        r"editURI&quot;:&quot;\/policy\/edit\/object\/PHID-REPO-parity\/&quot;",
    ] {
        assert!(page.contains(fragment), "{fragment}\n{page}");
    }
    test_db
        .execute(
            "UPDATE `{ns}_repository`.repository SET details = \
               '{\"symbol-languages\":[\"php\",\"js\"]}' WHERE id = 1",
        )
        .await;
    let page = text(get(&test_db, "/diffusion/edit/1/page/symbols/", Some(ALICE)).await).await;
    for fragment in [
        r#"name="symbolLanguages" value="php, js""#,
        r#"<label class="aphront-form-label" for="UQ0_1">Uses Symbols From</label>"#,
    ] {
        assert!(page.contains(fragment), "{fragment}\n{page}");
    }
    test_db
        .execute(
            "UPDATE `{ns}_repository`.repository SET details = \
               '{\"symbol-sources\":[\"PHID-REPO-empty\"]}' WHERE id = 1",
        )
        .await;
    for (path, reason) in [
        (
            "/diffusion/edit/1/page/symbols/",
            "repositories with symbol sources",
        ),
        (
            "/diffusion/edit/1/page/symbols/?x=1",
            "the pages of the repository form whose fields Rust doesn't write",
        ),
        (
            "/diffusion/edit/1/page/automation/",
            "the pages of the repository form whose fields Rust doesn't write",
        ),
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    // Mercurial's stay PHP's.
    test_db
        .execute(
            "UPDATE `{ns}_repository`.repository SET versionControlSystem = 'hg', \
               details = '{}' WHERE id = 1",
        )
        .await;
    for path in [
        "/diffusion/edit/1/page/policies/",
        "/diffusion/edit/1/page/symbols/",
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(
            fallback_reason(&response),
            "Mercurial repositories",
            "{path}"
        );
    }
    // The identity form's builtin form: the creation form, posting to its
    // own path.
    let page = text(
        get(
            &test_db,
            "/diffusion/identity/edit/form/default/",
            Some(ALICE),
        )
        .await,
    )
    .await;
    for fragment in [
        "<title>Create Identity</title>",
        r#"<form class="" action="/diffusion/identity/edit/form/default/" method="POST">"#,
    ] {
        assert!(page.contains(fragment), "{fragment}\n{page}");
    }
    let response = get(
        &test_db,
        "/diffusion/identity/edit/form/other/",
        Some(ALICE),
    )
    .await;
    assert_eq!(fallback_reason(&response), "identity edit actions");
    // With Spaces, PHP's policy controls have the space selector.
    test_db
        .execute(
            "UPDATE `{ns}_repository`.repository SET versionControlSystem = 'git' \
             WHERE id = 1; \
             INSERT INTO `{ns}_spaces`.spaces_namespace (id, phid, namespaceName, viewPolicy, \
               editPolicy, isDefaultNamespace, dateCreated, dateModified, description, \
               isArchived) VALUES \
             (1, 'PHID-SPCE-default', 'Default', 'users', 'users', 1, 1, 1, '', 0)",
        )
        .await;
    let response = get(&test_db, "/diffusion/edit/1/page/policies/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "repository forms with Spaces");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn repository_homes_render_in_both_styles() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_repositories(&test_db).await;
    let header = r#"<div class="phui-header-shell phui-profile-header phui-header-tall diffusion-profile-header"><h1 class="phui-header-view"><div class="phui-header-row"><div class="phui-header-col1"><a href="/diffusion/picture/1/" class="phui-header-image-href"><span class="phui-header-image" style="background-image: url(http://phab-rust-1.tail153c3.ts.net/file/data/keycxxxxxxxxxxxxxxxx/PHID-FILE-code/repo_code.png)"></span><span class="phui-header-image-edit">Edit</span></a></div><div class="phui-header-col2"><span class="phui-header-header">Parity &lt;i&gt;</span>"#;
    assert_page_contains(
        &test_db,
        "/diffusion/1/",
        &[
            "<title>Parity &lt;i&gt; \u{b7} R1</title>",
            r#"<span class="phui-crumb-name"> Parity &lt;i&gt; (master)</span>"#,
            header,
            r#"<span class="phui-tag-view phui-tag-type-shade phui-tag-indigo phui-tag-shade phui-tag-icon-view "><span class="phui-tag-core "><span class="visual-only phui-icon-view phui-font-fa fa-ban" data-meta="0_8" aria-hidden="true"></span>Inactive</span></span>"#,
            r#"<form method="GET" action="/diffusion/1/browse/master/" class="diffusion-search-form" id="diffusion-search-form" data-sigil="diffusion-search-form">"#,
            r#"<div style="position: relative;" id="locate-control"><input type="text" placeholder="Locate File" autocomplete="off" id="locate-input" /></div>"#,
            r#"<a class="button button-green has-icon has-text phui-button-default " href="/diffusion/1/clone/" role="button" data-sigil="workflow">"#,
            "<div class=\"phabricator-remarkup\"><p>A <strong>git</strong> mirror</p></div>",
            r#"<h1 class="phui-info-view-head">No Default Branch</h1><div class="phui-info-view-body">This repository is configured with default branch &quot;master&quot;  but there is no branch with that name in this repository.</div>"#,
            "&quot;browseBaseURI&quot;:&quot;\\/diffusion\\/1\\/browse\\/master\\/&quot;",
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/source/empty/",
        &[
            "fa-check\" data-meta=\"0_8\" aria-hidden=\"true\"></span>Active</span>",
            r#"<h1 class="phui-info-view-head">Empty Repository</h1><div class="phui-info-view-body">This repository does not have any commits yet.</div>"#,
        ],
    )
    .await;
    // Another branch: its tag in the header.
    assert_page_contains(
        &test_db,
        "/diffusion/1/repository/feature/",
        &[
            r#"<span class="phui-tag-view phui-tag-type-outline phui-tag-indigo phui-tag-border-none diffusion-header-branch-tag"><span class="phui-tag-core ">feature</span></span>"#,
            r#"<h1 class="phui-info-view-head">No Such Branch</h1><div class="phui-info-view-body">There is no branch named &quot;feature&quot; in this repository.</div>"#,
        ],
    )
    .await;
    for (path, reason) in [("/diffusion/1/?x=1", "a query string the pages don't read")] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    test_db.drop_databases().await;
}

/// R1's working copy: the dev stack's R2, with branches master and
/// feature and tags v1 and v2. The directory lives as long as the value
/// returned.
async fn insert_working_copy(test_db: &TestDatabase) -> tempfile::TempDir {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let copy = directory.path().join("1");
    let script =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/seed-dev-git-repo.sh");
    let output = std::process::Command::new("sh")
        .arg(script)
        .arg(&copy)
        .output()
        .expect("running seed-dev-git-repo.sh");
    assert!(output.status.success(), "{output:?}");
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_repository`.repository SET localPath = '{}/' WHERE id = 1",
            copy.display()
        ))
        .await;
    directory
}

/// The commits of R1's working copy as Diffusion imports them, alice's
/// through her identity; the merge needs an audit.
async fn insert_imported_commits(test_db: &TestDatabase) {
    test_db
        .execute(&format!(
            "DELETE FROM `{{ns}}_repository`.repository_commit; \
             INSERT INTO `{{ns}}_repository`.repository_identity (id, phid, identityNameHash, \
               identityNameRaw, identityNameEncoding, automaticGuessedUserPHID, \
               manuallySetUserPHID, currentEffectiveUserPHID, authorPHID, dateCreated, dateModified) \
               VALUES \
             (1, 'PHID-RIDT-alice', 'h', 'alice <alice@example.com>', 'utf8', '{ALICE_PHID}', \
               NULL, '{ALICE_PHID}', '{ALICE_PHID}', 1, 1); \
             INSERT INTO `{{ns}}_repository`.repository_commit (id, repositoryID, phid, \
               commitIdentifier, epoch, auditStatus, summary, importStatus, \
               authorIdentityPHID, committerIdentityPHID) VALUES \
             (11, 1, 'PHID-CMIT-readme', 'd61f24fe3e14bb3307532a9bc02968d7462cb336', \
               1794600000, 'none', 'Add the README', 1035, 'PHID-RIDT-alice', \
               'PHID-RIDT-alice'), \
             (12, 1, 'PHID-CMIT-atxt', '85948bd7ad4beca2df6fabad0d7f08b90365eff5', \
               1794600100, 'none', 'Add a.txt and a link', 1035, 'PHID-RIDT-alice', \
               'PHID-RIDT-alice'), \
             (13, 1, 'PHID-CMIT-btxt', '59965686ade70d003a571d2352862b01b4c3c3b8', \
               1794600200, 'none', 'Add b.txt', 1035, 'PHID-RIDT-alice', 'PHID-RIDT-alice'), \
             (14, 1, 'PHID-CMIT-delete', '20fb56cd8ff000f2f791dc647906b4c5a9bef267', \
               1794600300, 'none', 'Delete a.txt', 1035, 'PHID-RIDT-alice', \
               'PHID-RIDT-alice'), \
             (15, 1, 'PHID-CMIT-merge', '81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4', \
               1794600400, 'needs-audit', 'Merge branch <feature>', 1035, 'PHID-RIDT-alice', \
               'PHID-RIDT-alice'); \
             INSERT INTO `{{ns}}_repository`.repository_commitdata (commitID, authorName, \
               commitMessage, commitDetails) VALUES \
             (11, 'alice <alice@example.com>', 'Add the README', '{{}}'), \
             (12, 'alice <alice@example.com>', 'Add a.txt and a link', '{{}}'), \
             (13, 'alice <alice@example.com>', 'Add b.txt', '{{}}'), \
             (14, 'alice <alice@example.com>', 'Delete a.txt', '{{}}'), \
             (15, 'alice <alice@example.com>', 'Merge branch <feature>', '{{}}'); \
             UPDATE `{{ns}}_repository`.repository_commit SET authorPHID = '{ALICE_PHID}'"
        ))
        .await;
}

/// Diffusion's commit lists: their items' auditors, authors (users,
/// identities, raw names) and menus, and the audit buckets.
#[tokio::test]
async fn commit_lists_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_repositories(&test_db).await;
    insert_imported_commits(&test_db).await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_repository`.repository_auditrequest (auditorPHID, commitPHID, \
               auditStatus, auditReasons) VALUES ('{ALICE_PHID}', 'PHID-CMIT-merge', 'requested', \
               '[]'); \
             UPDATE `{{ns}}_repository`.repository_commit SET authorIdentityPHID = NULL \
               WHERE id = 11"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/diffusion/commit/query/all/",
        &[
            "<title>Query: All Commits</title>",
            r#"<a href="/diffusion/commit/" class="phui-crumb-view"><span class="phui-crumb-name"> Commits</span> </a>"#,
            r#"<span class="phui-oi-objname" data-sigil="ungrabbable">R1:81bcc2f65c2b</span> <a href="/R1:81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4" class="phui-oi-link" title="Merge branch &lt;feature&gt;">Merge branch &lt;feature&gt;</a>"#,
            r#"<div class="fuel-map-name">Auditors</div><div class="fuel-map-value"><div class="fuel-handle-list-component">"#,
            r#"<a href="/p/alice/" class="phui-handle phui-link-person">alice</a>"#,
            r#"<div class="fuel-map-name">Auditors</div><div class="fuel-map-value"><em>None</em></div>"#,
            r#"<div class="fuel-map-name">Author</div><div class="fuel-map-value"><span data-sigil="has-tooltip" data-meta="0_0">alice</span></div>"#,
            r#"<option value="none">No Bucketing</option><option value="action">Bucket by Required Action</option>"#,
        ],
    )
    .await;
    let page = text(get(&test_db, "/diffusion/commit/", Some(ALICE)).await).await;
    let waiting = page.find("Ready to Audit").expect("the group");
    let merge = page.find("R1:81bcc2f65c2b").expect("the merge");
    assert!(waiting < merge, "{page}");
    assert!(
        page.contains("None of your commits have active concerns."),
        "{page}"
    );
    // The default query with parameters is Rust's (`wip/ranking-leftovers`:
    // the `search_savedquery` row PHP writes, then "Advanced Search").
    let response = get(&test_db, "/diffusion/commit/?authors=alice", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = get(&test_db, "/diffusion/commit/query/abcdef/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    // "Saved Queries" (`processEditRequest()`), under the "Commits" crumb.
    assert_page_contains(
        &test_db,
        "/diffusion/commit/query/edit/",
        &[
            "<title>Saved Queries</title>",
            r#"<a href="/diffusion/commit/" class="phui-crumb-view"><span class="phui-crumb-name"> Commits</span> </a>"#,
            r#"<a href="/diffusion/commit/query/edit/" class="phui-crumb-view phabricator-last-crumb"><span class="phui-crumb-name"> Saved Queries</span> </a>"#,
            "Personal Saved Queries",
            "Global Saved Queries",
        ],
    )
    .await;
    // "Advanced Search": the empty query, saved as PHP saves it, and its
    // form without results; builtin queries' forms are PHP's.
    test_db
        .execute(
            "DELETE FROM `{ns}_search`.search_savedquery \
             WHERE engineClassName = 'PhabricatorCommitSearchEngine'",
        )
        .await;
    assert_page_contains(
        &test_db,
        "/diffusion/commit/query/advanced/",
        &[
            "<title>Query: Advanced Search</title>",
            r#"<button type="submit" name="__submit__">Search</button>"#,
        ],
    )
    .await;
    let saved = rows(
        &test_db,
        "SELECT queryKey AS line FROM `{ns}_search`.search_savedquery \
         WHERE engineClassName = 'PhabricatorCommitSearchEngine'",
    )
    .await;
    assert_eq!(saved.len(), 1, "{saved:?}");
    let page = text(get(&test_db, "/diffusion/commit/query/advanced/", Some(ALICE)).await).await;
    assert!(!page.contains("Save Query"), "{page}");
    let response = get(
        &test_db,
        "/diffusion/commit/query/advanced/?query=all",
        Some(ALICE),
    )
    .await;
    assert_eq!(
        fallback_reason(&response),
        "the advanced search of a builtin query"
    );
    test_db.drop_databases().await;
}

/// The "Clone Repository" and "Compare Against" dialogs of a Git
/// repository, as pages.
#[tokio::test]
async fn repository_dialogs_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_repositories(&test_db).await;
    let _directory = insert_working_copy(&test_db).await;
    test_db
        .execute("UPDATE `{ns}_repository`.repository_uri SET isDisabled = 1")
        .await;
    assert_page_contains(
        &test_db,
        "/diffusion/1/clone/",
        &[
            "<title>Clone Repository</title>",
            r#"<div class="phui-info-view-body">Repository has no URIs set.</div>"#,
            r#"<a href="/diffusion/1/repository/master/" class="button button-grey" name="__cancel__" data-sigil="jx-workflow-button" data-meta="0_0">Close</a>"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/diffusion/1/compare/",
        &[
            "<title>Compare Against</title>",
            r#"<input type="text" name="head" value="master" id="UQ0_0" />"#,
            r#"<a href="/diffusion/1/browse/" class="button button-grey" name="__cancel__""#,
        ],
    )
    .await;
    // A head without another ref: the dialog, the head filled in.
    assert_page_contains(
        &test_db,
        "/diffusion/1/compare/?head=master",
        &[r#"<input type="text" name="head" value="master" id="UQ0_0" />"#],
    )
    .await;

    // An external URI which always displays.
    test_db
        .execute(
            "INSERT INTO `{ns}_repository`.repository_uri (id, phid, repositoryPHID, uri, \
               ioType, displayType, isDisabled, dateCreated, dateModified) VALUES \
             (101, 'PHID-RURI-mirror', 'PHID-REPO-parity', 'git@example.com:parity.git', \
               'mirror', 'always', 0, 1, 1)",
        )
        .await;
    assert_page_contains(
        &test_db,
        "/diffusion/1/clone/",
        &[
            r##"<dt class="phui-property-list-key"><div class="diffusion-clone-label">Clone</div> </dt><dd class="phui-property-list-value"><table class="diffusion-clone-uri-table"><tr><td><input id="UQ0_0" type="text" value="git@example.com:parity.git" class="diffusion-clone-uri" readonly="true" /></td><th><a class="button button-grey has-icon phui-button-default " href="#" role="button" data-sigil="select-content has-tooltip" data-meta="0_1"><span class="visual-only phui-icon-view phui-font-fa fa-cloud" data-meta="0_2" aria-hidden="true"></span></a></th><th><a class="button button-grey has-icon disabled phui-button-default " href="#" role="button" data-sigil="has-tooltip" data-meta="0_3"><span class="visual-only phui-icon-view phui-font-fa fa-key" data-meta="0_4" aria-hidden="true"></span></a></th></tr></table> </dd>"##,
            "&quot;select-content&quot;:[],&quot;phabricator-tooltips&quot;:[]",
        ],
    )
    .await;
    test_db.drop_databases().await;
}

/// The management panels of a repository which are property lists.
#[tokio::test]
async fn repository_management_panels_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_repositories(&test_db).await;
    let _directory = insert_working_copy(&test_db).await;
    assert_page_contains(
        &test_db,
        "/diffusion/1/manage/limits/",
        &[
            "<title>Limits \u{b7} R1</title>",
            r#"<li class="phui-list-item-view phui-list-item-type-label "><div class="" data-sigil=""><span class="phui-list-item-name">Builds</span></div></li>"#,
            r#"<span class="phui-crumb-name"> Manage</span>"#,
            r#"<dt class="phui-property-list-key">Clone/Fetch Timeout </dt><dd class="phui-property-list-value"><em>Default (900 Seconds)</em> </dd>"#,
            r#"<span class="phui-header-header"><a href="/diffusion/1/">R1</a></span>"#,
            "Diffusion%20User%20Guide%3A%20Managing%20Repositories",
            "/diffusion/edit/1/page/limits/",
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/diffusion/1/manage/policies/",
        &[
            r#"<a href="/policy/explain/PHID-REPO-parity/view/" data-sigil="workflow">All Users</a>"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/diffusion/1/manage/storage/",
        &[
            r#"<th class="right wide">Writing</th>"#,
            "This is not a cluster repository.",
            "Cluster%3A%20Repositories",
        ],
    )
    .await;
    // Basics: the state, the properties and the working copy's status as
    // status lists; its action list has no ID, so no header menu.
    assert_page_contains(
        &test_db,
        "/diffusion/1/manage/",
        &[
            "<title>Basics \u{b7} R1</title>",
            r#"<span class="phui-header-header">State</span>"#,
            r#"<table class="phui-status-list-view "><tr class=" "><td class="phui-status-item-target"><span class="visual-only phui-icon-view phui-font-fa fa-times red" data-meta="0_0" aria-hidden="true"></span>Not Active</td>"#,
            "Activate this repository to begin or resume import.",
            r#"<span class="phui-header-header">Working Copy Status</span>"#,
            "Diffusion%20User%20Guide%3A%20Repository%20Updates",
            r#"class="phabricator-action-view phabricator-action-view-type-divider""#,
            r#"<ul class="phabricator-action-list-view ">"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/diffusion/1/manage/history/",
        &[
            "<title>History \u{b7} R1</title>",
            r#"<h3 class="aural-only">Event Timeline</h3>"#,
            r#"<div class="phui-side-column"></div>"#,
        ],
    )
    .await;
    test_db.drop_databases().await;
}

/// With Spaces, the project and repository searches have a "Spaces" field
/// and leave out the objects of archived spaces, list items name a space
/// other than the default one, and the Policies panel of a repository
/// names its space (`PhabricatorSpacesSearchEngineExtension`,
/// `PHUISpacesNamespaceContextView`).
#[tokio::test]
async fn searches_and_repository_management_with_spaces_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    insert_repositories(&test_db).await;
    let _directory = insert_working_copy(&test_db).await;
    test_db
        .execute(
            "INSERT INTO `{ns}_spaces`.spaces_namespace (id, phid, namespaceName, viewPolicy, \
               editPolicy, isDefaultNamespace, dateCreated, dateModified, description, \
               isArchived) VALUES \
             (1, 'PHID-SPCE-default', 'Default', 'users', 'admin', 1, 1, 1, '', 0), \
             (2, 'PHID-SPCE-secret', 'Secret', 'no-one', 'no-one', NULL, 1, 1, '', 0), \
             (3, 'PHID-SPCE-old', 'Old', 'users', 'admin', NULL, 1, 1, '', 1), \
             (4, 'PHID-SPCE-open', 'Open <b>', 'users', 'admin', NULL, 1, 1, '', 0); \
             UPDATE `{ns}_project`.project SET spacePHID = 'PHID-SPCE-open' WHERE id = 1; \
             UPDATE `{ns}_project`.project SET spacePHID = 'PHID-SPCE-old' WHERE id = 2; \
             UPDATE `{ns}_repository`.repository SET spacePHID = 'PHID-SPCE-open' WHERE id = 1; \
             UPDATE `{ns}_repository`.repository SET spacePHID = 'PHID-SPCE-old' WHERE id = 2",
        )
        .await;
    let page = text(get(&test_db, "/project/query/all/", Some(ALICE)).await).await;
    assert!(page.contains(r#"">Spaces</label>"#), "{page}");
    assert!(
        page.contains(r#"<input name="spacePHIDs" class="jx-tokenizer-input""#),
        "{page}"
    );
    assert!(
        page.contains(r#""src":"/typeahead/class/PhabricatorSpacesNamespaceDatasource/""#)
            || page.contains(
                "&quot;src&quot;:&quot;\\/typeahead\\/class\\/PhabricatorSpacesNamespaceDatasource\\/&quot;"
            ),
        "{page}"
    );
    assert!(
        page.contains(concat!(
            r#"<span class="spaces-name"><a href="/S4" class="phui-handle">Open &lt;b&gt;</a> | </span>"#,
            r#"<a href="/project/view/1/" class="phui-oi-link" title="Alpha &lt;i&gt;">"#,
        )),
        "{page}"
    );
    assert!(!page.contains(r#"title="Beta""#), "{page}");
    let page = text(get(&test_db, "/diffusion/query/all/", Some(ALICE)).await).await;
    assert!(
        page.contains(r#"<input name="spacePHIDs" class="jx-tokenizer-input""#),
        "{page}"
    );
    assert!(
        page.contains(r#"<span class="spaces-name"><a href="/S4" class="phui-handle">Open &lt;b&gt;</a> | </span>"#),
        "{page}"
    );
    assert!(!page.contains(r#"title="Empty""#), "{page}");
    assert_page_contains(
        &test_db,
        "/diffusion/1/manage/policies/",
        &[concat!(
            r#"<dd class="phui-property-list-value"><a href="/S4" class="phui-handle">S4 Open &lt;b&gt;</a> "#,
            "\u{b7} ",
            r#"<a href="/policy/explain/PHID-REPO-parity/view/" data-sigil="workflow">All Users</a> </dd>"#,
        )],
    )
    .await;
    // A viewer who sees one space only sees no space at all.
    test_db
        .execute(
            "UPDATE `{ns}_spaces`.spaces_namespace SET viewPolicy = 'no-one' WHERE id IN (3, 4); \
             UPDATE `{ns}_project`.project SET spacePHID = NULL; \
             UPDATE `{ns}_repository`.repository SET spacePHID = 'PHID-SPCE-default' WHERE id = 1",
        )
        .await;
    let page = text(get(&test_db, "/project/query/all/", Some(ALICE)).await).await;
    assert!(
        page.contains(r#"<input name="spacePHIDs" class="jx-tokenizer-input""#),
        "{page}"
    );
    assert!(!page.contains("spaces-name"), "{page}");
    assert!(page.contains(r#"title="Beta""#), "{page}");
    let page = text(get(&test_db, "/diffusion/1/manage/policies/", Some(ALICE)).await).await;
    assert!(
        page.contains(r#"<dd class="phui-property-list-value"><a href="/policy/explain/PHID-REPO-parity/view/" data-sigil="workflow">All Users</a> </dd>"#),
        "{page}"
    );
    // Without an active space, PHP's query raises its empty query
    // exception.
    test_db
        .execute("UPDATE `{ns}_spaces`.spaces_namespace SET isArchived = 1 WHERE id = 1")
        .await;
    for path in ["/project/query/all/", "/diffusion/query/all/"] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(
            fallback_reason(&response),
            "a viewer without an active space",
            "{path}"
        );
    }
    test_db.drop_databases().await;
}

/// The comparisons of two refs: the commits of one but not the other,
/// "Up To Date", or the dialog when the refs are the same.
#[tokio::test]
async fn repository_comparisons_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_repositories(&test_db).await;
    let _directory = insert_working_copy(&test_db).await;
    insert_imported_commits(&test_db).await;
    assert_page_contains(
        &test_db,
        "/diffusion/1/compare/?head=master&against=v1",
        &[
            "<title>Parity &lt;i&gt; \u{b7} R1</title>",
            r#"<span class="phui-header-header">Changes on <em>master</em> but not <em>v1</em></span>"#,
            r#"<a href="/diffusion/1/compare/?head=v1&amp;against=master" class="phabricator-action-view-item">"#,
            r#"<a href="/diffusion/1/compare/?head=master" class="phabricator-action-view-item" data-sigil="workflow">"#,
            r#"<span class="phui-crumb-view phabricator-last-crumb"><span class="phui-crumb-name"> Compare</span> </span>"#,
            r#"<div class="phui-main-column"><table class="diffusion-commit-graph-table"><tr><td class="diffusion-commit-graph-path-cell"><div data-sigil="commit-graph" data-meta="0_0"></div></td>"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/diffusion/1/compare/?head=feature&against=master",
        &[
            r#"<h1 class="phui-info-view-head">Up To Date</h1><div class="phui-info-view-body">There are no commits on <strong>feature</strong> that are not already on <strong>master</strong>.</div>"#,
            "phui-info-view-flush",
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/diffusion/1/compare/?head=master&against=master",
        &[
            "<title>Compare Against</title>",
            r#"<input type="text" name="against" value="master""#,
        ],
    )
    .await;
    let response = get(
        &test_db,
        "/diffusion/1/compare/?head=master&against=v1&offset=1",
        Some(ALICE),
    )
    .await;
    assert_eq!(fallback_reason(&response), "a query string");
    test_db.drop_databases().await;
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the history in both styles, then with a commit not discovered"
)]
async fn repository_history_renders_in_both_styles() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_repositories(&test_db).await;
    let _directory = insert_working_copy(&test_db).await;
    insert_imported_commits(&test_db).await;
    assert_both_styles(
        &test_db,
        "/diffusion/1/history/master/",
        "History \u{b7} R1",
        &[
            r#"<body class="device-desktop phui-theme-blindigo diffusion-history-view">"#,
            r#"<a href="/diffusion/1/repository/master/" class="phui-crumb-view"><span class="phui-crumb-name"> Parity &lt;i&gt; (master)</span> </a>"#,
            r#"<table class="diffusion-commit-graph-table"><tr><td class="diffusion-commit-graph-path-cell"><div data-sigil="commit-graph" data-meta="0_0"></div></td><td class="diffusion-commit-graph-content-cell"><ul class="phui-oi-list-view phui-oi-list-flush "><h1 class="phui-oi-list-header">Nov 13 2026</h1><li class="phui-oi phui-oi-no-bar phui-oi-enabled phui-oi-standard" data-sigil=""><div class="phui-oi-frame"><div class="fuel-grid-tablet fuel-grid-component">"#,
            r#"<span class="phui-oi-objname" data-sigil="ungrabbable">81bcc2f65c2b</span> <a href="/R1:81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4" class="phui-oi-link" title="Merge branch &lt;feature&gt;">Merge branch &lt;feature&gt;</a>"#,
            r#"<div class="fuel-map-name">Author</div><div class="fuel-map-value"><div class="fuel-handle-list-component"><div class="fuel-handle-list"><div class="fuel-handle-list-body"><div class="fuel-handle-list-item"><div class="fuel-handle-list-item-cell fuel-handle-list-item-icon"><span style="background-image: url(http://phab-rust-1.tail153c3.ts.net/file/data/alice/profile.png);" class="visual-only phui-icon-view" data-meta="0_5" aria-hidden="true"></span></div><div class="fuel-handle-list-item-cell fuel-handle-list-item-handle"><a href="/p/alice/" class="phui-handle phui-link-person">alice</a></div>"#,
            r#"<div class="phui-oi-menu fuel-grid-cell"><div class="fuel-menu-component"><div class="fuel-menu"><div class="fuel-menu-item has-link"><a href="/diffusion/1/browse/master/;81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4" class="fuel-menu-item-link">"#,
            r#"<div class="fuel-menu-item disabled"><a class="fuel-menu-item-link"><span class="fuel-menu-item-icon"><span class="visual-only phui-icon-view phui-font-fa fa-times grey" data-meta="0_7" aria-hidden="true"></span></span>No Builds</a></div>"#,
            r#"<div class="fuel-menu-item fuel-menu-item-background-color-orange has-link"><a href="/R1:81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4" class="fuel-menu-item-link"><span class="fuel-menu-item-icon"><span class="visual-only phui-icon-view phui-font-fa fa-exclamation-circle orange" data-meta="0_8" aria-hidden="true"></span></span>Audit Required</a></div>"#,
            r#"<div class="fuel-menu-item disabled fuel-menu-item-background-color-grey"><a class="fuel-menu-item-link"><span class="fuel-menu-item-icon"><span class="visual-only phui-icon-view phui-font-fa fa-check grey" data-meta="0_12" aria-hidden="true"></span></span>No Audits</a></div>"#,
            r#"</table><div class="phui-box mlb"><div class="phui-pager-view"></div></div>"#,
            "&quot;diffusion-commit-graph&quot;:[{&quot;count&quot;:2,&quot;height&quot;:null}]",
            "{&quot;line&quot;:&quot;^&quot;,&quot;split&quot;:[1],&quot;join&quot;:[]}",
        ],
    )
    .await;
    // The tags of imported commits name their authors; a lightweight
    // tag shows its commit's summary.
    assert_page_contains(
        &test_db,
        "/diffusion/1/tags/",
        &[
            r#"<li class="phui-oi-attribute"><span class="phui-oi-attribute-spacer">·</span>Version 2</li><li class="phui-oi-attribute"><span class="phui-oi-attribute-spacer">·</span><strong class="diffusion-history-author-name"><a href="/p/alice/" class="phui-handle phui-link-person">alice</a></strong> on Nov 13 2026, 8:01 PM.</li>"#,
            r#"<span class="phui-oi-attribute-spacer">·</span>Add the README</li>"#,
        ],
    )
    .await;
    // The revisions of a commit, after its author.
    test_db
        .execute(
            "INSERT INTO `{ns}_repository`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-CMIT-merge', 32, 'PHID-DREV-one', 1, 0)",
        )
        .await;
    assert_page_contains(
        &test_db,
        "/diffusion/1/history/master/",
        &[
            "<div class=\"fuel-map-name\">Revisions</div>",
            "<div class=\"fuel-handle-list-item-cell fuel-handle-list-item-handle\"><a \
             href=\"/D1\" class=\"phui-handle\">D1: One &lt;b&gt;</a></div>",
        ],
    )
    .await;
    // One list per commit, the day's header on the first one only.
    let page = text(get(&test_db, "/diffusion/1/history/master/", Some(ALICE)).await).await;
    assert_eq!(page.matches("phui-oi-list-header").count(), 1);
    assert_eq!(
        page.matches("diffusion-commit-graph-content-cell").count(),
        5
    );
    // A path's history: the path's links, no graph.
    let page = text(get(&test_db, "/diffusion/1/history/master/dir/", Some(ALICE)).await).await;
    assert!(
        page.contains(
            "<a href=\"/diffusion/1/history/master/\">R1</a><span \
             class=\"phui-header-divider\">/</span>dir</span>"
        ),
        "{page}"
    );
    assert!(!page.contains("diffusion-commit-graph-path-cell"), "{page}");
    assert!(page.contains("phui-oi-list-header"), "{page}");
    for (path, reason) in [(
        "/diffusion/1/history/master/?offset=100",
        "a history page past the end",
    )] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    // At a symbolic commit: its tag after the branch's.
    let page = text(get(&test_db, "/diffusion/1/history/master/;v1", Some(ALICE)).await).await;
    let branch = page.find(">master</span>").expect("the branch's tag");
    let tag = page.find("fa-tag").expect("the symbolic commit's tag");
    assert!(branch < tag, "{page}");
    assert!(page[tag..].contains(">v1</span>"), "{page}");
    test_db
        .execute("UPDATE `{ns}_repository`.repository_identity SET currentEffectiveUserPHID = NULL")
        .await;
    // Authors who are identities without a user: their identity link.
    let response = get(&test_db, "/diffusion/1/history/master/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(page.contains("/diffusion/identity/view/"), "{page}");
    // A commit Diffusion hasn't discovered yet: "Discovering…", disabled,
    // without builds, audit, author or date (`DiffusionCommitGraphView`).
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_repository`.repository_identity \
             SET currentEffectiveUserPHID = '{ALICE_PHID}'; \
             DELETE FROM `{{ns}}_repository`.repository_commit WHERE id = 13"
        ))
        .await;
    let response = get(&test_db, "/diffusion/1/history/master/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(
        page.contains(
            r#"<li class="phui-oi phui-oi-no-bar phui-oi-disabled phui-oi-standard" data-sigil="">"#
        ),
        "{page}"
    );
    assert!(
        page.contains(
            r#"class="phui-oi-link" title="<em>Discovering…</em>"><em>Discovering…</em></a>"#
        ),
        "{page}"
    );
    assert!(
        page.contains(r#"<div class="fuel-grid-property-list fuel-grid-component"><div class="fuel-grid"><div class="fuel-grid-body"><div class="fuel-grid-row fuel-grid-cell-count-1"><div class="fuel-grid-cell"></div>"#),
        "{page}"
    );
    assert!(
        page.contains(r#"No Builds</a></div><div class="fuel-menu-item disabled fuel-menu-item-background-color-grey"><a class="fuel-menu-item-link">"#),
        "{page}"
    );
    test_db.drop_databases().await;
}

/// The branches of R1 as `bin/repository refs` imports them.
async fn insert_branch_cursors(test_db: &TestDatabase) {
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_repository`.repository_refcursor (id, phid, repositoryPHID, \
               refType, refNameHash, refNameRaw, refNameEncoding, isPermanent) VALUES \
             (1, 'PHID-RREF-master', 'PHID-REPO-parity', 'branch', '{master}', 'master', \
               'utf8', 1), \
             (2, 'PHID-RREF-feature', 'PHID-REPO-parity', 'branch', '{feature}', 'feature', \
               'utf8', 1); \
             INSERT INTO `{{ns}}_repository`.repository_refposition (cursorID, \
               commitIdentifier, isClosed) VALUES \
             (1, '81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4', 0), \
             (2, '59965686ade70d003a571d2352862b01b4c3c3b8', 0)",
            master = hash::digest_for_index(b"master"),
            feature = hash::digest_for_index(b"feature"),
        ))
        .await;
}

/// The unhandled exceptions of the repository pages PHP raises, for a
/// user and for a logged-out visitor of a public install.
async fn raised_exceptions(test_db: &TestDatabase) {
    // A path Git can't read at the commit: `DiffusionBrowseController`
    // lets the `CommandException` of `cat-file` through, PHP's unhandled
    // exception page (with the repository's CSS), for visitors too.
    let response = get(test_db, "/diffusion/1/browse/master/nowhere/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let page = text(response).await;
    assert!(
        page.contains("<title>Unhandled Exception (&quot;CommandException&quot;)</title>")
            && page.contains("Command failed with error #128!\nCOMMAND\ngit cat-file -t -- ")
            && page.contains(":nowhere/\n\nSTDOUT\n(empty)\n\nSTDERR\nfatal: ")
            && page.contains("diffusion-repository.css"),
        "{page}"
    );
    // A repository's lint: `pht('Lint: %s')` of the path links, an array,
    // after the codes, which a branch without lint rows lacks.
    let response = get(test_db, "/diffusion/1/lint/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let page = text(response).await;
    assert!(
        page.contains("<title>Unhandled Exception (&quot;RuntimeException&quot;)</title>")
            && page.contains("Array to string conversion"),
        "{page}"
    );
    let response = get(test_db, "/diffusion/1/lint/?lint=X", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "the details of a lint code");
    // The same pages for a logged-out visitor of a public install, in the
    // logged-out chrome.
    test_db
        .execute(
            "UPDATE `{ns}_repository`.repository SET viewPolicy = 'public' WHERE id = 1; \
             INSERT IGNORE INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1)",
        )
        .await;
    for (path, class) in [
        ("/diffusion/1/browse/master/nowhere/", "CommandException"),
        ("/diffusion/1/lint/", "RuntimeException"),
    ] {
        let response = get_logged_out(test_db, path, None).await;
        assert_eq!(
            (response.status(), response.headers().get(FALLBACK_HEADER)),
            (StatusCode::INTERNAL_SERVER_ERROR, None),
            "{path}"
        );
        let page = text(response).await;
        assert!(
            page.contains(&format!("Unhandled Exception (&quot;{class}&quot;)"))
                && page.contains("Log In"),
            "{page}"
        );
    }
    test_db
        .execute(
            "UPDATE `{ns}_repository`.repository SET viewPolicy = 'users' WHERE id = 1; \
             DELETE FROM `{ns}_auth`.auth_hmackey WHERE keyName = 'csrf.alternate'",
        )
        .await;
    // Not for a visitor when the repository isn't public, nor for a user
    // who can't see it (Bob's alone): their pages come before the commands.
    let paths = ["/diffusion/1/browse/master/nowhere/", "/diffusion/1/lint/"];
    for path in paths {
        let response = get_logged_out(test_db, path, None).await;
        assert_ne!(
            response.status(),
            StatusCode::INTERNAL_SERVER_ERROR,
            "{path}"
        );
        assert!(
            !text(response).await.contains("Unhandled Exception"),
            "{path}"
        );
    }
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_repository`.repository SET viewPolicy = '{BOB_PHID}' WHERE id = 1"
        ))
        .await;
    for path in paths {
        let response = get(test_db, path, Some(ALICE)).await;
        assert_ne!(
            response.status(),
            StatusCode::INTERNAL_SERVER_ERROR,
            "{path}"
        );
        assert!(
            !text(response).await.contains("Unhandled Exception"),
            "{path}"
        );
    }
    test_db
        .execute("UPDATE `{ns}_repository`.repository SET viewPolicy = 'users' WHERE id = 1")
        .await;
    // A request with a body never reaches them: PHP's (the error pages'
    // `has_body` branch is tested in `error_pages.rs`).
    for path in paths {
        let response = post(test_db, path, &[("x", "1")], None).await;
        assert_eq!(fallback_reason(&response), "a form post", "{path}");
    }
}

#[tokio::test]
async fn repository_browse_pages_render_in_both_styles() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_repositories(&test_db).await;
    let _directory = insert_working_copy(&test_db).await;
    insert_imported_commits(&test_db).await;
    insert_branch_cursors(&test_db).await;
    let table = r#"<div class="diffusion-browse-table"><div class="aphront-table-wrap"><table class="aphront-table-view"><tr><td><a href="/diffusion/1/browse/master/README" class="diffusion-link-icon"><span class="visual-only phui-icon-view phui-font-fa fa-file-text-o bluetext" data-meta="0_"#;
    let readme = r#"<div class="phui-box phui-box-border phui-object-box mlt mll mlr phui-box-blue-property diffusion-mobile-view diffusion-readme-view"><div class="phui-header-shell diffusion-panel-header-view"><h1 class="phui-header-view"><div class="phui-header-row"><div class="phui-header-col2"><span class="phui-header-header">README</span></div><div class="phui-header-col3"></div></div></h1></div><div class="ml"><div class="phabricator-remarkup"><p>Hello
World</p></div></div></div>"#;
    assert_both_styles(
        &test_db,
        "/diffusion/1/browse/master/",
        "/ \u{b7} R1",
        &[
            r#"<div class="phui-header-shell diffusion-browse-header"><h1 class="phui-header-view"><div class="phui-header-row"><div class="phui-header-col2"><span class="phui-header-header"><span class="visual-only phui-icon-view phui-font-fa fa-folder-open phui-header-icon" data-meta="0_12" aria-hidden="true"></span>R1<span class="phui-header-divider">/</span></span><div class="phui-header-subheader"><span class="phui-tag-view phui-tag-type-shade phui-tag-indigo phui-tag-shade phui-tag-border-none "><span class="phui-tag-core "><a href="/R1:81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4">81bcc2f65c2b</a></span></span>"#,
            r#"<span class="phui-crumb-name"> Browse</span>"#,
            r#"<a class="button button-grey has-icon has-text phui-button-default " href="/diffusion/1/compare/?head=master" role="button" data-sigil="workflow">"#,
            table,
            r#"<tr class="alt"><td><strong><a href="/diffusion/1/browse/master/dir/" class="diffusion-link-icon">"#,
            r#"<td class="wide commit-detail aphront-table-view-nodevice"><span id="UQ0_2"></span></td><td class="right aphront-table-view-nodevice"><span id="UQ0_1"></span></td><td class="right narrow aphront-table-view-nodevice"><a href="/diffusion/1/history/master/README" class="diffusion-link-icon" data-sigil="has-tooltip" data-meta="0_4">"#,
            "&quot;diffusion-pull-lastmodified&quot;:[{&quot;uri&quot;:&quot;\\/diffusion\\/1\\/lastmodified\\/master\\/;81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4&quot;,&quot;map&quot;:{&quot;README&quot;:{&quot;lint&quot;:&quot;UQ0_0&quot;,&quot;date&quot;:&quot;UQ0_1&quot;,&quot;details&quot;:&quot;UQ0_2&quot;}",
            readme,
        ],
    )
    .await;
    assert_both_styles(
        &test_db,
        "/diffusion/1/browse/feature/dir/",
        "dir \u{b7} R1",
        &[
            r#"<a href="/diffusion/1/browse/feature/">R1</a><span class="phui-header-divider">/</span>dir</span>"#,
            r#"<a href="/diffusion/1/browse/feature/dir/b.txt" class="diffusion-link-icon">"#,
        ],
    )
    .await;
    // The home of a branch with content: the branch menu, the listing and
    // the README, with the tabs.
    assert_page_contains(
        &test_db,
        "/diffusion/1/",
        &[
            r#"<div class="phui-button-text">Branch: master</div>"#,
            r#"<a href="/diffusion/1/browse/master/" class="diffusion-view-browse-header">Parity &lt;i&gt; (master)</a>"#,
            r#"<ul class="phui-list-view phui-list-tabbar ">"#,
            table,
            readme,
        ],
    )
    .await;
    // At a symbolic commit which isn't a tag: "Back to HEAD".
    let page = text(get(&test_db, "/diffusion/1/browse/master/;feature", Some(ALICE)).await).await;
    assert!(
        page.contains(r#"href="/diffusion/1/browse/master/""#)
            && page.contains("Back to HEAD")
            && page.contains(r#"href="/diffusion/1/history/master/;feature""#),
        "{page}"
    );
    // At a tag: its "Details" in the main column, rendered first; an
    // annotated tag's message ("Version 2") in Diffusion's remarkup, a
    // lightweight tag's name alone.
    assert_page_contains(
        &test_db,
        "/diffusion/1/browse/master/;v2",
        &[concat!(
            r#"<div class="phui-main-column"><div class="phui-box phui-box-border phui-object-box mlt mll mlr phui-box-blue-property "><div class="phui-header-shell "><h1 class="phui-header-view"><div class="phui-header-row"><div class="phui-header-col2"><span class="phui-header-header">Details</span></div><div class="phui-header-col3"></div></div></h1></div>"#,
            r#"<div class="phui-property-list-section"><div class="phui-property-list-container grouped"><div class="phui-property-list-properties-wrap "><dl class="phui-property-list-properties"><dt class="phui-property-list-key">Tag </dt><dd class="phui-property-list-value">v2 </dd></dl></div></div>"#,
            r#"<div class="phui-property-list-section-header"><span class="phui-property-list-section-header-icon"><span class="visual-only phui-icon-view phui-font-fa fa-tag bluegrey" data-meta="0_0" aria-hidden="true"></span>Tag Content</span></div>"#,
            r#"<div class="phui-property-list-text-content"><div class="phabricator-remarkup"><p>Version 2</p></div></div></div></div></div>"#,
        )],
    )
    .await;
    let page = text(get(&test_db, "/diffusion/1/browse/master/;v1", Some(ALICE)).await).await;
    assert!(
        page.contains(
            r#"<dd class="phui-property-list-value">v1 </dd></dl></div></div></div></div></div>"#
        ) && !page.contains("Tag Content"),
        "{page}"
    );
    raised_exceptions(&test_db).await;
    for (path, reason) in [
        // A file is stored with its integrity hash, keyed by PHP's HMAC
        // key, which the test database lacks (`diffusion/file_page.rs`).
        (
            "/diffusion/1/browse/master/README",
            "an HMAC key PHP has not made yet",
        ),
        ("/diffusion/1/browse/master/?grep=x", "code searches (grep)"),
        // An offset is the pager's (an empty page here); with other
        // parameters, which the pager's links would keep, PHP's.
        ("/diffusion/1/browse/master/?offset=100", "an empty listing"),
        (
            "/diffusion/1/browse/master/?offset=1&x=1",
            "query parameters",
        ),
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    test_db.drop_databases().await;
}

/// The revision of the commit `hash`: "Differential Revision", with the
/// revision's link; a second revision goes to PHP.
/// Commits without path changes: an empty commit Git has (its branches,
/// no author date), then imported commits Git doesn't have (no branches,
/// the warning), one of them unpublished; hints and hold reasons are PHP's.
async fn commits_without_changes_render(test_db: &TestDatabase) {
    let empty = "/R1:85948bd7ad4beca2df6fabad0d7f08b90365eff5";
    let page = text(get(test_db, empty, Some(ALICE)).await).await;
    for fragment in [
        "<title>R1:85948bd7ad4b</title>",
        "Empty Commit</h1>",
        "This commit is empty and does not affect any paths.",
        r#"<td class="phui-status-item-note">Authored on </td>"#,
        r#"<span id="commit-branches">Unknown</span>"#,
    ] {
        assert!(page.contains(fragment), "{fragment}\n{page}");
    }
    assert!(!page.contains("Changes ("), "{page}");
    assert!(!page.contains("Unpublished"), "{page}");
    test_db
        .execute(
            "INSERT INTO `{ns}_repository`.repository_commit (id, repositoryID, phid, \
               commitIdentifier, epoch, auditStatus, summary, importStatus) VALUES \
             (16, 1, 'PHID-CMIT-gone', '9f1c2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c', \
               1794600500, 'none', 'Gone', 1035), \
             (17, 1, 'PHID-CMIT-unpublished', 'b1c2d3e4f5a6071829304a5b6c7d8e9f00112244', \
               1794600600, 'none', 'Unpublished', 11); \
             INSERT INTO `{ns}_repository`.repository_commitdata (commitID, authorName, \
               commitMessage, commitDetails) VALUES \
             (16, 'alice <alice@example.com>', 'Gone', '{}'), \
             (17, 'alice <alice@example.com>', 'Unpublished', '{}')",
        )
        .await;
    let gone = text(
        get(
            test_db,
            "/R1:9f1c2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c",
            Some(ALICE),
        )
        .await,
    )
    .await;
    for fragment in [
        "This commit no longer exists in the repository. It may have been part of a branch \
         which was deleted.",
        // Empty before it no longer exists, as PHP's panels go.
        "Empty Commit</h1>",
    ] {
        assert!(gone.contains(fragment), "{fragment}\n{gone}");
    }
    assert!(!gone.contains("commit-branches"), "{gone}");
    assert!(!gone.contains("Unpublished Commit"), "{gone}");
    let unpublished = text(
        get(
            test_db,
            "/R1:b1c2d3e4f5a6071829304a5b6c7d8e9f00112244",
            Some(ALICE),
        )
        .await,
    )
    .await;
    for fragment in [
        "Unpublished Commit · <a href=\"https://secure.phabricator.com/diviner/find/?name=Diffusion%20User%20Guide%3A%20Permanent%20Refs&amp;type=article&amp;jump=1\" target=\"_blank\">Learn More</a>",
        "No further details are available.",
        "This commit no longer exists in the repository. It may have been part of a branch",
        "<span class=\"phui-tag-core \">Unpublished</span>",
    ] {
        assert!(unpublished.contains(fragment), "{fragment}\n{unpublished}");
    }
    test_db
        .execute(
            "UPDATE `{ns}_repository`.repository_commitdata \
               SET commitDetails = '{\"holdReasons\":[\"x\"]}' WHERE commitID = 17; \
             INSERT INTO `{ns}_repository`.repository_commithint (repositoryPHID, \
               oldCommitIdentifier, newCommitIdentifier, hintType) VALUES \
             ('PHID-REPO-parity', '9f1c2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c', \
               NULL, 'unreadable')",
        )
        .await;
    for (path, reason) in [
        (
            "/R1:b1c2d3e4f5a6071829304a5b6c7d8e9f00112244",
            "unpublished commits with hold reasons",
        ),
        (
            "/R1:9f1c2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c",
            "commits with hints",
        ),
    ] {
        let response = get(test_db, path, Some(ALICE)).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    test_db
        .execute(
            "DELETE FROM `{ns}_repository`.repository_commit WHERE id IN (16, 17); \
             DELETE FROM `{ns}_repository`.repository_commitdata WHERE commitID IN (16, 17); \
             DELETE FROM `{ns}_repository`.repository_commithint",
        )
        .await;
}

async fn commit_revisions_render(test_db: &TestDatabase, hash: &str) {
    test_db
        .execute(
            "INSERT INTO `{ns}_repository`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-CMIT-delete', 32, 'PHID-DREV-one', 1, 0)",
        )
        .await;
    assert_page_contains(
        test_db,
        &format!("/R1:{hash}"),
        &[
            "Differential Revision </dt><dd class=\"phui-property-list-value\"><a href=\"/D1\" \
             class=\"phui-handle\">D1: One &lt;b&gt;</a> </dd>",
        ],
    )
    .await;
    test_db
        .execute(
            "INSERT INTO `{ns}_repository`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-CMIT-delete', 32, 'PHID-DREV-two', 2, 0)",
        )
        .await;
    let response = get(test_db, &format!("/R1:{hash}"), Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "commits with several revisions");
}

/// `wip/diffusion-tail-8`: a commit's timeline with subscribers, a
/// project and a comment, drawn by the revision timeline from the audit
/// tables, and the Tags panel; mentions and audit actions stay PHP's.
#[expect(
    clippy::too_many_lines,
    reason = "the rows, the page for alice and a visitor, then its fallbacks"
)]
async fn commit_timelines_render(test_db: &TestDatabase, hash: &str) {
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
               hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
               projectPathKey, properties, subtype, primarySlug) VALUES \
             (9, 'Gamma', 'PHID-PROJ-gamma', 'x', 1, 1, '0', 'users', 'users', 'users', \
               'project', 'blue', 'k', 0, 0, 0, 'g', 0, 'k009', '{{}}', 'default', 'gamma'); \
             INSERT INTO `{{ns}}_repository`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-CMIT-delete', 41, 'PHID-PROJ-gamma', 1, 0); \
             INSERT INTO `{{ns}}_audit`.audit_transaction (phid, authorPHID, objectPHID, \
               viewPolicy, editPolicy, commentVersion, commentPHID, transactionType, oldValue, \
               newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             ('PHID-XACT-CMIT-sub', '{ALICE_PHID}', 'PHID-CMIT-delete', 'public', '{ALICE_PHID}', \
               0, NULL, 'core:subscribers', '[]', '[\"{ALICE_PHID}\"]', \
               '{{\"source\":\"web\"}}', '{{}}', 1794700000, 1794700000), \
             ('PHID-XACT-CMIT-edge', '{ALICE_PHID}', 'PHID-CMIT-delete', 'public', '{ALICE_PHID}', \
               0, NULL, 'core:edge', '[]', '[\"PHID-PROJ-gamma\"]', \
               '{{\"source\":\"web\"}}', '{{\"edge:type\":41}}', 1794700000, 1794700000), \
             ('PHID-XACT-CMIT-comment', '{ALICE_PHID}', 'PHID-CMIT-delete', 'public', \
               '{ALICE_PHID}', 1, 'PHID-XCMT-commit', 'core:comment', 'null', 'null', \
               '{{\"source\":\"web\"}}', '{{}}', 1794800000, 1794800000); \
             INSERT INTO `{{ns}}_audit`.audit_transaction_comment (phid, transactionPHID, \
               authorPHID, viewPolicy, editPolicy, commentVersion, content, contentSource, \
               isDeleted, dateCreated, dateModified, isNewFile, lineNumber, lineLength, \
               hasReplies, attributes) VALUES \
             ('PHID-XCMT-commit', 'PHID-XACT-CMIT-comment', '{ALICE_PHID}', 'public', \
               '{ALICE_PHID}', 1, 'Looks **right**.', '{{\"source\":\"web\"}}', 0, \
               1794800000, 1794800000, 0, 0, 0, 0, '[]')"
        ))
        .await;
    assert_page_contains(
        test_db,
        &format!("/R1:{hash}"),
        &[
            r#"<div class="phui-curtain-panel-header">Tags</div><div class="phui-curtain-panel-body"><ul class="phabricator-handle-tag-list ">"#,
            ">Gamma</span></a>",
            " added a project: ",
            " added a subscriber: ",
            "<p>Looks <strong>right</strong>.</p>",
            "Quote Comment",
            &format!("R1:{hash}#"),
            " committed <a href=\"/R1:20fb56cd8ff000f2f791dc647906b4c5a9bef267\" class=\"phui-handle\" data-sigil=\"hovercard\"",
        ],
    )
    .await;
    // A logged-out visitor of a public install sees the project as
    // "Restricted Project", and no comment form to carry its token.
    test_db
        .execute(
            "UPDATE `{ns}_repository`.repository SET viewPolicy = 'public' WHERE id = 1; \
             INSERT IGNORE INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1)",
        )
        .await;
    let response = get_logged_out(test_db, &format!("/R1:{hash}"), None).await;
    assert_eq!(
        (response.status(), response.headers().get(FALLBACK_HEADER)),
        (StatusCode::OK, None)
    );
    let page = text(response).await;
    assert!(
        page.contains("</span>Restricted Project</span></span></li></ul>")
            && page.contains("<p>Looks <strong>right</strong>.</p>"),
        "{page}"
    );
    // Nothing of the project but "Restricted Project": no name, slug or
    // link, in the title either, and no project token (no comment form).
    assert!(
        !page.contains("Gamma")
            && !page.contains("/tag/")
            && !page.contains("PhabricatorProjectDatasource")
            && page
                .contains(" added a project: <span class=\"phui-handle\" data-sigil=\"hovercard\""),
        "{page}"
    );
    // Comments and transactions whose view policy is "users": PHP hides
    // them from visitors, Rust leaves the page to PHP.
    for (table, reason) in [
        ("audit_transaction_comment", "comments with custom policies"),
        ("audit_transaction", "transactions with custom policies"),
    ] {
        test_db
            .execute(&format!(
                "UPDATE `{{ns}}_audit`.{table} SET viewPolicy = 'users' \
                 WHERE phid LIKE 'PHID-X%-comm%'"
            ))
            .await;
        let response = get_logged_out(test_db, &format!("/R1:{hash}"), None).await;
        assert_eq!(fallback_reason(&response), reason);
        test_db
            .execute(&format!(
                "UPDATE `{{ns}}_audit`.{table} SET viewPolicy = 'public' \
                 WHERE phid LIKE 'PHID-X%-comm%'"
            ))
            .await;
    }
    test_db
        .execute(
            "UPDATE `{ns}_repository`.repository SET viewPolicy = 'users' WHERE id = 1; \
             DELETE FROM `{ns}_auth`.auth_hmackey WHERE keyName = 'csrf.alternate'",
        )
        .await;
    // A project alice can't see among the commit's tags: its token is
    // PHP's, and Rust draws nothing of it.
    test_db
        .execute(
            "INSERT INTO `{ns}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
               hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
               projectPathKey, properties, subtype, primarySlug) VALUES \
             (10, 'Hidden', 'PHID-PROJ-hidden', 'x', 1, 1, '0', 'no-one', 'no-one', \
               'no-one', 'project', 'red', 'k', 0, 0, 0, 'h', 0, 'k010', '{}', 'default', \
               'hidden'); \
             INSERT INTO `{ns}_repository`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-CMIT-delete', 41, 'PHID-PROJ-hidden', 1, 1)",
        )
        .await;
    let response = get(test_db, &format!("/R1:{hash}"), Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "handles Rust can't render");
    test_db
        .execute(
            "DELETE FROM `{ns}_repository`.edge WHERE dst = 'PHID-PROJ-hidden'; \
             DELETE FROM `{ns}_project`.project WHERE id = 10",
        )
        .await;
    // A mention's tag names the commit as its context: PHP's.
    test_db
        .execute(
            "UPDATE `{ns}_audit`.audit_transaction_comment SET content = 'Thanks @bob.' \
             WHERE phid = 'PHID-XCMT-commit'",
        )
        .await;
    let response = get(test_db, &format!("/R1:{hash}"), Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "mentions in commit comments");
    // Audit actions are PHP's.
    test_db
        .execute(
            "UPDATE `{ns}_audit`.audit_transaction_comment SET content = 'Fine.' \
             WHERE phid = 'PHID-XCMT-commit'; \
             UPDATE `{ns}_audit`.audit_transaction SET transactionType = \
               'diffusion.commit.accept', newValue = 'true' WHERE phid = 'PHID-XACT-CMIT-sub'",
        )
        .await;
    let response = get(test_db, &format!("/R1:{hash}"), Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "commit transactions Rust can't show"
    );
    test_db
        .execute(
            "DELETE FROM `{ns}_audit`.audit_transaction WHERE phid IN \
               ('PHID-XACT-CMIT-sub', 'PHID-XACT-CMIT-edge', 'PHID-XACT-CMIT-comment'); \
             DELETE FROM `{ns}_audit`.audit_transaction_comment; \
             DELETE FROM `{ns}_repository`.edge WHERE type = 41",
        )
        .await;
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the page, its fallbacks, then a commit still parsing"
)]
async fn commit_pages_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_repositories(&test_db).await;
    let _directory = insert_working_copy(&test_db).await;
    insert_imported_commits(&test_db).await;
    insert_branch_cursors(&test_db).await;
    // "Delete a.txt": its paths, its date and the import's transaction.
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_repository`.repository_commit SET auditStatus = 'none'; \
             UPDATE `{{ns}}_repository`.repository_commitdata \
               SET commitDetails = '{{\"authorEpoch\":1794600300}}' WHERE commitID = 14; \
             INSERT INTO `{{ns}}_repository`.repository_path (id, path, pathHash) VALUES \
             (1, '/dir', MD5('/dir')), (2, '/dir/a.txt', MD5('/dir/a.txt')); \
             INSERT INTO `{{ns}}_repository`.repository_pathchange (repositoryID, pathID, \
               commitID, changeType, fileType, isDirect, commitSequence) VALUES \
             (1, 1, 14, 3, 7, 1, 1794600300), (1, 2, 14, 3, 7, 1, 1794600300); \
             INSERT INTO `{{ns}}_audit`.audit_transaction (phid, authorPHID, objectPHID, \
               viewPolicy, editPolicy, commentVersion, transactionType, oldValue, newValue, \
               contentSource, metadata, dateCreated, dateModified) VALUES \
             ('PHID-XACT-CMIT-delete', '{ALICE_PHID}', 'PHID-CMIT-delete', 'public', \
               'no-one', 0, 'audit:commit', 'null', \
               '{{\"authorName\":\"alice\",\"authorPHID\":\"{ALICE_PHID}\",\
               \"committerName\":\"alice\",\"committerPHID\":\"{ALICE_PHID}\"}}', \
               '{{\"source\":\"daemon\",\"params\":[]}}', '{{}}', 1794600300, 1794600300)"
        ))
        .await;
    let hash = "20fb56cd8ff000f2f791dc647906b4c5a9bef267";
    assert_page_contains(
        &test_db,
        &format!("/R1:{hash}"),
        &[
            "<title>R1:20fb56cd8ff0</title>",
            r#"<a href="/diffusion/1/repository/master/" class="phui-crumb-view"><span class="phui-crumb-name"> Parity &lt;i&gt;</span> </a>"#,
            r#"<span class="visual-only phui-icon-view phui-font-fa fa-code-fork phui-header-icon""#,
            r#"Delete a.txt</span><div class="phui-header-subheader"><span class="phui-tag-view phui-tag-type-shade phui-tag-indigo phui-tag-shade phui-tag-border-none "><span class="phui-tag-core "><a href="/R1:20fb56cd8ff000f2f791dc647906b4c5a9bef267">20fb56cd8ff0</a></span></span>"#,
            r#"<a href="/diffusion/commit/edit/14/" class="phabricator-action-view-item">"#,
            r#"<a href="/R1%3A20fb56cd8ff000f2f791dc647906b4c5a9bef267?diff=1" class="phabricator-action-view-item">"#,
            r#"<a href="/search/rel/commit.has-revision/PHID-CMIT-delete/" class="phabricator-action-view-item" data-sigil="workflow">"#,
            "Automatically Subscribed</button>",
            r#"<div class="phui-curtain-panel-header">Tags</div><div class="phui-curtain-panel-body"><em>None</em></div>"#,
            r#"<div class="diffusion-commit-message phabricator-remarkup"><p>Delete a.txt</p></div>"#,
            r#"<td class="phui-status-item-target"><a href="/p/alice/" class="phui-handle phui-link-person">alice</a></td><td class="phui-status-item-note">Authored on Nov 13 2026, 8:05 PM</td>"#,
            r#"<a href="/R1:85948bd7ad4beca2df6fabad0d7f08b90365eff5" class="phui-handle" data-sigil="hovercard""#,
            ">R1:85948bd7ad4b: Add a.txt and a link</a></span>",
            r#"<span id="commit-branches">Unknown</span>"#,
            " committed <a href=\"/R1:20fb56cd8ff000f2f791dc647906b4c5a9bef267\" class=\"phui-handle\" data-sigil=\"hovercard\"",
            "<span class=\"phui-header-header\">Changes (2)</span>",
            r#"<a href="/diffusion/1/history/master/dir;20fb56cd8ff000f2f791dc647906b4c5a9bef267" class="diffusion-link-icon" data-sigil="has-tooltip""#,
            "<span class=\"phui-header-header\">R1:20fb56cd8ff0</span>",
            "&quot;ref&quot;:&quot;master\\/dir\\/a.txt;20fb56cd8ff000f2f791dc647906b4c5a9bef267&quot;",
            "&quot;inlineURI&quot;:&quot;\\/diffusion\\/inline\\/edit\\/PHID-CMIT-delete\\/&quot;",
            r#"action="/diffusion/commit/edit/14/comment/""#,
            "<option value=\"auditors\">Change Auditors</option>",
            "&quot;diffusion-commit-branches&quot;:[{&quot;\\/diffusion\\/1\\/commit\\/20fb56cd8ff000f2f791dc647906b4c5a9bef267\\/branches\\/&quot;:&quot;commit-branches&quot;",
        ],
    )
    .await;
    // The author can't accept their own commit.
    let page = text(get(&test_db, &format!("/R1:{hash}"), Some(ALICE)).await).await;
    assert!(!page.contains("Accept Commit"));
    for (path, reason) in [
        // The raw diff is stored once PHP has made the integrity key.
        (
            format!("/R1:{hash}?diff=1"),
            "an HMAC key PHP has not made yet",
        ),
        ("/R1:20fb56".to_owned(), "abbreviated commit hashes"),
    ] {
        let response = get(&test_db, &path, Some(ALICE)).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    // A commit Git doesn't know: PHP's 404.
    let response = get(
        &test_db,
        "/R1:9f1c2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c",
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    commits_without_changes_render(&test_db).await;
    commit_timelines_render(&test_db, hash).await;
    commit_revisions_render(&test_db, hash).await;
    test_db
        .execute(
            "DELETE FROM `{ns}_repository`.edge WHERE src = 'PHID-CMIT-delete'; \
             UPDATE `{ns}_repository`.repository_commit SET auditStatus = 'needs-audit' \
             WHERE id = 14",
        )
        .await;
    let response = get(&test_db, &format!("/R1:{hash}"), Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "commits with audits");
    // A commit Git knows which the repository hasn't imported.
    test_db
        .execute(
            "DELETE FROM `{ns}_repository`.repository_commit \
             WHERE commitIdentifier = '85948bd7ad4beca2df6fabad0d7f08b90365eff5'",
        )
        .await;
    assert_page_contains(
        &test_db,
        "/R1:85948bd7ad4beca2df6fabad0d7f08b90365eff5",
        &[
            "<title>Commit Still Parsing</title>",
            r#"<span class="phui-crumb-view phabricator-last-crumb"><span class="phui-crumb-name"> 85948bd7ad4b</span> </span>"#,
            r#"<h1 class="phui-info-view-head">Commit Still Parsing</h1><div class="phui-info-view-body">Failed to load the commit because the commit has not been parsed yet.</div>"#,
        ],
    )
    .await;
    // An abbreviated commit on the way (PHP's `withIdentifiers()` matches
    // the prefix): PHP's, once the grandparent has a path change.
    test_db
        .execute(
            "INSERT INTO `{ns}_repository`.repository_pathchange (repositoryID, pathID, \
               commitID, changeType, fileType, isDirect, commitSequence) VALUES \
             (1, 1, 11, 1, 7, 1, 1794600000)",
        )
        .await;
    let response = get(
        &test_db,
        &format!("/diffusion/1/browse/master/README;20fb56cd8ff0?before={hash}"),
        Some(ALICE),
    )
    .await;
    assert_eq!(fallback_reason(&response), "abbreviated commit hashes");
    test_db
        .execute("DELETE FROM `{ns}_repository`.repository_pathchange WHERE commitID = 11")
        .await;
    // The previous commit of a file through a commit Diffusion hasn't
    // imported (the grandparent of `before`): PHP's fatal error.
    test_db
        .execute(
            "DELETE FROM `{ns}_repository`.repository_commit \
             WHERE commitIdentifier = 'd61f24fe3e14bb3307532a9bc02968d7462cb336'",
        )
        .await;
    let response = get(
        &test_db,
        &format!("/diffusion/1/browse/master/README;{hash}?before={hash}"),
        Some(ALICE),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::INTERNAL_SERVER_ERROR,
        "{}",
        fallback_reason(&response)
    );
    let page = text(response).await;
    assert!(
        page.contains("Call to a member function getID() on null"),
        "{page}"
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn repository_refs_render_in_both_styles() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_repositories(&test_db).await;
    let _directory = insert_working_copy(&test_db).await;
    assert_both_styles(
        &test_db,
        "/diffusion/1/branches/",
        "Branches \u{b7} R1",
        &[
            r#"<a href="/diffusion/1/repository/master/" class="phui-crumb-view"><span class="phui-crumb-name"> Parity &lt;i&gt;</span> </a>"#,
            r#"<div class="phui-header-shell "><h1 class="phui-header-view"><div class="phui-header-row"><div class="phui-header-col2"><span class="phui-header-header"><span class="visual-only phui-icon-view phui-font-fa fa-code-fork phui-header-icon" data-meta="0_10" aria-hidden="true"></span>Branches</span><div class="phui-header-subheader"><span class="phui-tag-view phui-tag-type-outline phui-tag-indigo phui-tag-border-none diffusion-header-branch-tag"><span class="phui-tag-core ">master</span></span></div>"#,
            r#"<li class="phui-list-item-view phui-list-item-type-link phui-list-item-has-icon phui-list-item-selected "><a href="/diffusion/1/branches/master/" class="phui-list-item-href" data-sigil="">"#,
            r#"<div class="phui-oi-status-icon" data-sigil="has-tooltip" data-meta="0_0"><span class="visual-only phui-icon-view phui-font-fa fa-star" data-meta="0_1" aria-hidden="true"></span></div>"#,
            r#"<a href="/diffusion/1/history/feature/" class="phui-oi-link" title="feature">feature</a>"#,
            r#"<span class="phui-button-bar "><a class="button has-icon phui-button-simple phui-button-bar-first" href="/diffusion/1/compare/?head=feature" role="button" data-sigil="has-tooltip workflow" data-meta="0_6">"#,
        ],
    )
    .await;
    assert_both_styles(
        &test_db,
        "/diffusion/1/tags/",
        "Tags \u{b7} R1",
        &[
            r#"<body class="device-desktop phui-theme-blindigo diffusion-history-view">"#,
            r#"<ul class="phui-oi-list-view phui-oi-list-flush diffusion-history-list">"#,
            r#"<a href="/diffusion/1/history/master/;v2" class="phui-oi-link" title="v2">v2</a>"#,
            r#"<li class="phui-oi-attribute"><span class="phui-oi-attribute-spacer">·</span>Version 2</li>"#,
            r#"href="/diffusion/1/browse/master/;v1" role="button" data-sigil="has-tooltip" data-meta="0_6">"#,
        ],
    )
    .await;
    for (path, reason) in [
        // An offset is the pager's (past the branches here); other
        // parameters are PHP's.
        (
            "/diffusion/1/branches/?offset=100",
            "a repository without branches",
        ),
        (
            "/diffusion/1/branches/?offset=1&x=1",
            "a query string the pages don't read",
        ),
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    // The tags of a commit: "Tags for" the commit in the crumbs.
    let page = text(get(&test_db, "/diffusion/1/tags/master/;v1", Some(ALICE)).await).await;
    assert!(
        page.contains(
            "<a href=\"/R1:d61f24fe3e14bb3307532a9bc02968d7462cb336\" class=\"phui-crumb-view \
             phabricator-last-crumb\"><span class=\"phui-crumb-name\"> Tags for d61f24fe3e14</span>"
        ),
        "{page}"
    );
    // `git tag --contains`: the later tag too.
    assert!(page.contains("title=\"v1\">v1</a>"), "{page}");
    assert!(page.contains("title=\"v2\">v2</a>"), "{page}");
    // The branches which contain a commit.
    let page = text(get(&test_db, "/diffusion/1/branches/master/;v1", Some(ALICE)).await).await;
    assert!(page.contains("diffusion-branch-list"), "{page}");
    test_db.drop_databases().await;
}

/// Files: without an author, an image (2), a binary (3), text (4), a file
/// attached to D1 (5) and one attached to a build log (7); and one alice
/// uploaded (6); with their blobs.
async fn insert_files(test_db: &TestDatabase) {
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_file`.file_storageblob (id, data, dateCreated, dateModified) \
             VALUES (2, X'89504e470d0a1a0a00', 1, 1), (3, X'00010203', 1, 1), \
               (4, 'hello', 1, 1), (5, X'00', 1, 1), (6, X'00', 1, 1), (7, X'00', 1, 1), \
               (8, 'a <b>\\n', 1, 1); \
             INSERT INTO `{{ns}}_file`.file (id, phid, name, mimeType, byteSize, storageEngine, \
               storageFormat, storageHandle, dateCreated, dateModified, secretKey, metadata, \
               mailKey, viewPolicy, authorPHID) VALUES \
             (2, 'PHID-FILE-pixel', 'pixel <1>.png', 'image/png', 1536, 'blob', 'raw', '2', 1, \
               1, 'keypxxxxxxxxxxxxxxxx', '{{\"width\":1200,\"height\":3,\"canCDN\":1}}', 'k', \
               'users', NULL), \
             (3, 'PHID-FILE-blob', 'blob.bin', 'application/octet-stream', 4, 'blob', 'raw', \
               '3', 1, 1, 'keyxxxxxxxxxxxxxxxxx', '{{}}', 'k', 'users', NULL), \
             (4, 'PHID-FILE-text', 'notes.txt', 'text/plain', 5, 'blob', 'raw', '4', 1, 1, \
               'keyxxxxxxxxxxxxxxxxx', '{{}}', 'k', 'users', NULL), \
             (5, 'PHID-FILE-attached', 'attached.bin', 'application/octet-stream', 1, 'blob', \
               'raw', '5', 1, 1, 'keyxxxxxxxxxxxxxxxxx', '{{}}', 'k', 'users', NULL), \
             (6, 'PHID-FILE-alice', 'alice.bin', 'application/octet-stream', 1, 'blob', 'raw', \
               '6', 1, 1, 'keyxxxxxxxxxxxxxxxxx', '{{}}', 'k', 'users', '{ALICE_PHID}'), \
             (7, 'PHID-FILE-log', 'log.bin', 'application/octet-stream', 1, 'blob', 'raw', \
               '7', 1, 1, 'keyxxxxxxxxxxxxxxxxx', '{{}}', 'k', 'users', NULL), \
             (8, 'PHID-FILE-source', 'notes.zzz', 'application/octet-stream', 5, 'blob', \
               'raw', '8', 1, 1, 'keyxxxxxxxxxxxxxxxxx', '{{}}', 'k', 'users', NULL); \
             INSERT INTO `{{ns}}_file`.file_attachment (objectPHID, filePHID, attacherPHID, \
               attachmentMode, dateCreated, dateModified) VALUES \
             ('PHID-DREV-one', 'PHID-FILE-attached', NULL, 'attach', 1, 1), \
             ('PHID-HMCL-log', 'PHID-FILE-log', NULL, 'attach', 1, 1)"
        ))
        .await;
}

#[tokio::test]
#[expect(clippy::too_many_lines, reason = "one fixture, each page of it")]
async fn file_pages_render_in_both_styles() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_files(&test_db).await;
    assert_both_styles(
        &test_db,
        "/F2",
        "\u{21ea} pixel &lt;1&gt;.png",
        &[
            r#"<a href="/F2" class="phui-crumb-view phabricator-last-crumb"><span class="phui-crumb-name"> F2</span> </a>"#,
            r#"<a class="policy-link" href="/policy/explain/PHID-FILE-pixel/view/" data-sigil="workflow">All Users</a>"#,
            r#"data-sigil="document-engine-view-dropdown""#,
            r#"<div class="document-engine-image"><a href="http://phab-rust-1.tail153c3.ts.net/file/data/keypxxxxxxxxxxxxxxxx/PHID-FILE-pixel/pixel_1_.png" rel="noreferrer"><img alt="pixel &lt;1&gt;.png (3×1,200 px, 1 KB)""#,
            r#"<dt class="phui-property-list-key">Attributes </dt><dd class="phui-property-list-value">Image, Can CDN </dd>"#,
            r#"<tr class="no-data"><td colspan="3">No data available.</td></tr>"#,
            r#"<div class="phui-curtain-panel-header">Dimensions</div><div class="phui-curtain-panel-body">1,200px × 3px</div>"#,
            r#"<a href="/file/edit/2/" class="phabricator-action-view-item" data-sigil="workflow">"#,
            r#"<form class="" action="/file/edit/2/comment/" method="POST""#,
            "phabricator-transaction-comment-form",
        ],
    )
    .await;
    // `/file/view/<id>/` is the same page.
    assert_both_styles(
        &test_db,
        "/file/view/2/",
        "\u{21ea} pixel &lt;1&gt;.png",
        &[r#"<a href="/F2" class="phui-crumb-view phabricator-last-crumb">"#],
    )
    .await;
    assert_both_styles(
        &test_db,
        "/F3",
        "\u{21ea} blob.bin",
        &[
            "<div class=\"document-engine-message\">No document engine can render the contents of this file.</div>",
            r#"data-sigil="download""#,
            "Download File",
        ],
    )
    .await;
    assert_both_styles(
        &test_db,
        "/F5",
        "\u{21ea} attached.bin",
        &[
            r#"<tr><td class="pri wide"><a href="/D1" class="phui-handle">D1: One &lt;b&gt;</a></td><td>Attached</td><td><a class="button button-grey small has-text icon-last phui-button-default " href="/file/ui/detach/PHID-DREV-one/PHID-FILE-attached/" role="button" data-sigil="workflow"><div class="phui-button-text">Detach File</div></a></td></tr>"#,
        ],
    )
    .await;
    // Its "Detach File" dialog, as a page under the Files crumb.
    assert_page_contains(
        &test_db,
        "/file/ui/detach/PHID-DREV-one/PHID-FILE-attached/",
        &[
            "<p class=\"aphront-dialog-view-paragraph\">Detach the file <strong>",
            "</strong> from the object <strong>",
            ">Detach File</button>",
            r#"<span class="phui-crumb-name"> Files</span>"#,
        ],
    )
    .await;
    // The same dialog in PHP's workflow.
    let response = get(
        &test_db,
        "/file/ui/detach/PHID-DREV-one/PHID-FILE-attached/?__wflow__=true&__ajax__=true\
         &__metablock__=2",
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let answer = text(response).await;
    assert!(
        answer.starts_with("for (;;);{\"error\":null,\"payload\":{\"dialog\":"),
        "{answer}"
    );
    assert!(
        answer.contains(
            "Detach the file \\u003cstrong\\u003e\\u003ca href=\\\"\\/F5\\\" \
             class=\\\"phui-handle\\\"\\u003eF5: attached.bin"
        ),
        "{answer}"
    );
    // Her own file: she edits it and changes its subscribers.
    assert_both_styles(
        &test_db,
        "/F6",
        "\u{21ea} alice.bin",
        &[
            r#"<div class="phui-curtain-panel-header">Authored By</div>"#,
            "phui-curtain-object-ref-view phui-curtain-object-ref-view-highlighted",
            r#"<td class="phui-curtain-object-ref-view-title-cell"><a href="/p/alice/" class="phui-handle phui-link-person">alice</a></td>"#,
            r#"<a href="/file/edit/6/" class="phabricator-action-view-item"><span"#,
            "Automatically Subscribed",
            r#"<option value="subscriberPHIDs">Change Subscribers</option>"#,
            r#"<form class="phui-comment-has-actions" action="/file/edit/6/comment/""#,
        ],
    )
    .await;
    // Text shown first by the PDF engine (a viewable MIME type): the
    // file's link (`PhabricatorFileLinkView`).
    let response = get(&test_db, "/F4", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        text(response)
            .await
            .contains(r#"<div class="document-engine-pdf"><a href=""#)
    );
    let response = get(&test_db, "/F2?__x=1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "query parameters");
    // Text the source engine shows: no lexer for `.zzz`, so the text is
    // escaped as PHP's fallback does.
    let response = get(&test_db, "/F8", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(
        page.contains(
            "<div class=\"document-engine-text\"><div class=\"phabricator-source-code-container\">\
             <table class=\"phabricator-source-code-view remarkup-code PhabricatorMonospaced\" \
             data-sigil=\"phabricator-source has-symbols\" data-meta=\"0_"
        ),
        "{page}"
    );
    assert!(
        page.contains(
            "<tr><th class=\"phabricator-source-line\"><a data-n=\"1\"></a></th><td \
             class=\"phabricator-source-code\">a &lt;b&gt;\n</td></tr>"
        ),
        "{page}"
    );
    // Lines highlighted, the first the line linker's anchor; a zero
    // discards the range.
    for path in ["/F8$1", "/file/view/8/$1-1", "/file/view/8/source/$1"] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let page = text(response).await;
        assert!(
            page.contains(
                "<tr class=\"phabricator-source-highlight\" id=\"phabricator-line-linker-anchor\">\
                 <th class=\"phabricator-source-line\"><a data-n=\"1\"></a></th>"
            ),
            "{path}: {page}"
        );
    }
    let page = text(get(&test_db, "/F8$0-1", Some(ALICE)).await).await;
    assert!(!page.contains("phabricator-source-highlight"), "{page}");
    // Another engine selected; an unknown one shows the first.
    let page = text(get(&test_db, "/file/view/8/hexdump/", Some(ALICE)).await).await;
    assert!(
        page.contains(
            "<div class=\"document-engine-hexdump PhabricatorMonospaced\">00000000  61 20 3c 62 3e 0a"
        ),
        "{page}"
    );
    assert!(page.contains("fa-microchip"), "{page}");
    let page = text(get(&test_db, "/file/view/8/nope/", Some(ALICE)).await).await;
    assert!(
        page.contains("<div class=\"document-engine-text\">"),
        "{page}"
    );
    // The modern style highlights the lines of text it shows; an engine
    // key changes nothing on its page.
    for path in ["/F4$1", "/file/view/4/$1", "/file/view/4/hexdump/$1-3"] {
        let response = get(&test_db, path, Some(ALICE_MODERN)).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let page = text(response).await;
        assert!(
            page.contains(
                "<tr id=\"L1\" class=\"file-line-selected\"><th scope=\"row\"><a href=\"#L1\">1</a></th><td><pre>hello</pre></td></tr>"
            ),
            "{path}: {page}"
        );
    }
    let page = text(get(&test_db, "/file/view/4/hexdump/", Some(ALICE_MODERN)).await).await;
    assert!(
        page.contains("<pre class=\"file-text\">hello</pre>"),
        "{page}"
    );
    // A file the modern page doesn't show as text: its page, without lines.
    let response = get(&test_db, "/F8$1", Some(ALICE_MODERN)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(!page.contains("file-lines"), "{page}");
    // The source engine's standalone page shows the same view.
    assert_page_contains(
        &test_db,
        "/file/document/source/PHID-FILE-source/",
        &[
            "<title>\u{21ea} Document</title>",
            "<div class=\"phui-box phui-box-border phui-object-box mlt mll mlr \
             phui-box-blue-property \"><div class=\"document-engine-text\"><div \
             class=\"phabricator-source-code-container\"><table \
             class=\"phabricator-source-code-view remarkup-code PhabricatorMonospaced\" \
             data-sigil=\"phabricator-source has-symbols\" data-meta=\"0_0\">",
            "class=\"phabricator-source-code\">a &lt;b&gt;\n</td></tr>",
        ],
    )
    .await;
    // A timeline of name and alternate text changes; other transactions
    // and files made by the edit form go to PHP.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_file`.file_transaction (phid, authorPHID, objectPHID, \
               viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, oldValue, \
               newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             ('PHID-XACT-FILE-n', '{ALICE_PHID}', 'PHID-FILE-source', 'public', \
               '{ALICE_PHID}', NULL, 0, 'file:name', '\"notes.txt\"', '\"notes <b>.zzz\"', \
               '{{\"source\":\"web\"}}', '{{}}', 1, 1), \
             ('PHID-XACT-FILE-a', '{ALICE_PHID}', 'PHID-FILE-source', 'public', \
               '{ALICE_PHID}', NULL, 0, 'file:alt', 'null', '\"a & b\"', \
               '{{\"source\":\"web\"}}', '{{}}', 2, 2), \
             ('PHID-XACT-FILE-r', '{ALICE_PHID}', 'PHID-FILE-source', 'public', \
               '{ALICE_PHID}', NULL, 0, 'file:alt', '\"a & b\"', '\"\"', \
               '{{\"source\":\"web\"}}', '{{}}', 3, 3), \
             ('PHID-XACT-FILE-s', '{ALICE_PHID}', 'PHID-FILE-source', 'public', \
               '{ALICE_PHID}', NULL, 0, 'core:subscribers', '[]', '[\"{ALICE_PHID}\"]', \
               '{{\"source\":\"web\"}}', '{{}}', 4, 4), \
             ('PHID-XACT-FILE-c', '{ALICE_PHID}', 'PHID-FILE-blob', 'public', \
               '{ALICE_PHID}', NULL, 0, 'core:create', 'null', 'true', '{{\"source\":\"web\"}}', \
               '{{\"core.create\":true}}', 1, 1), \
             ('PHID-XACT-FILE-v', '{ALICE_PHID}', 'PHID-FILE-alice', 'public', \
               '{ALICE_PHID}', NULL, 0, 'core:view-policy', '\"users\"', '\"public\"', \
               '{{\"source\":\"web\"}}', '{{}}', 1, 1), \
             ('PHID-XACT-FILE-b', '{ALICE_PHID}', 'PHID-FILE-alice', 'public', \
               '{ALICE_PHID}', NULL, 0, 'core:subscribers', '[]', '[\"{BOB_PHID}\"]', \
               '{{\"source\":\"web\"}}', '{{}}', 2, 2), \
             ('PHID-XACT-FILE-w', '{ALICE_PHID}', 'PHID-FILE-alice', 'public', \
               '{ALICE_PHID}', NULL, 0, 'core:view-policy', '\"public\"', '\"PHID-PLCY-x\"', \
               '{{\"source\":\"web\"}}', '{{}}', 2, 2), \
             ('PHID-XACT-FILE-u', '{ALICE_PHID}', 'PHID-FILE-alice', 'public', \
               '{ALICE_PHID}', NULL, 0, 'core:view-policy', '\"PHID-PLCY-x\"', \
               '\"{BOB_PHID}\"', '{{\"source\":\"web\"}}', '{{}}', 3, 3), \
             ('PHID-XACT-FILE-o', '{ALICE_PHID}', 'PHID-FILE-text', 'public', \
               '{ALICE_PHID}', NULL, 0, 'core:view-policy', '\"users\"', \
               '\"PHID-PROJ-secret\"', '{{\"source\":\"web\"}}', '{{}}', 1, 1); \
             INSERT INTO `{{ns}}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
               hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
               projectPathKey, properties, subtype, primarySlug) VALUES \
             (93, 'Secret', 'PHID-PROJ-secret', 'x', 1, 1, '0', 'no-one', 'no-one', 'no-one', \
               'project', 'blue', 'k', 0, 0, 0, 'c', 0, 'k093', '{{}}', 'default', 'secret')"
        ))
        .await;
    let response = get(&test_db, "/F8", Some(ALICE)).await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{}",
        fallback_reason(&response)
    );
    let page = text(response).await;
    for title in [
        " updated the name for this file from \"<span class=\"phui-timeline-value\">notes.txt\
         </span>\" to \"<span class=\"phui-timeline-value\">notes &lt;b&gt;.zzz</span>\".",
        " set the alternate text for this file to <span class=\"phui-timeline-value\">a &amp; \
         b</span>.",
        " removed the alternate text for this file (was <span class=\"phui-timeline-value\">a \
         &amp; b</span>).",
        " added a subscriber: <a href=\"/p/alice/\" class=\"phui-handle phui-link-person\" \
         data-sigil=\"hovercard\"",
    ] {
        assert!(page.contains(title), "{title}: {page}");
    }
    // View policies: global, custom (their dialog) and users' names, as
    // `renderPolicyName()`.
    let response = get(&test_db, "/F6", Some(ALICE)).await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{}",
        fallback_reason(&response)
    );
    let page = text(response).await;
    for title in [
        " changed the visibility from \"All Users\" to \"Public (No Login Required)\".",
        " changed the visibility from \"Public (No Login Required)\" to \"<a \
         href=\"/transactions/new/PHID-XACT-FILE-w/\" data-sigil=\"workflow\">Custom \
         Policy</a>\".",
        " changed the visibility from \"<a href=\"/transactions/old/PHID-XACT-FILE-u/\" \
         data-sigil=\"workflow\">Custom Policy</a>\" to \"<a href=\"/p/bob/\">bob (Bob \
         Builder)</a>\".",
    ] {
        assert!(page.contains(title), "{title}: {page}");
    }
    // Subscriber changes are weaker than the others: last of their group
    // (`getActionStrength()`), though saved before.
    let (subscribed, last_policy) = (
        page.find(" added a subscriber: ").unwrap(),
        page.find("bob (Bob Builder)").unwrap(),
    );
    assert!(subscribed > last_policy, "{page}");
    for (path, reason) in [
        ("/F3", "files created by their edit form"),
        // A project Alice can't see isn't named: PHP's.
        ("/F4", "view policies Rust can't describe"),
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    // A file archiving a build log the viewer can't see: the log isn't
    // listed.
    let response = get(&test_db, "/F7", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    // PHP's 404 page.
    let response = get(&test_db, "/F99", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    // The detach dialog of a file which no longer exists: the rejected
    // attachment's exception, its policy the install's most open one
    // (`getMostOpenPolicy()`: all users, the install not being public).
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_file`.file_attachment (objectPHID, filePHID, attacherPHID, \
               attachmentMode, dateCreated, dateModified) VALUES \
             ('{ALICE_PHID}', 'PHID-FILE-missing', NULL, 'attach', 1, 1)"
        ))
        .await;
    let response = get(
        &test_db,
        &format!("/file/ui/detach/{ALICE_PHID}/PHID-FILE-missing/"),
        Some(ALICE),
    )
    .await;
    // PHP draws its policy exceptions with a 200.
    assert_eq!(response.status(), StatusCode::OK);
    let dialog = text(response).await;
    for expected in [
        "<title>You Shall Not Pass: Unknown Object (VOID)</title>",
        "Logged in users can take this action.",
    ] {
        assert!(dialog.contains(expected), "{expected}: {dialog}");
    }
    test_db.drop_databases().await;
}

/// Diffusion's identities, newest first, with the user each matches or is
/// assigned to.
#[tokio::test]
async fn identity_lists_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_repository`.repository_identity (id, phid, dateCreated, \
               dateModified, automaticGuessedUserPHID, manuallySetUserPHID, \
               currentEffectiveUserPHID, identityNameHash, identityNameRaw, \
               identityNameEncoding, authorPHID, emailAddress) VALUES \
             (1, 'PHID-RIDT-alice', 1, 1, '{ALICE_PHID}', NULL, '{ALICE_PHID}', \
               'aaaaaaaaaaaa', 'alice <alice@example.com>', 'utf8', 'x', 'alice@example.com'), \
             (2, 'PHID-RIDT-else', 1, 1, NULL, 'unassigned()', NULL, 'bbbbbbbbbbbb', \
               'Someone <someone@example.com>', 'utf8', 'x', 'someone@example.com'), \
             (3, 'PHID-RIDT-bob', 1, 1, NULL, '{BOB_PHID}', '{BOB_PHID}', 'cccccccccccc', \
               'Bob', 'utf8', 'x', NULL)"
        ))
        .await;
    for path in ["/diffusion/identity/", "/diffusion/identity/query/all/"] {
        assert_page_contains(
            &test_db,
            path,
            &[
                "<title>Query: All Identities</title>",
                r#"<span class="phui-crumbs-action-name">Create Identity</span>"#,
                r#"<span class="phui-oi-objname" data-sigil="ungrabbable">Identity 3</span> <a href="/diffusion/identity/view/3/" class="phui-oi-link" title="Bob">Bob</a>"#,
                r#"<span class="phui-oi-icon-label">Assigned To: bob</span>"#,
                r#"<span class="phui-oi-icon-label">Explicitly Unassigned</span>"#,
                r#"<input name="assignedPHIDs" class="jx-tokenizer-input""#,
                r#"<option selected="selected" value="">(Show All)</option>"#,
            ],
        )
        .await;
    }
    let page = text(get(&test_db, "/diffusion/identity/", Some(ALICE)).await).await;
    let (bob, alice) = (
        page.find("Identity 3").unwrap(),
        page.find("Identity 1").unwrap(),
    );
    assert!(bob < alice, "newest first");
    // An identity's page: the assignments, the curtain and the timeline.
    assert_page_contains(
        &test_db,
        "/diffusion/identity/view/2/",
        &[
            "<title>Identity 2</title>",
            r#"<a href="/diffusion/identity/" class="phui-crumb-view"><span class="phui-crumb-name"> Identities</span> </a>"#,
            r#"<span class="visual-only phui-icon-view phui-font-fa fa-globe phui-header-icon" data-meta="0_4" aria-hidden="true"></span>Someone &lt;someone@example.com&gt;</span>"#,
            r#"<a href="/diffusion/identity/edit/2/" class="phabricator-action-view-item">"#,
            r#"<span class="phui-header-header">Identity Assignments<span class="phui-tag-view phui-tag-type-shade phui-tag-indigo phui-tag-shade phui-tag-icon-view "><span class="phui-tag-core "><span class="visual-only phui-icon-view phui-font-fa fa-bomb" data-meta="0_0" aria-hidden="true"></span>Unassigned</span></span></span>"#,
            r#"<dt class="phui-property-list-key">Assigned To </dt><dd class="phui-property-list-value"><em>Explicitly Unassigned</em> </dd>"#,
            r#"<div class="phui-timeline-event-view phui-timeline-spacer"></div><div class="phui-timeline-event-view the-worlds-end"></div>"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/diffusion/identity/view/3/",
        &[r#"<dt class="phui-property-list-key">Effective User </dt><dd class="phui-property-list-value"><a href="/p/bob/" class="phui-handle phui-link-person">bob</a> </dd>"#],
    )
    .await;
    for (path, reason) in [
        ("/diffusion/identity/?match=a", "a search query"),
        ("/diffusion/identity/query/nope/", "a saved search query"),
        ("/diffusion/identity/query/edit/?x=1", "a search query"),
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    assert_page_contains(
        &test_db,
        "/diffusion/identity/query/edit/",
        &[
            "<title>Saved Queries</title>",
            r#"<span class="phui-crumbs-action-name">Create Identity</span>"#,
            "Personal Saved Queries",
        ],
    )
    .await;
    test_db.drop_databases().await;
}

/// Herald's webhooks the viewer can see, active ones first.
#[tokio::test]
async fn webhook_lists_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_herald`.herald_webhook (id, phid, name, webhookURI, viewPolicy, \
               editPolicy, status, hmacKey, dateCreated, dateModified) VALUES \
             (1, 'PHID-HWBH-1', 'CI <x>', 'https://ci.example/?a=1&b=2', 'users', 'admin', \
               'firehose', 'k', 1, 1), \
             (2, 'PHID-HWBH-2', 'Old', 'https://old.example/', 'users', 'admin', 'disabled', \
               'k', 1, 1), \
             (3, 'PHID-HWBH-3', 'Secret', 'https://secret.example/', 'no-one', 'no-one', \
               'enabled', 'k', 1, 1)",
        )
        .await;
    assert_page_contains(
        &test_db,
        "/herald/webhook/",
        &[
            "<title>\u{263f} Query: Active</title>",
            r#"<a href="/herald/webhook/" class="phui-crumb-view"><span class="phui-crumb-name"> Webhooks</span> </a>"#,
            r#"<a href="/herald/webhook/edit/nocreate/" class="phui-crumbs-action phui-crumbs-action-disabled" data-sigil="workflow">"#,
            r#"title="CI &lt;x&gt;">CI &lt;x&gt;</a>"#,
            r#"<li class="phui-oi-attribute">https://ci.example/?a=1&amp;b=2</li>"#,
            r#"<span class="phui-oi-icon-label">Firehose</span>"#,
            r#"<input id="UQ0_6" type="checkbox" name="statuses[]" value="firehose" checked="checked" />"#,
            r#"href="/herald/query/advanced/?query=active""#,
        ],
    )
    .await;
    let page = text(get(&test_db, "/herald/webhook/", Some(ALICE)).await).await;
    assert!(
        !page.contains("Webhook 2") && !page.contains("Secret"),
        "{page}"
    );
    let page = text(get(&test_db, "/herald/webhook/query/all/", Some(ALICE)).await).await;
    assert!(
        page.contains("Webhook 2") && !page.contains("Secret"),
        "{page}"
    );
    assert!(page.contains("phui-oi-disabled"), "{page}");
    let response = get(&test_db, "/herald/webhook/?statuses[]=x", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);

    // Administrators create webhooks, build plans and repositories with
    // the builtin forms; configured forms go to PHP.
    record_setup_issues(&test_db, "[]", NOW - 10).await;
    test_db
        .execute("UPDATE `{ns}_user`.user SET isAdmin = 1 WHERE userName = 'alice'")
        .await;
    for (path, form) in [
        ("/herald/webhook/", "/herald/webhook/edit/form/default/"),
        (
            "/harbormaster/plan/",
            "/harbormaster/plan/edit/form/default/",
        ),
        ("/diffusion/", "/diffusion/edit/form/default/"),
    ] {
        assert_page_contains(
            &test_db,
            path,
            &[&format!(
                r#"<a href="{form}" class="phui-crumbs-action" data-sigil=""><span class="visual-only phui-icon-view phui-font-fa fa-plus""#
            )],
        )
        .await;
    }
    test_db
        .execute(
            "INSERT INTO `{ns}_search`.search_editengineconfiguration (id, phid, engineKey, \
               builtinKey, name, viewPolicy, properties, isDisabled, isDefault, dateCreated, \
               dateModified, isEdit, createOrder, editOrder, subtype) VALUES \
             (1, 'PHID-FORM-1', 'herald.webhook', 'default', 'Create Webhook', 'users', \
               '{}', 1, 1, 1, 1, 1, 0, 0, 'default')",
        )
        .await;
    let response = get(&test_db, "/herald/webhook/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "configured create forms");
    test_db.drop_databases().await;
}

/// Herald unusable (its view policy "no-one"): the webhooks' advanced
/// search is PHP's, and nothing is saved.
async fn unusable_herald_webhook_search(test_db: &TestDatabase) {
    // Herald unusable (its view policy "no-one"): the advanced search is
    // PHP's, and nothing is saved.
    let hidden = [(
        "phabricator.application-settings",
        serde_json::json!({"PHID-APPS-PhabricatorHeraldApplication": {"policy": {"view": "no-one"}}}),
    )];
    let response = get_configured(
        test_db,
        "/herald/webhook/query/advanced/",
        Some(ALICE),
        &hidden,
    )
    .await;
    assert_eq!(response.status().as_u16(), 421, "{response:?}");
    assert!(
        response.headers().contains_key(FALLBACK_HEADER),
        "{response:?}"
    );
    assert_eq!(
        text_rows(
            test_db,
            "SELECT CAST(COUNT(*) AS CHAR) FROM `{ns}_search`.search_savedquery \
             WHERE engineClassName = 'HeraldWebhookSearchEngine'"
        )
        .await,
        ["0"]
    );
}

/// `wip/herald-tail-4`: a tagged webhook's page shows its tags (newest
/// last, with hovercards), the creation form is the Phabricator style's
/// for viewers who may create webhooks, and the webhooks' advanced search
/// saves PHP's empty query.
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the tagged page, the creation form for both viewers, then the searches"
)]
async fn tagged_webhooks_the_creation_form_and_webhook_searches() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_herald`.herald_webhook (id, phid, name, webhookURI, viewPolicy, \
               editPolicy, status, hmacKey, dateCreated, dateModified) VALUES \
             (1, 'PHID-HWBH-1', 'CI', 'https://ci.example/', 'users', 'admin', 'enabled', \
               'abcdefghijklmnopqrstuvwxyz234567', 1, 1); \
             INSERT INTO `{ns}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
               hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
               projectPathKey, properties, subtype, primarySlug) VALUES \
             (1, 'Frontend', 'PHID-PROJ-front', 'x', 1, 1, '0', 'users', 'users', 'users', \
               'project', 'blue', 'k', 0, 0, 0, 'a', 0, 'k001', '{}', 'default', 'frontend'), \
             (2, 'Backend', 'PHID-PROJ-back', 'x', 1, 1, '0', 'users', 'users', 'users', \
               'tag', 'red', 'k', 0, 0, 0, 'b', 0, 'k002', '{}', 'default', 'backend'); \
             INSERT INTO `{ns}_herald`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-HWBH-1', 41, 'PHID-PROJ-front', 1, 0), \
             ('PHID-HWBH-1', 41, 'PHID-PROJ-back', 2, 0)",
        )
        .await;
    let body = ok_text(get(&test_db, "/herald/webhook/view/1/", Some(ALICE)).await).await;
    let front = body
        .find("aria-hidden=\"true\"></span>Frontend</span></a>")
        .unwrap_or_else(|| panic!("{body}"));
    let back = body
        .find("aria-hidden=\"true\"></span>Backend</span></a>")
        .unwrap_or_else(|| panic!("{body}"));
    assert!(front < back, "{body}");
    assert!(
        body.contains(
            "<a href=\"/tag/frontend/\" class=\"phui-tag-view phui-tag-type-shade phui-tag-blue \
             phui-tag-shade phui-tag-icon-view \" data-sigil=\"hovercard\""
        ),
        "{body}"
    );
    // A tag the viewer can't see is "Restricted Project", as PHP's
    // handle shows it (`wip/dashboards-tail-3`; PHP's before).
    test_db
        .execute("UPDATE `{ns}_project`.project SET viewPolicy = 'no-one' WHERE id = 2")
        .await;
    let body = ok_text(get(&test_db, "/herald/webhook/view/1/", Some(ALICE)).await).await;
    assert!(
        body.contains("aria-hidden=\"true\"></span>Restricted Project</span></span>"),
        "{body}"
    );
    assert!(
        !body.contains("Backend") && !body.contains("/tag/backend/"),
        "{body}"
    );

    // The creation form, for administrators; the others get the edit
    // engine's policy exception (`wip/herald-tail-5`), but for posts.
    assert_page_contains(
        &test_db,
        "/herald/webhook/edit/",
        &[
            "<title>You Shall Not Pass: Unknown Object (????)</title>",
            r#"<div class="aphront-policy-rejection">You do not have permission to edit this object.</div>"#,
            "Administrators can take this action.",
        ],
    )
    .await;
    let count_rows = async |table: &str| -> i64 {
        phab_db::sqlx::query_scalar(&format!(
            "SELECT COUNT(*) FROM {}",
            test_db.database().table("herald", table)
        ))
        .fetch_one(test_db.database().pool())
        .await
        .unwrap()
    };
    let before = (
        count_rows("herald_webhook").await,
        count_rows("herald_webhooktransaction").await,
    );
    let token = alice_csrf_token(&test_db).await;
    let response = post(
        &test_db,
        "/herald/webhook/edit/",
        &[
            ("__csrf__", &token),
            ("__form__", "1"),
            ("name", "x"),
            ("uri", "https://example.com/"),
            ("status", "enabled"),
        ],
        None,
    )
    .await;
    assert_eq!(
        fallback_reason(&response),
        "viewers who can't create webhooks"
    );
    // Nothing written: the creation is PHP's.
    let after = (
        count_rows("herald_webhook").await,
        count_rows("herald_webhooktransaction").await,
    );
    assert_eq!(after, before);
    test_db
        .execute("UPDATE `{ns}_user`.user SET isAdmin = 1 WHERE userName = 'alice'")
        .await;
    record_setup_issues(&test_db, "[]", NOW - 60).await;
    let body = ok_text(get(&test_db, "/herald/webhook/edit/", Some(ALICE)).await).await;
    for expected in [
        "Create Webhook</title>",
        "action=\"/herald/webhook/edit/\"",
        "name=\"editEngine\" value=\"true\"",
        "<option selected=\"selected\" value=\"enabled\">Enabled</option>",
        r"\/policy\/edit\/type\/HWBH\/",
        "<button type=\"submit\" name=\"__submit__\">Create Webhook</button>",
        "aphront-form-required",
    ] {
        assert!(body.contains(expected), "{expected}: {body}");
    }
    let response = get(&test_db, "/herald/webhook/edit/?name=x", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "the webhook creation form");
    assert_eq!(
        text_rows(
            &test_db,
            "SELECT CAST(COUNT(*) AS CHAR) FROM `{ns}_herald`.herald_webhook"
        )
        .await,
        ["1"]
    );

    unusable_herald_webhook_search(&test_db).await;

    // The advanced search saves PHP's empty query; the Saved Queries page.
    let body = ok_text(get(&test_db, "/herald/webhook/query/advanced/", Some(ALICE)).await).await;
    assert!(body.contains("Query: Advanced Search</title>"), "{body}");
    assert_eq!(
        text_rows(
            &test_db,
            "SELECT CAST(parameters AS CHAR) FROM `{ns}_search`.search_savedquery \
             WHERE engineClassName = 'HeraldWebhookSearchEngine'"
        )
        .await,
        ["{\"statuses\":[],\"ids\":[],\"phids\":[],\"projectPHIDs\":[],\"order\":null}"]
    );
    let body = ok_text(get(&test_db, "/herald/webhook/query/edit/", Some(ALICE)).await).await;
    assert!(body.contains("Saved Queries</title>"), "{body}");
    test_db.drop_databases().await;
}

/// The icon picker's dialog, as a page under the Files crumb.
#[tokio::test]
async fn icon_set_dialogs_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    assert_page_contains(
        &test_db,
        "/file/iconset/people/select/",
        &[
            "<title>Choose User Icon</title>",
            r#"<form action="/file/iconset/people/select/" method="POST" class="aphront-dialog-view " role="dialog" data-sigil="jx-dialog">"#,
            r#"<div class="icon-grid"><button class="icon-button" name="icon" value="person" type="submit" data-sigil="has-tooltip" data-meta="0_0"><span class="aural-only">Choose &quot;User&quot; Icon</span><span class="visual-only phui-icon-view phui-font-fa fa-user" data-meta="0_1" aria-hidden="true"></span></button>"#,
            "</button><br /><button",
            r#"<a href="/" class="button button-grey" name="__cancel__" data-sigil="jx-workflow-button""#,
            r#"<span class="phui-crumb-name"> Choose User Icon</span>"#,
        ],
    )
    .await;
    for (path, reason) in [
        ("/file/iconset/people/select/?icon=spy", "query parameters"),
        ("/file/iconset/calendar/select/", "the Calendar icons"),
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    test_db.drop_databases().await;
}

/// The "Referenced Files" dialog of an object, as a page.
#[tokio::test]
async fn referenced_files_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_files(&test_db).await;
    assert_page_contains(
        &test_db,
        "/file/ui/curtain/list/PHID-DREV-one/",
        &[
            "<title>Referenced Files</title>",
            r#"<form action="/file/ui/curtain/list/PHID-DREV-one/" method="POST" class="aphront-dialog-view  aphront-dialog-view-width-form aphront-dialog-object-list" role="dialog" data-sigil="jx-dialog">"#,
            r#"<div class="phui-oi-name"><a href="/F5" class="phui-oi-link" title="F5: attached.bin">F5: attached.bin</a></div>"#,
            r#"<a href="/D1" class="button button-grey" name="__cancel__" data-sigil="jx-workflow-button" data-meta="0_0">Close</a>"#,
            r#"<span class="phui-crumb-name"> Referenced Files</span>"#,
        ],
    )
    .await;
    let response = get(
        &test_db,
        "/file/ui/curtain/list/PHID-DREV-one/?x=1",
        Some(ALICE),
    )
    .await;
    assert_eq!(fallback_reason(&response), "query parameters");
    // `wip/logged-out-8`: a visitor of a public install gets the dialog of
    // a public revision in PHP's workflow, posted as the curtain's link
    // posts it (PHP checks no token there), with or without a session;
    // as a page in the modern style, the login page.
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_revision SET viewPolicy = 'public' \
               WHERE id = 1; \
             UPDATE `{ns}_file`.file SET viewPolicy = 'public' WHERE id = 5; \
             INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1)",
        )
        .await;
    for cookie in [None, Some("phsid=A%2Fvisitor")] {
        let response = post_logged_out_with(
            &test_db,
            "/file/ui/curtain/list/PHID-DREV-one/",
            &[
                ("__wflow__", "true"),
                ("__ajax__", "true"),
                ("__metablock__", "1"),
            ],
            cookie,
        )
        .await;
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        assert_eq!(response.status(), StatusCode::OK, "{cookie:?}: {reason:?}");
        let answer = text(response).await;
        assert!(answer.contains("F5: attached.bin"), "{answer}");
    }
    test_db.drop_databases().await;
}

/// The dialogs of the Files application in PHP's workflow and as pages:
/// "Referenced Files", attaching a referenced file, deleting a file.
#[tokio::test]
async fn file_dialogs_answer_workflow_requests() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_files(&test_db).await;
    test_db
        .execute(
            "INSERT INTO `{ns}_file`.file_attachment (objectPHID, filePHID, attacherPHID, \
               attachmentMode, dateCreated, dateModified) VALUES \
             ('PHID-DREV-one', 'PHID-FILE-text', NULL, 'reference', 2, 2)",
        )
        .await;
    let workflow = "__wflow__=true&__ajax__=true&__metablock__=2";
    let response = get(
        &test_db,
        &format!("/file/ui/curtain/list/PHID-DREV-one/?{workflow}"),
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let answer = text(response).await;
    assert!(
        answer.starts_with("for (;;);{\"error\":null,\"payload\":{\"dialog\":"),
        "{answer}"
    );
    assert!(answer.contains("F5: attached.bin"), "{answer}");

    let attach = "/file/ui/curtain/attach/PHID-DREV-one/PHID-FILE-text/";
    assert_page_contains(
        &test_db,
        attach,
        &[
            "<title>Attach File</title>",
            "<div class=\"aphront-dialog-view-paragraph\"><div class=\"phabricator-remarkup\">",
            "This file is referenced by this object, but not formally attached to it.",
            "<p class=\"aphront-dialog-view-paragraph\">Do you want to attach the file <strong>",
            ">Attach File</button>",
            r#"<span class="phui-crumb-name"> Files</span>"#,
        ],
    )
    .await;
    let response = get(&test_db, &format!("{attach}?{workflow}"), Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let answer = text(response).await;
    assert!(
        answer.contains("Do you want to attach the file"),
        "{answer}"
    );
    assert_page_contains(
        &test_db,
        "/file/ui/curtain/attach/PHID-DREV-one/PHID-FILE-attached/",
        &["is already attached to the object"],
    )
    .await;
    let response = get(&test_db, &format!("{attach}?x=1"), Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "query parameters");

    // Alice's own file.
    assert_page_contains(
        &test_db,
        "/file/delete/6/",
        &[
            "<title>Really delete file?</title>",
            "<p>Permanently delete &quot;alice.bin&quot;? This action can not be undone.</p>",
            ">Delete</button>",
            r#"<a href="/F6" class="button button-grey" name="__cancel__""#,
        ],
    )
    .await;
    let response = get(
        &test_db,
        &format!("/file/delete/6/?{workflow}"),
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let answer = text(response).await;
    assert!(
        answer.contains("Permanently delete &quot;alice.bin&quot;?"),
        "{answer}"
    );
    // Not hers: PHP's policy exception, its dialog in the request's
    // block.
    let response = get(
        &test_db,
        &format!("/file/delete/5/?{workflow}"),
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let answer = ajax_dialog(response).await;
    for expected in [
        "aphront-dialog-view aphront-access-dialog aphront-dialog-view-standalone",
        r#"data-meta="2_0">Close</a>"#,
    ] {
        assert!(answer.contains(expected), "{expected}\n{answer}");
    }
    test_db.drop_databases().await;
}

/// The edit form of a file and the upload form, as PHP's pages.
#[tokio::test]
async fn file_forms_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_files(&test_db).await;
    // Alice's own file, which she edits.
    assert_page_contains(
        &test_db,
        "/file/edit/6/",
        &[
            "<title>\u{21ea} Edit File: alice.bin</title>",
            r#"<span class="phui-header-header">Edit File: alice.bin</span>"#,
            r#"<div class="phui-button-text">Configure Form</div>"#,
            r#"<form class="" action="/file/edit/6/" method="POST">"#,
            r#"<input type="hidden" name="editEngine" value="true" />"#,
            r#"<input type="text" name="name" value="alice.bin" id="UQ0_6" />"#,
            r#"<input type="text" name="alt" id="UQ0_7" />"#,
            r#"<input type="hidden" id="UQ0_10" name="policy.view" value="users" />"#,
            r#"<input name="subscriberPHIDs" class="jx-tokenizer-input""#,
            r#"<span class="phui-crumb-name"> Edit</span>"#,
        ],
    )
    .await;
    let response = get(&test_db, "/file/edit/6/?x=1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "edit forms with parameters");
    // An empty name: PHP's form again, with the posted values, the error
    // above the form and the field's short message; nothing written.
    let token = alice_csrf_token(&test_db).await;
    let fields = [
        ("__csrf__", token.as_str()),
        ("__form__", "1"),
        ("editEngine", "true"),
        ("name", ""),
        ("alt", "An image"),
        ("policy.view", "users"),
    ];
    let response = post(&test_db, "/file/edit/6/", &fields, None).await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    for expected in [
        r#"<div class="phui-info-view-body">Files must have a name.</div></div><form class="" action="/file/edit/6/" method="POST">"#,
        r#"for="UQ0_6">Name<span class="aphront-form-error">Required</span></label><span class="aphront-form-error">Required</span>"#,
        r#"<input type="text" name="name" value="" id="UQ0_6" />"#,
        r#"<input type="text" name="alt" value="An image" id="UQ0_7" />"#,
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }
    let names = rows(
        &test_db,
        "SELECT name AS line FROM `{ns}_file`.file WHERE id = 6",
    )
    .await;
    assert_eq!(names, ["alice.bin"]);
    assert_page_contains(
        &test_db,
        "/file/upload/",
        &[
            "<title>\u{21ea} Upload File</title>",
            r#"<form class="" method="POST" enctype="multipart/form-data">"#,
            r#"<label class="aphront-form-label" for="UQ0_1">File<span class="aphront-form-error aphront-form-required">Required</span></label>"#,
            r#"<input type="text" name="name" id="UQ0_2" />"#,
            r#"name="viewPolicy" value="users" />"#,
            r#"id="UQ0_0" style="display: none"><div class="aphront-form-input"><br /><br /><strong>Drag and Drop:</strong>"#,
            r#"<div id="phabricator-global-drag-and-drop-upload-instructions" class="phabricator-global-upload-instructions" style="display: none;">"#,
            r#"<a href="/file/upload/" class="phui-crumb-view phabricator-last-crumb"><span class="phui-crumb-name"> Upload</span> </a>"#,
        ],
    )
    .await;
    let response = get(&test_db, "/file/upload/?x=1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "query parameters");
    test_db.drop_databases().await;
}

/// Herald's test console: the form asking for an object.
#[tokio::test]
async fn the_herald_test_console_renders_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    assert_page_contains(
        &test_db,
        "/herald/test/",
        &[
            "<title>\u{263f} Test Console</title>",
            r#"<span class="phui-crumb-name"> Test Console</span>"#,
            "phui-font-fa fa-desktop phui-header-icon",
            r#"<form class="" method="POST">"#,
            r#"<div class="aphront-form-instructions"><div class="phabricator-remarkup"><p>Enter an object to test rules for"#,
            r#"<label class="aphront-form-label" for="UQ0_0">Object Name<span class="aphront-form-error aphront-form-required">Required</span></label><span class="aphront-form-error aphront-form-required">Required</span>"#,
            r#"<button type="submit" name="__submit__">Continue</button>"#,
        ],
    )
    .await;
    let response = get(&test_db, "/herald/test/?object_name=D1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "posts and query parameters");
    // Posts which draw the form again: the name's errors.
    for (name, error) in [
        (" ", "An object name is required."),
        ("D99", "No object exists with that name."),
        ("rNOPE1", "No object exists with that name."),
    ] {
        let response = post_as_alice(&test_db, "/herald/test/", &[("object_name", name)]).await;
        assert_eq!(response.status(), StatusCode::OK, "{name}");
        let page = text(response).await;
        assert!(
            page.contains("<title>\u{263f} Test Console</title>"),
            "{page}"
        );
        assert!(page.contains(error), "{name}: {page}");
        assert!(page.contains("phui-form-view"), "{page}");
    }
    test_db.drop_databases().await;
}

/// The rows of `sql`, a text column each.
async fn text_rows(test_db: &TestDatabase, sql: &str) -> Vec<String> {
    let database = test_db.database();
    phab_db::sqlx::query_scalar(&sql.replace("{ns}", database.namespace()))
        .fetch_all(database.pool())
        .await
        .unwrap()
}

/// Herald's test console tells objects no adapter tests (users), and
/// runs the rules about rules dry on a rule.
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the console's steps about a user, then a rule"
)]
async fn the_herald_test_console_tests_rules_and_objects_without_events() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_herald`.herald_rule (id, name, authorPHID, contentType, \
               mustMatchAll, configVersion, dateCreated, dateModified, repetitionPolicy, ruleType, \
               phid, isDisabled, triggerObjectPHID) VALUES \
             (1, 'Tag', '{BOB_PHID}', 'differential', 1, 38, 1, 1, 'every', 'global', \
               'PHID-HRUL-one', 0, NULL); \
             INSERT INTO `{{ns}}_herald`.herald_ruletransaction (phid, authorPHID, objectPHID, \
               viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, oldValue, \
               newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             ('PHID-XACT-HRUL-1', '{BOB_PHID}', 'PHID-HRUL-one', 'public', 'x', NULL, 0, \
               'core:create', 'null', 'null', '{{\"source\":\"web\"}}', \
               '{{\"core.groupID\":\"g1\"}}', 1, 1), \
             ('PHID-XACT-HRUL-2', '{BOB_PHID}', 'PHID-HRUL-one', 'public', 'x', NULL, 0, \
               'herald:name', '\"a\"', '\"b\"', '{{\"source\":\"web\"}}', \
               '{{\"core.groupID\":\"g2\"}}', 2, 2), \
             ('PHID-XACT-HRUL-3', '{BOB_PHID}', 'PHID-HRUL-one', 'public', 'x', NULL, 0, \
               'herald:disable', 'false', 'true', '{{\"source\":\"web\"}}', \
               '{{\"core.groupID\":\"g2\"}}', 2, 2)"
        ))
        .await;
    // A user, with or without an event posted: no event to choose.
    for pairs in [
        &[("object_name", "@alice")][..],
        &[("object_name", "@alice"), ("adapter", "differential")][..],
    ] {
        let response = post_as_alice(&test_db, "/herald/test/", pairs).await;
        assert_eq!(response.status(), StatusCode::OK, "{pairs:?} {response:?}");
        let page = text(response).await;
        assert!(
            page.contains("<p><em>There are no available Herald events for this object.</em></p>"),
            "{page}"
        );
        assert!(!page.contains("name=\"__submit__\""), "{page}");
        assert!(page.contains("href=\"/herald/\""), "{page}");
        assert!(
            page.contains("name=\"object_name\" value=\"@alice\""),
            "{page}"
        );
    }
    let page =
        text(post_as_alice(&test_db, "/herald/test/", &[("object_name", "nothing")]).await).await;
    assert!(page.contains("No object exists with that name."), "{page}");
    // The modern style leaves objects other than revisions to PHP.
    let response = post_as_alice_in(
        &test_db,
        "/herald/test/",
        &[("object_name", "@alice")],
        ALICE_MODERN,
    )
    .await;
    assert_eq!(fallback_reason(&response), "objects other than revisions");

    // A rule: the event "Herald Rules", then the dry run.
    let page = text(post_as_alice(&test_db, "/herald/test/", &[("object_name", "H1")]).await).await;
    assert!(
        page.contains("name=\"adapter\" value=\"HeraldRuleAdapter\""),
        "{page}"
    );
    assert!(
        page.contains("Test rules which run when another Herald rule is created or updated."),
        "{page}"
    );
    let dry_run = [("object_name", "H1"), ("adapter", "HeraldRuleAdapter")];
    let response = post_as_alice(&test_db, "/herald/test/", &dry_run).await;
    assert_eq!(response.status(), StatusCode::FOUND, "{response:?}");
    assert!(
        response.headers()["location"]
            .to_str()
            .unwrap()
            .ends_with("/herald/transcript/1/"),
        "{response:?}"
    );
    let rows = text_rows(
        &test_db,
        "SELECT CAST(CONCAT_WS(' ', objectPHID, dryRun, CAST(objectTranscript AS CHAR)) AS \
           CHAR) FROM `{ns}_herald`.herald_transcript",
    )
    .await;
    assert_eq!(rows.len(), 1);
    assert!(rows[0].starts_with("PHID-HRUL-one 1 "), "{}", rows[0]);
    for expected in [
        "s:17:\"HeraldRuleAdapter\"",
        "s:2:\"H1\"",
        // The newest group, newest first.
        "a:2:{i:0;s:16:\"PHID-XACT-HRUL-3\";i:1;s:16:\"PHID-XACT-HRUL-2\";}",
    ] {
        assert!(rows[0].contains(expected), "{expected}: {}", rows[0]);
    }
    // A dry run saves no header.
    assert_eq!(
        text_rows(
            &test_db,
            "SELECT CAST(phid AS CHAR) FROM `{ns}_herald`.herald_savedheader"
        )
        .await,
        Vec::<String>::new()
    );
    // An enabled rule about rules: PHP's, before anything is written.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_herald`.herald_rule (id, name, authorPHID, contentType, \
               mustMatchAll, configVersion, dateCreated, dateModified, repetitionPolicy, \
               ruleType, phid, isDisabled, triggerObjectPHID) VALUES \
             (3, 'Rules', '{BOB_PHID}', 'HeraldRuleAdapter', 1, 38, 1, 1, 'every', 'global', \
               'PHID-HRUL-three', 0, NULL)"
        ))
        .await;
    let response = post_as_alice(&test_db, "/herald/test/", &dry_run).await;
    assert_eq!(
        fallback_reason(&response),
        "Herald rules about Herald rules"
    );
    assert_eq!(
        text_rows(
            &test_db,
            "SELECT CAST(COUNT(*) AS CHAR) FROM `{ns}_herald`.herald_transcript"
        )
        .await,
        ["1"]
    );
    test_db.drop_databases().await;
}

/// The forms of new rules of every adapter draw from the catalog (their
/// saves are PHP's), PHP's dialogs explain bad choices, and the global
/// rules' policy exception is PHP's.
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the forms, then the saves of each adapter, on one database"
)]
async fn new_herald_rule_forms_of_other_adapters_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    let global = "/herald/edit/?content_type=differential&rule_type=global";
    let page = text(get(&test_db, global, Some(ALICE)).await).await;
    assert!(
        page.contains("You do not have permission to manage global Herald rules."),
        "{page}"
    );
    test_db
        .execute("UPDATE `{ns}_user`.user SET isAdmin = 1 WHERE userName = 'alice'")
        .await;
    record_setup_issues(&test_db, "[]", NOW - 60).await;
    let path = "/herald/edit/?content_type=PhabricatorProjectHeraldAdapter&rule_type=global";
    assert_page_contains(
        &test_db,
        path,
        &["Create Herald Rule: Projects", "herald-rule-edit-form"],
    )
    .await;
    let response = get(&test_db, path, Some(ALICE_MODERN)).await;
    assert_eq!(
        fallback_reason(&response),
        "a Herald rule of an adapter not ported"
    );
    // An adapter whose application she can't use: PHP's
    // (`getEnabledAdapterMap($viewer)`).
    let projects_hidden = [(
        "phabricator.application-settings",
        serde_json::json!({"PHID-APPS-PhabricatorProjectApplication": {"policy": {"view": "no-one"}}}),
    )];
    let response = get_configured(&test_db, path, Some(ALICE), &projects_hidden).await;
    assert_eq!(
        fallback_reason(&response),
        "Herald rules of an adapter the viewer can't use"
    );
    // Names of a type whose application she can't use name nothing
    // (`getAllInstalledTypes($viewer)`): `R1` resolves only while she may
    // use Diffusion (a guard: Rust already filtered them).
    test_db
        .execute(
            "INSERT INTO `{ns}_repository`.repository (id, phid, name, callsign, \
               versionControlSystem, details, dateCreated, dateModified, viewPolicy, editPolicy, \
               pushPolicy) VALUES \
             (1, 'PHID-REPO-parity', 'Parity', NULL, 'git', \
               '{\"tracking-enabled\":\"inactive\"}', 1, 1, 'users', 'users', 'users')",
        )
        .await;
    let found = get_configured(&test_db, "/object/R1/", Some(ALICE), &[]).await;
    assert_eq!(found.status(), StatusCode::FOUND, "{found:?}");
    let diffusion_hidden = [(
        "phabricator.application-settings",
        serde_json::json!({"PHID-APPS-PhabricatorDiffusionApplication": {"policy": {"view": "no-one"}}}),
    )];
    let hidden = get_configured(&test_db, "/object/R1/", Some(ALICE), &diffusion_hidden).await;
    assert_eq!(hidden.status(), StatusCode::NOT_FOUND, "{hidden:?}");
    let response = post_as_alice(
        &test_db,
        path,
        &[
            ("save", "1"),
            ("name", "Projects"),
            ("must_match", "all"),
            ("repetition_policy", "every"),
            (
                "rule",
                r#"{"conditions":[["always","unconditionally",null]],"actions":[["nothing",null]]}"#,
            ),
        ],
    )
    .await;
    // `wip/herald-tail-4`: Rust saves it as PHP does, a policy the adapter
    // doesn't offer being its first.
    assert_eq!(response.status(), StatusCode::FOUND, "{response:?}");
    assert!(
        response.headers()["location"]
            .to_str()
            .unwrap()
            .ends_with("/H1"),
        "{response:?}"
    );
    assert_eq!(
        text_rows(
            &test_db,
            "SELECT CAST(CONCAT_WS(' ', contentType, ruleType, repetitionPolicy, mustMatchAll) \
               AS CHAR) FROM `{ns}_herald`.herald_rule"
        )
        .await,
        ["PhabricatorProjectHeraldAdapter global every 1"]
    );
    assert_eq!(
        text_rows(
            &test_db,
            "SELECT CAST(transactionType AS CHAR) FROM `{ns}_herald`.herald_ruletransaction \
             ORDER BY id"
        )
        .await,
        ["core:create", "herald:edit", "herald:name"]
    );
    let response = post_as_alice(
        &test_db,
        "/herald/edit/?content_type=PhabricatorMailOutboundMailHeraldAdapter&rule_type=personal",
        &[
            ("save", "1"),
            ("name", "Mail"),
            ("repetition_policy", "first"),
            (
                "rule",
                r#"{"conditions":[["mail.message.subject","contains","[Updated]"]],
                    "actions":[["routing.self.email",null],["nothing",null]]}"#,
            ),
        ],
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND, "{response:?}");
    assert_eq!(
        text_rows(
            &test_db,
            "SELECT CAST(CONCAT_WS(' ', r.contentType, r.ruleType, r.repetitionPolicy, \
               r.mustMatchAll, c.fieldName, c.fieldCondition, c.value) AS CHAR) \
             FROM `{ns}_herald`.herald_rule r JOIN `{ns}_herald`.herald_condition c \
               ON c.ruleID = r.id WHERE r.id = 2"
        )
        .await,
        [
            "PhabricatorMailOutboundMailHeraldAdapter personal every 0 mail.message.subject \
             contains \"[Updated]\""
        ]
    );
    assert_eq!(
        text_rows(
            &test_db,
            "SELECT CAST(CONCAT_WS(' ', action, target) AS CHAR) \
             FROM `{ns}_herald`.herald_action \
             WHERE ruleID = 2 ORDER BY id"
        )
        .await,
        ["routing.self.email null", "nothing null"]
    );
    // A rule about rules, enabled once saved, which PHP's Herald evaluates
    // on itself: PHP's, before any write; enabling a disabled one too.
    let response = post_as_alice(
        &test_db,
        "/herald/edit/?content_type=HeraldRuleAdapter&rule_type=global",
        &[
            ("save", "1"),
            ("name", "Rules"),
            (
                "rule",
                r#"{"conditions":[["adapter","isany",{"commit":"Commits"}]],
                    "actions":[["nothing",null]]}"#,
            ),
        ],
    )
    .await;
    assert_eq!(
        fallback_reason(&response),
        "Herald rules about Herald rules"
    );
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_herald`.herald_rule (id, name, authorPHID, contentType, \
               mustMatchAll, configVersion, dateCreated, dateModified, repetitionPolicy, \
               ruleType, phid, isDisabled, triggerObjectPHID) VALUES \
             (9, 'Off', '{ALICE_PHID}', 'HeraldRuleAdapter', 1, 38, 1, 1, 'every', 'global', \
               'PHID-HRUL-nine', 1, NULL)"
        ))
        .await;
    let response = post_as_alice(&test_db, "/herald/disable/9/enable/", &[]).await;
    assert_eq!(
        fallback_reason(&response),
        "Herald rules about Herald rules"
    );
    assert_eq!(
        text_rows(
            &test_db,
            "SELECT CAST(CONCAT_WS(' ', COUNT(*), SUM(isDisabled)) AS CHAR) \
             FROM `{ns}_herald`.herald_rule"
        )
        .await,
        ["3 1"]
    );
    // An action which isn't the adapter's goes to PHP before any write.
    let response = post_as_alice(
        &test_db,
        "/herald/edit/?content_type=PhabricatorMailOutboundMailHeraldAdapter&rule_type=global",
        &[
            ("save", "1"),
            ("name", "Mail"),
            (
                "rule",
                r#"{"conditions":[["always","unconditionally",null]],
                    "actions":[["diffusion.auditors.add",{"PHID-USER-alice":"alice"}]]}"#,
            ),
        ],
    )
    .await;
    assert_eq!(fallback_reason(&response), "a Herald action not ported");
    assert_eq!(
        text_rows(
            &test_db,
            "SELECT CAST(COUNT(*) AS CHAR) FROM `{ns}_herald`.herald_rule"
        )
        .await,
        ["3"]
    );
    assert_page_contains(
        &test_db,
        "/herald/edit/?content_type=differential.diff&rule_type=personal",
        &[
            "Rule/Content Mismatch",
            "action=\"/herald/edit/\"",
            "href=\"/herald/new/\"",
        ],
    )
    .await;
    let response = get(
        &test_db,
        "/herald/edit/?content_type=x%3Cb%3E&rule_type=global",
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK, "{response:?}");
    let page = text(response).await;
    assert!(page.contains("Invalid Content Type"), "{page}");
    assert!(!page.contains("x<b>"), "{page}");
    test_db.drop_databases().await;
}

/// `wip/people-tail-5`: saves of the newly ported adapters' rules which
/// PHP refuses write nothing. Alice (not an administrator) posting bob's
/// global commit rule with `save=1` gets PHP's policy exception naming the
/// "Can Manage Global Rules" capability; posting bob's personal mail rule,
/// the exception of personal rules. Neither the rules nor their
/// conditions, actions and transactions change.
#[tokio::test]
async fn refused_saves_of_other_adapters_rules_write_nothing() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_herald`.herald_rule (id, name, authorPHID, contentType, \
               mustMatchAll, configVersion, dateCreated, dateModified, repetitionPolicy, \
               ruleType, phid, isDisabled, triggerObjectPHID) VALUES \
             (1, 'Commits', '{BOB_PHID}', 'commit', 1, 38, 1, \
               1, 'every', 'global', 'PHID-HRUL-commits', 0, NULL), \
             (2, 'Mail', '{BOB_PHID}', 'PhabricatorMailOutboundMailHeraldAdapter', 0, 38, 1, \
               1, 'every', 'personal', 'PHID-HRUL-mail', 0, NULL); \
             INSERT INTO `{{ns}}_herald`.herald_condition (id, ruleID, fieldName, \
               fieldCondition, value) VALUES \
             (1, 1, 'always', 'unconditionally', 'null'), \
             (2, 2, 'mail.message.subject', 'contains', '\"[Updated]\"'); \
             INSERT INTO `{{ns}}_herald`.herald_action (id, ruleID, action, target) VALUES \
             (1, 1, 'nothing', 'null'), (2, 2, 'routing.self.email', 'null')"
        ))
        .await;
    let snapshot = || async {
        text_rows(
            &test_db,
            "SELECT CAST(CONCAT_WS(' ', id, name, contentType, mustMatchAll, \
               repetitionPolicy, ruleType, isDisabled, dateModified) AS CHAR) \
             FROM `{ns}_herald`.herald_rule \
             UNION ALL SELECT CAST(CONCAT_WS(' ', ruleID, fieldName, fieldCondition, value) \
               AS CHAR) FROM `{ns}_herald`.herald_condition \
             UNION ALL SELECT CAST(CONCAT_WS(' ', ruleID, action, target) AS CHAR) \
               FROM `{ns}_herald`.herald_action \
             UNION ALL SELECT CAST(COUNT(*) AS CHAR) FROM `{ns}_herald`.herald_ruletransaction",
        )
        .await
    };
    let before = snapshot().await;
    let rule = r#"{"conditions":[["always","unconditionally",null]],"actions":[["nothing",null]]}"#;
    let response = post_as_alice(
        &test_db,
        "/herald/edit/1/",
        &[
            ("save", "1"),
            ("name", "Renamed"),
            ("must_match", "any"),
            ("repetition_policy", "every"),
            ("rule", rule),
        ],
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{:?}",
        response.headers().get(FALLBACK_HEADER)
    );
    let page = text(response).await;
    for expected in [
        "You Shall Not Pass",
        "Global Herald rules can be edited by users with the &quot;Can Manage Global Rules&quot; \
         Herald application permission.",
    ] {
        assert!(page.contains(expected), "{expected}: {page}");
    }
    assert_eq!(snapshot().await, before);

    let rule =
        r#"{"conditions":[["mail.message.subject","contains","x"]],"actions":[["nothing",null]]}"#;
    let response = post_as_alice(
        &test_db,
        "/herald/edit/2/",
        &[
            ("save", "1"),
            ("name", "Renamed"),
            ("repetition_policy", "every"),
            ("rule", rule),
        ],
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{:?}",
        response.headers().get(FALLBACK_HEADER)
    );
    let page = text(response).await;
    for expected in [
        "You Shall Not Pass",
        "A personal rule can only be edited by its owner.",
    ] {
        assert!(page.contains(expected), "{expected}: {page}");
    }
    assert!(!page.contains("[Updated]"), "{page}");
    assert_eq!(snapshot().await, before);
    test_db.drop_databases().await;
}

/// A notebook renders later, from the Jupyter engine's Ajax answer.
#[tokio::test]
async fn notebooks_render_later_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    let notebook = r#"{"nbformat": 4, "cells": []}"#;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_file`.file_storageblob (id, data, dateCreated, dateModified) \
             VALUES (9, '{notebook}', 1, 1); \
             INSERT INTO `{{ns}}_file`.file (id, phid, name, mimeType, byteSize, storageEngine, \
               storageFormat, storageHandle, dateCreated, dateModified, secretKey, metadata, \
               mailKey, viewPolicy, authorPHID) VALUES \
             (9, 'PHID-FILE-notebook', 'a.ipynb', 'application/json', {}, 'blob', 'raw', '9', \
               1, 1, 'keyxxxxxxxxxxxxxxxxx', '{{}}', 'k', 'users', NULL)",
            notebook.len()
        ))
        .await;
    let response = get(&test_db, "/F9", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    for expected in [
        r#"aria-hidden="true"></span>Rendering Jupyter Notebook...</div></div>"#,
        r"&quot;viewKey&quot;:&quot;jupyter&quot;",
        r"&quot;,&quot;next&quot;:&quot;render&quot;}]",
    ] {
        assert!(page.contains(expected), "{expected}: {page}");
    }
    test_db.drop_databases().await;
}

/// A story about `object` made of `transaction`, `offset` seconds ago,
/// referencing alice.
fn feed_story(id: u64, offset: u64, object: &str, transaction: &str, author: &str) -> String {
    let key = ((NOW as u64 - offset) << 32) + id;
    let data = serde_json::json!({
        "objectPHID": object,
        "transactionPHIDs": {transaction: transaction},
    });
    format!(
        "INSERT INTO `{{ns}}_feed`.feed_storydata (id, phid, chronologicalKey, storyType, \
           storyData, authorPHID, dateCreated, dateModified) VALUES \
         ({id}, 'PHID-STRY-{id}', {key}, 'PhabricatorApplicationTransactionFeedStory', \
           '{data}', '{author}', 1, 1); \
         INSERT INTO `{{ns}}_feed`.feed_storyreference (objectPHID, chronologicalKey) \
         VALUES ('{object}', {key}), ('{ALICE_PHID}', {key});"
    )
}

/// The import's stories of R1's merge (bob committed alice's commit) and
/// of its first commit (by someone without an account, through an
/// identity), and bob's change of Differential's default view policy.
async fn insert_commit_and_application_stories(test_db: &TestDatabase) {
    let merge = serde_json::json!({
        "summary": "Merge branch <feature>", "authorName": "alice <alice@example.com>",
        "authorPHID": ALICE_PHID, "committerName": "bob", "committerPHID": BOB_PHID,
    });
    let readme = serde_json::json!({
        "summary": "Add the README", "authorName": "Someone <s@example.com>",
        "authorPHID": null, "committerName": null, "committerPHID": null,
    });
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_audit`.audit_transaction (phid, authorPHID, objectPHID, \
               viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, oldValue, \
               newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             ('PHID-XACT-CMIT-merge', '{BOB_PHID}', 'PHID-CMIT-merge', 'public', \
               '{BOB_PHID}', NULL, 0, 'audit:commit', 'null', '{merge}', '{{\"source\":\"web\"}}', '{{}}', 1, 1), \
             ('PHID-XACT-CMIT-readme', 'PHID-RIDT-alice', 'PHID-CMIT-readme', 'public', \
               'PHID-RIDT-alice', NULL, 0, 'audit:commit', 'null', '{readme}', '{{}}', '{{}}', \
               1, 1); \
             INSERT INTO `{{ns}}_application`.application_applicationtransaction (phid, \
               authorPHID, objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, \
               transactionType, oldValue, newValue, contentSource, metadata, dateCreated, \
               dateModified) VALUES \
             ('PHID-XACT-APPS-policy01', '{BOB_PHID}', \
               'PHID-APPS-PhabricatorDifferentialApplication', 'public', '{BOB_PHID}', NULL, 0, \
               'application.policy', '\"users\"', '\"{ALICE_PHID}\"', '{{}}', \
               '{{\"capability.name\":\"differential.default.view\"}}', 1, 1); \
             INSERT INTO `{{ns}}_repository`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-CMIT-merge', 41, 'PHID-PROJ-alpha', 1, 0); \
             {} {} {}",
            feed_story(
                1,
                3_600,
                "PHID-CMIT-merge",
                "PHID-XACT-CMIT-merge",
                BOB_PHID
            ),
            feed_story(
                2,
                7_200,
                "PHID-CMIT-readme",
                "PHID-XACT-CMIT-readme",
                "PHID-RIDT-alice"
            ),
            feed_story(
                3,
                10_800,
                "PHID-APPS-PhabricatorDifferentialApplication",
                "PHID-XACT-APPS-policy01",
                BOB_PHID
            ),
        ))
        .await;
}

#[tokio::test]
async fn commit_and_application_stories_render_in_the_feed() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    insert_repositories(&test_db).await;
    insert_imported_commits(&test_db).await;
    insert_commit_and_application_stories(&test_db).await;
    let avatar = format!("{BASE}res/phabricator/{}", "0d17c6c4/rsrc/image/avatar.png");
    assert_page_contains(
        &test_db,
        "/feed/",
        &[
            // `PhabricatorAuditTransaction` renders the story's author and
            // the commit, then the author and the committer.
            concat!(
                r#"<a href="/p/bob/" style="background-image: url(http://phab-rust-1.tail153c3.ts.net/file/data/bob/profile.png);" class="visual-only phui-icon-view phui-feed-story-actor phui-feed-story-actor-image" data-meta="0_4" aria-hidden="true"></a>"#,
                r#"<a href="/p/bob/" class="phui-handle phui-link-person" data-sigil="hovercard" data-meta="0_3">bob</a> committed "#,
                r#"<a href="/R1:81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4" class="phui-handle" data-sigil="hovercard" data-meta="0_1">R1:81bcc2f65c2b: Merge branch &lt;feature&gt;</a>"#,
                r#" (authored by <a href="/p/alice/" class="phui-handle phui-link-person" data-sigil="hovercard" data-meta="0_2">alice</a>).</div>"#,
                r#"<div class="phui-feed-story-body phabricator-remarkup">Merge branch &lt;feature&gt;</div>"#,
                r#"<div class="phui-feed-story-foot"><span class="visual-only phui-icon-view phui-font-fa fa-code" data-meta="0_5" aria-hidden="true"></span>"#,
            ),
            r#"</a> · <a href="/tag/alpha/" class="phui-handle">Alpha &lt;i&gt;</a></div>"#,
            // An identity: the default avatar, its link and its name.
            &format!(
                concat!(
                    r#"<a href="/diffusion/identity/view/1/" style="background-image: url({});" class="visual-only phui-icon-view phui-feed-story-actor phui-feed-story-actor-image" data-meta="0_8" aria-hidden="true"></a>"#,
                    r#"Someone &lt;s@example.com&gt; committed <a href="/R1:d61f24fe3e14bb3307532a9bc02968d7462cb336" class="phui-handle" data-sigil="hovercard" data-meta="0_7">R1:d61f24fe3e14: Add the README</a>.</div>"#,
                ),
                avatar
            ),
            // The application's policies.
            concat!(
                r#"<a href="/p/bob/" class="phui-handle phui-link-person" data-sigil="hovercard" data-meta="0_10">bob</a> changed the <span class="phui-timeline-value">Default View Policy</span> policy for application "#,
                r#"<a href="/differential/" class="phui-handle" data-sigil="hovercard" data-meta="0_11">Differential</a> from <span class="phui-timeline-value">All Users</span> to "#,
                r#"<span class="phui-timeline-value"><a href="/p/alice/">alice (Alice Liddell)</a></span>.</div><div class="phui-feed-story-foot"><span class="visual-only phui-icon-view phui-font-fa fa-globe""#,
            ),
        ],
    )
    .await;
    // The identity's discarded link.
    let response = get(&test_db, "/feed/", Some(ALICE)).await;
    let page = text(response).await;
    assert!(
        !page.contains(r#"data-meta="0_6" aria-hidden"#),
        "the identity's link is thrown away: {page}"
    );

    // `wip/feed-tail-4`: audit actions render (their titles reuse the
    // links `getTitleForFeed()` rendered first); actions PHP doesn't know
    // aren't ported.
    test_db
        .execute(
            "UPDATE `{ns}_audit`.audit_transaction SET transactionType = 'audit:action', \
             newValue = '\"accept\"' WHERE phid = 'PHID-XACT-CMIT-merge'",
        )
        .await;
    let page = text(get(&test_db, "/feed/", Some(ALICE)).await).await;
    assert!(page.contains("</a> accepted <a"), "{page}");
    test_db
        .execute(
            "UPDATE `{ns}_audit`.audit_transaction SET newValue = '\"bogus\"' \
             WHERE phid = 'PHID-XACT-CMIT-merge'",
        )
        .await;
    let response = get(&test_db, "/feed/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "feed stories Rust can't render");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn affected_path_indexes_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_repositories(&test_db).await;
    test_db
        .execute(
            "INSERT INTO `{ns}_repository`.repository_path (id, path, pathHash) VALUES \
             (1, '/src/b.c', 'h1'), (2, '/src/a.c', 'h2'); \
             INSERT INTO `{ns}_differential`.differential_affectedpath (repositoryID, pathID, \
               revisionID) VALUES (1, 1, 1), (NULL, 2, 1), (9, 3, 1)",
        )
        .await;
    assert_page_contains(
        &test_db,
        "/differential/revision/paths/1/",
        &[
            "<title>\u{2699} D1 \u{b7} Affected Path Index</title>",
            r#"<div class="phui-crumbs-view"><a href="/differential/" class="phui-crumb-view phui-crumb-has-icon">"#,
            r#"<a href="/D1" class="phui-crumb-view"><span class="phui-crumb-name"> D1</span> </a>"#,
            r#"<span class="phui-crumb-view phabricator-last-crumb"><span class="phui-crumb-name"> Affected Path Index</span> </span></div>"#,
            concat!(
                r#"<div class="phui-box phui-box-border phui-object-box mlt mll mlr phui-object-box-collapsed "><div class="phui-header-shell "><h1 class="phui-header-view"><div class="phui-header-row"><div class="phui-header-col2"><span class="phui-header-header">Affected Path Index</span></div><div class="phui-header-col3"></div></div></h1></div>"#,
                r#"<div class="aphront-table-wrap"><table class="aphront-table-view"><tr><th>Repository ID</th><th>Repository</th><th>Path ID</th><th class="wide">Path</th></tr>"#,
                // A path without a name, then the others by path; the
                // repository the viewer sees as its handle's link.
                r#"<tr><td>9</td><td></td><td>3</td><td class="wide"></td></tr>"#,
                r#"<tr class="alt"><td></td><td></td><td>2</td><td class="wide">/src/a.c</td></tr>"#,
                r#"<tr><td>1</td><td><a href="/diffusion/1/" class="phui-handle handle-status-closed">R1 Parity &lt;i&gt;</a></td><td>1</td><td class="wide">/src/b.c</td></tr></table></div></div>"#,
            ),
        ],
    )
    .await;
    let response = get(&test_db, "/differential/revision/paths/1/?x=1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "query parameters");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn inline_comment_lists_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    // Alice's comment, done, and bob's reply to it.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_transaction (id, phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, \
               oldValue, newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             (40, 'PHID-XACT-DREV-inline01', '{ALICE_PHID}', 'PHID-DREV-two', 'public', \
               '{ALICE_PHID}', 'PHID-XCMT-inline01', 1, 'differential:inline', 'null', 'null', \
               '{{\"source\":\"web\"}}', '{{}}', 1, 1), \
             (41, 'PHID-XACT-DREV-inline02', '{BOB_PHID}', 'PHID-DREV-two', 'public', \
               '{BOB_PHID}', 'PHID-XCMT-inline02', 1, 'differential:inline', 'null', 'null', \
               '{{}}', '{{}}', 1, 1); \
             INSERT INTO `{{ns}}_differential`.differential_transaction_comment (id, phid, \
               transactionPHID, authorPHID, viewPolicy, editPolicy, commentVersion, content, \
               contentSource, isDeleted, dateCreated, dateModified, revisionPHID, changesetID, \
               isNewFile, lineNumber, lineLength, fixedState, hasReplies, replyToCommentPHID, \
               attributes) VALUES \
             (50, 'PHID-XCMT-inline01', 'PHID-XACT-DREV-inline01', '{ALICE_PHID}', 'public', \
               '{ALICE_PHID}', 1, 'Why <this>?', '{{}}', 0, 1, {two_hours}, 'PHID-DREV-two', 21, \
               1, 3, 0, 'done', 1, NULL, '{{}}'), \
             (51, 'PHID-XCMT-inline02', 'PHID-XACT-DREV-inline02', '{BOB_PHID}', 'public', \
               '{BOB_PHID}', 1, 'Because.', '{{}}', 0, 1, {two_hours}, 'PHID-DREV-two', 21, 1, 3, \
               0, NULL, 0, 'PHID-XCMT-inline01', '{{}}')",
            two_hours = NOW - 2 * 3600,
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/differential/revision/inlines/2/",
        &[
            "<title>\u{2699} D2 Bug 123 - Two \u{b7} Inlines</title>",
            r#"<div class="phui-crumbs-view phui-crumbs-border"><a href="/differential/" class="phui-crumb-view phui-crumb-has-icon">"#,
            r#"<span class="phui-crumb-view phabricator-last-crumb"><span class="phui-crumb-name"> Inline Comments</span> </span></div>"#,
            // The reply's icon renders with the rows, before the status
            // icons, which render with the table.
            concat!(
                r#"<div class="phui-box phui-box-border phui-object-box mlt mll mlr phui-object-box-collapsed phui-box-blue-property ">"#,
                r#"<div class="phui-header-shell "><h1 class="phui-header-view"><div class="phui-header-row"><div class="phui-header-col2"><span class="phui-header-header">Inline Comments</span></div><div class="phui-header-col3"></div></div></h1></div>"#,
                r#"<div class="aphront-table-wrap"><table class="aphront-table-view"><tr><th>Diff</th><th>Status</th><th>Reviewer</th><th class="wide">Comment</th><th class="right">Created</th></tr>"#,
                r#"<tr><td><strong>Current</strong></td><td><span class="visual-only phui-icon-view phui-font-fa fa-check green mmr" data-meta="0_1" aria-hidden="true"></span></td>"#,
                r#"<td><a href="/p/alice/" class="phui-handle phui-link-person">alice</a></td>"#,
                r#"<td class="wide"><div class="single-display-line-bounds"><span class="single-display-line-content"><a href="/D2#inline-50">Why &lt;this&gt;?</a></span>"#,
                "\u{a0}</div></td><td class=\"right\">2 h</td></tr>",
                r#"<tr class="alt"><td><strong>Current</strong></td><td><span class="visual-only phui-icon-view phui-font-fa fa-commenting-o blue mmr" data-meta="0_2" aria-hidden="true"></span></td>"#,
                r#"<td><a href="/p/bob/" class="phui-handle phui-link-person">bob</a></td>"#,
                r#"<td class="wide"><div class="single-display-line-bounds"><span class="single-display-line-content"><span class="visual-only phui-icon-view phui-font-fa fa-reply mmr darkgrey" data-meta="0_0" aria-hidden="true"></span><a href="/D2#inline-51">Because.</a></span>"#,
            ),
            // The header renders after the footer: the button's icon,
            // then the header's.
            concat!(
                r#"<div class="phui-two-column-header"><div class="phui-header-shell "><h1 class="phui-header-view"><div class="phui-header-row"><div class="phui-header-col2"><span class="phui-header-header"><span class="visual-only phui-icon-view phui-font-fa fa-cog phui-header-icon" data-meta="0_4" aria-hidden="true"></span>Bug 123 - Two</span></div>"#,
                r#"<div class="phui-header-col3"><div class="phui-header-action-links"><a class="button button-grey has-icon has-text phui-button-default msl phui-header-action-link" href="/D2" role="button"><span class="visual-only phui-icon-view phui-font-fa fa-chevron-left" data-meta="0_3" aria-hidden="true"></span><div class="phui-button-text">Back to Revision</div></a></div></div></div></h1></div></div>"#,
            ),
        ],
    )
    .await;
    let response = get(
        &test_db,
        "/differential/revision/inlines/2/?x=1",
        Some(ALICE),
    )
    .await;
    assert_eq!(fallback_reason(&response), "query parameters");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn diffs_without_revisions_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    // Alice's diff of one new file, and D1, which she may update.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_diff (id, phid, revisionID, \
               authorPHID, lintStatus, unitStatus, lineCount, dateCreated, dateModified, \
               viewPolicy) VALUES \
             (30, 'PHID-DIFF-thirty', NULL, '{ALICE_PHID}', 0, 0, 2, 1, 1, '{ALICE_PHID}'); \
             INSERT INTO `{{ns}}_differential`.differential_changeset (id, phid, diffID, oldFile, \
               filename, awayPaths, changeType, fileType, metadata, oldProperties, newProperties, \
               addLines, delLines, dateCreated, dateModified) VALUES \
             (31, 'PHID-DCHG-thirty', 30, NULL, 'a.txt', '[]', 1, 1, '{{}}', '[]', '[]', 2, 0, \
               1, 1)"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/differential/diff/30/",
        &[
            "<title>\u{2699} Diff View</title>",
            r#"<span class="phui-crumb-view phabricator-last-crumb"><span class="phui-crumb-name"> Diff 30</span> </span></div>"#,
            r#"<div class="phui-two-column-header"><div class="phui-header-shell "><h1 class="phui-header-view"><div class="phui-header-row"><div class="phui-header-col2"><span class="phui-header-header">Diff 30</span>"#,
            r#"<div class="phui-box phui-box-border phui-object-box mlt mll mlr phui-box-blue-property "><div class="phui-header-shell "><h1 class="phui-header-view"><div class="phui-header-row"><div class="phui-header-col2"><span class="phui-header-header">Properties</span>"#,
            r#"<div class="aphront-form-instructions"><div class="phabricator-remarkup"><p>Review the diff for correctness. When you are satisfied, either <strong>create a new revision</strong> or <strong>update an existing revision</strong>.</p></div></div>"#,
            concat!(
                r#"<div class="aphront-form-control grouped aphront-form-control-markup"><label class="aphront-form-label" for="UQ0_0">Attach To</label><div class="aphront-form-input">"#,
                r#"<select name="revisionID"><optgroup label="Create New Revision"><option value="">Create a new Revision...</option></optgroup>"#,
                r#"<optgroup label="Update Existing Revision"><option value="1">D1 One &lt;b&gt;</option></optgroup></select></div></div>"#,
            ),
            r#"<button type="submit" name="__submit__">Continue</button></div></div></div></form><div class="phui-property-list-view "><div class="phui-property-list-section"></div></div></div>"#,
            r##"<a href="#change-"##,
            r#"<div class="phui-box phui-box-border phui-object-box mlt mll mlr phui-object-box-collapsed phui-box-blue-property "><div class="phui-header-shell "><h1 class="phui-header-view"><div class="phui-header-row"><div class="phui-header-col2"><span class="phui-header-header">Diff 30</span>"#,
            r#"<span class="differential-changeset-path-name" data-sigil="changeset-header-path-name">a.txt</span>"#,
            // No raw files, no formation, no inline comments.
            "{&quot;standaloneURI&quot;:&quot;\\/differential\\/changeset\\/?ref=31&quot;,&quot;containerID&quot;",
            "&quot;formationViewID&quot;:null,&quot;inlineURI&quot;:null,&quot;inlineListURI&quot;:null",
        ],
    )
    .await;
    let response = get(&test_db, "/differential/diff/30/?x=1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "query parameters");
    test_db
        .execute(
            "INSERT INTO `{ns}_harbormaster`.harbormaster_buildable (id, phid, buildablePHID, \
               containerPHID, buildableStatus, isManualBuildable, dateCreated, dateModified) \
             VALUES (1, 'PHID-HMBB-thirty', 'PHID-DIFF-thirty', NULL, 'passed', 0, 1, 1)",
        )
        .await;
    // A buildable whose builds' unit results have no coverage changes
    // nothing on the page.
    test_db
        .execute(
            "INSERT INTO `{ns}_harbormaster`.harbormaster_build (id, phid, buildablePHID, \
               buildPlanPHID, buildStatus, dateCreated, dateModified, buildGeneration, \
               planAutoKey, buildParameters, initiatorPHID) VALUES \
             (1, 'PHID-HMBD-thirty', 'PHID-HMBB-thirty', 'PHID-HMCP-x', 'passed', 1, 1, 1, \
               NULL, '{}', NULL); \
             INSERT INTO `{ns}_harbormaster`.harbormaster_buildtarget (id, phid, buildPHID, \
               buildStepPHID, className, details, variables, dateCreated, dateModified, \
               targetStatus, name, dateStarted, dateCompleted, buildGeneration) VALUES \
             (1, 'PHID-HMBT-thirty', 'PHID-HMBD-thirty', 'PHID-HMCS-x', \
               'HarbormasterHTTPRequestBuildStepImplementation', '{}', '{}', 1, 1, \
               'target/passed', 'Tests', NULL, NULL, 1); \
             INSERT INTO `{ns}_harbormaster`.harbormaster_buildunitmessage (buildTargetPHID, \
               engine, namespace, name, result, duration, properties, dateCreated, dateModified, \
               nameIndex) VALUES \
             ('PHID-HMBT-thirty', 'e', 'n', 'a test', 'pass', NULL, '{\"coverage\":[]}', 1, 1, \
               '')",
        )
        .await;
    let response = get(&test_db, "/differential/diff/30/", Some(ALICE)).await;
    assert_eq!(response.status(), 200);
    assert!(response.headers().get("x-phab-fallback").is_none());
    // Coverage is PHP's.
    test_db
        .execute(
            "INSERT INTO `{ns}_harbormaster`.harbormaster_buildunitmessage (buildTargetPHID, \
               engine, namespace, name, result, duration, properties, dateCreated, dateModified, \
               nameIndex) VALUES \
             ('PHID-HMBT-thirty', 'e', 'n', 'covered', 'pass', NULL, \
               '{\"coverage\":{\"a.txt\":\"CU\"}}', 1, 1, '')",
        )
        .await;
    // Coverage shows in the table of contents' columns: the share of the
    // lines which could be covered, and the cell the changeset fills in.
    assert_page_contains(
        &test_db,
        "/differential/diff/30/",
        &[
            "Coverage (All)</th><th class=\"differential-toc-cov aphront-table-view-nodevice\">Coverage (Touched)</th>",
            "<td class=\"differential-toc-cov aphront-table-view-nodevice\">50%</td>",
            "<td class=\"differential-toc-cov aphront-table-view-nodevice\"><div id=\"differential-mcoverage-a5e54d1fd7bb69a228ef0dcd2431367e\" class=\"differential-mcoverage-loading\">Loading...</div></td>",
        ],
    )
    .await;
    // Coverage PHP can't merge stays with PHP.
    test_db
        .execute(
            "UPDATE `{ns}_harbormaster`.harbormaster_buildunitmessage SET properties = \
               '{\"coverage\":{\"a.txt\":3}}' WHERE name = 'covered'",
        )
        .await;
    let response = get(&test_db, "/differential/diff/30/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "unusual coverage");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn the_revision_edit_form_renders_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    test_db
        .execute(
            "INSERT INTO `{ns}_differential`.differential_reviewer (id, revisionPHID, \
               reviewerPHID, reviewerStatus, dateCreated, dateModified, options) VALUES \
             (2, 'PHID-DREV-one', 'PHID-PROJ-alpha', 'blocking', 1, 1, '{}')",
        )
        .await;
    assert_page_contains(
        &test_db,
        "/differential/revision/edit/1/",
        &[
            "<title>\u{2699} Edit Revision D1: One &lt;b&gt;</title>",
            r#"<div class="phui-two-column-view phui-side-column-right without-header "><div class="phui-two-column-container"><div class="phui-two-column-content"><div class="phui-two-column-row grouped"><div class="phui-side-column"></div><div class="phui-main-column"></div></div></div><div class="phui-two-column-content phui-two-column-footer"><div class="phui-box phui-box-border phui-object-box mlt mll mlr phui-box-white-config ">"#,
            r#"<div class="phui-button-text">Configure Form</div><span class="caret"></span></a>"#,
            r#"<label class="aphront-form-label" for="UQ0_12">Title<span class="aphront-form-error aphront-form-required">Required</span></label><span class="aphront-form-error aphront-form-required">Required</span><div class="aphront-form-input"><input type="text" name="title" value="One &lt;b&gt;" id="UQ0_12" /></div>"#,
            r#"<a class="jx-tokenizer-token blue "><span class="phui-icon-view phui-font-fa fa-user"></span>alice (Alice Liddell)<input type="hidden" name="author[]" value="PHID-USER-smtgbo5evsea6efnaz7m" /><span class="jx-tokenizer-x-placeholder"></span></a>"#,
            r#"<input type="hidden" name="author.initial[]" value="PHID-USER-smtgbo5evsea6efnaz7m" />"#,
            r#"<textarea name="summary" class="remarkup-assist-textarea" id="UQ0_14">"#,
            r#"<input type="hidden" id="UQ0_15" name="summary_metadata" value="{}" />"#,
            r#"<a class="jx-tokenizer-token jx-tokenizer-token-function red "><span class="phui-icon-view phui-font-fa fa-asterisk"></span>Blocking: Alpha &lt;i&gt;<input type="hidden" name="reviewers[]" value="blocking(PHID-PROJ-alpha)" />"#,
            r#"<span class="phui-button-text" data-sigil="policy-label"><span class="visual-only phui-icon-view phui-font-fa fa-users""#,
            r#"<input type="hidden" id="UQ0_24" name="policy.view" value="users" />"#,
            r#"<div class="aphront-form-caption">Example: <tt>2345</tt></div>"#,
            r#"<button type="submit" name="__submit__">Save Changes</button><a class="button button-grey has-text icon-last phui-button-default " href="/D1" role="button"><div class="phui-button-text">Cancel</div></a>"#,
            // The policy options: the viewer's project, the object policies.
            "&quot;project&quot;:[&quot;PHID-PROJ-alpha&quot;,&quot;select:project&quot;]",
            "&quot;object&quot;:[&quot;obj.differential.reviewers&quot;,&quot;obj.subscriptions.subscribers&quot;]",
            "&quot;custom&quot;:[&quot;select:custom&quot;]",
        ],
    )
    .await;
    // Administrators manage the form: the builtin one, then the first
    // stored edit form.
    record_setup_issues(&test_db, "[]", NOW - 10).await;
    test_db
        .execute("UPDATE `{ns}_user`.user SET isAdmin = 1 WHERE userName = 'alice'")
        .await;
    let configuration = |form: &str| {
        format!(
            r"href=\&quot;\/transactions\/editengine\/differential.revision\/view\/{form}\/\&quot;"
        )
    };
    let page = text(get(&test_db, "/differential/revision/edit/1/", Some(ALICE)).await).await;
    assert!(page.contains(&configuration("default")), "{page}");
    test_db
        .execute(
            "INSERT INTO `{ns}_search`.search_editengineconfiguration (id, phid, engineKey, \
               builtinKey, name, viewPolicy, properties, isDisabled, isDefault, dateCreated, \
               dateModified, isEdit, createOrder, editOrder, subtype) VALUES \
             (1, 'PHID-FORM-1', 'differential.revision', 'default', 'Create Revision', \
               'users', '{}', 0, 1, 1, 1, 0, 0, 0, 'default'), \
             (2, 'PHID-FORM-2', 'differential.revision', NULL, 'Edit Form', 'users', '{}', \
               0, 0, 1, 1, 1, 0, 0, 'default')",
        )
        .await;
    let page = text(get(&test_db, "/differential/revision/edit/1/", Some(ALICE)).await).await;
    assert!(page.contains(&configuration("2")), "{page}");
    test_db
        .execute(
            "UPDATE `{ns}_search`.search_editengineconfiguration SET viewPolicy = 'admin' \
             WHERE id = 2",
        )
        .await;
    let response = get(&test_db, "/differential/revision/edit/1/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "forms some viewers can't see");
    test_db
        .execute(
            "DELETE FROM `{ns}_search`.search_editengineconfiguration; \
             UPDATE `{ns}_user`.user SET isAdmin = 0 WHERE userName = 'alice'",
        )
        .await;
    // The create form without a diff is PHP's dialog.
    assert_page_contains(
        &test_db,
        "/differential/revision/edit/",
        &[
            "<title>Diff Required</title>",
            r#"<div class="phui-crumbs-view"><a href="/differential/" class="phui-crumb-view phui-crumb-has-icon">"#,
            r#"<form action="/differential/revision/edit/" method="POST" class="aphront-dialog-view " role="dialog" data-sigil="jx-dialog">"#,
            r#"<p class="aphront-dialog-view-paragraph">You can not create a revision without a diff.</p></div><div class="aphront-dialog-tail grouped"><a href="/differential/" class="button button-grey" name="__cancel__" data-sigil="jx-workflow-button" data-meta="0_0">Cancel</a></div></form>"#,
        ],
    )
    .await;
    // Favorite policy projects go to PHP.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user_preferences (phid, userPHID, preferences, \
               dateCreated, dateModified, builtinKey) VALUES ('PHID-PSET-alice', \
               '{ALICE_PHID}', '{{\"policy.favorites\":{{\"PHID-PROJ-alpha\":1}}}}', 1, 1, NULL)"
        ))
        .await;
    let response = get(&test_db, "/differential/revision/edit/1/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "favorite policy projects");
    test_db.drop_databases().await;
}

/// The first case of the changeset oracle (`src/main.c`, changeset 101,
/// with its hunks and PHP's parse cache) in diff 7 of D1.
async fn insert_oracle_changeset(test_db: &TestDatabase) {
    use base64::Engine as _;
    let oracle: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("oracle/changeset.json")).unwrap();
    let case = &oracle[0];
    let changeset = &case["changeset"];
    test_db
        .execute(
            "DROP TABLE IF EXISTS `{ns}_differential`.differential_changeset_parse_cache; \
             CREATE TABLE `{ns}_differential`.differential_changeset_parse_cache ( \
               id INT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY, \
               cacheIndex BINARY(12) NOT NULL, cache LONGBLOB NOT NULL, \
               dateCreated INT UNSIGNED NOT NULL, UNIQUE KEY `key_cacheIndex` (cacheIndex)); \
             INSERT INTO `{ns}_differential`.differential_diff (id, phid, revisionID, \
               authorPHID, lintStatus, unitStatus, lineCount, dateCreated, dateModified, \
               viewPolicy) VALUES \
             (7, 'PHID-DIFF-seven', 1, 'PHID-USER-smtgbo5evsea6efnaz7m', 0, 0, 3, 1, 1, \
               'users')",
        )
        .await;
    let database = test_db.database();
    phab_db::sqlx::query(&format!(
        "INSERT INTO {} (id, phid, diffID, oldFile, filename, awayPaths, changeType, fileType, \
         metadata, oldProperties, newProperties, addLines, delLines, dateCreated, dateModified) \
         VALUES (101, 'PHID-DCHG-oracle101', 7, ?, ?, ?, ?, 1, ?, '[]', '[]', ?, ?, 1, 1)",
        database.table("differential", "differential_changeset")
    ))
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
             dataEncoding, dataFormat, data, dateCreated, dateModified) VALUES (101, ?, ?, ?, \
             ?, 'text', ?, 'byte', ?, 1, 1)",
            database.table("differential", "differential_hunk")
        ))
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
    .bind(hash::digest_for_index(b"101"))
    .bind(cache)
    .execute(database.pool())
    .await
    .unwrap();
}

#[tokio::test]
async fn changesets_alone_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_oracle_changeset(&test_db).await;
    assert_page_contains(
        &test_db,
        "/differential/changeset/?ref=101",
        &[
            "<title>\u{2699} Changeset View</title>",
            r#"<a href="/D1" class="phui-crumb-view"><span class="phui-crumb-name"> D1</span> </a>"#,
            r#"<a href="/differential/diff/7" class="phui-crumb-view"><span class="phui-crumb-name"> Diff 7</span> </a>"#,
            r#"<span class="phui-crumb-view phabricator-last-crumb"><span class="phui-crumb-name"> src/main.c</span> </span>"#,
            r#"<span class="visual-only phui-icon-view phui-font-fa fa-gear phui-header-icon""#,
            r#"<span class="phui-header-header">Standalone View</span>"#,
            r#"<div class="changeset-view-content" data-sigil="changeset-view-content"><table class="differential-diff remarkup-code PhabricatorMonospaced diff-2up" data-sigil="differential-diff intercept-copy">"#,
            // The parser's metadata come first.
            r#"data-meta="0_0""#,
            "&quot;autoload&quot;:null",
            "&quot;loaded&quot;:true,&quot;changesetState&quot;:{&quot;undoTemplates&quot;",
            "&quot;rendererKey&quot;:&quot;2up&quot;",
            "&quot;inlineURI&quot;:&quot;\\/differential\\/comment\\/inline\\/edit\\/1\\/&quot;,&quot;inlineListURI&quot;:null,&quot;isStandalone&quot;:true",
        ],
    )
    .await;
    // Without its parse cache, the changeset is parsed as PHP parses it;
    // its inline comments show, as in the Ajax answer.
    test_db
        .execute(&format!(
            "DELETE FROM `{{ns}}_differential`.differential_changeset_parse_cache; \
             INSERT INTO `{{ns}}_differential`.differential_transaction_comment (id, phid, \
               transactionPHID, authorPHID, viewPolicy, editPolicy, commentVersion, content, \
               contentSource, isDeleted, dateCreated, dateModified, isNewFile, lineNumber, \
               lineLength, fixedState, hasReplies, replyToCommentPHID, attributes, \
               changesetID, revisionPHID) VALUES \
             (1, 'PHID-XCMT-standalone', 'PHID-XACT-DREV-1', '{ALICE_PHID}', 'public', \
               '{ALICE_PHID}', 1, 'Look **here**.', '{{}}', 0, 30, 30, 1, 2, 0, NULL, 0, NULL, \
               '{{\"editing\":false}}', 101, (SELECT phid FROM \
               `{{ns}}_differential`.differential_revision WHERE id = 1))"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/differential/changeset/?ref=101",
        &[
            r#"<div class="changeset-view-content" data-sigil="changeset-view-content"><table class="differential-diff remarkup-code PhabricatorMonospaced diff-2up" data-sigil="differential-diff intercept-copy">"#,
            r#"<td colspan="2" id="anchor-inline-1"><a name="inline-1" id="inline-1" class="differential-inline-comment-anchor"></a>"#,
            "<div class=\"phabricator-remarkup\"><p>Look <strong>here</strong>.</p></div>",
        ],
    )
    .await;
    let response = get(
        &test_db,
        "/differential/changeset/?ref=101&view=",
        Some(ALICE),
    )
    .await;
    assert_eq!(fallback_reason(&response), "query parameters");
    // A comparison alone: the changeset's new file against its old one,
    // ephemeral (no ID on either side), with its comment.
    assert_page_contains(
        &test_db,
        "/differential/changeset/?ref=101/-1",
        &[
            "<title>\u{2699} Changeset View</title>",
            r#"<span class="phui-crumb-view phabricator-last-crumb"><span class="phui-crumb-name"> src/main.c</span> </span>"#,
            r#"<span class="phui-header-header">Standalone View</span>"#,
            "&quot;left&quot;:null,&quot;right&quot;:null,&quot;renderURI&quot;:&quot;\\/differential\\/changeset\\/&quot;,&quot;ref&quot;:&quot;101\\/-1&quot;",
            "<div class=\"phabricator-remarkup\"><p>Look <strong>here</strong>.</p></div>",
        ],
    )
    .await;
    let response = get(
        &test_db,
        "/differential/changeset/?ref=101/-1&device=1up",
        Some(ALICE),
    )
    .await;
    assert_eq!(
        fallback_reason(&response),
        "the standalone page of comparisons"
    );
    test_db.drop_databases().await;
}

/// The view state stored for alice on D1 (`differential_viewstate`).
async fn stored_view_state(test_db: &TestDatabase) -> Vec<String> {
    let database = test_db.database();
    phab_db::sqlx::query_scalar::<_, String>(&format!(
        "SELECT CAST(viewState AS CHAR) FROM {} WHERE objectPHID = (SELECT phid FROM {} WHERE \
         id = 1)",
        database.table("differential", "differential_viewstate"),
        database.table("differential", "differential_revision"),
    ))
    .fetch_all(database.pool())
    .await
    .unwrap()
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the parameters ignored, then each change saved"
)]
async fn changesets_alone_save_the_view_state_of_their_parameters() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_oracle_changeset(&test_db).await;
    let page = |path: &'static str, cookie: Option<&'static str>| {
        let test_db = &test_db;
        async move {
            let response = get(test_db, path, cookie).await;
            let reason = response.headers().get(FALLBACK_HEADER).cloned();
            assert_eq!(response.status(), StatusCode::OK, "{path}: {reason:?}");
            without_csrf_tokens(&text(response).await)
        }
    };
    // Parameters the controller doesn't read (`whitespace`, `large`, a
    // link's own) draw the same page, and save nothing.
    let plain = page("/differential/changeset/?ref=101", Some(ALICE)).await;
    for path in [
        "/differential/changeset/?ref=101&whitespace=ignore-all",
        "/differential/changeset/?ref=101&large=true&x=1",
    ] {
        assert_eq!(page(path, Some(ALICE)).await, plain, "{path}");
    }
    assert_eq!(
        page(
            "/differential/changeset/?ref=101/-1&large=true",
            Some(ALICE)
        )
        .await,
        page("/differential/changeset/?ref=101/-1", Some(ALICE)).await
    );
    assert_eq!(stored_view_state(&test_db).await, Vec::<String>::new());

    // The renderer, saved for alice (`newViewStateFromRequest()` on a
    // `GET`), then drawn.
    let unified = page("/differential/changeset/?ref=101&renderer=1up", Some(ALICE)).await;
    assert!(unified.contains("diff-1up"), "{unified}");
    assert!(
        unified.contains("&quot;rendererKey&quot;:&quot;1up&quot;"),
        "{unified}"
    );
    let hash = hash::digest_for_index(b"src/main.c");
    assert_eq!(
        stored_view_state(&test_db).await,
        [format!(
            "{{\"changesets\":{{\"{hash}\":{{\"renderer\":{{\"101\":{{\"value\":\"1up\",\
             \"epoch\":{NOW},\"diffID\":7,\"changesetID\":101}}}}}}}}}}"
        )]
    );
    // The stored renderer applies without the parameter.
    assert!(
        page("/differential/changeset/?ref=101", Some(ALICE))
            .await
            .contains("diff-1up")
    );
    // A language, and an encoding the viewer forces: the hunks read
    // again in it, as the Ajax answer reads them.
    let highlighted = page("/differential/changeset/?ref=101&highlight=c", Some(ALICE)).await;
    assert!(
        highlighted.contains("&quot;highlight&quot;:&quot;c&quot;"),
        "{highlighted}"
    );
    let forced = page(
        "/differential/changeset/?ref=101&encoding=ISO-8859-1",
        Some(ALICE),
    )
    .await;
    assert!(
        forced.contains("&quot;characterEncoding&quot;:&quot;ISO-8859-1&quot;"),
        "{forced}"
    );
    let stored = stored_view_state(&test_db).await;
    assert_eq!(stored.len(), 1);
    assert!(
        stored[0].contains("\"highlight\":{\"101\":{\"value\":\"c\",")
            && stored[0].contains("\"encoding\":{\"101\":{\"value\":\"ISO-8859-1\","),
        "{stored:?}"
    );
    // Comparisons save the comparison's state (`*`: it has no ID).
    test_db
        .execute("DELETE FROM `{ns}_differential`.differential_viewstate")
        .await;
    let comparison = page(
        "/differential/changeset/?ref=101/-1&renderer=1up",
        Some(ALICE),
    )
    .await;
    assert!(comparison.contains("diff-1up"), "{comparison}");
    assert_eq!(
        stored_view_state(&test_db).await,
        [format!(
            "{{\"changesets\":{{\"{hash}\":{{\"renderer\":{{\"*\":{{\"value\":\"1up\",\
             \"epoch\":{NOW}}}}}}}}}}}"
        )]
    );
    // An encoding forced on a comparison: saved and shown in the state,
    // the rows as they are (PHP's synthetic hunks are already split).
    test_db
        .execute("DELETE FROM `{ns}_differential`.differential_viewstate")
        .await;
    let plain_comparison = page("/differential/changeset/?ref=101/-1", Some(ALICE)).await;
    let latin1 = page(
        "/differential/changeset/?ref=101/-1&encoding=ISO-8859-1",
        Some(ALICE),
    )
    .await;
    assert!(
        latin1.contains("&quot;characterEncoding&quot;:&quot;ISO-8859-1&quot;"),
        "{latin1}"
    );
    assert_eq!(
        latin1.replace(
            "&quot;characterEncoding&quot;:&quot;ISO-8859-1&quot;",
            "&quot;characterEncoding&quot;:null"
        ),
        plain_comparison
    );
    assert_eq!(
        stored_view_state(&test_db).await,
        [format!(
            "{{\"changesets\":{{\"{hash}\":{{\"encoding\":{{\"*\":{{\"value\":\"ISO-8859-1\",\
             \"epoch\":{NOW}}}}}}}}}}}"
        )]
    );
    // The Jupyter engine is PHP's: nothing is written first.
    test_db
        .execute("DELETE FROM `{ns}_differential`.differential_viewstate")
        .await;
    for (path, reason) in [
        (
            "/differential/changeset/?ref=101&engine=jupyter",
            "document engines the viewer picks",
        ),
        (
            "/differential/changeset/?ref=101&discard=1&hidden=1",
            "view state changes",
        ),
        (
            "/differential/changeset/?ref=101&highlight%5B%5D=c",
            "query parameters",
        ),
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    assert_eq!(stored_view_state(&test_db).await, Vec::<String>::new());
    // A post which isn't Ajax stays PHP's.
    let response = post(
        &test_db,
        "/differential/changeset/?ref=101&renderer=1up",
        &[],
        None,
    )
    .await;
    assert_eq!(fallback_reason(&response), "view state changes");
    // A logged-out visitor's changes apply to the page only
    // (`makeEphemeral()`).
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_revision SET viewPolicy = 'public' \
             WHERE id = 1; \
             UPDATE `{ns}_differential`.differential_diff SET viewPolicy = 'public' WHERE id = 7; \
             INSERT IGNORE INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1)",
        )
        .await;
    let response = get_logged_out(
        &test_db,
        "/differential/changeset/?ref=101&renderer=1up&whitespace=ignore-all",
        None,
    )
    .await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    assert!(text(response).await.contains("diff-1up"));
    assert_eq!(stored_view_state(&test_db).await, Vec::<String>::new());
    test_db.drop_databases().await;
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the lists, then their pages and fallbacks"
)]
async fn herald_transcript_lists_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    // D1 is alice's and open, D2 bob's and accepted; a dry run, and a
    // transcript of a revision nobody sees.
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_differential`.differential_revision SET status = 'published' \
             WHERE id = 2; \
             INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, properties, activeDiffPHID) VALUES \
             (3, 'Hidden', 'PHID-DREV-three', 'needs-review', '', '', '{BOB_PHID}', 1, 1, '{{}}', \
               'k', 'no-one', 'no-one', '{{}}', ''); \
             INSERT INTO `{{ns}}_herald`.herald_transcript (id, phid, time, host, duration, \
               objectPHID, dryRun, objectTranscript, ruleTranscripts, conditionTranscripts, \
               applyTranscripts, garbageCollected) VALUES \
             (1, 'PHID-HLXS-1', {at}, 'web1', 1.2345, 'PHID-DREV-one', 0, '', '', '', '', 1), \
             (2, 'PHID-HLXS-2', {at}, 'web1', 0.0123, 'PHID-DREV-two', 1, '', '', '', '', 1), \
             (3, 'PHID-HLXS-3', {at}, 'web1', 0.5, 'PHID-DREV-three', 0, '', '', '', '', 1)",
            at = NOW - 3_600,
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/herald/transcript/",
        &[
            "<title>\u{263f} Query: All Transcripts</title>",
            r#"<a href="/herald/transcript/" class="phui-crumb-view"><span class="phui-crumb-name"> Transcripts</span> </a>"#,
            r#"href="/herald/query/advanced/?query=all""#,
            r#"<a href="/herald/transcript/query/all/" class="phui-list-item-href" data-sigil=""><span class="phui-list-item-name">All Transcripts</span></a>"#,
            r#"<input type="text" name="objectMonograms" value="" id="UQ0_3" />"#,
            r#"<span class="phui-oi-objname" data-sigil="ungrabbable">2</span> <div class="phui-oi-link"><a href="/herald/transcript/2/">View Full Transcript</a></div>"#,
            r#"<li class="phui-oi-attribute">Dry Run</li><li class="phui-oi-attribute"><span class="phui-oi-attribute-spacer">·</span><a href="/D2" class="phui-handle handle-status-closed">D2: Bug 123 - Two</a></li><li class="phui-oi-attribute"><span class="phui-oi-attribute-spacer">·</span>12 ms</li>"#,
            r#"<a href="/D1" class="phui-handle">D1: One &lt;b&gt;</a></li><li class="phui-oi-attribute"><span class="phui-oi-attribute-spacer">·</span>1,234 ms</li>"#,
            r#"<span class="phui-oi-icon-label">Tue, Nov 14, 9:13 PM</span>"#,
        ],
    )
    .await;
    let page = text(get(&test_db, "/herald/transcript/", Some(ALICE)).await).await;
    assert!(!page.contains("/herald/transcript/3/"), "{page}");
    // A cursor the viewer can't load is PHP's policy exception.
    assert_page_contains(
        &test_db,
        "/herald/transcript/?after=3",
        &[
            "<title>You Shall Not Pass: Restricted Herald Transcript</title>",
            r#"<a href="/herald/transcript/" class="phui-crumb-view"><span class="phui-crumb-name"> Transcripts</span> </a>"#,
            r#"<li class="remarkup-list-item">Logged in users can take this action.</li><li class="remarkup-list-item"></li><li class="remarkup-list-item">To view a transcript, you must be able to view the object the transcript is about.</li>"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/herald/transcript/?after=2",
        &[
            r#"<a href="/D1" class="phui-handle">"#,
            r#"<a class="button button-grey has-icon has-text phui-button-default mml" href="/herald/transcript/" role="button">"#,
            r#"href="/herald/transcript/?before=1" role="button">"#,
        ],
    )
    .await;
    // `?before=` pages back to the newer transcripts; other parameters
    // save a query.
    for (path, ok) in [
        ("/herald/transcript/?before=2", true),
        ("/herald/transcript/?order=x", false),
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(response.status() == StatusCode::OK, ok, "{path}");
    }

    // Transcripts whose details were garbage collected, in every view.
    for path in ["/herald/transcript/1/", "/herald/transcript/1/xactions/"] {
        assert_page_contains(
            &test_db,
            path,
            &[
                "<title>\u{263f} Herald Transcript 1</title>",
                r#"<span class="phui-crumb-view phabricator-last-crumb"><span class="phui-crumb-name"> Transcript 1</span> </span>"#,
                r#"<h1 class="phui-info-view-head">Old Transcript</h1><div class="phui-info-view-body"><p>Details of this transcript have been garbage collected.</p></div>"#,
                r#"<span class="visual-only phui-icon-view phui-font-fa fa-list-ul phui-header-icon""#,
                r#"<a href="/herald/transcript/1/xactions/""#,
            ],
        )
        .await;
    }
    assert_page_contains(
        &test_db,
        "/herald/transcript/2/profile/",
        &[
            r#"<span class="phui-tag-core "><span class="visual-only phui-icon-view phui-font-fa fa-exclamation-triangle""#,
            "Dry Run</span>",
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/herald/transcript/3/",
        &[
            "<title>You Shall Not Pass: Restricted Herald Transcript</title>",
            r#"<span class="phui-crumb-name"> Herald</span> </a>"#,
        ],
    )
    .await;
    let response = get(&test_db, "/herald/transcript/1/other/", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "transcript views which don't exist"
    );
    test_db.drop_databases().await;
}

/// The columns of a transcript of D1, as the Rust engine writes them: the
/// rule H1, whose condition matched, subscribed bob, and mail was
/// forbidden; the edit applied a transaction and one the viewer can't
/// load.
fn transcript_of_d1() -> [String; 4] {
    use phab_app_herald::engine::{self, ActionRecord, Applied, Condition, Rule, Subject};
    use phab_db::phpser::Value as Php;

    let rules = vec![Rule {
        id: "1".to_owned(),
        phid: "PHID-HRUL-1".to_owned(),
        name: "Subscribe <b>".to_owned(),
        author_phid: ALICE_PHID.to_owned(),
        rule_type: "global".to_owned(),
        must_match_all: true,
        config_version: 38,
        conditions: vec![Condition {
            id: "1".to_owned(),
            field: "cc".to_owned(),
            condition: "exists".to_owned(),
            value: Php::Null,
        }],
        actions: vec![ActionRecord {
            action: "subscribers.add".to_owned(),
            target: Php::list([Php::str(BOB_PHID)]),
        }],
        author_valid: true,
        author_can_view: true,
        repetition_policy: "every".to_owned(),
        applied_before: false,
    }];
    let subject = Subject {
        phid: "PHID-DREV-one".to_owned(),
        content_type: "differential".to_owned(),
        name: "One <b>".to_owned(),
        applied_transaction_phids: Some(vec![
            "PHID-XACT-DREV-herald0001".to_owned(),
            "PHID-XACT-DREV-unknown001".to_owned(),
        ]),
    };
    let values = vec![
        ("cc".to_owned(), Php::list([Php::str(BOB_PHID)])),
        ("rule".to_owned(), Php::Null),
    ];
    let evaluation = engine::evaluate(&rules, &subject, &values);
    let applied: Vec<Applied> = evaluation
        .effects
        .iter()
        .map(|effect| Applied {
            effect: effect.clone(),
            applied: true,
            reasons: vec![
                ("do.subscribed".to_owned(), Php::list([Php::str(BOB_PHID)])),
                (
                    "do.standard.forbidden".to_owned(),
                    Php::str("differential.draft"),
                ),
            ],
            standard: false,
        })
        .collect();
    let row = evaluation.transcript(&subject, &applied);
    [
        hex::encode(row.object_transcript),
        hex::encode(row.rule_transcripts),
        hex::encode(row.condition_transcripts),
        hex::encode(row.apply_transcripts),
    ]
}

#[tokio::test]
async fn herald_transcript_views_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    let [object, rules, conditions, applied] = transcript_of_d1();
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_herald`.herald_transcript (id, phid, time, host, duration, \
               objectPHID, dryRun, objectTranscript, ruleTranscripts, conditionTranscripts, \
               applyTranscripts, garbageCollected) VALUES \
             (4, 'PHID-HLXS-4', {NOW}, 'web1', 0.0123, 'PHID-DREV-one', 0, UNHEX('{object}'), \
               UNHEX('{rules}'), UNHEX('{conditions}'), UNHEX('{applied}'), 0); \
             INSERT INTO `{{ns}}_differential`.differential_transaction (id, phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, \
               oldValue, newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             (40, 'PHID-XACT-DREV-herald0001', '{ALICE_PHID}', 'PHID-DREV-one', 'users', \
               '{ALICE_PHID}', NULL, 0, 'differential.revision.title', '\"Draft\"', \
               '\"One <b>\"', '{{\"source\":\"web\"}}', '{{}}', {NOW}, {NOW})"
        ))
        .await;
    // The effects' handle lists render as the panel is built: their
    // metadata come first.
    assert_page_contains(
        &test_db,
        "/herald/transcript/4/",
        &[
            r#"<span class="phui-oi-objname" data-sigil="ungrabbable">H1</span> <a href="/H1" class="phui-oi-link" title="Subscribe &lt;b&gt;">Subscribe &lt;b&gt;</a>"#,
            r#"<div class="phui-box mll mmb "><table class="phui-status-list-view "><tr class=" "><td class="phui-status-item-target"><strong>Conditions</strong></td><td class="phui-status-item-note"></td></tr>"#,
            "Subscribers exists <span class=\"condition-test-value\"></span>",
            "<strong>Action: Add subscribers</strong>",
            r#"Added a subscriber: <span class=""><a href="/p/bob/" class="phui-handle phui-link-person" data-sigil="hovercard" data-meta="0_0">bob</a></span>."#,
            "fa-ban violet",
            "This revision is still an unsubmitted draft, so mail will not be sent yet.",
            r#"<span class="phui-header-header">Rule Transcript</span>"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/herald/transcript/4/fields/",
        &[
            r#"<div class="phui-property-list-properties-wrap phui-property-list-stacked">"#,
            r#"<dt class="phui-property-list-key">Object Link </dt><dd class="phui-property-list-value"><a href="/D1" class="phui-handle">D1: One &lt;b&gt;</a> </dd>"#,
            r#"<dt class="phui-property-list-key">Field: Subscribers </dt><dd class="phui-property-list-value"><span class=""><a href="/p/bob/" class="phui-handle phui-link-person" data-sigil="hovercard""#,
        ],
    )
    .await;
    // The titles render as the rows are built; a transaction the viewer
    // can't load shows its PHID.
    assert_page_contains(
        &test_db,
        "/herald/transcript/4/xactions/",
        &[
            r#"<tr><td>40</td><td class="wide"><a href="/p/alice/" class="phui-handle phui-link-person" data-sigil="hovercard" data-meta="0_1">alice</a> retitled this revision from <span class="phui-timeline-value">Draft</span> to <span class="phui-timeline-value">One &lt;b&gt;</span>.</td>"#,
            r#"<tr class="alt"><td>PHID-XACT-DREV-unknown001</td><td class="wide"></td><td></td></tr>"#,
        ],
    )
    .await;
    // A void, which timelines hide, has the default title.
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_differential`.differential_transaction SET transactionType = \
               'differential.revision.void', oldValue = 'false', \
               newValue = '{{\"1\":\"{BOB_PHID}\"}}' WHERE id = 40"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/herald/transcript/4/xactions/",
        &[
            r#"<tr><td>40</td><td class="wide"><a href="/p/alice/" class="phui-handle phui-link-person" data-sigil="hovercard" data-meta="0_1">alice</a> edited this Differential Revision.</td>"#,
        ],
    )
    .await;
    other_adapter_transcripts(&test_db).await;
    test_db.drop_databases().await;
}

/// Another adapter's transcript where no rule ran renders; its
/// transactions, and its rules once one ran, are PHP's.
async fn other_adapter_transcripts(test_db: &TestDatabase) {
    let project_object = |fields: phab_db::phpser::Value| {
        use phab_db::phpser::{Value as Php, protected};
        hex::encode(phab_db::phpser::serialize(&Php::Object {
            class: "HeraldObjectTranscript".to_owned(),
            properties: vec![
                (protected("phid"), Php::str("PHID-DREV-one")),
                (
                    protected("type"),
                    Php::str("PhabricatorProjectHeraldAdapter"),
                ),
                (protected("name"), Php::str("One")),
                (protected("fields"), fields),
                (
                    protected("appliedTransactionPHIDs"),
                    Php::list([Php::str("PHID-XACT-PROJ-1")]),
                ),
            ],
        }))
    };
    let empty = hex::encode(phab_db::phpser::serialize(
        &phab_db::phpser::Value::list([]),
    ));
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_herald`.herald_transcript (id, phid, time, host, duration, \
               objectPHID, dryRun, objectTranscript, ruleTranscripts, conditionTranscripts, \
               applyTranscripts, garbageCollected) VALUES \
             (5, 'PHID-HLXS-5', {NOW}, 'web1', 0.001, 'PHID-DREV-one', 0, UNHEX('{none}'), \
               UNHEX('{empty}'), UNHEX('{empty}'), UNHEX('{empty}'), 0), \
             (6, 'PHID-HLXS-6', {NOW}, 'web1', 0.001, 'PHID-DREV-one', 0, UNHEX('{some}'), \
               UNHEX('{empty}'), UNHEX('{empty}'), UNHEX('{empty}'), 0)",
            none = project_object(phab_db::phpser::Value::list([])),
            some = project_object(phab_db::phpser::Value::Array(vec![(
                phab_db::phpser::Key::from("name"),
                phab_db::phpser::Value::str("One"),
            )])),
        ))
        .await;
    for path in ["/herald/transcript/5/", "/herald/transcript/5/fields/"] {
        assert_page_contains(
            test_db,
            path,
            &["aria-hidden=\"true\"></span>Herald Transcript 5</span>"],
        )
        .await;
    }
    // A project's transactions: a transaction the viewer can't load shows
    // its PHID; the creation is titled, after the author's link
    // `PhabricatorProjectTransaction::getTitle()` throws away; the others
    // are PHP's.
    assert_page_contains(
        test_db,
        "/herald/transcript/5/xactions/",
        &[r#"<tr><td>PHID-XACT-PROJ-1</td><td class="wide"></td><td></td></tr>"#],
    )
    .await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_project`.project_transaction (id, phid, authorPHID, objectPHID, \
               viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, oldValue, \
               newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             (7, 'PHID-XACT-PROJ-1', '{ALICE_PHID}', 'PHID-DREV-one', 'public', '{ALICE_PHID}', \
               NULL, 0, 'project:name', 'null', '\"One\"', '{{}}', '{{}}', {NOW}, {NOW})"
        ))
        .await;
    assert_page_contains(
        test_db,
        "/herald/transcript/5/xactions/",
        &[
            r#"<tr><td>7</td><td class="wide"><a href="/p/alice/" class="phui-handle phui-link-person" data-sigil="hovercard" data-meta="0_1">alice</a> created this project.</td>"#,
        ],
    )
    .await;
    for (sql, reason) in [
        (
            "UPDATE `{ns}_project`.project_transaction SET oldValue = '\"Zero\"'",
            "project transactions Rust can't title",
        ),
        (
            "UPDATE `{ns}_project`.project_transaction SET transactionType = 'core:create', \
               viewPolicy = 'PHID-PROJ-secret'",
            "transactions with custom policies",
        ),
        (
            "UPDATE `{ns}_project`.project_transaction SET viewPolicy = 'users', \
               objectPHID = 'PHID-PROJ-other'",
            "transactions of another object",
        ),
    ] {
        test_db.execute(sql).await;
        let response = get(test_db, "/herald/transcript/5/xactions/", Some(ALICE)).await;
        assert_eq!(fallback_reason(&response), reason, "{sql}");
    }
    let response = get(test_db, "/herald/transcript/6/", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "a transcript of an adapter not ported"
    );
    empty_rule_transcript(test_db).await;
}

/// The transcript of a rule saved without effect renders its empty list
/// of transactions.
async fn empty_rule_transcript(test_db: &TestDatabase) {
    let rule_object = hex::encode(phab_db::phpser::serialize(
        &phab_db::phpser::Value::Object {
            class: "HeraldObjectTranscript".to_owned(),
            properties: vec![
                (
                    phab_db::phpser::protected("phid"),
                    phab_db::phpser::Value::str("PHID-HRUL-one"),
                ),
                (
                    phab_db::phpser::protected("type"),
                    phab_db::phpser::Value::str("HeraldRuleAdapter"),
                ),
                (
                    phab_db::phpser::protected("name"),
                    phab_db::phpser::Value::str("H1"),
                ),
                (
                    phab_db::phpser::protected("fields"),
                    phab_db::phpser::Value::list([]),
                ),
                (
                    phab_db::phpser::protected("appliedTransactionPHIDs"),
                    phab_db::phpser::Value::list([]),
                ),
            ],
        },
    ));
    let empty = hex::encode(phab_db::phpser::serialize(
        &phab_db::phpser::Value::list([]),
    ));
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_herald`.herald_transcript (id, phid, time, host, duration, \
               objectPHID, dryRun, objectTranscript, ruleTranscripts, conditionTranscripts, \
               applyTranscripts, garbageCollected) VALUES \
             (7, 'PHID-HLXS-7', {NOW}, 'web1', 0.001, 'PHID-HRUL-one', 0, \
               UNHEX('{rule_object}'), UNHEX('{empty}'), UNHEX('{empty}'), UNHEX('{empty}'), 0); \
             INSERT INTO `{{ns}}_herald`.herald_rule (id, name, authorPHID, contentType, \
               mustMatchAll, configVersion, dateCreated, dateModified, repetitionPolicy, \
               ruleType, phid, isDisabled, triggerObjectPHID) VALUES \
             (1, 'Tag', '{BOB_PHID}', 'differential', 1, 38, 1, 1, 'every', 'global', \
               'PHID-HRUL-one', 0, NULL)"
        ))
        .await;
    let response = get(test_db, "/herald/transcript/7/xactions/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK, "{response:?}");
    let page = text(response).await;
    assert!(page.contains("No data available."), "{page}");

    applied_rule_transcript(test_db).await;
}

/// `wip/herald-tail-4`: the transactions a rule's save applied, titled as
/// on the rule's page (without "Show Details"), whatever ran.
async fn applied_rule_transcript(test_db: &TestDatabase) {
    let empty = hex::encode(phab_db::phpser::serialize(
        &phab_db::phpser::Value::list([]),
    ));
    let applied = |phids: &[&str]| {
        hex::encode(phab_db::phpser::serialize(
            &phab_db::phpser::Value::Object {
                class: "HeraldObjectTranscript".to_owned(),
                properties: vec![
                    (
                        phab_db::phpser::protected("phid"),
                        phab_db::phpser::Value::str("PHID-HRUL-one"),
                    ),
                    (
                        phab_db::phpser::protected("type"),
                        phab_db::phpser::Value::str("HeraldRuleAdapter"),
                    ),
                    (
                        phab_db::phpser::protected("name"),
                        phab_db::phpser::Value::str("H1"),
                    ),
                    (
                        phab_db::phpser::protected("fields"),
                        phab_db::phpser::Value::list([]),
                    ),
                    (
                        phab_db::phpser::protected("appliedTransactionPHIDs"),
                        phab_db::phpser::Value::list(
                            phids.iter().map(|phid| phab_db::phpser::Value::str(phid)),
                        ),
                    ),
                ],
            },
        ))
    };
    let object = applied(&[
        "PHID-XACT-HRUL-1",
        "PHID-XACT-HRUL-2",
        "PHID-XACT-HRUL-3",
        "PHID-XACT-HRUL-hidden",
    ]);
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_herald`.herald_transcript (id, phid, time, host, duration, \
               objectPHID, dryRun, objectTranscript, ruleTranscripts, conditionTranscripts, \
               applyTranscripts, garbageCollected) VALUES \
             (8, 'PHID-HLXS-8', {NOW}, 'web1', 0.001, 'PHID-HRUL-one', 0, \
               UNHEX('{object}'), UNHEX('{empty}'), UNHEX('{empty}'), UNHEX('{empty}'), 0); \
             INSERT INTO `{{ns}}_herald`.herald_ruletransaction (id, phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, \
               transactionType, oldValue, newValue, contentSource, metadata, dateCreated, \
               dateModified) VALUES \
             (1, 'PHID-XACT-HRUL-1', '{BOB_PHID}', 'PHID-HRUL-one', 'public', '{BOB_PHID}', \
               NULL, 0, 'core:create', 'null', 'null', '{{}}', '{{}}', {NOW}, {NOW}), \
             (2, 'PHID-XACT-HRUL-2', '{BOB_PHID}', 'PHID-HRUL-one', 'public', '{BOB_PHID}', \
               NULL, 0, 'herald:name', 'null', '\"Tag <b>\"', '{{}}', '{{}}', {NOW}, {NOW}), \
             (40, 'PHID-XACT-HRUL-hidden', '{BOB_PHID}', 'PHID-HRUL-one', 'no-one', '{BOB_PHID}', \
               NULL, 0, 'herald:name', '\"Tag <b>\"', '\"Secret name\"', '{{}}', '{{}}', \
               {NOW}, {NOW})"
        ))
        .await;
    // A transaction the viewer can't see (view policy "no-one"): its row
    // shows only its PHID, as one which doesn't exist.
    assert_page_contains(
        test_db,
        "/herald/transcript/8/xactions/",
        &[
            r"bob</a> created this object.</td>",
            r#"bob</a> renamed this rule from <span class="phui-timeline-value"></span> to <span class="phui-timeline-value">Tag &lt;b&gt;</span>.</td>"#,
            r#"<tr><td>PHID-XACT-HRUL-3</td><td class="wide"></td><td></td></tr>"#,
            r#"<tr class="alt"><td>PHID-XACT-HRUL-hidden</td><td class="wide"></td><td></td></tr>"#,
        ],
    )
    .await;
    let page = text(get(test_db, "/herald/transcript/8/xactions/", Some(ALICE)).await).await;
    assert!(!page.contains("/transactions/detail/"), "{page}");
    assert!(!page.contains("Secret name"), "{page}");
}

#[tokio::test]
async fn project_edit_forms_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    // Alpha has an additional hashtag; Beta is archived.
    test_db
        .execute(
            "INSERT INTO `{ns}_project`.project_slug (projectPHID, slug, dateCreated, \
               dateModified) VALUES ('PHID-PROJ-alpha', 'alpha', 1, 1), \
             ('PHID-PROJ-alpha', 'first', 2, 2)",
        )
        .await;
    assert_page_contains(
        &test_db,
        "/project/edit/1/",
        &[
            "<title>Edit Project: Alpha &lt;i&gt;</title>",
            r#"<span class="phui-header-header">Edit Project: Alpha &lt;i&gt;</span>"#,
            r#"<a href="/project/manage/1/" class="phui-crumb-view"><span class="phui-crumb-name"> Alpha &lt;i&gt;</span> </a>"#,
            r#"<input type="text" name="name" value="Alpha &lt;i&gt;" id="UQ0_"#,
            r#"<textarea name="std:project:internal:description" class="remarkup-assist-textarea""#,
            r#"<td class="phui-form-iconset-display-cell" id="UQ0_"#,
            r#"<span><span class="visual-only phui-icon-view phui-font-fa fa-briefcase""#,
            r##"> Project</span></td><td class="phui-form-iconset-button-cell"><a href="#" class="button button-grey" data-sigil="phui-form-iconset-button">Choose Icon...</a></td>"##,
            r#"<option selected="selected" value="blue">Blue</option>"#,
            r#"<input type="text" name="slugs" value="first" id="UQ0_"#,
            r#"<input type="hidden" id="UQ0_"#,
            r#"name="policy.join" value="users" />"#,
            "&quot;obj.project.members&quot;:{&quot;name&quot;:&quot;Project Members&quot;,&quot;full&quot;:&quot;Project Members&quot;,&quot;icon&quot;:&quot;fa-users&quot;",
            r"\/project\/edit\/1\/parameters\/",
            r#"<a class="button button-grey has-text icon-last phui-button-default " href="/project/manage/1/" role="button"><div class="phui-button-text">Cancel</div></a>"#,
        ],
    )
    .await;
    // Archived projects have the "disabled" color, which isn't offered.
    let page = text(get(&test_db, "/project/edit/2/", Some(ALICE)).await).await;
    assert!(
        page.contains(r#"<option value="red">Red</option>"#),
        "{page}"
    );
    assert!(!page.contains(r#"selected="selected""#), "{page}");
    // The hashtag of another project: PHP's form again, with the posted
    // name, the error above the form and the field's short message;
    // nothing written.
    test_db
        .execute(
            "INSERT INTO `{ns}_project`.project_slug (projectPHID, slug, dateCreated, \
               dateModified) VALUES ('PHID-PROJ-beta', 'beta_two', 3, 3)",
        )
        .await;
    let token = alice_csrf_token(&test_db).await;
    let fields = [
        ("__csrf__", token.as_str()),
        ("__form__", "1"),
        ("editEngine", "true"),
        ("name", "Beta Two"),
        ("std:project:internal:description", ""),
        ("icon", "project"),
        ("color", "blue"),
        ("slugs", "first"),
        ("policy.view", "users"),
        ("policy.edit", "users"),
        ("policy.join", "users"),
    ];
    let response = post(&test_db, "/project/edit/1/", &fields, None).await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    for expected in [
        r#"<div class="phui-info-view-body">Project name generates the same hashtag (&quot;#beta_two&quot;) as another existing project. Choose a unique name.</div>"#,
        r#">Name<span class="aphront-form-error">Invalid</span></label><span class="aphront-form-error">Invalid</span>"#,
        r#"<input type="text" name="name" value="Beta Two" id="UQ0_"#,
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }
    let names = rows(
        &test_db,
        "SELECT name AS line FROM `{ns}_project`.project WHERE id = 1",
    )
    .await;
    assert_eq!(names, ["Alpha <i>"]);
    // An edit policy which excludes Alice (`validatePolicyTransaction()`):
    // the form again with the posted policies, the error and the field's
    // short message; nothing written.
    let mut fields = fields.to_vec();
    fields.retain(|(key, _)| !["name", "policy.edit"].contains(key));
    fields.extend([("name", "Alpha <i>"), ("policy.edit", "admin")]);
    let response = post(&test_db, "/project/edit/1/", &fields, None).await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    for expected in [
        r#"<div class="phui-info-view-body">You can not select this edit policy, because you would no longer be able to edit the object.</div>"#,
        r#">Editable By<span class="aphront-form-error">Invalid</span></label>"#,
        r#"name="policy.edit" value="admin""#,
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }
    let policies = rows(
        &test_db,
        "SELECT editPolicy AS line FROM `{ns}_project`.project WHERE id = 1",
    )
    .await;
    assert_ne!(policies, ["admin"]);
    test_db.drop_databases().await;
}

#[tokio::test]
async fn project_dialogs_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    // The dialogs, with the "Projects" crumb.
    assert_page_contains(
        &test_db,
        "/project/watch/1/",
        &[
            "<title>Watch Project?</title>",
            r#"<span class="phui-crumb-view phabricator-last-crumb"><span class="phui-crumb-name"> Watch Project?</span> </span>"#,
            r#"<form action="/project/watch/1/" method="POST" class="aphront-dialog-view " role="dialog" data-sigil="jx-dialog">"#,
            r#"<input type="hidden" name="__dialog__" value="1" /><input type="hidden" name="via" data-sigil="aphront-dialog-application-input" />"#,
            r#"<button name="__submit__" type="submit" data-sigil="__default__" data-meta="0_0">Watch Project</button><a href="/project/members/1/" class="button button-grey" name="__cancel__" data-sigil="jx-workflow-button" data-meta="0_1">Cancel</a>"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/project/update/1/leave/",
        &[r#"<p class="aphront-dialog-view-paragraph">Your tremendous contributions to this project will be sorely missed. Are you sure you want to leave?</p>"#],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/project/archive/1/",
        &[
            r#"<form method="POST" class="aphront-dialog-view " role="dialog" data-sigil="jx-dialog">"#,
            r#"<div class="aphront-dialog-body grouped">This project will be moved to the archive.</div>"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/project/archive/2/",
        &["Really activate project?", "Activate Project</button>"],
    )
    .await;
    // The dialogs of controllers which set the project name it.
    assert_page_contains(
        &test_db,
        "/project/members/1/add/",
        &[
            r#"<a href="/project/profile/1/" class="phui-crumb-view"><span class="phui-crumb-name"> Alpha &lt;i&gt;</span> </a>"#,
            r#"<div class="aphront-dialog-body grouped"><div class="phui-form-view"><div class="aphront-form-control grouped aphront-form-control-tokenizer"><label class="aphront-form-label" for="UQ0_0">Members</label>"#,
            "&quot;src&quot;:&quot;\\/typeahead\\/class\\/PhabricatorPeopleDatasource\\/&quot;",
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        &format!("/project/members/1/remove/?phid={BOB_PHID}"),
        &[
            &format!(r#"<input type="hidden" name="phid" value="{BOB_PHID}" data-sigil="aphront-dialog-application-input" />"#),
            r"Remove <strong>bob</strong> as a project member of <strong>Alpha &lt;i&gt;</strong>?",
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/project/warning/1/",
        &[
            r#"<div class="phabricator-remarkup"><p>Creating a project&#039;s first subproject <strong>moves all members</strong> to become members of the subproject instead.</p>"#,
            r#"<a href="https://secure.phabricator.com/diviner/find/?name=Projects%20User%20Guide&amp;type=article&amp;jump=1" class="remarkup-link" target="_blank" rel="noreferrer">Projects User Guide</a>"#,
        ],
    )
    .await;
    // Projects which don't exist are PHP's 404.
    let response = get(&test_db, "/project/watch/9/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    test_db.drop_databases().await;
}

#[tokio::test]
async fn project_manage_pages_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    // Alpha was created by bob, from the web; alice's D1 waits for
    // Alpha's review.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_project`.project_transaction (id, phid, authorPHID, objectPHID, \
               viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, oldValue, \
               newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             (7, 'PHID-XACT-PROJ-create1', '{BOB_PHID}', 'PHID-PROJ-alpha', 'public', \
               '{BOB_PHID}', NULL, 0, 'core:create', 'null', 'null', '{{\"source\":\"web\"}}', \
               '{{\"core.create\":true}}', {NOW}, {NOW}), \
             (8, 'PHID-XACT-PROJ-name0001', '{BOB_PHID}', 'PHID-PROJ-alpha', 'public', \
               '{BOB_PHID}', NULL, 0, 'project:name', 'null', '\"Alpha <i>\"', \
               '{{\"source\":\"web\"}}', '{{\"core.create\":true}}', {NOW}, {NOW}); \
             INSERT INTO `{{ns}}_project`.project_slug (projectPHID, slug, dateCreated, \
               dateModified) VALUES ('PHID-PROJ-alpha', 'alpha', 1, 1), \
             ('PHID-PROJ-alpha', 'first', 2, 2); \
             INSERT INTO `{{ns}}_differential`.differential_reviewer (id, revisionPHID, \
               reviewerPHID, reviewerStatus, dateCreated, dateModified, options) VALUES \
             (3, 'PHID-DREV-one', 'PHID-PROJ-alpha', 'added', 1, 1, '{{}}')"
        ))
        .await;
    // Without a default menu item, `/project/view/` and `/tag/` show the
    // "Manage" page too.
    for path in ["/project/manage/1/", "/project/view/1/", "/tag/alpha/"] {
        assert_page_contains(
            &test_db,
            path,
            &[
                "<title>Alpha &lt;i&gt; \u{b7} Manage</title>",
                r#"<span class="phui-header-header">Project History</span>"#,
                r#"<dt class="phui-property-list-key">Looks Like </dt><dd class="phui-property-list-value"><a href="/tag/alpha/" class="phui-tag-view phui-tag-type-shade phui-tag-blue phui-tag-shade phui-tag-icon-view "><span class="phui-tag-core "><span class="visual-only phui-icon-view phui-font-fa fa-briefcase" data-meta="0_0" aria-hidden="true"></span>Alpha &lt;i&gt;</span></a> </dd>"#,
                r#"<dd class="phui-property-list-value">#alpha, #first </dd>"#,
                r#"<a href="/differential/?responsiblePHIDs%5B0%5D=PHID-PROJ-alpha&statuses%5B0%5D=open()&order=newest&bucket=action">1</a>"#,
                // The title's link renders after the one `getTitle()`
                // throws away.
                r#"<a href="/p/bob/" class="phui-handle phui-link-person" data-sigil="hovercard" data-meta="0_2">bob</a> created this project."#,
                r#"<a name="7" id="7" class="phabricator-anchor-view"></a>"#,
                r#"<a href="/project/edit/1/" class="phabricator-action-view-item">"#,
                r#"<a href="/flag/edit/PHID-PROJ-alpha/" class="phabricator-action-view-item" data-sigil="workflow">"#,
                r#"<div class="phui-curtain-panel-header">Referenced Files</div>"#,
                r#"<span class="phui-crumb-view phabricator-last-crumb"><span class="phui-crumb-name"> Manage</span> </span>"#,
                r#"<li class="phui-list-item-view phui-list-item-type-link phui-list-item-has-icon phui-list-item-selected"><a href="/project/manage/1/""#,
            ],
        )
        .await;
    }
    // Later colors, policies and members are drawn as PHP draws them, each
    // its own event (more than two minutes apart).
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_project`.project_transaction (id, phid, authorPHID, objectPHID, \
               viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, oldValue, \
               newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             (20, 'PHID-XACT-PROJ-color001', '{BOB_PHID}', 'PHID-PROJ-alpha', 'public', \
               '{BOB_PHID}', NULL, 0, 'project:color', '\"blue\"', '\"red\"', \
               '{{\"source\":\"web\"}}', '{{}}', {later}, {later}), \
             (21, 'PHID-XACT-PROJ-policy01', '{BOB_PHID}', 'PHID-PROJ-alpha', 'public', \
               '{BOB_PHID}', NULL, 0, 'core:edit-policy', '\"users\"', '\"admin\"', \
               '{{\"source\":\"web\"}}', '{{}}', {later2}, {later2}), \
             (22, 'PHID-XACT-PROJ-member01', '{BOB_PHID}', 'PHID-PROJ-alpha', 'public', \
               '{BOB_PHID}', NULL, 0, 'core:edge', '[]', '[\"{ALICE_PHID}\"]', \
               '{{\"source\":\"web\"}}', '{{\"edge:type\":13}}', {later3}, {later3})",
            later = NOW + 300,
            later2 = NOW + 600,
            later3 = NOW + 900,
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/project/manage/1/",
        &[
            r#"</a> set this project's color to <span class="phui-timeline-value">Red</span>."#,
            r#"</a> changed the edit policy from "All Users" to "Administrators"."#,
            r#"</a> added a member: <a href="/p/alice/""#,
        ],
    )
    .await;
    // Archived projects are PHP's.
    let response = get(&test_db, "/project/manage/2/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "archived projects");
    test_db.drop_databases().await;
}

/// The builtin images of `resources/builtin/projects/v3/` in the order
/// the file system lists them, as `find` does in PHP's form.
fn project_builtin_names() -> Vec<String> {
    std::fs::read_dir(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../resources/builtin/projects/v3"
    ))
    .unwrap()
    .map(|entry| entry.unwrap().file_name().into_string().unwrap())
    .collect()
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one fixture: the form, its current picture and its refusal"
)]
async fn project_picture_forms_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    // The builtin images PHP writes the first time it draws a form.
    let response = get(&test_db, "/project/picture/1/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "builtin images PHP must write");
    let names = project_builtin_names();
    let mut rows = Vec::new();
    for (index, name) in names.iter().enumerate() {
        if name == "briefcase.png" {
            continue;
        }
        let key =
            phab_app_project::typeahead::builtin_file_key(&format!("projects/v3/{name}")).unwrap();
        rows.push(format!(
            "({id}, 'PHID-FILE-v3-{index}', 'projects_v3_{name}', 'image/png', 1, 'blob', \
             'raw', '1', 1, 1, 'keyxxxxxxxxxxxxxxxxx', '{{}}', 'k', 'public', '{key}')",
            id = 100 + index,
        ));
    }
    let compose =
        phab_app_project::typeahead::compose_icon_file_key("fa-briefcase", "blue").unwrap();
    rows.push(format!(
        "(99, 'PHID-FILE-compose', 'fa-briefcase-blue.png', 'image/png', 1, 'blob', 'raw', \
         '1', 1, 1, 'keycxxxxxxxxxxxxxxxx', '{{}}', 'k', 'public', '{compose}')"
    ));
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_file`.file (id, phid, name, mimeType, byteSize, storageEngine, \
               storageFormat, storageHandle, dateCreated, dateModified, secretKey, metadata, \
               mailKey, viewPolicy, builtinKey) VALUES {}",
            rows.join(", ")
        ))
        .await;
    let phid = |name: &str| {
        let index = names.iter().position(|known| known == name).unwrap();
        if name == "briefcase.png" {
            "PHID-FILE-brief".to_owned()
        } else {
            format!("PHID-FILE-v3-{index}")
        }
    };
    // The builtins in the directory's order, each its own form.
    let pairs: Vec<String> = names
        .windows(2)
        .take(3)
        .map(|pair| {
            format!(
                r#"<input type="hidden" name="phid" value="{}" /><button class="button-grey profile-image-button" data-sigil="has-tooltip" data-meta="0_{}"><img height="50" width="50" src="{BASE}file/data/"#,
                phid(&pair[1]),
                names.iter().position(|known| *known == pair[1]).unwrap(),
            )
        })
        .collect();
    let default_meta = format!("0_{}", names.len());
    let compose_meta = format!("0_{}", names.len() + 1);
    let mut expected = vec![
        "<title>Edit Project Picture</title>".to_owned(),
        r#"<span class="phui-header-header">Edit Project Picture</span>"#.to_owned(),
        r#"<label class="aphront-form-label" for="UQ0_2">Use Picture</label><div class="aphront-form-input"><form class="profile-image-form" method="POST" action="/file/compose/"><input type="hidden" name="__csrf__" value="#.to_owned(),
        format!(
            r#"<input type="hidden" name="projectPHID" value="PHID-PROJ-alpha" /><input type="hidden" name="icon" value="fa-briefcase" /><input type="hidden" name="color" value="blue" /><button class="button-grey profile-image-button" data-sigil="has-tooltip" data-meta="{compose_meta}"><img height="50" width="50" src="{BASE}file/data/keycxxxxxxxxxxxxxxxx/PHID-FILE-compose/fa-briefcase-blue.png" /></button></form>"#
        ),
        format!(
            r#"<input type="hidden" name="phid" value="{}" /><button class="button-grey profile-image-button" data-sigil="has-tooltip" data-meta="0_0">"#,
            phid(&names[0])
        ),
        format!(
            r#"<input type="hidden" name="phid" value="PHID-VOID-00000000000000000000" /><button class="button-grey profile-image-button" data-sigil="has-tooltip" data-meta="{default_meta}"><img height="50" width="50" src="{BASE}file/data/keybxxxxxxxxxxxxxxxx/PHID-FILE-brief/briefcase.png" /></button></form></div></div>"#
        ),
        r#"<label class="aphront-form-label" for="UQ0_3">Custom</label><div class="aphront-form-input"><form class="profile-image-form" method="POST">"#.to_owned(),
        r#"<input type="hidden" id="UQ0_1" name="phid" /><button class="button-grey" id="UQ0_0" data-sigil="icon-composer">Choose Icon and Color...</button></form>"#.to_owned(),
        r#"<span class="phui-header-header">Upload New Picture</span>"#.to_owned(),
        r#"<form class="" method="POST" enctype="multipart/form-data">"#.to_owned(),
        r#"<div class="aphront-form-caption">Supported formats: jpg, png, gif</div>"#.to_owned(),
        r#"<a class="button button-grey has-text icon-last phui-button-default " href="/project/manage/1/" role="button"><div class="phui-button-text">Cancel</div></a>"#.to_owned(),
        r#"<li class="phui-list-item-view phui-list-item-type-link phui-list-item-has-icon phui-list-item-selected"><a href="/project/manage/1/""#.to_owned(),
        r"{&quot;tip&quot;:&quot;Use Icon and Color&quot;,&quot;size&quot;:300}".to_owned(),
        r"{&quot;launchID&quot;:&quot;UQ0_0&quot;,&quot;inputID&quot;:&quot;UQ0_1&quot;}".to_owned(),
    ];
    expected.extend(pairs);
    let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
    assert_page_contains(&test_db, "/project/picture/1/", &expected).await;
    // No crumbs: the navigation alone.
    let page = text(get(&test_db, "/project/picture/1/", Some(ALICE)).await).await;
    assert!(!page.contains("phui-crumbs-view"), "{page}");
    assert!(!page.contains("Current Picture"), "{page}");

    // Parameters, which PHP ignores, and the modern style are PHP's.
    let response = get(&test_db, "/project/picture/1/?x=1", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = get(&test_db, "/project/picture/1/?__ajax__=1", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    let response = get(&test_db, "/project/picture/1/", Some(ALICE_MODERN)).await;
    assert_eq!(fallback_reason(&response), "the project picture form");

    // The current picture, a file the viewer sees, first.
    test_db
        .execute(
            "INSERT INTO `{ns}_file`.file (id, phid, name, mimeType, byteSize, storageEngine, \
               storageFormat, storageHandle, dateCreated, dateModified, secretKey, metadata, \
               mailKey, viewPolicy, builtinKey) VALUES \
             (98, 'PHID-FILE-mine', 'mine.png', 'image/png', 1, 'blob', 'raw', '1', 1, 1, \
               'keymxxxxxxxxxxxxxxxx', '{}', 'k', 'public', NULL); \
             UPDATE `{ns}_project`.project SET profileImagePHID = 'PHID-FILE-mine' WHERE id = 1",
        )
        .await;
    assert_page_contains(
        &test_db,
        "/project/picture/1/",
        &[
            r#"<label class="aphront-form-label" for="UQ0_2">Current Picture</label><div class="aphront-form-input"><form class="profile-image-form" method="POST">"#,
            r#"<input type="hidden" name="phid" value="PHID-FILE-mine" /><button class="button-grey profile-image-button" data-sigil="has-tooltip" data-meta="0_0"><img height="50" width="50" src="http://phab-rust-1.tail153c3.ts.net/file/data/keymxxxxxxxxxxxxxxxx/PHID-FILE-mine/mine.png" /></button></form></div></div><div class="aphront-form-control grouped aphront-form-control-markup"><label class="aphront-form-label" for="UQ0_3">Use Picture</label>"#,
            r"{&quot;tip&quot;:&quot;Current Picture&quot;,&quot;size&quot;:300}",
        ],
    )
    .await;

    // A current picture the viewer may not see (another user's file,
    // not the viewer's own): PHP's, which filters it.
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_file`.file SET viewPolicy = '{BOB_PHID}', authorPHID = '{BOB_PHID}' \
             WHERE id = 98"
        ))
        .await;
    let response = get(&test_db, "/project/picture/1/", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "profile pictures Rust can't show"
    );

    // A project the viewer can't edit: PHP's policy exception (its
    // dialog, as a page).
    test_db
        .execute("UPDATE `{ns}_project`.project SET editPolicy = 'no-one' WHERE id = 1")
        .await;
    let response = get(&test_db, "/project/picture/1/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(page.contains("aphront-access-dialog"), "{page}");
    assert!(page.contains("You Shall Not Pass"), "{page}");
    assert!(!page.contains("profile-image-form"), "{page}");
    test_db.drop_databases().await;
}

/// Projects which only administrators join (BMO's groups), or no one:
/// the global policies' names, as `getGlobalPolicyName()` gives them.
#[tokio::test]
async fn projects_of_administrators_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    test_db
        .execute("UPDATE `{ns}_project`.project SET joinPolicy = 'admin' WHERE id = 1")
        .await;
    assert_page_contains(
        &test_db,
        "/project/members/1/",
        &[r#"<div class="phui-curtain-panel-header">Joinable By</div><div class="phui-curtain-panel-body"><a href="/policy/explain/PHID-PROJ-alpha/join/" data-sigil="workflow">Administrators</a></div>"#],
    )
    .await;
    test_db
        .execute("UPDATE `{ns}_project`.project SET joinPolicy = 'no-one' WHERE id = 1")
        .await;
    assert_page_contains(
        &test_db,
        "/project/members/1/",
        &[r#"data-sigil="workflow">No One</a></div>"#],
    )
    .await;
    test_db.drop_databases().await;
}

#[tokio::test]
async fn project_histories_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    test_db
        .execute(
            "INSERT INTO `{ns}_project`.project_slug (projectPHID, slug, dateCreated, \
               dateModified) VALUES ('PHID-PROJ-alpha', 'alpha', 1, 1)",
        )
        .await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_project`.project_transaction (id, phid, authorPHID, objectPHID, \
               viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, oldValue, \
               newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             (9, 'PHID-XACT-PROJ-name0002', '{BOB_PHID}', 'PHID-PROJ-alpha', 'public', \
               '{BOB_PHID}', NULL, 0, 'project:name', '\"Alpha\"', '\"Alpha <i>\"', \
               '{{\"source\":\"web\"}}', '{{}}', {NOW}, {NOW}), \
             (30, 'PHID-XACT-PROJ-slugs001', '{BOB_PHID}', 'PHID-PROJ-alpha', 'public', \
               '{BOB_PHID}', NULL, 0, 'project:slugs', '[\"old\"]', '[\"first\",\"a&b\"]', \
               '{{\"source\":\"web\"}}', '{{}}', {later4}, {later4}), \
             (31, 'PHID-XACT-PROJ-status01', '{BOB_PHID}', 'PHID-PROJ-alpha', 'public', \
               '{BOB_PHID}', NULL, 0, 'project:status', '\"100\"', '0', \
               '{{\"source\":\"web\"}}', '{{}}', {later5}, {later5}), \
             (32, 'PHID-XACT-PROJ-locked01', '{BOB_PHID}', 'PHID-PROJ-alpha', 'public', \
               '{BOB_PHID}', NULL, 0, 'project:locked', '0', '1', \
               '{{\"source\":\"web\"}}', '{{}}', {later6}, {later6}), \
             (33, 'PHID-XACT-PROJ-descr001', '{BOB_PHID}', 'PHID-PROJ-alpha', 'public', \
               '{BOB_PHID}', NULL, 0, 'core:customfield', 'null', '\"Builds.\"', \
               '{{\"source\":\"web\"}}', \
               '{{\"customfield:key\":\"std:project:internal:description\"}}', \
               {later7}, {later7})",
            later4 = NOW + 1200,
            later5 = NOW + 1500,
            later6 = NOW + 1800,
            later7 = NOW + 2100,
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/tag/alpha/",
        &[
            r#"</a> renamed this project from <span class="phui-timeline-value">Alpha</span> to <span class="phui-timeline-value">Alpha &lt;i&gt;</span>."#,
            r#"</a> changed project hashtags, added <span class="phui-timeline-value">#first</span>, <span class="phui-timeline-value">#a&amp;b</span>; removed <span class="phui-timeline-value">#old</span>."#,
            "</a> activated this project.",
            "</a> locked this project's membership.",
            r#"</a> edited Description. <a href="/transactions/detail/PHID-XACT-PROJ-descr001/" data-sigil="workflow">(Show Details)</a>"#,
            "fa-check",
            "fa-tag",
        ],
    )
    .await;
    // Other transactions are PHP's.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_project`.project_transaction (id, phid, authorPHID, objectPHID, \
               viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, oldValue, \
               newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             (40, 'PHID-XACT-PROJ-image001', '{BOB_PHID}', 'PHID-PROJ-alpha', 'public', \
               '{BOB_PHID}', NULL, 0, 'project:image', 'null', '\"PHID-FILE-x\"', \
               '{{\"source\":\"web\"}}', '{{}}', {NOW}, {NOW})"
        ))
        .await;
    let response = get(&test_db, "/tag/alpha/", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "a project transaction not ported"
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn subscriber_lists_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    // Bob subscribed after alice: the newest first.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-DREV-two', 21, '{ALICE_PHID}', 1, 0), ('PHID-DREV-two', 21, '{BOB_PHID}', 2, 0)"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/subscriptions/list/PHID-DREV-two/",
        &[
            "<title>Subscribers</title>",
            r#"<div class="phui-crumbs-view"><span href="" class="phui-crumb-view phui-crumb-has-icon"><span class="visual-only phui-icon-view phui-font-fa fa-puzzle-piece""#,
            r#"<form method="POST" class="aphront-dialog-view  aphront-dialog-view-width-form aphront-dialog-object-list" role="dialog" data-sigil="jx-dialog">"#,
            r#"<div class="aphront-dialog-body grouped"><div class="phui-box phui-box-border phui-object-box mlt mll mlr "><ul class="phui-oi-list-view "><li class="phui-oi phui-oi-no-bar phui-oi-enabled phui-oi-with-image phui-oi-standard" data-sigil=""><div class="phui-oi-frame"><div class="phui-oi-frame-content"><a href="/p/bob/"><div class="phui-oi-image" style="background-image: url(http://phab-rust-1.tail153c3.ts.net/file/data/bob/profile.png)"></div></a>"#,
            r#"<a href="/p/bob/" class="phui-oi-link" title="bob (Bob Builder)">bob (Bob Builder)</a>"#,
            r#"<a href="/p/alice/" class="phui-oi-link" title="alice (Alice Liddell)">alice (Alice Liddell)</a>"#,
            r#"<a href="/D2" class="button button-grey" name="__cancel__" data-sigil="jx-workflow-button" data-meta="0_0">Close</a>"#,
        ],
    )
    .await;
    let page = text(get(&test_db, "/subscriptions/list/PHID-DREV-two/", Some(ALICE)).await).await;
    assert!(
        page.find("/p/bob/").unwrap() < page.find("/p/alice/\" class=\"phui-oi-link").unwrap(),
        "{page}"
    );
    let response = get(
        &test_db,
        "/subscriptions/list/PHID-DREV-two/?__ajax__=1",
        Some(ALICE),
    )
    .await;
    assert_eq!(fallback_reason(&response), "Quicksand and Ajax requests");
    test_db.drop_databases().await;
}

/// A buildable of D2's diff, with a build of the "Try" plan, two targets
/// (one of an older run), lint messages and unit test results.
async fn insert_buildable(test_db: &TestDatabase) {
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_harbormaster`.harbormaster_buildable (id, phid, buildablePHID, \
               containerPHID, buildableStatus, dateCreated, dateModified, isManualBuildable) \
             VALUES (1, 'PHID-HMBB-one', 'PHID-DIFF-twenty', 'PHID-DREV-two', 'failed', 10, 11, \
               0); \
             INSERT INTO `{{ns}}_harbormaster`.harbormaster_buildplan (id, phid, name, \
               planStatus, dateCreated, dateModified, planAutoKey, viewPolicy, editPolicy, \
               properties) VALUES \
             (1, 'PHID-HMCP-try', 'Try <b>', 'active', 100, 101, NULL, 'users', 'admin', '[]'); \
             INSERT INTO `{{ns}}_harbormaster`.harbormaster_build (id, phid, buildablePHID, \
               buildPlanPHID, buildStatus, dateCreated, dateModified, buildGeneration, \
               planAutoKey, buildParameters, initiatorPHID) VALUES \
             (1, 'PHID-HMBD-one', 'PHID-HMBB-one', 'PHID-HMCP-try', 'failed', 1000, 1001, 1, \
               NULL, '{{}}', '{BOB_PHID}'); \
             INSERT INTO `{{ns}}_harbormaster`.harbormaster_buildtarget (id, phid, buildPHID, \
               buildStepPHID, className, details, variables, dateCreated, dateModified, \
               targetStatus, name, dateStarted, dateCompleted, buildGeneration) VALUES \
             (1, 'PHID-HMBT-one', 'PHID-HMBD-one', 'PHID-HMCS-one', \
               'HarbormasterHTTPRequestBuildStepImplementation', '{{}}', '{{}}', 1, 2, \
               'target/failed', 'Run the tests', NULL, NULL, 1), \
             (2, 'PHID-HMBT-two', 'PHID-HMBD-one', 'PHID-HMCS-one', \
               'HarbormasterHTTPRequestBuildStepImplementation', '{{}}', '{{}}', 1, 2, \
               'target/passed', 'Older run', NULL, NULL, 0); \
             INSERT INTO `{{ns}}_harbormaster`.harbormaster_buildlintmessage (buildTargetPHID, \
               path, line, characterOffset, code, severity, name, properties, dateCreated, \
               dateModified) VALUES \
             ('PHID-HMBT-one', 'b.c', 7, 0, 'W1', 'warning', 'Meh', '{{}}', 1, 1), \
             ('PHID-HMBT-one', 'a.c', 3, 0, 'E1', 'error', 'Bad <thing>', '{{}}', 1, 1); \
             INSERT INTO `{{ns}}_harbormaster`.harbormaster_buildunitmessage (buildTargetPHID, \
               engine, namespace, name, result, duration, properties, dateCreated, dateModified, \
               nameIndex) VALUES \
             ('PHID-HMBT-one', 'gtest', '', 'test_a', 'pass', 1.25, '{{}}', 1, 1, 'aaaaaaaaaaaa'), \
             ('PHID-HMBT-one', 'gtest', '', 'test_b', 'fail', 0.5, \
               '{{\"details\":\"Expected <3>.\\\\nStack\"}}', 1, 1, 'bbbbbbbbbbbb'); \
             INSERT INTO `{{ns}}_harbormaster`.harbormaster_buildstep (id, phid, buildPlanPHID, \
               className, details, dateCreated, dateModified, sequence, name, description, \
               stepAutoKey) VALUES \
             (1, 'PHID-HMCS-one', 'PHID-HMCP-try', \
               'HarbormasterHTTPRequestBuildStepImplementation', '{{}}', 1, 1, 0, 'Run', \
               'Runs the **tests**.', NULL); \
             INSERT INTO `{{ns}}_harbormaster`.harbormaster_buildartifact (id, phid, artifactType, \
               artifactIndex, artifactKey, artifactData, dateCreated, dateModified, \
               buildTargetPHID, isReleased) VALUES \
             (1, 'PHID-HMBA-one', 'uri', 'aaaaaaaaaaaa', 'jobs', \
               '{{\"uri\":\"https://ci.example/1\",\"name\":\"CI Jobs\",\"ui.external\":true}}', \
               7, 8, 'PHID-HMBT-one', 0); \
             INSERT INTO `{{ns}}_harbormaster`.harbormaster_buildmessage (id, authorPHID, \
               receiverPHID, type, isConsumed, dateCreated, dateModified) VALUES \
             (1, '{BOB_PHID}', 'PHID-HMBT-one', 'fail', 1, 50, 50)"
        ))
        .await;
}

#[tokio::test]
async fn buildables_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    insert_buildable(&test_db).await;
    assert_page_contains(
        &test_db,
        "/B1",
        &[
            "<title>\u{267b} Buildable 1</title>",
            r#"<span class="phui-crumb-name"> Harbormaster</span>"#,
            r#"<span class="visual-only phui-icon-view phui-font-fa fa-recycle phui-header-icon" data-meta="0_"#,
            r#"<a class="policy-link" href="/policy/explain/PHID-HMBB-one/view/" data-sigil="workflow">All Users</a>"#,
            r#"<dt class="phui-property-list-key">Container </dt><dd class="phui-property-list-value"><a href="/D2" class="phui-handle">D2: Bug 123 - Two</a> </dd>"#,
            r#"<dd class="phui-property-list-value">Automatic Buildable </dd>"#,
            r#"<tr><td>Error</td><td class="pri">a.c:3</td><td>E1</td><td class="wide">Bad &lt;thing&gt;</td></tr><tr class="alt"><td>Warning</td>"#,
            r#"<table class="aphront-table-view aphront-table-view-fixed"><tr><th class="top center" style="width: 32px;"></th><th class="top right" style="width: 64px;">Time</th>"#,
            r#"<td class="top right">500 ms</td><td class="top wide"><a href="/harbormaster/unit/view/2/">gtest &gt; Unknown Unit Message (&quot;bbbbbbbbbbbb&quot;)</a><div class="harbormaster-unit-details harbormaster-unit-details-text PhabricatorMonospaced">Expected &lt;3&gt;.
Stack</div>"#,
            r#"<span class="phui-oi-objname" data-sigil="ungrabbable">Build 1</span> <a href="/harbormaster/build/1/" class="phui-oi-link" title="Try &lt;b&gt;">Try &lt;b&gt;</a>"#,
            r#"Target 1</td><td class="phui-status-item-note">Run the tests</td>"#,
            r#"<a href="/harbormaster/buildable/1/restart/" class="phabricator-action-view-item" data-sigil="workflow">"#,
            r#"<div class="phui-curtain-panel-header">Referenced Files</div>"#,
            r#"<div class="phui-timeline-event-view the-worlds-end"></div>"#,
        ],
    )
    .await;
    let page = text(get(&test_db, "/B1", Some(ALICE)).await).await;
    assert!(!page.contains("Older run"), "{page}");
    let response = get(&test_db, "/B1?x=1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "query parameters");
    // The commands of the buildable's action controller.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_harbormaster`.harbormaster_buildabletransaction (phid, \
               authorPHID, objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, \
               transactionType, oldValue, newValue, contentSource, metadata, dateCreated, \
               dateModified) VALUES \
             ('PHID-XACT-HMBB-one', '{ALICE_PHID}', 'PHID-HMBB-one', 'users', 'users', NULL, 0, \
               'harbormaster:buildable:command', 'null', '\"pause\"', \
               '{{\"source\":\"web\",\"params\":[]}}', '[]', 60, 60)"
        ))
        .await;
    let page = text(get(&test_db, "/B1", Some(ALICE)).await).await;
    assert!(page.contains(" paused this buildable."), "{page}");
    assert!(page.contains("fa-pause"), "{page}");
    // Other transactions are PHP's.
    test_db
        .execute(
            "UPDATE `{ns}_harbormaster`.harbormaster_buildabletransaction \
             SET newValue = '\"other\"'",
        )
        .await;
    let response = get(&test_db, "/B1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "a buildable command not ported");
    test_db.drop_databases().await;
}

#[tokio::test]
#[expect(clippy::too_many_lines, reason = "one fixture, each page of it")]
async fn buildable_results_and_builds_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    insert_buildable(&test_db).await;
    // Every lint message, in a box without background.
    assert_page_contains(
        &test_db,
        "/harbormaster/lint/1/",
        &[
            "<title>\u{267b} B1 \u{b7} Lint</title>",
            r#"<a href="/B1" class="phui-crumb-view"><span class="phui-crumb-name"> B1</span> </a>"#,
            r#"<span class="phui-header-header">B1Lint</span>"#,
            r#"<div class="phui-box phui-box-border phui-object-box mlt mll mlr "><div class="phui-header-shell "><h1 class="phui-header-view"><div class="phui-header-row"><div class="phui-header-col2"><span class="phui-header-header">Lint Messages</span>"#,
            r#"<td class="pri">b.c:7</td>"#,
        ],
    )
    .await;
    // Every result, without "View All".
    let page = text(get(&test_db, "/harbormaster/unit/1/", Some(ALICE)).await).await;
    assert!(page.contains("<span class=\"phui-header-header\">B1 Unit Tests</span>"));
    assert!(!page.contains("View All"), "{page}");
    // A result alone, with its full details.
    assert_page_contains(
        &test_db,
        "/harbormaster/unit/view/2/",
        &[
            r#"<a href="/harbormaster/unit/1/" class="phui-crumb-view"><span class="phui-crumb-name"> Unit Tests</span> </a>"#,
            r#"<span class="phui-header-header">TEST RESULT</span>"#,
            r#"<div class="phui-property-list-view "><div class="phui-property-list-section">"#,
            r#"<div class="phui-property-list-text-content"><div class="harbormaster-unit-details harbormaster-unit-details-text PhabricatorMonospaced">Expected &lt;3&gt;."#,
            r#"<a href="/harbormaster/build/1/" class="phabricator-action-view-item">"#,
        ],
    )
    .await;
    // The build: its properties, its target's tabs and the step's
    // description.
    assert_page_contains(
        &test_db,
        "/harbormaster/build/1/",
        &[
            "<title>\u{267b} Build 1</title>",
            r#"<span class="visual-only phui-icon-view phui-font-fa fa-cubes phui-header-icon" data-meta="0_"#,
            r#"<dd class="phui-property-list-value"><a href="/B1" class="phui-handle">B1: Diff 20</a> </dd>"#,
            r#"<dd class="phui-property-list-value"><a href="/harbormaster/plan/1/" class="phui-handle">Plan 1 Try &lt;b&gt;</a> </dd>"#,
            r#"<span class="phui-list-item-name">Configuration</span>"#,
            r#"<dt class="phui-property-list-key">External Link </dt><dd class="phui-property-list-value"><a href="https://ci.example/1" target="_blank" rel="noreferrer">CI Jobs</a> </dd>"#,
            "<p>Runs the <strong>tests</strong>.</p>",
            r#"<td class="pri">jobs</td><td>URI</td>"#,
            r#"<a href="/p/bob/" class="phui-handle phui-link-person">bob</a></td><td class="wide">fail</td><td>Consumed</td>"#,
            r#"<a href="/harbormaster/build/restart/1/" class="phabricator-action-view-item" data-sigil="workflow">"#,
        ],
    )
    .await;
    // The build step, with its timeline: the creation and a setting.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_harbormaster`.harbormaster_buildsteptransaction (id, phid, \
               authorPHID, objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, \
               transactionType, oldValue, newValue, contentSource, metadata, dateCreated, \
               dateModified) VALUES \
             (1, 'PHID-XACT-HMCS-create001', '{ALICE_PHID}', 'PHID-HMCS-one', 'public', \
               'public', NULL, 0, 'harbormaster:step:create', 'null', 'true', \
               '{{\"source\":\"web\"}}', '{{}}', 100, 100), \
             (2, 'PHID-XACT-HMCS-method01', '{ALICE_PHID}', 'PHID-HMCS-one', 'public', \
               'public', NULL, 0, 'core:customfield', 'null', '\"GET\"', \
               '{{\"source\":\"web\"}}', \
               '{{\"customfield:key\":\"std:harbormaster:core:method\"}}', 100, 100); \
             UPDATE `{{ns}}_harbormaster`.harbormaster_buildstep SET \
               details = '{{\"uri\":\"https://ci.example/run\",\"method\":\"GET\"}}' \
               WHERE id = 1"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/harbormaster/step/view/1/",
        &[
            "<title>\u{267b} Step 1</title>",
            r#"<a href="/harbormaster/plan/1/" class="phui-crumb-view"><span class="phui-crumb-name"> Plan 1</span> </a>"#,
            r#"<a href="/harbormaster/plan/" class="phui-crumb-view"><span class="phui-crumb-name"> Build Plans</span> </a>"#,
            "Active Plans",
            r#"fa-chevron-circle-right phui-header-icon" data-meta="0_"#,
            "Build Step 1: Run</span>",
            r#"<dt class="phui-property-list-key">Step Type </dt><dd class="phui-property-list-value">Make HTTP Request </dd>"#,
            r#"<dt class="phui-property-list-key">URI </dt><dd class="phui-property-list-value">https://ci.example/run </dd><dt class="phui-property-list-key">HTTP Method </dt>"#,
            "<p>Runs the <strong>tests</strong>.</p>",
            r#"<div class="phui-timeline-shell phui-timeline-green" data-sigil="transaction anchor-container" data-meta="0_"#,
            r#"<a href="/p/alice/" class="phui-handle phui-link-person" data-sigil="hovercard" data-meta="0_1">alice</a> created this build step."#,
            r#"<a href="/p/alice/" class="phui-handle phui-link-person" data-sigil="hovercard" data-meta="0_2">alice</a> set HTTP Method to GET.</div>"#,
            r#"<a href="/harbormaster/step/delete/1/" class="phabricator-action-view-item" data-sigil="workflow">"#,
        ],
    )
    .await;
    // The plan: its step, behaviors, no rules, the build and the curtain
    // of a subscribable object with tags.
    assert_page_contains(
        &test_db,
        "/harbormaster/plan/1/",
        &[
            "<title>\u{267b} Try &lt;b&gt;</title>",
            r#"<span class="phui-crumb-name"> Plan 1</span>"#,
            r#"<span class="phui-oi-objname" data-sigil="ungrabbable">Step 1.1</span> <a href="/harbormaster/step/view/1/" class="phui-oi-link" title="Run">Run</a>"#,
            "Make an HTTP <strong>GET</strong> request to <strong>ci.example</strong>.",
            r#"<a class="button button-grey has-icon has-text disabled phui-button-default msl phui-header-action-link" href="/harbormaster/step/add/1/" role="button" data-sigil="workflow">"#,
            r#"<td class="pri">Hold Drafts</td><td>Always</td>"#,
            r#"<a class="button button-grey small has-text icon-last disabled phui-button-default " href="/harbormaster/plan/behavior/1/hold-drafts/" role="button" data-sigil="workflow"><div class="phui-button-text">Edit</div></a>"#,
            "No active Herald rules trigger this build.",
            r#"<li class="phui-oi-attribute">Diff 20</li>"#,
            r#"<div class="phui-oi-byline"><a href="/p/bob/" class="phui-handle phui-link-person">bob</a></div>"#,
            r#"<div class="phui-curtain-panel-header">Tags</div><div class="phui-curtain-panel-body"><em>None</em></div>"#,
            "Run Plan Manually</a>",
            "Mute Notifications</a>",
        ],
    )
    .await;
    let page = text(get(&test_db, "/harbormaster/plan/1/", Some(ALICE)).await).await;
    assert!(!page.contains("Flag For Later"), "{page}");
    // A log, whose lines its behavior loads; older logs without a line
    // map are PHP's.
    test_db
        .execute(
            "INSERT INTO `{ns}_harbormaster`.harbormaster_buildlog (id, phid, logSource, \
               logType, duration, live, dateCreated, dateModified, buildTargetPHID, filePHID, \
               byteLength, chunkFormat, lineMap) VALUES \
             (1, 'PHID-HMCL-one', 'ci', 'stdout', NULL, 0, 9, 10, 'PHID-HMBT-one', NULL, 2, \
               'text', '[[],1,1,\"Cg==\"]'), \
             (2, 'PHID-HMCL-two', 'ci', 'stderr', NULL, 0, 9, 10, 'PHID-HMBT-one', NULL, 2, \
               'text', '[]')",
        )
        .await;
    assert_page_contains(
        &test_db,
        "/harbormaster/log/view/1/",
        &[
            "<title>\u{267b} Build Log 1</title>",
            r#"<span class="phui-crumb-view"><span class="phui-crumb-name"> Build Logs</span> </span>"#,
            r#"<a class="button button-grey has-icon has-text disabled phui-button-default msl phui-header-action-link" href="/harbormaster/log/download/1/" role="button" data-sigil="workflow">"#,
            r#"<div id="UQ0_0" class="harbormaster-log-view-loading">Loading...</div>"#,
            "&quot;harbormaster-log&quot;:[{&quot;contentNodeID&quot;:&quot;UQ0_0&quot;,&quot;initialURI&quot;:&quot;\\/harbormaster\\/log\\/render\\/1\\/&quot;",
        ],
    )
    .await;
    // A line range (each line number links there): the view loads it
    // first; other segments are the route's 404.
    assert_page_contains(
        &test_db,
        "/harbormaster/log/view/1/$2-4",
        &[
            "<title>\u{267b} Build Log 1</title>",
            "&quot;initialURI&quot;:&quot;\\/harbormaster\\/log\\/render\\/1\\/$2-4&quot;,\
             &quot;renderURI&quot;:&quot;\\/harbormaster\\/log\\/render\\/1\\/&quot;",
        ],
    )
    .await;
    for path in [
        "/harbormaster/log/view/1/$",
        "/harbormaster/log/view/1/$2-",
        "/harbormaster/log/view/1/2",
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
    let response = get(&test_db, "/harbormaster/log/view/99/$2", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = get(&test_db, "/harbormaster/log/view/2/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "logs without a line map");
    let response = get(&test_db, "/harbormaster/log/view/2/$1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "logs without a line map");
    // Runs are of the build's generations: PHP's 404 for the others.
    let response = get(&test_db, "/harbormaster/build/1/0/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    // `wip/search-tail-6`: the query pages of the engines without pages,
    // PHP's 404 page.
    for path in [
        "/harbormaster/step/query/all/",
        "/harbormaster/target/query/advanced/",
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        assert_eq!(response.headers()["x-phab-style"], "phabricator", "{path}");
        let page = text(response).await;
        assert!(
            page.contains("<title>404 Not Found</title>"),
            "{path}: {page}"
        );
    }
    let response = get(&test_db, "/harbormaster/build/1/?x=1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "query parameters");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn harbormaster_histories_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    insert_buildable(&test_db).await;
    // The commands of the build worker, the plan's status, behaviors and policies, a step of
    // another implementation; the build's target runs step 1, deleted
    // since.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_harbormaster`.harbormaster_buildtransaction (phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, \
               oldValue, newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             ('PHID-XACT-HMBD-one', '{BOB_PHID}', 'PHID-HMBD-one', 'public', 'no-one', NULL, 0, \
               'message/restart', 'null', '\"restart\"', \
               '{{\"source\":\"daemon\",\"params\":[]}}', '[]', 60, 60), \
             ('PHID-XACT-HMBD-two', '{ALICE_PHID}', 'PHID-HMBD-one', 'public', 'no-one', NULL, 0, 'message/abort', 'null', \
               '\"abort\"', '{{\"source\":\"daemon\",\"params\":[]}}', '[]', 900, 900); \
             INSERT INTO `{{ns}}_harbormaster`.harbormaster_buildplantransaction (phid, \
               authorPHID, objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, \
               transactionType, oldValue, newValue, contentSource, metadata, dateCreated, \
               dateModified) VALUES \
             ('PHID-XACT-HMCP-one', '{ALICE_PHID}', 'PHID-HMCP-try', 'public', '{ALICE_PHID}', \
               NULL, 0, 'harbormaster:status', '\"active\"', '\"disabled\"', \
               '{{\"source\":\"web\",\"params\":[]}}', '[]', 60, 60), \
             ('PHID-XACT-HMCP-two', '{ALICE_PHID}', 'PHID-HMCP-try', 'public', '{ALICE_PHID}', \
               NULL, 0, 'behavior', '\"always\"', '\"building\"', \
               '{{\"source\":\"web\",\"params\":[]}}', '{{\"behavior-key\":\"hold-drafts\"}}', \
               900, 900), \
             ('PHID-XACT-HMCP-three', '{ALICE_PHID}', 'PHID-HMCP-try', 'public', '{ALICE_PHID}', \
               NULL, 0, 'core:edit-policy', '\"users\"', '\"admin\"', \
               '{{\"source\":\"web\",\"params\":[]}}', '[]', 1800, 1800), \
             ('PHID-XACT-HMCP-four', '{ALICE_PHID}', 'PHID-HMCP-try', 'public', '{ALICE_PHID}', \
               NULL, 0, 'core:subscribers', '[]', '[\"{BOB_PHID}\"]', \
               '{{\"source\":\"web\",\"params\":[]}}', '[]', 2700, 2700), \
             ('PHID-XACT-HMCP-five', '{ALICE_PHID}', 'PHID-HMCP-try', 'public', '{ALICE_PHID}', \
               NULL, 0, 'core:edge', '[]', '[\"{ALICE_PHID}\"]', \
               '{{\"source\":\"web\",\"params\":[]}}', '{{\"edge:type\":68}}', 3600, 3600); \
             UPDATE `{{ns}}_harbormaster`.harbormaster_buildstep SET id = 2, phid = 'PHID-HMCS-two', \
               className = 'HarbormasterAbortOlderBuildsBuildStepImplementation', \
               details = '{{\"uri\":\"https://secret.example/\"}}'"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/harbormaster/build/1/",
        &[
            " restarted this build.",
            " aborted this build.",
            "This build step has since been deleted on the build plan.  Some information may be omitted.",
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/harbormaster/plan/1/",
        &[
            " disabled this build plan.",
            r#" changed the <span class="phui-timeline-value">Hold Drafts</span> behavior for this plan from <span class="phui-timeline-value">Always</span> to <span class="phui-timeline-value">If Building</span>."#,
            r#" changed the edit policy from "All Users" to "Administrators"."#,
            // `wip/search-tail-6`: a subscriber (the mute is hidden).
            r#" added a subscriber: <a href="/p/bob/" "#,
        ],
    )
    .await;
    // No setting of other implementations is shown.
    let page = text(get(&test_db, "/harbormaster/step/view/2/", Some(ALICE)).await).await;
    assert!(page.contains("Abort Older Builds"), "{page}");
    assert!(!page.contains("secret.example"), "{page}");
    // The older events of the build's timeline.
    let response = get(
        &test_db,
        "/transactions/showolder/PHID-HMBD-one/?__ajax__=1&__metablock__=1&viewData=%5B%5D",
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = text(response).await;
    assert!(body.contains("restarted this build."), "{body}");
    // Other transactions are PHP's; steps of plans the viewer can't see
    // are the plan's policy exception.
    test_db
        .execute(
            "UPDATE `{ns}_harbormaster`.harbormaster_buildtransaction \
             SET transactionType = 'message/other'",
        )
        .await;
    let response = get(&test_db, "/harbormaster/build/1/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "a build transaction not ported");
    test_db
        .execute("UPDATE `{ns}_harbormaster`.harbormaster_buildplan SET viewPolicy = 'admin'")
        .await;
    for path in [
        "/harbormaster/step/view/2/",
        "/harbormaster/step/edit/2/",
        "/harbormaster/plan/1/",
    ] {
        let page = text(get(&test_db, path, Some(ALICE)).await).await;
        assert!(
            page.contains("<title>You Shall Not Pass: Restricted Build Plan</title>"),
            "{path}: {page}"
        );
        assert!(
            page.contains("Administrators can take this action."),
            "{page}"
        );
    }
    test_db.drop_databases().await;
}

#[tokio::test]
async fn change_details_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_transaction (id, phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, \
               oldValue, newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             (40, 'PHID-XACT-DREV-summary01', '{BOB_PHID}', 'PHID-DREV-two', 'public', \
               '{BOB_PHID}', NULL, 0, 'differential.revision.summary', \
               '\"They say the shark has nine lives.\\\\n\\\\nSecond <paragraph>.\"', \
               '\"They say the cat has nine lives.\\\\n\\\\nSecond <paragraph>.\"', \
               '{{\"source\":\"web\"}}', '{{}}', 1000, 1000), \
             (41, 'PHID-XACT-DREV-title001', '{BOB_PHID}', 'PHID-DREV-two', 'public', \
               '{BOB_PHID}', NULL, 0, 'differential.revision.title', '\"A\"', '\"B\"', \
               '{{\"source\":\"web\"}}', '{{}}', 1000, 1000)"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/transactions/detail/PHID-XACT-DREV-summary01/",
        &[
            "<title>Change Details</title>",
            r#"<span href="" class="phui-crumb-view phui-crumb-has-icon"><span class="visual-only phui-icon-view phui-font-fa fa-puzzle-piece""#,
            r#"<a href="/D2" class="phui-crumb-view"><span class="phui-crumb-name"> D2</span> </a>"#,
            r#"<form action="/transactions/detail/PHID-XACT-DREV-summary01/" method="POST" class="aphront-dialog-view aphront-dialog-tab-group aphront-dialog-view-width-form" role="dialog" data-sigil="jx-dialog">"#,
            r#"<div style="display: none;" id="UQ0_0"><div class=""><div class="prose-diff">They say the shark has nine lives."#,
            "<div id=\"UQ0_2\"><div class=\"\"><div class=\"prose-diff\">They say the <span class=\"old\">shark</span><span class=\"new\">cat</span> has nine lives.\n\nSecond &lt;paragraph&gt;.</div></div></div>",
            r#"<a href="/D2" class="button button-grey" name="__cancel__" data-sigil="jx-workflow-button" data-meta="0_0">Continue</a>"#,
        ],
    )
    .await;
    // Titles have no change details here: PHP's.
    let response = get(
        &test_db,
        "/transactions/detail/PHID-XACT-DREV-title001/",
        Some(ALICE),
    )
    .await;
    assert_eq!(fallback_reason(&response), "change details not ported");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn the_flag_dialog_renders_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    // A new flag: the intro, blue checked, "Create Flag".
    assert_page_contains(
        &test_db,
        "/flag/edit/PHID-DREV-two/",
        &[
            "<title>Flag Differential Revision</title>",
            r#"<a href="/flag/" class="phui-crumb-view phui-crumb-has-icon"><span class="visual-only phui-icon-view phui-font-fa fa-flag""#,
            r#"<form method="POST" class="aphront-dialog-view " role="dialog" data-sigil="jx-dialog">"#,
            "<div class=\"aphront-dialog-body grouped\"><div class=\"phui-form-view\"><p>You can flag this Differential Revision if you want to remember to look at it later.</p><br /><div class=\"aphront-form-control grouped aphront-form-control-radio\"><label class=\"aphront-form-label\" for=\"UQ0_0\">Flag Color</label>",
            r#"<input id="UQ0_5" type="radio" name="color" value="4" checked="checked" /></td><th><label for="UQ0_5" class="phabricator-flag-radio phabricator-flag-color-4">Blue</label>"#,
            "<textarea name=\"note\" class=\"aphront-textarea-very-short\" id=\"UQ0_9\">\n</textarea>",
            r#"<button name="__submit__" type="submit" data-sigil="__default__" data-meta="0_0">Create Flag</button><a href="/D2" class="button button-grey" name="__cancel__" data-sigil="jx-workflow-button" data-meta="0_1">Cancel</a>"#,
        ],
    )
    .await;
    // The viewer's flag: its color and note, "Save".
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_flag`.flag (ownerPHID, type, objectPHID, reasonPHID, color, \
               note, dateCreated, dateModified) VALUES \
             ('{ALICE_PHID}', 'DREV', 'PHID-DREV-two', '{ALICE_PHID}', 6, 'Look <here>', 1, 1)"
        ))
        .await;
    let page = text(get(&test_db, "/flag/edit/PHID-DREV-two/", Some(ALICE)).await).await;
    assert!(!page.contains("You can flag this"), "{page}");
    assert!(
        page.contains(
            r#"<input id="UQ0_7" type="radio" name="color" value="6" checked="checked" />"#
        ),
        "{page}"
    );
    assert!(
        page.contains("id=\"UQ0_9\">\nLook &lt;here&gt;</textarea>"),
        "{page}"
    );
    assert!(page.contains(">Save</button>"), "{page}");
    let response = get(&test_db, "/flag/edit/PHID-DREV-two/?x=1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "query parameters");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn subscribers_of_a_transaction_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_transaction (id, phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, \
               oldValue, newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             (42, 'PHID-XACT-DREV-subs00001', '{BOB_PHID}', 'PHID-DREV-two', 'public', \
               '{BOB_PHID}', NULL, 0, 'core:subscribers', '[]', '[\"{ALICE_PHID}\"]', \
               '{{\"source\":\"web\"}}', '{{}}', 1000, 1000)"
        ))
        .await;
    // The title is HTML, which PHP renders as it is, even in `<title>`.
    let title = r#"All 1 subscribers added by <a href="/p/bob/" class="phui-handle phui-link-person">bob</a>"#;
    assert_page_contains(
        &test_db,
        "/subscriptions/transaction/add/PHID-XACT-DREV-subs00001/",
        &[
            &format!("<title>{title}</title>"),
            &format!("<span class=\"phui-crumb-name\"> {title}</span>"),
            &format!("<span class=\"phui-header-header\">{title}</span>"),
            r#"<a href="/p/alice/" class="phui-oi-link" title="alice (Alice Liddell)">alice (Alice Liddell)</a>"#,
            r#"<a href="/D2" class="button button-grey" name="__cancel__" data-sigil="jx-workflow-button" data-meta="0_0">Close</a>"#,
        ],
    )
    .await;
    // Nobody removed: an empty list.
    assert_page_contains(
        &test_db,
        "/subscriptions/transaction/rem/PHID-XACT-DREV-subs00001/",
        &["All 0 subscribers removed by", "No data."],
    )
    .await;
    test_db.drop_databases().await;
}

#[tokio::test]
async fn close_details_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_transaction (id, phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, \
               oldValue, newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             (43, 'PHID-XACT-DREV-close0001', '{BOB_PHID}', 'PHID-DREV-two', 'public', \
               '{BOB_PHID}', NULL, 0, 'differential.revision.close', 'false', 'true', \
               '{{\"source\":\"daemon\"}}', \
               '{{\"revisionMatchData\":{{\"usedURI\":false,\"foundURI\":null,\
                 \"matchHashType\":\"gtcm\",\"matchHashValue\":\"abc\"}}}}', 1000, 1000)"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/differential/revision/closedetails/PHID-XACT-DREV-close0001/",
        &[
            "<title>Commit Close Explanation</title>",
            r#"<a href="/differential/" class="phui-crumb-view phui-crumb-has-icon"><span class="visual-only phui-icon-view phui-font-fa fa-cog""#,
            r#"<form method="POST" class="aphront-dialog-view " role="dialog" data-sigil="jx-dialog">"#,
            "<p class=\"aphront-dialog-view-paragraph\">We didn&#039;t find a &quot;Differential Revision&quot; field in the commit message.\nThis commit and the active diff of <a href=\"/D2\">D2</a> had the same commit hash (abc) so we linked this commit to <a href=\"/D2\">D2</a>.</p>",
            r#"<a href="/D2" class="button button-grey" name="__cancel__" data-sigil="jx-workflow-button" data-meta="0_0">Cancel</a>"#,
        ],
    )
    .await;
    test_db.drop_databases().await;
}

#[tokio::test]
async fn handle_dialogs_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    assert_page_contains(
        &test_db,
        "/search/handle/PHID-DREV-two/",
        &[
            "<title>Handle: PHID-DREV-two</title>",
            r#"<a href="/search/" class="phui-crumb-view phui-crumb-has-icon"><span class="visual-only phui-icon-view phui-font-fa fa-search""#,
            r#"<form action="/search/handle/PHID-DREV-two/" method="POST" class="aphront-dialog-view  aphront-dialog-view-width-form" role="dialog" data-sigil="jx-dialog">"#,
            r#"<tr><td class="header">PHID</td><td class="wide">PHID-DREV-two</td></tr><tr class="alt"><td class="header">PHID Type</td><td class="wide">DREV</td></tr>"#,
            r#"<td class="header">Icon</td><td class="wide"><span class="visual-only phui-icon-view phui-font-fa fa-cog" data-meta="0_1" aria-hidden="true"></span></td>"#,
            r#"<td class="header">Tag</td><td class="wide"><a href="/D2" class="phui-tag-view phui-tag-type-shade phui-tag-blue phui-tag-shade phui-tag-icon-view "><span class="phui-tag-core "><span class="visual-only phui-icon-view phui-font-fa fa-cog" data-meta="0_2" aria-hidden="true"></span>D2: Bug 123 - Two</span></a></td>"#,
            r#"<td class="header">Link</td><td class="wide"><a href="/D2" class="phui-handle">D2: Bug 123 - Two</a></td>"#,
            r#"<a href="/D2" class="button button-grey" name="__cancel__" data-sigil="jx-workflow-button" data-meta="0_0">Done</a>"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/search/handle/PHID-USER-smtgbo5evsea6efnaz7m/",
        &[
            r#"<td class="header">Full Name</td><td class="wide">alice (Alice Liddell)</td>"#,
            r#"<span class="visual-only phui-icon-view phui-font-fa fa-user" data-meta="0_2" aria-hidden="true"></span>alice</span></a>"#,
            r#"<a href="/p/alice/" class="phui-handle phui-link-person">alice</a>"#,
        ],
    )
    .await;
    test_db.drop_databases().await;
}

#[tokio::test]
async fn the_stack_dialogs_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    // D2's parents: D3, which alice sees, and D4, which only bob sees.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, properties, activeDiffPHID) VALUES \
             (3, 'Parent', 'PHID-DREV-three', 'published', '', '', '{BOB_PHID}', 1, 1, '{{}}', \
               'k', 'users', 'users', '{{}}', 'PHID-DIFF-x'), \
             (4, 'Hidden', 'PHID-DREV-four', 'needs-review', '', '', '{BOB_PHID}', 1, 1, \
               '{{}}', 'k', '{BOB_PHID}', '{BOB_PHID}', '{{}}', 'PHID-DIFF-y'); \
             INSERT INTO `{{ns}}_differential`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-DREV-two', 5, 'PHID-DREV-three', 1, 0), \
             ('PHID-DREV-two', 5, 'PHID-DREV-four', 1, 1), \
             ('PHID-DREV-three', 6, 'PHID-DREV-two', 1, 0), \
             ('PHID-DREV-four', 6, 'PHID-DREV-two', 1, 0)"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/search/rel/revision.has-parent/PHID-DREV-two/",
        &[
            "<title>Edit Parent Revisions</title>",
            r#"<span class="phui-crumb-name"> Search</span>"#,
            r#"<div class="aphront-dialog-view phabricator-object-selector-dialog" role="dialog" data-sigil="jx-dialog"><div class="aphront-dialog-head">"#,
            r#"<form method="POST" id="UQ0_4"><input type="hidden" name="__csrf__""#,
            r#"<select id="UQ0_0"><option value="assigned">Assigned to Me</option><option value="created" selected="selected">Created By Me</option>"#,
            r#"<div class="phabricator-object-selector-header">Current Parent Revisions</div><div id="UQ0_3"></div>"#,
            r#"name="initialPHIDs" value="PHID-DREV-"#,
            "PHID-DREV-three",
            "PHID-DREV-four",
            r#"<button name="__submit__" type="submit" data-sigil="__default__" data-meta="0_0">Save Parent Revisions</button><a href="/D2" class="button button-grey" name="__cancel__" data-sigil="jx-workflow-button" data-meta="0_1">Cancel</a></form><div class="aphront-dialog-resize" data-sigil="jx-dialog-resize" data-meta="0_2"></div>"#,
            "{&quot;resizeX&quot;:true,&quot;resizeY&quot;:&quot;UQ0_2&quot;}",
            "&quot;name&quot;:&quot;Restricted Differential Revision&quot;,&quot;uri&quot;:null",
            "&quot;name&quot;:&quot;D3: Parent&quot;,&quot;uri&quot;:&quot;\\/D3&quot;",
        ],
    )
    .await;
    // No child: no handles, no initial PHIDs.
    let response = get(
        &test_db,
        "/search/rel/revision.has-child/PHID-DREV-two/",
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(
        page.contains("<title>Edit Child Revisions</title>"),
        "{page}"
    );
    assert!(page.contains(r#"name="phids" value="""#), "{page}");
    assert!(!page.contains("initialPHIDs"), "{page}");
    assert!(page.contains("&quot;handles&quot;:[]"), "{page}");
    let response = get(
        &test_db,
        "/search/rel/revision.has-child/PHID-DREV-two/?x=1",
        Some(ALICE),
    )
    .await;
    assert_eq!(fallback_reason(&response), "query parameters");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn user_revisions_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    // Bob's revisions: his profile's header and menu, "Revisions"
    // selected, the people queries in the application menu.
    assert_page_contains(
        &test_db,
        "/people/revisions/5/",
        &[
            "<title>\u{265f} Recent Revisions \u{b7} bob</title>",
            r#"<a href="/p/bob/" class="phui-crumb-view"><span class="phui-crumb-name"> bob</span> </a>"#,
            r#"<span class="phui-crumb-name"> Recent Revisions</span>"#,
            r#"phui-list-item-selected"><a href="/people/revisions/5/" class="phui-list-item-href" data-sigil="">"#,
            r#"<span class="phui-header-header">bob (Bob Builder)</span>"#,
            r#"<span class="phui-header-header">Recent Revisions</span>"#,
            r#"<span class="phui-oi-objname" data-sigil="ungrabbable">D2</span> <a href="/D2" class="phui-oi-link" title="Bug 123 - Two">Bug 123 - Two</a>"#,
            r#"<div class="phui-two-column-content phui-two-column-footer"><div class="phui-box phui-box-border phui-object-box mlt mll mlr phui-box-blue-property ">"#,
        ],
    )
    .await;
    // Alice's, with the viewer's edit link on her picture.
    assert_page_contains(
        &test_db,
        "/people/revisions/4/",
        &[
            r#"<a href="/people/picture/4/" class="phui-header-image-href">"#,
            r#"<span class="phui-oi-objname" data-sigil="ungrabbable">D1</span>"#,
        ],
    )
    .await;
    let response = get(&test_db, "/people/revisions/5/?x=1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "a query string");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn harbormaster_lists_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    insert_buildable(&test_db).await;
    // The buildables, with the navigation of their list controller.
    assert_page_contains(
        &test_db,
        "/harbormaster/",
        &[
            "<title>\u{267b} Query: All Buildables</title>",
            r#"<span class="phui-list-item-name">Browse Builds</span>"#,
            r#"<a href="/harbormaster/plan/" class="phui-list-item-href" data-sigil=""><span class="phui-list-item-name">Manage Build Plans</span>"#,
            r#"<input type="text" name="objectPHIDs" value="" id="UQ0_5" placeholder="rXabcdef, PHID-DIFF-1234, ..." />"#,
            r#"<span class="phui-oi-objname" data-sigil="ungrabbable">Buildable 1</span> <a href="/B1" class="phui-oi-link" title="D2: Bug 123 - Two">D2: Bug 123 - Two</a></div><div class="phui-oi-content"><ul class="phui-oi-attributes"><li class="phui-oi-attribute">Diff 20</li>"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/harbormaster/query/all/",
        &[r#"<span class="phui-crumb-name"> All Buildables</span>"#],
    )
    .await;
    // The builds of a status: its tokens, the matching builds.
    assert_page_contains(
        &test_db,
        "/harbormaster/build/query/completed/",
        &[
            "<title>\u{267b} Query: Completed</title>",
            r#"<a class="jx-tokenizer-token red "><span class="phui-icon-view phui-font-fa fa-times-circle"></span>Failed<input type="hidden" name="statuses[]" value="failed" />"#,
            "&quot;types&quot;:{&quot;passed&quot;:null,",
            r#"<span class="phui-oi-objname" data-sigil="ungrabbable">Build 1</span> <a href="/harbormaster/build/1/" class="phui-oi-link" title="Try &lt;b&gt;">Try &lt;b&gt;</a>"#,
            r#"<div class="phui-oi-byline"><a href="/p/bob/" class="phui-handle phui-link-person">bob</a></div>"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/harbormaster/build/",
        &[
            "<title>\u{267b} Query: My Builds</title>",
            "No builds found.",
        ],
    )
    .await;
    // The plans, by name, with the disabled "Create Build Plan" crumb.
    assert_page_contains(
        &test_db,
        "/harbormaster/plan/query/all/",
        &[
            r#"<a href="/harbormaster/plan/edit/nocreate/" class="phui-crumbs-action phui-crumbs-action-disabled" data-sigil="workflow">"#,
            r#"<a href="/harbormaster/plan/" class="phui-crumb-view"><span class="phui-crumb-name"> Build Plans</span>"#,
            r#"<span class="phui-oi-objname" data-sigil="ungrabbable">Plan 1</span>"#,
            "No Projects</span>",
            r#"<option value="name">Name</option>"#,
        ],
    )
    .await;
    // The advanced search is Rust's since `wip/search-tail-5`
    // (`advanced_searches_save_phps_empty_queries`).
    let response = get(&test_db, "/harbormaster/?after=1&x=2", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    // A key which is neither a builtin nor a saved query: PHP's 404.
    let response = get(&test_db, "/harbormaster/build/query/failed/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    test_db.drop_databases().await;
}

#[tokio::test]
#[expect(clippy::too_many_lines, reason = "one fixture, each dialog of it")]
async fn comment_dialogs_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    // A comment of bob's edited once, and an edit policy change to a
    // custom policy.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_transaction (id, phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, \
               oldValue, newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             (42, 'PHID-XACT-DREV-edited001', '{BOB_PHID}', 'PHID-DREV-two', 'public', \
               '{BOB_PHID}', 'PHID-XCMT-edited002', 2, 'core:comment', 'null', 'null', \
               '{{\"source\":\"web\"}}', '{{}}', 1100, 1200), \
             (43, 'PHID-XACT-DREV-policy001', '{BOB_PHID}', 'PHID-DREV-two', 'public', \
               '{BOB_PHID}', NULL, 0, 'core:edit-policy', '\"users\"', '\"PHID-PLCY-dialog\"', \
               '{{\"source\":\"web\"}}', '{{}}', 1300, 1300); \
             INSERT INTO `{{ns}}_differential`.differential_transaction_comment (phid, \
               transactionPHID, authorPHID, viewPolicy, editPolicy, commentVersion, content, \
               contentSource, isDeleted, dateCreated, dateModified, revisionPHID, changesetID, \
               isNewFile, lineNumber, lineLength, fixedState, hasReplies, replyToCommentPHID, \
               attributes) VALUES \
             ('PHID-XCMT-edited001', 'PHID-XACT-DREV-edited001', '{BOB_PHID}', 'public', \
               '{BOB_PHID}', 1, 'First <take>', '{{\"source\":\"web\"}}', 0, 1100, 1100, \
               'PHID-DREV-two', NULL, 0, 0, 0, NULL, 0, NULL, '{{}}'), \
             ('PHID-XCMT-edited002', 'PHID-XACT-DREV-edited001', '{BOB_PHID}', 'public', \
               '{BOB_PHID}', 2, 'Second **take**', '{{\"source\":\"conduit\"}}', 0, 1200, \
               1200, 'PHID-DREV-two', NULL, 0, 0, 0, NULL, 0, NULL, '{{}}'); \
             INSERT INTO `{{ns}}_policy`.policy (phid, rules, defaultAction, dateCreated, \
               dateModified) VALUES \
             ('PHID-PLCY-dialog', '[{{\"action\":\"allow\",\"rule\":\
               \"PhabricatorUsersPolicyRule\",\"value\":[\"{BOB_PHID}\"]}},{{\"action\":\
               \"deny\",\"rule\":\"PhabricatorDifferentialReviewersPolicyRule\",\
               \"value\":null}}]', 'deny', 1, 1)"
        ))
        .await;
    let crumbs = r#"<div class="phui-crumbs-view"><span href="" class="phui-crumb-view phui-crumb-has-icon"><span class="visual-only phui-icon-view phui-font-fa fa-puzzle-piece""#;
    assert_page_contains(
        &test_db,
        "/transactions/edit/PHID-XACT-DREV-edited001/",
        &[
            "<title>Edit Comment</title>",
            crumbs,
            r#"<form action="/transactions/edit/PHID-XACT-DREV-edited001/" method="POST" class="aphront-dialog-view " role="dialog" data-sigil="jx-dialog">"#,
            r#"<div class="phui-form-view phui-form-full-width"><div class="aphront-form-control grouped aphront-form-control-textarea aphront-form-control-nolabel">"#,
            "<textarea name=\"text\" class=\"remarkup-assist-textarea\" id=\"UQ0_0\">\nSecond **take**</textarea>",
            r#"data-meta="0_0">Save Changes</button><a href="/D2" class="button button-grey" name="__cancel__" data-sigil="jx-workflow-button" data-meta="0_1">Cancel</a>"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/transactions/remove/PHID-XACT-DREV-edited001/",
        &[
            "<title>Remove Comment</title>",
            "<p class=\"aphront-dialog-view-paragraph\">Removing a comment prevents anyone (including you) from reading it. Removing a comment also hides the comment&#039;s edit history and prevents it from being edited.</p>",
            r#"data-meta="0_0">Remove Comment</button>"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/transactions/raw/PHID-XACT-DREV-edited001/",
        &[
            "<title>Raw Comment</title>",
            r#"<form method="POST" class="aphront-dialog-view " role="dialog" data-sigil="jx-dialog">"#,
            r#"<input type="hidden" name="anchor" data-sigil="aphront-dialog-application-input" />"#,
            "<textarea readonly=\"readonly\" class=\"\" id=\"UQ0_0\">\nSecond **take**</textarea>",
        ],
    )
    .await;
    // Each version is an event, with its date and content source, without
    // the menu or "Edited".
    assert_page_contains(
        &test_db,
        "/transactions/history/PHID-XACT-DREV-edited001/",
        &[
            "<title>Comment History</title>",
            r#"<form method="POST" class="aphront-dialog-view  aphront-dialog-flush aphront-dialog-view-width-full" role="dialog" data-sigil="jx-dialog">"#,
            r#"<div class="aphront-dialog-body grouped"><div class="phui-timeline-view"><h3 class="aural-only">Event Timeline</h3>"#,
            "<p>First &lt;take&gt;</p>",
            "<p>Second <strong>take</strong></p>",
            r#"<a name="42" id="42" class="phabricator-anchor-view"></a>"#,
            "&quot;tip&quot;:&quot;Via Web&quot;",
            "&quot;tip&quot;:&quot;Via Conduit&quot;",
        ],
    )
    .await;
    let history = text(
        get(
            &test_db,
            "/transactions/history/PHID-XACT-DREV-edited001/",
            Some(ALICE),
        )
        .await,
    )
    .await;
    assert!(!history.contains("Edited"), "{history}");
    assert!(!history.contains("phui-timeline-menu"), "{history}");
    assert_page_contains(
        &test_db,
        "/transactions/new/PHID-XACT-DREV-policy001/",
        &[
            "<title>Custom Policy</title>",
            r#"<form action="/transactions/new/PHID-XACT-DREV-policy001/" method="POST" class="aphront-dialog-view  aphront-dialog-view-width-form" role="dialog" data-sigil="jx-dialog">"#,
            r#"<p class="policy-transaction-detail-intro">These rules are processed in order:</p><div class="policy-transaction-detail-row"><span class="visual-only phui-icon-view phui-font-fa fa-check-circle green phui-icon-has-text" data-meta="0_1" aria-hidden="true">Allow users</span><span class=""><a href="/p/bob/""#,
            r#"<div class="policy-transaction-detail-row"><span class="visual-only phui-icon-view phui-font-fa fa-minus-circle red phui-icon-has-text" data-meta="0_3" aria-hidden="true">Deny reviewers</span></div><p class="policy-transaction-detail-end">If no rules match, <b>deny</b> all other users.</p>"#,
            r#"<a href="/D2" class="button button-grey" name="__cancel__" data-sigil="jx-workflow-button" data-meta="0_0">Close</a>"#,
        ],
    )
    .await;
    // Parameters, and workflow requests without Ajax, are PHP's.
    for path in [
        "/transactions/raw/PHID-XACT-DREV-edited001/?anchor=42",
        "/transactions/history/PHID-XACT-DREV-edited001/?__wflow__=1",
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST, "{path}");
    }
    // The dialogs' Ajax requests: the dialog alone.
    let response = get(
        &test_db,
        "/transactions/history/PHID-XACT-DREV-edited001/?__ajax__=1&__metablock__=1",
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    assert!(
        body.starts_with("for (;;);{\"error\":null,\"payload\":{\"dialog\":"),
        "{body}"
    );
    assert!(body.contains("Comment History"), "{body}");
    // An emptied comment (`isDeleted` 1) keeps its history, whose last
    // version reads "This comment has been deleted."; a removed one (2)
    // is `Aphront400Response`.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_transaction_comment (phid, \
               transactionPHID, authorPHID, viewPolicy, editPolicy, commentVersion, content, \
               contentSource, isDeleted, dateCreated, dateModified, revisionPHID, changesetID, \
               isNewFile, lineNumber, lineLength, fixedState, hasReplies, replyToCommentPHID, \
               attributes) VALUES \
             ('PHID-XCMT-edited003', 'PHID-XACT-DREV-edited001', '{BOB_PHID}', 'public', \
               '{BOB_PHID}', 3, '', '{{\"source\":\"web\"}}', 1, 1250, 1250, \
               'PHID-DREV-two', NULL, 0, 0, 0, NULL, 0, NULL, '{{}}'); \
             UPDATE `{{ns}}_differential`.differential_transaction SET \
               commentPHID = 'PHID-XCMT-edited003', commentVersion = 3 \
               WHERE phid = 'PHID-XACT-DREV-edited001'"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/transactions/history/PHID-XACT-DREV-edited001/",
        &[
            "<p>Second <strong>take</strong></p>",
            r#"<span class="comment-deleted" data-sigil="transaction-comment" data-meta="0_"#,
            ">This comment has been deleted.</span>",
        ],
    )
    .await;
    // Its raw text, edit and remove dialogs show it empty; it has nothing
    // to quote (`hasComment()`).
    assert_page_contains(
        &test_db,
        "/transactions/raw/PHID-XACT-DREV-edited001/",
        &["<textarea readonly=\"readonly\" class=\"\" id=\"UQ0_0\">\n</textarea>"],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/transactions/edit/PHID-XACT-DREV-edited001/",
        &["<textarea name=\"text\" class=\"remarkup-assist-textarea\" id=\"UQ0_0\">\n</textarea>"],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/transactions/remove/PHID-XACT-DREV-edited001/",
        &["<title>Remove Comment</title>"],
    )
    .await;
    let response = get(
        &test_db,
        "/transactions/quote/PHID-XACT-DREV-edited001/?__ajax__=1",
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_transaction_comment SET isDeleted = 2 \
             WHERE phid = 'PHID-XCMT-edited003'",
        )
        .await;
    // A removed comment: `Aphront400Response` for every dialog, as pages
    // and as the timelines' requests (the edit and remove dialogs' are
    // posts, `comment_edit.rs`'s tests).
    for page in ["history", "raw", "edit", "remove", "quote"] {
        let ajax = !matches!(page, "edit" | "remove");
        for query in ["", "?__ajax__=1&__metablock__=1"]
            .into_iter()
            .take(1 + usize::from(ajax))
        {
            let path = format!("/transactions/{page}/PHID-XACT-DREV-edited001/{query}");
            let response = get(&test_db, &path, Some(ALICE)).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
            assert!(text(response).await.contains("400 Bad Request"), "{path}");
        }
    }
    test_db.drop_databases().await;
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "each of the author's pages, then the changesets of a diff without a revision"
)]
async fn the_authors_pages_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    // A diff of D1 with two files, and one of alice's without a revision.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_diff (id, phid, revisionID, \
               authorPHID, lintStatus, unitStatus, lineCount, dateCreated, dateModified, \
               viewPolicy) VALUES \
             (30, 'PHID-DIFF-thirty', 1, '{ALICE_PHID}', 0, 0, 3, 1, 1, 'users'), \
             (31, 'PHID-DIFF-thirtyone', NULL, '{ALICE_PHID}', 0, 0, 3, 1, 1, '{ALICE_PHID}'); \
             INSERT INTO `{{ns}}_differential`.differential_changeset (id, phid, diffID, oldFile, \
               filename, awayPaths, changeType, fileType, metadata, oldProperties, newProperties, \
               addLines, delLines, dateCreated, dateModified) VALUES \
             (301, 'PHID-DCHG-thirtyone', 30, 'src/a.c', 'src/a.c', '[]', 2, 1, '{{}}', '[]', \
               '[]', 1, 1, 1, 1), \
             (302, 'PHID-DCHG-thirtytwo', 30, NULL, 'src/<b>.h', '[]', 1, 1, '{{}}', '[]', '[]', \
               1, 0, 1, 1)"
        ))
        .await;
    let crumbs = r#"<div class="phui-crumbs-view phui-crumbs-border"><a href="/differential/" class="phui-crumb-view phui-crumb-has-icon">"#;
    assert_page_contains(
        &test_db,
        "/differential/diff/create/",
        &[
            "<title>\u{2699} Create Diff</title>",
            crumbs,
            r#"<div class="phui-info-view-body">Please use moz-phab, arc, or another Phabricator client to submit patches if you want them to be landable using <a href="" target="_blank">Lando</a>.</div>"#,
            r#"<form class="" method="POST" enctype="multipart/form-data">"#,
            "<textarea name=\"diff\" class=\"aphront-textarea-very-tall\" id=\"UQ0_0\">\n</textarea>",
            r#"<div class="aphront-form-control grouped aphront-form-file-text"><label class="aphront-form-label" for="UQ0_1">Raw Diff From File</label><div class="aphront-form-input"><input type="file" name="diff-file" /></div></div>"#,
            r#"<input name="differential:repository" class="jx-tokenizer-input""#,
            r#"<input type="hidden" id="UQ0_5" name="viewPolicy" value="PHID-USER-smtgbo5evsea6efnaz7m" />"#,
            "&quot;editURI&quot;:&quot;\\/policy\\/edit\\/type\\/DIFF\\/&quot;",
            r#"<button type="submit" name="__submit__">Create Diff</button>"#,
            "<tt>hg diff --git</tt>",
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/differential/revision/update/1/",
        &[
            "<title>\u{2699} Update Diff</title>",
            r#"<a href="/D1" class="phui-crumb-view"><span class="phui-crumb-name"> D1</span> </a>"#,
            r#"<label class="aphront-form-label" for="UQ0_0">Updating Revision</label><div class="aphront-form-input"><a href="/D1" class="phui-handle">D1: One &lt;b&gt;</a></div>"#,
            r#"<button type="submit" name="__submit__">Continue</button>"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/differential/diff/30/changesets/",
        &[
            "<title>\u{2699} Query: All Changesets</title>",
            r#"<a href="/D1" class="phui-crumb-view"><span class="phui-crumb-name"> D1</span> </a>"#,
            r#"<a href="/differential/diff/30/" class="phui-crumb-view"><span class="phui-crumb-name"> Diff 30</span> </a>"#,
            r#"<div class="phui-box phui-box-border phui-object-box mlt mll mlr phui-object-box-collapsed application-search-results">"#,
            r#"href="/differential/query/advanced/?query=all""#,
            r#"<form class="" action="/differential/diff/30/changesets/" method="POST">"#,
            r#"<option selected="selected" value="oldest">Creation (Oldest First)</option>"#,
            r#"<a href="/differential/diff/30/changesets/query/all/" class="phui-list-item-href" data-sigil=""><span class="phui-list-item-name">All Changesets</span></a>"#,
            r#"<td>Modified</td><td class="pri wide"><a href="/differential/changeset/?ref=301">src/a.c</a></td>"#,
            r#"<tr class="alt"><td><span class="visual-only phui-icon-view phui-font-fa fa-plus create-color""#,
            r#"<a href="/differential/changeset/?ref=302">src/&lt;b&gt;.h</a>"#,
        ],
    )
    .await;
    // The changesets' advanced search, which saves the empty query, and
    // their saved queries (`wip/differential-tail-9`).
    assert_page_contains(
        &test_db,
        "/differential/diff/30/changesets/query/advanced/",
        &[
            "<title>\u{2699} Query: Advanced Search</title>",
            r#"<a href="/differential/diff/30/" class="phui-crumb-view"><span class="phui-crumb-name"> Diff 30</span> </a>"#,
            r#"<form class="" action="/differential/diff/30/changesets/query/advanced/" method="POST">"#,
            r#"<select name="order" id="UQ0_0"><option value="newest">Creation (Newest First)</option><option value="oldest">Creation (Oldest First)</option></select>"#,
            r"\u003ca href=\&quot;\/differential\/query\/active\/\&quot; class=\&quot;phabricator-action-view-item\&quot;\u003eActive Revisions",
        ],
    )
    .await;
    let saved = rows(
        &test_db,
        "SELECT CAST(parameters AS CHAR) AS line FROM `{ns}_search`.search_savedquery \
         WHERE engineClassName = 'DifferentialChangesetSearchEngine'",
    )
    .await;
    assert_eq!(
        saved,
        [r#"{"diffPHIDs":[],"ids":[],"phids":[],"order":null}"#]
    );
    assert_page_contains(
        &test_db,
        "/differential/diff/30/changesets/query/edit/",
        &[
            "<title>\u{2699} Saved Queries</title>",
            r#"<span class="phui-crumb-name"> Diff 30</span>"#,
            r#"<span class="phui-header-header">Global Saved Queries</span>"#,
            r#"<a href="/search/default/all/DifferentialChangesetSearchEngine/""#,
        ],
    )
    .await;
    // A builtin query's "Edit Query": its page, the form hidden, no
    // results (`wip/differential-tail-9`); disabled, PHP's.
    assert_page_contains(
        &test_db,
        "/differential/query/advanced/?query=active",
        &[
            "<title>\u{2699} Query: Active Revisions</title>",
            r#"<span class="phui-crumb-name"> Active Revisions</span>"#,
            r#"<span class="phui-header-header">Active Revisions</span>"#,
            r#"href="/differential/query/advanced/?query=active" role="button" id="UQ0_0" data-sigil="reveal-content""#,
            r#"<div class="phui-object-box-hidden-content" id="UQ0_2" style="display: none;"><form class="" action="/differential/query/advanced/" method="POST">"#,
        ],
    )
    .await;
    let page = text(
        get(
            &test_db,
            "/differential/query/advanced/?query=active",
            Some(ALICE),
        )
        .await,
    )
    .await;
    assert!(
        !page.contains("class=\"phui-oi-list-view phui-oi-list-flush \""),
        "{page}"
    );
    test_db
        .execute(
            "INSERT INTO `{ns}_search`.search_namedquery (userPHID, engineClassName, queryName, \
               queryKey, dateCreated, dateModified, isBuiltin, isDisabled, sequence) VALUES \
             ('scope.global', 'DifferentialRevisionSearchEngine', 'Active', 'active', 1, 1, 1, \
               1, 0)",
        )
        .await;
    let response = get(
        &test_db,
        "/differential/query/advanced/?query=active",
        Some(ALICE),
    )
    .await;
    assert_eq!(
        fallback_reason(&response),
        "the advanced search of a disabled builtin query"
    );
    assert_page_contains(
        &test_db,
        "/differential/revision/attach/31/to/1/",
        &[
            "<span class=\"phui-header-header\">Update Revision D1: One &lt;b&gt;</span>",
            r#"<form class="" action="/differential/revision/attach/31/to/1/" method="POST">"#,
            r#"<div class="aphront-form-control grouped aphront-form-control-handles aphront-form-control-nolabel"><div class="aphront-form-input"><input type="hidden" name="update[]" value="PHID-DIFF-thirtyone" /></div></div><div class="aphront-form-instructions"><div class="phabricator-remarkup"><p>Describe the updates you have made to the diff.</p></div></div>"#,
            r#"<textarea name="update.comment" class="remarkup-assist-textarea""#,
            r#"<button type="submit" name="__submit__">Save Changes</button></div></div><div class="aphront-form-control grouped aphront-form-control-divider aphront-form-control-nolabel"><div class="aphront-form-input"><hr /></div></div>"#,
        ],
    )
    .await;
    // PHP fails on the crumbs of a diff without a revision, then again
    // drawing the exception: the bare page of both, byte for byte as PHP
    // drew it on a parity copy (`wip/differential-tail-7`), for the
    // builtin query too; parameters are PHP's.
    for path in [
        "/differential/diff/31/changesets/",
        "/differential/diff/31/changesets/query/all/",
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(
            response.status(),
            StatusCode::INTERNAL_SERVER_ERROR,
            "{path}: {:?}",
            response.headers().get(FALLBACK_HEADER)
        );
        let page = String::from_utf8(
            body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert_eq!(
            page,
            include_str!("data/diff-changesets-without-revision.html"),
            "{path}"
        );
    }
    let response = get(
        &test_db,
        "/differential/diff/31/changesets/?order=newest",
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    // Bob's diff without a revision, which alice can't see: PHP's policy
    // page, not the exception; a diff which doesn't exist: PHP's 404.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_diff (id, phid, revisionID, \
               authorPHID, lintStatus, unitStatus, lineCount, dateCreated, dateModified, \
               viewPolicy) VALUES \
             (32, 'PHID-DIFF-thirtytwo', NULL, '{BOB_PHID}', 0, 0, 3, 1, 1, '{BOB_PHID}')"
        ))
        .await;
    for path in [
        "/differential/diff/32/changesets/",
        "/differential/diff/32/changesets/query/all/",
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let page = text(response).await;
        assert!(
            page.contains("<title>You Shall Not Pass: Restricted Differential Diff</title>")
                && page.contains("You do not have permission to view this object."),
            "{path}: {page}"
        );
        assert!(
            !page.contains("PhabricatorDataNotAttachedException"),
            "{path}"
        );
    }
    for path in [
        "/differential/diff/999/changesets/",
        "/differential/diff/999/changesets/query/all/",
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
    // The saved queries of a diff of a revision alice can't see: PHP's
    // policy page, nothing saved, the revision unnamed.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, properties, activeDiffPHID) VALUES \
             (33, 'Bobs secret', 'PHID-DREV-thirtythree', 'needs-review', '', '', \
               '{BOB_PHID}', 1, 1, '{{}}', 'k', '{BOB_PHID}', '{BOB_PHID}', '{{}}', \
               'PHID-DIFF-thirtythree'); \
             INSERT INTO `{{ns}}_differential`.differential_diff (id, phid, revisionID, \
               authorPHID, lintStatus, unitStatus, lineCount, dateCreated, dateModified, \
               viewPolicy) VALUES \
             (33, 'PHID-DIFF-thirtythree', 33, '{BOB_PHID}', 0, 0, 3, 1, 1, 'users')"
        ))
        .await;
    let saved_before = rows(
        &test_db,
        "SELECT CAST(COUNT(*) AS CHAR) AS line FROM `{ns}_search`.search_savedquery",
    )
    .await;
    for path in [
        "/differential/diff/33/changesets/query/advanced/",
        "/differential/diff/33/changesets/query/edit/",
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        let status = response.status();
        let page = text(response).await;
        assert!(
            (status == StatusCode::OK
                && page.contains("You do not have permission to view this object."))
                || status == StatusCode::NOT_FOUND,
            "{path}: {status} {page}"
        );
        assert!(!page.contains("D33"), "{path}: {page}");
        assert!(!page.contains("Bobs secret"), "{path}: {page}");
    }
    assert_eq!(
        rows(
            &test_db,
            "SELECT CAST(COUNT(*) AS CHAR) AS line FROM `{ns}_search`.search_savedquery",
        )
        .await,
        saved_before
    );
    let response = get(&test_db, "/differential/diff/create/?x=1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "query parameters");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn policy_explanations_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    let crumbs = r#"<div class="phui-crumbs-view"><span href="" class="phui-crumb-view phui-crumb-has-icon"><span class="visual-only phui-icon-view phui-font-fa fa-puzzle-piece" data-meta="0_2" aria-hidden="true"></span><span class="phui-crumb-name"> Policy</span> </span>"#;
    assert_page_contains(
        &test_db,
        "/policy/explain/PHID-APPS-PhabricatorDifferentialApplication/view/",
        &[
            "<title>Policy Details: Differential</title>",
            crumbs,
            r#"<form method="POST" class="aphront-dialog-view aphront-access-dialog aphront-policy-explain-dialog" role="dialog" data-sigil="jx-dialog">"#,
            r#"<div class="aphront-dialog-body grouped"><div class="phui-policy-section-view "><div class="phui-policy-section-view-header"><span class="visual-only phui-icon-view phui-font-fa fa-cog bluegrey" data-meta="0_1" aria-hidden="true"></span><span class="phui-policy-section-view-header-text">Object Policy</span></div><div class="phui-policy-section-view-body"><p><strong>Can View:</strong> All Users</p>"#,
            r#"<ul class="remarkup-list"><li class="remarkup-list-item">Logged in users can take this action.</li></ul></div></div></div>"#,
            r#"<a href="/differential/" class="button button-grey" name="__cancel__" data-sigil="jx-workflow-button" data-meta="0_0">Done</a>"#,
        ],
    )
    .await;
    // D1 (no repository): the owner's rule, and the repository's for
    // viewing.
    assert_page_contains(
        &test_db,
        "/policy/explain/PHID-DREV-one/view/",
        &[
            "<title>Policy Details: D1</title>",
            r#"<span class="phui-policy-section-view-header-text">Special Rules</span></div><div class="phui-policy-section-view-body"><p>This object has special rules which override normal object policy rules:</p><ul class="remarkup-list"><li class="remarkup-list-item">The owner of a revision can always view and edit it.</li><li class="remarkup-list-item">If a revision belongs to a repository, other users must be able to view the repository in order to view the revision.</li></ul>"#,
            "<p><strong>Can View:</strong> All Users</p>",
            r#"<a href="/D1" class="button button-grey" name="__cancel__" data-sigil="jx-workflow-button" data-meta="0_0">Done</a>"#,
        ],
    )
    .await;
    let edit = text(get(&test_db, "/policy/explain/PHID-DREV-one/edit/", Some(ALICE)).await).await;
    assert!(
        edit.contains("<strong>Can Edit:</strong> All Users"),
        "{edit}"
    );
    assert!(!edit.contains("If a revision belongs"), "{edit}");
    // The modern style has no page for a revision's policies.
    let response = get(
        &test_db,
        "/policy/explain/PHID-DREV-one/view/",
        Some(ALICE_MODERN),
    )
    .await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    test_db.drop_databases().await;
}

#[tokio::test]
async fn the_clear_notifications_dialog_renders_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    let crumbs = r#"<div class="phui-crumbs-view"><a href="/notification/" class="phui-crumb-view phui-crumb-has-icon"><span class="visual-only phui-icon-view phui-font-fa fa-bell" data-meta="0_1" aria-hidden="true"></span><span class="phui-crumb-name"> Notifications</span> </a>"#;
    assert_page_contains(
        &test_db,
        "/notification/clear/",
        &[
            "<title>No notifications to mark as read.</title>",
            crumbs,
            r#"<form method="POST" class="aphront-dialog-view " role="dialog" data-sigil="jx-dialog">"#,
            r#"<div class="aphront-dialog-body grouped">You have no unread notifications.</div><div class="aphront-dialog-tail grouped"><a href="/notification/" class="button button-grey" name="__cancel__" data-sigil="jx-workflow-button" data-meta="0_0">Cancel</a></div>"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/notification/clear/?chronoKey=42",
        &[
            "<title>Really mark all notifications as read?</title>",
            r#"<input type="hidden" name="chronoKey" value="42" data-sigil="aphront-dialog-application-input" />"#,
            r#"<div class="aphront-dialog-body grouped">You can&#039;t ignore your problems forever, you know.</div>"#,
            r#"data-meta="0_0">Mark All Read</button>"#,
        ],
    )
    .await;
    let response = get(&test_db, "/notification/clear/?x=1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "query parameters");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn help_pages_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    assert_page_contains(
        &test_db,
        "/help/documentation/PhabricatorDifferentialApplication/",
        &[
            "<title>Differential Help</title>",
            r#"<span href="" class="phui-crumb-view phui-crumb-has-icon"><span class="visual-only phui-icon-view phui-font-fa fa-puzzle-piece""#,
            r#"<span class="phui-crumb-name"> Differential Help</span>"#,
            // The divider, an empty item, then the articles.
            r#"<ul class="phui-oi-list-view "><li class="phui-oi phui-oi-no-bar phui-oi-enabled phui-oi-standard" data-sigil=""><div class="phui-oi-frame"><div class="phui-oi-frame-content"><div class="phui-oi-content-box"><div class="phui-oi-table"><div class="phui-oi-table-row"><div class="phui-oi-col1"><div class="phui-oi-name"><div class="phui-oi-link"></div></div>"#,
            r#"<a href="https://secure.phabricator.com/diviner/find/?name=Differential%20User%20Guide&amp;type=article&amp;jump=1" class="phui-oi-link" title="Differential User Guide">Differential User Guide</a>"#,
            r#"name="search:application" value="PhabricatorHelpApplication""#,
        ],
    )
    .await;
    test_db.drop_databases().await;
}

#[tokio::test]
async fn read_only_explanations_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    assert_page_contains(
        &test_db,
        "/readonly/config/",
        &[
            "<title>Administrative Read-Only Mode</title>",
            r#"<span class="phui-crumb-name"> System</span>"#,
            r#"<form action="/readonly/config/" method="POST" class="aphront-dialog-view  aphront-dialog-view-width-form" role="dialog" data-sigil="jx-dialog">"#,
            "yelling &quot;Hey! Why is Phabricator in read-only mode??!&quot; using",
            r#"enabled in the configuration option "<tt>cluster.read-only</tt>".</p>"#,
            r#"<a href="/" class="button button-grey" name="__cancel__" data-sigil="jx-workflow-button" data-meta="0_0">Wait Patiently</a>"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/readonly/masterless/",
        &[r#"no database has a "<tt>master</tt>" role in the configuration option "<tt>cluster.databases</tt>".</p>"#],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/readonly/severed/",
        &[
            "This request was served from a replica database.",
            ">Panic!</a>",
        ],
    )
    .await;
    test_db.drop_databases().await;
}

/// Alice's dashboards (one archived), panels (one only bob sees, one
/// archived) and a portal.
async fn insert_dashboards(test_db: &TestDatabase) {
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_dashboard`.dashboard (id, phid, name, layoutConfig, viewPolicy, \
               editPolicy, dateCreated, dateModified, status, authorPHID, icon) VALUES \
             (1, 'PHID-DSHB-team', 'Team <b>', '{{}}', 'users', 'users', 1, {modified}, \
               'active', '{ALICE_PHID}', 'fa-dashboard'), \
             (2, 'PHID-DSHB-old', 'Old', '{{}}', 'users', 'users', 1, {modified}, 'archived', \
               '{ALICE_PHID}', 'fa-archive'); \
             INSERT INTO `{{ns}}_dashboard`.dashboard_panel (id, phid, name, panelType, \
               viewPolicy, editPolicy, isArchived, properties, dateCreated, dateModified, \
               authorPHID) VALUES \
             (1, 'PHID-DSHP-text', 'Notes', 'text', 'users', 'users', 0, \
               '{{\"text\":\"Hello\"}}', 1, 1, '{ALICE_PHID}'), \
             (2, 'PHID-DSHP-query', 'Revisions', 'query', 'users', 'users', 0, \
               '{{\"class\":\"DifferentialRevisionSearchEngine\",\"key\":\"all\"}}', 1, 1, \
               '{ALICE_PHID}'), \
             (3, 'PHID-DSHP-bobs', 'Bobs', 'text', '{BOB_PHID}', 'users', 0, '{{}}', 1, 1, \
               '{BOB_PHID}'), \
             (4, 'PHID-DSHP-old', 'Gone', 'text', 'users', 'users', 1, '{{}}', 1, 1, \
               '{ALICE_PHID}'); \
             INSERT INTO `{{ns}}_dashboard`.dashboard_portal (id, phid, name, status, \
               viewPolicy, editPolicy, properties, dateCreated, dateModified) VALUES \
             (1, 'PHID-PRTL-team', 'Team Portal', 'active', 'users', 'users', '{{}}', 1, 1)",
            modified = NOW - 3_600,
        ))
        .await;
}

/// The lists of dashboards, panels and portals, and the console.
#[tokio::test]
async fn dashboard_lists_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_dashboards(&test_db).await;
    for path in ["/dashboard/", "/dashboard/query/authored/"] {
        assert_page_contains(
            &test_db,
            path,
            &[
                "<title>Query: Authored</title>",
                r#"<a href="/dashboard/edit/form/default/" class="phui-crumbs-action" data-sigil="">"#,
                concat!(
                    r#"<li class="phui-oi phui-oi-with-icons phui-oi-with-attrs phui-oi-no-bar phui-oi-disabled phui-oi-with-image-icon phui-oi-standard" data-sigil="">"#,
                    r#"<div class="phui-oi-frame"><div class="phui-oi-frame-content"><a href="/dashboard/view/2/"><div class="phui-oi-image-icon">"#,
                    r#"<span class="visual-only phui-icon-view phui-font-fa fa-archive phui-icon-square bg-grey" data-meta="0_"#,
                ),
                r#"<span class="phui-oi-objname" data-sigil="ungrabbable">Dashboard 1</span> <a href="/dashboard/view/1/" class="phui-oi-link" title="Team &lt;b&gt;">Team &lt;b&gt;</a>"#,
                r#"<span class="phui-tag-core ">No Tags</span>"#,
                r#"<span class="screen-only">Tue, Nov 14, 9:13 PM</span><span class="print-only" aria-hidden="true">2023-11-14 21:13:20 (UTC+0)</span>"#,
                r#"<div class="phui-oi-byline">Author: <a href="/p/alice/" class="phui-handle phui-link-person">alice</a></div>"#,
                r#"<a href="/dashboard/query/open/" class="phui-list-item-href" data-sigil=""><span class="phui-list-item-name">Active Dashboards</span></a>"#,
            ],
        )
        .await;
    }
    let page = text(get(&test_db, "/dashboard/query/open/", Some(ALICE)).await).await;
    assert!(
        page.contains("Dashboard 1") && !page.contains("Dashboard 2"),
        "{page}"
    );
    assert!(!page.contains("Use Results"), "{page}");

    assert_page_contains(
        &test_db,
        "/dashboard/panel/query/all/",
        &[
            "<title>Query: All Panels</title>",
            r#"<a href="/dashboard/panel/" class="phui-crumb-view"><span class="phui-crumb-name"> Panels</span> </a>"#,
            r#"<span class="phui-crumbs-action-name">Create Panel</span>"#,
            r#"<ul class="phui-oi-attributes"><li class="phui-oi-attribute">Query Panel</li><li class="phui-oi-attribute"><span class="phui-oi-attribute-spacer">·</span>DifferentialRevisionSearchEngine</li></ul>"#,
            r#"<span class="phui-oi-objname" data-sigil="ungrabbable">W1</span> <a href="/W1" class="phui-oi-link" title="Notes">Notes</a>"#,
            r#"<option selected="selected" value="">(All Panels)</option>"#,
        ],
    )
    .await;
    let page = text(get(&test_db, "/dashboard/panel/query/all/", Some(ALICE)).await).await;
    assert!(
        page.contains("phui-oi-disabled") && !page.contains("Bobs"),
        "{page}"
    );
    let page = text(get(&test_db, "/dashboard/panel/query/active/", Some(ALICE)).await).await;
    assert!(!page.contains("Gone"), "{page}");

    assert_page_contains(
        &test_db,
        "/portal/",
        &[
            "<title>Query: All Portals</title>",
            r#"<a href="/portal/" class="phui-crumb-view phui-crumb-has-icon"><span class="visual-only phui-icon-view phui-font-fa fa-compass""#,
            r#"<a href="/portal/edit/form/default/" class="phui-crumbs-action" data-sigil="">"#,
            r#"href="/dashboard/query/advanced/?query=all""#,
            r#"<span class="phui-oi-objname" data-sigil="ungrabbable">Portal 1</span> <a href="/portal/view/1/" class="phui-oi-link" title="Team Portal">Team Portal</a>"#,
            "Add to Dashboard",
        ],
    )
    .await;

    assert_page_contains(
        &test_db,
        "/dashboard/console/",
        &[
            "<title>Dashboard Console</title>",
            r#"<div class="phui-launcher-view "><div class="phui-box phui-box-border phui-object-box mlt mll mlr phui-box-white-config ">"#,
            r#"<ul class="phui-oi-list-view phui-oi-list-big ">"#,
            r#"<li class="phui-oi phui-oi-with-attrs phui-oi-no-bar phui-oi-enabled phui-oi-with-image-icon phui-oi-linked-container phui-oi-standard" data-sigil="linked-container">"#,
            r#"<a href="/dashboard/panel/" class="phui-oi-link" title="Panels">Panels</a>"#,
        ],
    )
    .await;

    // Query strings and saved queries go to PHP.
    for (path, reason) in [
        ("/dashboard/panel/?status=active", "a search query"),
        ("/portal/query/nope/", "a saved search query"),
        ("/dashboard/console/?x=1", "a query string"),
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    test_db.drop_databases().await;
}

/// `wip/dashboards-tail-3`: a dashboard's tags (the list's slim tags, four
/// then "…" with the others' names as its tooltip; the curtain's Tags; a
/// project the viewer can't see as "Restricted Project"), the timeline's
/// tag changes, and the advanced search of builtin queries.
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn dashboards_with_tags_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_dashboards(&test_db).await;
    test_db
        .execute(
            "INSERT INTO `{ns}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
               hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
               projectPathKey, properties, subtype, primarySlug) VALUES \
             (1, 'Frontend', 'PHID-PROJ-front', 'x', 1, 1, '0', 'users', 'users', 'users', \
               'project', 'blue', 'k', 0, 0, 0, 'a', 0, 'k001', '{}', 'default', 'frontend'), \
             (2, 'Hidden', 'PHID-PROJ-hidden', 'x', 1, 1, '0', 'no-one', 'users', 'users', \
               'tag', 'red', 'k', 0, 0, 0, 'b', 0, 'k002', '{}', 'default', 'hidden'), \
             (3, 'Backend', 'PHID-PROJ-back', 'x', 1, 1, '0', 'users', 'users', 'users', \
               'tag', 'red', 'k', 0, 0, 0, 'c', 0, 'k003', '{}', 'default', 'backend'), \
             (4, 'Docs', 'PHID-PROJ-docs', 'x', 1, 1, '0', 'users', 'users', 'users', \
               'tag', 'green', 'k', 0, 0, 0, 'd', 0, 'k004', '{}', 'default', 'docs'), \
             (5, 'Infra', 'PHID-PROJ-infra', 'x', 1, 1, '0', 'users', 'users', 'users', \
               'tag', 'orange', 'k', 0, 0, 0, 'e', 0, 'k005', '{}', 'default', 'infra'); \
             INSERT INTO `{ns}_dashboard`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-DSHB-team', 41, 'PHID-PROJ-front', 1, 0), \
             ('PHID-DSHB-team', 41, 'PHID-PROJ-hidden', 2, 0), \
             ('PHID-DSHB-team', 41, 'PHID-PROJ-back', 3, 0), \
             ('PHID-DSHB-team', 41, 'PHID-PROJ-docs', 4, 0), \
             ('PHID-DSHB-team', 41, 'PHID-PROJ-infra', 5, 0); \
             INSERT INTO `{ns}_dashboard`.dashboard_transaction (phid, authorPHID, objectPHID, \
               viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, oldValue, \
               newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             ('PHID-XACT-DSHB-1', 'PHID-USER-smtgbo5evsea6efnaz7m', 'PHID-DSHB-team', 'users', \
               'users', NULL, 0, 'core:edge', '[]', '[\"PHID-PROJ-front\"]', '{\"source\":\"web\"}', \
               '{\"edge:type\":41}', 10, 10), \
             ('PHID-XACT-DSHB-2', 'PHID-USER-smtgbo5evsea6efnaz7m', 'PHID-DSHB-team', 'users', \
               'users', NULL, 0, 'core:edge', \
               '[\"PHID-PROJ-docs\",\"PHID-PROJ-hidden\"]', '[]', '{\"source\":\"web\"}', \
               '{\"edge:type\":41}', 20, 20)",
        )
        .await;
    // The list: the first four tags (newest first), then "…" (the
    // tooltip behavior first, every tag named in its tooltip), a
    // restricted project in grey with the lock.
    let page = text(get(&test_db, "/dashboard/query/all/", Some(ALICE)).await).await;
    for expected in [
        r#"<ul class="phabricator-handle-tag-list "><li class="phabricator-handle-tag-list-item"><a href="/tag/infra/" class="phui-tag-view phui-tag-type-shade phui-tag-orange phui-tag-slim phui-tag-shade phui-tag-icon-view ">"#,
        r#"<span class="phui-tag-view phui-tag-type-shade phui-tag-disabled phui-tag-slim phui-tag-shade phui-tag-icon-view "><span class="phui-tag-core "><span class="visual-only phui-icon-view phui-font-fa fa-lock""#,
        "Restricted Project</span>",
        r#"<span class="phui-tag-view phui-tag-type-shade phui-tag-placeholder phui-tag-slim phui-tag-shade " data-meta="0_13" data-sigil="has-tooltip"><span class="phui-tag-core ">…</span></span>"#,
        "Frontend",
    ] {
        assert!(page.contains(expected), "{expected}: {page}");
    }
    assert!(!page.contains("Hidden"), "{page}");
    assert!(!page.contains("/tag/frontend/"), "{page}");
    assert!(
        page.contains("&quot;phabricator-tooltips&quot;:[]"),
        "{page}"
    );

    // The page: the curtain's Tags (with hovercards) and the timeline's
    // tag changes.
    let page = text(get(&test_db, "/dashboard/view/1/", Some(ALICE)).await).await;
    for expected in [
        r#"<div class="phui-curtain-panel-header">Tags</div>"#,
        r#"<a href="/tag/frontend/" class="phui-tag-view phui-tag-type-shade phui-tag-blue phui-tag-shade phui-tag-icon-view " data-sigil="hovercard""#,
        "Restricted Project",
        " added a project: ",
        r#"class="phui-handle" data-sigil="hovercard""#,
        " removed projects: ",
    ] {
        assert!(page.contains(expected), "{expected}: {page}");
    }
    assert!(!page.contains("Hidden"), "{page}");
    // A change adding and removing tags at once (`wip/dashboards-tail-4`):
    // PHP's edit string, the added projects then the removed ones.
    test_db
        .execute(
            "UPDATE `{ns}_dashboard`.dashboard_transaction SET oldValue = '[\"PHID-PROJ-docs\"]' \
             WHERE phid = 'PHID-XACT-DSHB-1'",
        )
        .await;
    let page = ok_text(get(&test_db, "/dashboard/view/1/", Some(ALICE)).await).await;
    let edited = page
        .find(" edited projects, added ")
        .expect("the edit string");
    let rest = &page[edited..];
    let (front, removed, docs) = (
        rest.find("/tag/frontend/").expect("the added project"),
        rest.find("; removed ").expect("the removed projects"),
        rest.find("/tag/docs/").expect("the removed project"),
    );
    assert!(front < removed && removed < docs, "{rest}");
    assert!(!page.contains(" added a project: "), "{page}");
    // A change which neither adds nor removes is PHP's.
    test_db
        .execute(
            "UPDATE `{ns}_dashboard`.dashboard_transaction SET oldValue = newValue \
             WHERE phid = 'PHID-XACT-DSHB-1'",
        )
        .await;
    let response = get(&test_db, "/dashboard/view/1/", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "a dashboard transaction not ported"
    );

    // The advanced search of builtin queries.
    for (path, expected) in [
        (
            "/dashboard/query/advanced/?query=authored",
            r#"<input type="hidden" name="authorPHIDs[]" value="PHID-USER-smtgbo5evsea6efnaz7m" />"#,
        ),
        (
            "/dashboard/panel/query/advanced/?query=all",
            "<title>Query: All Panels</title>",
        ),
        (
            "/portal/query/advanced/?query=all",
            "<title>Query: All Portals</title>",
        ),
    ] {
        let page = text(get(&test_db, path, Some(ALICE)).await).await;
        assert!(page.contains(expected), "{path}: {page}");
    }
    test_db.drop_databases().await;
}

/// `wip/dashboards-tail-4`: dashboards and panels shared with a project
/// the viewer is a member of (the header names the project with its icon,
/// the timeline links it with "(Project)"), administrators' dashboards, and
/// a project policy the viewer can't see, which goes to PHP.
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn dashboards_shared_with_a_project_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_dashboards(&test_db).await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
               hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
               projectPathKey, properties, subtype, primarySlug) VALUES \
             (1, 'Frontend', 'PHID-PROJ-front', 'x', 1, 1, '0', 'users', 'users', 'users', \
               'project', 'blue', 'k', 0, 0, 0, 'a', 0, 'k001', '{{}}', 'default', 'frontend'); \
             INSERT INTO `{{ns}}_project`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-PROJ-front', 60, '{ALICE_PHID}', 1, 0); \
             UPDATE `{{ns}}_dashboard`.dashboard SET viewPolicy = 'PHID-PROJ-front' WHERE id = 1; \
             UPDATE `{{ns}}_dashboard`.dashboard_panel SET viewPolicy = 'PHID-PROJ-front' \
               WHERE id = 1; \
             INSERT INTO `{{ns}}_dashboard`.dashboard_transaction (phid, authorPHID, objectPHID, \
               viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, oldValue, \
               newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             ('PHID-XACT-DSHB-1', '{ALICE_PHID}', 'PHID-DSHB-team', 'users', 'users', NULL, 0, \
               'core:view-policy', '\"users\"', '\"PHID-PROJ-front\"', '{{\"source\":\"web\"}}', \
               '{{}}', 10, 10)"
        ))
        .await;
    let page = ok_text(get(&test_db, "/dashboard/view/1/", Some(ALICE)).await).await;
    for expected in [
        "fa-briefcase bluegrey",
        r#"<a class="policy-link" href="/policy/explain/PHID-DSHB-team/view/" data-sigil="workflow">Frontend</a>"#,
        r#" changed the visibility from &quot;All Users&quot; to &quot;<a href="/tag/frontend/">Frontend</a> (Project)&quot;."#,
    ] {
        assert!(
            page.contains(expected) || page.contains(&expected.replace("&quot;", "\"")),
            "{expected}: {page}"
        );
    }
    let page = ok_text(get(&test_db, "/W1", Some(ALICE)).await).await;
    assert!(
        page.contains(r#"data-sigil="workflow">Frontend</a>"#),
        "{page}"
    );

    // The first edit form post of a dashboard without a stored layout
    // mode writes one from `null`: PHP renders the empty value.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_dashboard`.dashboard_transaction (phid, authorPHID, objectPHID, \
               viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, oldValue, \
               newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             ('PHID-XACT-DSHB-3', '{ALICE_PHID}', 'PHID-DSHB-team', 'users', 'users', NULL, 0, \
               'dashboard:layoutmode', 'null', '\"layout-mode-full\"', \
               '{{\"source\":\"web\"}}', '{{}}', 11, 11)"
        ))
        .await;
    let page = ok_text(get(&test_db, "/dashboard/view/1/", Some(ALICE)).await).await;
    assert!(
        page.contains(
            " changed the layout mode for this dashboard from \
             <span class=\"phui-timeline-value\"></span> to \
             <span class=\"phui-timeline-value\">layout-mode-full</span>."
        ),
        "{page}"
    );

    // Administrators' dashboards: others get the policy exception, whose
    // crumbs have the profile controller's border (the panels' don't);
    // administrators see "Administrators" with its eye.
    test_db
        .execute(
            "UPDATE `{ns}_dashboard`.dashboard SET viewPolicy = 'admin' WHERE id = 2; \
             UPDATE `{ns}_dashboard`.dashboard_panel SET viewPolicy = 'admin' WHERE id = 2",
        )
        .await;
    let page = text(get(&test_db, "/dashboard/view/2/", Some(ALICE)).await).await;
    assert!(
        page.contains(r#"<div class="phui-crumbs-view phui-crumbs-border"><a href="/dashboard/""#),
        "{page}"
    );
    assert!(
        page.contains("You Shall Not Pass: Restricted Dashboard"),
        "{page}"
    );
    let page = text(get(&test_db, "/W2", Some(ALICE)).await).await;
    assert!(
        page.contains(r#"<div class="phui-crumbs-view"><a href="/dashboard/""#),
        "{page}"
    );
    test_db
        .execute("UPDATE `{ns}_user`.user SET isAdmin = 1 WHERE userName = 'alice'")
        .await;
    record_setup_issues(&test_db, "[]", NOW - 10).await;
    let page = ok_text(get(&test_db, "/dashboard/view/2/", Some(ALICE)).await).await;
    assert!(page.contains("fa-eye bluegrey"), "{page}");
    assert!(
        page.contains(r#"data-sigil="workflow">Administrators</a>"#),
        "{page}"
    );

    // A project the viewer can't see, named by an older policy
    // transaction (members see their projects whatever their policy):
    // PHP's restricted handle, "Restricted Project (Project)", no link.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
               hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
               projectPathKey, properties, subtype, primarySlug) VALUES \
             (2, 'Hidden', 'PHID-PROJ-hidden', 'x', 1, 1, '0', 'no-one', 'users', 'users', \
               'project', 'red', 'k', 0, 0, 0, 'b', 0, 'k002', '{{}}', 'default', 'hidden'); \
             INSERT INTO `{{ns}}_dashboard`.dashboard_transaction (phid, authorPHID, objectPHID, \
               viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, oldValue, \
               newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             ('PHID-XACT-DSHB-2', '{ALICE_PHID}', 'PHID-DSHB-old', 'users', 'users', NULL, 0, \
               'core:view-policy', '\"PHID-PROJ-hidden\"', '\"admin\"', \
               '{{\"source\":\"web\"}}', '{{}}', 10, 10)"
        ))
        .await;
    let page = ok_text(get(&test_db, "/dashboard/view/2/", Some(ALICE)).await).await;
    assert!(
        page.contains(
            " changed the visibility from &quot;Restricted Project (Project)&quot; to \
             &quot;Administrators&quot;."
        ) || page.contains(
            " changed the visibility from \"Restricted Project (Project)\" to \
             \"Administrators\"."
        ),
        "{page}"
    );
    // A project which doesn't exist stays PHP's.
    test_db
        .execute("DELETE FROM `{ns}_project`.project WHERE id = 2")
        .await;
    let response = get(&test_db, "/dashboard/view/2/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "policies of other objects");
    test_db.drop_databases().await;
}

/// `wip/dashboards-tail-3`: a portal's "Manage Portal" page (its header,
/// the curtain's "Edit Portal" and Tags, the portal's timeline), and what
/// visitors of a public install get on a portal's menu forms: the 404 of
/// "Configure Menu" and of portals no one has, PHP 8's exception of the
/// undefined `$custom_phid` under the portal's crumbs, and the login page
/// of the "No Create Permission" dialogs.
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the page, then the visitors' answers"
)]
async fn manage_portal_and_portal_menus_for_visitors() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_dashboards(&test_db).await;
    test_db
        .execute(
            "INSERT INTO `{ns}_dashboard`.dashboard_portaltransaction (phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, \
               transactionType, oldValue, newValue, contentSource, metadata, dateCreated, \
               dateModified) VALUES \
             ('PHID-XACT-PRTL-1', 'PHID-USER-smtgbo5evsea6efnaz7m', 'PHID-PRTL-team', \
               'users', 'users', NULL, 0, 'core:create', 'null', 'null', '{\"source\":\"web\"}', '{}', 10, \
               10); \
             INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1); \
             INSERT INTO `{ns}_search`.search_profilepanelconfiguration (id, phid, \
               profilePHID, menuItemKey, builtinKey, menuItemOrder, visibility, \
               menuItemProperties, dateCreated, dateModified, customPHID) VALUES \
             (5, 'PHID-PANL-5', 'PHID-PRTL-team', 'menu.link', NULL, 1, 'visible', \
               '{\"name\":\"Docs\",\"uri\":\"/w/\"}', 1, 1, NULL)",
        )
        .await;
    let response = get(&test_db, "/portal/view/1/view/manage/", Some(ALICE)).await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    for expected in [
        r#"<span class="phui-header-header">Manage Portal</span>"#,
        r#"<a href="/portal/edit/1/" class="phabricator-action-view-item">"#,
        "Edit Portal</a>",
        r#"<div class="phui-curtain-panel-header">Tags</div><div class="phui-curtain-panel-body"><em>None</em></div>"#,
        " created this portal.",
    ] {
        assert!(page.contains(expected), "{expected}: {page}");
    }
    assert!(!page.contains("/flag/edit/"), "{page}");
    // A viewer who can't edit the portal: "Edit Portal" disabled, as a
    // workflow (`setDisabled(!$can_edit)->setWorkflow(!$can_edit)`).
    test_db
        .execute("UPDATE `{ns}_dashboard`.dashboard_portal SET editPolicy = 'admin'")
        .await;
    let page = ok_text(get(&test_db, "/portal/view/1/view/manage/", Some(ALICE)).await).await;
    assert!(
        page.contains(
            r#"class="phabricator-action-view phabricator-action-view-disabled phabricator-action-view-href action-has-icon" style=""><a href="/portal/edit/1/" class="phabricator-action-view-item" data-sigil="workflow">"#
        ),
        "{page}"
    );

    // A portal visitors can't see: its policy exception (the login page),
    // not the menu forms' answers, and not its name.
    for path in ["/portal/view/1/configure/", "/portal/view/1/edit/5/"] {
        let response = get_logged_out(&test_db, path, None).await;
        let status = response.status();
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        let page = text(response).await;
        assert_ne!(
            status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{path}: {reason:?}"
        );
        assert_ne!(status, StatusCode::NOT_FOUND, "{path}: {reason:?}");
        assert!(!page.contains("Team Portal"), "{path}: {page}");
        assert!(!page.contains("$custom_phid"), "{path}: {page}");
        assert!(
            status == StatusCode::MISDIRECTED_REQUEST || page.contains("<title>Login</title>"),
            "{path}: {status} {reason:?} {page}"
        );
    }

    test_db
        .execute("UPDATE `{ns}_dashboard`.dashboard_portal SET viewPolicy = 'public'")
        .await;
    for path in [
        "/portal/view/1/configure/",
        "/portal/view/1/configure/global/",
        "/portal/view/1/edit/0/",
        "/portal/view/99/configure/",
        "/portal/view/99/edit/5/",
    ] {
        let response = get_logged_out(&test_db, path, None).await;
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "{path}: {reason:?}"
        );
        let page = text(response).await;
        assert!(
            page.contains("phabricator-core-login-button"),
            "{path}: {page}"
        );
    }
    for path in ["/portal/view/1/edit/5/", "/portal/view/1/edit/99/"] {
        let response = get_logged_out(&test_db, path, None).await;
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        assert_eq!(
            response.status(),
            StatusCode::INTERNAL_SERVER_ERROR,
            "{path}: {reason:?}"
        );
        let page = text(response).await;
        for expected in [
            r#"<div class="exception-message">Undefined variable $custom_phid</div>"#,
            r#"<a href="/portal/" class="phui-crumb-view phui-crumb-has-icon">"#,
            r#"<a href="/portal/view/1/" class="phui-crumb-view">"#,
        ] {
            assert!(page.contains(expected), "{path}: {expected}: {page}");
        }
    }
    // The "No Create Permission" dialogs: users' are PHP's (visitors get
    // the login page, with the other forms for users only).
    for path in ["/dashboard/edit/nocreate/", "/portal/edit/nocreate/"] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(fallback_reason(&response), "the no-create dialog", "{path}");
    }
    test_db.drop_databases().await;
}

/// The edit forms of dashboards, panels and portals: PHP's pages, and the
/// form again with PHP's validation errors (nothing written).
#[tokio::test]
#[expect(clippy::too_many_lines, reason = "the forms, then their errors")]
async fn dashboard_forms_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_dashboards(&test_db).await;
    assert_page_contains(
        &test_db,
        "/dashboard/edit/1/",
        &[
            "Edit Dashboard: Team &lt;b&gt;</title>",
            r#"<a href="/dashboard/view/1/" class="phui-crumb-view"><span class="phui-crumb-name"> Edit Dashboard</span> </a>"#,
            r#"<span class="phui-header-header">Edit Dashboard: Team &lt;b&gt;</span></div><div class="phui-header-col3"></div>"#,
            r#"<form class="" action="/dashboard/edit/1/" method="POST">"#,
            r#"<input type="hidden" name="editEngine" value="true" />"#,
            r#"<input type="text" name="name" value="Team &lt;b&gt;""#,
            r#"<input type="hidden" name="icon" value="fa-dashboard""#,
            r#"<option value="layout-mode-full">One Column: 100%</option>"#,
            r#"name="policy.edit" value="users" />"#,
            r#"<input name="projectPHIDs" class="jx-tokenizer-input""#,
            r#"<button type="submit" name="__submit__">Save Changes</button>"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/dashboard/panel/edit/1/",
        &[
            "Edit Panel: Notes</title>",
            r#"<a href="/W1" class="phui-crumb-view"><span class="phui-crumb-name"> Edit Panel</span> </a>"#,
            "\nHello</textarea>",
            r#"name="text_metadata" value="{}" />"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/dashboard/panel/edit/?panelType=text",
        &[
            "Edit Panel</title>",
            r#"<input type="hidden" name="editEngine" value="true" /><input type="hidden" name="panelType" value="text" /><div"#,
            r#"<button type="submit" name="__submit__">Create Panel</button>"#,
            r"\/policy\/edit\/type\/DSHP\/",
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/portal/edit/1/",
        &[
            "Edit Portal: Team Portal</title>",
            r#"<a href="/portal/" class="phui-crumb-view phui-crumb-has-icon">"#,
            r#"<a href="/portal/view/1/view/manage/" class="phui-crumb-view"><span class="phui-crumb-name"> Edit Portal</span> </a>"#,
        ],
    )
    .await;
    let response = get(&test_db, "/dashboard/edit/1/?x=1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "edit forms with parameters");

    // A rename to nothing: the form again, the posted values kept, the
    // error above the form and "Invalid" on the name.
    let token = alice_csrf_token(&test_db).await;
    let fields = [
        ("__csrf__", token.as_str()),
        ("__form__", "1"),
        ("editEngine", "true"),
        ("name", ""),
        ("icon", "fa-book"),
        ("layout", "layout-mode-half-and-half"),
        ("policy.view", "users"),
        ("policy.edit", "users"),
    ];
    let response = post(&test_db, "/dashboard/edit/1/", &fields, None).await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    for expected in [
        r#"<div class="phui-info-view-body">Dashboards must have a name.</div></div><form class="" action="/dashboard/edit/1/" method="POST">"#,
        r#">Name<span class="aphront-form-error">Invalid</span></label><span class="aphront-form-error">Invalid</span>"#,
        r#"<input type="hidden" name="icon" value="fa-book""#,
        r"</span> Knowledge</span>",
        r#"<option selected="selected" value="layout-mode-half-and-half">"#,
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }
    let panel = [
        ("__csrf__", token.as_str()),
        ("__form__", "1"),
        ("editEngine", "true"),
        ("panelType", "text"),
        ("name", ""),
        ("text", "Some <i>text</i>"),
        ("text_metadata", "{}"),
        ("policy.view", "users"),
        ("policy.edit", ALICE_PHID),
    ];
    let response = post(&test_db, "/dashboard/panel/edit/", &panel, None).await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    for expected in [
        r#"<div class="phui-info-view-body">Panels must have a title.</div>"#,
        r#"<input type="hidden" name="panelType" value="text" />"#,
        "\nSome &lt;i&gt;text&lt;/i&gt;</textarea>",
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }
    // Files attached to the text: PHP's form.
    let attached = [("text_metadata", r#"{"attachedFilePHIDs":["PHID-FILE-x"]}"#)];
    let with_files: Vec<(&str, &str)> = panel
        .iter()
        .filter(|(key, _)| *key != "text_metadata")
        .chain(attached.iter())
        .copied()
        .collect();
    let response = post(&test_db, "/dashboard/panel/edit/", &with_files, None).await;
    assert_eq!(fallback_reason(&response), "remarkup metadata");
    let names = rows(
        &test_db,
        "SELECT CONCAT((SELECT GROUP_CONCAT(name ORDER BY id) FROM `{ns}_dashboard`.dashboard), \
           ' / ', (SELECT COUNT(*) FROM `{ns}_dashboard`.dashboard_panel)) AS line",
    )
    .await;
    assert_eq!(names, ["Team <b>,Old / 4"]);
    test_db.drop_databases().await;
}

/// The panel type chooser: PHP's dialog as a page, each type linking to
/// the request's URI with its `panelType`.
#[tokio::test]
async fn panel_type_chooser_renders_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_dashboards(&test_db).await;
    assert_page_contains(
        &test_db,
        "/dashboard/panel/edit/?contextPHID=PHID-DSHB-team&panelType=nope",
        &[
            "<title>Choose Panel Type</title>",
            r#"href="/dashboard/panel/edit/?contextPHID=PHID-DSHB-team&amp;panelType=query""#,
            "Use tabs to switch between several other panels.",
            r#"href="/dashboard/view/1/""#,
        ],
    )
    .await;
    test_db.drop_databases().await;
}

/// The forms of query panels: the engines of "Search For", the named
/// queries of the query field's behavior, made before the form renders.
#[tokio::test]
async fn query_panel_forms_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_dashboards(&test_db).await;
    test_db
        .execute(
            "INSERT INTO `{ns}_search`.search_namedquery (userPHID, engineClassName, \
               queryName, queryKey, dateCreated, dateModified, isBuiltin, isDisabled, sequence) \
             VALUES ('scope.global', 'HeraldRuleSearchEngine', 'Zebra Rules', 'zebra0000000', \
               1, 1, 0, 0, 0), \
             ('scope.global', 'HeraldRuleSearchEngine', 'x', 'authored', 1, 1, 1, 1, 0)",
        )
        .await;
    assert_page_contains(
        &test_db,
        "/dashboard/panel/edit/?panelType=query",
        &[
            "<title>Edit Panel</title>",
            r#"<label class="aphront-form-label" for="UQ0_0">Search For</label><div class="aphront-form-input"><select name="class" id="UQ0_0"><option value="PhabricatorPeopleLogSearchEngine">Account Activity</option>"#,
            r#"<select name="key" id="UQ0_1"><option selected="selected" value="">(None)</option></select>"#,
            r#"<input type="text" name="limit" id="UQ0_3" />"#,
            r"&quot;HeraldRuleSearchEngine&quot;:[{&quot;key&quot;:&quot;active&quot;,&quot;name&quot;:&quot;Active&quot;},{&quot;key&quot;:&quot;all&quot;,&quot;name&quot;:&quot;All&quot;},{&quot;key&quot;:&quot;zebra0000000&quot;,&quot;name&quot;:&quot;Zebra Rules&quot;}]",
            r#"<button type="submit" name="__submit__">Create Panel</button>"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/dashboard/panel/edit/2/",
        &[
            "<title>Edit Panel: Revisions</title>",
            r#"<option selected="selected" value="DifferentialRevisionSearchEngine">Differential Revisions</option>"#,
            r#"<select name="key" id="UQ0_1"><option selected="selected" value="all">(None)</option></select>"#,
        ],
    )
    .await;
    test_db.drop_databases().await;
}

/// The menu item forms of a portal, and the errors PHP shows on them.
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "each form of one fixture, and its errors"
)]
async fn menu_item_forms_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_dashboards(&test_db).await;
    assert_page_contains(
        &test_db,
        "/portal/view/1/new/global/link/",
        &[
            "<title>Edit Menu Item</title>",
            r#"<a href="/portal/view/1/" class="phui-crumb-view"><span class="phui-crumb-name"> Team Portal</span> </a>"#,
            r#"<span class="phui-crumb-name"> Edit Menu Item</span> </span></div>"#,
            r#"<form class="" action="/portal/view/1/new/global/link/" method="POST">"#,
            r#">Name<span class="aphront-form-error aphront-form-required">Required</span></label>"#,
            r#"<input type="hidden" name="icon" value="link""#,
            r#"<button type="submit" name="__submit__">Create Menu Item</button>"#,
            r#"href="/portal/view/1/configure/global/" role="button">"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/portal/view/1/new/global/divider/",
        &[r#"<div class="aphront-form-instructions"><div class="phabricator-remarkup"><p>This is a visual divider"#],
    )
    .await;
    // Dashboards are chosen with a tokenizer of one token.
    assert_page_contains(
        &test_db,
        "/portal/view/1/new/global/dashboard/",
        &[
            r#">Dashboard<span class="aphront-form-error aphront-form-required">Required</span></label>"#,
            r"&quot;src&quot;:&quot;\/typeahead\/class\/PhabricatorDashboardDatasource\/&quot;,&quot;value&quot;:[],&quot;icons&quot;:[],&quot;types&quot;:[],&quot;colors&quot;:[],&quot;availabilityColors&quot;:[],&quot;limit&quot;:1,&quot;username&quot;:&quot;alice&quot;,&quot;placeholder&quot;:&quot;Type a dashboard name...&quot;,&quot;browseURI&quot;:&quot;\/typeahead\/browse\/PhabricatorDashboardDatasource\/&quot;,&quot;disabled&quot;:null",
            r#"<input name="dashboardPHID" class="jx-tokenizer-input""#,
        ],
    )
    .await;

    // A link without a name, to a URI PHP doesn't take: both errors, the
    // posted values, no "Required" on the other fields.
    let token = alice_csrf_token(&test_db).await;
    let fields = [
        ("__csrf__", token.as_str()),
        ("__form__", "1"),
        ("editEngine", "true"),
        ("name", ""),
        ("uri", "javascript:x"),
        ("tooltip", "<b>"),
        ("icon", "feed"),
    ];
    let response = post(&test_db, "/portal/view/1/new/global/link/", &fields, None).await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    for expected in [
        "<li>You must choose a link name.</li>",
        "<li>URI &quot;javascript:x&quot; is not a valid link URI.",
        r#">Name<span class="aphront-form-error">Required</span></label>"#,
        r#">URI<span class="aphront-form-error">Invalid</span></label>"#,
        r#"<input type="text" name="tooltip" value="&lt;b&gt;""#,
        r"</span> Feed</span>",
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }
    let items = rows(
        &test_db,
        "SELECT CONCAT(COUNT(*)) AS line FROM `{ns}_search`.search_profilepanelconfiguration",
    )
    .await;
    assert_eq!(items, ["0"]);

    // A dashboard item without a dashboard, then with one which doesn't
    // exist: PHP's errors, the posted tokens and initial value.
    let fields = [
        ("__csrf__", token.as_str()),
        ("__form__", "1"),
        ("editEngine", "true"),
        ("name", "Mine"),
    ];
    let response = post(
        &test_db,
        "/portal/view/1/new/global/dashboard/",
        &fields,
        None,
    )
    .await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    for expected in [
        r#"<div class="phui-info-view-body">You must choose a dashboard.</div>"#,
        r#">Dashboard<span class="aphront-form-error">Required</span></label>"#,
        r#"<input type="text" name="name" value="Mine""#,
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }
    let fields = [
        ("__csrf__", token.as_str()),
        ("__form__", "1"),
        ("editEngine", "true"),
        ("dashboardPHID[]", "PHID-DSHB-nope"),
        ("dashboardPHID.initial[]", "PHID-DSHB-team"),
        ("name", ""),
    ];
    let response = post(
        &test_db,
        "/portal/view/1/new/global/dashboard/",
        &fields,
        None,
    )
    .await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    for expected in [
        "<div class=\"phui-info-view-body\">Dashboard &quot;PHID-DSHB-nope&quot; is not a valid \
         dashboard which you have permission to see.</div>",
        r#">Dashboard<span class="aphront-form-error">Invalid</span></label>"#,
        r"&quot;value&quot;:{&quot;PHID-DSHB-nope&quot;:&quot;Unknown Object (Dashboard)&quot;},&quot;icons&quot;:{&quot;PHID-DSHB-nope&quot;:&quot;fa-dashboard&quot;}",
        r#"<input type="hidden" name="dashboardPHID.initial[]" value="PHID-DSHB-team" />"#,
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }
    // A stored dashboard item shows its dashboard's token.
    test_db
        .execute(
            "INSERT INTO `{ns}_search`.search_profilepanelconfiguration (id, phid, profilePHID, \
               menuItemKey, builtinKey, menuItemOrder, visibility, menuItemProperties, \
               customPHID, dateCreated, dateModified) VALUES (5, 'PHID-PANL-dash', \
               'PHID-PRTL-team', 'dashboard', NULL, NULL, 'visible', \
               '{\"dashboardPHID\":\"PHID-DSHB-team\",\"name\":\"\"}', NULL, 1, 1)",
        )
        .await;
    assert_page_contains(
        &test_db,
        "/portal/view/1/edit/5/",
        &[
            r"&quot;icons&quot;:{&quot;PHID-DSHB-team&quot;:&quot;fa-dashboard&quot;},&quot;types&quot;:{&quot;PHID-DSHB-team&quot;:&quot;object&quot;},&quot;colors&quot;:{&quot;PHID-DSHB-team&quot;:&quot;blue&quot;}",
            r#"<a class="jx-tokenizer-token blue "><span class="phui-icon-view phui-font-fa fa-dashboard"></span>Team &lt;b&gt;<input type="hidden" name="dashboardPHID[]" value="PHID-DSHB-team" />"#,
            r#"<input type="hidden" name="dashboardPHID.initial[]" value="PHID-DSHB-team" />"#,
        ],
    )
    .await;
    test_db.drop_databases().await;
}

/// Dashboards in arrange mode, panels and the panel rendering engine's
/// pages, and what they leave to PHP.
#[tokio::test]
#[expect(clippy::too_many_lines, reason = "one fixture, each page of it")]
async fn dashboard_pages_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_dashboards(&test_db).await;
    test_db
        .execute(
            "UPDATE `{ns}_dashboard`.dashboard SET layoutConfig = \
               '{\"layoutMode\":\"layout-mode-half-and-half\",\"panels\":[\
               {\"panelKey\":\"k1\",\"panelPHID\":\"PHID-DSHP-text\",\"columnKey\":\"left\"},\
               {\"panelKey\":\"k3\",\"panelPHID\":\"PHID-DSHP-bobs\",\"columnKey\":\"right\"},\
               {\"panelKey\":\"k5\",\"panelPHID\":\"PHID-DSHP-tabs\",\"columnKey\":\"left\"}]}' \
             WHERE id = 1; \
             INSERT INTO `{ns}_dashboard`.dashboard_panel (id, phid, name, panelType, \
               viewPolicy, editPolicy, isArchived, properties, dateCreated, dateModified, \
               authorPHID) VALUES \
             (5, 'PHID-DSHP-tabs', 'Tabs', 'tabs', 'users', 'users', 0, \
               '{\"config\":[{\"name\":null,\"panelID\":1},{\"name\":\"All\",\"panelID\":2}]}', \
               1, 1, 'PHID-USER-alice')",
        )
        .await;
    assert_page_contains(
        &test_db,
        "/W1",
        &[
            "<title>W1 Notes</title>",
            r#"<span class="phui-crumb-view phabricator-last-crumb"><span class="phui-crumb-name"> W1</span> </span>"#,
            r#"<div class="phui-box phui-box-border phui-object-box mlt mll mlr dashboard-box" id="UQ0_1" data-meta="0_0" data-sigil="dashboard-panel">"#,
            r#"<div class="phui-property-list-section"><div class="phui-property-list-text-content"><div class="phabricator-remarkup"><p>Hello</p></div></div></div>"#,
            r#"<td colspan="1">This panel is not used on any dashboard or inside any other panel container.</td>"#,
            r#"<a href="/flag/edit/PHID-DSHP-text/" class="phabricator-action-view-item" data-sigil="workflow">"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/dashboard/view/1/",
        &[
            "<title>Team &lt;b&gt;</title>",
            r#"<div class="aphront-multi-column-view" id="UQ0_1" data-sigil="aphront-multi-column-view"><div class="aphront-multi-column-outer aphront-multi-column-fluid"><div class="aphront-multi-column-inner grouped aphront-multi-column-2-up">"#,
            r#"<span class="phui-header-header">W1 Notes</span>"#,
            r#"<div class="phui-button-text">Manage Panel</div><span class="caret"></span></a>"#,
            r#"<span class="phui-header-header">Restricted Panel</span>"#,
            r#"<span class="visual-only phui-icon-view phui-font-fa fa-warning red msr""#,
            r#"<span class="phui-list-item-name">Add Tab...</span>"#,
            r#"<div class="phui-property-list-text-content">Loading...</div>"#,
            r#"<span class="drag-ghost dashboard-panel-placeholder" data-sigil="workflow">This column does not have any panels yet.</span>"#,
            r#"href="/dashboard/adjust/add/?contextPHID=PHID-DSHB-team&amp;columnKey=right""#,
            r#"<td colspan="4">This dashboard has not been added to any menus.</td>"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/dashboard/panel/render/5/",
        &[
            "<title>Panel \u{b7} Tabs</title>",
            r#"<span class="phui-crumb-name"> Standalone View</span>"#,
            r#"<div data-sigil="dashboard-tab-panel-container" data-meta="0_2"><ul class="phui-list-view phui-list-navbar phui-list-navbar-horizontal ">"#,
        ],
    )
    .await;
    // The modern style: the standalone page of a panel the viewer sees,
    // the policy exception of one they don't, and the Ajax answer, the
    // same in both styles.
    let response = get(&test_db, "/dashboard/panel/render/1/", Some(ALICE_MODERN)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(
        page.contains("<title>Panel \u{b7} Notes \u{b7} Phabricator</title>"),
        "{page}"
    );
    assert!(
        page.contains("<li class=\"tag\">Standalone View</li>"),
        "{page}"
    );
    assert!(page.contains("<a href=\"/W1\">W1</a>"), "{page}");
    assert!(page.contains("Hello"), "{page}");
    assert!(!page.contains("phui-crumb"), "{page}");
    let response = get(&test_db, "/dashboard/panel/render/3/", Some(ALICE_MODERN)).await;
    assert_ne!(response.status(), StatusCode::OK);
    assert_ne!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    assert!(!text(response).await.contains("Bobs"));
    let ajax = "/dashboard/panel/render/1/?__ajax__=1&parentPanelPHIDs=&headerMode=normal";
    let phabricator = text(get(&test_db, ajax, Some(ALICE)).await).await;
    assert!(phabricator.starts_with("for (;;);"), "{phabricator}");
    assert!(phabricator.contains("panelMarkup"), "{phabricator}");
    let modern = text(get(&test_db, ajax, Some(ALICE_MODERN)).await).await;
    assert_eq!(modern, phabricator);
    // The dialogs choosing a panel: for a column of the dashboard, and
    // for a tab of the tab panel.
    assert_page_contains(
        &test_db,
        "/dashboard/adjust/add/?contextPHID=PHID-DSHB-team&columnKey=right",
        &[
            "<title>Add Panel</title>",
            r#"<input type="hidden" name="panelKey" data-sigil="aphront-dialog-application-input" />"#,
            r#"<div class="aphront-form-instructions"><div class="phabricator-remarkup"><p>Choose a panel to add to this dashboard:</p></div></div>"#,
            r#"<label class="aphront-form-label" for="UQ0_0">Panel<span class="aphront-form-error aphront-form-required">Required</span></label><span class="aphront-form-error aphront-form-required">Required</span>"#,
            r#"<input name="panelPHIDs" class="jx-tokenizer-input""#,
            "&quot;limit&quot;:1",
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/dashboard/panel/tabs/5/add/?after=0",
        &[
            "<title>Choose Dashboard Panel</title>",
            r#"<input type="hidden" name="after" value="0" data-sigil="aphront-dialog-application-input" />"#,
            r#"<label class="aphront-form-label" for="UQ0_0">Panel</label><div class="aphront-form-input">"#,
            r#"<input name="panelPHID" class="jx-tokenizer-input""#,
        ],
    )
    .await;
    // A portal's dashboard item, its default page.
    test_db
        .execute(
            "INSERT INTO `{ns}_search`.search_profilepanelconfiguration (id, phid, profilePHID, \
               menuItemKey, builtinKey, menuItemOrder, visibility, menuItemProperties, \
               dateCreated, dateModified, customPHID) VALUES \
             (21, 'PHID-PANL-parity0portal1', 'PHID-PRTL-team', 'dashboard', NULL, NULL, \
               'visible', '{\"dashboardPHID\":\"PHID-DSHB-team\",\"name\":\"Notes\"}', 1, 1, \
               NULL)",
        )
        .await;
    // What PHP's indexer records: the panel on the dashboard, the item
    // showing the dashboard.
    test_db
        .execute(
            "INSERT INTO `{ns}_dashboard`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-DSHP-text', 72, 'PHID-DSHB-team', 1, 0); \
             INSERT INTO `{ns}_search`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-PANL-parity0portal1', 70, 'PHID-DSHB-team', 1, 0)",
        )
        .await;
    assert_page_contains(
        &test_db,
        "/W1",
        &[r#"<td>Dashboard</td><td class="pri wide"><a href="/dashboard/view/1/" class="phui-handle">Team &lt;b&gt;</a></td>"#],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/dashboard/view/1/",
        &[r#"<td>Portal Menu</td><td class="pri"><a href="/portal/view/1/" class="phui-handle">Team Portal</a></td><td class="wide">Global</td>"#],
    )
    .await;
    for path in ["/portal/view/1/", "/portal/view/1/view/21/"] {
        assert_page_contains(
            &test_db,
            path,
            &[
                "<title>Notes</title>",
                r#"<div class="phabricator-nav has-local-nav has-crumbs""#,
                r#"<a href="/portal/view/1/" class="phui-crumb-view"><span class="phui-crumb-name"> Team Portal</span> </a>"#,
                r#"<span class="phui-crumb-view phabricator-last-crumb"><span class="phui-crumb-name"> Notes</span> </span>"#,
                r#"<div class="phui-box dashboard-view"><div class="aphront-multi-column-view" id="UQ0_0" data-sigil="aphront-multi-column-view">"#,
                r#"<span class="phui-header-header">Notes</span>"#,
            ],
        )
        .await;
    }
    // A query panel of the people: the engine's list.
    insert_people_and_projects(&test_db).await;
    test_db
        .execute(
            "INSERT INTO `{ns}_dashboard`.dashboard_panel (id, phid, name, panelType, \
               viewPolicy, editPolicy, isArchived, properties, dateCreated, dateModified, \
               authorPHID) VALUES \
             (6, 'PHID-DSHP-people', 'People', 'query', 'users', 'users', 0, \
               '{\"class\":\"PhabricatorPeopleSearchEngine\",\"key\":\"active\"}', 1, 1, \
               'PHID-USER-alice')",
        )
        .await;
    assert_page_contains(
        &test_db,
        "/W6",
        &[
            r#"<ul class="phui-oi-list-view "><li class="phui-oi phui-oi-with-attrs phui-oi-no-bar phui-oi-enabled phui-oi-with-image phui-oi-standard" data-sigil="">"#,
            r#"title="bob (Bob Builder)">bob (Bob Builder)</a>"#,
        ],
    )
    .await;
    test_db
        .execute(
            "UPDATE `{ns}_dashboard`.dashboard_panel SET properties = \
               '{\"class\":\"PhabricatorPeopleSearchEngine\",\"key\":\"active\",\"limit\":\"2\"}' \
             WHERE id = 6",
        )
        .await;
    // The panel's limit replaces the page size.
    let response = get(&test_db, "/W6", Some(ALICE)).await;
    assert_eq!(response.status(), 200);
    // Limits PHP's pager would read otherwise are PHP's.
    test_db
        .execute(
            "UPDATE `{ns}_dashboard`.dashboard_panel SET properties = \
               '{\"class\":\"PhabricatorPeopleSearchEngine\",\"key\":\"active\",\"limit\":\"2x\"}' \
             WHERE id = 6",
        )
        .await;
    let response = get(&test_db, "/W6", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "query panels with unusual limits"
    );
    // A text panel's navigation sequences are the one-off's PHP cached
    // (`<digest>:oneoff@…`).
    let text = "See {nav name=Tags}.";
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_dashboard`.dashboard_panel SET properties = \
               '{{\"text\":\"{text}\"}}' WHERE id = 1"
        ))
        .await;
    let response = get(&test_db, "/W1", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "one-off markup PHP hasn't cached"
    );
    let nav = r#"<span class="remarkup-nav-sequence"><span class="phui-tag-view phui-tag-type-shade phui-tag-grey phui-tag-shade "><span class="phui-tag-core ">Tags</span></span></span>"#;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_cache`.cache_markupcache (cacheKey, cacheData, metadata, \
               dateCreated, dateModified) VALUES ('{}:oneoff@22@x', X'{}', '[]', 1, 1)",
            hash::digest_for_index(text.as_bytes()),
            hex::encode(markup_cache_entry("<p>See \x011Z.</p>", &[("\x011Z", nav)]))
        ))
        .await;
    assert_page_contains(&test_db, "/W1", &[&format!("<p>See {nav}.</p>")]).await;
    // An item the viewer can't see, or none: "No Content".
    assert_page_contains(
        &test_db,
        "/portal/view/1/view/99/",
        &[
            "<title>Empty</title>",
            r#"<a href="/portal/view/1/" class="phui-crumb-view phabricator-last-crumb"><span class="phui-crumb-name"> Team Portal</span> </a>"#,
            r#"<div class="phui-info-view phui-info-severity-nodata grouped "><h1 class="phui-info-view-head">No Content</h1><div class="phui-info-view-body">No visible menu items can render content.</div></div>"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/W3",
        &[
            "<title>You Shall Not Pass: Restricted Panel</title>",
            r#"<a href="/dashboard/" class="phui-crumb-view phui-crumb-has-icon">"#,
        ],
    )
    .await;
    // The builtin queries of Herald, notifications, identities and
    // portals, with and without a limit.
    for (class, key, shown) in [
        ("HeraldRuleSearchEngine", "authored", "No rules found."),
        ("HeraldWebhookSearchEngine", "active", "No webhooks found."),
        (
            "PhabricatorNotificationSearchEngine",
            "unread",
            "You have no unread notifications.",
        ),
        (
            "DiffusionRepositoryIdentitySearchEngine",
            "all",
            "No Identities found.",
        ),
        (
            "PhabricatorDashboardPortalSearchEngine",
            "all",
            "Team Portal",
        ),
    ] {
        for limit in ["", ",\"limit\":\"3\""] {
            test_db
                .execute(&format!(
                    "UPDATE `{{ns}}_dashboard`.dashboard_panel SET properties = \
                       '{{\"class\":\"{class}\",\"key\":\"{key}\"{limit}}}' WHERE id = 2"
                ))
                .await;
            assert_page_contains(&test_db, "/W2", &[shown]).await;
        }
    }
    // Panels of engines Rust doesn't list are PHP's.
    test_db
        .execute(
            "UPDATE `{ns}_dashboard`.dashboard_panel SET properties = \
               '{\"class\":\"PhabricatorFileSearchEngine\",\"key\":\"all\"}' \
             WHERE id = 2",
        )
        .await;
    for (path, reason) in [
        ("/W2", "the results of query panels"),
        ("/W1?x=1", "a query string"),
        ("/dashboard/panel/render/1/?x=1", "a parameter not ported"),
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    // Flag panels: the builtin query only; saved queries (colors, groups)
    // and keys which aren't query keys are PHP's, before any URI is built
    // from them.
    for (key, reason) in [
        ("all", None),
        ("abcdef123456", Some("the results of query panels")),
        ("../../x", Some("query panels with unusual keys")),
        ("..", Some("query panels with unusual keys")),
        ("ab.cd_ef1234", Some("the results of query panels")),
    ] {
        test_db
            .execute(&format!(
                "UPDATE `{{ns}}_dashboard`.dashboard_panel SET properties = \
                   '{{\"class\":\"PhabricatorFlagSearchEngine\",\"key\":\"{key}\"}}' \
                 WHERE id = 2"
            ))
            .await;
        let response = get(&test_db, "/W2", Some(ALICE)).await;
        match reason {
            None => assert_eq!(response.status(), 200, "{key}"),
            Some(reason) => assert_eq!(fallback_reason(&response), reason, "{key}"),
        }
    }
    test_db.drop_databases().await;
}

/// Herald's rule creation menus and object form.
#[tokio::test]
async fn herald_rule_creation_renders_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    for path in ["/herald/new/", "/herald/create/"] {
        assert_page_contains(
            &test_db,
            path,
            &[
                "<title>\u{263f} Create Herald Rule</title>",
                r#"<span class="phui-crumb-view phabricator-last-crumb"><span class="phui-crumb-name"> Create Rule</span> </span>"#,
                r#"<div class="phui-launcher-view "><div class="phui-box phui-box-border phui-object-box mlt mll mlr phui-box-white-config ">"#,
                concat!(
                    r#"<li class="phui-oi phui-oi-with-attrs phui-oi-no-bar phui-oi-enabled phui-oi-with-image-icon phui-oi-linked-container phui-oi-standard" data-sigil="linked-container">"#,
                    r#"<div class="phui-oi-frame"><div class="phui-oi-frame-content"><a href="/herald/create/?adapter=differential"><div class="phui-oi-image-icon">"#,
                    r#"<span class="visual-only phui-icon-view phui-font-fa fa-cog""#,
                ),
                "React to revisions being created or updated.<br />\nRevision rules can send email",
            ],
        )
        .await;
    }
    assert_page_contains(
        &test_db,
        "/herald/create/?adapter=differential",
        &[
            "<title>\u{263f} Create Herald Rule: Differential Revisions</title>",
            r#"<a href="/herald/create/?adapter=differential&amp;type=personal" class="phui-oi-link" title="Personal Rule">Personal Rule</a>"#,
            concat!(
                r#"<li class="phui-oi phui-oi-with-attrs phui-oi-no-bar phui-oi-disabled phui-oi-with-image-icon phui-oi-standard" data-sigil="">"#,
                r#"<div class="phui-oi-frame"><div class="phui-oi-frame-content"><div class="phui-oi-image-icon">"#,
            ),
            "<br /><br /><em>This rule type is not supported by the selected content type.</em>",
            "<em>You do not have permission to create or manage global rules.</em>",
            concat!(
                r#"<div class="phui-object-box-tail-buttons"><a class="button button-grey has-icon has-text phui-button-default " href="/herald/create/" role="button">"#,
                r#"<span class="visual-only phui-icon-view phui-font-fa fa-chevron-left" data-meta="0_0" aria-hidden="true"></span>"#,
                r#"<div class="phui-button-text">Back to Content Types</div></a></div>"#,
            ),
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/herald/create/?adapter=commit&type=object",
        &[
            "<title>\u{263f} Choose Object</title>",
            r#"<input type="hidden" name="adapter" value="commit" /><input type="hidden" name="type" value="object" />"#,
            r#"<div class="aphront-form-input"><strong>Commits</strong></div>"#,
            "<p>This rule can trigger for <strong>repositories</strong> and <strong>projects</strong>.</p>",
            r#"<input type="text" name="objectName" id="UQ0_2" />"#,
            r#"<button type="submit" name="__submit__">Continue</button><a class="button button-grey has-text icon-last phui-button-default " href="/herald/new/?adapter=commit&amp;type=object" role="button"><div class="phui-button-text">Back</div></a>"#,
        ],
    )
    .await;
    let response = get(
        &test_db,
        "/herald/create/?adapter=differential&type=personal",
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    // Posts: the rule type's redirect, without a CSRF token as PHP...
    let response = post(
        &test_db,
        "/herald/create/?adapter=differential&type=personal",
        &[],
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    // ... the object form's errors, after the CSRF check...
    let token = alice_csrf_token(&test_db).await;
    let path = "/herald/create/?adapter=commit&type=object";
    for (name, error) in [
        ("", "You must choose an object to associate this rule with."),
        ("no such thing", "No object exists by that name."),
    ] {
        let form = [
            ("__form__", "1"),
            ("__csrf__", token.as_str()),
            ("objectName", name),
        ];
        let page = text(post(&test_db, path, &form, None).await).await;
        assert!(page.contains(error), "{page}");
        assert!(
            page.contains(&format!(r#"name="objectName" value="{name}""#)),
            "{page}"
        );
    }
    // ... and PHP's for the others.
    let form = [
        ("__form__", "1"),
        ("__csrf__", token.as_str()),
        ("objectName", "#nope"),
    ];
    let response = post(&test_db, path, &form, None).await;
    assert_eq!(fallback_reason(&response), "object rules' objects");
    // A post without an adapter shows the adapter menu, as PHP does.
    let response = post(&test_db, "/herald/create/", &[], None).await;
    assert_eq!(response.status(), StatusCode::OK);
    test_db.drop_databases().await;
}

/// A file's transforms: the image a thumbnail was made from, and what an
/// image or another file can be made into.
#[tokio::test]
async fn file_transforms_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_files(&test_db).await;
    test_db
        .execute(
            "INSERT INTO `{ns}_file`.file_transformedfile (originalPHID, transform, \
               transformedPHID, dateCreated, dateModified) VALUES \
             ('PHID-FILE-pixel', 'preview', 'PHID-FILE-blob', 1, 1)",
        )
        .await;
    assert_page_contains(
        &test_db,
        "/file/transforms/2/",
        &[
            "<title>\u{21ea} pixel &lt;1&gt;.png Transforms</title>",
            r#"<a href="/F2" class="phui-crumb-view"><span class="phui-crumb-name"> F2</span> </a>"#,
            r#"<span class="visual-only phui-icon-view phui-font-fa fa-arrows-alt phui-header-icon" data-meta="0_0" aria-hidden="true"></span>pixel &lt;1&gt;.png Transforms</span>"#,
            r#"<div class="phui-box phui-box-border phui-object-box mlt mll mlr phui-object-box-collapsed phui-box-blue-property ">"#,
            r#"<tr class="no-data"><td colspan="2">This file was not created by transforming another file.</td></tr>"#,
            r#"<tr class="alt"><td class="wide">Preview (220px)</td><td>preview</td><td>Yes</td><td><a href="/F3" class="phui-handle">F3: blob.bin</a></td><td class="action"><a class="small button button-grey" href=""#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/file/transforms/3/",
        &[
            r#"<tr><td>preview</td><td class="wide"><a href="/F2" class="phui-handle">F2: pixel &lt;1&gt;.png</a></td></tr>"#,
            r#"<td>profile</td><td><em>No</em></td><td><em>None</em></td><td class="action"><em>None</em></td>"#,
        ],
    )
    .await;
    // `wip/logged-out-8`: a visitor of a public install gets the page of a
    // public file with the Files menu PHP draws for them (no "Authored",
    // no "Edit Queries"), and the login page in the modern style.
    test_db
        .execute(
            "UPDATE `{ns}_file`.file SET viewPolicy = 'public' WHERE id IN (2, 3); \
             INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1)",
        )
        .await;
    let response = get_logged_out(&test_db, "/file/transforms/2/", None).await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    assert!(page.contains("pixel &lt;1&gt;.png Transforms"), "{page}");
    assert!(page.contains(r"\/file\/query\/all\/"), "{page}");
    assert!(!page.contains(r"\/file\/query\/authored\/"), "{page}");
    assert!(!page.contains("Edit Queries"), "{page}");
    test_db.drop_databases().await;
}

/// The standalone page of a document engine, and its errors.
#[tokio::test]
async fn standalone_documents_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_files(&test_db).await;
    let frame = concat!(
        r#"<div class="phui-two-column-content phui-two-column-footer">"#,
        r#"<div class="phui-box phui-box-border phui-object-box mlt mll mlr phui-box-blue-property ">"#,
    );
    assert_page_contains(
        &test_db,
        "/file/document/hexdump/PHID-FILE-blob/",
        &[
            "<title>\u{21ea} Document</title>",
            r#"<a href="/file/" class="phui-crumb-view phui-crumb-has-icon phabricator-last-crumb">"#,
            frame,
            r#"<div class="document-engine-hexdump PhabricatorMonospaced">"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/file/document/nope/PHID-FILE-blob/",
        &[
            frame,
            concat!(
                r#"<div class="document-engine-error"><span class="visual-only phui-icon-view phui-font-fa fa-exclamation-triangle red" data-meta="0_0" aria-hidden="true"></span> "#,
                "The engine (&quot;nope&quot;) is unknown, or unable to render this document.</div>",
            ),
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/file/document/hexdump/PHID-FILE-missing/",
        &["This file (&quot;PHID-FILE-missing&quot;) does not exist or could not be loaded."],
    )
    .await;
    // Text documents render in the source engine's view.
    assert_page_contains(
        &test_db,
        "/file/document/source/PHID-FILE-text/",
        &[r#"<div class="document-engine-text"><div class="phabricator-source-code-container">"#],
    )
    .await;
    test_db.drop_databases().await;
}

/// The lists of spaces and bulk jobs of an install without them: the new
/// user view of spaces, and empty lists.
#[tokio::test]
async fn space_and_bulk_job_lists_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    assert_page_contains(
        &test_db,
        "/spaces/",
        &[
            "<title>\u{25cb} Query: Active Spaces</title>",
            r#"<a href="/spaces/create/" class="phui-crumbs-action phui-crumbs-action-disabled" data-sigil="workflow">"#,
            concat!(
                r#"<div class="phui-big-info-view "><div class="phui-big-info-icon-container">"#,
                r#"<span class="visual-only phui-icon-view phui-font-fa fa-th-large phui-big-info-icon" data-meta="0_4" aria-hidden="true"></span></div>"#,
                r#"<div class="phui-big-info-title">Welcome to Spaces</div>"#,
            ),
            r#"<a class="button button-green has-text icon-last phui-button-default " href="/spaces/create/" role="button"><div class="phui-button-text">Create a Space</div></a>"#,
            "Spaces User Guide",
        ],
    )
    .await;
    let page = text(get(&test_db, "/spaces/", Some(ALICE)).await).await;
    assert!(!page.contains("Use Results"), "{page}");
    assert_page_contains(
        &test_db,
        "/spaces/query/all/",
        &[
            r#"<option selected="selected" value="">(Show All)</option>"#,
            "No spaces found.",
            "Use Results",
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/daemon/bulk/",
        &[
            "<title>\u{262f} Query: Authored Jobs</title>",
            r#"<a href="/daemon/bulk/" class="phui-crumb-view"><span class="phui-crumb-name"> Bulk Jobs</span> </a>"#,
            r#"href="/daemon/query/advanced/?query=authored""#,
            r#"<input type="hidden" name="authorPHIDs[]" value="PHID-USER-smtgbo5evsea6efnaz7m" />"#,
            r#"<div class="phui-info-view-body">No data.</div>"#,
        ],
    )
    .await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_spaces`.spaces_namespace (id, phid, namespaceName, viewPolicy, \
               editPolicy, isDefaultNamespace, description, isArchived, dateCreated, \
               dateModified) VALUES \
             (1, 'PHID-SPCE-one', 'One', 'users', 'admin', 1, '', 0, 1, 1); \
             INSERT INTO `{{ns}}_worker`.worker_bulkjob (phid, authorPHID, jobTypeKey, status, \
               parameters, size, isSilent, dateCreated, dateModified) VALUES \
             ('PHID-BULK-one', '{ALICE_PHID}', 'export', 'complete', '{{}}', 1, 0, 1, 1)"
        ))
        .await;
    // The spaces the viewer sees, PHP's list.
    let spaces = text(get(&test_db, "/spaces/", Some(ALICE)).await).await;
    assert!(spaces.contains(r#"href="/S1""#), "{spaces}");
    assert!(spaces.contains("fa-certificate"), "{spaces}");
    let invalid = text(get(&test_db, "/spaces/?after=2", Some(ALICE)).await).await;
    assert!(invalid.contains("Query Errors"), "{invalid}");
    for (path, reason) in [("/daemon/bulk/", "bulk jobs")] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    test_db.drop_databases().await;
}

/// An external hash no tracked repository has.
#[tokio::test]
async fn unknown_externals_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    assert_page_contains(
        &test_db,
        "/diffusion/external/?id=abc%3Cdef",
        &[
            "<title>Unresolvable External</title>",
            r#"<div class="phui-crumbs-view"><a href="/diffusion/" class="phui-crumb-view phui-crumb-has-icon">"#,
            r#"<span class="phui-crumb-view phabricator-last-crumb"><span class="phui-crumb-name"> External</span> </span></div>"#,
            concat!(
                r#"<div class="phui-info-view phui-info-severity-warning grouped phui-info-has-icon "><div class="phui-info-view-icon">"#,
                r#"<span class="visual-only phui-icon-view phui-font-fa fa-exclamation-triangle phui-info-icon" data-meta="0_0" aria-hidden="true"></span></div>"#,
                r#"<h1 class="phui-info-view-head">Unknown External</h1><div class="phui-info-view-body"><p>This external (&quot;abc&lt;def&quot;) does not appear in any tracked repository."#,
            ),
        ],
    )
    .await;
    let response = get(&test_db, "/diffusion/external/?id=abc&uri=x", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "an external with a repository URI"
    );
    test_db.drop_databases().await;
}

/// The general cache row of the setup issues PHP's checks found, written
/// at `created`.
async fn record_setup_issues(test_db: &TestDatabase, keys: &str, created: i64) {
    let key = "phabricator.setup.issue-keys";
    test_db
        .execute(&format!(
            "REPLACE INTO `{{ns}}_cache`.cache_general (cacheKeyHash, cacheKey, cacheFormat, \
               cacheData, cacheCreated, cacheExpires) VALUES ('{}', '{key}', 'raw', '{keys}', \
               {created}, NULL)",
            hash::digest_for_index(key.as_bytes())
        ))
        .await;
}

#[tokio::test]
async fn the_chrome_counts_the_setup_issues_of_administrators() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute("UPDATE `{ns}_user`.user SET isAdmin = 1 WHERE userName = 'alice'")
        .await;
    // Until PHP's checks ran, PHP draws the page.
    let response = get(&test_db, "/", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "setup issues PHP hasn't recorded"
    );

    record_setup_issues(
        &test_db,
        r#"["mysql.local_infile","cluster.mailers"]"#,
        NOW - 60,
    )
    .await;
    assert_page_contains(
        &test_db,
        "/",
        &[
            concat!(
                r#"<div class="visual-only phabricator-main-menu-alerts" aria-hidden="true">"#,
                r#"<a href="/notification/" class="alert-notifications" id="UQ0_"#,
            ),
            r#"<a href="/config/issue/" class="alert-notifications setup-unread" id="UQ0_"#,
            r#"<span class="phabricator-main-menu-setup-icon phui-icon-view phui-font-fa fa-exclamation-circle" data-sigil="menu-icon"></span>"#,
            r#"class="phabricator-main-menu-setup-count">2</span></a></div>"#,
            r#"<span class="aural-only">No notifications. <a href="/config/issue/">2 unresolved issues.</a></span>"#,
            r"&quot;uri&quot;:&quot;\/config\/issue\/panel\/&quot;,&quot;countType&quot;:null,&quot;countNumber&quot;:null,&quot;unreadClass&quot;:&quot;setup-unread&quot;",
            r"&quot;setup-check-https&quot;:[{&quot;server_https&quot;:false,",
            "This server thinks you are using HTTP, but your client is convinced that it is using HTTPS.",
        ],
    )
    .await;

    // A configuration change newer than the checks: they run again on
    // PHP's next request.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_config`.config_entry (phid, namespace, configKey, value, \
               isDeleted, dateCreated, dateModified) VALUES ('PHID-CONF-1', 'default', \
               'config.ignore-issues', '{{\"cluster.mailers\":true}}', 0, {now}, {now})",
            now = NOW - 30
        ))
        .await;
    let response = get(&test_db, "/", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "setup issues PHP hasn't recorded"
    );

    // Without open issues, no bubble.
    record_setup_issues(&test_db, "[]", NOW - 10).await;
    let response = get(&test_db, "/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(!page.contains("/config/issue/"), "{page}");
    assert!(page.contains("setup-check-https"), "{page}");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn administrators_get_the_approval_queue_and_multi_factor_enrollment() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    record_setup_issues(&test_db, "[]", NOW - 10).await;
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_user`.user SET isAdmin = 1 WHERE userName = 'alice'; \
             UPDATE `{{ns}}_user`.user SET isApproved = 0, isEnrolledInMultiFactor = 1 \
               WHERE userName = 'bob'; \
             INSERT INTO `{{ns}}_user`.user_email (phid, userPHID, address, isVerified, \
               isPrimary, dateCreated, dateModified) VALUES \
             ('PHID-EADR-bob', '{BOB_PHID}', 'bob@example.com', 0, 1, 1, 1)"
        ))
        .await;
    let common = [
        r#"<a href="/people/create/" class="phui-crumbs-action""#,
        r#"<a href="/people/query/approval/" class="phui-list-item-href""#,
        r#"<a href="/people/logs/" class="phui-list-item-href""#,
        r#"<option selected="selected" value="">(Show All)</option><option value="true">Show Only Users With MFA</option>"#,
    ];
    let mut expected = common.to_vec();
    expected.extend([
        r#"<span class="phui-oi-icon-label">Needs Approval</span>"#,
        r#"<span class="phui-oi-icon-label">Has MFA</span>"#,
    ]);
    assert_page_contains(&test_db, "/people/query/all/", &expected).await;
    let mut expected = common.to_vec();
    expected.extend([
        r#"<span class="phui-oi-attribute-spacer">·</span>bob@example.com</li>"#,
        r#"href="/people/approve/"#,
        r#"href="/people/disapprove/"#,
        r#"<option selected="selected" value="true">Show Only Unapproved Users</option>"#,
    ]);
    assert_page_contains(&test_db, "/people/query/approval/", &expected).await;
    let response = get(&test_db, "/people/query/approval/", Some(ALICE)).await;
    let page = text(response).await;
    assert!(!page.contains("Needs Approval</span>"), "{page}");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn the_chrome_shows_footers_fonts_and_unverified_addresses() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user_preferences (phid, userPHID, preferences, \
               dateCreated, dateModified, builtinKey) VALUES \
             ('PHID-PSET-alice', '{ALICE_PHID}', \
               '{{\"monospaced\":\"14px \\\\\"Fira Code\\\\\", monospace;}}\"}}', 1, 1, NULL)"
        ))
        .await;
    let footer = serde_json::json!([
        {"name": "Privacy <Policy>", "href": "https://example.com/privacy"},
        {"name": "Local", "href": "/home/"},
        {"name": "Text", "href": "javascript:alert(1)"},
    ]);
    let response = get_configured(&test_db, "/", Some(ALICE), &[("ui.footer-items", footer)]).await;
    let status = response.status();
    let headers = response.headers().clone();
    let page = text(response).await;
    assert_eq!(status, StatusCode::OK, "{headers:?} {page}");
    for expected in [
        // `filterMonospacedCSSRule()` drops what isn't a letter, a digit,
        // a space or one of `,"./-`.
        r#"<style type="text/css">.PhabricatorMonospaced, .phabricator-remarkup .remarkup-code-block .remarkup-code { font: 14px "Fira Code", monospace !important; } </style>"#,
        concat!(
            r#"<div class="phabricator-standard-page-footer grouped">"#,
            r#"<a href="https://example.com/privacy">Privacy &lt;Policy&gt;</a> · "#,
            r#"<a href="/home/">Local</a> · <span>Text</span></div>"#,
        ),
    ] {
        assert!(page.contains(expected), "{expected}: {page}");
    }
    // Without a cached count, the unread notifications are counted as PHP
    // counts them.
    test_db
        .execute(&format!(
            "DELETE FROM `{{ns}}_user`.user_cache WHERE cacheKey = 'user.notification.count.v1'; \
             INSERT INTO `{{ns}}_feed`.feed_storynotification (userPHID, primaryObjectPHID, \
               chronologicalKey, hasViewed) VALUES ('{ALICE_PHID}', 'PHID-DREV-one', 1, 0), \
             ('{ALICE_PHID}', 'PHID-DREV-one', 2, 1)"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/readonly/config/",
        &[
            r#"class="alert-notifications alert-unread" id="UQ0_"#,
            r#"class="phabricator-main-menu-alert-count">1</span>"#,
        ],
    )
    .await;

    // The menu links an unverified address to the viewer's addresses.
    test_db
        .execute("UPDATE `{ns}_user`.user SET isEmailVerified = 0 WHERE userName = 'alice'")
        .await;
    assert_page_contains(
        &test_db,
        "/readonly/config/",
        &[
            r#"<a href="/settings/user/alice/page/email/" class="setup-unread" id="UQ0_"#,
            r#"<span class="phabricator-main-menu-setup-icon phui-icon-view phui-font-fa fa-user" data-sigil="menu-icon"></span>"#,
            r#"class="phabricator-main-menu-setup-count" id="UQ0_"#,
            r"&quot;uri&quot;:&quot;\/settings\/issue\/&quot;,&quot;unreadClass&quot;:&quot;setup-unread&quot;}",
        ],
    )
    .await;
    test_db.drop_databases().await;
}

#[tokio::test]
async fn the_activity_logs_settings_and_edit_engine_lists_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    assert_both_styles(
        &test_db,
        "/transactions/editengine/",
        "Query: All Edit Engines",
        &[
            r#"<span href="" class="phui-crumb-view phui-crumb-has-icon"><span class="visual-only phui-icon-view phui-font-fa fa-puzzle-piece""#,
            r#"<a href="/transactions/editengine/" class="phui-crumb-view"><span class="phui-crumb-name"> Edit Engines</span> </a>"#,
            r#"href="query/advanced/?query=all""#,
            r#"<div class="phui-oi-status-icon"><span class="visual-only phui-icon-view phui-font-fa fa-cog" data-meta="0_"#,
            r#"<a href="/transactions/editengine/differential.revision/" class="phui-oi-link" title="Configure Revision Forms">Configure Revision Forms</a></div><div class="phui-oi-content"><ul class="phui-oi-attributes"><li class="phui-oi-attribute">Configure creation and editing revision forms in Differential.</li></ul>"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/transactions/editengine/query/all/",
        &[r#"<span class="phui-header-header">All Edit Engines</span>"#],
    )
    .await;

    // The pages for administrators.
    record_setup_issues(&test_db, "[]", NOW - 10).await;
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_user`.user SET isAdmin = 1 WHERE userName = 'alice'; \
             INSERT INTO `{{ns}}_user`.user_log (id, actorPHID, userPHID, action, oldValue, \
               newValue, details, remoteAddr, session, dateCreated, dateModified) VALUES \
             (1, NULL, '{ALICE_PHID}', 'login', 'null', 'null', '{{}}', '10.0.0.1', \
               'abcdef123456', 1700000000, 1700000000), \
             (2, '{ALICE_PHID}', '{BOB_PHID}', 'mystery', 'null', 'null', '{{}}', \
               '10.0.0.2', NULL, 1700000100, 1700000100)"
        ))
        .await;
    assert_both_styles(
        &test_db,
        "/people/logs/",
        "\u{265f} Query: All",
        &[
            r#"<a href="/people/" class="phui-crumb-view phui-crumb-has-icon">"#,
            r#"<div class="phui-box phui-box-border phui-object-box mlt mll mlr phui-object-box-collapsed application-search-results">"#,
            r#"href="/people/query/advanced/?query=all""#,
            r#"<input name="actorPHIDs" class="jx-tokenizer-input""#,
            r#"<input type="text" name="sessions" value="" id="UQ0_"#,
            r#"<tr><td>2</td><td class="wide"><a href="/people/logs/2/">mystery</a></td><td><a href="/p/alice/" class="phui-handle phui-link-person">alice</a></td><td><a href="/p/bob/" class="phui-handle phui-link-person">bob</a></td><td><a href="/people/logs/?ip=10.0.0.2#R">10.0.0.2</a></td><td class="n"></td>"#,
            r#"<td class="n">abcdef</td>"#,
            r#"<span class="phui-list-item-name">Edit Queries...</span>"#,
        ],
    )
    .await;
    let response = get(&test_db, "/people/logs/?ip=10.0.0.1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "a search query");
    // One entry: its header and "Details", under the People menu.
    assert_both_styles(
        &test_db,
        "/people/logs/2/",
        "\u{265f} Activity Log 2",
        &[
            r#"<a href="/people/logs/" class="phui-crumb-view"><span class="phui-crumb-name"> Activity Logs</span> </a>"#,
            r#"<span class="phui-header-header">Activity Log 2</span>"#,
            r#"<div class="phui-side-column"></div>"#,
            "phui-box-blue-property",
            r#"<dt class="phui-property-list-key">Acting User </dt><dd class="phui-property-list-value"><a href="/p/alice/" class="phui-handle phui-link-person">alice</a> </dd>"#,
            r#"<dt class="phui-property-list-key">Remote Address </dt><dd class="phui-property-list-value">10.0.0.2 </dd>"#,
            r"class=\&quot;phabricator-action-view-item\&quot;\u003eEmail Invitations\u003c",
        ],
    )
    .await;

    let response = get(&test_db, "/settings/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    for expected in [
        "<title>Query: All Settings</title>",
        r#"<a href="/settings/builtin/global/" class="phui-crumbs-action" data-sigil="">"#,
        r#"<div class="phui-oi-image" style="background-image: url(http://phab-rust-1.tail153c3.ts.net/file/data/alice/profile.png)">"#,
        r#"<a href="/settings/user/alice/" class="phui-oi-link" title="Personal Account Settings">Personal Account Settings</a>"#,
        r#"<li class="phui-oi-attribute">Edit settings for your personal account.</li>"#,
    ] {
        assert!(page.contains(expected), "{expected}: {page}");
    }
    // The modern style has no such list.
    let response = get(&test_db, "/settings/", Some(ALICE_MODERN)).await;
    assert_eq!(fallback_reason(&response), "the settings of every user");
    // Global defaults are listed by PHP.
    test_db
        .execute(
            "INSERT INTO `{ns}_user`.user_preferences (phid, userPHID, preferences, \
               dateCreated, dateModified, builtinKey) VALUES \
             ('PHID-PSET-global', NULL, '{}', 1, 1, 'global')",
        )
        .await;
    let response = get(&test_db, "/settings/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "global default settings");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn the_application_and_method_lists_render_in_both_styles() {
    let Some(test_db) = setup().await else {
        return;
    };
    assert_both_styles(
        &test_db,
        "/applications/",
        "\u{f04} Query: Launcher",
        &[
            r#"<option selected="selected" value="true">Show Installed Applications</option>"#,
            r#"<h1 class="phui-oi-list-header">Core Applications</h1><ul class="phui-oi-list-view ">"#,
            r#"<a href="/differential/"><div class="phui-oi-image-icon"><span class="visual-only phui-icon-view phui-font-fa fa-cog" data-meta="0_"#,
            r#"<a href="/differential/" class="phui-oi-link" title="Differential">Differential</a></div><div class="phui-oi-content"><ul class="phui-oi-attributes"><li class="phui-oi-attribute">Pre-Commit Review</li></ul></div></div><div class="phui-oi-col2 phui-oi-side-column"><a class="button button-grey has-icon has-text phui-button-default " href="/applications/view/PhabricatorDifferentialApplication/" role="button">"#,
            r#"<h1 class="phui-oi-list-header">Developer Tools</h1>"#,
            r"\/dashboard\/panel\/install\/PhabricatorAppSearchEngine\/launcher\/",
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/applications/query/all/",
        &[r#"<div class="phui-oi-name"><a href="/conduit/" class="phui-oi-link" title="Conduit">Conduit</a>"#],
    )
    .await;
    assert_both_styles(
        &test_db,
        "/conduit/query/all/",
        "\u{21f5} Query: All Methods",
        &[
            r#"<input id="UQ0_7" type="checkbox" name="isDeprecated" value="1" checked="checked" /></td><th><label for="UQ0_7"><strong>Deprecated Methods</strong>: Show old methods"#,
            r#"<ul class="phui-oi-list-view "><h1 class="phui-oi-list-header">conduit</h1>"#,
            r#"<a href="/conduit/method/conduit.ping/" class="phui-oi-link" title="conduit.ping">conduit.ping</a>"#,
            r#"<span class="phui-oi-icon-label">Deprecated</span>"#,
            r#"<span class="phui-list-item-name">Call Logs</span>"#,
        ],
    )
    .await;
    let response = get(&test_db, "/conduit/query/nope/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "a saved search query");
    test_db.drop_databases().await;
}

/// Files' storage engines panel and an application's policy edits.
async fn application_panels_and_policy_edits(test_db: &TestDatabase) {
    // Files' storage engines panel, from the configuration: the MySQL
    // engine writes.
    assert_page_contains(
        test_db,
        "/applications/view/PhabricatorFilesApplication/",
        &[
            r#"<span class="phui-header-header">Storage Engines</span>"#,
            r#"<tr><th>Key</th><th class="wide">Class</th><th>Writable</th><th class="n">Limit</th></tr><tr class="highlighted"><td>blob</td><td class="wide">PhabricatorMySQLFileStorageEngine</td><td>Yes</td>"#,
            r#"<tr class="alt"><td>local-disk</td><td class="wide">PhabricatorLocalDiskFileStorageEngine</td><td>No</td><td class="n">8 MB</td></tr>"#,
            r#"<td>chunks</td><td class="wide">PhabricatorChunkedFileStorageEngine</td>"#,
            r#"<td class="n">Unlimited</td></tr></table>"#,
        ],
    )
    .await;
    // Search's panel: the default MySQL service, readable and writable
    // under PHP's swapped headers, with the instructions as the notice.
    assert_page_contains(
        test_db,
        "/applications/view/PhabricatorSearchApplication/",
        &[
            r#"<div class="phui-box phui-box-border phui-object-box mlt mll mlr phui-box-blue-property "><div class="phui-header-shell "><h1 class="phui-header-view"><div class="phui-header-row"><div class="phui-header-col2"><span class="phui-header-header">Search Engines</span></div><div class="phui-header-col3"></div></div></h1></div><div class="aphront-table-wrap"><div class="aphront-table-notice"><div class="phabricator-remarkup"><p>To configure the search engines, edit [[ /config/edit/cluster.search/ | <tt class="remarkup-monospaced">cluster.search</tt> ]] configuration. See <strong><a href="https://secure.phabricator.com/diviner/find/?name=Cluster%3A%20Search&amp;type=article&amp;jump=1" class="remarkup-link" target="_blank" rel="noreferrer">Cluster: Search</a></strong> for documentation.</p></div></div><table class="aphront-table-view"><tr><th class="wide">Engine Name</th><th>Writable</th><th>Readable</th></tr><tr><td class="wide">MySQL</td><td>Yes</td><td>Yes</td></tr></table></div></div>"#,
        ],
    )
    .await;
    // The policy edits of an application: its timeline, with PHP's
    // policy names.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_application`.application_applicationtransaction (id, phid, \
               authorPHID, objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, \
               transactionType, oldValue, newValue, contentSource, metadata, dateCreated, \
               dateModified) VALUES \
             (1, 'PHID-XACT-APPS-policy01', '{ALICE_PHID}', \
               'PHID-APPS-PhabricatorHeraldApplication', 'public', '{ALICE_PHID}', NULL, 0, \
               'application.policy', '\"users\"', '\"{ALICE_PHID}\"', '{{\"source\":\"web\"}}', \
               '{{\"capability.name\":\"herald.webhooks\"}}', 1, 1), \
             (2, 'PHID-XACT-APPS-policy02', '{ALICE_PHID}', \
               'PHID-APPS-PhabricatorHeraldApplication', 'public', '{ALICE_PHID}', NULL, 0, \
               'application.policy', '\"{ALICE_PHID}\"', '\"PHID-PLCY-custom\"', \
               '{{\"source\":\"web\"}}', '{{\"capability.name\":\"herald.webhooks\"}}', \
               1000, 1000)"
        ))
        .await;
    assert_page_contains(
        test_db,
        "/applications/view/PhabricatorHeraldApplication/",
        &[
            r#">alice</a> changed the <span class="phui-timeline-value">Can Create Webhooks</span> policy from <span class="phui-timeline-value">All Users</span> to <span class="phui-timeline-value"><a href="/p/alice/">alice (Alice Liddell)</a></span>."#,
            r#"policy from <span class="phui-timeline-value"><a href="/p/alice/">alice (Alice Liddell)</a></span> to <span class="phui-timeline-value"><a href="/transactions/new/PHID-XACT-APPS-policy02/" data-sigil="workflow">Custom Policy</a></span>."#,
        ],
    )
    .await;
}

/// `wip/search-tail-6`: the call log's advanced search (the empty query,
/// saved once, and a builtin's form) and its "Saved Queries" page, with
/// Conduit's application menu.
async fn conduit_log_saved_queries(test_db: &TestDatabase) {
    for _ in 0..2 {
        assert_page_contains(
            test_db,
            "/conduit/log/query/advanced/",
            &[
                "Query: Advanced Search</title>",
                r#"<form class="" action="/conduit/log/query/advanced/" method="POST">"#,
                r#"<input name="callerPHIDs" class="jx-tokenizer-input""#,
                r"\/conduit\/log\/\&quot; class=\&quot;phabricator-action-view-item\&quot;\u003eCall Logs",
            ],
        )
        .await;
    }
    assert_eq!(
        rows(
            test_db,
            "SELECT parameters AS line FROM `{ns}_search`.search_savedquery \
             WHERE engineClassName = 'PhabricatorConduitLogSearchEngine'",
        )
        .await
        .len(),
        1
    );
    assert_page_contains(
        test_db,
        "/conduit/log/query/advanced/?query=viewerdeprecated",
        &["Query: My Deprecated Calls</title>"],
    )
    .await;
    assert_page_contains(
        test_db,
        "/conduit/log/query/edit/",
        &[
            "Saved Queries</title>",
            r#"href="/conduit/log/query/viewer/""#,
            r"\/conduit\/log\/\&quot; class=\&quot;phabricator-action-view-item\&quot;\u003eCall Logs",
        ],
    )
    .await;
}

#[tokio::test]
async fn method_and_application_pages_render_in_both_styles() {
    let Some(test_db) = setup().await else {
        return;
    };
    assert_both_styles(
        &test_db,
        "/conduit/method/flag.edit/",
        "\u{21f5} flag.edit",
        &[
            r##"<a href="#call" class="phui-list-item-href" data-sigil=""><span class="visual-only phui-icon-view phui-font-fa fa-play phui-list-item-icon" data-meta="0_"##,
            r#"<span class="phui-header-header">API Method: flag.edit</span>"#,
            r#"<span class="visual-only phui-icon-view phui-font-fa fa-ban red" data-meta="0_0" aria-hidden="true"></span> OAuth clients may never call this method. </dd>"#,
            r#"<form class="" action="/api/flag.edit" method="POST">"#,
            r#"<input type="text" name="params[objectPHID]" id="UQ0_0" /></div><div class="aphront-form-caption">required phid</div>"#,
            r#"<a href="/settings/user/alice/page/apitokens/">Conduit API Tokens</a>"#,
            r#"<div class="PhabricatorMonospaced conduit-api-example-code">$ echo <strong>&lt;json-parameters&gt;</strong> | arc call-conduit"#,
            r"&quot;tabMap&quot;:{&quot;arc&quot;:",
        ],
    )
    .await;
    let response = get(
        &test_db,
        "/conduit/method/differential.revision.search/",
        Some(ALICE),
    )
    .await;
    // The documentation pages of PHP's catalog, after the description.
    assert_eq!(response.status(), 200);
    let body = text(response).await;
    assert!(
        body.contains(r#"<a name="queries" id="queries" class="phabricator-anchor-view"></a>"#)
    );
    assert!(
        body.contains(r##"<a href="#paging" class="phui-list-item-href phui-list-item-indented""##)
    );
    let response = get(&test_db, "/conduit/method/flag.edit/?x=1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "a query string");

    // The call log: an empty one (the table's "No data available.", as
    // the log has no new user view), then alice's calls of an unstable and
    // a frozen method.
    assert_page_contains(
        &test_db,
        "/conduit/log/",
        &[r#"<tr class="no-data"><td colspan="6">No data available.</td></tr>"#],
    )
    .await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_conduit`.conduit_methodcalllog \
               (callerPHID, method, error, duration, dateCreated, dateModified) VALUES \
               ('{ALICE_PHID}', 'user.query', '', 1500, {NOW}, {NOW}), \
               ('{ALICE_PHID}', 'differential.custom.revision.visibility', \
                'ERR-INVALID-PARAMETER', 4029, {NOW}, {NOW})"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/conduit/log/",
        &[
            r#"<a class="jx-tokenizer-token blue "><span class="phui-icon-view phui-font-fa fa-user"></span>alice (Alice Liddell)<input type="hidden" name="callerPHIDs[]" value="PHID-USER-smtgbo5evsea6efnaz7m" />"#,
            r#"<tr><th></th><th class="pri">Method</th><th>Caller</th><th class="wide right">Error</th><th>Duration</th><th>Date</th></tr><tr><td><span class="visual-only phui-icon-view phui-font-fa fa-exclamation-triangle yellow" data-sigil="has-tooltip" data-meta="0_"#,
            r#"<td class="pri">differential.custom.revision.visibility</td><td><a href="/p/alice/" class="phui-handle phui-link-person">alice</a></td><td class="wide right">ERR-INVALID-PARAMETER</td><td>4,029 us</td>"#,
            r#"<tr class="alt"><td><span class="visual-only phui-icon-view phui-font-fa fa-question-circle" data-sigil="has-tooltip""#,
            r"&quot;tip&quot;:&quot;Unknown (\&quot;frozen\&quot;)&quot;",
            r#"href="/conduit/query/advanced/?query=viewer""#,
        ],
    )
    .await;
    let response = get(&test_db, "/conduit/log/?before=1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "a search query");
    conduit_log_saved_queries(&test_db).await;

    assert_both_styles(
        &test_db,
        "/applications/view/PhabricatorHeraldApplication/",
        "\u{f04} Herald",
        &[
            r#"<span class="phui-tag-core "><span class="visual-only phui-icon-view phui-font-fa fa-check" data-meta="0_"#,
            r#"<a class="policy-link" href="/policy/explain/PHID-APPS-PhabricatorHeraldApplication/view/" data-sigil="workflow">All Users</a>"#,
            r#"<dt class="phui-property-list-key"> </dt><dd class="phui-property-list-value"><em>Watch for danger!</em> </dd>"#,
            r#"<dt class="phui-property-list-key">Can Create Webhooks </dt><dd class="phui-property-list-value"><a href="/policy/explain/PHID-APPS-PhabricatorHeraldApplication/herald.webhooks/" data-sigil="workflow">Administrators</a> </dd>"#,
            r#"phabricator-action-view-disabled phabricator-action-view-href action-has-icon" style=""><a href="/applications/edit/PhabricatorHeraldApplication/" class="phabricator-action-view-item" data-sigil="workflow">"#,
            r#"<div class="phui-curtain-panel-header">Referenced Files</div>"#,
            r#"<div class="phui-timeline-event-view phui-timeline-spacer"></div><div class="phui-timeline-event-view the-worlds-end"></div>"#,
        ],
    )
    .await;
    application_panels_and_policy_edits(&test_db).await;
    test_db.drop_databases().await;
}

#[tokio::test]
async fn all_lint_renders_in_both_styles() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_repositories(&test_db).await;
    assert_both_styles(
        &test_db,
        "/diffusion/lint/",
        "Lint",
        &[
            concat!(
                r#"<div class="phui-two-column-content phui-two-column-footer"><div class="aphront-list-filter-wrap"><div class="aphront-list-filter-view"><div class="aphront-list-filter-view-content"><form class="" method="GET"><div class="phui-form-view">"#,
                r#"<div class="aphront-form-control grouped aphront-form-control-tokenizer"><label class="aphront-form-label" for="UQ0_0">Owner</label>"#,
            ),
            r#"<a class="jx-tokenizer-token blue "><span class="phui-icon-view phui-font-fa fa-user"></span>alice (Alice Liddell)<input type="hidden" name="owner[]" value="PHID-USER-smtgbo5evsea6efnaz7m" />"#,
            r#"<button type="submit" name="__submit__">Filter</button>"#,
            r#"<tr class="no-data"><td colspan="7">No data available.</td></tr>"#,
            r#"<span class="phui-crumb-name"> All Lint</span>"#,
        ],
    )
    .await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_repository`.repository_branch (id, repositoryID, name, \
               lintCommit, dateCreated, dateModified) VALUES (1, 1, 'master', NULL, 1, 1); \
             INSERT INTO `{{ns}}_repository`.repository_lintmessage (branchID, path, line, \
               authorPHID, code, severity, name, description) VALUES \
             (1, '/a', 1, '{ALICE_PHID}', 'E 1&', 'error', 'Bad', 'Very <bad>'), \
             (1, '/b', 1, '{ALICE_PHID}', 'E 1&', 'warning', 'Bad', 'x'), \
             (1, '/a', 2, '{ALICE_PHID}', 'W2', 'advice', 'Meh', 'y')"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/diffusion/lint/",
        &[concat!(
            r#"<tr><td class="n"><a href="/diffusion/1/lint/?lint=E%201%26">2</a></td>"#,
            r#"<td class="n"><a href="/diffusion/1/browse/?lint=E%201%26">2</a></td>"#,
            r#"<td><a href="/diffusion/1/lint/">R1</a></td><td>Warning</td>"#,
            r#"<td class="pri">E 1&amp;</td><td>Bad</td><td>x</td></tr><tr class="alt">"#,
        )],
    )
    .await;
    let response = get(&test_db, "/diffusion/lint/?owner%5B%5D=x", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "lint of another owner or code");
    // A logged-out visitor of a public install (`DiffusionLintController`
    // is public): their `null` PHID is the token of a handle which doesn't
    // load, and finds no lint.
    test_db
        .execute(
            "INSERT IGNORE INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1)",
        )
        .await;
    let response = get_logged_out(&test_db, "/diffusion/lint/", None).await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{:?}",
        response.headers()
    );
    let body = String::from_utf8(
        axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    for expected in [
        r#"<a class="jx-tokenizer-token blue ">Unknown Object (????)<input type="hidden" name="owner[]" value="" />"#,
        r"&quot;value&quot;:{&quot;&quot;:&quot;Unknown Object (????)&quot;},&quot;icons&quot;:{&quot;&quot;:null}",
        r#"<tr class="no-data"><td colspan="7">No data available.</td></tr>"#,
    ] {
        assert!(body.contains(expected), "{expected}\n{body}");
    }
    test_db.drop_databases().await;
}

/// A form post of Alice's in the Phabricator style, with a CSRF token of
/// her session.
async fn post_as_alice(test_db: &TestDatabase, path: &str, pairs: &[(&str, &str)]) -> Response {
    post_as_alice_in(test_db, path, pairs, ALICE).await
}

/// [`post_as_alice()`] with the cookies `cookie` (the style's).
async fn post_as_alice_in(
    test_db: &TestDatabase,
    path: &str,
    pairs: &[(&str, &str)],
    cookie: &str,
) -> Response {
    let phab_auth::Outcome::Done(key) =
        phab_auth::csrf::load_key(test_db.database()).await.unwrap()
    else {
        panic!("no CSRF key");
    };
    // The column is `binary(64)`: a secret of 64 bytes reads back as it is.
    let account_secret = "a".repeat(64);
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_user`.user SET accountSecret = '{account_secret}' WHERE phid = \
             '{ALICE_PHID}'"
        ))
        .await;
    let secret = phab_auth::csrf::CsrfSecret::for_session(
        &phab_core::Phid::new(ALICE_PHID),
        &account_secret,
        &session_key("alice-token"),
    );
    let token = phab_auth::csrf::new_token(&secret, &key, NOW).unwrap();
    let mut pairs = pairs.to_vec();
    pairs.extend([("__form__", "1"), ("__csrf__", token.as_str())]);
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish();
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
        login: None,
        config,
    });
    phab_web::router::<State>()
        .layer(axum::Extension(Arc::clone(&state)))
        .with_state(state)
        .oneshot(
            Request::post(path)
                .header(header::COOKIE, cookie)
                .header(header::HOST, "phabricator.test")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn refused_revision_forms_render_phps_dialogs() {
    let Some(test_db) = setup().await else {
        return;
    };
    // Alice can't accept her own revision: the comment form drops the
    // action, and an empty comment alone has no effect.
    let response = post_as_alice(
        &test_db,
        "/differential/revision/edit/1/comment/",
        &[
            (
                "editengine.actions",
                r#"[{"type":"accept","value":true,"initialValue":null}]"#,
            ),
            ("comment", ""),
            ("comment_metadata", "{}"),
        ],
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{:?}",
        response.headers().get(FALLBACK_HEADER)
    );
    let page = text(response).await;
    for expected in [
        "<title>Empty Comment</title>",
        r#"<span class="phui-crumb-name"> Differential</span> </a>"#,
        concat!(
            r#"<form method="POST" class="aphront-dialog-view " role="dialog" "#,
            r#"data-sigil="jx-dialog">"#
        ),
        concat!(
            r#"<span class="phui-header-header">Empty Comment</span></div>"#,
            r#"<div class="phui-header-col3"></div></div></h1></div></div>"#,
            r#"<div class="aphront-dialog-body grouped"><ul class="remarkup-list">"#,
            r#"<li class="remarkup-list-item">You can not post an empty comment.</li></ul>"#,
            r#"</div><div class="aphront-dialog-tail grouped"><a href="/D1" "#,
            r#"class="button button-grey" name="__cancel__" "#,
            r#"data-sigil="jx-workflow-button" data-meta="0_0">Cancel</a></div></form>"#,
        ),
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }
    // She is subscribed to it as its author.
    let response = post_as_alice(&test_db, "/subscriptions/add/PHID-DREV-one/", &[]).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    for expected in [
        "<title>Automatically Subscribed</title>",
        concat!(
            r#"<span href="" class="phui-crumb-view phui-crumb-has-icon">"#,
            r#"<span class="visual-only phui-icon-view phui-font-fa fa-puzzle-piece" "#,
        ),
        concat!(
            r#"<div class="aphront-dialog-body grouped">You are automatically subscribed to "#,
            r#"this object.</div><div class="aphront-dialog-tail grouped"><a href="/D1" "#,
        ),
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }
    let sql = format!(
        "SELECT COUNT(*) AS n FROM `{}_differential`.differential_transaction",
        test_db.database().namespace()
    );
    let row = phab_db::sqlx::query(&sql)
        .fetch_one(test_db.database().pool())
        .await
        .unwrap();
    assert_eq!(phab_db::rows::int(&row, "n").unwrap(), 0);
    test_db.drop_databases().await;
}

#[tokio::test]
async fn edit_engine_dialogs_of_posts_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    // A post which draws a dialog without writing: the builtin form is
    // already editable. PHP's dialog, as a page.
    test_db
        .execute(
            "INSERT INTO `{ns}_search`.search_editengineconfiguration (id, phid, engineKey, \
               builtinKey, name, viewPolicy, properties, isDisabled, isDefault, dateCreated, \
               dateModified, isEdit, createOrder, editOrder, subtype) VALUES \
             (2, 'PHID-FORM-2', 'differential.revision', 'default', 'Edit Form', 'users', '{}', \
               0, 0, 1, 1, 1, 0, 0, 'default')",
        )
        .await;
    let response = post_as_alice(
        &test_db,
        "/transactions/editengine/differential.revision/save/default/",
        &[],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["x-phab-style"], "phabricator");
    let page = text(response).await;
    assert!(
        page.contains("This form configuration is already editable."),
        "{page}"
    );
    assert!(
        page.contains("href=\"/transactions/editengine/differential.revision/\""),
        "{page}"
    );
    test_db.drop_databases().await;
}

/// The `line` column of `sql`'s rows (`{ns}`, the test's namespace).
async fn rows(test_db: &TestDatabase, sql: &str) -> Vec<String> {
    let sql = sql.replace("{ns}", test_db.database().namespace());
    phab_db::sqlx::query(&sql)
        .fetch_all(test_db.database().pool())
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"))
        .iter()
        .map(|row| phab_db::rows::text(row, "line").expect("a line"))
        .collect()
}

/// The tokens of `table`, as `<userPHID or objectPHID> <token>` lines.
async fn arc_tokens(test_db: &TestDatabase, table: &str, owner: &str) -> Vec<String> {
    let database = test_db.database();
    phab_db::sqlx::query_scalar(&format!(
        "SELECT CAST(CONCAT_WS(' ', {owner}, token, dateCreated) AS CHAR) FROM {}",
        database.table("conduit", table)
    ))
    .fetch_all(database.pool())
    .await
    .unwrap()
}

#[tokio::test]
async fn the_arc_certificate_pages_save_tokens_only_when_they_render() {
    let Some(test_db) = setup().await else {
        return;
    };
    let certificates = |test_db| arc_tokens(test_db, "conduit_certificatetoken", "userPHID");
    let response = get(&test_db, "/conduit/token/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["x-phab-style"], "phabricator");
    let page = text(response).await;
    let saved = certificates(&test_db).await;
    assert_eq!(saved.len(), 1, "{saved:?}");
    let token = saved[0].split(' ').nth(1).unwrap().to_owned();
    assert_eq!(token.len(), 40);
    assert_eq!(saved[0], format!("{ALICE_PHID} {token} {NOW}"));
    for expected in [
        "<title>\u{21f5} Certificate Install Token</title>",
        r#"<div class="phui-crumbs-view phui-crumbs-border">"#,
        r#"<span class="phui-crumb-name"> Install Certificate</span>"#,
        r#"<div class="phui-box phui-box-border phui-object-box mlt mll mlr phui-box-blue-property ">"#,
        r#"<span class="phui-header-header">Certificate Token</span>"#,
        "<p>Copy and paste this token into the prompt given to you by <tt class=\"remarkup-monospaced\">arc install-certificate</tt></p>",
        &format!(
            "<textarea readonly=\"readonly\" class=\"aphront-textarea-very-short\" id=\"UQ0_0\" data-sigil=\"select-on-click\">\n{token}</textarea>"
        ),
        "behavior-select-on-click.js",
    ] {
        assert!(page.contains(expected), "{expected}: {page}");
    }
    // Every request replaces the token.
    let page = text(get(&test_db, "/conduit/token/", Some(ALICE)).await).await;
    let saved = certificates(&test_db).await;
    assert_eq!(saved.len(), 1);
    assert_ne!(saved[0].split(' ').nth(1).unwrap(), token);
    assert!(page.contains(saved[0].split(' ').nth(1).unwrap()));

    // What PHP answers otherwise goes to it before anything is written:
    // the handshake's instructions PHP hasn't cached (its navigation
    // sequence), the modern style, workflows, read-only installs and the
    // high security prompt.
    let commandline = |test_db| arc_tokens(test_db, "conduit_token", "objectPHID");
    let response = get(&test_db, "/conduit/login/", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "one-off markup PHP hasn't cached"
    );
    assert_eq!(commandline(&test_db).await, Vec::<String>::new());
    let saved = certificates(&test_db).await;
    for (path, cookie, reason) in [
        ("/conduit/token/", ALICE_MODERN, "the modern style"),
        (
            "/conduit/token/?__wflow__=true",
            ALICE,
            "Ajax, workflow and high security requests",
        ),
        ("/conduit/login/", ALICE_MODERN, "the modern style"),
    ] {
        let response = get(&test_db, path, Some(cookie)).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    let response = get_configured(
        &test_db,
        "/conduit/token/",
        Some(ALICE),
        &[("cluster.read-only", serde_json::json!(true))],
    )
    .await;
    assert_eq!(fallback_reason(&response), "writing on a read-only install");
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_auth`.auth_factorprovider (phid, providerFactorKey, status, \
               properties, dateCreated, dateModified, name) VALUES \
             ('PHID-FPRV-1', 'totp', 'active', '{{}}', 1, 1, ''); \
             INSERT INTO `{{ns}}_auth`.auth_factorconfig (phid, userPHID, factorName, \
               factorSecret, properties, dateCreated, dateModified, factorProviderPHID) VALUES \
             ('PHID-AFTR-1', '{ALICE_PHID}', 'Phone', 'GEZDGNBVGY3TQOJQ', '{{}}', 1, 1, \
               'PHID-FPRV-1')"
        ))
        .await;
    let response = get(&test_db, "/conduit/token/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "the high security prompt");
    assert_eq!(certificates(&test_db).await, saved);
    assert_eq!(commandline(&test_db).await, Vec::<String>::new());
    test_db.drop_databases().await;
}

#[tokio::test]
async fn csrf_refreshes_and_the_health_check_answer_like_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    let response = get(&test_db, "/login/refresh/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/plain; charset=UTF-8"
    );
    let answer = text(response).await;
    let token = answer
        .strip_prefix("for (;;);{\"error\":null,\"payload\":{\"token\":\"")
        .and_then(|rest| rest.strip_suffix("\"}}"))
        .unwrap_or_else(|| panic!("{answer}"));
    assert!(token.starts_with("B@") && token.len() == 26, "{token}");
    // Logged-out viewers go to PHP's login page.
    let response = get(&test_db, "/login/refresh/", None).await;
    assert_eq!(fallback_reason(&response), "logged out");

    let response = get(&test_db, "/status/", None).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/html; charset=UTF-8"
    );
    assert_eq!(text(response).await, "ALIVE\n");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn the_keyboard_shortcut_dialog_renders_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    // `[{"keys":["j","down"],"description":"Next <change>","group":"diff-nav"}]`.
    let keys = "%5B%7B%22keys%22%3A%5B%22j%22%2C%22down%22%5D%2C%22description%22%3A\
                %22Next%20%3Cchange%3E%22%2C%22group%22%3A%22diff-nav%22%7D%5D";
    assert_page_contains(
        &test_db,
        &format!("/help/keyboardshortcut/?keys={keys}"),
        &[
            "<title>Keyboard Shortcuts</title>",
            r#"class="aphront-dialog-view  aphront-dialog-flush aphront-dialog-view-width-full""#,
            r#"<div class="phui-tab-group-view-vertical " data-sigil="phui-tab-group-view""#,
            r#"<table style="width: 100%"><tbody><tr><td class="phui-tab-group-view-tab-column"><ul class="phui-list-view phui-list-navbar phui-list-navbar-vertical ">"#,
            "fa-arrows",
            r#"<table class="keyboard-shortcut-help"><tr><th><span class="keyboard-shortcut-key">j</span> or <span class="keyboard-shortcut-key">"#,
            "</span></th><td>Next &lt;change&gt;</td></tr></table>",
            "<td>Close any dialog, including this one.</td>",
            ">Close</a>",
        ],
    )
    .await;
    // The workflow request of PHP's pages: the dialog alone.
    let response = get(
        &test_db,
        &format!(
            "/help/keyboardshortcut/?__wflow__=true&__ajax__=true&__metablock__=2&keys={keys}"
        ),
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let answer = text(response).await;
    assert!(
        answer.starts_with("for (;;);{\"error\":null,\"payload\":{\"dialog\":"),
        "{answer}"
    );
    assert!(
        answer.contains("aphront-dialog-view-standalone"),
        "{answer}"
    );
    // Keys which aren't JSON (PHP's 400) and unusual shortcuts go to PHP.
    let response = get(&test_db, "/help/keyboardshortcut/?keys=%5B", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "keyboard shortcuts which aren't JSON"
    );
    let response = get(
        &test_db,
        "/help/keyboardshortcut/?keys=%5B%7B%22keys%22%3A%5B1%5D%7D%5D",
        Some(ALICE),
    )
    .await;
    assert_eq!(fallback_reason(&response), "an unusual keyboard shortcut");
    // No keys, or empty ones: PHP's `Aphront400Response`, as a page and to
    // a workflow.
    for path in [
        "/help/keyboardshortcut/",
        "/help/keyboardshortcut/?keys=",
        "/help/keyboardshortcut/?__wflow__=true&__ajax__=true&__metablock__=2",
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(text(response).await, "400 Bad Request", "{path}");
    }
    test_db.drop_databases().await;
}

#[tokio::test]
async fn project_description_details_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_project`.project_transaction (phid, authorPHID, objectPHID, \
               viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, oldValue, \
               newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             ('PHID-XACT-PROJ-descr001', '{BOB_PHID}', 'PHID-PROJ-alpha', 'public', \
               '{BOB_PHID}', NULL, 0, 'core:customfield', 'null', '\"A <b>team</b>.\"', \
               '{{\"source\":\"web\"}}', \
               '{{\"customfield:key\":\"std:project:internal:description\"}}', 1, 1), \
             ('PHID-XACT-PROJ-name0002', '{BOB_PHID}', 'PHID-PROJ-alpha', 'public', \
               '{BOB_PHID}', NULL, 0, 'project:name', '\"A\"', '\"B\"', \
               '{{\"source\":\"web\"}}', '{{}}', 1, 1), \
             ('PHID-XACT-PROJ-hidden01', '{BOB_PHID}', 'PHID-PROJ-alpha', '{BOB_PHID}', \
               '{BOB_PHID}', NULL, 0, 'core:customfield', 'null', '\"x\"', \
               '{{\"source\":\"web\"}}', \
               '{{\"customfield:key\":\"std:project:internal:description\"}}', 1, 1)"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/transactions/detail/PHID-XACT-PROJ-descr001/",
        &[
            "<title>Change Details</title>",
            r#"<a href="/tag/alpha/" class="phui-crumb-view"><span class="phui-crumb-name"> #alpha</span> </a>"#,
            r#"<div class="prose-diff">A &lt;b&gt;team&lt;/b&gt;.</div>"#,
            r#"<a href="/tag/alpha/" class="button button-grey" name="__cancel__" data-sigil="jx-workflow-button" data-meta="0_0">Continue</a>"#,
        ],
    )
    .await;
    for (phid, reason) in [
        ("PHID-XACT-PROJ-name0002", "change details not ported"),
        (
            "PHID-XACT-PROJ-hidden01",
            "transactions the viewer can't see",
        ),
    ] {
        let path = format!("/transactions/detail/{phid}/");
        let response = get(&test_db, &path, Some(ALICE)).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    let response = get(
        &test_db,
        "/transactions/detail/PHID-XACT-PROJ-missing1/",
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    test_db.drop_databases().await;
}

#[tokio::test]
async fn project_policy_explanations_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    assert_page_contains(
        &test_db,
        "/policy/explain/PHID-PROJ-alpha/view/",
        &[
            "<title>Policy Details: Alpha &lt;i&gt;</title>",
            r#"<span class="phui-policy-section-view-header-text">Special Rules</span></div><div class="phui-policy-section-view-body"><p>This object has special rules which override normal object policy rules:</p><ul class="remarkup-list"><li class="remarkup-list-item">Members of a project can always view it.</li></ul>"#,
            r#"<span class="visual-only phui-icon-view phui-font-fa fa-briefcase bluegrey""#,
            "<p><strong>Can View:</strong> All Users</p>",
            r#"<a href="/tag/alpha/" class="button button-grey" name="__cancel__" data-sigil="jx-workflow-button" data-meta="0_0">Done</a>"#,
        ],
    )
    .await;
    let edit = text(
        get(
            &test_db,
            "/policy/explain/PHID-PROJ-alpha/edit/",
            Some(ALICE),
        )
        .await,
    )
    .await;
    assert!(
        edit.contains("<strong>Can Edit:</strong> All Users"),
        "{edit}"
    );
    assert!(!edit.contains("Special Rules"), "{edit}");
    let join = text(
        get(
            &test_db,
            "/policy/explain/PHID-PROJ-alpha/join/",
            Some(ALICE),
        )
        .await,
    )
    .await;
    assert!(
        join.contains("Users who can edit a project can always join it."),
        "{join}"
    );
    // PHP's pages open it with a workflow request: the dialog alone.
    for path in [
        "/policy/explain/PHID-PROJ-alpha/view/?__wflow__=true&__ajax__=true&__metablock__=2",
        "/policy/explain/PHID-APPS-PhabricatorDifferentialApplication/view/?__wflow__=true\
         &__ajax__=true&__metablock__=2",
    ] {
        let response = get(&test_db, path, Some(ALICE_MODERN)).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let answer = text(response).await;
        assert!(
            answer.starts_with("for (;;);{\"error\":null,\"payload\":{\"dialog\":")
                && answer.contains("aphront-dialog-view-standalone"),
            "{path}: {answer}"
        );
    }
    // Unknown capabilities are PHP's 404 page, in a workflow too.
    let response = get(
        &test_db,
        "/policy/explain/PHID-PROJ-alpha/nope/?__wflow__=true&__ajax__=true&__metablock__=2",
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = get(
        &test_db,
        "/policy/explain/PHID-PROJ-alpha/nope/",
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    test_db.drop_databases().await;
}

/// The number of rows of `table` (`<database>.<table>`, without the
/// namespace).
async fn row_count(test_db: &TestDatabase, table: &str) -> i64 {
    let sql = format!(
        "SELECT COUNT(*) AS n FROM `{}_{table}",
        test_db.database().namespace()
    )
    .replacen('.', "`.", 1);
    let row = phab_db::sqlx::query(&sql)
        .fetch_one(test_db.database().pool())
        .await
        .unwrap();
    phab_db::rows::int(&row, "n").unwrap()
}

/// Everything a forged post could write: transactions, comments, drafts,
/// edges and the revision itself.
async fn writable_rows(test_db: &TestDatabase) -> Vec<i64> {
    let mut counts = Vec::new();
    for table in [
        "differential.differential_transaction",
        "differential.differential_transaction_comment",
        "differential.differential_reviewer",
        "draft.draft_versioneddraft",
        "project.edge",
        "project.project_transaction",
        "worker.worker_activetask",
    ] {
        counts.push(row_count(test_db, table).await);
    }
    counts
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn invalid_csrf_tokens_get_php_exception_and_write_nothing() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    let before = writable_rows(&test_db).await;
    let modified = |test_db: &TestDatabase| {
        let sql = format!(
            "SELECT dateModified FROM `{}_differential`.differential_revision WHERE id = 1",
            test_db.database().namespace()
        );
        let pool = test_db.database().pool().clone();
        async move {
            let row = phab_db::sqlx::query(&sql).fetch_one(&pool).await.unwrap();
            phab_db::rows::int(&row, "dateModified").unwrap()
        }
    };
    let revision_modified = modified(&test_db).await;
    let path = "/differential/revision/edit/1/comment/";
    let comment = [
        ("editengine.actions", r#"[{"type":"accept","value":true}]"#),
        ("comment", "Forged."),
        ("comment_metadata", "{}"),
    ];

    // A forged comment: `PhabricatorDefaultRequestExceptionHandler`'s
    // dialog (500), in the page of the revision's controller.
    let mut forged = vec![("__form__", "1"), ("__csrf__", "B@forged")];
    forged.extend_from_slice(&comment);
    let response = post(&test_db, path, &forged, None).await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(response.headers()["x-phab-style"], "phabricator");
    let page = text(response).await;
    for expected in [
        "<title>Unhandled Exception (&quot;AphrontMalformedRequestException&quot;)</title>",
        r#"<a href="/differential/" class="phui-crumb-view phui-crumb-has-icon">"#,
        r#"class="aphront-dialog-view aphront-exception-dialog""#,
        "<div class=\"exception-message\">You are trying to save some data to permanent \
         storage, but the request your browser made included an incorrect token. Reload the \
         page and try again. You may need to clear your cookies.\nThis was a Web request.\nThis \
         request had an invalid CSRF token.</div>",
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }
    // A page load's dialog has no button.
    assert!(!page.contains("__cancel__"), "{page}");

    // Without a token (nor a header): "no CSRF token". A token in the
    // header, when the field is empty, is the one checked, as PHP does.
    let mut untokened = vec![("__form__", "1")];
    untokened.extend_from_slice(&comment);
    let page = text(post(&test_db, path, &untokened, None).await).await;
    assert!(page.contains("This request had no CSRF token."), "{page}");
    let page = text(post(&test_db, path, &untokened, Some("B@forged")).await).await;
    assert!(
        page.contains("This request had an invalid CSRF token."),
        "{page}"
    );

    // A preview, an Ajax request without a workflow:
    // `PhabricatorAjaxRequestExceptionHandler`'s error.
    let mut preview = vec![
        ("__form__", "1"),
        ("__ajax__", "true"),
        ("__preview__", "1"),
        ("__csrf__", "B@forged"),
    ];
    preview.extend_from_slice(&comment);
    let response = post(&test_db, path, &preview, None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = text(response).await;
    let answer: serde_json::Value =
        serde_json::from_str(body.strip_prefix("for (;;);").expect("a shielded answer")).unwrap();
    assert_eq!(answer["payload"], serde_json::Value::Null);
    assert_eq!(answer["error"]["code"], "AphrontMalformedRequestException");
    assert!(
        answer["error"]["info"]
            .as_str()
            .unwrap()
            .ends_with("\nThis was an Ajax request.\nThis request had an invalid CSRF token."),
        "{answer}"
    );

    // A workflow request: the dialog in `{"dialog": ...}`, with a "Close"
    // button.
    let join = [
        ("__wflow__", "true"),
        ("__ajax__", "true"),
        ("__metablock__", "3"),
        ("__form__", "1"),
        ("__dialog__", "1"),
        ("__csrf__", "B@forged"),
    ];
    let response = post(&test_db, "/project/update/2/join/", &join, None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let dialog = ajax_dialog(response).await;
    for expected in [
        "aphront-dialog-view aphront-exception-dialog aphront-dialog-view-standalone",
        "Unhandled Exception (&quot;AphrontMalformedRequestException&quot;)",
        "This was an Ajax request.",
        r#"name="__cancel__" data-sigil="jx-workflow-button" data-meta="3_"#,
        ">Close</a>",
    ] {
        assert!(dialog.contains(expected), "{expected}\n{dialog}");
    }

    // The modern style draws the exception with its templates.
    let response = post_as(
        &test_db,
        path,
        ALICE_MODERN,
        ("application/x-www-form-urlencoded", &forged),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(
        text(response)
            .await
            .contains("<h1>Invalid Request (CSRF)</h1>")
    );

    // None of these wrote anything.
    assert_eq!(writable_rows(&test_db).await, before);
    assert_eq!(modified(&test_db).await, revision_modified);

    // With a valid token, the same comment is written: the forms above
    // were refused for their token alone.
    let token = alice_csrf_token(&test_db).await;
    let mut valid = vec![("__form__", "1"), ("__csrf__", token.as_str())];
    valid.extend_from_slice(&comment[1..]);
    valid.push(("editengine.actions", "[]"));
    let response = post(&test_db, path, &valid, None).await;
    assert_ne!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    test_db.drop_databases().await;
}

/// What a file's edit could write: edges, transactions, its row.
async fn file_writes(test_db: &TestDatabase) -> (i64, i64, Vec<String>) {
    (
        row_count(test_db, "file.edge").await,
        row_count(test_db, "file.file_transaction").await,
        rows(
            test_db,
            "SELECT CONCAT(dateModified) AS line FROM `{ns}_file`.file",
        )
        .await,
    )
}

/// Muting a file: `PhabricatorFileEditor` refuses the edge transaction
/// (`validateEditParameters()`, before it writes), and PHP shows the
/// structure exception; and the order page of a search engine, loaded
/// rather than posted: the missing token's exception, in Search's crumbs.
#[tokio::test]
async fn file_mutes_and_order_page_loads_get_php_exceptions() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_file`.file (id, phid, name, mimeType, byteSize, storageEngine, \
               storageFormat, storageHandle, dateCreated, dateModified, authorPHID, secretKey, \
               metadata, mailKey, viewPolicy, isPartial, isDeleted, ttl, isExplicitUpload) VALUES \
             (1, 'PHID-FILE-mute', 'one.txt', 'text/plain', 1, 'blob', 'raw', '1', 1, 1, \
               NULL, 'keymutexxxxxxxxxxxxx', '{}', 'k', 'users', 0, 0, NULL, 1)",
        )
        .await;
    let before = file_writes(&test_db).await;
    let token = alice_csrf_token(&test_db).await;
    let path = "/subscriptions/mute/PHID-FILE-mute/";
    let message = "Attempting to apply a transaction (of class \
                   &quot;PhabricatorFileTransaction&quot;, with type &quot;core:edge&quot;) \
                   which has not been constructed correctly: Transaction has type \
                   &quot;core:edge&quot;, but that transaction type is not supported by this \
                   editor (PhabricatorFileEditor).";

    // The dialog's form, posted as a page.
    let form = [("__form__", "1"), ("__csrf__", token.as_str())];
    let response = post(&test_db, path, &form, None).await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let page = text(response).await;
    for expected in [
        "<title>Unhandled Exception \
         (&quot;PhabricatorApplicationTransactionStructureException&quot;)</title>",
        &format!("<div class=\"exception-message\">{message}</div>"),
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }

    // From the file's page: the exception's dialog, with "Close".
    let workflow = [
        ("__form__", "1"),
        ("__csrf__", token.as_str()),
        ("__wflow__", "true"),
        ("__ajax__", "true"),
        ("__metablock__", "1"),
    ];
    let response = post(&test_db, path, &workflow, None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let dialog = ajax_dialog(response).await;
    for expected in [
        "aphront-dialog-view aphront-exception-dialog aphront-dialog-view-standalone",
        "Unhandled Exception (&quot;PhabricatorApplicationTransactionStructureException&quot;)",
        message,
        r#"data-sigil="jx-workflow-button" data-meta="1_0">Close</a>"#,
    ] {
        assert!(dialog.contains(expected), "{expected}\n{dialog}");
    }

    // A forged token: never the editor's exception (the token's, which
    // PHP draws).
    let forged = [("__form__", "1"), ("__csrf__", "B@forged")];
    let response = post(&test_db, path, &forged, None).await;
    assert_ne!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!text(response).await.contains("StructureException"));
    assert_eq!(file_writes(&test_db).await, before);

    // The order page, loaded.
    let response = get(
        &test_db,
        "/search/order/DifferentialRevisionSearchEngine/",
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let page = text(response).await;
    for expected in [
        "<title>Unhandled Exception (&quot;AphrontMalformedRequestException&quot;)</title>",
        r#"<a href="/search/" class="phui-crumb-view phui-crumb-has-icon">"#,
        "You may need to clear your cookies.\nThis was a Web request.\nThis request had no \
         CSRF token.</div>",
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }
    assert_eq!(
        rows(
            &test_db,
            "SELECT CONCAT(id) AS line FROM `{ns}_search`.search_namedquery"
        )
        .await,
        Vec::<String>::new()
    );
    test_db.drop_databases().await;
}

/// The form of forms (`PhabricatorEditEngineConfigurationEditEngine`),
/// with the error PHP shows on it.
#[tokio::test]
async fn edit_engine_forms_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_search`.search_editengineconfiguration (id, phid, engineKey, \
               builtinKey, name, viewPolicy, properties, isDisabled, isDefault, dateCreated, \
               dateModified, isEdit, createOrder, editOrder, subtype) VALUES \
             (2, 'PHID-FORM-2', 'differential.revision', NULL, 'Edit <Form>', 'users', \
               '{\"preamble\":\"Read me.\"}', 0, 0, 1, 1, 1, 0, 0, 'default')",
        )
        .await;
    // The forms of revision forms are for the application's editors,
    // administrators.
    record_setup_issues(&test_db, "[]", NOW - 10).await;
    test_db
        .execute("UPDATE `{ns}_user`.user SET isAdmin = 1 WHERE userName = 'alice'")
        .await;
    assert_page_contains(
        &test_db,
        "/transactions/editengine/differential.revision/edit/2/",
        &[
            "<title>Edit Form 2: Edit &lt;Form&gt;</title>",
            r#"<a href="/transactions/editengine/differential.revision/view/2/" class="phui-crumb-view"><span class="phui-crumb-name"> Form 2</span> </a>"#,
            r#"<div class="phui-button-text">Configure Form</div>"#,
            r#"<form class="" action="/transactions/editengine/differential.revision/edit/2/" method="POST">"#,
            r#"<input type="text" name="name" value="Edit &lt;Form&gt;" id="UQ0_12" />"#,
            "\nRead me.</textarea>",
            r"\/policy\/edit\/object\/PHID-FORM-2\/",
            r#"<button type="submit" name="__submit__">Save Changes</button>"#,
            r"\/transactions\/editengine\/differential.revision\/edit\/2\/parameters\/",
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/transactions/editengine/differential.revision/edit/",
        &[
            "<title>Create Form</title>",
            r#"<input type="text" name="name" id="UQ0_12" />"#,
            r"\/policy\/edit\/type\/FORM\/",
            r#"<button type="submit" name="__submit__">Create New Form</button>"#,
            r"\/transactions\/editengine\/differential.revision\/edit\/parameters\/",
        ],
    )
    .await;
    let response = get(
        &test_db,
        "/transactions/editengine/differential.revision/edit/?name=x",
        Some(ALICE),
    )
    .await;
    assert_eq!(fallback_reason(&response), "edit forms with parameters");
    // A form renamed to nothing: the form again with PHP's error, nothing
    // written.
    let fields = [
        ("editEngine", "true"),
        ("name", ""),
        ("preamble", "Keep <this>."),
        ("preamble_metadata", "{}"),
        ("policy.view", "users"),
    ];
    let response = post_as_alice(
        &test_db,
        "/transactions/editengine/differential.revision/edit/2/",
        &fields,
    )
    .await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    for expected in [
        r#"<div class="phui-info-view-body">Form name is required.</div></div><form class="" action="/transactions/editengine/differential.revision/edit/2/" method="POST">"#,
        r#">Name<span class="aphront-form-error">Required</span></label>"#,
        r#"<input type="text" name="name" value="" id="UQ0_12" />"#,
        "\nKeep &lt;this&gt;.</textarea>",
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }
    assert_eq!(
        rows(
            &test_db,
            "SELECT name AS line FROM `{ns}_search`.search_editengineconfiguration"
        )
        .await,
        ["Edit <Form>"]
    );
    test_db.drop_databases().await;
}

/// The URI form of Diffusion (`DiffusionURIEditEngine`), with the errors
/// PHP shows on it.
#[tokio::test]
async fn uri_forms_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_repositories(&test_db).await;
    test_db
        .execute(
            "INSERT INTO `{ns}_repository`.repository_uri (id, phid, repositoryPHID, uri, \
               ioType, displayType, isDisabled, dateCreated, dateModified) VALUES \
             (101, 'PHID-RURI-observe', 'PHID-REPO-parity', 'https://example.com/a.git', \
               'observe', 'default', 0, 1, 1), \
             (102, 'PHID-RURI-mirror', 'PHID-REPO-parity', 'git@example.com:b.git', \
               'mirror', 'always', 0, 1, 1)",
        )
        .await;
    // The confirmation of `uri/disable/<id>/` as its controller's page.
    assert_page_contains(
        &test_db,
        "/diffusion/1/uri/disable/101/",
        &[
            "<title>Disable URI</title>",
            r#"<span class="phui-crumb-view phabricator-last-crumb"><span class="phui-crumb-name"> Disable URI</span> </span></div><form action="/diffusion/1/uri/disable/101/" method="POST" class="aphront-dialog-view " role="dialog" data-sigil="jx-dialog">"#,
            r#"<div class="aphront-dialog-body grouped"><p class="aphront-dialog-view-paragraph">Disable this URI? It will no longer be observed, fetched, mirrored, served or shown to users.</p></div><div class="aphront-dialog-tail grouped"><button name="__submit__" type="submit" data-sigil="__default__" data-meta="0_0">Disable URI</button><a href="/diffusion/1/uri/view/101/" class="button button-grey" name="__cancel__" data-sigil="jx-workflow-button" data-meta="0_1">Cancel</a></div></form>"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/diffusion/1/uri/edit/102/",
        &[
            "<title>Edit Repository URI 102</title>",
            r#"<a href="/diffusion/1/uri/view/102/" class="phui-crumb-view"><span class="phui-crumb-name"> URI 102</span> </a>"#,
            r#"<div class="phui-header-col3"></div>"#,
            r#"<div class="aphront-form-instructions"><div class="phabricator-remarkup"><p>Provide the URI of a Git repository."#,
            "<th>Example Git URIs</th>",
            r#">URI<span class="aphront-form-error aphront-form-required">Required</span></label>"#,
            r#"<input type="text" name="uri" value="git@example.com:b.git""#,
            r#"<option selected="selected" value="mirror">Mirror: Push a copy to a remote.</option>"#,
            r#"<option selected="selected" value="always">Visible: Show as a clone URI.</option>"#,
        ],
    )
    .await;
    // Observing two remotes: the form again, "Invalid" on the I/O type.
    let fields = [
        ("editEngine", "true"),
        ("uri", "git@example.com:b.git"),
        ("io", "observe"),
        ("display", "always"),
    ];
    let response = post_as_alice(&test_db, "/diffusion/1/uri/edit/102/", &fields).await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    for expected in [
        r#"<div class="phui-info-view-body">You can not set this URI to use Observe IO because another URI"#,
        r#">I/O Type<span class="aphront-form-error">Invalid</span></label>"#,
        r#"<label class="aphront-form-label" for="UQ0_0">URI</label>"#,
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }
    assert_eq!(
        rows(
            &test_db,
            "SELECT ioType AS line FROM `{ns}_repository`.repository_uri WHERE id = 102"
        )
        .await,
        ["mirror"]
    );
    test_db.drop_databases().await;
}

/// The forms of identities, commits and build plans, and the errors PHP
/// shows on the identity and plan forms.
#[tokio::test]
async fn identity_commit_and_plan_forms_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_repositories(&test_db).await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_repository`.repository_identity (id, phid, identityNameHash, \
               identityNameRaw, identityNameEncoding, automaticGuessedUserPHID, \
               manuallySetUserPHID, currentEffectiveUserPHID, authorPHID, dateCreated, \
               dateModified) VALUES \
             (4, 'PHID-RIDT-four', 'h', 'Someone <someone@example.com>', 'utf8', NULL, \
               '{ALICE_PHID}', '{ALICE_PHID}', '{ALICE_PHID}', 1, 1); \
             INSERT INTO `{{ns}}_harbormaster`.harbormaster_buildplan (id, phid, name, \
               planStatus, dateCreated, dateModified, planAutoKey, viewPolicy, editPolicy, \
               properties) VALUES \
             (1, 'PHID-HMCP-try', 'Try <b>', 'active', 1, 1, NULL, 'users', 'users', '[]')"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/diffusion/identity/edit/4/",
        &[
            "<title>Edit Identity: Someone &lt;someone@example.com&gt;</title>",
            r#"<a href="/diffusion/identity/view/4/" class="phui-crumb-view"><span class="phui-crumb-name"> Edit Identity</span> </a>"#,
            r#"<input type="hidden" name="manuallySetUserPHID[]" value="PHID-USER-smtgbo5evsea6efnaz7m" />"#,
            r#"<input type="hidden" name="manuallySetUserPHID.initial[]" value="PHID-USER-smtgbo5evsea6efnaz7m" />"#,
            r"\/typeahead\/class\/DiffusionIdentityAssigneeDatasource\/",
        ],
    )
    .await;
    // A project as the assignee: the form again with PHP's error.
    let fields = [
        ("editEngine", "true"),
        ("manuallySetUserPHID[]", "PHID-PROJ-nope"),
        ("manuallySetUserPHID.initial[]", ALICE_PHID),
    ];
    let response = post_as_alice(&test_db, "/diffusion/identity/edit/4/", &fields).await;
    // The project doesn't exist: its token is PHP's to draw.
    assert_eq!(
        fallback_reason(&response),
        "tokens of projects the viewer can't see"
    );
    assert_page_contains(
        &test_db,
        "/diffusion/commit/edit/1/",
        &[
            "<title>Edit Commit: R1:9f1c2e3d4b5a</title>",
            r#"<label class="aphront-form-label" for="UQ0_0">Auditors</label>"#,
            r"\/typeahead\/class\/DiffusionAuditorDatasource\/",
            r#"<input name="subscriberPHIDs" class="jx-tokenizer-input""#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/harbormaster/plan/edit/1/",
        &[
            "Edit Build Plan: Try &lt;b&gt;</title>",
            r#"<a href="/harbormaster/plan/1/" class="phui-crumb-view"><span class="phui-crumb-name"> Edit Build Plan</span> </a>"#,
            r#">Name<span class="aphront-form-error aphront-form-required">Required</span></label>"#,
            r#"name="policy.edit" value="users" />"#,
        ],
    )
    .await;
    // A plan renamed to nothing: the form again, nothing written.
    let fields = [
        ("editEngine", "true"),
        ("name", ""),
        ("policy.view", "users"),
        ("policy.edit", "users"),
    ];
    let response = post_as_alice(&test_db, "/harbormaster/plan/edit/1/", &fields).await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    for expected in [
        r#"<div class="phui-info-view-body">You must choose a name for your build plan.</div>"#,
        r#">Name<span class="aphront-form-error">Required</span></label>"#,
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }
    assert_eq!(
        rows(
            &test_db,
            "SELECT name AS line FROM `{ns}_harbormaster`.harbormaster_buildplan"
        )
        .await,
        ["Try <b>"]
    );

    creation_forms(&test_db).await;
    test_db.drop_databases().await;
}

/// The creation forms of identities and build plans in the Phabricator
/// style.
async fn creation_forms(test_db: &TestDatabase) {
    // New identities: the form, then PHP's exception (an identity needs a
    // name), nothing written.
    assert_page_contains(
        test_db,
        "/diffusion/identity/edit/",
        &[
            "Create Identity</title>",
            r#"<form class="" action="/diffusion/identity/edit/" method="POST">"#,
            r#"<button type="submit" name="__submit__">Create Identity</button>"#,
        ],
    )
    .await;
    let fields = [
        ("editEngine", "true"),
        ("manuallySetUserPHID[]", ALICE_PHID),
    ];
    let response = post_as_alice(test_db, "/diffusion/identity/edit/", &fields).await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let page = text(response).await;
    assert!(
        page.contains("#1048: Column &#039;authorPHID&#039; cannot be null"),
        "{page}"
    );
    assert_eq!(
        rows(
            test_db,
            "SELECT CAST(COUNT(*) AS CHAR) AS line FROM `{ns}_repository`.repository_identity"
        )
        .await,
        ["1"]
    );

    // New build plans, which administrators create.
    let response = post_as_alice(
        test_db,
        "/harbormaster/plan/edit/",
        &[
            ("editEngine", "true"),
            ("name", "Nightly"),
            ("policy.view", "users"),
            ("policy.edit", "users"),
        ],
    )
    .await;
    // PHP's policy exception, before anything is written.
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(
        page.contains("<title>You Shall Not Pass: Unknown Object (????)</title>"),
        "{page}"
    );
    assert_eq!(
        rows(
            test_db,
            "SELECT CAST(COUNT(*) AS CHAR) AS line FROM `{ns}_harbormaster`.harbormaster_buildplan \
             WHERE name = 'Nightly'"
        )
        .await,
        ["0"]
    );
    record_setup_issues(test_db, "[]", NOW - 10).await;
    test_db
        .execute("UPDATE `{ns}_user`.user SET isAdmin = 1 WHERE userName = 'alice'")
        .await;
    assert_page_contains(
        test_db,
        "/harbormaster/plan/edit/",
        &[
            "Create Build Plan</title>",
            r#"name="policy.view" value="users" />"#,
            r#"name="policy.edit" value="admin" />"#,
        ],
    )
    .await;
    let response = post_as_alice(
        test_db,
        "/harbormaster/plan/edit/",
        &[
            ("editEngine", "true"),
            ("name", "Nightly"),
            ("policy.view", "users"),
            ("policy.edit", "admin"),
        ],
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        rows(
            test_db,
            "SELECT CONCAT_WS(' ', t.transactionType, t.newValue, t.metadata LIKE '%core.default%') \
               AS line \
             FROM `{ns}_harbormaster`.harbormaster_buildplantransaction t \
             JOIN `{ns}_harbormaster`.harbormaster_buildplan p ON p.phid = t.objectPHID \
             WHERE p.name = 'Nightly' ORDER BY t.id"
        )
        .await,
        [
            "core:create null 0",
            "harbormaster:name \"Nightly\" 0",
            "core:view-policy \"users\" 1",
            "core:edit-policy \"admin\" 1",
        ]
    );
}

/// A page of the modern style: `200 OK`, the Rust layout, no fallback,
/// and every `expected` piece.
async fn assert_modern_page(response: Response, what: &str, expected: &[&str]) -> String {
    let status = response.status();
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert!(response.headers().get("x-phab-style").is_none(), "{what}");
    let page = text(response).await;
    assert_eq!(status, StatusCode::OK, "{what}: {reason:?} {page}");
    assert!(page.contains("site-header"), "{what}: {page}");
    for expected in expected {
        assert!(page.contains(expected), "{what}: {expected}\n{page}");
    }
    page
}

/// The dashboard, panel, portal and menu item forms in the modern style:
/// the query panel forms, and PHP's validation errors drawn on the form
/// with the posted values (escaped), nothing written.
#[tokio::test]
#[expect(clippy::too_many_lines, reason = "each form of one fixture")]
async fn dashboard_forms_and_their_errors_render_in_the_modern_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_dashboards(&test_db).await;
    test_db
        .execute(
            "INSERT INTO `{ns}_search`.search_namedquery (userPHID, engineClassName, \
               queryName, queryKey, dateCreated, dateModified, isBuiltin, isDisabled, sequence) \
             VALUES ('scope.global', 'HeraldRuleSearchEngine', 'Zebra <Rules>', 'zebra0000000', \
               1, 1, 0, 0, 0)",
        )
        .await;
    let modern = |path: &'static str| {
        let test_db = &test_db;
        async move { get(test_db, path, Some(ALICE_MODERN)).await }
    };
    assert_modern_page(
        modern("/dashboard/panel/edit/?panelType=query").await,
        "query panel creation",
        &[
            r#"<select id="dashboard-class" name="class">"#,
            r#"<option value="DifferentialRevisionSearchEngine">Differential Revisions</option>"#,
            r#"<option value="" selected>(None)</option>"#,
            r#"<optgroup label="Herald Rules">"#,
            r#"<option value="zebra0000000">Zebra &#60;Rules&#62;</option>"#,
            r#"<input type="hidden" name="panelType" value="query">"#,
            r#"<button type="submit">Create Panel</button>"#,
        ],
    )
    .await;
    let page = assert_modern_page(
        modern("/dashboard/panel/edit/2/").await,
        "query panel",
        &[
            r#"<option value="DifferentialRevisionSearchEngine" selected>Differential Revisions</option>"#,
            r#"name="limit" value="""#,
        ],
    )
    .await;
    // The engine's own "all" is the one selected, not Herald's.
    let selected = page.matches(r#"<option value="all" selected>"#).count();
    assert_eq!(selected, 1, "{page}");
    let revisions = page.find(r#"<optgroup label="Differential Revisions">"#);
    let all = page.find(r#"<option value="all" selected>"#);
    let herald = page.find(r#"<optgroup label="Herald Rules">"#);
    assert!(revisions < all && (herald.is_none() || herald > all || herald < revisions));

    let token = alice_csrf_token(&test_db).await;
    let form = "application/x-www-form-urlencoded";
    let post_modern = |path: &'static str, fields: Vec<(&'static str, String)>| {
        let test_db = &test_db;
        async move {
            let pairs: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
            post_as(test_db, path, ALICE_MODERN, (form, &pairs), None).await
        }
    };
    let base = |extra: &[(&'static str, &str)]| {
        let mut fields = vec![
            ("__csrf__", token.clone()),
            ("__form__", "1".to_owned()),
            ("editEngine", "true".to_owned()),
        ];
        fields.extend(extra.iter().map(|(key, value)| (*key, (*value).to_owned())));
        fields
    };
    // A dashboard renamed to nothing.
    let fields = base(&[
        ("name", ""),
        ("icon", "fa-book"),
        ("layout", "layout-mode-half-and-half"),
        ("policy.view", "users"),
        ("policy.edit", "users"),
    ]);
    assert_modern_page(
        post_modern("/dashboard/edit/1/", fields).await,
        "dashboard error",
        &[
            "<ul class=\"errors\" role=\"alert\">\n  <li>Dashboards must have a name.</li>",
            r#"Name <span class="error">Invalid</span></label>"#,
            r#"<option value="fa-book" selected>Knowledge</option>"#,
            r#"<option value="layout-mode-half-and-half" selected>"#,
        ],
    )
    .await;
    // A text panel created without a name: its posted text, escaped.
    let fields = base(&[
        ("panelType", "text"),
        ("name", ""),
        ("text", "Some <i>text</i>"),
        ("text_metadata", "{}"),
        ("policy.view", "users"),
        ("policy.edit", ALICE_PHID),
    ]);
    let page = assert_modern_page(
        post_modern("/dashboard/panel/edit/", fields).await,
        "panel error",
        &[
            "<li>Panels must have a title.</li>",
            r#"<input type="hidden" name="panelType" value="text">"#,
            ">Some &#60;i&#62;text&#60;/i&#62;</textarea>",
        ],
    )
    .await;
    assert!(!page.contains("<i>text</i>"), "{page}");
    // A query panel with a negative limit: the limit's error.
    let fields = base(&[
        ("name", "Revisions"),
        ("class", "DifferentialRevisionSearchEngine"),
        ("key", "all"),
        ("limit", "-3"),
        ("policy.view", "users"),
        ("policy.edit", "users"),
    ]);
    assert_modern_page(
        post_modern("/dashboard/panel/edit/2/", fields).await,
        "query panel error",
        &[
            "<li>Query result limit must be empty, or at least 1.</li>",
            r#"Limit <span class="error">Invalid</span>"#,
            r#"name="limit" value="-3""#,
        ],
    )
    .await;
    // A portal link without a name, to a URI PHP doesn't take.
    let fields = base(&[
        ("name", ""),
        ("uri", "javascript:x"),
        ("tooltip", "<b>"),
        ("icon", "feed"),
    ]);
    assert_modern_page(
        post_modern("/portal/view/1/new/global/link/", fields).await,
        "menu item error",
        &[
            "<li>You must choose a link name.</li>",
            "<li>URI &#34;javascript:x&#34; is not a valid link URI.",
            r#"Name <span class="error">Required</span></label>"#,
            r#"URI <span class="error">Invalid</span></label>"#,
            r#"value="&#60;b&#62;""#,
        ],
    )
    .await;
    let names = rows(
        &test_db,
        "SELECT CONCAT((SELECT GROUP_CONCAT(name ORDER BY id) FROM `{ns}_dashboard`.dashboard), \
           ' / ', (SELECT COUNT(*) FROM `{ns}_dashboard`.dashboard_panel), ' / ', \
           (SELECT COUNT(*) FROM `{ns}_search`.search_profilepanelconfiguration)) AS line",
    )
    .await;
    assert_eq!(names, ["Team <b>,Old / 4 / 0"]);
    test_db.drop_databases().await;
}

/// PHP's exceptions in the modern style: an invalid CSRF token and an
/// unhandled exception are drawn as the Rust error page, nothing written.
#[tokio::test]
async fn exception_pages_render_in_the_modern_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    let before = writable_rows(&test_db).await;
    let form = "application/x-www-form-urlencoded";
    let forged = [
        ("__form__", "1"),
        ("__csrf__", "B@forged"),
        ("editengine.actions", r#"[{"type":"accept","value":true}]"#),
        ("comment", "Forged <b>."),
        ("comment_metadata", "{}"),
    ];
    let path = "/differential/revision/edit/1/comment/";
    let response = post_as(&test_db, path, ALICE_MODERN, (form, &forged), None).await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(response.headers().get(FALLBACK_HEADER).is_none());
    let page = text(response).await;
    for expected in [
        "site-header",
        "<h1>Invalid Request (CSRF)</h1>",
        "This request had an invalid CSRF token.",
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }
    // Workflow requests, which the modern pages don't make, stay PHP's.
    let ajax: Vec<(&str, &str)> = forged
        .iter()
        .copied()
        .chain([("__wflow__", "true"), ("__ajax__", "true")])
        .collect();
    let response = post_as(&test_db, path, ALICE_MODERN, (form, &ajax), None).await;
    assert!(response.headers().get(FALLBACK_HEADER).is_some());
    assert_eq!(writable_rows(&test_db).await, before);

    // A new identity, which PHP can't save: its exception, after a valid
    // token only.
    let fields = [
        ("editEngine", "true"),
        ("manuallySetUserPHID[]", ALICE_PHID),
    ];
    let path = "/diffusion/identity/edit/";
    let response = post_as_alice_in(&test_db, path, &fields, ALICE_MODERN).await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let page = text(response).await;
    for expected in [
        "site-header",
        "<h1>Unhandled Exception (&#34;AphrontQueryException&#34;)</h1>",
        "#1048: Column &#39;authorPHID&#39; cannot be null",
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }
    let forged = [
        ("__form__", "1"),
        ("__csrf__", "B@forged"),
        ("editEngine", "true"),
        ("manuallySetUserPHID[]", ALICE_PHID),
    ];
    let response = post_as(&test_db, path, ALICE_MODERN, (form, &forged), None).await;
    let page = text(response).await;
    assert!(page.contains("<h1>Invalid Request (CSRF)</h1>"), "{page}");
    assert_eq!(
        rows(
            &test_db,
            "SELECT CAST(COUNT(*) AS CHAR) AS line FROM `{ns}_repository`.repository_identity"
        )
        .await,
        ["0"]
    );
    test_db.drop_databases().await;
}

/// The edit engine, plan, URI and identity forms in the modern style:
/// the creation forms, and PHP's validation errors drawn on the form,
/// nothing written.
#[tokio::test]
#[expect(clippy::too_many_lines, reason = "each form of one fixture")]
async fn edit_forms_and_their_errors_render_in_the_modern_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_repositories(&test_db).await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_search`.search_editengineconfiguration (id, phid, engineKey, \
               builtinKey, name, viewPolicy, properties, isDisabled, isDefault, dateCreated, \
               dateModified, isEdit, createOrder, editOrder, subtype) VALUES \
             (2, 'PHID-FORM-2', 'differential.revision', NULL, 'Edit <Form>', 'users', \
               '{{\"preamble\":\"Read me.\"}}', 0, 0, 1, 1, 1, 0, 0, 'default'); \
             INSERT INTO `{{ns}}_repository`.repository_uri (id, phid, repositoryPHID, uri, \
               ioType, displayType, isDisabled, dateCreated, dateModified) VALUES \
             (102, 'PHID-RURI-mirror', 'PHID-REPO-parity', 'git@example.com:b.git', \
               'mirror', 'always', 0, 1, 1); \
             INSERT INTO `{{ns}}_repository`.repository_identity (id, phid, identityNameHash, \
               identityNameRaw, identityNameEncoding, automaticGuessedUserPHID, \
               manuallySetUserPHID, currentEffectiveUserPHID, authorPHID, dateCreated, \
               dateModified) VALUES \
             (4, 'PHID-RIDT-four', 'h', 'Someone <someone@example.com>', 'utf8', NULL, \
               '{ALICE_PHID}', '{ALICE_PHID}', '{ALICE_PHID}', 1, 1); \
             INSERT INTO `{{ns}}_harbormaster`.harbormaster_buildplan (id, phid, name, \
               planStatus, dateCreated, dateModified, planAutoKey, viewPolicy, editPolicy, \
               properties) VALUES \
             (1, 'PHID-HMCP-try', 'Try <b>', 'active', 1, 1, NULL, 'users', 'users', '[]')"
        ))
        .await;
    record_setup_issues(&test_db, "[]", NOW - 10).await;
    test_db
        .execute("UPDATE `{ns}_user`.user SET isAdmin = 1 WHERE userName = 'alice'")
        .await;
    let post = |path: &'static str, fields: &'static [(&'static str, &'static str)]| {
        let test_db = &test_db;
        async move { post_as_alice_in(test_db, path, fields, ALICE_MODERN).await }
    };
    let modern = |path: &'static str| {
        let test_db = &test_db;
        async move { get(test_db, path, Some(ALICE_MODERN)).await }
    };

    // The form of forms renamed to nothing.
    let fields = &[
        ("editEngine", "true"),
        ("name", ""),
        ("preamble", "Keep <this>."),
        ("preamble_metadata", "{}"),
        ("policy.view", "users"),
    ];
    assert_modern_page(
        post(
            "/transactions/editengine/differential.revision/edit/2/",
            fields,
        )
        .await,
        "form of forms",
        &[
            "<li>Form name is required.</li>",
            r#"Name <span class="error">Required</span></label>"#,
            ">Keep &#60;this&#62;.</textarea>",
        ],
    )
    .await;
    // Its field dialogs.
    assert_modern_page(
        modern("/transactions/editengine/differential.revision/lock/2/").await,
        "lock dialog",
        &[
            "<h1 id=\"dialog-title\">Lock / Hide Fields</h1>",
            r#"<option value="visible" selected>Visible</option>"#,
            r#"action="/transactions/editengine/differential.revision/lock/2/""#,
        ],
    )
    .await;
    assert_modern_page(
        modern("/transactions/editengine/differential.revision/reorder/2/").await,
        "reorder dialog",
        &[r#"name="keyOrder" value=""#],
    )
    .await;

    // Build plans: the creation form, an empty name.
    assert_modern_page(
        modern("/harbormaster/plan/edit/").await,
        "plan creation",
        &[
            "<h1>Create Build Plan</h1>",
            r#"<select id="plan-policy.edit" name="policy.edit">"#,
            r#"<option value="admin" selected>Administrators</option>"#,
        ],
    )
    .await;
    let fields = &[
        ("editEngine", "true"),
        ("name", ""),
        ("policy.view", "users"),
        ("policy.edit", "admin"),
    ];
    assert_modern_page(
        post("/harbormaster/plan/edit/", fields).await,
        "plan creation error",
        &["<li>You must choose a name for your build plan.</li>"],
    )
    .await;
    let fields = &[
        ("editEngine", "true"),
        ("name", ""),
        ("policy.view", "users"),
        ("policy.edit", "users"),
    ];
    assert_modern_page(
        post("/harbormaster/plan/edit/1/", fields).await,
        "plan error",
        &[
            "<h1>Edit Build Plan: Try &#60;b&#62;</h1>",
            "<li>You must choose a name for your build plan.</li>",
            r#"Name <span class="error">Required</span>"#,
        ],
    )
    .await;

    // Repository URIs: an unknown display type, a new URI without one.
    let fields = &[
        ("editEngine", "true"),
        ("uri", "git@example.com:b.git"),
        ("io", "mirror"),
        ("display", "<nope>"),
    ];
    assert_modern_page(
        post("/diffusion/1/uri/edit/102/", fields).await,
        "URI error",
        &[
            "is not a valid display setting",
            r#"Display Type <span class="error">Invalid</span>"#,
        ],
    )
    .await;
    assert_modern_page(
        modern("/diffusion/1/uri/edit/").await,
        "URI creation",
        &[
            "<h1>Create Repository URI</h1>",
            r#"<button type="submit">Create Repository URI</button>"#,
        ],
    )
    .await;
    let fields = &[
        ("editEngine", "true"),
        ("uri", ""),
        ("io", "default"),
        ("display", "default"),
    ];
    assert_modern_page(
        post("/diffusion/1/uri/edit/", fields).await,
        "URI creation error",
        &[
            "<li>A repository URI must have a nonempty URI.</li>",
            r#"URI <span class="error">Required</span>"#,
        ],
    )
    .await;

    // Identities: the creation form, an assignee who isn't a user.
    assert_modern_page(
        modern("/diffusion/identity/edit/").await,
        "identity creation",
        &["<h1>Create Identity</h1>"],
    )
    .await;
    let fields = &[
        ("editEngine", "true"),
        ("manuallySetUserPHID[]", "PHID-HMCP-try"),
    ];
    assert_modern_page(
        post("/diffusion/identity/edit/4/", fields).await,
        "identity error",
        &[r"User &#34;PHID-HMCP-try&#34; is not a valid user."],
    )
    .await;

    assert_eq!(
        rows(
            &test_db,
            "SELECT CONCAT((SELECT GROUP_CONCAT(name) FROM \
               `{ns}_search`.search_editengineconfiguration), ' / ', \
               (SELECT GROUP_CONCAT(name) FROM `{ns}_harbormaster`.harbormaster_buildplan), \
               ' / ', (SELECT GROUP_CONCAT(displayType) FROM \
               `{ns}_repository`.repository_uri WHERE builtinProtocol IS NULL), ' / ', \
               (SELECT manuallySetUserPHID FROM `{ns}_repository`.repository_identity \
               WHERE id = 4)) AS line"
        )
        .await,
        [format!("Edit <Form> / Try <b> / always / {ALICE_PHID}")]
    );
    test_db.drop_databases().await;
}

/// The dialog of an empty comment in the modern style.
#[tokio::test]
async fn refused_revision_forms_render_dialogs_in_the_modern_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    let response = post_as_alice_in(
        &test_db,
        "/differential/revision/edit/1/comment/",
        &[
            (
                "editengine.actions",
                r#"[{"type":"accept","value":true,"initialValue":null}]"#,
            ),
            ("comment", ""),
            ("comment_metadata", "{}"),
        ],
        ALICE_MODERN,
    )
    .await;
    assert_modern_page(
        response,
        "empty comment",
        &[
            "<h1 id=\"dialog-title\">Empty Comment</h1>",
            "<li>You can not post an empty comment.</li>",
            r#"<a href="/D1">Cancel</a>"#,
        ],
    )
    .await;
    test_db.drop_databases().await;
}

/// [`get()`] by a logged-out visitor of a public install, with the `Host`
/// on which PHP sets their session cookie.
async fn get_logged_out(test_db: &TestDatabase, path: &str, cookie: Option<&str>) -> Response {
    get_logged_out_with(test_db, path, cookie, false).await
}

/// [`get_logged_out()`], with Rust login on if `login`.
async fn get_logged_out_with(
    test_db: &TestDatabase,
    path: &str,
    cookie: Option<&str>,
    login: bool,
) -> Response {
    get_logged_out_configured(test_db, path, (cookie, login), &[]).await
}

/// [`get_logged_out_with()`] with the settings `more`.
async fn get_logged_out_configured(
    test_db: &TestDatabase,
    path: &str,
    (cookie, login): (Option<&str>, bool),
    more: &[(&str, serde_json::Value)],
) -> Response {
    let mut config = Config::default();
    let mut layer = serde_json::Map::from_iter([
        ("phabricator.base-uri".to_owned(), serde_json::json!(BASE)),
        (
            "security.alternate-file-domain".to_owned(),
            serde_json::json!(BASE),
        ),
        ("phabricator.timezone".to_owned(), serde_json::json!("UTC")),
        ("policy.allow-public".to_owned(), serde_json::json!(true)),
    ]);
    for (key, value) in more {
        layer.insert((*key).to_owned(), value.clone());
    }
    config.push_layer("test", layer);
    let state = Arc::new(State {
        database: test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        login: login.then(|| phab_web::login::LoginSettings::new(reqwest::Client::new(), "web-1")),
        config,
    });
    let mut request = Request::get(path).header(header::HOST, "phab-rust-1.tail153c3.ts.net");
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

/// A logged-out visitor's post of the form fields `pairs` to `path`, on a
/// public install, without any cookie (PHP makes the anonymous session).
async fn post_logged_out(test_db: &TestDatabase, path: &str, pairs: &[(&str, &str)]) -> Response {
    post_logged_out_with(test_db, path, pairs, None).await
}

/// [`post_logged_out()`] with a cookie: the anonymous session (`A/<token>`)
/// a visitor's later requests send.
async fn post_logged_out_with(
    test_db: &TestDatabase,
    path: &str,
    pairs: &[(&str, &str)],
    cookie: Option<&str>,
) -> Response {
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
            ("policy.allow-public".to_owned(), serde_json::json!(true)),
        ]),
    );
    let state = Arc::new(State {
        database: test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        login: None,
        config,
    });
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish();
    let mut request = Request::post(path)
        .header(header::HOST, "phab-rust-1.tail153c3.ts.net")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    phab_web::router::<State>()
        .layer(axum::Extension(Arc::clone(&state)))
        .with_state(state)
        .oneshot(request.body(Body::from(body)).unwrap())
        .await
        .unwrap()
}

/// On a public install the builtin forms' view policy is "public"
/// (`getMostOpenPolicy()`): a stored copy restricted to users is no longer
/// the builtin form, and the home menu's form item goes to PHP, which shows
/// visitors "(Restricted/Invalid Form)".
#[tokio::test]
async fn stored_builtin_forms_keep_their_policy_on_public_installs() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_search`.search_profilepanelconfiguration (id, phid, \
               profilePHID, menuItemKey, builtinKey, menuItemOrder, visibility, \
               menuItemProperties, dateCreated, dateModified, customPHID) VALUES \
             (30, 'PHID-PANL-30', 'PHID-APPS-PhabricatorHomeApplication', 'editengine', NULL, \
               NULL, 'visible', '{\"formKey\":\"differential.revision/default\"}', 1, 1, \
               NULL); \
             INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1); \
             INSERT INTO `{ns}_search`.search_editengineconfiguration (id, phid, engineKey, \
               builtinKey, name, viewPolicy, properties, isDisabled, isDefault, dateCreated, \
               dateModified, isEdit, createOrder, editOrder, subtype) VALUES \
             (1, 'PHID-FORM-1', 'differential.revision', 'default', 'Create Revision', \
               'users', '{}', 0, 1, 1, 1, 0, 0, 0, 'default')",
        )
        .await;
    // `wip/dashboards-tail-3`: Rust's, without the item (PHP's
    // `newMenuItemViewList()` has no view without the form).
    let page = ok_text(get_logged_out(&test_db, "/", None).await).await;
    assert!(!page.contains("/differential/diff/create/"), "{page}");
    // `wip/dashboards-tail-2` (second pass): a logged-in user sees a form
    // restricted to users as the builtin form, on the home page and on the
    // favorites a form item of theirs lists, which every page's main menu
    // draws.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_search`.search_profilepanelconfiguration (id, phid, \
               profilePHID, menuItemKey, builtinKey, menuItemOrder, visibility, \
               menuItemProperties, dateCreated, dateModified, customPHID) VALUES \
             (31, 'PHID-PANL-31', 'PHID-APPS-PhabricatorFavoritesApplication', 'editengine', \
               NULL, NULL, 'visible', '{{\"formKey\":\"differential.revision/default\"}}', 1, \
               1, '{ALICE_PHID}')"
        ))
        .await;
    for path in ["/", "/favorites/"] {
        let response = get_logged_out_configured(&test_db, path, (Some(ALICE), false), &[]).await;
        assert_ne!(
            response.headers().get(FALLBACK_HEADER).cloned(),
            Some(axum::http::HeaderValue::from_static(
                "configured quick-create forms"
            )),
            "{path}"
        );
    }
    let page =
        text(get_logged_out_configured(&test_db, "/favorites/", (Some(ALICE), false), &[]).await)
            .await;
    assert!(page.contains("/differential/diff/create/"), "{page}");
    // A form restricted further is hidden from users who can't see it
    // (`wip/dashboards-tail-3`; PHP's before).
    test_db
        .execute(
            "UPDATE `{ns}_search`.search_editengineconfiguration SET viewPolicy = 'admin' \
             WHERE id = 1",
        )
        .await;
    let page = ok_text(
        get_logged_out_configured(&test_db, "/favorites/", (Some(ALICE), false), &[]).await,
    )
    .await;
    assert!(!page.contains("/differential/diff/create/"), "{page}");
    test_db
        .execute(
            "UPDATE `{ns}_search`.search_editengineconfiguration SET viewPolicy = 'public' \
             WHERE id = 1",
        )
        .await;
    let response = get_logged_out(&test_db, "/", None).await;
    assert!(
        response.status() != StatusCode::MISDIRECTED_REQUEST
            || fallback_reason(&response) != "configured quick-create forms"
    );
    test_db.drop_databases().await;
}

/// `wip/dashboards-tail-3`: a saved builtin quick-create form whose view
/// policy no one passes is still listed for editors of its application
/// (`hasAutomaticCapability()`), under its saved name (escaped) and with
/// the create URI of its ID; other users don't get it.
#[tokio::test]
async fn saved_quick_create_forms_follow_their_policies() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_search`.search_editengineconfiguration (id, phid, engineKey, \
               builtinKey, name, viewPolicy, properties, isDisabled, isDefault, dateCreated, \
               dateModified, isEdit, createOrder, editOrder, subtype) VALUES \
             (7, 'PHID-FORM-7', 'projects.project', 'default', 'New <b>', 'no-one', '{}', 0, \
               1, 1, 1, 0, 0, 0, 'default')",
        )
        .await;
    let page = ok_text(get(&test_db, "/favorites/", Some(ALICE)).await).await;
    assert!(!page.contains("/project/edit/form/7/"), "{page}");
    assert!(!page.contains("New &lt;b&gt;"), "{page}");
    assert!(!page.contains("/project/edit/form/default/"), "{page}");
    record_setup_issues(&test_db, "[]", NOW - 10).await;
    test_db
        .execute("UPDATE `{ns}_user`.user SET isAdmin = 1 WHERE userName = 'alice'")
        .await;
    let page = ok_text(get(&test_db, "/favorites/", Some(ALICE)).await).await;
    assert!(page.contains("/project/edit/form/7/"), "{page}");
    assert!(page.contains("New &lt;b&gt;"), "{page}");
    assert!(!page.contains("New <b>"), "{page}");
    test_db.drop_databases().await;
}

/// Files of alice whose view policies are "public", "users", a project's
/// and "no-one": a logged-out visitor of a public install sees the first
/// one, drawn by Rust with the public chrome and PHP's anonymous session
/// cookie; PHP answers the others (its login page).
#[tokio::test]
async fn logged_out_visitors_see_public_objects_only() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_file`.file_storageblob (id, data, dateCreated, dateModified) \
             VALUES (1, 'hello', 1, 1); \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1); \
             INSERT INTO `{{ns}}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
               isMembershipLocked, projectPath, projectDepth, projectPathKey, hasWorkboard, \
               hasMilestones, hasSubprojects, properties, subtype) VALUES \
             (1, 'team', 'PHID-PROJ-team', '{ALICE_PHID}', 1, 1, 0, 'users', 'users', 'users', \
               'project', 'blue', 'k', 0, 'team', 0, 'aaaa', 0, 0, 0, '{{}}', 'default'); \
             INSERT INTO `{{ns}}_project`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-PROJ-team', 60, '{ALICE_PHID}', 1, 0); \
             INSERT INTO `{{ns}}_file`.file (id, phid, name, mimeType, byteSize, storageEngine, \
               storageFormat, storageHandle, dateCreated, dateModified, authorPHID, secretKey, \
               metadata, mailKey, viewPolicy, isPartial, isDeleted, ttl, isExplicitUpload) VALUES \
             (1, 'PHID-FILE-1', 'public.bin', 'application/octet-stream', 5, 'blob', 'raw', '1', 1, 1, \
               '{ALICE_PHID}', 'key1xxxxxxxxxxxxxxxx', '{{}}', 'k', 'public', 0, 0, NULL, 1), \
             (2, 'PHID-FILE-2', 'users.bin', 'application/octet-stream', 5, 'blob', 'raw', '1', 1, 1, \
               '{ALICE_PHID}', 'key2xxxxxxxxxxxxxxxx', '{{}}', 'k', 'users', 0, 0, NULL, 1), \
             (3, 'PHID-FILE-3', 'team.bin', 'application/octet-stream', 5, 'blob', 'raw', '1', 1, 1, \
               '{ALICE_PHID}', 'key3xxxxxxxxxxxxxxxx', '{{}}', 'k', 'PHID-PROJ-team', 0, 0, \
               NULL, 1), \
             (4, 'PHID-FILE-4', 'nobody.bin', 'application/octet-stream', 5, 'blob', 'raw', '1', 1, 1, \
               '{ALICE_PHID}', 'key4xxxxxxxxxxxxxxxx', '{{}}', 'k', 'no-one', 0, 0, NULL, 1)"
        ))
        .await;
    let response = get_logged_out(&test_db, "/F1", None).await;
    let reason = response
        .headers()
        .get(FALLBACK_HEADER)
        .map(|value| value.to_str().unwrap().to_owned());
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let cookies: Vec<String> = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|value| value.to_str().unwrap().to_owned())
        .collect();
    assert_eq!(cookies.len(), 1, "{cookies:?}");
    let token = cookies[0]
        .strip_prefix("phsid=A%2F")
        .and_then(|rest| rest.split_once(';'))
        .map(|(token, _)| token)
        .unwrap_or_default();
    assert_eq!(token.len(), 40, "{cookies:?}");
    assert!(
        cookies[0].ends_with(
            "; Max-Age=157680000; path=/; domain=phab-rust-1.tail153c3.ts.net; HttpOnly"
        ),
        "{cookies:?}"
    );
    let page = text(response).await;
    assert!(page.contains("public.bin"), "{page}");
    assert!(
        page.contains(&format!("href=\"{BASE}auth/start/?next=%2FF1\"")),
        "{page}"
    );
    assert!(
        page.contains("<a class=\"login-to-comment button\" href=\"/login/?next=\">"),
        "{page}"
    );
    for absent in [
        "alert-notifications",
        "global-drag-and-drop",
        "Alice Liddell",
        "/file/edit/1/comment/",
    ] {
        assert!(!page.contains(absent), "{absent}: {page}");
    }
    // A visitor who has a cookie keeps it, anonymous or stale.
    for cookie in ["phsid=A/abcdefghijklmnopqrst", "phsid=stale-token"] {
        let response = get_logged_out(&test_db, "/F1", Some(cookie)).await;
        assert_eq!(response.status(), StatusCode::OK, "{cookie}");
        assert!(response.headers().get(header::SET_COOKIE).is_none());
    }
    // A visitor sees only the first; Alice, their author, sees them all
    // (Rust draws the second and the fourth, which "no one" may see but its
    // author, PHP describes the project policy of the third).
    for path in ["/F2", "/F3", "/F4"] {
        let response = get_logged_out(&test_db, path, None).await;
        assert_eq!(fallback_reason(&response), "logged out", "{path}");
        assert!(response.headers().get(header::SET_COOKIE).is_none());
    }
    let response = get_logged_out(&test_db, "/F2", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = get_logged_out(&test_db, "/F3", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "view policies Rust can't describe"
    );
    let response = get_logged_out(&test_db, "/F4", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    test_db.drop_databases().await;
}

/// A logged-out visitor of a public install: the review queue a profile
/// links to and a user's projects (queries built from the parameters,
/// saved as PHP saves them for any viewer) list only public objects,
/// without "Save Query"; a user's "Manage" page with its actions
/// disabled. Functions of the viewer and the modern style stay PHP's,
/// before anything is written.
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one public install, its queries and Manage page in turn"
)]
async fn logged_out_visitors_get_queries_from_parameters_and_manage_pages() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    // Both fixtures cache Bob's picture.
    test_db.execute("DELETE FROM `{ns}_user`.user_cache").await;
    insert_bobs_revision(&test_db).await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1); \
             INSERT INTO `{{ns}}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
               hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
               projectPathKey, properties, subtype, primarySlug) VALUES \
             (3, 'Gamma', 'PHID-PROJ-gamma', 'x', 1, 1, '0', 'public', 'users', 'users', \
               'project', 'blue', 'k', 0, 0, 0, 'c', 0, 'k003', '{{}}', 'default', 'gamma'); \
             INSERT INTO `{{ns}}_project`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-PROJ-gamma', 60, '{ALICE_PHID}', 1, 0); \
             INSERT INTO `{{ns}}_user`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('{ALICE_PHID}', 14, 'PHID-PROJ-alpha', 1, 0), \
             ('{ALICE_PHID}', 14, 'PHID-PROJ-gamma', 1, 0); \
             INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, properties, activeDiffPHID) VALUES \
             (3, 'Bug 9 - Hidden', 'PHID-DREV-hidden', 'needs-review', '', '', '{BOB_PHID}', \
               1, 1, '{{}}', 'k', 'users', 'users', '{{}}', 'PHID-DIFF-none'); \
             INSERT INTO `{{ns}}_differential`.differential_reviewer (id, revisionPHID, \
               reviewerPHID, reviewerStatus, dateCreated, dateModified, options) VALUES \
             (3, 'PHID-DREV-hidden', '{ALICE_PHID}', 'added', 1, 1, '{{}}')"
        ))
        .await;
    let saved = |engine: &'static str| {
        let test_db = &test_db;
        async move {
            rows(
                test_db,
                &format!(
                    "SELECT CAST(CONCAT(queryKey, ' ', parameters) AS CHAR) AS line \
                     FROM `{{ns}}_search`.search_savedquery \
                     WHERE engineClassName = '{engine}'"
                ),
            )
            .await
        }
    };
    let queue = format!(
        "/differential/?responsiblePHIDs%5B0%5D={ALICE_PHID}&statuses%5B0%5D=open()\
         &order=newest&bucket=action"
    );
    let response = get_logged_out(&test_db, &queue, None).await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    assert!(page.contains("Bug 123 - Two"), "{page}");
    assert!(page.contains("Ready to Review"), "{page}");
    assert!(!page.contains("Hidden"), "{page}");
    assert!(!page.contains("Save Query"), "{page}");
    assert!(
        page.contains(&format!("{BASE}auth/start/?next=%2Fdifferential%2F")),
        "{page}"
    );
    let queries = saved("DifferentialRevisionSearchEngine").await;
    assert_eq!(queries.len(), 1, "{queries:?}");
    assert!(
        queries[0].contains(&format!(
            r#"{{"responsiblePHIDs":["{ALICE_PHID}"],"authorPHIDs":[]"#
        )),
        "{queries:?}"
    );
    // The same parameters: the same row.
    let response = get_logged_out(&test_db, &queue, None).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(saved("DifferentialRevisionSearchEngine").await, queries);

    let response = get_logged_out(&test_db, &format!("/project/?member={ALICE_PHID}"), None).await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    assert!(page.contains("Gamma"), "{page}");
    assert!(!page.contains("Alpha"), "{page}");
    assert!(!page.contains("Save Query"), "{page}");
    assert_eq!(saved("PhabricatorProjectSearchEngine").await.len(), 1);

    // The viewer's functions, and the modern style, are PHP's, before
    // anything is written.
    for (path, cookie) in [
        (
            "/differential/?responsiblePHIDs%5B0%5D=viewer()&bucket=action".to_owned(),
            None,
        ),
        ("/differential/?authorPHIDs=viewer()".to_owned(), None),
        ("/project/?member=viewer()".to_owned(), None),
        (queue.replace("newest", "oldest"), Some("phab_style=modern")),
        ("/people/manage/5/".to_owned(), Some("phab_style=modern")),
    ] {
        let response = get_logged_out(&test_db, &path, cookie).await;
        assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST, "{path}");
    }
    assert_eq!(saved("DifferentialRevisionSearchEngine").await.len(), 1);
    assert_eq!(saved("PhabricatorProjectSearchEngine").await.len(), 1);

    // `?reviewers=<username>`: PHP's reviewers field keeps the name as
    // given (no datasource evaluates it), shows it as an unknown handle,
    // finds no revision whose reviewer's PHID is the name, and saves it.
    let response = get_logged_out(&test_db, "/differential/?reviewers=alice", None).await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    assert!(
        page.contains(
            r#"<a class="jx-tokenizer-token blue ">Unknown Object (????)<input type="hidden" name="reviewerPHIDs[]" value="alice" /><span class="jx-tokenizer-x-placeholder"></span></a>"#
        ),
        "{page}"
    );
    assert!(!page.contains("Bug 123 - Two"), "{page}");
    assert!(page.contains("No data."), "{page}");
    let queries = saved("DifferentialRevisionSearchEngine").await;
    assert_eq!(queries.len(), 2, "{queries:?}");
    assert!(
        queries
            .iter()
            .any(|query| query.contains(r#""reviewerPHIDs":["alice"]"#)),
        "{queries:?}"
    );
    // The text is escaped where the token shows it.
    let response = get_logged_out(&test_db, "/differential/?reviewers=%3Cb%3E%22", None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(
        page.contains(r#"name="reviewerPHIDs[]" value="&lt;b&gt;&quot;" />"#),
        "{page}"
    );
    assert!(!page.contains("<b>\""), "{page}");
    // Other PHIDs and functions in the reviewers' field stay PHP's.
    for path in [
        "/differential/?reviewers=PHID-OPKG-nosuchpackage",
        "/differential/?reviewers=none()",
    ] {
        let response = get_logged_out(&test_db, path, None).await;
        assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST, "{path}");
    }
    assert_eq!(saved("DifferentialRevisionSearchEngine").await.len(), 3);
    // The advanced search: its form, and the empty query PHP saves for
    // visitors too; editing a saved query stays PHP's.
    let response = get_logged_out(&test_db, "/differential/query/advanced/", None).await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    assert!(
        page.contains("<title>\u{2699} Query: Advanced Search</title>"),
        "{page}"
    );
    assert!(!page.contains("Save Query"), "{page}");
    assert_eq!(saved("DifferentialRevisionSearchEngine").await.len(), 4);
    let response = get_logged_out(
        &test_db,
        "/differential/query/advanced/?query=aaaaaaaaaaaa",
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    // A visitor's builtin query, "All Revisions"; "Active Revisions" is
    // a user's.
    let response = get_logged_out(&test_db, "/differential/query/advanced/?query=all", None).await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    assert!(
        page.contains("<title>\u{2699} Query: All Revisions</title>"),
        "{page}"
    );
    let response =
        get_logged_out(&test_db, "/differential/query/advanced/?query=active", None).await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    // The changesets' advanced search and saved queries, visitors' too.
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_diff SET viewPolicy = 'public' WHERE id = 20; \
             UPDATE `{ns}_differential`.differential_revision SET viewPolicy = 'public' WHERE id = 2",
        )
        .await;
    for (path, title) in [
        (
            "/differential/diff/20/changesets/query/advanced/",
            "Query: Advanced Search",
        ),
        (
            "/differential/diff/20/changesets/query/edit/",
            "Saved Queries",
        ),
    ] {
        let response = get_logged_out(&test_db, path, None).await;
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        assert_eq!(response.status(), StatusCode::OK, "{path} {reason:?}");
        let page = text(response).await;
        assert!(
            page.contains(&format!("<title>\u{2699} {title}</title>")),
            "{page}"
        );
    }

    // Bob's "Manage" page: every action disabled, flags too, and no "Edit
    // Queries..." in the navigation.
    let response = get_logged_out(&test_db, "/people/manage/5/", None).await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    assert!(
        page.contains("<title>\u{265f} Manage User \u{b7} bob</title>"),
        "{page}"
    );
    assert!(
        page.contains(
            r#"<li id="UQ0_3" class="phabricator-action-view phabricator-action-view-disabled phabricator-action-view-href action-has-icon" style=""><a href="/people/editprofile/5/" class="phabricator-action-view-item" data-sigil="workflow">"#
        ),
        "{page}"
    );
    assert!(
        page.contains(
            r#"class="phabricator-action-view phabricator-action-view-disabled phabricator-action-view-href action-has-icon" style=""><a href="/flag/edit/PHID-USER-gjsswwcaxvzc2p3qhkkk/""#
        ),
        "{page}"
    );
    assert!(!page.contains("Edit Queries..."), "{page}");
    assert!(
        page.contains(&format!("{BASE}auth/start/?next=%2Fpeople%2Fmanage%2F5%2F")),
        "{page}"
    );
    test_db.drop_databases().await;
}

/// A logged-out visitor of a public install, with Rust login on: the
/// pages PHP shows only to users (`shouldAllowPublic()` false) give PHP's
/// login page at the page's URI, with the `next_uri` cookie
/// `willBeginExecution()` sets when it delegates to the login controller;
/// an object the visitor can't see gives it without the cookie (the
/// policy exception handler calls the controller).
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one fixture, each page PHP shows visitors its login page on"
)]
async fn logged_out_visitors_get_the_login_page() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1); \
             INSERT INTO `{ns}_auth`.auth_providerconfig (phid, providerClass, providerType, \
               providerDomain, isEnabled, shouldAllowLogin, shouldAllowRegistration, \
               shouldAllowLink, shouldAllowUnlink, shouldTrustEmails, properties, dateCreated, \
               dateModified, shouldAutoLogin) VALUES \
             ('PHID-AUTH-bmo', 'PhabricatorBMOAuthProvider', 'bmo', 'bugzilla.mozilla.org', \
               1, 1, 1, 1, 1, 0, '{\"oauth:app:id\":\"client\",\"oauth:app:secret\":\"s3cret\"}', \
               1, 1, 0); \
             INSERT INTO `{ns}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
               isMembershipLocked, projectPath, projectDepth, projectPathKey, hasWorkboard, \
               hasMilestones, hasSubprojects, properties, subtype) VALUES \
             (1, 'team', 'PHID-PROJ-team', 'PHID-USER-x', 1, 1, 0, 'users', 'users', 'users', \
               'project', 'blue', 'k', 0, 'team', 0, 'aaaa', 0, 0, 0, '{}', 'default')",
        )
        .await;
    for (path, next) in [
        ("/settings/", Some("1700000000%2C%2Fsettings%2F")),
        ("/notification/", Some("1700000000%2C%2Fnotification%2F")),
        ("/project/view/1/", None),
        // `shouldAllowPublic()` is false: the login page comes before
        // anything is loaded, even for objects which don't exist.
        ("/feed/123/", Some("1700000000%2C%2Ffeed%2F123%2F")),
        (
            "/herald/transcript/",
            Some("1700000000%2C%2Fherald%2Ftranscript%2F"),
        ),
        (
            "/herald/transcript/9/",
            Some("1700000000%2C%2Fherald%2Ftranscript%2F9%2F"),
        ),
        // Steps without an ID (`wip/harbormaster-tail-5`): the
        // controllers aren't public.
        (
            "/harbormaster/step/add/",
            Some("1700000000%2C%2Fharbormaster%2Fstep%2Fadd%2F"),
        ),
        (
            "/harbormaster/step/edit/",
            Some("1700000000%2C%2Fharbormaster%2Fstep%2Fedit%2F"),
        ),
        (
            "/harbormaster/step/delete/",
            Some("1700000000%2C%2Fharbormaster%2Fstep%2Fdelete%2F"),
        ),
        (
            "/people/revisions/1/",
            Some("1700000000%2C%2Fpeople%2Frevisions%2F1%2F"),
        ),
        (
            "/people/commits/1/",
            Some("1700000000%2C%2Fpeople%2Fcommits%2F1%2F"),
        ),
        (
            "/project/members/1/",
            Some("1700000000%2C%2Fproject%2Fmembers%2F1%2F"),
        ),
        // The project forms and dialogs (`wip/projects-tail-2`).
        (
            "/project/edit/1/",
            Some("1700000000%2C%2Fproject%2Fedit%2F1%2F"),
        ),
        (
            "/project/members/1/add/",
            Some("1700000000%2C%2Fproject%2Fmembers%2F1%2Fadd%2F"),
        ),
        (
            "/project/update/1/join/",
            Some("1700000000%2C%2Fproject%2Fupdate%2F1%2Fjoin%2F"),
        ),
        (
            "/project/watch/9/",
            Some("1700000000%2C%2Fproject%2Fwatch%2F9%2F"),
        ),
        (
            "/project/archive/1/",
            Some("1700000000%2C%2Fproject%2Farchive%2F1%2F"),
        ),
        ("/mail/", Some("1700000000%2C%2Fmail%2F")),
        (
            "/diffusion/identity/",
            Some("1700000000%2C%2Fdiffusion%2Fidentity%2F"),
        ),
        // The dashboard, panel and portal forms (`wip/system-tail-3`).
        (
            "/dashboard/edit/",
            Some("1700000000%2C%2Fdashboard%2Fedit%2F"),
        ),
        (
            "/dashboard/panel/edit/1/",
            Some("1700000000%2C%2Fdashboard%2Fpanel%2Fedit%2F1%2F"),
        ),
        (
            "/portal/edit/1/",
            Some("1700000000%2C%2Fportal%2Fedit%2F1%2F"),
        ),
        // The dashboard install dialogs and the portal create forms
        // (`wip/dashboards-tail-2`).
        (
            "/dashboard/install/1/",
            Some("1700000000%2C%2Fdashboard%2Finstall%2F1%2F"),
        ),
        ("/portal/edit/", Some("1700000000%2C%2Fportal%2Fedit%2F")),
        (
            "/portal/edit/form/default/",
            Some("1700000000%2C%2Fportal%2Fedit%2Fform%2Fdefault%2F"),
        ),
        // The "No Create Permission" dialogs (`wip/dashboards-tail-3`).
        (
            "/dashboard/edit/nocreate/",
            Some("1700000000%2C%2Fdashboard%2Fedit%2Fnocreate%2F"),
        ),
        (
            "/portal/edit/nocreate/",
            Some("1700000000%2C%2Fportal%2Fedit%2Fnocreate%2F"),
        ),
        // The user directory needs "Browse User Directory", "users" by
        // default: a policy exception.
        ("/people/", None),
    ] {
        let response = get_logged_out_with(&test_db, path, None, true).await;
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        assert_eq!(response.status(), StatusCode::OK, "{path}: {reason:?}");
        let cookies: Vec<String> = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|value| value.to_str().unwrap().to_owned())
            .collect();
        assert!(
            cookies.iter().any(|line| line.starts_with("phsid=A%2F")),
            "{path}: {cookies:?}"
        );
        let next_uri = cookies
            .iter()
            .find_map(|line| line.strip_prefix("next_uri="))
            .and_then(|rest| rest.split(';').next());
        assert_eq!(next_uri, next, "{path}: {cookies:?}");
        let page = text(response).await;
        assert!(page.contains("<title>Login</title>"), "{path}: {page}");
        assert!(
            page.contains(r#"<input type="hidden" name="client_id" value="client" />"#),
            "{path}"
        );
        assert!(!page.contains("s3cret"), "{path}");
    }
    // A visitor who has a cookie keeps it.
    let response = get_logged_out_with(
        &test_db,
        "/settings/",
        Some("phsid=A/abcdefghijklmnopqrst"),
        true,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .all(|line| !line.to_str().unwrap().starts_with("phsid="))
    );
    // A request URI with a plain query string is written as PHP writes
    // it again; one PHP decodes and encodes again is PHP's to write; the
    // modern style, and every page without Rust login, too.
    let response = get_logged_out_with(&test_db, "/notification/?a=b", None, true).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .any(|line| line
                .to_str()
                .unwrap()
                .starts_with("next_uri=1700000000%2C%2Fnotification%2F%3Fa%3Db;"))
    );
    let response = get_logged_out_with(&test_db, "/notification/?a=b+c", None, true).await;
    assert_eq!(fallback_reason(&response), "a next URI Rust can't write");
    let response =
        get_logged_out_with(&test_db, "/settings/", Some("phab_style=modern"), true).await;
    assert_eq!(fallback_reason(&response), "logged out");
    // The project list, which Rust draws for visitors, hides the project
    // only users may see.
    let response = get_logged_out(&test_db, "/project/query/all/", None).await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    assert!(
        page.contains("auth/start/?next=%2Fproject%2Fquery%2Fall%2F"),
        "{page}"
    );
    assert!(!page.contains("/project/view/1/"), "{page}");
    // The advanced search: the form of the empty query, which PHP saves
    // for visitors too; builtin queries' forms stay PHP's.
    let response = get_logged_out(&test_db, "/project/query/advanced/", None).await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    assert!(
        page.contains("<title>Query: Advanced Search</title>"),
        "{page}"
    );
    assert!(
        page.contains(r#"<button type="submit" name="__submit__">Search</button>"#),
        "{page}"
    );
    assert!(!page.contains("Save Query"), "{page}");
    assert_ne!(
        rows(
            &test_db,
            "SELECT queryKey AS line FROM `{ns}_search`.search_savedquery \
             WHERE engineClassName = 'PhabricatorProjectSearchEngine'",
        )
        .await,
        Vec::<String>::new()
    );
    // A builtin query's form (`wip/projects-tail-6`), without saving it.
    let page =
        ok_text(get_logged_out(&test_db, "/project/query/advanced/?query=all", None).await).await;
    assert!(
        page.contains(r#"<button type="submit" name="__submit__">Search</button>"#),
        "{page}"
    );

    // The advanced search of the empty query (`wip/search-tail-5`).
    let page = ok_text(get_logged_out(&test_db, "/project/query/advanced/", None).await).await;
    assert!(page.contains("Query: Advanced Search</title>"), "{page}");
    for path in [
        "/settings/",
        "/notification/",
        "/project/view/1/",
        "/feed/123/",
        "/people/",
        // Public, but its capability's exception is a login page without
        // `next_uri`: PHP's.
        "/project/lock/1/",
    ] {
        let response = get_logged_out(&test_db, path, None).await;
        assert_eq!(fallback_reason(&response), "logged out", "{path}");
        assert!(response.headers().get(header::SET_COOKIE).is_none());
    }
    test_db.drop_databases().await;
}

/// A logged-out visitor of a public install gets PHP's 404 of changesets,
/// diffs, buildables and the builtin queries of logged-in viewers in the
/// logged-out chrome (no `next` on "Log In": the page has no controller),
/// the application lists with only what anyone may see, and the login
/// page for the history of a comment on a revision they can't see; the
/// 404s of pages Rust hasn't checked stay PHP's.
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one fixture, each page a visitor gets from Rust"
)]
async fn logged_out_visitors_get_phps_404s_and_lists() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1); \
             INSERT INTO `{{ns}}_auth`.auth_providerconfig (phid, providerClass, providerType, \
               providerDomain, isEnabled, shouldAllowLogin, shouldAllowRegistration, \
               shouldAllowLink, shouldAllowUnlink, shouldTrustEmails, properties, dateCreated, \
               dateModified, shouldAutoLogin) VALUES \
             ('PHID-AUTH-bmo', 'PhabricatorBMOAuthProvider', 'bmo', 'bugzilla.mozilla.org', \
               1, 1, 1, 1, 1, 0, '{{\"oauth:app:id\":\"client\",\"oauth:app:secret\":\"s3cret\"}}', \
               1, 1, 0); \
             INSERT INTO `{{ns}}_dashboard`.dashboard (id, phid, name, layoutConfig, viewPolicy, \
               editPolicy, dateCreated, dateModified, status, authorPHID, icon) VALUES \
             (2, 'PHID-DSHB-open', 'Open Board', '{{}}', 'public', 'users', 1, 1, 'active', \
               '{ALICE_PHID}', 'fa-book'), \
             (3, 'PHID-DSHB-secret', 'Secret Board', '{{}}', 'users', 'users', 1, 1, 'active', \
               '{ALICE_PHID}', 'fa-book'); \
             INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, properties, activeDiffPHID) VALUES \
             (3, 'Bug 9 - Hidden', 'PHID-DREV-hidden', 'accepted', '', '', '{BOB_PHID}', 1, 1, \
               '{{}}', 'k', 'users', 'users', '{{}}', 'PHID-DIFF-none'); \
             INSERT INTO `{{ns}}_differential`.differential_diff (id, phid, revisionID, \
               authorPHID, lintStatus, unitStatus, lineCount, dateCreated, dateModified, \
               viewPolicy) VALUES \
             (30, 'PHID-DIFF-hidden', 3, '{BOB_PHID}', 4, 4, 3, 1, 1, 'users'); \
             INSERT INTO `{{ns}}_differential`.differential_changeset (id, phid, diffID, oldFile, \
               filename, awayPaths, changeType, fileType, metadata, oldProperties, newProperties, \
               addLines, delLines, dateCreated, dateModified) VALUES \
             (31, 'PHID-DCHG-hidden', 30, 'src/h.c', 'src/h.c', '[]', 2, 1, '{{}}', '[]', '[]', \
               1, 1, 1, 1), \
             (23, 'PHID-DCHG-gone', 20, 'src/gone.c', 'src/gone.c', '[]', 3, 1, '{{}}', '[]', \
               '[]', 0, 1, 1, 1); \
             INSERT INTO `{{ns}}_differential`.differential_hunk (id, changesetID, oldOffset, \
               oldLen, newOffset, newLen, dataType, dataEncoding, dataFormat, data, dateCreated, \
               dateModified) VALUES \
             (23, 23, 1, 1, 0, 0, 'text', 'utf8', 'byte', '-int gone;\\n', 1, 1); \
             INSERT INTO `{{ns}}_differential`.differential_transaction_comment (phid, \
               transactionPHID, authorPHID, viewPolicy, editPolicy, commentVersion, content, \
               contentSource, isDeleted, dateCreated, dateModified, revisionPHID, changesetID, \
               isNewFile, lineNumber, lineLength, fixedState, hasReplies, replyToCommentPHID, \
               attributes) VALUES \
             ('PHID-XCMT-gone', 'PHID-XACT-DREV-gone', '{BOB_PHID}', 'public', '{BOB_PHID}', 1, \
               'Gone?', '{{}}', 0, 1000, 1000, 'PHID-DREV-two', 23, 1, 1, 0, NULL, 0, NULL, \
               '{{}}'); \
             INSERT INTO `{{ns}}_differential`.differential_transaction (id, phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, \
               oldValue, newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             (50, 'PHID-XACT-DREV-hidden01', '{BOB_PHID}', 'PHID-DREV-hidden', 'public', \
               '{BOB_PHID}', 'PHID-XCMT-hidden01', 1, 'core:comment', 'null', 'null', \
               '{{\"source\":\"web\"}}', '{{}}', 1000, 1000); \
             INSERT INTO `{{ns}}_differential`.differential_transaction_comment (phid, \
               transactionPHID, authorPHID, viewPolicy, editPolicy, commentVersion, content, \
               contentSource, isDeleted, dateCreated, dateModified, revisionPHID, changesetID, \
               isNewFile, lineNumber, lineLength, fixedState, hasReplies, replyToCommentPHID, \
               attributes) VALUES \
             ('PHID-XCMT-hidden01', 'PHID-XACT-DREV-hidden01', '{BOB_PHID}', 'public', \
               '{BOB_PHID}', 1, 'Hidden words', '{{}}', 0, 1000, 1000, 'PHID-DREV-hidden', NULL, \
               0, 0, 0, NULL, 0, NULL, '{{}}')"
        ))
        .await;
    for path in [
        "/differential/changeset/?ref=999",
        "/differential/changeset/?ref=999/21",
        "/differential/changeset/?view=new&ref=999",
        "/differential/diff/999/",
        "/B999",
        "/differential/query/active/",
        "/differential/query/authored/",
        "/file/query/authored/",
        "/herald/query/authored/",
        "/dashboard/query/authored/",
        "/project/query/joined/",
        "/diffusion/commit/query/audited/",
        "/feed/query/projects/",
    ] {
        let response = get_logged_out(&test_db, path, None).await;
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "{path}: {reason:?}"
        );
        assert!(
            response
                .headers()
                .get_all(header::SET_COOKIE)
                .iter()
                .any(|line| line.to_str().unwrap().starts_with("phsid=A%2F")),
            "{path}"
        );
        let page = text(response).await;
        assert!(
            page.contains("<title>404 Not Found</title>"),
            "{path}: {page}"
        );
        assert!(
            page.contains(&format!(
                r#"<a class=" phabricator-core-login-button" href="{BASE}auth/start/" role="button">"#
            )),
            "{path}: {page}"
        );
    }
    // The Ajax loads of changesets the visitor doesn't see (D3's, for
    // users) or which don't exist, as PHP's revision pages post them: the
    // same 404 page, in the request's metadata block.
    for reference in ["999", "31", "21/31", "31/21", "999/21"] {
        let response = post_logged_out(
            &test_db,
            "/differential/changeset/",
            &[
                ("ref", reference),
                ("__ajax__", "true"),
                ("__metablock__", "3"),
            ],
        )
        .await;
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "{reference}: {reason:?}"
        );
        assert!(
            response
                .headers()
                .get_all(header::SET_COOKIE)
                .iter()
                .any(|line| line.to_str().unwrap().starts_with("phsid=A%2F")),
            "{reference}"
        );
        let page = text(response).await;
        assert!(
            page.contains("<title>404 Not Found</title>"),
            "{reference}: {page}"
        );
        assert!(page.contains("data-meta=\"3_"), "{reference}: {page}");
    }
    // "Show Older Changes" of a revision the visitor can't see: the
    // An inline comment on the new side of a deleted file, whose context
    // PHP fails to read (D9124): the visitor gets PHP's unhandled
    // exception as users do, its Ajax error or, as `JX.Workflow` loads
    // changesets, its dialog.
    let token = visitor_csrf_token(&test_db, "visitor").await;
    for workflow in [false, true] {
        let mut pairs = vec![
            ("ref", "23"),
            ("__ajax__", "true"),
            ("__metablock__", "1"),
            ("__csrf__", token.as_str()),
        ];
        if workflow {
            pairs.push(("__wflow__", "true"));
        }
        let response = post_logged_out_with(
            &test_db,
            "/differential/changeset/",
            &pairs,
            Some("phsid=A%2Fvisitor"),
        )
        .await;
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        assert_ne!(
            response.status(),
            StatusCode::MISDIRECTED_REQUEST,
            "{workflow}: {reason:?}"
        );
        let page = String::from_utf8(
            body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(page.contains("TypeError"), "{workflow}: {page}");
        assert!(!page.contains("Gone?"), "{workflow}: {page}");
    }
    // A user's view options of that changeset (`wip/differential-tail-7`):
    // PHP saves the view state before it loads the comments, then fails
    // as for the visitor. Rust saves the same state, then draws PHP's
    // exception, as a page and as an Ajax answer.
    // The view state of D2, the changeset's revision.
    let stored_view_state = |test_db: &TestDatabase| {
        let database = test_db.database().clone();
        async move {
            phab_db::sqlx::query_scalar::<_, String>(&format!(
                "SELECT CAST(viewState AS CHAR) FROM {} WHERE objectPHID = 'PHID-DREV-two'",
                database.table("differential", "differential_viewstate"),
            ))
            .fetch_all(database.pool())
            .await
            .unwrap()
        }
    };
    // A visitor's view options are ephemeral: the same exception, nothing
    // saved.
    let response = get_logged_out(
        &test_db,
        "/differential/changeset/?ref=23&highlight=python",
        None,
    )
    .await;
    assert_ne!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    assert!(text(response).await.contains("TypeError"));
    let response = post_logged_out_with(
        &test_db,
        "/differential/changeset/",
        &[
            ("ref", "23"),
            ("renderer", "1up"),
            ("__ajax__", "true"),
            ("__metablock__", "1"),
            ("__csrf__", token.as_str()),
        ],
        Some("phsid=A%2Fvisitor"),
    )
    .await;
    assert_ne!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    assert!(text(response).await.contains("TypeError"));
    assert_eq!(stored_view_state(&test_db).await, Vec::<String>::new());
    let response = get(
        &test_db,
        "/differential/changeset/?ref=23&highlight=python",
        Some(ALICE),
    )
    .await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_ne!(
        response.status(),
        StatusCode::MISDIRECTED_REQUEST,
        "{reason:?}"
    );
    let page = text(response).await;
    assert!(page.contains("TypeError"), "{page}");
    let stored = stored_view_state(&test_db).await;
    assert_eq!(stored.len(), 1, "{stored:?}");
    assert!(
        stored[0].contains("\"highlight\":{\"23\":{\"value\":\"python\","),
        "{stored:?}"
    );
    let token = alice_csrf_token(&test_db).await;
    let response = post(
        &test_db,
        "/differential/changeset/",
        &[
            ("ref", "23"),
            ("renderer", "1up"),
            ("__ajax__", "true"),
            ("__metablock__", "1"),
            ("__csrf__", token.as_str()),
        ],
        None,
    )
    .await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_ne!(
        response.status(),
        StatusCode::MISDIRECTED_REQUEST,
        "{reason:?}"
    );
    assert!(text(response).await.contains("TypeError"));
    // The post is alice's (`post()` sends her session; `None` is the CSRF
    // header): her one row has both options.
    let stored = stored_view_state(&test_db).await;
    assert_eq!(stored.len(), 1, "{stored:?}");
    assert!(
        stored[0].contains("\"renderer\":{\"23\":{\"value\":\"1up\",")
            && stored[0].contains("\"highlight\":{\"23\":{\"value\":\"python\","),
        "{stored:?}"
    );
    let database = test_db.database();
    let viewers = phab_db::sqlx::query_scalar::<_, String>(&format!(
        "SELECT CAST(viewerPHID AS CHAR) FROM {} WHERE objectPHID = 'PHID-DREV-two'",
        database.table("differential", "differential_viewstate"),
    ))
    .fetch_all(database.pool())
    .await
    .unwrap();
    assert_eq!(viewers, [ALICE_PHID]);
    // `wip/logged-out-8`: PHP's controller checks no token, and a
    // visitor's view state is ephemeral: the same answer without a
    // session cookie (a crawler's post; the answer sets PHP's anonymous
    // session) or with a token which isn't the session's.
    for (cookie, csrf) in [(None, None), (Some("phsid=A%2Fvisitor"), Some("B@stale"))] {
        let mut pairs = vec![
            ("ref", "23"),
            ("__ajax__", "true"),
            ("__metablock__", "1"),
            ("__wflow__", "true"),
        ];
        if let Some(csrf) = csrf {
            pairs.push(("__csrf__", csrf));
        }
        let response =
            post_logged_out_with(&test_db, "/differential/changeset/", &pairs, cookie).await;
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        assert_ne!(
            response.status(),
            StatusCode::MISDIRECTED_REQUEST,
            "{cookie:?}: {reason:?}"
        );
        assert_eq!(
            response
                .headers()
                .get_all(header::SET_COOKIE)
                .iter()
                .any(|line| line.to_str().unwrap().starts_with("phsid=A%2F")),
            cookie.is_none(),
            "{cookie:?}"
        );
        let page = String::from_utf8(
            body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(page.contains("TypeError"), "{cookie:?}: {page}");
    }
    // policy exception's "Login Required" dialog; of one which doesn't
    // exist, the 404 page. The comment form's preview is for users only.
    for (path, fields, status, expected) in [
        (
            "/transactions/showolder/PHID-DREV-hidden/?quoteTargetID=UQ0_2&quoteRef=D3",
            vec![("viewData", "{}"), ("__wflow__", "true")],
            StatusCode::OK,
            "Login Required",
        ),
        (
            "/transactions/showolder/PHID-DREV-nosuchrevision/?quoteTargetID=UQ0_2&quoteRef=D3",
            vec![("viewData", "{}"), ("__wflow__", "true")],
            StatusCode::NOT_FOUND,
            "<title>404 Not Found</title>",
        ),
        (
            "/differential/preview/",
            vec![("text", "See D2.")],
            StatusCode::OK,
            "Login Required",
        ),
    ] {
        let mut pairs = vec![("__ajax__", "true"), ("__metablock__", "1")];
        pairs.extend(fields);
        let response =
            post_logged_out_with(&test_db, path, &pairs, Some("phsid=A%2Fvisitor")).await;
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        assert_eq!(response.status(), status, "{path}: {reason:?}");
        let page = text(response).await;
        assert!(page.contains(expected), "{path}: {page}");
        assert!(!page.contains("Hidden"), "{path}: {page}");
    }
    for (path, title) in [
        ("/herald/", "Query: Active"),
        ("/herald/query/all/", "Query: All"),
        ("/file/", "Query: All"),
        ("/harbormaster/", "Query: All Buildables"),
        ("/harbormaster/plan/", "Query: Active Plans"),
        ("/dashboard/", "Query: Active Dashboards"),
        ("/applications/", "Query: Launcher"),
        ("/conduit/", "Query: Modern Methods"),
        ("/flag/", "Query: Flagged"),
        ("/transactions/editengine/", "Query: All Edit Engines"),
    ] {
        let response = get_logged_out(&test_db, path, None).await;
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        assert_eq!(response.status(), StatusCode::OK, "{path}: {reason:?}");
        let page = text(response).await;
        assert!(page.contains(title), "{path}: {page}");
        let next = path.replace('/', "%2F");
        assert!(
            page.contains(&format!("{BASE}auth/start/?next={next}")),
            "{path}: {page}"
        );
        // Nothing to save, and nothing to upload, for a visitor.
        assert!(!page.contains("Save Query"), "{path}");
        assert!(!page.contains("Drop Files to Upload"), "{path}");
    }
    // Only the public dashboard, and the login dialog to create one.
    let page = text(get_logged_out(&test_db, "/dashboard/", None).await).await;
    assert!(page.contains("Open Board"), "{page}");
    assert!(!page.contains("Secret Board"), "{page}");
    assert!(
        page.contains(r#"href="/dashboard/edit/nocreate/""#),
        "{page}"
    );
    // The history of a comment on a revision the visitor can't see: the
    // login page (Rust login on); on one they see, the history as for
    // users (this fixture's comment has a content source Rust leaves to
    // PHP).
    let response = get_logged_out_with(
        &test_db,
        "/transactions/history/PHID-XACT-DREV-hidden01/",
        None,
        true,
    )
    .await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    assert!(page.contains("<title>Login</title>"), "{page}");
    assert!(!page.contains("Hidden"), "{page}");
    let response = get_logged_out(
        &test_db,
        "/transactions/history/PHID-XACT-DREV-comment02/",
        None,
    )
    .await;
    assert_eq!(fallback_reason(&response), "unusual content sources");
    // The modern style and the 404s of pages Rust hasn't checked for
    // visitors stay PHP's.
    for (path, cookie) in [
        (
            "/differential/changeset/?ref=999",
            Some("phab_style=modern"),
        ),
        ("/herald/", Some("phab_style=modern")),
        ("/project/manage/999/", None),
        (
            "/transactions/history/PHID-XACT-DREV-comment02/",
            Some("phab_style=modern"),
        ),
    ] {
        let response = get_logged_out(&test_db, path, cookie).await;
        assert_eq!(fallback_reason(&response), "logged out", "{path}");
    }
    test_db.drop_databases().await;
}

/// Files in the Phabricator style: the documents of a file alice can't
/// see get the policy exception (its Ajax error without a workflow, its
/// page otherwise), the upload dialog is a page outside a workflow, and
/// the file page shows the JSON and Remarkup engines.
#[tokio::test]
async fn file_documents_dialogs_and_engines_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    let json_text = r#"{"a": [1, "x"]}"#;
    let remarkup_text = "**bold** text";
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_file`.file_storageblob (id, data, dateCreated, dateModified) \
             VALUES (901, 'secret', 1, 1), (902, '{json_text}', 1, 1), \
             (903, '{remarkup_text}', 1, 1); \
             INSERT INTO `{{ns}}_file`.file (id, phid, name, mimeType, byteSize, storageEngine, \
               storageFormat, storageHandle, dateCreated, dateModified, authorPHID, secretKey, \
               metadata, mailKey, viewPolicy, isPartial, isDeleted, ttl, isExplicitUpload) VALUES \
             (901, 'PHID-FILE-hidden', 'secret.txt', 'text/plain', 6, 'blob', 'raw', '901', 1, \
               1, '{BOB_PHID}', 'hiddenxxxxxxxxxxxxxx', '{{}}', 'k', 'no-one', 0, 0, NULL, 1), \
             (902, 'PHID-FILE-json', 'a.json', 'text/plain', {json_len}, 'blob', 'raw', '902', \
               1, 1, '{ALICE_PHID}', 'jsonxxxxxxxxxxxxxxxx', '{{}}', 'k', 'users', 0, 0, NULL, 1), \
             (903, 'PHID-FILE-remarkup', 'b.txt', 'text/plain', {remarkup_len}, 'blob', 'raw', \
               '903', 1, 1, '{ALICE_PHID}', 'remarkupxxxxxxxxxxxx', '{{}}', 'k', 'users', 0, 0, \
               NULL, 1)",
            json_len = json_text.len(),
            remarkup_len = remarkup_text.len(),
        ))
        .await;

    // A document of the hidden file, as PHP's file page loads it.
    let path = "/file/document/hexdump/PHID-FILE-hidden/";
    let ajax = [("__ajax__", "true"), ("__metablock__", "3")];
    let response = post(&test_db, path, &ajax, None).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        ajax_error(response).await,
        "{\"code\":\"PhabricatorPolicyException\",\"info\":\"[You Shall Not Pass: Restricted \
         File] (Can View) You do not have permission to view this object. // By default, no \
         one can take this action. The user who uploaded a file can always view and edit it. \
         Files attached to objects are visible to users who can view those objects. Thumbnails \
         are visible only to users who can view the original file.\"}"
    );
    let response = get(&test_db, path, Some(ALICE)).await;
    let page = ok_text(response).await;
    assert!(
        page.contains("<title>You Shall Not Pass: Restricted File</title>"),
        "{page}"
    );

    // The upload dialog as a page.
    let response = get(&test_db, "/file/uploaddialog/single/", Some(ALICE)).await;
    let page = ok_text(response).await;
    for expected in [
        "<title>File</title>",
        r#"<form action="/file/uploaddialog/single/" method="POST""#,
        "Upload File",
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }
    let response = get(&test_db, "/file/uploaddialog/?x=1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "the upload dialog's page");
    // Its post without a file: the dialog again, with its error.
    let token = alice_csrf_token(&test_db).await;
    let form = [
        ("__form__", "1"),
        ("__dialog__", "1"),
        ("__csrf__", token.as_str()),
    ];
    let response = post(&test_db, "/file/uploaddialog/", &form, None).await;
    let page = ok_text(response).await;
    assert!(page.contains("You must choose a file to upload."), "{page}");

    // The JSON and Remarkup engines of the file page.
    let response = get(&test_db, "/file/view/902/json/", Some(ALICE)).await;
    let page = ok_text(response).await;
    assert!(page.contains("document-engine-text"), "{page}");
    assert!(page.contains("&quot;x&quot;"), "{page}");
    let response = get(&test_db, "/file/view/903/remarkup/", Some(ALICE)).await;
    let page = ok_text(response).await;
    assert!(
        page.contains(
            "<div class=\"document-engine-remarkup\"><div class=\"phabricator-remarkup\">\
             <p><strong>bold</strong> text</p></div></div>"
        ),
        "{page}"
    );
    // Text which isn't JSON: PHP's message (`PhutilJSONParser`'s), over
    // the text.
    let response = get(&test_db, "/file/view/903/json/", Some(ALICE)).await;
    let page = ok_text(response).await;
    assert!(
        page.contains(
            "<div class=\"document-engine-error\">This document is not valid JSON: Parse error \
             on line 1 at column 0: Expected one of: &#039;STRING&#039;, &#039;NUMBER&#039;, \
             &#039;NULL&#039;, &#039;TRUE&#039;, &#039;FALSE&#039;, &#039;{&#039;, \
             &#039;[&#039;</div>"
        ),
        "{page}"
    );

    test_db.drop_databases().await;
}

/// Files' search form posts save the query and redirect to its results;
/// the advanced search saves the empty query and shows its form alone.
#[tokio::test]
async fn file_search_posts_and_the_advanced_search_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    let token = alice_csrf_token(&test_db).await;
    // The search form's post saves the query, names included, and
    // redirects to its results.
    let search = [
        ("__form__", "1"),
        ("__csrf__", token.as_str()),
        ("authorPHIDs", ""),
        ("explicit", "true"),
        ("name", "notes"),
        ("order", "oldest"),
    ];
    for path in ["/file/", "/file/query/all/"] {
        let response = post(&test_db, path, &search, None).await;
        assert_eq!(response.status(), StatusCode::FOUND, "{path}");
        let location = response.headers()[header::LOCATION].to_str().unwrap();
        let key = location
            .strip_prefix(&format!("{BASE}file/query/"))
            .and_then(|rest| rest.strip_suffix("/#R"))
            .unwrap_or_else(|| panic!("{location}"));
        let saved = rows(
            &test_db,
            &format!(
                "SELECT CONCAT(engineClassName, ' ', parameters) AS line \
                 FROM `{{ns}}_search`.search_savedquery WHERE queryKey = '{key}'"
            ),
        )
        .await;
        assert_eq!(
            saved,
            [concat!(
                r#"PhabricatorFileSearchEngine {"authorPHIDs":[],"explicit":true,"#,
                r#""createdStart":null,"createdEnd":null,"name":"notes","ids":[],"phids":[],"#,
                r#""subscriberPHIDs":[],"order":"oldest"}"#
            )]
        );
        // Its results: the name's ngrams and words (no file matches).
        let response = get(&test_db, &format!("/file/query/{key}/"), Some(ALICE)).await;
        let page = ok_text(response).await;
        assert!(page.contains("value=\"notes\""), "{page}");
    }
    // The advanced search: the empty query, saved, and its form alone.
    let response = get(&test_db, "/file/query/advanced/", Some(ALICE)).await;
    let page = ok_text(response).await;
    assert!(
        page.contains("<title>⇪ Query: Advanced Search</title>"),
        "{page}"
    );
    assert!(page.contains(">Upload File<"), "{page}");
    let response = get(&test_db, "/file/query/advanced/?query=all", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "the advanced search of a builtin query"
    );
    // Without a valid token, the editor of saved queries, or with a query
    // string: PHP's.
    let bad = [("__form__", "1"), ("__csrf__", "nope"), ("name", "x")];
    let response = post(&test_db, "/file/", &bad, None).await;
    assert_eq!(fallback_reason(&response), "invalid CSRF tokens");
    let response = post(&test_db, "/file/query/edit/", &search, None).await;
    assert_eq!(fallback_reason(&response), "the saved queries' editor");
    let response = post(&test_db, "/file/?x=1", &search, None).await;
    assert_eq!(fallback_reason(&response), "a query string");
    test_db.drop_databases().await;
}

/// The "Saved Queries" pages (`processEditRequest()`) of the list pages'
/// engines (`wip/search-tail-4`): the engine's queries under the
/// controller's crumbs and crumb actions (Portals' own crumb); a visitor's
/// and query strings are PHP's.
#[tokio::test]
async fn list_pages_have_their_saved_queries_pages() {
    let Some(test_db) = setup().await else {
        return;
    };
    let saved = |href: &str| {
        format!(
            r#"<a href="{href}" class="phui-crumb-view phabricator-last-crumb"><span class="phui-crumb-name"> Saved Queries</span> </a>"#
        )
    };
    for (path, expected) in [
        (
            "/flag/query/edit/",
            vec![r#"href="/flag/query/all/""#.to_owned()],
        ),
        (
            "/portal/query/edit/",
            vec![
                r#"<a href="/portal/" class="phui-crumb-view phui-crumb-has-icon">"#.to_owned(),
                "Create Portal".to_owned(),
            ],
        ),
        ("/herald/query/edit/", vec!["Create Herald Rule".to_owned()]),
        ("/feed/query/edit/", Vec::new()),
        ("/notification/query/edit/", Vec::new()),
        ("/people/query/edit/", Vec::new()),
        ("/project/query/edit/", Vec::new()),
        ("/file/query/edit/", vec![">Upload File<".to_owned()]),
        ("/mail/query/edit/", Vec::new()),
        ("/spaces/query/edit/", vec!["Create Space".to_owned()]),
        ("/daemon/bulk/query/edit/", Vec::new()),
        ("/applications/query/edit/", Vec::new()),
        ("/conduit/query/edit/", Vec::new()),
        (
            "/dashboard/query/edit/",
            vec!["Create Dashboard".to_owned()],
        ),
        (
            "/dashboard/panel/query/edit/",
            vec!["Create Panel".to_owned()],
        ),
    ] {
        let mut expected = expected;
        expected.extend([
            "Saved Queries</title>".to_owned(),
            saved(path),
            "Personal Saved Queries".to_owned(),
            "Global Saved Queries".to_owned(),
        ]);
        let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
        assert_page_contains(&test_db, path, &expected).await;
    }
    let response = get(&test_db, "/flag/query/edit/?x=1", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "a search query");
    test_db
        .execute(
            "INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1)",
        )
        .await;
    // A logged-out visitor of a public install: the builtin queries PHP
    // gives them, without "Edit Queries..." in the navigation.
    let page = ok_text(get_logged_out(&test_db, "/project/query/edit/", None).await).await;
    assert!(page.contains("Global Saved Queries"), "{page}");
    assert!(page.contains(r#"href="/project/query/all/""#), "{page}");
    assert!(!page.contains("Edit Queries..."), "{page}");
    assert!(!page.contains("/project/query/joined/"), "{page}");
    test_db.drop_databases().await;
}

/// `wip/search-tail-5`: the advanced searches of twelve engines save
/// PHP's empty query (the key PHP gives it on the copies) and draw its
/// form, or a builtin query's (`?query=<builtin>`), without results.
#[tokio::test]
#[expect(clippy::too_many_lines, reason = "one table of twelve engines")]
async fn advanced_searches_save_phps_empty_queries() {
    let Some(test_db) = setup().await else {
        return;
    };
    for (path, engine, key, field) in [
        (
            "/applications/query/advanced/",
            "PhabricatorAppSearchEngine",
            "tO5dGL2cP3.T",
            "name=\"launchable\"",
        ),
        (
            "/conduit/query/advanced/",
            "PhabricatorConduitSearchEngine",
            "Is21EXsHiLuB",
            "name=\"isStable\"",
        ),
        (
            "/daemon/bulk/query/advanced/",
            "PhabricatorWorkerBulkJobSearchEngine",
            "AG.ylH0dyZF6",
            "name=\"authorPHIDs\"",
        ),
        (
            "/harbormaster/build/query/advanced/",
            "HarbormasterBuildSearchEngine",
            "ztErLN1wayrU",
            "name=\"initiators\"",
        ),
        (
            "/harbormaster/plan/query/advanced/",
            "HarbormasterBuildPlanSearchEngine",
            "4fiVZXQXRRgc",
            "name=\"match\"",
        ),
        (
            "/harbormaster/query/advanced/",
            "HarbormasterBuildableSearchEngine",
            "bkwOxVJM8_jh",
            "name=\"objectPHIDs\"",
        ),
        (
            "/herald/query/advanced/",
            "HeraldRuleSearchEngine",
            "KAG3cncAfsfj",
            "name=\"ruleTypes[]\"",
        ),
        (
            "/mail/query/advanced/",
            "PhabricatorMetaMTAMailSearchEngine",
            "unxjc2EZ.c74",
            "name=\"recipientPHIDs\"",
        ),
        (
            "/feed/query/advanced/",
            "PhabricatorFeedSearchEngine",
            "gA1cyDx3dxMQ",
            "name=\"userPHIDs\"",
        ),
        (
            "/flag/query/advanced/",
            "PhabricatorFlagSearchEngine",
            "v5siUtIXYzxE",
            "name=\"objectFilter\"",
        ),
        (
            "/notification/query/advanced/",
            "PhabricatorNotificationSearchEngine",
            "XQKQ4RAT9XpZ",
            "name=\"unread\"",
        ),
        (
            "/spaces/query/advanced/",
            "PhabricatorSpacesNamespaceSearchEngine",
            "lsVb7N5iWXpE",
            "name=\"active\"",
        ),
    ] {
        let page = ok_text(get(&test_db, path, Some(ALICE)).await).await;
        assert!(
            page.contains("Query: Advanced Search</title>"),
            "{path}: {page}"
        );
        assert!(page.contains(field), "{path}: {page}");
        // `$run_query` is false: "Search" alone, no "Save Query".
        assert!(!page.contains("Save Query"), "{path}: {page}");
        let sql = format!(
            "SELECT CONVERT(queryKey USING utf8mb4) FROM `{{ns}}_search`.search_savedquery WHERE engineClassName = '{engine}'"
        );
        assert_eq!(text_rows(&test_db, &sql).await, [key], "{path}");
        // Asked again, the query keeps its row.
        ok_text(get(&test_db, path, Some(ALICE)).await).await;
        assert_eq!(text_rows(&test_db, &sql).await, [key], "{path}");
    }
    // A builtin query's form: "Inbox" names the viewer as the recipient.
    let page = ok_text(get(&test_db, "/mail/query/advanced/?query=inbox", Some(ALICE)).await).await;
    assert!(page.contains("Query: Inbox</title>"), "{page}");
    assert!(page.contains(r#"name="recipientPHIDs[]" value="#), "{page}");
    // The empty query names no one.
    let page = ok_text(get(&test_db, "/mail/query/advanced/", Some(ALICE)).await).await;
    assert!(
        !page.contains(r#"name="recipientPHIDs[]" value="#),
        "{page}"
    );
    // Other parameters are PHP's.
    let response = get(&test_db, "/spaces/query/advanced/?active=true", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "a search query");
    test_db.drop_databases().await;
}

/// `wip/herald-tail-4`: an advanced search by a viewer who can't use the
/// engine's application gets PHP's answer, the application's policy
/// exception which `PhabricatorController::willBeginExecution()` raises
/// before the controller saves anything: Rust hands the request to PHP
/// before it writes, and no `search_savedquery` row is written; a viewer
/// who may use it gets the form and PHP's row.
#[tokio::test]
async fn advanced_searches_of_applications_the_viewer_cant_use_save_nothing() {
    let Some(test_db) = setup().await else {
        return;
    };
    let count = "SELECT CAST(COUNT(*) AS CHAR) FROM `{ns}_search`.search_savedquery";
    for (path, application) in [
        (
            "/flag/query/advanced/",
            "PHID-APPS-PhabricatorFlagsApplication",
        ),
        (
            "/harbormaster/plan/query/advanced/",
            "PHID-APPS-PhabricatorHarbormasterApplication",
        ),
    ] {
        for policy in ["no-one", "admin"] {
            let hidden = [(
                "phabricator.application-settings",
                serde_json::json!({application: {"policy": {"view": policy}}}),
            )];
            let response = get_configured(&test_db, path, Some(ALICE), &hidden).await;
            assert_eq!(
                response.status(),
                StatusCode::MISDIRECTED_REQUEST,
                "{path} {policy}"
            );
            assert_eq!(
                fallback_reason(&response),
                "policy exceptions Rust doesn't explain",
                "{path} {policy}"
            );
            assert_eq!(text_rows(&test_db, count).await, ["0"], "{path} {policy}");
        }
    }
    // With the application usable, the search saves PHP's empty query.
    let page = ok_text(get(&test_db, "/flag/query/advanced/", Some(ALICE)).await).await;
    assert!(page.contains("Query: Advanced Search</title>"), "{page}");
    assert_eq!(text_rows(&test_db, count).await, ["1"]);
    test_db.drop_databases().await;
}

/// `wip/search-tail-5`: logged-out visitors of a public install get the
/// Saved Queries pages of the engines whose lists Rust draws for them, the
/// advanced searches of dashboards and projects, and the webhook lists.
#[tokio::test]
async fn logged_out_visitors_get_saved_queries_pages_and_advanced_searches() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1)",
        )
        .await;
    for path in [
        "/applications/query/edit/",
        "/differential/query/edit/",
        "/diffusion/query/edit/",
        "/diffusion/commit/query/edit/",
        "/dashboard/query/edit/",
        "/herald/query/edit/",
        "/daemon/bulk/query/edit/",
        // `wip/search-tail-6`: the global search's.
        "/search/query/edit/",
    ] {
        let page = ok_text(get_logged_out(&test_db, path, None).await).await;
        assert!(page.contains("Saved Queries</title>"), "{path}: {page}");
        assert!(page.contains("Global Saved Queries"), "{path}: {page}");
        assert!(!page.contains("Edit Queries..."), "{path}: {page}");
    }
    // The builtin queries of logged-in viewers aren't listed.
    let page = ok_text(get_logged_out(&test_db, "/daemon/bulk/query/edit/", None).await).await;
    assert!(!page.contains("Authored Jobs"), "{page}");
    // Engines whose lists are PHP's for visitors, and visitors with
    // global named queries of the engine, are PHP's.
    let response = get_logged_out(&test_db, "/people/query/edit/", None).await;
    assert_eq!(fallback_reason(&response), "logged out");
    test_db
        .execute(
            "INSERT INTO `{ns}_search`.search_namedquery (userPHID, engineClassName, \
               queryName, queryKey, isBuiltin, isDisabled, sequence, dateCreated, \
               dateModified) VALUES ('scope.global', 'PhabricatorAppSearchEngine', \
               'Everything', 'everything00', 0, 0, 0, 1, 1)",
        )
        .await;
    let response = get_logged_out(&test_db, "/applications/query/edit/", None).await;
    assert_eq!(fallback_reason(&response), "saved search queries");
    for path in [
        "/dashboard/query/advanced/",
        "/portal/query/advanced/",
        "/project/query/advanced/",
    ] {
        let page = ok_text(get_logged_out(&test_db, path, None).await).await;
        assert!(
            page.contains("Query: Advanced Search</title>"),
            "{path}: {page}"
        );
    }
    let page = ok_text(get_logged_out(&test_db, "/herald/webhook/query/all/", None).await).await;
    assert!(page.contains("Query: All</title>"), "{page}");
    assert!(page.contains("No webhooks found."), "{page}");
    test_db.drop_databases().await;
}

/// The text of an answer which must be Rust's page.
async fn ok_text(response: Response) -> String {
    let status = response.status();
    let reason = response
        .headers()
        .get(FALLBACK_HEADER)
        .map(|value| value.to_str().unwrap().to_owned());
    assert_eq!(status, StatusCode::OK, "{reason:?}");
    text(response).await
}

/// `wip/system-tail-2`: a logged-out visitor of a public install gets the
/// bulk job list (`shouldAllowPublic()`; "Authored Jobs" is a 404 for
/// them, as PHP's builtin list hides it), and saved fulltext queries'
/// results without "Save Query" (`$user->isLoggedIn()`).
#[tokio::test]
async fn logged_out_visitors_get_bulk_jobs_and_fulltext_results() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1); \
             INSERT INTO `{ns}_search`.search_savedquery (engineClassName, parameters, \
               dateCreated, dateModified, queryKey) VALUES \
             ('PhabricatorSearchApplicationSearchEngine', '{\"query\":\"nothing\"}', 1, 1, \
               'non000000001')",
        )
        .await;
    let response = get_logged_out(&test_db, "/daemon/bulk/", None).await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{:?}",
        response.headers()
    );
    let bulk = text(response).await;
    assert!(
        bulk.contains("<title>\u{262f} Query: All Jobs</title>"),
        "{bulk}"
    );
    assert!(!bulk.contains("Authored Jobs"), "{bulk}");
    // "Authored Jobs" isn't a visitor's query: PHP's 404 page, as users
    // get it for a key no query has.
    let response = get_logged_out(&test_db, "/daemon/bulk/query/authored/", None).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let page = text(response).await;
    assert!(page.contains("<title>404 Not Found</title>"), "{page}");
    let response = get_logged_out(&test_db, "/search/query/non000000001/", None).await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{:?}",
        response.headers()
    );
    let results = text(response).await;
    assert!(
        results.contains("No results found for this query."),
        "{results}"
    );
    assert!(!results.contains("Save Query"), "{results}");
    // The dialogs of the applications' policies, as pages.
    let response = get_logged_out(
        &test_db,
        "/policy/explain/PHID-APPS-PhabricatorHeraldApplication/herald.webhooks/",
        None,
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{:?}",
        response.headers()
    );
    let explained = text(response).await;
    assert!(
        explained.contains("<strong>Can Create Webhooks:</strong> Administrators"),
        "{explained}"
    );
    // A project which doesn't exist: PHP's answer to visitors.
    let response = get_logged_out(&test_db, "/policy/explain/PHID-PROJ-nothing/view/", None).await;
    assert_eq!(fallback_reason(&response), "logged out");
    // A space which doesn't exist: PHP's 404 page too; an existing one is
    // PHP's.
    let response = get_logged_out(&test_db, "/S7", None).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let page = text(response).await;
    assert!(page.contains("<title>404 Not Found</title>"), "{page}");
    test_db
        .execute(
            "INSERT INTO `{ns}_spaces`.spaces_namespace (id, phid, namespaceName, viewPolicy, \
               editPolicy, isDefaultNamespace, description, isArchived, dateCreated, \
               dateModified) VALUES \
             (7, 'PHID-SPCE-seven', 'Seven', 'public', 'admin', NULL, '', 0, 1, 1)",
        )
        .await;
    let response = get_logged_out(&test_db, "/S7", None).await;
    assert_eq!(fallback_reason(&response), "logged out");
    // Space IDs Rust doesn't read (past `i64`, a leading zero) are PHP's,
    // whatever Differential's policy: they don't fall to the revision page.
    for path in ["/S99999999999999999999", "/S07"] {
        let response = get_logged_out(&test_db, path, None).await;
        assert_eq!(
            fallback_reason(&response),
            "a space ID Rust doesn't read",
            "{path}"
        );
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(
            fallback_reason(&response),
            "a space ID Rust doesn't read",
            "{path}"
        );
    }
    test_db.drop_databases().await;
}

/// `wip/logged-out-6`: a visitor's diff changeset lists and Harbormaster
/// results answer PHP's 404 for objects they can't load (with the
/// logged-out chrome); the modern style and Harbormaster's command
/// dialogs stay PHP's, and so does a login link of a path with a
/// semicolon PHP encodes (`%3B`) when the page is PHP's.
#[tokio::test]
async fn logged_out_visitors_get_harbormaster_and_changeset_list_404s() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1)",
        )
        .await;
    for path in [
        "/differential/diff/1/changesets/",
        "/harbormaster/unit/1/",
        "/harbormaster/lint/1/",
        "/harbormaster/unit/view/1/",
        "/harbormaster/log/view/1/",
        "/harbormaster/build/1/",
    ] {
        let response = get_logged_out(&test_db, path, None).await;
        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "{path}: {:?}",
            response.headers()
        );
        let page = text(response).await;
        assert!(page.contains("404 Not Found"), "{path}: {page}");
    }
    for (path, cookie) in [
        (
            "/differential/diff/1/changesets/",
            Some("phab_style=modern"),
        ),
        ("/harbormaster/unit/1/", Some("phab_style=modern")),
        ("/harbormaster/build/restart/1/", None),
    ] {
        let response = get_logged_out(&test_db, path, cookie).await;
        assert_eq!(fallback_reason(&response), "logged out", "{path}");
    }
    test_db.drop_databases().await;
}

/// `wip/logged-out-7`: a logged-out visitor of a public install gets PHP's
/// 404 of revisions, files, Herald rules, build plans and steps which
/// don't exist, in the logged-out chrome; with Rust login on, the login
/// page of the forms PHP shows only to users, before anything is loaded
/// (objects which don't exist included). The modern style stays PHP's.
#[tokio::test]
async fn logged_out_visitors_get_404s_of_missing_objects_and_login_pages() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1); \
             INSERT INTO `{ns}_auth`.auth_providerconfig (phid, providerClass, providerType, \
               providerDomain, isEnabled, shouldAllowLogin, shouldAllowRegistration, \
               shouldAllowLink, shouldAllowUnlink, shouldTrustEmails, properties, dateCreated, \
               dateModified, shouldAutoLogin) VALUES \
             ('PHID-AUTH-bmo', 'PhabricatorBMOAuthProvider', 'bmo', 'bugzilla.mozilla.org', \
               1, 1, 1, 1, 1, 0, '{\"oauth:app:id\":\"client\",\"oauth:app:secret\":\"s3cret\"}', \
               1, 1, 0)",
        )
        .await;
    for path in [
        "/D999999",
        "/D999999/new/",
        "/F999999",
        "/file/view/999999/",
        "/file/view/999999/source/",
        "/file/info/PHID-FILE-nothing/",
        "/H999999",
        "/harbormaster/plan/999999/",
        "/harbormaster/step/view/999999/",
    ] {
        let response = get_logged_out(&test_db, path, None).await;
        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "{path}: {:?}",
            response.headers()
        );
        let page = text(response).await;
        assert!(page.contains("404 Not Found"), "{path}: {page}");
        let response = get_logged_out(&test_db, path, Some("phab_style=modern")).await;
        assert_eq!(
            response.status(),
            StatusCode::MISDIRECTED_REQUEST,
            "{path}: {:?}",
            response.headers()
        );
    }
    for path in [
        "/people/editprofile/999999/",
        "/herald/edit/999999/",
        "/differential/revision/edit/999999/",
        "/differential/revision/update/999999/",
        "/project/999999/item/configure/",
        "/harbormaster/step/edit/999999/",
        "/harbormaster/build/abort/999999/",
        "/transactions/editengine/nothing/sort/edit/",
        "/notification/query/unread/",
        "/settings/user/nobody/page/display/",
    ] {
        let response = get_logged_out_with(&test_db, path, None, true).await;
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        assert_eq!(response.status(), StatusCode::OK, "{path}: {reason:?}");
        let next = format!("next_uri=1700000000%2C{}", path.replace('/', "%2F"));
        assert!(
            response
                .headers()
                .get_all(header::SET_COOKIE)
                .iter()
                .any(|line| line.to_str().unwrap().starts_with(&next)),
            "{path}: {:?}",
            response.headers()
        );
        let page = text(response).await;
        assert!(page.contains("<title>Login</title>"), "{path}: {page}");
        // Without Rust login, PHP's.
        let response = get_logged_out(&test_db, path, None).await;
        assert_eq!(fallback_reason(&response), "logged out", "{path}");
    }
    test_db.drop_databases().await;
}

/// The dashboard lists, the console and the home menu's items, which PHP
/// shows to visitors, are Rust's in the Phabricator style
/// (`wip/system-tail-3`), without "Authored", which PHP lists only for
/// users (its 404); the modern style is PHP's.
#[tokio::test]
async fn visitors_see_the_dashboard_lists_and_home_items() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1)",
        )
        .await;
    for (path, expected) in [
        ("/dashboard/panel/", "All Panels"),
        ("/dashboard/panel/query/all/", "All Panels"),
        ("/portal/", "All Portals"),
        ("/dashboard/console/", "Dashboard Console"),
        (
            "/home/menu/view/1/",
            "<span class=\"phui-list-item-name\">Favorites</span>",
        ),
    ] {
        let response = get_logged_out(&test_db, path, None).await;
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        assert_eq!(response.status(), StatusCode::OK, "{path}: {reason:?}");
        let page = text(response).await;
        assert!(page.contains(expected), "{path}: {page}");
        assert!(!page.contains("/query/authored/"), "{path}: {page}");
    }
    let response = get_logged_out(&test_db, "/dashboard/panel/query/authored/", None).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = get_logged_out(&test_db, "/dashboard/panel/", Some("phab_style=modern")).await;
    assert_eq!(fallback_reason(&response), "logged out");
    test_db.drop_databases().await;
}

/// `wip/dashboards-tail-2`: the advanced search of dashboards, panels and
/// portals (the form of the empty query, saved with PHP's key) and their
/// "Saved Queries" pages, for users; a visitor's are PHP's.
#[tokio::test]
async fn advanced_search_and_saved_queries_of_dashboards_render() {
    let Some(test_db) = setup().await else {
        return;
    };
    for (path, expected) in [
        (
            "/dashboard/query/advanced/",
            r#"<input id="UQ0_6" type="checkbox" name="editable[]" value="editable" />"#,
        ),
        (
            "/dashboard/panel/query/advanced/",
            r#"<option selected="selected" value="">(All Types)</option>"#,
        ),
        (
            "/portal/query/advanced/",
            r#"<label class="aphront-form-label" for="UQ0_1">Tags</label>"#,
        ),
    ] {
        assert_page_contains(
            &test_db,
            path,
            &[
                "<title>Query: Advanced Search</title>",
                expected,
                r#"<button type="submit" name="__submit__">Search</button>"#,
            ],
        )
        .await;
    }
    let saved = rows(
        &test_db,
        "SELECT CONCAT(engineClassName, ' ', queryKey) AS line \
         FROM `{ns}_search`.search_savedquery ORDER BY id",
    )
    .await;
    assert_eq!(
        saved,
        [
            "PhabricatorDashboardSearchEngine PuGOVh.zQ4Xd",
            "PhabricatorDashboardPanelSearchEngine F1UhsYz_C8Pm",
            "PhabricatorDashboardPortalSearchEngine POYv51FkrkMe",
        ]
    );
    for (path, crumb) in [
        ("/dashboard/query/edit/", "/dashboard/edit/form/default/"),
        ("/dashboard/panel/query/edit/", "/dashboard/panel/edit/"),
        ("/portal/query/edit/", "/portal/edit/form/default/"),
    ] {
        assert_page_contains(
            &test_db,
            path,
            &[
                "<title>Saved Queries</title>",
                &format!(r#"<a href="{crumb}" class="phui-crumbs-action""#),
            ],
        )
        .await;
    }
    // The portals' own application crumb.
    assert_page_contains(
        &test_db,
        "/portal/query/edit/",
        &[r#"<a href="/portal/" class="phui-crumb-view phui-crumb-has-icon">"#],
    )
    .await;
    test_db
        .execute(
            "INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1)",
        )
        .await;
    // `wip/search-tail-5`: visitors' too.
    for (path, title) in [
        (
            "/dashboard/query/advanced/",
            "Query: Advanced Search</title>",
        ),
        ("/portal/query/edit/", "Saved Queries</title>"),
    ] {
        let page = ok_text(get_logged_out(&test_db, path, None).await).await;
        assert!(page.contains(title), "{path}: {page}");
    }
    test_db.drop_databases().await;
}

/// `wip/dashboards-tail-2`: the form of a form item shows its form's
/// token as `PhabricatorEditEngineDatasource`'s result (the form's name,
/// the engine's icon), as on the favorites' builtin form items.
#[tokio::test]
async fn form_items_show_their_form_token() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_dashboards(&test_db).await;
    test_db
        .execute(
            "INSERT INTO `{ns}_search`.search_profilepanelconfiguration (id, phid, \
               profilePHID, menuItemKey, builtinKey, menuItemOrder, visibility, \
               menuItemProperties, dateCreated, dateModified, customPHID) VALUES \
             (40, 'PHID-PANL-40', 'PHID-PRTL-team', 'editengine', NULL, NULL, 'visible', \
               '{\"formKey\":\"differential.revision/default\"}', 1, 1, NULL)",
        )
        .await;
    assert_page_contains(
        &test_db,
        "/portal/view/1/edit/40/",
        &[
            concat!(
                r#"<a class="jx-tokenizer-token  "><span class="phui-icon-view phui-font-fa fa-cog"></span>"#,
                r#"Create Revision<input type="hidden" name="formKey[]" value="differential.revision/default" />"#,
            ),
            r"&quot;value&quot;:{&quot;differential.revision\/default&quot;:&quot;Create Revision&quot;},&quot;icons&quot;:{&quot;differential.revision\/default&quot;:&quot;fa-cog&quot;},&quot;types&quot;:{&quot;differential.revision\/default&quot;:null},&quot;colors&quot;:{&quot;differential.revision\/default&quot;:null}",
        ],
    )
    .await;
    test_db.drop_databases().await;
}

/// `wip/dashboards-tail-2`: the create forms of portals (`/portal/edit/`)
/// and the builtin forms of dashboards and portals (`/edit/form/default/`,
/// whose forms post to their own URI) in the Phabricator style.
#[tokio::test]
async fn create_forms_of_dashboards_and_portals_render_at_their_builtin_uri() {
    let Some(test_db) = setup().await else {
        return;
    };
    for (path, expected) in [
        (
            "/portal/edit/",
            [
                "<title>Create Portal</title>",
                r#"<form class="" action="/portal/edit/" method="POST">"#,
            ],
        ),
        (
            "/portal/edit/form/default/",
            [
                r#"<a href="/portal/" class="phui-crumb-view phui-crumb-has-icon">"#,
                r#"<form class="" action="/portal/edit/form/default/" method="POST">"#,
            ],
        ),
        (
            "/dashboard/edit/form/default/",
            [
                "<title>Create Dashboard</title>",
                r#"<form class="" action="/dashboard/edit/form/default/" method="POST">"#,
            ],
        ),
    ] {
        assert_page_contains(&test_db, path, &expected).await;
    }
    test_db.drop_databases().await;
}

/// `wip/dashboards-tail-2`: a logged-out visitor of a public install sees
/// public dashboards, panels (`/W1`, the standalone and Ajax renderings)
/// and portals in the Phabricator style, with "Flag For Later" disabled;
/// a query panel of a builtin query only users have shows PHP's
/// exception, flags none; the modern style is PHP's, and so is a saved
/// query of `viewer()`.
#[tokio::test]
async fn visitors_see_public_dashboards_and_panels() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_dashboards(&test_db).await;
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_dashboard`.dashboard SET viewPolicy = 'public', layoutConfig = \
               '{{\"layoutMode\":\"layout-mode-full\",\"panelRefs\":[{{\"panelKey\":\"k1\",\
               \"panelPHID\":\"PHID-DSHP-text\",\"columnKey\":\"main\"}}]}}' WHERE id = 1; \
             UPDATE `{{ns}}_dashboard`.dashboard_panel SET viewPolicy = 'public' WHERE id <> 3; \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1); \
             UPDATE `{{ns}}_dashboard`.dashboard_portal SET viewPolicy = 'public'; \
             INSERT INTO `{{ns}}_dashboard`.dashboard_panel (id, phid, name, panelType, \
               viewPolicy, editPolicy, isArchived, properties, dateCreated, dateModified, \
               authorPHID) VALUES \
             (5, 'PHID-DSHP-active', 'Active', 'query', 'public', 'users', 0, \
               '{{\"class\":\"DifferentialRevisionSearchEngine\",\"key\":\"active\"}}', 1, 1, \
               '{ALICE_PHID}'), \
             (6, 'PHID-DSHP-flags', 'Flags', 'query', 'public', 'users', 0, \
               '{{\"class\":\"PhabricatorFlagSearchEngine\",\"key\":\"all\"}}', 1, 1, \
               '{ALICE_PHID}'), \
             (7, 'PHID-DSHP-saved', 'Saved', 'query', 'public', 'users', 0, \
               '{{\"class\":\"DifferentialRevisionSearchEngine\",\"key\":\"abcdefgh1234\"}}', \
               1, 1, '{ALICE_PHID}'); \
             INSERT INTO `{{ns}}_search`.search_savedquery (engineClassName, parameters, \
               dateCreated, dateModified, queryKey) VALUES \
             ('DifferentialRevisionSearchEngine', '{{\"authorPHIDs\":[\"viewer()\"]}}', 1, 1, \
               'abcdefgh1234')"
        ))
        .await;
    let disabled_flag = r#"class="phabricator-action-view phabricator-action-view-disabled phabricator-action-view-href action-has-icon" style=""><a href="/flag/edit/"#;
    for (path, expected) in [
        (
            "/dashboard/view/1/",
            vec![
                "<title>Team &lt;b&gt;</title>",
                disabled_flag,
                "Dashboard Used By",
            ],
        ),
        (
            "/W1",
            vec!["<title>W1 Notes</title>", disabled_flag, "Hello"],
        ),
        ("/dashboard/panel/render/1/", vec!["Hello"]),
        (
            "/W5",
            vec![concat!(
                "<strong>Exception</strong>: Query &quot;active&quot; is unknown to ",
                "application search engine &quot;DifferentialRevisionSearchEngine&quot;!"
            )],
        ),
        ("/W6", vec!["No flags found."]),
        ("/portal/view/1/", vec!["Team Portal"]),
    ] {
        let response = get_logged_out(&test_db, path, None).await;
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        assert_eq!(response.status(), StatusCode::OK, "{path}: {reason:?}");
        let page = text(response).await;
        for expected in expected {
            assert!(page.contains(expected), "{path}: {expected}: {page}");
        }
        // The "Manage Portal" item has no view for a visitor.
        assert!(!page.contains("Manage Portal"), "{path}: {page}");
    }
    // The Ajax answer of the dashboard's asynchronous panels.
    let response = post_logged_out(
        &test_db,
        "/dashboard/panel/render/5/",
        &[
            ("__ajax__", "true"),
            ("parentPanelPHIDs", ""),
            ("headerMode", "normal"),
        ],
    )
    .await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    assert!(
        text(response)
            .await
            .contains("unknown to application search engine")
    );
    // A panel and a dashboard the visitor can't see: PHP's policy page.
    let response = get_logged_out(&test_db, "/W3", None).await;
    assert_ne!(response.status(), StatusCode::OK);
    for (path, cookie) in [
        ("/W7", None),
        ("/dashboard/view/1/", Some("phab_style=modern")),
        ("/W1", Some("phab_style=modern")),
        ("/portal/view/1/", Some("phab_style=modern")),
    ] {
        let response = get_logged_out(&test_db, path, cookie).await;
        assert_eq!(fallback_reason(&response), "logged out", "{path}");
    }
    test_db.drop_databases().await;
}

/// `wip/logged-out-8`: Home's menu forms and "Configure Menu" for a
/// visitor of a public install, who has no edit mode: the 404 of
/// "Configure Menu" and of types Home can't take, the redirect of a stored
/// builtin item to its edit form, and PHP 8's exception of the undefined
/// `$custom_phid` on the forms, in the logged-out chrome; a builtin item
/// not stored yet (`CAN_EDIT`), posts and the modern style are PHP's.
#[tokio::test]
async fn visitors_get_phps_answers_on_home_menu_forms() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1); \
             INSERT INTO `{ns}_search`.search_profilepanelconfiguration (id, phid, \
               profilePHID, menuItemKey, builtinKey, menuItemOrder, visibility, \
               menuItemProperties, dateCreated, dateModified, customPHID) VALUES \
             (3, 'PHID-PANL-3', 'PHID-APPS-PhabricatorHomeApplication', 'home.dashboard', \
               'home.dashboard', NULL, 'visible', '{}', 1, 1, NULL)",
        )
        .await;
    for path in [
        "/home/menu/configure/",
        "/home/menu/configure/global/",
        "/home/menu/configure/custom/",
        "/home/menu/new/global/portal/",
        "/home/menu/new/custom/nothing/",
        "/home/menu/edit/0/",
        "/home/menu/builtin/nothing/",
    ] {
        let response = get_logged_out(&test_db, path, None).await;
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "{path}: {reason:?}"
        );
        let page = text(response).await;
        assert!(
            page.contains("<title>404 Not Found</title>"),
            "{path}: {page}"
        );
        assert!(
            page.contains("phabricator-core-login-button"),
            "{path}: {page}"
        );
    }
    for path in [
        "/home/menu/new/global/link/",
        "/home/menu/new/custom/motivator/",
        "/home/menu/new/global/application/",
        "/home/menu/edit/3/",
        "/home/menu/edit/99/",
        "/home/menu/edit/01/",
    ] {
        let response = get_logged_out(&test_db, path, None).await;
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        assert_eq!(
            response.status(),
            StatusCode::INTERNAL_SERVER_ERROR,
            "{path}: {reason:?}"
        );
        let page = text(response).await;
        assert!(
            page.contains("<title>Unhandled Exception (&quot;RuntimeException&quot;)</title>"),
            "{path}: {page}"
        );
        assert!(
            page.contains(
                r#"<div class="exception-message">Undefined variable $custom_phid</div>"#
            ),
            "{path}: {page}"
        );
        assert!(
            page.contains(r#"<a href="/home/" class="phui-crumb-view phui-crumb-has-icon">"#),
            "{path}: {page}"
        );
    }
    let response = get_logged_out(&test_db, "/home/menu/builtin/home.dashboard/", None).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        response.headers()[header::LOCATION],
        format!("{BASE}home/menu/edit/3/")
    );
    for (path, cookie, reason) in [
        (
            "/home/menu/builtin/home.launcher/",
            None,
            "builtin items visitors can't edit",
        ),
        (
            "/home/menu/edit/3/",
            Some("phab_style=modern"),
            "logged out",
        ),
    ] {
        let response = get_logged_out(&test_db, path, cookie).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    let response = post_logged_out(&test_db, "/home/menu/edit/3/", &[]).await;
    assert_eq!(fallback_reason(&response), "logged out");
    test_db.drop_databases().await;
}

/// `/policy/explain/PHID-DIFF-.../view/` (`wip/system-tail-3`): a diff of
/// a revision inherits its policies (the revision's tag, the most open
/// policy), a diff without one has its own and its author's rule.
#[tokio::test]
async fn policies_of_diffs_are_explained() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES \
             (71, 'Fix <it>', 'PHID-DREV-71', 'published', '', '', '{ALICE_PHID}', 1, 1, \
               '{{}}', 'k', 'users', 'users', NULL, '{{}}', 'PHID-DIFF-71'); \
             INSERT INTO `{{ns}}_differential`.differential_diff (id, phid, revisionID, \
               authorPHID, repositoryPHID, lintStatus, unitStatus, lineCount, creationMethod, \
               dateCreated, dateModified, viewPolicy) VALUES \
             (71, 'PHID-DIFF-71', 71, '{ALICE_PHID}', NULL, 0, 0, 0, 'web', 1, 1, 'users'), \
             (72, 'PHID-DIFF-72', NULL, '{ALICE_PHID}', NULL, 0, 0, 0, 'web', 1, 1, 'users'), \
             (73, 'PHID-DIFF-73', NULL, '{BOB_PHID}', NULL, 0, 0, 0, 'web', 1, 1, '{BOB_PHID}'), \
             (74, 'PHID-DIFF-74', NULL, '{ALICE_PHID}', 'PHID-REPO-x', 0, 0, 0, 'web', 1, 1, \
               'users')"
        ))
        .await;
    let response = get(&test_db, "/policy/explain/PHID-DIFF-71/view/", Some(ALICE)).await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    for expected in [
        "<title>Policy Details: Diff 71</title>",
        "Required Capabilities on Other Objects",
        r#"<strong>Can View:</strong> <a href="/D71" class="phui-tag-view"#,
        "D71: Fix &lt;it&gt;",
        "This diff is attached to a revision, and inherits its policies.",
        "<p><strong>Can View:</strong> All Users</p>",
        r#"href="/differential/diff/71/""#,
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }
    let response = get(&test_db, "/policy/explain/PHID-DIFF-72/view/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(page.contains("The author of a diff can see it."), "{page}");
    assert!(!page.contains("Required Capabilities"), "{page}");
    for path in [
        "/policy/explain/PHID-DIFF-72/edit/",
        "/policy/explain/PHID-DIFF-99/view/",
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
    for (path, reason) in [
        (
            "/policy/explain/PHID-DIFF-73/view/",
            "the policies of objects the viewer can't see",
        ),
        // The repository's (here missing) view policy hides it.
        (
            "/policy/explain/PHID-DIFF-74/view/",
            "the policies of objects the viewer can't see",
        ),
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    test_db.drop_databases().await;
}

/// `/search/handle/` of commits and repositories (`wip/diffusion-tail-4`):
/// their names, the Diffusion icon, an inactive repository's struck link;
/// a hidden repository's and commit's "Restricted" handles (the lock, the
/// disabled tag, a `span` rendered first) and a missing commit's "Unknown
/// Object" handle, as PHP's handle query loads them.
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one fixture, each hidden and visible handle type"
)]
async fn handles_of_commits_and_repositories_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_repositories(&test_db).await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_repository`.repository (id, phid, name, callsign, \
               repositorySlug, versionControlSystem, details, dateCreated, dateModified, \
               viewPolicy, editPolicy, pushPolicy, localPath) VALUES \
             (3, 'PHID-REPO-bobs', 'Bob <b>', NULL, NULL, 'git', \
               '{{\"tracking-enabled\":\"active\"}}', 1, 1, '{BOB_PHID}', '{BOB_PHID}', \
               'users', '/nowhere/3/'); \
             INSERT INTO `{{ns}}_repository`.repository_commit (id, repositoryID, phid, \
               commitIdentifier, epoch, auditStatus, summary, importStatus, authorPHID) VALUES \
             (3, 3, 'PHID-CMIT-bobs', 'aaaa2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c', 1, 'none', \
               'Hidden', 1035, NULL)"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/search/handle/PHID-CMIT-one/",
        &[
            "<title>Handle: PHID-CMIT-one</title>",
            r#"<tr class="alt"><td class="header">PHID Type</td><td class="wide">CMIT</td></tr><tr><td class="header">URI</td><td class="wide">/R1:9f1c2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c</td></tr>"#,
            r#"<td class="header">Icon</td><td class="wide"><span class="visual-only phui-icon-view phui-font-fa fa-code" data-meta="0_1" aria-hidden="true"></span></td>"#,
            r#"<td class="header">Object Name</td><td class="wide">R1:9f1c2e3d4b5a</td>"#,
            r#"<td class="header">Full Name</td><td class="wide">R1:9f1c2e3d4b5a: One</td>"#,
            r#"<a href="/R1:9f1c2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c" class="phui-tag-view phui-tag-type-shade phui-tag-blue phui-tag-shade phui-tag-icon-view "><span class="phui-tag-core "><span class="visual-only phui-icon-view phui-font-fa fa-code" data-meta="0_2" aria-hidden="true"></span>R1:9f1c2e3d4b5a: One</span></a>"#,
            r#"<td class="header">Link</td><td class="wide"><a href="/R1:9f1c2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c" class="phui-handle">R1:9f1c2e3d4b5a: One</a></td>"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/search/handle/PHID-REPO-parity/",
        &[
            r#"<td class="header">URI</td><td class="wide">/diffusion/1/</td>"#,
            r#"<td class="header">Name</td><td class="wide">R1</td>"#,
            r#"<td class="header">Full Name</td><td class="wide">R1 Parity &lt;i&gt;</td>"#,
            r#"<td class="header">Link</td><td class="wide"><a href="/diffusion/1/" class="phui-handle handle-status-closed">R1 Parity &lt;i&gt;</a></td>"#,
            r#"<a href="/diffusion/1/" class="button button-grey" name="__cancel__" data-sigil="jx-workflow-button" data-meta="0_0">Done</a>"#,
        ],
    )
    .await;
    for (path, name) in [
        ("/search/handle/PHID-REPO-bobs/", "Restricted Repository"),
        (
            "/search/handle/PHID-CMIT-bobs/",
            "Restricted Diffusion Commit",
        ),
    ] {
        assert_page_contains(
            &test_db,
            path,
            &[
                r#"<td class="header">URI</td><td class="wide"></td>"#,
                r#"<td class="header">Icon</td><td class="wide"><span class="visual-only phui-icon-view phui-font-fa fa-lock" data-meta="0_2" aria-hidden="true"></span></td>"#,
                &format!(r#"<td class="header">Object Name</td><td class="wide">{name}</td>"#),
                &format!(
                    r#"<td class="header">Tag</td><td class="wide"><span class="phui-tag-view phui-tag-type-shade phui-tag-disabled phui-tag-shade phui-tag-icon-view "><span class="phui-tag-core "><span class="visual-only phui-icon-view phui-font-fa fa-lock" data-meta="0_3" aria-hidden="true"></span>{name}</span></span></td>"#
                ),
                &format!(
                    r#"<td class="header">Link</td><td class="wide"><span class="phui-handle"><span class="visual-only phui-icon-view phui-font-fa fa-lock lightgreytext" data-meta="0_0" aria-hidden="true"></span>{name}</span></td>"#
                ),
                r#"<a href="/" class="button button-grey" name="__cancel__" data-sigil="jx-workflow-button" data-meta="0_1">Done</a>"#,
            ],
        )
        .await;
    }
    assert_page_contains(
        &test_db,
        "/search/handle/PHID-CMIT-missing/",
        &[
            r#"<td class="header">Icon</td><td class="wide"><span class="visual-only phui-icon-view phui-font-fa fa-code" data-meta="0_1" aria-hidden="true"></span></td>"#,
            r#"<td class="header">Full Name</td><td class="wide">Unknown Object (Diffusion Commit)</td>"#,
            r#"<span class="phui-tag-view phui-tag-type-shade phui-tag-blue phui-tag-shade phui-tag-icon-view "><span class="phui-tag-core "><span class="visual-only phui-icon-view phui-font-fa fa-code" data-meta="0_2" aria-hidden="true"></span>Unknown Object (Diffusion Commit)</span></span>"#,
            r#"<td class="header">Link</td><td class="wide"><span class="phui-handle">Unknown Object (Diffusion Commit)</span></td>"#,
        ],
    )
    .await;
    // `wip/logged-out-8`: a revision and a project the viewer can't see
    // are "Restricted" too; one which doesn't exist is PHP's "Unknown
    // Object".
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, properties, activeDiffPHID) VALUES \
             (8, 'Secret', 'PHID-DREV-bobs', 'accepted', '', '', '{BOB_PHID}', 1, 1, '{{}}', \
               'k', '{BOB_PHID}', '{BOB_PHID}', '{{}}', 'PHID-DIFF-none'); \
             INSERT INTO `{{ns}}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, \
               mailKey, isMembershipLocked, profileImagePHID, projectPath, projectDepth, \
               projectPathKey, hasWorkboard, hasMilestones, hasSubprojects, spacePHID, \
               properties, subtype) VALUES \
             (80, 'bobs', 'PHID-PROJ-bobs', '{BOB_PHID}', 1, 1, 0, '{BOB_PHID}', \
               '{BOB_PHID}', '{BOB_PHID}', 'project', 'blue', 'k', 0, NULL, 'bobs', 0, \
               'bbbb', 0, 0, 0, NULL, '{{}}', 'default')"
        ))
        .await;
    for (path, name) in [
        (
            "/search/handle/PHID-DREV-bobs/",
            "Restricted Differential Revision",
        ),
        ("/search/handle/PHID-PROJ-bobs/", "Restricted Project"),
    ] {
        assert_page_contains(
            &test_db,
            path,
            &[
                r#"<td class="header">URI</td><td class="wide"></td>"#,
                &format!(r#"<td class="header">Full Name</td><td class="wide">{name}</td>"#),
                &format!(
                    r#"<td class="header">Link</td><td class="wide"><span class="phui-handle"><span class="visual-only phui-icon-view phui-font-fa fa-lock lightgreytext" data-meta="0_0" aria-hidden="true"></span>{name}</span></td>"#
                ),
            ],
        )
        .await;
    }
    // A viewer who can't use Projects or Differential: PHP's handle
    // query loads nothing of their types (`canViewerUseQueryApplication()`),
    // "Unknown Object" even for an object they would see: a visitor of a
    // public install, on a public revision and a public project, when the
    // applications are for users. PHP's.
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_revision SET viewPolicy = 'public' \
               WHERE id = 1; \
             UPDATE `{ns}_project`.project SET viewPolicy = 'public' WHERE id = 80; \
             INSERT IGNORE INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1)",
        )
        .await;
    for path in [
        "/search/handle/PHID-DREV-one/",
        "/search/handle/PHID-PROJ-bobs/",
    ] {
        let response = get_logged_out_configured(&test_db, path, (None, false), &[]).await;
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        assert_eq!(response.status(), StatusCode::OK, "{path}: {reason:?}");
        let page = text(response).await;
        assert!(!page.contains("Restricted"), "{path}: {page}");
    }
    for (application, path) in [
        (
            "PHID-APPS-PhabricatorDifferentialApplication",
            "/search/handle/PHID-DREV-one/",
        ),
        (
            "PHID-APPS-PhabricatorProjectApplication",
            "/search/handle/PHID-PROJ-bobs/",
        ),
    ] {
        let settings = [(
            "phabricator.application-settings",
            serde_json::json!({application: {"policy": {"view": "users"}}}),
        )];
        let response = get_logged_out_configured(&test_db, path, (None, false), &settings).await;
        assert_eq!(
            response.status(),
            StatusCode::MISDIRECTED_REQUEST,
            "{path}: {}",
            text(response).await
        );
        assert_eq!(
            fallback_reason(&response),
            "handles of applications the viewer can't use",
            "{path}"
        );
    }
    // The modern style of a hidden object and query strings stay PHP's.
    for (path, cookie, reason) in [
        (
            "/search/handle/PHID-DREV-missing/",
            ALICE,
            "handles of objects which don't exist",
        ),
        (
            "/search/handle/PHID-CMIT-bobs/",
            ALICE_MODERN,
            "handles of objects the viewer can't see",
        ),
        (
            "/search/handle/PHID-CMIT-bobs/?x=1",
            ALICE,
            "query parameters",
        ),
    ] {
        let response = get(&test_db, path, Some(cookie)).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    test_db.drop_databases().await;
}

/// What a logged-out visitor of a public install gets of the policy
/// dialogs and handles of commits and repositories (`wip/diffusion-tail-4`):
/// PHP's login page for those they can't see (the policy exception, before
/// the capability is read), PHP's 404 page for those which don't exist and
/// for `diffusion.push` (repositories have no such capability), the
/// handles they see, and "Restricted" handles for the others.
#[tokio::test]
async fn visitors_get_the_policies_and_handles_of_commits_and_repositories() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_repositories(&test_db).await;
    test_db
        .execute(
            "UPDATE `{ns}_repository`.repository SET viewPolicy = 'public' WHERE id = 2; \
             INSERT INTO `{ns}_repository`.repository_commit (id, repositoryID, phid, \
               commitIdentifier, epoch, auditStatus, summary, importStatus, authorPHID) VALUES \
             (2, 2, 'PHID-CMIT-open', 'aaaa2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c', 1, 'none', \
               'Open', 1035, NULL); \
             INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1); \
             INSERT INTO `{ns}_auth`.auth_providerconfig (phid, providerClass, providerType, \
               providerDomain, isEnabled, shouldAllowLogin, shouldAllowRegistration, \
               shouldAllowLink, shouldAllowUnlink, shouldTrustEmails, properties, dateCreated, \
               dateModified, shouldAutoLogin) VALUES \
             ('PHID-AUTH-bmo', 'PhabricatorBMOAuthProvider', 'bmo', 'bugzilla.mozilla.org', \
               1, 1, 1, 1, 1, 0, '{\"oauth:app:id\":\"client\",\"oauth:app:secret\":\"s3cret\"}', \
               1, 1, 0)",
        )
        .await;
    for path in [
        "/policy/explain/PHID-CMIT-one/view/",
        "/policy/explain/PHID-REPO-parity/edit/",
        "/policy/explain/PHID-REPO-parity/diffusion.push/",
    ] {
        // Rust login on, as on the copies (`PHAB_RUST_LOGIN`).
        let response = get_logged_out_with(&test_db, path, None, true).await;
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        assert_eq!(response.status(), StatusCode::OK, "{path}: {reason:?}");
        let page = text(response).await;
        assert!(page.contains("<title>Login</title>"), "{path}: {page}");
        assert!(!page.contains("Parity"), "{path}: {page}");
    }
    for path in [
        "/policy/explain/PHID-CMIT-missing/view/",
        "/policy/explain/PHID-REPO-missing/view/",
        "/policy/explain/PHID-REPO-empty/diffusion.push/",
        "/policy/explain/PHID-CMIT-open/edit2/",
    ] {
        let response = get_logged_out(&test_db, path, None).await;
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "{path}: {reason:?}"
        );
        assert!(
            text(response)
                .await
                .contains("<title>404 Not Found</title>")
        );
    }
    for (path, expected) in [
        ("/policy/explain/PHID-CMIT-open/view/", "Commits inherit"),
        ("/search/handle/PHID-CMIT-open/", "R2:aaaa2e3d4b5a: Open"),
        ("/search/handle/PHID-REPO-empty/", "R2 Empty"),
        (
            "/search/handle/PHID-CMIT-one/",
            "Restricted Diffusion Commit",
        ),
        ("/search/handle/PHID-REPO-parity/", "Restricted Repository"),
    ] {
        let response = get_logged_out(&test_db, path, None).await;
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        assert_eq!(response.status(), StatusCode::OK, "{path}: {reason:?}");
        let page = text(response).await;
        assert!(page.contains(expected), "{path}: {page}");
        assert!(!page.contains("Parity"), "{path}: {page}");
    }
    // The external of a commit of a repository the visitor can't see:
    // PHP's warning (`$repositories[1]`) as its unhandled exception page,
    // for visitors as for users; the visible one redirects.
    let response = get_logged_out(
        &test_db,
        "/diffusion/external/?id=9f1c2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c",
        None,
    )
    .await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(
        response.status(),
        StatusCode::INTERNAL_SERVER_ERROR,
        "{reason:?}"
    );
    let page = text(response).await;
    assert!(
        page.contains("<title>Unhandled Exception (&quot;RuntimeException&quot;)</title>"),
        "{page}"
    );
    assert!(page.contains("Undefined array key 1"), "{page}");
    assert!(!page.contains("Parity"), "{page}");
    let response = get_logged_out(
        &test_db,
        "/diffusion/external/?id=aaaa2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c",
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    test_db.drop_databases().await;
}

/// The policy dialog of a buildable whose object the viewer can't see:
/// `executeOne()` raises the child query's policy exception for a commit
/// of a hidden repository and for a diff without revision (PHP's refusal:
/// the login page of a visitor), and drops a diff of a hidden revision
/// quietly (PHP's 404). Objects of applications the viewer can't use are
/// dropped too (`loadObjects()`): the dialog and the buildable's page are
/// PHP's 404.
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "three hidden objects, users and visitors"
)]
async fn buildables_of_hidden_objects_are_refused_or_missing() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    insert_buildable(&test_db).await;
    insert_repositories(&test_db).await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_repository`.repository (id, phid, name, callsign, \
               repositorySlug, versionControlSystem, details, dateCreated, dateModified, \
               viewPolicy, editPolicy, pushPolicy, localPath) VALUES \
             (3, 'PHID-REPO-hidden', 'Hidden', NULL, 'hidden', 'git', '{{}}', 1, 1, 'no-one', \
               'no-one', 'no-one', '/nowhere/3/'); \
             INSERT INTO `{{ns}}_repository`.repository_commit (id, repositoryID, phid, \
               commitIdentifier, epoch, auditStatus, summary, importStatus, authorPHID) VALUES \
             (2, 3, 'PHID-CMIT-hidden', 'aaaa2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c', 1, 'none', \
               'Hidden', 1035, NULL); \
             INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, properties, activeDiffPHID) VALUES \
             (4, 'Hidden', 'PHID-DREV-hidden', 'accepted', '', '', '{BOB_PHID}', 1, 1, '{{}}', \
               'k', 'no-one', 'no-one', '{{}}', 'PHID-DIFF-hiddenrev'); \
             INSERT INTO `{{ns}}_differential`.differential_diff (id, phid, revisionID, \
               authorPHID, lintStatus, unitStatus, lineCount, dateCreated, dateModified, \
               viewPolicy) VALUES \
             (30, 'PHID-DIFF-alone', NULL, '{BOB_PHID}', 4, 4, 3, 1, 1, 'no-one'), \
             (40, 'PHID-DIFF-hiddenrev', 4, '{BOB_PHID}', 4, 4, 3, 1, 1, 'users'); \
             INSERT INTO `{{ns}}_harbormaster`.harbormaster_buildable (id, phid, buildablePHID, \
               containerPHID, buildableStatus, dateCreated, dateModified, isManualBuildable) \
             VALUES \
             (2, 'PHID-HMBB-commit', 'PHID-CMIT-hidden', 'PHID-REPO-hidden', 'passed', 1, 1, 0), \
             (3, 'PHID-HMBB-alone', 'PHID-DIFF-alone', NULL, 'passed', 1, 1, 0), \
             (4, 'PHID-HMBB-hiddenrev', 'PHID-DIFF-hiddenrev', 'PHID-DREV-hidden', 'passed', 1, \
               1, 0), \
             (5, 'PHID-HMBB-visible', 'PHID-CMIT-one', 'PHID-REPO-parity', 'passed', 1, 1, 0); \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1); \
             INSERT INTO `{{ns}}_auth`.auth_providerconfig (phid, providerClass, providerType, \
               providerDomain, isEnabled, shouldAllowLogin, shouldAllowRegistration, \
               shouldAllowLink, shouldAllowUnlink, shouldTrustEmails, properties, dateCreated, \
               dateModified, shouldAutoLogin) VALUES \
             ('PHID-AUTH-bmo', 'PhabricatorBMOAuthProvider', 'bmo', 'bugzilla.mozilla.org', \
               1, 1, 1, 1, 1, 0, '{{\"oauth:app:id\":\"client\",\"oauth:app:secret\":\"s3cret\"}}', \
               1, 1, 0)"
        ))
        .await;
    // Users: the refusal is PHP's; a diff of a hidden revision is a 404.
    for phid in ["PHID-HMBB-commit", "PHID-HMBB-alone"] {
        let path = format!("/policy/explain/{phid}/view/");
        let response = get(&test_db, &path, Some(ALICE)).await;
        assert_eq!(
            fallback_reason(&response),
            "the policies of objects the viewer can't see",
            "{path}"
        );
    }
    let response = get(
        &test_db,
        "/policy/explain/PHID-HMBB-hiddenrev/view/",
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    // Visitors: the login page, and the 404.
    for phid in ["PHID-HMBB-commit", "PHID-HMBB-alone"] {
        let path = format!("/policy/explain/{phid}/view/");
        let response = get_logged_out_with(&test_db, &path, None, true).await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "{path}: {:?}",
            response.headers().get(FALLBACK_HEADER)
        );
        let page = text(response).await;
        assert!(page.contains("<title>Login</title>"), "{path}: {page}");
    }
    let response =
        get_logged_out(&test_db, "/policy/explain/PHID-HMBB-hiddenrev/view/", None).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    // Applications the viewer can't use: the buildables of their objects
    // aren't found.
    for (application, buildable) in [
        ("PhabricatorDifferentialApplication", 1),
        ("PhabricatorDiffusionApplication", 5),
    ] {
        let phid = if buildable == 1 {
            "PHID-HMBB-one"
        } else {
            "PHID-HMBB-visible"
        };
        let explain = format!("/policy/explain/{phid}/view/");
        let page = format!("/B{buildable}");
        for path in [&explain, &page] {
            let response = get(&test_db, path, Some(ALICE)).await;
            assert_eq!(
                response.status(),
                StatusCode::OK,
                "{path}: {:?}",
                response.headers().get(FALLBACK_HEADER)
            );
        }
        let hidden = [(
            "phabricator.application-settings",
            serde_json::json!({format!("PHID-APPS-{application}"): {"policy": {"view": "no-one"}}}),
        )];
        for path in [&explain, &page] {
            let response = get_configured(&test_db, path, Some(ALICE), &hidden).await;
            assert_eq!(
                response.status(),
                StatusCode::NOT_FOUND,
                "{path}: {:?}",
                response.headers().get(FALLBACK_HEADER)
            );
        }
    }
    test_db.drop_databases().await;
}

/// The policy dialogs of users, build plans and buildables
/// (`wip/search-tail-4`): a user is public to view, and edited by no one
/// but themselves (administrators for bots); a plan's policies with its
/// codex's two rules, inactive but for the edit capability of a plan
/// which only editors run; a buildable's, its object's. A plan the
/// viewer can't see is PHP's (its policy exception), the login page of a
/// visitor.
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "three object types, users and visitors"
)]
async fn users_build_plans_and_buildables_have_policy_dialogs() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    insert_buildable(&test_db).await;
    test_db
        .execute(
            "INSERT INTO `{ns}_harbormaster`.harbormaster_buildplan (id, phid, name, \
               planStatus, dateCreated, dateModified, planAutoKey, viewPolicy, editPolicy, \
               properties) VALUES \
             (2, 'PHID-HMCP-viewable', 'Anyone', 'active', 1, 1, NULL, 'users', 'no-one', \
               '{\"behavior.runnable\":\"view\"}'), \
             (3, 'PHID-HMCP-hidden', 'Hidden', 'active', 1, 1, NULL, 'no-one', 'no-one', '[]'); \
             INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1); \
             INSERT INTO `{ns}_auth`.auth_providerconfig (phid, providerClass, providerType, \
               providerDomain, isEnabled, shouldAllowLogin, shouldAllowRegistration, \
               shouldAllowLink, shouldAllowUnlink, shouldTrustEmails, properties, dateCreated, \
               dateModified, shouldAutoLogin) VALUES \
             ('PHID-AUTH-bmo', 'PhabricatorBMOAuthProvider', 'bmo', 'bugzilla.mozilla.org', \
               1, 1, 1, 1, 1, 0, '{\"oauth:app:id\":\"client\",\"oauth:app:secret\":\"s3cret\"}', \
               1, 1, 0)",
        )
        .await;
    let special = |rules: &str| {
        format!(
            "<span class=\"phui-policy-section-view-header-text\">Special Rules</span></div>\
             <div class=\"phui-policy-section-view-body\"><p>This object has special rules \
             which override normal object policy rules:</p><ul class=\"remarkup-list\">{rules}\
             </ul></div></div>"
        )
    };
    // The object section's icon follows the special rules' (`0_1`).
    let object = |icon: &str, capability: &str, name: &str, explanation: &str| {
        let meta = if capability == "Can View" && icon == "fa-user" {
            1
        } else {
            2
        };
        format!(
            "phui-font-fa {icon} bluegrey\" data-meta=\"0_{meta}\" aria-hidden=\"true\"></span>\
             <span class=\"phui-policy-section-view-header-text\">Object Policy</span></div><div \
             class=\"phui-policy-section-view-body\"><p><strong>{capability}:</strong> {name}\
             </p><p>In detail, this means that these users can take this action, provided \
             they pass all of the checks described above first:</p><ul \
             class=\"remarkup-list\"><li class=\"remarkup-list-item\">{explanation}</li></ul>\
             </div></div>"
        )
    };
    let rule = |text: &str| format!("<li class=\"remarkup-list-item\">{text}</li>");
    let inactive = |text: &str| {
        rule(&format!(
            "<span class=\"phui-policy-section-view-inactive-rule\">{text}</span>"
        ))
    };
    let pause = "You must have edit permission on this build plan to pause, abort, resume, or \
                 restart it.";
    let run = "You must have edit permission on this build plan to run it manually.";
    let public = "This object is public and can be viewed by anyone, even if they do not have \
                  an account on this server.";
    let cases: Vec<(&str, Vec<String>)> = vec![
        (
            "/policy/explain/PHID-USER-gjsswwcaxvzc2p3qhkkk/view/",
            vec![
                "<title>Policy Details: bob</title>".to_owned(),
                object("fa-user", "Can View", "Public", public),
                r#"<a href="/p/bob/" class="button button-grey" name="__cancel__""#.to_owned(),
            ],
        ),
        (
            "/policy/explain/PHID-USER-gjsswwcaxvzc2p3qhkkk/edit/",
            vec![
                special(&rule("Only you can edit your information.")),
                object(
                    "fa-user",
                    "Can Edit",
                    "No One",
                    "By default, no one can take this action.",
                ),
            ],
        ),
        (
            "/policy/explain/PHID-HMCP-try/view/",
            vec![
                "<title>Policy Details: Plan 1 Try &lt;b&gt;</title>".to_owned(),
                special(&(inactive(pause) + &inactive(run))),
                object(
                    "fa-cubes",
                    "Can View",
                    "All Users",
                    "Logged in users can take this action.",
                ),
                r#"<a href="/harbormaster/plan/1/" class="button button-grey""#.to_owned(),
            ],
        ),
        (
            "/policy/explain/PHID-HMCP-try/edit/",
            vec![
                special(&(rule(pause) + &rule(run))),
                object(
                    "fa-cubes",
                    "Can Edit",
                    "Administrators",
                    "Administrators can take this action.",
                ),
            ],
        ),
        (
            "/policy/explain/PHID-HMCP-viewable/edit/",
            vec![
                special(&(inactive(pause) + &inactive(run))),
                object(
                    "fa-cubes",
                    "Can Edit",
                    "No One",
                    "By default, no one can take this action.",
                ),
            ],
        ),
        (
            "/policy/explain/PHID-HMBB-one/edit/",
            vec![
                "<title>Policy Details: B1</title>".to_owned(),
                special(&rule(
                    "A buildable inherits policies from the underlying object.",
                )),
                object(
                    "fa-ship",
                    "Can Edit",
                    "All Users",
                    "Logged in users can take this action.",
                ),
                r#"<a href="/B1" class="button button-grey""#.to_owned(),
            ],
        ),
    ];
    for (path, expected) in &cases {
        let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
        assert_page_contains(&test_db, path, &expected).await;
    }
    // A user's view capability has no special rule.
    let page = text(get(&test_db, cases[0].0, Some(ALICE)).await).await;
    assert!(!page.contains("Special Rules"), "{page}");

    // What PHP answers: objects which don't exist, capabilities objects
    // don't have; plans the viewer can't see (the policy exception).
    for path in [
        "/policy/explain/PHID-USER-nobody/view/",
        "/policy/explain/PHID-HMCP-nothing/view/",
        "/policy/explain/PHID-HMBB-nothing/view/",
        "/policy/explain/PHID-HMCP-try/join/",
        "/policy/explain/PHID-USER-gjsswwcaxvzc2p3qhkkk/join/",
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
    let response = get(
        &test_db,
        "/policy/explain/PHID-HMCP-hidden/view/",
        Some(ALICE),
    )
    .await;
    assert_eq!(
        fallback_reason(&response),
        "the policies of objects the viewer can't see"
    );
    // A visitor: the login page of the plan of all users; bob's policies.
    let response =
        get_logged_out_with(&test_db, "/policy/explain/PHID-HMCP-try/view/", None, true).await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{:?}",
        response.headers().get(FALLBACK_HEADER)
    );
    let page = text(response).await;
    assert!(page.contains("<title>Login</title>"), "{page}");
    assert!(!page.contains("Try"), "{page}");
    // PHP's 404 page of an object which doesn't exist, as for users.
    for path in [
        "/policy/explain/PHID-USER-nobody/view/",
        "/policy/explain/PHID-HMBB-nothing/view/",
    ] {
        let response = get_logged_out(&test_db, path, None).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
    let response = get_logged_out(&test_db, cases[1].0, None).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        text(response)
            .await
            .contains("Only you can edit your information.")
    );

    // A bot is edited by administrators.
    test_db
        .execute("UPDATE `{ns}_user`.user SET isSystemAgent = 1 WHERE userName = 'bob'")
        .await;
    assert_page_contains(
        &test_db,
        cases[1].0,
        &[&object(
            "fa-user",
            "Can Edit",
            "Administrators",
            "Administrators can take this action.",
        )],
    )
    .await;
    test_db.drop_databases().await;
}

/// A search for a commit hash (`wip/search-tail-4`): the jump to the one
/// commit of a repository the viewer sees whose identifier starts with it;
/// none (the search) for a prefix of several commits' identifiers, or of a
/// commit the viewer can't see.
#[tokio::test]
async fn commit_hashes_jump_to_the_one_commit_they_name() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_repositories(&test_db).await;
    test_db
        .execute(
            "INSERT INTO `{ns}_repository`.repository (id, phid, name, callsign, \
               repositorySlug, versionControlSystem, details, dateCreated, dateModified, \
               viewPolicy, editPolicy, pushPolicy, localPath) VALUES \
             (3, 'PHID-REPO-hidden', 'Hidden', NULL, NULL, 'git', '{}', 1, 1, 'no-one', \
               'no-one', 'no-one', '/nowhere/3/'); \
             INSERT INTO `{ns}_repository`.repository_commit (id, repositoryID, phid, \
               commitIdentifier, epoch, auditStatus, summary, importStatus, authorPHID) VALUES \
             (2, 2, 'PHID-CMIT-two', 'abcdef10000000000000000000000000000000aa', 1, 'none', \
               'Two', 1035, NULL), \
             (3, 1, 'PHID-CMIT-three', 'abcdef20000000000000000000000000000000bb', 1, 'none', \
               'Three', 1035, NULL), \
             (4, 3, 'PHID-CMIT-hidden', 'feedface000000000000000000000000000000cc', 1, \
               'none', 'Hidden', 1035, NULL), \
             (5, 1, 'PHID-CMIT-shadow', 'abcdef10000000000000000000000000000000dd', 1, \
               'none', 'Shadow', 1035, NULL)",
        )
        .await;
    for (query, target) in [
        ("9f1c2e3", Some("9f1c2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c")),
        ("abcdef2", Some("abcdef20000000000000000000000000000000bb")),
        // Two commits: an ambiguous name, which names nothing.
        ("abcdef1", None),
        ("feedface", None),
    ] {
        let response = get(&test_db, &format!("/search/?query={query}"), Some(ALICE)).await;
        let location = response
            .headers()
            .get(header::LOCATION)
            .map(|value| value.to_str().unwrap().to_owned());
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        if let Some(target) = target {
            assert_eq!(response.status(), StatusCode::FOUND, "{query}: {reason:?}");
            assert!(
                location.as_deref().is_some_and(|uri| uri.contains(target)),
                "{query}: {location:?}"
            );
        } else {
            assert_ne!(response.status(), StatusCode::FOUND, "{query}");
            assert_ne!(
                reason.as_ref().map(|value| value.to_str().unwrap()),
                Some("searches which might be jumps"),
                "{query}"
            );
        }
    }
    test_db.drop_databases().await;
}

/// `r <text>` (`wip/search-tail-5`): the jump to the one repository the
/// viewer sees whose Ferret index matches the text (`getURI()`), the
/// repository search otherwise; `r` and two spaces is an empty text, which
/// every repository matches.
#[tokio::test]
async fn repository_searches_jump_to_the_one_repository_they_find() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_repositories(&test_db).await;
    let location = |response: &Response| {
        assert_eq!(
            response.status(),
            StatusCode::FOUND,
            "{:?}",
            response.headers().get(FALLBACK_HEADER)
        );
        response.headers()[header::LOCATION]
            .to_str()
            .unwrap()
            .to_owned()
    };
    let response = get(&test_db, "/search/?query=r%20zzzz", Some(ALICE)).await;
    assert!(
        location(&response).ends_with("/diffusion/?order=relevance&query=zzzz#R"),
        "{response:?}"
    );
    // Two repositories match: the search.
    let response = get(&test_db, "/search/?query=R%20%20", Some(ALICE)).await;
    assert!(
        location(&response).ends_with("/diffusion/?order=relevance&query=%20#R"),
        "{response:?}"
    );
    // One the viewer sees: its page, by short name, callsign or ID.
    test_db
        .execute("UPDATE `{ns}_repository`.repository SET viewPolicy = 'no-one' WHERE id = 1")
        .await;
    let response = get(&test_db, "/search/?query=r%20%20", Some(ALICE)).await;
    assert!(
        location(&response).ends_with("/source/empty/"),
        "{response:?}"
    );
    test_db
        .execute(
            "UPDATE `{ns}_repository`.repository SET repositorySlug = NULL, callsign = 'EMP' \
             WHERE id = 2",
        )
        .await;
    let response = get(&test_db, "/search/?query=r%20%20", Some(ALICE)).await;
    assert!(
        location(&response).ends_with("/diffusion/EMP/"),
        "{response:?}"
    );
    test_db
        .execute("UPDATE `{ns}_repository`.repository SET callsign = NULL WHERE id = 2")
        .await;
    let response = get(&test_db, "/search/?query=r%20%20", Some(ALICE)).await;
    assert!(
        location(&response).ends_with("/diffusion/2/"),
        "{response:?}"
    );
    test_db.drop_databases().await;
}

/// The repositories' and identities' advanced search
/// (`wip/diffusion-tail-4`): the form
/// alone, saving the empty query PHP builds from the request (its key is
/// PHP's), again from its key; a key no query has is PHP's 404 page;
/// the builtin queries' pages (their form hidden); visitors' too.
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "users' and visitors' advanced searches share their fixtures"
)]
async fn the_repository_advanced_search_renders_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_repositories(&test_db).await;
    for path in [
        "/diffusion/query/advanced/",
        "/diffusion/query/advanced/?query=rDRa0Sb8AFen",
    ] {
        assert_page_contains(
            &test_db,
            path,
            &[
                "<title>Query: Advanced Search</title>",
                r#"<option selected="selected" value="">Active and Inactive Repositories</option>"#,
                r#"<button type="submit" name="__submit__">Search</button>"#,
            ],
        )
        .await;
        let page = text(get(&test_db, path, Some(ALICE)).await).await;
        assert!(!page.contains("Save Query"), "{page}");
        assert!(!page.contains("No repositories found"), "{page}");
    }
    let saved = rows(
        &test_db,
        "SELECT queryKey AS line FROM `{ns}_search`.search_savedquery \
         WHERE engineClassName = 'PhabricatorRepositorySearchEngine'",
    )
    .await;
    assert_eq!(saved, ["rDRa0Sb8AFen"]);
    // The identities' advanced search likewise.
    assert_page_contains(
        &test_db,
        "/diffusion/identity/query/advanced/",
        &[
            "<title>Query: Advanced Search</title>",
            r#"<button type="submit" name="__submit__">Search</button>"#,
        ],
    )
    .await;
    let saved = rows(
        &test_db,
        "SELECT queryKey AS line FROM `{ns}_search`.search_savedquery \
         WHERE engineClassName = 'DiffusionRepositoryIdentitySearchEngine'",
    )
    .await;
    assert_eq!(saved, ["GTc07d.4YXoK"]);
    let response = get(
        &test_db,
        "/diffusion/query/advanced/?query=authored",
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    // A builtin query's: its page without results, the form hidden.
    assert_page_contains(
        &test_db,
        "/diffusion/query/advanced/?query=active",
        &[
            "<title>Query: Active Repositories</title>",
            r#"<span class="phui-header-header">Active Repositories</span></div><div class="phui-header-col3"><div class="phui-header-action-links"><a class="button button-grey has-icon has-text phui-button-default msl phui-header-action-link" href="/diffusion/query/advanced/?query=active" role="button" id="UQ0_0" data-sigil="reveal-content" data-meta="0_1">"#,
            r#"<div class="phui-object-box-hidden-content" id="UQ0_2" style="display: none;"><form class="" action="/diffusion/query/advanced/" method="POST">"#,
            r#"<option selected="selected" value="open">Active Repositories</option>"#,
            r#"phui-list-item-selected"><a href="/diffusion/query/active/" class="phui-list-item-href""#,
        ],
    )
    .await;
    // Visitors': the empty query (saved again as PHP saves it) and the
    // builtin queries, as users'.
    test_db
        .execute(
            "INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1)",
        )
        .await;
    for (path, expected) in [
        (
            "/diffusion/query/advanced/",
            "<title>Query: Advanced Search</title>",
        ),
        (
            "/diffusion/query/advanced/?query=all",
            "<title>Query: All Repositories</title>",
        ),
        (
            "/diffusion/commit/query/advanced/",
            "<title>Query: Advanced Search</title>",
        ),
    ] {
        let response = get_logged_out(&test_db, path, None).await;
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        assert_eq!(response.status(), StatusCode::OK, "{path}: {reason:?}");
        let page = text(response).await;
        assert!(page.contains(expected), "{path}: {page}");
        // The crumb PHP gives visitors too: its link is the form's
        // "nocreate" (the login page).
        assert!(
            page.contains(r#"<a href="/diffusion/edit/nocreate/" class="phui-crumbs-action" data-sigil="workflow">"#)
                || path.contains("/commit/"),
            "{path}: {page}"
        );
    }
    for (path, cookie, reason) in [(
        "/diffusion/query/advanced/?callsigns=X",
        Some(ALICE),
        "a search query",
    )] {
        let response = get(&test_db, path, cookie).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    // Without Projects, PHP's empty query has no `projectPHIDs` (its
    // extension is disabled), so another key: PHP's, nothing saved.
    let projects_uninstalled = [(
        "phabricator.uninstalled-applications",
        serde_json::json!({"PhabricatorProjectApplication": true}),
    )];
    test_db
        .execute(
            "DELETE FROM `{ns}_search`.search_savedquery \
             WHERE engineClassName = 'PhabricatorRepositorySearchEngine'",
        )
        .await;
    let response = get_configured(
        &test_db,
        "/diffusion/query/advanced/",
        Some(ALICE),
        &projects_uninstalled,
    )
    .await;
    assert_eq!(
        fallback_reason(&response),
        "the advanced search of an install without Projects"
    );
    let saved = rows(
        &test_db,
        "SELECT queryKey AS line FROM `{ns}_search`.search_savedquery \
         WHERE engineClassName = 'PhabricatorRepositorySearchEngine'",
    )
    .await;
    assert!(saved.is_empty(), "{saved:?}");
    test_db.drop_databases().await;
}

/// Logged-out visitors of a public install see a buildable, its builds and
/// their results when the revision, its diff and the plans are public;
/// "My Builds" lists the builds of their null PHID, none. A build of a
/// plan they can't see raises its policy exception (`didFilterPage()`
/// loads the plans with the parent query): PHP's login page, where the
/// buildable page, which doesn't raise, leaves the build out.
#[tokio::test]
async fn visitors_see_public_builds() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    insert_buildable(&test_db).await;
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_diff SET viewPolicy = 'public'; \
             UPDATE `{ns}_harbormaster`.harbormaster_buildplan SET viewPolicy = 'public'; \
             INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1)",
        )
        .await;
    let mut seen = Vec::new();
    for path in [
        "/B1",
        "/harbormaster/build/1/",
        "/harbormaster/build/1/1/",
        "/harbormaster/lint/1/",
        "/harbormaster/unit/1/",
        "/harbormaster/build/",
        "/harbormaster/build/query/all/",
        "/harbormaster/log/download/9/",
    ] {
        let response = get_logged_out(&test_db, path, None).await;
        let status = response.status().as_u16();
        let reason = response
            .headers()
            .get(FALLBACK_HEADER)
            .map(|value| value.to_str().unwrap().to_owned());
        let page = text(response).await;
        seen.push((path, status, reason, page.contains("Edit Queries...")));
    }
    let none = None::<String>;
    assert_eq!(
        seen,
        [
            ("/B1", 200, none.clone(), false),
            ("/harbormaster/build/1/", 200, none.clone(), false),
            ("/harbormaster/build/1/1/", 200, none.clone(), false),
            ("/harbormaster/lint/1/", 200, none.clone(), false),
            ("/harbormaster/unit/1/", 200, none.clone(), false),
            ("/harbormaster/build/", 200, none.clone(), false),
            ("/harbormaster/build/query/all/", 200, none.clone(), false),
            ("/harbormaster/log/download/9/", 404, none, false),
        ]
    );
    let page = text(get_logged_out(&test_db, "/harbormaster/build/", None).await).await;
    for needle in [
        r#"<a class="jx-tokenizer-token blue ">Unknown Object (????)<input type="hidden" name="initiators[]" value="" />"#,
        "No builds found.",
    ] {
        assert!(page.contains(needle), "{needle}: {page}");
    }
    let page = text(get_logged_out(&test_db, "/harbormaster/build/query/all/", None).await).await;
    assert!(page.contains("Try &lt;b&gt;"), "{page}");

    // Plan 1 hidden from visitors: the build pages raise, the buildable's
    // doesn't.
    test_db
        .execute("UPDATE `{ns}_harbormaster`.harbormaster_buildplan SET viewPolicy = 'users'")
        .await;
    for path in [
        "/harbormaster/build/1/",
        "/harbormaster/lint/1/",
        "/harbormaster/unit/1/",
        // The list's cursor (`executeOne()` of the cursor's build).
        "/harbormaster/build/query/all/?after=1",
    ] {
        let response = get_logged_out(&test_db, path, None).await;
        assert_eq!(fallback_reason(&response), "logged out", "{path}");
    }
    // Plan 1 for administrators: alice gets the plan's policy exception
    // from the list's cursor and from the build's older events
    // (`PhabricatorObjectQuery::executeOne()`), not their content.
    test_db
        .execute("UPDATE `{ns}_harbormaster`.harbormaster_buildplan SET viewPolicy = 'admin'")
        .await;
    for path in [
        "/harbormaster/build/query/all/?after=1",
        "/transactions/showolder/PHID-HMBD-one/?__ajax__=1&__metablock__=1&viewData=%5B%5D",
    ] {
        let page = text(get(&test_db, path, Some(ALICE)).await).await;
        assert!(page.contains("Restricted Build Plan"), "{path}: {page}");
        assert!(!page.contains(r#""timeline":"#), "{path}: {page}");
    }
    let response = get_logged_out(&test_db, "/B1", None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(!page.contains("Try &lt;b&gt;"), "{page}");
    test_db.drop_databases().await;
}

/// An autoplan's page (`HarbormasterBuildArcanistAutoplan`): its name, the
/// most open policy to view it, and no one to edit or run it. A query key which is neither a builtin nor a saved
/// query is PHP's 404, for logged-out visitors too.
#[tokio::test]
async fn autoplans_and_unknown_queries_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_harbormaster`.harbormaster_buildplan (id, phid, name, \
               planStatus, dateCreated, dateModified, planAutoKey, viewPolicy, editPolicy, \
               properties) VALUES \
             (2, 'PHID-HMCP-auto', 'arcanist', 'active', 100, 101, 'arcanist', 'users', \
               'users', '[]'); \
             INSERT INTO `{ns}_harbormaster`.harbormaster_buildstep (id, phid, buildPlanPHID, \
               className, details, dateCreated, dateModified, sequence, name, description, \
               stepAutoKey) VALUES \
             (1, 'PHID-HMCS-lint', 'PHID-HMCP-auto', \
               'HarbormasterArcLintBuildStepImplementation', '[]', 1, 1, 0, 'arcanist.lint', \
               '', 'arcanist.lint')",
        )
        .await;
    let response = get(&test_db, "/harbormaster/plan/2/", Some(ALICE)).await;
    let reason = response
        .headers()
        .get(FALLBACK_HEADER)
        .map(|value| value.to_str().unwrap().to_owned());
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    for needle in [
        "<title>\u{267b} arc lint + arc unit</title>",
        "Automatic `arc lint` step.",
        // The view policy shown: all users.
        "All Users",
        r#"<li id="UQ0_"#,
    ] {
        assert!(page.contains(needle), "{needle}: {page}");
    }
    // Edit, disable and run: disabled.
    for action in ["Edit Plan", "Disable Plan", "Run Plan Manually"] {
        let start = page.find(&format!("</span>{action}</a>")).expect(action);
        let item = &page[page[..start].rfind("<li ").unwrap()..start];
        assert!(
            item.contains("phabricator-action-view-disabled"),
            "{action}: {item}"
        );
    }
    // More than ten builds: the list's tail button.
    insert_bobs_revision(&test_db).await;
    let builds = (1..=11)
        .map(|id| {
            format!(
                "({id}, 'PHID-HMBD-auto{id:02}', 'PHID-HMBB-auto', 'PHID-HMCP-auto', 'passed', \
                 {id}, {id}, 0, NULL, '{{}}', NULL)"
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_harbormaster`.harbormaster_buildable (id, phid, buildablePHID, \
               containerPHID, buildableStatus, dateCreated, dateModified, isManualBuildable) \
             VALUES (1, 'PHID-HMBB-auto', 'PHID-DIFF-twenty', 'PHID-DREV-two', 'passed', 1, 1, \
               0); \
             INSERT INTO `{{ns}}_harbormaster`.harbormaster_build (id, phid, buildablePHID, \
               buildPlanPHID, buildStatus, dateCreated, dateModified, buildGeneration, \
               planAutoKey, buildParameters, initiatorPHID) VALUES {builds}"
        ))
        .await;
    let response = get(&test_db, "/harbormaster/plan/2/", Some(ALICE)).await;
    let reason = response
        .headers()
        .get(FALLBACK_HEADER)
        .map(|value| value.to_str().unwrap().to_owned());
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    for needle in [
        r#"<li class="phui-oi-tail"><a class="button button-grey has-icon has-text phui-button-default " href="/harbormaster/build/?plan=PHID-HMCP-auto" role="button">"#,
        "View All Results</div></a></li>",
        "Build 11",
    ] {
        assert!(page.contains(needle), "{needle}: {page}");
    }
    assert!(!page.contains(">Build 1<"), "{page}");
    let response = get(&test_db, "/harbormaster/build/query/failed/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    test_db
        .execute(
            "INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1)",
        )
        .await;
    for path in [
        "/harbormaster/build/query/failed/",
        "/harbormaster/plan/query/failed/",
        "/harbormaster/query/failed/",
    ] {
        let response = get_logged_out(&test_db, path, None).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
    test_db.drop_databases().await;
}

/// A plan behavior's dialog asked as a page (`HarbormasterPlanBehaviorController`
/// without a workflow): the instructions, a radio button per option with
/// its icon and description, the plan's option checked.
#[tokio::test]
async fn plan_behavior_dialogs_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    insert_buildable(&test_db).await;
    test_db
        .execute(
            "UPDATE `{ns}_harbormaster`.harbormaster_buildplan SET editPolicy = 'users', \
               properties = '{\"behavior.arc-land\":\"building\"}'",
        )
        .await;
    assert_page_contains(
        &test_db,
        "/harbormaster/plan/behavior/1/hold-drafts/",
        &[
            "<title>Edit Behavior: Hold Drafts</title>",
            r#"<div class="aphront-form-instructions">Choose a build plan behavior for "<strong>Hold Drafts</strong>".</div>"#,
            "Users may always use &quot;Request Review&quot; to promote",
            r#"type="radio" name="option" value="always" checked="checked" />"#,
            r#"<span class="visual-only phui-icon-view phui-font-fa fa-pause-circle-o yellow" data-meta="0_"#,
            r#" If Building</label><div class="aphront-form-radio-caption">Revisions are not sent for review until the build completes, but they will be sent for review even if it fails.</div>"#,
            r#"<button name="__submit__" type="submit" data-sigil="__default__" data-meta="0_"#,
            r#"<a href="/harbormaster/plan/1/" class="button button-grey" name="__cancel__""#,
        ],
    )
    .await;
    let page = text(
        get(
            &test_db,
            "/harbormaster/plan/behavior/1/arc-land/",
            Some(ALICE),
        )
        .await,
    )
    .await;
    assert!(
        page.contains(r#"value="building" checked="checked" />"#),
        "{page}"
    );
    let response = get(&test_db, "/harbormaster/plan/behavior/1/nope/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    test_db.drop_databases().await;
}

/// A log fragment asked as a page (`HarbormasterBuildLogRenderController`
/// without `__ajax__`): PHP's "Standalone Log Fragment" box, the table's
/// metadata first, for logged-out visitors of public builds too. A log of
/// a build whose plan the viewer can't see raises the plan's policy
/// exception, in the page and in the Ajax answer of the log view's
/// script, whose lines it doesn't show.
#[tokio::test]
async fn log_fragments_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    insert_buildable(&test_db).await;
    test_db
        .execute(
            "INSERT INTO `{ns}_harbormaster`.harbormaster_buildlog (id, phid, logSource, \
               logType, duration, live, dateCreated, dateModified, buildTargetPHID, filePHID, \
               byteLength, chunkFormat, lineMap) VALUES \
             (3, 'PHID-HMCL-3', 'remote', 'stdout', NULL, 0, 9, 10, 'PHID-HMBT-one', NULL, 14, \
               'text', '[[],13,3,\"\"]'); \
             INSERT INTO `{ns}_harbormaster`.harbormaster_buildlogchunk (logID, encoding, size, \
               chunk, headOffset, tailOffset) VALUES \
             (3, 'text', 14, 'one\\ntwo\\nthree\\n', 0, 14); \
             INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1)",
        )
        .await;
    let expected = [
        "<title>\u{267b} Build Log 3 \u{b7} Standalone Fragment</title>",
        r#"<a href="/harbormaster/log/view/3/" class="phui-crumb-view"><span class="phui-crumb-name"> Build Log 3</span> </a>"#,
        r#"<span class="phui-crumb-view phabricator-last-crumb"><span class="phui-crumb-name"> Fragment</span> </span>"#,
        r#"<div class="phui-two-column-view phui-side-column-right without-header ">"#,
        r#"<div class="phui-box phui-box-border phui-object-box mlt mll mlr phui-box-blue-property "><div class="phui-header-shell "><h1 class="phui-header-view"><div class="phui-header-row"><div class="phui-header-col2"><span class="phui-header-header">Standalone Log Fragment</span></div><div class="phui-header-col3"></div></div></h1></div><table class="harbormaster-log-table PhabricatorMonospaced" data-sigil="phabricator-source" data-meta="0_0"><tr><th><a href="/harbormaster/log/view/3/$1" data-n="1"></a></th><td>one"#,
        "<td>three\n</td>",
    ];
    assert_page_contains(&test_db, "/harbormaster/log/render/3/", &expected).await;
    // A highlighted range.
    let page = text(get(&test_db, "/harbormaster/log/render/3/$2", Some(ALICE)).await).await;
    assert!(
        page.contains(
            r#"<tr class="phabricator-source-highlight"><th><a href="/harbormaster/log/view/3/$2""#
        ),
        "{page}"
    );
    // A visitor, when the revision, its diff and the plan are public.
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_diff SET viewPolicy = 'public'; \
             UPDATE `{ns}_harbormaster`.harbormaster_buildplan SET viewPolicy = 'public'",
        )
        .await;
    let response = get_logged_out(&test_db, "/harbormaster/log/render/3/", None).await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    for needle in &expected[1..] {
        assert!(page.contains(needle), "{needle}: {page}");
    }
    // A line range: the login link's `next` escapes the dollar sign as
    // `phutil_escape_uri()` does.
    let response = get_logged_out(&test_db, "/harbormaster/log/render/3/$2", None).await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    assert!(
        page.contains("/auth/start/?next=%2Fharbormaster%2Flog%2Frender%2F3%2F%242\""),
        "{page}"
    );
    let response = get_logged_out(&test_db, "/harbormaster/log/render/99/", None).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    // The plan hidden from visitors: PHP's login page.
    test_db
        .execute("UPDATE `{ns}_harbormaster`.harbormaster_buildplan SET viewPolicy = 'users'")
        .await;
    let response = get_logged_out(&test_db, "/harbormaster/log/render/3/", None).await;
    assert_eq!(fallback_reason(&response), "logged out");
    // The plan hidden from alice: its exception, never the log's lines.
    test_db
        .execute("UPDATE `{ns}_harbormaster`.harbormaster_buildplan SET viewPolicy = 'admin'")
        .await;
    for path in [
        "/harbormaster/log/render/3/",
        "/harbormaster/log/render/3/?__ajax__=1&__metablock__=1",
        "/harbormaster/log/render/3/$2?__ajax__=1",
    ] {
        let page = text(get(&test_db, path, Some(ALICE)).await).await;
        assert!(page.contains("Restricted Build Plan"), "{path}: {page}");
        assert!(!page.contains("three"), "{path}: {page}");
    }
    test_db.drop_databases().await;
}

/// `wip/harbormaster-tail-6`: what users post and open from
/// Harbormaster's pages. An HTTP step's "When Complete" setting, under
/// its "Next Steps" header, and its titles named by the select's
/// options; a method which isn't an option shows no property.
#[tokio::test]
async fn harbormaster_workflows_and_step_settings_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    insert_buildable(&test_db).await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_harbormaster`.harbormaster_buildsteptransaction (id, phid, \
               authorPHID, objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, \
               transactionType, oldValue, newValue, contentSource, metadata, dateCreated, \
               dateModified) VALUES \
             (1, 'PHID-XACT-HMCS-create001', '{ALICE_PHID}', 'PHID-HMCS-one', 'public', \
               'public', NULL, 0, 'harbormaster:step:create', 'null', 'true', \
               '{{\"source\":\"web\"}}', '{{}}', 100, 100), \
             (2, 'PHID-XACT-HMCS-waitset01', '{ALICE_PHID}', 'PHID-HMCS-one', 'public', \
               'public', NULL, 0, 'core:customfield', 'null', '\"continue\"', \
               '{{\"source\":\"web\"}}', \
               '{{\"customfield:key\":\"std:harbormaster:core:builtin.wait-for-message\"}}', \
               100, 100), \
             (3, 'PHID-XACT-HMCS-method01', '{ALICE_PHID}', 'PHID-HMCS-one', 'public', \
               'public', NULL, 0, 'core:customfield', 'null', '\"PATCH\"', \
               '{{\"source\":\"web\"}}', \
               '{{\"customfield:key\":\"std:harbormaster:core:method\"}}', 100, 100), \
             (4, 'PHID-XACT-HMCS-waitchg01', '{ALICE_PHID}', 'PHID-HMCS-one', 'public', \
               'public', NULL, 0, 'core:customfield', '\"continue\"', '\"wait\"', \
               '{{\"source\":\"web\"}}', \
               '{{\"customfield:key\":\"std:harbormaster:core:builtin.wait-for-message\"}}', \
               500, 500); \
             UPDATE `{{ns}}_harbormaster`.harbormaster_buildstep SET details = \
               '{{\"uri\":\"https://ci.example/run\",\"method\":\"PATCH\",\
             \"builtin.wait-for-message\":\"wait\"}}' WHERE id = 1"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/harbormaster/step/view/1/",
        &[
            r#"<dt class="phui-property-list-key">URI </dt><dd class="phui-property-list-value">https://ci.example/run </dd></dl></div></div><div class="phui-property-list-section-header">Next Steps</div><div class="phui-property-list-container grouped"><div class="phui-property-list-properties-wrap "><dl class="phui-property-list-properties"><dt class="phui-property-list-key">When Complete </dt><dd class="phui-property-list-value">Wait For Message </dd></dl></div></div><div class="phui-property-list-section-header"><span class="phui-property-list-section-header-icon">"#,
            "</a> set When Complete to Continue Build Normally.</div>",
            "</a> set HTTP Method to PATCH.</div>",
            "</a> changed When Complete from Continue Build Normally to Wait For Message.<span",
        ],
    )
    .await;
    let page = text(get(&test_db, "/harbormaster/step/view/1/", Some(ALICE)).await).await;
    assert!(!page.contains("HTTP Method </dt>"), "{page}");
    // One list section: the header once, inside it.
    assert_eq!(page.matches(">Next Steps</div>").count(), 1, "{page}");

    test_db.drop_databases().await;
}

/// `wip/harbormaster-tail-6`: the download dialog of a log without its
/// file, as a page and as the workflow its "Download Log" link opens, for
/// users and visitors; "Unable to Load File" for a file the viewer can't
/// see, the redirect which closes the dialog for one the log grants.
#[tokio::test]
async fn harbormaster_log_downloads_answer_workflows() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    insert_buildable(&test_db).await;
    // A log still being written: the download dialog.
    test_db
        .execute(
            "INSERT INTO `{ns}_harbormaster`.harbormaster_buildlog (id, phid, logSource, \
               logType, duration, live, dateCreated, dateModified, buildTargetPHID, filePHID, \
               byteLength, chunkFormat, lineMap) VALUES \
             (3, 'PHID-HMCL-3', 'remote', 'stdout', NULL, 1, 9, 10, 'PHID-HMBT-one', NULL, 0, \
               'text', '[]')",
        )
        .await;
    assert_page_contains(
        &test_db,
        "/harbormaster/log/download/3/",
        &[
            "<title>Log Not Finalized</title>",
            "<p class=\"aphront-dialog-view-paragraph\">Logs must be fully written and processed \
             before they can be downloaded. This log is still being written or processed.</p>",
            r#"<a href="/harbormaster/log/view/3/" class="button button-grey" name="__cancel__""#,
            ">Wait Patiently</a>",
        ],
    )
    .await;
    let token = alice_csrf_token(&test_db).await;
    let workflow = [
        ("__wflow__", "true"),
        ("__ajax__", "true"),
        ("__metablock__", "1"),
    ];
    let dialog = ajax_dialog(
        post(
            &test_db,
            "/harbormaster/log/download/3/",
            &workflow,
            Some(&token),
        )
        .await,
    )
    .await;
    assert!(dialog.contains("Log Not Finalized"), "{dialog}");
    assert!(dialog.contains(">Wait Patiently</a>"), "{dialog}");
    // The same workflow from a logged-out visitor of a public install
    // (PHP checks no CSRF token here).
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_diff SET viewPolicy = 'public'; \
             UPDATE `{ns}_harbormaster`.harbormaster_buildplan SET viewPolicy = 'public'; \
             INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1)",
        )
        .await;
    let response = post_logged_out(&test_db, "/harbormaster/log/download/3/", &workflow).await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let answer = text(response).await;
    assert!(answer.contains("Log Not Finalized"), "{answer}");

    test_db.drop_databases().await;
}

/// `wip/harbormaster-tail-6`: the "Download Log" workflow of a log the
/// viewer sees whose file they don't: "Unable to Load File", never the
/// redirect; of a log whose file it grants: the redirect which closes the
/// dialog. For a user and a visitor of a public install.
#[tokio::test]
async fn harbormaster_log_download_workflows_follow_the_file_policy() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    insert_buildable(&test_db).await;
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_diff SET viewPolicy = 'public'; \
             UPDATE `{ns}_harbormaster`.harbormaster_buildplan SET viewPolicy = 'public'; \
             INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1)",
        )
        .await;
    let token = alice_csrf_token(&test_db).await;
    let workflow = [
        ("__wflow__", "true"),
        ("__ajax__", "true"),
        ("__metablock__", "1"),
    ];
    // Log 4's file isn't attached to it and no one may see it: "Unable to
    // Load File", for a user and a visitor. Log 5's file is attached to
    // it, which grants it: the redirect, closing the dialog.
    test_db
        .execute(
            "INSERT INTO `{ns}_harbormaster`.harbormaster_buildlog (id, phid, logSource, \
               logType, duration, live, dateCreated, dateModified, buildTargetPHID, filePHID, \
               byteLength, chunkFormat, lineMap) VALUES \
             (4, 'PHID-HMCL-4', 'remote', 'stdout', NULL, 0, 9, 10, 'PHID-HMBT-one', \
               'PHID-FILE-40', 0, 'text', '[]'), \
             (5, 'PHID-HMCL-5', 'remote', 'stdout', NULL, 0, 9, 10, 'PHID-HMBT-one', \
               'PHID-FILE-50', 0, 'text', '[]'); \
             INSERT INTO `{ns}_file`.file (id, phid, name, mimeType, byteSize, storageEngine, \
               storageFormat, storageHandle, dateCreated, dateModified, authorPHID, secretKey, \
               metadata, mailKey, viewPolicy) VALUES \
             (40, 'PHID-FILE-40', 'harbormaster-log-4.log', 'application/octet-stream', 0, \
               'blob', 'raw', '40', 1, 1, NULL, 'secret40xxxxxxxxxxxx', '{}', 'k', 'no-one'), \
             (50, 'PHID-FILE-50', 'harbormaster-log-5.log', 'application/octet-stream', 0, \
               'blob', 'raw', '50', 1, 1, NULL, 'secret50xxxxxxxxxxxx', '{}', 'k', 'no-one'); \
             INSERT INTO `{ns}_file`.file_attachment (objectPHID, filePHID, attacherPHID, \
               attachmentMode, dateCreated, dateModified) VALUES \
             ('PHID-HMCL-5', 'PHID-FILE-50', NULL, 'attach', 1, 1)",
        )
        .await;
    let user = text(
        post(
            &test_db,
            "/harbormaster/log/download/4/",
            &workflow,
            Some(&token),
        )
        .await,
    )
    .await;
    let visitor =
        text(post_logged_out(&test_db, "/harbormaster/log/download/4/", &workflow).await).await;
    for answer in [&user, &visitor] {
        assert!(answer.contains("Unable to Load File"), "{answer}");
        assert!(!answer.contains("redirect"), "{answer}");
    }
    let user = text(
        post(
            &test_db,
            "/harbormaster/log/download/5/",
            &workflow,
            Some(&token),
        )
        .await,
    )
    .await;
    let visitor =
        text(post_logged_out(&test_db, "/harbormaster/log/download/5/", &workflow).await).await;
    for answer in [&user, &visitor] {
        assert!(
            answer.contains(
                r#"\/file\/download\/secret50xxxxxxxxxxxx\/PHID-FILE-50\/harbormaster-log-5.log","close":true}"#
            ),
            "{answer}"
        );
    }
}

/// `wip/harbormaster-tail-6`: "Add Build Step" asked as a workflow: the
/// policy exception's dialog for a viewer who can't edit the plan, the
/// page in the request's metadata block for one who can.
#[tokio::test]
async fn harbormaster_step_list_answers_workflows() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    insert_buildable(&test_db).await;
    let token = alice_csrf_token(&test_db).await;
    let workflow = [
        ("__wflow__", "true"),
        ("__ajax__", "true"),
        ("__metablock__", "1"),
    ];
    // "Add Build Step" for alice, who can't edit plan 1: the exception's
    // dialog.
    let dialog = ajax_dialog(
        post(
            &test_db,
            "/harbormaster/step/add/1/",
            &workflow,
            Some(&token),
        )
        .await,
    )
    .await;
    assert!(dialog.contains("You Shall Not Pass"), "{dialog}");
    test_db
        .execute("UPDATE `{ns}_harbormaster`.harbormaster_buildplan SET editPolicy = 'users'")
        .await;
    let response = post(
        &test_db,
        "/harbormaster/step/add/1/",
        &workflow,
        Some(&token),
    )
    .await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let page = text(response).await;
    for needle in [
        "<title>\u{267b} Plan 1 \u{b7} Add Build Step</title>",
        r#"id="UQ1_0""#,
        "{&quot;block&quot;:1,",
    ] {
        assert!(page.contains(needle), "{needle}: {page}");
    }

    test_db.drop_databases().await;
}

/// `wip/harbormaster-tail-6`: "Run Plan Manually" as `JX.Workflow` opens
/// and submits it; a submission without a CSRF token, or without
/// `__form__`, runs nothing.
#[tokio::test]
async fn harbormaster_plan_run_answers_workflows() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_bobs_revision(&test_db).await;
    insert_buildable(&test_db).await;
    // Alice may edit (so run) plan 1.
    test_db
        .execute("UPDATE `{ns}_harbormaster`.harbormaster_buildplan SET editPolicy = 'users'")
        .await;
    let token = alice_csrf_token(&test_db).await;
    let workflow = [
        ("__wflow__", "true"),
        ("__ajax__", "true"),
        ("__metablock__", "1"),
    ];
    // "Run Plan Manually": the dialog the workflow opens, then its post,
    // which runs the plan on D2's active diff.
    let dialog = ajax_dialog(
        post(
            &test_db,
            "/harbormaster/plan/run/1/",
            &workflow,
            Some(&token),
        )
        .await,
    )
    .await;
    assert!(dialog.contains("Run Build Plan Manually"), "{dialog}");
    assert!(dialog.contains(r#"name="buildablePHID""#), "{dialog}");
    // Not a form post: the field is "Required", as on a get.
    assert!(
        dialog.contains(r#"<span class="aphront-form-error aphront-form-required">Required"#),
        "{dialog}"
    );
    let submit = [
        ("__wflow__", "true"),
        ("__ajax__", "true"),
        ("__metablock__", "1"),
        ("__form__", "1"),
        ("buildablePHID", "D2"),
    ];
    let buildables = async || {
        rows(
            &test_db,
            "SELECT CONCAT(id, ' ', isManualBuildable) AS line FROM \
               `{ns}_harbormaster`.harbormaster_buildable ORDER BY id",
        )
        .await
    };
    // The submission without a CSRF token (nor header): nothing runs.
    let response = post(&test_db, "/harbormaster/plan/run/1/", &submit, None).await;
    let status = response.status();
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    let answer = text(response).await;
    assert!(
        status == StatusCode::MISDIRECTED_REQUEST || answer.contains("CSRF"),
        "{status} {reason:?} {answer}"
    );
    assert_eq!(buildables().await, ["1 0"]);
    // A workflow post without `__form__` isn't a form post: the dialog,
    // nothing runs.
    let dialog = ajax_dialog(
        post(
            &test_db,
            "/harbormaster/plan/run/1/",
            &[
                ("__wflow__", "true"),
                ("__ajax__", "true"),
                ("__metablock__", "1"),
                ("buildablePHID", "D2"),
            ],
            Some(&token),
        )
        .await,
    )
    .await;
    assert!(dialog.contains("Run Build Plan Manually"), "{dialog}");
    assert_eq!(buildables().await, ["1 0"]);
    let response = post(&test_db, "/harbormaster/plan/run/1/", &submit, Some(&token)).await;
    let reason = response.headers().get(FALLBACK_HEADER).cloned();
    assert_eq!(response.status(), StatusCode::OK, "{reason:?}");
    let answer = text(response).await;
    assert!(answer.contains(r#""redirect":"#), "{answer}");
    let found = rows(
        &test_db,
        "SELECT CONCAT(id, ' ', isManualBuildable) AS line FROM \
           `{ns}_harbormaster`.harbormaster_buildable ORDER BY id",
    )
    .await;
    assert_eq!(found, ["1 0", "2 1"]);
    test_db.drop_databases().await;
}

/// The creation form of build plans: a viewer without "Can Create Build
/// Plans" gets the edit engine's policy exception (its handle names no
/// object), at `/harbormaster/plan/edit/` and at the builtin form's
/// `form/default/`, whose form posts to itself. The capability and the
/// default view policy of new plans are read from the application's
/// settings under PHP's keys (`harbormaster.plans`, and the misspelled
/// `harbomaster.plan.default.view`). Steps without an ID are PHP's 404.
#[tokio::test]
async fn plan_creation_follows_the_application_settings() {
    let Some(test_db) = setup().await else {
        return;
    };
    for path in [
        "/harbormaster/plan/edit/",
        "/harbormaster/plan/edit/form/default/",
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        assert_ne!(
            response.status(),
            StatusCode::MISDIRECTED_REQUEST,
            "{path}: {reason:?}"
        );
        let page = text(response).await;
        for needle in [
            "<title>You Shall Not Pass: Unknown Object (????)</title>",
            "You do not have permission to edit this object.",
            "Administrators can take this action.",
            r#"<a href="/harbormaster/plan/" class="phui-crumb-view"><span class="phui-crumb-name"> Build Plans</span> </a>"#,
        ] {
            assert!(page.contains(needle), "{path}: {needle}: {page}");
        }
    }
    let settings = [(
        "phabricator.application-settings",
        serde_json::json!({"PHID-APPS-PhabricatorHarbormasterApplication": {"policy": {
            "harbormaster.plans": "users",
            "harbomaster.plan.default.view": "admin",
        }}}),
    )];
    for path in [
        "/harbormaster/plan/edit/",
        "/harbormaster/plan/edit/form/default/",
    ] {
        let response = get_configured(&test_db, path, Some(ALICE), &settings).await;
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        assert_eq!(response.status(), StatusCode::OK, "{path}: {reason:?}");
        let page = text(response).await;
        for needle in [
            format!(r#"<form class="" action="{path}" method="POST">"#),
            r#"name="policy.view" value="admin" />"#.to_owned(),
        ] {
            assert!(page.contains(&needle), "{path}: {needle}: {page}");
        }
    }
    let response = get_configured(
        &test_db,
        "/harbormaster/plan/edit/form/other/",
        Some(ALICE),
        &settings,
    )
    .await;
    assert_eq!(fallback_reason(&response), "an edit action");
    for path in [
        "/harbormaster/step/add/",
        "/harbormaster/step/edit/",
        "/harbormaster/step/delete/",
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
    test_db.drop_databases().await;
}

/// `wip/projects-tail-5`: the creation form of projects, subprojects and
/// milestones (`/project/edit/` without an ID), which nginx sent to PHP.
#[tokio::test]
async fn project_creation_forms_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_secret_project(&test_db).await;
    let page = |path: &'static str| {
        let test_db = &test_db;
        async move {
            let response = get(test_db, path, Some(ALICE)).await;
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            assert_eq!(response.headers()["x-phab-style"], "phabricator", "{path}");
            text(response).await
        }
    };
    // The builtin form by both of its URIs: the new project's values, the
    // members' tokenizer, the application's default policies with the
    // type's custom policy URI.
    for (path, action) in [
        ("/project/edit/", "/project/edit/"),
        ("/project/edit/form/default/", "/project/edit/form/default/"),
    ] {
        let page = page(path).await;
        for expected in [
            "<title>Create Project</title>",
            r#"<span class="phui-header-header">Create Project</span>"#,
            &format!(r#"<form class="" action="{action}" method="POST">"#),
            r#"<input type="text" name="name" id="UQ0_12" />"#,
            r#"<label class="aphront-form-label" for="UQ0_21">Initial Members</label>"#,
            r#"<input type="text" name="slugs" value="" id="UQ0_20" />"#,
            r#"<option selected="selected" value="blue">Blue</option>"#,
            r#"<input type="hidden" id="UQ0_24" name="policy.view" value="users" />"#,
            r"&quot;editURI&quot;:&quot;\/policy\/edit\/type\/PROJ\/&quot;",
            r#"<button type="submit" name="__submit__">Create New Project</button><a class="button button-grey has-text icon-last phui-button-default " href="/project/" role="button">"#,
            r#"<span class="phui-crumb-view phabricator-last-crumb"><span class="phui-crumb-name"> Create Project</span>"#,
        ] {
            assert!(page.contains(expected), "{path}: {expected}\n{page}");
        }
        assert!(!page.contains("aphront-form-control-handles"), "{page}");
    }
    // A subproject: the parent's handle first, its crumbs and cancel URI.
    let subproject = page("/project/edit/?parent=1").await;
    for expected in [
        r#"<label class="aphront-form-label" for="UQ0_12">Parent</label><div class="aphront-form-input"><div class="phui-box pst "><span class=""><a href="/tag/alpha/" class="phui-handle" data-sigil="hovercard" data-meta="0_6">Alpha &lt;i&gt;</a></span></div><input type="hidden" name="parent[]" value="PHID-PROJ-alpha" />"#,
        r#"<a href="/project/profile/1/" class="phui-crumb-view"><span class="phui-crumb-name"> Alpha &lt;i&gt;</span> </a>"#,
        r#"<a href="/project/subprojects/1/" class="phui-crumb-view"><span class="phui-crumb-name"> Subprojects</span> </a>"#,
        r#"href="/project/subprojects/1/" role="button"><div class="phui-button-text">Cancel</div>"#,
        "Initial Members</label>",
        r#"name="policy.join""#,
    ] {
        assert!(subproject.contains(expected), "{expected}\n{subproject}");
    }
    // By PHID, the same page.
    let by_phid = page("/project/edit/?parent=PHID-PROJ-alpha").await;
    assert_eq!(
        without_csrf_tokens(&by_phid),
        without_csrf_tokens(&subproject)
    );
    // A milestone: no icon, color, members or policies.
    let milestone = page("/project/edit/?milestone=1").await;
    assert!(
        milestone
            .contains(r#"<label class="aphront-form-label" for="UQ0_12">Milestone Of</label>"#),
        "{milestone}"
    );
    assert!(milestone.contains(r#"name="milestone[]" value="PHID-PROJ-alpha""#));
    for absent in [
        r#"name="icon""#,
        r#"name="color""#,
        "Initial Members",
        r#"name="policy.view""#,
    ] {
        assert!(!milestone.contains(absent), "{absent}\n{milestone}");
    }
    // A parent alice can't see: the policy exception of its query, as the
    // edit form has it.
    let hidden = page("/project/edit/?parent=3").await;
    assert!(
        hidden.contains("<title>You Shall Not Pass: Restricted Project</title>"),
        "{hidden}"
    );
    let edit = text(get(&test_db, "/project/edit/3/", Some(ALICE)).await).await;
    assert_eq!(without_csrf_tokens(&hidden), without_csrf_tokens(&edit));

    test_db.drop_databases().await;
}

/// A parent alice sees but can't edit: the edit form's policy exception
/// (`requireCapabilities()` of its query), byte for byte
/// (`wip/projects-tail-5`'s security review).
#[tokio::test]
async fn project_creation_forms_of_parents_the_viewer_cant_edit() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    test_db
        .execute(
            "INSERT INTO `{ns}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
               hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
               projectPathKey, properties, subtype, primarySlug) VALUES \
             (6, 'Read Only', 'PHID-PROJ-readonly', 'x', 1, 1, '0', 'users', 'no-one', \
               'users', 'project', 'blue', 'k', 0, 0, 0, 'f', 0, 'k006', '{}', 'default', \
               'read_only')",
        )
        .await;
    let response = get(&test_db, "/project/edit/?parent=6", Some(ALICE)).await;
    // PHP's policy exception page answers 200.
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["x-phab-style"], "phabricator");
    let create = text(response).await;
    assert!(
        create.contains("You do not have permission to edit this object."),
        "{create}"
    );
    let edit = text(get(&test_db, "/project/edit/6/", Some(ALICE)).await).await;
    assert_eq!(without_csrf_tokens(&create), without_csrf_tokens(&edit));
    // A milestone form of it, the same page.
    let milestone = text(get(&test_db, "/project/edit/?milestone=6", Some(ALICE)).await).await;
    assert_eq!(without_csrf_tokens(&milestone), without_csrf_tokens(&edit));
    test_db.drop_databases().await;
}

/// What stays PHP's of the creation forms of `wip/projects-tail-5`.
#[tokio::test]
async fn project_creation_forms_leave_the_rest_to_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_secret_project(&test_db).await;
    // Left to PHP.
    for (path, reason) in [
        ("/project/edit/?parent=99", "parents which don't exist"),
        ("/project/edit/?name=x", "creation forms with parameters"),
        (
            "/project/edit/?parent[]=1",
            "creation forms with parameters",
        ),
        (
            "/project/edit/?parent=1&milestone=1",
            "creation forms with parameters",
        ),
        (
            "/project/edit/form/2/",
            "project forms other than the default",
        ),
    ] {
        let response = get(&test_db, path, Some(ALICE)).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    let response = get(&test_db, "/project/edit/", Some(ALICE_MODERN)).await;
    assert_eq!(fallback_reason(&response), "the modern style");
    // Posts are written (`tests/project_edit.rs`) or PHP's: here, one
    // which isn't a form post.
    let response = post(&test_db, "/project/edit/", &[("name", "New")], None).await;
    assert_eq!(
        fallback_reason(&response),
        "requests which aren't form posts"
    );
    let response = get_configured(
        &test_db,
        "/project/edit/",
        Some(ALICE),
        &[(
            "phabricator.application-settings",
            serde_json::json!({
                "PHID-APPS-PhabricatorProjectApplication": {"policy": {"project.create": "admin"}}
            }),
        )],
    )
    .await;
    assert_eq!(
        fallback_reason(&response),
        "viewers who can't create projects"
    );
    // A milestone form of a project which has one: the hint PHP shows.
    test_db
        .execute(
            "INSERT INTO `{ns}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
               hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
               projectPathKey, properties, subtype, parentProjectPHID, milestoneNumber) VALUES \
             (4, 'Sprint 1', 'PHID-PROJ-sprint1', 'x', 1, 1, '0', 'users', 'users', 'users', \
               'project', 'blue', 'k', 0, 0, 0, 'ad', 1, 'k004', '{}', 'default', \
               'PHID-PROJ-alpha', 1)",
        )
        .await;
    assert_page_contains(
        &test_db,
        "/project/edit/?milestone=1",
        &[
            r#"<input type="hidden" name="milestone.previous[]" value="PHID-PROJ-sprint1" />"#,
            "Previous Milestone",
            // The parent's handle is drawn first.
            r#"data-meta="0_6">Alpha &lt;i&gt;</a>"#,
            r#"data-meta="0_7">Alpha &lt;i&gt; (Sprint 1)</a>"#,
        ],
    )
    .await;
    // A milestone or a subproject as the parent.
    assert_page_contains(
        &test_db,
        "/project/edit/?parent=4",
        &[
            "<title>No Subprojects</title>",
            "You can not add subprojects to this project.",
            r#"href="/project/subprojects/4/""#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/project/edit/?milestone=PHID-PROJ-sprint1",
        &[
            "<title>No Milestones</title>",
            r#"href="/project/subprojects/PHID-PROJ-sprint1/""#,
        ],
    )
    .await;
    test_db.drop_databases().await;
}

/// `wip/herald-tail-5`: object rules of repositories render, with their
/// "Trigger Object" and their object's edit policy; their saves stay
/// Object rules whose object the viewer can't see: PHP's 404
/// (`HeraldRuleQuery::willFilterPage()` drops them), so their page, form
/// and disable dialog are left to PHP rather than answered with a policy
/// exception, which would tell the rule exists.
#[tokio::test]
async fn hidden_object_herald_rules_are_left_to_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_repository`.repository (id, phid, name, callsign, \
               repositorySlug, versionControlSystem, details, dateCreated, dateModified, \
               viewPolicy, editPolicy, pushPolicy) VALUES \
             (1, 'PHID-REPO-secret', 'Secret', 'SEC', NULL, 'git', \
               '{{\"tracking-enabled\":\"active\"}}', 1, 1, 'no-one', 'no-one', 'no-one'); \
             INSERT INTO `{{ns}}_herald`.herald_rule (id, name, authorPHID, contentType, \
               mustMatchAll, configVersion, dateCreated, dateModified, repetitionPolicy, ruleType, \
               phid, isDisabled, triggerObjectPHID) VALUES \
             (13, 'Secret', '{BOB_PHID}', 'commit', 1, 38, 1, 1, 'every', 'object', \
               'PHID-HRUL-thirteen', 0, 'PHID-REPO-secret'), \
             (14, 'Gone', '{BOB_PHID}', 'commit', 1, 38, 1, 1, 'every', 'object', \
               'PHID-HRUL-fourteen', 0, 'PHID-PROJ-nothing'); \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1)"
        ))
        .await;
    let reason = "object Herald rules whose object the viewer can't see";
    for id in [13, 14] {
        for path in [
            format!("/H{id}"),
            format!("/herald/edit/{id}/"),
            format!("/herald/disable/{id}/disable/"),
        ] {
            let response = get(&test_db, &path, Some(ALICE)).await;
            assert_eq!(fallback_reason(&response), reason, "{path}");
        }
        let path = format!("/H{id}");
        let response = get_logged_out(&test_db, &path, None).await;
        assert_eq!(fallback_reason(&response), reason, "{path}");
    }
    test_db.drop_databases().await;
}

/// PHP's, as do object rules of projects and object rule forms naming an
/// object.
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the page, form and dialog of each rule, then what stays PHP's"
)]
async fn object_herald_rules_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_repository`.repository (id, phid, name, callsign, \
               repositorySlug, versionControlSystem, details, dateCreated, dateModified, \
               viewPolicy, editPolicy, pushPolicy) VALUES \
             (1, 'PHID-REPO-parity', 'Parity', 'PAR', NULL, 'git', \
               '{{\"tracking-enabled\":\"active\"}}', 1, 1, 'users', 'users', 'users'), \
             (2, 'PHID-REPO-bobs', 'Bobs', 'BOB', NULL, 'git', \
               '{{\"tracking-enabled\":\"active\"}}', 1, 1, 'users', '{BOB_PHID}', 'users'); \
             INSERT INTO `{{ns}}_herald`.herald_rule (id, name, authorPHID, contentType, \
               mustMatchAll, configVersion, dateCreated, dateModified, repetitionPolicy, ruleType, \
               phid, isDisabled, triggerObjectPHID) VALUES \
             (9, 'Parity <b>', '{BOB_PHID}', 'commit', 1, 38, 1, 1, 'every', 'object', \
               'PHID-HRUL-nine', 0, 'PHID-REPO-parity'), \
             (10, 'Bobs', '{BOB_PHID}', 'commit', 1, 38, 1, 1, 'every', 'object', \
               'PHID-HRUL-ten', 0, 'PHID-REPO-bobs'), \
             (11, 'Alpha', '{BOB_PHID}', 'commit', 1, 38, 1, 1, 'every', 'object', \
               'PHID-HRUL-eleven', 0, 'PHID-PROJ-alpha'), \
             (12, 'Parity too', '{BOB_PHID}', 'commit', 1, 38, 1, 1, 'every', 'object', \
               'PHID-HRUL-twelve', 1, 'PHID-REPO-parity'); \
             INSERT INTO `{{ns}}_herald`.herald_condition (id, ruleID, fieldName, fieldCondition, \
               value) VALUES \
             (1, 9, 'diffusion.commit.message', 'contains', '\"fix\"'), \
             (2, 10, 'diffusion.commit.message', 'contains', '\"fix\"'); \
             INSERT INTO `{{ns}}_herald`.herald_action (id, ruleID, action, target) VALUES \
             (1, 9, 'subscribers.add', '[\"{ALICE_PHID}\"]'), \
             (2, 10, 'subscribers.add', '[\"{ALICE_PHID}\"]')"
        ))
        .await;
    // The page: the trigger object after "Applies To", and the curtain's
    // actions as the repository's edit policy allows.
    let page = ok_text(get(&test_db, "/H9", Some(ALICE)).await).await;
    for expected in [
        "Parity &lt;b&gt;</title>",
        r#"<dt class="phui-property-list-key">Rule Type </dt><dd class="phui-property-list-value">Object </dd>"#,
        r#"<dt class="phui-property-list-key">Trigger Object </dt><dd class="phui-property-list-value"><a href="/diffusion/PAR/" class="phui-handle">rPAR Parity</a> </dd>"#,
        "Commit message contains fix</div>",
    ] {
        assert!(page.contains(expected), "{expected}: {page}");
    }
    // Bob's repository: "Edit Rule" and "Disable Rule" are disabled.
    let disabled = "phabricator-action-view-disabled";
    let other = ok_text(get(&test_db, "/H10", Some(ALICE)).await).await;
    assert_eq!(
        other.matches(disabled).count(),
        page.matches(disabled).count() + 2,
        "{other}"
    );
    // The editor: the object rules' catalog, the trigger object, and the
    // other object rules of the object as rules it may depend on.
    let page = ok_text(get(&test_db, "/herald/edit/9/", Some(ALICE)).await).await;
    for expected in [
        "Edit Herald Rule: Parity &lt;b&gt;</title>",
        "This <strong>Object</strong> rule triggers for <strong>Commits</strong>.",
        r#"This rule triggers for <a href="/diffusion/PAR/" class="phui-handle">rPAR Parity</a>."#,
        "&quot;rule_type&quot;:&quot;object&quot;",
        "&quot;PHID-HRUL-twelve&quot;:&quot;H12 Parity too (Disabled)&quot;",
        "<input type=\"hidden\" name=\"rule_type\" value=\"object\" />",
    ] {
        assert!(page.contains(expected), "{expected}: {page}");
    }
    assert!(!page.contains("PHID-HRUL-ten"), "{page}");
    // The disable dialog.
    let page = ok_text(get(&test_db, "/herald/disable/9/disable/", Some(ALICE)).await).await;
    assert!(page.contains("Really disable this rule?"), "{page}");
    // Bob's repository: its edit policy's exception.
    for path in ["/herald/edit/10/", "/herald/disable/10/disable/"] {
        assert_page_contains(
            &test_db,
            path,
            &[
                "<title>You Shall Not Pass: H10</title>",
                r#"<div class="aphront-policy-rejection">You do not have permission to edit this object.</div>"#,
                "Object rules inherit the edit policies of their objects.",
            ],
        )
        .await;
    }
    // Saves, object rules of projects, the form of a new object rule
    // naming its object: PHP's.
    let token = alice_csrf_token(&test_db).await;
    let response = post(
        &test_db,
        "/herald/disable/9/disable/",
        &[("__csrf__", &token), ("__form__", "1")],
        None,
    )
    .await;
    assert_eq!(fallback_reason(&response), "writes of object Herald rules");
    let response = post(
        &test_db,
        "/herald/edit/9/",
        &[("__csrf__", &token), ("__form__", "1"), ("save", "1")],
        None,
    )
    .await;
    assert_eq!(fallback_reason(&response), "writes of object Herald rules");
    let response = get(&test_db, "/H11", Some(ALICE)).await;
    assert_eq!(
        fallback_reason(&response),
        "object Herald rules of objects other than repositories"
    );
    let response = get(
        &test_db,
        "/herald/edit/?content_type=commit&rule_type=object&targetPHID=PHID-REPO-parity",
        Some(ALICE),
    )
    .await;
    assert_eq!(fallback_reason(&response), "an object Herald rule");
    // Without an object, PHP's exception.
    let response = get(
        &test_db,
        "/herald/edit/?content_type=commit&rule_type=object",
        Some(ALICE),
    )
    .await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let page = text(response).await;
    for expected in [
        "<title>Unhandled Exception (&quot;Exception&quot;)</title>",
        "No valid object provided for object rule!",
    ] {
        assert!(page.contains(expected), "{expected}: {page}");
    }
    assert_eq!(
        text_rows(
            &test_db,
            "SELECT CAST(isDisabled AS CHAR) FROM `{ns}_herald`.herald_rule WHERE id = 9"
        )
        .await,
        ["0"]
    );
    test_db.drop_databases().await;
}

/// `wip/herald-tail-5`: the test console's event choice for a commit named
/// by its repository's ID and full hash; its dry run, Mercurial commits and
/// other spellings stay PHP's.
#[tokio::test]
async fn the_herald_test_console_offers_the_commit_event() {
    let Some(test_db) = setup().await else {
        return;
    };
    let hash = "b1c2d3e4f5a6071829304a5b6c7d8e9f00112244";
    let hg_hash = "cd825461a99bc447c59d79f92156325664434c44";
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_repository`.repository (id, phid, name, callsign, \
               repositorySlug, versionControlSystem, details, dateCreated, dateModified, \
               viewPolicy, editPolicy, pushPolicy) VALUES \
             (1, 'PHID-REPO-hg', 'Hg', 'HG', NULL, 'hg', '{{}}', 1, 1, 'users', 'users', \
               'users'), \
             (2, 'PHID-REPO-git', 'Git', 'GIT', NULL, 'git', '{{}}', 1, 1, 'users', 'users', \
               'users'), \
             (3, 'PHID-REPO-hidden', 'Hidden', 'HID', NULL, 'git', '{{}}', 1, 1, 'no-one', \
               'no-one', 'no-one'); \
             INSERT INTO `{{ns}}_repository`.repository_commit (id, repositoryID, phid, \
               commitIdentifier, epoch, auditStatus, summary, importStatus) VALUES \
             (1, 1, 'PHID-CMIT-hg', '{hg_hash}', 1, 'none', 'hg', 15), \
             (2, 2, 'PHID-CMIT-git', '{hash}', 1, 'none', 'git', 15), \
             (3, 3, 'PHID-CMIT-hidden', '{hash}', 1, 'none', 'hidden', 15)"
        ))
        .await;
    let name = format!("R2:{hash}");
    let page =
        text(post_as_alice(&test_db, "/herald/test/", &[("object_name", &name)]).await).await;
    for expected in [
        "name=\"adapter\" value=\"commit\"",
        "Test rules which run after a commit is discovered and imported.",
        "Commits",
        &format!("name=\"object_name\" value=\"{name}\""),
    ] {
        assert!(page.contains(expected), "{expected}: {page}");
    }
    // Another adapter's key shows the choice again.
    let page = text(
        post_as_alice(
            &test_db,
            "/herald/test/",
            &[("object_name", &name), ("adapter", "differential")],
        )
        .await,
    )
    .await;
    assert!(page.contains("name=\"adapter\" value=\"commit\""), "{page}");
    // No such commit, or one the viewer can't see.
    for missing in [format!("R2:{hg_hash}"), format!("R3:{hash}")] {
        let page =
            text(post_as_alice(&test_db, "/herald/test/", &[("object_name", &missing)]).await)
                .await;
        assert!(page.contains("No object exists with that name."), "{page}");
    }
    let dry_run = [("object_name", name.as_str()), ("adapter", "commit")];
    let response = post_as_alice(&test_db, "/herald/test/", &dry_run).await;
    assert_eq!(fallback_reason(&response), "dry runs of commits");
    let hg = format!("R1:{hg_hash}");
    let response = post_as_alice(&test_db, "/herald/test/", &[("object_name", &hg)]).await;
    assert_eq!(fallback_reason(&response), "Mercurial repositories");
    let short = format!("R2:{}", &hash[..12]);
    let response = post_as_alice(&test_db, "/herald/test/", &[("object_name", &short)]).await;
    assert_eq!(
        fallback_reason(&response),
        "names of objects Rust doesn't look up"
    );
    test_db.drop_databases().await;
}

/// `wip/herald-tail-5`: the transcripts of rules about rules where a rule
/// ran: its conditions on the "Content type" field, the fields and the
/// profile.
#[tokio::test]
async fn rule_transcripts_where_a_rule_ran_render_in_the_phabricator_style() {
    use phab_app_herald::engine::{self, ActionRecord, Condition, Rule, Subject};
    use phab_db::phpser::Value as Php;

    let Some(test_db) = setup().await else {
        return;
    };
    let rules = vec![Rule {
        id: "2".to_owned(),
        phid: "PHID-HRUL-two".to_owned(),
        name: "About rules".to_owned(),
        author_phid: BOB_PHID.to_owned(),
        rule_type: "global".to_owned(),
        must_match_all: true,
        config_version: 38,
        conditions: vec![Condition {
            id: "1".to_owned(),
            field: "adapter".to_owned(),
            condition: "isany".to_owned(),
            value: Php::list([Php::str("commit")]),
        }],
        actions: vec![ActionRecord {
            action: "nothing".to_owned(),
            target: Php::Null,
        }],
        author_valid: true,
        author_can_view: true,
        repetition_policy: "every".to_owned(),
        applied_before: false,
    }];
    let subject = Subject {
        phid: "PHID-HRUL-one".to_owned(),
        content_type: "HeraldRuleAdapter".to_owned(),
        name: "H1".to_owned(),
        applied_transaction_phids: Some(Vec::new()),
    };
    let values = vec![("adapter".to_owned(), Php::str("differential"))];
    let evaluation = engine::evaluate(&rules, &subject, &values);
    let row = evaluation.transcript(&subject, &[]);
    let [object, rule_transcripts, conditions, applied] = [
        hex::encode(row.object_transcript),
        hex::encode(row.rule_transcripts),
        hex::encode(row.condition_transcripts),
        hex::encode(row.apply_transcripts),
    ];
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_herald`.herald_rule (id, name, authorPHID, contentType, \
               mustMatchAll, configVersion, dateCreated, dateModified, repetitionPolicy, \
               ruleType, phid, isDisabled, triggerObjectPHID) VALUES \
             (1, 'Tag', '{BOB_PHID}', 'differential', 1, 38, 1, 1, 'every', 'global', \
               'PHID-HRUL-one', 0, NULL), \
             (2, 'About rules', '{BOB_PHID}', 'HeraldRuleAdapter', 1, 38, 1, 1, 'every', \
               'global', 'PHID-HRUL-two', 0, NULL); \
             INSERT INTO `{{ns}}_herald`.herald_transcript (id, phid, time, host, duration, \
               objectPHID, dryRun, objectTranscript, ruleTranscripts, conditionTranscripts, \
               applyTranscripts, garbageCollected) VALUES \
             (3, 'PHID-HLXS-3', {NOW}, 'web1', 0.003, 'PHID-HRUL-one', 0, UNHEX('{object}'), \
               UNHEX('{rule_transcripts}'), UNHEX('{conditions}'), UNHEX('{applied}'), 0)"
        ))
        .await;
    assert_page_contains(
        &test_db,
        "/herald/transcript/3/",
        &[
            r#"<a href="/H2" class="phui-oi-link" title="About rules">About rules</a>"#,
            "Content type is any of <span class=\"condition-test-value\">commit</span>",
            "Not all conditions matched.",
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/herald/transcript/3/fields/",
        &[
            r#"<dt class="phui-property-list-key">Object Type </dt><dd class="phui-property-list-value">HeraldRuleAdapter </dd>"#,
            r#"<dt class="phui-property-list-key">Field: Content type </dt><dd class="phui-property-list-value">Differential Revisions </dd>"#,
        ],
    )
    .await;
    let response = get(&test_db, "/herald/transcript/3/profile/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK, "{response:?}");
    test_db.drop_databases().await;
}

/// `wip/herald-tail-5`: logged-out visitors of a public install see a
/// public webhook's page; its dialogs give them the login page.
#[tokio::test]
async fn visitors_see_public_webhooks() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_herald`.herald_webhook (id, phid, name, webhookURI, viewPolicy, \
               editPolicy, status, hmacKey, dateCreated, dateModified) VALUES \
             (1, 'PHID-HWBH-1', 'CI <b>', 'https://ci.example/', 'public', '{BOB_PHID}', \
               'enabled', 'abcdefghijklmnopqrstuvwxyz234567', 1, 1); \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1); \
             INSERT INTO `{{ns}}_auth`.auth_providerconfig (phid, providerClass, providerType, \
               providerDomain, isEnabled, shouldAllowLogin, shouldAllowRegistration, \
               shouldAllowLink, shouldAllowUnlink, shouldTrustEmails, properties, dateCreated, \
               dateModified, shouldAutoLogin) VALUES \
             ('PHID-AUTH-bmo', 'PhabricatorBMOAuthProvider', 'bmo', 'bugzilla.mozilla.org', \
               1, 1, 1, 1, 1, 0, '{{\"oauth:app:id\":\"client\",\"oauth:app:secret\":\"s3cret\"}}', \
               1, 1, 0)"
        ))
        .await;
    let response = get_logged_out(&test_db, "/herald/webhook/view/1/", None).await;
    let page = ok_text(response).await;
    for expected in ["Webhook 1 · CI &lt;b&gt;</title>", "https://ci.example/"] {
        assert!(page.contains(expected), "{expected}: {page}");
    }
    // Herald's menu without the viewer's queries.
    assert!(page.contains("Advanced Search"), "{page}");
    assert!(
        !page.contains("Authored") && !page.contains("Edit Queries..."),
        "{page}"
    );
    for path in [
        "/herald/webhook/test/1/",
        "/herald/webhook/key/view/1/",
        "/herald/webhook/key/cycle/1/",
    ] {
        let response = get_logged_out_with(&test_db, path, None, true).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}: {response:?}");
        let page = text(response).await;
        assert!(page.contains("<title>Login</title>"), "{path}: {page}");
    }
    // The routes' patterns come before the login page.
    let response = get_logged_out_with(&test_db, "/herald/webhook/key/other/1/", None, true).await;
    assert_ne!(response.status(), StatusCode::OK);
    test_db.drop_databases().await;
}

/// The documentation pages of the edit methods, which PHP renders for
/// logged-out visitors of a public install as for users: the catalog had
/// them as failures (rendered on a private install, where every page fails
/// for visitors), so they went to PHP.
#[tokio::test]
async fn visitors_get_the_documentation_pages_of_edit_methods() {
    let Some(test_db) = setup().await else {
        return;
    };
    // The method form's CSRF token is the logged-out viewer's.
    test_db
        .execute(
            "INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1)",
        )
        .await;
    for method in ["project.edit", "differential.revision.edit", "user.edit"] {
        let path = format!("/conduit/method/{method}/");
        let response = get_logged_out(&test_db, &path, None).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}: {response:?}");
        let page = text(response).await;
        assert!(
            page.contains(&format!("<title>\u{21f5} {method}</title>")),
            "{path}: {page}"
        );
        assert!(
            page.contains(r#"<a name="types" id="types" class="phabricator-anchor-view"></a>"#),
            "{path}: {page}"
        );
        // PHP's "Login Required" error, and no call form for a visitor.
        assert!(
            page.contains("Login Required: This method requires authentication."),
            "{path}: {page}"
        );
        assert!(!page.contains(r#"name="output""#), "{path}: {page}");
    }
    // A private install: PHP's login page, before the catalog is read.
    let response = get_logged_out_configured(
        &test_db,
        "/conduit/method/user.edit/",
        (None, true),
        &[("policy.allow-public", serde_json::json!(false))],
    )
    .await;
    assert_eq!(fallback_reason(&response), "logged out");
    test_db.drop_databases().await;
}

/// `/daemon/log/` in the Phabricator style, for administrators: the
/// navigation with "All Daemons" selected, the crumbs, the table of
/// `PhabricatorDaemonLogListView` (statuses with their list icons and
/// tooltips) and the empty cursor pager.
#[tokio::test]
async fn the_daemon_list_renders_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_user`.user SET isAdmin = 1 WHERE userName = 'alice'; \
             INSERT INTO `{{ns}}_daemon`.daemon_log (id, daemon, host, pid, argv, \
               explicitArgv, dateCreated, dateModified, status, runningAsUser, daemonID) VALUES \
             (1, 'PhabricatorTaskmasterDaemon', 'web<1>', 42, '[]', '[]', 1, {fresh}, 'wait', \
               'phd', 'd1'), \
             (2, 'PhabricatorTriggerDaemon', 'web1', 43, '[]', '[]', 1, 1, 'exit', 'phd', 'd2')",
            fresh = NOW - 60,
        ))
        .await;
    // Administrators' pages show the setup issues PHP recorded.
    record_setup_issues(&test_db, "[]", NOW - 10).await;
    assert_page_contains(
        &test_db,
        "/daemon/log/",
        &[
            "<title>\u{262f} All Daemons</title>",
            // `setCrumbs()`: the navigation draws the crumbs.
            r#"<div class="phabricator-nav has-local-nav has-crumbs" id="UQ0_"#,
            r#"<li class="phui-list-item-view phui-list-item-type-link phui-list-item-selected"><a href="/daemon/log/" class="phui-list-item-href" data-sigil=""><span class="phui-list-item-name">All Daemons</span></a></li>"#,
            r#"<span class="phui-crumb-view phabricator-last-crumb"><span class="phui-crumb-name"> All Daemons</span> </span></div><div class="phui-box phui-box-border phui-object-box mlt mll mlr phui-object-box-collapsed "><div class="phui-header-shell "><h1 class="phui-header-view"><div class="phui-header-row"><div class="phui-header-col2"><span class="phui-header-header">All Daemons</span>"#,
            r#"<tr><th>ID</th><th>Host</th><th>PPID</th><th class="pri">Daemon</th><th class="wide">Status</th><th class="right date">Launched</th></tr><tr><td>2</td><td>web1</td><td>43</td><td class="pri"><a href="/daemon/log/2/">PhabricatorTriggerDaemon</a></td><td class="wide"><span sigil="has-tooltip" meta="This daemon exited cleanly."><span class="visual-only phui-icon-view phui-font-fa fa-check grey" data-meta="0_"#,
            r#"<tr class="alt"><td>1</td><td>web&lt;1&gt;</td>"#,
            " Waiting</span></td>",
            r#"</table></div></div><div class="phui-pager-view"></div></div>"#,
        ],
    )
    .await;
    let response = get(&test_db, "/daemon/log/?after=1", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    // A user who isn't an administrator: the refusal, before any log loads.
    test_db
        .execute("UPDATE `{ns}_user`.user SET isAdmin = 0 WHERE userName = 'alice'")
        .await;
    let response = get(&test_db, "/daemon/log/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let page = text(response).await;
    assert!(!page.contains("PhabricatorTriggerDaemon"), "{page}");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn calendar_event_form_previews_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    let path = "/transactions/editengine/calendar.event/view/default/";
    let prototypes = [("phabricator.show-prototypes", serde_json::json!(true))];
    // Calendar is a prototype: without prototypes, PHP's 404.
    let response = get(&test_db, path, Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = get_configured(&test_db, path, Some(ALICE), &prototypes).await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{:?}",
        response.headers().get(FALLBACK_HEADER)
    );
    let page = text(response).await;
    for expected in [
        r#"<span class="phui-header-header">Form Preview</span>"#,
        // The name, required; the all-day box with its ID set first (the
        // curtain's is `UQ0_0`), its `.exists` input in its table.
        r#"<label class="aphront-form-label" for="UQ0_2">Name<span class="aphront-form-error aphront-form-required">Required</span></label>"#,
        r#"<div class="aphront-form-control grouped aphront-form-control-checkbox aphront-form-control-nolabel"><div class="aphront-form-input"><table class="aphront-form-control-checkbox-layout"><tr><td><input id="UQ0_1" type="checkbox" name="isAllDay" value="1" disabled="disabled" /></td><th><label for="UQ0_1">All Day Event</label></th></tr><input type="hidden" name="isAllDay.exists" value="1" /></table></div></div>"#,
        // NOW is 10:13 PM (UTC): the event starts at 11 PM, for an hour;
        // the date controls aren't disabled, and have no checkbox.
        r#"<div class="aphront-form-date-container" id="UQ0_3" data-sigil="phabricator-date-control" data-meta="0_"#,
        r#"<input autocomplete="off" name="start_d" value="2023-11-14" type="text" class="aphront-form-date-input" data-sigil="date-input"></input>"#,
        r#"<input autocomplete="off" name="start_t" value="11:00 PM" type="text" class="aphront-form-time-input" data-sigil="time-input"></input>"#,
        r#"<input autocomplete="off" name="end_d" value="2023-11-15" type="text""#,
        r#"<input autocomplete="off" name="end_t" value="12:00 AM" type="text""#,
        // The viewer is the only invitee.
        r#"<a class="jx-tokenizer-token blue "><span class="phui-icon-view phui-font-fa fa-user"></span>alice (Alice Liddell)<input type="hidden" name="inviteePHIDs[]" value="PHID-USER-smtgbo5evsea6efnaz7m" />"#,
        r#"<input type="hidden" name="inviteePHIDs.initial[]" value="PHID-USER-smtgbo5evsea6efnaz7m" />"#,
        r#"<input type="hidden" disabled="disabled" name="icon" value="fa-calendar" id="UQ0_"#,
        r"</span> Default</span></td>",
        // Recurring: hidden, always true.
        r#"<div class="aphront-form-control grouped aphront-form-control-select aphront-form-preview-hidden"><label class="aphront-form-label" for="UQ0_14">Recurring<span class="aphront-form-error">Hidden</span></label><span class="aphront-form-error">Hidden</span><div class="aphront-form-input"><select name="isRecurring" disabled="disabled" id="UQ0_14"><option value="0">One-Time Event</option><option selected="selected" value="1">Recurring Event</option></select>"#,
        r#"<select name="frequency" disabled="disabled" id="UQ0_15"><option value="DAILY">Daily</option><option value="WEEKLY">Weekly</option><option value="MONTHLY">Monthly</option><option value="YEARLY">Yearly</option></select>"#,
        // Repeat Until: optional, off.
        r#"<div class="aphront-form-date-container datepicker-disabled" id="UQ0_16" data-sigil="phabricator-date-control" data-meta="0_"#,
        r#"<input type="checkbox" name="until_e" class="aphront-form-date-enabled-input" value="1" data-sigil="calendar-enable" />"#,
        r#"<input type="hidden" id="UQ0_20" name="policy.view" value="users" />"#,
        r#"<input type="hidden" id="UQ0_23" name="policy.edit" value="users" />"#,
        r"&quot;object&quot;:[&quot;obj.calendar.event.host&quot;,&quot;obj.calendar.event.invitees&quot;,&quot;obj.subscriptions.subscribers&quot;]",
        r"&quot;editURI&quot;:&quot;\/policy\/edit\/type\/CEVT\/&quot;",
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }

    // A logged-out visitor of a public install: its null PHID is the
    // invitee, "Unknown Object (????)", its initial value without a value.
    test_db
        .execute(
            "INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1)",
        )
        .await;
    let response = get_logged_out_configured(&test_db, path, (None, false), &prototypes).await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{:?}",
        response.headers().get(FALLBACK_HEADER)
    );
    let page = text(response).await;
    for expected in [
        r#"<a class="jx-tokenizer-token blue ">Unknown Object (????)<input type="hidden" name="inviteePHIDs[]" value="" /><span class="jx-tokenizer-x-placeholder"></span></a>"#,
        r#"<input type="hidden" name="inviteePHIDs.initial[]" /></div>"#,
        r"&quot;value&quot;:{&quot;&quot;:&quot;Unknown Object (????)&quot;}",
    ] {
        assert!(page.contains(expected), "{expected}\n{page}");
    }
    test_db.drop_databases().await;
}

/// `wip/feed-tail-4`: a logged-out visitor's feed query of "their"
/// projects (`withMemberPHIDs(array(null))`: none), which shows every
/// story the visitor can see, as PHP's "Advanced Search"; visitors' feed
/// queries have no "Save Query" (`$user->isLoggedIn()`).
#[tokio::test]
async fn visitors_feeds_of_their_projects_show_every_story() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    test_db
        .execute(
            "INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1)",
        )
        .await;
    for path in [
        "/feed/?viewerProjects=self",
        "/feed/?userPHIDs=PHID-USER-smtgbo5evsea6efnaz7m",
    ] {
        let page = ok_text(get_logged_out(&test_db, path, None).await).await;
        assert!(
            page.contains("<title>Query: Advanced Search</title>"),
            "{page}"
        );
        assert!(!page.contains("Save Query"), "{page}");
    }
}

/// `wip/feed-tail-4` (review): a revision moved to a repository the viewer
/// can't see is PHP's (its handle is "Restricted Repository", without a
/// link); one they can see renders. Stories about objects of an
/// application with a configured view policy are PHP's (it drops them).
#[tokio::test]
async fn feed_stories_of_hidden_repositories_and_restricted_applications() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    insert_revision_stories(&test_db).await;
    insert_repositories(&test_db).await;
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_transaction_comment \
             SET content = 'Plain words.'; \
             UPDATE `{ns}_differential`.differential_transaction \
             SET transactionType = 'differential.revision.repository', oldValue = 'null', \
               newValue = '\"PHID-REPO-empty\"' \
             WHERE phid = 'PHID-XACT-DREV-update001'",
        )
        .await;
    let page = ok_text(get(&test_db, "/feed/", Some(ALICE)).await).await;
    assert!(
        page.contains(r#"<a href="/source/empty/" class="phui-handle">R2 Empty</a>"#),
        "{page}"
    );

    // Diffusion restricted to administrators: PHP loads no repository.
    let restricted = [(
        "phabricator.application-settings",
        serde_json::json!({
            "PHID-APPS-PhabricatorDiffusionApplication": {"policy": {"view": "admin"}}
        }),
    )];
    let response = get_configured(&test_db, "/feed/", Some(ALICE), &restricted).await;
    assert_eq!(fallback_reason(&response), "feed stories Rust can't render");

    test_db
        .execute("UPDATE `{ns}_repository`.repository SET viewPolicy = 'no-one' WHERE id = 2")
        .await;
    let response = get(&test_db, "/feed/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "handles Rust can't render");
    test_db.drop_databases().await;
}

/// `wip/feed-tail-4` (review): commit stories while Diffusion's view
/// policy is configured are PHP's.
#[tokio::test]
async fn commit_stories_of_a_restricted_diffusion() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_people_and_projects(&test_db).await;
    insert_repositories(&test_db).await;
    insert_imported_commits(&test_db).await;
    insert_commit_and_application_stories(&test_db).await;
    let response = get_configured(&test_db, "/feed/", Some(ALICE), &[]).await;
    assert_eq!(response.status(), StatusCode::OK, "{response:?}");
    let restricted = [(
        "phabricator.application-settings",
        serde_json::json!({
            "PHID-APPS-PhabricatorDiffusionApplication": {"policy": {"view": "admin"}}
        }),
    )];
    let response = get_configured(&test_db, "/feed/", Some(ALICE), &restricted).await;
    assert_eq!(fallback_reason(&response), "feed stories Rust can't load");
    test_db.drop_databases().await;
}

/// `wip/projects-tail-6`: Alpha's subproject Gamma (alice a member), its
/// milestone "Sprint 1" and a subproject nobody sees ("Secret Sub"), and a
/// subproject whose parent nobody sees (Child, alice a member) with its
/// milestone "Child Sprint", and alice's subproject "Orphan" whose parent
/// doesn't exist (T13484's damaged graph). A milestone has its parent's
/// policies, and a member of a subproject is a (materialized) member of its
/// ancestors, whom members can always see: neither can be hidden under a
/// parent the viewer sees.
async fn insert_project_hierarchy(test_db: &TestDatabase) {
    insert_people_and_projects(test_db).await;
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_project`.project SET hasSubprojects = 1, hasMilestones = 1 \
               WHERE id = 1; \
             INSERT INTO `{{ns}}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
               hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
               projectPathKey, properties, subtype, primarySlug, parentProjectPHID, \
               milestoneNumber) VALUES \
             (5, 'Gamma', 'PHID-PROJ-gamma', 'x', 1, 1, '0', 'users', 'users', 'users', \
               'project', 'blue', 'k', 0, 0, 0, 'ae', 1, 'k005', '{{}}', 'default', 'gamma', \
               'PHID-PROJ-alpha', NULL), \
             (6, 'Sprint 1', 'PHID-PROJ-sprint1', 'x', 1, 1, '0', 'users', 'users', 'users', \
               'project', 'blue', 'k', 0, 0, 0, 'af', 1, 'k006', '{{}}', 'default', NULL, \
               'PHID-PROJ-alpha', 1), \
             (7, 'Hidden', 'PHID-PROJ-hidden', 'x', 1, 1, '0', 'no-one', 'no-one', 'no-one', \
               'project', 'blue', 'k', 0, 0, 1, 'ag', 0, 'k007', '{{}}', 'default', 'hidden', \
               NULL, NULL), \
             (8, 'Child', 'PHID-PROJ-child', 'x', 1, 1, '0', 'users', 'users', 'users', \
               'project', 'blue', 'k', 0, 0, 0, 'agah', 1, 'k008', '{{}}', 'default', 'child', \
               'PHID-PROJ-hidden', NULL); \
             INSERT INTO `{{ns}}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
               hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
               projectPathKey, properties, subtype, primarySlug, parentProjectPHID, \
               milestoneNumber) VALUES \
             (20, 'Secret Sub', 'PHID-PROJ-secret', 'x', 1, 1, '0', 'no-one', 'no-one', \
               'no-one', 'project', 'blue', 'k', 0, 0, 0, 'ai', 1, 'k020', '{{}}', 'default', \
               'secret', 'PHID-PROJ-alpha', NULL), \
             (21, 'Child Sprint', 'PHID-PROJ-childsprint', 'x', 1, 1, '0', 'users', 'users', \
               'users', 'project', 'blue', 'k', 0, 0, 0, 'agaj', 2, 'k021', '{{}}', 'default', \
               NULL, 'PHID-PROJ-child', 1), \
             (22, 'Orphan', 'PHID-PROJ-orphan', 'x', 1, 1, '0', 'users', 'users', 'users', \
               'project', 'blue', 'k', 0, 0, 0, 'ak', 1, 'k022', '{{}}', 'default', 'orphan', \
               'PHID-PROJ-missing', NULL); \
             INSERT INTO `{{ns}}_project`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-PROJ-gamma', 13, '{ALICE_PHID}', 1, 0), \
             ('PHID-PROJ-gamma', 60, '{ALICE_PHID}', 1, 0), \
             ('PHID-PROJ-orphan', 60, '{ALICE_PHID}', 1, 0)"
        ))
        .await;
}

#[tokio::test]
async fn project_hierarchies_render_in_the_phabricator_style() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_project_hierarchy(&test_db).await;
    // The parent's profile lists its milestone and subproject.
    assert_page_contains(
        &test_db,
        "/project/profile/1/",
        &[
            r#"<span class="phui-header-header">Milestones</span>"#,
            r#"<a href="/project/view/6/" class="phui-oi-link" title="Sprint 1">Sprint 1</a>"#,
            r#"<span class="phui-header-header">Subprojects</span>"#,
            r#"<a href="/project/view/5/" class="phui-oi-link" title="Gamma">Gamma</a>"#,
            r#"href="/project/subprojects/1/" role="button">"#,
        ],
    )
    .await;
    // Children the viewer can't see aren't listed.
    for path in ["/project/profile/1/", "/project/subprojects/1/"] {
        let page = text(get(&test_db, path, Some(ALICE)).await).await;
        assert!(page.contains("Gamma"), "{path}: {page}");
        assert!(!page.contains("Secret Sub"), "{path}: {page}");
    }
    // A subproject's crumbs name its parent.
    assert_page_contains(
        &test_db,
        "/project/profile/5/",
        &[
            r#"<a href="/project/profile/1/" class="phui-crumb-view"><span class="phui-crumb-name"> Alpha &lt;i&gt;</span> </a>"#,
            r#"<span class="phui-crumb-name"> Gamma</span>"#,
        ],
    )
    .await;
    // A milestone shows as "Parent (Milestone)", with the parent's members.
    assert_page_contains(
        &test_db,
        "/project/profile/6/",
        &[
            "<title>Alpha &lt;i&gt; (Sprint 1)</title>",
            r#"<span class="phui-header-header">Alpha &lt;i&gt; (Sprint 1)<span"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/project/members/6/",
        &["Members of the parent project are members of this project."],
    )
    .await;
    // The subprojects page lists both; a milestone's says it has neither.
    assert_page_contains(
        &test_db,
        "/project/subprojects/1/",
        &[
            "Create Next Milestone",
            "This project has subprojects.",
            r#"<a href="/project/view/5/" class="phui-oi-link" title="Gamma">Gamma</a>"#,
        ],
    )
    .await;
    assert_page_contains(
        &test_db,
        "/project/subprojects/6/",
        &["Milestone projects do not support subprojects or milestones."],
    )
    .await;
    assert_page_contains(&test_db, "/project/manage/5/", &["Project History"]).await;
    assert_page_contains(
        &test_db,
        "/project/5/item/configure/global/",
        &["Alpha &lt;i&gt;"],
    )
    .await;
    // Alice is a member of a subproject: her policy controls list it, not
    // the subproject whose parent doesn't exist (the policy query drops it).
    assert_page_contains(&test_db, "/project/edit/1/", &["PHID-PROJ-gamma"]).await;
    let page = text(get(&test_db, "/project/edit/1/", Some(ALICE)).await).await;
    assert!(!page.contains("PHID-PROJ-orphan"), "{page}");
    // A milestone's edit form has no icon, color nor policies.
    let response = get(&test_db, "/project/edit/6/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(page.contains("Edit Project: Sprint 1"), "{page}");
    assert!(!page.contains("Choose Icon..."), "{page}");
    assert!(!page.contains("policy.view"), "{page}");
    // The creation form of a subproject's subproject.
    assert_page_contains(
        &test_db,
        "/project/edit/?parent=5",
        &[r#"<a href="/project/subprojects/5/" class="phui-crumb-view"><span class="phui-crumb-name"> Subprojects</span> </a>"#],
    )
    .await;
    // The advanced search of a builtin query.
    assert_page_contains(
        &test_db,
        "/project/query/advanced/?query=active",
        &["Advanced Search"],
    )
    .await;
    // The no-create dialog is PHP's for users.
    let response = get(&test_db, "/project/edit/nocreate/", Some(ALICE)).await;
    assert_eq!(fallback_reason(&response), "the no-create dialog");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn project_hierarchies_raise_the_policy_exceptions_php_raises() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_project_hierarchy(&test_db).await;
    // A subproject whose parent alice can't see: the exception of the
    // parent's policy, not PHP's.
    let response = get(&test_db, "/project/profile/8/", Some(ALICE)).await;
    assert!(response.headers().get(FALLBACK_HEADER).is_none());
    let page = text(response).await;
    assert!(page.contains("Restricted Project"), "{page}");
    assert!(
        page.contains("By default, no one can take this action."),
        "{page}"
    );
    assert!(
        !page.contains("Logged in users can take this action."),
        "{page}"
    );
    // A milestone whose parent alice passes but whose grandparent she
    // doesn't: PHP names the parent's view policy (the extended object's).
    let response = get(&test_db, "/project/profile/21/", Some(ALICE)).await;
    assert!(response.headers().get(FALLBACK_HEADER).is_none());
    let page = text(response).await;
    assert!(
        page.contains("Logged in users can take this action."),
        "{page}"
    );
    assert!(
        !page.contains("By default, no one can take this action."),
        "{page}"
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn project_hierarchies_title_milestones_and_list_five_projects() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_project_hierarchy(&test_db).await;
    // A milestone's "Manage" page is titled with its display name.
    assert_page_contains(
        &test_db,
        "/project/manage/6/",
        &["<title>Alpha &lt;i&gt; (Sprint 1) \u{b7} Manage</title>"],
    )
    .await;
    // Of more than five projects, the policy controls list the first five
    // by name, as the column's collation sorts them: not Gamma.
    for (id, name) in [(9, "a1"), (10, "a2"), (11, "a3"), (12, "a4")] {
        test_db
            .execute(&format!(
                "INSERT INTO `{{ns}}_project`.project (id, name, phid, authorPHID, dateCreated, \
                   dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, \
                   mailKey, hasWorkboard, hasMilestones, hasSubprojects, projectPath, \
                   projectDepth, projectPathKey, properties, subtype, primarySlug) VALUES \
                 ({id}, '{name}', 'PHID-PROJ-{name}', 'x', 1, 1, '0', 'users', 'users', \
                   'users', 'project', 'blue', 'k', 0, 0, 0, 'z{id}', 0, 'k0{id}', '{{}}', \
                   'default', '{name}'); \
                 INSERT INTO `{{ns}}_project`.edge (src, type, dst, dateCreated, seq) VALUES \
                 ('PHID-PROJ-{name}', 60, '{ALICE_PHID}', 1, 0)"
            ))
            .await;
    }
    let response = get(&test_db, "/project/edit/1/", Some(ALICE)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = text(response).await;
    assert!(page.contains("PHID-PROJ-a4"), "{page}");
    assert!(page.contains("PHID-PROJ-alpha&quot;:{&quot;name"), "{page}");
    assert!(!page.contains("PHID-PROJ-gamma"), "{page}");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn project_hierarchies_for_visitors_and_archived_parents() {
    let Some(test_db) = setup().await else {
        return;
    };
    insert_project_hierarchy(&test_db).await;
    // A milestone of an archived parent: its "Looks Like" tag is
    // "disabled" (`getDisplayColor()`, the parent's `getColor()`).
    test_db
        .execute("UPDATE `{ns}_project`.project SET status = '100' WHERE id = 1")
        .await;
    let page = text(get(&test_db, "/project/manage/6/", Some(ALICE)).await).await;
    assert!(page.contains("phui-tag-disabled"), "{page}");
    test_db
        .execute(
            "UPDATE `{ns}_project`.project SET status = '0' WHERE id = 1; \
             UPDATE `{ns}_project`.project SET viewPolicy = 'public' WHERE id IN (1, 5)",
        )
        .await;
    insert_login_provider(&test_db).await;
    // Visitors of a public install: public subprojects and the parent's
    // subprojects page.
    let page = ok_text(get_logged_out(&test_db, "/project/profile/5/", None).await).await;
    assert!(
        page.contains(r#"<a href="/project/profile/1/" class="phui-crumb-view"><span class="phui-crumb-name"> Alpha &lt;i&gt;</span> </a>"#),
        "{page}"
    );
    let page = ok_text(get_logged_out(&test_db, "/project/subprojects/1/", None).await).await;
    assert!(page.contains("Gamma"), "{page}");
    assert!(!page.contains("Secret Sub"), "{page}");
    // A users-policy milestone of a public parent is public (its parent's
    // policies); a users-policy subproject of a public parent gets the
    // login page (`PhabricatorPolicyRequestExceptionHandler`).
    let page = ok_text(get_logged_out(&test_db, "/project/profile/6/", None).await).await;
    assert!(page.contains("Alpha &lt;i&gt; (Sprint 1)"), "{page}");
    test_db
        .execute("UPDATE `{ns}_project`.project SET viewPolicy = 'users' WHERE id = 5")
        .await;
    for path in ["/project/profile/5/", "/project/view/5/"] {
        let response = get_logged_out_with(&test_db, path, None, true).await;
        let reason = response.headers().get(FALLBACK_HEADER).cloned();
        assert_eq!(response.status(), StatusCode::OK, "{path}: {reason:?}");
        let page = text(response).await;
        assert!(page.contains("<title>Login</title>"), "{path}: {page}");
    }
    // On a private install, visitors' pages are PHP's (its login page).
    for path in ["/project/profile/5/", "/project/subprojects/1/"] {
        let response = get_logged_out_configured(
            &test_db,
            path,
            (None, true),
            &[("policy.allow-public", serde_json::json!(false))],
        )
        .await;
        assert_eq!(fallback_reason(&response), "logged out", "{path}");
    }
    test_db.drop_databases().await;
}

/// The BMO login provider and the CSRF key the login page needs.
async fn insert_login_provider(test_db: &TestDatabase) {
    test_db
        .execute(
            "INSERT INTO `{ns}_auth`.auth_hmackey (keyName, keyValue, dateCreated, \
               dateModified) VALUES ('csrf.alternate', '7c4480', 1, 1); \
             INSERT INTO `{ns}_auth`.auth_providerconfig (phid, providerClass, providerType, \
               providerDomain, isEnabled, shouldAllowLogin, shouldAllowRegistration, \
               shouldAllowLink, shouldAllowUnlink, shouldTrustEmails, properties, dateCreated, \
               dateModified, shouldAutoLogin) VALUES \
             ('PHID-AUTH-bmo', 'PhabricatorBMOAuthProvider', 'bmo', 'bugzilla.mozilla.org', \
               1, 1, 1, 1, 1, 0, '{\"oauth:app:id\":\"client\",\"oauth:app:secret\":\"s3cret\"}', \
               1, 1, 0)",
        )
        .await;
}
