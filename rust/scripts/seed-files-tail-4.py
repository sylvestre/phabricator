#!/usr/bin/env python3
"""Seeds a parity copy for page-compare's `files-tail-4` lists
(`wip/files-tail-4`): a file whose timeline has the view policy and
subscriber changes PHP's edit form writes, and attachments of files which
no longer exist (temporary files the collector deleted, whose attachment
rows stay, as the development data has on its repositories).

- F9401 (`edits.txt`, alice's, visible to her alone as drops are) is
  edited through PHP's own form as alice: visible to all users, then to
  administrators, then to all users again; bob subscribed, then
  unsubscribed; renamed;
- R2 (Parity Git, which everyone sees) gets the attachment of
  `PHID-FILE-tail4missing000001` (attached) and of
  `PHID-FILE-tail4missing000002` (referenced), files which don't exist.

    eval "$(rust/scripts/parity-copy.sh env fab70)"
    rust/scripts/seed-files-tail-4.py

Run it on a fresh copy, then `--viewer-pages files-tail-4` as alice and
admin (and `files-tail-4-anonymous` as a visitor of a public copy, which
needs no seed).
"""

import os
import re
import subprocess
import urllib.parse

PROXY = os.environ["PHAB_COMPARE_PROXY"]
DB = os.environ["PHAB_COMPARE_DB"]
ALICE_PHSID = os.environ["PARITY_ALICE_PHSID"]
STACK = "http://phabricator.test"

ALICE = "PHID-USER-smtgbo5evsea6efnaz7m"
BOB = "PHID-USER-gjsswwcaxvzc2p3qhkkk"
R2 = "PHID-REPO-paritygit000000"


def mysql(sql):
    subprocess.run(["docker", "exec", "-i", DB, "mysql", "-uroot", "-ppassword", "-N"],
                   input=sql, capture_output=True, text=True, check=True)


def php(path, data=None):
    """PHP's answer to alice's request (a post when `data` is given)."""
    command = ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1",
               "-b", f"phsid={ALICE_PHSID}", "-o", "/dev/stdout", "-w", "\n%{http_code}"]
    if data is not None:
        command += ["--data-binary", "@-"]
    done = subprocess.run(command + [f"{STACK}{path}"], input=data,
                          capture_output=True, text=True, check=True)
    return done.stdout


def main():
    mysql(
        "INSERT INTO phabricator_file.file_storageblob (id, data, dateCreated, dateModified) "
        "VALUES (999401, 'edited through the form\\n', 1766900000, 1766900000);"
        "INSERT INTO phabricator_file.file (id, phid, name, mimeType, byteSize, storageEngine, "
        "storageFormat, storageHandle, dateCreated, dateModified, authorPHID, secretKey, "
        "contentHash, metadata, mailKey, viewPolicy, isExplicitUpload, ttl, isPartial, "
        "builtinKey, isDeleted) VALUES (9401, 'PHID-FILE-paritytail4000009401', 'edits.txt', "
        "'text/plain', 24, 'blob', 'raw', '999401', 1766900000, 1766900000, "
        f"'{ALICE}', 'paritytail4000009401', NULL, '{{}}', 'paritymail4000009401', "
        f"'{ALICE}', 1, NULL, 0, NULL, 0);"
        "INSERT INTO phabricator_file.file_attachment (objectPHID, filePHID, attacherPHID, "
        "attachmentMode, dateCreated, dateModified) VALUES "
        f"('{R2}', 'PHID-FILE-tail4missing000001', NULL, 'attach', 1766900000, 1766900000), "
        f"('{R2}', 'PHID-FILE-tail4missing000002', NULL, 'reference', 1766900001, 1766900001)")
    form = php("/file/edit/9401/")
    token = re.search(r'name="__csrf__" value="([^"]+)"', form)
    if not token:
        raise SystemExit("no CSRF token on PHP's edit form")
    token = token.group(1)
    edits = [
        ("edits.txt", "users", [], []),
        ("edits.txt", "admin", [], []),
        ("edits.txt", "users", [], []),
        ("edits.txt", "users", [BOB], []),
        ("edits.txt", "users", [], [BOB]),
        ("edited <v2>.txt", "users", [], []),
    ]
    for name, policy, subscribers, initial in edits:
        fields = [("__csrf__", token), ("__form__", "1"), ("editEngine", "true"),
                  ("name", name), ("alt", ""), ("policy.view", policy)]
        fields += [("subscriberPHIDs[]", phid) for phid in subscribers]
        fields += [("subscriberPHIDs.initial[]", phid) for phid in initial]
        answer = php("/file/edit/9401/", urllib.parse.urlencode(fields))
        if not answer.endswith("302"):
            raise SystemExit(f"PHP refused the edit {name} {policy}: {answer[-300:]}")
    print("F9401 edited; R2 has the attachments of two missing files")


if __name__ == "__main__":
    main()
