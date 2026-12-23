#!/usr/bin/env python3
"""Census of the fallbacks real data triggers: asks the Rust service of a
parity copy for every object it draws in the Phabricator style, as several
viewers, and counts the pages it hands to PHP, by reason.

    eval "$(rust/scripts/parity-copy.sh env fab60)"
    rust/scripts/fallback-sweep.py [--viewers alice,admin,emilio,valentin]
        [--tsv <file>] [--jobs 8] [--only <regex>] [--file-ajax]

The objects come from the copy's database (`PHAB_COMPARE_DB`): every
revision (`/D<id>`, each of its diffs `?id=`, a comparison of its first
and last diffs `?vs=`, `/D<id>/new/`, its inline comment and path pages),
every diff and changeset, every commit, user (profile, revisions,
commits), project (its pages and its tag), file, Herald rule and
transcript, repository (home, browse, history, branches, tags, manage),
Harbormaster buildable, the change details of edited summaries and test
plans, the history of edited comments, every feed story, and the main
lists; then the pages real users reach from those (`widened()`: changeset
comparisons and raw files, the pages of Git working copies and of their
commits and paths, Herald transcripts' side pages, users' activity log
entries, "Manage" pages and profile links). Each is asked of the Rust service directly (`PHAB_COMPARE_RUST`),
from the copy's nginx container (`PHAB_COMPARE_NGINX`) as nginx asks it
with `phab_ui=rust`, so PHP isn't needed: an answer with
`X-Phab-Style: phabricator` is Rust's page; a `421` names its reason in
`X-Phab-Fallback`; anything else (a redirect, a raw download) is Rust's
answer too.

`--viewers` takes user names, and `anonymous` for a logged-out visitor
(of a public install: `seed-public-install.sh` first). Only GET requests
are sent. The sessions of the viewers are minted on the
copy (`PHAB_COMPARE_PHP`, as `parity-copy.sh` does for alice and admin),
and PHP draws one page first, so the favicon PHP composes once per install
is cached (`cache_general`), as it is in production: without it, every
page of a fresh copy falls back for that reason alone.

`--file-ajax` adds the Ajax requests the Diffusion file pages send (the
blame of the source view, each engine's `document/` of "View Options"),
as Rust's page of each file at a branch tip names them for the first
viewer, posted as `JX.Request` posts them.

`--cold-caches` first deletes, on the copy, the caches PHP fills as it
draws pages and which Rust reads: the line maps of inline comments
(`diffadjust.v1`), the contexts of inline comments (`phabricator:inline`)
and the markup cache. Objects created once PHP no longer draws their pages
have none: the census then counts what Rust does alone. It refuses to run
on the shared database.

The output is a Markdown table, reasons ranked by pages (distinct URLs),
with requests (viewer and URL) and example URLs, then the totals per
viewer; `--tsv` writes every request (viewer, URL, status, reason).
"""

import argparse
import collections
import html
import os
import random
import re
import string
import subprocess
import sys
import urllib.parse

PROXY = os.environ.get("PHAB_COMPARE_PROXY", "http://localhost:1090")
DB = os.environ.get("PHAB_COMPARE_DB", "phabricator-phabdb-1")
PHP = os.environ.get("PHAB_COMPARE_PHP", "phabricator-phabricator-1")
RUST = os.environ.get("PHAB_COMPARE_RUST", "phab-rust")
NGINX = os.environ.get("PHAB_COMPARE_NGINX", "phabricator-phabricator.test-1")
RUST_URL = RUST if RUST.startswith("http") else f"http://{RUST}:8080"
STACK = "http://phabricator.test"
HOST = "phabricator.test"

MINT = '''<?php
require_once "/app/phabricator/scripts/init/init-script.php";
foreach (array_slice($argv, 1) as $name) {
  $user = id(new PhabricatorPeopleQuery())
    ->setViewer(PhabricatorUser::getOmnipotentUser())
    ->withUsernames(array($name))
    ->executeOne();
  echo $name."\\t".id(new PhabricatorAuthSessionEngine())
    ->establishSession(PhabricatorAuthSession::TYPE_WEB, $user->getPHID(), false)."\\n";
}'''


def query(sql):
    """The rows of a query on the copy's database, as lists of strings."""
    done = subprocess.run(
        ["docker", "exec", DB, "mysql", "-uroot", "-ppassword", "-N", "-B", "-e", sql],
        capture_output=True, text=True, check=True)
    return [line.split("\t") for line in done.stdout.splitlines() if line]


def sessions(names):
    """Web sessions of the users `names`; `anonymous` is a logged-out
    visitor, with the anonymous token PHP gave them on their first page
    (`A/<token>`, as their later pages send it)."""
    token = "A/" + "".join(random.choice(string.ascii_lowercase) for _ in range(20))
    minted = {"anonymous": token} if "anonymous" in names else {}
    names = [name for name in names if name != "anonymous"]
    if not names:
        return minted
    done = subprocess.run(
        ["docker", "exec", "-i", PHP, "sh", "-c",
         "cat > /tmp/sweep-mint.php && php /tmp/sweep-mint.php " + " ".join(names)],
        input=MINT, capture_output=True, text=True, check=True)
    minted.update(line.split("\t") for line in done.stdout.splitlines() if "\t" in line)
    missing = [name for name in names if name not in minted]
    if missing:
        raise SystemExit(f"no session for {', '.join(missing)}: {done.stderr}")
    return minted


def pages():
    """Every URL of the census, grouped by kind."""
    kinds = collections.OrderedDict()
    kinds["lists"] = [
        "/", "/home/", "/differential/", "/differential/query/all/",
        "/differential/query/active/", "/differential/query/authored/", "/people/",
        "/people/query/all/", "/project/", "/project/query/all/", "/feed/",
        "/feed/query/all/", "/herald/", "/herald/query/all/", "/herald/transcript/",
        "/diffusion/", "/diffusion/query/all/", "/diffusion/commit/",
        "/diffusion/commit/query/all/", "/diffusion/identity/", "/file/",
        "/file/query/all/", "/notification/", "/flag/", "/harbormaster/",
        "/harbormaster/plan/", "/dashboard/", "/applications/", "/conduit/",
        "/settings/", "/transactions/editengine/", "/people/logs/", "/mail/",
    ]
    revisions = query(
        "SELECT r.id, GROUP_CONCAT(d.id ORDER BY d.id) "
        "FROM phabricator_differential.differential_revision r "
        "LEFT JOIN phabricator_differential.differential_diff d ON d.revisionID = r.id "
        "GROUP BY r.id ORDER BY r.id")
    kinds["revision"] = [f"/D{rev}" for rev, _ in revisions]
    kinds["revision ?id="] = []
    kinds["revision ?vs="] = []
    for rev, diffs in revisions:
        diffs = [d for d in (diffs or "").split(",") if d and d != "NULL"]
        kinds["revision ?id="] += [f"/D{rev}?id={d}" for d in diffs[:-1]]
        if len(diffs) > 1:
            kinds["revision ?vs="].append(f"/D{rev}?vs={diffs[0]}&id={diffs[-1]}")
    kinds["revision new"] = [f"/D{rev}/new/" for rev, _ in revisions]
    kinds["revision inlines, paths"] = [
        f"/differential/revision/{page}/{rev}/" for rev, _ in revisions
        for page in ("inlines", "paths")]
    kinds["diff"] = [f"/differential/diff/{d}/" for (d,) in query(
        "SELECT id FROM phabricator_differential.differential_diff ORDER BY id")]
    kinds["changeset"] = [f"/differential/changeset/?ref={c}" for (c,) in query(
        "SELECT id FROM phabricator_differential.differential_changeset ORDER BY id")]
    commits = query(
        "SELECT r.id, r.callsign, c.commitIdentifier "
        "FROM phabricator_repository.repository_commit c "
        "JOIN phabricator_repository.repository r ON r.id = c.repositoryID ORDER BY c.id")
    kinds["commit"] = []
    for repo, callsign, identifier in commits:
        kinds["commit"].append(f"/R{repo}:{identifier}")
        if callsign and callsign != "NULL":
            kinds["commit"].append(f"/r{callsign}{identifier}")
        kinds["commit"].append(f"/diffusion/{repo}/commit/{identifier}/")
    users = query("SELECT id, userName FROM phabricator_user.user ORDER BY id")
    kinds["user"] = [page for uid, name in users for page in (
        f"/p/{name}/", f"/people/revisions/{uid}/", f"/people/commits/{uid}/")]
    projects = query(
        "SELECT p.id, (SELECT s.slug FROM phabricator_project.project_slug s "
        "WHERE s.projectPHID = p.phid ORDER BY s.id LIMIT 1) "
        "FROM phabricator_project.project p ORDER BY p.id")
    kinds["project"] = []
    for pid, slug in projects:
        kinds["project"] += [f"/project/{page}/{pid}/" for page in (
            "view", "profile", "members", "subprojects", "manage")]
        if slug and slug != "NULL":
            kinds["project"].append(f"/tag/{slug}/")
    kinds["file"] = [page for fid, phid in query(
        "SELECT id, phid FROM phabricator_file.file ORDER BY id")
        for page in (f"/F{fid}", f"/file/info/{phid}/")]
    kinds["herald rule"] = [f"/H{h}" for (h,) in query(
        "SELECT id FROM phabricator_herald.herald_rule ORDER BY id")]
    kinds["herald transcript"] = [f"/herald/transcript/{t}/" for (t,) in query(
        "SELECT id FROM phabricator_herald.herald_transcript ORDER BY id DESC LIMIT 60")]
    kinds["repository"] = [
        f"/diffusion/{repo}/{page}" for (repo,) in query(
            "SELECT id FROM phabricator_repository.repository ORDER BY id")
        for page in ("", "browse/", "history/", "branches/", "tags/", "manage/")]
    kinds["buildable"] = [f"/B{b}" for (b,) in query(
        "SELECT id FROM phabricator_harbormaster.harbormaster_buildable ORDER BY id")]
    # The change details of edited summaries and test plans, and the
    # history of edited comments.
    kinds["transaction detail"] = [f"/transactions/detail/{phid}/" for (phid,) in query(
        "SELECT phid FROM phabricator_differential.differential_transaction "
        "WHERE transactionType IN ('differential.revision.summary', "
        "'differential.revision.testplan') AND oldValue NOT IN ('null', '\"\"') ORDER BY id")]
    kinds["comment history"] = [f"/transactions/history/{phid}/" for (phid,) in query(
        "SELECT DISTINCT transactionPHID FROM "
        "phabricator_differential.differential_transaction_comment "
        "WHERE commentVersion > 1 AND transactionPHID IS NOT NULL")]
    kinds["feed story"] = [f"/feed/{key}/" for (key,) in query(
        "SELECT chronologicalKey FROM phabricator_feed.feed_storydata ORDER BY id")]
    widened(kinds, revisions, users)
    return kinds


def git(path, *args):
    """The lines `git` prints in the working copy `path` of PHP's
    container, none when it fails (no working copy)."""
    done = subprocess.run(["docker", "exec", PHP, "git", "-C", path, *args],
                          capture_output=True, text=True, check=False)
    return [line for line in done.stdout.splitlines() if line] if done.returncode == 0 else []


def branch_component(branch):
    """`phutil_escape_uri_path_component()`: encoded twice, slashes too."""
    return urllib.parse.quote(urllib.parse.quote(branch, safe=""), safe="")


def path_component(path):
    """A path as `generateURI()` writes it: `;` and `$` doubled, then
    `phutil_escape_uri()` (slashes kept)."""
    return urllib.parse.quote(path.replace(";", ";;").replace("$", "$$"), safe="/")


def widened(kinds, revisions, users):
    """The pages real users reach from the census's pages: comparisons of
    changesets and their raw files (the revision's "View Options"), the
    pages of each Git working copy (every branch's history and browse
    pages, the history and browse page of every path, each commit by its
    hash, its raw diff, and the change and browse pages of the files it
    changed), the side pages of Herald transcripts (the latest of each
    object, whose rules are the install's), the activity log entries and
    "Manage" pages of users, and what a user's profile links to (their
    review queue, feed, projects and calendar)."""
    # `DifferentialRevisionViewController` pairs the changesets of `?vs=`
    # by path: `<id>/<vs id>` (approximated by file name).
    kinds["changeset comparison"] = []
    for _, diffs in revisions:
        diffs = [d for d in (diffs or "").split(",") if d and d != "NULL"]
        if len(diffs) < 2:
            continue
        kinds["changeset comparison"] += [
            f"/differential/changeset/?ref={right}/{left}" for right, left in query(
                "SELECT r.id, l.id FROM phabricator_differential.differential_changeset r "
                "JOIN phabricator_differential.differential_changeset l "
                f"ON l.filename = r.filename AND l.diffID = {int(diffs[0])} "
                f"WHERE r.diffID = {int(diffs[-1])} ORDER BY r.id")]
    kinds["changeset raw file"] = [
        f"/differential/changeset/?view={side}&ref={c}"
        for c, change in query(
            "SELECT id, changeType FROM phabricator_differential.differential_changeset "
            "ORDER BY id")
        for side, skipped in (("old", ("1",)), ("new", ("3", "7")))
        if change not in skipped]
    kinds["working copy"] = []
    kinds["working copy commit"] = []
    kinds["path history, browse"] = []
    kinds["commit change"] = []
    for repo, path in query(
            "SELECT id, localPath FROM phabricator_repository.repository "
            "WHERE versionControlSystem = 'git' ORDER BY id"):
        head = git(path, "symbolic-ref", "--short", "HEAD")
        if not head:
            continue
        head = head[0]
        branches = [b.lstrip("* ").strip() for b in git(path, "branch")]
        kinds["working copy"] += [
            f"/diffusion/{repo}/{page}/{branch}/" for branch in branches
            for page in ("history", "browse")]
        # Every file at the tip of each branch (`browse/<branch>/<file>`).
        kinds["file at a branch tip"] = kinds.get("file at a branch tip", []) + [
            f"/diffusion/{repo}/browse/{branch_component(branch)}/{path_component(name)}"
            for branch in branches
            for name in git(path, "ls-tree", "-r", "--name-only", branch)]
        kinds["path history, browse"] += [
            f"/diffusion/{repo}/{page}/{branch_component(head)}/{path_component(name)}"
            for name in git(
                path, "ls-tree", "-r", "-t", "--name-only", "HEAD")
            for page in ("history", "browse")]
        for commit in git(path, "log", "--all", "--format=%H"):
            kinds["working copy commit"] += [
                f"/R{repo}:{commit}", f"/diffusion/{repo}/commit/{commit}/?diff=1"]
            kinds["commit change"] += [
                f"/diffusion/{repo}/{page}/{branch_component(head)}/{path_component(name)};{commit}"
                for name in git(path, "show", "--name-only", "--format=", commit)
                for page in ("change", "browse")]
    # `HeraldTranscriptController`'s side navigation.
    kinds["herald transcript views"] = [
        f"/herald/transcript/{t}/{view}" for (t,) in query(
            "SELECT MAX(id) FROM phabricator_herald.herald_transcript "
            "WHERE garbageCollected = 0 GROUP BY objectPHID ORDER BY 1")
        for view in ("", "fields/", "xactions/", "profile/")]
    kinds["user activity"] = [f"/people/logs/{log}/" for (log,) in query(
        "SELECT id FROM phabricator_user.user_log ORDER BY id")]
    kinds["user activity"] += [f"/people/manage/{uid}/" for uid, _ in users]
    phids = dict(query("SELECT id, phid FROM phabricator_user.user"))
    # `PhabricatorUserReviewQueueField` and the profile's links.
    kinds["user links"] = [page for uid, name in users for page in (
        f"/differential/?responsiblePHIDs%5B0%5D={phids[uid]}"
        "&statuses%5B0%5D=open()&order=newest&bucket=action",
        f"/feed/?userPHIDs={phids[uid]}",
        f"/project/?member={phids[uid]}",
        f"/calendar/?invited={name}")]


# Run in the copy's nginx container for each request (`id cookie path`):
# prints the id, the status, the reason of Rust's answer and whether it is
# in the Phabricator style (`X-Phab-Style`).
ASK = (
    'if [ "$4" = - ]; then d=""; else d="--data-raw $4"; fi; '
    'h=$(curl -s -o /dev/null -D - --max-time 120 -H "Host: %s" -b "$2" $d "%s$3"); '
    's=$(printf "%%s" "$h" | head -n 1 | cut -d " " -f 2); '
    'r=$(printf "%%s" "$h" | grep -i "^x-phab-fallback:" | cut -d : -f 2- | tr -d "\\r" '
    '| sed "s/^ //"); y=$(printf "%%s" "$h" | grep -ic "^x-phab-style:"); '
    'printf "%%s\\t%%s\\t%%s\\t%%s\\n" "$1" "${s:-000}" "$r" "$y"'
)


def ask_rust(requests, jobs):
    """The status and the reason of Rust's answer to each `(path, phsid)`
    of `requests`: no reason when Rust drew the page (or answered without
    falling back). The requests are sent from the copy's nginx container,
    as nginx sends them (through the proxy, the `Host` header would be
    the service's)."""
    lines = "".join(f"{index} phsid={phsid} {path} {data}\n"
                    for index, (path, phsid, data) in enumerate(
                        request if len(request) == 3 else (*request, "-")
                        for request in requests))
    done = subprocess.run(
        ["docker", "exec", "-i", NGINX, "xargs", "-P", str(jobs), "-n", "4", "sh", "-c",
         ASK % (HOST, RUST_URL), "_"],
        input=lines, capture_output=True, text=True, errors="replace", check=True)
    answers = {}
    for line in done.stdout.splitlines():
        index, status, reason, styled = (line.split("\t") + ["", "", ""])[:4]
        reason = reason or None
        if status == "421" and reason is None:
            reason = "(421 without a reason)"
        if status == "000":
            reason = "(no answer)"
        elif status.startswith("5") and reason is None and styled in ("", "0"):
            # A 5xx in the Phabricator style is PHP's error page, drawn by
            # Rust (an exception PHP doesn't handle).
            reason = f"(Rust failed: {status})"
        answers[int(index)] = (status, reason)
    return [answers.get(index, ("000", "(no answer)")) for index in range(len(requests))]


def file_ajax(urls, phsid):
    """The Ajax requests the file pages among `urls` send as they load and
    as their "View Options" switch engines: the blame of the source view
    (`blame/`) and each engine's `document/` (`engineURI`), as Rust's page
    names them for the viewer `phsid`, posted as `JX.Request` posts them
    (`__ajax__`, `__metablock__`). Each page visit stores the file, as
    PHP's does."""
    found = []
    for url in urls:
        done = subprocess.run(
            ["docker", "exec", NGINX, "curl", "-s", "--max-time", "120", "-H",
             f"Host: {HOST}", "-b", f"phsid={phsid}", RUST_URL + url],
            capture_output=True, text=True, errors="replace", check=False)
        body = html.unescape(done.stdout).replace("\\/", "/")
        uris = re.findall(r'"engineURI":"([^"]+)"', body)
        uris += [uri for uri in re.findall(r'"uri":"([^"]+)"', body) if "/blame/" in uri]
        found += [uri for uri in dict.fromkeys(uris) if uri not in found]
    return found


AJAX_DATA = "__ajax__=true&__metablock__=1"


def cold_caches():
    if DB == "phabricator-phabdb-1":
        raise SystemExit("--cold-caches only runs on a parity copy")
    query("DELETE FROM phabricator_cache.cache_general WHERE cacheKey LIKE 'diffadjust.%' "
          "OR cacheKey LIKE 'phabricator:inline%'; "
          "DELETE FROM phabricator_cache.cache_markupcache")


def warm_favicon(phsid):
    cookie = ["-b", f"phsid={phsid}"] if phsid else []
    subprocess.run(["curl", "-s", "-o", "/dev/null", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1"]
                   + cookie + [STACK + "/"], check=False)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--viewers", default="alice,admin,emilio,valentin")
    parser.add_argument("--tsv")
    parser.add_argument("--jobs", type=int, default=8)
    parser.add_argument("--only", help="only the URLs matching this regex")
    parser.add_argument("--file-ajax", action="store_true",
                        help="also post the Ajax requests of the file pages "
                        "(blame, each engine's document)")
    parser.add_argument("--cold-caches", action="store_true",
                        help="delete the caches PHP fills as it draws pages first")
    args = parser.parse_args()
    viewers = args.viewers.split(",")
    minted = sessions(viewers)
    if args.cold_caches:
        cold_caches()
    warm_favicon(next(iter(minted.values())))
    kinds = pages()
    urls = [(kind, url) for kind, listed in kinds.items() for url in listed
            if not args.only or re.search(args.only, url)]
    if args.file_ajax:
        first = next(viewer for viewer in viewers if viewer != "anonymous") \
            if any(viewer != "anonymous" for viewer in viewers) else viewers[0]
        tips = [url for kind, url in urls if kind == "file at a branch tip"]
        urls += [("file page Ajax", uri) for uri in file_ajax(tips, minted[first])]
    jobs = [(viewer, kind, url) for viewer in viewers for kind, url in urls]
    print(f"{len(urls)} URLs, {len(jobs)} requests", file=sys.stderr)
    answers = ask_rust(
        [(url, minted[viewer], AJAX_DATA if kind == "file page Ajax" else "-")
         for viewer, kind, url in jobs], args.jobs)
    results = [(viewer, kind, url, status, reason)
               for (viewer, kind, url), (status, reason) in zip(jobs, answers)]
    if args.tsv:
        with open(args.tsv, "w") as out:
            for viewer, kind, url, status, reason in results:
                out.write(f"{viewer}\t{kind}\t{url}\t{status}\t{reason or ''}\n")
    by_reason = collections.defaultdict(lambda: [set(), 0, collections.Counter()])
    for viewer, kind, url, status, reason in results:
        if reason:
            entry = by_reason[reason]
            entry[0].add(url)
            entry[1] += 1
            entry[2][kind] += 1
    print("| Reason | Pages | Requests | Kinds | Examples |")
    print("|---|---|---|---|---|")
    for reason, (urls_hit, count, kinds_hit) in sorted(
            by_reason.items(), key=lambda item: (-len(item[1][0]), -item[1][1], item[0])):
        examples = ", ".join(f"`{u}`" for u in sorted(urls_hit, key=natural)[:3])
        kinds_text = ", ".join(k for k, _ in kinds_hit.most_common(3))
        print(f"| {reason} | {len(urls_hit)} | {count} | {kinds_text} | {examples} |")
    print()
    print("| Viewer | Requests | Rust | PHP |")
    print("|---|---|---|---|")
    for viewer in viewers:
        mine = [r for r in results if r[0] == viewer]
        fell = sum(1 for r in mine if r[4])
        print(f"| {viewer} | {len(mine)} | {len(mine) - fell} | {fell} |")
    fell_urls = {r[2] for r in results if r[4]}
    print(f"\n{len(urls)} URLs, {len(fell_urls)} fall back for at least one viewer; "
          f"{len(results)} requests, {sum(1 for r in results if r[4])} fall back.")


def natural(url):
    return [int(part) if part.isdigit() else part for part in re.split(r"(\d+)", url)]


if __name__ == "__main__":
    main()
