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
comparisons and raw files, the revisions' raw diffs, every comparison of
their history tables and each diff's changeset list, the pages of Git working copies and of their
commits and paths, Herald transcripts' side pages, users' activity log
entries, "Manage" pages and profile links), and Harbormaster's own pages
(`harbormaster()`: lists, plans and their behavior dialogs, steps, builds
and their commands, buildables, unit results, logs). Each is asked of the Rust service directly (`PHAB_COMPARE_RUST`),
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

`--ajax` asks instead what a reviewer's browser asks on the revision
pages (`ajax_requests()`): the Ajax loads of every changeset of each
revision's diffs (side by side and unified, the comparisons of `?vs=`,
then "Show Context" with the ranges the first answers offer), the
timeline's "Show Older", the hovercards of the revision and its author,
the remarkup previews and the transaction dialogs, then the view options a
reviewer picks (highlighting, encoding, renderer, hiding) and the comment
form's preview, which save the viewer's view state and comment draft: a
copy only. These are posts with the viewer's CSRF token (from PHP's `/D1`), as
`JX.Request` sends them.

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
import json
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
    harbormaster(kinds)
    return kinds


def harbormaster(kinds):
    """Harbormaster's pages for every object of the copy
    (`PhabricatorHarbormasterApplication::getRoutes()`): each plan (its
    page, edit form, behaviors' and run dialogs, the step list), each
    step (its page, edit form, deletion dialog), each build (its page and
    its runs, each command's dialog), each buildable's commands, each log
    (its page, a line range, its fragments and download), the unit and
    lint pages of each buildable, and the lists with their builtin
    queries. Only GETs: the dialogs of commands are drawn, not posted."""
    hm = "phabricator_harbormaster"
    kinds["harbormaster lists"] = [
        "/harbormaster/query/all/", "/harbormaster/build/", "/harbormaster/build/query/all/",
        "/harbormaster/build/query/initiated/", "/harbormaster/build/query/waiting/",
        "/harbormaster/build/query/active/", "/harbormaster/build/query/completed/",
        "/harbormaster/build/query/failed/", "/harbormaster/plan/query/all/",
        "/harbormaster/plan/query/active/", "/harbormaster/plan/edit/",
        "/harbormaster/plan/edit/form/default/", "/harbormaster/step/add/",
        "/harbormaster/step/edit/", "/harbormaster/step/delete/"]
    plans = [p for (p,) in query(f"SELECT id FROM {hm}.harbormaster_buildplan ORDER BY id")]
    kinds["harbormaster plan"] = [page for p in plans for page in (
        f"/harbormaster/plan/{p}/", f"/harbormaster/plan/edit/{p}/",
        f"/harbormaster/plan/disable/{p}/", f"/harbormaster/plan/run/{p}/",
        f"/harbormaster/step/add/{p}/",
        f"/harbormaster/plan/behavior/{p}/hold-drafts/",
        f"/harbormaster/plan/behavior/{p}/restartable/",
        f"/harbormaster/plan/behavior/{p}/runnable/",
        f"/harbormaster/plan/behavior/{p}/buildable/",
        f"/harbormaster/plan/behavior/{p}/arc-land/",
        f"/harbormaster/step/new/{p}/HarbormasterHTTPRequestBuildStepImplementation/",
        f"/harbormaster/step/new/{p}/HarbormasterAbortOlderBuildsBuildStepImplementation/",
        f"/harbormaster/step/new/{p}/HarbormasterWaitForPreviousBuildStepImplementation/")]
    steps = [s for (s,) in query(f"SELECT id FROM {hm}.harbormaster_buildstep ORDER BY id")]
    kinds["harbormaster step"] = [page for s in steps for page in (
        f"/harbormaster/step/view/{s}/", f"/harbormaster/step/edit/{s}/",
        f"/harbormaster/step/delete/{s}/")]
    builds = query(f"SELECT id, buildGeneration FROM {hm}.harbormaster_build ORDER BY id")
    kinds["harbormaster build"] = [page for b, generation in builds for page in (
        f"/harbormaster/build/{b}/", f"/harbormaster/build/{b}/{generation}/",
        *(f"/harbormaster/build/{action}/{b}/" for action in (
            "pause", "resume", "restart", "abort")),
        f"/harbormaster/build/restart/{b}/buildable/")]
    buildables = [b for (b,) in query(
        f"SELECT id FROM {hm}.harbormaster_buildable ORDER BY id")]
    kinds["harbormaster buildable"] = [page for b in buildables for page in (
        f"/harbormaster/unit/{b}/", f"/harbormaster/lint/{b}/",
        *(f"/harbormaster/buildable/{b}/{action}/" for action in (
            "pause", "resume", "restart", "abort")))]
    kinds["harbormaster unit"] = [f"/harbormaster/unit/view/{u}/" for (u,) in query(
        f"SELECT id FROM {hm}.harbormaster_buildunitmessage ORDER BY id")]
    kinds["harbormaster log"] = [page for (log,) in query(
        f"SELECT id FROM {hm}.harbormaster_buildlog ORDER BY id") for page in (
        f"/harbormaster/log/view/{log}/", f"/harbormaster/log/view/{log}/$2-4",
        f"/harbormaster/log/view/{log}/$3", f"/harbormaster/log/render/{log}/",
        f"/harbormaster/log/render/{log}/$2-4", f"/harbormaster/log/download/{log}/")]


MENU_ITEM_TYPES = ("application", "dashboard", "divider", "editengine", "label", "link",
                   "motivator", "portal", "project")


def dashboard_pages():
    """The pages of dashboards, panels, portals and profile menus (the
    home page's, favorites', projects' and portals'), grouped by kind:
    what a user opens of them, and their edit forms (GET only)."""
    kinds = collections.OrderedDict()
    kinds["home and lists"] = [
        "/", "/home/", "/favorites/", "/dashboard/", "/dashboard/query/all/",
        "/dashboard/query/open/", "/dashboard/query/authored/", "/dashboard/panel/",
        "/dashboard/panel/query/all/", "/dashboard/panel/query/active/",
        "/dashboard/panel/query/authored/", "/portal/", "/portal/query/all/",
        "/dashboard/console/", "/dashboard/edit/", "/dashboard/panel/edit/",
        "/dashboard/panel/edit/?panelType=text", "/dashboard/panel/edit/?panelType=query",
        "/dashboard/panel/edit/?panelType=tabs", "/portal/edit/",
    ]
    kinds["menu configuration"] = [
        f"/{menu}/menu/{page}/" for menu in ("home", "favorites")
        for page in ("configure", "configure/global", "configure/custom")]
    kinds["menu item forms"] = [
        f"/{menu}/menu/new/{scope}/{kind}/" for menu in ("home", "favorites")
        for scope in ("global", "custom") for kind in MENU_ITEM_TYPES]
    menus = query(
        "SELECT c.id, c.profilePHID, c.builtinKey, c.menuItemKey, "
        "(SELECT p.id FROM phabricator_project.project p WHERE p.phid = c.profilePHID), "
        "(SELECT o.id FROM phabricator_dashboard.dashboard_portal o "
        "WHERE o.phid = c.profilePHID) "
        "FROM phabricator_search.search_profilepanelconfiguration c ORDER BY c.id")
    kinds["menu items"] = []
    for item, profile, builtin, _, project, portal in menus:
        if profile == "PHID-APPS-PhabricatorHomeApplication":
            base = "/home/menu/"
        elif profile == "PHID-APPS-PhabricatorFavoritesApplication":
            base = "/favorites/menu/"
        elif project != "NULL":
            base = f"/project/{project}/item/"
        elif portal != "NULL":
            base = f"/portal/view/{portal}/"
        else:
            continue
        kinds["menu items"] += [f"{base}view/{item}/", f"{base}edit/{item}/"]
        if builtin != "NULL":
            kinds["menu items"].append(f"{base}builtin/{builtin}/")
    kinds["project menus"] = [
        f"/project/{pid}/item/{page}/" for (pid,) in query(
            "SELECT id FROM phabricator_project.project ORDER BY id")
        for page in ("configure", "configure/global")]
    kinds["dashboard"] = [
        page for (did,) in query(
            "SELECT id FROM phabricator_dashboard.dashboard ORDER BY id")
        for page in (f"/dashboard/view/{did}/", f"/dashboard/edit/{did}/",
                     f"/dashboard/install/{did}/")]
    kinds["panel"] = [
        page for (wid,) in query(
            "SELECT id FROM phabricator_dashboard.dashboard_panel ORDER BY id")
        for page in (f"/W{wid}", f"/dashboard/panel/edit/{wid}/",
                     f"/dashboard/panel/render/{wid}/")]
    kinds["portal"] = [
        page for (oid,) in query(
            "SELECT id FROM phabricator_dashboard.dashboard_portal ORDER BY id")
        for page in (f"/portal/view/{oid}/", f"/portal/view/{oid}/configure/",
                     f"/portal/edit/{oid}/")]
    return kinds


def async_panels(urls, minted, viewers):
    """The posts the asynchronous panels of `urls` send as each viewer
    opens them (`dashboard-async-panel`, through `JX.Workflow`), read from
    PHP's pages (Rust's may be PHP's): `(viewer, kind, path, fields)`."""
    found = []
    for viewer in viewers:
        for url in urls:
            done = subprocess.run(
                ["curl", "-s", "--max-time", "120", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1",
                 "-b", f"phsid={minted[viewer]}", STACK + url],
                capture_output=True, text=True, errors="replace", check=False)
            for data in re.findall(r'data-javelin-init-data="([^"]*)"', done.stdout):
                behaviors = json.loads(html.unescape(data))
                if not isinstance(behaviors, dict):
                    continue
                for panel in behaviors.get("dashboard-async-panel", []):
                    # `JX.Request` leaves nulls out; booleans are
                    # "true" and "false".
                    fields = {"__wflow__": "true",
                              "parentPanelPHIDs": ",".join(panel["parentPanelPHIDs"])}
                    for key in ("headerMode", "contextPHID", "movable", "panelKey"):
                        value = panel.get(key)
                        if value is not None:
                            fields[key] = json.dumps(value) if isinstance(value, bool) \
                                else str(value)
                    request = (viewer, "async panel", panel["uri"], fields)
                    if request not in found:
                        found.append(request)
    return found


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
    # The revision page's other links: "Download Raw Diff" of each diff
    # (which stores the patch as a file, then redirects to it), every
    # comparison the history table offers (each diff against the latest,
    # and against the one before it), and each diff's changeset list.
    kinds["revision download"] = []
    kinds["revision ?vs= pairs"] = []
    for rev, diffs in revisions:
        diffs = [d for d in (diffs or "").split(",") if d and d != "NULL"]
        if not diffs:
            continue
        kinds["revision download"].append(f"/D{rev}?download=true")
        kinds["revision download"] += [f"/D{rev}?id={d}&download=true" for d in diffs[:-1]]
        pairs = {(old, diffs[-1]) for old in diffs[1:-1]}
        pairs |= {(diffs[i - 1], diffs[i]) for i in range(1, len(diffs) - 1)}
        kinds["revision ?vs= pairs"] += [f"/D{rev}?vs={a}&id={b}" for a, b in sorted(pairs)]
    kinds["diff changesets"] = [f"/differential/diff/{d}/changesets/" for (d,) in query(
        "SELECT id FROM phabricator_differential.differential_diff ORDER BY id")]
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


def ajax_requests():
    """The Ajax requests of a reviewer's browser on the revision pages, as
    `(revision, kind, path, fields)`, grouped in phases: the second phase's "Show
    Context" ranges come from the first's answers (`{ranges}`), the last
    phase saves view state. `JX.Request` adds `__ajax__`, `__metablock__`
    and the CSRF token (`ask_ajax()`)."""
    revisions = query(
        "SELECT r.id, r.phid, r.authorPHID, GROUP_CONCAT(d.id ORDER BY d.id) "
        "FROM phabricator_differential.differential_revision r "
        "JOIN phabricator_differential.differential_diff d ON d.revisionID = r.id "
        "GROUP BY r.id ORDER BY r.id")
    changesets = collections.defaultdict(list)
    for cid, diff, filename in query(
            "SELECT c.id, c.diffID, c.filename FROM phabricator_differential.differential_changeset c "
            "JOIN phabricator_differential.differential_diff d ON d.id = c.diffID "
            "WHERE d.revisionID IS NOT NULL ORDER BY c.id"):
        changesets[diff].append((cid, filename))
    first, last = [], []
    workflow = {"__wflow__": "true"}
    for rev, phid, author, diffs in revisions:
        diffs = diffs.split(",")
        latest = diffs[-1]
        for diff in diffs:
            for cid, _ in changesets[diff]:
                for device in ("2up", "1up"):
                    kind = "changeset" if diff == latest else "changeset ?id="
                    first.append((rev, f"{kind} {device}", "/differential/changeset/",
                                  {**workflow, "ref": cid, "device": device}))
        if len(diffs) > 1:
            by_name = dict((name, cid) for cid, name in changesets[diffs[0]])
            for cid, name in changesets[latest]:
                if name in by_name:
                    first.append((rev, "changeset ?vs=", "/differential/changeset/",
                                  {**workflow, "ref": f"{cid}/{by_name[name]}",
                                   "device": "2up"}))
                else:
                    first.append((rev, "changeset ?vs= -1", "/differential/changeset/",
                                  {**workflow, "ref": f"{cid}/-1", "device": "2up"}))
        # The page's order (`getSortKey()`: by path, headers first).
        ids = ",".join(str(cid) for cid, _ in sorted(
            changesets[latest], key=lambda c: (c[1].replace(".h", ".!h").encode(), c[0])))
        view = json_text({"left": latest, "right": latest, "old": ids, "new": ids})
        first.append((rev, "show older", f"/transactions/showolder/{phid}/"
                      f"?quoteTargetID=UQ0_2&quoteRef=D{rev}", {**workflow, "viewData": view}))
        # `JX.HovercardList`: one card per request, its spec in the query
        # string, keyed `<objectPHID>/<contextPHID>`.
        for card in (phid, author):
            first.append((rev, "hovercard", "/search/hovercard/?" + hovercard_query(card), {}))
        # View options (`PhabricatorChangesetViewStateEngine`), on the
        # first changeset of the latest diff: they save view state.
        if changesets[latest]:
            cid = changesets[latest][0][0]
            for option in ({"highlight": "python"}, {"highlight": "text"},
                           {"encoding": "ISO-8859-1"}, {"renderer": "1up"},
                           {"renderer": "2up"}, {"hidden": "1"}, {"hidden": "0"},
                           {"engine": "source"}, {"discard": "1"}):
                key = next(iter(option))
                last.append((rev, f"view option {key}", "/differential/changeset/",
                             {**workflow, "ref": cid, "device": "2up", **option}))
    # Long timelines: the page after the first hundred transactions.
    for rev, phid, after in query(
            "SELECT (SELECT r.id FROM phabricator_differential.differential_revision r "
            "WHERE r.phid = t.objectPHID), objectPHID, (SELECT t2.id FROM phabricator_differential.differential_transaction t2 "
            "WHERE t2.objectPHID = t.objectPHID ORDER BY t2.id DESC LIMIT 99, 1) "
            "FROM phabricator_differential.differential_transaction t GROUP BY objectPHID "
            "HAVING COUNT(*) > 100"):
        first.append((rev, "show older ?after=", f"/transactions/showolder/{phid}/?after={after}",
                      {**workflow, "viewData": "{}"}))
    # The timeline's dialogs of comments, and the previews of the
    # comment form and of inline comments.
    for rev, xphid in query(
            "SELECT r.id, c.transactionPHID "
            "FROM phabricator_differential.differential_transaction_comment c "
            "JOIN phabricator_differential.differential_revision r ON r.phid = c.revisionPHID "
            "WHERE c.transactionPHID IS NOT NULL AND c.changesetID IS NULL "
            "ORDER BY c.id DESC LIMIT 300"):
        for dialog in ("raw", "history", "quote"):
            first.append((rev, f"transaction {dialog}", f"/transactions/{dialog}/{xphid}/",
                          {**workflow}))
    for rev, _, _, _ in revisions[::max(1, len(revisions) // 60)]:
        first.append((rev, "preview", "/differential/preview/", {**workflow, "text": f"See D{rev}."}))
        # The comment form's preview, which saves the comment's draft.
        last.append((rev, "comment preview", f"/differential/revision/edit/{rev}/comment/", {
            "__form__": "1", "__preview__": "1", "draft.version": "1000000",
            "editengine.actions": "[]", "comment": f"Looks fine, see D{rev}.",
            "comment_metadata": "{}"}))
    return first, last


# The typeahead sources of the tokenizers PHP's pages show (edit and
# comment forms, search forms, remarkup's `@` and `#`, the header's search
# box), as `(class, parameters)`.
TYPEAHEADS = [
    ("PhabricatorPeopleDatasource", None),
    ("PhabricatorProjectDatasource", None),
    ("PhabricatorProjectDatasource", '{"autocomplete":1}'),
    ("PhabricatorMetaMTAMailableDatasource", None),
    ("DifferentialReviewerDatasource", None),
    ("DifferentialBlockingReviewerDatasource", None),
    ("PhabricatorProjectOrUserDatasource", None),
    ("PhabricatorPeopleUserFunctionDatasource", None),
    ("PhabricatorMetaMTAMailableFunctionDatasource", None),
    ("PhabricatorProjectMembersDatasource", None),
    ("PhabricatorViewerDatasource", None),
    ("PhabricatorSearchDatasource", None),
    ("PhabricatorProjectLogicalDatasource", None),
    ("DifferentialReviewerFunctionDatasource", None),
    ("DifferentialResponsibleDatasource", None),
    ("DiffusionRepositoryDatasource", None),
    ("DiffusionRepositoryFunctionDatasource", None),
    ("DifferentialRevisionStatusFunctionDatasource", None),
    ("DiffusionAuditorDatasource", None),
    ("PhabricatorEmojiDatasource", None),
    ("PhabricatorPeopleOwnerDatasource", None),
    ("PhabricatorProjectOrUserFunctionDatasource", None),
]


def search_requests():
    """What PHP's pages ask of the policy, subscription, search and
    typeahead applications for the copy's objects, as `(kind, path, data)`
    (`data` is `None` for a GET, else `"workflow"` or the fields of an Ajax
    post): the policy explanations of their headers' policy links, the
    subscriber lists of their curtains, the handle dialogs, as pages and
    as the dialogs of workflow requests; the hovercards of every handle
    (one card each, and a revision's with its author's as its page loads
    them); the typeahead results of each tokenizer for a few prefixes."""
    requests = []
    objects = collections.OrderedDict()
    objects["revision"] = [p for (p,) in query(
        "SELECT phid FROM phabricator_differential.differential_revision ORDER BY id")]
    objects["user"] = [p for (p,) in query("SELECT phid FROM phabricator_user.user ORDER BY id")]
    objects["project"] = [p for (p,) in query(
        "SELECT phid FROM phabricator_project.project ORDER BY id")]
    objects["repository"] = [p for (p,) in query(
        "SELECT phid FROM phabricator_repository.repository ORDER BY id")]
    objects["commit"] = [p for (p,) in query(
        "SELECT phid FROM phabricator_repository.repository_commit ORDER BY id")]
    objects["file"] = [p for (p,) in query(
        "SELECT phid FROM phabricator_file.file ORDER BY id DESC LIMIT 40")]
    objects["herald rule"] = [p for (p,) in query(
        "SELECT phid FROM phabricator_herald.herald_rule ORDER BY id")]
    objects["diff"] = [p for (p,) in query(
        "SELECT phid FROM phabricator_differential.differential_diff ORDER BY id DESC LIMIT 40")]
    capabilities = {
        "revision": ("view", "edit"), "project": ("view", "edit", "join"),
        "repository": ("view", "edit", "diffusion.push"), "file": ("view", "edit"),
        "herald rule": ("view", "edit"), "diff": ("view",), "commit": ("view",),
    }
    applications = [
        "PhabricatorDifferentialApplication", "PhabricatorDiffusionApplication",
        "PhabricatorProjectApplication", "PhabricatorPeopleApplication",
        "PhabricatorHeraldApplication", "PhabricatorFilesApplication",
        "PhabricatorSearchApplication"]
    for kind, phids in objects.items():
        for phid in phids:
            for capability in capabilities.get(kind, ()):
                path = f"/policy/explain/{phid}/{capability}/"
                requests.append((f"policy {kind}", path, None))
                requests.append((f"policy {kind} workflow", path, "workflow"))
            requests.append((f"handle {kind}", f"/search/handle/{phid}/", None))
            requests.append((f"hovercard {kind}", "/search/hovercard/?" + hovercard_query(phid),
                             {}))
    # The reviewers of the revision pages, whose cards name the active
    # diff as their context (`DifferentialReviewersView`).
    for reviewer, diff in query(
            "SELECT r.reviewerPHID, (SELECT d.phid FROM phabricator_differential.differential_diff d "
            "WHERE d.revisionID = v.id ORDER BY d.id DESC LIMIT 1) "
            "FROM phabricator_differential.differential_reviewer r "
            "JOIN phabricator_differential.differential_revision v ON v.phid = r.revisionPHID "
            "ORDER BY r.id"):
        if diff and diff != "NULL":
            requests.append(("hovercard reviewer", "/search/hovercard/?"
                             + hovercard_query(reviewer, diff), {}))
    for application in applications:
        for capability in ("view", "edit"):
            path = f"/policy/explain/PHID-APPS-{application}/{capability}/"
            requests.append(("policy application", path, None))
            requests.append(("policy application workflow", path, "workflow"))
    # Subscriber lists: every object with subscribers (edge 21).
    subscribed = []
    for database in ("differential", "repository", "project", "file", "herald"):
        try:
            subscribed += [p for (p,) in query(
                f"SELECT DISTINCT src FROM phabricator_{database}.edge WHERE type = 21")]
        except subprocess.CalledProcessError:
            pass
    for phid in subscribed + objects["revision"][:5]:
        kind = "subscribers " + phid[5:9]
        requests.append((kind, f"/subscriptions/list/{phid}/", None))
        requests.append((kind + " workflow", f"/subscriptions/list/{phid}/", "workflow"))
    # Typeahead: the prefixes users type.
    names = [n for (n,) in query(
        "SELECT userName FROM phabricator_user.user ORDER BY id LIMIT 6")]
    projects = [n for (n,) in query(
        "SELECT name FROM phabricator_project.project ORDER BY id LIMIT 6")]
    prefixes = ["", "a", "al", "D1", "r", "sec"] + [n[:3] for n in names] \
        + [p.split()[0][:4].lower() for p in projects if p]
    for source, parameters in TYPEAHEADS:
        for prefix in dict.fromkeys(prefixes):
            fields = {"q": prefix, "raw": prefix, "__ajax__": "true", "__metablock__": "1"}
            if parameters:
                fields["parameters"] = parameters
            requests.append((f"typeahead {source}",
                             f"/typeahead/class/{source}/?" + urllib.parse.urlencode(fields),
                             None))
    return requests


def hovercard_query(phid, context=None):
    """The query string of `JX.HovercardList`'s request of one card."""
    import json
    spec = {"objectPHID": phid}
    if context:
        spec["contextPHID"] = context
    return urllib.parse.urlencode({"cards": json.dumps(
        {f"{phid}/{context or ''}": spec}, separators=(",", ":"))})


# Run in the copy's nginx container for each page (`id cookie path`):
# prints the id and each reference of the page to the policy, subscription,
# search and typeahead applications: policy and subscriber list links,
# handle dialogs, the hovercard specs of its Javelin metadata, and the
# sources of its tokenizers.
REFERENCES = (
    r"""curl -s --max-time 120 -H "Host: %s" -b "$2" "%s$3" | sed 's/&quot;/"/g; s/\\//g' """
    r"""| grep -oE '/policy/explain/PHID-[A-Za-z0-9_-]+/[a-z.]+/|/subscriptions/list/PHID-"""
    r"""[A-Za-z0-9-]+/|/search/handle/PHID-[A-Za-z0-9-]+/|"hovercardSpec":\{[^}]*\}"""
    r"""|/typeahead/class/[A-Za-z]+/' | sort -u | sed "s/^/$1 /" > "$0/$1" """
)


def page_references(urls, phsid, jobs):
    """The references of each page of `urls` (`REFERENCES`), as `{reference:
    pages}`."""
    import json
    lines = "".join(f"{index} phsid={phsid} {url}\n" for index, url in enumerate(urls))
    # Each page's references in a file of their own: the outputs of
    # parallel commands interleave mid-line.
    folder = "/tmp/sweep-references"
    subprocess.run(["docker", "exec", NGINX, "sh", "-c", f"rm -rf {folder}; mkdir {folder}"],
                   check=True)
    subprocess.run(
        ["docker", "exec", "-i", NGINX, "xargs", "-P", str(jobs), "-n", "3", "sh", "-c",
         REFERENCES % (HOST, RUST_URL), folder],
        input=lines, capture_output=True, text=True, errors="replace", check=True)
    done = subprocess.run(
        ["docker", "exec", NGINX, "sh", "-c", f"cat {folder}/*; rm -rf {folder}"],
        capture_output=True, text=True, errors="replace", check=True)
    found = collections.defaultdict(set)
    for line in done.stdout.splitlines():
        index, _, reference = line.partition(" ")
        if not index.isdigit():
            continue
        if reference.startswith('"hovercardSpec"'):
            try:
                spec = json.loads(reference.split(":", 1)[1])
            except ValueError:
                continue
            reference = ("hovercard", spec.get("objectPHID"), spec.get("contextPHID"))
        found[reference].add(urls[int(index)])
    return found


def referenced_requests(found):
    """The requests a browser sends from the references `found`, as
    `(kind, path, data, pages)`: policy and subscriber dialogs and handle
    dialogs as workflow requests, hovercards as `JX.HovercardList` asks
    them, tokenizers' sources with a few prefixes."""
    requests = []
    for reference, pages in found.items():
        if isinstance(reference, tuple):
            _, phid, context = reference
            kind = "hovercard " + phid[5:9] + (" in context" if context else "")
            requests.append((kind, "/search/hovercard/?" + hovercard_query(phid, context), {},
                             len(pages)))
        elif reference.startswith("/typeahead/"):
            source = reference.split("/")[3]
            for prefix in ("", "a", "al", "D1", "sec"):
                fields = {"q": prefix, "raw": prefix, "__ajax__": "true", "__metablock__": "1"}
                requests.append((f"typeahead {source}",
                                 reference + "?" + urllib.parse.urlencode(fields), None,
                                 len(pages)))
        else:
            kind = reference.split("/")[1] + " " + reference.split("/")[3][5:9]
            requests.append((kind + " workflow", reference, "workflow", len(pages)))
    return requests


# The pages whose references `--search` follows (`pages()`'s kinds).
REFERENCING_KINDS = (
    "lists", "revision", "revision ?id=", "revision new", "diff", "commit", "user", "project",
    "file", "herald rule", "herald transcript", "repository", "feed story")


def search_corpus(viewer, minted, jobs):
    """An `ajax-compare.py` corpus of what `--search` asks as Ajax requests
    (the workflow requests of the policy, subscriber and handle dialogs,
    hovercards, typeahead results), with the requests the pages reference
    as `viewer`, each once."""
    import json
    kinds = pages()
    urls = [url for kind in REFERENCING_KINDS for url in kinds.get(kind, [])]
    listed = [(kind, path, data) for kind, path, data in search_requests()]
    listed += [(kind, path, data) for kind, path, data, _ in referenced_requests(
        page_references(urls, minted[viewer], jobs))]
    corpus, seen = [], set()
    for kind, path, data in listed:
        path, _, query_string = path.partition("?")
        fields = {"__ajax__": "true", "__metablock__": "1"}
        fields.update(urllib.parse.parse_qsl(query_string, keep_blank_values=True))
        if data == "workflow":
            fields["__wflow__"] = "true"
        elif data is None and not path.startswith("/typeahead/"):
            continue
        if "cards" in fields:
            fields["cards"] = json.loads(fields["cards"])
        key = (path, json.dumps(fields, sort_keys=True))
        if key in seen:
            continue
        seen.add(key)
        shown = " ".join(f"{k}={v}" for k, v in fields.items() if k not in (
            "__ajax__", "__metablock__", "__wflow__"))
        corpus.append({"name": f"{kind}: {path} {shown}".strip(), "path": path,
                       "fields": fields})
    return corpus


def ask_search(viewers, minted, jobs):
    """Asks `search_requests()` of every viewer, then what the pages of
    `REFERENCING_KINDS` reference as that viewer (`referenced_requests()`);
    returns `(viewer, kind, url, status, reason, pages)` rows, `pages` the
    number of the viewer's pages referencing the request (0 for the
    first)."""
    tokens = {viewer: csrf_token(minted[viewer]) if viewer != "anonymous" else ""
              for viewer in viewers}
    listed = [(kind, path, data, 0) for kind, path, data in search_requests()]
    kinds = pages()
    urls = [url for kind in REFERENCING_KINDS for url in kinds.get(kind, [])]
    posts, shown = [], []
    for viewer in viewers:
        found = page_references(urls, minted[viewer], jobs)
        referenced = referenced_requests(found)
        print(f"{viewer}: {len(urls)} pages, {len(found)} references", file=sys.stderr)
        for kind, path, data, weight in listed + referenced:
            if data is None:
                posts.append((path, minted[viewer]))
                shown.append((viewer, kind, path, weight))
                continue
            fields = {"__wflow__": "true"} if data == "workflow" else dict(data)
            body = {"__ajax__": "true", "__metablock__": "1", **fields,
                    "__csrf__": tokens[viewer]}
            posts.append((path, minted[viewer], urllib.parse.urlencode(body),
                          tokens[viewer] or None))
            extra = "" if data in ("workflow", {}) else " " + "&".join(
                f"{k}={v}" for k, v in data.items())
            shown.append((viewer, kind, f"POST {path}{extra}", weight))
    print(f"{len(posts)} requests in all", file=sys.stderr)
    answers = ask_rust(posts, jobs)
    return [(viewer, kind, url, status, reason, weight)
            for (viewer, kind, url, weight), (status, reason) in zip(shown, answers)]


DRAFT = (
    "INSERT INTO phabricator_differential.differential_transaction_comment (id, phid, "
    "transactionPHID, authorPHID, viewPolicy, editPolicy, commentVersion, content, "
    "contentSource, isDeleted, dateCreated, dateModified, revisionPHID, changesetID, isNewFile, "
    "lineNumber, lineLength, fixedState, hasReplies, replyToCommentPHID, attributes) "
    "SELECT 990001, 'PHID-XCMT-parityinline0001', NULL, u.phid, 'public', u.phid, 1, "
    "'Nit: rename this.', '{{\"source\":\"legacy\",\"params\":[]}}', 0, 1, 1, '{{D{rev}}}', "
    "{changeset}, {is_new}, {line}, 0, NULL, 0, {reply}, '{{\"editing\":{editing}}}' "
    "FROM phabricator_user.user u WHERE u.userName = '{user}'")


def write_corpus(user, author=False):
    """A web-write corpus of what a reviewer (`user`) does on every revision
    of the copy's real data (the revisions imported from Mozilla's
    Phabricator, by users other than the seeded ones), for
    `web-write-parity.py` run with `user`'s session, posted as the
    revision page's scripts post them (`DiffInline.js`: `JX.Request` for
    new comments, replies, restores and drafts, `JX.Workflow` for the
    others): the inline editor's operations on each revision's changesets
    (new comments on either side and unified, replies, hiding published
    ones, then on a draft of `user`'s: opening, typing, saving,
    cancelling, deleting, restoring, deleting from the preview with its
    confirmation, marking done), and the comment form's previews,
    comments, comments publishing a draft, accepting and requesting
    changes. With `author`, the revisions are `user`'s own and the
    operations are an author's (marking reviewers' comments done,
    replying)."""
    seeded = ("alice", "bob", "carol", "dave", "admin")
    rows = query(
        "SELECT r.id, u.userName, d.id FROM phabricator_differential.differential_revision r "
        "JOIN phabricator_user.user u ON u.phid = r.authorPHID "
        "JOIN phabricator_differential.differential_diff d ON d.phid = r.activeDiffPHID "
        "ORDER BY r.id")
    scenarios = []
    empty_state = {"hasContentState": "1", "text": "", "suggestionText": "",
                   "hasSuggestion": "false"}

    def inline(rev, name, fields, sql=None, workflow=True):
        sent = {"__ajax__": "true", "__metablock__": "3"}
        if workflow:
            sent["__wflow__"] = "true"
        scenario = {"name": f"realdata: D{rev}: {name}",
                    "path": f"/differential/comment/inline/edit/{rev}/",
                    "fields": {**sent, **fields}, "csrf_header": True}
        # `JX.Request` sends its token in a header, and no `__form__`
        # unless a dialog's form is submitted.
        if "__form__" not in fields:
            scenario["omit"] = ["__form__", "__csrf__"]
        if sql:
            scenario["sql"] = [sql]
        scenarios.append(scenario)

    def comment(rev, name, fields, sql=None):
        scenario = {"name": f"realdata: D{rev}: {name}",
                    "path": f"/differential/revision/edit/{rev}/comment/",
                    "fields": {"editengine.actions": [], "comment_metadata": "{}", **fields}}
        if sql:
            scenario["sql"] = [sql]
        scenarios.append(scenario)

    def js_bool(value):
        return "true" if value else "false"

    for rev, owner, diff in rows:
        if owner in seeded or (author and owner != user) or (not author and owner == user):
            continue
        hunks = query(
            "SELECT c.id, c.changeType, MIN(h.oldOffset), MIN(h.newOffset) "
            "FROM phabricator_differential.differential_changeset c "
            "JOIN phabricator_differential.differential_hunk h ON h.changesetID = c.id "
            f"WHERE c.diffID = {int(diff)} GROUP BY c.id ORDER BY c.id")
        published = query(
            "SELECT c.id, c.phid, c.changesetID, c.isNewFile, c.lineNumber, c.lineLength "
            "FROM phabricator_differential.differential_transaction_comment c "
            "JOIN phabricator_differential.differential_revision r ON r.phid = c.revisionPHID "
            f"WHERE r.id = {int(rev)} AND c.changesetID IS NOT NULL "
            "AND c.transactionPHID IS NOT NULL AND c.isDeleted = 0 ORDER BY c.id DESC LIMIT 2")
        if not hunks:
            continue
        cid, change, old, new = hunks[0]
        side_new = change != "3"
        line = new if side_new else old
        # `_newRequestData()` of a draft bound to its row.
        mine = {"is_new": js_bool(side_new), "on_right": str(int(side_new)), "id": "990001"}
        draft = DRAFT.format(rev=rev, changeset=cid, is_new=int(side_new), line=line,
                             reply="NULL", editing="true", user=user)
        draft_done = DRAFT.format(rev=rev, changeset=cid, is_new=int(side_new), line=line,
                                  reply="NULL", editing="false", user=user)
        if not author:
            for renderer, length in (("2up", "0"), ("1up", "1")):
                inline(rev, f"a new inline comment ({renderer}, {int(length) + 1} lines)", {
                    "op": "new", "is_new": js_bool(side_new), "on_right": str(int(side_new)),
                    "renderer": renderer, "changesetID": cid, "number": line,
                    "length": length, **empty_state}, workflow=False)
            for other in hunks[1:3]:
                ocid, ochange, oold, onew = other
                left = ochange in ("2", "3", "5")
                inline(rev, f"a new inline comment on the {'left' if left else 'right'} side "
                       f"of changeset {ocid}", {
                           "op": "new", "is_new": js_bool(not left),
                           "on_right": "0" if left else "1", "renderer": "2up",
                           "changesetID": ocid, "number": oold if left else onew,
                           "length": "0", **empty_state}, workflow=False)
        for pid, pphid, pcid, pnew, pline, plength in published:
            on_right = pnew
            inline(rev, f"a reply to inline comment {pid}", {
                "op": "new", "is_new": js_bool(pnew == "1"), "on_right": on_right,
                "renderer": "2up", "changesetID": pcid, "replyToCommentPHID": pphid,
                "number": pline, "length": plength, **empty_state}, workflow=False)
            inline(rev, f"a quoting reply to inline comment {pid}", {
                "op": "new", "is_new": js_bool(pnew == "1"), "on_right": on_right,
                "renderer": "2up", "changesetID": pcid, "replyToCommentPHID": pphid,
                "number": pline, "length": plength, **empty_state,
                "text": "> Quoted.\n\n"}, workflow=False)
            inline(rev, f"hide inline comment {pid}", {"op": "hide", "ids": pid})
            inline(rev, f"show inline comment {pid}", {"op": "show", "ids": pid})
            if author:
                inline(rev, f"mark inline comment {pid} done", {"op": "done", "id": pid})
            reply = DRAFT.format(rev=rev, changeset=pcid, is_new=pnew, line=pline,
                                 reply=f"'{pphid}'", editing="true", user=user)
            inline(rev, f"save a draft reply to inline comment {pid}", {
                "op": "save", "is_new": js_bool(pnew == "1"), "on_right": on_right,
                "renderer": "2up", "id": "990001", "hasContentState": "1", "text": "Agreed.",
                "suggestionText": "", "hasSuggestion": "false"}, reply)
            break
        inline(rev, "open a draft's editor", {
            "op": "edit", **mine, "renderer": "2up"}, draft)
        inline(rev, "open a draft's editor with its state", {
            "op": "edit", **mine, "renderer": "2up", "hasContentState": "1",
            "text": "Nit: rename this.", "suggestionText": "", "hasSuggestion": "false"},
            draft_done)
        inline(rev, "type in a draft", {
            "op": "draft", "id": "990001", "text": "Nit: rename.", "suggestionText": "",
            "hasSuggestion": "false"}, draft, workflow=False)
        for renderer in ("2up", "1up"):
            inline(rev, f"save a draft ({renderer})", {
                "op": "save", **mine, "renderer": renderer, "hasContentState": "1",
                "text": "Nit: rename it.", "suggestionText": "", "hasSuggestion": "false"},
                draft)
        inline(rev, "cancel a draft's edit", {
            "op": "cancel", **mine, "renderer": "2up", "hasContentState": "1",
            "text": "Nit: rename this.", "suggestionText": "", "hasSuggestion": "false"}, draft)
        inline(rev, "delete a draft", {"op": "delete", **mine, "renderer": "2up"}, draft_done)
        inline(rev, "restore a deleted draft", {"op": "undelete", **mine, "renderer": "2up"},
               draft_done.replace("}', 0, 1, 1, '{D", "}', 1, 1, 1, '{D"), workflow=False)
        inline(rev, "delete a draft from the preview (the confirmation)", {
            "op": "refdelete", "id": "990001"}, draft_done)
        inline(rev, "delete a draft from the preview (confirmed)", {
            "op": "refdelete", "id": "990001", "__form__": "1", "__dialog__": "1"}, draft_done)
        inline(rev, "mark a draft done", {"op": "done", "id": "990001"}, draft_done)
        comment(rev, "a comment", {"comment": "Thanks, looks good to me."})
        comment(rev, "a comment publishing an inline draft", {"comment": "See inline."},
                draft_done)
        comment(rev, "an inline draft alone", {"comment": ""}, draft_done)
        # The page's view data (`DifferentialRevisionViewController`): the
        # diff on both sides, its changesets newest first.
        ids = ",".join(c for (c,) in query(
            "SELECT id FROM phabricator_differential.differential_changeset "
            f"WHERE diffID = {int(diff)} ORDER BY id DESC"))
        view = json_text({"left": diff, "right": diff, "old": ids, "new": ids})
        preview = {"__ajax__": "true", "__metablock__": "3", "__preview__": "1",
                   "draft.version": "1000000", "viewData": view}
        comment(rev, "a comment preview", {**preview, "comment": "Half writ"})
        comment(rev, "a comment preview with an inline draft", {
            **preview, "comment": "See inline."}, draft_done)
        comment(rev, "a preview of an accept with an inline draft", {
            **preview, "comment": "", "editengine.actions": [
                {"type": "accept", "value": True, "initialValue": None}]}, draft_done)
        def edge_list(kind):
            return [dst for (dst,) in query(
                "SELECT e.dst FROM phabricator_differential.edge e "
                "JOIN phabricator_differential.differential_revision r ON r.phid = e.src "
                f"WHERE r.id = {int(rev)} AND e.type = {kind} ORDER BY e.seq, e.dst")]
        reviewers = [phid for (phid,) in query(
            "SELECT v.reviewerPHID FROM phabricator_differential.differential_reviewer v "
            "JOIN phabricator_differential.differential_revision r ON r.phid = v.revisionPHID "
            f"WHERE r.id = {int(rev)} AND v.reviewerStatus != 'resigned' ORDER BY v.id")]
        # The comment form's tokenizers post their whole list, the tokens
        # the page drew as its initial value.
        for key, current, label in (("reviewers", reviewers, "a reviewer"),
                                    ("subscriberPHIDs", edge_list(21), "a subscriber"),
                                    ("projectPHIDs", edge_list(41), "a project tag")):
            added = "PHID-PROJ-fw4ppopw3mj73juscyek" if key == "projectPHIDs" else "{@bob}"
            comment(rev, f"add {label}", {"comment": "", "editengine.actions": [
                {"type": key, "value": current + [added], "initialValue": current}]})
        if author:
            for action in ("plan-changes", "request-review", "abandon"):
                comment(rev, action, {"comment": "", "editengine.actions": [
                    {"type": action, "value": True, "initialValue": None}]})
        if not author:
            comment(rev, "commandeer", {"comment": "", "editengine.actions": [
                {"type": "commandeer", "value": True, "initialValue": None}]})
            comment(rev, "accept", {"comment": "", "editengine.actions": [
                {"type": "accept", "value": True, "initialValue": None}]})
            comment(rev, "request changes", {"comment": "Please fix the nit.",
                                             "editengine.actions": [
                {"type": "reject", "value": True, "initialValue": None}]}, draft_done)
    return scenarios


def json_text(value):
    import json
    return json.dumps(value, separators=(",", ":"))


def csrf_token(phsid):
    """A CSRF token of the session, from PHP's `/D1` (as `web-write-parity.py`)."""
    done = subprocess.run(
        ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "-b", f"phsid={phsid}",
         STACK + "/D1"], capture_output=True, text=True, check=False)
    found = re.search(r'name="__csrf__" value="([^"]+)"', done.stdout)
    return found.group(1) if found else ""


def ask_ajax(phases, viewers, minted, jobs):
    """Asks each phase's requests of every viewer (`ajax_requests()`);
    the ranges the first phase's changeset answers offer make the "Show
    Context" requests of a phase in between. Returns `(viewer, kind, url,
    status, reason)` rows."""
    tokens = {viewer: csrf_token(minted[viewer]) for viewer in viewers}
    first, last = phases
    results = []
    # Only the revisions whose page the viewer sees: their browser asks
    # nothing of the others.
    # (A policy exception is a page too: "You Shall Not Pass".)
    revisions = sorted({str(request[0]) for request in first + last}, key=int)
    asked = [(viewer, rev) for viewer in viewers for rev in revisions]
    lines = "".join(f"{index} phsid={minted[viewer]} /D{rev}\n"
                    for index, (viewer, rev) in enumerate(asked))
    done = subprocess.run(
        ["docker", "exec", "-i", NGINX, "xargs", "-P", str(jobs), "-n", "3", "sh", "-c",
         'printf "%%s\\t%%s\\n" "$1" "$(curl -s --max-time 120 -H "Host: %s" -b "$2" '
         '"%s$3" | grep -c "<title>You Shall Not Pass\\|<title>404 Not Found")"'
         % (HOST, RUST_URL), "_"],
        input=lines, capture_output=True, text=True, errors="replace", check=True)
    seen = set()
    for line in done.stdout.splitlines():
        index, denied = line.split("\t")
        if denied == "0":
            seen.add(asked[int(index)])

    def run(requests, jobs=jobs):
        posts = []
        for viewer, kind, path, fields in requests:
            body = {"__ajax__": "true", "__metablock__": "1", **fields,
                    "__csrf__": tokens[viewer]}
            posts.append((path, minted[viewer], urllib.parse.urlencode(body), tokens[viewer]))
        answers = ask_rust(posts, jobs)
        found = ask_rust.ranges
        for index, ((viewer, kind, path, fields), (status, reason)) in enumerate(
                zip(requests, answers)):
            shown = "&".join(f"{k}={v}" for k, v in fields.items() if k != "__wflow__")
            results.append((viewer, kind, f"POST {path} {shown}", status, reason))
        return found

    requests = [(viewer, kind, path, fields) for viewer in viewers
                for rev, kind, path, fields in first if (viewer, str(rev)) in seen]
    print(f"phase 1: {len(requests)} requests", file=sys.stderr)
    found = run(requests)
    ranged = []
    for index, (viewer, kind, path, fields) in enumerate(requests):
        if kind.startswith("changeset") and fields.get("device") == "2up":
            ranged += [(viewer, "show context", path, {**fields, "range": spec})
                       for spec in found.get(index, [])]
    print(f"phase 2: {len(ranged)} requests", file=sys.stderr)
    run(ranged)
    requests = [(viewer, kind, path, fields) for viewer in viewers
                for rev, kind, path, fields in last if (viewer, str(rev)) in seen]
    # One at a time: a browser saves one viewer's state at once, and
    # concurrent saves of the comment drafts deadlock (PHP's as Rust's).
    print(f"phase 3: {len(requests)} requests", file=sys.stderr)
    run(requests, 1)
    return results


# Run in the copy's nginx container for each request (`id cookie path data
# token`, `-` for none): a GET without data, else a post of `data` (with
# the CSRF token in `X-Phabricator-Csrf` when one is given). Prints the
# id, the status, the reason of Rust's answer, whether it is in the
# Phabricator style (`X-Phab-Style`) and the ranges of the "Show Context"
# links of the answer (`"range":"…"` in the metadata of a changeset's
# answer), comma-separated.
ASK = (
    'if [ "$4" = - ]; then d=""; else d="--data-raw $4"; fi; '
    'if [ "$5" = - ]; then t=""; else t="X-Phabricator-Csrf: $5"; fi; '
    'b=$(mktemp); h=$(curl -s -o "$b" -D - --max-time 120 -H "Host: %s" -b "$2" '
    '${t:+-H "$t"} $d "%s$3"); '
    's=$(printf "%%s" "$h" | head -n 1 | cut -d " " -f 2); '
    'r=$(printf "%%s" "$h" | grep -i "^x-phab-fallback:" | cut -d : -f 2- | tr -d "\\r" '
    '| sed "s/^ //"); y=$(printf "%%s" "$h" | grep -ic "^x-phab-style:"); '
    'g=$(tr -d "\\\\" < "$b" | grep -o "\\"range\\":\\"[0-9/-]*\\"" | cut -d \\" -f 4 | sort -u '
    '| head -n 4 | tr "\\n" ","); rm -f "$b"; '
    'printf "%%s\\t%%s\\t%%s\\t%%s\\t%%s\\n" "$1" "${s:-000}" "$r" "$y" "$g"'
)


def ask_rust(requests, jobs):
    """The status and the reason of Rust's answer to each `(path, phsid)`,
    or `(path, phsid, data[, token])` for a post (`-` or `None` for no data
    or no CSRF token), of `requests`: no reason when Rust drew the page (or answered without
    falling back). The requests are sent from the copy's nginx container,
    as nginx sends them (through the proxy, the `Host` header would be
    the service's)."""
    if not requests:
        # `xargs` would run the command once without arguments.
        ask_rust.ranges = {}
        return []
    lines = "".join(
        f"{index} phsid={phsid} {path} {data or '-'} {token or '-'}\n"
        for index, (path, phsid, data, token) in enumerate(
            (*request, "-", "-")[:4] for request in requests))
    done = subprocess.run(
        ["docker", "exec", "-i", NGINX, "xargs", "-P", str(jobs), "-n", "5", "sh", "-c",
         ASK % (HOST, RUST_URL), "_"],
        input=lines, capture_output=True, text=True, errors="replace", check=True)
    answers = {}
    ranges = {}
    for line in done.stdout.splitlines():
        index, status, reason, styled, found = (line.split("\t") + ["", "", "", ""])[:5]
        if not index.isdigit():
            print(f"unparsed answer: {line[:200]}", file=sys.stderr)
            continue
        ranges[int(index)] = [r for r in found.split(",") if r]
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
    ask_rust.ranges = ranges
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


# --files: what real use asks of Files. ----------------------------------

def tiny_png(width=3, height=2):
    """A valid RGB PNG of `width` by `height` grey pixels."""
    import struct
    import zlib

    def chunk(kind, data):
        return (struct.pack(">I", len(data)) + kind + data
                + struct.pack(">I", zlib.crc32(kind + data) & 0xffffffff))
    rows = b"".join(b"\x00" + b"\x80\x80\x80" * width for _ in range(height))
    return (b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def pseudo_random(length, seed):
    """`length` bytes which don't compress, the same for the same seed."""
    import hashlib
    out = bytearray()
    counter = 0
    while len(out) < length:
        out += hashlib.sha256(f"{seed}:{counter}".encode()).digest()
        counter += 1
    return bytes(out[:length])


BODY_MARK = "--phab-sweep-body--"


def post_rust(path, body, headers=(), cookie=None):
    """Posts `body` (bytes) to Rust's `path` from the copy's nginx container;
    returns `(status, reason, answer)`."""
    command = ["docker", "exec", "-i", NGINX, "sh", "-c",
               'h=$(mktemp); b=$(mktemp); curl -s -o "$b" -D "$h" --max-time 300 '
               '-H "Expect:" --data-binary @- "$@"; cat "$h"; printf "%s" "' + BODY_MARK + '"; cat "$b"; '
               'rm -f "$h" "$b"', "_", "-H", f"Host: {HOST}"]
    for header in headers:
        command += ["-H", header]
    if cookie:
        command += ["-b", f"phsid={cookie}"]
    command.append(RUST_URL + path)
    done = subprocess.run(command, input=body, capture_output=True, check=False)
    head, _, answer = done.stdout.partition(BODY_MARK.encode())
    head = head.decode("utf-8", "replace")
    statuses = [line.split(" ")[1] for line in head.splitlines()
                if line.startswith("HTTP/") and " " in line]
    status = statuses[-1] if statuses else "000"
    reason = None
    for line in head.splitlines():
        if line.lower().startswith("x-phab-fallback:"):
            reason = line.split(":", 1)[1].strip()
    if status == "421" and reason is None:
        reason = "(421 without a reason)"
    if status == "000":
        reason = "(no answer)"
    return status, reason, answer


def conduit_rust(method, params, token):
    """Calls `method` of Rust's Conduit with `token`: `(status, reason,
    result)`."""
    params = dict(params, __conduit__={"token": token})
    body = urllib.parse.urlencode(
        {"params": json.dumps(params), "output": "json", "__conduit__": "1"}).encode()
    status, reason, answer = post_rust(
        f"/api/{method}", body, ["Content-Type: application/x-www-form-urlencoded"])
    result = None
    if not reason:
        try:
            decoded = json.loads(answer)
            result = decoded.get("result")
            if decoded.get("error_code"):
                reason = None
                result = {"error_code": decoded["error_code"]}
        except ValueError:
            reason = "(not JSON)"
    return status, reason, result


def files_real_use(viewer, minted, token, csrf, results):
    """What clients and pages write as `viewer`: moz-phab's binary uploads
    (`file.allocate`, then `file.upload`, or `file.querychunks` and
    `file.uploadchunk` past the chunk threshold), the same content again
    (found by its hash), arc's `file.upload` of a text and an image, the
    drops of a remarkup field (an image, a text, a large file in chunks),
    "Download Raw Diff" and raw changeset files. Appends to `results`."""
    import base64
    import hashlib

    def record(kind, what, status, reason):
        results.append((viewer, kind, what, status, reason))

    def mozphab(name, data):
        status, reason, allocation = conduit_rust("file.allocate", {
            "name": name, "contentLength": len(data),
            "contentHash": hashlib.sha256(data).hexdigest()}, token)
        record("conduit write", f"file.allocate {name} ({len(data)} bytes)", status, reason)
        if reason or not isinstance(allocation, dict) or not allocation.get("upload"):
            return
        phid = allocation.get("filePHID")
        if not phid:
            status, reason, _ = conduit_rust("file.upload", {
                "data_base64": base64.b64encode(data).decode(), "name": name}, token)
            record("conduit write", f"file.upload {name}", status, reason)
            return
        status, reason, chunks = conduit_rust("file.querychunks", {"filePHID": phid}, token)
        record("conduit write", "file.querychunks", status, reason)
        for chunk in chunks if isinstance(chunks, list) else []:
            if chunk.get("complete"):
                continue
            start, end = int(chunk["byteStart"]), int(chunk["byteEnd"])
            status, reason, _ = conduit_rust("file.uploadchunk", {
                "filePHID": phid, "byteStart": start,
                "data": base64.b64encode(data[start:end]).decode(),
                "dataEncoding": "base64"}, token)
            record("conduit write", f"file.uploadchunk {start}", status, reason)

    tag = viewer
    binary = pseudo_random(3000, f"{tag}-small")
    mozphab("icon.bin", binary)
    mozphab("icon-again.bin", binary)
    # Past `storage.mysql-engine.max-size` (8 MiB on the stack): in chunks.
    mozphab("library.so", pseudo_random(9 * 1024 * 1024 + 123, f"{tag}-large"))
    mozphab("blob.dat", pseudo_random(5 * 1024 * 1024 + 7, f"{tag}-medium"))
    mozphab("logo.png", tiny_png())
    # arc's `file.upload` (`arc upload`, patches).
    for name, data in (("notes.txt", f"notes of {tag}\n".encode()), ("shot.png", tiny_png(5, 4))):
        status, reason, _ = conduit_rust("file.upload", {
            "data_base64": base64.b64encode(data).decode(), "name": name}, token)
        record("conduit write", f"file.upload {name}", status, reason)
    # The drops of a remarkup field (`PhabricatorDragAndDropFileUpload`).
    if csrf:
        ajax = ["X-Phabricator-Csrf: " + csrf, "Content-Type: application/octet-stream"]
        for name, data in (("pasted.png", tiny_png(7, 3)), ("dropped.txt", b"dropped\n"),
                           ("empty.txt", b"")):
            status, reason, _ = post_rust(
                "/file/dropupload/?" + urllib.parse.urlencode({"name": name, "__ajax__": "true"}),
                data, ajax, minted[viewer])
            record("web write", f"POST /file/dropupload/ {name}", status, reason)
        large = pseudo_random(9 * 1024 * 1024 + 77, f"{tag}-drop")
        status, reason, answer = post_rust(
            "/file/dropupload/?" + urllib.parse.urlencode(
                {"allocate": "1", "name": "drop.bin", "length": len(large),
                 "__ajax__": "true"}), b"", ajax, minted[viewer])
        record("web write", "POST /file/dropupload/ allocate", status, reason)
        try:
            phid = json.loads(answer.decode().removeprefix("for (;;);"))["payload"]["filePHID"]
        except (ValueError, KeyError, TypeError):
            phid = None
        if phid:
            status, reason, answer = post_rust(
                "/file/dropupload/?" + urllib.parse.urlencode(
                    {"querychunks": "1", "phid": phid, "__ajax__": "true"}),
                b"", ajax, minted[viewer])
            record("web write", "POST /file/dropupload/ querychunks", status, reason)
            try:
                chunks = json.loads(answer.decode().removeprefix("for (;;);"))["payload"]
            except (ValueError, KeyError, TypeError):
                chunks = []
            for chunk in chunks:
                start, end = int(chunk["byteStart"]), int(chunk["byteEnd"])
                status, reason, _ = post_rust(
                    "/file/dropupload/?" + urllib.parse.urlencode(
                        {"uploadchunk": "1", "phid": phid, "byteStart": start,
                         "__ajax__": "true"}), large[start:end], ajax, minted[viewer])
                record("web write", f"POST /file/dropupload/ uploadchunk {start}", status, reason)


def files_census(viewers, minted, jobs):
    """`--files`: what real use writes, then every request of every file's
    pages, as each viewer, and the Conduit reads of each file as alice and
    admin. Returns `(viewer, kind, url, status, reason)` rows."""
    results = []
    users = [viewer for viewer in viewers if viewer != "anonymous"]
    tokens = {"alice": os.environ.get("PARITY_ALICE_TOKEN"),
              "admin": os.environ.get("PARITY_ADMIN_TOKEN")}
    csrfs = {viewer: csrf_token(minted[viewer]) for viewer in users}
    for viewer in users:
        if tokens.get(viewer):
            files_real_use(viewer, minted, tokens[viewer], csrfs[viewer], results)
    # The files real browsing stores: "Download Raw Diff", raw changeset
    # files, raw diffs of commits (as the first user).
    stored = [f"/D{rev}?download=true" for (rev,) in query(
        "SELECT id FROM phabricator_differential.differential_revision ORDER BY id LIMIT 15")]
    stored += [f"/differential/changeset/?view=new&ref={c}" for (c,) in query(
        "SELECT id FROM phabricator_differential.differential_changeset "
        "WHERE changeType NOT IN (3, 7) ORDER BY id LIMIT 25")]
    if users:
        answers = ask_rust([(url, minted[users[0]]) for url in stored], jobs)
        results += [(users[0], "stored by browsing", url, status, reason)
                    for url, (status, reason) in zip(stored, answers)]
    files = query("SELECT id, phid FROM phabricator_file.file ORDER BY id")
    attached = [phid for (phid,) in query(
        "SELECT DISTINCT objectPHID FROM phabricator_file.file_attachment")]
    urls = []
    for fid, phid in files:
        urls += [("file page", f"/F{fid}"), ("file info", f"/file/info/{phid}/"),
                 ("file transforms", f"/file/transforms/{fid}/")]
    urls += [("attachments", f"/file/ui/curtain/list/{phid}/") for phid in attached]
    urls += [("upload", "/file/upload/"), ("upload", "/file/uploaddialog/"),
             ("upload", "/file/uploaddialog/single/"), ("icons", "/file/iconset/project/select/")]
    # The thumbnails pages and embeds ask (`getURIForTransform()`).
    for phid, key in query(
            "SELECT phid, secretKey FROM phabricator_file.file "
            "WHERE mimeType LIKE 'image/%' ORDER BY id"):
        urls += [("file xform", f"/file/xform/{transform}/{phid}/{key}/")
                 for transform in ("preview", "thumbgrid", "profile")]
    linked = files_linked(
        [url for kind, url in urls if kind == "file page"], minted[users[0]]) if users else {}
    for kind, found in linked.items():
        urls += [(kind, url) for url in found]
    requests = []
    for viewer in viewers:
        for kind, url in urls:
            if kind == "download post":
                if viewer in csrfs:
                    requests.append((viewer, kind, url, urllib.parse.urlencode(
                        {"__csrf__": csrfs[viewer], "__form__": "1"}), None))
            elif kind in ("file document", "lightbox"):
                requests.append((viewer, kind, url, AJAX_DATA, csrfs.get(viewer)))
            else:
                requests.append((viewer, kind, url, None, None))
    print(f"{len(urls)} URLs, {len(requests)} requests", file=sys.stderr)
    answers = ask_rust([(url, minted[viewer], data, token)
                        for viewer, kind, url, data, token in requests], jobs)
    for (viewer, kind, url, data, token), (status, reason) in zip(requests, answers):
        shown = f"POST {url}" if data else url
        results.append((viewer, kind, shown, status, reason))
    # Conduit reads of every file.
    for viewer in users:
        if not tokens.get(viewer):
            continue
        for fid, phid in files:
            for method, params in (("file.info", {"phid": phid}),
                                   ("file.download", {"phid": phid}),
                                   ("file.search", {"constraints": {"phids": [phid]},
                                                    "attachments": {"subscribers": True}})):
                status, reason, _ = conduit_rust(method, params, tokens[viewer])
                results.append((viewer, "conduit read", f"{method} F{fid}", status, reason))
    return results


def files_linked(pages_, phsid):
    """The file URIs Rust's file pages link to (data, download, transforms,
    document engines, lightbox), as the viewer `phsid` sees them; the
    "Download File" button's post too."""
    found = collections.OrderedDict(
        (kind, []) for kind in ("file data", "file download", "download post", "file xform",
                                "file view", "file document", "lightbox"))
    for url in pages_:
        done = subprocess.run(
            ["docker", "exec", NGINX, "curl", "-s", "--max-time", "120", "-H",
             f"Host: {HOST}", "-b", f"phsid={phsid}", RUST_URL + url],
            capture_output=True, text=True, errors="replace", check=False)
        body = html.unescape(done.stdout).replace("\\/", "/")
        for uri in re.findall(r"""(?:https?://[^/"\s]+)?(/file/[a-z]+/[^"'\s<>()\\]+)""", body):
            kind = {"data": "file data", "download": "file download", "xform": "file xform",
                    "view": "file view", "document": "file document",
                    "thread": "lightbox"}.get(uri.split("/")[2])
            if kind and uri not in found[kind]:
                found[kind].append(uri)
    # The download dialog's form posts to the download URI itself.
    found["download post"] = list(found["file download"])
    return found


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--viewers", default="alice,admin,emilio,valentin")
    parser.add_argument("--tsv")
    parser.add_argument("--jobs", type=int, default=8)
    parser.add_argument("--only", help="only the URLs matching this regex")
    parser.add_argument("--ajax", action="store_true",
                        help="the Ajax requests of the revision pages instead (posts)")
    parser.add_argument("--search", action="store_true",
                        help="the policy explanations, subscriber lists, handle dialogs, "
                        "hovercards and typeahead results of the copy's objects instead")
    parser.add_argument("--search-corpus", metavar="USER",
                        help="print an ajax-compare.py corpus of the Ajax requests of "
                        "--search, with the pages' references as USER")
    parser.add_argument("--write-corpus", metavar="USER[:author]",
                        help="print a web-write corpus of a reviewer's (or with :author, an "
                        "author's) writes on the real revisions, for web-write-parity.py")
    parser.add_argument("--dashboards", action="store_true",
                        help="the pages of dashboards, panels, portals and profile menus "
                        "instead, and the posts of their asynchronous panels")
    parser.add_argument("--file-ajax", action="store_true",
                        help="also post the Ajax requests of the file pages "
                        "(blame, each engine's document)")
    parser.add_argument("--files", action="store_true",
                        help="what real use writes in Files (moz-phab's and arc's uploads, "
                        "drops, raw diffs), then every file's pages, data, transforms, "
                        "documents and Conduit reads instead")
    parser.add_argument("--cold-caches", action="store_true",
                        help="delete the caches PHP fills as it draws pages first")
    args = parser.parse_args()
    if args.search_corpus:
        import json
        minted = sessions([args.search_corpus])
        print(json.dumps(search_corpus(args.search_corpus, minted, args.jobs), indent=1))
        return
    if args.write_corpus:
        import json
        user, _, role = args.write_corpus.partition(":")
        print(json.dumps(write_corpus(user, role == "author"), indent=1))
        return
    viewers = args.viewers.split(",")
    minted = sessions(viewers)
    if args.cold_caches:
        cold_caches()
    warm_favicon(next(iter(minted.values())))
    if args.files:
        results = files_census(viewers, minted, args.jobs)
        if args.only:
            results = [r for r in results if re.search(args.only, r[2])]
        urls = sorted({r[2] for r in results})
    elif args.dashboards:
        kinds = dashboard_pages()
        urls = [(kind, url) for kind, listed in kinds.items() for url in listed
                if not args.only or re.search(args.only, url)]
        jobs = [(viewer, kind, url) for viewer in viewers for kind, url in urls]
        users = [viewer for viewer in viewers if viewer != "anonymous"]
        shown = [url for kind, url in urls
                 if kind in ("home and lists", "dashboard", "panel", "portal", "menu items")
                 and ("/view/" in url or url.startswith("/W") or url in ("/", "/home/"))]
        posts = async_panels(shown, minted, viewers)
        print(f"{len(urls)} URLs, {len(jobs)} requests, {len(posts)} panel posts",
              file=sys.stderr)
        answers = ask_rust([(url, minted[viewer], None) for viewer, kind, url in jobs],
                           args.jobs)
        results = [(viewer, kind, url, status, reason)
                   for (viewer, kind, url), (status, reason) in zip(jobs, answers)]
        tokens = {viewer: csrf_token(minted[viewer]) for viewer in users}
        posted = ask_rust(
            [(path, minted[viewer], urllib.parse.urlencode(
                {"__ajax__": "true", "__metablock__": "1", **fields,
                 "__csrf__": tokens.get(viewer, "")}), tokens.get(viewer))
             for viewer, kind, path, fields in posts], args.jobs)
        for (viewer, kind, path, fields), (status, reason) in zip(posts, posted):
            shown_fields = "&".join(f"{k}={v}" for k, v in fields.items() if k != "__wflow__")
            results.append((viewer, kind, f"POST {path} {shown_fields}", status, reason))
        urls = sorted({r[2] for r in results})
    elif args.search:
        weighted = ask_search(viewers, minted, args.jobs)
        if args.only:
            weighted = [r for r in weighted if re.search(args.only, r[2])]
        print_referenced(weighted)
        results = [r[:5] for r in weighted]
        urls = sorted({r[2] for r in results})
    elif args.ajax:
        first, last = ajax_requests()
        keep = (lambda listed: [r for r in listed if not args.only
                                or re.search(args.only, r[2] + " " + str(r[3]))])
        results = ask_ajax((keep(first), keep(last)),
                           [v for v in viewers if v != "anonymous"], minted, args.jobs)
        urls = sorted({r[2] for r in results})
    else:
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
            [(url, minted[viewer], AJAX_DATA if kind == "file page Ajax" else None)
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


def print_referenced(weighted):
    """The reasons of the requests real pages reference, ranked by the
    pages referencing them (summed over viewers)."""
    by_reason = collections.defaultdict(lambda: [0, 0, collections.Counter()])
    for viewer, kind, url, status, reason, weight in weighted:
        if weight:
            entry = by_reason[reason or "(Rust)"]
            entry[0] += weight
            entry[1] += 1
            entry[2][kind] += weight
    print("| Reason (referenced by pages) | Page references | Requests | Kinds |")
    print("|---|---|---|---|")
    for reason, (weight, count, kinds_hit) in sorted(
            by_reason.items(), key=lambda item: (-item[1][0], item[0])):
        kinds_text = ", ".join(f"{k} ({n})" for k, n in kinds_hit.most_common(4))
        print(f"| {reason} | {weight} | {count} | {kinds_text} |")
    print()


def natural(url):
    return [int(part) if part.isdigit() else part for part in re.split(r"(\d+)", url)]


if __name__ == "__main__":
    main()
