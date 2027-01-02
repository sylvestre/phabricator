//! The typeahead datasources (`/typeahead/class/<class>/`) against one
//! test database: what PHP's tokenizers receive, byte for byte.
//!
//! Users: albert (disabled), alfred (a bot), alice, and bob, whose real
//! name is Bob Alvarez. Projects: Alpha (#alpha) and Beta Alpha (#beta),
//! with the builtin image of their icon.

// The checks share one database, so they are one long function.
#![allow(clippy::too_many_lines)]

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

const NOW: i64 = 1_700_000_000;
const DIGEST_KEY_HEX: &str = "00112233445566778899aabbccddeeff";

const ALICE: &str = "phsid=alice-token";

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

async fn setup() -> Option<TestDatabase> {
    let test_db = TestDatabase::create(&[
        "user",
        "auth",
        "project",
        "policy",
        "spaces",
        "file",
        "calendar",
        "repository",
        "harbormaster",
        "herald",
    ])
    .await?;
    let briefcase =
        phab_app_project::typeahead::builtin_file_key("projects/v3/briefcase.png").unwrap();
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (id, phid, userName, realName, dateCreated, \
               dateModified, conduitCertificate, isSystemAgent, isDisabled, isAdmin, \
               isEmailVerified, isApproved, accountSecret, isEnrolledInMultiFactor, \
               isMailingList) VALUES \
             (1, 'PHID-USER-alice', 'alice', 'Alice', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0), \
             (2, 'PHID-USER-albert', 'albert', 'Albert', 1, 1, 'c', 0, 1, 0, 1, 1, 's', 0, 0), \
             (3, 'PHID-USER-alfred', 'alfred', '', 1, 1, 'c', 1, 0, 0, 1, 1, 's', 0, 0), \
             (4, 'PHID-USER-bob', 'bob', 'Bob Alvarez', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0); \
             INSERT INTO `{{ns}}_user`.user_nametoken (token, userID) VALUES \
             ('alice', 1), ('albert', 2), ('alfred', 3), ('bob', 4), ('alvarez', 4); \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, dateModified) \
             VALUES ('session.digest', '{DIGEST_KEY_HEX}', 1, 1), ('csrf', '6b3379', 1, 1); \
             INSERT INTO `{{ns}}_user`.phabricator_session \
               (userPHID, type, sessionKey, sessionStart, sessionExpires, phid, isPartial) VALUES \
             ('PHID-USER-alice', 'web', '{alice}', 1, {expires}, 'PHID-SSSN-1', 0); \
             INSERT INTO `{{ns}}_project`.project (id, name, phid, authorPHID, dateCreated, \
               dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
               hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
               projectPathKey, properties, subtype, primarySlug) VALUES \
             (1, 'Alpha', 'PHID-PROJ-alpha', 'x', 1, 1, '0', 'users', 'users', 'users', \
               'project', 'blue', 'k', 0, 0, 0, 'a', 0, 'k001', '{{}}', 'default', 'alpha'), \
             (2, 'Beta Alpha', 'PHID-PROJ-beta', 'x', 1, 1, '100', 'users', 'users', 'users', \
               'project', 'red', 'k', 0, 0, 0, 'b', 0, 'k002', '{{}}', 'default', 'beta'); \
             INSERT INTO `{{ns}}_project`.project_slug (projectPHID, slug, dateCreated, \
               dateModified) VALUES \
             ('PHID-PROJ-alpha', 'alpha', 1, 1), ('PHID-PROJ-beta', 'beta', 1, 1); \
             INSERT INTO `{{ns}}_project`.project_datasourcetoken (projectID, token) VALUES \
             (1, 'alpha'), (2, 'beta'), (2, 'alpha'); \
             INSERT INTO `{{ns}}_file`.file (id, phid, name, mimeType, byteSize, storageEngine, \
               storageFormat, storageHandle, dateCreated, dateModified, secretKey, metadata, \
               mailKey, viewPolicy, builtinKey) VALUES \
             (1, 'PHID-FILE-brief', 'briefcase.png', 'image/png', 1, 'blob', 'raw', '1', 1, 1, \
               'keybxxxxxxxxxxxxxxxx', '{{\"builtin\":\"{briefcase}\",\"canCDN\":true}}', 'k', \
               'public', '{briefcase}')",
            alice = session_key("alice-token"),
            expires = NOW + 29 * 86_400,
        ))
        .await;
    Some(test_db)
}

async fn post(test_db: &TestDatabase, class: &str, body: &str) -> Response {
    post_to(test_db, &format!("/typeahead/class/{class}/"), body).await
}

async fn post_to(test_db: &TestDatabase, path: &str, body: &str) -> Response {
    post_configured(test_db, path, body, json!({})).await
}

/// [`post_to()`] with the configuration values of `values` too.
async fn post_configured(
    test_db: &TestDatabase,
    path: &str,
    body: &str,
    values: serde_json::Value,
) -> Response {
    let mut config = Config::default();
    if let serde_json::Value::Object(mut map) = json!({"phabricator.base-uri": "http://phab.test/"})
    {
        if let serde_json::Value::Object(values) = values {
            map.extend(values);
        }
        config.push_layer("test", map);
    }
    let state = Arc::new(State {
        database: test_db.database().clone(),
        remarkup: phab_web::remarkup::new_engine(&config),
        config,
    });
    let request = Request::post(path)
        .header(header::COOKIE, ALICE)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body.to_owned()))
        .unwrap();
    phab_web::router::<State>()
        .layer(axum::middleware::map_request(modern_style))
        .with_state(state)
        .oneshot(request)
        .await
        .unwrap()
}

/// The payload of an Ajax response, after its shield.
async fn payload(test_db: &TestDatabase, class: &str, body: &str) -> String {
    let response = post(test_db, class, body).await;
    let status = response.status();
    let reason = response
        .headers()
        .get(FALLBACK_HEADER)
        .map(|value| value.to_str().unwrap().to_owned());
    assert_eq!(status, StatusCode::OK, "{class} {body}: {reason:?}");
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/plain; charset=UTF-8"
    );
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        response.headers()[header::EXPIRES],
        "Sat, 01 Jan 2000 00:00:00 GMT"
    );
    let bytes = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    text.strip_prefix("for (;;);{\"error\":null,\"payload\":")
        .and_then(|rest| rest.strip_suffix('}'))
        .unwrap_or_else(|| panic!("not an Ajax response: {text}"))
        .to_owned()
}

async fn fallback(test_db: &TestDatabase, class: &str, body: &str) -> String {
    let response = post(test_db, class, body).await;
    assert_eq!(
        response.status(),
        StatusCode::MISDIRECTED_REQUEST,
        "{class} {body}"
    );
    response.headers()[FALLBACK_HEADER]
        .to_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn typeahead() {
    let Some(test_db) = setup().await else {
        return;
    };
    let image = "http:\\/\\/phab.test\\/file\\/data\\/keybxxxxxxxxxxxxxxxx\\/PHID-FILE-brief\\/\
                 briefcase.png";

    // Users starting with "al", then Bob through his real name.
    assert_eq!(
        payload(
            &test_db,
            "PhabricatorPeopleDatasource",
            "q=al&raw=al&__ajax__=true"
        )
        .await,
        "[[\"albert (Albert)\",\"\\/p\\/albert\\/\",\"PHID-USER-albert\",\"albert\",null,null,\
         null,\"user\",\"fa-user bluegrey\",\"Disabled\",null,null,null,null,\"@albert\",\
         \"prefix\"],\
         [\"alfred\",\"\\/p\\/alfred\\/\",\"PHID-USER-alfred\",\"alfred\",null,null,null,\
         \"user\",\"fa-user bluegrey\",\"Bot\",null,null,null,null,\"@alfred\",\"prefix\"],\
         [\"alice (Alice)\",\"\\/p\\/alice\\/\",\"PHID-USER-alice\",\"alice\",null,null,null,\
         \"user\",\"fa-user bluegrey\",null,null,null,null,null,\"@alice\",\"prefix\"],\
         [\"bob (Bob Alvarez)\",\"\\/p\\/bob\\/\",\"PHID-USER-bob\",\"bob\",null,null,null,\
         \"user\",\"fa-user bluegrey\",null,null,null,null,null,\"@bob\",\"content\"]]"
    );
    // Nothing typed: every user, by name.
    let everyone = payload(&test_db, "PhabricatorPeopleDatasource", "__ajax__=1").await;
    assert!(everyone.starts_with("[[\"albert (Albert)\""), "{everyone}");
    assert!(everyone.contains("\"@bob\",\"content\"]]"), "{everyone}");

    // Projects: "#alp" matches names in the content phase only; an
    // archived project's color is "disabled" (`getColor()`).
    assert_eq!(
        payload(
            &test_db,
            "PhabricatorProjectDatasource",
            "q=alp&raw=alp&__ajax__=true"
        )
        .await,
        format!(
            "[[\"Alpha\\nalpha\",\"\\/project\\/view\\/1\\/\",\"PHID-PROJ-alpha\",null,\"Alpha\",\
             \"Project\",\"{image}\",\"proj\",\"fa-briefcase\",null,null,\"blue\",null,null,\
             \"#alpha\",\"prefix\"],\
             [\"Beta Alpha\\nbeta\",\"\\/project\\/view\\/2\\/\",\"PHID-PROJ-beta\",null,\
             \"Beta Alpha\",\"Project\",\"{image}\",\"proj\",\"fa-briefcase\",\"Archived\",null,\
             \"disabled\",null,null,\"#beta\",\"content\"]]"
        )
    );
    let hashtag = payload(
        &test_db,
        "PhabricatorProjectDatasource",
        "q=%23alp&raw=%23alp&__ajax__=true",
    )
    .await;
    assert!(
        hashtag.starts_with("[[\"Alpha\\nalpha\"") && hashtag.contains("\"#alpha\",\"content\"]"),
        "{hashtag}"
    );

    // Reviewers: users, projects and their blocking functions, by name.
    let reviewers = payload(
        &test_db,
        "DifferentialReviewerDatasource",
        "q=alice&raw=alice&__ajax__=true",
    )
    .await;
    assert_eq!(
        reviewers,
        "[[\"alice (Alice)\",\"\\/p\\/alice\\/\",\"PHID-USER-alice\",\"alice\",null,null,null,\
         \"user\",\"fa-user bluegrey\",null,null,null,null,null,\"@alice\",\"prefix\"],\
         [\"alice (Alice) blocking\",\"\\/p\\/alice\\/\",\"blocking(PHID-USER-alice)\",\"alice\",\
         \"Blocking: alice (Alice)\",null,null,\"user\",\"fa-asterisk\",null,null,\"red\",\
         \"function\",null,\"@alice\",\"prefix\"]]"
    );

    // Subscribers, and users or projects: users and projects together,
    // those starting with what was typed first, each phase by name.
    for class in [
        "PhabricatorMetaMTAMailableDatasource",
        "PhabricatorProjectOrUserDatasource",
    ] {
        let mixed = payload(&test_db, class, "q=al&raw=al&__ajax__=true").await;
        let phids: Vec<&str> = mixed
            .split("\"PHID-")
            .skip(1)
            .map(|rest| rest.split('"').next().unwrap())
            .collect();
        assert_eq!(
            phids,
            [
                "USER-albert",
                "USER-alfred",
                "USER-alice",
                "PROJ-alpha",
                "PROJ-beta",
                "USER-bob"
            ],
            "{class}: {mixed}"
        );
        assert!(
            mixed.contains("\"#alpha\",\"prefix\"]") && mixed.ends_with("\"@bob\",\"content\"]]"),
            "{class}: {mixed}"
        );
    }

    // The search forms' functions: `viewer()` first when its name
    // matches, users, then projects' members.
    let functions = payload(
        &test_db,
        "PhabricatorPeopleUserFunctionDatasource",
        "q=al&raw=al&__ajax__=true",
    )
    .await;
    assert!(
        functions.contains(
            "[\"Alpha\\nalpha members\",\"\\/project\\/view\\/1\\/\",\"members(PHID-PROJ-alpha)\",\
             null,\"Members: Alpha\""
        ) && functions.contains("\"fa-users\",null,null,null,\"function\",null,\"#alpha\""),
        "{functions}"
    );
    assert!(!functions.contains("viewer()"), "{functions}");
    let viewer = payload(
        &test_db,
        "PhabricatorMetaMTAMailableFunctionDatasource",
        "q=cu&raw=cu&__ajax__=true",
    )
    .await;
    assert_eq!(
        viewer,
        "[[\"Current Viewer\",null,\"viewer()\",null,null,null,null,null,\"fa-user\",null,null,\
         null,\"function\",1,null,\"prefix\"]]"
    );
    let everything = payload(
        &test_db,
        "PhabricatorPeopleUserFunctionDatasource",
        "__ajax__=1",
    )
    .await;
    assert!(
        everything.starts_with("[[\"Current Viewer\""),
        "{everything}"
    );

    // What PHP keeps.
    assert_eq!(
        fallback(&test_db, "PhabricatorPeopleDatasource", "q=al").await,
        "the typeahead debug page"
    );
    assert_eq!(
        fallback(
            &test_db,
            "DifferentialReviewerDatasource",
            "raw=blocking(al&__ajax__=1"
        )
        .await,
        "a typeahead function"
    );
    assert_eq!(
        fallback(&test_db, "PhabricatorApplicationDatasource", "__ajax__=1").await,
        "a datasource not ported"
    );

    // Diffusion's repositories: by name, callsign ("rSEC") or short name,
    // only those the viewer sees.
    test_db
        .execute(
            "INSERT INTO `{ns}_repository`.repository (id, phid, name, callsign, repositorySlug, \
               versionControlSystem, details, dateCreated, dateModified, viewPolicy, editPolicy, \
               pushPolicy) VALUES \
             (1, 'PHID-REPO-pub', 'Parity', 'PAR', 'parity-git', 'git', \
               '{\"tracking-enabled\":\"active\"}', 1, 1, 'users', 'admin', 'admin'), \
             (2, 'PHID-REPO-sec', 'Partners', 'SEC', NULL, 'git', '{}', 1, 1, 'admin', 'admin', \
               'admin')",
        )
        .await;
    // A name which doesn't start with what was typed is in the content
    // phase.
    for (body, phase) in [
        ("q=par&raw=par&__ajax__=1", "prefix"),
        ("q=rPAR&raw=rPAR&__ajax__=1", "content"),
        ("raw=parity-g&__ajax__=1", "content"),
    ] {
        assert_eq!(
            payload(&test_db, "DiffusionRepositoryDatasource", body).await,
            format!(
                "[[\"Parity\\nparity-git\\nPAR\\nR1\\nrPAR\",\"\\/source\\/parity-git\\/\",\
                 \"PHID-REPO-pub\",\"rPAR\",\"rPAR Parity\",\"Repository\",null,\"repo\",\
                 \"fa-code\",null,\"phabricator-search-icon phui-font-fa phui-icon-view fa-code\",\
                 null,null,null,null,\"{phase}\"]]"
            ),
            "{body}"
        );
    }
    assert_eq!(
        payload(
            &test_db,
            "DiffusionRepositoryDatasource",
            "q=rSEC&raw=rSEC&__ajax__=1"
        )
        .await,
        "[]"
    );
    assert_eq!(
        payload(
            &test_db,
            "DiffusionSymbolDatasource",
            "q=main&raw=main&__ajax__=1"
        )
        .await,
        "[]"
    );

    // Branches and tags (`DiffusionRefDatasource`): the cursors whose raw
    // name starts with the query, bytes compared, newest first, of the
    // repositories the viewer sees, with their types and repositories as
    // parameters; the cursor's icon. A name stored in another encoding is
    // PHP's.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_repository`.repository_refcursor (id, phid, repositoryPHID, \
               refType, refNameHash, refNameRaw, refNameEncoding, isPermanent) VALUES \
             (1, 'PHID-RREF-master', 'PHID-REPO-pub', 'branch', '{master}', 'master', 'utf8', 1), \
             (2, 'PHID-RREF-main', 'PHID-REPO-pub', 'branch', '{main}', 'main', 'utf8', 1), \
             (3, 'PHID-RREF-tag', 'PHID-REPO-pub', 'tag', '{tag}', 'Main-1.0', 'utf8', 1), \
             (4, 'PHID-RREF-secret', 'PHID-REPO-sec', 'branch', '{master}', 'master', 'utf8', 1)",
            master = hash::digest_for_index(b"master"),
            main = hash::digest_for_index(b"main"),
            tag = hash::digest_for_index(b"Main-1.0"),
        ))
        .await;
    assert_eq!(
        payload(&test_db, "DiffusionRefDatasource", "q=ma&raw=ma&__ajax__=1").await,
        "[[\"main\",null,\"PHID-RREF-main\",null,null,null,null,null,\"fa-code-fork\",null,\
         null,null,null,null,null,\"prefix\"],[\"master\",null,\"PHID-RREF-master\",null,null,\
         null,null,null,\"fa-code-fork\",null,null,null,null,null,null,\"prefix\"]]"
    );
    assert_eq!(
        phids(&payload(&test_db, "DiffusionRefDatasource", "__ajax__=1").await),
        ["PHID-RREF-main", "PHID-RREF-tag", "PHID-RREF-master"]
    );
    assert_eq!(
        phids(&payload(&test_db, "DiffusionRefDatasource", "q=Ma&raw=Ma&__ajax__=1").await),
        ["PHID-RREF-tag"]
    );
    let parameters = "parameters=%7B%22refTypes%22%3A%5B%22branch%22%5D%2C%22repositoryPHIDs%22\
                      %3A%5B%22PHID-REPO-pub%22%5D%7D";
    assert_eq!(
        phids(
            &payload(
                &test_db,
                "DiffusionRefDatasource",
                &format!("q=&{parameters}&__ajax__=1")
            )
            .await
        ),
        ["PHID-RREF-main", "PHID-RREF-master"]
    );
    test_db
        .execute(
            "UPDATE `{ns}_repository`.repository_refcursor SET refNameEncoding = 'ISO-8859-1' \
             WHERE id = 2",
        )
        .await;
    assert_eq!(
        fallback(&test_db, "DiffusionRefDatasource", "q=ma&raw=ma&__ajax__=1").await,
        "a ref name not stored as UTF-8"
    );

    // A class PHP doesn't have: no results, whatever is asked.
    assert_eq!(
        payload(
            &test_db,
            "DiffusionCommitDatasource",
            "q=par&raw=par&parameters=nope&__ajax__=1"
        )
        .await,
        "[]"
    );

    // The header's search: applications (with their sprites), and the
    // projects of a token, which no user, repository or symbol matches.
    let applications = payload(
        &test_db,
        "PhabricatorSearchDatasource",
        "q=diff&raw=diff&__ajax__=true",
    )
    .await;
    assert_eq!(
        applications,
        "[[\"Differential Pre-Commit Review\",\"\\/differential\\/\",\
         \"PHID-APPS-PhabricatorDifferentialApplication\",\"Differential\",\"Differential\",\
         \"Pre-Commit Review\",null,\"apps\",\"fa-cog\",null,\
         \"phabricator-search-icon phui-font-fa phui-icon-view fa-cog\",null,null,null,null,\
         \"prefix\"],\
         [\"Diffusion Host and Browse Repositories\",\"\\/diffusion\\/\",\
         \"PHID-APPS-PhabricatorDiffusionApplication\",\"Diffusion\",\"Diffusion\",\
         \"Host and Browse Repositories\",null,\"apps\",\"fa-code\",null,\
         \"phabricator-search-icon phui-font-fa phui-icon-view fa-code\",null,null,null,null,\
         \"prefix\"]]"
    );
    let projects = payload(
        &test_db,
        "PhabricatorSearchDatasource",
        "q=beta&raw=beta&__ajax__=true",
    )
    .await;
    assert!(
        projects.starts_with("[[\"Beta Alpha\\nbeta\""),
        "{projects}"
    );
    // Users browse with the profile image PHP caches.
    assert_eq!(
        fallback(
            &test_db,
            "PhabricatorSearchDatasource",
            "q=al&raw=al&__ajax__=true"
        )
        .await,
        "profile images PHP must cache"
    );
    assert_eq!(
        fallback(
            &test_db,
            "PhabricatorSearchDatasource",
            "q=H12&raw=H12&__ajax__=true"
        )
        .await,
        "names of objects Rust doesn't look up"
    );
    assert_eq!(
        fallback(
            &test_db,
            "PhabricatorPeopleDatasource",
            "select=%7B%7D&__ajax__=1"
        )
        .await,
        "a typeahead selection"
    );
    test_db
        .execute(
            "UPDATE `{ns}_user`.user SET availabilityCache = '{\"until\":1700003600}', \
             availabilityCacheTTL = 1700003600 WHERE id = 1",
        )
        .await;
    assert_eq!(
        fallback(
            &test_db,
            "PhabricatorPeopleDatasource",
            "raw=alice&__ajax__=1"
        )
        .await,
        "a user who is away"
    );

    // `PhabricatorProjectLogicalDatasource`, the project fields of search
    // forms: its function tokens, then the projects as they are, `any()`
    // and `not()` of each (`wip/projects-tail-2`).
    assert_eq!(
        payload(
            &test_db,
            "PhabricatorProjectLogicalDatasource",
            "q=only&raw=only&__ajax__=1"
        )
        .await,
        "[[\"Only\",null,\"only()\",null,null,null,null,null,\"fa-asterisk\",null,null,null,\
         \"function\",1,null,\"prefix\"]]"
    );
    assert_eq!(
        payload(
            &test_db,
            "PhabricatorProjectLogicalDatasource",
            "q=not&raw=not&__ajax__=1"
        )
        .await,
        "[[\"null Not Tagged With Any Projects\",null,\"null()\",null,\
         \"Not Tagged With Any Projects\",null,null,null,\"fa-ban\",null,null,null,\
         \"function\",1,null,\"content\"]]"
    );
    assert_eq!(
        phids(
            &payload(
                &test_db,
                "PhabricatorProjectLogicalDatasource",
                "q=cur&raw=cur&__ajax__=1"
            )
            .await
        ),
        ["viewerprojects()"]
    );
    let logical = payload(
        &test_db,
        "PhabricatorProjectLogicalDatasource",
        "q=alp&raw=alp&__ajax__=1",
    )
    .await;
    assert_eq!(
        phids(&logical),
        [
            "PHID-PROJ-alpha",
            "any(PHID-PROJ-alpha)",
            "any(PHID-PROJ-beta)",
            "PHID-PROJ-beta",
            "not(PHID-PROJ-alpha)",
            "not(PHID-PROJ-beta)",
        ]
    );
    assert!(
        logical.contains(&format!(
            "[\"any Alpha\\nalpha\",\"\\/project\\/view\\/1\\/\",\
             \"any(PHID-PROJ-alpha)\",null,\"In Any: Alpha\",\"Project\",\"{image}\",\
             \"proj\",\"fa-asterisk\",null,null,null,\"function\",null,\"#alpha\",\
             \"content\"]"
        )),
        "{logical}"
    );
    // `projects(<user>)` of each user.
    assert_eq!(
        phids(
            &payload(
                &test_db,
                "PhabricatorProjectLogicalDatasource",
                "q=bob&raw=bob&__ajax__=1"
            )
            .await
        ),
        ["projects(PHID-USER-bob)"]
    );
    assert_eq!(
        fallback(
            &test_db,
            "PhabricatorProjectLogicalDatasource",
            "q=any(alp&raw=any(alp&__ajax__=1"
        )
        .await,
        "a typeahead function"
    );
    // The reviewers and responsible users of revision searches.
    assert_eq!(
        phids(
            &payload(
                &test_db,
                "DifferentialReviewerFunctionDatasource",
                "q=no&raw=no&__ajax__=1"
            )
            .await
        ),
        ["none()"]
    );
    assert_eq!(
        phids(
            &payload(
                &test_db,
                "DifferentialReviewerFunctionDatasource",
                "q=bob&raw=bob&__ajax__=1"
            )
            .await
        ),
        ["PHID-USER-bob", "projects(PHID-USER-bob)"]
    );
    assert_eq!(
        phids(
            &payload(
                &test_db,
                "DifferentialResponsibleDatasource",
                "q=bob&raw=bob&__ajax__=1"
            )
            .await
        ),
        ["PHID-USER-bob", "exact(PHID-USER-bob)"]
    );
    assert_eq!(
        phids(
            &payload(
                &test_db,
                "DiffusionAuditorFunctionDatasource",
                "q=beta&raw=beta&__ajax__=1"
            )
            .await
        ),
        ["PHID-PROJ-beta", "members(PHID-PROJ-beta)"]
    );
    // The auditors of commits, the owners, statuses and repositories of
    // search forms.
    assert_eq!(
        phids(
            &payload(
                &test_db,
                "DiffusionAuditorDatasource",
                "q=beta&raw=beta&__ajax__=1"
            )
            .await
        ),
        ["PHID-PROJ-beta"]
    );
    assert_eq!(
        phids(
            &payload(
                &test_db,
                "PhabricatorPeopleOwnerDatasource",
                "q=no&raw=no&__ajax__=1"
            )
            .await
        ),
        ["none()"]
    );
    assert_eq!(
        phids(
            &payload(
                &test_db,
                "PhabricatorPeopleOwnerDatasource",
                "q=any&raw=any&__ajax__=1"
            )
            .await
        ),
        ["anyone()"]
    );
    // The owners' functions on their own, as PHP's runtime composite
    // gives them: every query matches nothing typed, a prefix in the
    // prefix phase.
    assert_eq!(
        payload(
            &test_db,
            "PhabricatorPeopleAnyOwnerDatasource",
            "q=&raw=&__ajax__=true&__metablock__=1"
        )
        .await,
        r#"[["Any Owner anyone",null,"anyone()",null,"Any Owner",null,null,null,"fa-certificate",null,null,null,"function",1,null,"content"]]"#
    );
    assert_eq!(
        payload(
            &test_db,
            "PhabricatorPeopleAnyOwnerDatasource",
            "q=an&raw=an&__ajax__=true&__metablock__=1"
        )
        .await,
        r#"[["Any Owner anyone",null,"anyone()",null,"Any Owner",null,null,null,"fa-certificate",null,null,null,"function",1,null,"prefix"]]"#
    );
    assert_eq!(
        payload(
            &test_db,
            "PhabricatorPeopleAnyOwnerDatasource",
            "q=no&raw=no&__ajax__=true&__metablock__=1"
        )
        .await,
        "[]"
    );
    assert_eq!(
        payload(
            &test_db,
            "PhabricatorPeopleNoOwnerDatasource",
            "q=&raw=&__ajax__=true&__metablock__=1"
        )
        .await,
        r#"[["No Owner none",null,"none()",null,"No Owner",null,null,null,"fa-ban",null,null,null,"function",1,null,"content"]]"#
    );
    assert_eq!(
        payload(
            &test_db,
            "PhabricatorPeopleNoOwnerDatasource",
            "q=no&raw=no&__ajax__=true&__metablock__=1"
        )
        .await,
        r#"[["No Owner none",null,"none()",null,"No Owner",null,null,null,"fa-ban",null,null,null,"function",1,null,"prefix"]]"#
    );
    assert_eq!(
        payload(
            &test_db,
            "PhabricatorPeopleNoOwnerDatasource",
            "q=a&raw=a&__ajax__=true&__metablock__=1"
        )
        .await,
        "[]"
    );
    assert_eq!(
        phids(
            &payload(
                &test_db,
                "DifferentialRevisionStatusFunctionDatasource",
                "q=needs&raw=needs&__ajax__=1"
            )
            .await
        ),
        ["needs-review", "needs-revision"]
    );
    assert_eq!(
        phids(
            &payload(
                &test_db,
                "DifferentialRevisionStatusFunctionDatasource",
                "q=any&raw=any&__ajax__=1"
            )
            .await
        ),
        ["closed()", "open()"]
    );
    assert_eq!(
        phids(
            &payload(
                &test_db,
                "DiffusionRepositoryFunctionDatasource",
                "q=beta&raw=beta&__ajax__=1"
            )
            .await
        ),
        ["tagged(PHID-PROJ-beta)"]
    );
    // `tagged()` alone, each project's token.
    assert_eq!(
        payload(
            &test_db,
            "DiffusionTaggedRepositoriesFunctionDatasource",
            "q=beta&raw=beta&__ajax__=1"
        )
        .await,
        payload(
            &test_db,
            "DiffusionRepositoryFunctionDatasource",
            "q=beta&raw=beta&__ajax__=1"
        )
        .await
    );
    assert_eq!(
        phids(
            &payload(
                &test_db,
                "DiffusionTaggedRepositoriesFunctionDatasource",
                "__ajax__=1"
            )
            .await
        ),
        ["tagged(PHID-PROJ-alpha)", "tagged(PHID-PROJ-beta)"]
    );
    test_db.drop_databases().await;
}

const BROWSE: &str = "/typeahead/browse/PhabricatorPeopleDatasource/";

/// The payload of a browse answer, which carries the metadata block of
/// the views it renders.
async fn browse_payload(test_db: &TestDatabase, body: &str) -> serde_json::Value {
    let response = post_to(test_db, BROWSE, body).await;
    let reason = response
        .headers()
        .get(FALLBACK_HEADER)
        .map(|value| value.to_str().unwrap().to_owned());
    assert_eq!(response.status(), StatusCode::OK, "{body}: {reason:?}");
    let bytes = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    let mut answer: serde_json::Value =
        serde_json::from_str(text.strip_prefix("for (;;);").unwrap()).unwrap();
    answer["payload"].take()
}

async fn browse_fallback(test_db: &TestDatabase, path: &str, body: &str) -> String {
    let response = post_to(test_db, path, body).await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST, "{body}");
    response.headers()[FALLBACK_HEADER]
        .to_str()
        .unwrap()
        .to_owned()
}

/// The "Browse Users" dialog (`/typeahead/browse/PhabricatorPeopleDatasource/`)
/// as PHP renders it: its results with their subtitles and administrators'
/// stars, the buttons of excluded users disabled, and the token it
/// selects.
#[tokio::test]
async fn browse() {
    let Some(test_db) = setup().await else {
        return;
    };
    // The profile images' cache version (`PhabricatorUserProfileImageCacheType`)
    // of the base URI, without a cluster instance or a picture.
    let version = hash::digest_for_index(br#"a:3:{i:0;s:17:"http://phab.test/";i:1;N;i:2;N;}"#);
    test_db
        .execute(&format!(
            "UPDATE `{{ns}}_user`.user SET isAdmin = 1 WHERE userName = 'bob'; \
             INSERT INTO `{{ns}}_user`.user_profile (userPHID, title, blurb, profileImagePHID, \
               dateCreated, dateModified, icon) VALUES \
             ('PHID-USER-alice', 'Builder <b>', '', NULL, 1, 1, 'person'); \
             INSERT INTO `{{ns}}_user`.user_cache (userPHID, cacheIndex, cacheKey, cacheData, \
               cacheType) VALUES \
             ('PHID-USER-alice', 'y_FPXujT93U3', 'user.profile.image.uri.v1', \
               '{version},http://phab.test/file/data/alice/profile.png', 'user.profile'), \
             ('PHID-USER-albert', 'y_FPXujT93U3', 'user.profile.image.uri.v1', \
               '{version},http://phab.test/file/data/albert/profile.png', 'user.profile'), \
             ('PHID-USER-alfred', 'y_FPXujT93U3', 'user.profile.image.uri.v1', \
               '{version},http://phab.test/file/data/alfred/profile.png', 'user.profile'), \
             ('PHID-USER-bob', 'y_FPXujT93U3', 'user.profile.image.uri.v1', \
               '{version},http://phab.test/file/data/bob/profile.png', 'user.profile')"
        ))
        .await;

    // The results of "al": alice's subtitle is her title (escaped), the
    // disabled albert's is closed; her button is disabled.
    let markup = browse_payload(
        &test_db,
        "q=al&format=html&exclude=PHID-USER-alice&__ajax__=true&__metablock__=1",
    )
    .await;
    let markup = markup["markup"].as_str().unwrap();
    assert!(
        markup.starts_with(
            "<div class=\"typeahead-browse-item grouped\"><div \
             class=\"phabricator-main-search-typeahead-result result-closed has-image\""
        ),
        "{markup}"
    );
    assert!(
        markup.contains(
            "<button class=\"small grey\" name=\"select\" \
             value=\"{&quot;offset&quot;:null,&quot;q&quot;:&quot;al&quot;,\
             &quot;phid&quot;:&quot;PHID-USER-alice&quot;}\" disabled=\"disabled\">Select\
             </button><div class=\"result-name\">alice (Alice)</div>"
        ),
        "{markup}"
    );
    assert!(markup.contains("Builder &lt;b&gt;</div>"), "{markup}");
    assert!(
        markup.contains("<div class=\"result-type\">Disabled \u{b7} "),
        "{markup}"
    );
    // bob, an administrator: the star comes first in the metadata.
    let bob = browse_payload(&test_db, "q=bob&format=html&__ajax__=true&__metablock__=1").await;
    let bob = bob["markup"].as_str().unwrap();
    assert!(bob.contains(" Administrator</div>"), "{bob}");
    assert!(bob.contains("fa-star"), "{bob}");

    // The dialog: its title, search box and the behaviors' frame.
    let dialog = browse_payload(&test_db, "__wflow__=true&__ajax__=true&__metablock__=1").await;
    let dialog = dialog["dialog"].as_str().unwrap();
    assert!(
        dialog.starts_with(
            "<div class=\"aphront-dialog-view  aphront-dialog-view-width-form \
             aphront-dialog-view-standalone\" role=\"dialog\" data-sigil=\"jx-dialog\">"
        ),
        "{dialog}"
    );
    for expected in [
        ">Browse Users</",
        "placeholder=\"Type a username...\"",
        "<div class=\"typeahead-browse-frame\" id=\"",
        "<form action=\"/typeahead/browse/PhabricatorPeopleDatasource/\" method=\"POST\">",
        ">Close</a>",
        "data-sigil=\"jx-dialog-resize\"",
    ] {
        assert!(dialog.contains(expected), "{expected}\n{dialog}");
    }

    // The token of a selection, in wire format.
    let selected = browse_payload(
        &test_db,
        "select=%7B%22offset%22%3Anull%2C%22q%22%3Anull%2C%22phid%22%3A%22PHID-USER-bob%22%7D\
         &__ajax__=true&__metablock__=1",
    )
    .await;
    assert_eq!(selected["key"], "PHID-USER-bob");
    assert_eq!(selected["token"][0], "bob (Bob Alvarez)");
    assert_eq!(selected["token"][2], "PHID-USER-bob");
    // A selection the query doesn't load: PHP's 404.
    let response = post_to(
        &test_db,
        BROWSE,
        "select=%7B%22offset%22%3Anull%2C%22q%22%3A%22zy%22%2C%22phid%22%3A%22PHID-USER-bob%22%7D\
         &__ajax__=true&__metablock__=1",
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    // PHP's: other datasources, later pages, functions, the dialog as a
    // page.
    assert_eq!(
        browse_fallback(
            &test_db,
            "/typeahead/browse/PhabricatorProjectDatasource/",
            "__ajax__=true"
        )
        .await,
        "a datasource Rust doesn't browse"
    );
    assert_eq!(
        browse_fallback(&test_db, BROWSE, "offset=100&format=html&__ajax__=true").await,
        "typeahead browse pages past the first"
    );
    assert_eq!(
        browse_fallback(&test_db, BROWSE, "q=viewer()&format=html&__ajax__=true").await,
        "a typeahead function"
    );
    assert_eq!(
        browse_fallback(&test_db, BROWSE, "q=al").await,
        "a typeahead browse page"
    );

    // The people datasources with functions: their results' attributes
    // ("Function" and the function's own), the owners' functions first
    // (unique), then users.
    let owners = "/typeahead/browse/PhabricatorPeopleOwnerDatasource/";
    let response = post_to(
        &test_db,
        owners,
        "q=an&format=html&__ajax__=true&__metablock__=1",
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let answer: serde_json::Value = serde_json::from_str(
        std::str::from_utf8(&bytes)
            .unwrap()
            .strip_prefix("for (;;);")
            .unwrap(),
    )
    .unwrap();
    let markup = answer["payload"]["markup"].as_str().unwrap();
    assert_eq!(
        markup,
        "<div class=\"typeahead-browse-item grouped\"><div \
         class=\"phabricator-main-search-typeahead-result\" style=\"\"><button class=\"small \
         grey\" name=\"select\" value=\"{&quot;offset&quot;:null,&quot;q&quot;:&quot;an&quot;,\
         &quot;phid&quot;:&quot;anyone()&quot;}\">Select</button><div class=\"result-name\">Any \
         Owner</div><div class=\"result-type\"><span class=\"visual-only phui-icon-view \
         phui-font-fa fa-certificate\" data-meta=\"1_0\" aria-hidden=\"true\"></span> Function \
         \u{b7} Select results with any owner.</div></div></div>"
    );
    // The viewer's dialog: its title, placeholder and the reference of its
    // functions in the footer, between the "Close" button and the resize
    // handle.
    let response = post_to(
        &test_db,
        "/typeahead/browse/PhabricatorViewerDatasource/",
        "__wflow__=true&__ajax__=true&__metablock__=1",
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let answer: serde_json::Value = serde_json::from_str(
        std::str::from_utf8(&bytes)
            .unwrap()
            .strip_prefix("for (;;);")
            .unwrap(),
    )
    .unwrap();
    let dialog = answer["payload"]["dialog"].as_str().unwrap();
    for expected in [
        "<span class=\"phui-header-header\">Browse Viewer</span>",
        "placeholder=\"Type viewer()...\"",
        "<div class=\"result-name\">Current Viewer</div><div class=\"result-type\"><span \
         class=\"visual-only phui-icon-view phui-font-fa fa-user\" data-meta=\"1_0\" \
         aria-hidden=\"true\"></span> Function \u{b7} Select current viewer.</div>",
        "data-meta=\"1_1\">Close</a></form><div class=\"aphront-dialog-foot\"><span \
         class=\"visual-only phui-icon-view phui-font-fa fa-book\" data-meta=\"1_2\" \
         aria-hidden=\"true\"></span> <a href=\"/typeahead/help/PhabricatorViewerDatasource/\" \
         target=\"_blank\">Reference: Advanced Functions</a></div><div \
         class=\"aphront-dialog-resize\" data-sigil=\"jx-dialog-resize\" data-meta=\"1_3\">",
    ] {
        assert!(dialog.contains(expected), "{expected}\n{dialog}");
    }
    // `none()` and `anyone()` on their own, and their selection.
    let response = post_to(
        &test_db,
        "/typeahead/browse/PhabricatorPeopleNoOwnerDatasource/",
        "select=%7B%22offset%22%3Anull%2C%22q%22%3Anull%2C%22phid%22%3A%22none()%22%7D\
         &__ajax__=true&__metablock__=1",
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(
        std::str::from_utf8(&bytes).unwrap().contains(
            "{\"key\":\"none()\",\"token\":[\"No Owner none\",null,\"none()\",null,\"No Owner\""
        ),
        "{bytes:?}"
    );
    // Users with their functions: `members()` of projects.
    let response = post_to(
        &test_db,
        "/typeahead/browse/PhabricatorPeopleUserFunctionDatasource/",
        "q=beta&format=html&__ajax__=true&__metablock__=1",
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = std::str::from_utf8(&bytes).unwrap();
    let answer: serde_json::Value =
        serde_json::from_str(text.strip_prefix("for (;;);").unwrap()).unwrap();
    let text = answer["payload"]["markup"].as_str().unwrap();
    assert!(
        text.contains(
            "<div class=\"result-name\">Members: Beta Alpha</div><div class=\"result-type\">"
        ),
        "{text}"
    );
    assert!(
        text.contains("Function \u{b7} Select project members."),
        "{text}"
    );
    test_db.drop_databases().await;
}

/// `wip/search-tail-5`: Harbormaster's build statuses and build plans and
/// the fulltext search's document types.
#[tokio::test]
async fn build_and_document_type_typeaheads() {
    let Some(test_db) = setup().await else {
        return;
    };
    // Every status of `getBuildStatusSpecMap()`, with its icon and color,
    // sorted by name as the composite sorts its results.
    let statuses = payload(&test_db, "HarbormasterBuildStatusDatasource", "__ajax__=1").await;
    assert_eq!(
        phids(&statuses),
        [
            "aborted",
            "x-aborting",
            "building",
            "deadlocked",
            "failed",
            "inactive",
            "passed",
            "paused",
            "x-pausing",
            "pending",
            "x-restarting",
            "x-resuming",
            "error"
        ]
    );
    assert!(
        statuses.starts_with(
            r#"[["Aborted",null,"aborted",null,null,null,null,null,"fa-minus-circle",null,null,"red",null,null,null,"content"]"#
        ),
        "{statuses}"
    );
    assert_eq!(
        phids(
            &payload(
                &test_db,
                "HarbormasterBuildStatusDatasource",
                "q=un&raw=un&__ajax__=1"
            )
            .await
        ),
        ["error"]
    );
    // The document types of installed applications, by name.
    assert_eq!(
        phids(
            &payload(
                &test_db,
                "PhabricatorSearchDocumentTypeDatasource",
                "q=di&raw=di&__ajax__=1"
            )
            .await
        ),
        ["DREV", "CMIT"]
    );
    assert_eq!(
        phids(
            &payload(
                &test_db,
                "PhabricatorSearchDocumentTypeDatasource",
                "q=us&raw=us&__ajax__=1"
            )
            .await
        ),
        ["USER"]
    );
    // The plans Alice sees, by name; disabled ones closed. PHP's inverted
    // `withDatasourceQuery()` lists them all whatever was typed.
    test_db
        .execute(
            "INSERT INTO `{ns}_harbormaster`.harbormaster_buildplan (id, phid, name, \
               planStatus, dateCreated, dateModified, planAutoKey, viewPolicy, editPolicy, \
               properties) VALUES \
             (1, 'PHID-HMCP-zeta', 'Zeta', 'active', 1, 1, NULL, 'users', 'users', '{}'), \
             (2, 'PHID-HMCP-alpha', 'alpha build', 'disabled', 1, 1, NULL, 'users', 'users', '{}'), \
             (3, 'PHID-HMCP-hidden', 'Hidden', 'active', 1, 1, NULL, 'no-one', 'no-one', '{}'), \
             (4, 'PHID-HMCP-auto', 'arcanist', 'active', 1, 1, 'arcanist', 'no-one', 'no-one', \
               '{}')",
        )
        .await;
    let plans = payload(&test_db, "HarbormasterBuildPlanDatasource", "__ajax__=1").await;
    assert_eq!(
        phids(&plans),
        ["PHID-HMCP-alpha", "PHID-HMCP-auto", "PHID-HMCP-zeta"]
    );
    assert!(plans.contains(r#""Disabled""#), "{plans}");
    // An autoplan is ordered by its stored name and named by its
    // application (`getName()`), as `arc` creates them; its stored
    // policies don't apply (the most open policy, as PHP's `getPolicy()`).
    assert!(
        plans.contains(r#"["arc lint + arc unit",null,"PHID-HMCP-auto","#),
        "{plans}"
    );
    test_db
        .execute("DELETE FROM `{ns}_harbormaster`.harbormaster_buildplan WHERE id = 4")
        .await;
    assert_eq!(
        phids(
            &payload(
                &test_db,
                "HarbormasterBuildPlanDatasource",
                "q=zz&raw=zz&__ajax__=1"
            )
            .await
        ),
        ["PHID-HMCP-alpha", "PHID-HMCP-zeta"]
    );
    test_db.drop_databases().await;
}

/// `wip/search-tail-7`: `PhabricatorTransactionsObjectTypeDatasource`,
/// the transaction logs' "Object Types": the 39 types of PHP's
/// transaction queries, by name, with their icons, as PHP answers
/// `bu` (`Build`, `Build Plan`, `Build Step`, `Buildable`, `Bulk Job`).
#[tokio::test]
async fn transaction_object_type_typeaheads() {
    let Some(test_db) = setup().await else {
        return;
    };
    let types = payload(
        &test_db,
        "PhabricatorTransactionsObjectTypeDatasource",
        "__ajax__=1",
    )
    .await;
    assert_eq!(phids(&types).len(), 39, "{types}");
    let built = payload(
        &test_db,
        "PhabricatorTransactionsObjectTypeDatasource",
        "q=bu&raw=bu&__ajax__=true&__metablock__=1",
    )
    .await;
    assert_eq!(
        built,
        concat!(
            r#"[["Build",null,"HMBD",null,null,null,null,null,"fa-ship",null,null,null,null,null,null,"prefix"],"#,
            r#"["Build Plan",null,"HMCP",null,null,null,null,null,"fa-cubes",null,null,null,null,null,null,"prefix"],"#,
            r#"["Build Step",null,"HMCS",null,null,null,null,null,"fa-ship",null,null,null,null,null,null,"prefix"],"#,
            r#"["Buildable",null,"HMBB",null,null,null,null,null,"fa-ship",null,null,null,null,null,null,"prefix"],"#,
            r#"["Bulk Job",null,"BULK",null,null,null,null,null,"fa-pied-piper-alt",null,null,null,null,null,null,"prefix"]]"#,
        )
    );
    // Transactions can't be uninstalled, so its view policy isn't editable
    // (`isCapabilityEditable()`): PHP ignores a configured one, and the
    // source answers as for anyone.
    let response = post_configured(
        &test_db,
        "/typeahead/class/PhabricatorTransactionsObjectTypeDatasource/",
        "q=bu&raw=bu&__ajax__=1",
        json!({"phabricator.application-settings": {
            "PHID-APPS-PhabricatorTransactionsApplication": {"policy": {"view": "no-one"}}
        }}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(text.contains(r#"["Build",null,"HMBD","#), "{text}");
    test_db.drop_databases().await;
}

/// `wip/search-tail-6`: the people logs' log types (every type, in the
/// class map's order, filtered by the typed words) and the build
/// initiators: applications, users and their functions, then the Herald
/// rules Alice sees, named by their handles, archived when disabled,
/// found by name prefix or by monogram.
#[tokio::test]
async fn user_log_type_and_build_initiator_typeaheads() {
    let Some(test_db) = setup().await else {
        return;
    };
    let types = payload(&test_db, "PhabricatorUserLogTypeDatasource", "__ajax__=1").await;
    assert_eq!(phids(&types).len(), 20, "{types}");
    assert!(
        types.starts_with(r#"[["Change Password",null,"change-password","#),
        "{types}"
    );
    assert_eq!(
        phids(
            &payload(
                &test_db,
                "PhabricatorUserLogTypeDatasource",
                "q=email+re&raw=email+re&__ajax__=1"
            )
            .await
        ),
        // By name, as the composite sorts its results.
        ["email-reassign", "email-login", "email-remove"]
    );
    test_db
        .execute(
            "INSERT INTO `{ns}_herald`.herald_rule (id, name, authorPHID, contentType, \
               mustMatchAll, dateCreated, dateModified, repetitionPolicy, ruleType, phid, \
               isDisabled) VALUES \
             (1, 'Try builds', 'PHID-USER-bob', 'differential.diff', 1, 1, 1, 'every', \
               'global', 'PHID-HRUL-1', 0), \
             (2, 'Trim', 'PHID-USER-bob', 'differential.diff', 1, 1, 1, 'every', 'global', \
               'PHID-HRUL-2', 1), \
             (3, 'Tracked', 'PHID-USER-bob', 'differential.diff', 1, 1, 1, 'every', \
               'personal', 'PHID-HRUL-3', 0), \
             (4, 'T%', 'PHID-USER-bob', 'differential.diff', 1, 1, 1, 'every', 'global', \
               'PHID-HRUL-4', 0), \
             (5, 'T_x', 'PHID-USER-bob', 'differential.diff', 1, 1, 1, 'every', 'global', \
               'PHID-HRUL-5', 0)",
        )
        .await;
    let rules = payload(
        &test_db,
        "HarbormasterBuildInitiatorDatasource",
        "q=tr&raw=tr&__ajax__=1",
    )
    .await;
    // Personal rules are everyone's to see (`getMostOpenPolicy()`); `%`
    // matches itself only.
    assert_eq!(
        phids(&rules),
        ["PHID-HRUL-1", "PHID-HRUL-2", "PHID-HRUL-3"],
        "{rules}"
    );
    assert!(
        rules.contains(r#"["H2 Trim",null,"PHID-HRUL-2","#),
        "{rules}"
    );
    assert!(rules.contains(r#""Archived""#), "{rules}");
    assert!(rules.contains(r#""fa-bullhorn""#), "{rules}");
    // The name prefix is escaped (`like_escape()`): `%` and `_` match
    // themselves only, not every rule whose name starts with "T".
    for (body, expected) in [
        ("q=t%25&raw=T%25&__ajax__=1", "PHID-HRUL-4"),
        ("q=t_&raw=T_&__ajax__=1", "PHID-HRUL-5"),
    ] {
        let rules = payload(&test_db, "HarbormasterBuildInitiatorDatasource", body).await;
        assert_eq!(phids(&rules), [expected], "{body}: {rules}");
    }
    // A viewer who can't use Herald: no rule names.
    let response = post_configured(
        &test_db,
        "/typeahead/class/HarbormasterBuildInitiatorDatasource/",
        "q=tr&raw=tr&__ajax__=1",
        json!({"phabricator.application-settings": {
            "PHID-APPS-PhabricatorHeraldApplication": {"policy": {"view": "no-one"}}
        }}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(!text.contains("PHID-HRUL-"), "{text}");
    assert!(text.contains("\"payload\":[]"), "{text}");
    assert_eq!(
        phids(
            &payload(
                &test_db,
                "HarbormasterBuildInitiatorDatasource",
                "q=h4&raw=H4&__ajax__=1"
            )
            .await
        ),
        ["PHID-HRUL-4"]
    );
    let everyone = payload(
        &test_db,
        "HarbormasterBuildInitiatorDatasource",
        "q=al&raw=al&__ajax__=1",
    )
    .await;
    assert!(everyone.contains("PHID-USER-alice"), "{everyone}");
    test_db.drop_databases().await;
}

/// `wip/herald-tail-4`: the build plan typeahead reads plans in pages of
/// the limit plus one rather than every plan, and its results are the same:
/// with more plans than the limit, a third of them hidden from Alice and
/// some sharing a name, the first 101 plans she sees by name (then newest
/// first), which the pages neither skip nor repeat.
#[tokio::test]
async fn build_plan_typeahead_pages_through_hidden_plans() {
    let Some(test_db) = setup().await else {
        return;
    };
    // 330 plans; every third hidden; names repeat in pairs so that the
    // `id DESC` tiebreaker crosses page boundaries.
    let rows: Vec<String> = (1..=330_u32)
        .map(|id| {
            let policy = if id % 3 == 0 { "no-one" } else { "users" };
            format!(
                "({id}, 'PHID-HMCP-p{id:04}', 'plan {:03}', 'active', 1, 1, NULL, '{policy}', \
                 '{policy}', '{{}}')",
                id.div_ceil(2)
            )
        })
        .collect();
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_harbormaster`.harbormaster_buildplan (id, phid, name, \
               planStatus, dateCreated, dateModified, planAutoKey, viewPolicy, editPolicy, \
               properties) VALUES {}",
            rows.join(", ")
        ))
        .await;
    let mut expected: Vec<(String, i64)> = (1..=330_i64)
        .filter(|id| id % 3 != 0)
        .map(|id| (format!("plan {:03}", (id + 1) / 2), id))
        .collect();
    expected.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    let expected: Vec<String> = expected
        .iter()
        .take(101)
        .map(|(_, id)| format!("PHID-HMCP-p{id:04}"))
        .collect();
    let plans = payload(&test_db, "HarbormasterBuildPlanDatasource", "__ajax__=1").await;
    assert_eq!(phids(&plans), expected);
    let typed = payload(
        &test_db,
        "HarbormasterBuildPlanDatasource",
        "q=zz&raw=zz&__ajax__=1",
    )
    .await;
    assert_eq!(phids(&typed), expected);
    test_db.drop_databases().await;
}

/// The PHIDs of a payload's results, in order.
fn phids(payload: &str) -> Vec<String> {
    let results: Vec<Vec<serde_json::Value>> = serde_json::from_str(payload).unwrap();
    results
        .iter()
        .map(|result| result[2].as_str().unwrap().to_owned())
        .collect()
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

/// More than a page of browse results: the first hundred, then PHP's
/// "More Results" link to the next offset with the query and the raw query
/// appended; queries `PhutilURI` would encode, and requests with a query
/// string, are PHP's.
#[tokio::test]
async fn browse_more_results() {
    let Some(test_db) = setup().await else {
        return;
    };
    let users: Vec<String> = (100..205)
        .map(|id| {
            format!("({id}, 'PHID-USER-zz{id}', 'zz{id}', '', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0)")
        })
        .collect();
    let tokens: Vec<String> = (100..205).map(|id| format!("('zz{id}', {id})")).collect();
    let version = hash::digest_for_index(br#"a:3:{i:0;s:17:"http://phab.test/";i:1;N;i:2;N;}"#);
    let caches: Vec<String> = (100..205)
        .map(|id| format!("zz{id}"))
        .chain(["alice", "albert", "alfred", "bob"].map(str::to_owned))
        .map(|name| {
            format!(
                "('PHID-USER-{name}', 'y_FPXujT93U3', 'user.profile.image.uri.v1', \
                 '{version},http://phab.test/file/data/zz/profile.png', 'user.profile')"
            )
        })
        .collect();
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_user`.user (id, phid, userName, realName, dateCreated, \
               dateModified, conduitCertificate, isSystemAgent, isDisabled, isAdmin, \
               isEmailVerified, isApproved, accountSecret, isEnrolledInMultiFactor, \
               isMailingList) VALUES {}; \
             INSERT INTO `{{ns}}_user`.user_nametoken (token, userID) VALUES {}; \
             INSERT INTO `{{ns}}_user`.user_cache (userPHID, cacheIndex, cacheKey, cacheData, \
               cacheType) VALUES {}",
            users.join(", "),
            tokens.join(", "),
            caches.join(", ")
        ))
        .await;
    let payload = browse_payload(&test_db, "q=zz&format=html&__ajax__=true&__metablock__=1").await;
    let markup = payload["markup"].as_str().unwrap();
    assert_eq!(markup.matches("typeahead-browse-item grouped").count(), 100);
    assert!(
        markup.ends_with(
            "</div><a href=\"/typeahead/browse/PhabricatorPeopleDatasource/?offset=100&amp;\
             format=html&amp;q=zz&amp;raw=zz\" class=\"typeahead-browse-more\" \
             data-sigil=\"typeahead-browse-more\" data-mustcapture=\"1\">More Results</a>"
        ),
        "{markup}"
    );
    // The dialog: no query, no raw query.
    let payload = browse_payload(&test_db, "__ajax__=true&__metablock__=1&__wflow__=true").await;
    let dialog = payload["dialog"].as_str().unwrap();
    assert!(
        dialog.contains(
            "<a href=\"/typeahead/browse/PhabricatorPeopleDatasource/?offset=100&amp;\
             format=html\" class=\"typeahead-browse-more\""
        ),
        "{dialog}"
    );
    assert_eq!(
        browse_fallback(
            &test_db,
            &format!("{BROWSE}?format=html"),
            "q=zz&__ajax__=true"
        )
        .await,
        "more typeahead browse results than a page"
    );
    assert_eq!(
        browse_fallback(&test_db, BROWSE, "q=zz%20&format=html&__ajax__=true").await,
        "more typeahead browse results than a page"
    );
    test_db.drop_databases().await;
}
