//! The results of fulltext searches (`/search/query/<key>/`), in the
//! Phabricator style, against a test database: the ranking, the policy
//! filtering of the results and what goes to PHP.

use std::sync::Arc;

use axum::body::{self, Body};
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use phab_app_search::ferret::{self, Document};
use phab_app_search::object::Kind;
use phab_core::{Config, hash};
use phab_db::Database;
use phab_db::testing::TestDatabase;
use phab_web::{FALLBACK_HEADER, WebState};
use tower::ServiceExt;

const NOW: i64 = 1_700_000_000;
const DIGEST_KEY_HEX: &str = "00112233445566778899aabbccddeeff";
const ALICE: &str = "phsid=alice-token; phab_ui=rust";
const BOB: &str = "phsid=bob-token; phab_ui=rust";
/// The base URI, which the profile image cache versions depend on.
const BASE: &str = "http://phab-rust-1.tail153c3.ts.net/";
/// The cached profile image of a user without one, for [`BASE`].
const IMAGE: &str = "WjGBis3NO3aU,http://phab-rust-1.tail153c3.ts.net/res/default/profile.png";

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

/// Indexes the revision `phid` with its title, as the indexer does.
async fn index(test_db: &TestDatabase, phid: &str, title: &str, modified: i64) {
    let corpus = ferret::build(&[("titl".to_owned(), title.to_owned())]).unwrap();
    let document = Document {
        object_phid: phid.to_owned(),
        is_closed: false,
        epoch_created: 1,
        epoch_modified: modified,
        author_phid: Some("PHID-USER-alice".to_owned()),
        owner_phid: None,
    };
    ferret::write(
        test_db.database(),
        Kind::Revision.ferret(),
        &document,
        &corpus,
    )
    .await
    .unwrap();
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

/// alice and bob, with the caches PHP fills for their pages; three
/// revisions, one only bob sees; saved queries.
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
        "search",
        "dashboard",
        "calendar",
        "application",
        "config",
        "cache",
        "conduit",
        "metamta",
        "harbormaster",
        "herald",
        "worker",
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
            "INSERT INTO `{{ns}}_user`.user (phid, userName, realName, dateCreated, dateModified, \
               conduitCertificate, isSystemAgent, isDisabled, isAdmin, isEmailVerified, isApproved, \
               accountSecret, isEnrolledInMultiFactor, isMailingList, availabilityCache, \
               availabilityCacheTTL) VALUES \
             ('PHID-USER-alice', 'alice', 'Alice', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0, \
               '{{\"until\":null}}', {ttl}), \
             ('PHID-USER-bob', 'bob', 'Bob', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0, \
               '{{\"until\":null}}', {ttl}); \
             INSERT INTO `{{ns}}_cache`.cache_general (cacheKeyHash, cacheKey, cacheFormat, \
               cacheData, cacheCreated, cacheExpires) VALUES {favicons}; \
             INSERT INTO `{{ns}}_user`.user_cache (userPHID, cacheIndex, cacheKey, cacheData, \
               cacheType) VALUES \
             ('PHID-USER-alice', 'y_FPXujT93U3', 'user.profile.image.uri.v1', '{IMAGE}', \
               'user.profile'), \
             ('PHID-USER-bob', 'y_FPXujT93U3', 'user.profile.image.uri.v1', '{IMAGE}', \
               'user.profile'), \
             ('PHID-USER-alice', '{count_index}', 'user.notification.count.v1', '0', \
               'user.notification.count'), \
             ('PHID-USER-bob', '{count_index}', 'user.notification.count.v1', '0', \
               'user.notification.count'); \
             INSERT INTO `{{ns}}_auth`.auth_hmackey (keyName, keyValue, dateCreated, dateModified) \
             VALUES ('session.digest', '{DIGEST_KEY_HEX}', 1, 1), ('csrf', '6b3379', 1, 1); \
             INSERT INTO `{{ns}}_user`.phabricator_session \
               (userPHID, type, sessionKey, sessionStart, sessionExpires, phid, isPartial) VALUES \
             ('PHID-USER-alice', 'web', '{alice}', 1, {expires}, 'PHID-SSSN-1', 0), \
             ('PHID-USER-bob', 'web', '{bob}', 1, {expires}, 'PHID-SSSN-2', 0); \
             INSERT INTO `{{ns}}_differential`.differential_revision (id, title, phid, status, \
               summary, testPlan, authorPHID, dateCreated, dateModified, attached, mailKey, \
               viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES \
             (1, 'Make the tab padding configurable', 'PHID-DREV-1', 'needs-review', '', '', \
               'PHID-USER-alice', 1, 1, '{{}}', 'k', 'users', 'users', NULL, '{{}}', 'PHID-DIFF-1'), \
             (2, 'Secret tab work', 'PHID-DREV-2', 'needs-review', '', '', \
               'PHID-USER-bob', 1, 1, '{{}}', 'k', 'PHID-USER-bob', 'PHID-USER-bob', NULL, '{{}}', \
               'PHID-DIFF-2'), \
             (3, 'Use the padding <variable>', 'PHID-DREV-3', 'published', '', '', \
               'PHID-USER-alice', 1, 1, '{{}}', 'k', 'users', 'users', NULL, '{{}}', \
               'PHID-DIFF-3'); \
             INSERT INTO `{{ns}}_search`.search_savedquery (engineClassName, parameters, \
               dateCreated, dateModified, queryKey) VALUES \
             ('PhabricatorSearchApplicationSearchEngine', '{{\"query\":\"tab\"}}', 1, 1, 'tab000000001'), \
             ('PhabricatorSearchApplicationSearchEngine', '{{\"query\":\"padding\"}}', 1, 1, 'pad000000001'), \
             ('PhabricatorSearchApplicationSearchEngine', '{{\"query\":\"nothing\"}}', 1, 1, 'non000000001'), \
             ('PhabricatorSearchApplicationSearchEngine', '{{\"query\":\"what:ever\"}}', 1, 1, 'err000000001')",
            alice = session_key("alice-token"),
            bob = session_key("bob-token"),
            expires = NOW + 29 * 86_400,
            ttl = NOW + 86_400,
            count_index = hash::digest_for_index(b"user.notification.count.v1"),
        ))
        .await;
    index(
        &test_db,
        "PHID-DREV-1",
        "Make the tab padding configurable",
        10,
    )
    .await;
    index(&test_db, "PHID-DREV-2", "Secret tab work", 20).await;
    index(&test_db, "PHID-DREV-3", "Use the padding <variable>", 30).await;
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
    phab_web::router::<State>()
        .with_state(state)
        .oneshot(
            Request::get(path)
                .header(header::COOKIE, cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

/// The page at `path`, which Rust must draw.
async fn page(test_db: &TestDatabase, path: &str, cookie: &str) -> String {
    let response = get(test_db, path, cookie).await;
    let status = response.status();
    let reason = response
        .headers()
        .get(FALLBACK_HEADER)
        .map(|reason| reason.to_str().unwrap().to_owned());
    let bytes = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK, "{path}: {reason:?}");
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn fallback_reason(test_db: &TestDatabase, path: &str, cookie: &str) -> String {
    let response = get(test_db, path, cookie).await;
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST, "{path}");
    response.headers()[FALLBACK_HEADER]
        .to_str()
        .unwrap()
        .to_owned()
}

/// The titles of the results, in order.
fn results(page: &str) -> Vec<&str> {
    page.split("class=\"phui-oi-link\" title=\"")
        .skip(1)
        .map(|rest| &rest[..rest.find('"').unwrap()])
        .collect()
}

async fn results_are_filtered_by_policy(test_db: &TestDatabase) {
    let alice = page(test_db, "/search/query/tab000000001/", ALICE).await;
    assert_eq!(
        results(&alice),
        ["D1: Make the tab padding configurable"],
        "{alice}"
    );
    assert!(alice.contains("D1: Make the <strong>tab</strong> padding configurable</a>"));
    assert!(
        alice.contains("<title>Query: Advanced Search</title>"),
        "{alice}"
    );
    assert!(alice.contains("Searched For: "));
    assert!(!alice.contains("Secret"));

    // bob sees his revision; same rank, the latest modified first.
    let bob = page(test_db, "/search/query/tab000000001/", BOB).await;
    assert_eq!(
        results(&bob),
        [
            "D2: Secret tab work",
            "D1: Make the tab padding configurable"
        ]
    );
}

async fn results_are_ranked_and_escaped(test_db: &TestDatabase) {
    let padding = page(test_db, "/search/query/pad000000001/", ALICE).await;
    assert_eq!(
        results(&padding),
        [
            "D3: Use the padding &lt;variable&gt;",
            "D1: Make the tab padding configurable"
        ],
        "{padding}"
    );
    assert!(padding.contains("D3: Use the <strong>padding</strong> &lt;variable&gt;</a>"));
    // The published revision is closed.
    assert!(padding.contains(
        "<li class=\"phui-oi phui-oi-with-attrs phui-oi-no-bar phui-oi-disabled phui-oi-standard\""
    ));
    assert!(padding.contains("<span class=\"phui-oi-attribute-spacer\">·</span>Closed</li>"));

    let none = page(test_db, "/search/query/non000000001/", ALICE).await;
    assert!(none.contains("No results found for this query."), "{none}");
    let all = page(test_db, "/search/query/all/", ALICE).await;
    assert_eq!(results(&all).len(), 2, "{all}");
    assert!(all.contains("<title>Query: All Documents</title>"));
    // `/search/`: the default query's results, its form posted to itself.
    let default = page(test_db, "/search/", ALICE).await;
    assert_eq!(results(&default).len(), 2, "{default}");
    assert!(default.contains("<title>Query: All Documents</title>"));
    assert!(
        default.contains(r#"action="/search/" method="POST""#),
        "{default}"
    );
    // A saved query's results offer to save it.
    let tab = page(test_db, "/search/query/tab000000001/", ALICE).await;
    assert!(
        tab.contains(r#"href="/search/edit/key/tab000000001/""#),
        "{tab}"
    );
}

/// `/search/query/advanced/`: the form alone; without `?query=`, of the
/// empty query, saved first as PHP saves it; with it, of that query.
async fn advanced_search_shows_the_form(test_db: &TestDatabase) {
    let advanced = page(test_db, "/search/query/advanced/", ALICE).await;
    assert!(
        advanced.contains("<title>Query: Advanced Search</title>"),
        "{advanced}"
    );
    assert!(
        advanced.contains(r#"action="/search/query/advanced/""#),
        "{advanced}"
    );
    assert!(advanced.contains(r#"name="jump" value="no""#), "{advanced}");
    assert!(!advanced.contains("Save Query"), "{advanced}");
    assert!(!advanced.contains("No results found"), "{advanced}");
    let saved: i64 = phab_db::sqlx::query_scalar(&format!(
        "SELECT COUNT(*) FROM {} WHERE engineClassName = \
         'PhabricatorSearchApplicationSearchEngine' AND parameters = \
         '{{\"query\":null,\"statuses\":[],\"types\":[],\"authorPHIDs\":[],\
         \"ownerPHIDs\":[],\"subscriberPHIDs\":[],\"projectPHIDs\":[]}}'",
        test_db.database().table("search", "search_savedquery")
    ))
    .fetch_one(test_db.database().pool())
    .await
    .unwrap();
    assert_eq!(saved, 1);
    // Again: the same row.
    page(test_db, "/search/query/advanced/", ALICE).await;
    let tab = page(test_db, "/search/query/advanced/?query=tab000000001", ALICE).await;
    assert!(tab.contains(r#"name="query" value="tab""#), "{tab}");
    let response = get(test_db, "/search/query/advanced/?query=missing00001", ALICE).await;
    assert_ne!(response.status(), StatusCode::OK);
    // `wip/search-tail-6`: the "Saved Queries" page, which Rust answered
    // as a saved query no one has (a 404).
    let saved = page(test_db, "/search/query/edit/", ALICE).await;
    assert!(saved.contains("<title>Saved Queries</title>"), "{saved}");
    assert!(saved.contains(r#"href="/search/query/open/""#), "{saved}");
}

async fn other_requests_go_to_php(test_db: &TestDatabase) {
    // A query PHP's compiler rejects: its exception's message as the box's
    // "Query Errors", no results; the advanced search (which runs nothing)
    // shows the form alone.
    let rejected = page(test_db, "/search/query/err000000001/", ALICE).await;
    assert!(
        rejected.contains(
            "<h1 class=\"phui-info-view-head\">Query Errors</h1><div class=\"phui-info-view-body\">\
             Unknown search function &quot;what&quot;. Supported functions are: "
        ),
        "{rejected}"
    );
    assert!(!rejected.contains("No results found"), "{rejected}");
    assert!(!rejected.contains("Searched For:"), "{rejected}");
    let form = page(test_db, "/search/query/advanced/?query=err000000001", ALICE).await;
    assert!(form.contains(r#"name="query" value="what:ever""#), "{form}");
    assert!(!form.contains("Query Errors"), "{form}");
    // The advanced search of a builtin query: the named query's page,
    // its form hidden behind "Edit Query" (`wip/system-tail-5`).
    let all = page(test_db, "/search/query/advanced/?query=all", ALICE).await;
    assert!(all.contains("<title>Query: All Documents</title>"), "{all}");
    assert!(all.contains("Edit Query"), "{all}");
    assert!(!all.contains("Save Query"), "{all}");
    let open = page(test_db, "/search/query/advanced/?query=open", ALICE).await;
    assert!(
        open.contains("<title>Query: Open Documents</title>"),
        "{open}"
    );
    assert!(open.contains(r#"value="open" checked="checked""#), "{open}");
    let response = get(test_db, "/search/query/missing00001/", ALICE).await;
    assert_ne!(response.status(), StatusCode::OK);
}

/// `GET /search/?query=...` which isn't a jump: the query is saved as
/// `buildSavedQueryFromRequest()` builds it, and its results shown at
/// `/search/`, filtered by each viewer's policies; queries which might be
/// jumps and other parameters are PHP's, before anything is written.
async fn searches_from_the_request_are_saved(test_db: &TestDatabase) {
    const TAB: &str = "{\"query\":\"tab\",\"statuses\":[],\"types\":[],\"authorPHIDs\":[],\
                       \"ownerPHIDs\":[],\"subscriberPHIDs\":[],\"projectPHIDs\":[]}";
    let count = |parameters: &'static str| async move {
        phab_db::sqlx::query_scalar::<_, i64>(&format!(
            "SELECT COUNT(*) FROM {} WHERE engineClassName = \
             'PhabricatorSearchApplicationSearchEngine' AND parameters = '{parameters}'",
            test_db.database().table("search", "search_savedquery")
        ))
        .fetch_one(test_db.database().pool())
        .await
        .unwrap()
    };
    assert_eq!(count(TAB).await, 0);
    let alice = page(test_db, "/search/?query=tab", ALICE).await;
    assert_eq!(
        results(&alice),
        ["D1: Make the tab padding configurable"],
        "{alice}"
    );
    assert!(alice.contains("<title>Query: Advanced Search</title>"));
    assert!(
        alice.contains(r#"action="/search/" method="POST""#),
        "{alice}"
    );
    // The controller's own key is unset: "Edit Query" opens the empty form.
    assert!(
        alice.contains(r#"href="/search/query/advanced/?query=""#),
        "{alice}"
    );
    assert_eq!(count(TAB).await, 1);
    let key = phab_web_key("tab");
    assert!(
        alice.contains(&format!(r#"href="/search/edit/key/{key}/""#)),
        "{alice}"
    );
    // A repeated search keeps the row; bob sees his own revision.
    let bob = page(test_db, "/search/?query=tab", BOB).await;
    assert_eq!(
        results(&bob),
        [
            "D2: Secret tab work",
            "D1: Make the tab padding configurable"
        ]
    );
    assert_eq!(count(TAB).await, 1);
    let response = get(test_db, &format!("/search/query/{key}/"), ALICE).await;
    assert_eq!(response.status(), StatusCode::OK);
    // `jump=no` and a first page's offset are read, not saved.
    let again = page(test_db, "/search/?query=tab&jump=no&offset=0", ALICE).await;
    assert_eq!(results(&again).len(), 1, "{again}");
    assert_eq!(count(TAB).await, 1);
    // What PHP answers, before saving anything.
    let rows = || async {
        phab_db::sqlx::query_scalar::<_, i64>(&format!(
            "SELECT COUNT(*) FROM {}",
            test_db.database().table("search", "search_savedquery")
        ))
        .fetch_one(test_db.database().pool())
        .await
        .unwrap()
    };
    let before = rows().await;
    for (path, reason) in [
        ("/search/?query=tab&types=DREV", "a search with options"),
        ("/search/?query=tab&query=pad", "a search with options"),
        // PHIDs of objects which exist, and of types Rust doesn't look up.
        (
            "/search/?query=PHID-USER-bob",
            "searches which might be jumps",
        ),
        (
            "/search/?query=PHID-TASK-nobody",
            "searches which might be jumps",
        ),
        ("/search/?query=a%0Db&jump=no", "unusual search parameters"),
        ("/search/?offset=100", "the search page"),
    ] {
        assert_eq!(
            fallback_reason(test_db, path, ALICE).await,
            reason,
            "{path}"
        );
    }
    assert_eq!(rows().await, before);
    // A PHID no user has: no jump, a fulltext search (in the modern style,
    // PHP's; its query, a dozen ngrams, is one the empty test tables leave
    // MySQL's optimizer exploring for minutes).
    assert_eq!(
        fallback_reason(test_db, "/search/?query=PHID-USER-nobody", ALICE_MODERN).await,
        "a fulltext search"
    );
    assert_eq!(
        fallback_reason(test_db, "/search/?query=PHID-USER-bob", ALICE_MODERN).await,
        "searches which might be jumps"
    );
    // A query PHP's compiler rejects is saved too, and shows its error.
    let rejected = page(test_db, "/search/?query=%22tab", ALICE).await;
    assert!(
        rejected.contains("<h1 class=\"phui-info-view-head\">Query Errors</h1>"),
        "{rejected}"
    );
    assert_eq!(rows().await, before + 1);
}

/// The key `PhabricatorSavedQuery::save()` gives the query `text` with the
/// other fields empty.
fn phab_web_key(text: &str) -> String {
    let serialized = format!(
        "a:7:{{s:5:\"query\";s:{}:\"{text}\";s:8:\"statuses\";a:0:{{}}s:5:\"types\";a:0:{{}}\
         s:11:\"authorPHIDs\";a:0:{{}}s:10:\"ownerPHIDs\";a:0:{{}}s:15:\"subscriberPHIDs\";a:0:{{}}\
         s:12:\"projectPHIDs\";a:0:{{}}}}",
        text.len()
    );
    phab_core::hash::digest_for_index(
        format!("PhabricatorSearchApplicationSearchEngine{serialized}").as_bytes(),
    )
}

const ALICE_MODERN: &str = "phsid=alice-token; phab_ui=rust; phab_style=modern";

/// The modern style: the same results, filtered by the same policies,
/// with the terms in bold and the titles escaped.
async fn results_render_in_the_modern_style(test_db: &TestDatabase) {
    let alice = page(test_db, "/search/query/tab000000001/", ALICE_MODERN).await;
    assert!(alice.contains("<title>Search Results"), "{alice}");
    assert!(
        alice.contains(
            "<p class=\"fulltext-tokens\">Searched For: <span class=\"tag\">tab</span></p>"
        ),
        "{alice}"
    );
    assert!(
        alice
            .contains("<a href=\"/D1\">D1: Make the <strong>tab</strong> padding configurable</a>"),
        "{alice}"
    );
    // Bob's secret revision isn't Alice's to see.
    assert!(!alice.contains("Secret"), "{alice}");
    assert!(!alice.contains("phui-oi"), "{alice}");
    let bob = page(
        test_db,
        "/search/query/tab000000001/",
        "phsid=bob-token; phab_style=modern",
    )
    .await;
    assert!(
        bob.contains("D2: Secret <strong>tab</strong> work"),
        "{bob}"
    );
    let padding = page(test_db, "/search/query/pad000000001/", ALICE_MODERN).await;
    let escaped = padding
        .find("D3: Use the <strong>padding</strong> &lt;variable&gt;</a>")
        .expect("D3, escaped");
    let older = padding.find("D1: Make the tab").expect("D1");
    assert!(escaped < older, "{padding}");
    assert!(!padding.contains("<variable>"), "{padding}");
    // The published revision is closed.
    assert!(padding.contains("<li class=\"hm-disabled\">"), "{padding}");
    assert!(padding.contains(" \u{b7} Closed</p>"), "{padding}");
    let none = page(test_db, "/search/query/non000000001/", ALICE_MODERN).await;
    assert!(none.contains("No results found for this query."), "{none}");
    let all = page(test_db, "/search/query/all/", ALICE_MODERN).await;
    assert!(all.contains("<title>All Documents"), "{all}");
    assert!(
        all.contains("<a href=\"/search/query/all/\" aria-current=\"page\">All Documents</a>"),
        "{all}"
    );
    // What PHP must answer in either style.
    assert_eq!(
        fallback_reason(test_db, "/search/query/err000000001/", ALICE_MODERN).await,
        "a query PHP's compiler rejects"
    );
    assert_eq!(
        fallback_reason(test_db, "/search/query/advanced/", ALICE_MODERN).await,
        "the fulltext search form"
    );
}

/// One set of databases for every check.
#[tokio::test]
async fn fulltext_results() {
    let Some(test_db) = setup().await else {
        return;
    };
    results_are_filtered_by_policy(&test_db).await;
    results_are_ranked_and_escaped(&test_db).await;
    other_requests_go_to_php(&test_db).await;
    advanced_search_shows_the_form(&test_db).await;
    searches_from_the_request_are_saved(&test_db).await;
    results_render_in_the_modern_style(&test_db).await;
    test_db.drop_databases().await;
}
