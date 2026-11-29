//! `phab-worker pull-daemon` (`PhabricatorRepositoryPullLocalDaemon`)
//! against a throwaway `MySQL` database, with a runner which records the
//! updates instead of running `phab-worker repository update`: which
//! repositories it picks, when they are due (`loadUpdateInterval()`,
//! `loadLastUpdate()`), the update messages of `diffusion.looksoon`, and
//! the updates left to PHP.

use std::sync::{Arc, Mutex};

use phab_app_diffusion::import::now;
use phab_app_diffusion::import::repository::ImportRepository;
use phab_db::testing::TestDatabase;
use phab_worker::pull_daemon::{
    LoadError, Options, PullDaemon, Runner, UpdateFuture, Updated, load_pullable,
    load_update_interval,
};
use tokio::sync::watch;

/// Records the monograms it is asked to update, and answers `answer`.
#[derive(Clone)]
struct Recorder {
    seen: Arc<Mutex<Vec<String>>>,
    answer: Updated,
}

impl Recorder {
    fn new(answer: Updated) -> Self {
        Self {
            seen: Arc::new(Mutex::new(Vec::new())),
            answer,
        }
    }

    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

impl Runner for Recorder {
    fn update(&self, repository: &ImportRepository, no_discovery: bool) -> UpdateFuture {
        let mut seen = repository.monogram();
        if no_discovery {
            seen.push_str(" --no-discovery");
        }
        self.seen.lock().unwrap().push(seen);
        let answer = self.answer.clone();
        Box::pin(async move { answer })
    }
}

/// A repository row.
fn repository(id: i64, callsign: &str, details: &str, service: &str) -> String {
    let callsign = if callsign.is_empty() {
        "NULL".to_owned()
    } else {
        format!("'{callsign}'")
    };
    let service = if service.is_empty() {
        "NULL".to_owned()
    } else {
        format!("'{service}'")
    };
    format!(
        "INSERT INTO `{{ns}}_repository`.repository (id, phid, name, callsign, \
           versionControlSystem, details, dateCreated, dateModified, viewPolicy, editPolicy, \
           pushPolicy, localPath, almanacServicePHID) VALUES \
         ({id}, 'PHID-REPO-pull{id:08}', 'R{id}', {callsign}, 'git', '{details}', 1, 1, 'users', \
           'admin', 'users', '/var/repo/{id}/', {service})"
    )
}

/// A status message of R`id`.
fn message(id: i64, status_type: &str, code: &str, count: i64, epoch: i64) -> String {
    format!(
        "INSERT INTO `{{ns}}_repository`.repository_statusmessage (repositoryID, statusType, \
           statusCode, parameters, epoch, messageCount) VALUES \
         ({id}, '{status_type}', '{code}', '[]', {epoch}, {count})"
    )
}

async fn database() -> Option<TestDatabase> {
    let test_db = TestDatabase::create(&["repository"]).await?;
    let now = now();
    for statement in [
        // Tracked, never updated: due at once.
        repository(3, "FAB", r#"{"tracking-enabled":"active"}"#, ""),
        // Tracked (a truthy status), updated and fetched just now.
        repository(4, "", r#"{"tracking-enabled":true}"#, ""),
        // Not tracked.
        repository(5, "", r#"{"tracking-enabled":"inactive"}"#, ""),
        repository(6, "", "{}", ""),
        // Served by a cluster, and this host is no cluster device.
        repository(7, "", r#"{"tracking-enabled":"active"}"#, "PHID-ASRV-x"),
        message(4, "init", "okay", 1, now),
        message(4, "fetch", "okay", 1, now),
    ] {
        test_db.execute(&statement).await;
    }
    Some(test_db)
}

/// The pullable repositories: tracked ones, without the cluster's, whose
/// rejection is logged; named ones, but those excluded; an identifier
/// which names nothing stops the daemon.
#[tokio::test]
async fn picks_the_repositories_php_picks() {
    let Some(test_db) = database().await else {
        return;
    };
    let database = test_db.database();
    let ids = |options: Options| async move {
        let (found, reasons) = load_pullable(database, &options).await.unwrap();
        let mut ids: Vec<i64> = found.iter().map(|repository| repository.id).collect();
        ids.sort_unstable();
        (ids, reasons)
    };
    let (found, reasons) = ids(Options::default()).await;
    assert_eq!(found, [3, 4]);
    assert_eq!(
        reasons,
        [
            "Repository \"R7\" is a cluster repository, but the current host is not a cluster \
          device (it has no device ID), so the repository will not be updated on this host."
        ]
    );
    let (found, _) = ids(Options {
        include: vec!["rFAB".to_owned(), "R5".to_owned()],
        ..Options::default()
    })
    .await;
    assert_eq!(found, [3]);
    let (found, _) = ids(Options {
        exclude: vec!["FAB".to_owned()],
        ..Options::default()
    })
    .await;
    assert_eq!(found, [4]);
    let missing = load_pullable(
        database,
        &Options {
            exclude: vec!["R99".to_owned()],
            ..Options::default()
        },
    )
    .await;
    assert!(
        matches!(&missing, Err(LoadError::NoRepository(name)) if name == "R99"),
        "{missing:?}"
    );
    test_db.drop_databases().await;
}

/// `loadUpdateInterval()`: a period per failure in a row, the shortest
/// while importing, else from the age of the last commit before the
/// window (or of the repository), between 15 seconds and 6 hours.
#[tokio::test]
async fn waits_as_php_does() {
    let Some(test_db) = database().await else {
        return;
    };
    let database = test_db.database();
    let load =
        |id: i64| async move { ImportRepository::load(database, id).await.unwrap().unwrap() };
    let now = 1_800_000_000;
    // No commit: the creation, long ago, gives the longest wait.
    assert_eq!(
        load_update_interval(database, &load(3).await, 15, now)
            .await
            .unwrap(),
        21_600
    );
    // A commit a day before the window; one after it doesn't count.
    test_db
        .execute(&format!(
            "INSERT INTO `{{ns}}_repository`.repository_commit (repositoryID, phid, \
               commitIdentifier, epoch, authorIdentityPHID, committerIdentityPHID, \
               auditStatus, summary, importStatus) VALUES \
             (3, 'PHID-CMIT-pull00000001', 'a', {}, NULL, NULL, 'none', '', 0), \
             (3, 'PHID-CMIT-pull00000002', 'b', {}, NULL, NULL, 'none', '', 0)",
            now + 15 - 86_400,
            now + 100
        ))
        .await;
    assert_eq!(
        load_update_interval(database, &load(3).await, 15, now)
            .await
            .unwrap(),
        144
    );
    // Importing: the shortest.
    test_db
        .execute(
            "UPDATE `{ns}_repository`.repository SET details = \
             '{\"tracking-enabled\":\"active\",\"importing\":true}' WHERE id = 3",
        )
        .await;
    assert_eq!(
        load_update_interval(database, &load(3).await, 15, now)
            .await
            .unwrap(),
        15
    );
    // Three failures in a row: three periods, importing or not.
    test_db.execute(&message(3, "fetch", "error", 3, now)).await;
    test_db.execute(&message(3, "init", "error", 2, now)).await;
    assert_eq!(
        load_update_interval(database, &load(3).await, 15, now)
            .await
            .unwrap(),
        45
    );
    test_db.drop_databases().await;
}

/// A pass of the loop: the repository never updated is due and updated,
/// the one updated just now isn't, until `diffusion.looksoon` asks for it
/// (once: the message is consumed). An update left to PHP is tried again
/// after the interval.
#[tokio::test]
async fn updates_what_is_due_and_what_looksoon_asks_for() {
    let Some(test_db) = database().await else {
        return;
    };
    let database = test_db.database();
    let recorder = Recorder::new(Updated::LeftToPhp("a hosted repository".to_owned()));
    let mut daemon = PullDaemon::new(
        database.clone(),
        Options {
            no_discovery: true,
            ..Options::default()
        },
        recorder.clone(),
    );
    let (_stop, mut stopped) = watch::channel(false);
    daemon.schedule().await.unwrap();
    assert_eq!(recorder.seen(), ["rFAB --no-discovery"]);
    assert_eq!(daemon.running(), 1);
    // R4 is due after its interval: the repository is old, 6 hours.
    let due = daemon.retry_after(4).unwrap();
    assert!(due > now() + 21_000, "{due}");
    assert!(daemon.wait_for_update(&mut stopped).await);
    assert_eq!(daemon.running(), 0);
    // Left to PHP: due again after its interval.
    assert!(daemon.retry_after(3).unwrap() > now());
    daemon.schedule().await.unwrap();
    assert_eq!(recorder.seen().len(), 1);

    test_db
        .execute(&message(4, "needs-update", "okay", 1, now()))
        .await;
    daemon.schedule().await.unwrap();
    assert_eq!(
        recorder.seen(),
        ["rFAB --no-discovery", "R4 --no-discovery"]
    );
    assert!(daemon.wait_for_update(&mut stopped).await);
    daemon.schedule().await.unwrap();
    assert_eq!(recorder.seen().len(), 2);
    test_db.drop_databases().await;
}

/// SIGTERM: the loop ends without starting anything new.
#[tokio::test]
async fn stops_on_shutdown() {
    let Some(test_db) = database().await else {
        return;
    };
    let recorder = Recorder::new(Updated::Done {
        stderr: String::new(),
    });
    let mut daemon = PullDaemon::new(
        test_db.database().clone(),
        Options::default(),
        recorder.clone(),
    );
    let (stop, stopped) = watch::channel(false);
    let running = tokio::spawn(async move {
        daemon.run(stopped).await;
        daemon
    });
    // The first pass updates R3, then sleeps until R3 or R4 is due.
    for _ in 0..100 {
        if !recorder.seen().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    stop.send(true).unwrap();
    let daemon = tokio::time::timeout(std::time::Duration::from_secs(5), running)
        .await
        .expect("the loop ends")
        .unwrap();
    assert_eq!(recorder.seen(), ["rFAB"]);
    assert_eq!(daemon.running(), 0);
    assert_eq!(daemon.queued(), Vec::<i64>::new());
    test_db.drop_databases().await;
}
