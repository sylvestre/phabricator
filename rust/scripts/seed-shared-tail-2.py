#!/usr/bin/env python3
"""Makes three users of the development data unreachable, for the pages
`page-compare.py` lists in `SHARED_TAIL_2_PAGES` (`wip/shared-tail-2`):
the development data has no disabled, unapproved or unverified user.

- bob (a blocking reviewer of most revisions, D3's author, a member of
  two projects) is disabled through PHP's Conduit (`user.disable`, as
  admin), which leaves its transaction on his profile;
- carol (D4, D5 and D50's author, a reviewer of D9102 and D9103) is no
  longer approved;
- dave (D6 and D7's author, a reviewer of D4 and D5) has no verified
  address.

Comments on D5 then mention all three (PHP's dots: grey, violet,
violet).

    eval "$(rust/scripts/parity-copy.sh env fab70)"
    rust/scripts/seed-shared-tail-2.py

Run it once the other lists are compared (their pages name bob, carol
and dave), then `--viewer-pages shared-tail-2` as alice and admin.
"""

import json
import os
import subprocess
import urllib.parse

PROXY = os.environ["PHAB_COMPARE_PROXY"]
DB = os.environ["PHAB_COMPARE_DB"]
TOKEN = os.environ["PARITY_ADMIN_TOKEN"]
STACK = "http://phabricator.test"

BOB = "PHID-USER-gjsswwcaxvzc2p3qhkkk"
CAROL = "PHID-USER-qtho2qargwhzuh5wzjaj"
DAVE = "PHID-USER-5fhrwkaff4cbtd44svtw"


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


def main():
    conduit("differential.revision.edit", {
        "objectIdentifier": "D5",
        "transactions": [{"type": "comment",
                          "value": "Pinging @bob, @carol and @dave about this."}]})
    conduit("user.disable", {"phids": [BOB]})
    mysql(f"UPDATE phabricator_user.user SET isApproved = 0 WHERE phid = '{CAROL}';\n"
          f"UPDATE phabricator_user.user SET isEmailVerified = 0 WHERE phid = '{DAVE}';\n"
          f"UPDATE phabricator_user.user_email SET isVerified = 0 WHERE userPHID = '{DAVE}';\n")
    print("bob disabled, carol unapproved, dave unverified; one comment on D5")


if __name__ == "__main__":
    main()
