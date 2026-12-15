#!/usr/bin/env python3
"""Creates Herald webhooks on a copy of the development stack, through
PHP's own forms as admin, for the webhook pages `page-compare.py` lists
(`WEBHOOK_PAGES`): the development data has none.

    eval "$(rust/scripts/parity-copy.sh env fab50)"
    rust/scripts/seed-dev-webhooks.py

On a fresh copy it makes webhooks 1 (enabled, then renamed), 2 (a firehose
whose name needs escaping, visible to the public) and 3 (disabled, which
any user may edit), and test requests 4 (about webhook 1) and 5 (about
D1). The firehose queues requests about the other webhooks' edits (1 to
3, then 6). The addresses are documentation addresses PHP accepts; the
copy's daemons fail to reach them.
"""

import os
import re
import subprocess

PROXY = os.environ["PHAB_COMPARE_PROXY"]
PHSID = os.environ["PARITY_ADMIN_PHSID"]
STACK = "http://phabricator.test"


def curl(path, fields=None):
    """PHP's answer (headers and page) to a GET, or to a post of `fields`."""
    command = ["curl", "-s", "-D", "-", "-x", PROXY, "-b", f"phsid={PHSID}",
               "-H", "X-Phab-Skip-Rust: 1"]
    for name, value in fields or []:
        command += ["--data-urlencode", f"{name}={value}"]
    return subprocess.run(command + [STACK + path], capture_output=True, text=True,
                          check=True).stdout


def post(path, fields):
    """Posts a form with the session's CSRF token, and prints where PHP
    redirected (its errors otherwise)."""
    csrf = re.search(r'name="__csrf__" value="([^"]+)"', curl(path)).group(1)
    out = curl(path, [("__csrf__", csrf), ("__form__", "1")] + fields)
    location = re.search(r"(?im)^location: (.*)$", out)
    if not location:
        raise SystemExit(f"{path}: {re.findall(r'phui-info-view-body\">(.*?)</div>', out)}")
    print(path, "->", location.group(1).strip())


def edit(path, name, uri, status, view, edit_policy):
    post(path, [("editEngine", "true"), ("name", name), ("uri", uri), ("status", status),
                ("policy.view", view), ("policy.edit", edit_policy)])


edit("/herald/webhook/edit/", "Hook One", "http://93.184.215.14/one", "enabled", "users",
     "admin")
edit("/herald/webhook/edit/", "Hook <Two> & co", "http://93.184.215.14/two?x=1&y=2",
     "firehose", "public", "admin")
edit("/herald/webhook/edit/", "Hook Three", "http://93.184.215.14/three", "disabled",
     "users", "users")
edit("/herald/webhook/edit/1/", "Hook One renamed", "http://93.184.215.14/one", "enabled",
     "users", "admin")
post("/herald/webhook/test/1/", [("object", "")])
post("/herald/webhook/test/1/", [("object", "D1")])
