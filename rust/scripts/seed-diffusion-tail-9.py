#!/usr/bin/env python3
"""Gives R2's second and third commits the audits real commits get,
through PHP's `diffusion.commit.edit` (so the rows, the feed stories and
the notifications are PHP's): auditors added, removed and replaced, a
concern with a comment, a resignation; for `fallback-sweep.py
--diffusion` and page-compare's `diffusion-tail-9` lists.

    eval "$(rust/scripts/parity-copy.sh env fab70)"
    rust/scripts/seed-diffusion-tail-9.py

Every edit is one PHP accepts whether `seed-feed-tail-4.py` ran before
(the private run: admin accepted R2:a0b1c2d3e4f5 and made alice its
auditor, raised a concern with R2:b1c2d3e4f5a6) or not (the public run):

- admin makes alice and bob auditors of R2:b1c2d3e4f5a6; alice raises a
  concern with a comment, then resigns; admin removes bob;
- admin replaces the auditors of R2:a0b1c2d3e4f5 by carol.

It changes R2:a0b1c2d3e4f5, which the `diffusion-tail-8` lists compare,
adds audit stories to the feeds and notifications to alice, bob and
carol: the tag script runs it last, after the last lists and Ajax corpora
of the private copy and of the public copy, then the `diffusion-tail-9`
lists (`diffusion-tail-9` as alice and admin, `diffusion-tail-9-anonymous`
on the public copy). The comment mentions no user or object.

It writes only to a parity copy: `PARITY_COPY` must name one, and the
proxy must be that copy's (`/tmp/parity-<copy>/port`), else it stops
before any request (the tokens may be valid on the shared stack too).
"""

import json
import os
import re
import subprocess
import time
import urllib.parse

STACK = "http://phabricator.test"


def copy_proxy(environ):
    """The proxy of the parity copy `PARITY_COPY`, when
    `PHAB_COMPARE_PROXY` is that copy's (`http://127.0.0.1:<port>` with
    the port `parity-copy.sh` wrote); else the script stops."""
    copy = environ.get("PARITY_COPY", "")
    proxy = environ.get("PHAB_COMPARE_PROXY", "")
    if not re.fullmatch(r"fab[0-9]+", copy):
        raise SystemExit("PARITY_COPY must name a parity copy: "
                         "eval \"$(rust/scripts/parity-copy.sh env <copy>)\"")
    try:
        with open(f"/tmp/parity-{copy}/port") as f:
            port = f.read().strip()
    except OSError:
        raise SystemExit(f"no port file for the parity copy {copy}")
    if not port.isdigit() or proxy != f"http://127.0.0.1:{port}":
        raise SystemExit(f"PHAB_COMPARE_PROXY {proxy!r} isn't {copy}'s proxy")
    return proxy

ALICE = "PHID-USER-smtgbo5evsea6efnaz7m"
BOB = "PHID-USER-gjsswwcaxvzc2p3qhkkk"
CAROL = "PHID-USER-qtho2qargwhzuh5wzjaj"
SECOND = "PHID-CMIT-paritygit0000002"
THIRD = "PHID-CMIT-paritygit0000003"


PROXY = None
TOKENS = {}


def edit(viewer, commit, transactions):
    """`diffusion.commit.edit` as `viewer`, answered by PHP."""
    params = {"__conduit__": {"token": TOKENS[viewer]}, "objectIdentifier": commit,
              "transactions": transactions}
    data = urllib.parse.urlencode({"params": json.dumps(params), "output": "json",
                                   "__conduit__": "1"})
    out = subprocess.run(
        # `-q` first: no `~/.curlrc`; `--noproxy ''`: no `NO_PROXY` either,
        # so the request can only go through the copy's proxy.
        ["curl", "-q", "--noproxy", "", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1",
         "--data", data,
         STACK + "/api/diffusion.commit.edit"],
        capture_output=True, text=True, check=True).stdout
    answer = json.loads(out)
    if answer.get("error_code"):
        raise SystemExit(f"diffusion.commit.edit {commit}: {answer['error_info']}")
    print(f"{viewer} edited {commit}: {len(answer['result']['transactions'])} transactions")
    # Each edit in a second of its own, as people make them (stories of
    # the same second sort by their random part).
    time.sleep(1.1)


def copy_database(environ):
    """The database container of the parity copy (`<copy>-db`), which
    `PHAB_COMPARE_DB` must name; else the script stops."""
    database = environ.get("PHAB_COMPARE_DB", "")
    if database != f"{environ.get('PARITY_COPY', '')}-db":
        raise SystemExit(f"PHAB_COMPARE_DB {database!r} isn't the copy's database")
    return database


def wait_for_the_daemons(database):
    """PHP publishes the stories and notifications in its daemons' tasks:
    waits until the copy's queue is empty, so both sides see them."""
    for _ in range(90):
        left = subprocess.run(
            ["docker", "exec", "-i", database, "mysql", "-uroot", "-ppassword", "-N"],
            input="SELECT COUNT(*) FROM phabricator_worker.worker_activetask",
            capture_output=True, text=True, check=True).stdout.strip()
        if left == "0":
            return
        time.sleep(2)
    raise SystemExit("the copy's daemons still have tasks")


def main():
    global PROXY
    PROXY = copy_proxy(os.environ)
    database = copy_database(os.environ)
    TOKENS.update({"admin": os.environ["PARITY_ADMIN_TOKEN"],
                   "alice": os.environ["PARITY_ALICE_TOKEN"]})
    edit("admin", THIRD, [{"type": "auditors.add", "value": [ALICE, BOB]}])
    edit("alice", THIRD, [{"type": "concern", "value": True},
                          {"type": "comment",
                           "value": "The draft still lacks the **build** steps."}])
    edit("alice", THIRD, [{"type": "resign", "value": True}])
    edit("admin", THIRD, [{"type": "auditors.remove", "value": [BOB]}])
    edit("admin", SECOND, [{"type": "auditors.set", "value": [CAROL]}])
    wait_for_the_daemons(database)


if __name__ == "__main__":
    main()
