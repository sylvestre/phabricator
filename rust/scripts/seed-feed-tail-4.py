#!/usr/bin/env python3
"""Gives a copy of the development stack the feed stories `wip/feed-tail-4`
ported, through PHP (its Conduit methods and one web form), for the pages
`page-compare.py --viewer-pages feed-tail-4` lists (`FEED_TAIL_4_PAGES`):
the dump's feed has no story about them.

    eval "$(rust/scripts/parity-copy.sh env fab66)"
    rust/scripts/seed-feed-tail-4.py

What it does, in PHP:

- commits of R2 (Git): alice comments on the first; admin accepts the
  second and adds alice as its auditor, raises a concern with a comment on
  the third, subscribes alice to it and tags it with bmo-core-security;
- bmo-core-security (project 1): admin sets its icon and color, adds bob
  as a member and removes him; alice watches it (the watch form);
- revisions: admin moves D2 to R2, gives D3 (bob's) to alice, asks for
  an AI change on D52 (alice approves it), makes D50 D52's parent, fills
  D52's uplift request and names alice as its auditor (the custom field).

Run it once, on a fresh copy, after the other comparisons (realdata's
included, after `seed-herald-tail.py` and `seed-feed-tail-3.py` if they
ran): it adds stories every feed shows and changes D2's repository, D3's
author and project 1's icon and color. Without it, the `feed-tail-4` pages
show the dump's stories, still the same on both sides.
"""

import json
import os
import re
import subprocess
import time
import urllib.parse

PROXY = os.environ["PHAB_COMPARE_PROXY"]
DB = os.environ["PHAB_COMPARE_DB"]
TOKENS = {"admin": os.environ["PARITY_ADMIN_TOKEN"],
          "alice": os.environ["PARITY_ALICE_TOKEN"]}
SESSIONS = {"alice": os.environ["PARITY_ALICE_PHSID"]}
STACK = "http://phabricator.test"
CSRF = re.compile(r'name="__csrf__" value="([^"]+)"')
PROJECT = "PHID-PROJ-cvurjiwfvh756mv2vhvi"


def mysql(sql):
    return subprocess.run(["docker", "exec", "-i", DB, "mysql", "-uroot", "-ppassword", "-N"],
                          input=sql, capture_output=True, text=True, check=True).stdout.strip()


def user(name):
    return mysql(f"SELECT phid FROM phabricator_user.user WHERE userName = '{name}'")


def revision(revision_id):
    return mysql(
        f"SELECT phid FROM phabricator_differential.differential_revision WHERE id = {revision_id}")


def conduit(viewer, method, identifier, *transactions):
    """One edit through PHP's Conduit, in a second of its own (as people
    make them: stories of the same second sort by their random part)."""
    params = {"objectIdentifier": identifier,
              "transactions": [{"type": kind, "value": value} for kind, value in transactions],
              "__conduit__": {"token": TOKENS[viewer]}}
    answer = json.loads(subprocess.run(
        ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1",
         "--data-urlencode", "params=" + json.dumps(params), "--data", "output=json",
         "--data", "__conduit__=1", f"{STACK}/api/{method}"],
        capture_output=True, text=True, check=True).stdout)
    if answer["error_code"]:
        raise SystemExit(f"{method} {identifier}: {answer['error_info']}")
    print(f"{method} {identifier} as {viewer}: "
          f"{[kind for kind, _ in transactions]}, {len(answer['result']['transactions'])} written")
    time.sleep(1.1)


def watch(viewer, project_id):
    """The project's watch dialog, submitted."""
    session = SESSIONS[viewer]
    page = subprocess.run(
        ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "-b", f"phsid={session}",
         STACK + "/D1"], capture_output=True, text=True, check=True).stdout
    data = urllib.parse.urlencode(
        [("__form__", "1"), ("__dialog__", "1"), ("__csrf__", CSRF.search(page).group(1))])
    status = subprocess.run(
        ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "-b", f"phsid={session}",
         "-o", "/dev/null", "-w", "%{http_code}", "--data", data,
         f"{STACK}/project/watch/{project_id}/"],
        capture_output=True, text=True, check=True).stdout
    if status != "302":
        raise SystemExit(f"watch {project_id}: {status}")
    print(f"POST /project/watch/{project_id}/ as {viewer}: {status}")
    time.sleep(1.1)


def main():
    alice = user("alice")
    bob = user("bob")
    commit = "PHID-CMIT-paritygit000000{}".format

    conduit("alice", "diffusion.commit.edit", commit(1), ("comment", "Looks fine to me."))
    conduit("admin", "diffusion.commit.edit", commit(2), ("accept", True))
    conduit("admin", "diffusion.commit.edit", commit(2), ("auditors.add", [alice]))
    conduit("admin", "diffusion.commit.edit", commit(3),
            ("concern", True), ("comment", "This breaks the build."))
    conduit("admin", "diffusion.commit.edit", commit(3), ("subscribers.add", [alice]))
    conduit("admin", "diffusion.commit.edit", commit(3), ("projects.add", [PROJECT]))

    conduit("admin", "project.edit", 1, ("icon", "tag"))
    conduit("admin", "project.edit", 1, ("color", "green"))
    conduit("admin", "project.edit", 1, ("members.add", [bob]))
    conduit("admin", "project.edit", 1, ("members.remove", [bob]))
    watch("alice", 1)

    conduit("admin", "differential.revision.edit", "D2",
            ("repositoryPHID", "PHID-REPO-paritygit000000"))
    conduit("admin", "differential.revision.edit", "D3", ("author", alice))
    conduit("admin", "differential.revision.edit", "D52",
            ("ai-change.request",
             {"kind": "requested-edit", "changeDiffID": "952", "baseDiffID": "940"}))
    conduit("alice", "differential.revision.edit", "D52", ("ai-change.approve", 952))
    conduit("admin", "differential.revision.edit", "D52", ("parents.add", [revision(50)]))
    conduit("admin", "differential.revision.edit", "D52",
            ("uplift.request", json.dumps({"User impact if declined": "Crashes on empty names",
                                           "Code covered by automated testing": True,
                                           "Risk": "low/none"})))
    conduit("admin", "differential.revision.edit", "D52", ("phabricator:auditors", [alice]))

    # PHP publishes the stories in its daemons' tasks.
    for _ in range(60):
        if mysql("SELECT COUNT(*) FROM phabricator_worker.worker_activetask") == "0":
            break
        time.sleep(2)
    print("seed-feed-tail-4: " + mysql(
        "SELECT GROUP_CONCAT(CONCAT(t, ' ', n) SEPARATOR ', ') FROM (SELECT "
        "SUBSTRING(storyData, LOCATE('PHID-', storyData) + 5, 4) t, COUNT(*) n FROM "
        "phabricator_feed.feed_storydata GROUP BY t) s"))


main()
