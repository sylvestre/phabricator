#!/usr/bin/env python3
"""Gives Harbormaster's objects of a copy of the development stack the
history `wip/harbormaster-tail` ported, through PHP (its web pages and
Conduit, its daemons), for the pages `page-compare.py --viewer-pages
harbormaster-tail` lists (`HARBORMASTER_TAIL_PAGES`): the development
data has no build or buildable with transactions, and plans and steps
with few.

    eval "$(rust/scripts/parity-copy.sh env fab70)"
    rust/scripts/seed-harbormaster-tail.py

What it does, as admin, in PHP:

- build plan 1: behaviors set through Conduit and the web, disabled and
  enabled again, its view and edit policies changed and changed back;
- a new build plan ("Tail Plan", visible to administrators), created
  through Conduit with its creation transactions;
- an "Abort Older Builds" step in plan 1 and a "Wait for Previous
  Commits to Build" step in the new plan, created through the web forms;
- step 2 deleted (the targets of builds 1 and 2 which ran it now name a
  step deleted since);
- the builds of B1 restarted from the buildable (a buildable transaction,
  then the build's), build 2 restarted through `harbormaster.sendmessage`,
  each command applied by PHP's build worker on the copy's daemon;
- then build 1 gets 110 more copies of its restart transaction (later
  dates), so its timeline is longer than a page.

Run it once, on a fresh copy, after the other comparisons (realdata
included): it changes plan 1, builds 1 and 2 and B1, which other lists
show. The copy's taskmaster runs the queued tasks; the script waits for
them. Build 2's run fails at once (its step's host doesn't resolve), so
PHP refuses to pause, resume or abort it: those transactions are copies of
its restart's row, with their types. The older pages of the timelines are
`parity/ajax/harbormaster-show-older.json` (`ajax-compare.py`, as admin).
"""

import json
import os
import re
import subprocess
import sys
import time
import urllib.parse

PROXY = os.environ["PHAB_COMPARE_PROXY"]
DB = os.environ["PHAB_COMPARE_DB"]
TOKEN = os.environ["PARITY_ADMIN_TOKEN"]
PHSID = os.environ["PARITY_ADMIN_PHSID"]
STACK = "http://phabricator.test"

PLAN = "PHID-HMCP-o4d7wsnufwwlxwvd7zjk"
BUILD_2 = "PHID-HMBD-ydql7c3zjaufyfcrodli"
CSRF = re.compile(r'name="__csrf__" value="([^"]+)"')


def mysql(sql, read=False):
    out = subprocess.run(
        ["docker", "exec", "-i", DB, "mysql", "-uroot", "-ppassword", "-N"],
        input=sql, capture_output=True, text=True, check=True).stdout
    return out.strip() if read else None


def curl(path, data=None):
    command = ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1",
               "-b", f"phsid={PHSID}", "-o", "/dev/null", "-w", "%{http_code}"]
    if data is not None:
        command += ["--data", urllib.parse.urlencode(data)]
    return subprocess.run(command + [STACK + path], capture_output=True, text=True,
                          check=True).stdout


def csrf():
    out = subprocess.run(
        ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "-b", f"phsid={PHSID}",
         STACK + "/harbormaster/plan/1/"], capture_output=True, text=True, check=True).stdout
    return CSRF.search(out).group(1)


def post(path, fields):
    """A form post to PHP's page as admin; PHP redirects after a write."""
    status = curl(path, {"__form__": "1", "__csrf__": csrf(), **fields})
    if status not in ("302", "200"):
        raise SystemExit(f"POST {path}: {status}")
    print(f"POST {path}: {status}")


def conduit(method, params):
    params = json.dumps({**params, "__conduit__": {"token": TOKEN}})
    body = urllib.parse.urlencode({"params": params, "output": "json", "__conduit__": "1"})
    out = subprocess.run(
        ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "--data", body,
         f"{STACK}/api/{method}"], capture_output=True, text=True, check=True).stdout
    answer = json.loads(out)
    if answer.get("error_code"):
        raise SystemExit(f"{method}: {answer}")
    print(f"{method}: ok")
    return answer["result"]


def drain():
    """Waits until the copy's daemon has run the Harbormaster tasks."""
    for _ in range(240):
        left = mysql("SELECT COUNT(*) FROM phabricator_worker.worker_activetask "
                     "WHERE taskClass LIKE 'Harbormaster%'", read=True)
        if left == "0":
            return
        time.sleep(1)
    raise SystemExit("the Harbormaster tasks didn't run: is the copy's daemon up?")


def plan_edit(transactions, identifier="1"):
    params = {"transactions": transactions}
    if identifier:
        params["objectIdentifier"] = identifier
    return conduit("harbormaster.buildplan.edit", params)


# Build plan 1.
plan_edit([{"type": "behavior.restartable", "value": "never"}])
plan_edit([{"type": "behavior.hold-drafts", "value": "building"},
           {"type": "behavior.runnable", "value": "view"}])
post("/harbormaster/plan/behavior/1/restartable/", {"option": "always"})
post("/harbormaster/plan/behavior/1/arc-land/", {"option": "complete"})
post("/harbormaster/plan/disable/1/", {})
post("/harbormaster/plan/disable/1/", {})
plan_edit([{"type": "edit", "value": "users"}])
plan_edit([{"type": "edit", "value": "admin"}])
plan_edit([{"type": "view", "value": "admin"}])
plan_edit([{"type": "view", "value": "users"}])

# A new plan, visible to administrators.
created = plan_edit([{"type": "name", "value": "Tail Plan"},
                     {"type": "view", "value": "admin"},
                     {"type": "edit", "value": "admin"}], identifier=None)
new_plan = created["object"]["id"]
print(f"plan {new_plan}")

# The steps of other implementations, through the creation forms.
post("/harbormaster/step/new/1/HarbormasterAbortOlderBuildsBuildStepImplementation/",
     {"name": "Abort older builds", "description": "Stops the **older** builds."})
post(f"/harbormaster/step/new/{new_plan}/HarbormasterWaitForPreviousBuildStepImplementation/",
     {"name": "Wait", "description": ""})

# Step 2 goes: the targets of builds 1 and 2 which ran it name it still.
post("/harbormaster/step/delete/2/", {"__dialog__": "1"})

# The builds of B1, restarted from the buildable.
post("/harbormaster/buildable/1/restart/", {"__dialog__": "1"})
drain()
# Build 2 restarted, through the build worker. Its run fails at once (the
# step's host doesn't resolve), so PHP refuses the other commands: they
# are copies of PHP's rows, with their type.
conduit("harbormaster.sendmessage", {"receiver": BUILD_2, "type": "restart"})
drain()
for number, command in enumerate(("pause", "resume", "abort")):
    mysql(f"""
INSERT INTO phabricator_harbormaster.harbormaster_buildtransaction
  (phid, authorPHID, objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion,
   transactionType, oldValue, newValue, contentSource, metadata, dateCreated, dateModified)
SELECT CONCAT('PHID-XACT-HMBD-seedcmd', LPAD({number}, 7, '0')), authorPHID, objectPHID,
    viewPolicy, editPolicy, NULL, 0, 'message/{command}', oldValue, '"{command}"',
    contentSource, REPLACE(metadata, '"core.groupID":"', '"core.groupID":"{number}'),
    dateCreated, dateModified
  FROM phabricator_harbormaster.harbormaster_buildtransaction
 WHERE objectPHID = '{BUILD_2}' AND transactionType = 'message/restart';
INSERT INTO phabricator_harbormaster.harbormaster_buildabletransaction
  (phid, authorPHID, objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion,
   transactionType, oldValue, newValue, contentSource, metadata, dateCreated, dateModified)
SELECT CONCAT('PHID-XACT-HMBB-seedcmd', LPAD({number}, 7, '0')), authorPHID, objectPHID,
    viewPolicy, editPolicy, NULL, 0, transactionType, oldValue, '"{command}"',
    contentSource, metadata, dateCreated, dateModified
  FROM phabricator_harbormaster.harbormaster_buildabletransaction
 WHERE newValue = '"restart"' ORDER BY id LIMIT 1;
""")

# Spread the dates of what was written, oldest first, two minutes apart,
# so that each edit is an event of its own.
for table in ("harbormaster_buildplantransaction", "harbormaster_buildsteptransaction",
              "harbormaster_buildtransaction", "harbormaster_buildabletransaction"):
    mysql(f"SET @n := 0; UPDATE phabricator_harbormaster.{table} "
          "SET dateCreated = 1795400000 + (@n := @n + 1) * 600, dateModified = dateCreated "
          "WHERE dateCreated > 1795400000 ORDER BY id;")

# Build 1's long timeline: copies of its restart transaction.
mysql("""
INSERT INTO phabricator_harbormaster.harbormaster_buildtransaction
  (phid, authorPHID, objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion,
   transactionType, oldValue, newValue, contentSource, metadata, dateCreated, dateModified)
SELECT CONCAT('PHID-XACT-HMBD-seedtail', LPAD(n, 6, '0')), t.authorPHID, t.objectPHID,
    t.viewPolicy, t.editPolicy, NULL, 0, t.transactionType, t.oldValue, t.newValue,
    t.contentSource, t.metadata, 1796000000 + n * 1000, 1796000000 + n * 1000
  FROM phabricator_harbormaster.harbormaster_buildtransaction t
  JOIN phabricator_harbormaster.harbormaster_build b ON b.phid = t.objectPHID AND b.id = 1
  JOIN (SELECT x.i * 10 + y.i + 1 AS n
          FROM (SELECT 0 i UNION SELECT 1 UNION SELECT 2 UNION SELECT 3 UNION SELECT 4
                UNION SELECT 5 UNION SELECT 6 UNION SELECT 7 UNION SELECT 8 UNION SELECT 9
                UNION SELECT 10) x,
               (SELECT 0 i UNION SELECT 1 UNION SELECT 2 UNION SELECT 3 UNION SELECT 4
                UNION SELECT 5 UNION SELECT 6 UNION SELECT 7 UNION SELECT 8 UNION SELECT 9) y
       ) numbers
 WHERE t.transactionType = 'message/restart';
""")
for table in ("buildplan", "buildstep", "build", "buildable"):
    count = mysql(f"SELECT COUNT(*) FROM phabricator_harbormaster.harbormaster_{table}transaction",
                  read=True)
    print(f"{table} transactions: {count}")
print("plan", new_plan, file=sys.stderr)
