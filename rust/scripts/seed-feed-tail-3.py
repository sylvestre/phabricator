#!/usr/bin/env python3
"""Gives a copy of the development stack the feed stories about users and
files `wip/feed-tail-3` ported, through PHP's web forms, for the pages
`page-compare.py --viewer-pages feed-tail-3` lists (`FEED_TAIL_3_PAGES`):
the dump's feed holds stories about revisions, commits, projects and
applications only.

    eval "$(rust/scripts/parity-copy.sh env fab66)"
    rust/scripts/seed-feed-tail-3.py

What it does, in PHP:

- as admin: renames dave to dave2, empowers carol, then defrocks her;
- two files of alice's (`logo.png` and `notes.txt`, made in the
  database: the dump has no file of hers), which alice edits from the
  file form: she subscribes admin to both, renames the logo and gives it
  an alternate text, then hides the notes from everyone but herself
  (admin's notification about it becomes one PHP discards).

Run it once, on a fresh copy, after the other comparisons: it renames dave
and adds stories every feed shows. The files take the next free IDs
(other seeds and page renders write files with IDs of their own: in the
tag's order it runs after `seed-files-tail-4.py`, whose F9401 it used to
collide with), and the edits post to the IDs they got.

It writes only to a parity copy: `PARITY_COPY` must name one, the proxy
must be that copy's (`/tmp/parity-<copy>/port`) and the database its own
(`<copy>-db`), else it stops before any write.
"""

import os
import re
import subprocess
import time
import urllib.parse

def copy_proxy_and_database(environ):
    """The proxy and database container of the parity copy `PARITY_COPY`,
    when `PHAB_COMPARE_PROXY` is that copy's proxy (the port
    `parity-copy.sh` wrote) and `PHAB_COMPARE_DB` its database; else the
    script stops."""
    copy = environ.get("PARITY_COPY", "")
    proxy = environ.get("PHAB_COMPARE_PROXY", "")
    database = environ.get("PHAB_COMPARE_DB", "")
    if not re.fullmatch(r"fab[0-9]+", copy):
        raise SystemExit("PARITY_COPY must name a parity copy: "
                         "eval \"$(rust/scripts/parity-copy.sh env <copy>)\"")
    try:
        with open(f"/tmp/parity-{copy}/port") as f:
            port = f.read().strip()
    except OSError:
        raise SystemExit(f"no port file for the parity copy {copy}")
    if not port.isdigit() or proxy != f"http://127.0.0.1:{port}":
        raise SystemExit(f"PHAB_COMPARE_PROXY {proxy!r} isn't {copy}'s proxy")
    if database != f"{copy}-db":
        raise SystemExit(f"PHAB_COMPARE_DB {database!r} isn't {copy}'s database")
    return proxy, database


PROXY, DB = copy_proxy_and_database(os.environ)
SESSIONS = {"admin": os.environ["PARITY_ADMIN_PHSID"],
            "alice": os.environ["PARITY_ALICE_PHSID"]}
STACK = "http://phabricator.test"
CSRF = re.compile(r'name="__csrf__" value="([^"]+)"')


def mysql(sql):
    return subprocess.run(["docker", "exec", "-i", DB, "mysql", "-uroot", "-ppassword", "-N"],
                          input=sql, capture_output=True, text=True, check=True).stdout.strip()


def user(name, column="phid"):
    return mysql(f"SELECT {column} FROM phabricator_user.user WHERE userName = '{name}'")


def post(viewer, path, fields):
    """A form post to PHP's page; PHP redirects after a write."""
    session = SESSIONS[viewer]
    page = subprocess.run(
        ["curl", "-q", "--noproxy", "", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "-b", f"phsid={session}",
         STACK + "/D1"], capture_output=True, text=True, check=True).stdout
    data = urllib.parse.urlencode(
        [("__form__", "1"), ("__csrf__", CSRF.search(page).group(1)), *fields])
    status = subprocess.run(
        ["curl", "-q", "--noproxy", "", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "-b", f"phsid={session}",
         "-o", "/dev/null", "-w", "%{http_code}", "--data", data, STACK + path],
        capture_output=True, text=True, check=True).stdout
    if status != "302":
        raise SystemExit(f"POST {path}: {status}")
    print(f"POST {path} as {viewer}: {status}")


def new_file(key, name, author):
    """Alice's file `name`, with the next free ID (and PHID, secret and
    mail keys of its own, `key`); returns its ID."""
    phid = f"PHID-FILE-feedtail3{key:0<11}"
    if mysql(f"SELECT COUNT(*) FROM phabricator_file.file WHERE phid = '{phid}'") != "0":
        raise SystemExit(f"the copy has {phid} already: seed a fresh copy")
    return int(mysql(
        "INSERT INTO phabricator_file.file (phid, name, mimeType, byteSize, storageEngine, "
        "storageFormat, storageHandle, dateCreated, dateModified, authorPHID, secretKey, "
        "contentHash, metadata, mailKey, viewPolicy, isExplicitUpload, ttl, isPartial, "
        f"builtinKey, isDeleted) VALUES ('{phid}', '{name}', "
        "'text/plain', 5, 'blob', 'raw', '1', 1700000000, 1700000000, "
        f"'{author}', 'feedtail3key{key:0<8}', NULL, '{{}}', 'feedtail3mail{key:0<7}', "
        "'users', 1, NULL, 0, NULL, 0); SELECT LAST_INSERT_ID()"))


def main():
    admin = user("admin")
    alice = user("alice")
    post("admin", f"/people/rename/{user('dave', 'id')}/", [("username", "dave2")])
    carol = user("carol", "id")
    post("admin", f"/people/empower/{carol}/", [])
    post("admin", f"/people/empower/{carol}/", [])

    logo = new_file("logo", "logo.png", alice)
    notes = new_file("notes", "notes.txt", alice)
    for file_id, name in ((logo, "logo.png"), (notes, "notes.txt")):
        post("alice", f"/file/edit/{file_id}/",
             [("editEngine", "true"), ("name", name), ("alt", ""), ("policy.view", "users"),
              ("subscriberPHIDs[]", admin)])
    # Each edit in a second of its own, as people make them.
    time.sleep(2)
    post("alice", f"/file/edit/{logo}/",
         [("editEngine", "true"), ("name", "logo-final.png"), ("alt", "The <b>logo</b>"),
          ("policy.view", "users"), ("subscriberPHIDs[]", admin)])
    time.sleep(2)
    post("alice", f"/file/edit/{notes}/",
         [("editEngine", "true"), ("name", "notes.txt"), ("alt", ""),
          ("policy.view", "no-one"), ("subscriberPHIDs[]", admin)])
    # PHP publishes the stories in its daemons' tasks.
    for _ in range(60):
        if mysql("SELECT COUNT(*) FROM phabricator_worker.worker_activetask") == "0":
            break
        time.sleep(2)
    print("seed-feed-tail-3: " + mysql(
        "SELECT GROUP_CONCAT(CONCAT(t, ' ', n) SEPARATOR ', ') FROM (SELECT "
        "SUBSTRING(storyData, LOCATE('PHID-', storyData) + 5, 4) t, COUNT(*) n FROM "
        "phabricator_feed.feed_storydata GROUP BY t) s"))


main()
