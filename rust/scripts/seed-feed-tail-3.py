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
- two files of alice's (F9401 and F9402, made in the database: the dump
  has no file of hers), which alice edits from the file form: she
  subscribes admin to both, renames F9401 and gives it an alternate text,
  then hides F9402 from everyone but herself (admin's notification about
  it becomes one PHP discards).

Run it once, on a fresh copy, after the other comparisons: it renames dave
and adds stories every feed shows.
"""

import os
import re
import subprocess
import time
import urllib.parse

PROXY = os.environ["PHAB_COMPARE_PROXY"]
DB = os.environ["PHAB_COMPARE_DB"]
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
        ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "-b", f"phsid={session}",
         STACK + "/D1"], capture_output=True, text=True, check=True).stdout
    data = urllib.parse.urlencode(
        [("__form__", "1"), ("__csrf__", CSRF.search(page).group(1)), *fields])
    status = subprocess.run(
        ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "-b", f"phsid={session}",
         "-o", "/dev/null", "-w", "%{http_code}", "--data", data, STACK + path],
        capture_output=True, text=True, check=True).stdout
    if status != "302":
        raise SystemExit(f"POST {path}: {status}")
    print(f"POST {path} as {viewer}: {status}")


def new_file(file_id, name, author):
    mysql(
        "INSERT INTO phabricator_file.file (id, phid, name, mimeType, byteSize, storageEngine, "
        "storageFormat, storageHandle, dateCreated, dateModified, authorPHID, secretKey, "
        "contentHash, metadata, mailKey, viewPolicy, isExplicitUpload, ttl, isPartial, "
        f"builtinKey, isDeleted) VALUES ({file_id}, 'PHID-FILE-feedtail3{file_id}', '{name}', "
        "'text/plain', 5, 'blob', 'raw', '1', 1700000000, 1700000000, "
        f"'{author}', 'feedtail3key{file_id}0000', NULL, '{{}}', 'feedtail3mail{file_id}000', "
        "'users', 1, NULL, 0, NULL, 0)")


def main():
    admin = user("admin")
    alice = user("alice")
    post("admin", f"/people/rename/{user('dave', 'id')}/", [("username", "dave2")])
    carol = user("carol", "id")
    post("admin", f"/people/empower/{carol}/", [])
    post("admin", f"/people/empower/{carol}/", [])

    new_file(9401, "logo.png", alice)
    new_file(9402, "notes.txt", alice)
    for file_id, name in ((9401, "logo.png"), (9402, "notes.txt")):
        post("alice", f"/file/edit/{file_id}/",
             [("editEngine", "true"), ("name", name), ("alt", ""), ("policy.view", "users"),
              ("subscriberPHIDs[]", admin)])
    # Each edit in a second of its own, as people make them.
    time.sleep(2)
    post("alice", "/file/edit/9401/",
         [("editEngine", "true"), ("name", "logo-final.png"), ("alt", "The <b>logo</b>"),
          ("policy.view", "users"), ("subscriberPHIDs[]", admin)])
    time.sleep(2)
    post("alice", "/file/edit/9402/",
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
