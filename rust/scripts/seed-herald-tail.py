#!/usr/bin/env python3
"""Adds Herald rules with the actions and fields `wip/herald-tail` ported
(Review Helper's AI review, webhooks, build plans, flags, the tags and the
comments of the applied transactions) to a copy of the development stack,
and edits D50 through PHP so that they leave transcripts, for the Herald
pages `page-compare.py` lists in `REALDATA_PAGES` (`HERALD_TAIL_PAGES`):
the development data has no such rule.

    eval "$(rust/scripts/parity-copy.sh env fab70)"
    rust/scripts/seed-herald-tail.py

Run it once the other lists are compared (it edits D50, which they show),
before `--viewer-pages realdata`. Rules H201 to H208 are global but for
alice's H204 and H205, and webhook 90 ("Tail Hook"); the transcripts of the six edits get the IDs 9001
to 9006 (the Herald editor's transactions follow). D50's title is set back
at the end, and its tags are as before.
"""

import json
import os
import subprocess
import urllib.parse

PROXY = os.environ["PHAB_COMPARE_PROXY"]
DB = os.environ["PHAB_COMPARE_DB"]
TOKEN = os.environ["PARITY_ADMIN_TOKEN"]
STACK = "http://phabricator.test"

ADMIN = "PHID-USER-p2ejxxxls4jnndhjs4qb"
ALICE = "PHID-USER-smtgbo5evsea6efnaz7m"
PLAN = "PHID-HMCP-o4d7wsnufwwlxwvd7zjk"
HOOK = "PHID-HWBH-tailhook00000001"
FRONTEND = "PHID-PROJ-sv7lxylfx3dmjxbkjkt4"


def mysql(sql, read=False):
    out = subprocess.run(
        ["docker", "exec", "-i", DB, "mysql", "-uroot", "-ppassword", "-N"],
        input=sql, capture_output=True, text=True, check=True).stdout
    return out.strip() if read else None


def quote(value):
    return "'" + json.dumps(value).replace("\\", "\\\\").replace("'", "''") + "'"


def rule(rule_id, name, conditions, actions, author=ADMIN, kind="global"):
    phid = "PHID-HRUL-tail%016d" % rule_id
    sql = [
        "INSERT IGNORE INTO phabricator_herald.herald_rule (id, name, authorPHID, contentType, "
        "mustMatchAll, configVersion, dateCreated, dateModified, repetitionPolicy, ruleType, "
        f"phid, isDisabled, triggerObjectPHID) VALUES ({rule_id}, '{name}', '{author}', "
        f"'differential', 1, 38, 1794600000, 1794600000, 'every', '{kind}', '{phid}', 0, "
        "NULL);"
    ]
    for index, (field, condition, value) in enumerate(conditions):
        sql.append(
            "INSERT IGNORE INTO phabricator_herald.herald_condition (id, ruleID, fieldName, "
            f"fieldCondition, value) VALUES ({rule_id * 10 + index}, {rule_id}, '{field}', "
            f"'{condition}', {quote(value)});")
    for index, (action, target) in enumerate(actions):
        sql.append(
            "INSERT IGNORE INTO phabricator_herald.herald_action (id, ruleID, action, target) VALUES "
            f"({rule_id * 10 + index}, {rule_id}, '{action}', {quote(target)});")
    mysql("\n".join(sql))


def edit(transactions):
    """Edits D50 through PHP's Conduit as admin."""
    params = json.dumps({"objectIdentifier": "D50", "transactions": transactions,
                         "__conduit__": {"token": TOKEN}})
    body = urllib.parse.urlencode({"params": params, "output": "json", "__conduit__": "1"})
    out = subprocess.run(
        ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "--data", body,
         f"{STACK}/api/differential.revision.edit"],
        capture_output=True, text=True, check=True).stdout
    answer = json.loads(out)
    if answer.get("error_code"):
        raise SystemExit(f"differential.revision.edit: {answer}")


def renumber(new_id):
    """Gives the newest transcript the ID `new_id`, in the metadata of the
    Herald editor's transactions too."""
    # MySQL 5.7 doesn't move the counter past the IDs given: the newest
    # transcript is the newest below them.
    old_id = mysql("SELECT MAX(id) FROM phabricator_herald.herald_transcript WHERE id < 9001;",
                   read=True)
    mysql(
        f"UPDATE phabricator_herald.herald_transcript SET id = {new_id} WHERE id = {old_id};\n"
        "UPDATE phabricator_differential.differential_transaction SET metadata = "
        f"REPLACE(metadata, '\"herald:transcriptID\":{old_id},', "
        f"'\"herald:transcriptID\":{new_id},') WHERE objectPHID = 'PHID-DREV-paritypublic00';")
    print(f"transcript {old_id} -> {new_id}")


# The webhook H202 calls (ID 90, so that `seed-dev-webhooks.py`'s, run
# before, keep theirs), at a documentation address.
mysql("INSERT IGNORE INTO phabricator_herald.herald_webhook (id, phid, name, webhookURI, "
      f"viewPolicy, editPolicy, status, hmacKey, dateCreated, dateModified) VALUES (90, '{HOOK}', "
      "'Tail Hook', 'http://93.184.215.14/tail', 'users', 'admin', 'enabled', "
      "'tailtailtailtailtailtailtailtail', 1794600000, 1794600000);")
title = lambda marker: [("differential.revision.title", "contains", marker)]
rule(201, "Tail: AI review", title("tail-ai"), [("reviewhelper.request", None)])
rule(202, "Tail: webhook", title("tail-hook"), [("webhook", [HOOK])])
rule(203, "Tail: build", title("tail-build"), [("harbormaster.build", [PLAN])])
rule(204, "Tail: flag", title("tail-flag"), [("flag", "3")], author=ALICE, kind="personal")
rule(205, "Tail: unflag", title("tail-unflag"), [("unflag", "3")], author=ALICE,
     kind="personal")
rule(206, "Tail: tags added", [("projects.added", "any", [FRONTEND])], [("nothing", None)])
rule(207, "Tail: tags removed", [("projects.removed", "any", [FRONTEND])],
     [("nothing", None)])
rule(208, "Tail: comment", [("comment.content", "contains", "tail-comment")],
     [("nothing", None)])

edits = [
    [{"type": "title", "value": "Public parity tail-ai tail-hook tail-build"}],
    [{"type": "title", "value": "Public parity tail-flag"}],
    [{"type": "title", "value": "Public parity tail-flag tail-unflag"}],
    [{"type": "title", "value": "Public parity tail-unflag"}],
    [{"type": "projects.add", "value": [FRONTEND]},
     {"type": "comment", "value": "A tail-comment."}],
    [{"type": "projects.remove", "value": [FRONTEND]}],
]
for number, transactions in enumerate(edits):
    edit(transactions)
    renumber(9001 + number)
edit([{"type": "title", "value": "Public parity"}])
