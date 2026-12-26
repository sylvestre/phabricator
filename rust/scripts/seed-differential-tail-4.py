#!/usr/bin/env python3
"""Stores merge conflict statuses (`DifferentialMergeConflictStatusField`,
moz-extensions) on revisions of Parity Git, the repository the copies check
(`merge.conflict.repository-phids`), for the pages `page-compare.py` lists
in `DIFFERENTIAL_TAIL_4_PAGES`: the development data has none, while the
worker stores one on every revision updated in a checked repository.

    eval "$(rust/scripts/parity-copy.sh env fab65)"
    rust/scripts/seed-differential-tail-4.py

The rows are written as `writeStatusForObject()` writes them (the field's
index, JSON), one verdict of each kind:

- D1: a conflict for its active diff, with its reason, the time and the
  base commit (abbreviated as Git commits are);
- D9103: a clean verdict for another diff, which shows as "Recomputing";
- D9111: unknown, the base missing for a revision submitted with
  `moz-phab-hg`, without a time (the hint names the tool);
- D9104: unknown with an internal error, merged from the landing of D51,
  which alice can't see (her page redacts the reason and the hint, admin's
  doesn't);
- D9102: a conflict checked as a stack of two diffs, one of which is no
  longer its revision's active diff ("Recomputing");
- D9101: a clean verdict on a draft, with a reason with markup characters
  and no diff ID (`Based on …`);
- D51 (abandoned): a conflict, not shown on closed revisions.
"""

import json
import os
import subprocess

DB = os.environ["PHAB_COMPARE_DB"]
INDEX = "XMavE7kek8fg"  # PhabricatorHash::digestForIndex('differential:merge-conflict-status')
BASE = "9f1c2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c"
EPOCH = 1766400000

STATUSES = {
    "PHID-DREV-edjtusnk22iepdwjfktk": {
        "status": "conflict",
        "reason": "Merging D1 into master conflicts in a.txt.",
        "reasonCode": None,
        "baseDiffCreationMethod": "moz-phab-git",
        "baseDiffSourceControlSystem": "git",
        "checkedAgainstCommit": "20fb56cd8ff000f2f791dc647906b4c5a9bef267",
        "checkedAgainstBaseCommit": BASE,
        "checkedAgainstBaseRevisionPHID": None,
        "checkedAgainstDiffPHID": "PHID-DIFF-f5lg6rbaoabsxfxwgbp3",
        "checkedAgainstDiffID": 1,
        "checkedAgainstStackDiffPHIDs": ["PHID-DIFF-f5lg6rbaoabsxfxwgbp3"],
        "epoch": EPOCH,
    },
    "PHID-DREV-paritymozphab03": {
        "status": "clean",
        "reason": "Merges cleanly.",
        "reasonCode": None,
        "checkedAgainstBaseCommit": BASE,
        "checkedAgainstDiffPHID": "PHID-DIFF-paritymozphab03",
        "checkedAgainstDiffID": 9103,
        "checkedAgainstStackDiffPHIDs": ["PHID-DIFF-paritymozphab03"],
        "epoch": EPOCH + 3600,
    },
    "PHID-DREV-paritymozphab11": {
        "status": "unknown",
        "reason": "The base commit 0123456789ab is not in this repository.",
        "reasonCode": "base-missing",
        "baseDiffCreationMethod": "moz-phab-hg",
        "baseDiffSourceControlSystem": "git",
        "checkedAgainstBaseCommit": "0123456789abcdef0123456789abcdef01234567",
        "checkedAgainstDiffPHID": "PHID-DIFF-paritymozphab12",
        "checkedAgainstDiffID": 9112,
        "checkedAgainstStackDiffPHIDs": ["PHID-DIFF-paritymozphab12"],
    },
    "PHID-DREV-paritymozphab04": {
        "status": "unknown",
        "reason": "Merging from the landing of D51 failed.",
        "reasonCode": "internal-error",
        "baseDiffCreationMethod": "moz-phab-git",
        "baseDiffSourceControlSystem": "git",
        "checkedAgainstBaseRevisionPHID": "PHID-DREV-paritysecure00",
        "checkedAgainstDiffPHID": "PHID-DIFF-paritymozphab06",
        "checkedAgainstDiffID": 9106,
        "checkedAgainstStackDiffPHIDs": ["PHID-DIFF-paritymozphab06"],
        "epoch": EPOCH + 7200,
    },
    "PHID-DREV-paritymozphab02": {
        "status": "conflict",
        "reason": "D9102 conflicts once D9103 is applied.",
        "reasonCode": None,
        "checkedAgainstBaseCommit": BASE,
        "checkedAgainstDiffPHID": "PHID-DIFF-paritymozphab03",
        "checkedAgainstDiffID": 9103,
        "checkedAgainstStackDiffPHIDs": ["PHID-DIFF-paritymozphab12",
                                         "PHID-DIFF-paritymozphab03"],
        "epoch": EPOCH,
    },
    "PHID-DREV-paritymozphab01": {
        "status": "clean",
        "reason": "Merges <cleanly> & \"quickly\".",
        "checkedAgainstBaseCommit": BASE,
        "checkedAgainstDiffPHID": "PHID-DIFF-paritymozphab02",
        "epoch": EPOCH,
    },
    "PHID-DREV-paritysecure00": {
        "status": "conflict",
        "reason": "Conflicts.",
        "checkedAgainstDiffPHID": "PHID-DIFF-paritysecure00",
        "epoch": EPOCH,
    },
}


def quote(text):
    return "'" + text.replace("\\", "\\\\").replace("'", "\\'") + "'"


def main():
    rows = ",\n".join(
        f"({quote(phid)}, {quote(INDEX)}, {quote(json.dumps(value, separators=(',', ':')))})"
        for phid, value in STATUSES.items())
    sql = ("INSERT INTO phabricator_differential.differential_customfieldstorage "
           "(objectPHID, fieldIndex, fieldValue) VALUES\n" + rows +
           "\nON DUPLICATE KEY UPDATE fieldValue = VALUES(fieldValue);\n")
    subprocess.run(["docker", "exec", "-i", DB, "mysql", "-uroot", "-ppassword"],
                   input=sql, capture_output=True, text=True, check=True)
    print(f"{len(STATUSES)} merge conflict statuses stored")


if __name__ == "__main__":
    main()
