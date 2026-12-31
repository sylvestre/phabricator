#!/usr/bin/env python3
"""Gives a copy of the development stack a build plan whose HTTP step
waits for a message, through PHP's forms, and a log still being written,
for the pages `page-compare.py --viewer-pages harbormaster-tail-6[-anonymous]`
lists (`harbormaster_tail_6_pages()`): the step's "When Complete" setting
under its "Next Steps" header and its timeline, the download dialog of a
log without its file, the step list and the "Run Plan Manually" dialog.

    eval "$(rust/scripts/parity-copy.sh env fab70)"
    rust/scripts/seed-public-install.sh fab70   # for visitors
    rust/scripts/seed-harbormaster-tail-6.py

What it does, in PHP, as admin:

- "Waiting Build" (visible to everyone on a public install, to all users
  otherwise; administrators edit it), with a "Make HTTP Request" step
  (`GET`, "Wait For Message"), then the step's form saved with "Continue
  Build Normally" and its method changed to `PUT` (the titles of both
  settings), then once more unchanged;
- a log still being written (no file, `live`) on the first build target
  of the dump's build 1, which PHP's "Download Log" offers as a dialog.

It writes no build and starts no task, so it may run at any point of the
tag script's order after `seed-public-install.sh` (on a public copy); the
page list reads the IDs it gives from the copy. It prints them.
"""

import json
import os
import re
import subprocess
import urllib.parse

PROXY = os.environ["PHAB_COMPARE_PROXY"]
DB = os.environ["PHAB_COMPARE_DB"]
TOKENS = {"admin": os.environ["PARITY_ADMIN_TOKEN"]}
SESSIONS = {"admin": os.environ["PARITY_ADMIN_PHSID"]}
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
    if status != "302":
        raise SystemExit(f"POST {path}: {status}")
    print(f"{user} POST {path}: {status}")


def public_install():
    rows = mysql("SELECT value FROM phabricator_config.config_entry "
                 "WHERE configKey = 'policy.allow-public' AND isDeleted = 0")
    return bool(rows) and rows[0][0] == "true"


created = conduit("admin", "harbormaster.buildplan.edit", {"transactions": [
    {"type": "name", "value": "Waiting Build"},
    {"type": "view", "value": "public" if public_install() else "users"},
    {"type": "edit", "value": "admin"}]})
plan = created["object"]["id"]
step_fields = {"name": "Ask CI", "description": "",
               "std:harbormaster:core:uri": "https://ci.example.test/wait",
               "std:harbormaster:core:method": "GET",
               "std:harbormaster:core:builtin.wait-for-message": "wait"}
post("admin", f"/harbormaster/step/new/{plan}/HarbormasterHTTPRequestBuildStepImplementation/",
     step_fields)
[[step]] = mysql("SELECT s.id FROM phabricator_harbormaster.harbormaster_buildstep s "
                 "JOIN phabricator_harbormaster.harbormaster_buildplan p "
                 f"ON p.phid = s.buildPlanPHID WHERE p.id = {int(plan)}")
step_fields.update({"std:harbormaster:core:builtin.wait-for-message": "continue",
                    "std:harbormaster:core:method": "PUT"})
post("admin", f"/harbormaster/step/edit/{step}/", step_fields)
post("admin", f"/harbormaster/step/edit/{step}/", step_fields)

mysql("INSERT INTO phabricator_harbormaster.harbormaster_buildlog (phid, logSource, logType, "
      "duration, live, dateCreated, dateModified, buildTargetPHID, filePHID, byteLength, "
      "chunkFormat, lineMap) SELECT 'PHID-HMCL-tail6livelog000', 'remote', 'stdout', NULL, 1, "
      "UNIX_TIMESTAMP(), UNIX_TIMESTAMP(), t.phid, NULL, 0, 'text', '[]' FROM "
      "phabricator_harbormaster.harbormaster_buildtarget t JOIN "
      "phabricator_harbormaster.harbormaster_build b ON b.phid = t.buildPHID "
      "WHERE b.id = 1 ORDER BY t.id LIMIT 1")
[[log]] = mysql("SELECT id FROM phabricator_harbormaster.harbormaster_buildlog "
                "WHERE phid = 'PHID-HMCL-tail6livelog000'")
print(f"plan {plan} step {step} log {log}")
