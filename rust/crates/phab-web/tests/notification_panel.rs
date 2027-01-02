//! The notification menu of PHP's pages (`/notification/panel/`) and "Mark
//! All Read" (`/notification/clear/`) against a test database.

// Each test fills its database, then checks several requests.
#![allow(clippy::too_many_lines)]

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
use serde_json::{Map, Value, json};
use tower::ServiceExt;

const NOW: i64 = 1_700_000_000;
const EPOCH: u64 = 1_700_000_000;
const DIGEST_KEY_HEX: &str = "00112233445566778899aabbccddeeff";
const ACCOUNT_SECRET: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const ALICE: &str = "phsid=alice-token; phab_ui=rust";
const STORY: &str = "PhabricatorApplicationTransactionFeedStory";
/// `PhabricatorHash::digestForIndex('user.notification.count.v1')`.
const COUNT_INDEX: &str = "user.notification.count.v1";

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

fn config() -> Config {
    let mut config = Config::default();
    let mut values = Map::new();
    values.insert(
        "phabricator.base-uri".to_owned(),
        json!("http://phabricator.test/"),
    );
    values.insert("phabricator.timezone".to_owned(), json!("UTC"));
    config.push_layer("test", values);
    config
}

fn session_key(token: &str) -> String {
    hash::hmac_sha256(token.as_bytes(), &hex::decode(DIGEST_KEY_HEX).unwrap()).unwrap()
}

fn chronological_key(id: u64) -> u64 {
    (EPOCH << 32) + id
}

/// A story `id` by bob about `object`, made of one transaction.
async fn add_story(test_db: &TestDatabase, id: u64, object: &str, kind: &str, comment: bool) {
    let transaction = format!("PHID-XACT-DREV-{id}");
    let data = json!({
        "objectPHID": object,
        "transactionPHIDs": [&transaction],
    })
    .to_string();
    let key = chronological_key(id);
    let comment_phid = if comment {
        format!("'PHID-XCMT-{id}'")
    } else {
        "NULL".to_owned()
    };
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_differential`.differential_transaction (phid, authorPHID, \
               objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion, transactionType, \
               oldValue, newValue, contentSource, metadata, dateCreated, dateModified) VALUES \
             ('{transaction}', 'PHID-USER-bob', '{object}', 'public', 'PHID-USER-bob', \
               {comment_phid}, 0, '{kind}', 'null', 'true', '{{}}', '{{}}', 1, 1); \
             INSERT INTO `{{ns}}_feed`.feed_storydata (id, phid, chronologicalKey, storyType, \
               storyData, authorPHID, dateCreated, dateModified) VALUES \
             ({id}, 'PHID-STRY-{id}', {key}, '{STORY}', '{data}', 'PHID-USER-bob', 1, 1)"
        ))
        .await;
}

/// alice, notified of bob's inline comments on D1 (read) and his
/// accepting D1 (unread); D2 is hidden from her.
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
        "calendar",
    ])
    .await?;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (phid, userName, realName, dateCreated, dateModified, \
               conduitCertificate, isSystemAgent, isDisabled, isAdmin, isEmailVerified, isApproved, \
               accountSecret, isEnrolledInMultiFactor, isMailingList, availabilityCache, \
               availabilityCacheTTL) VALUES \
             ('PHID-USER-alice', 'alice', 'Alice', 1, 1, 'c', 0, 0, 0, 1, 1, '{ACCOUNT_SECRET}', \
               0, 0, '{{\"until\":null}}', {ttl}), \
             ('PHID-USER-bob', 'bob', 'Bob', 1, 1, 'c', 0, 0, 0, 1, 1, '{ACCOUNT_SECRET}', 0, 0, \
               '{{\"until\":null}}', {ttl}); \
             INSERT INTO `{{ns}}_user`.user_cache (userPHID, cacheIndex, cacheKey, cacheData, \
               cacheType) VALUES ('PHID-USER-alice', '{index}', '{COUNT_INDEX}', '1', \
               'user.notification.count'); \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, dateModified) \
             VALUES ('session.digest', '{DIGEST_KEY_HEX}', 1, 1), ('csrf', '6b3379', 1, 1); \
             INSERT INTO `{{ns}}_user`.phabricator_session \
               (userPHID, type, sessionKey, sessionStart, sessionExpires, phid, isPartial) VALUES \
             ('PHID-USER-alice', 'web', '{session}', 1, {expires}, 'PHID-SSSN-1', 0); \
             INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, properties, activeDiffPHID) VALUES \
             (1, 'Fix <it>', 'PHID-DREV-one', 'accepted', '', '', 'PHID-USER-alice', 1, 1, \
               '{{}}', 'k', 'users', 'users', '{{}}', ''), \
             (2, 'Secret', 'PHID-DREV-two', 'needs-review', '', '', 'PHID-USER-bob', 1, 1, \
               '{{}}', 'k', 'no-one', 'no-one', '{{}}', '')",
            ttl = NOW + 3600,
            index = hash::digest_for_index(COUNT_INDEX.as_bytes()),
            session = session_key("alice-token"),
            expires = NOW + 29 * 86_400,
        ))
        .await;
    add_story(
        &test_db,
        1,
        "PHID-DREV-one",
        "differential.revision.accept",
        false,
    )
    .await;
    add_story(&test_db, 2, "PHID-DREV-one", "differential:inline", false).await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_feed`.feed_storynotification (userPHID, primaryObjectPHID, \
               chronologicalKey, hasViewed) VALUES \
             ('PHID-USER-alice', 'PHID-DREV-one', {one}, 0), \
             ('PHID-USER-alice', 'PHID-DREV-one', {two}, 1)",
            one = chronological_key(1),
            two = chronological_key(2),
        ))
        .await;
    Some(test_db)
}

async fn send(test_db: &TestDatabase, request: Request<Body>) -> Response {
    send_configured(test_db, request, config()).await
}

async fn send_configured(
    test_db: &TestDatabase,
    request: Request<Body>,
    config: Config,
) -> Response {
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

async fn post(test_db: &TestDatabase, path: &str, pairs: &[(&str, &str)]) -> Response {
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish();
    let request = Request::post(path)
        .header(header::COOKIE, ALICE)
        .header(header::HOST, "phabricator.test")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap();
    send(test_db, request).await
}

async fn text(response: Response) -> String {
    let body = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(body.to_vec()).unwrap()
}

async fn csrf_token(test_db: &TestDatabase) -> String {
    let Outcome::Done(key) = csrf::load_key(test_db.database()).await.unwrap() else {
        panic!("no CSRF key");
    };
    let secret = CsrfSecret::for_session(
        &Phid::new("PHID-USER-alice"),
        ACCOUNT_SECRET,
        &session_key("alice-token"),
    );
    csrf::new_token(&secret, &key, NOW).unwrap()
}

async fn panel(test_db: &TestDatabase) -> Response {
    post(
        test_db,
        "/notification/panel/",
        &[("__ajax__", "true"), ("__metablock__", "2")],
    )
    .await
}

fn fallback(response: &Response) -> Option<&str> {
    (response.status() == StatusCode::MISDIRECTED_REQUEST).then(|| {
        response.headers()[FALLBACK_HEADER]
            .to_str()
            .unwrap_or_default()
    })
}

#[tokio::test]
async fn the_panel_renders_like_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    let response = panel(&test_db).await;
    assert_eq!(response.status(), StatusCode::OK, "{response:?}");
    let body = text(response).await;
    let answer: Value = serde_json::from_str(body.strip_prefix("for (;;);").unwrap()).unwrap();
    let icon = |meta: &str| {
        format!(
            "<span class=\"visual-only phui-icon-view phui-font-fa fa-circle \
             phabricator-notification-status\" data-meta=\"{meta}\" aria-hidden=\"true\"></span>"
        )
    };
    let bob = |meta: &str| {
        format!(
            "<a href=\"/p/bob/\" class=\"phui-handle phui-link-person\" data-sigil=\"hovercard\" \
             data-meta=\"{meta}\">bob</a>"
        )
    };
    let d1 = |meta: &str| {
        format!(
            "<a href=\"/D1\" class=\"phui-handle\" data-sigil=\"hovercard\" \
             data-meta=\"{meta}\">D1: Fix &lt;it&gt;</a>"
        )
    };
    let content = format!(
        "<div class=\"phabricator-notification-header\"><a href=\"/notification/\">\
         Notifications</a><a href=\"/notification/clear/?chronoKey={key}\" \
         class=\"phabricator-notification-clear-all\" data-sigil=\"workflow\">Mark All Read</a>\
         </div>\
         <div class=\"phabricator-notification\" data-sigil=\"notification\" data-meta=\"2_3\">\
         {bob0} added inline comments to {d1_1}.<div class=\"phabricator-notification-foot\">\
         {icon2}Tue, Nov 14, 10:13 PM</div></div>\
         <div class=\"phabricator-notification phabricator-notification-unread\" \
         data-sigil=\"notification\" data-meta=\"2_9\">{bob6} accepted {d1_7}.\
         <div class=\"phabricator-notification-foot\">{icon8}Tue, Nov 14, 10:13 PM</div></div>",
        key = chronological_key(2),
        bob0 = bob("2_0"),
        d1_1 = d1("2_1"),
        icon2 = icon("2_2"),
        bob6 = bob("2_6"),
        d1_7 = d1("2_7"),
        icon8 = icon("2_8"),
    );
    assert_eq!(answer["payload"]["content"], json!(&content));
    assert_eq!(answer["payload"]["number"], json!(1));
    let bob_spec = json!({"hovercardSpec": {"objectPHID": "PHID-USER-bob"}});
    let d1_spec = json!({"hovercardSpec": {"objectPHID": "PHID-DREV-one"}});
    assert_eq!(
        answer["javelin_metadata"],
        json!([
            bob_spec,
            d1_spec,
            [],
            {"href": "/D1"},
            bob_spec,
            d1_spec,
            bob_spec,
            d1_spec,
            [],
            {"href": "/D1"},
        ])
    );
    assert_eq!(answer["javelin_behaviors"], json!({"phui-hovercards": []}));
    assert!(
        answer["javelin_resources"]
            .as_array()
            .is_some_and(|list| !list.is_empty())
    );

    // `wip/feed-tail-4`: opened as a page (not an Ajax request), the same
    // answer, numbered from the first metadata block; Quicksand's is PHP's.
    let response = send(
        &test_db,
        Request::get("/notification/panel/")
            .header(header::COOKIE, ALICE)
            .header(header::HOST, "phabricator.test")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK, "{response:?}");
    let body = text(response).await;
    let page: Value = serde_json::from_str(body.strip_prefix("for (;;);").unwrap()).unwrap();
    assert_eq!(
        page["payload"]["content"],
        json!(content.replace("data-meta=\"2_", "data-meta=\"0_"))
    );
    let response = post(
        &test_db,
        "/notification/panel/",
        &[("__ajax__", "true"), ("__quicksand__", "true")],
    )
    .await;
    assert_eq!(
        fallback(&response),
        Some("the notification panel as a page")
    );

    // A comment which may render a mention.
    test_db
        .execute(
            "INSERT INTO `{ns}_differential`.differential_transaction_comment (phid, \
               transactionPHID, authorPHID, viewPolicy, editPolicy, commentVersion, content, \
               contentSource, isDeleted, dateCreated, dateModified, revisionPHID, changesetID, \
               isNewFile, lineNumber, lineLength, fixedState, hasReplies, replyToCommentPHID, \
               attributes) VALUES ('PHID-XCMT-3', 'PHID-XACT-DREV-3', 'PHID-USER-bob', 'public', \
               'PHID-USER-bob', 1, 'Thanks @alice', '{}', 0, 1, 1, NULL, NULL, 0, 0, 0, NULL, 0, \
               NULL, '{}')",
        )
        .await;
    add_story(&test_db, 3, "PHID-DREV-one", "core:comment", true).await;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_feed`.feed_storynotification (userPHID, primaryObjectPHID, \
               chronologicalKey, hasViewed) VALUES ('PHID-USER-alice', 'PHID-DREV-one', {}, 1)",
            chronological_key(3)
        ))
        .await;
    // PHP renders it (not shown) before the titles: the mention's
    // hovercard takes the first metadata ID.
    let body = text(panel(&test_db).await).await;
    let answer: Value =
        serde_json::from_str(body.strip_prefix("for (;;);").expect("an Ajax answer"))
            .expect("JSON");
    assert_eq!(
        answer["javelin_metadata"][0],
        json!({"hovercardSpec": {"objectPHID": "PHID-USER-alice"}}),
        "{body}"
    );
    assert!(body.contains("added a comment to"), "{body}");
    test_db
        .execute(
            "UPDATE `{ns}_differential`.differential_transaction_comment SET content = 'Thanks'",
        )
        .await;
    let body = text(panel(&test_db).await).await;
    assert!(body.contains("added a comment to"), "{body}");

    // An unread notification about D2, which PHP would discard.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_feed`.feed_storynotification (userPHID, primaryObjectPHID, \
               chronologicalKey, hasViewed) VALUES ('PHID-USER-alice', 'PHID-DREV-two', {}, 0)",
            chronological_key(9)
        ))
        .await;
    let response = panel(&test_db).await;
    assert_eq!(
        fallback(&response),
        Some("phantom notifications PHP discards")
    );

    // Without a cached count, the notifications are counted as PHP
    // counts them: the phantom one too.
    test_db.execute("DELETE FROM `{ns}_user`.user_cache").await;
    let response = panel(&test_db).await;
    assert_eq!(
        fallback(&response),
        Some("phantom notifications PHP discards")
    );
    test_db.drop_databases().await;
}

/// `wip/feed-tail-4`: unread notifications about commits and projects,
/// whose handles are complete when the viewer can see them; PHP marks the
/// others read (a write left to it).
#[tokio::test]
async fn unread_commit_and_project_notifications() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
               hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
               projectPathKey, properties, subtype, primarySlug, spacePHID) VALUES \
             (91, 'Open', 'PHID-PROJ-open', 'x', 1, 1, '0', 'users', 'users', 'users', \
               'project', 'blue', 'k', 0, 0, 0, 'c', 0, 'k091', '{}', 'default', 'open', NULL), \
             (92, 'Closed', 'PHID-PROJ-closed', 'x', 1, 1, '0', 'no-one', 'users', 'users', \
               'project', 'blue', 'k', 0, 0, 0, 'd', 0, 'k092', '{}', 'default', 'closed', \
               NULL)",
        )
        .await;
    add_story(
        &test_db,
        7,
        "PHID-DREV-one",
        "differential.revision.accept",
        false,
    )
    .await;
    let notify = |object: &str, id: u64| {
        format!(
            "INSERT INTO `{{ns}}_feed`.feed_storynotification (userPHID, primaryObjectPHID, \
               chronologicalKey, hasViewed) VALUES ('PHID-USER-alice', '{object}', {}, 0); \
             UPDATE `{{ns}}_user`.user_cache SET cacheData = cacheData + 1",
            chronological_key(id)
        )
    };
    test_db.execute(&notify("PHID-PROJ-open", 7)).await;
    let response = panel(&test_db).await;
    assert_eq!(response.status(), StatusCode::OK, "{response:?}");

    // Commits: one in a repository nobody can see (PHP's handle is
    // incomplete: a phantom), then visible; with Diffusion's view policy
    // configured, PHP would purge them all: PHP's.
    test_db
        .execute(
            "INSERT INTO `{ns}_repository`.repository (id, phid, name, callsign, \
               repositorySlug, versionControlSystem, details, dateCreated, dateModified, \
               viewPolicy, editPolicy, pushPolicy, localPath) VALUES \
             (1, 'PHID-REPO-hidden', 'Hidden', NULL, NULL, 'git', '{}', 1, 1, 'no-one', \
               'no-one', 'no-one', '/nowhere/1/'); \
             INSERT INTO `{ns}_repository`.repository_commit (id, repositoryID, phid, \
               commitIdentifier, epoch, auditStatus, summary, importStatus, authorPHID) VALUES \
             (1, 1, 'PHID-CMIT-hidden', '9f1c2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c', 1, \
               'none', 'One', 1035, NULL)",
        )
        .await;
    add_story(
        &test_db,
        9,
        "PHID-DREV-one",
        "differential.revision.accept",
        false,
    )
    .await;
    test_db.execute(&notify("PHID-CMIT-hidden", 9)).await;
    let response = panel(&test_db).await;
    assert_eq!(
        fallback(&response),
        Some("phantom notifications PHP discards")
    );
    test_db
        .execute("UPDATE `{ns}_repository`.repository SET viewPolicy = 'users'")
        .await;
    let response = panel(&test_db).await;
    assert_eq!(response.status(), StatusCode::OK, "{response:?}");
    let mut restricted = config();
    restricted.push_layer(
        "restricted",
        Map::from_iter([(
            "phabricator.application-settings".to_owned(),
            json!({"PHID-APPS-PhabricatorDiffusionApplication": {"policy": {"view": "admin"}}}),
        )]),
    );
    let response = send_configured(
        &test_db,
        Request::post("/notification/panel/")
            .header(header::COOKIE, ALICE)
            .header(header::HOST, "phabricator.test")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("__ajax__=true&__metablock__=2"))
            .unwrap(),
        restricted,
    )
    .await;
    assert_eq!(
        fallback(&response),
        Some("notifications about objects of an application with a configured view policy")
    );
    test_db
        .execute(&format!(
            "DELETE FROM `{{ns}}_feed`.feed_storynotification WHERE chronologicalKey = {}",
            chronological_key(9)
        ))
        .await;

    for object in ["PHID-PROJ-closed", "PHID-CMIT-gone"] {
        test_db.execute(&notify(object, 8)).await;
        let response = panel(&test_db).await;
        assert_eq!(
            fallback(&response),
            Some("phantom notifications PHP discards"),
            "{object}"
        );
        test_db
            .execute(&format!(
                "DELETE FROM `{{ns}}_feed`.feed_storynotification WHERE chronologicalKey = {}",
                chronological_key(8)
            ))
            .await;
    }
    test_db.drop_databases().await;
}

/// `wip/system-tail-5`: `willFilterPage()` returns a list, which
/// `execute()` stores by position, so when the first round of 10 rows has
/// stories alice can't see, the second round's results replace the first
/// ones: the panel shows 10..3, and "Mark All Read" names the key at the
/// query's first position (story 4, `head($stories)`), not the newest
/// shown (story 10).
#[tokio::test]
async fn mark_all_read_names_the_first_result_a_later_round_replaced() {
    let Some(test_db) = setup().await else {
        return;
    };
    for id in 3..=12 {
        add_story(
            &test_db,
            id,
            "PHID-DREV-one",
            "differential.revision.accept",
            false,
        )
        .await;
    }
    for id in 13..=14 {
        add_story(
            &test_db,
            id,
            "PHID-DREV-two",
            "differential.revision.accept",
            false,
        )
        .await;
    }
    let rows: Vec<String> = (3..=14)
        .map(|id| {
            let object = if id > 12 {
                "PHID-DREV-two"
            } else {
                "PHID-DREV-one"
            };
            format!(
                "('PHID-USER-alice', '{object}', {}, 1)",
                chronological_key(id)
            )
        })
        .collect();
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_feed`.feed_storynotification (userPHID, primaryObjectPHID, \
               chronologicalKey, hasViewed) VALUES {}",
            rows.join(", ")
        ))
        .await;
    let response = panel(&test_db).await;
    assert_eq!(fallback(&response), None);
    let body = text(response).await;
    let head = chronological_key(4);
    assert!(
        body.contains(&format!("clear\\/?chronoKey={head}\\\"")),
        "{body}"
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn the_panel_without_notifications() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "DELETE FROM `{ns}_feed`.feed_storynotification; \
             UPDATE `{ns}_user`.user_cache SET cacheData = '0'",
        )
        .await;
    let body = text(panel(&test_db).await).await;
    assert_eq!(
        body,
        "for (;;);{\"error\":null,\"payload\":{\"content\":\"\\u003cdiv \
         class=\\\"phabricator-notification-header\\\"\\u003e\\u003ca \
         href=\\\"\\/notification\\/\\\"\\u003eNotifications\\u003c\\/a\\u003e\\u003ca \
         href=\\\"\\/notification\\/clear\\/\\\" class=\\\"phabricator-notification-clear-all \
         disabled\\\" data-sigil=\\\"workflow\\\"\\u003eMark All Read\\u003c\\/a\\u003e\\u003c\\/\
         div\\u003e\\u003cdiv class=\\\"phabricator-notification no-notifications\\\"\\u003eYou \
         have no notifications.\\u003c\\/div\\u003e\",\"number\":0}}"
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn clearing_marks_notifications_read() {
    let Some(test_db) = setup().await else {
        return;
    };
    let unread = |test_db: &TestDatabase| {
        let database = test_db.database().clone();
        async move {
            let sql = format!(
                "SELECT COUNT(*) FROM {} WHERE hasViewed = 0",
                database.table("feed", "feed_storynotification")
            );
            phab_db::sqlx::query_scalar::<_, i64>(&sql)
                .fetch_one(database.pool())
                .await
                .unwrap()
        }
    };
    let key = chronological_key(1).to_string();
    let path = format!("/notification/clear/?chronoKey={key}");
    let request = Request::get(&path)
        .header(header::COOKIE, ALICE)
        .header(header::HOST, "phabricator.test")
        .body(Body::empty())
        .unwrap();
    let page = text(send(&test_db, request).await).await;
    assert!(
        page.contains("Really mark all notifications as read?"),
        "{page}"
    );
    assert!(
        page.contains(&format!(
            "<input type=\"hidden\" name=\"chronoKey\" value=\"{key}\">"
        )),
        "{page}"
    );
    // `hasCSRF()` reads the header too: with a valid token there, PHP
    // clears from the link (its decision, left to it); an invalid one
    // gets the dialog, as without a token.
    let token = csrf_token(&test_db).await;
    let with_header = |value: String| {
        Request::get(&path)
            .header(header::COOKIE, ALICE)
            .header(header::HOST, "phabricator.test")
            .header("X-Phabricator-Csrf", value)
            .body(Body::empty())
            .unwrap()
    };
    let response = send(&test_db, with_header(token.clone())).await;
    assert_eq!(fallback(&response), Some("clearing from a link"));
    let page = text(send(&test_db, with_header("B@bad".to_owned())).await).await;
    assert!(
        page.contains("Really mark all notifications as read?"),
        "{page}"
    );
    // An invalid field is no token either: the dialog.
    let request = Request::get(format!("{path}&__csrf__=B@bad"))
        .header(header::COOKIE, ALICE)
        .header(header::HOST, "phabricator.test")
        .body(Body::empty())
        .unwrap();
    let page = text(send(&test_db, request).await).await;
    assert!(
        page.contains("Really mark all notifications as read?"),
        "{page}"
    );
    assert_eq!(unread(&test_db).await, 1);

    // A workflow request, and a post without a valid token.
    let response = post(
        &test_db,
        "/notification/clear/",
        &[("__ajax__", "1"), ("chronoKey", &key)],
    )
    .await;
    assert!(fallback(&response).is_some());
    let response = post(
        &test_db,
        "/notification/clear/",
        &[("__form__", "1"), ("__csrf__", "nope"), ("chronoKey", &key)],
    )
    .await;
    assert_eq!(fallback(&response), Some("invalid CSRF tokens"));
    assert_eq!(unread(&test_db).await, 1);

    let response = post(
        &test_db,
        "/notification/clear/",
        &[("__form__", "1"), ("__csrf__", &token), ("chronoKey", &key)],
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        response.headers()[header::LOCATION],
        "http://phabricator.test/notification/"
    );
    assert_eq!(unread(&test_db).await, 0);
    let sql = format!(
        "SELECT COUNT(*) FROM {}",
        test_db.database().table("user", "user_cache")
    );
    let caches = phab_db::sqlx::query_scalar::<_, i64>(&sql)
        .fetch_one(test_db.database().pool())
        .await
        .unwrap();
    assert_eq!(caches, 0);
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
