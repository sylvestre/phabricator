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

Then alice's draft inline comments on D9114, whose comparison of its two
diffs hides the files they don't change between them (seven of eight):
a draft on a hidden file of the last diff and one on a hidden file of the
first (both shown again), a void draft (empty: the file stays hidden) and
an empty draft she is editing whose versioned draft has text (not void:
shown again).

Then "Similar" (`loadOtherRevisions()`): the development revisions have no
recent update, and the real ones no repository, so no page shows the tab.
D1 to D7, D52 to D54 and D9101 to D9111 are put in Parity Git, affecting
`/README` (`differential_affectedpath`), updated in the last hours in a
known order (D9102 and D9103 at the same second: the ID decides), D7 40
days ago (too old), D6 abandoned (closed), D53 visible to admin alone (and
to alice, its author; D4's policy hides it from alice), D54 a draft: each revision's
page lists the first ten the viewer sees, then strips itself.

Last, alice shows the paths panel (`nav-collapsed`, the setting "f"
toggles, with a width of 300): her revision pages draw it open, admin's
closed. And flags: alice's purple one on D9103, admin's checkered one on D1
and red one on D2 ("Remove … Flag" in the curtain, the flags of the
"Similar" lists). And uplift request forms (moz-phab's `uplift.request`):
D9103's questions with yes, no and remarkup answers (a mention, a link,
code), D9111's an empty form (nothing shown), D2's a list. And
subscribers: twelve on D9103 (seven shown, then "View All 12
Subscribers"), five more on D1, and admin and bob on D51, whose policy
admin doesn't pass ("No View Permission" on alice's page). Run it last.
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


ALICE = "PHID-USER-smtgbo5evsea6efnaz7m"
D9114 = "PHID-DREV-th5eqmhregpkip6pw5cq"
# (PHID, changeset, content, attributes, versioned draft text)
DRAFTS = [
    ("PHID-XCMT-paritytail4d01", 91156, "A draft on a hidden file.", "[]", None),
    ("PHID-XCMT-paritytail4d02", 91149, "A draft on the first diff.", "[]", None),
    ("PHID-XCMT-paritytail4d03", 91157, "", "[]", None),
    ("PHID-XCMT-paritytail4d04", 91158, "", '{"editing":true}', "Being edited."),
]


def drafts_sql():
    rows = []
    for phid, changeset, content, attributes, _ in DRAFTS:
        rows.append(
            f"({quote(phid)}, NULL, {quote(ALICE)}, 'users', {quote(ALICE)}, 1, "
            f"{quote(content)}, '{{\"source\":\"web\",\"params\":[]}}', 0, {EPOCH}, "
            f"{EPOCH}, {quote(D9114)}, {changeset}, 1, 1, 1, NULL, 0, NULL, "
            f"{quote(attributes)})")
    sql = ("DELETE FROM phabricator_differential.differential_transaction_comment "
           "WHERE phid LIKE 'PHID-XCMT-paritytail4d%';\n"
           "INSERT INTO phabricator_differential.differential_transaction_comment "
           "(phid, transactionPHID, authorPHID, viewPolicy, editPolicy, commentVersion, "
           "content, contentSource, isDeleted, dateCreated, dateModified, revisionPHID, "
           "changesetID, isNewFile, lineNumber, lineLength, fixedState, hasReplies, "
           "replyToCommentPHID, attributes) VALUES\n" + ",\n".join(rows) + ";\n")
    for phid, _, _, _, text in DRAFTS:
        if text is None:
            continue
        properties = json.dumps({"inline.state": {
            "text": text, "hasSuggestion": False, "suggestionText": ""}})
        sql += ("DELETE FROM phabricator_draft.draft_versioneddraft WHERE objectPHID = "
                f"{quote(phid)};\n"
                "INSERT INTO phabricator_draft.draft_versioneddraft (objectPHID, authorPHID, "
                f"version, properties, dateCreated, dateModified) VALUES ({quote(phid)}, "
                f"{quote(ALICE)}, 1, {quote(properties)}, {EPOCH}, {EPOCH});\n")
    return sql


ADMIN = "PHID-USER-p2ejxxxls4jnndhjs4qb"
REPOSITORY = "PHID-REPO-paritygit000000"
# Revision ID: hours since its last update.
SIMILAR = {9111: 1, 9104: 2, 9103: 3, 9102: 3, 53: 3.5, 9101: 4, 1: 5, 2: 6, 3: 7, 4: 8,
           5: 9, 6: 10, 7: 40 * 24, 52: 12, 54: 14}


def similar_sql():
    ids = ",".join(str(revision) for revision in SIMILAR)
    sql = ("INSERT IGNORE INTO phabricator_repository.repository_path (path, pathHash) "
           "VALUES ('/README', MD5('/README'));\n"
           "SELECT id INTO @readme FROM phabricator_repository.repository_path "
           "WHERE pathHash = MD5('/README');\n"
           "SELECT id INTO @repository FROM phabricator_repository.repository "
           f"WHERE phid = {quote(REPOSITORY)};\n"
           "DELETE FROM phabricator_differential.differential_affectedpath "
           f"WHERE pathID = @readme AND revisionID IN ({ids});\n")
    for revision, hours in SIMILAR.items():
        sql += ("INSERT INTO phabricator_differential.differential_affectedpath "
                f"(repositoryID, pathID, revisionID) VALUES (@repository, @readme, {revision});\n"
                "UPDATE phabricator_differential.differential_revision SET repositoryPHID = "
                f"{quote(REPOSITORY)}, dateModified = UNIX_TIMESTAMP() - {int(hours * 3600)} "
                f"WHERE id = {revision};\n")
    sql += ("UPDATE phabricator_differential.differential_revision SET viewPolicy = "
            f"{quote(ADMIN)} WHERE id = 53;\n")
    return sql


def preferences_sql():
    """alice's paths panel shown, as `/settings/adjust/` saves it, and her
    cached settings cleared."""
    return ("INSERT INTO phabricator_user.user_preferences (userPHID, preferences, "
            "dateCreated, dateModified, phid, builtinKey) VALUES "
            f"({quote(ALICE)}, '{{}}', {EPOCH}, {EPOCH}, 'PHID-PSET-paritytail4alice', NULL) "
            "ON DUPLICATE KEY UPDATE dateModified = VALUES(dateModified);\n"
            "UPDATE phabricator_user.user_preferences SET preferences = JSON_SET("
            "preferences, '$.\"nav-collapsed\"', '1', '$.\"filetree.width\"', '300') "
            f"WHERE userPHID = {quote(ALICE)};\n"
            f"DELETE FROM phabricator_user.user_cache WHERE userPHID = {quote(ALICE)};\n")


# Owner, revision PHID, color.
FLAGS = [
    (ALICE, "PHID-DREV-paritymozphab03", 6),
    (ADMIN, "PHID-DREV-edjtusnk22iepdwjfktk", 7),
    (ADMIN, "SELECT phid FROM phabricator_differential.differential_revision WHERE id = 2", 0),
]


def flags_sql():
    sql = ""
    for owner, revision, color in FLAGS:
        target = f"({revision})" if revision.startswith("SELECT") else quote(revision)
        sql += ("INSERT INTO phabricator_flag.flag (ownerPHID, type, objectPHID, reasonPHID, "
                f"color, note, dateCreated, dateModified) SELECT {quote(owner)}, 'DREV', "
                f"{target}, {quote(owner)}, {color}, '', {EPOCH}, {EPOCH} "
                "ON DUPLICATE KEY UPDATE color = VALUES(color);\n")
    return sql


UPLIFT_INDEX = "6sUIgBtMU6Nb"  # digestForIndex('differential:uplift-request')
UPLIFTS = {
    "PHID-DREV-paritymozphab03": {
        "User impact if declined": "Crashes on startup for some users, see `about:crashes`.",
        "Code covered by automated testing": True,
        "Fix verified in Nightly": False,
        "Needs manual test from QE": False,
        "Steps to reproduce for manual QE testing": "1. Open a tab\n2. Ask @bob",
        "Risk associated with taking this patch": "low",
        "Explanation of risk level": "See https://example.com/risk and D1.",
        "String changes made/needed": "",
        "Is Android affected?": True,
    },
    "PHID-DREV-paritymozphab11": {},
}


def uplift_sql():
    rows = [(phid, json.dumps(value)) for phid, value in UPLIFTS.items()]
    rows.append(("SELECT phid FROM phabricator_differential.differential_revision WHERE id = 2",
                 json.dumps(["first answer", True])))
    sql = ""
    for phid, value in rows:
        target = f"({phid})" if phid.startswith("SELECT") else quote(phid)
        sql += ("INSERT INTO phabricator_differential.differential_customfieldstorage "
                f"(objectPHID, fieldIndex, fieldValue) SELECT {target}, {quote(UPLIFT_INDEX)}, "
                f"{quote(value)} ON DUPLICATE KEY UPDATE fieldValue = VALUES(fieldValue);\n")
    return sql


USERS = {
    "alice": ALICE, "bob": "PHID-USER-gjsswwcaxvzc2p3qhkkk",
    "carol": "PHID-USER-qtho2qargwhzuh5wzjaj", "dave": "PHID-USER-5fhrwkaff4cbtd44svtw",
    "zybo": "PHID-USER-umwveyfi36lvnwlcz4lv", "pmenzel": "PHID-USER-76piaebpqirkseojy5wa",
    "waqar.ahmed": "PHID-USER-jhr2xmsrwr3pczuu2b6p",
    "mferreiro": "PHID-USER-vy7dwaball6sxllpe6no",
    "RuslanSemchenko": "PHID-USER-au5ul46vgfzwdrppebg4",
    "parker": "PHID-USER-utlzagkd5frtc7a4dx7i", "schopin": "PHID-USER-vlx53dke3srgc7ldqzun",
    "iholmes": "PHID-USER-3ucy5iajyhcclu5bwjaw", "admin": ADMIN,
}
SUBSCRIBERS = {
    "PHID-DREV-paritymozphab03": [name for name in USERS if name != "admin"],
    "PHID-DREV-paritysecure00": ["admin", "bob"],
    "PHID-DREV-edjtusnk22iepdwjfktk": ["bob", "carol", "dave", "zybo", "pmenzel"],
}


def subscribers_sql():
    sql = ""
    for revision, names in SUBSCRIBERS.items():
        for name in names:
            user = USERS[name]
            sql += ("INSERT IGNORE INTO phabricator_differential.edge (src, type, dst, "
                    f"dateCreated, seq, dataID) VALUES ({quote(revision)}, 21, {quote(user)}, "
                    f"{EPOCH}, 0, NULL);\n"
                    "INSERT IGNORE INTO phabricator_user.edge (src, type, dst, dateCreated, seq, "
                    f"dataID) VALUES ({quote(user)}, 22, {quote(revision)}, {EPOCH}, 0, NULL);\n")
    return sql


def main():
    rows = ",\n".join(
        f"({quote(phid)}, {quote(INDEX)}, {quote(json.dumps(value, separators=(',', ':')))})"
        for phid, value in STATUSES.items())
    sql = ("INSERT INTO phabricator_differential.differential_customfieldstorage "
           "(objectPHID, fieldIndex, fieldValue) VALUES\n" + rows +
           "\nON DUPLICATE KEY UPDATE fieldValue = VALUES(fieldValue);\n")
    sql += drafts_sql()
    sql += similar_sql()
    sql += preferences_sql()
    sql += flags_sql()
    sql += uplift_sql()
    sql += subscribers_sql()
    subprocess.run(["docker", "exec", "-i", DB, "mysql", "-uroot", "-ppassword"],
                   input=sql, capture_output=True, text=True, check=True)
    print(f"{len(STATUSES)} merge conflict statuses and {len(DRAFTS)} draft inline "
          "comments stored, the \"Similar\" revisions set")


if __name__ == "__main__":
    main()
