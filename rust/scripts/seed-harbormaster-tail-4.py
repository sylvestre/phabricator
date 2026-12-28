#!/usr/bin/env python3
"""Gives a copy of the development stack builds of public revisions, through
PHP (its Conduit, pages and daemons), for the pages `page-compare.py
--viewer-pages harbormaster-tail-4[-anonymous]` lists
(`HARBORMASTER_TAIL_4_PAGES`), which logged-out visitors of a public install
see since `wip/harbormaster-tail-4`.

    eval "$(rust/scripts/parity-copy.sh env fab66)"
    rust/scripts/seed-public-install.sh fab66   # for visitors
    rust/scripts/seed-harbormaster-tail-4.py

What it does, in PHP, as admin (the CI bot and an administrator):

- `harbormaster.queryautotargets` of the Arcanist lint and unit targets of
  D9150's active diff (public, imported from Mozilla): the autoplan (visible
  to everyone), the diff's buildable and build; lint results (`fail`, three
  issues) and unit results (`pass`: a passing test, a failing one with
  remarkup details, coverage), and a URI artifact;
- the lint target of D9151's active diff, with `work` and two issues: the
  build stays in progress;
- "Run Plan Manually" of plan 1 ("Try Build", visible to users only) on
  D9152: a manual buildable whose build visitors can't see the plan of; its
  HTTP steps fail on `ci.example.test` and log it;
- the manual buildable's build restarted from its page, as admin (autobuilds
  can't be restarted): the buildable and build timelines;
- `harbormaster.queryautotargets` of the lint target of D9140 to D9149's
  active diffs: twelve autobuilds, more than the autoplan's page lists.

Run it on a fresh copy; the copy's taskmaster runs the queued tasks and the
script waits for them. It prints the IDs the page list names.
"""

import json
import os
import re
import subprocess
import time
import urllib.parse

PROXY = os.environ["PHAB_COMPARE_PROXY"]
DB = os.environ["PHAB_COMPARE_DB"]
TOKENS = {"admin": os.environ["PARITY_ADMIN_TOKEN"], "alice": os.environ["PARITY_ALICE_TOKEN"]}
SESSIONS = {"admin": os.environ["PARITY_ADMIN_PHSID"], "alice": os.environ["PARITY_ALICE_PHSID"]}
STACK = "http://phabricator.test"
CSRF = re.compile(r'name="__csrf__" value="([^"]+)"')


def mysql(sql):
    out = subprocess.run(
        ["docker", "exec", "-i", DB, "mysql", "-uroot", "-ppassword", "-N"],
        input=sql, capture_output=True, text=True, check=True).stdout
    return [line.split("\t") for line in out.strip().splitlines() if line]


def conduit(user, method, params):
    params = json.dumps({**params, "__conduit__": {"token": TOKENS[user]}})
    body = urllib.parse.urlencode({"params": params, "output": "json", "__conduit__": "1"})
    out = subprocess.run(
        ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "--data", body,
         f"{STACK}/api/{method}"], capture_output=True, text=True, check=True).stdout
    answer = json.loads(out)
    if answer.get("error_code"):
        raise SystemExit(f"{method}: {answer}")
    print(f"{user} {method}: ok")
    return answer["result"]


def post(user, path, fields):
    """A form post to PHP's page; PHP redirects after a write."""
    page = subprocess.run(
        ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "-b",
         f"phsid={SESSIONS[user]}", STACK + path], capture_output=True, text=True,
        check=True).stdout
    data = urllib.parse.urlencode({"__form__": "1", "__csrf__": CSRF.search(page).group(1),
                                   **fields})
    status = subprocess.run(
        ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "-b",
         f"phsid={SESSIONS[user]}", "-o", "/dev/null", "-w", "%{http_code}", "--data", data,
         STACK + path], capture_output=True, text=True, check=True).stdout
    if status not in ("302", "200"):
        raise SystemExit(f"POST {path}: {status}")
    print(f"{user} POST {path}: {status}")


def drain():
    """Waits until the copy's daemon has run the Harbormaster tasks."""
    for _ in range(240):
        left = mysql("SELECT COUNT(*) FROM phabricator_worker.worker_activetask "
                     "WHERE taskClass LIKE 'Harbormaster%'")
        if left == [["0"]]:
            return
        time.sleep(1)
    raise SystemExit("the Harbormaster tasks didn't run: is the copy's daemon up?")


def active_diff(revision):
    return mysql("SELECT activeDiffPHID FROM phabricator_differential.differential_revision "
                 f"WHERE id = {revision}")[0][0]


def lint(index):
    return {"name": f"Issue {index}", "code": f"eslint.rule-{index}",
            "severity": ("error", "warning", "advice")[index % 3],
            "path": f"browser/base/content/file{index}.js", "line": 3 * index + 1,
            "char": index, "description": f"Rule **{index}**: `a == b`."}


targets = conduit("admin", "harbormaster.queryautotargets", {
    "objectPHID": active_diff(9150),
    "targetKeys": ["arcanist.lint", "arcanist.unit"]})["targetMap"]
conduit("admin", "harbormaster.sendmessage", {
    "receiver": targets["arcanist.lint"], "type": "fail", "unit": [],
    "lint": [lint(1), lint(2), lint(3)]})
conduit("admin", "harbormaster.sendmessage", {
    "receiver": targets["arcanist.unit"], "type": "pass", "lint": [],
    "unit": [{"name": "test_tabs.js", "result": "pass", "namespace": "mochitest",
              "duration": 1.25},
             {"name": "test_menus.js", "result": "fail", "namespace": "mochitest",
              "duration": 3.5, "details": "Assertion **failed**:\n```\nexpected 1, got 2\n```",
              "format": "remarkup"},
             {"name": "Aggregate coverage information", "result": "pass",
              "coverage": {"browser/base/content/file1.js": "NCCUUN"}}]})
conduit("admin", "harbormaster.createartifact", {
    "buildTargetPHID": targets["arcanist.lint"], "artifactType": "uri",
    "artifactKey": "treeherder", "artifactData": {
        "uri": "https://treeherder.test/jobs?revision=abc&x=1", "name": "Treeherder Jobs",
        "ui.external": True}})
drain()

targets = conduit("admin", "harbormaster.queryautotargets", {
    "objectPHID": active_diff(9151), "targetKeys": ["arcanist.lint"]})["targetMap"]
conduit("admin", "harbormaster.sendmessage", {
    "receiver": targets["arcanist.lint"], "type": "work", "unit": [],
    "lint": [lint(4), lint(5)]})
drain()

post("admin", "/harbormaster/plan/run/1/", {"buildablePHID": "D9152"})
drain()

buildable = mysql("SELECT id FROM phabricator_harbormaster.harbormaster_buildable "
                  "WHERE isManualBuildable = 1 ORDER BY id DESC LIMIT 1")[0][0]
post("admin", f"/harbormaster/buildable/{buildable}/restart/", {"__dialog__": "1"})
drain()

# Ten more autobuilds (D9140 to D9149, public), last so that the IDs above
# don't move: the autoplan's page lists ten and its "View All Results".
for revision in range(9140, 9150):
    conduit("admin", "harbormaster.queryautotargets", {
        "objectPHID": active_diff(revision), "targetKeys": ["arcanist.lint"]})
drain()

for row in mysql("SELECT id, buildablePHID, isManualBuildable, buildableStatus FROM "
                 "phabricator_harbormaster.harbormaster_buildable ORDER BY id"):
    print("buildable", *row)
for row in mysql("SELECT b.id, b.buildStatus, b.buildGeneration, p.name FROM "
                 "phabricator_harbormaster.harbormaster_build b JOIN "
                 "phabricator_harbormaster.harbormaster_buildplan p ON p.phid = b.buildPlanPHID "
                 "ORDER BY b.id"):
    print("build", *row)
print("unit messages", mysql("SELECT id, name FROM "
                             "phabricator_harbormaster.harbormaster_buildunitmessage "
                             "ORDER BY id"))
print("logs", mysql("SELECT id, buildTargetPHID FROM "
                    "phabricator_harbormaster.harbormaster_buildlog ORDER BY id"))
