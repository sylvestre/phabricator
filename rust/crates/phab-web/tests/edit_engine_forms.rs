//! The pages which manage the forms of edit engines, against a test
//! database: the toggles, saving the builtin form, the order of the forms
//! and of their fields, the locks, and the edit form of forms.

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
/// Bob is an administrator; Alice isn't.
const BOB: (&str, &str) = ("PHID-USER-bob", "phsid=bob-token; phab_ui=rust");
const ALICE: (&str, &str) = ("PHID-USER-alice", "phsid=alice-token; phab_ui=rust");
const BASE: &str = "/transactions/editengine/differential.revision";

const DATABASES: &[&str] = &[
    "user",
    "policy",
    "spaces",
    "conduit",
    "auth",
    "herald",
    "worker",
    "search",
    "application",
    "project",
    "cache",
    "calendar",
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

/// Form 1 is a saved edit form of revisions which Alice can't see.
async fn setup() -> Option<TestDatabase> {
    let test_db = TestDatabase::create(DATABASES).await?;
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (id, phid, userName, realName, dateCreated, \
               dateModified, conduitCertificate, isSystemAgent, isDisabled, isAdmin, \
               isEmailVerified, isApproved, accountSecret, isEnrolledInMultiFactor, \
               isMailingList) VALUES \
             (1, 'PHID-USER-bob', 'bob', 'Bob', 1, 1, 'c', 0, 0, 1, 1, 1, '{secret}', 0, 0), \
             (2, 'PHID-USER-alice', 'alice', 'Alice', 1, 1, 'c', 0, 0, 0, 1, 1, '{secret}', 0, \
               0); \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, dateModified) \
             VALUES ('session.digest', '{DIGEST_KEY_HEX}', 1, 1), ('csrf', '6b3379', 1, 1), \
               ('csrf.alternate', '7c4480', 1, 1); \
             INSERT INTO `{{ns}}_user`.phabricator_session \
               (userPHID, type, sessionKey, sessionStart, sessionExpires, phid, isPartial, \
                highSecurityUntil) VALUES \
             ('PHID-USER-bob', 'web', '{bob}', 1699000000, {expires}, 'PHID-SSSN-1', 0, NULL), \
             ('PHID-USER-alice', 'web', '{alice}', 1699000000, {expires}, 'PHID-SSSN-2', 0, \
               NULL); \
             INSERT INTO `{{ns}}_search`.search_editengineconfiguration (id, phid, engineKey, \
               builtinKey, name, viewPolicy, properties, isDisabled, isDefault, dateCreated, \
               dateModified, isEdit, createOrder, editOrder, subtype) VALUES \
             (1, 'PHID-FORM-1', 'differential.revision', NULL, 'Security', 'admin', \
               '{{\"preamble\":\"Careful.\"}}', 0, 0, 5, 5, 1, 0, 0, 'default')",
            secret = ACCOUNT_SECRET,
            bob = session_key("bob-token"),
            alice = session_key("alice-token"),
            expires = NOW + 29 * 86_400,
        ))
        .await;
    Some(test_db)
}

async fn csrf_token(test_db: &TestDatabase, user: &str) -> String {
    let Outcome::Done(key) = csrf::load_key(test_db.database()).await.unwrap() else {
        panic!("no CSRF key");
    };
    let token = if user == BOB.0 {
        "bob-token"
    } else {
        "alice-token"
    };
    let secret = CsrfSecret::for_session(&Phid::new(user), ACCOUNT_SECRET, &session_key(token));
    csrf::new_token(&secret, &key, NOW).unwrap()
}

async fn send(test_db: &TestDatabase, request: Request<Body>) -> Response {
    send_with(test_db, config(), request).await
}

/// [`send()`] on an install with `config`.
async fn send_with(test_db: &TestDatabase, config: Config, request: Request<Body>) -> Response {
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

/// Posts a form as `user`, with `__form__` and a valid CSRF token.
async fn post(
    test_db: &TestDatabase,
    (user, cookie): (&str, &str),
    path: &str,
    pairs: &[(&str, &str)],
) -> Response {
    let token = csrf_token(test_db, user).await;
    let mut all = vec![("__form__", "1"), ("__csrf__", token.as_str())];
    all.extend_from_slice(pairs);
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(&all)
        .finish();
    let request = Request::post(path)
        .header(header::COOKIE, cookie)
        .header(header::HOST, "phabricator.test")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap();
    send(test_db, request).await
}

async fn get(test_db: &TestDatabase, (_, cookie): (&str, &str), path: &str) -> Response {
    let request = Request::get(path)
        .header(header::COOKIE, cookie)
        .header(header::HOST, "phabricator.test")
        .body(Body::empty())
        .unwrap();
    send(test_db, request).await
}

async fn body_of(response: Response) -> String {
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8_lossy(&body).into_owned()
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

/// The forms: ID, builtin key, name, view policy, flags, orders and
/// properties.
async fn forms(test_db: &TestDatabase) -> Vec<String> {
    lines(
        test_db,
        "SELECT CONCAT_WS(' ', id, engineKey, IFNULL(builtinKey, '-'), name, viewPolicy, \
           isDisabled, isDefault, isEdit, createOrder, editOrder, properties) AS line \
         FROM `{ns}_search`.search_editengineconfiguration ORDER BY id",
    )
    .await
}

/// The transactions of form `id`: type, values and metadata, without
/// the group ID.
async fn transactions(test_db: &TestDatabase, id: i64) -> Vec<String> {
    lines(
        test_db,
        &format!(
            "SELECT CONCAT_WS(' ', xaction.transactionType, xaction.oldValue, \
               xaction.newValue, xaction.metadata) AS line \
             FROM `{{ns}}_search`.search_editengineconfigurationtransaction xaction \
             JOIN `{{ns}}_search`.search_editengineconfiguration form \
               ON form.phid = xaction.objectPHID WHERE form.id = {id} ORDER BY xaction.id"
        ),
    )
    .await
    .into_iter()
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
async fn forms_of_edit_engines_are_managed_from_the_web() {
    let Some(test_db) = setup().await else {
        return;
    };

    // The dialogs; Alice may see the builtin form, not edit it.
    let body = body_of(get(&test_db, BOB, &format!("{BASE}/disable/default/")).await).await;
    assert!(body.contains("Disable this form?"), "{body}");
    let body = body_of(get(&test_db, BOB, &format!("{BASE}/defaultedit/1/")).await).await;
    assert!(body.contains("Unmark this form as an edit form?"), "{body}");
    let body = body_of(get(&test_db, ALICE, &format!("{BASE}/save/default/")).await).await;
    assert!(body.contains("Make this builtin form editable?"), "{body}");
    assert_eq!(
        get(&test_db, ALICE, &format!("{BASE}/disable/default/"))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&test_db, ALICE, &format!("{BASE}/disable/1/"))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&test_db, BOB, &format!("{BASE}/disable/9/"))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(&test_db, BOB, &format!("{BASE}/subtype/1/"))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fallback_reason(&get(&test_db, BOB, &format!("{BASE}/defaults/1/")).await),
        "the fields of the engine"
    );
    // The field dialogs, as the modern style's dialogs.
    for (path, expected) in [
        ("reorder/1/", r#"name="keyOrder""#),
        ("lock/1/", r#"name="locks[title]""#),
    ] {
        let response = get(&test_db, BOB, &format!("{BASE}/{path}")).await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "{path} {:?}",
            response.headers()
        );
        let page = body_of(response).await;
        assert!(page.contains(expected), "{path}: {page}");
    }
    assert_eq!(
        fallback_reason(&get(&test_db, BOB, "/transactions/editengine/nothing/disable/1/").await),
        "an edit engine not ported"
    );

    // Disabling the builtin form saves it.
    let view = |key: &str| format!("http://phabricator.test{BASE}/view/{key}/");
    assert_eq!(
        location(&post(&test_db, BOB, &format!("{BASE}/disable/default/"), &[]).await),
        view("default")
    );
    // The field order and locks of form 1.
    let order = [("keyOrder", "title, summary,testPlan")];
    assert_eq!(
        location(&post(&test_db, BOB, &format!("{BASE}/reorder/1/"), &order).await),
        view("1")
    );
    let locks = [("locks[title]", "locked"), ("locks[summary]", "hidden")];
    assert_eq!(
        location(&post(&test_db, BOB, &format!("{BASE}/lock/1/"), &locks).await),
        view("1")
    );
    let unusual = [("locks[]", "locked")];
    assert_eq!(
        fallback_reason(&post(&test_db, BOB, &format!("{BASE}/lock/1/"), &unusual).await),
        "unusual field locks"
    );
    // Reordering the edit forms: form 1 last, then the builtin one.
    let sort = [("formOrder", "default")];
    assert_eq!(
        location(&post(&test_db, BOB, &format!("{BASE}/sort/edit/"), &sort).await),
        "http://phabricator.test/transactions/editengine/differential.revision/"
    );
    assert_eq!(
        forms(&test_db).await,
        [
            "1 differential.revision - Security admin 0 0 1 0 2 \
             {\"preamble\":\"Careful.\",\"order\":[\"title\",\"summary\",\"testPlan\"],\
             \"locks\":{\"title\":\"locked\",\"summary\":\"hidden\"}}",
            "2 differential.revision default Create Revision users 1 1 1 0 1 []",
        ]
    );
    assert_eq!(
        transactions(&test_db, 2).await,
        [
            "editengine.config.disable 0 1 {}",
            "editengine.order.edit 0 1 {}",
        ]
    );
    assert_eq!(
        transactions(&test_db, 1).await,
        [
            r#"editengine.config.order [] ["title","summary","testPlan"] {}"#,
            r#"editengine.config.locks [] {"title":"locked","summary":"hidden"} {}"#,
            "editengine.order.edit 0 2 {}",
        ]
    );
    // Saving the builtin form again: it is editable already.
    let body = body_of(get(&test_db, BOB, &format!("{BASE}/save/default/")).await).await;
    assert!(body.contains("Already Editable"), "{body}");

    // A new form, then an edit of it.
    let body = body_of(get(&test_db, BOB, &format!("{BASE}/edit/")).await).await;
    assert!(body.contains("Create New Form"), "{body}");
    let form = |name: &'static str, preamble: &'static str| {
        vec![
            ("editEngine", "true"),
            ("name", name),
            ("preamble", preamble),
            ("preamble_metadata", "{}"),
            ("policy.view", "users"),
        ]
    };
    assert_eq!(
        location(&post(&test_db, BOB, &format!("{BASE}/edit/"), &form("Quick", "")).await),
        view("3")
    );
    let body = body_of(get(&test_db, BOB, &format!("{BASE}/edit/3/")).await).await;
    assert!(body.contains("Edit Form 3: Quick"), "{body}");
    assert_eq!(
        location(
            &post(
                &test_db,
                BOB,
                &format!("{BASE}/edit/3/"),
                &form("Quicker", "Be brief.")
            )
            .await
        ),
        view("3")
    );
    let created = r#""core.create":true"#;
    assert_eq!(
        transactions(&test_db, 3).await,
        [
            format!("core:create null null {{{created}}}"),
            format!(r#"editengine.config.name null "Quick" {{{created}}}"#),
            format!(r#"editengine.config.preamble null "" {{"remarkup.control":[],{created}}}"#),
            format!(r#"core:view-policy null "users" {{"core.default":true,{created}}}"#),
            r#"editengine.config.name "Quick" "Quicker" {}"#.to_owned(),
            r#"editengine.config.preamble "" "Be brief." {"remarkup.control":[]}"#.to_owned(),
        ]
    );
    assert_eq!(
        forms(&test_db).await[2],
        "3 differential.revision - Quicker users 0 0 0 0 0 {\"preamble\":\"Be brief.\"}"
    );
    // What PHP refuses or may write otherwise.
    let response = post(&test_db, BOB, &format!("{BASE}/edit/"), &form("", "")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = body_of(response).await;
    assert!(page.contains("<li>Form name is required.</li>"), "{page}");
    // Mentioned users are PHP's (revisions get mention edges, which the
    // parity corpus checks: this database has no Differential tables).
    let fields = form("Mention", "Ask @bob about D1.");
    assert_eq!(
        fallback_reason(&post(&test_db, BOB, &format!("{BASE}/edit/"), &fields).await),
        "preambles which may reference objects"
    );
    // A new form with another policy: its transaction isn't a default
    // one. Unknown policies are PHP's.
    let mut unknown = form("Admins", "");
    unknown[4] = ("policy.view", "obj.subscriptions.subscribers");
    assert_eq!(
        fallback_reason(&post(&test_db, BOB, &format!("{BASE}/edit/"), &unknown).await),
        "policies not ported"
    );
    let mut admin_only = form("Admins", "");
    admin_only[4] = ("policy.view", "admin");
    let response = post(&test_db, BOB, &format!("{BASE}/edit/"), &admin_only).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        forms(&test_db).await[3],
        "4 differential.revision - Admins admin 0 0 0 0 0 {\"preamble\":\"\"}"
    );
    assert_eq!(
        get(&test_db, ALICE, &format!("{BASE}/edit/"))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    // The subtype of the builtin project form: the only one there is.
    let projects = "/transactions/editengine/projects.project/subtype/default/";
    assert_eq!(
        fallback_reason(&post(&test_db, BOB, projects, &[("subtype", "bug")]).await),
        "PHP's unhandled exceptions"
    );
    assert_eq!(
        location(&post(&test_db, BOB, projects, &[("subtype", "default")]).await),
        "http://phabricator.test/transactions/editengine/projects.project/view/default/"
    );
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', id, builtinKey, subtype) AS line \
             FROM `{ns}_search`.search_editengineconfiguration \
             WHERE engineKey = 'projects.project'"
        )
        .await,
        ["5 default default"]
    );
    assert_eq!(transactions(&test_db, 5).await, Vec::<String>::new());

    // One publish task per edit.
    let tasks = lines(
        &test_db,
        "SELECT CAST(COUNT(*) AS CHAR) AS line FROM `{ns}_worker`.worker_activetask",
    )
    .await;
    assert_eq!(tasks, ["9"]);

    test_db.drop_databases().await;
}

/// A workflow request (`JX.Workflow`) as `user`: the dialog it opens, or
/// with `form` its form's post, with a valid CSRF token unless `csrf`
/// gives one.
async fn workflow(
    test_db: &TestDatabase,
    (user, cookie): (&str, &str),
    path: &str,
    (form, csrf, pairs): (bool, Option<&str>, &[(&str, &str)]),
) -> Response {
    let token = csrf_token(test_db, user).await;
    let mut all = vec![
        ("__wflow__", "true"),
        ("__ajax__", "true"),
        ("__metablock__", "1"),
    ];
    if form {
        all.push(("__form__", "1"));
        all.push(("__csrf__", csrf.unwrap_or(&token)));
    }
    all.extend_from_slice(pairs);
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(&all)
        .finish();
    let request = Request::post(path)
        .header(header::COOKIE, cookie)
        .header(header::HOST, "phabricator.test")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap();
    send(test_db, request).await
}

#[tokio::test]
async fn edit_engine_dialogs_answer_workflow_requests() {
    let Some(test_db) = setup().await else {
        return;
    };
    let open = (false, None, &[][..]);

    // The dialogs the form's page opens.
    let response = workflow(&test_db, BOB, &format!("{BASE}/disable/1/"), open).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_of(response).await;
    assert!(body.starts_with("for (;;);{\"error\":null"), "{body}");
    assert!(body.contains("Disable this form?"), "{body}");
    assert!(body.contains("aphront-dialog-view-standalone"), "{body}");
    let body = body_of(workflow(&test_db, BOB, &format!("{BASE}/reorder/1/"), open).await).await;
    assert!(body.contains("Reorder Fields"), "{body}");
    assert!(body.contains("phui-oi-grippable"), "{body}");
    assert!(body.contains("editengine-reorder-fields"), "{body}");
    // The fixed fields aren't listed, the preamble's instructions neither.
    assert!(body.contains("value=\\\"title, author, summary"), "{body}");
    assert!(!body.contains("config.preamble"), "{body}");
    let body = body_of(workflow(&test_db, BOB, &format!("{BASE}/lock/1/"), open).await).await;
    assert!(body.contains("Lock \\/ Hide Fields"), "{body}");
    assert!(body.contains("locks[title]"), "{body}");
    let body = body_of(workflow(&test_db, BOB, &format!("{BASE}/sort/edit/"), open).await).await;
    assert!(body.contains("editengine-form-config"), "{body}");
    // Alice can't see form 1: PHP's refusal.
    assert_eq!(
        fallback_reason(&workflow(&test_db, ALICE, &format!("{BASE}/disable/1/"), open).await),
        "the refusals of an edit engine dialog"
    );

    // The posts of the dialogs' forms.
    let response = workflow(
        &test_db,
        BOB,
        &format!("{BASE}/lock/1/"),
        (true, Some("nope"), &[("locks[title]", "locked")]),
    )
    .await;
    assert_eq!(fallback_reason(&response), "invalid CSRF tokens");
    let response = workflow(
        &test_db,
        BOB,
        &format!("{BASE}/lock/1/"),
        (true, None, &[("locks[title]", "locked")]),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        body_of(response).await,
        "for (;;);{\"error\":null,\"payload\":{\"redirect\":\"http:\\/\\/phabricator.test\\/\
         transactions\\/editengine\\/differential.revision\\/view\\/1\\/\",\"close\":null}}"
    );
    let response = workflow(
        &test_db,
        BOB,
        &format!("{BASE}/disable/1/"),
        (true, None, &[]),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        forms(&test_db).await,
        ["1 differential.revision - Security admin 1 0 1 0 0 \
          {\"preamble\":\"Careful.\",\"locks\":{\"title\":\"locked\"}}"]
    );

    test_db.drop_databases().await;
}

/// The dialogs of the builtin form of calendar events (a prototype), as
/// the workflow of its page opens them.
#[tokio::test]
async fn calendar_event_forms_list_their_fields() {
    let Some(test_db) = setup().await else {
        return;
    };
    let mut config = config();
    let mut values = Map::new();
    values.insert("phabricator.show-prototypes".to_owned(), json!(true));
    config.push_layer("prototypes", values);
    let token = csrf_token(&test_db, BOB.0).await;
    let open = |path: &str| {
        let body = form_urlencoded::Serializer::new(String::new())
            .extend_pairs([
                ("__wflow__", "true"),
                ("__ajax__", "true"),
                ("__metablock__", "1"),
                ("__csrf__", token.as_str()),
            ])
            .finish();
        Request::post(path)
            .header(header::COOKIE, BOB.1)
            .header(header::HOST, "phabricator.test")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap()
    };
    let base = "/transactions/editengine/calendar.event";
    let response = send_with(
        &test_db,
        config.clone(),
        open(&format!("{base}/reorder/default/")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_of(response).await;
    assert!(body.contains("Reorder Fields"), "{body}");
    // The space is fixed; the host and "Cancelled" aren't form fields.
    assert!(
        body.contains(
            "value=\\\"name, isAllDay, start, end, inviteePHIDs, description, icon, isRecurring, \
             frequency, until, policy.view, policy.edit, projectPHIDs, subscriberPHIDs\\\""
        ),
        "{body}"
    );
    let response = send_with(
        &test_db,
        config.clone(),
        open(&format!("{base}/lock/default/")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_of(response).await;
    assert!(body.contains("Lock \\/ Hide Fields"), "{body}");
    // The lockable fields only.
    for lockable in [
        "name",
        "description",
        "icon",
        "policy.view",
        "subscriberPHIDs",
    ] {
        assert!(
            body.contains(&format!("locks[{lockable}]")),
            "{lockable} {body}"
        );
    }
    for fixed in ["isAllDay", "start", "inviteePHIDs", "isRecurring", "until"] {
        assert!(!body.contains(&format!("locks[{fixed}]")), "{fixed} {body}");
    }
    // The defaults' post of a saved form is PHP's, and writes nothing.
    test_db
        .execute(
            "INSERT INTO `{ns}_search`.search_editengineconfiguration (id, phid, engineKey, \
               builtinKey, name, viewPolicy, properties, isDisabled, isDefault, dateCreated, \
               dateModified, isEdit, createOrder, editOrder, subtype) VALUES \
             (2, 'PHID-FORM-2', 'calendar.event', NULL, 'Team events', 'users', '[]', 0, 0, \
               5, 5, 0, 0, 0, 'default')",
        )
        .await;
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs([
            ("__form__", "1"),
            ("__csrf__", token.as_str()),
            ("title", "x"),
        ])
        .finish();
    let request = Request::post(format!("{base}/defaults/2/"))
        .header(header::COOKIE, BOB.1)
        .header(header::HOST, "phabricator.test")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap();
    let response = send_with(&test_db, config.clone(), request).await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    assert_eq!(transactions(&test_db, 2).await, Vec::<String>::new());
    let all = lines(
        &test_db,
        "SELECT CAST(COUNT(*) AS CHAR) AS line \
         FROM `{ns}_search`.search_editengineconfigurationtransaction",
    )
    .await;
    assert_eq!(all, ["0"]);
    // Without prototypes, Calendar isn't installed: PHP's 404, the page's
    // as Rust's, the workflow's dialog as PHP's (as for every engine of an
    // application the viewer doesn't have).
    for page in ["lock", "reorder"] {
        let response = send(&test_db, open(&format!("{base}/{page}/default/"))).await;
        assert_eq!(
            fallback_reason(&response),
            "workflow requests PHP answers with an error",
            "{page}"
        );
        let response = get(&test_db, BOB, &format!("{base}/{page}/default/")).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{page}");
    }

    test_db.drop_databases().await;
}

#[tokio::test]
async fn create_refusals_forms_of_forms_and_saved_searches_of_edit_engines() {
    let Some(test_db) = setup().await else {
        return;
    };
    let config_engine = "/transactions/editengine/transactions.editengine.config";

    // "No Create Permission", which the lists link to.
    let response = get(&test_db, ALICE, &format!("{BASE}/edit/nocreate/")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_of(response).await;
    assert!(
        body.contains("You do not have permission to create these objects."),
        "{body}"
    );
    assert!(body.contains("No Create Permission"), "{body}");
    // The other actions of the edit page stay PHP's.
    assert_eq!(
        fallback_reason(&get(&test_db, BOB, &format!("{BASE}/edit/parameters/")).await),
        "the edit actions of the form engine"
    );

    // The form of forms, by its form's key: only "default" exists.
    let response = get(
        &test_db,
        BOB,
        &format!("{config_engine}/edit/form/default/"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_of(response).await;
    assert!(
        body.contains(
            "action=\"/transactions/editengine/transactions.editengine.config/edit/form/default/\""
        ),
        "{body}"
    );
    let response = get(&test_db, BOB, &format!("{config_engine}/edit/form/other/")).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    // Alice can't create forms: the policy exception of no object.
    let body = body_of(
        get(
            &test_db,
            ALICE,
            &format!("{config_engine}/edit/form/default/"),
        )
        .await,
    )
    .await;
    assert!(body.contains("Unknown Object (????)"), "{body}");
    assert!(
        body.contains("You do not have permission to edit this object."),
        "{body}"
    );

    // The advanced searches save their empty query, as PHP does (in the
    // Phabricator style: the modern one leaves them to PHP). The page
    // itself needs the profile images PHP caches, which this database
    // doesn't have (page-compare checks it on copies).
    let alice = (
        ALICE.0,
        "phsid=alice-token; phab_ui=rust; phab_style=phabricator",
    );
    for path in [
        "/transactions/editengine/query/advanced/",
        &format!("{BASE}/query/advanced/"),
        &format!("{BASE}/query/edit/"),
    ] {
        let response = get(&test_db, alice, path).await;
        assert_eq!(
            fallback_reason(&response),
            "profile images PHP must cache",
            "{path}"
        );
    }
    assert_eq!(
        lines(
            &test_db,
            "SELECT CONCAT_WS(' ', engineClassName, queryKey) AS line \
             FROM `{ns}_search`.search_savedquery ORDER BY id",
        )
        .await,
        [
            "PhabricatorEditEngineSearchEngine 2c8X5RNC..3A",
            "PhabricatorEditEngineConfigurationSearchEngine ow25udinxzSE",
        ]
    );

    test_db.drop_databases().await;
}

#[tokio::test]
async fn form_previews_and_defaults_forms() {
    let Some(test_db) = setup().await else {
        return;
    };
    let alice = (
        ALICE.0,
        "phsid=alice-token; phab_ui=rust; phab_style=phabricator",
    );
    let bob = (
        BOB.0,
        "phsid=bob-token; phab_ui=rust; phab_style=phabricator",
    );
    // The pages draw their fields, then need the profile images PHP
    // caches, which this database doesn't have (page-compare checks the
    // pages on copies).
    let drawn = "profile images PHP must cache";
    for path in [
        "/transactions/editengine/files.file/view/default/",
        "/transactions/editengine/projects.project/view/default/",
        "/transactions/editengine/transactions.editengine.config/view/default/",
        "/transactions/editengine/differential.revision/view/default/",
    ] {
        assert_eq!(
            fallback_reason(&get(&test_db, alice, path).await),
            drawn,
            "{path}"
        );
    }
    assert_eq!(
        fallback_reason(&get(&test_db, bob, &format!("{BASE}/view/1/")).await),
        "forms with a preamble"
    );
    // Alice can't see form 1, and form 9 doesn't exist: PHP's policy
    // exception and 404 page (the Phabricator style's).
    for id in [1, 9] {
        assert_eq!(
            get(&test_db, alice, &format!("{BASE}/view/{id}/"))
                .await
                .status(),
            StatusCode::MISDIRECTED_REQUEST
        );
    }
    // The modern style is PHP's.
    assert_eq!(
        fallback_reason(
            &get(
                &test_db,
                ALICE,
                "/transactions/editengine/files.file/view/default/"
            )
            .await
        ),
        "the modern style of form previews"
    );

    // The defaults form, for those who may edit the form.
    for path in [
        "/transactions/editengine/files.file/defaults/default/",
        &format!("{BASE}/defaults/1/"),
    ] {
        // The chrome of an administrator asks for setup issues first.
        assert_eq!(
            fallback_reason(&get(&test_db, bob, path).await),
            "setup issues PHP hasn't recorded",
            "{path}"
        );
    }
    assert_eq!(
        fallback_reason(&get(&test_db, BOB, &format!("{BASE}/defaults/1/")).await),
        "the fields of the engine"
    );
    test_db
        .execute(
            "UPDATE `{ns}_search`.search_editengineconfiguration \
             SET properties = '{\"defaults\":{\"title\":\"T\"}}' WHERE id = 1",
        )
        .await;
    assert_eq!(
        fallback_reason(&get(&test_db, bob, &format!("{BASE}/defaults/1/")).await),
        "forms with default values"
    );
    assert_eq!(
        fallback_reason(&get(&test_db, bob, &format!("{BASE}/view/1/")).await),
        "forms with default values"
    );

    test_db.drop_databases().await;
}

#[tokio::test]
async fn logged_out_visitors_preview_the_forms_they_see() {
    let Some(test_db) = setup().await else {
        return;
    };
    let mut config = config();
    let mut values = Map::new();
    values.insert("policy.allow-public".to_owned(), json!(true));
    config.push_layer("public", values);
    let request = Request::get("/transactions/editengine/files.file/view/default/")
        .header(
            header::COOKIE,
            "phsid=visitor-token; phab_ui=rust; phab_style=phabricator",
        )
        .header(header::HOST, "phabricator.test")
        .body(Body::empty())
        .unwrap();
    // The policy control lists the visitor's options (no user of their
    // own, no projects): the page gets to its chrome, whose favicons PHP
    // caches, which this database doesn't have (page-compare checks the
    // page on copies).
    let response = send_with(&test_db, config, request).await;
    assert_eq!(fallback_reason(&response), "a favicon template PHP creates");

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
