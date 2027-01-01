Where it runs in the tag script's order: after the alice, admin, common
and realdata lists (and `seed-herald-tail.py`) on the private copy, after
realdata-anonymous on the public one (after `seed-public-install.sh`),
as `seed-projects-tail.py` does: the stories of its subprojects and
milestones (parent and milestone transactions, which Rust's feed leaves
to PHP) show on `/feed/`, `/`, `/home/` and alice's and admin's profiles,
which those lists check. Its own lists find the projects by name.
#!/usr/bin/env python3
"""Gives a copy of the development stack the subprojects and milestones
`wip/projects-tail-6` ported, through PHP (Conduit and its web forms), for
the pages `page-compare.py --viewer-pages projects-tail-6` and
`projects-tail-6-anonymous` list (`projects_tail_6_pages()`): the
development data has no subproject nor milestone.

    eval "$(rust/scripts/parity-copy.sh env fab70)"
    rust/scripts/seed-projects-tail-6.py

What it makes, as admin, in PHP, unless a project of the name exists
(so it may run again, and the page lists read the IDs from the copy):

- "Tail6 Parent" (public, alice and admin members), with its subproject
  "Tail6 Sub" (which takes the parent's members, as the first subproject
  does), the milestones "Tail6 Sprint 1" and "Tail6 Sprint 2", an
  archived subproject "Tail6 Archived Sub" and "Tail6 Private Sub",
  which only administrators see;
- under "Tail6 Sub": the milestone "Tail6 Sub Sprint" and the
  subproject "Tail6 Deep" (two ancestors in its crumbs);
- "Tail6 Hidden Parent" (administrators only) with "Tail6 Hidden Child"
  (all users: alice passes its own policy, not its parent's);
- alice watches "Tail6 Parent" ("Watching Ancestor" on its children).

Where it runs in the tag script's order: anywhere after the copy is made
(and after `seed-public-install.sh` on the public copy, whose visitors'
list it serves); it changes no project the other lists show, and its
lists find the projects by name.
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
ALICE_PHSID = os.environ["PARITY_ALICE_PHSID"]
STACK = "http://phabricator.test"
CSRF = re.compile(r'name="__csrf__" value="([^"]+)"')


def rows(sql):
    out = subprocess.run(["docker", "exec", "-i", DB, "mysql", "-uroot", "-ppassword", "-N"],
                         input=sql, capture_output=True, text=True, check=True).stdout
    return [line.split("\t") for line in out.strip().splitlines() if line]


def project(name):
    """`(id, phid)` of the project named `name`, or `None`."""
    found = rows("SELECT id, phid FROM phabricator_project.project "
                 f"WHERE name = '{name}'")
    return tuple(found[0]) if found else None


def user(name):
    return rows(f"SELECT phid FROM phabricator_user.user WHERE userName = '{name}'")[0][0]


def conduit(method, params):
    params = {**params, "__conduit__": {"token": TOKEN}}
    out = subprocess.run(
        ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1",
         "--data-urlencode", f"params={json.dumps(params)}", "-d", "output=json",
         "-d", "__conduit__=1", f"{STACK}/api/{method}"],
        capture_output=True, text=True, check=True).stdout
    answer = json.loads(out)
    if answer.get("error_code"):
        raise SystemExit(f"{method}: {answer['error_info']}")
    return answer["result"]


def csrf(phsid):
    out = subprocess.run(
        ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "-b", f"phsid={phsid}",
         STACK + "/D1"], capture_output=True, text=True, check=True).stdout
    return CSRF.search(out).group(1)


def post(path, fields, phsid=PHSID):
    """A form post to PHP's page; PHP redirects after a write."""
    data = urllib.parse.urlencode({"__form__": "1", "__csrf__": csrf(phsid), **fields})
    status = subprocess.run(
        ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "-b", f"phsid={phsid}",
         "-o", "/dev/null", "-w", "%{http_code}", "--data", data, STACK + path],
        capture_output=True, text=True, check=True).stdout
    if status != "302":
        raise SystemExit(f"POST {path}: {status}")


def make(name, transactions):
    if project(name) is None:
        conduit("project.edit", {"transactions": [{"type": "name", "value": name},
                                                  *transactions]})
    return project(name)


def milestone(name, parent):
    if project(name) is None:
        post(f"/project/edit/?milestone={parent[0]}", {"editEngine": "true", "name": name})
    return project(name)


def main():
    alice, admin = user("alice"), user("admin")
    parent = make("Tail6 Parent", [
        {"type": "view", "value": "public"}, {"type": "edit", "value": "users"},
        {"type": "join", "value": "users"},
        {"type": "members.set", "value": [alice, admin]}])
    sub = make("Tail6 Sub", [{"type": "parent", "value": parent[1]}])
    milestone("Tail6 Sprint 1", parent)
    milestone("Tail6 Sprint 2", parent)
    archived = make("Tail6 Archived Sub", [{"type": "parent", "value": parent[1]}])
    if rows(f"SELECT status FROM phabricator_project.project WHERE id = {archived[0]}") \
            == [["0"]]:
        post(f"/project/archive/{archived[0]}/", {})
    make("Tail6 Private Sub", [{"type": "parent", "value": parent[1]},
                               {"type": "view", "value": "admin"}])
    milestone("Tail6 Sub Sprint", sub)
    make("Tail6 Deep", [{"type": "parent", "value": sub[1]}])
    hidden = make("Tail6 Hidden Parent", [{"type": "view", "value": "admin"},
                                          {"type": "edit", "value": "admin"}])
    make("Tail6 Hidden Child", [{"type": "parent", "value": hidden[1]},
                                {"type": "view", "value": "users"}])
    watching = rows("SELECT 1 FROM phabricator_project.edge WHERE type = 47 "
                    f"AND src = '{parent[1]}' AND dst = '{alice}'")
    if not watching:
        post(f"/project/watch/{parent[0]}/", {"__dialog__": "1"}, ALICE_PHSID)
    for name in ("Tail6 Parent", "Tail6 Sub", "Tail6 Sprint 1", "Tail6 Deep",
                 "Tail6 Hidden Child"):
        print(name, project(name)[0])


if __name__ == "__main__":
    main()
