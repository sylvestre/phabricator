//! The dashboard writes of the web interface against a test database: the
//! edit forms of panels and portals, archiving panels and dashboards, and
//! the read pages around them (the console, the portal list, portal items
//! and the "configure" routes of the menus).

// Few databases, many scenarios each: creating schemas is slow.
#![allow(clippy::too_many_lines)]

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use phab_auth::Outcome;
use phab_auth::csrf::{self, CsrfSecret};
use phab_core::{Config, Phid, hash};
use phab_db::Database;
use phab_db::testing::TestDatabase;
use phab_web::{FALLBACK_HEADER, WebState};
use serde_json::{Map, json};
use tower::ServiceExt;

const NOW: i64 = 1_700_000_000;
/// A user's `accountSecret`, which fills its `binary(64)` column.
const ACCOUNT_SECRET: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const DIGEST_KEY_HEX: &str = "00112233445566778899aabbccddeeff";
const BOB: &str = "phsid=bob-token; phab_ui=rust";
const WEB_SOURCE: &str = r#"{"source":"web","params":[]}"#;

const DATABASES: &[&str] = &[
    "user",
    "policy",
    "spaces",
    "conduit",
    "auth",
    "herald",
    "worker",
    "search",
    "dashboard",
    "project",
    "file",
];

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

    fn hostname(&self) -> Option<&str> {
        Some("web1")
    }
}

fn session_key(token: &str) -> String {
    hash::hmac_sha256(token.as_bytes(), &hex::decode(DIGEST_KEY_HEX).unwrap()).unwrap()
}

fn config() -> Config {
    let mut config = Config::default();
    let mut values = Map::new();
    values.insert(
        "phabricator.base-uri".to_owned(),
        json!("http://phabricator.test/"),
    );
    config.push_layer("test", values);
    config
}

/// Bob has a session. Panel 1 is a text panel, panel 2 a query panel,
/// panel 3 one Bob can't edit, panel 4 an archived tab panel. Portal 1
/// has a dashboard item, a link and a label; Bob can't edit portal 2.
/// Dashboard 1 is active, dashboard 2 archived.
async fn setup() -> Option<TestDatabase> {
    let test_db = TestDatabase::create(DATABASES).await?;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (id, phid, userName, realName, dateCreated, \
               dateModified, conduitCertificate, isSystemAgent, isDisabled, isAdmin, \
               isEmailVerified, isApproved, accountSecret, isEnrolledInMultiFactor, \
               isMailingList) VALUES \
             (1, 'PHID-USER-bob', 'bob', 'Bob', 1, 1, 'c', 0, 0, 0, 1, 1, '{secret}', 0, 0); \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, dateModified) \
             VALUES ('session.digest', '{DIGEST_KEY_HEX}', 1, 1), ('csrf', '6b3379', 1, 1); \
             INSERT INTO `{{ns}}_user`.phabricator_session \
               (userPHID, type, sessionKey, sessionStart, sessionExpires, phid, isPartial, \
                highSecurityUntil) VALUES \
             ('PHID-USER-bob', 'web', '{bob}', 1699000000, {expires}, 'PHID-SSSN-1', 0, NULL); \
             INSERT INTO `{{ns}}_dashboard`.dashboard_panel (id, phid, name, viewPolicy, \
               editPolicy, panelType, authorPHID, isArchived, properties, dateCreated, \
               dateModified) VALUES \
             (1, 'PHID-DSHP-1', 'Welcome', 'users', 'users', 'text', 'PHID-USER-bob', 0, \
               '{{\"text\":\"Hello\"}}', 5, 5), \
             (2, 'PHID-DSHP-2', 'Queries', 'users', 'users', 'query', 'PHID-USER-bob', 0, \
               '{{\"class\":\"x\",\"key\":\"all\"}}', 5, 5), \
             (3, 'PHID-DSHP-3', 'Locked', 'users', 'admin', 'text', 'PHID-USER-bob', 0, \
               '{{\"text\":\"\"}}', 5, 5), \
             (4, 'PHID-DSHP-4', 'Tabs', 'users', 'users', 'tabs', 'PHID-USER-bob', 1, \
               '[]', 5, 5); \
             INSERT INTO `{{ns}}_dashboard`.dashboard_portal (id, phid, name, status, \
               viewPolicy, editPolicy, properties, dateCreated, dateModified) VALUES \
             (1, 'PHID-PRTL-1', 'Home', 'active', 'users', 'users', '[]', 5, 5), \
             (2, 'PHID-PRTL-2', 'Admins', 'active', 'users', 'admin', '[]', 5, 5); \
             INSERT INTO `{{ns}}_dashboard`.dashboard (id, phid, name, layoutConfig, viewPolicy, \
               editPolicy, dateCreated, dateModified, status, authorPHID, icon) VALUES \
             (1, 'PHID-DSHB-1', 'Team', '[]', 'users', 'users', 5, 5, 'active', \
               'PHID-USER-bob', 'fa-dashboard'), \
             (2, 'PHID-DSHB-2', 'Old', '{{\"layoutMode\":\"layout-mode-full\"}}', 'users', \
               'users', 5, 5, 'archived', 'PHID-USER-bob', 'fa-dashboard'); \
             INSERT INTO `{{ns}}_search`.search_profilepanelconfiguration (id, phid, \
               profilePHID, menuItemKey, builtinKey, menuItemOrder, visibility, \
               menuItemProperties, dateCreated, dateModified, customPHID) VALUES \
             (1, 'PHID-PANL-1', 'PHID-PRTL-1', 'dashboard', NULL, 1, 'visible', \
               '{{\"dashboardPHID\":\"PHID-DSHB-1\"}}', 1, 1, NULL), \
             (2, 'PHID-PANL-2', 'PHID-PRTL-1', 'dashboard', NULL, 2, 'visible', \
               '{{\"dashboardPHID\":\"PHID-DSHB-2\"}}', 1, 1, NULL), \
             (3, 'PHID-PANL-3', 'PHID-PRTL-1', 'link', NULL, 3, 'visible', \
               '{{\"name\":\"Docs\",\"uri\":\"/docs/\"}}', 1, 1, NULL)",
            secret = ACCOUNT_SECRET,
            bob = session_key("bob-token"),
            expires = NOW + 29 * 86_400,
        ))
        .await;
    Some(test_db)
}

async fn csrf_token(test_db: &TestDatabase) -> String {
    let Outcome::Done(key) = csrf::load_key(test_db.database()).await.unwrap() else {
        panic!("no CSRF key");
    };
    let secret = CsrfSecret::for_session(
        &Phid::new("PHID-USER-bob"),
        ACCOUNT_SECRET,
        &session_key("bob-token"),
    );
    csrf::new_token(&secret, &key, NOW).unwrap()
}

async fn send(test_db: &TestDatabase, request: Request<Body>) -> Response {
    send_in(test_db, request, config()).await
}

/// [`send()`] with another configuration.
async fn send_in(test_db: &TestDatabase, request: Request<Body>, config: Config) -> Response {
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

/// Posts a form as Bob, with `__form__` and a valid CSRF token.
async fn post(test_db: &TestDatabase, path: &str, pairs: &[(&str, &str)]) -> Response {
    post_in(test_db, path, pairs, config()).await
}

/// [`post()`] with another configuration.
async fn post_in(
    test_db: &TestDatabase,
    path: &str,
    pairs: &[(&str, &str)],
    config: Config,
) -> Response {
    let token = csrf_token(test_db).await;
    let mut all = vec![("__form__", "1"), ("__csrf__", token.as_str())];
    all.extend_from_slice(pairs);
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(&all)
        .finish();
    let request = Request::post(path)
        .header(header::COOKIE, BOB)
        .header(header::HOST, "phabricator.test")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap();
    send_in(test_db, request, config).await
}

/// Gets a page as Bob.
async fn get(test_db: &TestDatabase, path: &str) -> Response {
    let request = Request::get(path)
        .header(header::COOKIE, BOB)
        .header(header::HOST, "phabricator.test")
        .body(Body::empty())
        .unwrap();
    send(test_db, request).await
}

/// Gets a page as Bob: its status and body.
async fn page(test_db: &TestDatabase, path: &str) -> (StatusCode, String) {
    let response = get(test_db, path).await;
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&body).into_owned())
}

fn fallback_reason(response: &Response) -> &str {
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    response.headers()[FALLBACK_HEADER].to_str().unwrap()
}

fn location(response: &Response) -> &str {
    assert_eq!(response.status(), StatusCode::FOUND, "{response:?}");
    response.headers()[header::LOCATION].to_str().unwrap()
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

/// The transactions of `table`: object, type, values, author, content
/// source.
async fn transactions(test_db: &TestDatabase, table: &str) -> Vec<String> {
    lines(
        test_db,
        &format!(
            "SELECT CONCAT_WS(' ', objectPHID, transactionType, oldValue, newValue, \
               authorPHID, contentSource) AS line \
             FROM `{{ns}}_dashboard`.{table} ORDER BY id"
        ),
    )
    .await
}

fn panel_form<'a>(changes: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
    let mut fields = vec![
        ("editEngine", "true"),
        ("name", "Welcome"),
        ("text", "Hello"),
        ("text_metadata", "{}"),
        ("policy.view", "users"),
        ("policy.edit", "users"),
    ];
    for (key, value) in changes {
        fields
            .iter_mut()
            .find(|(known, _)| known == key)
            .expect("a field of the form")
            .1 = value;
    }
    fields
}

#[tokio::test]
async fn panels_and_portals_are_edited_from_the_web() {
    let Some(test_db) = setup().await else {
        return;
    };
    let (status, body) = page(&test_db, "/dashboard/panel/edit/1/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Edit Panel: Welcome"), "{body}");
    assert!(body.contains(">Hello</textarea>"), "{body}");
    // A query panel's form: its engine selected, its queries by engine.
    let (status, body) = page(&test_db, "/dashboard/panel/edit/2/").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#"<select id="dashboard-class" name="class">"#),
        "{body}"
    );
    assert_eq!(
        get(&test_db, "/dashboard/panel/edit/3/").await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&test_db, "/dashboard/panel/edit/99/").await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fallback_reason(&get(&test_db, "/dashboard/panel/edit/1/?contextPHID=PHID-DSHB-1").await),
        "edit forms with parameters"
    );

    // Left to PHP: other changes, missing fields, bad names.
    for (changes, reason) in [(vec![("policy.edit", "admin")], "policies Rust doesn't set")] {
        let response = post(&test_db, "/dashboard/panel/edit/1/", &panel_form(&changes)).await;
        assert_eq!(fallback_reason(&response), reason, "{changes:?}");
    }
    // A name PHP refuses: the form again with its error, nothing written.
    let response = post(
        &test_db,
        "/dashboard/panel/edit/1/",
        &panel_form(&[("name", "")]),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&body);
    assert!(
        body.contains("<li>Panels must have a title.</li>"),
        "{body}"
    );
    let response = post(
        &test_db,
        "/dashboard/panel/edit/1/",
        &[("editEngine", "true"), ("name", "X")],
    )
    .await;
    assert_eq!(fallback_reason(&response), "form posts without every field");
    // No change: saved all the same, without a transaction.
    let response = post(&test_db, "/dashboard/panel/edit/1/", &panel_form(&[])).await;
    assert_eq!(location(&response), "http://phabricator.test/W1");
    assert_eq!(
        transactions(&test_db, "dashboard_paneltransaction").await,
        Vec::<String>::new()
    );

    let response = post(
        &test_db,
        "/dashboard/panel/edit/1/",
        &panel_form(&[("name", "Hi there")]),
    )
    .await;
    assert_eq!(location(&response), "http://phabricator.test/W1");
    let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(
        cookie.starts_with("phfrm=edit-engine%2Fdashboard.panel")
            || cookie.starts_with("phfrm=edit-engine/dashboard.panel"),
        "{cookie}"
    );
    assert_eq!(
        transactions(&test_db, "dashboard_paneltransaction").await,
        [format!(
            "PHID-DSHP-1 dashpanel:name \"Welcome\" \"Hi there\" PHID-USER-bob {WEB_SOURCE}"
        )]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', name, dateModified) AS line \
             FROM `{ns}_dashboard`.dashboard_panel WHERE id = 1",
        )
        .await,
        [format!("Hi there {NOW}")]
    );

    // The text and the policies: `text.text` (with the remarkup control
    // metadata), then the policies.
    let response = post(
        &test_db,
        "/dashboard/panel/edit/1/",
        &panel_form(&[
            ("name", "Hi there"),
            ("text", "Bye"),
            ("policy.edit", "PHID-USER-bob"),
        ]),
    )
    .await;
    assert_eq!(location(&response), "http://phabricator.test/W1");
    assert_eq!(
        transactions(&test_db, "dashboard_paneltransaction").await[1..],
        [
            format!("PHID-DSHP-1 text.text \"Hello\" \"Bye\" PHID-USER-bob {WEB_SOURCE}"),
            format!(
                "PHID-DSHP-1 core:edit-policy \"users\" \"PHID-USER-bob\" PHID-USER-bob \
                 {WEB_SOURCE}"
            ),
        ]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', editPolicy, properties) AS line \
             FROM `{ns}_dashboard`.dashboard_panel WHERE id = 1",
        )
        .await,
        [r#"PHID-USER-bob {"text":"Bye"}"#]
    );

    // Portals: tags which aren't project PHIDs (hashtags) are PHP's.
    let (status, body) = page(&test_db, "/portal/edit/1/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Edit Portal: Home"), "{body}");
    let portal = [
        ("editEngine", "true"),
        ("name", "Start"),
        ("policy.view", "users"),
        ("policy.edit", "users"),
    ];
    let mut tagged = portal.to_vec();
    tagged.push(("projectPHIDs[]", "x"));
    assert_eq!(
        fallback_reason(&post(&test_db, "/portal/edit/1/", &tagged).await),
        "tags which aren't project PHIDs"
    );
    let response = post(&test_db, "/portal/edit/1/", &portal).await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/portal/view/1/view/manage/"
    );
    assert_eq!(
        transactions(&test_db, "dashboard_portaltransaction").await,
        [format!(
            "PHID-PRTL-1 name \"Home\" \"Start\" PHID-USER-bob {WEB_SOURCE}"
        )]
    );
    assert_eq!(
        fallback_reason(&post(&test_db, "/portal/edit/2/", &portal).await),
        "objects the viewer can't edit"
    );
    // A policy the editor sets (the actor), after the name; others are
    // PHP's.
    let mut mine = portal.to_vec();
    mine[3] = ("policy.edit", "PHID-USER-bob");
    let response = post(&test_db, "/portal/edit/1/", &mine).await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/portal/view/1/view/manage/"
    );
    assert_eq!(
        transactions(&test_db, "dashboard_portaltransaction").await[1],
        format!(
            "PHID-PRTL-1 core:edit-policy \"users\" \"PHID-USER-bob\" PHID-USER-bob {WEB_SOURCE}"
        )
    );
    let mut admins = portal.to_vec();
    admins[2] = ("policy.view", "admin");
    assert_eq!(
        fallback_reason(&post(&test_db, "/portal/edit/1/", &admins).await),
        "policies Rust doesn't set"
    );
    let tasks = lines(
        &test_db,
        "SELECT objectPHID AS line FROM `{ns}_worker`.worker_activetask ORDER BY id",
    )
    .await;
    // The panel saved without effect has its publish task too.
    assert_eq!(
        tasks,
        [
            "PHID-DSHP-1",
            "PHID-DSHP-1",
            "PHID-DSHP-1",
            "PHID-PRTL-1",
            "PHID-PRTL-1"
        ]
    );

    test_db.drop_databases().await;
}

#[tokio::test]
async fn panels_and_dashboards_are_archived_from_the_web() {
    let Some(test_db) = setup().await else {
        return;
    };
    let (status, body) = page(&test_db, "/dashboard/panel/archive/1/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Archive Panel?"), "{body}");
    let (_, body) = page(&test_db, "/dashboard/panel/archive/4/").await;
    assert!(body.contains("Activate Panel?"), "{body}");
    // PHP's query requires CAN_EDIT: Bob sees the policy exception.
    assert_eq!(
        get(&test_db, "/dashboard/panel/archive/3/").await.status(),
        StatusCode::FORBIDDEN
    );

    let response = post(&test_db, "/dashboard/panel/archive/1/", &[]).await;
    assert_eq!(location(&response), "http://phabricator.test/W1");
    let response = post(&test_db, "/dashboard/panel/archive/4/", &[]).await;
    assert_eq!(location(&response), "http://phabricator.test/W4");
    assert_eq!(
        transactions(&test_db, "dashboard_paneltransaction").await,
        [
            format!("PHID-DSHP-1 dashpanel:archive false true PHID-USER-bob {WEB_SOURCE}"),
            format!("PHID-DSHP-4 dashpanel:archive true false PHID-USER-bob {WEB_SOURCE}"),
        ]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', id, isArchived, properties) AS line \
             FROM `{ns}_dashboard`.dashboard_panel WHERE id IN (1, 4) ORDER BY id",
        )
        .await,
        ["1 1 {\"text\":\"Hello\"}", "4 0 []"]
    );

    let (_, body) = page(&test_db, "/dashboard/archive/1/").await;
    assert!(
        body.contains("This dashboard will be marked as archived."),
        "{body}"
    );
    let response = post(&test_db, "/dashboard/archive/1/", &[]).await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/dashboard/view/1/"
    );
    let response = post(&test_db, "/dashboard/archive/2/", &[]).await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/dashboard/view/2/"
    );
    assert_eq!(
        transactions(&test_db, "dashboard_transaction").await,
        [
            format!(
                "PHID-DSHB-1 dashboard:status \"active\" \"archived\" PHID-USER-bob {WEB_SOURCE}"
            ),
            format!(
                "PHID-DSHB-2 dashboard:status \"archived\" \"active\" PHID-USER-bob {WEB_SOURCE}"
            ),
        ]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', status, layoutConfig) AS line \
             FROM `{ns}_dashboard`.dashboard ORDER BY id",
        )
        .await,
        [
            "archived []",
            "active {\"layoutMode\":\"layout-mode-full\"}"
        ]
    );

    // Posts which aren't form posts show the dialog, as PHP does.
    let request = Request::post("/dashboard/archive/1/")
        .header(header::COOKIE, BOB)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from("x=1"))
        .unwrap();
    let response = send(&test_db, request).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&body).contains("Activate Dashboard"));

    // Workflow requests: the dialog, then the redirect, as JSON.
    let token = csrf_token(&test_db).await;
    let workflow = |body: String| {
        Request::post("/dashboard/archive/1/")
            .header(header::COOKIE, BOB)
            .header(header::HOST, "phabricator.test")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header("X-Phabricator-Csrf", token.as_str())
            .body(Body::from(body))
            .unwrap()
    };
    let opened = send(
        &test_db,
        workflow("__wflow__=true&__ajax__=true&__metablock__=2".to_owned()),
    )
    .await;
    let body = axum::body::to_bytes(opened.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&body);
    assert!(body.starts_with("for (;;);"), "{body}");
    assert!(
        body.contains("This dashboard will become active again."),
        "{body}"
    );
    let submitted = send(
        &test_db,
        workflow("__wflow__=true&__ajax__=true&__metablock__=3&__form__=1&__dialog__=1".to_owned()),
    )
    .await;
    let body = axum::body::to_bytes(submitted.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&body);
    assert!(
        body.contains(r#""redirect":"http:\/\/phabricator.test\/dashboard\/view\/1\/""#),
        "{body}"
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT status AS line FROM `{ns}_dashboard`.dashboard ORDER BY id",
        )
        .await,
        ["active", "active"]
    );

    test_db.drop_databases().await;
}

#[tokio::test]
async fn console_portals_and_menus_read_like_php() {
    let Some(test_db) = setup().await else {
        return;
    };
    let (status, body) = page(&test_db, "/dashboard/console/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Dashboard Console"), "{body}");
    assert!(body.contains("<a href=\"/portal/\">Portals</a>"), "{body}");

    let (status, body) = page(&test_db, "/portal/").await;
    assert_eq!(status, StatusCode::OK);
    let admins = body.find("Admins").expect("portal 2");
    let home = body.find(">Home</a>").expect("portal 1");
    assert!(admins < home, "{body}");
    assert!(body.contains("Portal 1"), "{body}");
    assert_eq!(page(&test_db, "/portal/query/all/").await.0, StatusCode::OK);
    assert_eq!(
        fallback_reason(&get(&test_db, "/portal/query/mine/").await),
        "a saved search query"
    );

    // Portal items: a dashboard, an archived one, a link, nothing.
    let (status, body) = page(&test_db, "/portal/view/1/view/1/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("<title>Team · Phabricator</title>"), "{body}");
    let (_, body) = page(&test_db, "/portal/view/1/view/2/").await;
    assert!(body.contains("This dashboard has been archived."), "{body}");
    // A link has no page of its own.
    let (_, body) = page(&test_db, "/portal/view/1/view/3/").await;
    assert!(body.contains("There is nothing here."), "{body}");
    let (_, body) = page(&test_db, "/portal/view/1/view/99/").await;
    assert!(
        body.contains("No visible menu items can render content."),
        "{body}"
    );

    // Configure: Bob edits portal 1, not portal 2, nor the applications.
    assert_eq!(
        location(&get(&test_db, "/portal/view/1/configure/").await),
        "http://phabricator.test/portal/view/1/configure/global/"
    );
    assert_eq!(
        get(&test_db, "/portal/view/2/configure/").await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        location(&get(&test_db, "/home/menu/configure/").await),
        "http://phabricator.test/home/menu/configure/custom/"
    );
    assert_eq!(
        location(&get(&test_db, "/favorites/menu/configure/").await),
        "http://phabricator.test/favorites/menu/configure/custom/"
    );

    test_db.drop_databases().await;
}

/// The items of portal 1: ID, builtin key, order, visibility.
async fn portal_items(test_db: &TestDatabase) -> Vec<String> {
    lines(
        test_db,
        "SELECT CONCAT_WS(' ', id, IFNULL(builtinKey, '-'), IFNULL(menuItemOrder, '-'), \
           visibility) AS line \
         FROM `{ns}_search`.search_profilepanelconfiguration \
         WHERE profilePHID = 'PHID-PRTL-1' ORDER BY id",
    )
    .await
}

/// The menu item transactions: item, type, values, author, content
/// source.
async fn item_transactions(test_db: &TestDatabase) -> Vec<String> {
    lines(
        test_db,
        "SELECT CONCAT_WS(' ', item.id, xaction.transactionType, xaction.oldValue, \
           xaction.newValue, xaction.authorPHID, xaction.contentSource) AS line \
         FROM `{ns}_search`.search_profilepanelconfigurationtransaction xaction \
         JOIN `{ns}_search`.search_profilepanelconfiguration item \
           ON item.phid = xaction.objectPHID ORDER BY xaction.id",
    )
    .await
}

#[tokio::test]
async fn menu_items_are_hidden_pinned_and_reordered_from_the_web() {
    let Some(test_db) = setup().await else {
        return;
    };
    let done = "http://phabricator.test/portal/view/1/configure/global/";

    // The dialogs.
    let (status, body) = page(&test_db, "/portal/view/1/hide/3/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Delete this menu item?"), "{body}");
    let (_, body) = page(&test_db, "/portal/view/1/hide/manage/").await;
    assert!(body.contains("Mandatory Item"), "{body}");
    let (_, body) = page(&test_db, "/portal/view/1/default/3/").await;
    assert!(body.contains("Not Defaultable"), "{body}");
    let (_, body) = page(&test_db, "/portal/view/1/default/1/").await;
    assert!(body.contains("Set this item as the default"), "{body}");
    assert_eq!(
        get(&test_db, "/portal/view/1/hide/99/").await.status(),
        StatusCode::NOT_FOUND
    );
    // Bob can't edit portal 2: PHP raises its policy exception. The home
    // menu doesn't pin.
    assert_eq!(
        get(&test_db, "/portal/view/2/hide/tail/").await.status(),
        StatusCode::FORBIDDEN
    );
    let response = get(&test_db, "/home/menu/default/home.dashboard/").await;
    assert_eq!(
        response.status(),
        StatusCode::NOT_FOUND,
        "{:?}",
        response.headers()
    );

    // Disabling a builtin item stores it, enabling it changes the row.
    assert_eq!(
        location(&post(&test_db, "/portal/view/1/hide/tail/", &[]).await),
        done
    );
    assert_eq!(
        location(&post(&test_db, "/portal/view/1/hide/tail/", &[]).await),
        done
    );
    assert_eq!(
        portal_items(&test_db).await,
        [
            "1 - 1 visible",
            "2 - 2 visible",
            "3 - 3 visible",
            "4 tail 1 visible"
        ]
    );

    // Pinning: the old default becomes visible first.
    assert_eq!(
        location(&post(&test_db, "/portal/view/1/default/1/", &[]).await),
        done
    );
    let (_, body) = page(&test_db, "/portal/view/1/default/1/").await;
    assert!(body.contains("Already Default"), "{body}");
    assert_eq!(
        location(&post(&test_db, "/portal/view/1/default/2/", &[]).await),
        done
    );

    // Reordering: every item gets an order; stored orders always change
    // (PHP compares the string it read with the integer).
    let order = [("order", "3, 1")];
    assert_eq!(
        location(&post(&test_db, "/portal/view/1/reorder/global/", &order).await),
        done
    );
    assert_eq!(
        portal_items(&test_db).await,
        [
            "1 - 2 visible",
            "2 - 3 default",
            "3 - 1 visible",
            "4 tail 4 visible",
            "5 item.configure 5 visible",
            "6 manage 6 visible"
        ]
    );
    let source = phab_db::editor::WEB_SOURCE;
    let xaction = |item: i64, kind: &str, old: &str, new: &str| {
        format!("{item} profilepanel.{kind} {old} {new} PHID-USER-bob {source}")
    };
    assert_eq!(
        item_transactions(&test_db).await,
        [
            xaction(4, "visibility", "\"visible\"", "\"disabled\""),
            xaction(4, "visibility", "\"disabled\"", "\"visible\""),
            xaction(1, "visibility", "\"visible\"", "\"default\""),
            xaction(1, "visibility", "\"default\"", "\"visible\""),
            xaction(2, "visibility", "\"visible\"", "\"default\""),
            xaction(3, "order", "\"3\"", "1"),
            xaction(1, "order", "\"1\"", "2"),
            xaction(2, "order", "\"2\"", "3"),
            xaction(4, "order", "\"1\"", "4"),
            // The builtin items PHP numbered 2 and 3.
            xaction(5, "order", "2", "5"),
            xaction(6, "order", "3", "6"),
        ]
    );
    // One publish task per edit, those of new items and without effect
    // included.
    let tasks = lines(
        &test_db,
        "SELECT CAST(COUNT(*) AS CHAR) AS line FROM `{ns}_worker`.worker_activetask",
    )
    .await;
    assert_eq!(tasks, ["11"]);
    let new_objects = lines(
        &test_db,
        "SELECT CAST(COUNT(*) AS CHAR) AS line FROM `{ns}_worker`.worker_taskdata \
         WHERE data LIKE '%\"isNewObject\":true%'",
    )
    .await;
    assert_eq!(new_objects, ["3"]);

    // Deleting a stored item.
    assert_eq!(
        location(&post(&test_db, "/portal/view/1/hide/3/", &[]).await),
        done
    );
    assert_eq!(portal_items(&test_db).await.len(), 5);

    // Projects have no "Edit Menu" item: the route's mode is the mode.
    test_db
        .execute(
            "INSERT INTO `{ns}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, isMembershipLocked, \
               icon, color, mailKey, primarySlug, parentProjectPHID, milestoneNumber, \
               hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
               projectPathKey, properties, subtype) VALUES \
             (1, 'Build', 'PHID-PROJ-build', 'PHID-USER-bob', 5, 5, '0', 'users', 'users', \
               'users', 0, 'project', 'blue', 'k', 'build', NULL, NULL, 0, 0, 0, 'aaaa', 0, \
               'aaaa', '[]', 'default')",
        )
        .await;
    let order = [("order", "project.members")];
    assert_eq!(
        location(&post(&test_db, "/project/1/item/reorder/global/", &order).await),
        "http://phabricator.test/project/1/item/configure/global/"
    );
    let project_items = lines(
        &test_db,
        "SELECT CONCAT_WS(' ', builtinKey, menuItemOrder) AS line \
         FROM `{ns}_search`.search_profilepanelconfiguration \
         WHERE profilePHID = 'PHID-PROJ-build' ORDER BY id",
    )
    .await;
    assert_eq!(
        project_items,
        [
            "project.members 1",
            "project.picture 2",
            "project.profile 3",
            "project.subprojects 4",
            "project.manage 5"
        ]
    );
    assert_eq!(
        get(&test_db, "/project/1/item/reorder/custom/")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    // PHP's drag and drop (a workflow request) gets the redirect as
    // JSON; gets are PHP's.
    let ajax = [("__ajax__", "true"), ("order", "1")];
    let response = post(&test_db, "/portal/view/1/reorder/global/", &ajax).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&body);
    assert!(
        body.contains(
            r#""redirect":"http:\/\/phabricator.test\/portal\/view\/1\/configure\/global\/""#
        ),
        "{body}"
    );
    assert_eq!(
        fallback_reason(&get(&test_db, "/portal/view/1/reorder/global/").await),
        "reorder requests which aren't posts"
    );

    test_db.drop_databases().await;
}

/// The menu items of portal 1 from ID `from`: ID, item type, builtin
/// key, order, custom PHID and properties.
async fn stored_items(test_db: &TestDatabase, from: i64) -> Vec<String> {
    lines(
        test_db,
        &format!(
            "SELECT CONCAT_WS(' ', id, menuItemKey, IFNULL(builtinKey, '-'), \
               IFNULL(menuItemOrder, '-'), IFNULL(customPHID, '-'), menuItemProperties) AS line \
             FROM `{{ns}}_search`.search_profilepanelconfiguration \
             WHERE profilePHID = 'PHID-PRTL-1' AND id >= {from} ORDER BY id"
        ),
    )
    .await
}

/// The transactions of item `id`: type, values and metadata.
async fn form_transactions(test_db: &TestDatabase, id: i64) -> Vec<String> {
    lines(
        test_db,
        &format!(
            "SELECT CONCAT_WS(' ', xaction.transactionType, xaction.oldValue, \
               xaction.newValue, xaction.metadata) AS line \
             FROM `{{ns}}_search`.search_profilepanelconfigurationtransaction xaction \
             JOIN `{{ns}}_search`.search_profilepanelconfiguration item \
               ON item.phid = xaction.objectPHID WHERE item.id = {id} ORDER BY xaction.id"
        ),
    )
    .await
    .into_iter()
    // The group ID is random.
    .map(|line| {
        match line
            .find(",\"core.groupID\"")
            .or_else(|| line.find("\"core.groupID\""))
        {
            Some(at) => format!("{}}}", &line[..at]),
            None => line,
        }
    })
    .collect()
}

#[tokio::test]
async fn menu_item_forms_create_and_edit_items() {
    let Some(test_db) = setup().await else {
        return;
    };
    let done = "http://phabricator.test/portal/view/1/configure/global/";
    let link = |name: &'static str, uri: &'static str| {
        vec![
            ("editEngine", "true"),
            ("name", name),
            ("uri", uri),
            ("tooltip", ""),
            ("icon", "link"),
        ]
    };

    // The forms.
    let (status, body) = page(&test_db, "/portal/view/1/new/global/link/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Create Menu Item"), "{body}");
    let (_, body) = page(&test_db, "/portal/view/1/edit/3/").await;
    assert!(body.contains("Edit Menu Item: Docs"), "{body}");
    let (_, body) = page(&test_db, "/portal/view/1/builtin/manage/").await;
    assert!(body.contains("Edit Builtin Item"), "{body}");
    for path in [
        "/portal/view/1/new/global/home.dashboard/",
        "/portal/view/1/new/custom/link/",
        "/portal/view/1/new/other/link/",
        "/portal/view/1/edit/0/",
        "/portal/view/1/edit/99/",
        "/portal/view/1/builtin/nothing/",
    ] {
        assert_eq!(
            get(&test_db, path).await.status(),
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    // Form items show their form; the forms of the configurable engines
    // are saved.
    let (status, body) = page(&test_db, "/portal/view/1/new/global/editengine/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("formKey"), "{body}");
    let item = "/portal/view/1/new/global/editengine/";
    let revision_form = [
        ("editEngine", "true"),
        ("formKey", "differential.revision/default"),
    ];
    location(&post(&test_db, item, &revision_form).await);
    let saved = "FROM `{ns}_search`.search_profilepanelconfiguration WHERE menuItemKey = \
                 'editengine' AND menuItemProperties LIKE '%differential.revision%'";
    assert_eq!(
        lines(
            &test_db,
            &format!("SELECT menuItemProperties AS line {saved}")
        )
        .await,
        [r#"{"formKey":"differential.revision\/default"}"#]
    );
    // Undone, IDs included, for the items below.
    test_db
        .execute(&format!(
            "DELETE FROM `{{ns}}_search`.search_profilepanelconfigurationtransaction \
             WHERE objectPHID IN (SELECT phid FROM `{{ns}}_search`.search_profilepanelconfiguration \
               WHERE menuItemKey = 'editengine' \
                 AND menuItemProperties LIKE '%differential.revision%'); \
             DELETE {saved}; \
             ALTER TABLE `{{ns}}_search`.search_profilepanelconfiguration AUTO_INCREMENT = 1; \
             ALTER TABLE `{{ns}}_search`.search_profilepanelconfigurationtransaction \
               AUTO_INCREMENT = 1"
        ))
        .await;
    // An engine this install lacks has no form: PHP's error, nothing
    // written.
    let missing = [
        ("editEngine", "true"),
        ("formKey", "maniphest.task/default"),
    ];
    let response = post(&test_db, item, &missing).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&body);
    assert!(
        body.contains("is not a valid form which you have permission to see."),
        "{body}"
    );
    assert_eq!(
        fallback_reason(&get(&test_db, "/portal/view/1/new/global/link/?name=x").await),
        "edit forms with parameters"
    );
    // Bob can't edit portal 2.
    assert_eq!(
        get(&test_db, "/portal/view/2/new/global/link/")
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    // What PHP refuses, it explains on the form, nothing written.
    for form in [
        link("", "/w/"),
        link("Wiki", "javascript:x"),
        link("Wiki", ""),
    ] {
        let response = post(&test_db, "/portal/view/1/new/global/link/", &form).await;
        assert_eq!(response.status(), StatusCode::OK, "{form:?}");
    }
    let unknown = [("editEngine", "true"), ("dashboardPHID", "PHID-DSHB-9")];
    let response = post(&test_db, "/portal/view/1/new/global/dashboard/", &unknown).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        fallback_reason(&post(&test_db, "/portal/view/1/new/global/link/", &[]).await),
        "posts which aren't edit form posts"
    );

    // A new link: every field makes a transaction, after `core:create`.
    let wiki = link("Wiki", "https://wiki.example/");
    assert_eq!(
        location(&post(&test_db, "/portal/view/1/new/global/link/", &wiki).await),
        done
    );
    // A new dashboard item, whose name is left empty; a divider.
    let dashboard = [
        ("editEngine", "true"),
        ("dashboardPHID[]", "PHID-DSHB-1"),
        ("name", ""),
    ];
    assert_eq!(
        location(&post(&test_db, "/portal/view/1/new/global/dashboard/", &dashboard).await),
        done
    );
    let divider = [("editEngine", "true")];
    assert_eq!(
        location(&post(&test_db, "/portal/view/1/new/global/divider/", &divider).await),
        done
    );
    // The builtin "Manage Portal" item, renamed: it is stored with its
    // builtin order; its form then edits the stored item.
    let rename = [("editEngine", "true"), ("name", "Admin")];
    assert_eq!(
        location(&post(&test_db, "/portal/view/1/builtin/manage/", &rename).await),
        done
    );
    assert_eq!(
        location(&get(&test_db, "/portal/view/1/builtin/manage/").await),
        "http://phabricator.test/portal/view/1/edit/7/"
    );
    // Editing the docs link: the URI doesn't change.
    let docs = link("Docs!", "/docs/");
    assert_eq!(
        location(&post(&test_db, "/portal/view/1/edit/3/", &docs).await),
        done
    );

    assert_eq!(
        stored_items(&test_db, 3).await,
        [
            r#"3 link - 3 - {"name":"Docs!","uri":"\/docs\/","tooltip":"","icon":"link"}"#,
            r#"4 link - - - {"name":"Wiki","uri":"https:\/\/wiki.example\/","tooltip":"","icon":"link"}"#,
            r#"5 dashboard - - - {"dashboardPHID":"PHID-DSHB-1","name":""}"#,
            "6 divider - - - []",
            r#"7 portal manage 3 - {"name":"Admin"}"#,
        ]
    );
    let created = r#""core.create":true"#;
    assert_eq!(
        form_transactions(&test_db, 4).await,
        [
            format!("core:create null null {{{created}}}"),
            format!(r#"profilepanel.property null "Wiki" {{"property.key":"name",{created}}}"#),
            format!(
                r#"profilepanel.property null "https:\/\/wiki.example\/" {{"property.key":"uri",{created}}}"#
            ),
            format!(r#"profilepanel.property null "" {{"property.key":"tooltip",{created}}}"#),
            // The icon is posted as its default: `core.default`.
            format!(
                r#"profilepanel.property null "link" {{"property.key":"icon","core.default":true,{created}}}"#
            ),
        ]
    );
    assert_eq!(
        form_transactions(&test_db, 6).await,
        [format!("core:create null null {{{created}}}")]
    );
    assert_eq!(
        form_transactions(&test_db, 3).await,
        [
            r#"profilepanel.property "Docs" "Docs!" {"property.key":"name"}"#,
            r#"profilepanel.property null "" {"property.key":"tooltip"}"#,
            r#"profilepanel.property null "link" {"property.key":"icon","core.default":true}"#,
        ]
    );
    // One publish task per save, the revision form item's included.
    let tasks = lines(
        &test_db,
        "SELECT CAST(COUNT(*) AS CHAR) AS line FROM `{ns}_worker`.worker_activetask",
    )
    .await;
    assert_eq!(tasks, ["6"]);

    test_db.drop_databases().await;
}

async fn body_of(response: Response) -> String {
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8_lossy(&body).into_owned()
}

async fn layout_config(test_db: &TestDatabase) -> String {
    lines(
        test_db,
        "SELECT layoutConfig AS line FROM `{ns}_dashboard`.dashboard WHERE id = 1",
    )
    .await
    .remove(0)
}

async fn panel_properties(test_db: &TestDatabase, id: i64) -> String {
    lines(
        test_db,
        &format!(
            "SELECT properties AS line FROM `{{ns}}_dashboard`.dashboard_panel WHERE id = {id}"
        ),
    )
    .await
    .remove(0)
}

#[tokio::test]
async fn dashboards_and_tabs_are_edited_from_the_web() {
    let Some(test_db) = setup().await else {
        return;
    };
    // The edit form: name, icon and layout.
    let (status, body) = page(&test_db, "/dashboard/edit/1/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Edit Dashboard: Team"), "{body}");
    assert!(
        body.contains("<option value=\"fa-dashboard\" selected>Dashboard</option>"),
        "{body}"
    );
    assert!(
        body.contains("<option value=\"layout-mode-full\" selected>One Column: 100%</option>"),
        "{body}"
    );
    let form = |name: &'static str, icon: &'static str, layout: &'static str| {
        vec![
            ("editEngine", "true"),
            ("name", name),
            ("icon", icon),
            ("layout", layout),
            ("policy.view", "users"),
            ("policy.edit", "users"),
        ]
    };
    let response = post(
        &test_db,
        "/dashboard/edit/1/",
        &form("Team", "fa-dashboard", "layout-mode-full")
            .into_iter()
            .map(|(key, value)| {
                if key == "policy.edit" {
                    (key, "admin")
                } else {
                    (key, value)
                }
            })
            .collect::<Vec<_>>(),
    )
    .await;
    assert_eq!(fallback_reason(&response), "policies Rust doesn't set");
    let response = post(
        &test_db,
        "/dashboard/edit/1/",
        &form(
            "Team",
            "fa-an-icon-longer-than-its-column",
            "layout-mode-full",
        ),
    )
    .await;
    assert_eq!(fallback_reason(&response), "icons not in the icon set");
    let response = post(
        &test_db,
        "/dashboard/edit/1/",
        &form("Team 2", "fa-home", "layout-mode-half-and-half"),
    )
    .await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/dashboard/view/1/"
    );
    assert_eq!(
        transactions(&test_db, "dashboard_transaction").await,
        [
            format!("PHID-DSHB-1 dashboard:name \"Team\" \"Team 2\" PHID-USER-bob {WEB_SOURCE}"),
            format!(
                "PHID-DSHB-1 dashboard:icon \"fa-dashboard\" \"fa-home\" PHID-USER-bob \
                 {WEB_SOURCE}"
            ),
            format!(
                "PHID-DSHB-1 dashboard:layoutmode null \"layout-mode-half-and-half\" \
                 PHID-USER-bob {WEB_SOURCE}"
            ),
        ]
    );
    assert_eq!(
        layout_config(&test_db).await,
        r#"{"layoutMode":"layout-mode-half-and-half"}"#
    );
    let response = post(
        &test_db,
        "/dashboard/edit/1/",
        &form("Team 2", "fa-home", "layout-mode-half-and-half"),
    )
    .await;
    // Without effect: saved all the same, without a transaction.
    assert_eq!(
        location(&response),
        "http://phabricator.test/dashboard/view/1/"
    );
    assert_eq!(
        transactions(&test_db, "dashboard_transaction").await.len(),
        3
    );

    // Adding a panel.
    let (status, body) = page(
        &test_db,
        "/dashboard/adjust/add/?contextPHID=PHID-DSHB-1&columnKey=right",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Add Panel"), "{body}");
    assert!(
        body.contains("name=\"columnKey\" value=\"right\""),
        "{body}"
    );
    let adding = [("contextPHID", "PHID-DSHB-1"), ("columnKey", "right")];
    let mut typed = adding.to_vec();
    typed.push(("rust.panel", "W1"));
    let response = post(&test_db, "/dashboard/adjust/add/", &typed).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_of(response).await;
    assert!(
        body.contains("name=\"panelPHIDs[]\" value=\"PHID-DSHP-1\""),
        "{body}"
    );
    let mut chosen = adding.to_vec();
    chosen.push(("panelPHIDs[]", "PHID-DSHP-1"));
    let response = post(&test_db, "/dashboard/adjust/add/", &chosen).await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/dashboard/view/1/"
    );
    let config: serde_json::Value = serde_json::from_str(&layout_config(&test_db).await).unwrap();
    assert_eq!(config["panels"][0]["panelPHID"], "PHID-DSHP-1");
    assert_eq!(config["panels"][0]["columnKey"], "right");
    assert_eq!(config["panels"][0]["panelKey"].as_str().unwrap().len(), 8);
    assert_eq!(
        fallback_reason(&post(&test_db, "/dashboard/adjust/add/", &adding).await),
        "add dialogs without a panel"
    );

    // Removing and moving panels.
    test_db
        .execute(
            "UPDATE `{ns}_dashboard`.dashboard SET layoutConfig = \
             '{\"layoutMode\":\"layout-mode-half-and-half\",\"panels\":[\
             {\"panelKey\":\"a\",\"panelPHID\":\"PHID-DSHP-1\",\"columnKey\":\"left\"},\
             {\"panelKey\":\"b\",\"panelPHID\":\"PHID-DSHP-3\",\"columnKey\":\"right\"},\
             {\"panelKey\":\"c\",\"panelPHID\":\"PHID-DSHP-2\",\"columnKey\":\"nowhere\"}]}' \
             WHERE id = 1",
        )
        .await;
    let (status, body) = page(
        &test_db,
        "/dashboard/adjust/remove/?contextPHID=PHID-DSHB-1&panelKey=a",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains("Remove panel W1 Welcome from dashboard Team 2?"),
        "{body}"
    );
    let (status, _) = page(
        &test_db,
        "/dashboard/adjust/remove/?contextPHID=PHID-DSHB-1&panelKey=zz",
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let response = post(
        &test_db,
        "/dashboard/adjust/remove/",
        &[("contextPHID", "PHID-DSHB-1"), ("panelKey", "a")],
    )
    .await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/dashboard/view/1/"
    );
    // The panel of an unknown column was placed in the first one.
    assert_eq!(
        layout_config(&test_db).await,
        r#"{"layoutMode":"layout-mode-half-and-half","panels":[{"panelKey":"b","panelPHID":"PHID-DSHP-3","columnKey":"right"},{"panelKey":"c","panelPHID":"PHID-DSHP-2","columnKey":"left"}]}"#
    );
    let response = post(
        &test_db,
        "/dashboard/adjust/move/",
        &[
            ("contextPHID", "PHID-DSHB-1"),
            ("panelKey", "b"),
            ("columnKey", "left"),
            ("afterKey", "c"),
        ],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        body_of(response).await,
        r#"for (;;);{"error":null,"payload":[]}"#
    );
    assert_eq!(
        layout_config(&test_db).await,
        r#"{"layoutMode":"layout-mode-half-and-half","panels":[{"panelKey":"c","panelPHID":"PHID-DSHP-2","columnKey":"left"},{"panelKey":"b","panelPHID":"PHID-DSHP-3","columnKey":"left"}]}"#
    );
    let response = post(
        &test_db,
        "/dashboard/adjust/move/",
        &[("contextPHID", "PHID-DSHB-1"), ("panelKey", "b")],
    )
    .await;
    assert_eq!(fallback_reason(&response), "moves without a column");

    // Tabs.
    test_db
        .execute(
            "INSERT INTO `{ns}_dashboard`.dashboard_panel (id, phid, name, viewPolicy, \
               editPolicy, panelType, authorPHID, isArchived, properties, dateCreated, \
               dateModified) VALUES \
             (5, 'PHID-DSHP-5', 'Tabbed', 'users', 'users', 'tabs', 'PHID-USER-bob', 0, \
               '{\"config\":[{\"name\":\"One\",\"panelID\":1},{\"name\":\"Two\",\"panelID\":3}]}', \
               5, 5)",
        )
        .await;
    let (status, _) = page(&test_db, "/dashboard/panel/tabs/1/remove/?target=0").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, body) = page(&test_db, "/dashboard/panel/tabs/5/remove/?target=7").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Target Tab Not Found"), "{body}");
    let (status, body) = page(&test_db, "/dashboard/panel/tabs/5/move/?target=0&move=next").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("This is already the first tab."), "{body}");
    let (status, body) = page(
        &test_db,
        "/dashboard/panel/tabs/5/move/?target=1&after=0&move=prev",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Move this tab to the left?"), "{body}");
    let response = post(
        &test_db,
        "/dashboard/panel/tabs/5/rename/",
        &[("target", "1"), ("name", "Deux")],
    )
    .await;
    assert_eq!(location(&response), "http://phabricator.test/W5");
    assert_eq!(
        panel_properties(&test_db, 5).await,
        r#"{"config":[{"name":"One","panelID":1},{"name":"Deux","panelID":3}]}"#
    );
    let response = post(
        &test_db,
        "/dashboard/panel/tabs/5/move/",
        &[
            ("target", "1"),
            ("after", "0"),
            ("move", "prev"),
            ("contextPHID", "PHID-DSHB-1"),
        ],
    )
    .await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/dashboard/view/1/"
    );
    assert_eq!(
        panel_properties(&test_db, 5).await,
        r#"{"config":{"1":{"name":"Deux","panelID":3},"0":{"name":"One","panelID":1}}}"#
    );
    let response = post(
        &test_db,
        "/dashboard/panel/tabs/5/remove/",
        &[("target", "0")],
    )
    .await;
    assert_eq!(location(&response), "http://phabricator.test/W5");
    let response = post(
        &test_db,
        "/dashboard/panel/tabs/5/add/",
        &[("panelPHID[]", "PHID-DSHP-1")],
    )
    .await;
    assert_eq!(location(&response), "http://phabricator.test/W5");
    assert_eq!(
        panel_properties(&test_db, 5).await,
        r#"{"config":{"1":{"name":"Deux","panelID":3},"2":{"name":null,"panelID":"1"}}}"#
    );
    let tabs = transactions(&test_db, "dashboard_paneltransaction").await;
    assert_eq!(tabs.len(), 4, "{tabs:?}");
    assert!(
        tabs[0].starts_with(
            "PHID-DSHP-5 tabs.tabs [{\"name\":\"One\",\"panelID\":1},{\"name\":\"Two\",\
             \"panelID\":3}] [{\"name\":\"One\",\"panelID\":1},{\"name\":\"Deux\",\
             \"panelID\":3}] PHID-USER-bob"
        ),
        "{tabs:?}"
    );
    let response = post(
        &test_db,
        "/dashboard/panel/tabs/5/remove/",
        &[("target", "0")],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(body_of(response).await.contains("Target Tab Not Found"));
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

#[tokio::test]
async fn dashboards_are_installed_on_menus_from_the_web() {
    let Some(test_db) = setup().await else {
        return;
    };
    // The dialogs in the modern style: their texts, links and buttons.
    for (path, expected) in [
        (
            "/dashboard/install/1/",
            &[
                "<h1 id=\"dialog-title\">Add Dashboard to Menu</h1>",
                "<a href=\"/dashboard/install/1/home/\">Add to Home Page Menu</a>",
                "<a href=\"/dashboard/install/1/project/\">",
                "<a href=\"/dashboard/view/1/\">Cancel</a>",
            ][..],
        ),
        (
            "/dashboard/install/1/home/",
            &[
                "<h1 id=\"dialog-title\">Add Dashboard to Home Menu</h1>",
                "<a href=\"/dashboard/install/1/home/personal/\">",
                "<a href=\"/dashboard/install/1/home/global/\">",
            ][..],
        ),
        (
            "/dashboard/install/1/home/personal/",
            &[
                "<h1 id=\"dialog-title\">Add Dashboard to Personal Home Page</h1>",
                "Team",
                "name=\"__csrf__\"",
                "<button type=\"submit\">",
            ][..],
        ),
        (
            "/dashboard/install/1/project/",
            &[
                "<h1 id=\"dialog-title\">Add Dashboard to Project Menu</h1>",
                "name=\"target\" value=\"\"",
                "<input type=\"hidden\" name=\"pick\" value=\"1\">",
            ][..],
        ),
    ] {
        let (status, body) = page(&test_db, path).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "{path}: {:?}",
            fallback_reason(&get(&test_db, path).await)
        );
        for expected in expected {
            assert!(body.contains(expected), "{path}: {expected}\n{body}");
        }
    }
    // An object which doesn't exist: PHP's error, nothing written.
    let response = post(
        &test_db,
        "/dashboard/install/1/project/",
        &[("target", "999")],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(
        String::from_utf8_lossy(&body).contains("<li>Choose a valid object.</li>"),
        "{}",
        String::from_utf8_lossy(&body)
    );
    let response = post(&test_db, "/dashboard/install/1/home/personal/", &[]).await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/home/menu/view/4/"
    );
    // Bob can't edit portal 2, nor the global home menu: PHP's dialogs
    // (refusals, the confirmation of portal 1), nothing written.
    for (path, expected) in [
        (
            "/dashboard/install/1/portal/2/",
            "<li>You do not have permission to edit the selected object.",
        ),
        (
            "/dashboard/install/1/home/global/",
            "<h1 id=\"dialog-title\">No Permission</h1>",
        ),
        (
            "/dashboard/install/1/portal/1/",
            "<input type=\"hidden\" name=\"confirm\" value=\"1\">",
        ),
    ] {
        let response = post(&test_db, path, &[]).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = String::from_utf8_lossy(&body);
        assert!(body.contains(expected), "{path}: {body}");
    }
    let confirmed = [("confirm", "1"), ("target", "PHID-PRTL-1")];
    let response = post(&test_db, "/dashboard/install/2/portal/", &confirmed).await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/portal/view/1/view/5/"
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', id, profilePHID, menuItemKey, IFNULL(builtinKey, '-'), \
               IFNULL(menuItemOrder, '-'), visibility, IFNULL(customPHID, '-'), \
               menuItemProperties) AS line \
             FROM `{ns}_search`.search_profilepanelconfiguration WHERE id > 3 ORDER BY id",
        )
        .await,
        [
            "4 PHID-APPS-PhabricatorHomeApplication dashboard - - visible PHID-USER-bob \
             {\"dashboardPHID\":\"PHID-DSHB-1\"}",
            "5 PHID-PRTL-1 dashboard - - visible - {\"dashboardPHID\":\"PHID-DSHB-2\"}",
        ]
    );
    // No transaction, one publish task each.
    assert_eq!(item_transactions(&test_db).await, Vec::<String>::new());
    assert_eq!(
        lines(
            &test_db,
            "SELECT CAST(COUNT(*) AS CHAR) AS line FROM `{ns}_worker`.worker_activetask",
        )
        .await,
        ["2"]
    );
    test_db.drop_databases().await;
}

/// `wip/dashboards-tail-2`: portals are created from the web, at
/// `/portal/edit/` and at the builtin form's URI (the form's action
/// there), with `initializeNewPortal()`'s defaults (the most open view
/// policy, editable by all users); dashboards from their builtin form's
/// URI too.
#[tokio::test]
async fn portals_are_created_from_the_web() {
    let Some(test_db) = setup().await else {
        return;
    };
    // The modern style's form is PHP's (the Phabricator style's are in
    // `styles.rs`); the dashboards' posts to their builtin form's URI.
    assert_eq!(
        fallback_reason(&get(&test_db, "/portal/edit/").await),
        "the modern portal form"
    );
    let (status, body) = page(&test_db, "/dashboard/edit/form/default/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains(r#"action="/dashboard/edit/form/default/""#),
        "{body}"
    );
    let form = [
        ("editEngine", "true"),
        ("name", "Team"),
        ("policy.view", "users"),
        ("policy.edit", "users"),
    ];
    let response = post(&test_db, "/portal/edit/form/default/", &form).await;
    let id = lines(
        &test_db,
        "SELECT CAST(MAX(id) AS CHAR) AS line FROM `{ns}_dashboard`.dashboard_portal",
    )
    .await
    .remove(0);
    assert_eq!(
        location(&response),
        format!("http://phabricator.test/portal/view/{id}/")
    );
    assert_eq!(
        lines(
            &test_db,
            &format!(
                "SELECT CONCAT_WS(' ', name, viewPolicy, editPolicy, status, properties) AS line \
                 FROM `{{ns}}_dashboard`.dashboard_portal WHERE id = {id}"
            ),
        )
        .await,
        ["Team users users active []"]
    );
    // `core:create`, the name, then the policies, both the form's
    // defaults.
    let rows = lines(
        &test_db,
        "SELECT CONCAT_WS(' ', transactionType, oldValue, newValue, metadata) AS line \
         FROM `{ns}_dashboard`.dashboard_portaltransaction ORDER BY id",
    )
    .await;
    assert_eq!(rows.len(), 4, "{rows:?}");
    assert!(rows[0].starts_with("core:create null null"), "{rows:?}");
    assert!(rows[1].starts_with("name \"\" \"Team\""), "{rows:?}");
    assert!(rows[2].contains("\"core.default\":true"), "{rows:?}");
    assert!(rows[3].contains("\"core.default\":true"), "{rows:?}");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn dashboards_and_panels_are_created_from_the_web() {
    let Some(test_db) = setup().await else {
        return;
    };
    let (status, body) = page(&test_db, "/dashboard/edit/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Create Dashboard"), "{body}");
    assert_eq!(
        fallback_reason(&get(&test_db, "/dashboard/edit/?template=1").await),
        "edit forms with parameters"
    );
    let form = [
        ("editEngine", "true"),
        ("name", "New"),
        ("icon", "fa-dashboard"),
        ("layout", "layout-mode-full"),
        ("policy.view", "users"),
        ("policy.edit", "PHID-USER-bob"),
    ];
    let mut admin_only = form.to_vec();
    admin_only[5] = ("policy.edit", "admin");
    assert_eq!(
        fallback_reason(&post(&test_db, "/dashboard/edit/", &admin_only).await),
        "policies Rust doesn't set"
    );
    let response = post(&test_db, "/dashboard/edit/", &form).await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/dashboard/view/3/"
    );
    // `core:create`, the name, the layout mode, then the policies (the
    // defaults); the icon is the one new dashboards have.
    let rows = lines(
        &test_db,
        "SELECT CONCAT_WS(' ', transactionType, oldValue, newValue, metadata) AS line \
         FROM `{ns}_dashboard`.dashboard_transaction ORDER BY id",
    )
    .await;
    assert_eq!(rows.len(), 5, "{rows:?}");
    assert!(rows[0].starts_with("core:create null null"), "{rows:?}");
    assert!(
        rows[1].starts_with("dashboard:name \"\" \"New\""),
        "{rows:?}"
    );
    assert!(
        rows[2].starts_with("dashboard:layoutmode null \"layout-mode-full\""),
        "{rows:?}"
    );
    assert!(rows[3].contains("\"core.default\":true"), "{rows:?}");
    assert!(rows[4].contains("\"core.default\":true"), "{rows:?}");
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', name, layoutConfig, status, authorPHID, icon) AS line \
             FROM `{ns}_dashboard`.dashboard WHERE id = 3",
        )
        .await,
        [r#"New {"layoutMode":"layout-mode-full"} active PHID-USER-bob fa-dashboard"#]
    );

    // Panels: the type chooser and query panels go to PHP; a text panel
    // on dashboard 3 goes in its first column.
    let (status, body) = page(&test_db, "/dashboard/panel/edit/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains(r#"<a href="/dashboard/panel/edit/?panelType=query">Query Panel</a>"#),
        "{body}"
    );
    let (status, body) = page(&test_db, "/dashboard/panel/edit/?panelType=query").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains(r#"name="limit""#), "{body}");
    assert_eq!(
        fallback_reason(
            &get(
                &test_db,
                "/dashboard/panel/edit/?panelType=text&contextPHID=PHID-DSHP-1"
            )
            .await
        ),
        "contexts which aren't dashboards"
    );
    let phid = lines(
        &test_db,
        "SELECT phid AS line FROM `{ns}_dashboard`.dashboard WHERE id = 3",
    )
    .await
    .remove(0);
    let path = format!("/dashboard/panel/edit/?panelType=text&contextPHID={phid}");
    assert_eq!(
        fallback_reason(&get(&test_db, &format!("{path}&columnKey=x")).await),
        "columns the dashboard doesn't have"
    );
    let (status, body) = page(&test_db, &path).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Create Dashboard Panel"), "{body}");
    let panel = [
        ("editEngine", "true"),
        ("name", "Notes"),
        ("text", "Plain"),
        ("text_metadata", "{}"),
        ("policy.view", "users"),
        ("policy.edit", "PHID-USER-bob"),
    ];
    let response = post(&test_db, &path, &panel).await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/dashboard/view/3/"
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', id, name, panelType, properties) AS line \
             FROM `{ns}_dashboard`.dashboard_panel WHERE id = 5",
        )
        .await,
        [r#"5 Notes text {"text":"Plain"}"#]
    );
    let layout = lines(
        &test_db,
        "SELECT layoutConfig AS line FROM `{ns}_dashboard`.dashboard WHERE id = 3",
    )
    .await
    .remove(0);
    assert!(layout.contains("\"columnKey\":\"main\""), "{layout}");
    let types = lines(
        &test_db,
        "SELECT transactionType AS line FROM `{ns}_dashboard`.dashboard_paneltransaction \
         ORDER BY id",
    )
    .await;
    assert_eq!(
        types,
        [
            "core:create",
            "dashpanel:name",
            "text.text",
            "core:view-policy",
            "core:edit-policy"
        ]
    );

    // A tab panel, on its own.
    let response = post(
        &test_db,
        "/dashboard/panel/edit/?panelType=tabs",
        &[
            ("editEngine", "true"),
            ("name", "Tabbed"),
            ("policy.view", "users"),
            ("policy.edit", "PHID-USER-bob"),
        ],
    )
    .await;
    assert_eq!(location(&response), "http://phabricator.test/W6");

    // A search query installed as a query panel on dashboard 1. In the
    // modern style, the dialog and its errors are Rust's dialog.
    let install = "/dashboard/panel/install/PhabricatorProjectSearchEngine/all/";
    for fields in [
        vec![("name", "0"), ("dashboardPHIDs[]", "PHID-DSHB-1")],
        vec![("name", "Projects")],
    ] {
        let response = post(&test_db, install, &fields).await;
        assert_eq!(response.status(), StatusCode::OK, "{fields:?}");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = String::from_utf8_lossy(&body);
        assert!(
            body.contains(r#"<ul class="errors" role="alert">"#),
            "{body}"
        );
    }
    for (fields, reason) in [
        (
            vec![("name", "Projects"), ("dashboardPHIDs[]", "PHID-DSHB-9")],
            "PHP's unhandled exceptions",
        ),
        (
            vec![
                ("name", "Projects"),
                ("engine", "NoSuchSearchEngine"),
                ("dashboardPHIDs[]", "PHID-DSHB-1"),
            ],
            "PHP's unhandled exceptions",
        ),
    ] {
        let response = post(&test_db, install, &fields).await;
        assert_eq!(fallback_reason(&response), reason, "{fields:?}");
    }
    let (status, body) = page(&test_db, install).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains(r#"name="dashboardPHIDs""#), "{body}");
    let response = post(
        &test_db,
        install,
        &[("name", "Projects"), ("dashboardPHIDs[]", "PHID-DSHB-1")],
    )
    .await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/dashboard/view/1/"
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', name, panelType, viewPolicy, editPolicy, properties) AS line \
             FROM `{ns}_dashboard`.dashboard_panel WHERE id = 7",
        )
        .await,
        [
            r#"Projects query users PHID-USER-bob {"class":"PhabricatorProjectSearchEngine","key":"all"}"#
        ]
    );
    let types = lines(
        &test_db,
        "SELECT CONCAT_WS(' ', transactionType, oldValue, newValue) AS line \
         FROM `{ns}_dashboard`.dashboard_paneltransaction WHERE objectPHID = \
           (SELECT phid FROM `{ns}_dashboard`.dashboard_panel WHERE id = 7) ORDER BY id",
    )
    .await;
    assert_eq!(
        types,
        [
            "query.application null \"PhabricatorProjectSearchEngine\"",
            "search.query null \"all\"",
            "dashpanel:name \"\" \"Projects\"",
        ]
    );
    assert!(
        layout_config(&test_db)
            .await
            .contains("\"columnKey\":\"main\"")
    );
    test_db.drop_databases().await;
}

/// Query panels: created with their engine, query and limit, edited, and
/// PHP's errors (on the modern style's form).
#[tokio::test]
async fn query_panels_are_created_and_edited_from_the_web() {
    let Some(test_db) = setup().await else {
        return;
    };
    let fields = |name: &'static str, class: &'static str, limit: &'static str| {
        vec![
            ("editEngine", "true"),
            ("name", name),
            ("class", class),
            ("key", "all"),
            ("limit", limit),
            ("policy.view", "users"),
            ("policy.edit", "users"),
        ]
    };
    let mut create = fields("Rules", "HeraldRuleSearchEngine", "10");
    create.push(("panelType", "query"));
    let response = post(&test_db, "/dashboard/panel/edit/", &create).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', name, panelType, properties) AS line \
             FROM `{ns}_dashboard`.dashboard_panel WHERE id = 5",
        )
        .await,
        [r#"Rules query {"class":"HeraldRuleSearchEngine","key":"all","limit":10}"#]
    );
    let response = post(
        &test_db,
        "/dashboard/panel/edit/2/",
        &fields("Queries", "PhabricatorProjectSearchEngine", "0"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', transactionType, oldValue, newValue) AS line \
             FROM `{ns}_dashboard`.dashboard_paneltransaction \
             WHERE objectPHID = 'PHID-DSHP-2' ORDER BY id",
        )
        .await,
        [r#"query.application "x" "PhabricatorProjectSearchEngine""#]
    );
    for pairs in [
        fields("Queries", "NoSuchEngine", ""),
        fields("Queries", "HeraldRuleSearchEngine", "-1"),
    ] {
        let response = post(&test_db, "/dashboard/panel/edit/2/", &pairs).await;
        assert_eq!(response.status(), StatusCode::OK, "{pairs:?}");
    }
    let pairs = fields("Queries", "HeraldRuleSearchEngine", "1e30");
    let response = post(&test_db, "/dashboard/panel/edit/2/", &pairs).await;
    assert_eq!(fallback_reason(&response), "limits PHP may read as floats");
    assert_eq!(
        lines(
            &test_db,
            "SELECT name AS line FROM `{ns}_dashboard`.dashboard_panel WHERE id = 2",
        )
        .await,
        ["Queries"]
    );
}

/// `wip/dashboards-tail-4`: the edit and create forms set project
/// policies the actor keeps their capability with (Bob is a member of
/// "Build", not of "Docs", which PHP refuses; members see their projects
/// whatever their view policy, as PHP's automatic capability says), and a view policy change of an object with attached
/// files whose secrets PHP scrambles goes to PHP.
#[tokio::test]
async fn project_policies_are_set_from_the_web() {
    let Some(test_db) = setup().await else {
        return;
    };
    test_db
        .execute(
            "INSERT INTO `{ns}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, isMembershipLocked, \
               icon, color, mailKey, primarySlug, parentProjectPHID, milestoneNumber, \
               hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
               projectPathKey, properties, subtype) VALUES \
             (1, 'Build', 'PHID-PROJ-build', 'PHID-USER-bob', 5, 5, '0', 'users', 'users', \
               'users', 0, 'project', 'blue', 'k', 'build', NULL, NULL, 0, 0, 0, 'aaaa', 0, \
               'aaaa', '[]', 'default'), \
             (2, 'Docs', 'PHID-PROJ-docs', 'PHID-USER-bob', 5, 5, '0', 'users', 'users', \
               'users', 0, 'project', 'blue', 'k', 'docs', NULL, NULL, 0, 0, 0, 'aaab', 0, \
               'aaab', '[]', 'default'); \
             INSERT INTO `{ns}_project`.edge (src, type, dst, dateCreated, seq) VALUES \
             ('PHID-PROJ-build', 60, 'PHID-USER-bob', 1, 0)",
        )
        .await;
    let form = |view: &'static str, edit: &'static str| {
        vec![
            ("editEngine", "true"),
            ("name", "Team"),
            ("icon", "fa-dashboard"),
            ("layout", "layout-mode-full"),
            ("policy.view", view),
            ("policy.edit", edit),
        ]
    };
    for (view, edit) in [("PHID-PROJ-docs", "users"), ("users", "PHID-PROJ-docs")] {
        let response = post(&test_db, "/dashboard/edit/1/", &form(view, edit)).await;
        assert_eq!(
            fallback_reason(&response),
            "policies Rust doesn't set",
            "{view} {edit}"
        );
    }
    let response = post(
        &test_db,
        "/dashboard/edit/1/",
        &form("PHID-PROJ-build", "PHID-PROJ-build"),
    )
    .await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/dashboard/view/1/"
    );
    assert_eq!(
        transactions(&test_db, "dashboard_transaction").await,
        [
            // The layout mode the dashboard didn't store yet.
            format!(
                "PHID-DSHB-1 dashboard:layoutmode null \"layout-mode-full\" PHID-USER-bob \
                 {WEB_SOURCE}"
            ),
            format!(
                "PHID-DSHB-1 core:view-policy \"users\" \"PHID-PROJ-build\" PHID-USER-bob \
                 {WEB_SOURCE}"
            ),
            format!(
                "PHID-DSHB-1 core:edit-policy \"users\" \"PHID-PROJ-build\" PHID-USER-bob \
                 {WEB_SOURCE}"
            ),
        ]
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', viewPolicy, editPolicy) AS line \
             FROM `{ns}_dashboard`.dashboard WHERE id = 1",
        )
        .await,
        ["PHID-PROJ-build PHID-PROJ-build"]
    );

    // Tags posted as a list and as the tokenizer's text input, which
    // browsers don't post: PHP keeps whichever came last.
    for tags in [
        [("projectPHIDs[]", "PHID-PROJ-build"), ("projectPHIDs", "")],
        [("projectPHIDs", ""), ("projectPHIDs[]", "PHID-PROJ-build")],
    ] {
        let mut fields = form("PHID-PROJ-build", "PHID-PROJ-build");
        fields.extend(tags);
        assert_eq!(
            fallback_reason(&post(&test_db, "/dashboard/edit/1/", &fields).await),
            "tags posted as a list and as text"
        );
    }

    // A panel and a portal.
    let response = post(
        &test_db,
        "/dashboard/panel/edit/1/",
        &panel_form(&[("policy.view", "PHID-PROJ-build")]),
    )
    .await;
    assert_eq!(location(&response), "http://phabricator.test/W1");
    let portal = [
        ("editEngine", "true"),
        ("name", "Home"),
        ("policy.view", "users"),
        ("policy.edit", "PHID-PROJ-build"),
    ];
    let response = post(&test_db, "/portal/edit/1/", &portal).await;
    assert_eq!(
        location(&response),
        "http://phabricator.test/portal/view/1/view/manage/"
    );

    // A new dashboard shared with the team.
    let create = [
        ("editEngine", "true"),
        ("name", "Shared"),
        ("icon", "fa-dashboard"),
        ("layout", "layout-mode-full"),
        ("policy.view", "PHID-PROJ-build"),
        ("policy.edit", "PHID-USER-bob"),
    ];
    let response = post(&test_db, "/dashboard/edit/", &create).await;
    assert!(
        location(&response).starts_with("http://phabricator.test/dashboard/view/"),
        "{:?}",
        response.headers().get(FALLBACK_HEADER)
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT viewPolicy AS line FROM `{ns}_dashboard`.dashboard WHERE name = 'Shared'",
        )
        .await,
        ["PHID-PROJ-build"]
    );

    // "Public" as a view policy of public installs only (PHP's policy
    // control doesn't offer it elsewhere, nor for editing).
    let public = panel_form(&[("policy.view", "public")]);
    assert_eq!(
        fallback_reason(&post(&test_db, "/dashboard/panel/edit/1/", &public).await),
        "policies Rust doesn't set"
    );
    let mut public_install = config();
    let mut values = Map::new();
    values.insert("policy.allow-public".to_owned(), json!(true));
    public_install.push_layer("public", values);
    let edit_public = panel_form(&[("policy.view", "users"), ("policy.edit", "public")]);
    assert_eq!(
        fallback_reason(
            &post_in(
                &test_db,
                "/dashboard/panel/edit/1/",
                &edit_public,
                public_install.clone()
            )
            .await
        ),
        "policies Rust doesn't set"
    );
    // Both policies "public": the view policy's check doesn't set the
    // edit policy (PHP forces it to all users).
    let both_public = panel_form(&[("policy.view", "public"), ("policy.edit", "public")]);
    assert_eq!(
        fallback_reason(
            &post_in(
                &test_db,
                "/dashboard/panel/edit/1/",
                &both_public,
                public_install.clone()
            )
            .await
        ),
        "policies Rust doesn't set"
    );
    let create_public = [
        ("editEngine", "true"),
        ("name", "Open"),
        ("icon", "fa-dashboard"),
        ("layout", "layout-mode-full"),
        ("policy.view", "public"),
        ("policy.edit", "public"),
    ];
    assert_eq!(
        fallback_reason(
            &post_in(
                &test_db,
                "/dashboard/edit/",
                &create_public,
                public_install.clone()
            )
            .await
        ),
        "policies Rust doesn't set"
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', viewPolicy, editPolicy) AS line \
             FROM `{ns}_dashboard`.dashboard_panel WHERE id = 1",
        )
        .await,
        ["PHID-PROJ-build users"]
    );
    let response = post_in(
        &test_db,
        "/dashboard/panel/edit/1/",
        &public,
        public_install,
    )
    .await;
    assert_eq!(location(&response), "http://phabricator.test/W1");
    assert_eq!(
        lines(
            &test_db,
            "SELECT viewPolicy AS line FROM `{ns}_dashboard`.dashboard_panel WHERE id = 1",
        )
        .await,
        ["public"]
    );

    // Attached files whose secrets a new view policy scrambles.
    test_db
        .execute(
            "INSERT INTO `{ns}_file`.file (id, phid, name, mimeType, byteSize, storageEngine, \
               storageFormat, storageHandle, dateCreated, dateModified, authorPHID, secretKey, \
               metadata, mailKey, viewPolicy, isPartial, isDeleted, ttl, isExplicitUpload) \
             VALUES (9, 'PHID-FILE-9', 'a.txt', 'text/plain', 1, 'blob', 'raw', '1', 1, 1, \
               'PHID-USER-bob', 'key9xxxxxxxxxxxxxxxx', '{}', 'k', 'PHID-USER-bob', 0, 0, \
               NULL, 1); \
             INSERT INTO `{ns}_file`.file_attachment (objectPHID, filePHID, attacherPHID, \
               attachmentMode, dateCreated, dateModified) VALUES \
             ('PHID-DSHP-1', 'PHID-FILE-9', NULL, 'attach', 1, 1)",
        )
        .await;
    let response = post(
        &test_db,
        "/dashboard/panel/edit/1/",
        &panel_form(&[("policy.view", "PHID-USER-bob")]),
    )
    .await;
    assert_eq!(
        fallback_reason(&response),
        "view policies of objects with files to scramble"
    );
    test_db.drop_databases().await;
}
