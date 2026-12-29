#!/usr/bin/env python3
"""Gives a copy of the development stack two build plans and their manual
builds on D9152, through PHP (its Conduit, pages and daemons), for the
pages `page-compare.py --viewer-pages harbormaster-tail-5[-anonymous]`
lists (`HARBORMASTER_TAIL_5_PAGES`): the standalone log fragments
(`/harbormaster/log/render/<id>/`) of a build whose plan alice can't see
and of one everyone sees.

    eval "$(rust/scripts/parity-copy.sh env fab70)"
    rust/scripts/seed-public-install.sh fab70   # for visitors
    rust/scripts/seed-harbormaster-tail-4.py
    rust/scripts/seed-harbormaster-tail-5.py

What it does, in PHP, as admin:

- "Admin Build", visible to administrators only, with a "Make HTTP
  Request" step to `ci.example.test` (which doesn't resolve: the step
  fails and logs it), run manually on D9152;
- "Open Build", visible to everyone on a public install ("public"), to
  all users otherwise, with the same step, run manually on D9152.

Run it after `seed-harbormaster-tail-4.py` on a fresh copy (the page
list names the IDs it gives in that order); the copy's taskmaster runs
the queued tasks and the script waits for them. It prints the logs.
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


def public_install():
    rows = mysql("SELECT value FROM phabricator_config.config_entry "
                 "WHERE configKey = 'policy.allow-public' AND isDeleted = 0")
    return bool(rows) and rows[0][0] == "true"


def new_plan(name, view):
    created = conduit("admin", "harbormaster.buildplan.edit", {"transactions": [
        {"type": "name", "value": name}, {"type": "view", "value": view},
        {"type": "edit", "value": "admin"}]})
    plan = created["object"]["id"]
    post("admin", f"/harbormaster/step/new/{plan}/HarbormasterHTTPRequestBuildStepImplementation/",
         {"name": "Notify CI", "description": "",
          "std:harbormaster:core:uri": f"https://ci.example.test/{plan}"})
    post("admin", f"/harbormaster/plan/run/{plan}/", {"buildablePHID": "D9152"})
    drain()
    print(f"plan {plan} {name} ({view})")


new_plan("Admin Build", "admin")
new_plan("Open Build", "public" if public_install() else "users")

for row in mysql("SELECT l.id, b.id, p.name, l.byteLength FROM "
                 "phabricator_harbormaster.harbormaster_buildlog l JOIN "
                 "phabricator_harbormaster.harbormaster_buildtarget t "
                 "ON t.phid = l.buildTargetPHID JOIN "
                 "phabricator_harbormaster.harbormaster_build b ON b.phid = t.buildPHID JOIN "
                 "phabricator_harbormaster.harbormaster_buildplan p "
                 "ON p.phid = b.buildPlanPHID ORDER BY l.id"):
    print("log", *row)
