#!/usr/bin/env python3
"""Gives projects of a copy of the development stack the history
`wip/projects-tail` ported, through PHP (Conduit and its web forms), for
the pages `page-compare.py --viewer-pages projects-tail` lists
(`PROJECTS_TAIL_PAGES`): the development data's project timelines hold
their creation, policies, icons, colors and members only.

    eval "$(rust/scripts/parity-copy.sh env fab66)"
    rust/scripts/seed-projects-tail.py

What it does, as admin, in PHP:

- Build Reviewers (6): renamed (with HTML characters), hashtags added,
  replaced and removed, a description written, then emptied from the web
  form, archived and activated, its membership locked and unlocked, its
  picture (set in the database) replaced by the default picture;
- Frontend Reviewers (7): a description from the web form (CRLF lines),
  made editable by administrators through Conduit (alice, a member, can
  see it but not edit it: the policy exceptions of its edit form, member
  dialogs and picture form).

Run it once, on a fresh copy, after the other comparisons: it changes
projects 6 and 7, which other lists show.
"""

import json
import os
import re
import subprocess
import urllib.parse

PROXY = os.environ["PHAB_COMPARE_PROXY"]
DB = os.environ["PHAB_COMPARE_DB"]
TOKEN = os.environ["PARITY_ADMIN_TOKEN"]
PHSID = os.environ["PARITY_ADMIN_PHSID"]
STACK = "http://phabricator.test"

BUILD = "PHID-PROJ-fw4ppopw3mj73juscyek"
FRONTEND = "PHID-PROJ-sv7lxylfx3dmjxbkjkt4"
CSRF = re.compile(r'name="__csrf__" value="([^"]+)"')


def mysql(sql):
    subprocess.run(["docker", "exec", "-i", DB, "mysql", "-uroot", "-ppassword", "-N"],
                   input=sql, capture_output=True, text=True, check=True)


def csrf():
    out = subprocess.run(
        ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "-b", f"phsid={PHSID}",
         STACK + "/D1"], capture_output=True, text=True, check=True).stdout
    return CSRF.search(out).group(1)


def post(path, fields):
    """A form post to PHP's page as admin; PHP redirects after a write."""
    data = urllib.parse.urlencode({"__form__": "1", "__csrf__": csrf(), **fields})
    status = subprocess.run(
        ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "-b", f"phsid={PHSID}",
         "-o", "/dev/null", "-w", "%{http_code}", "--data", data, STACK + path],
        capture_output=True, text=True, check=True).stdout
    if status != "302":
        raise SystemExit(f"POST {path}: {status}")
    print(f"POST {path}: {status}")


def edit(project, transactions):
    params = json.dumps({"objectIdentifier": project, "transactions": transactions,
                         "__conduit__": {"token": TOKEN}})
    body = urllib.parse.urlencode({"params": params, "output": "json", "__conduit__": "1"})
    out = subprocess.run(
        ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "--data", body,
         f"{STACK}/api/project.edit"], capture_output=True, text=True, check=True).stdout
    answer = json.loads(out)
    if answer.get("error_code"):
        raise SystemExit(f"project.edit: {answer}")
    print("project.edit: ok")


def form(name, description, **policies):
    return {"editEngine": "true", "name": name, "std:project:internal:description": description,
            "icon": "project", "color": "blue", "slugs": "",
            "policy.view": policies.get("view", "users"),
            "policy.edit": policies.get("edit", "users"),
            "policy.join": policies.get("join", "users")}


edit(BUILD, [{"type": "name", "value": "Build <Reviewers> & co"}])
edit(BUILD, [{"type": "slugs", "value": ["builders", "build-team"]}])
edit(BUILD, [{"type": "slugs", "value": ["build-team", "bt"]}])
edit(BUILD, [{"type": "slugs", "value": []}])
edit(BUILD, [{"type": "slugs", "value": ["one"]}])
edit(BUILD, [{"type": "description", "value": "Reviews **builds**."}])
post("/project/edit/6/", {**form("Build <Reviewers> & co", ""), "slugs": "one"})
for path in ("/project/archive/6/", "/project/archive/6/", "/project/lock/6/",
             "/project/lock/6/"):
    post(path, {"__dialog__": "1"})
mysql("UPDATE phabricator_project.project SET profileImagePHID = "
      "(SELECT phid FROM phabricator_file.file ORDER BY id LIMIT 1) WHERE id = 6")
post("/project/picture/6/", {"phid": "PHID-VOID-00000000000000000000"})
post("/project/edit/7/", form("Frontend Reviewers", "Reviews the front end.\r\n\r\nAsk in #frontend."))
edit(FRONTEND, [{"type": "edit", "value": "admin"}])
