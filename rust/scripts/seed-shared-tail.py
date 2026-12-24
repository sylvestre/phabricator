#!/usr/bin/env python3
"""Comments on D53, through PHP's Conduit as admin, with the remarkup
`wip/shared-tail` ported to the pages of the Phabricator style (project
tags, links to revisions, references to Herald rules, repositories and
commits, spinning icons), and on D52 the constructs which stay PHP's, for
the pages `page-compare.py` lists in `SHARED_TAIL_PAGES`: the development
data has none.

    eval "$(rust/scripts/parity-copy.sh env fab70)"
    rust/scripts/seed-shared-tail.py

Run it once the other lists are compared (D53's pages are in them), then
`--viewer-pages shared-tail` as alice and admin.
"""

import json
import os
import subprocess
import urllib.parse

PROXY = os.environ["PHAB_COMPARE_PROXY"]
TOKEN = os.environ["PARITY_ADMIN_TOKEN"]
STACK = "http://phabricator.test"

COMMENTS = [
    # Ported: root projects' tags, as PHP's `renderTag()`.
    "Adding #build_reviewers and #Frontend_Reviewers; not #no_such_project.",
    # Ported: links to revisions, as their handles' tags.
    "Same as https://phabricator.test/D1 and [[ https://phabricator.test/D2 | D2 ]].",
    # Ported: Herald rules, repositories and commits, as object tags.
    "H1 and H2 fired; see rVCT, R2 and rVCT152e0f67805823d528a774e975b081de4f64d19a.",
    # Ported: icons, spinning or not, with tags and mentions.
    "{icon bug spin} @alice #dom-core-reviewers D1 {icon check color=green}",
    # Hidden from alice: as text.
    "#secure-revision and https://phabricator.test/D51",
    # PHP's (on D52): a hashtag PHP normalizes, a link to a user.
    ("D52", "#build__reviewers and https://phabricator.test/@alice"),
]


def comment(text):
    """Comments on D53 (or the revision a pair names) through PHP's
    Conduit as admin."""
    revision, text = text if isinstance(text, tuple) else ("D53", text)
    params = json.dumps({"objectIdentifier": revision,
                         "transactions": [{"type": "comment", "value": text}],
                         "__conduit__": {"token": TOKEN}})
    body = urllib.parse.urlencode({"params": params, "output": "json", "__conduit__": "1"})
    out = subprocess.run(
        ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "--data", body,
         f"{STACK}/api/differential.revision.edit"],
        capture_output=True, text=True, check=True).stdout
    answer = json.loads(out)
    if answer.get("error_code"):
        raise SystemExit(f"differential.revision.edit: {answer}")


def main():
    for text in COMMENTS:
        comment(text)
    print(f"{len(COMMENTS)} comments on D53 and D52")


if __name__ == "__main__":
    main()
