#!/usr/bin/env python3
"""Fetches the 50 most recently updated public revisions with comments from
phabricator.services.mozilla.com (read-only Conduit calls), with their diffs,
raw diffs, transactions and the users involved, into $MOZ_SAMPLE (default moz-sample.json)."""

import json
import os
import sys
import time
import urllib.parse
import urllib.request

API = "https://phabricator.services.mozilla.com/api/"
TOKEN = json.load(open(os.path.expanduser("~/.arcrc")))["hosts"][API]["token"]
WANTED = int(sys.argv[1]) if len(sys.argv) > 1 else 50
MAX_RAW = 400_000  # bytes per diff
MAX_DIFFS = 6  # newest diffs kept per revision
OUT = os.environ.get("MOZ_SAMPLE", "moz-sample.json")


def flatten(prefix, value, out):
    if isinstance(value, dict):
        for k, v in value.items():
            flatten(f"{prefix}[{k}]", v, out)
    elif isinstance(value, list):
        for i, v in enumerate(value):
            flatten(f"{prefix}[{i}]", v, out)
    else:
        out.append((prefix, value))


def call(method, **params):
    fields = [("api.token", TOKEN)]
    for k, v in params.items():
        flatten(k, v, fields)
    data = urllib.parse.urlencode(fields).encode()
    for attempt in range(4):
        try:
            with urllib.request.urlopen(API + method, data, timeout=60) as r:
                body = json.load(r)
            break
        except Exception as e:  # noqa: BLE001
            if attempt == 3:
                raise
            print(f"  retry {method}: {e}", file=sys.stderr)
            time.sleep(3)
    if body.get("error_code"):
        raise RuntimeError(f"{method}: {body['error_code']} {body['error_info']}")
    time.sleep(0.2)
    return body["result"]


def search_all(method, constraints, limit=None, **extra):
    after, out = None, []
    while True:
        params = dict(constraints=constraints, limit=100, **extra)
        if after:
            params["after"] = after
        r = call(method, **params)
        out += r["data"]
        after = r["cursor"]["after"]
        if not after or (limit and len(out) >= limit):
            return out


def main():
    picked, users, after = [], set(), None
    while len(picked) < WANTED:
        params = dict(order="updated", limit=100,
                      attachments={"reviewers": True, "subscribers": True,
                                   "projects": True})
        if after:
            params["after"] = after
        page = call("differential.revision.search", **params)
        for rev in page["data"]:
            if len(picked) >= WANTED:
                break
            if rev["fields"]["policy"]["view"] != "public":
                continue
            xactions = search_all("transaction.search", {},
                                  objectIdentifier=rev["phid"])
            if not any(x["type"] in ("comment", "inline") and x["comments"]
                       for x in xactions):
                continue
            diffs = search_all("differential.diff.search",
                               {"revisionPHIDs": [rev["phid"]]})
            diffs.sort(key=lambda d: d["id"])
            diffs = diffs[-MAX_DIFFS:]
            raws, too_big = {}, False
            for d in diffs:
                raw = call("differential.getrawdiff", diffID=d["id"])
                if len(raw) > MAX_RAW:
                    too_big = True
                    break
                raws[d["id"]] = raw
            if too_big:
                print(f"skip D{rev['id']}: diff too big", file=sys.stderr)
                continue
            picked.append({"revision": rev, "diffs": diffs, "raw": raws,
                           "transactions": xactions})
            users.add(rev["fields"]["authorPHID"])
            for x in xactions:
                users.add(x["authorPHID"])
            for r in rev["attachments"]["reviewers"]["reviewers"]:
                users.add(r["reviewerPHID"])
            print(f"D{rev['id']}: {len(diffs)} diffs, {len(xactions)} "
                  f"transactions ({len(picked)}/{WANTED})", file=sys.stderr)
        after = page["cursor"]["after"]
        if not after:
            break
    phids = sorted(users)
    names = {}
    for i in range(0, len(phids), 100):
        names.update(call("phid.query", phids=phids[i:i + 100]))
    user_phids = [p for p in phids if p.startswith("PHID-USER-")]
    people = []
    for i in range(0, len(user_phids), 100):
        people += call("user.search", constraints={"phids": user_phids[i:i + 100]},
                       limit=100)["data"]
    json.dump({"revisions": picked, "handles": names, "users": people},
              open(OUT, "w"))
    print(f"wrote {OUT}: {len(picked)} revisions, {len(people)} users",
          file=sys.stderr)


main()
