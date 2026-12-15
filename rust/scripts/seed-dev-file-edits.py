#!/usr/bin/env python3
"""Uploads files through PHP's drag and drop and edits them through PHP's
edit form, as the owner of a web session, and prints their IDs: the files
with a timeline of `page-compare.py` (`FILE_TIMELINE_PAGES`). Each file
gets the transactions its name says. Then, with `<api-token>`, a comment
on D1 references the first two files and PHP's attach dialog attaches the
second: the detach dialogs of `parity/ajax/file-detach.json`
(`{file:145}` and `{file:146}` on a fresh copy).

    rust/scripts/seed-dev-file-edits.py <phsid> <api-token>

`PHAB_COMPARE_PROXY` names another stack, as in `page-compare.py`.
"""
import json
import os
import re
import subprocess
import sys
import urllib.parse

PROXY = os.environ.get("PHAB_COMPARE_PROXY", "http://localhost:1090")
STACK = "http://phabricator.test"

# The files: their name, text, then the edits (name, alternate text) PHP's
# form saves one after the other.
FILES = [
    ("renamed.txt", "renamed once\n", [("renamed <v2>.txt", "")]),
    ("alt.txt", "alternate text\n",
     [("alt.txt", "first \"alt\""), ("alt.txt", "second"), ("alt.txt", "")]),
    ("both.txt", "both\n", [("both-v2.txt", "café & co")]),
]


def curl(phsid, path, *arguments, data=None):
    command = ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1",
               "-b", f"phsid={phsid}", *arguments]
    if data is not None:
        command += ["--data-binary", "@-"]
    return subprocess.run(command + [f"{STACK}{path}"], input=data,
                          capture_output=True, check=True).stdout.decode()


def csrf(phsid):
    page = curl(phsid, "/file/upload/")
    return re.search(r'name="__csrf__" value="([^"]+)"', page).group(1)


def main():
    phsid = sys.argv[1]
    token = csrf(phsid)
    ids = []
    for name, text, edits in FILES:
        query = urllib.parse.urlencode(
            {"name": name, "viewPolicy": "users", "__upload__": "1", "__ajax__": "true"})
        answer = curl(phsid, f"/file/dropupload/?{query}",
                      "-H", f"X-Phabricator-Csrf: {token}",
                      "-H", "Content-Type: text/plain", data=text.encode())
        file_id = json.loads(answer.removeprefix("for (;;);"))["payload"]["id"]
        for new_name, alt in edits:
            form = urllib.parse.urlencode({
                "__form__": "1", "__csrf__": token, "editEngine": "true",
                "name": new_name, "alt": alt, "policy.view": "users"})
            curl(phsid, f"/file/edit/{file_id}/",
                 "-H", "Content-Type: application/x-www-form-urlencoded",
                 data=form.encode())
        print(f"F{file_id}: {name}")
        ids.append(file_id)
    # A comment referencing two files on D1, then the second attached.
    revision = conduit(sys.argv[2], "differential.revision.edit", {
        "objectIdentifier": "D1",
        "transactions[0][type]": "comment",
        "transactions[0][value]": f"See {{F{ids[0]}}} and {{F{ids[1]}}}.",
    })["object"]["phid"]
    info = conduit(sys.argv[2], "file.search", {"constraints[ids][0]": ids[1]})
    file_phid = info["data"][0]["phid"]
    form = urllib.parse.urlencode({
        "__form__": "1", "__csrf__": token, "__dialog__": "1", "confirm": "1"})
    curl(phsid, f"/file/ui/curtain/attach/{revision}/{file_phid}/",
         "-H", "Content-Type: application/x-www-form-urlencoded",
         data=form.encode())
    print(f"D1 references F{ids[0]} and has F{ids[1]} attached")


def conduit(api_token, method, parameters):
    """The result of a Conduit call to PHP."""
    body = urllib.parse.urlencode({"api.token": api_token, **parameters})
    answer = json.loads(curl("", f"/api/{method}", data=body.encode()))
    if answer.get("error_code"):
        raise SystemExit(f"{method}: {answer['error_info']}")
    return answer["result"]


if __name__ == "__main__":
    main()
