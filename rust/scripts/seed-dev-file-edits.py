#!/usr/bin/env python3
"""Uploads files through PHP's drag and drop and edits them through PHP's
edit form, as the owner of a web session, and prints their IDs: the files
with a timeline of `page-compare.py` (`FILE_TIMELINE_PAGES`). Each file
gets the transactions its name says.

    rust/scripts/seed-dev-file-edits.py <phsid>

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


if __name__ == "__main__":
    main()
