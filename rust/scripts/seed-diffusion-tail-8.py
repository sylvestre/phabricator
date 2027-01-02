#!/usr/bin/env python3
"""Gives two of R2's commits the timelines real commits get, through PHP's
`diffusion.commit.edit` (so the rows are PHP's): subscribers, project tags
added and removed, and comments by alice and admin; for
`fallback-sweep.py --diffusion` and page-compare's `diffusion-tail-8`
lists (the development data has no commit with a transaction other than
the import's).

    eval "$(rust/scripts/parity-copy.sh env fab65)"
    rust/scripts/seed-diffusion-tail-8.py

It changes only the commits R2:9f1c2e3d4b5a and R2:a0b1c2d3e4f5, which
`diffusion-tail-7`'s lists compare too: run it after them (the tag script
runs it, then the `diffusion-tail-8` lists, at the end of the private and
of the public copy's runs). The comments mention no user or object, so no
other object's timeline changes.
"""

import json
import os
import subprocess
import urllib.parse

PROXY = os.environ["PHAB_COMPARE_PROXY"]
TOKENS = {"admin": os.environ["PARITY_ADMIN_TOKEN"],
          "alice": os.environ["PARITY_ALICE_TOKEN"]}
STACK = "http://phabricator.test"

BOB = "PHID-USER-gjsswwcaxvzc2p3qhkkk"
ALICE = "PHID-USER-smtgbo5evsea6efnaz7m"
FRONTEND = "PHID-PROJ-sv7lxylfx3dmjxbkjkt4"
BUILD = "PHID-PROJ-fw4ppopw3mj73juscyek"
FIRST = "PHID-CMIT-paritygit0000001"
SECOND = "PHID-CMIT-paritygit0000002"


def edit(viewer, commit, transactions):
    """`diffusion.commit.edit` as `viewer`, answered by PHP."""
    params = {"__conduit__": {"token": TOKENS[viewer]}, "objectIdentifier": commit,
              "transactions": transactions}
    data = urllib.parse.urlencode({"params": json.dumps(params), "output": "json",
                                   "__conduit__": "1"})
    out = subprocess.run(
        ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "--data", data,
         STACK + "/api/diffusion.commit.edit"],
        capture_output=True, text=True, check=True).stdout
    answer = json.loads(out)
    if answer.get("error_code"):
        raise SystemExit(f"diffusion.commit.edit {commit}: {answer['error_info']}")
    print(f"{viewer} edited {commit}: {len(answer['result']['transactions'])} transactions")


def main():
    edit("admin", FIRST, [{"type": "subscribers.add", "value": [BOB]},
                          {"type": "projects.add", "value": [FRONTEND]}])
    edit("alice", FIRST, [{"type": "comment",
                           "value": "Thanks for the README, it reads well."}])
    edit("alice", SECOND, [{"type": "comment",
                            "value": "This README update looks right to me."}])
    edit("admin", SECOND, [{"type": "projects.add", "value": [FRONTEND, BUILD]},
                           {"type": "comment",
                            "value": "Tagging **both** teams; see `README` and the "
                                     "[[ https://example.com/guide | guide ]]."}])
    edit("admin", SECOND, [{"type": "projects.remove", "value": [BUILD]}])
    edit("admin", SECOND, [{"type": "subscribers.remove", "value": [ALICE]}])


if __name__ == "__main__":
    main()
