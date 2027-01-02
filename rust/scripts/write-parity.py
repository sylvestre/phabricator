#!/usr/bin/env python3
"""Compares what two runs of the same Conduit write do to the database of
the development stack.

    rust/scripts/write-parity.py [--sides php,rust] [--show]
        [--snapshots tables|full|verify] <api token> <scenarios.json>...

For each scenario, the script runs the call on the first side, records the
rows it added and removed, restores the databases as they were, then does
the same on the second side. With `--snapshots full` (the original method),
it dumps every `phabricator_*` database after each run and restores every
database the run changed; with `tables` (the default), it dumps and
restores only the tables the run changed, found by their checksums,
AUTO_INCREMENT and UPDATE_TIME; `verify` checks the second against the
first after every run (see `Snapshots`). Then
it compares the two sets of row changes, once the values each run makes up
(new PHIDs, the current time, random keys) are normalized, and the errors
of the answers: their code and their text (`error_info`), as PHP's
refusals are answered by Rust too.

A side is `php` (through nginx, with X-Phab-Skip-Rust) or `rust` (the Rust
service itself). `--sides php,php` checks the harness: PHP against itself
must not differ.

The daemons are stopped while it runs, so queued tasks stay in the queue
and are compared too; they are started again at the end.

A scenario's optional `sql` statements run on both sides before the call
(to set up the data it needs, as in `web-write-parity.py`), and are undone
with the rest. When Rust leaves a call to PHP, the reason it gives
(`X-Phab-Fallback`) follows the scenario's name.

The caches (`IGNORED`: the general cache, `user_cache`...) aren't
compared, but a corpus whose scenarios name tables in `compare` compares
those for the whole run (the union of its scenarios' lists): the cache
writes Rust does as PHP does (profile image URIs, favicons). An entry
`<db.table>:<text>` compares only the rows of the table which contain the
text (the other keys of a cache are other caches: PHP rewrites some on
every request, or when its APC is empty). The cache rows' IDs are left
out: PHP deletes and writes again rows Rust leaves. With `"reload_php":
true`, PHP-FPM is reloaded before each side's call (after the scenario's
`sql`), so PHP's APC is empty, as on a PHP-FPM which just started (PHP
reads the immutable cache from APC first, and only writes the database's
when APC lacks a key), and again after the scenario, so that what PHP put
in APC during it (URIs of files the restore deleted) is gone.

A scenario with `"result": true` (a read, like a `*.search` call with
the saved query its `sql` writes) compares the answers' `result` too.

A scenario with `races` (saying why PHP's rows depend on timing, like
rows ordered by a date which an edit crossing a second changes) runs
again while the sides differ, up to `RACE_RUNS` times in all: it is the
same when one run is. `--sides php,php` shows such races.
"""

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
import time
import urllib.parse

# Another stack (a copy of the development database, with its own MySQL,
# PHP and nginx) may be named in the environment.
PROXY = os.environ.get("PHAB_COMPARE_PROXY", "http://localhost:1090")
STACK = "http://phabricator.test"
DB = os.environ.get("PHAB_COMPARE_DB", "phabricator-phabdb-1")
PHP = os.environ.get("PHAB_COMPARE_PHP", "phabricator-phabricator-1")
WEB = os.environ.get("PHAB_COMPARE_NGINX", "phabricator-phabricator.test-1")
MYSQL = "mysql -uroot -ppassword"
# How many times a scenario with `races` runs at most.
RACE_RUNS = 4
# How much of a differing row to print.
WIDTH = int(os.environ.get("WRITE_PARITY_WIDTH", "300"))

# Databases restored after every run, whose ignored tables change.
TOUCHED = {"phabricator_conduit", "phabricator_user", "phabricator_cache"}

# Tables whose rows are bookkeeping, not the edit.
IGNORED = {
    "phabricator_conduit.conduit_methodcalllog",
    "phabricator_conduit.conduit_token",
    "phabricator_daemon.daemon_log",
    "phabricator_daemon.daemon_logevent",
    "phabricator_cache.cache_general",
    "phabricator_cache.cache_markupcache",
    "phabricator_user.user_cache",
    "phabricator_system.system_actionlog",
}

# Transaction PHIDs have shorter random parts than the others.
PHID = re.compile(r"PHID-[A-Z]{4}(?:-[A-Z]{4})?-[a-z0-9]{10,24}")
INTEGER = re.compile(r"(?<![\w.-])\d{9,10}(?![\w.])")
# Timings inside serialized Herald transcripts.
ELAPSED = re.compile(r'(elapsed\\?";d:)[0-9.Ee+-]+')
# The host column of Herald transcripts, after the time.
HOST = re.compile(r"^(\(\d+,_binary '[^']*',<now>,)'[^']*'")
# Random keys: transaction groups.
GROUP_ID = re.compile(r'(core\.groupID\\?":\\?")[a-z0-9]{32}')
# A user's availability cache and its TTL: PHP rebuilds a stale one
# whenever it loads the user (`rebuildAvailabilityCache()`), whatever the
# edit; Calendar is not ported, so it holds no availability.
AVAILABILITY = re.compile(r"'\{\\\"until\\\":[^']*\}',(?:\d+|NULL)")
# A new project's random mail key.
MAIL_KEY = re.compile(r"'[a-z0-9]{20}'")
# A new revision's random mail key (`Filesystem::readRandomCharacters(40)`).
REVISION_MAIL_KEY = re.compile(r"(?:_binary )?'[a-z2-7]{40}'")
# A new file's random secret and mail keys, the handles of chunked data,
# and the content hash of a chunked file allocated without a hash.
FILE_KEY = re.compile(r"'[a-z2-7]{20}'")
# The expiry in the name of a revision's raw diff (`D123.<ttl>.diff`),
# the integer the match itself is.
TTL_NAME = re.compile(r"(?<=\.)\d{10}(?=\.diff')")
CHUNK_HANDLE = re.compile(r"'[0-9a-zA-Z._]{12}'")
CHUNK_HASH = re.compile(r"_binary '[0-9a-f]{38}-C(?:\\0)*'")
# The alphabet of `PhabricatorHash::digestForIndex()`.
INDEX_DIGEST = (
    "0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ._"
)


def digest_for_index(value):
    digest = hashlib.sha1(value.encode()).digest()
    return "".join(INDEX_DIGEST[byte & 0x3F] for byte in digest[:12])


# The key of a one-time login link (`getOneTimeLoginURI()`) in a mail, and
# its hash, the temporary token's code.
ONETIME_KEY = re.compile(r"(login\\*/once\\*/[a-z]+\\*/\d+\\*/)[a-z2-7]{32}")
TOKEN_CODE = re.compile(r"'[0-9a-f]{40}'")

# How long something took, like a Herald transcript's duration.
DURATION = re.compile(r"(?<![\w.])\d+\.\d{5,}(?![\w.])")
# The duration column of Herald transcripts, whatever its digits.
TRANSCRIPT_DURATION = re.compile(r"^(\(\d+,_binary '[^']*',<now>,'<host>',)[0-9.Ee+-]+")


def sh(command, stdin=None):
    return subprocess.run(
        command, input=stdin, capture_output=True, check=True,
        shell=isinstance(command, str)).stdout


def databases():
    return sh(["docker", "exec", DB, "sh", "-c",
               f"{MYSQL} -N -e 'SHOW DATABASES LIKE \"phabricator%\"' "
               "2>/dev/null"]).decode().split()


def dump(names=None, rows_only=True):
    """A dump of these databases: one INSERT per row to compare rows, or
    extended inserts to restore quickly."""
    names = names or databases()
    style = "--skip-extended-insert" if rows_only else "--extended-insert"
    return sh(["docker", "exec", DB, "sh", "-c",
               f"mysqldump -uroot -ppassword --default-character-set=utf8mb4 {style} --skip-dump-date "
               f"--order-by-primary --databases {' '.join(names)} "
               "2>/dev/null"])


def snapshots():
    """A quick-to-restore dump of each database."""
    return {name: dump([name], rows_only=False) for name in databases()}


def restore(snapshots, changed):
    """Restores the databases a run changed."""
    for name in sorted(changed):
        sh(["docker", "exec", "-i", DB, "sh", "-c", f"{MYSQL} 2>/dev/null"],
           stdin=snapshots[name])


# Cache tables a corpus may compare (`compare`): their row IDs are left out,
# as cache rows are found by key, and PHP deletes and inserts again rows
# Rust leaves as they are (`clearCache()` of the notification count on
# every object page, then the menu's `writeCache()` of the same count).
CACHE_TABLES = {"phabricator_cache.cache_general", "phabricator_user.user_cache"}
ROW_ID = re.compile(r"^\(\d+,")
# The rows a compared table keeps, by table (`<db.table>:<text>` entries of
# `compare`): those which contain one of the texts.
COMPARED_ROWS = {}


def compare_tables(paths):
    """The ignored tables the corpora compare (the union of their
    scenarios' `compare` lists), and records which of their rows."""
    found = set()
    for path in paths:
        with open(path) as scenarios:
            for scenario in json.load(scenarios):
                for entry in scenario.get("compare", []):
                    table, _, text = entry.partition(":")
                    found.add(table)
                    if text:
                        COMPARED_ROWS.setdefault(table, set()).add(text)
    return found


def reload_php():
    """Reloads PHP-FPM (its master is the PHP container's first process),
    which empties APC, and waits until PHP answers again."""
    sh(["docker", "exec", PHP, "kill", "-USR2", "1"])
    for _ in range(60):
        time.sleep(0.5)
        out = subprocess.run(
            ["curl", "-q", "--noproxy", "", "-s", "-o", "/dev/null",
             "-w", "%{http_code}", "-H", "X-Phab-Skip-Rust: 1", "-x", PROXY,
             f"{STACK}/api/conduit.ping"], capture_output=True, text=True)
        if out.stdout == "200":
            return
    raise SystemExit("PHP-FPM didn't answer after its reload")


def rows(snapshot):
    """The rows of a dump, as `db.table` and the INSERT line."""
    found = set()
    database = None
    for line in snapshot.decode("utf-8", "replace").splitlines():
        if line.startswith("USE `"):
            database = line[5:line.index("`", 5)]
        elif line.startswith("INSERT INTO `"):
            table = line[13:line.index("`", 13)]
            name = f"{database}.{table}"
            if name not in IGNORED:
                values = line[line.index(" VALUES ") + 8:]
                if name == "phabricator_user.user":
                    values = AVAILABILITY.sub("<availability>", values)
                texts = COMPARED_ROWS.get(name)
                if texts and not any(text in values for text in texts):
                    continue
                if name in CACHE_TABLES:
                    values = ROW_ID.sub("(<id>,", values)
                found.add((name, values))
    return found


def changed_databases(before, after):
    return {table.split(".")[0] for table, _ in before ^ after}


def counters():
    """The AUTO_INCREMENT of every table, by database: a call which fails
    and rolls back still moves them."""
    out = sh(["docker", "exec", DB, "sh", "-c",
              f"{MYSQL} -N -e \"SELECT TABLE_SCHEMA, TABLE_NAME, AUTO_INCREMENT "
              "FROM information_schema.tables WHERE TABLE_SCHEMA LIKE "
              "'phabricator%'\" 2>/dev/null"]).decode()
    return {tuple(line.split("\t")) for line in out.splitlines()}


def mysql(statements):
    """The rows of these statements' results, as lists of columns."""
    out = sh(["docker", "exec", "-i", DB, "sh", "-c",
              f"{MYSQL} -N 2>/dev/null"], stdin=statements.encode())
    return [line.split("\t") for line in out.decode().splitlines()]


def table_state():
    """The AUTO_INCREMENT and the time of the last write (UPDATE_TIME, a
    second's resolution) of every table, by `(database, table)`."""
    return {(schema, table): (counter, updated) for schema, table, counter,
            updated in mysql(
                "SELECT TABLE_SCHEMA, TABLE_NAME, AUTO_INCREMENT, "
                "UNIX_TIMESTAMP(UPDATE_TIME) FROM information_schema.tables "
                "WHERE TABLE_SCHEMA LIKE 'phabricator%'")}


def checksums(tables):
    """The checksum of each table's rows (`CHECKSUM TABLE`)."""
    names = ", ".join(f"`{schema}`.`{table}`" for schema, table in sorted(tables))
    return {tuple(name.split(".", 1)): value
            for name, value in mysql(f"CHECKSUM TABLE {names}")}


# The sections of an extended dump: its header, each database's and
# table's statements, and its footer.
DUMP_DATABASE = re.compile(rb"^--\n-- Current Database: `([^`]+)`\n", re.M)
DUMP_TABLE = re.compile(rb"^--\n-- Table structure for table `([^`]+)`\n", re.M)
DUMP_FOOTER = re.compile(rb"^/\*!40103 SET TIME_ZONE=@OLD_TIME_ZONE \*/;$", re.M)


def split_dump(snapshot):
    """The header, the statements of each table by `(database, table)`
    (`DROP TABLE`, `CREATE TABLE` with its AUTO_INCREMENT, the rows), and
    the footer of an extended dump."""
    footer = DUMP_FOOTER.search(snapshot).start()
    databases = list(DUMP_DATABASE.finditer(snapshot, 0, footer))
    header = snapshot[:databases[0].start()]
    tables = {}
    for at, database in enumerate(databases):
        end = databases[at + 1].start() if at + 1 < len(databases) else footer
        found = list(DUMP_TABLE.finditer(snapshot, database.end(), end))
        for index, table in enumerate(found):
            stop = found[index + 1].start() if index + 1 < len(found) else end
            tables[(database.group(1).decode(), table.group(1).decode())] = (
                snapshot[table.start():stop])
    return header, tables, snapshot[footer:]


def dump_tables(tables):
    """A dump of these tables' rows, one INSERT per row, as `dump()`."""
    by_database = {}
    for schema, table in sorted(tables):
        by_database.setdefault(schema, []).append(table)
    script = "; ".join(
        f"echo 'USE `{schema}`;'; mysqldump -uroot -ppassword --default-character-set=utf8mb4 "
        "--skip-extended-insert --skip-dump-date --order-by-primary "
        f"{schema} {' '.join(names)} 2>/dev/null"
        for schema, names in by_database.items())
    return sh(["docker", "exec", DB, "sh", "-c", script]) if script else b""


def raw_rows(snapshot):
    """The rows of a dump as they are, by `(database, table)`: the values
    of each INSERT, without the statement's `;`."""
    found = {}
    database = None
    for line in snapshot.split(b"\n"):
        if line.startswith(b"USE `"):
            database = line[5:line.index(b"`", 5)].decode()
        elif line.startswith(b"INSERT INTO `"):
            end = line.index(b"`", 13)
            table = (database, line[13:end].decode())
            values = line[line.index(b" VALUES ", end) + 8:]
            found.setdefault(table, set()).add(
                values[:-1] if values.endswith(b";") else values)
    return found


def integer_keys():
    """The tables whose primary key is their first column alone, an
    integer, and its name."""
    return {(schema, table): column for schema, table, column in mysql(
        "SELECT k.TABLE_SCHEMA, k.TABLE_NAME, MIN(k.COLUMN_NAME) "
        "FROM information_schema.KEY_COLUMN_USAGE k "
        "JOIN information_schema.COLUMNS c ON c.TABLE_SCHEMA = k.TABLE_SCHEMA "
        "AND c.TABLE_NAME = k.TABLE_NAME AND c.COLUMN_NAME = k.COLUMN_NAME "
        "WHERE k.CONSTRAINT_NAME = 'PRIMARY' "
        "AND k.TABLE_SCHEMA LIKE 'phabricator%' "
        "GROUP BY k.TABLE_SCHEMA, k.TABLE_NAME "
        "HAVING COUNT(*) = 1 AND MIN(c.ORDINAL_POSITION) = 1 "
        "AND MIN(c.DATA_TYPE) IN "
        "('tinyint', 'smallint', 'mediumint', 'int', 'bigint')")}


# The key of a row whose first column is an integer.
ROW_KEY = re.compile(rb"^\((-?\d+)[,)]")


class Snapshots:
    """The databases as the runs find them, and how a run is undone.

    `full`, the original method, dumps every database after each run to
    find the rows it changed, and restores the databases it changed from a
    dump of each. `tables` finds the tables a run changed and dumps those
    alone: a table changed when its checksum or its AUTO_INCREMENT isn't the
    one of the first snapshot any more, or its UPDATE_TIME moved during the
    run (rows changed and changed back). The first snapshot's rows of the
    other tables are those of a full dump, as every table not restored is
    back to its checksum. A changed table whose primary key is an integer
    is restored row by row (the rows the run added or changed deleted by
    key, the first snapshot's rows it removed or changed inserted again, its
    AUTO_INCREMENT set back), the others from the first snapshot's dump of
    the table. `verify` runs as `tables`, and checks after each run that a
    full dump finds the same row changes, then that the restored tables
    have their first checksum and AUTO_INCREMENT and a full dump the first
    snapshot's rows; it stops at the first difference."""

    METHODS = ("tables", "full", "verify")

    def __init__(self, method):
        if method not in self.METHODS:
            raise ValueError(method)
        self.method = method
        snapshot = dump()
        self.before = rows(snapshot)
        self.known = set(PHID.findall(snapshot.decode("utf-8", "replace")))
        if method == "full":
            self.saved = snapshots()
            return
        self.header, self.tables, self.footer = split_dump(
            dump(rows_only=False))
        self.state = table_state()
        if set(self.state) != set(self.tables):
            raise SystemExit("the tables of the dump aren't the database's")
        self.sums = checksums(self.state)
        self.raw = raw_rows(snapshot)
        self.keys = integer_keys()
        self.by_table = {}
        for row in self.before:
            self.by_table.setdefault(row[0], set()).add(row)

    def begin(self):
        """Before a run (and its scenario's `sql`)."""
        self.initial = (counters() if self.method == "full"
                        else table_state())

    def finish(self, answered, look=True):
        """After a run: the rows before and after it of the tables it
        changed, when it was answered, then the databases are restored.
        `look=False` restores, with the full method, only the databases
        whose counters moved, without a dump (a call left to PHP)."""
        if self.method == "full":
            moved = {row[0] for row in counters() ^ self.initial}
            if not look:
                restore(self.saved, moved)
                return None
            after = rows(dump())
            restore(self.saved,
                    changed_databases(self.before, after) | TOUCHED | moved)
            return (self.before, after) if answered else None
        changed, state = self.changed()
        snapshot = dump_tables(changed)
        after = rows(snapshot)
        names = {f"{schema}.{table}" for schema, table in changed}
        before = set().union(*(self.by_table.get(name, set())
                               for name in names))
        if self.method == "verify":
            self.verify(changed, before, after)
        self.restore(changed, state, raw_rows(snapshot))
        if self.method == "verify":
            restored = rows(dump())
            if restored != self.before:
                self.fail("the databases weren't restored",
                          self.before - restored, restored - self.before)
        return (before, after) if answered else None

    def changed(self):
        """The tables changed since the first snapshot, and the state of
        every table."""
        state = table_state()
        if set(state) != set(self.state):
            raise SystemExit(
                "tables were created or dropped: "
                f"{sorted(set(state) ^ set(self.state))}; use --snapshots full")
        sums = checksums(state)
        return {name for name, (counter, updated) in state.items()
                if sums[name] != self.sums[name]
                or counter != self.state[name][0]
                or updated != self.initial[name][1]}, state

    def restore(self, changed, state, found):
        """Restores the changed tables, whose rows are `found`."""
        if not changed:
            return
        script = [self.header]
        for schema in sorted({schema for schema, _ in changed}):
            script.append(f"USE `{schema}`;\n".encode())
            for name in sorted(changed):
                if name[0] != schema:
                    continue
                key = self.keys.get(name)
                if key is None:
                    script.append(self.tables[name])
                    continue
                first = self.raw.get(name, set())
                now = found.get(name, set())
                table = f"`{name[1]}`".encode()
                gone = sorted(ROW_KEY.match(values).group(1)
                              for values in now - first)
                if gone:
                    script.append(b"DELETE FROM " + table + b" WHERE `"
                                  + key.encode() + b"` IN ("
                                  + b",".join(gone) + b");\n")
                for values in sorted(first - now):
                    script.append(b"INSERT INTO " + table + b" VALUES "
                                  + values + b";\n")
                counter = self.state[name][0]
                if counter != "NULL" and state[name][0] != counter:
                    script.append(b"ALTER TABLE " + table + b" AUTO_INCREMENT = "
                                  + counter.encode() + b";\n")
        script.append(self.footer)
        sh(["docker", "exec", "-i", DB, "sh", "-c", f"{MYSQL} 2>/dev/null"],
           stdin=b"".join(script))
        if self.method == "verify":
            state = table_state()
            moved = {name for name in changed
                     if state[name][0] != self.state[name][0]}
            if moved or checksums(changed) != {
                    name: self.sums[name] for name in changed}:
                raise SystemExit(f"tables not restored: {sorted(changed)}")

    def verify(self, changed, before, after):
        full = rows(dump())
        if (after - before, before - after) != (full - self.before,
                                                self.before - full):
            self.fail(f"the tables found ({sorted(changed)}) miss changes",
                      (full - self.before) - (after - before),
                      (self.before - full) - (before - after))

    def fail(self, why, added, removed):
        show("added", added)
        show("removed", removed)
        raise SystemExit(f"--snapshots verify: {why}")


def conduit_body(params):
    """The body `curl --data-urlencode params=... -d output=json -d
    __conduit__=1` sends (spaces as `+`, every other byte but
    `A-Za-z0-9-._~` as `%XX`), made here so no request leaves."""
    return ("params=" + urllib.parse.quote_plus(json.dumps(params), safe="")
            + "&output=json&__conduit__=1")


def call(side, scenario, token):
    params = dict(scenario.get("params", {}))
    params["__conduit__"] = {"token": token}
    data = ["--data-urlencode", "params=" + json.dumps(params),
            "-d", "output=json", "-d", "__conduit__=1"]
    if side == "php":
        out = sh(["curl", "-q", "--noproxy", "", "-s",
                  "-H", "X-Phab-Skip-Rust: 1", "-x", PROXY,
                  f"{STACK}/api/{scenario['method']}"] + data)
    elif side == "rust":
        body = conduit_body(params)
        done = subprocess.run(
            ["docker", "exec", WEB, "wget", "-S", "-qO-", "--post-data", body,
             f"http://phab-rust:8080/api/{scenario['method']}"],
            capture_output=True)
        if b" 421 " in done.stderr:
            # Rust leaves the call to PHP, and wrote nothing, so asking
            # again for the reason (BusyBox's wget doesn't print the
            # headers of an error) changes nothing.
            again = subprocess.run(
                ["docker", "exec", WEB, "curl", "-s", "-o", "/dev/null",
                 "-D", "-", "--data-binary", body,
                 f"http://phab-rust:8080/api/{scenario['method']}"],
                capture_output=True)
            fallback_reason(again.stdout.decode("utf-8", "replace"))
            return None
        done.check_returncode()
        out = done.stdout
    else:
        raise ValueError(side)
    return json.loads(out)


# Why Rust left the last call to PHP: its `X-Phab-Fallback` header.
FALLBACK = re.compile(r"^\s*x-phab-fallback:\s*(.*)$", re.I | re.M)
last_fallback = ""


def fallback_reason(headers):
    """Keeps the reason of a 421 answer's `X-Phab-Fallback` header."""
    global last_fallback
    match = FALLBACK.search(headers)
    last_fallback = match.group(1).strip() if match else ""


# A row whose first columns are its ID and its PHID.
OWN_PHID = re.compile(r"^\(\d+,(?:_binary )?'(?=PHID-)")


MAIL_CC = re.compile(r'(\\"(?:mailCC|feedNotify)PHIDs\\":\[|'
                     r'\\"key\\":\\"subscriber\\",\\"value\\":\[)'
                     r'([^\]]*)(\])')


def sorted_phid_list(match):
    """Sorts the items of a JSON list of PHIDs matched by MAIL_CC."""
    items = [item for item in match.group(2).split(",") if item]
    return match.group(1) + ",".join(sorted(items)) + match.group(3)


def row_order(change):
    """Sorts rows by table, then by their numeric ID when they start with
    one."""
    table, values = change
    match = re.match(r"\((\d+),", values)
    return (table, int(match.group(1)) if match else -1, values)


def normalize(changes, known, started, finished):
    """Replaces what a run makes up, in the order it appears."""
    names = {}

    def phid(match):
        value = match.group(0)
        if value in known:
            return value
        prefix = value[:value.rindex("-")]
        return names.setdefault(value, f"{prefix}-<{len(names) + 1}>")

    def now(match):
        value = int(match.group(0))
        if started - 5 <= value <= finished + 5:
            return "<now>"
        # Offsets from now PHP uses: expired tokens (-60), high security
        # (+900, or +600 in scenario setups), command line tokens (1 hour),
        # temporary files (1 or 2 days).
        for offset, label in ((-60, "-60s"), (600, "+600s"), (900, "+900s"),
                              (3600, "+1h"), (86400, "+1d"), (172800, "+2d")):
            if started - 5 <= value - offset <= finished + 5:
                return f"<now{label}>"
        return match.group(0)

    # Name the PHIDs of new rows first, by table and row ID, so a row's name
    # doesn't depend on how its random PHID sorts among the rows that point
    # at it (like a mail's recipient edges).
    for table, values in sorted(changes, key=row_order):
        own = OWN_PHID.match(values)
        if own:
            phid(PHID.match(values, own.end()))
    normalized = set()
    for table, values in sorted(changes):
        if table == "phabricator_project.project":
            # The path key comes from the new project's random PHID.
            for value in set(PHID.findall(values)) - set(known):
                key = digest_for_index(value)[:4]
                values = values.replace(f"'{key}'", "'<path key>'")
            values = MAIL_KEY.sub("'<mail key>'", values)
        if table == "phabricator_differential.differential_revision":
            values = REVISION_MAIL_KEY.sub("'<mail key>'", values)
        if table == "phabricator_file.file":
            values = FILE_KEY.sub("'<key>'", values)
            # "D123.<ttl>.diff": the raw diff of a revision names its expiry.
            values = TTL_NAME.sub(now, values)
            values = CHUNK_HASH.sub("_binary '<chunk hash>'", values)
        if table in ("phabricator_file.file", "phabricator_file.file_chunk"):
            values = CHUNK_HANDLE.sub("'<handle>'", values)
        if table == "phabricator_auth.auth_temporarytoken":
            values = TOKEN_CODE.sub("'<token code>'", values)
        values = ONETIME_KEY.sub(r"\1<key>", values)
        values = PHID.sub(phid, values)
        values = INTEGER.sub(now, values)
        values = DURATION.sub("<duration>", values)
        values = GROUP_ID.sub(r"\1<group>", values)
        values = ELAPSED.sub(r"\1<duration>", values)
        if table == "phabricator_herald.herald_transcript":
            # The machine which evaluated the rules.
            values = HOST.sub(r"\1'<host>'", values)
            # Its duration, after the host: `DURATION` misses one which
            # prints with fewer than five decimals (0.0002).
            values = TRANSCRIPT_DURATION.sub(r"\1<duration>", values)
        if table == "phabricator_worker.worker_taskdata":
            # PHP lists the CCs in the order of their subscriber edges'
            # `dateCreated`, which is its `time()` at each edge write: the
            # actor's implicit CC and Herald's subscriber swap places when
            # the edit crosses a second. Rust writes them in one second. The
            # same lists are in the feed notifications and the mail stamps
            # (`subscriber`).
            values = MAIL_CC.sub(sorted_phid_list, values)
        normalized.add((table, values))
    return normalized


def run_side(side, scenario, token, state):
    state.begin()
    started = int(time.time())
    for statement in scenario.get("sql", []):
        sh(["docker", "exec", "-i", DB, "sh", "-c", f"{MYSQL} 2>/dev/null"],
           stdin=statement.encode())
    if scenario.get("reload_php"):
        reload_php()
    answer = call(side, scenario, token)
    finished = int(time.time())
    found = state.finish(answer is not None,
                         look=answer is not None or "sql" in scenario)
    if answer is None:
        return None
    before, after = found
    added = normalize(after - before, state.known, started, finished)
    removed = normalize(before - after, state.known, started, finished)
    return answer, added, removed


def show(label, changes):
    for table, values in sorted(changes):
        print(f"    {label} {table}: {values[:WIDTH]}")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--sides", default="php,rust")
    parser.add_argument("--show", action="store_true",
                        help="print every row change of the first side")
    parser.add_argument("--snapshots", choices=Snapshots.METHODS,
                        default="tables",
                        help="how runs are undone (see Snapshots)")
    parser.add_argument("token")
    parser.add_argument("files", nargs="+")
    args = parser.parse_args()
    sides = args.sides.split(",")

    sh(["docker", "exec", PHP, "/app/phabricator/bin/phd", "stop"])
    IGNORED.difference_update(compare_tables(args.files))
    state = Snapshots(args.snapshots)
    failures = 0
    try:
        for path in args.files:
            with open(path) as scenarios:
                for scenario in json.load(scenarios):
                    for run in range(RACE_RUNS if "races" in scenario else 1):
                        results = [run_side(side, scenario, args.token, state)
                                   for side in sides]
                        if scenario.get("reload_php"):
                            # Empty APC again, and undo what PHP writes on its first
                            # request.
                            state.begin()
                            reload_php()
                            state.finish(False)
                        if None in results:
                            break
                        (answer_a, added_a, removed_a) = results[0]
                        (answer_b, added_b, removed_b) = results[1]
                        errors = (answer_a.get("error_code"),
                                  answer_b.get("error_code"))
                        infos = (answer_a.get("error_info"),
                                 answer_b.get("error_info"))
                        # A read compares its answer too.
                        results_differ = (scenario.get("result") and
                                          answer_a.get("result")
                                          != answer_b.get("result"))
                        same = (added_a == added_b and removed_a == removed_b
                                and errors[0] == errors[1]
                                and infos[0] == infos[1]
                                and not results_differ)
                        if same:
                            break
                    if None in results:
                        print(f"left to PHP: {scenario['name']} "
                              f"({last_fallback})")
                        continue
                    status = "same" if same else "DIFFERENT"
                    if run:
                        status += f" after {run + 1} runs"
                    print(f"{status}: {scenario['name']} "
                          f"({len(added_a)} rows added, "
                          f"{len(removed_a)} removed, errors {errors})")
                    if args.show:
                        show("added", added_a)
                        show("removed", removed_a)
                    if not same:
                        failures += 1
                        if infos[0] != infos[1]:
                            for side, info in zip(sides, infos):
                                print(f"    {side} error: {info!r}"[:WIDTH])
                        if results_differ:
                            for side, answer in zip(sides, (answer_a, answer_b)):
                                result = json.dumps(answer.get("result"),
                                                    sort_keys=True)
                                print(f"    {side} result: {result}"[:WIDTH * 4])
                        show(f"only {sides[0]} added", added_a - added_b)
                        show(f"only {sides[1]} added", added_b - added_a)
                        show(f"only {sides[0]} removed", removed_a - removed_b)
                        show(f"only {sides[1]} removed", removed_b - removed_a)
    finally:
        sh(["docker", "exec", PHP, "/app/phabricator/bin/phd", "start"])
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
