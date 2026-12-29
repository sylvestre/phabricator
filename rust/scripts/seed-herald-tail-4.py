#!/usr/bin/env python3
"""Adds Herald rules of every adapter (commits, projects, outbound mail,
calendar events, Herald rules, diffs), global and personal, an object rule
of commits on R2 (the only adapter with object rules), and a webhook with tags to a copy of the
development stack, all through PHP's forms, so that they have PHP's
transactions; for `fallback-sweep.py --herald` and page-compare's
`herald-tail-4` list: the development data has revision rules only.

    eval "$(rust/scripts/parity-copy.sh env fab70)"
    rust/scripts/seed-herald-tail-4.py

The rules are named "Tail 4: ..."; the script prints their IDs. Rules whose
being enabled would change what other lists compare (project, Herald rule
and diff rules, the object rule) are disabled after their creation,
through PHP's disable dialog. Run it after the other lists.
"""

import json
import os
import re
import subprocess
import urllib.parse

PROXY = os.environ["PHAB_COMPARE_PROXY"]
DB = os.environ["PHAB_COMPARE_DB"]
SESSIONS = {"admin": os.environ["PARITY_ADMIN_PHSID"],
            "alice": os.environ["PARITY_ALICE_PHSID"]}
STACK = "http://phabricator.test"
CSRF = re.compile(r'name="__csrf__" value="([^"]+)"')

ALICE = "PHID-USER-smtgbo5evsea6efnaz7m"
BOB = "PHID-USER-gjsswwcaxvzc2p3qhkkk"
FRONTEND = "PHID-PROJ-sv7lxylfx3dmjxbkjkt4"
BUILD = "PHID-PROJ-fw4ppopw3mj73juscyek"
REPO = "PHID-REPO-paritygit000000"
PLAN = "PHID-HMCP-o4d7wsnufwwlxwvd7zjk"


def mysql(sql):
    return subprocess.run(["docker", "exec", "-i", DB, "mysql", "-uroot", "-ppassword", "-N"],
                          input=sql, capture_output=True, text=True, check=True).stdout.strip()


def csrf(viewer):
    page = subprocess.run(
        ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "-b",
         f"phsid={SESSIONS[viewer]}", STACK + "/herald/"],
        capture_output=True, text=True, check=True).stdout
    return CSRF.search(page).group(1)


def post(viewer, path, fields):
    """A form post to PHP's page; PHP redirects after a write. Returns the
    redirect's location."""
    data = urllib.parse.urlencode(
        [("__form__", "1"), ("__csrf__", csrf(viewer)), *fields])
    out = subprocess.run(
        ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "-b",
         f"phsid={SESSIONS[viewer]}", "-o", "/dev/null", "-w",
         "%{http_code} %{redirect_url}", "--data", data, STACK + path],
        capture_output=True, text=True, check=True).stdout
    status, _, location = out.partition(" ")
    if status != "302":
        raise SystemExit(f"POST {path} as {viewer}: {status}")
    return location


def tokens(*phids):
    return {phid: phid for phid in phids}


def rule(viewer, content_type, rule_type, name, conditions, actions, repetition="every",
         target=None, match="all"):
    """Creates a rule through PHP's editor; returns its ID."""
    query = {"content_type": content_type, "rule_type": rule_type}
    if target:
        query["targetPHID"] = target
    fields = [("name", name), ("must_match", match), ("repetition_policy", repetition),
              ("content_type", content_type), ("rule_type", rule_type), ("save", "1"),
              ("rule", json.dumps({"conditions": conditions, "actions": actions}))]
    location = post(viewer, "/herald/edit/?" + urllib.parse.urlencode(query), fields)
    rule_id = int(re.search(r"/H(\d+)$", location).group(1))
    print(f"H{rule_id}: {name}")
    return rule_id


def disable(viewer, rule_id):
    post(viewer, f"/herald/disable/{rule_id}/disable/", [])


def main():
    hook = post("admin", "/herald/webhook/edit/", [
        ("name", "Tail 4 Hook"), ("uri", "http://93.184.215.14/tail-4"),
        ("status", "enabled"), ("projectPHIDs[]", FRONTEND),
        ("editEngine", "true")])
    hook_phid = mysql("SELECT phid FROM phabricator_herald.herald_webhook "
                      "WHERE name = 'Tail 4 Hook'")
    print(f"webhook {hook}: {hook_phid}")

    rule("admin", "commit", "global", "Tail 4: commit global",
         [["diffusion.commit.message", "contains", "tail-4"],
          ["diffusion.commit.author", "isany", tokens(ALICE)],
          ["diffusion.commit.repository", "isany", tokens(REPO)],
          ["diffusion.commit.repository.projects", "any", tokens(FRONTEND)],
          ["diffusion.commit.merge", "false", None],
          ["diffusion.commit.affected", "regexp", "@^/tail@"],
          ["diffusion.commit.branches", "contains", "main"],
          ["diffusion.commit.revision.accepted", "exists", None],
          ["diffusion.commit.diff", "regexp-pair", '["@a@", "@b@"]']],
         [["diffusion.auditors.add", tokens(ALICE)],
          ["projects.add", tokens(FRONTEND)],
          ["email.other", tokens(BOB)],
          ["comment", "Tail 4 comment."],
          ["harbormaster.build", tokens(PLAN)],
          ["webhook", tokens(hook_phid)]], match="any")
    rule("alice", "commit", "personal", "Tail 4: commit personal",
         [["diffusion.commit.enormous", "true", None],
          ["diffusion.commit.committer", "!isany", tokens(BOB)],
          ["diffusion.commit.revision.reviewers", "any", tokens(ALICE)],
          ["projects.added", "any", tokens(BUILD)]],
         [["diffusion.auditors.self.add", None], ["email.self", None], ["flag", "1"]],
         repetition="first")
    project = rule("admin", "PhabricatorProjectHeraldAdapter", "global",
                   "Tail 4: project global",
                   [["projects.exact", "all", tokens(FRONTEND)],
                    ["herald.custom/std:project:internal:description", "contains", "tail"],
                    ["new-object", "true", None],
                    ["herald.acting-user", "isany", tokens(ALICE)]],
                   [["email.other", tokens(ALICE)], ["webhook", tokens(hook_phid)],
                    ["email.must-encrypt", None]], repetition="change")
    disable("admin", project)
    project_personal = rule("alice", "PhabricatorProjectHeraldAdapter", "personal",
                            "Tail 4: project personal",
                            [["contentsource", "is", "web"], ["comment.content", "contains", "x"]],
                            [["email.self", None], ["unflag", "2"]])
    disable("alice", project_personal)
    rule("alice", "PhabricatorMailOutboundMailHeraldAdapter", "personal",
         "Tail 4: mail personal",
         [["mail.message.subject", "contains", "tail-4"]],
         [["routing.self.email", None], ["routing.self.notification", None]])
    rule("admin", "PhabricatorMailOutboundMailHeraldAdapter", "global", "Tail 4: mail global",
         [["always", "unconditionally", None]], [["nothing", None]])
    rule("admin", "PhabricatorCalendarEventHeraldAdapter", "global", "Tail 4: calendar",
         [["calendar.event.name", "contains", "tail"], ["projects", "none", tokens(BUILD)],
          ["cc", "any", tokens(BOB)]],
         [["projects.add", tokens(BUILD)], ["subscribers.remove", tokens(BOB)],
          ["comment", "Calendar tail."]])
    herald = rule("admin", "HeraldRuleAdapter", "global", "Tail 4: rules",
                  [["adapter", "isany", tokens("commit")], ["rule-type", "!isany", tokens("personal")]],
                  [["subscribers.add", tokens(ALICE)], ["email.must-encrypt", None]])
    disable("admin", herald)
    diff = rule("admin", "differential.diff", "global", "Tail 4: diffs",
                [["differential.diff.affected", "contains", "tail-4-never"],
                 ["differential.diff.repository", "isany", tokens(REPO)]],
                [["differential.block", "Tail 4 blocks this."]])
    disable("admin", diff)
    # Only commits have object rules (Mozilla's other adapters refuse them).
    object_rule = rule("admin", "commit", "object", "Tail 4: commit object",
                       [["always", "unconditionally", None]],
                       [["subscribers.add", tokens(BOB)]], target=REPO)
    disable("admin", object_rule)


if __name__ == "__main__":
    main()
