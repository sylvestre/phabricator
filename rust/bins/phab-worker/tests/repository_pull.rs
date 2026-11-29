//! `PhabricatorRepositoryPullEngine` for remotes which are not local
//! paths, against a throwaway `MySQL` database: Git's dumb HTTP protocol
//! from a small server of this file (with a Passphrase password),
//! `git daemon` when this host has it, fetch rules, a working copy to
//! create, and the status messages of a failed fetch, with the rows PHP's
//! pull engine and `bin/repository update` write (derived from the PHP
//! code, see each test).
//!
//! The origin is the history of `scripts/seed-dev-git-repo.sh`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use phab_app_diffusion::import::repository::ImportRepository;
use phab_app_diffusion::import::{ImportError, update};
use phab_core::Config;
use phab_db::testing::TestDatabase;
use phab_db::{Database, rows};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

const C3: &str = "59965686ade70d003a571d2352862b01b4c3c3b8";
const C5: &str = "81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4";

const REPOSITORY: &str = "PHID-REPO-fab";
const CREDENTIAL: &str = "PHID-CDTL-pull";
/// The databases `bin/repository update` reads and writes.
const DATABASES: &[&str] = &[
    "repository",
    "passphrase",
    "worker",
    "user",
    "herald",
    "file",
    "differential",
    "audit",
    "auth",
    "harbormaster",
];

fn git(directory: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(directory)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", "/nonexistent")
        .output()
        .expect("running git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// A server of Git's dumb HTTP protocol: the files under `root`, the list
/// of refs behind HTTP basic authentication when it has a password. It
/// records the paths asked for and the `Authorization` headers.
struct DumbHttp {
    port: u16,
    seen: Arc<Mutex<Vec<Request>>>,
}

/// A path asked for, and the `Authorization` header.
type Request = (String, Option<String>);

impl DumbHttp {
    async fn start(root: PathBuf, password: Option<(&str, &str)>) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let expected = password.map(|(user, pass)| {
            format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"))
            )
        });
        let recorded = Arc::clone(&seen);
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let root = root.clone();
                let expected = expected.clone();
                let recorded = Arc::clone(&recorded);
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut buffer = [0; 4096];
                    while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                        match stream.read(&mut buffer).await {
                            Ok(0) | Err(_) => return,
                            Ok(read) => request.extend_from_slice(&buffer[..read]),
                        }
                    }
                    let request = String::from_utf8_lossy(&request).into_owned();
                    let target = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
                    let path = target.split('?').next().unwrap_or("/").to_owned();
                    let authorization = request.lines().find_map(|line| {
                        line.strip_prefix("Authorization: ")
                            .or_else(|| line.strip_prefix("authorization: "))
                            .map(str::to_owned)
                    });
                    recorded
                        .lock()
                        .unwrap()
                        .push((path.clone(), authorization.clone()));
                    let file = root.join(path.trim_start_matches('/'));
                    // Git's dumb HTTP client drops the URL's credentials
                    // after the first request, which it takes for a
                    // redirection: only the list of refs needs them.
                    let guarded = path.ends_with("/info/refs");
                    let response = if guarded && expected.is_some() && authorization != expected {
                        b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"git\"\r\n\
                          Content-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_vec()
                    } else if path.contains("..") || !file.is_file() {
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_vec()
                    } else {
                        let body = std::fs::read(&file).unwrap();
                        let mut response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\
                             Content-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .into_bytes();
                        response.extend(body);
                        response
                    };
                    let _ = stream.write_all(&response).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        Self { port, seen }
    }

    fn authorizations(&self) -> Vec<Option<String>> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .map(|(_, authorization)| authorization.clone())
            .collect()
    }
}

struct Fixture {
    test_db: TestDatabase,
    directory: tempfile::TempDir,
}

/// R3 (rFAB), observed, at `<temp>/<local>` (which may not exist), with
/// these details (`{origin}` is the seeded origin's path) and credential.
async fn fixture(details: &str, local: &str, credential: Option<&str>) -> Option<Fixture> {
    let test_db = TestDatabase::create(DATABASES).await?;
    let directory = tempfile::tempdir().expect("a temporary directory");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/seed-dev-git-repo.sh");
    let origin = directory.path().join("2");
    let output = Command::new("sh")
        .arg(script)
        .arg(&origin)
        .output()
        .expect("running seed-dev-git-repo.sh");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // What the dumb HTTP protocol reads.
    git(&origin, &["update-server-info"]);
    let details = details.replace("{origin}", &origin.display().to_string());
    let credential = credential.map_or_else(|| "NULL".to_owned(), |phid| format!("'{phid}'"));
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_repository`.repository (id, phid, name, callsign, \
               versionControlSystem, details, dateCreated, dateModified, viewPolicy, editPolicy, \
               pushPolicy, localPath, credentialPHID) VALUES \
             (3, '{REPOSITORY}', 'Fabrique', 'FAB', 'git', '{details}', 1, 1, 'users', \
               'admin', 'users', '{}/{local}', {credential})",
            directory.path().display()
        ))
        .await;
    Some(Fixture { test_db, directory })
}

impl Fixture {
    fn database(&self) -> &Database {
        self.test_db.database()
    }

    fn origin(&self) -> PathBuf {
        self.directory.path().join("2")
    }

    fn path(&self, local: &str) -> PathBuf {
        self.directory.path().join(local)
    }

    async fn repository(&self) -> ImportRepository {
        ImportRepository::find(self.database(), "FAB")
            .await
            .unwrap()
            .unwrap()
    }

    async fn update(&self, no_discovery: bool) -> Result<update::Outcome, ImportError> {
        let mut repository = self.repository().await;
        update::update(
            self.database(),
            &Config::default(),
            &mut repository,
            no_discovery,
        )
        .await
    }

    async fn set_details(&self, details: &str) {
        let details = details.replace("{origin}", &self.origin().display().to_string());
        self.test_db
            .execute(&format!(
                "UPDATE `{{ns}}_repository`.repository SET details = '{details}' WHERE id = 3"
            ))
            .await;
    }

    /// A Passphrase credential of `credential_type`, with this user name
    /// and secret.
    async fn credential(&self, credential_type: &str, username: &str, secret: Option<&str>) {
        let secret_id = match secret {
            Some(secret) => {
                self.test_db
                    .execute(&format!(
                        "INSERT INTO `{{ns}}_passphrase`.passphrase_secret (id, secretData) \
                         VALUES (1, '{secret}')"
                    ))
                    .await;
                "1"
            }
            None => "NULL",
        };
        self.test_db
            .execute(&format!(
                "INSERT INTO `{{ns}}_passphrase`.passphrase_credential (phid, name, \
                   credentialType, providesType, viewPolicy, editPolicy, description, username, \
                   secretID, isDestroyed, dateCreated, dateModified, isLocked, allowConduit, \
                   authorPHID, spacePHID) VALUES ('{CREDENTIAL}', 'Bot', '{credential_type}', \
                   'provides/{credential_type}', 'admin', 'admin', '', '{username}', \
                   {secret_id}, 0, 1, 1, 0, 0, 'PHID-USER-x', NULL)"
            ))
            .await;
    }

    /// The status messages, as `type code parameters count`.
    async fn status_messages(&self) -> Vec<String> {
        let sql = "SELECT CAST(statusType AS CHAR) t, CAST(statusCode AS CHAR) c, \
                   CAST(parameters AS CHAR) p, CAST(messageCount AS CHAR) n FROM \
                   `{ns}_repository`.repository_statusmessage ORDER BY id"
            .replace("{ns}", self.database().namespace());
        let found = sqlx::query(&sql)
            .fetch_all(self.database().pool())
            .await
            .unwrap();
        found
            .iter()
            .map(|row| {
                ["t", "c", "p", "n"]
                    .iter()
                    .map(|column| rows::opt_text(row, column).unwrap().unwrap_or_default())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect()
    }

    async fn commit_count(&self) -> i64 {
        sqlx::query_scalar(&format!(
            "SELECT COUNT(*) FROM `{}_repository`.repository_commit",
            self.database().namespace()
        ))
        .fetch_one(self.database().pool())
        .await
        .unwrap()
    }

    async fn finish(self) {
        self.test_db.drop_databases().await;
    }
}

/// The refs of a working copy, as `name hash`.
fn refs(path: &Path) -> Vec<String> {
    git(path, &["for-each-ref", "--format=%(refname) %(objectname)"])
        .lines()
        .map(str::to_owned)
        .collect()
}

/// `bin/repository update` of a repository whose working copy doesn't
/// exist yet, over HTTP with a Passphrase password: `executeGitCreate()`
/// makes the parent directory and an empty bare repository, the fetch
/// sends the user name and password (`getRemoteURIEnvelope()`), and the
/// update goes on with discovery and the refs as for a local remote.
#[tokio::test]
async fn creates_the_working_copy_and_pulls_over_http_with_a_password() {
    let Some(fixture) = fixture(
        r#"{"remote-uri":"{remote}","importing":true}"#,
        "new/3/",
        Some(CREDENTIAL),
    )
    .await
    else {
        return;
    };
    let server =
        DumbHttp::start(fixture.directory.path().to_owned(), Some(("bot", "s3cr@t"))).await;
    fixture
        .set_details(&format!(
            r#"{{"remote-uri":"http://127.0.0.1:{}/2/.git","importing":true}}"#,
            server.port
        ))
        .await;
    fixture.credential("password", "bot", Some("s3cr@t")).await;
    let outcome = fixture.update(false).await.unwrap();
    assert_eq!(outcome.output, ["Updated repository \"rFAB\"."]);
    assert_eq!(
        outcome.log[..2],
        [
            "Creating a new working copy for repository \"rFAB\".",
            "Updating the working copy for repository \"rFAB\".",
        ]
    );
    let created = fixture.path("new/3");
    assert_eq!(
        git(&created, &["rev-parse", "--is-bare-repository"]),
        "true"
    );
    assert_eq!(git(&created, &["rev-parse", "refs/heads/feature"]), C3);
    assert_eq!(git(&created, &["rev-parse", "refs/heads/master"]), C5);
    assert_eq!(
        git(&created, &["symbolic-ref", "HEAD"]),
        "refs/heads/master"
    );
    assert_eq!(
        git(&created, &["config", "receive.denyDeleteCurrent"]),
        "ignore"
    );
    // The working copy has the origin's refs, peeled tags aside.
    let origin_refs: Vec<String> = refs(&fixture.origin().join(".git"));
    assert_eq!(refs(&created), origin_refs);
    // Git asked without the password, then with it, which the server
    // took.
    let expected = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode("bot:s3cr@t")
    );
    assert!(
        server
            .authorizations()
            .iter()
            .any(|seen| seen.as_deref() == Some(expected.as_str()))
    );
    assert_eq!(fixture.commit_count().await, 5);
    assert_eq!(
        fixture.status_messages().await,
        ["init okay {\"message\":null} 1", "fetch okay [] 1"]
    );
    // Nothing new: the refs are the same, no fetch.
    let outcome = fixture.update(true).await.unwrap();
    assert!(
        outcome.log.contains(
            &"Skipping fetch because local and remote refs are already identical.".to_owned()
        ),
        "{:?}",
        outcome.log
    );
    fixture.finish().await;
}

/// The fetch rules: `git ls-remote` lists the refs they name, the local
/// refs they don't name are surplus and deleted, and the fetch copies
/// only them (`+X:X`). A credential on a remote which isn't HTTP isn't
/// used.
#[tokio::test]
async fn follows_the_fetch_rules() {
    let Some(fixture) = fixture(
        r#"{"remote-uri":"{origin}","fetch-rules":["refs/heads/master","refs/tags/v1"]}"#,
        "3/",
        Some(CREDENTIAL),
    )
    .await
    else {
        return;
    };
    let observed = fixture.path("3");
    std::fs::create_dir(&observed).unwrap();
    git(&observed, &["init", "--quiet", "--bare"]);
    // A ref the rules don't name, from an earlier fetch.
    git(
        &observed,
        &[
            "fetch",
            "--quiet",
            "--no-tags",
            &fixture.origin().display().to_string(),
            "+refs/heads/feature:refs/heads/old",
        ],
    );
    let outcome = fixture.update(true).await.unwrap();
    assert_eq!(outcome.output, Vec::<String>::new());
    assert_eq!(
        refs(&observed),
        [
            format!("refs/heads/master {C5}"),
            format!(
                "refs/tags/v1 {}",
                git(&fixture.origin(), &["rev-parse", "refs/tags/v1"])
            ),
        ]
    );
    assert!(
        outcome
            .log
            .contains(&"Found 1 surplus local ref(s) to delete.".to_owned()),
        "{:?}",
        outcome.log
    );
    assert!(outcome.log.contains(&format!(
        "Deleting surplus local ref \"refs/heads/old\" (\"{C3}\")."
    )));
    assert_eq!(
        fixture.status_messages().await,
        ["init okay {\"message\":null} 1"]
    );
    // PHP refuses a rule Git could read as a flag, and says so.
    fixture
        .set_details(r#"{"remote-uri":"{origin}","fetch-rules":["--upload-pack=x"]}"#)
        .await;
    let error = fixture.update(true).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "Refusing to list potentially dangerous ref (\"--upload-pack=x\") beginning with \"-\"."
    );
    assert_eq!(
        fixture.status_messages().await,
        [
            "init error {\"message\":\"Pull of 'rFAB' failed: Refusing to list potentially \
             dangerous ref (\\\"--upload-pack=x\\\") beginning with \\\"-\\\".\"} 1",
            "fetch error {\"message\":\"Error updating working copy: Refusing to list \
             potentially dangerous ref (\\\"--upload-pack=x\\\") beginning with \\\"-\\\".\"} 1",
        ]
    );
    fixture.finish().await;
}

/// A remote which doesn't answer: `abortPull()` writes the `init` error,
/// the update the `fetch` one, and each failure in a row counts (the
/// pull daemon's backoff reads the count).
#[tokio::test]
async fn reports_a_failed_fetch() {
    let Some(fixture) = fixture("{}", "3/", None).await else {
        return;
    };
    let server = DumbHttp::start(fixture.directory.path().to_owned(), None).await;
    fixture
        .set_details(&format!(
            r#"{{"remote-uri":"http://127.0.0.1:{}/nope.git"}}"#,
            server.port
        ))
        .await;
    for count in ["1", "2"] {
        let error = fixture.update(false).await.unwrap_err();
        assert!(matches!(error, ImportError::Failed(_)), "{error:?}");
        let messages = fixture.status_messages().await;
        assert_eq!(messages.len(), 2, "{messages:?}");
        assert!(
            messages[0].starts_with("init error {\"message\":\"Pull of 'rFAB' failed: ")
                && messages[0].ends_with(&format!(" {count}")),
            "{messages:?}"
        );
        assert!(
            messages[1].starts_with("fetch error {\"message\":\"Error updating working copy: ")
                && messages[1].ends_with(&format!(" {count}")),
            "{messages:?}"
        );
    }
    // The working copy was created before the fetch failed.
    assert!(fixture.path("3").join("HEAD").is_file());
    fixture.finish().await;
}

/// `git://` from `git daemon`, when this host has it.
#[tokio::test]
async fn pulls_from_git_daemon() {
    let Some(fixture) = fixture("{}", "3/", None).await else {
        return;
    };
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let daemon = Command::new("git")
        .args([
            "daemon",
            "--export-all",
            "--reuseaddr",
            "--listen=127.0.0.1",
            &format!("--port={port}"),
            &format!("--base-path={}", fixture.directory.path().display()),
        ])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stderr(std::process::Stdio::null())
        .spawn();
    let Ok(mut daemon) = daemon else {
        eprintln!("skipping: no git daemon");
        fixture.finish().await;
        return;
    };
    let mut ready = false;
    for _ in 0..100 {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            ready = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    if !ready {
        let _ = daemon.kill();
        eprintln!("skipping: git daemon doesn't start");
        fixture.finish().await;
        return;
    }
    fixture
        .set_details(&format!(r#"{{"remote-uri":"git://127.0.0.1:{port}/2"}}"#))
        .await;
    let result = fixture.update(true).await;
    let _ = daemon.kill();
    let _ = daemon.wait();
    result.unwrap();
    assert_eq!(
        git(&fixture.path("3"), &["rev-parse", "refs/heads/master"]),
        C5
    );
    fixture.finish().await;
}

/// What is left to PHP before anything is written: SSH, URIs PHP would
/// print differently, HTTP credentials which aren't passwords or have no
/// secret, and hosted repositories.
#[tokio::test]
async fn leaves_remotes_it_cannot_reach_to_php() {
    let Some(fixture) = fixture("{}", "3/", Some(CREDENTIAL)).await else {
        return;
    };
    for details in [
        r#"{"remote-uri":"git@github.com:mozilla/x.git"}"#,
        r#"{"remote-uri":"ssh://git@github.com/mozilla/x.git"}"#,
        r#"{"remote-uri":"https://bot:x@git.test/x.git"}"#,
        r#"{"remote-uri":"https://git.test/x.git?a=b"}"#,
        r#"{"remote-uri":"https://git.test/x.git","hosting-enabled":true}"#,
        r#"{"remote-uri":"https://git.test/x.git","fetch-rules":[1]}"#,
    ] {
        fixture.set_details(details).await;
        let result = fixture.update(false).await;
        assert!(
            matches!(result, Err(ImportError::Unsupported(_))),
            "{details} {result:?}"
        );
    }
    // A credential which doesn't load, then one which is not a password.
    fixture
        .set_details(r#"{"remote-uri":"https://git.test/x.git"}"#)
        .await;
    let result = fixture.update(false).await;
    assert!(
        matches!(result, Err(ImportError::Unsupported(_))),
        "{result:?}"
    );
    fixture.credential("token", "bot", Some("x")).await;
    assert!(matches!(
        fixture.update(false).await,
        Err(ImportError::Unsupported(_))
    ));
    assert_eq!(fixture.status_messages().await, Vec::<String>::new());
    assert!(!fixture.path("3").exists());
    fixture.finish().await;
}
