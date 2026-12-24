//! `diffusion.repository.search`'s `uris` and `projects` constraints and
//! its `uris` and `metrics` attachments, and `repository.query`'s
//! `remoteURIs`, against a test database.

use phab_conduit::{Context, Envelope, HttpRequest, Mode, Registry, Response, call};
use phab_core::Config;
use phab_db::testing::TestDatabase;
use serde_json::{Value, json};

const TOKEN: &str = "api-rsrsrsrsrsrsrsrsrsrsrsrsrsrs";

const DATABASES: &[&str] = &[
    "repository",
    "project",
    "user",
    "policy",
    "spaces",
    "conduit",
    "auth",
    "audit",
];

const SEED: &str = "\
    INSERT INTO `{ns}_user`.user (phid, userName, realName, dateCreated, dateModified, \
      conduitCertificate, isSystemAgent, isDisabled, isAdmin, isEmailVerified, isApproved, \
      accountSecret, isEnrolledInMultiFactor, isMailingList) VALUES \
    ('PHID-USER-bob', 'bob', 'Bob', 1, 1, 'c', 0, 0, 0, 1, 1, 's', 0, 0); \
    INSERT INTO `{ns}_conduit`.conduit_token \
      (objectPHID, tokenType, token, expires, dateCreated, dateModified) VALUES \
    ('PHID-USER-bob', 'api', 'TOKEN', NULL, 1, 1); \
    INSERT INTO `{ns}_repository`.repository (id, phid, name, callsign, \
      versionControlSystem, details, dateCreated, dateModified, viewPolicy, editPolicy, \
      pushPolicy) VALUES \
    (1, 'PHID-REPO-hg', 'Central', 'MC', 'hg', '{}', 1, 1, 'users', 'admin', 'admin'), \
    (2, 'PHID-REPO-git', 'Mirror', NULL, 'git', '{}', 1, 1, 'users', 'admin', 'admin'), \
    (3, 'PHID-REPO-secret', 'Secret', 'SEC', 'git', '{}', 1, 1, 'admin', 'admin', 'admin'), \
    (4, 'PHID-REPO-svn', 'Old', 'OLD', 'svn', '{}', 1, 1, 'users', 'admin', 'admin'); \
    INSERT INTO `{ns}_repository`.repository_uri (id, phid, repositoryPHID, uri, \
      builtinProtocol, builtinIdentifier, credentialPHID, ioType, displayType, isDisabled, \
      dateCreated, dateModified) VALUES \
    (1, 'PHID-RURI-1', 'PHID-REPO-hg', 'https://hg.example.com:443/mozilla-central/', NULL, \
      NULL, NULL, 'observe', 'default', 0, 5, 6), \
    (2, 'PHID-RURI-2', 'PHID-REPO-git', 'git@github.com:mozilla/mirror.git', NULL, NULL, \
      'PHID-CDTL-x', 'default', 'always', 1, 7, 8), \
    (3, 'PHID-RURI-3', 'PHID-REPO-git', 'https://phabricator.test/diffusion/2/', 'https', \
      'id', NULL, 'default', 'default', 0, 9, 9), \
    (4, 'PHID-RURI-4', 'PHID-REPO-git', 'https://github.com/mozilla/mirror', NULL, NULL, NULL, \
      'mirror', 'never', 0, 10, 11), \
    (5, 'PHID-RURI-5', 'PHID-REPO-svn', 'svn://svn.example.com/old', NULL, NULL, NULL, \
      'observe', 'default', 0, 1, 1); \
    INSERT INTO `{ns}_repository`.repository_uriindex (repositoryPHID, repositoryURI) VALUES \
    ('PHID-REPO-hg', 'hg.example.com/mozilla-central'), \
    ('PHID-REPO-git', 'github.com/mozilla/mirror'), \
    ('PHID-REPO-secret', 'github.com/mozilla/secret'), \
    ('PHID-REPO-git', '<base-uri>/diffusion/2'); \
    INSERT INTO `{ns}_repository`.repository_summary (repositoryID, size, lastCommitID, \
      epoch) VALUES (2, 3, 2, 20), (1, 0, 0, NULL); \
    INSERT INTO `{ns}_repository`.repository_commit (id, repositoryID, phid, \
      commitIdentifier, epoch, auditStatus, summary, importStatus) VALUES \
    (1, 2, 'PHID-CMIT-1', '1111111111111111111111111111111111111111', 10, 'none', 'S1', 15), \
    (2, 2, 'PHID-CMIT-2', '2222222222222222222222222222222222222222', 20, 'none', 'S2', 15); \
    INSERT INTO `{ns}_repository`.repository_commitdata (commitID, authorName, \
      commitMessage, commitDetails) VALUES \
    (1, 'x', 'Message 1', '[]'), (2, 'x', 'Message 2', '{\"authorEpoch\":\"19\"}'); \
    INSERT INTO `{ns}_project`.project (id, name, phid, authorPHID, dateCreated, \
      dateModified, status, viewPolicy, editPolicy, joinPolicy, icon, color, mailKey, \
      hasWorkboard, hasMilestones, hasSubprojects, projectPath, projectDepth, \
      projectPathKey, properties, subtype, parentProjectPHID, milestoneNumber, \
      primarySlug) VALUES \
    (1, 'Uplift', 'PHID-PROJ-uplift', 'PHID-USER-x', 1, 1, '0', 'users', 'users', 'users', \
      'fa-x', 'blue', 'k', 0, 0, 0, 'p1', 0, 'k001', '{}', 'default', NULL, NULL, 'uplift'), \
    (2, 'Hidden', 'PHID-PROJ-hidden', 'PHID-USER-x', 1, 1, '0', 'admin', 'admin', 'admin', \
      'fa-x', 'blue', 'k', 0, 0, 0, 'p2', 0, 'k002', '{}', 'default', NULL, NULL, 'hidden'), \
    (3, 'Parent', 'PHID-PROJ-parent', 'PHID-USER-x', 1, 1, '0', 'users', 'users', 'users', \
      'fa-x', 'blue', 'k', 0, 0, 1, 'p3', 0, 'k003', '{}', 'default', NULL, NULL, 'parent'), \
    (4, 'Child', 'PHID-PROJ-child', 'PHID-USER-x', 1, 1, '0', 'users', 'users', 'users', \
      'fa-x', 'blue', 'k', 0, 0, 0, 'p3p4', 1, 'k004', '{}', 'default', 'PHID-PROJ-parent', \
      NULL, 'child'), \
    (5, 'Beta', 'PHID-PROJ-beta', 'PHID-USER-x', 1, 1, '0', 'users', 'users', 'users', \
      'fa-x', 'blue', 'k', 0, 0, 0, 'p5', 0, 'k005', '{}', 'default', NULL, NULL, 'beta'); \
    INSERT INTO `{ns}_project`.project_slug (projectPHID, slug, dateCreated, dateModified) \
      VALUES ('PHID-PROJ-uplift', 'uplift', 1, 1), ('PHID-PROJ-hidden', 'hidden', 1, 1), \
      ('PHID-PROJ-parent', 'parent', 1, 1), ('PHID-PROJ-child', 'child', 1, 1), \
      ('PHID-PROJ-beta', 'beta', 1, 1), ('PHID-PROJ-beta', 'beta-train', 1, 1); \
    INSERT INTO `{ns}_repository`.edge (src, type, dst, dateCreated, seq) VALUES \
    ('PHID-REPO-hg', 41, 'PHID-PROJ-uplift', 1, 0), \
    ('PHID-REPO-git', 41, 'PHID-PROJ-uplift', 1, 0), \
    ('PHID-REPO-git', 41, 'PHID-PROJ-beta', 1, 0), \
    ('PHID-REPO-secret', 41, 'PHID-PROJ-uplift', 1, 0), \
    ('PHID-REPO-hg', 41, 'PHID-PROJ-hidden', 1, 0)";

async fn call_method(context: &Context, method: &str, params: Value) -> Response {
    let mut registry = Registry::default();
    phab_app_diffusion::register(&mut registry);
    let mut params = params;
    params["__conduit__"] = json!({"token": TOKEN});
    let body: String = form_urlencoded::Serializer::new(String::new())
        .append_pair("params", &params.to_string())
        .finish();
    let http = HttpRequest {
        body,
        ..HttpRequest::default()
    };
    call::dispatch(
        context,
        &registry,
        method,
        &http,
        Mode::Shadow,
        1_700_000_000,
    )
    .await
    .response
}

async fn search(context: &Context, params: Value) -> Response {
    call_method(context, "diffusion.repository.search", params).await
}

async fn answer(context: &Context, params: Value) -> Value {
    match search(context, params.clone()).await {
        Response::Envelope(Envelope {
            result,
            error_code: None,
            ..
        }) => result,
        other => panic!("{params}: expected an answer, got {other:?}"),
    }
}

async fn ids(context: &Context, params: Value) -> Vec<i64> {
    answer(context, params)
        .await
        .get("data")
        .and_then(Value::as_array)
        .expect("data")
        .iter()
        .map(|repository| repository["id"].as_i64().expect("id"))
        .collect()
}

async fn setup() -> Option<(TestDatabase, Context)> {
    let test_db = TestDatabase::create(DATABASES).await?;
    test_db.execute(&SEED.replace("TOKEN", TOKEN)).await;
    let mut config = Config::default();
    if let Value::Object(map) = json!({"phabricator.base-uri": "http://phabricator.test/"}) {
        config.push_layer("test", map);
    }
    let context = Context {
        database: test_db.database().clone(),
        config,
        hostname: "web1".to_owned(),
    };
    Some((test_db, context))
}

#[tokio::test]
async fn searches_by_uri() {
    let Some((test_db, context)) = setup().await else {
        return;
    };

    // Each URI as a Git, Subversion and Mercurial URI: `.git` and the
    // default port don't matter, the install's domain is `<base-uri>`, and
    // a repository the viewer can't see stays hidden.
    for (uris, expected) in [
        (json!(["https://github.com/mozilla/mirror.git"]), vec![2]),
        (json!(["git@github.com:mozilla/mirror"]), vec![2]),
        (json!(["ssh://hg@hg.example.com/mozilla-central"]), vec![1]),
        (
            json!(["https://phabricator.test/diffusion/2/x.git"]),
            vec![2],
        ),
        (
            json!([
                "https://hg.example.com/mozilla-central",
                "github.com:mozilla/mirror"
            ]),
            vec![2, 1],
        ),
        (json!(["https://github.com/mozilla/secret"]), vec![]),
        (json!(["https://nowhere.example.com/x"]), vec![]),
        // An empty list is no constraint.
        (json!([]), vec![2, 4, 1]),
    ] {
        assert_eq!(
            ids(&context, json!({"constraints": {"uris": uris}})).await,
            expected,
            "{uris}"
        );
    }
    // `repository.query`'s `remoteURIs`, by ID.
    let Response::Envelope(Envelope { result, .. }) = call_method(
        &context,
        "repository.query",
        json!({"remoteURIs": ["https://github.com/mozilla/mirror"]}),
    )
    .await
    else {
        panic!("repository.query");
    };
    assert_eq!(result[0]["id"], json!("2"));
    assert_eq!(result.as_array().map(Vec::len), Some(1));
    // URIs `PhutilURI` may read differently.
    assert!(matches!(
        search(
            &context,
            json!({"constraints": {"uris": ["https://h/x?y"]}})
        )
        .await,
        Response::Fallback(_)
    ));

    test_db.drop_databases().await;
}

#[tokio::test]
async fn searches_by_project() {
    let Some((test_db, context)) = setup().await else {
        return;
    };

    for (projects, expected) in [
        // moz-phab's uplift trains: the hashtag, any case.
        (json!(["uplift"]), vec![2, 1]),
        (json!(["UpLift"]), vec![2, 1]),
        (json!(["PHID-PROJ-uplift"]), vec![2, 1]),
        // Every project; a secondary hashtag.
        (json!(["uplift", "beta-train"]), vec![2]),
        (json!(["uplift", "PHID-PROJ-uplift"]), vec![2, 1]),
        // A project the viewer can't see, or no project: no result.
        (json!(["hidden"]), vec![]),
        (json!(["PHID-PROJ-hidden"]), vec![]),
        (json!(["uplift", "nope"]), vec![]),
        (json!(["PHID-USER-bob"]), vec![]),
        (json!([]), vec![2, 4, 1]),
    ] {
        assert_eq!(
            ids(&context, json!({"constraints": {"projects": projects}})).await,
            expected,
            "{projects}"
        );
    }
    // Descendants, functions, other alphabets, and the cursors of an
    // empty query are PHP's.
    for projects in [
        json!(["parent"]),
        json!(["members(uplift)"]),
        json!(["null()"]),
        json!(["équipe"]),
    ] {
        assert!(
            matches!(
                search(&context, json!({"constraints": {"projects": projects}})).await,
                Response::Fallback(_)
            ),
            "{projects}"
        );
    }
    assert!(matches!(
        search(
            &context,
            json!({"constraints": {"projects": ["hidden"]}, "after": "1"})
        )
        .await,
        Response::Fallback(_)
    ));

    test_db.drop_databases().await;
}

#[tokio::test]
async fn attaches_uris_and_metrics() {
    let Some((test_db, context)) = setup().await else {
        return;
    };

    let result = answer(
        &context,
        json!({"constraints": {"ids": [1, 2]},
               "attachments": {"metrics": true, "uris": true, "projects": true}}),
    )
    .await;
    let git = &result["data"][0];
    assert_eq!(git["id"], json!(2));
    // In the request's order.
    let keys: Vec<&String> = git["attachments"]
        .as_object()
        .expect("attachments")
        .keys()
        .collect();
    assert_eq!(keys, ["metrics", "uris", "projects"]);
    assert_eq!(
        git["attachments"]["uris"]["uris"],
        json!([
            {
                "id": "4",
                "type": "RURI",
                "phid": "PHID-RURI-4",
                "fields": {
                    "repositoryPHID": "PHID-REPO-git",
                    "uri": {
                        "raw": "https://github.com/mozilla/mirror",
                        "display": "https://github.com/mozilla/mirror",
                        "effective": "https://github.com/mozilla/mirror",
                        "normalized": "github.com/mozilla/mirror",
                    },
                    "io": {"raw": "mirror", "default": "none", "effective": "mirror"},
                    "display": {"raw": "never", "default": "never", "effective": "never"},
                    "credentialPHID": null,
                    "disabled": false,
                    "builtin": {"protocol": null, "identifier": null},
                    "dateCreated": "10",
                    "dateModified": "11",
                },
            },
            {
                "id": "2",
                "type": "RURI",
                "phid": "PHID-RURI-2",
                "fields": {
                    "repositoryPHID": "PHID-REPO-git",
                    "uri": {
                        "raw": "git@github.com:mozilla/mirror.git",
                        "display": "git@github.com:mozilla/mirror.git",
                        "effective": "git@github.com:mozilla/mirror.git",
                        "normalized": "github.com/mozilla/mirror",
                    },
                    "io": {"raw": "default", "default": "none", "effective": "none"},
                    "display": {"raw": "always", "default": "never", "effective": "always"},
                    "credentialPHID": "PHID-CDTL-x",
                    "disabled": true,
                    "builtin": {"protocol": null, "identifier": null},
                    "dateCreated": "7",
                    "dateModified": "8",
                },
            },
        ])
    );
    assert_eq!(git["attachments"]["metrics"]["commitCount"], json!(3));
    let recent = &git["attachments"]["metrics"]["recentCommit"];
    assert_eq!(
        recent["identifier"],
        json!("2222222222222222222222222222222222222222")
    );
    assert_eq!(recent["message"], json!("Message 2"));
    assert_eq!(recent["author"]["epoch"], json!(19));
    assert_eq!(recent.get("policy"), None);
    assert_eq!(
        git["attachments"]["projects"],
        json!({"projectPHIDs": ["PHID-PROJ-beta", "PHID-PROJ-uplift"]})
    );
    let hg = &result["data"][1];
    assert_eq!(
        hg["attachments"]["metrics"],
        json!({"commitCount": 0, "recentCommit": null})
    );
    assert_eq!(
        hg["attachments"]["uris"]["uris"][0]["fields"]["uri"],
        json!({
            "raw": "https://hg.example.com:443/mozilla-central/",
            "display": "https://hg.example.com/mozilla-central/",
            "effective": "https://hg.example.com/mozilla-central/",
            "normalized": "hg.example.com/mozilla-central",
        })
    );
    test_db.drop_databases().await;
}

#[tokio::test]
async fn attaches_subversion_and_empty_repositories() {
    let Some((test_db, context)) = setup().await else {
        return;
    };

    // Subversion URIs have no normalized form.
    assert!(matches!(
        search(
            &context,
            json!({"constraints": {"ids": [4]}, "attachments": {"uris": true}})
        )
        .await,
        Response::Fallback(_)
    ));
    // A repository without a summary.
    let result = answer(
        &context,
        json!({"constraints": {"ids": [4]}, "attachments": {"metrics": true}}),
    )
    .await;
    assert_eq!(
        result["data"][0]["attachments"]["metrics"],
        json!({"commitCount": 0, "recentCommit": null})
    );

    test_db.drop_databases().await;
}
