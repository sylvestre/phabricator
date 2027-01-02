//! Hovercards (`/search/hovercard/`) and PHP's text previews
//! (`/transactions/remarkuppreview/`, `/differential/preview/`) against a test database holding the
//! development stack's users and revisions, compared byte for byte with
//! PHP's answers on that stack (`tests/data/hovercard-*.txt`, fetched as
//! alice with `__ajax__=1` and the `cards` of each check). They name
//! Celerity hashes of `resources/celerity/map.php`: fetch them again when
//! the resources they list change.

use std::sync::Arc;

use axum::body::{self, Body};
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use phab_core::{Config, hash};
use phab_db::Database;
use phab_db::testing::TestDatabase;
use phab_web::{FALLBACK_HEADER, WebState};
use serde_json::{Map, Value, json};
use tower::ServiceExt;

/// Five days after alice and bob were created.
const NOW: i64 = 1_795_000_000;
const DIGEST_KEY_HEX: &str = "00112233445566778899aabbccddeeff";
const ALICE: &str = "phsid=alice-token";
const BASE: &str = "http://phab-rust-1.tail153c3.ts.net/";

const ALICE_PHID: &str = "PHID-USER-smtgbo5evsea6efnaz7m";
const BOB_PHID: &str = "PHID-USER-gjsswwcaxvzc2p3qhkkk";
const ADMIN_PHID: &str = "PHID-USER-p2ejxxxls4jnndhjs4qb";
const D1_PHID: &str = "PHID-DREV-edjtusnk22iepdwjfktk";
const D2_PHID: &str = "PHID-DREV-pw4eh5zhfr66pkgngvgf";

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

/// The stack's configuration of these URIs, with Calendar, a prototype.
fn config() -> Config {
    let mut config = Config::default();
    let mut values = Map::new();
    values.insert("phabricator.base-uri".to_owned(), json!(BASE));
    values.insert("security.alternate-file-domain".to_owned(), json!(BASE));
    values.insert("phabricator.show-prototypes".to_owned(), json!(true));
    values.insert("phabricator.timezone".to_owned(), json!("UTC"));
    config.push_layer("test", values);
    config
}

/// The stack's alice, bob and admin, with their cached profile images,
/// and D1 and D2 by alice.
async fn setup() -> Option<TestDatabase> {
    let test_db = TestDatabase::create(&[
        "user",
        "auth",
        "project",
        "policy",
        "spaces",
        "file",
        "calendar",
        "differential",
        "repository",
        "cache",
    ])
    .await?;
    let image = |file: &str| format!("WjGBis3NO3aU,{BASE}file/data/{file}");
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (id, phid, userName, realName, dateCreated, \
               dateModified, conduitCertificate, isSystemAgent, isDisabled, isAdmin, \
               isEmailVerified, isApproved, accountSecret, isEnrolledInMultiFactor, \
               isMailingList, availabilityCache, availabilityCacheTTL) VALUES \
             (1, '{ADMIN_PHID}', 'admin', 'Administrator', 1512572643, 1, 'c', 0, 0, 1, 1, 1, \
               's', 0, 0, '{{\"until\":null}}', 1796045362), \
             (4, '{ALICE_PHID}', 'alice', 'Alice Liddell', 1794601609, 1, 'c', 0, 0, 0, 1, 1, \
               's', 0, 0, '{{\"until\":null}}', 1796045362), \
             (5, '{BOB_PHID}', 'bob', 'Bob Builder', 1794601609, 1, 'c', 0, 0, 0, 1, 1, 's', 0, \
               0, '{{\"until\":null}}', 1796045362); \
             INSERT INTO `{{ns}}_user`.user_cache (userPHID, cacheIndex, cacheKey, cacheData, \
               cacheType) VALUES \
             ('{ADMIN_PHID}', 'y_FPXujT93U3', 'user.profile.image.uri.v1', '{admin_image}', \
               'user.profile'), \
             ('{ALICE_PHID}', 'y_FPXujT93U3', 'user.profile.image.uri.v1', '{alice_image}', \
               'user.profile'), \
             ('{BOB_PHID}', 'y_FPXujT93U3', 'user.profile.image.uri.v1', '{bob_image}', \
               'user.profile'); \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, dateModified) \
             VALUES ('session.digest', '{DIGEST_KEY_HEX}', 1, 1), ('csrf', '6b3379', 1, 1); \
             INSERT INTO `{{ns}}_user`.phabricator_session \
               (userPHID, type, sessionKey, sessionStart, sessionExpires, phid, isPartial) VALUES \
             ('{ALICE_PHID}', 'web', '{alice}', 1, {expires}, 'PHID-SSSN-1', 0); \
             INSERT INTO `{{ns}}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
               hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
               projectPathKey, properties, subtype, primarySlug) VALUES \
             (6, 'Build Reviewers', 'PHID-PROJ-fw4ppopw3mj73juscyek', 'x', 1, 1, '0', 'users', \
               'users', 'users', 'fa-x', 'blue', 'k', 0, 0, 0, 'a', 0, 'k006', '{{}}', \
               'default', 'build_reviewers'); \
             INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES \
             (1, 'Bug 1890001 - Throw InvalidCharacterError for empty attribute names', \
               '{D1_PHID}', 'needs-review', '{d1_summary}', '', '{ALICE_PHID}', 1, 1, '{{}}', \
               'k', 'users', 'users', NULL, '{{}}', 'PHID-DIFF-1'), \
             (2, 'Bug 1890002 - Add the attribute tests to the mochitest manifests', \
               '{D2_PHID}', 'accepted', 'Registers the new directory so the tests run in CI.', \
               '', '{ALICE_PHID}', 1, 1, '{{}}', 'k', 'users', 'users', NULL, '{{}}', \
               'PHID-DIFF-2'), \
             (3, 'Hidden', 'PHID-DREV-hidden', 'needs-review', '', '', '{ADMIN_PHID}', 1, 1, \
               '{{}}', 'k', '{ADMIN_PHID}', '{ADMIN_PHID}', NULL, '{{}}', 'PHID-DIFF-3'); \
             INSERT INTO `{{ns}}_differential`.differential_reviewer (id, revisionPHID, \
               reviewerPHID, reviewerStatus, dateCreated, dateModified, options) VALUES \
             (2, '{D1_PHID}', 'PHID-PROJ-fw4ppopw3mj73juscyek', 'blocking', 1, 1, '{{}}'), \
             (1, '{D1_PHID}', '{BOB_PHID}', 'added', 1, 1, '{{}}'), \
             (3, '{D2_PHID}', '{ADMIN_PHID}', 'accepted', 1, 1, '{{}}')",
            admin_image = image(
                "xbx377tuiypkmtywnp4j/PHID-FILE-fm5c34wxzbuct5hw454h/\
                 alphanumeric_aleo-white_A.png-_335862-0%2C0%2C0%2C0.3.png"
            ),
            alice_image = image(
                "oqh77sfa5uia5klbjlz2/PHID-FILE-jsi3frqefk6lf4a73g3e/\
                 5880b0-alphanumeric_lato-dark_A.png-255%2C255%2C255%2C0.7.png"
            ),
            bob_image = image(
                "5pxouthmvdeuxpcmmuq7/PHID-FILE-6lbptsfcukcxedbavcfl/\
                 ac7e8b-alphanumeric_lato-white_B.png-0%2C0%2C0%2C0.png"
            ),
            d1_summary = "The spec says `setAttribute(\"\", x)` throws an \
                          `InvalidCharacterError`.\n\n  - Matches the WHATWG DOM spec.\n  \
                          - See bug 1890001 comment 3.\n\nDepends on nothing; @bob knows \
                          this code."
                .replace('"', "\\\""),
            alice = session_key("alice-token"),
            expires = NOW + 29 * 86_400,
        ))
        .await;
    Some(test_db)
}

async fn send(test_db: &TestDatabase, fields: &[(&str, &str)]) -> Response {
    send_to(test_db, "/search/hovercard/", fields).await
}

async fn send_to(test_db: &TestDatabase, path: &str, fields: &[(&str, &str)]) -> Response {
    send_configured(test_db, path, fields, Map::new()).await
}

/// [`send_to()`] with `extra` configuration on top of the stack's.
async fn send_configured(
    test_db: &TestDatabase,
    path: &str,
    fields: &[(&str, &str)],
    extra: Map<String, Value>,
) -> Response {
    let mut config = config();
    config.push_layer("extra", extra);
    let state = Arc::new(State {
        database: test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        config,
    });
    let request = Request::post(path)
        .header(header::COOKIE, ALICE)
        .header(header::HOST, "phabricator.test")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(
            form_urlencoded::Serializer::new(String::new())
                .extend_pairs(fields)
                .finish(),
        ))
        .unwrap();
    phab_web::router::<State>()
        .layer(axum::middleware::map_request(modern_style))
        .with_state(state)
        .oneshot(request)
        .await
        .unwrap()
}

async fn text(response: Response) -> String {
    assert_eq!(response.status(), StatusCode::OK, "{response:?}");
    let body = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(body.to_vec()).unwrap()
}

fn php(name: &str) -> String {
    let path = format!("{}/tests/data/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(path).unwrap().trim_end().to_owned()
}

fn fallback_reason(response: &Response) -> &str {
    assert_eq!(
        response.status(),
        StatusCode::MISDIRECTED_REQUEST,
        "{response:?}"
    );
    response.headers()[FALLBACK_HEADER].to_str().unwrap()
}

#[tokio::test]
async fn hovercards_are_php_answers() {
    let Some(test_db) = setup().await else {
        return;
    };
    let cards =
        format!(r#"{{"0":{{"objectPHID":"{BOB_PHID}"}},"1":{{"objectPHID":"{D1_PHID}"}}}}"#);
    let answer = text(send(&test_db, &[("__ajax__", "1"), ("cards", &cards)]).await).await;
    assert_eq!(answer, php("hovercard-bob-d1.txt"));
    let cards = format!(r#"{{"0":{{"objectPHID":"{D2_PHID}"}}}}"#);
    let fields = [("__ajax__", "1"), ("__metablock__", "3"), ("cards", &cards)];
    let answer = text(send(&test_db, &fields).await).await;
    assert_eq!(answer, php("hovercard-d2.txt"));
    let cards = format!(r#"{{"x":{{"objectPHID":"{ADMIN_PHID}"}}}}"#);
    let answer = text(send(&test_db, &[("__ajax__", "1"), ("cards", &cards)]).await).await;
    assert_eq!(answer, php("hovercard-admin.txt"));
    // No cards.
    let answer = text(send(&test_db, &[("__ajax__", "1")]).await).await;
    assert_eq!(answer, r#"for (;;);{"error":null,"payload":{"cards":[]}}"#);

    for (fields, reason) in [
        (vec![("cards", "{}")], "hovercard pages"),
        (
            vec![("__ajax__", "1"), ("names", "D1")],
            "hovercards of object names",
        ),
        (
            vec![
                ("__ajax__", "1"),
                // Repository identities are Rust's since `wip/search-tail-7`.
                ("cards", r#"[{"objectPHID":"PHID-PSTE-x"}]"#),
            ],
            "hovercards of other objects",
        ),
        // A project card: PHP would create the file of its builtin image
        // first.
        (
            vec![
                ("__ajax__", "1"),
                (
                    "cards",
                    r#"[{"objectPHID":"PHID-PROJ-fw4ppopw3mj73juscyek"}]"#,
                ),
            ],
            "a builtin image PHP would create",
        ),
        (
            vec![
                ("__ajax__", "1"),
                (
                    "cards",
                    r#"[{"objectPHID":"PHID-USER-p2ejxxxls4jnndhjs4qb","contextPHID":"PHID-CMIT-x"}]"#,
                ),
            ],
            "hovercards with a context object",
        ),
    ] {
        let response = send(&test_db, &fields).await;
        assert_eq!(fallback_reason(&response), reason, "{fields:?}");
    }

    // Users who are away, and those PHP marks, go to PHP.
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_user`.user SET availabilityCache = '{{\"until\":{NOW}}}' \
             WHERE phid = '{BOB_PHID}'"
        ))
        .await;
    let cards = format!(r#"[{{"objectPHID":"{D1_PHID}"}}]"#);
    let response = send(&test_db, &[("__ajax__", "1"), ("cards", &cards)]).await;
    assert_eq!(fallback_reason(&response), "users who are away");
    let cards = format!(r#"[{{"objectPHID":"{BOB_PHID}"}}]"#);
    let response = send(&test_db, &[("__ajax__", "1"), ("cards", &cards)]).await;
    assert_eq!(fallback_reason(&response), "users who are away");
    // Another language.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user_preferences (phid, userPHID, preferences, \
               dateCreated, dateModified) VALUES ('PHID-PSET-1', '{ALICE_PHID}', \
               '{{\"translation\":\"fr_FR\"}}', 1, 1)"
        ))
        .await;
    let response = send(&test_db, &[("__ajax__", "1")]).await;
    assert_eq!(fallback_reason(&response), "viewers with another language");
}

/// A reviewer project the viewer can't see: its policy-filtered handle
/// ("Restricted Project", a span with the lock icon, as PHP's
/// `renderHovercardLink()` of a handle without URI), not a fallback; a
/// project which doesn't exist stays PHP's.
#[tokio::test]
async fn revision_cards_name_restricted_reviewer_projects() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "UPDATE `{ns}_project`.project SET viewPolicy = 'no-one' \
             WHERE phid = 'PHID-PROJ-fw4ppopw3mj73juscyek'",
        )
        .await;
    let cards = format!(r#"[{{"objectPHID":"{D1_PHID}"}}]"#);
    let answer = text(send(&test_db, &[("__ajax__", "1"), ("cards", &cards)]).await).await;
    assert!(
        answer.contains(concat!(
            r#"\u003ca href=\"\/p\/bob\/\" class=\"phui-handle phui-link-person\" "#,
            r#"data-sigil=\"hovercard\" data-meta=\"0_0\"\u003ebob\u003c\/a\u003e, "#,
            r#"\u003cspan class=\"phui-handle\" data-sigil=\"hovercard\" data-meta=\"0_1\"\u003e"#,
            r#"\u003cspan class=\"visual-only phui-icon-view phui-font-fa fa-lock lightgreytext\" "#,
            r#"data-meta=\"0_2\" aria-hidden=\"true\"\u003e\u003c\/span\u003eRestricted Project"#,
            r#"\u003c\/span\u003e"#,
        )),
        "{answer}"
    );
    assert!(!answer.contains("Build Reviewers"), "{answer}");
    assert!(!answer.contains("build_reviewers"), "{answer}");
    // A viewer who can't use Projects: PHP's handle query loads nothing,
    // "Unknown Object" whether the project exists or not: PHP's card.
    let mut projects_hidden = Map::new();
    projects_hidden.insert(
        "phabricator.application-settings".to_owned(),
        json!({"PHID-APPS-PhabricatorProjectApplication": {"policy": {"view": "no-one"}}}),
    );
    let response = send_configured(
        &test_db,
        "/search/hovercard/",
        &[("__ajax__", "1"), ("cards", &cards)],
        projects_hidden,
    )
    .await;
    assert_eq!(
        fallback_reason(&response),
        "handles of applications the viewer can't use"
    );
    assert!(
        answer.contains(r#"{"hovercardSpec":{"objectPHID":"PHID-PROJ-fw4ppopw3mj73juscyek"}}"#),
        "{answer}"
    );
    test_db
        .execute(
            "DELETE FROM `{ns}_project`.project \
             WHERE phid = 'PHID-PROJ-fw4ppopw3mj73juscyek'",
        )
        .await;
    let response = send(&test_db, &[("__ajax__", "1"), ("cards", &cards)]).await;
    assert_eq!(
        fallback_reason(&response),
        "authors and reviewers which aren't users or projects"
    );
}

/// Cards PHP draws from handles alone, and users marked as not seeing the
/// object of the card's context.
#[tokio::test]
async fn plain_and_exiled_cards_are_php_answers() {
    let Some(test_db) = setup().await else {
        return;
    };
    // The plain cards of handles: hidden and unknown objects, and objects
    // no extension draws.
    for (phid, name, full_name) in [
        (
            "PHID-DREV-hidden",
            "Restricted Differential Revision",
            "Restricted Differential Revision",
        ),
        (
            "PHID-CMIT-x",
            "Unknown Object (Diffusion Commit)",
            "Unknown Object (Diffusion Commit)",
        ),
        ("PHID-APPS-PhabricatorHeraldApplication", "Herald", "Herald"),
    ] {
        let cards = format!(r#"[{{"objectPHID":"{phid}"}}]"#);
        let answer = text(send(&test_db, &[("__ajax__", "1"), ("cards", &cards)]).await).await;
        assert!(
            answer.contains(&format!(
                r#"\u003cspan class=\"phui-header-header\"\u003e{name}\u003c\/span\u003e"#
            )),
            "{answer}"
        );
        assert!(
            answer.contains(&format!(
                r#"\u003cdiv class=\"phui-hovercard-body-header\"\u003e{full_name}\u003c\/div\u003e"#
            )),
            "{answer}"
        );
    }

    // A user in the context of a revision the viewer sees and they don't
    // (a mention), or of its diff (a reviewer): "This user can not see
    // this object."; in the context of a revision the viewer can't see,
    // nothing.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES \
             (4, 'Alice only', 'PHID-DREV-alice', 'needs-review', '', '', '{ALICE_PHID}', 1, 1, \
               '{{}}', 'k', '{ALICE_PHID}', '{ALICE_PHID}', NULL, '{{}}', 'PHID-DIFF-4'); \
             INSERT INTO `{{ns}}_differential`.differential_diff (id, phid, revisionID, \
               authorPHID, sourceControlBaseRevision, sourcePath, sourceControlPath, \
               lintStatus, unitStatus, lineCount, branch, bookmark, creationMethod, \
               description, dateCreated, dateModified, viewPolicy, repositoryUUID) VALUES \
             (4, 'PHID-DIFF-4', 4, '{ALICE_PHID}', NULL, NULL, NULL, 0, 0, 0, NULL, NULL, \
               'web', NULL, 1, 1, 'users', NULL)"
        ))
        .await;
    let exiled = "This user can not see this object.";
    for (context, is_exiled) in [
        ("PHID-DREV-alice", true),
        ("PHID-DIFF-4", true),
        ("PHID-DREV-hidden", false),
        (D1_PHID, false),
    ] {
        let cards = format!(r#"{{"x":{{"objectPHID":"{BOB_PHID}","contextPHID":"{context}"}}}}"#);
        let answer = text(send(&test_db, &[("__ajax__", "1"), ("cards", &cards)]).await).await;
        assert_eq!(answer.contains(exiled), is_exiled, "{context}: {answer}");
        assert!(answer.contains("@bob"), "{answer}");
    }
}

/// `wip/search-tail-7`: the cards of repository identities, which no
/// extension draws: PHP's plain card of their handle, the raw name with
/// the default avatar before it. Identities which don't exist and names
/// stored in another encoding are PHP's.
#[tokio::test]
async fn identity_cards_are_php_answers() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_repository`.repository_identity (id, phid, dateCreated, \
               dateModified, identityNameHash, identityNameRaw, identityNameEncoding, \
               authorPHID) VALUES \
             (4, 'PHID-RIDT-someone', 1, 1, 'hash00000004', \
               'Someone Else <someone@nowhere.test>', 'utf8', 'PHID-RIDT-someone'), \
             (5, 'PHID-RIDT-latin', 1, 1, 'hash00000005', X'52656EE9', 'ISO-8859-1', \
               'PHID-RIDT-latin')",
        )
        .await;
    let cards = r#"{"PHID-RIDT-someone/":{"objectPHID":"PHID-RIDT-someone"}}"#;
    let answer = text(send(&test_db, &[("__ajax__", "1"), ("cards", cards)]).await).await;
    let card: Value = serde_json::from_str(answer.strip_prefix("for (;;);").unwrap()).unwrap();
    let html = card["payload"]["cards"]["PHID-RIDT-someone/"]
        .as_str()
        .unwrap();
    assert!(
        html.starts_with(concat!(
            r#"<div class="phui-hovercard-wrapper "><div class="phui-hovercard-container grouped">"#,
            r#"<div class="phui-hovercard-head"><div class="phui-header-shell "><h1 class="phui-header-view">"#,
            r#"<div class="phui-header-row"><div class="phui-header-col2"><span class="phui-header-header">"#,
            r#"Someone Else &lt;someone@nowhere.test&gt;</span></div><div class="phui-header-col3"></div>"#,
            r#"</div></h1></div></div><div class="phui-hovercard-body grouped"><div class="phui-hovercard-body-image">"#,
            r#"<div class="profile-header-picture-frame" style="background-image: url("#,
        )),
        "{html}"
    );
    assert!(
        html.ends_with(concat!(
            r#"/rsrc/image/avatar.png);"></div></div><div class="phui-hovercard-body-details">"#,
            r#"<div class="phui-hovercard-body-header">Someone Else &lt;someone@nowhere.test&gt;</div>"#,
            r#"</div></div></div></div>"#,
        )),
        "{html}"
    );
    // A viewer who can't use Diffusion: PHP's handle query loads nothing.
    let mut diffusion_hidden = Map::new();
    diffusion_hidden.insert(
        "phabricator.application-settings".to_owned(),
        json!({"PHID-APPS-PhabricatorDiffusionApplication": {"policy": {"view": "no-one"}}}),
    );
    let response = send_configured(
        &test_db,
        "/search/hovercard/",
        &[("__ajax__", "1"), ("cards", cards)],
        diffusion_hidden,
    )
    .await;
    assert_eq!(
        fallback_reason(&response),
        "plain hovercards of applications the viewer can't use"
    );
    for (phid, reason) in [
        ("PHID-RIDT-latin", "identity names in another encoding"),
        (
            "PHID-RIDT-nobody",
            "hovercards of identities which don't exist",
        ),
    ] {
        let cards = format!(r#"[{{"objectPHID":"{phid}"}}]"#);
        let response = send(&test_db, &[("__ajax__", "1"), ("cards", &cards)]).await;
        assert_eq!(fallback_reason(&response), reason, "{phid}");
    }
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

/// PHP's text previews, as alice: a `PHUIRemarkupView` PHP hadn't cached
/// with a mention and a revision, and one-offs without the cache, with
/// block views and empty.
#[tokio::test]
async fn previews_are_php_answers() {
    let Some(test_db) = setup().await else {
        return;
    };
    let text_of = |text: &'static str, block: &'static str| {
        vec![
            ("__ajax__", "true"),
            ("__metablock__", block),
            ("text", text),
        ]
    };
    let answer = send_to(
        &test_db,
        "/transactions/remarkuppreview/",
        &text_of("Thanks **@alice**, see D1.\n\n- one\n- two", "1"),
    )
    .await;
    assert_eq!(text(answer).await, php("preview-remarkup.txt"));
    let nav = "Open {nav icon=wrench, name=Settings > Tokens} {icon camera}.";
    let answer = send_to(&test_db, "/differential/preview/", &text_of(nav, "2")).await;
    assert_eq!(text(answer).await, php("preview-markup-nav.txt"));
    let answer = send_to(&test_db, "/differential/preview/", &text_of("", "1")).await;
    assert_eq!(text(answer).await, php("preview-markup-empty.txt"));

    for (path, fields, reason) in [
        (
            "/transactions/remarkuppreview/",
            vec![("__ajax__", "true")],
            "previews without text",
        ),
        (
            "/differential/preview/",
            vec![("__ajax__", "true"), ("text", "See buildable B1.")],
            "remarkup Rust can't render like PHP",
        ),
        (
            "/transactions/remarkuppreview/",
            vec![("text", "x"), ("__metablock__", "x")],
            "unusual metadata blocks",
        ),
    ] {
        let response = send_to(&test_db, path, &fields).await;
        assert_eq!(fallback_reason(&response), reason, "{path} {fields:?}");
    }
}

/// Logged out, the previews are PHP's.
#[tokio::test]
async fn previews_of_logged_out_viewers_are_php_answers() {
    let config = config();
    let Some(test_db) = setup().await else {
        return;
    };
    let state = Arc::new(State {
        database: test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        config,
    });
    for path in ["/transactions/remarkuppreview/", "/differential/preview/"] {
        let request = Request::post(path)
            .header(header::HOST, "phabricator.test")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("text=x"))
            .unwrap();
        let response = phab_web::router::<State>()
            .with_state(Arc::clone(&state))
            .oneshot(request)
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST, "{path}");
    }
}

/// Commit cards (`DiffusionHovercardEngineExtension`): drawn for commits
/// of repositories the viewer sees, the plain "Restricted" card for the
/// others, and PHP's for commits without data or of unknown audit states.
#[tokio::test]
async fn commit_cards_follow_their_repository() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_repository`.repository (id, phid, name, callsign, \
               repositorySlug, versionControlSystem, details, dateCreated, dateModified, \
               viewPolicy, editPolicy, pushPolicy) VALUES \
             (1, 'PHID-REPO-pub', 'Parity', 'PAR', NULL, 'git', \
               '{{\"tracking-enabled\":\"active\"}}', 1, 1, 'users', 'admin', 'admin'), \
             (2, 'PHID-REPO-sec', 'Partners', 'SEC', NULL, 'git', \
               '{{\"tracking-enabled\":\"active\"}}', 1, 1, 'admin', 'admin', 'admin'); \
             INSERT INTO `{{ns}}_repository`.repository_commit (id, repositoryID, phid, \
               commitIdentifier, epoch, auditStatus, summary, importStatus, authorPHID) VALUES \
             (1, 1, 'PHID-CMIT-pub', 'a1b2c3d4e5f60718293a4b5c6d7e8f9012345678', 1794600000, \
               'audited', 'Fix <b>it</b>', 1035, '{ALICE_PHID}'), \
             (2, 2, 'PHID-CMIT-sec', 'b1b2c3d4e5f60718293a4b5c6d7e8f9012345678', 1794600000, \
               'none', 'Secret', 1035, NULL), \
             (3, 1, 'PHID-CMIT-odd', 'c1b2c3d4e5f60718293a4b5c6d7e8f9012345678', 1794600000, \
               'strange', 'Odd', 1035, NULL), \
             (4, 1, 'PHID-CMIT-bare', 'd1b2c3d4e5f60718293a4b5c6d7e8f9012345678', 1794600000, \
               'none', 'Bare', 1035, NULL); \
             INSERT INTO `{{ns}}_repository`.repository_commitdata (commitID, authorName, \
               commitMessage, commitDetails) VALUES \
             (1, 'alice', 'Fix <b>it</b>\n\nDetails.', '{{}}'), \
             (2, 'x', 'Secret', '{{}}'), (3, 'x', 'Odd', '{{}}')"
        ))
        .await;
    let cards = r#"[{"objectPHID":"PHID-CMIT-pub"},{"objectPHID":"PHID-CMIT-sec"}]"#;
    let answer = text(send(&test_db, &[("__ajax__", "1"), ("cards", cards)]).await).await;
    for expected in [
        r"Fix &lt;b&gt;it&lt;\/b&gt;\u003cbr \/\u003e\n\u003cbr \/\u003e\nDetails.",
        r"\u003cstrong\u003eRepository\u003c\/strong\u003e",
        r"\u003cstrong\u003eCommit Date\u003c\/strong\u003e",
        r"\u003cstrong\u003eAudit Status\u003c\/strong\u003e: \u003cspan\u003eAudited",
        r"Restricted Diffusion Commit",
    ] {
        assert!(answer.contains(expected), "{expected} in {answer}");
    }
    assert!(!answer.contains("Secret"), "{answer}");
    for (phid, reason) in [
        ("PHID-CMIT-odd", "commits of an unknown audit status"),
        ("PHID-CMIT-bare", "commits without data"),
    ] {
        let cards = format!(r#"[{{"objectPHID":"{phid}"}}]"#);
        let response = send(&test_db, &[("__ajax__", "1"), ("cards", &cards)]).await;
        assert_eq!(fallback_reason(&response), reason);
    }
}
