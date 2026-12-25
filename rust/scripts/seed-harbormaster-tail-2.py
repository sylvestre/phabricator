#!/usr/bin/env python3
"""Gives a copy of the development stack the CI results `wip/harbormaster-tail-2`
ported, through PHP (its Conduit and daemons), for the pages `page-compare.py
--viewer-pages harbormaster-tail-2` lists (`HARBORMASTER_TAIL_2_PAGES`).

    eval "$(rust/scripts/parity-copy.sh env fab70)"
    rust/scripts/seed-harbormaster-tail-2.py

What it does, in PHP, as libmozdata and the code review bot do:

- as alice, `harbormaster.queryautotargets` of the Arcanist lint and unit
  targets of D1's diff (in a Git repository): the autoplan, its steps, the
  diff's buildable (B3) and build (3); then lint results (`fail`, three
  issues, with and without lines and descriptions) and coverage
  (`pass`, a unit result with coverage) sent to them;
- as admin, the lint target of D9104's diff (B4, build 4), with `work`
  and two issues, then `pass`;
- as admin (the bot), the code review bot's `work` to the current targets
  of builds 1 and 2 with lint and unit results (remarkup details), and a
  URI artifact each (one key per target: a build's
  targets share its artifact keys).

Run it on a fresh copy, after `seed-harbormaster-tail.py` (whose own pages
it changes: the build and buildable pages of B1 and B2 gain results). The
copy's taskmaster runs the queued tasks; the script waits for them.
"""

import json
import os
import subprocess
import time
import urllib.parse

PROXY = os.environ["PHAB_COMPARE_PROXY"]
DB = os.environ["PHAB_COMPARE_DB"]
TOKENS = {"admin": os.environ["PARITY_ADMIN_TOKEN"], "alice": os.environ["PARITY_ALICE_TOKEN"]}
STACK = "http://phabricator.test"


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


def drain():
    """Waits until the copy's daemon has run the Harbormaster tasks."""
    for _ in range(240):
        left = mysql("SELECT COUNT(*) FROM phabricator_worker.worker_activetask "
                     "WHERE taskClass LIKE 'Harbormaster%'")
        if left == [["0"]]:
            return
        time.sleep(1)
    raise SystemExit("the Harbormaster tasks didn't run: is the copy's daemon up?")


def lint(index, line=True, description=True):
    issue = {"name": f"Issue {index}", "code": f"clang-tidy.check-{index}",
             "severity": ("error", "warning", "advice")[index % 3],
             "path": f"dom/base/File{index}.cpp"}
    if line:
        issue.update(line=10 * index + 1, char=index + 2)
    if description:
        issue["description"] = f"Check **{index}** failed: `x < y && z`, see <https://x.test/{index}>."
    return issue


def unit(index):
    return {"name": f"Build error {index}", "result": ("fail", "broken")[index % 2],
            "namespace": "code-review", "engine": "clang", "duration": index + 0.5,
            "path": f"dom/base/File{index}.cpp",
            "details": f"Error **{index}**:\n```\nerror: expected ';' <here>\n```",
            "format": "remarkup"}


targets = conduit("alice", "harbormaster.queryautotargets", {
    "objectPHID": "PHID-DIFF-f5lg6rbaoabsxfxwgbp3",
    "targetKeys": ["arcanist.lint", "arcanist.unit"]})["targetMap"]
conduit("alice", "harbormaster.sendmessage", {
    "receiver": targets["arcanist.lint"], "type": "fail", "unit": [],
    "lint": [lint(1), lint(2, line=False), lint(3, description=False)]})
conduit("alice", "harbormaster.sendmessage", {
    "receiver": targets["arcanist.unit"], "type": "pass", "lint": [],
    "unit": [{"name": "Aggregate coverage information", "result": "pass",
              "coverage": {"dom/base/File1.cpp": "NNCCUUC", "dom/base/File2.h": "CCN"}}]})
drain()

targets = conduit("admin", "harbormaster.queryautotargets", {
    "objectPHID": "PHID-DIFF-paritymozphab06", "targetKeys": ["arcanist.lint"]})["targetMap"]
conduit("admin", "harbormaster.sendmessage", {
    "receiver": targets["arcanist.lint"], "type": "work", "unit": [],
    "lint": [lint(4), lint(5)]})
conduit("admin", "harbormaster.sendmessage", {
    "receiver": targets["arcanist.lint"], "type": "pass", "unit": [], "lint": []})
drain()

for index, (target,) in enumerate(mysql(
        "SELECT t.phid FROM phabricator_harbormaster.harbormaster_buildtarget t "
        "JOIN phabricator_harbormaster.harbormaster_build b ON b.phid = t.buildPHID "
        "AND b.buildGeneration = t.buildGeneration WHERE b.id IN (1, 2) ORDER BY t.id")):
    conduit("admin", "harbormaster.sendmessage", {
        "receiver": target, "type": "work", "lint": [lint(6), lint(7, line=False)],
        "unit": [unit(1), unit(2)]})
    conduit("admin", "harbormaster.createartifact", {
        "buildTargetPHID": target, "artifactType": "uri", "artifactKey": f"code-review-{index}",
        "artifactData": {"uri": "https://code-review.test/#/diff/1?a=1&b=2",
                         "name": "Code Review <report>", "ui.external": True}})
drain()

for row in mysql("SELECT id, buildablePHID FROM phabricator_harbormaster.harbormaster_buildable "
                 "ORDER BY id"):
    print("buildable", *row)
for row in mysql("SELECT id, buildStatus, buildGeneration FROM "
                 "phabricator_harbormaster.harbormaster_build ORDER BY id"):
    print("build", *row)
print("unit messages", mysql("SELECT MIN(id), MAX(id) FROM "
                             "phabricator_harbormaster.harbormaster_buildunitmessage"))
