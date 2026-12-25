#!/usr/bin/env python3
"""Adds revisions with moved and copied files to a copy of the
development stack, through PHP's Conduit as alice, for the pages
`page-compare.py` lists in `DIFFERENTIAL_TAIL_3_PAGES`: the development
data has no revision with moves (moz-phab detects renames and copies,
`git diff -M -C`, so Mozilla's revisions have many).

    eval "$(rust/scripts/parity-copy.sh env fab70)"
    rust/scripts/seed-differential-tail-3.py

D9301 moves files to another directory, deeper and shallower, renames
one within its directory, copies a changed file and moves one file to two
places (a multicopy); D9302 has a second diff (one more move); D9303 only
moves a file away and back with a new name in another directory, without
changes; diff 9305 has no revision. Each file is the revision's own
(other revisions affecting a file go to PHP). The revisions get IDs from 9301 and the diffs from 9301 (the
tables' AUTO_INCREMENT is set first), the changesets from 99001. Run it last: other lists don't
expect these revisions.
"""

import json
import os
import subprocess
import urllib.parse

PROXY = os.environ["PHAB_COMPARE_PROXY"]
DB = os.environ["PHAB_COMPARE_DB"]
TOKEN = os.environ["PARITY_ALICE_TOKEN"]
STACK = "http://phabricator.test"
BOB = "PHID-USER-gjsswwcaxvzc2p3qhkkk"
# A Git repository without merge conflict checks (`merge.conflict.repository-phids`
# lists the other), whose stored statuses would send the pages to PHP.
REPOSITORY = "PHID-REPO-wsjgxglylx2klxfvabgk"
BASE = "9f1c2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c"


def mysql(sql):
    subprocess.run(["docker", "exec", "-i", DB, "mysql", "-uroot", "-ppassword"],
                   input=sql, capture_output=True, text=True, check=True)


def call(method, params):
    """Calls PHP's Conduit as alice."""
    params = json.dumps(dict(params, __conduit__={"token": TOKEN}))
    body = urllib.parse.urlencode({"params": params, "output": "json", "__conduit__": "1"})
    out = subprocess.run(
        ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "--data", body,
         f"{STACK}/api/{method}"],
        capture_output=True, text=True, check=True).stdout
    answer = json.loads(out)
    if answer.get("error_code"):
        raise SystemExit(f"{method}: {answer}")
    return answer["result"]


def hunk(old_offset, old_length, new_offset, new_length, corpus):
    lines = corpus.splitlines()
    return {"oldOffset": old_offset, "oldLength": old_length, "newOffset": new_offset,
            "newLength": new_length,
            "addLines": sum(line.startswith("+") for line in lines),
            "delLines": sum(line.startswith("-") for line in lines),
            "isMissingOldNewline": False, "isMissingNewNewline": False, "corpus": corpus}


def change(kind, old, current, hunks=(), away=()):
    return {"metadata": {}, "oldPath": old, "currentPath": current, "awayPaths": list(away),
            "oldProperties": {}, "newProperties": {}, "type": kind, "fileType": 1,
            "commitHash": BASE, "hunks": list(hunks)}


ADD, CHANGE, MOVE_AWAY, COPY_AWAY, MOVE_HERE, COPY_HERE, MULTICOPY = 1, 2, 4, 5, 6, 7, 8
EDIT = hunk(1, 3, 1, 3, " first\n-second\n+second, edited\n third\n")


def diff(changes):
    return call("differential.creatediff", {
        "changes": changes, "sourceMachine": "parity-laptop", "sourcePath": "/home/alice/parity",
        "branch": "HEAD", "sourceControlSystem": "git", "sourceControlPath": "/",
        "sourceControlBaseRevision": BASE, "creationMethod": "moz-phab-git",
        "lintStatus": "none", "unitStatus": "none",
        "repositoryPHID": REPOSITORY})["phid"]


def create(title, phid):
    return call("differential.revision.edit", {"transactions": [
        {"type": "title", "value": title}, {"type": "summary", "value": "Moves files."},
        {"type": "testPlan", "value": "Built it."}, {"type": "reviewers.set", "value": [BOB]},
        {"type": "update", "value": phid}]})["object"]["id"]


def main():
    mysql("ALTER TABLE phabricator_differential.differential_revision AUTO_INCREMENT = 9301;"
          "ALTER TABLE phabricator_differential.differential_diff AUTO_INCREMENT = 9301;"
          "ALTER TABLE phabricator_differential.differential_changeset AUTO_INCREMENT = 99001;")
    first = [
        # To another directory, with changes.
        change(MOVE_AWAY, "dom/old/Widget.cpp", "dom/old/Widget.cpp", away=["dom/new/Widget.cpp"]),
        change(MOVE_HERE, "dom/old/Widget.cpp", "dom/new/Widget.cpp", [EDIT]),
        # A second file of the same directory moved with it.
        change(MOVE_AWAY, "dom/old/Other.cpp", "dom/old/Other.cpp", away=["dom/new/Other.cpp"]),
        change(MOVE_HERE, "dom/old/Other.cpp", "dom/new/Other.cpp"),
        # Deeper, without changes.
        change(MOVE_AWAY, "dom/Thing.h", "dom/Thing.h", away=["dom/base/Thing.h"]),
        change(MOVE_HERE, "dom/Thing.h", "dom/base/Thing.h"),
        # Shallower and renamed.
        change(MOVE_AWAY, "layout/generic/deep/Old.cpp", "layout/generic/deep/Old.cpp",
               away=["layout/New.cpp"]),
        change(MOVE_HERE, "layout/generic/deep/Old.cpp", "layout/New.cpp", [EDIT]),
        # Renamed within its directory.
        change(MOVE_AWAY, "netwerk/a.txt", "netwerk/a.txt", away=["netwerk/b.txt"]),
        change(MOVE_HERE, "netwerk/a.txt", "netwerk/b.txt"),
        # Copied, the source changed too.
        change(COPY_AWAY, "js/src/Source.cpp", "js/src/Source.cpp", [EDIT],
               away=["js/src/jit/Copy.cpp"]),
        change(COPY_HERE, "js/src/Source.cpp", "js/src/jit/Copy.cpp", [EDIT]),
        # Moved to two places.
        change(MULTICOPY, "gfx/Twice.h", "gfx/Twice.h", away=["gfx/one/Twice.h", "gfx/two/Twice.h"]),
        change(MOVE_HERE, "gfx/Twice.h", "gfx/one/Twice.h"),
        change(MOVE_HERE, "gfx/Twice.h", "gfx/two/Twice.h", [EDIT]),
        # And a plain change.
        change(CHANGE, "dom/README.tail3", "dom/README.tail3", [EDIT]),
    ]
    create("Bug 1002 - Move the widgets", diff(first))
    second = [
        change(MOVE_AWAY, "toolkit/Before.js", "toolkit/Before.js", away=["toolkit/content/After.js"]),
        change(MOVE_HERE, "toolkit/Before.js", "toolkit/content/After.js", [EDIT]),
        change(CHANGE, "toolkit/README.tail3", "toolkit/README.tail3", [EDIT]),
    ]
    revision = create("Bug 1002 - Move the toolkit file", diff(second))
    third = second + [change(ADD, "toolkit/New.js", "toolkit/New.js",
                             [hunk(0, 0, 1, 1, "+new\n")])]
    call("differential.revision.edit", {"objectIdentifier": revision, "transactions": [
        {"type": "update", "value": diff(third)}]})
    create("Bug 1002 - Only moves", diff([
        change(MOVE_AWAY, "a/b/c/Only.h", "a/b/c/Only.h", away=["x/Only2.h"]),
        change(MOVE_HERE, "a/b/c/Only.h", "x/Only2.h"),
    ]))
    diff(first)


if __name__ == "__main__":
    main()
