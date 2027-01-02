#!/usr/bin/env python3
"""Compares what PHP and Rust write when they run the same queued task, on
the development stack.

    rust/scripts/worker-parity.py [--sides php,rust] [--show] [--feed N]
        [--metamta N] [--publish N] [--search N] [--harbormaster]
        [--update-after-commit]
        [--rust-worker CMD] [--fake-http CONTAINER]
        [--repository ID [--repository-path PATH]
        [--repository-origin PATH] [--repository-remote URI]
        [--rust-repository CMD]]
        [scenarios.json]...

A scenario queues one task: `{"name": ..., "class": "FeedPublisherWorker",
"data": {"key": 7301...}, "priority": 2000, "objectPHID": null, "setup":
["UPDATE ..."]}` (priority, objectPHID and setup optional; the setup
statements run on both sides before the task is queued, and are undone with
the rest). `--feed N` adds a FeedPublisherWorker scenario for each of the N
newest feed stories, one for a story whose key matches nothing, and one whose
data has no key. `--metamta N` adds PhabricatorMetaMTAWorker scenarios for
the N newest mails, each put back in the queue: as configured (the stack has
no mailers: voided), with a `test` mailer in `cluster.mailers` (recipients
get Mozilla's mail by default: voided without recipients), and with a test
mailer and `email.default` 0 (sent), plus one for a mail which does not
exist. `--publish N` adds a PhabricatorApplicationTransactionPublishWorker
scenario for each of the N newest publish tasks of revisions in
`worker_archivetask`, requeued with their data as stored (`rawData`, which a
scenario may give instead of `data`), as configured and with
`email.default` 0 (Phabricator's own mail, so notifications of mailed users
are read). `--search N` adds PhabricatorSearchWorker scenarios for each of
the N newest revisions, users and projects: as queued (an index which is
current is left as it is), forced (`parameters.force`, which updates the
stored rows) and from scratch (the object's Ferret rows and index versions
deleted first, so they are inserted), and the same for the N newest files
(their name ngrams), renamed files, a thumbnail, thumbnails of
thumbnails and missing files.

`--harbormaster` adds `HarbormasterBuildWorker` and
`HarbormasterTargetWorker` scenarios on builds 1 and 2 and buildables B1
and B2 (`scripts/seed-dev-harbormaster.php`, run twice): each queues a
build message from admin (in the setup, as `harbormaster.sendmessage`
stores it), then the build worker of the build, as `sendmessage` queues it
(`{"buildID": "N"}`):

- `restart`, `abort` (as the build is, and building), `pause` (building)
  and `resume` (paused), and a pending build without message (its start);
- the start and a restart with the build's revision in each repository
  (the targets' `repository.*` variables);
- `pass` and `fail` to each target of the build's generation, made to wait
  for them, the build building: as the revision is (the buildable's new
  status is published to the revision, a `harbormaster:buildable`
  transaction) and with the revision already holding the status the
  buildable gets;
- the build worker of B1 and B2 (`{"buildablePHID": ...}`) after a `build`
  message to the buildable, made preparing, and after a `container`
  message;
- the target worker of each target, made pending in a building build (the
  dev stack's `ci.example.test` doesn't resolve: the step logs the
  silenced call and fails), and of a target of an older generation
  (aborted);
- the build and target workers of IDs which do not exist.

`--update-after-commit` adds `DiffusionUpdateObjectAfterCommitWorker`
scenarios: tasks without a commit or an object, or whose commit or
revision doesn't exist (PHP fails them for good), and the closing of D1 by
the newest commit (whose hash isn't in R2's working copy: PHP fails, Rust
leaves it to PHP).

`parity/workers/update-after-commit.json` closes D1 and D2 with commits
101 and 102 of R2, pointed at commits of `scripts/seed-dev-git-repo.sh`
(the diff of the commit, the comparison with the revision's diff, the
warnings, the edit): needing review, accepted, changes planned, published
or abandoned already, a draft (left to PHP), with a diff the commit's
matches or not, with the commit's unattached diff an earlier attempt
made, with builds whose plans warn when landing, with inline comments
marked done in a draft, acting as alice or as Diffusion. Its binary
scenarios point R2 at `/var/repo/2-binary/`, which
`scripts/seed-dev-git-repo.sh /var/repo/2-binary --binary` builds, and
which both containers must see.

`parity/workers/RevisionMergeConflictWorker.json` checks D1, and revisions
stacked on it, against R2's working copy (`/var/repo/2`, the history of
`scripts/seed-dev-git-repo.sh`, which both containers must see): each
scenario adds a diff to check (clean, conflicting, not applying, missing or
no base, moz-phab's first public parent, parents open, landed or abandoned)
and the task stores the verdict in the merge conflict field's row; Git only
writes to temporary directories, so the working copy stays as it is.

`parity/workers/FileDeletionWorker.json` destroys files (with their
transactions, edges, flag, notifications, ngrams, index version and mail
properties; one sharing its blob; one whose blob is gone; ones which don't
exist; and, left to PHP, one in S3 and one with a thumbnail).

A scenario with `"tool": "garbage"` runs `bin/garbage <command>` in the PHP
container and `phab-worker garbage <command>` in the Rust one instead of
queuing a task: `parity/workers/garbage-collectors.json` runs each garbage
collector to the end (`collect --collector <key>`, as `bin/garbage collect`
does) after its setup adds old and fresh rows.

`parity/workers/HarbormasterLogWorker.json` finalizes logs of target 1 of
build 1 (closed logs in text chunks, one of 2.75 MB, an already compressed
one, forced, live, missing), and
`parity/workers/PhabricatorRepositoryIdentityChangeWorker.json` resolves
the seeded identities again (by address, by related user, a destroyed or
unassigned manual user).

`--repository ID` (3 for R3, rFAB, on the dev stack) adds the import
pipeline of that Git repository, whose working copy (`--repository-path`,
`/var/repo/3/`) has the history of `scripts/seed-dev-git-repo.sh`, as a bare
clone of R2's (`--repository-origin`, `/var/repo/2`, its remote). Each
scenario first deletes the repository's commits, refs and status messages
and sets its details: observed (`remote-uri` the origin) or without a
remote (the `hosting-enabled` detail hosting left, which PHP ignores since
Bug 2077950), both importing. Then:

- `bin/repository update`, `discover` and `refs` (a scenario with a
  `"command"`, run by `bin/repository` in the PHP container and by
  `--rust-repository`, `phab-worker repository` in the Rust one; `"before"`
  commands run with PHP on both sides first): an update from no commit and
  one with nothing new, a discovery and a ref update of the repository
  without a remote;
- for each of the five commits, recorded as discovery leaves them (with
  fixed PHIDs), the message parser, the change parser, and the publish
  step, held (importing) and not; plus the message parser of an
  unreachable commit, of one already parsed, and of a commit which does
  not exist;
- the publish step of C2 with a message naming D1 (`closing_scenarios()`):
  D1 moved into the repository (by URI and as "D1"), left in R2 (left to
  PHP), in rVCT mapped by `diffusion.legacy-repos-mapping`, and open and
  touching a file C2 changes while merge conflict detection checks the
  repository.

`--repository-remote URI` (an `http://`, `https://` or `git://` URI of the
origin, served from a container both sides reach) adds the updates of the
repository observing that remote instead of the origin's path: from no
commit, with nothing new, with fetch rules (`refs/heads/master`), with a
remote which doesn't answer (`<URI>-missing`: the `init` and `fetch` error
status messages, whose text is Git's on the Rust side), and into a working
copy which doesn't exist yet (`/tmp/parity-pull-<time>/<id>/`, which each
side creates in its own container's `/tmp`).

The commands change the working copy (`git fetch`, `git config`), which the
script doesn't restore: give it one which already has the origin's refs, as
the dev stack's R3 has, so both sides start from the same one.

For each scenario and side, from the same snapshot of every `phabricator_*`
database, the script queues the task with the SQL of
`PhabricatorWorker::scheduleTask()` (so both sides get the same task and
data IDs), runs it, records the rows added and removed, and restores the
databases. Then it compares the two sides once what each run makes up is
normalized, as `write-parity.py` does (PHIDs, the current time), plus:

- the lease columns of the task itself (`leaseOwner`, `leaseExpires`) and
  its `duration`: `bin/worker execute` clears the lease before running,
  while `phab-worker` leases the task as its daemon does;
- `cache_markupcache`, `user_cache` and the daemon logs, ignored as
  `write-parity.py` ignores them (PHP renders the summary of a comment
  story into the markup cache while loading it; Rust doesn't);
- the chronological key of a new feed story, whose lower 32 bits are
  random: `<chronological key N>`, by order of appearance.

`--fake-http CONTAINER` (`phabricator-fake-http-1`, the `fake-http` service
of `rust/docker-compose.rust.yml`, which must be started) also compares the
HTTP requests each side sent to it (`rust/docker/fake-http/server.py`
records them; the method, path, body and the headers the workers set), as
`http request` rows. The scenarios of the task classes which call other
services (`parity/workers/ReviewHelperAutoRequestWorker.json`,
`parity/workers/HeraldWebhookWorker.json`) point both sides at it in their
setup (`reviewhelper.url`, a webhook URI on `http://fake-http.test/`): run
them with `--fake-http`.

A side is `php` (`bin/worker execute --id`, in the PHP container) or `rust`
(`--rust-worker`, `phab-worker --once --id` in the Rust container by
default; the image must ship `phab-worker`). When Rust leaves a task to PHP
(exit status 3) the scenario is reported `left to PHP`, and the script
checks that Rust wrote nothing. The daemons are stopped while it runs and
started again at the end.
"""

import argparse
import importlib.util
import json
import os
import re
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
SPEC = importlib.util.spec_from_file_location(
    "write_parity", os.path.join(HERE, "write-parity.py"))
WP = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(WP)

# On a parity copy (`parity-copy.sh`'s env.sh), its Rust container, whose
# deployed binaries are in /opt/fab.
RUST = os.environ.get("PHAB_COMPARE_RUST", "phabricator-phab-rust-1")
WORKER = "/opt/fab/phab-worker" if os.environ.get("PARITY_COPY") else "phab-worker"
RUST_WORKER = f"docker exec {RUST} {WORKER} --once --id {{id}}"
RUST_REPOSITORY = f"docker exec {RUST} {WORKER} repository {{args}}"
RUST_TOOL = f"docker exec {RUST} {WORKER} {{tool}} {{args}}"
# `phab-worker --once`: the handler left the task to PHP.
DECLINED = 3
# Columns of the task's own row which depend on how it was leased.
LEASE_COLUMNS = {"leaseOwner", "leaseExpires", "duration"}
# A feed story's chronological key: the time, shifted, plus a random number.
CHRONOLOGICAL_KEY = re.compile(r"(?<![\w.-])\d{19}(?![\w.])")
PUBLISH_WORKER = "PhabricatorApplicationTransactionPublishWorker"


def query(sql):
    """Rows of a query on the stack's MySQL, as lists of strings. Names are
    qualified with their database; MySQL 5.7 still wants a default one to
    resolve the aliases of multi-table DELETEs."""
    out = WP.sh(["docker", "exec", "-i", WP.DB, "sh", "-c",
                 f"{WP.MYSQL} -N phabricator_repository 2>/dev/null"],
                stdin=sql.encode())
    return [line.split("\t") for line in out.decode().splitlines()]


def quote(value):
    if value is None:
        return "NULL"
    if isinstance(value, int):
        return str(value)
    escaped = str(value).replace("\\", "\\\\").replace("'", "\\'")
    return f"'{escaped}'"


def php_json(value):
    """PHP's `json_encode()`: escaped slashes, `\\uXXXX` for non-ASCII."""
    return json.dumps(value, separators=(",", ":")).replace("/", "\\/")


def task_data(scenario):
    """The `data` column: `rawData` as given, or `data` encoded like PHP."""
    if "rawData" in scenario:
        return scenario["rawData"]
    return php_json(scenario["data"])


def enqueue(scenario):
    """`PhabricatorWorker::scheduleTask()`: the data row, an ID from the
    `worker_activetask` counter, the task row. Returns the task ID."""
    now = int(time.time())
    sql = (
        "USE phabricator_worker; "
        f"INSERT INTO worker_taskdata (data) VALUES "
        f"({quote(task_data(scenario))}); "
        "SET @data = LAST_INSERT_ID(); "
        "INSERT INTO lisk_counter (counterName, counterValue) VALUES "
        "('worker_activetask', LAST_INSERT_ID(1)) ON DUPLICATE KEY UPDATE "
        "counterValue = LAST_INSERT_ID(counterValue + 1); "
        "SET @id = LAST_INSERT_ID(); "
        "INSERT INTO worker_activetask (id, taskClass, leaseOwner, leaseExpires, "
        "failureCount, dataID, failureTime, priority, objectPHID, dateCreated, "
        "dateModified, containerPHID) VALUES (@id, "
        f"{quote(scenario['class'])}, NULL, NULL, 0, @data, NULL, "
        f"{int(scenario.get('priority', 2000))}, "
        f"{quote(scenario.get('objectPHID'))}, {now}, {now}, NULL); "
        "SELECT @id"
    )
    return int(query(sql)[-1][0])


def run(side, task_id, rust_worker):
    """Runs the task; `None` if Rust left it to PHP."""
    if side == "php":
        done = subprocess.run(
            ["docker", "exec", WP.PHP, "/app/phabricator/bin/worker",
             "execute", "--id", str(task_id)], capture_output=True, text=True)
        # A failing task exits non-zero after writing its rows.
        return done.returncode
    if side == "rust":
        done = subprocess.run(rust_worker.format(id=task_id), shell=True,
                              capture_output=True, text=True)
        if done.returncode == DECLINED:
            # The worker's JSON outcome names the reason.
            print(f"  rust: {done.stdout.strip()[-300:]}", file=sys.stderr)
            return None
        if done.returncode not in (0,):
            sys.stderr.write(done.stdout + done.stderr)
        return done.returncode
    raise ValueError(side)


def split_values(values):
    """The fields of one `(...)` tuple of a mysqldump INSERT."""
    body = values.strip().rstrip(";")
    assert body.startswith("(") and body.endswith(")"), values[:80]
    body = body[1:-1]
    fields, current, quoted, escaped = [], [], False, False
    for char in body:
        if escaped:
            current.append(char)
            escaped = False
        elif char == "\\" and quoted:
            current.append(char)
            escaped = True
        elif char == "'":
            current.append(char)
            quoted = not quoted
        elif char == "," and not quoted:
            fields.append("".join(current))
            current = []
        else:
            current.append(char)
    fields.append("".join(current))
    return fields


def columns(table):
    database, name = table.split(".")
    return [row[0] for row in query(
        "SELECT COLUMN_NAME FROM information_schema.COLUMNS WHERE "
        f"TABLE_SCHEMA = '{database}' AND TABLE_NAME = '{name}' "
        "ORDER BY ORDINAL_POSITION")]


def mask_lease(changes, task_id, names):
    """Replaces the lease columns of the task's own rows."""
    masked = set()
    for table, values in changes:
        if table in names:
            fields = split_values(values)
            if fields[names[table].index("id")] == str(task_id):
                for column in LEASE_COLUMNS & set(names[table]):
                    fields[names[table].index(column)] = f"<{column}>"
                values = "(" + ",".join(fields) + ");"
        masked.add((table, values))
    return masked


def mask_keys(changes, started, finished):
    """Replaces the chronological keys of the stories made between `started`
    and `finished`."""
    keys = {}

    def key(match):
        value = int(match.group(0))
        if not started - 5 <= value >> 32 <= finished + 5:
            return match.group(0)
        return keys.setdefault(value, f"<chronological key {len(keys) + 1}>")

    return {(table, CHRONOLOGICAL_KEY.sub(key, values))
            for table, values in sorted(changes)}


def run_command(side, arguments, rust_repository, tool="repository"):
    """Runs a `bin/repository` workflow, or one of another `bin/` tool
    (`garbage`: `phab-worker garbage` on the Rust side); `None` if Rust left
    it to PHP."""
    if side == "php":
        done = subprocess.run(
            ["docker", "exec", WP.PHP, f"/app/phabricator/bin/{tool}"]
            + arguments, capture_output=True, text=True)
        return done.returncode
    if side == "rust":
        command = rust_repository if tool == "repository" else RUST_TOOL
        done = subprocess.run(
            command.format(tool=tool, args=" ".join(arguments)), shell=True,
            capture_output=True, text=True)
        if done.returncode == DECLINED:
            return None
        if done.returncode != 0:
            sys.stderr.write(done.stdout + done.stderr)
        return done.returncode
    raise ValueError(side)


def http_requests(container):
    """The requests `fake-http` recorded since the last call, which it
    forgets, as rows."""
    if not container:
        return set()
    done = subprocess.run(
        ["docker", "exec", container, "wget", "-qO-",
         "http://127.0.0.1/__requests__"], capture_output=True, text=True,
        check=True)
    return {("http request", json.dumps(request, sort_keys=True))
            for request in json.loads(done.stdout)}


# The daemons' own tables, which write-parity.py ignores (PHP's daemons
# write them all the time) and the garbage collectors of daemon logs clear:
# compared, and always restored, for `"tool": "garbage"` scenarios (phd is
# stopped meanwhile).
DAEMON_TABLES = {"phabricator_daemon.daemon_log",
                 "phabricator_daemon.daemon_logevent"}


def run_side(side, scenario, saved, before, known, names, rust_worker,
             rust_repository, fake_http=None):
    garbage = scenario.get("tool") == "garbage"
    ignored = set(WP.IGNORED)
    if garbage:
        WP.IGNORED -= DAEMON_TABLES
    try:
        return run_side_compared(side, scenario, saved, before, known, names,
                                 rust_worker, rust_repository, fake_http,
                                 garbage)
    finally:
        WP.IGNORED.clear()
        WP.IGNORED.update(ignored)


def run_side_compared(side, scenario, saved, before, known, names,
                      rust_worker, rust_repository, fake_http, garbage):
    http_requests(fake_http)
    # Both sides start from the snapshot of the databases the setup writes,
    # auto-increment counters included, so its rows get the same IDs.
    written = {match.group(1) for statement in scenario.get("setup", [])
               for match in re.finditer(r"\b(phabricator_\w+)\.", statement)}
    WP.restore(saved, written & set(saved))
    started = int(time.time())
    # Both sides' setups see the same UNIX_TIMESTAMP(): the scenario's.
    epoch = scenario.get("_epoch")
    for statement in scenario.get("setup", []):
        query(f"SET timestamp = {epoch};\n{statement}" if epoch else statement)
    for arguments in scenario.get("before", []):
        # The same starting point on both sides: PHP runs these.
        run_command("php", arguments, rust_repository)
    command = scenario.get("command")
    task_id = None if command else enqueue(scenario)
    queued = WP.rows(WP.dump())
    initial = WP.counters()
    if command:
        status = run_command(side, command, rust_repository,
                             scenario.get("tool", "repository"))
    else:
        status = run(side, task_id, rust_worker)
    finished = int(time.time())
    sent = http_requests(fake_http)
    moved = {row[0] for row in WP.counters() ^ initial}
    after = WP.rows(WP.dump())
    changed = WP.changed_databases(before, after) | WP.TOUCHED | moved
    if garbage:
        changed |= {"phabricator_daemon"}
    if status is None:
        wrote = (after ^ queued) | sent
        WP.restore(saved, changed)
        return None, wrote
    added = mask_keys(WP.normalize(mask_lease(after - queued, task_id, names)
                                   | sent, known, started, finished),
                      started, finished)
    removed = mask_keys(WP.normalize(mask_lease(queued - after, task_id, names),
                                     known, started, finished),
                        started, finished)
    WP.restore(saved, changed)
    return (status, added, removed), set()


# The commits `seed-dev-git-repo.sh` makes, in the order discovery records
# them: what R3 (a bare clone of R2's history) has.
SEED_COMMITS = [
    ("d61f24fe3e14bb3307532a9bc02968d7462cb336", 1794600000),
    ("85948bd7ad4beca2df6fabad0d7f08b90365eff5", 1794600100),
    ("20fb56cd8ff000f2f791dc647906b4c5a9bef267", 1794600300),
    ("59965686ade70d003a571d2352862b01b4c3c3b8", 1794600200),
    ("81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4", 1794600400),
]
MESSAGE_PARSER = "PhabricatorRepositoryGitCommitMessageParserWorker"
CHANGE_PARSER = "PhabricatorRepositoryGitCommitChangeParserWorker"
PUBLISHER = "PhabricatorRepositoryCommitPublishWorker"


def remote_scenarios(repository, path, remote):
    """`bin/repository update` of `repository` observing `remote`: from no
    commit, with nothing new, with fetch rules, from a remote which doesn't
    answer, and into a missing working copy."""
    repository = int(repository)
    callsign = query("SELECT IFNULL(callsign, '') FROM "
                     "phabricator_repository.repository "
                     f"WHERE id = {repository}")[0][0]
    name = callsign or f"R{repository}"
    phid = query("SELECT phid FROM phabricator_repository.repository "
                 f"WHERE id = {repository}")[0][0]
    db = "phabricator_repository"
    reset = [
        f"DELETE p FROM {db}.repository_refposition p JOIN "
        f"{db}.repository_refcursor c ON p.cursorID = c.id "
        f"WHERE c.repositoryPHID = {quote(phid)}",
        f"DELETE FROM {db}.repository_refcursor WHERE repositoryPHID = "
        f"{quote(phid)}",
        f"DELETE d FROM {db}.repository_commitdata d JOIN "
        f"{db}.repository_commit c ON c.id = d.commitID "
        f"WHERE c.repositoryID = {repository}",
        f"DELETE p FROM {db}.repository_parents p JOIN "
        f"{db}.repository_commit c ON c.id = p.childCommitID "
        f"WHERE c.repositoryID = {repository}",
        f"DELETE FROM {db}.repository_commit WHERE repositoryID = {repository}",
        f"DELETE FROM {db}.repository_summary WHERE repositoryID = {repository}",
        f"DELETE FROM {db}.repository_statusmessage "
        f"WHERE repositoryID = {repository}",
    ]

    def details(local, **values):
        return (f"UPDATE {db}.repository SET localPath = {quote(local)}, "
                f"details = {quote(php_json(values))} WHERE id = {repository}")

    missing = f"/tmp/parity-pull-{int(time.time())}/{repository}/"
    observed = details(path, **{"remote-uri": remote, "importing": True})
    return [
        {"name": f"update {name} from {remote}, from no commit",
         "command": ["update", name], "setup": reset + [observed]},
        {"name": f"update {name} from {remote} twice (nothing new)",
         "command": ["update", name], "setup": reset + [observed],
         "before": [["update", name]]},
        {"name": f"update {name} from {remote} with fetch rules",
         "command": ["update", "--no-discovery", name],
         "setup": reset + [details(path, **{
             "remote-uri": remote, "fetch-rules": ["refs/heads/master"]})]},
        {"name": f"update {name} from a remote which doesn't answer",
         "command": ["update", name],
         "setup": reset + [details(path, **{
             "remote-uri": remote.rstrip("/") + "-missing"})]},
        {"name": f"update {name} from {remote} into a missing working copy",
         "command": ["update", name],
         "setup": reset + [details(missing, **{
             "remote-uri": remote, "importing": True})]},
    ]


def repository_scenarios(repository, path, origin):
    """The import pipeline on `repository` (an ID): `bin/repository
    update`, `discover` and `refs` from no imported commit, then each
    parser step of each commit, and the publish step held and not."""
    repository = int(repository)
    phid = query("SELECT phid FROM phabricator_repository.repository "
                 f"WHERE id = {repository}")[0][0]
    callsign = query("SELECT IFNULL(callsign, '') FROM "
                     "phabricator_repository.repository "
                     f"WHERE id = {repository}")[0][0]
    name = callsign or f"R{repository}"
    db = "phabricator_repository"
    reset = [
        f"DELETE p FROM {db}.repository_refposition p JOIN "
        f"{db}.repository_refcursor c ON p.cursorID = c.id "
        f"WHERE c.repositoryPHID = {quote(phid)}",
        f"DELETE FROM {db}.repository_refcursor WHERE repositoryPHID = "
        f"{quote(phid)}",
        f"DELETE FROM {db}.repository_oldref WHERE repositoryPHID = "
        f"{quote(phid)}",
        f"DELETE d FROM {db}.repository_commitdata d JOIN "
        f"{db}.repository_commit c ON c.id = d.commitID "
        f"WHERE c.repositoryID = {repository}",
        f"DELETE p FROM {db}.repository_parents p JOIN "
        f"{db}.repository_commit c ON c.id = p.childCommitID "
        f"WHERE c.repositoryID = {repository}",
        f"DELETE pc FROM {db}.repository_pathchange pc "
        f"WHERE pc.repositoryID = {repository}",
        f"DELETE FROM {db}.repository_commit WHERE repositoryID = {repository}",
        f"DELETE FROM {db}.repository_summary WHERE repositoryID = {repository}",
        f"DELETE FROM {db}.repository_statusmessage "
        f"WHERE repositoryID = {repository}",
    ]

    def details(**values):
        return (f"UPDATE {db}.repository SET localPath = {quote(path)}, "
                f"details = {quote(php_json(values))} WHERE id = {repository}")

    observed = details(**{"remote-uri": origin, "importing": True})
    no_remote = details(**{"hosting-enabled": True, "importing": True})
    scenarios = [
        {"name": f"update {name}, observed, from no commit",
         "command": ["update", name], "setup": reset + [observed]},
        {"name": f"update {name} twice (nothing new)",
         "command": ["update", name], "setup": reset + [observed],
         "before": [["update", name]]},
        {"name": f"discover {name}, without a remote, from no commit",
         "command": ["discover", name], "setup": reset + [no_remote]},
        {"name": f"refs {name}, without a remote, after PHP's discovery",
         "command": ["refs", name], "setup": reset + [no_remote],
         "before": [["discover", name]]},
    ]

    # The commits as discovery leaves them, with fixed PHIDs.
    def commits(status):
        values = ", ".join(
            f"({900 + index}, {repository}, 'PHID-CMIT-parityfab{index:05d}', "
            f"'{identifier}', {epoch}, NULL, 'none', '', {status})"
            for index, (identifier, epoch) in enumerate(SEED_COMMITS))
        data = ", ".join(f"({900 + index}, '', '', '[]')"
                         for index in range(len(SEED_COMMITS)))
        parents = ", ".join(
            f"({900 + child}, {900 + parent if parent is not None else 0})"
            for child, parent in [(0, None), (1, 0), (2, 1), (3, 1), (4, 2),
                                  (4, 3)])
        return [
            f"INSERT INTO {db}.repository_commit (id, repositoryID, phid, "
            "commitIdentifier, epoch, authorPHID, auditStatus, summary, "
            f"importStatus) VALUES {values}",
            f"INSERT INTO {db}.repository_commitdata (commitID, authorName, "
            f"commitMessage, commitDetails) VALUES {data}",
            f"INSERT INTO {db}.repository_parents (childCommitID, "
            f"parentCommitID) VALUES {parents}",
        ]

    for index, (identifier, _) in enumerate(SEED_COMMITS):
        commit = f"PHID-CMIT-parityfab{index:05d}"
        data = {"commitPHID": commit, "via": "discovery"}
        for label, class_name, status, setup in (
                ("message", MESSAGE_PARSER, 1024, observed),
                ("changes", CHANGE_PARSER, 1025, observed),
                ("publish, held (importing)", PUBLISHER, 1027, observed),
                ("publish, not held", PUBLISHER, 1027,
                 details(**{"remote-uri": origin}))):
            scenarios.append({
                "name": f"{label} of {name} {identifier[:12]}",
                "class": class_name, "data": data, "priority": 2000,
                "objectPHID": commit,
                "setup": reset + [setup] + commits(status)})
    commit = "PHID-CMIT-parityfab00000"
    scenarios.append({
        "name": f"message of an unreachable {name} commit",
        "class": MESSAGE_PARSER,
        "data": {"commitPHID": commit, "via": "discovery"},
        "objectPHID": commit, "setup": reset + [observed] + commits(3072)})
    scenarios.append({
        "name": f"message of {name} commit already parsed",
        "class": MESSAGE_PARSER,
        "data": {"commitPHID": commit, "via": "discovery"},
        "objectPHID": commit, "setup": reset + [observed] + commits(1025)})
    scenarios.append({
        "name": "message of a commit which does not exist",
        "class": MESSAGE_PARSER, "data": {"commitPHID": "PHID-CMIT-nope"}})
    scenarios.extend(closing_scenarios(
        repository, phid, callsign, name, reset,
        details(**{"remote-uri": origin}), commits(1027)))
    return scenarios


def base_uri():
    """The stack's `phabricator.base-uri`, as `bin/config get` gives it."""
    out = WP.sh(["docker", "exec", WP.PHP, "/app/phabricator/bin/config",
                 "get", "phabricator.base-uri"])
    for entry in json.loads(out.decode()).get("config", []):
        if entry.get("value"):
            return entry["value"]
    return "http://phabricator.test/"


def closing_scenarios(repository, phid, callsign, name, reset, publishing,
                      commits):
    """The publish step of C2 (`PHID-CMIT-parityfab00001`) with a message,
    as the message parser leaves its data, naming D1: a revision of the
    repository (by URI, or as "D1"), one of R2 (no callsign: not closed,
    and the message mentions it: left to PHP), one of the Mercurial rVCT
    which `diffusion.legacy-repos-mapping` maps to the repository, and one
    of the repository touching a file the commit changed, which merge
    conflict detection checks there."""
    db = "phabricator_repository"
    commit = "PHID-CMIT-parityfab00001"
    identifier = SEED_COMMITS[1][0]

    def message(text):
        alice = {"authorName": "alice", "authorEmail": "alice@example.com"}
        ref = {"authorEpoch": 1794600100, **alice,
               "committerName": "alice", "committerEmail": "alice@example.com",
               "message": text,
               "hashes": [{"type": "gtcm", "value": identifier}]}
        data = {"ref": ref, "authorEpoch": 1794600100, **alice,
                "committer": "alice <alice@example.com>",
                "committerName": "alice",
                "committerEmail": "alice@example.com"}
        return (f"UPDATE {db}.repository_commitdata SET authorName = "
                f"'alice <alice@example.com>', commitMessage = {quote(text)}, "
                f"commitDetails = {quote(php_json(data))} WHERE commitID = 901")

    def move_d1(repository_phid):
        return ("UPDATE phabricator_differential.differential_revision SET "
                f"repositoryPHID = {quote(repository_phid)} WHERE id = 1")

    summary = "Add a.txt and a link\n\n"
    by_uri = message(f"{summary}Differential Revision: {base_uri()}D1\n")
    by_id = message(f"{summary}Differential Revision: D1\n")
    base = reset + [publishing] + commits
    cases = [
        ("closing D1 (by URI)", [by_uri, move_d1(phid)]),
        ("closing D1 (as D1)", [by_id, move_d1(phid)]),
        ("naming D1 of R2 (left to PHP)", [by_uri]),
    ]
    vct = query("SELECT phid FROM phabricator_repository.repository "
                "WHERE callsign = 'VCT'")
    if vct and callsign:
        mapping = config_entry("diffusion.legacy-repos-mapping",
                               {"VCT": callsign})
        cases.append(("closing D1 of rVCT through "
                      "diffusion.legacy-repos-mapping",
                      [by_uri, move_d1(vct[0][0]), mapping]))
    # C2 changes README; D1, open, touches it.
    path = ("INSERT IGNORE INTO phabricator_repository.repository_path "
            "(path, pathHash) VALUES ('/README', MD5('/README'))")
    change = (
        f"INSERT INTO {db}.repository_pathchange (repositoryID, pathID, "
        "commitID, targetPathID, targetCommitID, changeType, fileType, "
        f"isDirect, commitSequence) SELECT {repository}, id, 901, NULL, "
        "NULL, 2, 1, 1, 1794600100 FROM phabricator_repository.repository_path "
        "WHERE pathHash = MD5('/README')")
    affected = (
        "INSERT INTO phabricator_differential.differential_affectedpath "
        f"(repositoryID, pathID, revisionID) SELECT {repository}, id, 1 FROM "
        "phabricator_repository.repository_path WHERE pathHash = MD5('/README')")
    reopen = ("UPDATE phabricator_differential.differential_revision SET "
              "status = 'needs-review' WHERE id = 1")
    checked = ("UPDATE phabricator_config.config_entry SET value = "
               f"{quote(php_json(['PHID-REPO-paritygit000000', phid]))} "
               "WHERE namespace = 'default' AND "
               "configKey = 'merge.conflict.repository-phids'")
    cases.append(("closing D1, which merge conflict detection rechecks",
                  [by_uri, move_d1(phid), reopen, path, change, affected,
                   checked]))
    return [{
        "name": f"publish of {name} {identifier[:12]} {label}",
        "class": PUBLISHER, "data": {"commitPHID": commit, "via": "discovery"},
        "priority": 2000, "objectPHID": commit, "setup": base + setup}
        for label, setup in cases]


def feed_scenarios(count):
    keys = query(
        "SELECT story.chronologicalKey FROM phabricator_feed.feed_storydata story "
        "JOIN phabricator_feed.feed_storyreference ref "
        "ON ref.chronologicalKey = story.chronologicalKey "
        "GROUP BY story.chronologicalKey ORDER BY story.chronologicalKey DESC "
        f"LIMIT {int(count)}")
    scenarios = [{"name": f"feed story {key}", "class": "FeedPublisherWorker",
                  "data": {"key": int(key)}} for (key,) in keys]
    scenarios.append({"name": "feed story which does not exist",
                      "class": "FeedPublisherWorker", "data": {"key": 1}})
    scenarios.append({"name": "feed task without a key",
                      "class": "FeedPublisherWorker", "data": {}})
    return scenarios


def config_entry(key, value):
    """A `config_entry` row setting `key`, which both sides read after
    `local.json`."""
    phid = "PHID-CONF-parity" + key.replace(".", "").replace("-", "")[:14]
    return (
        "INSERT INTO phabricator_config.config_entry (namespace, configKey, "
        "value, isDeleted, phid, dateCreated, dateModified) VALUES "
        f"('default', {quote(key)}, {quote(php_json(value))}, 0, "
        f"{quote(phid)}, 1, 1)")


def metamta_scenarios(count):
    ids = [int(row[0]) for row in query(
        "SELECT id FROM phabricator_metamta.metamta_mail ORDER BY id DESC "
        f"LIMIT {int(count)}")]
    mailers = config_entry("cluster.mailers",
                           [{"key": "test-mailer", "type": "test"}])
    legacy = config_entry("email.default", "0")
    scenarios = []
    for mail_id in ids:
        requeue = ("UPDATE phabricator_metamta.metamta_mail SET status = "
                   f"'queued' WHERE id = {mail_id}")
        for label, setup in (("as configured", []),
                             ("with a test mailer", [mailers]),
                             ("with a test mailer and legacy mail",
                              [mailers, legacy])):
            scenarios.append({"name": f"mail {mail_id} {label}",
                              "class": "PhabricatorMetaMTAWorker",
                              "data": mail_id, "priority": 1000,
                              "setup": [requeue] + setup})
    scenarios.append({"name": "mail which does not exist",
                      "class": "PhabricatorMetaMTAWorker", "data": 999999})
    return scenarios


def publish_scenarios(count):
    """The newest publish tasks of revisions, requeued with their data."""
    rows = query(
        "SELECT task.id, task.priority, HEX(data.data) "
        "FROM phabricator_worker.worker_archivetask task "
        "JOIN phabricator_worker.worker_taskdata data ON data.id = task.dataID "
        f"WHERE task.taskClass = '{PUBLISH_WORKER}' "
        "AND task.objectPHID LIKE 'PHID-DREV-%' "
        f"ORDER BY task.id DESC LIMIT {int(count)}")
    legacy = config_entry("email.default", "0")
    scenarios = []
    for task_id, priority, data in rows:
        raw = bytes.fromhex(data).decode("utf-8")
        object_phid = json.loads(raw).get("objectPHID")
        for label, setup in (("as configured", []),
                             ("with legacy mail", [legacy])):
            scenarios.append({"name": f"publish task {task_id} {label}",
                              "class": PUBLISH_WORKER, "rawData": raw,
                              "priority": int(priority),
                              "objectPHID": object_phid, "setup": setup})
    return scenarios


SEARCH_WORKER = "PhabricatorSearchWorker"
# The objects `--search` indexes: database, table, Ferret table prefix.
SEARCH_OBJECTS = [
    ("phabricator_differential", "differential_revision",
     "differential_revision"),
    ("phabricator_user", "user", "user_user"),
    ("phabricator_project", "project", "project_project"),
]


def search_scenarios(count):
    """Indexing tasks for the newest revisions, users and projects, as
    `queueDocumentForIndexing()` queues them."""
    scenarios = []
    for database, table, ferret in SEARCH_OBJECTS:
        phids = [row[0] for row in query(
            f"SELECT phid FROM {database}.{table} ORDER BY id DESC "
            f"LIMIT {int(count)}")]
        for phid in phids:
            documents = f"{database}.{ferret}_fdocument"
            scratch = [
                f"DELETE n FROM {database}.{ferret}_fngrams n JOIN {documents} d "
                f"ON d.id = n.documentID WHERE d.objectPHID = {quote(phid)}",
                f"DELETE f FROM {database}.{ferret}_ffield f JOIN {documents} d "
                f"ON d.id = f.documentID WHERE d.objectPHID = {quote(phid)}",
                f"DELETE FROM {documents} WHERE objectPHID = {quote(phid)}",
                "DELETE FROM phabricator_search.search_indexversion "
                f"WHERE objectPHID = {quote(phid)}",
            ]
            for label, parameters, setup in (
                    ("as queued", [], []),
                    ("forced", {"force": True}, []),
                    ("from scratch", [], scratch)):
                scenarios.append({
                    "name": f"index {phid} {label}",
                    "class": SEARCH_WORKER,
                    "data": {"documentPHID": phid, "parameters": parameters,
                             "strict": False},
                    "priority": 3500, "objectPHID": phid, "setup": setup})
    return scenarios + file_search_scenarios(count)


def file_search_scenarios(count):
    """Indexing tasks of files (`saveAndIndex()`: the name's ngrams), for
    the N newest files as queued, forced and from scratch, renamed (words,
    numbers, tabs, capitals, an empty and a non-ASCII name), a thumbnail,
    and files which don't exist (strict and not)."""
    ngrams = "phabricator_file.file_filename_ngrams"
    rows = query(f"SELECT id, phid FROM phabricator_file.file ORDER BY id DESC "
                 f"LIMIT {int(count)}")
    thumbnail = query("SELECT f.id, f.phid FROM phabricator_file.file f JOIN "
                      "phabricator_file.file_transformedfile t ON t.transformedPHID = f.phid "
                      "ORDER BY f.id LIMIT 1")
    scenarios = []

    def task(name, phid, parameters, setup, strict=False):
        scenarios.append({
            "name": name, "class": SEARCH_WORKER,
            "data": {"documentPHID": phid, "parameters": parameters, "strict": strict},
            "priority": 3500, "objectPHID": phid, "setup": setup})

    for file_id, phid in rows + thumbnail:
        scratch = [f"DELETE FROM {ngrams} WHERE objectID = {int(file_id)}",
                   "DELETE FROM phabricator_search.search_indexversion "
                   f"WHERE objectPHID = {quote(phid)}"]
        task(f"index {phid} as queued", phid, [], [])
        task(f"index {phid} forced", phid, {"force": True}, [])
        task(f"index {phid} from scratch", phid, [], scratch)
    if rows:
        file_id, phid = rows[0]
        for name in ("Screen Shot 2026-12-01 at 10.15.42.png", "123 456 7.8.txt",
                     "\ttabs\tand  spaces .diff", "UPPER-case.PNG", "", "a",
                     "D1234.diff 9 10 5a", "r\u00e9sum\u00e9.pdf"):
            task(f"index {phid} renamed to {name!r}", phid, [],
                 ["UPDATE phabricator_file.file SET name = "
                  f"{quote(name)} WHERE id = {int(file_id)}"])
    # Thumbnails of thumbnails (`wip/files-tail-5`): the preview of a
    # favicon PHP composed (a thumbnail of a builtin), indexed; the
    # thumbnail of a thumbnail of a file which is gone, not indexed.
    favicon = query("SELECT f.phid FROM phabricator_file.file f JOIN "
                    "phabricator_file.file_transformedfile t ON t.transformedPHID = f.phid "
                    "JOIN phabricator_file.file o ON o.phid = t.originalPHID "
                    "WHERE o.builtinKey IS NOT NULL ORDER BY f.id LIMIT 1")

    def thumbnail(file_id, name, original):
        phid = f"PHID-FILE-parity{file_id}"
        return [
            "INSERT INTO phabricator_file.file (id, phid, name, mimeType, byteSize, "
            "storageEngine, storageFormat, storageHandle, dateCreated, dateModified, metadata, "
            f"mailKey, viewPolicy, isExplicitUpload) VALUES ({int(file_id)}, {quote(phid)}, "
            f"{quote(name)}, 'image/png', 1, 'blob', 'raw', '1', 1, 1, '{{}}', 'parity', "
            "'users', 0)",
            "INSERT INTO phabricator_file.file_transformedfile (originalPHID, transform, "
            f"transformedPHID, dateCreated, dateModified) VALUES ({quote(original)}, "
            # A transform name of its own: the favicon may have its
            # `preview` already (one per original and transform).
            f"'parity-{int(file_id)}', {quote(phid)}, 1, 1)"]

    if favicon:
        chain = thumbnail(900501, "preview-favicon", favicon[0][0])
        task("index the preview of a composed favicon", "PHID-FILE-parity900501", [], chain)
        task("index the thumbnail of the preview of a composed favicon",
             "PHID-FILE-parity900502", [],
             chain + thumbnail(900502, "thumbgrid-preview-favicon", "PHID-FILE-parity900501"))
    task("index the thumbnail of a thumbnail of a file which is gone", "PHID-FILE-parity900504",
         [], thumbnail(900503, "preview-gone.png", "PHID-FILE-paritygone0000000")
         + thumbnail(900504, "thumbgrid-preview-gone.png", "PHID-FILE-parity900503"))
    task("index a file which doesn't exist", "PHID-FILE-paritynonexistent0", [], [])
    task("index a file which doesn't exist (strict)", "PHID-FILE-paritynonexistent0",
         [], [], strict=True)
    return scenarios


HM = "phabricator_harbormaster"
BUILD_WORKER = "HarbormasterBuildWorker"
TARGET_WORKER = "HarbormasterTargetWorker"


def harbormaster_message(receiver, kind, author):
    """The row `harbormaster.sendmessage` stores."""
    return (f"INSERT INTO {HM}.harbormaster_buildmessage (authorPHID, "
            "receiverPHID, type, isConsumed, dateCreated, dateModified) VALUES "
            f"({quote(author)}, {quote(receiver)}, {quote(kind)}, 0, 1, 1)")


def harbormaster_scenarios():
    """Build commands, target messages and target runs on builds 1 and 2,
    and buildable updates on B1 and B2."""
    admin = query("SELECT phid FROM phabricator_user.user "
                  "WHERE userName = 'admin'")[0][0]
    builds = query(f"SELECT id, phid, buildablePHID, buildGeneration FROM "
                   f"{HM}.harbormaster_build WHERE id IN (1, 2) ORDER BY id")
    scenarios = []

    def build_task(name, build_id, build_phid, setup):
        scenarios.append({
            "name": name, "class": BUILD_WORKER,
            "data": {"buildID": str(build_id)}, "objectPHID": build_phid,
            "setup": setup})

    for build_id, build_phid, buildable_phid, generation in builds:
        status = (lambda value: f"UPDATE {HM}.harbormaster_build SET "
                  f"buildStatus = {quote(value)} WHERE id = {build_id}")
        targets = query(
            f"SELECT id, phid FROM {HM}.harbormaster_buildtarget WHERE "
            f"buildPHID = {quote(build_phid)} AND buildGeneration = "
            f"{generation} ORDER BY id")
        label = f"build {build_id}"
        for kind, made in (("restart", None), ("abort", None),
                           ("abort", "building"), ("pause", "building"),
                           ("resume", "paused")):
            setup = [status(made)] if made else []
            how = f" ({made})" if made else " as it is"
            build_task(f"{kind} {label}{how}", build_id, build_phid,
                       setup + [harbormaster_message(build_phid, kind, admin)])
        build_task(f"start {label} (pending)", build_id, build_phid,
                   [status("pending")])
        # Targets of a revision with a repository: their variables name it
        # (`DifferentialDiff::getBuildVariables()`), Git's staging URI too.
        for repository_id, repository_phid, vcs in query(
                "SELECT id, phid, versionControlSystem FROM "
                "phabricator_repository.repository ORDER BY id"):
            revision_repository = [
                "UPDATE phabricator_differential.differential_revision revision "
                "JOIN phabricator_differential.differential_diff diff ON "
                f"diff.revisionID = revision.id JOIN {HM}.harbormaster_buildable "
                "buildable ON buildable.buildablePHID = diff.phid SET "
                f"revision.repositoryPHID = {quote(repository_phid)} WHERE "
                f"buildable.phid = {quote(buildable_phid)}"]
            build_task(f"start {label} (pending), revision in R{repository_id} ({vcs})",
                       build_id, build_phid, [status("pending")] + revision_repository)
            build_task(f"restart {label}, revision in R{repository_id} ({vcs})",
                       build_id, build_phid, revision_repository
                       + [harbormaster_message(build_phid, "restart", admin)])

        # The revision of the buildable's diff, to give it the buildable's
        # status already.
        revision = query(
            "SELECT revision.id, HEX(revision.properties) FROM "
            "phabricator_differential.differential_diff diff JOIN "
            "phabricator_differential.differential_revision revision ON "
            "revision.id = diff.revisionID JOIN "
            f"{HM}.harbormaster_buildable buildable ON buildable.buildablePHID "
            f"= diff.phid WHERE buildable.phid = {quote(buildable_phid)}")

        def published(value):
            if not revision:
                return []
            revision_id, raw = revision[0]
            properties = json.loads(bytes.fromhex(raw).decode() or "{}")
            if not isinstance(properties, dict):
                properties = {}
            buildables = properties.get("buildables")
            if not isinstance(buildables, dict):
                buildables = {}
            buildables[buildable_phid] = {"status": value}
            properties["buildables"] = buildables
            return [f"UPDATE phabricator_differential.differential_revision "
                    f"SET properties = {quote(php_json(properties))} "
                    f"WHERE id = {revision_id}"]

        waiting = [status("building")] + [
            f"UPDATE {HM}.harbormaster_buildtarget SET targetStatus = "
            f"'target/waiting', dateCompleted = NULL WHERE id = {target_id}"
            for target_id, _ in targets]
        for kind, outcome in (("pass", "passed"), ("fail", "failed")):
            messages = [harbormaster_message(phid, kind, admin)
                        for _, phid in targets]
            build_task(f"{kind} to the targets of {label}", build_id,
                       build_phid, waiting + messages)
            build_task(f"{kind} to the targets of {label}, revision "
                       f"published {outcome}", build_id, build_phid,
                       waiting + messages + published(outcome))

        for target_id, target_phid in targets:
            pending = [status("building"),
                       f"UPDATE {HM}.harbormaster_buildtarget SET "
                       "targetStatus = 'target/pending', dateStarted = NULL, "
                       f"dateCompleted = NULL WHERE id = {target_id}"]
            for suffix, setup in (("", pending),
                                  (", revision published failed",
                                   pending + published("failed"))):
                scenarios.append({
                    "name": f"run target {target_id} of {label}{suffix}",
                    "class": TARGET_WORKER,
                    "data": {"targetID": int(target_id)},
                    "objectPHID": target_phid, "setup": setup})
        if targets:
            target_id, target_phid = targets[0]
            scenarios.append({
                "name": f"run target {target_id} of {label}, restarted since",
                "class": TARGET_WORKER, "data": {"targetID": int(target_id)},
                "objectPHID": target_phid,
                "setup": [status("building"),
                          f"UPDATE {HM}.harbormaster_build SET "
                          "buildGeneration = buildGeneration + 1 WHERE id = "
                          f"{build_id}"]})

    buildables = query(f"SELECT id, phid FROM {HM}.harbormaster_buildable "
                       "WHERE id IN (1, 2) ORDER BY id")
    for buildable_id, buildable_phid in buildables:
        preparing = (f"UPDATE {HM}.harbormaster_buildable SET buildableStatus "
                     f"= 'preparing' WHERE id = {buildable_id}")
        for kind, setup in (("build", [preparing]), ("container", [])):
            scenarios.append({
                "name": f"update B{buildable_id} after a {kind} message",
                "class": BUILD_WORKER,
                "data": {"buildablePHID": buildable_phid},
                "objectPHID": buildable_phid,
                "setup": setup + [harbormaster_message(buildable_phid, kind,
                                                       admin)]})
    scenarios.append({"name": "build which does not exist",
                      "class": BUILD_WORKER, "data": {"buildID": "999999"}})
    scenarios.append({"name": "buildable which does not exist",
                      "class": BUILD_WORKER,
                      "data": {"buildablePHID": "PHID-HMBB-nope"}})
    scenarios.append({"name": "target which does not exist",
                      "class": TARGET_WORKER, "data": {"targetID": 999999}})
    return scenarios


def update_after_commit_scenarios():
    """`DiffusionUpdateObjectAfterCommitWorker` tasks: those PHP fails for
    good, and the closing of D1 by the newest commit, whose hash Git
    doesn't have (left to PHP)."""
    commit = query("SELECT phid FROM phabricator_repository.repository_commit "
                   "ORDER BY id DESC LIMIT 1")[0][0]
    revision = query("SELECT phid FROM "
                     "phabricator_differential.differential_revision "
                     "WHERE id = 1")[0][0]
    worker = "DiffusionUpdateObjectAfterCommitWorker"
    cases = (
        ("without a commit", {}),
        ("of a commit which does not exist",
         {"commitPHID": "PHID-CMIT-doesnotexist00000"}),
        ("without an object", {"commitPHID": commit, "objectPHID": ""}),
        ("of a revision which does not exist",
         {"commitPHID": commit, "objectPHID": "PHID-DREV-doesnotexist00000"}),
        ("closing D1", {"commitPHID": commit, "objectPHID": revision,
                        "properties": {"revisionMatchData": None}}),
    )
    return [{"name": f"update after commit {name}", "class": worker,
             "data": data} for name, data in cases]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--sides", default="php,rust")
    parser.add_argument("--show", action="store_true",
                        help="print every row change of the first side")
    parser.add_argument("--feed", type=int, default=0,
                        help="add scenarios for the N newest feed stories")
    parser.add_argument("--metamta", type=int, default=0,
                        help="add scenarios for the N newest mails")
    parser.add_argument("--publish", type=int, default=0,
                        help="add scenarios for the N newest publish tasks "
                        "of revisions")
    parser.add_argument("--search", type=int, default=0,
                        help="add indexing scenarios for the N newest "
                        "revisions, users and projects")
    parser.add_argument("--harbormaster", action="store_true",
                        help="add the Harbormaster scenarios on builds 1 "
                        "and 2 and buildables B1 and B2")
    parser.add_argument("--update-after-commit", action="store_true",
                        help="add DiffusionUpdateObjectAfterCommitWorker "
                        "scenarios on D1 and the newest commit")
    parser.add_argument("--rust-worker", default=RUST_WORKER,
                        help="command running one task, {id} its ID")
    parser.add_argument("--repository", default=None,
                        help="add the import pipeline of this Git "
                        "repository ID (3 on the dev stack)")
    parser.add_argument("--repository-path", default="/var/repo/3/",
                        help="its working copy")
    parser.add_argument("--repository-origin", default="/var/repo/2",
                        help="the repository it observes")
    parser.add_argument("--repository-remote", default=None,
                        help="a URI of the origin both sides reach, for "
                        "the updates from a remote")
    parser.add_argument("--rust-repository", default=RUST_REPOSITORY,
                        help="command running a bin/repository workflow, "
                        "{args} its arguments")
    parser.add_argument("--fake-http", default=None,
                        help="the container of the fake-http service, whose "
                        "recorded requests are compared too")
    parser.add_argument("files", nargs="*")
    args = parser.parse_args()
    sides = args.sides.split(",")

    scenarios = []
    for path in args.files:
        with open(path) as handle:
            scenarios.extend(json.load(handle))
    if args.feed:
        scenarios.extend(feed_scenarios(args.feed))
    if args.metamta:
        scenarios.extend(metamta_scenarios(args.metamta))
    if args.publish:
        scenarios.extend(publish_scenarios(args.publish))
    if args.search:
        scenarios.extend(search_scenarios(args.search))
    if args.harbormaster:
        scenarios.extend(harbormaster_scenarios())
    if args.update_after_commit:
        scenarios.extend(update_after_commit_scenarios())
    if args.repository:
        scenarios.extend(repository_scenarios(
            args.repository, args.repository_path, args.repository_origin))
        if args.repository_remote:
            scenarios.extend(remote_scenarios(
                args.repository, args.repository_path,
                args.repository_remote))
    if not scenarios:
        parser.error("no scenarios: give files, --feed, --metamta, --publish, "
                     "--search, --harbormaster, --update-after-commit or "
                     "--repository")

    names = {table: columns(table) for table in (
        "phabricator_worker.worker_activetask",
        "phabricator_worker.worker_archivetask")}
    WP.sh(["docker", "exec", WP.PHP, "/app/phabricator/bin/phd", "stop"])
    saved = WP.snapshots()
    snapshot = WP.dump()
    before = WP.rows(snapshot)
    known = set(WP.PHID.findall(snapshot.decode("utf-8", "replace")))
    failures = 0
    try:
        for scenario in scenarios:
            scenario["_epoch"] = int(time.time())
            results = []
            for side in sides:
                result, wrote = run_side(side, scenario, saved, before, known,
                                         names, args.rust_worker,
                                         args.rust_repository, args.fake_http)
                if wrote:
                    failures += 1
                    print(f"DIFFERENT: {scenario['name']}: {side} left the "
                          "task to PHP but wrote rows")
                    WP.show(f"{side} changed", wrote)
                results.append(result)
            if None in results:
                print(f"left to PHP: {scenario['name']}")
                continue
            (status_a, added_a, removed_a) = results[0]
            (status_b, added_b, removed_b) = results[1]
            same = added_a == added_b and removed_a == removed_b
            print(f"{'same' if same else 'DIFFERENT'}: {scenario['name']} "
                  f"({len(added_a)} rows added, {len(removed_a)} removed, "
                  f"exit {status_a}/{status_b})")
            if args.show:
                WP.show("added", added_a)
                WP.show("removed", removed_a)
            if not same:
                failures += 1
                WP.show(f"only {sides[0]} added", added_a - added_b)
                WP.show(f"only {sides[1]} added", added_b - added_a)
                WP.show(f"only {sides[0]} removed", removed_a - removed_b)
                WP.show(f"only {sides[1]} removed", removed_b - removed_a)
    finally:
        WP.sh(["docker", "exec", WP.PHP, "/app/phabricator/bin/phd", "start"])
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
