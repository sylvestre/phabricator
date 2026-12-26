#!/usr/bin/env python3
"""Gives users of the development data the transactions real accounts
have, for the pages `page-compare.py` lists in `PEOPLE_TAIL_3_PAGES`
(`wip/people-tail-3`): the development data has no user transaction, so
every user's Manage page (`/people/manage/<id>/`) has an empty timeline.
Everything goes through PHP (`X-Phab-Skip-Rust`), as admin unless said:

- zybo (ID 8) is disabled then enabled (`user.disable`, `user.enable`);
- pmenzel (ID 9) is unapproved in the database, then approved
  (`/people/approve/9/`);
- waqar.ahmed (ID 10) is made an administrator, then not
  (`/people/empower/10/`, twice);
- mferreiro (ID 11) is renamed to `mferreiro-old`, then back
  (`/people/rename/11/`, twice);
- RuslanSemchenko (ID 12) edits his own profile (`/people/editprofile/12/`,
  with a session of his): real name, title, icon and a blurb, then the
  blurb again.

    eval "$(rust/scripts/parity-copy.sh env fab65)"
    rust/scripts/seed-people-tail-3.py

Run it once the other lists are compared (it changes these users' pages),
then `--viewer-pages people-tail-3` as alice and admin.
"""

import json
import os
import re
import subprocess
import urllib.parse

PROXY = os.environ["PHAB_COMPARE_PROXY"]
DB = os.environ["PHAB_COMPARE_DB"]
PHP = os.environ["PHAB_COMPARE_PHP"]
TOKEN = os.environ["PARITY_ADMIN_TOKEN"]
ADMIN = os.environ["PARITY_ADMIN_PHSID"]
STACK = "http://phabricator.test"

ZYBO = "PHID-USER-umwveyfi36lvnwlcz4lv"

MINT = '''<?php
require_once "/app/phabricator/scripts/init/init-script.php";
$user = id(new PhabricatorPeopleQuery())
  ->setViewer(PhabricatorUser::getOmnipotentUser())
  ->withUsernames(array($argv[1]))
  ->executeOne();
echo id(new PhabricatorAuthSessionEngine())
  ->establishSession(PhabricatorAuthSession::TYPE_WEB, $user->getPHID(), false);
'''


def mysql(sql):
    subprocess.run(["docker", "exec", "-i", DB, "mysql", "-uroot", "-ppassword", "-N"],
                   input=sql, capture_output=True, text=True, check=True)


def conduit(method, params):
    """Calls `method` through PHP's Conduit as admin."""
    params = dict(params, __conduit__={"token": TOKEN})
    body = urllib.parse.urlencode({"params": json.dumps(params), "output": "json",
                                   "__conduit__": "1"})
    out = subprocess.run(
        ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "--data", body,
         f"{STACK}/api/{method}"],
        capture_output=True, text=True, check=True).stdout
    answer = json.loads(out)
    if answer.get("error_code"):
        raise SystemExit(f"{method}: {answer}")
    return answer["result"]


def session(name):
    """A web session of `name`, minted on the copy's PHP."""
    return subprocess.run(
        ["docker", "exec", "-i", PHP, "sh", "-c",
         "cat > /tmp/seed-people-tail-3.php && php /tmp/seed-people-tail-3.php " + name],
        input=MINT, capture_output=True, text=True, check=True).stdout.strip()


def csrf(phsid):
    page = subprocess.run(
        ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "-b", f"phsid={phsid}",
         f"{STACK}/D1"], capture_output=True, text=True, check=True).stdout
    found = re.search(r'name="__csrf__" value="([^"]+)"', page)
    if not found:
        raise SystemExit("no CSRF token")
    return found.group(1)


def post(phsid, path, fields):
    """Posts a form to PHP as the session `phsid`; PHP answers a redirect."""
    body = urllib.parse.urlencode({**fields, "__csrf__": csrf(phsid), "__form__": "1"})
    done = subprocess.run(
        ["curl", "-s", "-o", "/dev/null", "-w", "%{http_code}", "-x", PROXY,
         "-H", "X-Phab-Skip-Rust: 1", "-b", f"phsid={phsid}", "--data", body,
         f"{STACK}{path}"], capture_output=True, text=True, check=True).stdout
    if done not in ("302", "200"):
        raise SystemExit(f"POST {path}: {done}")


def main():
    conduit("user.disable", {"phids": [ZYBO]})
    conduit("user.enable", {"phids": [ZYBO]})
    mysql("UPDATE phabricator_user.user SET isApproved = 0 WHERE id = 9;\n")
    post(ADMIN, "/people/approve/9/", {})
    post(ADMIN, "/people/empower/10/", {})
    post(ADMIN, "/people/empower/10/", {})
    post(ADMIN, "/people/rename/11/", {"username": "mferreiro-old"})
    post(ADMIN, "/people/rename/11/", {"username": "mferreiro"})
    ruslan = session("RuslanSemchenko")
    post(ruslan, "/people/editprofile/12/", {
        "user:realname": "Ruslan Semchenko", "user:title": "Release Manager",
        "user:icon": "engineering", "user:blurb": "Works on **releases**, see D1."})
    post(ruslan, "/people/editprofile/12/", {
        "user:realname": "Ruslan Semchenko", "user:title": "Release Manager",
        "user:icon": "engineering", "user:blurb": "Works on releases."})
    print("zybo disabled and enabled, pmenzel approved, waqar.ahmed empowered and "
          "defrocked, mferreiro renamed and back, RuslanSemchenko's profile edited twice")


if __name__ == "__main__":
    main()
