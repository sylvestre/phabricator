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

`--viewers` takes user names, `anonymous` for a logged-out visitor
(of a public install: `seed-public-install.sh` first) and `nobody` for a
visitor without any cookie (a crawler). Only GET requests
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
copy only. Logged-out visitors (`anonymous`, `nobody`) ask the same of the
revisions they see (PHP saves nothing for them). These are posts with the viewer's CSRF token (from PHP's `/D1`), as
`JX.Request` sends them.

`--feed` asks instead what feed and notifications draw for each viewer
(`feed_requests()`): the feed's lists and pages (every page of
`/feed/` by its `?after=` cursor, each user's and project's stories,
their profiles, each story), the notification lists, the notification
menu (`/notification/panel/`, posted as the menu's `JX.Request` posts
it), Conduit's `feed.query` and `feed.query_id` (every view, filtered by
each user and project, paged) with a token minted for the viewer, then
"Mark All Read" (`/notification/clear/`, a write: a copy only).
`--unread N` first marks each viewer's N newest notifications unread
(and clears their cached counts), as a user's menu is between visits:
the copy's dump has every notification read.

`--people` asks instead what users and bots do with people and settings
(`people_requests()`): the people lists and searches, every profile and
its pages, the administrators' dialogs, every settings panel of the
viewer's own settings and of other users', the global defaults; the people
datasources and the settings Ajax; `user.search`, `user.query`,
`user.whoami`, `user.find` and `bugzilla.account.search` as moz-phab,
Lando, BMO and the bots call them; then every preference panel posted
unchanged, then with a value changed and back, Email Preferences, the
profile form and a saved people search (writes: a copy only). PHP draws
the first viewer's profile picture form first, which writes the builtin
images it offers, as real installs have them. Requests
nginx sends to PHP (`rust/nginx/`'s locations don't match them) count as
"(nginx sends it to PHP)".

`--diffusion` asks instead what Diffusion's users and clients ask
(`diffusion_requests()`, `diffusion_conduit_calls()`): the census's
Diffusion pages, each repository's other spellings, Manage panels, URIs,
forms and commit fragments, the lists, then every Diffusion link PHP's
pages of those show the viewer, two rounds deep (each request weighted by
the pages linking to it); the Ajax the pages send as the browser sends it
(the last modified columns with the paths of their behavior, as
`JX.Workflow` posts them, the blame and documents of the file pages,
hovercards and typeaheads of repositories and commits, the CSRF token in
its header); and the `diffusion.*`, `audit.query`, `repository.query` and
`internal.commit.search` calls of moz-phab, Lando, arc and the bots, and
every read method on each repository, as JSON and as form fields (file and
diff calls store temporary files: a copy only).

`--system` asks instead what the administration and infrastructure
applications draw (`system_requests()`): the application list and each
application's page, policies and help, the keyboard shortcut help (as a
page and as the dialog "?" opens), the typeahead functions' help, the
Conduit console's lists, every method's page and the call log's pages,
the daemon console, logs and tasks, the mail lists and every mail, spaces,
the read-only explanations, object names, robots.txt and the favicon (on
the main and the file domain), the search page, the header's search box
(jumps and fulltext searches, as a `GET` and as the box posts them, then
the results of the queries it saves), the encoding, highlighting and
document engine choosers, and Conduit's core calls; requests nginx doesn't
route to the service are marked `(not routed)`.

`--dashboards` asks instead the pages of dashboards, panels, portals and
profile menus (`dashboard_pages()`), the posts of their asynchronous
panels and the links of their pages (dialogs as workflow requests); then,
as each user, the edit forms of the dashboards and panels they authored
and of the portals all users may edit, posted with the tags replaced and
with the view and the edit policy given to a team of theirs, each undone
after (`dashboard_writes()`, a copy only: PHP answers what Rust leaves it,
as nginx replays it; `--no-writes` leaves them out), and the pages of
what they changed again.

`--differential` asks instead what Differential's users and clients ask
(`differential_pages()`, `differential_conduit_calls()`,
`differential_writes()`): the census's Differential pages, the history
form's "Show Diff", the edit and update forms, close details, the lists
with the parameters of their search form and of people's links,
standalone changesets with their options; the `differential.*` reads of
moz-phab, Lando and the bots on every revision, as JSON and as form
fields; then, as a reviewer and as the author of each real revision, the
writes they make (`differential.revision.edit` actions and fields,
`createcomment`, `setdiffproperty`, `createrawdiff` and `creatediff` with
the update that follows): a copy only (`--no-writes` leaves them out).
The Ajax of the revision pages is `--ajax`'s.

`--search-actions` asks instead what the action links of real pages ask
of the subscription, flag, policy and saved query applications
(`ask_search_actions()`): the pages of the census, Harbormaster's plans,
dashboards and the edit forms of objects with policies, scraped for their
subscribe, unsubscribe and mute actions, flag actions, policy dialogs and
custom policy links, subscriber lists and saved query links (each weighted
by the pages drawing it), then the same actions on every subscribable and
flaggable object of the copy; each as the browser sends it (the workflow
dialog, then its form's post: writes, a copy only). Requests nginx sends
to PHP are marked `(nginx sends it to PHP)`.

`--harbormaster` asks instead what CI bots and Harbormaster's users ask
(`ask_harbormaster()`): Harbormaster's pages (`harbormaster()`), the
buildables' pages and the revision pages which show builds; the
`harbormaster.*` reads of the bots (libmozdata's `find_diff_build()` and
`find_target_buildable()`: `buildable.search` by object, container and
PHID, `build.search` by PHID, buildable and plan, `target.search`,
`artifact.search`, `log.search`, the legacy queries), as JSON and as form
fields; then, as `--bot` (admin by default) and each diff's author, their
writes (`harbormaster_writes()`, a copy only: `queryautotargets` of the
Arcanist lint and unit targets with the lint and coverage results sent to
them, the code review bot's `work` with lint and unit results, `pass`, URI
artifacts external or not) and every page and read again (`--no-writes`
leaves the writes out). Each viewer also posts Harbormaster's dialogs as
JX.Workflow requests (`harbormaster_dialogs()`: build and buildable
commands, plan behaviors, disabling and running plans, adding, editing
and deleting steps, editing plans, downloading logs), with the CSRF token
of their session; and, with the writes, each user posts what Harbormaster's
dialogs and forms send (`harbormaster_web_writes()`, a copy only: plan
behaviors changed and back, disabling, runs, renames, empty names, step
edits, new plans and HTTP steps, their deletion, the builds' and
buildables' commands).

`--herald` prints a census of the copy's enabled Herald rules first
(`rule_census()`: which content types they run on, what Rust can't
evaluate of each, the fields, conditions and actions they use, read from
the Rust sources), then asks what Herald's users ask (`ask_herald()`):
the lists, their advanced searches and Saved Queries pages, every rule's
page, edit form and disable dialogs, the creation steps of every adapter
and rule type, every transcript in each view and the webhooks (their
pages, creation and edit forms, test and key dialogs, the last requests),
then the test console about every revision, a commit of each repository,
every project and a few rules (both steps: the object, then its event; the
dry runs write transcripts) and, as admin, every global rule's edit form
posted unchanged, as their authors every personal rule's (writes: a copy
only).

`--search-forms` asks instead what the search engines' own pages ask
(`ask_search_forms()`): the advanced search form, every builtin query and
the "Saved Queries" page of each engine an installed application has
(`SEARCH_ENGINES`, as PHP's engines list them on the dump), and the order
page of each, then the typeahead sources of the tokenizers those pages
draw (each source with a few prefixes, weighted by the pages drawing it)
and the hovercards, policy and subscriber links of their results. Only
GET requests.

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
import html.parser
import json
import os
import random
import re
import string
import subprocess
import sys
import time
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


MINT_TOKEN = '''<?php
require_once "/app/phabricator/scripts/init/init-script.php";
foreach (array_slice($argv, 1) as $name) {
  $user = id(new PhabricatorPeopleQuery())
    ->setViewer(PhabricatorUser::getOmnipotentUser())
    ->withUsernames(array($name))
    ->executeOne();
  $token = PhabricatorConduitToken::initializeNewToken(
    $user->getPHID(), PhabricatorConduitToken::TYPE_STANDARD);
  $token->save();
  echo $name."\\t".$token->getToken()."\\n";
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
    if "nobody" in names:
        # A visitor without any cookie (a crawler).
        minted["nobody"] = None
    names = [name for name in names if name not in ("anonymous", "nobody")]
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


# The links of the dashboard, panel, portal and menu applications a page
# draws (`href="..."`, and the `"href":"..."` of dropdown menus' and
# behaviors' data), as `--dashboards` follows them.
DASHBOARD_LINK = re.compile(
    r'(?:href="|"href":")((?:/dashboard/|/portal/|/home/menu/|/favorites/menu/'
    r'|/project/[0-9]+/item/|/W[0-9]+)[^"#]*)"')


def dashboard_links(urls, minted, viewers, jobs):
    """The links of the dashboard applications PHP's pages of `urls` draw
    for each viewer (`DASHBOARD_LINK`), not already in `urls`: `{viewer:
    {(link, workflow): pages}}`, `workflow` when the link is a workflow
    link (its tag's `data-sigil`, or its menu item's `"workflow":true`).
    Read from PHP's pages, which are what Rust's must be."""
    def links(job):
        viewer, url = job
        cookie = [] if minted[viewer] is None else ["-b", f"phsid={minted[viewer]}"]
        done = subprocess.run(
            ["curl", "-s", "--max-time", "120", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1",
             *cookie, STACK + url],
            capture_output=True, text=True, errors="replace", check=False)
        text = done.stdout.replace("\\/", "/").replace("&quot;", '"')
        found = set()
        for match in DASHBOARD_LINK.finditer(text):
            link = html.unescape(match.group(1))
            # JSON escapes (`\u0026`) in behaviors' data.
            link = re.sub(r"\\u([0-9a-f]{4})", lambda m: chr(int(m.group(1), 16)), link)
            if match.group(0).startswith("href="):
                start = text.rfind("<", 0, match.start())
                around = text[start:text.find(">", match.end()) + 1]
            else:
                start = text.rfind("{", 0, match.start())
                around = text[start:text.find("}", match.end()) + 1]
            workflow = "workflow" in around
            found.add((link, workflow))
        return viewer, url, found
    import concurrent.futures
    known = set(urls)
    result = {viewer: collections.defaultdict(set) for viewer in viewers}
    with concurrent.futures.ThreadPoolExecutor(jobs) as pool:
        for viewer, url, found in pool.map(links, [(v, u) for v in viewers for u in urls]):
            for link, workflow in found:
                if link not in known:
                    result[viewer][(link, workflow)].add(url)
    return result


def dashboard_writes(users, minted, tokens):
    """What users change on the edit forms of their dashboards, panels and
    portals (since `wip/dashboards-tail-4`), each posted to Rust as the
    form sends it, and to PHP when Rust leaves it (as nginx replays it),
    then undone the same way: the tags replaced by another project (a
    change which adds and removes), the view and then the edit policy
    given to a project the user is a member of. On the dashboards and
    panels each user authored and the portals they may edit (a copy only).
    `(viewer, kind, url, status, reason)` rows, and the pages written."""
    rows, written = [], set()
    public = [phid for (phid,) in query(
        "SELECT phid FROM phabricator_project.project WHERE viewPolicy = 'users' "
        "AND milestoneNumber IS NULL ORDER BY id")]

    def post(user, path, fields):
        body = urllib.parse.urlencode(fields + [("__csrf__", tokens[user])])
        status, reason = ask_rust([(path, minted[user], body, tokens[user] or None)], 1)[0]
        if status == "421":
            subprocess.run(
                ["curl", "-s", "-o", "/dev/null", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1",
                 "-b", f"phsid={minted[user]}", "--data", body, STACK + path],
                check=False)
        return status, reason

    def replaced(fields, key, values):
        out = [(k, v) for k, v in fields if k not in (key, key + "[]")]
        if key == "projectPHIDs":
            # No text input: browsers don't post the tokenizer's (disabled).
            return out + [(key + "[]", value) for value in values]
        return out + [(key, values)]

    for user in users:
        (phid,) = query("SELECT phid FROM phabricator_user.user "
                        f"WHERE userName = '{user}'")[0]
        teams = [team for (team,) in query(
            "SELECT e.src FROM phabricator_project.edge e JOIN phabricator_project.project p "
            f"ON p.phid = e.src WHERE e.type = 13 AND e.dst = '{phid}' "
            "AND p.milestoneNumber IS NULL ORDER BY p.id")]
        forms = [(f"/dashboard/edit/{did}/", f"/dashboard/view/{did}/") for (did,) in query(
            "SELECT id FROM phabricator_dashboard.dashboard "
            f"WHERE authorPHID = '{phid}' ORDER BY id")]
        forms += [(f"/dashboard/panel/edit/{wid}/", f"/W{wid}") for (wid,) in query(
            "SELECT id FROM phabricator_dashboard.dashboard_panel "
            f"WHERE authorPHID = '{phid}' AND isArchived = 0 ORDER BY id")]
        forms += [(f"/portal/edit/{oid}/", f"/portal/view/{oid}/view/manage/")
                  for (oid,) in query(
                      "SELECT id FROM phabricator_dashboard.dashboard_portal "
                      "WHERE editPolicy = 'users' ORDER BY id")]
        for path, page in forms:
            # The tokenizer's text input is disabled: browsers don't post
            # it (posted after the tags, it reads as no tags, and the
            # policy posts removed them).
            fields = [(k, v) for k, v in form_fields(path, minted[user])
                      if k != "projectPHIDs"]
            if not any(name == "editEngine" for name, _ in fields):
                continue
            changes = []
            tags = [v for k, v in fields if k == "projectPHIDs[]"]
            if any(k == "projectPHIDs.initial[]" for k, _ in fields) or tags:
                other = next((p for p in public if p not in tags), None)
                if other:
                    changes.append(("tags replaced", "projectPHIDs", [other], tags))
            if teams:
                for key in ("policy.view", "policy.edit"):
                    old = next((v for k, v in fields if k == key), None)
                    if old is not None and old != teams[0]:
                        changes.append((f"{key} given to a team", key, teams[0], old))
            for what, key, value, old in changes:
                status, reason = post(user, path, replaced(fields, key, value))
                rows.append((user, f"edit form: {what}", f"POST {path} ({what})",
                             status, reason))
                # The tokenizer's `initial` values are what the edit form
                # merges against (`projectPHIDs.initial[]`): the undo's are
                # the replaced ones, else the post changes nothing.
                undo = fields
                if key == "projectPHIDs":
                    undo = [(k, v) for k, v in fields if k != key + ".initial[]"]
                    undo += [(key + ".initial[]", v) for v in value]
                status, reason = post(user, path, replaced(undo, key, old))
                rows.append((user, f"edit form: {what}, undone",
                             f"POST {path} ({what}, undone)", status, reason))
                written.add(page)
    return rows, sorted(written)


def dashboard_link_kind(link):
    """A short kind for a dashboard link: its route, without IDs."""
    path = link.split("?")[0]
    path = re.sub(r"/[0-9]+(?=/|$)", "/N", path)
    path = re.sub(r"^/WN?[0-9]*$", "/W", path)
    path = re.sub(r"/(view|edit|hide|default|builtin)/[^/]+/", r"/\1/X/", path)
    return "link " + path + ("?" if "?" in link else "")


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


def project_requests():
    """What users do on the copy's projects beyond their pages, as
    `(phase, kind, path, data)`: `data` is `None` for a GET, `"workflow"`
    for the dialog of a `JX.Workflow` request, a dict for a post (`ajax`
    in it: a workflow post, else a form post). Phase `read` holds the
    forms and dialogs (the edit, picture and creation forms, the
    membership, watch, mail, archive, lock and subproject dialogs, the
    removal dialogs of the first member and watcher, the menu's
    configuration), phase `write` their posts, in an order which leaves
    each viewer's memberships as they were (join then leave, watch then
    unwatch, silence twice, archive then activate, the edit form posted
    unchanged, a user who is no viewer added and removed as a member, as
    a form and as a dialog, the viewer's own watch removed, the
    membership locked then unlocked), and phase `conduit` the
    `project.search`, `project.query` and `project.edit` calls of arc,
    moz-phab, Lando and BMO, with orders, cursors and builtin queries."""
    requests = []
    # A user who is no viewer's: added to each project and removed again.
    (outsider,) = query(
        "SELECT phid FROM phabricator_user.user WHERE isDisabled = 0 AND isSystemAgent = 0 "
        "AND userName NOT IN ('alice', 'admin', 'emilio', 'valentin') ORDER BY id LIMIT 1")[0]
    projects = query(
        "SELECT p.id, p.phid, p.name, p.icon, p.color, p.viewPolicy, p.editPolicy, "
        "p.joinPolicy, p.status, "
        # The form's hashtags: all but the primary one.
        "(SELECT GROUP_CONCAT(s.slug ORDER BY s.id SEPARATOR ', ') "
        "FROM phabricator_project.project_slug s WHERE s.projectPHID = p.phid "
        "AND s.slug != IFNULL(p.primarySlug, '')), "
        "(SELECT e.dst FROM phabricator_project.edge e WHERE e.src = p.phid AND e.type = 13 "
        "ORDER BY e.dateCreated, e.seq LIMIT 1), "
        "(SELECT e.dst FROM phabricator_project.edge e WHERE e.src = p.phid AND e.type = 49 "
        "ORDER BY e.dateCreated, e.seq LIMIT 1), "
        "(SELECT REPLACE(REPLACE(c.fieldValue, '\\n', '\\\\n'), '\\t', ' ') "
        "FROM phabricator_project.project_customfieldstorage c "
        "WHERE c.objectPHID = p.phid AND c.fieldIndex = '0.9QWd3nmyTs') "
        "FROM phabricator_project.project p ORDER BY p.id")
    workflow = {"__wflow__": "true", "ajax": True}
    dialog = {"__wflow__": "true", "__dialog__": "1", "ajax": True}
    read = [("project list form", "/project/query/advanced/", None),
            ("project create form", "/project/edit/", None),
            ("project create form", "/project/edit/form/default/", None)]
    for (pid, phid, name, icon, color, view, edit, join, status, slug, member, watcher,
         description) in projects:
        pages = [
            ("edit form", f"/project/edit/{pid}/"),
            ("picture form", f"/project/picture/{pid}/"),
            ("subproject form", f"/project/edit/?parent={pid}"),
            ("milestone form", f"/project/edit/?milestone={pid}"),
            ("menu configuration", f"/project/{pid}/item/configure/"),
            ("menu configuration", f"/project/{pid}/item/configure/global/"),
        ]
        dialogs = [
            ("add members", f"/project/members/{pid}/add/"),
            ("join", f"/project/update/{pid}/join/"),
            ("leave", f"/project/update/{pid}/leave/"),
            ("watch", f"/project/watch/{pid}/"),
            ("unwatch", f"/project/unwatch/{pid}/"),
            ("silence", f"/project/silence/{pid}/"),
            ("archive", f"/project/archive/{pid}/"),
            ("lock", f"/project/lock/{pid}/"),
            ("subproject warning", f"/project/warning/{pid}/"),
        ]
        if member and member != "NULL":
            dialogs.append(("remove member", f"/project/members/{pid}/remove/?phid={member}"))
        if watcher and watcher != "NULL":
            dialogs.append(("remove watcher",
                            f"/project/watchers/{pid}/remove/?phid={watcher}"))
        read += [(kind, path, None) for kind, path in pages]
        for kind, path in dialogs:
            read.append((f"{kind} dialog", path, None))
            read.append((f"{kind} dialog workflow", path, "workflow"))
        writes = [
            ("join", f"/project/update/{pid}/join/", dialog),
            ("leave", f"/project/update/{pid}/leave/", dialog),
            ("watch", f"/project/watch/{pid}/", {**dialog, "via": "profile"}),
            ("unwatch", f"/project/unwatch/{pid}/", {**dialog, "via": "profile"}),
            ("silence", f"/project/silence/{pid}/", dialog),
            ("silence", f"/project/silence/{pid}/", dialog),
            ("archive", f"/project/archive/{pid}/", dialog),
            ("archive", f"/project/archive/{pid}/", dialog),
            ("edit unchanged", f"/project/edit/{pid}/", {
                "__form__": "1", "editEngine": "true", "name": name,
                "std:project:internal:description":
                    "" if description in (None, "NULL") else
                    description.replace("\\n", "\n"),
                "icon": icon, "color": color, "slugs": "" if slug in (None, "NULL") else slug,
                "policy.view": view, "policy.edit": edit, "policy.join": join}),
        ]
        # A browser sends a textarea's lines with CRLF.
        edited = writes[-1][2]
        text = edited["std:project:internal:description"]
        writes += [
            ("edit description", f"/project/edit/{pid}/", {
                **edited, "std:project:internal:description":
                    (text + "\n\nEdited.").replace("\n", "\r\n")}),
            ("edit description", f"/project/edit/{pid}/", {
                **edited, "std:project:internal:description": text.replace("\n", "\r\n")}),
        ]
        # Members added and removed, a watcher removed, the membership
        # locked and unlocked (`wip/projects-tail-2`).
        writes += [
            ("add member", f"/project/members/{pid}/add/",
             {"__form__": "1", "memberPHIDs[0]": outsider}),
            ("remove member", f"/project/members/{pid}/remove/",
             {"__form__": "1", "phid": outsider}),
            ("add member", f"/project/members/{pid}/add/",
             {**dialog, "memberPHIDs[0]": outsider}),
            ("remove member", f"/project/members/{pid}/remove/",
             {**dialog, "phid": outsider}),
            ("watch", f"/project/watch/{pid}/", dialog),
            ("remove watcher", f"/project/watchers/{pid}/remove/", "self"),
            ("lock", f"/project/lock/{pid}/", dialog),
            ("lock", f"/project/lock/{pid}/", dialog),
        ]
        requests += [("write", f"{kind} post", path, data) for kind, path, data in writes]
    # The creation form posted as a browser posts it (`wip/projects-tail-5`):
    # a project per viewer (`{viewer}` in a value is the viewer's name),
    # with and without members, and a subproject (PHP's).
    created = {"__form__": "1", "editEngine": "true", "name": "Census {viewer} web",
               "std:project:internal:description": "Made by the census.\r\nSee D1.",
               "std:project:internal:description_metadata": "{}", "icon": "group",
               "color": "red", "slugs": "census_{viewer}_web", "policy.view": "users",
               "policy.edit": "users", "policy.join": "users"}
    requests += [
        ("write", "create post", "/project/edit/", created),
        ("write", "create post", "/project/edit/form/default/",
         {**created, "name": "Census {viewer} form", "slugs": "",
          "members[0]": outsider, "std:project:internal:description": ""}),
        ("write", "create subproject post", f"/project/edit/?parent={projects[0][0]}",
         {**created, "name": "Census {viewer} sub", "slugs": ""}),
    ]
    requests = [("read", kind, path, data) for kind, path, data in read] + requests
    slugs = [slug for (slug,) in query(
        "SELECT primarySlug FROM phabricator_project.project WHERE primarySlug IS NOT NULL "
        "ORDER BY id")]
    phids = [p[1] for p in projects]
    calls = [
        ("project.search slugs", "project.search", {"constraints": {"slugs": slugs[:5]}}),
        ("project.search one slug", "project.search", {"constraints": {"slugs": [slugs[0]]}}),
        ("project.search phids", "project.search", {"constraints": {"phids": phids[:10]}}),
        ("project.search members", "project.search",
         {"constraints": {"phids": phids[:5]}, "attachments": {"members": True}}),
        ("project.search watchers", "project.search",
         {"constraints": {"phids": phids[:5]}, "attachments": {"watchers": True}}),
        ("project.search ancestors", "project.search",
         {"constraints": {"phids": phids[:5]}, "attachments": {"ancestors": True}}),
        ("project.search name", "project.search", {"constraints": {"name": "reviewers"}}),
        ("project.search query", "project.search", {"constraints": {"query": "reviewers"}}),
        ("project.search all", "project.search", {}),
        ("project.search limit", "project.search", {"limit": 10}),
        ("project.search isMilestone", "project.search", {"constraints": {"isMilestone": False}}),
        ("project.search isRoot", "project.search", {"constraints": {"isRoot": True}}),
        ("project.search icons", "project.search", {"constraints": {"icons": ["group"]}}),
        ("project.search colors", "project.search", {"constraints": {"colors": ["red"]}}),
        ("project.search active", "project.search", {"queryKey": "active"}),
        ("project.search joined", "project.search", {"queryKey": "joined"}),
        ("project.query slugs", "project.query", {"slugs": slugs[:5]}),
        ("project.query phids", "project.query", {"phids": phids[:5]}),
        ("project.query names", "project.query", {"names": ["secure-revision"]}),
        ("project.query members", "project.query", {"members": ["PHID-USER-none"]}),
        ("project.search ids", "project.search", {"constraints": {"ids": [1, 2, 3]}}),
        ("project.search order name", "project.search", {"order": "name"}),
        ("project.search order newest", "project.search", {"order": "newest"}),
        ("project.search order oldest", "project.search", {"order": "oldest"}),
        ("project.search order vector", "project.search", {"order": ["name"]}),
        ("project.search after", "project.search", {"limit": 5, "after": "5"}),
        ("project.search before", "project.search", {"limit": 5, "before": "30"}),
        ("project.search all key", "project.search", {"queryKey": "all"}),
        ("project.search watching", "project.search", {"queryKey": "watching"}),
        ("project.search depth", "project.search", {"constraints": {"maxDepth": 0}}),
        ("project.search parents", "project.search", {"constraints": {"parents": phids[:2]}}),
        ("project.search ancestors c", "project.search",
         {"constraints": {"ancestors": phids[:2]}}),
        ("project.search slug and member", "project.search",
         {"constraints": {"slugs": slugs[:2]}, "attachments": {"members": True,
                                                              "watchers": True}}),
        ("project.query status", "project.query", {"status": "status-active"}),
        ("project.query limit", "project.query", {"limit": 5, "offset": 5}),
    ]
    users = [u for (u,) in query(
        "SELECT phid FROM phabricator_user.user WHERE isDisabled = 0 AND isSystemAgent = 0 "
        "ORDER BY id LIMIT 3")]
    calls += [
        ("project.search members constraint", "project.search",
         {"constraints": {"members": users[:1]}}),
        ("project.search watchers constraint", "project.search",
         {"constraints": {"watchers": users[:1]}}),
    ]
    for (pid, phid, *_rest) in projects[:3]:
        edits = [
            ("no-op", []),
            # What BMO's group sync sends.
            ("members.add", [{"type": "members.add", "value": users[1:2]}]),
            ("members.remove", [{"type": "members.remove", "value": users[1:2]}]),
            ("members.set", [{"type": "members.set", "value": users[:2]}]),
            ("description", [{"type": "description", "value": "Synced.\nFrom BMO."}]),
            ("view policy", [{"type": "view", "value": phids[1]}]),
            ("policies", [{"type": "edit", "value": "admin"}, {"type": "join", "value": "admin"}]),
        ]
        calls += [(f"project.edit {kind}", "project.edit",
                   {"objectIdentifier": phid, "transactions": transactions})
                  for kind, transactions in edits]
    calls.append(("project.edit create", "project.edit", {"transactions": [
        {"type": "name", "value": "census-new-group"},
        {"type": "description", "value": "A group."},
        {"type": "view", "value": "admin"}, {"type": "edit", "value": "admin"},
        {"type": "join", "value": "admin"}, {"type": "members.set", "value": users[:1]}]}))
    requests += [("conduit", kind, f"/api/{method}", params) for kind, method, params in calls]
    return requests


# The subprojects and milestones `--projects` makes through PHP before it
# asks anything (`wip/projects-tail-6`): the dump has none, and their pages,
# forms and dialogs, and their parents', are what the hierarchy adds. Each
# `(name, kind, parent)`: `parent` is the index of a root project among
# those with the policies "users" (by ID), or the name of one made first.
PROJECT_HIERARCHY = [
    ("Census Subproject", "parent", 0),
    ("Census Milestone", "milestone", 0),
    ("Census Second Milestone", "milestone", 0),
    ("Census Subproject Milestone", "milestone", "Census Subproject"),
    ("Census Other Milestone", "milestone", 1),
]


def project_hierarchy():
    """Makes `PROJECT_HIERARCHY` through PHP as admin, each project unless
    one of its name exists, so runs before and after on the same copy ask
    the same projects: subprojects by `project.edit`
    (`PARITY_ADMIN_TOKEN`), milestones by the creation form (PHP's
    `project.edit` fails on a `milestone` transaction)."""
    token = os.environ.get("PARITY_ADMIN_TOKEN")
    if not token:
        return
    phsid = sessions(["admin"])["admin"]
    csrf = csrf_token(phsid)
    roots = [phid for (phid,) in query(
        "SELECT phid FROM phabricator_project.project WHERE parentProjectPHID IS NULL "
        "AND viewPolicy = 'users' AND editPolicy = 'users' AND status = 0 ORDER BY id")]
    for name, kind, parent in PROJECT_HIERARCHY:
        named = dict(query("SELECT name, phid FROM phabricator_project.project"))
        if name in named:
            continue
        parent_phid = named.get(parent) if isinstance(parent, str) else roots[parent]
        if kind == "milestone":
            (parent_id,) = query("SELECT id FROM phabricator_project.project "
                                 f"WHERE phid = '{parent_phid}'")[0]
            subprocess.run(
                ["curl", "-s", "-o", "/dev/null", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1",
                 "-b", f"phsid={phsid}", "-d", "__form__=1", "-d", "editEngine=true",
                 "--data-urlencode", f"name={name}", "--data-urlencode", f"__csrf__={csrf}",
                 f"{STACK}/project/edit/?milestone={parent_id}"], check=False)
            continue
        params = {"transactions": [{"type": kind, "value": parent_phid},
                                   {"type": "name", "value": name}],
                  "__conduit__": {"token": token}}
        subprocess.run(
            ["curl", "-s", "-o", "/dev/null", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1",
             "--data-urlencode", f"params={json_text(params)}", "-d", "output=json",
             "-d", "__conduit__=1", f"{STACK}/api/project.edit"], check=False)


# The project links PHP's project pages draw (`href="..."`, and the
# `"href":"..."` of dropdown menus and behaviors), as `--projects` follows
# them (`wip/projects-tail-6`).
PROJECT_LINK = re.compile(r'(?:href="|"href":")((?:/project/|/tag/)[^"#]*)"')


def project_links(urls, minted, viewers, jobs):
    """The project links PHP's pages of `urls` draw for each viewer, not
    in `urls`: `{viewer: {(link, workflow): pages}}` (`dashboard_links()`
    with `PROJECT_LINK`)."""
    def links(job):
        viewer, url = job
        cookie = [] if minted[viewer] is None else ["-b", f"phsid={minted[viewer]}"]
        done = subprocess.run(
            ["curl", "-s", "--max-time", "120", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1",
             *cookie, STACK + url],
            capture_output=True, text=True, errors="replace", check=False)
        text = done.stdout.replace("\\/", "/").replace("&quot;", '"')
        found = set()
        for match in PROJECT_LINK.finditer(text):
            link = html.unescape(match.group(1))
            link = re.sub(r"\\u([0-9a-f]{4})", lambda m: chr(int(m.group(1), 16)), link)
            if match.group(0).startswith("href="):
                start = text.rfind("<", 0, match.start())
                around = text[start:text.find(">", match.end()) + 1]
            else:
                start = text.rfind("{", 0, match.start())
                around = text[start:text.find("}", match.end()) + 1]
            found.add((link, "workflow" in around))
        return viewer, url, found
    import concurrent.futures
    known = set(urls)
    result = {viewer: collections.defaultdict(set) for viewer in viewers}
    with concurrent.futures.ThreadPoolExecutor(jobs) as pool:
        for viewer, url, found in pool.map(links, [(v, u) for v in viewers for u in urls]):
            for link, workflow in found:
                if link not in known:
                    result[viewer][(link, workflow)].add(url)
    return result


def ask_projects(viewers, minted, jobs):
    """Asks `project_requests()` of every viewer (Conduit as the viewers
    with an API token in `PARITY_<NAME>_TOKEN`): reads concurrently,
    writes one at a time per viewer. Returns `(viewer, kind, url, status,
    reason)` rows."""
    import json
    tokens = {viewer: csrf_token(minted[viewer]) if viewer != "anonymous" else ""
              for viewer in viewers}
    project_hierarchy()
    listed = project_requests()
    results = []
    # The viewers' PHIDs, for the removal of their own watch (`"self"`).
    phids = dict(query("SELECT userName, phid FROM phabricator_user.user"))

    def run(batch, jobs):
        asks, shown = [], []
        for viewer, (phase, kind, path, data) in batch:
            if phase == "conduit":
                token = os.environ.get(f"PARITY_{viewer.upper()}_TOKEN")
                if not token:
                    continue
                params = {**data, "__conduit__": {"token": token}}
                body = urllib.parse.urlencode({"params": json_text(params), "output": "json",
                                               "__conduit__": "1"})
                asks.append((path, "-", body, None))
                shown.append((viewer, kind, f"{path} {json_text(data)[:120]}"))
                continue
            if data is None:
                asks.append((path, minted[viewer]))
                shown.append((viewer, kind, path))
                continue
            if data == "self":
                data = {"__wflow__": "true", "__dialog__": "1", "ajax": True,
                        "phid": phids.get(viewer, "")}
            fields = {"__wflow__": "true", "ajax": True} if data == "workflow" else dict(data)
            fields = {key: value.replace("{viewer}", viewer) if isinstance(value, str) else value
                      for key, value in fields.items()}
            ajax = fields.pop("ajax", False)
            body = {**({"__ajax__": "true", "__metablock__": "1"} if ajax else {}), **fields,
                    "__csrf__": tokens[viewer]}
            asks.append((path, minted[viewer], urllib.parse.urlencode(body),
                         (tokens[viewer] or None) if ajax else None))
            extra = "&".join(f"{k}={v}" for k, v in fields.items()
                             if k not in ("__wflow__", "__dialog__"))[:120]
            shown.append((viewer, kind, f"POST {path} {extra}".rstrip()))
        answers = ask_rust(asks, jobs)
        results.extend((viewer, kind, url, status, reason)
                       for (viewer, kind, url), (status, reason) in zip(shown, answers))

    users = [viewer for viewer in viewers if viewer not in ("anonymous", "nobody")]
    # PHP writes the builtin images of the project picture form the first
    # time it draws one (`loadBuiltin()`: the images of
    # `resources/builtin/projects/v3/`, and the icon and color picture of
    # each icon and color), as it did long ago on real installs: it draws
    # the form of the first project of each icon and color, as admin.
    if users:
        session = minted.get("admin") or minted[users[0]]
        firsts = query("SELECT MIN(id) FROM phabricator_project.project "
                       "WHERE parentProjectPHID IS NULL GROUP BY icon, color")
        for (pid,) in firsts:
            subprocess.run(["curl", "-s", "-o", "/dev/null", "-x", PROXY, "-H",
                            "X-Phab-Skip-Rust: 1", "-b", f"phsid={session}",
                            f"{STACK}/project/picture/{pid}/"], check=False)
    run([(viewer, r) for viewer in viewers for r in listed if r[0] == "read"], jobs)
    # The project pages themselves and the project links they draw
    # (`wip/projects-tail-6`): menus' items, the hierarchy's links, lists
    # with parameters; workflow links as their dialog's request.
    shown_pages = ["/project/", "/project/query/all/", "/project/query/active/",
                   "/project/query/joined/", "/project/query/watching/"]
    for pid, slug in query(
            "SELECT p.id, (SELECT s.slug FROM phabricator_project.project_slug s "
            "WHERE s.projectPHID = p.phid ORDER BY s.id LIMIT 1) "
            "FROM phabricator_project.project p ORDER BY p.id"):
        shown_pages += [f"/project/{page}/{pid}/" for page in (
            "view", "profile", "members", "subprojects", "manage")]
        if slug and slug != "NULL":
            shown_pages.append(f"/tag/{slug}/")
    run([(viewer, ("read", "project page", url, None)) for viewer in viewers
         for url in shown_pages], jobs)
    asked = {r[2] for r in listed} | set(shown_pages)
    found = project_links(shown_pages, minted, viewers, jobs)
    linked = []
    for viewer in viewers:
        for link, workflow in sorted(found[viewer]):
            if link in asked:
                continue
            kind = "link " + re.sub(r"/[0-9]+(?=/|$)", "/N", link.split("?")[0]) \
                + ("?" if "?" in link else "")
            linked.append((viewer, ("read", kind + (" dialog" if workflow else ""), link,
                                    "workflow" if workflow else None)))
    print(f"{len(linked)} project link requests", file=sys.stderr)
    run(linked, jobs)
    run([(viewer, r) for viewer in users for r in listed if r[0] == "conduit"], jobs)
    for viewer in users:
        run([(viewer, r) for r in listed if r[0] == "write"], 1)
    # Requests nginx sends to PHP never reach Rust, whatever Rust answers
    # them (until `wip/projects-tail-5`, the creation, subproject and
    # milestone forms counted as Rust's for their 404).
    routed = nginx_routes()
    for index, (viewer, kind, url, status, reason) in enumerate(results):
        path = url.split(" ")[1] if url.startswith("POST ") else url.split(" ")[0]
        if not routed(path.split("?")[0]):
            results[index] = (viewer, kind, url, status, "(nginx sends it to PHP)")
    return results


# The panels of `/settings/` a user has (`PhabricatorSettingsPanel`s), and
# those of the edit engine whose forms post their settings.
SETTINGS_PANELS = [
    "datetime", "language", "diff", "display", "editor", "external", "multifactor",
    "password", "ssh", "vcspassword", "email", "emaildelivery", "emailformat",
    "emailpreferences", "activity", "apitokens", "sessions", "tokens", "search",
    "notifications", "conpherence", "bogus"]
FORM_PANELS = ["datetime", "language", "diff", "display", "editor", "emaildelivery",
               "emailformat", "search"]
PEOPLE_DATASOURCES = [
    "PhabricatorPeopleDatasource", "PhabricatorPeopleUserFunctionDatasource",
    "PhabricatorPeopleAnyOwnerDatasource", "PhabricatorPeopleNoOwnerDatasource",
    "PhabricatorPeopleOwnerDatasource", "PhabricatorViewerDatasource"]


class FormFields(html.parser.HTMLParser):
    """The fields a browser posts from the form whose action is `action`:
    hidden and text inputs, checked boxes and radios, each select's
    selected option (or its first), textareas."""

    def __init__(self, action):
        super().__init__(convert_charrefs=True)
        self.action, self.inside, self.fields = action, False, []
        self.select, self.first, self.chosen, self.area = None, None, None, None

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if tag == "form":
            # A form without an action posts to its page.
            self.inside = (attrs.get("action") or self.action).split("?")[0] == self.action
        if not self.inside:
            return
        name = attrs.get("name")
        if tag == "input" and name:
            kind = (attrs.get("type") or "text").lower()
            if kind in ("checkbox", "radio") and "checked" not in attrs:
                return
            if kind in ("submit", "button", "image", "file"):
                return
            self.fields.append((name, attrs.get("value") or ""))
        elif tag == "select" and name:
            self.select, self.first, self.chosen = name, None, None
        elif tag == "option" and self.select:
            value = attrs.get("value", "")
            if self.first is None:
                self.first = value
            if "selected" in attrs:
                self.chosen = value
        elif tag == "textarea" and name:
            self.area = [name, ""]

    def handle_data(self, data):
        if self.area is not None:
            self.area[1] += data

    def handle_endtag(self, tag):
        if tag == "form":
            self.inside = False
        elif tag == "select" and self.select:
            chosen = self.chosen if self.chosen is not None else self.first
            if chosen is not None:
                self.fields.append((self.select, chosen))
            self.select = None
        elif tag == "textarea" and self.area is not None:
            # A browser posts a textarea's lines with CRLF.
            self.fields.append((self.area[0], self.area[1].lstrip("\n").replace("\n", "\r\n")))
            self.area = None


def form_fields(path, phsid):
    """The fields of the form of Rust's page `path` (else PHP's) posting to
    `path`, as the viewer `phsid` sees it, without its CSRF token."""
    for skip in ("", "1"):
        done = subprocess.run(
            ["docker", "exec", NGINX, "curl", "-s", "--max-time", "120", "-H",
             f"Host: {HOST}", "-b", f"phsid={phsid}", RUST_URL + path]
            if not skip else
            ["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1", "-b", f"phsid={phsid}",
             STACK + path],
            capture_output=True, text=True, errors="replace", check=False)
        parser = FormFields(path)
        parser.feed(done.stdout)
        fields = [(k, v) for k, v in parser.fields if k != "__csrf__"]
        if fields:
            return fields
    return []


def people_requests(viewers):
    """What users and bots do with people and settings, as `(phase, kind,
    path, data)` (`data` as in `project_requests()`; for phase `conduit`,
    `path` is the method and `data` its parameters). Phase `read`: the
    people lists and searches, every profile and its pages, the
    administrators' dialogs, every settings panel of the viewer's own
    settings and of other users', the global defaults and the settings
    list; phase `ajax`: the people datasources and their browse dialogs,
    the settings Ajax (`adjust`, `timezone`, `issue`); phase `conduit`:
    `user.search`, `user.query`, `user.whoami`, `user.find` and
    `bugzilla.account.search` as moz-phab, Lando, BMO and the bots call
    them; phase `write`: every preference panel posted unchanged, then
    with a value changed and back, Email Preferences, the profile form
    unchanged, a saved people search (`{viewer}` in a path is the
    viewer's name, `{id}` their ID)."""
    requests = []
    users = query("SELECT id, userName, phid, isSystemAgent, isMailingList, isDisabled, "
                  "isApproved FROM phabricator_user.user ORDER BY id")
    read = [("people list", url) for url in (
        "/people/", "/people/query/all/", "/people/query/active/", "/people/query/approval/",
        "/people/query/advanced/", "/people/?username=alice", "/people/?nameLike=al",
        "/people/?isAdmin=1", "/people/?isDisabled=1", "/people/?isBot=1",
        "/people/?isMailingList=1", "/people/?needsApproval=1", "/people/?query=alice",
        "/people/query/all/?order=username", "/people/query/all/?order=oldest",
        "/people/query/all/?order=relevance", "/people/?usernames=alice,bob",
        "/people/?createdStart=2020-01-01", "/people/invite/", "/people/logs/",
        "/people/logs/query/all/", "/people/logs/query/advanced/")]
    read += [("settings list", url) for url in (
        "/settings/", "/settings/query/all/", "/settings/query/advanced/",
        "/settings/builtin/global/", "/settings/builtin/global/page/datetime/",
        "/settings/builtin/global/page/display/")]
    for uid, name, phid, bot, mlist, disabled, approved in users:
        tags = ("bot " if bot == "1" else "") + ("list " if mlist == "1" else "") \
            + ("disabled " if disabled == "1" else "") + ("unapproved " if approved == "0" else "")
        read += [(f"{tags}profile", f"/p/{name}/"),
                 (f"{tags}profile pages", f"/people/revisions/{uid}/"),
                 (f"{tags}profile pages", f"/people/commits/{uid}/"),
                 (f"{tags}profile manage", f"/people/manage/{uid}/"),
                 (f"{tags}profile edit form", f"/people/editprofile/{uid}/"),
                 (f"{tags}profile picture form", f"/people/picture/{uid}/"),
                 (f"{tags}other's settings", f"/settings/user/{name}/"),
                 (f"{tags}other's settings", f"/settings/user/{name}/page/display/")]
        for dialog in ("disable", "disapprove", "empower", "rename", "delete", "welcome",
                       "approve"):
            read.append((f"{tags}people {dialog} dialog", f"/people/{dialog}/{uid}/"))
            read.append((f"{tags}people {dialog} dialog workflow",
                         f"/people/{dialog}/{uid}/", "workflow"))
    # `wip/people-tail-6`: what else users reach from people pages: each
    # user's hovercard (as `JX.HovercardList` posts it), the approve
    # dialog's other entries, the creation forms, activity log entries,
    # the list's next pages, other users' panels (administrators edit
    # bots' and mailing lists' settings).
    for uid, name, phid, bot, mlist, disabled, approved in users:
        read.append(("user hovercard", "/search/hovercard/",
                     {"cards": json_text({f"{phid}/": {"objectPHID": phid}}), "ajax": True}))
        read.append(("approve dialog via profile", f"/people/approve/{uid}/via/profile/"))
        if bot == "1" or mlist == "1":
            for panel in ("datetime", "diff", "emailpreferences", "emaildelivery", "ssh",
                          "apitokens"):
                read.append((f"{'bot' if bot == '1' else 'list'}'s settings {panel}",
                             f"/settings/user/{name}/page/{panel}/"))
    read += [("people creation form", url) for url in (
        "/people/create/", "/people/new/standard/", "/people/new/bot/", "/people/new/list/",
        "/people/new/bogus/", "/people/invite/send/")]
    read += [("activity log entry", f"/people/logs/{log}/") for (log,) in query(
        "SELECT id FROM phabricator_user.user_log ORDER BY id DESC LIMIT 20")]
    ids_desc = [u[0] for u in sorted(users, key=lambda u: -int(u[0]))]
    read += [("people list page", f"/people/query/{key}/?after={cursor}")
             for key in ("all", "active") for cursor in ids_desc[99:400:100]]
    read += [("people list", url) for url in (
        "/people/?isAdmin=0", "/people/?isBot=0&isMailingList=0", "/people/?usernames[]=alice",
        "/people/?nameLike=bob&order=username", "/people/query/active/?order=oldest",
        "/people/?query=al&order=relevance", "/people/?limit=5", "/people/?mfa=1")]
    read += [("own settings", "/settings/user/{viewer}/")]
    for panel in SETTINGS_PANELS:
        read.append((f"settings panel {panel}", f"/settings/user/{{viewer}}/page/{panel}/"))
        read.append((f"settings panel redirect", f"/settings/panel/{panel}/"))
        read.append((f"settings panel {panel} workflow",
                     f"/settings/user/{{viewer}}/page/{panel}/", "workflow"))
    requests += [("read", kind, path, rest[0] if rest else None)
                 for kind, path, *rest in read]
    names = [u[1] for u in users]
    prefixes = ["", "a", "al", "ad", "bo", "em", "x"] + [n[:2] for n in names[:8]]
    ajax = []
    for source in PEOPLE_DATASOURCES:
        for prefix in dict.fromkeys(prefixes):
            fields = {"q": prefix, "raw": prefix, "__ajax__": "true", "__metablock__": "1"}
            ajax.append((f"typeahead {source}",
                         f"/typeahead/class/{source}/?" + urllib.parse.urlencode(fields), None))
        ajax.append((f"typeahead browse {source}", f"/typeahead/browse/{source}/", "workflow"))
        ajax.append((f"typeahead browse {source}", f"/typeahead/browse/{source}/",
                     {"q": "a", "format": "html", "ajax": True}))
    ajax += [
        ("settings adjust", "/settings/adjust/", {"key": "diff-filetree", "value": "1",
                                                  "ajax": True}),
        ("settings adjust", "/settings/adjust/", {"key": "diff-filetree", "value": "0",
                                                  "ajax": True}),
        ("settings adjust", "/settings/adjust/", {"key": "resource-unread", "value": "x",
                                                  "ajax": True}),
        ("settings adjust", "/settings/adjust/", {"key": "inline-comment-panel", "value": "1",
                                                  "ajax": True}),
        ("settings timezone", "/settings/timezone/-60/", "workflow"),
        ("settings timezone", "/settings/timezone/0/", "workflow"),
        ("settings timezone", "/settings/timezone/300/", "workflow"),
        ("settings issue", "/settings/issue/", "workflow"),
    ]
    requests += [("ajax", kind, path, data) for kind, path, data in ajax]
    phids = [u[2] for u in users]
    enabled = [u for u in users if u[5] == "0" and u[3] == "0" and u[4] == "0"]
    calls = [
        ("user.whoami", "user.whoami", {}),
        ("user.search all", "user.search", {}),
        ("user.search limit", "user.search", {"limit": 10}),
        ("user.search usernames", "user.search", {"constraints": {"usernames": names[:5]}}),
        ("user.search one username", "user.search", {"constraints": {"usernames": names[:1]}}),
        ("user.search phids", "user.search", {"constraints": {"phids": phids[:10]}}),
        ("user.search ids", "user.search", {"constraints": {"ids": [int(u[0]) for u in users[:5]]}}),
        ("user.search nameLike", "user.search", {"constraints": {"nameLike": "al"}}),
        ("user.search query", "user.search", {"constraints": {"query": "alice"}}),
        ("user.search isAdmin", "user.search", {"constraints": {"isAdmin": True}}),
        ("user.search isDisabled", "user.search", {"constraints": {"isDisabled": False}}),
        ("user.search isBot", "user.search", {"constraints": {"isBot": True}}),
        ("user.search isMailingList", "user.search", {"constraints": {"isMailingList": False}}),
        ("user.search needsApproval", "user.search", {"constraints": {"needsApproval": True}}),
        ("user.search createdStart", "user.search", {"constraints": {"createdStart": 0}}),
        ("user.search availability", "user.search",
         {"constraints": {"phids": phids[:5]}, "attachments": {"availability": True}}),
        ("user.search queryKey active", "user.search", {"queryKey": "active"}),
        ("user.search queryKey all", "user.search", {"queryKey": "all"}),
        ("user.search queryKey approval", "user.search", {"queryKey": "approval"}),
        ("user.search order", "user.search", {"order": "username"}),
        ("user.search order newest", "user.search", {"order": "newest"}),
        ("user.search order relevance", "user.search",
         {"order": "relevance", "constraints": {"query": "al"}}),
        ("user.search after", "user.search", {"limit": 5, "after": users[5][0]}),
        ("user.search before", "user.search", {"limit": 5, "before": users[5][0]}),
        ("user.query", "user.query", {}),
        ("user.query usernames", "user.query", {"usernames": names[:5]}),
        ("user.query phids", "user.query", {"phids": phids[:5]}),
        ("user.query ids", "user.query", {"ids": [int(u[0]) for u in users[:5]]}),
        ("user.query emails", "user.query", {"emails": ["alice@example.com"]}),
        ("user.query realnames", "user.query", {"realnames": ["Alice"]}),
        ("user.query isAdmin", "user.query", {"isAdmin": True}),
        ("user.query limit offset", "user.query", {"limit": 5, "offset": 5}),
        ("user.find", "user.find", {"aliases": names[:3]}),
        ("bugzilla.account.search", "bugzilla.account.search", {"phids": phids[:5]}),
        ("bugzilla.account.search ids", "bugzilla.account.search", {"ids": ["1", "2"]}),
        ("user.edit no-op", "user.edit", {"objectIdentifier": "{phid}", "transactions": []}),
    ]
    calls += [(f"user.search {u[1]}", "user.search", {"constraints": {"usernames": [u[1]]}})
              for u in enabled[:10]]
    requests += [("conduit", kind, method, params) for kind, method, params in calls]
    dialog = {"__wflow__": "true", "__dialog__": "1", "ajax": True}
    writes = [("form", f"{panel} unchanged", f"/settings/user/{{viewer}}/page/{panel}/", None)
              for panel in FORM_PANELS + ["emailpreferences"]]
    writes += [
        ("change", "datetime week start", "/settings/user/{viewer}/page/datetime/",
         {"week-start-day": "1"}),
        ("change", "datetime 24h", "/settings/user/{viewer}/page/datetime/",
         {"time-format": "H:i"}),
        ("change", "display monospaced", "/settings/user/{viewer}/page/display/",
         {"monospaced": "12px \"Courier\""}),
        ("change", "display titles", "/settings/user/{viewer}/page/display/",
         {"titles": "text"}),
        ("change", "display high contrast", "/settings/user/{viewer}/page/display/",
         {"resource-postprocessor": "contrast"}),
        ("change", "diff unified", "/settings/user/{viewer}/page/diff/",
         {"diff-unified": "unified"}),
        ("change", "email delivery", "/settings/user/{viewer}/page/emaildelivery/",
         {"self-mail": "1"}),
        ("change", "language pronoun", "/settings/user/{viewer}/page/language/",
         {"pronoun": "f"}),
        ("change", "editor", "/settings/user/{viewer}/page/editor/",
         {"editor": "vscode://file/%f:%l"}),
        # `wip/people-tail-6`: values PHP refuses, and profile changes.
        ("change", "datetime unknown time zone", "/settings/user/{viewer}/page/datetime/",
         {"timezone": "Bogus/Zone"}),
        ("change", "editor unsafe protocol", "/settings/user/{viewer}/page/editor/",
         {"editor": "javascript:alert(1)"}),
        ("change", "display unusual font", "/settings/user/{viewer}/page/display/",
         {"monospaced": "<b>bold</b>"}),
        ("change", "language unknown translation", "/settings/user/{viewer}/page/language/",
         {"translation": "bogus"}),
        ("change", "profile title", "/people/editprofile/{id}/", {"title": "Engineer"}),
        ("change", "profile blurb mentions", "/people/editprofile/{id}/",
         {"blurb": "Hello @bob, see D1 and {F1}."}),
        ("change", "profile real name", "/people/editprofile/{id}/", {"realName": "Someone"}),
        ("form", "profile unchanged", "/people/editprofile/{id}/", None),
        ("form", "people search", "/people/query/advanced/", None),
        ("post", "people search saved", "/people/query/advanced/",
         {"usernames": "alice", "nameLike": "", "order": "newest"}),
        ("post", "settings adjust workflow", "/settings/adjust/", dict(dialog, key="x")),
    ]
    requests += [("write", kind, path, (how, data)) for how, kind, path, data in writes]
    return requests


def nginx_routes():
    """The `location`s of `rust/nginx/` which send requests to Rust, as
    predicates on a path: requests nginx sends to PHP never reach Rust."""
    here = os.path.dirname(os.path.abspath(__file__))
    tests = []
    for name in ("rust-web.conf", "rust-routes.conf"):
        with open(os.path.join(here, "..", "nginx", name)) as conf:
            for line in conf:
                found = re.match(r"\s*location\s+(=|~|\^~)\s+(\S+)\s*\{", line)
                if not found:
                    continue
                kind, target = found.groups()
                # Regexes with `{}` are quoted (nginx reads `{` as a block).
                if len(target) > 1 and target[0] == target[-1] == '"':
                    target = target[1:-1]
                if kind == "=":
                    tests.append(lambda path, target=target: path == target)
                elif kind == "^~":
                    tests.append(lambda path, target=target: path.startswith(target))
                else:
                    tests.append(lambda path, rx=re.compile(target): rx.search(path) is not None)
    return lambda path: any(test(path) for test in tests)


def ask_people(viewers, minted, jobs):
    """Asks `people_requests()` of every viewer (Conduit with tokens minted
    on the copy): reads and Ajax concurrently, writes one at a time per
    viewer, each change posted back to its first value. Returns
    `(viewer, kind, url, status, reason)` rows."""
    listed = people_requests(viewers)
    users = [viewer for viewer in viewers if viewer not in ("anonymous", "nobody")]
    tokens = {viewer: csrf_token(minted[viewer]) for viewer in users}
    keys = api_tokens(users)
    ids = {}
    for viewer in users:
        found = query("SELECT id, phid FROM phabricator_user.user WHERE userName = '%s'"
                      % viewer.replace("'", ""))
        ids[viewer] = found[0]
    # PHP writes the builtin images of the profile picture form the first
    # time it draws one (`loadBuiltin()`), as it did long ago on real
    # installs: it draws the first viewer's form first.
    if users:
        subprocess.run(["curl", "-s", "-o", "/dev/null", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1",
                        "-b", f"phsid={minted[users[0]]}",
                        f"{STACK}/people/picture/{ids[users[0]][0]}/"], check=False)
    results = []

    def fill(text, viewer):
        uid, phid = ids.get(viewer, ("0", ""))
        return text.replace("{viewer}", viewer if viewer != "anonymous" else "nobody") \
            .replace("{id}", uid).replace("{phid}", phid)

    def run(batch, jobs):
        asks, shown = [], []
        for viewer, kind, path, data in batch:
            path = fill(path, viewer)
            if data is None:
                asks.append((path, minted[viewer]))
                shown.append((viewer, kind, path))
                continue
            fields = {"__wflow__": "true", "ajax": True} if data == "workflow" else dict(data)
            ajax = fields.pop("ajax", False)
            body = {**({"__ajax__": "true", "__metablock__": "1"} if ajax else {}), **fields,
                    "__csrf__": tokens.get(viewer, "")}
            asks.append((path, minted[viewer], urllib.parse.urlencode(body),
                         (tokens.get(viewer) or None) if ajax else None))
            extra = "&".join(f"{k}={v}" for k, v in fields.items()
                             if k not in ("__wflow__", "__dialog__"))[:120]
            shown.append((viewer, kind, f"POST {path} {extra}".rstrip()))
        answers = ask_rust(asks, jobs)
        results.extend((viewer, kind, url, status, reason)
                       for (viewer, kind, url), (status, reason) in zip(shown, answers))

    run([(viewer, kind, path, data) for viewer in viewers
         for phase, kind, path, data in listed if phase in ("read", "ajax")], jobs)
    calls = [(viewer, kind, method, params) for viewer in users
             for phase, kind, method, params in listed if phase == "conduit"]
    answers = ask_rust(
        [(f"/api/{method}", None, urllib.parse.urlencode({
            "params": json_text({**json.loads(fill(json_text(params), viewer)),
                                 "__conduit__": {"token": keys.get(viewer)}}),
            "output": "json", "__conduit__": "1"}), None)
         for viewer, kind, method, params in calls], jobs)
    for (viewer, kind, method, params), (status, reason) in zip(calls, answers):
        results.append((viewer, kind, f"{method} {json_text(params)[:120]}", status, reason))
    for viewer in users:
        for phase, kind, path, (how, data) in [r for r in listed if r[0] == "write"]:
            path = fill(path, viewer)
            if how == "post":
                run([(viewer, kind, path, data)], 1)
                continue
            fields = form_fields(path, minted[viewer])
            if not fields:
                results.append((viewer, kind, f"POST {path}", "000", "(no form)"))
                continue
            first = dict(fields)
            posts = [first] if how == "form" else [{**first, **data}, first]
            for number, posted in enumerate(posts):
                run([(viewer, kind + (" back" if number else ""), path, posted)], 1)
    routed = nginx_routes()
    for index, (viewer, kind, url, status, reason) in enumerate(results):
        path = url.split(" ")[1] if url.startswith("POST ") else url.split(" ")[0]
        if " " not in url.split("?")[0] and url.startswith(("user.", "bugzilla.")):
            path = url
        path = path.split(" ")[0]
        if not path.startswith("/"):
            path = "/api/" + path
        if not routed(path.split("?")[0]):
            results[index] = (viewer, kind, url, status, "(nginx sends it to PHP)")
    return results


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

def api_tokens(names):
    """Conduit API tokens minted for the users `names` on the copy."""
    names = [name for name in names if name not in ("anonymous", "nobody")]
    if not names:
        return {}
    done = subprocess.run(
        ["docker", "exec", "-i", PHP, "sh", "-c",
         "cat > /tmp/sweep-token.php && php /tmp/sweep-token.php " + " ".join(names)],
        input=MINT_TOKEN, capture_output=True, text=True, check=True)
    return dict(line.split("\t") for line in done.stdout.splitlines() if "\t" in line)


def mark_unread(viewers, count):
    """Marks the `count` newest notifications of each viewer unread and
    deletes their cached unread counts (a copy only)."""
    if DB == "phabricator-phabdb-1":
        raise SystemExit("--unread only runs on a parity copy")
    for viewer in viewers:
        if viewer == "anonymous":
            continue
        name = viewer.replace("'", "")
        query("UPDATE phabricator_feed.feed_storynotification n JOIN (SELECT chronologicalKey "
              "FROM phabricator_feed.feed_storynotification WHERE userPHID = (SELECT phid FROM "
              f"phabricator_user.user WHERE userName = '{name}') ORDER BY chronologicalKey DESC "
              f"LIMIT {int(count)}) k ON k.chronologicalKey = n.chronologicalKey "
              "SET n.hasViewed = 0 WHERE n.userPHID = (SELECT phid FROM phabricator_user.user "
              f"WHERE userName = '{name}')")
    query("DELETE FROM phabricator_user.user_cache WHERE cacheType = 'user.notification.count.v1'")


# `PhabricatorFeedSearchEngine`'s page size.
FEED_PAGE = 100


def feed_requests():
    """What feed and notifications draw: `(gets, ajax, conduit, writes)`.
    `gets` are `(kind, url)` for every viewer; `ajax` and `writes` are
    `(kind, path, fields)` posted with the viewer's CSRF token; `conduit`
    are `(kind, method, params)` sent with the viewer's API token."""
    keys = [key for (key,) in query(
        "SELECT chronologicalKey FROM phabricator_feed.feed_storydata "
        "ORDER BY chronologicalKey DESC")]
    users = query("SELECT u.userName, u.phid FROM phabricator_user.user u WHERE u.phid IN "
                  "(SELECT authorPHID FROM phabricator_feed.feed_storydata) ORDER BY u.id")
    projects = query("SELECT id, phid FROM phabricator_project.project ORDER BY id")
    gets = [("lists", url) for url in (
        "/", "/feed/", "/feed/query/all/", "/feed/query/projects/", "/notification/",
        "/notification/query/all/", "/notification/query/unread/")]
    # What else the feed's and notifications' menus and forms link: the
    # advanced searches, the transaction feed, the lists with more than one
    # filter, and the email settings which say which notifications a user
    # gets (`wip/feed-tail-4`).
    gets += [("more lists", url) for url in (
        "/feed/query/advanced/", "/notification/query/advanced/", "/feed/transactions/",
        "/feed/transactions/query/all/", "/feed/?viewerProjects=self",
        "/notification/?unread=1", "/notification/panel/",
        "/settings/panel/emailpreferences/", "/settings/panel/emaildelivery/",
        "/settings/panel/emailformat/")]
    if users and projects:
        gets.append(("more lists",
                     f"/feed/?userPHIDs={users[0][1]}&projectPHIDs={projects[0][1]}"))
    # The next pages of the feed, as each page's last story names them.
    gets += [("feed pager", f"/feed/?after={keys[at]}")
             for at in range(FEED_PAGE - 1, len(keys), FEED_PAGE)]
    gets += [("feed pager", f"/feed/query/all/?after={keys[at]}")
             for at in range(FEED_PAGE - 1, len(keys), FEED_PAGE)]
    gets += [("user feed", f"/feed/?userPHIDs={phid}") for _, phid in users]
    gets += [("user profile", f"/p/{name}/") for name, _ in users]
    gets += [("project feed", f"/feed/?projectPHIDs={phid}") for _, phid in projects]
    gets += [("project profile", f"/project/profile/{pid}/") for pid, _ in projects]
    gets += [("feed story", f"/feed/{key}/") for key in reversed(keys)]
    ajax = [("notification menu", "/notification/panel/", {})]
    conduit = []
    for method in ("feed.query", "feed.query_id"):
        conduit.append((method, method, {}))
        for view in ("data", "html", "html-summary", "text"):
            conduit.append((f"{method} view", method, {"view": view, "limit": 100}))
    conduit += [("feed.query pager", "feed.query", {"after": keys[at], "limit": FEED_PAGE})
                for at in range(FEED_PAGE - 1, len(keys), FEED_PAGE)]
    conduit += [("feed.query user", "feed.query", {"filterPHIDs": [phid], "view": "text"})
                for _, phid in users]
    conduit += [("feed.query project", "feed.query", {"filterPHIDs": [phid]})
                for _, phid in projects]
    # Mozilla's email service pages through every story by ID (and, the
    # older method, by chronological key).
    ids = [sid for (sid,) in query("SELECT id FROM phabricator_feed.feed_storydata ORDER BY id")]
    conduit += [("feed.for_email", "feed.for_email.query_id", {"storyLimit": 100, "after": int(sid)})
                for sid in [0] + ids[99::100]]
    oldest = sorted(keys)
    conduit += [("feed.for_email", "feed.for_email.query", {"storyLimit": 100, "after": key})
                for key in ["0"] + oldest[99::100]]
    writes = [("mark all read", "/notification/clear/",
               {"chronoKey": keys[0] if keys else "0"})]
    return gets, ajax, conduit, writes


# Texts of each remarkup construct (`--remarkup`), beside the real texts:
# what users type which the real sample may not hold. `{F1}`, `D1`,
# `@alice` and `#` name objects of every copy.
REMARKUP_PROBES = [
    ("icon", "{icon star} and {icon check color=green}"),
    ("navigation", "{nav icon=home, name=Home > Projects}"),
    ("keystroke", "{key Ctrl Alt Del}"),
    ("mention", "@alice and @admin"),
    ("mention of nobody", "@nobody_here"),
    ("project tag", "#{project}"),
    ("project tag of nothing", "#no_such_project_tag"),
    ("revision", "D1 and D2#comment"),
    ("revision embed", "{D1}"),
    ("file", "F1"),
    ("file embed", "{F1}"),
    ("file embed options", "{F1, size=full, alt=\"x\"}"),
    ("repository", "R1 and rMOZ"),
    ("commit", "rMOZ1234567890ab"),
    ("Herald rule", "H1"),
    ("paste", "P1"),
    ("task", "T1"),
    ("build", "B1"),
    ("handle", "{{phid}}"),
    ("image", "{img https://example.com/a.png}"),
    ("link", "[[ /D1 | the first ]] and [[ https://example.com | out ]]"),
    ("markdown link", "[out](https://example.com) and <https://example.com>"),
    ("bare link", "https://example.com/x?y=1 and mailto:a@example.com"),
    ("javascript link", "[[ javascript:alert(1) | x ]]"),
    ("code block", "```lang=rust\nfn main() {}\n```"),
    ("code block of text", "```\nplain\n```"),
    ("code block with name", "```name=a.c, lines=5\nint x;\n```"),
    ("indented code", "  indented\n  code"),
    ("quote", "> quoted\n> text"),
    ("reply", ">>! In D1#2, @alice wrote:\n> quoted"),
    ("table", "| a | b |\n|---|---|\n| 1 | 2 |"),
    ("HTML table", "<table><tr><th>a</th></tr><tr><td>1</td></tr></table>"),
    ("note", "NOTE: a note\n\nWARNING: a warning\n\n(IMPORTANT) important"),
    ("header", "= Title =\n\n== Sub ==\n\n# Markdown"),
    ("list", "- a\n  - b\n# one\n# two\n[ ] todo\n[x] done"),
    ("emphasis", "**b** //i// `m` ~~d~~ __u__ !!h!!"),
    ("rule", "a\n\n---\n\nb"),
    ("literal", "%%%literal **x**%%%"),
    ("countdown", "{C1}"),
    ("emoji", ":smile: and :thumbsup:"),
    ("bugzilla", "bug 1234 and Bug 1234 comment 5"),
    ("anchor", "{anchor #here}"),
    ("interpreter", "cowsay{{{moo}}}"),
    ("HTML", "<b>x</b> & <script>alert(1)</script>"),
    ("youtube", "https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
    ("self link", "https://phabricator.test/D1 and http://phabricator.test/F1"),
]


def remarkup_requests():
    """The texts of `--remarkup`: every revision summary and test plan,
    every comment and inline comment of revisions (labelled by their
    source and ID: the census keeps no text), then `REMARKUP_PROBES`."""
    import base64
    texts = []
    revisions = "phabricator_differential.differential_revision"
    comments = ("phabricator_differential.differential_transaction_comment "
                "WHERE isDeleted = 0 AND changesetID IS ")
    for label, column, table in (
            ("summary", "summary", revisions),
            ("test plan", "testPlan", revisions),
            ("comment", "content", comments + "NULL"),
            ("inline comment", "content", comments + "NOT NULL")):
        for row in query(f"SELECT id, TO_BASE64({column}) FROM {table}"):
            if len(row) < 2:
                continue
            text = base64.b64decode(row[1].replace("\\n", "")).decode("utf-8", "replace")
            if text.strip():
                texts.append((label, f"{label}:{row[0]}", text))
    project = query("SELECT primarySlug FROM phabricator_project.project "
                    "WHERE primarySlug IS NOT NULL ORDER BY id LIMIT 1")
    phid = query("SELECT phid FROM phabricator_user.user ORDER BY id LIMIT 1")
    for name, text in REMARKUP_PROBES:
        text = text.replace("{project}", project[0][0] if project else "x")
        text = text.replace("{phid}", phid[0][0] if phid else "PHID-USER-x")
        texts.append(("probe", f"probe:{name}", text))
    return texts


def ask_remarkup(viewers, minted, jobs):
    """Each text of `remarkup_requests()` as each viewer's browser previews
    it (`/transactions/remarkuppreview/`, `/differential/preview/`) and as
    `remarkup.process` renders it (the Differential and feed contexts):
    `(viewer, kind, url, status, reason)` rows, the URL naming the text's
    label."""
    texts = remarkup_requests()
    users = [viewer for viewer in viewers if viewer not in ("anonymous", "nobody")]
    tokens = {viewer: csrf_token(minted[viewer]) for viewer in users}
    api = api_tokens(users)
    print(f"{len(texts)} texts", file=sys.stderr)
    results = []
    posts, labels = [], []
    for viewer in users:
        for kind, label, text in texts:
            for path in ("/transactions/remarkuppreview/", "/differential/preview/"):
                body = urllib.parse.urlencode({
                    "__ajax__": "true", "__metablock__": "1", "text": text,
                    "__csrf__": tokens[viewer]})
                posts.append((path, minted[viewer], body, tokens[viewer]))
                labels.append((viewer, kind, f"POST {path} {label}"))
    for (viewer, kind, url), (status, reason) in zip(labels, ask_rust(posts, jobs)):
        results.append((viewer, kind, url, status, reason))
    # Conduit as the first two users: its viewer only changes what
    # references show.
    for viewer in users[:2]:
        for kind, label, text in texts:
            for context in ("differential", "feed"):
                status, reason, _ = conduit_rust(
                    "remarkup.process", {"context": context, "contents": [text]}, api[viewer])
                results.append((viewer, kind, f"remarkup.process {context} {label}",
                                status, reason))
    return results


def ask_feed(viewers, minted, jobs):
    """Asks `feed_requests()` of every viewer: `(viewer, kind, url,
    status, reason)` rows."""
    gets, ajax, conduit, writes = feed_requests()
    users = [viewer for viewer in viewers if viewer not in ("anonymous", "nobody")]
    tokens = {viewer: csrf_token(minted[viewer]) for viewer in users}
    keys = api_tokens(users)
    print(f"{len(gets)} pages, {len(ajax)} Ajax, {len(conduit)} Conduit, {len(writes)} writes "
          f"for {len(viewers)} viewers", file=sys.stderr)
    results = []
    jobs_get = [(viewer, kind, url) for viewer in viewers for kind, url in gets]
    answers = ask_rust([(url, minted[viewer], None) for viewer, kind, url in jobs_get], jobs)
    results += [(viewer, kind, url, status, reason)
                for (viewer, kind, url), (status, reason) in zip(jobs_get, answers)]

    def posts(listed, jobs):
        requests = [(viewer, kind, path, fields) for viewer in viewers
                    for kind, path, fields in listed]
        answers = ask_rust(
            [(path, minted[viewer], urllib.parse.urlencode(
                {"__ajax__": "true", "__metablock__": "1", **fields,
                 "__csrf__": tokens.get(viewer, "")}), tokens.get(viewer) or None)
             for viewer, kind, path, fields in requests], jobs)
        for (viewer, kind, path, fields), (status, reason) in zip(requests, answers):
            shown = "&".join(f"{k}={v}" for k, v in fields.items())
            results.append((viewer, kind, f"POST {path} {shown}".rstrip(), status, reason))

    posts(ajax, jobs)
    # Logged-out visitors call without a token, as a public install's
    # anonymous Conduit allows (`wip/feed-tail-4`).
    calls = [(viewer, kind, method, params) for viewer in viewers
             for kind, method, params in conduit]

    def conduit_params(viewer, params):
        if viewer not in users:
            return params
        return {**params, "__conduit__": {"token": keys.get(viewer)}}
    answers = ask_rust(
        [(f"/api/{method}", None, urllib.parse.urlencode({
            "params": json.dumps(conduit_params(viewer, params), separators=(",", ":")),
            "output": "json", "__conduit__": "1"}), None)
         for viewer, kind, method, params in calls], jobs)
    for (viewer, kind, method, params), (status, reason) in zip(calls, answers):
        shown = json.dumps(params, separators=(",", ":"))
        results.append((viewer, kind, f"{method} {shown}", status, reason))
    posts(writes, 1)
    # Requests nginx sends to PHP never reach Rust (`wip/feed-tail-4`).
    routed = nginx_routes()
    for index, (viewer, kind, url, status, reason) in enumerate(results):
        if url.startswith("POST "):
            path = url.split(" ")[1]
        elif url.startswith("/"):
            path = url
        else:
            path = "/api/" + url.split(" ")[0]
        if not routed(path.split("?")[0]):
            results[index] = (viewer, kind, url, status, "(nginx sends it to PHP)")
    return results


# Run in the copy's nginx container for each page (`id cookie path`):
# PHP's page (`X-Phab-Skip-Rust`), and each reference in it to the
# transactions application: the comment and change links of its
# timeline (each quote link with the `ref` the timeline posts), the
# "Show Older Changes" link with the view data of the page's behavior,
# and the links to the edit engines' pages.
TX_REFERENCES = (
    r"""curl -s --max-time 120 -H "Host: %s" -H "X-Phab-Skip-Rust: 1" -b "$2" "http://127.0.0.1$3" """
    r"""| sed 's/&quot;/"/g; s/&amp;/\&/g; s/\\//g' """
    r"""| grep -oE '/transactions/(detail|old|new|raw|history|edit|remove)/PHID-[A-Za-z0-9-]+/"""
    r"""|/transactions/quote/PHID-[A-Za-z0-9-]+/"(,"ref":"[^"]*")?"""
    r"""|/transactions/showolder/PHID-[A-Za-z0-9-]+/[^"<> ]*|"viewData":(\{[^}]*\}|\[\])"""
    r"""|/transactions/editengine/[^"<>#? ]*' | sort -u | sed "s/^/$1 /" > "$0/$1" """
)


def tx_references(urls, phsid, jobs):
    """The transaction references of each of PHP's pages of `urls`
    (`TX_REFERENCES`) as the viewer `phsid`: `{(reference, data): pages}`,
    `data` the quote's `ref` or Show Older's view data."""
    lines = "".join(f"{index} {'phsid=' + phsid if phsid else 'none=1'} {url}\n"
                    for index, url in enumerate(urls))
    folder = "/tmp/sweep-tx-references"
    subprocess.run(["docker", "exec", NGINX, "sh", "-c", f"rm -rf {folder}; mkdir {folder}"],
                   check=True)
    subprocess.run(
        ["docker", "exec", "-i", NGINX, "xargs", "-P", str(jobs), "-n", "3", "sh", "-c",
         TX_REFERENCES % HOST, folder],
        input=lines, capture_output=True, text=True, errors="replace", check=True)
    done = subprocess.run(
        ["docker", "exec", NGINX, "sh", "-c", f"cat {folder}/*; rm -rf {folder}"],
        capture_output=True, text=True, errors="replace", check=True)
    per_page = collections.defaultdict(list)
    for line in done.stdout.splitlines():
        index, _, reference = line.partition(" ")
        if index.isdigit():
            per_page[int(index)].append(reference)
    found = collections.defaultdict(set)
    for index, references in per_page.items():
        view_data = next((r.split(":", 1)[1] for r in references
                          if r.startswith('"viewData"')), "{}")
        for reference in references:
            if reference.startswith('"viewData"'):
                continue
            data = None
            if reference.startswith("/transactions/quote/"):
                path, _, rest = reference.partition('"')
                ref = re.search(r'"ref":"([^"]*)"', rest)
                reference, data = path, (ref.group(1) if ref else "")
            elif reference.startswith("/transactions/showolder/"):
                data = view_data
            found[(reference, data)].add(urls[index])
    return found


# Conduit calls of the census (`conduit_core_calls()`), each `(kind,
# method, encoding, params)`: `json` is how arc and moz-phab call (a
# `params` field of JSON with `__conduit__`, `output=json`,
# `__conduit__=1`), `form` how Lando's and python-phabricator's clients
# do (`api.token` and each parameter as form fields, PHP-style arrays),
# `console` the API console's form (`params[name]=<json>`, `output=human`,
# with the web session), `get` a query string, `none` no token.
def conduit_core_calls(phids):
    revision = phids.get("revision", "PHID-DREV-none")
    calls = []
    for method in ("conduit.ping", "conduit.getcapabilities", "conduit.query", "user.whoami"):
        calls += [(f"{method} {encoding}", method, encoding, {})
                  for encoding in ("json", "form", "get", "none")]
        calls.append((f"{method} console", method, "console", {}))
        calls.append((f"{method} human", method, "human", {}))
        calls.append((f"{method} bad token", method, "bad-token", {}))
    calls += [
        ("unknown parameter", "conduit.ping", "json", {"nope": 1}),
        ("unknown method", "nope.nope", "json", {}),
        ("removed application's method", "maniphest.search", "json", {}),
        ("search json", "differential.revision.search", "json",
         {"constraints": {"phids": [revision]}, "attachments": {"reviewers": True}}),
        ("search form", "differential.revision.search", "form",
         {"constraints": {"phids": [revision]}, "attachments": {"reviewers": True}}),
        ("search json limit", "differential.revision.search", "json", {"limit": 5}),
        ("search form limit", "differential.revision.search", "form", {"limit": "5"}),
        ("search console", "differential.revision.search", "console",
         {"constraints": {"phids": [revision]}}),
        ("user.search form", "user.search", "form", {"constraints": {"usernames": ["alice"]}}),
        ("project.search form", "project.search", "form", {"queryKey": "active"}),
        ("phid.lookup form", "phid.lookup", "form", {"names": ["D1", "T1"]}),
        ("differential.query form", "differential.query", "form", {"ids": ["1", "2"]}),
        ("transaction.search json", "transaction.search", "json", {"objectIdentifier": revision}),
        ("transaction.search form", "transaction.search", "form",
         {"objectIdentifier": revision, "limit": "10"}),
    ]
    # The shared validation of the `*.edit` methods, as clients get it
    # wrong: no transactions, a map, an unknown type, a value of the
    # wrong type, an object that doesn't exist, a transaction without a
    # type.
    for method, ident in (("differential.revision.edit", revision),
                          ("project.edit", phids.get("project", "PHID-PROJ-none")),
                          ("diffusion.repository.edit", phids.get("repository", "R1")),
                          ("harbormaster.buildplan.edit", phids.get("plan", "PHID-HMCP-none")),
                          ("portal.edit", phids.get("portal", "PHID-CDPT-none")),
                          ("dashboard.panel.edit", phids.get("panel", "PHID-DSHP-none")),
                          ("diffusion.commit.edit", phids.get("commit", "PHID-CMIT-none"))):
        calls += [
            (f"*.edit no transactions", method, "json", {"objectIdentifier": ident}),
            (f"*.edit empty list", method, "json",
             {"objectIdentifier": ident, "transactions": []}),
            (f"*.edit map", method, "json",
             {"objectIdentifier": ident, "transactions": {"type": "comment", "value": "x"}}),
            (f"*.edit unknown type", method, "json",
             {"objectIdentifier": ident, "transactions": [{"type": "nope", "value": "x"}]}),
            (f"*.edit without type", method, "json",
             {"objectIdentifier": ident, "transactions": [{"value": "x"}]}),
            (f"*.edit unknown object", method, "json",
             {"objectIdentifier": "PHID-XXXX-nope", "transactions": [
                 {"type": "comment", "value": "x"}]}),
            (f"*.edit integer object", method, "json",
             {"objectIdentifier": 999999, "transactions": [{"type": "comment", "value": "x"}]}),
            (f"*.edit form", method, "form",
             {"objectIdentifier": ident, "transactions": [{"type": "nope", "value": "x"}]}),
            (f"*.edit subscribers not a list", method, "json",
             {"objectIdentifier": ident, "transactions": [
                 {"type": "subscribers.add", "value": "PHID-USER-nope"}]}),
        ]
    return calls


def php_form(value, prefix=""):
    """`http_build_query()`'s fields of `value`."""
    if isinstance(value, dict):
        items = value.items()
    elif isinstance(value, list):
        items = enumerate(value)
    else:
        if value is True:
            value = "1"
        elif value is False:
            value = "0"
        return [(prefix, str(value))]
    fields = []
    for key, item in items:
        fields += php_form(item, f"{prefix}[{key}]" if prefix else str(key))
    return fields


def conduit_body(encoding, params, token, csrf=""):
    """The body (or query string, for `get`) of a Conduit call."""
    if encoding == "json":
        return urllib.parse.urlencode({
            "params": json.dumps({**params, "__conduit__": {"token": token}},
                                 separators=(",", ":")),
            "output": "json", "__conduit__": "1"})
    if encoding == "bad-token":
        return urllib.parse.urlencode({
            "params": json.dumps({**params, "__conduit__": {"token": "api-nope"}}),
            "output": "json", "__conduit__": "1"})
    if encoding in ("form", "get"):
        return urllib.parse.urlencode(([("api.token", token)] if token else []) + php_form(params))
    if encoding == "human":
        return urllib.parse.urlencode({
            "params": json.dumps({**params, "__conduit__": {"token": token}}),
            "output": "human"})
    if encoding == "console":
        fields = [(f"params[{key}]", json.dumps(value)) for key, value in params.items()]
        return urllib.parse.urlencode(fields + [("output", "human"), ("__csrf__", csrf),
                                                ("__form__", "1")])
    if encoding == "none":
        return urllib.parse.urlencode({"params": json.dumps(params), "output": "json"})
    raise ValueError(encoding)


def editengine_pages(phsid, jobs):
    """The pages of the edit engines as PHP's lists link them, three levels
    down from `/transactions/editengine/`."""
    seen = {"/transactions/editengine/"}
    frontier = ["/transactions/editengine/"]
    for _ in range(3):
        found = tx_references(frontier, phsid, jobs)
        frontier = sorted({ref for (ref, _), _ in found.items()
                           if ref.startswith("/transactions/editengine/")} - seen)
        seen.update(frontier)
    return sorted(seen, key=natural)


# The pages whose timelines `--transactions` follows.
TIMELINE_KINDS = (
    "revision", "revision ?id=", "diff", "commit", "user", "project", "file", "herald rule",
    "repository", "buildable", "harbormaster plan", "harbormaster step", "harbormaster build")


def transaction_requests(viewer, phsid, jobs):
    """What `viewer`'s browser asks of the transactions application from
    PHP's pages, and what mail links to: `(kind, path, data, pages)`,
    `data` `None` for a GET, else the fields of a workflow post."""
    kinds = pages()
    extra = dashboard_pages()
    urls = [url for kind in TIMELINE_KINDS for url in kinds.get(kind, [])]
    urls += [url for kind in ("dashboard", "panel", "portal") for url in extra.get(kind, [])]
    # Projects' and repositories' timelines are on their Manage pages.
    urls += [url.replace("/manage/", "/manage/history/") for url in kinds.get("repository", [])
             if url.endswith("/manage/")]
    urls = list(dict.fromkeys(url for url in urls if not url.endswith("/edit/")))
    found = tx_references(urls, phsid, jobs)
    requests = []
    for (reference, data), shown_on in found.items():
        weight = len(shown_on)
        parts = reference.split("/")
        action = parts[2]
        if action == "editengine":
            continue
        if action == "showolder":
            kind = f"showolder {parts[3][5:9]}"
            requests.append((kind, reference, {"__wflow__": "true", "viewData": data}, weight))
            continue
        kind = f"{action} {parts[3][10:14]}"
        if action == "quote":
            requests.append((kind, reference, {"__wflow__": "true", "ref": data}, weight))
            continue
        # The timeline opens each as a dialog; mail links to the page.
        requests.append((kind + " dialog", reference, {"__wflow__": "true"}, weight))
        requests.append((kind + " page", reference, None, weight))
    print(f"{viewer}: {len(urls)} pages, {len(found)} references", file=sys.stderr)
    return requests


def nginx_locations():
    """The locations of `rust/nginx/*.conf` which send a request to the
    service, as `(exact, regex)` patterns."""
    folder = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "nginx")
    patterns = []
    for name in ("rust-web.conf", "rust-routes.conf"):
        with open(os.path.join(folder, name)) as conf:
            for line in conf:
                # Regexes with a repetition count are quoted (`"^/x{3}$"`).
                found = re.match(r'\s*location\s+(=|~\*?)\s+("[^"]+"|\S+)\s*\{', line)
                if found:
                    patterns.append((found.group(1), found.group(2).strip('"')))
    return patterns


def routed(path, patterns):
    """Whether nginx sends `path` (without its query) to the service."""
    for kind, pattern in patterns:
        if kind == "=" and path == pattern:
            return True
        if kind.startswith("~") and re.search(pattern, path, re.I if kind == "~*" else 0):
            return True
    return False


def ask_transactions(viewers, minted, jobs):
    """`--transactions`: asks every viewer's transaction requests
    (`transaction_requests()`), the edit engines' pages and the Conduit
    calls (`conduit_core_calls()`) of the service, and notes those nginx
    doesn't route to it. Returns `(viewer, kind, url, status, reason,
    pages)` rows."""
    patterns = nginx_locations()
    users = [viewer for viewer in viewers if viewer not in ("anonymous", "nobody")]
    tokens = {viewer: csrf_token(minted[viewer]) for viewer in users}
    keys = api_tokens(users)
    phids = dict(
        revision=query("SELECT phid FROM phabricator_differential.differential_revision "
                       "ORDER BY id LIMIT 1")[0][0],
        project=query("SELECT phid FROM phabricator_project.project ORDER BY id LIMIT 1")[0][0],
        plan=(query("SELECT phid FROM phabricator_harbormaster.harbormaster_buildplan "
                    "ORDER BY id LIMIT 1") or [["PHID-HMCP-none"]])[0][0],
        commit=(query("SELECT phid FROM phabricator_repository.repository_commit "
                      "ORDER BY id LIMIT 1") or [["PHID-CMIT-none"]])[0][0])
    asked, shown = [], []
    engine_pages = editengine_pages(minted[users[0]] if users else None, jobs)
    for viewer in viewers:
        listed = transaction_requests(viewer, minted[viewer], jobs)
        listed += [("editengine page", url, None, 1) for url in engine_pages]
        for kind, path, data, weight in listed:
            if data is None:
                asked.append((path, minted[viewer]))
                shown.append((viewer, kind, path, weight))
            else:
                body = {"__ajax__": "true", "__metablock__": "1", **data,
                        "__csrf__": tokens.get(viewer, "")}
                asked.append((path, minted[viewer], urllib.parse.urlencode(body),
                              tokens.get(viewer) or None))
                shown.append((viewer, kind, f"POST {path}", weight))
    for viewer in users:
        for kind, method, encoding, params in conduit_core_calls(phids):
            body = conduit_body(encoding, params, keys.get(viewer), tokens[viewer])
            path = f"/api/{method}"
            if encoding == "get":
                asked.append((f"{path}?{body}", None))
            else:
                session = minted[viewer] if encoding == "console" else None
                asked.append((path, session, body,
                              tokens[viewer] if encoding == "console" else None))
            shown.append((viewer, f"conduit {kind}", f"{method} {encoding} "
                          + json.dumps(params, separators=(",", ":")), 1))
    print(f"{len(asked)} requests in all", file=sys.stderr)
    answers = ask_rust(asked, jobs)
    rows = []
    for (viewer, kind, url, weight), (status, reason) in zip(shown, answers):
        path = url.split(" ")[1] if url.startswith("POST ") else url.split(" ")[0]
        if kind.startswith("conduit "):
            path = "/api/" + url.split(" ")[0]
        if not routed(path.split("?")[0], patterns):
            reason = "(not routed) " + (reason or "Rust's")
        rows.append((viewer, kind, url, status, reason, weight))
    return rows


# The pages of Diffusion the census's own kinds hold (`pages()`).
DIFFUSION_KINDS = (
    "commit", "repository", "working copy", "working copy commit", "path history, browse",
    "commit change", "file at a branch tip")

# Run in the copy's nginx container for each page (`id cookie path`):
# PHP's page (`X-Phab-Skip-Rust`), and each link in it to a Diffusion
# page (repositories by ID, callsign or short name, commits by monogram).
DIFFUSION_LINKS = (
    r"""curl -s --max-time 120 -H "Host: %s" -H "X-Phab-Skip-Rust: 1" -b "$2" "http://127.0.0.1$3" """
    r"""| sed 's/&quot;/"/g; s/&amp;/\&/g; s/\\//g' """
    r"""| grep -oE '(href|"uri"|"href"|"engineURI")[=:]"(/diffusion/|/source/|/r[A-Z]+[a-f0-9]|/R[0-9]+:)"""
    r"""[^"<> ]*|"uri":"/[^"]*/lastmodified/[^"]*","map":\{("[^"]*":\{[^}]*\},?)*\}' """
    r"""| sed 's,^[^/]*,,' | sort -u | sed "s/^/$1 /" > "$0/$1" """
)


def diffusion_links(urls, phsid, jobs):
    """The Diffusion links of PHP's pages of `urls` as the viewer `phsid`:
    `{link: pages}`."""
    if not urls:
        return {}
    lines = "".join(f"{index} {'phsid=' + phsid if phsid else 'none=1'} {url}\n"
                    for index, url in enumerate(urls))
    folder = "/tmp/sweep-diffusion-links"
    subprocess.run(["docker", "exec", NGINX, "sh", "-c", f"rm -rf {folder}; mkdir {folder}"],
                   check=True)
    subprocess.run(
        ["docker", "exec", "-i", NGINX, "xargs", "-P", str(jobs), "-n", "3", "sh", "-c",
         DIFFUSION_LINKS % HOST, folder],
        input=lines, capture_output=True, text=True, errors="replace", check=True)
    done = subprocess.run(
        ["docker", "exec", NGINX, "sh", "-c", f"cat {folder}/*; rm -rf {folder}"],
        capture_output=True, text=True, errors="replace", check=True)
    found = collections.defaultdict(set)
    for line in done.stdout.splitlines():
        index, _, link = line.partition(" ")
        if not index.isdigit() or not link:
            continue
        link = html.unescape(link)
        if '","map":' in link:
            # `diffusion-pull-lastmodified`: the URI and the paths of its map.
            link, _, rest = link.partition('","map":')
            LASTMODIFIED_PATHS[link] = re.findall(r'"([^"]+)":\{', rest)
        found[link].add(urls[int(index)])
    return found


# The paths each `lastmodified/` URI's behavior asks about, as PHP's pages
# name them (`diffusion_links()`).
LASTMODIFIED_PATHS = {}


def diffusion_conduit_calls():
    """The Diffusion Conduit calls of the census, `(kind, method, params)`:
    what moz-phab, Lando, arc and the bots send (repositories by PHID,
    callsign, short name, URI and project; commits by repository,
    identifier and PHID, with their attachments; the legacy queries), then
    every `diffusion.*` read method on each repository, its branches,
    tags, paths and commits."""
    repositories = query(
        "SELECT id, phid, IFNULL(callsign, ''), IFNULL(repositorySlug, ''), "
        "versionControlSystem, localPath FROM phabricator_repository.repository ORDER BY id")
    uris = query("SELECT r.phid, u.uri FROM phabricator_repository.repository_uri u "
                 "JOIN phabricator_repository.repository r ON r.phid = u.repositoryPHID "
                 "ORDER BY u.id")
    commits = query(
        "SELECT r.id, r.phid, c.phid, c.commitIdentifier, IFNULL(r.callsign, '') "
        "FROM phabricator_repository.repository_commit c "
        "JOIN phabricator_repository.repository r ON r.id = c.repositoryID ORDER BY c.id")
    identities = [p for (p,) in query(
        "SELECT phid FROM phabricator_repository.repository_identity ORDER BY id")]
    users = [p for (p,) in query("SELECT phid FROM phabricator_user.user ORDER BY id LIMIT 4")]
    projects = query("SELECT p.phid, (SELECT s.slug FROM phabricator_project.project_slug s "
                     "WHERE s.projectPHID = p.phid ORDER BY s.id LIMIT 1) "
                     "FROM phabricator_project.project p ORDER BY p.id LIMIT 6")
    calls = []
    search = "diffusion.repository.search"
    calls += [("repository.search", search, {}),
              ("repository.search all", search, {"queryKey": "all"}),
              ("repository.search active", search, {"queryKey": "active"}),
              ("repository.search attachments", search,
               {"attachments": {"uris": True, "metrics": True, "projects": True}}),
              ("repository.search limit", search, {"limit": 1, "order": "name"})]
    for repo, phid, callsign, slug, vcs, path in repositories:
        calls += [
            ("repository.search phid", search, {"constraints": {"phids": [phid]}}),
            ("repository.search phid uris", search,
             {"constraints": {"phids": [phid]}, "attachments": {"uris": True}}),
            ("repository.search phid projects", search,
             {"constraints": {"phids": [phid]}, "attachments": {"projects": True}}),
            ("repository.search phid metrics", search,
             {"constraints": {"phids": [phid]}, "attachments": {"metrics": True}}),
            ("repository.search id", search, {"constraints": {"ids": [int(repo)]}}),
        ]
        if callsign:
            calls.append(("repository.search callsign", search,
                          {"constraints": {"callsigns": [callsign]}}))
        if slug:
            calls.append(("repository.search shortName", search,
                          {"constraints": {"shortNames": [slug]}}))
        calls.append(("repository.search vcs", search, {"constraints": {"types": [vcs]}}))
    for phid, uri in uris:
        calls.append(("repository.search uri", search, {"constraints": {"uris": [uri]}}))
    for phid, slug in projects:
        calls.append(("repository.search project", search,
                      {"constraints": {"projects": [phid]}}))
        if slug and slug != "NULL":
            calls.append(("repository.search project slug", search,
                          {"constraints": {"projects": [slug]}}))
    calls.append(("repository.search query", search, {"constraints": {"query": "parity"}}))
    commit_search = "diffusion.commit.search"
    calls += [("commit.search", commit_search, {}),
              ("commit.search all", commit_search, {"queryKey": "all"}),
              ("commit.search limit", commit_search, {"limit": 2})]
    for repo, rphid, cphid, identifier, callsign in commits:
        calls += [
            ("commit.search phid", commit_search, {"constraints": {"phids": [cphid]}}),
            ("commit.search identifier", commit_search,
             {"constraints": {"repositories": [rphid], "identifiers": [identifier]}}),
            ("commit.search attachments", commit_search,
             {"constraints": {"phids": [cphid]},
              "attachments": {"auditors": True, "subscribers": True, "projects": True}}),
            ("querycommits phid", "diffusion.querycommits", {"phids": [cphid]}),
            ("querycommits name", "diffusion.querycommits",
             {"names": [f"R{repo}:{identifier}"]}),
            ("querycommits repository", "diffusion.querycommits",
             {"repositoryPHID": rphid, "limit": 10, "needMessages": True}),
            ("audit.query commit", "audit.query", {"commitPHIDs": [cphid]}),
            # bugbug's client resolves abbreviated base revisions.
            ("querycommits bare hash", "diffusion.querycommits", {"names": [identifier]}),
            ("querycommits short hash", "diffusion.querycommits",
             {"names": [identifier[:12]]}),
        ]
        if callsign:
            calls.append(("querycommits callsign", "diffusion.querycommits",
                          {"names": [f"r{callsign}{identifier}"], "bypassCache": True}))
    for repo, phid, callsign, slug, vcs, path in repositories:
        calls += [("commit.search repository", commit_search,
                   {"constraints": {"repositories": [phid]}, "order": "newest"}),
                  ("internal.commit.search", "internal.commit.search",
                   {"constraints": {"repositoryPHIDs": [phid]}})]
    calls += [("commit.search author", commit_search, {"constraints": {"authors": [user]}})
              for user in users]
    calls += [("commit.search identity", commit_search,
               {"constraints": {"authors": [identity]}}) for identity in identities[:3]]
    calls += [("commit.search status", commit_search,
               {"constraints": {"statuses": [status]}})
              for status in ("none", "needs-audit", "audited", "concern-raised")]
    calls += [("repository.query", "repository.query", {}),
              # arc's `ArcanistWorkflow`: the repository of a remote URI.
              ("repository.query remoteURIs", "repository.query",
               {"remoteURIs": ["https://github.com/mozilla/parity.git"]}),
              ("audit.query", "audit.query", {})]
    # The repository methods, on each repository (`repository` as a PHID,
    # a callsign or an ID, as clients name it).
    for repo, phid, callsign, slug, vcs, path in repositories:
        names = [phid, repo] + ([callsign] if callsign else [])
        head = (git(path, "symbolic-ref", "--short", "HEAD") or ["master"])[0] \
            if vcs == "git" else ("default" if vcs == "hg" else "")
        files = git(path, "ls-tree", "-r", "--name-only", head)[:6] if vcs == "git" else []
        dirs = sorted({name.rsplit("/", 1)[0] for name in files if "/" in name})[:3]
        hashes = git(path, "log", "-n", "4", "--format=%H", head) if vcs == "git" else [
            identifier for r, _, _, identifier, _ in commits if r == repo][:4]
        for name in names:
            calls += [
                ("branchquery", "diffusion.branchquery", {"repository": name}),
                ("tagsquery", "diffusion.tagsquery", {"repository": name}),
                ("refsquery", "diffusion.refsquery", {"repository": name, "commit": head}),
                ("resolverefs", "diffusion.resolverefs", {"repository": name, "refs": [head]}),
            ]
        calls += [
            ("branchquery closed", "diffusion.branchquery",
             {"repository": phid, "closed": True, "limit": 10}),
            ("branchquery contains", "diffusion.branchquery",
             {"repository": phid, "contains": hashes[0] if hashes else head}),
            ("historyquery", "diffusion.historyquery",
             {"repository": phid, "commit": head, "path": "", "limit": 10, "offset": 0}),
            ("historyquery parents", "diffusion.historyquery",
             {"repository": phid, "commit": head, "path": "", "limit": 10,
              "needDirectChanges": True, "needChildChanges": True}),
            ("browsequery", "diffusion.browsequery",
             {"repository": phid, "path": "", "commit": head}),
            ("browsequery needValidityOnly", "diffusion.browsequery",
             {"repository": phid, "path": "", "commit": head, "needValidityOnly": True}),
            ("getrecentcommitsbypath", "diffusion.getrecentcommitsbypath",
             {"callsign": callsign or "", "path": "/", "limit": 5}),
            ("getrecentcommitsbypath branch", "diffusion.getrecentcommitsbypath",
             {"callsign": callsign or "", "path": "/", "branch": head}),
            ("searchquery", "diffusion.searchquery",
             {"repository": phid, "path": "", "commit": head, "grep": "a", "limit": 10}),
            ("querypaths", "diffusion.querypaths",
             {"repository": phid, "path": "", "commit": head, "limit": 10}),
            ("existsquery", "diffusion.existsquery", {"repository": phid, "commit": head}),
            ("lastmodifiedquery", "diffusion.lastmodifiedquery",
             {"repository": phid, "paths": {name: head for name in files[:3]}}),
            ("findsymbols", "diffusion.findsymbols", {"repositoryPHID": phid, "name": "main"}),
            ("getlintmessages", "diffusion.getlintmessages",
             {"repositoryPHID": phid, "branch": head, "commit": head, "files": files[:3]}),
            ("filecontentquery missing", "diffusion.filecontentquery",
             {"repository": phid, "commit": head, "path": "no-such-file"}),
        ]
        calls += [("browsequery dir", "diffusion.browsequery",
                   {"repository": phid, "path": d, "commit": head}) for d in dirs]
        for name in files[:3]:
            calls += [
                ("filecontentquery", "diffusion.filecontentquery",
                 {"repository": phid, "commit": head, "path": name}),
                ("blame", "diffusion.blame",
                 {"repository": phid, "commit": head, "paths": [name]}),
                ("historyquery path", "diffusion.historyquery",
                 {"repository": phid, "commit": head, "path": name, "limit": 5}),
            ]
        for commit in hashes:
            calls += [
                ("rawdiffquery", "diffusion.rawdiffquery",
                 {"repository": phid, "commit": commit}),
                ("rawdiffquery path", "diffusion.rawdiffquery",
                 {"repository": phid, "commit": commit, "path": files[0] if files else ""}),
                ("diffquery", "diffusion.diffquery",
                 {"repository": phid, "commit": commit, "path": files[0] if files else ""}),
                ("commitparentsquery", "diffusion.commitparentsquery",
                 {"repository": phid, "commit": commit}),
                ("mergedcommitsquery", "diffusion.mergedcommitsquery",
                 {"repository": phid, "commit": commit, "limit": 10}),
                ("internal.ancestors", "diffusion.internal.ancestors",
                 {"repository": phid, "commit": commit, "commits": hashes}),
                ("internal.gitrawdiffquery", "diffusion.internal.gitrawdiffquery",
                 {"repository": phid, "commit": commit}),
                ("resolverefs commit", "diffusion.resolverefs",
                 {"repository": phid, "refs": [commit, commit[:12]]}),
            ]
    return calls


def diffusion_requests(viewer, phsid, jobs):
    """What `viewer`'s browser asks of Diffusion: `(kind, path, data,
    weight)`, `data` `None` for a GET, else the fields of an Ajax post.
    The census's Diffusion pages, each repository's other pages (its
    spellings, Manage panels, URIs, compare, clone, lint, the commits'
    branches and tags), the lists and the global pages, then every
    Diffusion link PHP's pages of those show the viewer (twice: the links
    of the links), each weighted by the pages linking to it; the Ajax
    requests of the pages (blame, last modified, the document engines,
    hovercards and typeaheads of repositories and commits)."""
    kinds = pages()
    listed = [(kind, url) for kind in DIFFUSION_KINDS for url in kinds.get(kind, [])]
    listed += [("lists", url) for url in (
        "/diffusion/", "/diffusion/query/all/", "/diffusion/query/active/",
        "/diffusion/commit/", "/diffusion/commit/query/all/",
        "/diffusion/commit/query/active/", "/diffusion/commit/query/authored/",
        "/diffusion/commit/query/audited/", "/diffusion/identity/",
        "/diffusion/identity/query/all/", "/diffusion/lint/", "/diffusion/edit/",
        "/diffusion/synclog/", "/diffusion/symbol/main/", "/diffusion/external/")]
    repositories = query(
        "SELECT id, IFNULL(callsign, ''), IFNULL(repositorySlug, '') "
        "FROM phabricator_repository.repository ORDER BY id")
    for repo, callsign, slug in repositories:
        prefixes = [f"/diffusion/{repo}"]
        prefixes += [f"/diffusion/{callsign}"] if callsign else []
        prefixes += [f"/source/{slug}"] if slug else []
        listed += [("repository spelling", f"{prefix}/") for prefix in prefixes[1:]]
        base = prefixes[0]
        listed += [("repository page", f"{base}/{page}") for page in (
            "compare/", "clone/", "lint/", "refs/", "repository/", "diff/",
            "pathtree/", "edit/activate/", "edit/publish/", "edit/update/", "edit/delete/",
            "uri/edit/", "manage/history/")]
        listed += [("manage panel", f"{base}/manage/{panel}/") for panel in (
            "basics", "policies", "uris", "branches", "staging", "storage", "limits",
            "symbols")]
        listed += [("repository edit", f"/diffusion/edit/{repo}/page/{page}/") for page in (
            "basics", "policies", "limits", "branches", "staging", "encoding", "symbols")]
        listed.append(("repository edit", f"/diffusion/picture/{repo}/"))
        listed += [("uri view", f"{base}/uri/view/{uid}/") for (uid,) in query(
            "SELECT u.id FROM phabricator_repository.repository_uri u JOIN "
            "phabricator_repository.repository r ON r.phid = u.repositoryPHID "
            f"WHERE r.id = {int(repo)} ORDER BY u.id")]
    for repo, identifier, cid in query(
            "SELECT repositoryID, commitIdentifier, id "
            "FROM phabricator_repository.repository_commit ORDER BY id"):
        listed += [("commit refs", f"/diffusion/{repo}/commit/{identifier}/{page}/")
                   for page in ("branches", "tags")]
        listed += [("commit edit", f"/diffusion/commit/edit/{cid}/"),
                   ("external", f"/diffusion/external/?id={identifier}")]
    listed += [("identity", f"/diffusion/identity/view/{iid}/") for (iid,) in query(
        "SELECT id FROM phabricator_repository.repository_identity ORDER BY id")]
    listed += [("identity edit", f"/diffusion/identity/edit/{iid}/") for (iid,) in query(
        "SELECT id FROM phabricator_repository.repository_identity ORDER BY id")]
    listed = list(dict.fromkeys(listed))
    requests = [(kind, url, None, 1) for kind, url in listed]
    seen = {url for _, url in listed}
    # Two rounds of links from PHP's pages (the file trees are already
    # listed: links into them are only weighed).
    frontier = [url for kind, url in listed if kind not in ("file at a branch tip",)]
    weights = collections.Counter()
    for _ in range(2):
        found = diffusion_links(frontier, phsid, jobs)
        frontier = []
        for link, shown_on in found.items():
            weights[link] += len(shown_on)
            if link not in seen and len(frontier) < 3000:
                seen.add(link)
                frontier.append(link)
                kind = "linked " + ("commit" if re.match(r"/(r[A-Z]|R[0-9])", link) else
                                    link.split("/")[3] if link.count("/") > 3 else "page")
                requests.append((kind, link, None, 0))
    requests = [(kind, url, data, weights.get(url, 0) or weight)
                for kind, url, data, weight in requests]
    # Ajax: the blame of the file pages and their engines' documents, the
    # directories' last modified columns, hovercards and typeaheads.
    ajax = [url for kind, url, _, _ in requests
            if re.search(r"/(blame|document)/", url) or "lastmodified/" in url]
    requests = [r for r in requests if r[1] not in set(ajax)]
    # `JX.Workflow` posts the paths of `diffusion-pull-lastmodified`;
    # `JX.Request` posts the blame and documents as they are.
    requests += [("ajax " + url.split("/")[3], url,
                  {"__wflow__": "true", "paths": json.dumps(LASTMODIFIED_PATHS[url],
                                                            separators=(",", ":"))}
                  if url in LASTMODIFIED_PATHS else {}, weights.get(url, 1))
                 for url in ajax]
    tips = [url for kind, url in listed if kind == "file at a branch tip"]
    requests += [("ajax file engines", uri, {}, 1) for uri in file_ajax(tips[:40], phsid)
                 if uri not in set(ajax)]
    for (phid,) in query(
            "SELECT phid FROM phabricator_repository.repository UNION ALL "
            "SELECT phid FROM phabricator_repository.repository_commit"):
        requests.append((f"hovercard {phid[5:9]}", "/search/hovercard/?"
                         + hovercard_query(phid), {}, 1))
    for source in ("DiffusionRepositoryDatasource", "DiffusionRepositoryFunctionDatasource",
                   "DiffusionAuditorDatasource", "DiffusionAuditorFunctionDatasource",
                   "DiffusionCommitDatasource", "DiffusionIdentityAssigneeDatasource",
                   "DiffusionTaggedRepositoriesFunctionDatasource",
                   "DiffusionSymbolDatasource", "DiffusionRefDatasource"):
        for prefix in ("", "p", "par", "R2", "rVCT", "fab", "vct", "Fabrique"):
            fields = {"q": prefix, "raw": prefix, "__ajax__": "true", "__metablock__": "1"}
            requests.append((f"typeahead {source}",
                             f"/typeahead/class/{source}/?" + urllib.parse.urlencode(fields),
                             None, 1))
    print(f"{viewer}: {len(requests)} Diffusion requests", file=sys.stderr)
    return requests


def ask_diffusion(viewers, minted, jobs, conduit=True):
    """`--diffusion`: asks every viewer's Diffusion requests
    (`diffusion_requests()`) and the Diffusion Conduit calls
    (`diffusion_conduit_calls()`, as JSON as arc and moz-phab send them,
    and as form fields as Lando's client does) of the service, and notes
    those nginx doesn't route to it. Returns `(viewer, kind, url, status,
    reason, weight)` rows."""
    patterns = nginx_locations()
    users = [viewer for viewer in viewers if viewer not in ("anonymous", "nobody")]
    # A visitor with an anonymous session sends its token too, as a
    # browser does (the session's token on PHP's pages).
    tokens = {viewer: csrf_token(minted[viewer]) for viewer in viewers if minted[viewer]}
    keys = api_tokens(users)
    asked, shown = [], []
    for viewer in viewers:
        for kind, path, data, weight in diffusion_requests(viewer, minted[viewer], jobs):
            if data is None:
                asked.append((path, minted[viewer]))
                shown.append((viewer, kind, path, weight))
            else:
                # As `JX.Request` sends it: the CSRF token in its header.
                body = {"__ajax__": "true", "__metablock__": "1", **data}
                asked.append((path, minted[viewer], urllib.parse.urlencode(body),
                              tokens.get(viewer) or None))
                shown.append((viewer, kind, f"POST {path}", weight))
    calls = diffusion_conduit_calls() if conduit else []
    for viewer in users:
        for kind, method, params in calls:
            for encoding in ("json", "form"):
                body = conduit_body(encoding, params, keys.get(viewer))
                asked.append((f"/api/{method}", None, body, None))
                shown.append((viewer, f"conduit {kind} {encoding}", f"{method} {encoding} "
                              + json.dumps(params, separators=(",", ":")), 1))
    print(f"{len(asked)} requests in all", file=sys.stderr)
    answers = ask_rust(asked, jobs)
    rows = []
    for (viewer, kind, url, weight), (status, reason) in zip(shown, answers):
        path = url.split(" ")[1] if url.startswith("POST ") else url.split(" ")[0]
        if kind.startswith("conduit "):
            path = "/api/" + url.split(" ")[0]
        if not routed(path.split("?")[0], patterns):
            reason = "(not routed) " + (reason or "Rust's")
        rows.append((viewer, kind, url, status, reason, weight))
    return rows


# The Differential pages the census's own kinds hold (`pages()`).
DIFFERENTIAL_KINDS = (
    "revision", "revision ?id=", "revision ?vs=", "revision new", "revision inlines, paths",
    "diff", "changeset", "changeset comparison", "revision download", "revision ?vs= pairs",
    "diff changesets", "changeset raw file")


def differential_pages():
    """The Differential pages of the census (`pages()`'s Differential
    kinds) and what else users reach: the history form's "Show Diff"
    (`?vs=on&id=`: the Base radio has no value), the edit and update
    forms, the close details of commits, the lists with the parameters
    their search form, people's links and dashboards send, standalone
    changesets with their options; `(kind, url)`."""
    kinds = pages()
    listed = [(kind, url) for kind in DIFFERENTIAL_KINDS for url in kinds.get(kind, [])]
    revisions = query(
        "SELECT r.id, r.phid, r.authorPHID, IFNULL(r.repositoryPHID, ''), "
        "GROUP_CONCAT(d.id ORDER BY d.id) "
        "FROM phabricator_differential.differential_revision r "
        "LEFT JOIN phabricator_differential.differential_diff d ON d.revisionID = r.id "
        "GROUP BY r.id ORDER BY r.id")
    for rev, phid, author, repository, diffs in revisions:
        diffs = [d for d in (diffs or "").split(",") if d and d != "NULL"]
        listed += [("revision form", f"/differential/revision/{page}/{rev}/")
                   for page in ("edit", "update")]
        listed += [("revision parameters", f"/D{rev}?{params}") for params in (
            "large=true", "whitespace=ignore-all", "whitespace=show-all")]
        if diffs:
            listed += [("revision ?vs=on", f"/D{rev}?vs=on&id={d}#toc") for d in diffs[-2:]]
            if len(diffs) > 1:
                listed.append(("revision ?vs= form", f"/D{rev}?vs={diffs[0]}&id={diffs[-1]}#toc"))
    listed += [("close details", f"/differential/revision/closedetails/{x}/") for (x,) in query(
        "SELECT phid FROM phabricator_differential.differential_transaction "
        "WHERE transactionType IN ('differential.revision.close', 'differential:action') "
        "ORDER BY id DESC LIMIT 200")]
    listed += [("changeset options", f"/differential/changeset/?ref={c}&{params}")
               for (c,) in query(
                   "SELECT MAX(c.id) FROM phabricator_differential.differential_changeset c "
                   "JOIN phabricator_differential.differential_diff d ON d.id = c.diffID "
                   "WHERE d.revisionID IS NOT NULL GROUP BY d.revisionID ORDER BY 1")
               for params in ("whitespace=ignore-all", "renderer=1up", "large=true",
                              "highlight=python", "encoding=ISO-8859-1")]
    listed += [("lists", url) for url in (
        "/differential/", "/differential/query/active/", "/differential/query/authored/",
        "/differential/query/all/", "/differential/query/advanced/",
        "/differential/diff/create/", "/differential/revision/edit/",
        "/differential/?order=updated", "/differential/?order=created",
        "/differential/?statuses%5B0%5D=needs-review", "/differential/?statuses=accepted",
        "/differential/?statuses%5B0%5D=open()&bucket=none",
        "/differential/?query=fix", "/differential/?createdStart=2020-01-01",
        "/differential/query/all/?order=updated", "/differential/?limit=10")]
    users = query("SELECT u.userName, u.phid FROM phabricator_user.user u "
                  "WHERE u.phid IN (SELECT authorPHID FROM phabricator_differential."
                  "differential_revision) ORDER BY u.id LIMIT 30")
    for name, phid in users:
        listed += [("lists by user", url) for url in (
            f"/differential/?authors={name}", f"/differential/?reviewers={name}",
            f"/differential/?authorPHIDs%5B0%5D={phid}",
            f"/differential/?reviewerPHIDs%5B0%5D={phid}&statuses%5B0%5D=needs-review",
            f"/differential/?responsiblePHIDs={phid}",
            f"/differential/?subscribers={name}")]
    for slug, in query(
            "SELECT s.slug FROM phabricator_project.project_slug s JOIN "
            "phabricator_project.project p ON p.phid = s.projectPHID ORDER BY p.id LIMIT 12"):
        listed.append(("lists by project", f"/differential/?projects={slug}"))
    for (rphid,) in query("SELECT phid FROM phabricator_repository.repository ORDER BY id"):
        listed.append(("lists by repository", f"/differential/?repositoryPHIDs%5B0%5D={rphid}"))
    return list(dict.fromkeys(listed))


def differential_conduit_calls():
    """The `differential.*` read calls of moz-phab, Lando and the bots on
    each revision of the copy, with their parameters, `(kind, method,
    params)`: `revision.search` by ID (moz-phab, the `reviewers`
    attachment), by PHID with every attachment (Lando), by author and by
    reviewer with statuses; `diff.search` by PHID, ID and revision
    (moz-phab's newest diffs, the `commits` attachment); the raw diffs of
    `patch` and Lando; `querydiffs`, `query`, `getcommitpaths`,
    `getcommitmessage`, the stack's `edge.search`, `transaction.search`,
    `changeset.search` and the legacy readers."""
    revisions = query(
        "SELECT r.id, r.phid, r.authorPHID, GROUP_CONCAT(d.id ORDER BY d.id), "
        "GROUP_CONCAT(d.phid ORDER BY d.id) "
        "FROM phabricator_differential.differential_revision r "
        "JOIN phabricator_differential.differential_diff d ON d.revisionID = r.id "
        "GROUP BY r.id ORDER BY r.id")
    calls = []
    search, diffs_search = "differential.revision.search", "differential.diff.search"
    every = {"reviewers": True, "subscribers": True, "projects": True}
    calls += [("revision.search", search, {}),
              ("revision.search active", search, {"queryKey": "active"}),
              ("revision.search all limit", search, {"queryKey": "all", "limit": 20,
                                                      "order": "updated"}),
              ("revision.search attachments", search, {"attachments": every, "limit": 50}),
              ("diff.search", diffs_search, {"limit": 20})]
    authors = sorted({author for _, _, author, _, _ in revisions})
    for author in authors[:40]:
        calls += [("revision.search author", search,
                   {"constraints": {"authorPHIDs": [author]}, "attachments": {"reviewers": True},
                    "order": "updated"}),
                  ("revision.search author statuses", search,
                   {"constraints": {"authorPHIDs": [author],
                                    "statuses": ["needs-review", "accepted"]},
                    "attachments": {"reviewers": True}, "order": "updated"}),
                  ("revision.search reviewer", search,
                   {"constraints": {"reviewerPHIDs": [author], "statuses": ["needs-review"]},
                    "attachments": {"reviewers": True}, "limit": 100}),
                  ("revision.search responsible", search,
                   {"constraints": {"responsiblePHIDs": [author]}})]
    for rev, phid, author, ids, phids in revisions:
        ids, phids = ids.split(","), phids.split(",")
        calls += [
            ("revision.search id", search, {"constraints": {"ids": [int(rev)]},
                                            "attachments": {"reviewers": True}}),
            ("revision.search phid", search, {"constraints": {"phids": [phid]},
                                              "attachments": every}),
            ("diff.search phid", diffs_search, {"constraints": {"phids": [phids[-1]]},
                                                "attachments": {"commits": True}}),
            ("diff.search ids", diffs_search, {"constraints": {"ids": [int(i) for i in ids]},
                                               "attachments": {"commits": True}}),
            ("diff.search revision", diffs_search,
             {"constraints": {"revisionPHIDs": [phid]}, "attachments": {"commits": True},
              "order": "newest", "limit": 100}),
            ("querydiffs ids", "differential.querydiffs", {"ids": [int(i) for i in ids]}),
            ("querydiffs revision", "differential.querydiffs", {"revisionIDs": [int(rev)]}),
            ("query ids", "differential.query", {"ids": [int(rev)]}),
            ("query phids", "differential.query", {"phids": [phid]}),
            ("getcommitpaths", "differential.getcommitpaths", {"revision_id": int(rev)}),
            ("getcommitmessage", "differential.getcommitmessage", {"revision_id": int(rev)}),
            ("getcommitmessage edit", "differential.getcommitmessage",
             {"revision_id": int(rev), "edit": "edit"}),
            ("edge.search stack", "edge.search",
             {"sourcePHIDs": [phid], "types": ["revision.parent", "revision.child"],
              "limit": 10000}),
            ("transaction.search", "transaction.search", {"objectIdentifier": phid}),
            ("changeset.search", "differential.changeset.search",
             {"constraints": {"diffPHIDs": [phids[-1]]}}),
            ("getrevision", "differential.getrevision", {"revision_id": int(rev)}),
            ("getalldiffs", "differential.getalldiffs", {"revision_ids": [int(rev)]}),
            ("getrevisioncomments", "differential.getrevisioncomments", {"ids": [int(rev)]}),
            ("getdiff", "differential.getdiff", {"diff_id": int(ids[-1])}),
        ]
        calls += [("getrawdiff", "differential.getrawdiff", {"diffID": int(i)}) for i in ids]
    return calls


def differential_source_queries():
    """What the "Edit Parent Revisions" and "Edit Child Revisions" dialogs'
    object selector posts as a user types (`/search/source/<key>/<phid>/`,
    since `wip/differential-tail-7`): for the first 40 revisions, a
    query of their monogram, of a word of their title and of their PHID,
    with the filters "All Objects" and "All Open Objects", the revision
    itself excluded; `(kind, path, fields)`."""
    listed = []
    for rev, phid, title in query(
            "SELECT id, phid, title FROM phabricator_differential.differential_revision "
            "ORDER BY id LIMIT 40"):
        words = re.findall(r"[A-Za-z]{4,}", title)[:1]
        for key in ("parent", "child"):
            path = f"/search/source/revision.has-{key}/{phid}/"
            for text in (f"D{rev}", *words, phid):
                for selected in ("all", "open"):
                    listed.append(("relationship source query", path,
                                   {"query": text, "filter": selected, "exclude": phid}))
    return listed


def differential_commit_source_queries():
    """What the "Edit Commits" dialog's object selector posts as a user
    types (`/search/source/revision.has-commit/<phid>/`, since
    `wip/differential-tail-9`): for the first 40 revisions, no query, a
    commit's monogram, a word of its summary and its PHID, with the
    filters the dialog offers ("Created By Me", "All Open Objects", "All
    Objects"), the revision excluded; `(kind, path, fields)`."""
    commits = query(
        "SELECT c.phid, CONCAT('r', IFNULL(r.callsign, CONCAT('R', r.id)), "
        "c.commitIdentifier), IFNULL(c.summary, '') "
        "FROM phabricator_repository.repository_commit c "
        "JOIN phabricator_repository.repository r ON r.id = c.repositoryID "
        "ORDER BY c.id LIMIT 3")
    texts = [""]
    for phid, monogram, summary in commits:
        texts += [monogram, phid] + re.findall(r"[A-Za-z]{4,}", summary)[:1]
    texts = list(dict.fromkeys(texts))
    listed = []
    for _rev, phid in query(
            "SELECT id, phid FROM phabricator_differential.differential_revision "
            "ORDER BY id LIMIT 40"):
        path = f"/search/source/revision.has-commit/{phid}/"
        for text in texts:
            for selected in ("created", "open", "all"):
                listed.append(("commit relationship source query", path,
                               {"query": text, "filter": selected, "exclude": phid}))
    return listed


# Run in the copy's nginx container for each page (`id cookie path`):
# prints the id and each link of PHP's page (its anchors, and the
# changesets' view options of `differential-populate`), for
# `differential_links()` to keep the Differential ones.
DIFFERENTIAL_LINKS = (
    r"""curl -s --max-time 120 -H "Host: %s" -H "X-Phab-Skip-Rust: 1" -b "$2" "http://127.0.0.1$3" """
    r"""| sed 's/&quot;/"/g; s/\\//g' """
    r"""| grep -oE '<a [^>]*>|"(standaloneURI|leftURI|rightURI)":"[^"]*"' """
    r"""| sort -u | sed "s/^/$1 /" > "$0/$1" """
)

# The links of PHP's Differential pages `differential_links()` follows:
# revisions, diffs, changesets and the relationship dialogs (the other
# applications' links are other modes' census: subscriptions, flags and
# policies `--search-actions`, transactions `--transactions`, files
# `--files`, people `--people`, projects `--projects`).
DIFFERENTIAL_LINK = re.compile(r"/(D[1-9][0-9]*([/?#]|$)|differential/|search/rel/)")


def differential_links(urls, phsid, jobs):
    """The Differential links of PHP's pages of `urls` as the viewer
    `phsid`: `{(link, workflow): pages}`, `workflow` when the anchor is a
    workflow link (`JX.Workflow` posts it)."""
    if not urls:
        return {}
    lines = "".join(f"{index} {'phsid=' + phsid if phsid else 'none=1'} {url.split('#')[0]}\n"
                    for index, url in enumerate(urls))
    folder = "/tmp/sweep-differential-links"
    subprocess.run(["docker", "exec", NGINX, "sh", "-c", f"rm -rf {folder}; mkdir {folder}"],
                   check=True)
    subprocess.run(
        ["docker", "exec", "-i", NGINX, "xargs", "-P", str(jobs), "-n", "3", "sh", "-c",
         DIFFERENTIAL_LINKS % HOST, folder],
        input=lines, capture_output=True, text=True, errors="replace", check=True)
    done = subprocess.run(
        ["docker", "exec", NGINX, "sh", "-c", f"cat {folder}/*; rm -rf {folder}"],
        capture_output=True, text=True, errors="replace", check=True)
    found = collections.defaultdict(set)
    for line in done.stdout.splitlines():
        index, _, tag = line.partition(" ")
        if not index.isdigit():
            continue
        link = re.search(r'\bhref="([^"]*)"', tag) or re.search(r'URI":"([^"]*)"', tag)
        if not link:
            continue
        link = html.unescape(link.group(1)).split("#")[0]
        if not link.startswith("/") or not DIFFERENTIAL_LINK.match(link):
            continue
        workflow = bool(re.search(r'data-sigil="[^"]*\bworkflow\b', tag))
        found[(link, workflow)].add(urls[int(index)])
    return found


def differential_linked(viewer, phsid, listed, jobs):
    """What `viewer` reaches from the links of PHP's Differential pages of
    `listed` (the census's `(kind, url)`), two rounds deep (each round's new
    pages are the next round's), which `listed` doesn't have: `(kind, path,
    workflow)`, the raw diff downloads last (they attach files to the
    revision, which its pages show)."""
    seen = {url.split("#")[0] for _, url in listed}
    # PHP renders each page: a few hundred per viewer, four at a time, or
    # its container runs out of local ports for its MySQL connections.
    frontier = [url for kind, url in listed
                if kind in ("revision", "revision new", "diff", "diff changesets")
                or url in ("/differential/", "/differential/query/all/",
                           "/differential/query/authored/", "/differential/query/active/")]
    linked = []
    for _ in range(2):
        found = differential_links(frontier, phsid, min(jobs, 4))
        frontier = []
        for link, workflow in sorted(found):
            if (link, workflow) in seen or (not workflow and link in seen):
                continue
            seen.add((link, workflow) if workflow else link)
            kind = "linked " + ("workflow " if workflow else "") + (
                "revision" if re.match(r"/D[0-9]", link) else
                "/".join(link.split("?")[0].split("/")[1:3]))
            linked.append((kind, link, workflow))
            if not workflow and "download=" not in link and len(frontier) < 300:
                frontier.append(link)
    linked.sort(key=lambda entry: "download=" in entry[1])
    print(f"{viewer}: {len(linked)} Differential links", file=sys.stderr)
    return linked


def differential_edit_posts(rows, users, minted, jobs):
    """The revision edit form as a user posts it without changing anything
    (`/differential/revision/edit/<id>/`, "Save Changes"), on every revision
    each user can edit (a copy only: PHP saves and publishes the revision
    all the same). Appends `(viewer, kind, url, status, reason)` to
    `rows`."""
    import concurrent.futures
    revisions = [rev for (rev,) in query(
        "SELECT id FROM phabricator_differential.differential_revision ORDER BY id")]

    def one(job):
        user, rev = job
        path = f"/differential/revision/edit/{rev}/"
        fields = form_fields(path, minted[user])
        if not any(name == "editEngine" for name, _ in fields):
            return None
        token = csrf_token(minted[user])
        body = urllib.parse.urlencode(fields + [("__csrf__", token)]).encode()
        status, reason, _ = post_rust(path, body, cookie=minted[user])
        return (user, "revision edit form posted unchanged", f"POST {path}", status, reason)

    jobs_list = [(user, rev) for user in users for rev in revisions]
    with concurrent.futures.ThreadPoolExecutor(max_workers=jobs) as pool:
        rows += [row for row in pool.map(one, jobs_list) if row]


def differential_writes(rows, jobs):
    """`differential.*` writes as moz-phab, Lando and reviewers make them
    on every real revision (a copy only): as a reviewer (a comment,
    `createcomment`, accept, request changes, reviewers added as blocking,
    tags and subscribers), then as the author (a comment, a Bugzilla bug
    ID, the title and summary, a request for review, planning changes,
    abandon and reclaim, `local:commits` on the active diff, a raw diff of
    the active diff uploaded and set on the revision, `creatediff` of its
    changes as moz-phab sends them). Appends `(viewer, kind, url, status,
    reason)` to `rows`."""
    import concurrent.futures
    revisions = query(
        "SELECT r.id, r.phid, ua.userName, d.id, IFNULL(r.repositoryPHID, ''), "
        "(SELECT u.userName FROM phabricator_differential.differential_reviewer v "
        "JOIN phabricator_user.user u ON u.phid = v.reviewerPHID "
        "WHERE v.revisionPHID = r.phid AND v.reviewerPHID != r.authorPHID ORDER BY v.id LIMIT 1) "
        "FROM phabricator_differential.differential_revision r "
        "JOIN phabricator_user.user ua ON ua.phid = r.authorPHID "
        "JOIN phabricator_differential.differential_diff d ON d.phid = r.activeDiffPHID "
        "ORDER BY r.id")
    names = sorted({name for row in revisions for name in (row[2], row[5])
                    if name and name != "NULL"} | {"alice", "bob"})
    keys = api_tokens(names)
    bob = query("SELECT phid FROM phabricator_user.user WHERE userName = 'bob'")[0][0]
    project = query("SELECT phid FROM phabricator_project.project ORDER BY id LIMIT 1")[0][0]

    def one(revision):
        rev, phid, author, diff, repository, reviewer = revision
        reviewer = reviewer if reviewer and reviewer != "NULL" else (
            "alice" if author != "alice" else "bob")
        done = []

        def call(user, kind, method, params):
            status, reason, result = conduit_rust(method, params, keys[user])
            done.append((user, f"conduit write {kind}", f"{method} D{rev}", status, reason))
            return result

        def edit(user, kind, *transactions, identifier=None):
            return call(user, kind, "differential.revision.edit", {
                "objectIdentifier": identifier or str(rev),
                "transactions": [{"type": t, "value": v} for t, v in transactions]})

        edit(reviewer, "comment", ("comment", "Looks good, one nit."))
        call(reviewer, "createcomment", "differential.createcomment",
             {"revision_id": int(rev), "message": "Thanks.", "action": "comment"})
        edit(reviewer, "accept", ("accept", True))
        edit(reviewer, "reject with a comment", ("reject", True), ("comment", "Please fix."))
        edit(reviewer, "reviewers.add blocking", ("reviewers.add", [f"blocking({bob})"]))
        edit(reviewer, "projects.add", ("projects.add", [project]))
        edit(reviewer, "subscribers.add", ("subscribers.add", [bob]))
        edit(author, "author comment", ("comment", "Updated."))
        edit(author, "bugzilla.bug-id", ("bugzilla.bug-id", "1002"))
        edit(author, "title and summary", ("title", "Bug 1002 - A new title"),
             ("summary", "A new summary."))
        edit(author, "request-review", ("request-review", True))
        edit(author, "plan-changes", ("plan-changes", True))
        edit(author, "abandon by PHID", ("abandon", True), identifier=phid)
        edit(author, "reclaim", ("reclaim", True))
        edit(reviewer, "comment by PHID", ("comment", "Landed."), identifier=phid)
        edit(reviewer, "comment by monogram", ("comment", "Ping."), identifier=f"D{rev}")
        commit = "%040x" % (int(rev) * 7919)
        call(author, "setdiffproperty local:commits", "differential.setdiffproperty", {
            "diff_id": int(diff), "name": "local:commits", "data": json.dumps({commit: {
                "author": "Alice", "authorEmail": "alice@example.com", "time": 1700000000,
                "summary": "Bug 1002 - A change", "message": "Bug 1002 - A change\n\nr?bob",
                "commit": commit, "parents": ["%040x" % 1], "tree": "%040x" % 2}})})
        raw = call(author, "getrawdiff", "differential.getrawdiff", {"diffID": int(diff)})
        if isinstance(raw, str) and raw and repository and repository != "NULL":
            created = call(author, "createrawdiff", "differential.createrawdiff",
                           {"diff": raw, "repositoryPHID": repository})
            if isinstance(created, dict) and created.get("phid"):
                edit(author, "update with the raw diff", ("update", created["phid"]),
                     ("title", "Bug 1002 - A change"))
        changes = call(author, "querydiffs", "differential.querydiffs", {"ids": [int(diff)]})
        source = (changes or {}).get(diff) if isinstance(changes, dict) else None
        if isinstance(source, dict) and source.get("changes"):
            # moz-phab sends integers and booleans where `querydiffs`
            # answers strings.
            def typed(change):
                change = {k: v for k, v in change.items() if k != "id"}
                for name in ("type", "fileType", "addLines", "delLines"):
                    change[name] = int(change.get(name) or 0)
                change["metadata"] = change.get("metadata") or {}
                change["hunks"] = [
                    {**hunk, **{name: int(hunk.get(name) or 0) for name in (
                        "oldOffset", "newOffset", "oldLength", "newLength", "addLines",
                        "delLines")},
                     "isMissingOldNewline": bool(hunk.get("isMissingOldNewline")),
                     "isMissingNewNewline": bool(hunk.get("isMissingNewNewline"))}
                    for hunk in change.get("hunks") or []]
                return change
            params = {
                "changes": [typed(change) for change in source["changes"]],
                "sourceMachine": "moz-phab",
                "sourceControlSystem": source.get("sourceControlSystem") or "git",
                "sourceControlPath": "/",
                "sourceControlBaseRevision": source.get("sourceControlBaseRevision") or "",
                "creationMethod": "moz-phab-git", "lintStatus": "none", "unitStatus": "none",
                "branch": "HEAD", "sourcePath": "/tmp/repo"}
            if repository and repository != "NULL":
                params["repositoryPHID"] = repository
            created = call(author, "creatediff", "differential.creatediff", params)
            if isinstance(created, dict) and created.get("phid"):
                edit(author, "update with the diff", ("update", created["phid"]))
            # A new revision as moz-phab creates one (`edit_revision()`):
            # texts, the bug, reviewers, the diff, the parent, "--wip".
            created = call(author, "creatediff new revision", "differential.creatediff", params)
            if isinstance(created, dict) and created.get("phid"):
                call(author, "create", "differential.revision.edit", {"transactions": [
                    {"type": "title", "value": "Bug 1002 - A new change"},
                    {"type": "summary", "value": "Summary."},
                    {"type": "testPlan", "value": "Tested."},
                    {"type": "bugzilla.bug-id", "value": "1002"},
                    {"type": "reviewers.set", "value": [f"blocking({bob})", alice]},
                    {"type": "update", "value": created["phid"]},
                    {"type": "parents.add", "value": [phid]}]})
        # moz-phab's other edits (`reorganise.py`, `submit`, `abandon`,
        # `uplift`) and the remaining revision actions.
        other = others.get(rev)
        edit(author, "reviewers.set", ("reviewers.set", [f"blocking({bob})", alice]))
        edit(author, "testPlan", ("testPlan", "Tested again."))
        edit(author, "projects.remove", ("projects.remove", [project]))
        if other:
            edit(author, "parents.add", ("parents.add", [other]))
            edit(author, "children.set", ("children.set", [other]))
            edit(author, "children.set twice (reorg)", ("children.set", []),
                 ("children.set", [other]))
            edit(author, "children.remove", ("children.remove", [other]))
        edit(author, "children.set empty", ("children.set", []))
        edit(reviewer, "resign", ("resign", True))
        edit(reviewer, "reviewers.remove", ("reviewers.remove", [bob]))
        edit(author, "abandon and children.set", ("abandon", True), ("children.set", []))
        edit(author, "reclaim and request-review", ("reclaim", True), ("request-review", True))
        edit(reviewer, "accept again", ("accept", True))
        edit(author, "close", ("close", True))
        edit(author, "reopen", ("reopen", True))
        edit(reviewer, "commandeer", ("commandeer", True))
        edit(author, "commandeer back", ("commandeer", True))
        edit(author, "update and request-review (submit)",
             ("summary", "Summary 2."), ("request-review", True))
        return done

    # The next revision of the same author, for stack edits.
    by_author = {}
    for revision in revisions:
        by_author.setdefault(revision[2], []).append(revision)
    others = {}
    for same in by_author.values():
        for one_rev, next_rev in zip(same, same[1:]):
            others[one_rev[0]] = next_rev[1]
    alice = query("SELECT phid FROM phabricator_user.user WHERE userName = 'alice'")[0][0]

    with concurrent.futures.ThreadPoolExecutor(max_workers=jobs) as pool:
        for done in pool.map(one, revisions):
            rows += done


def ask_differential(viewers, minted, jobs, writes=True):
    """`--differential`: asks every viewer's Differential pages
    (`differential_pages()`), the `differential.*` Conduit reads of the
    clients (`differential_conduit_calls()`, as JSON and as form fields)
    and the relationship dialogs' searches (`differential_source_queries()`)
    as each user, then their writes on the real revisions
    (`differential_writes()`, a copy only). Returns `(viewer, kind, url,
    status, reason)` rows."""
    patterns = nginx_locations()
    users = [viewer for viewer in viewers if viewer not in ("anonymous", "nobody")]
    keys = api_tokens(users)
    listed = differential_pages()
    print(f"{len(listed)} Differential pages", file=sys.stderr)
    asked, shown = [], []
    for viewer in viewers:
        for kind, url in listed:
            asked.append((url.split("#")[0], minted[viewer]))
            shown.append((viewer, kind, url))
    calls = differential_conduit_calls()
    for viewer in users:
        for kind, method, params in calls:
            for encoding in ("json", "form"):
                asked.append((f"/api/{method}", None,
                              conduit_body(encoding, params, keys.get(viewer)), None))
                shown.append((viewer, f"conduit {kind} {encoding}", f"{method} {encoding} "
                              + json.dumps(params, separators=(",", ":"))))
    sources = differential_source_queries()
    for viewer in users:
        token = csrf_token(minted[viewer])
        for kind, path, fields in sources:
            asked.append((path, minted[viewer], urllib.parse.urlencode(
                {"__ajax__": "true", "__metablock__": "1", **fields, "__csrf__": token}), token))
            shown.append((viewer, kind, f"POST {path} query={fields['query']}"
                          f"&filter={fields['filter']}"))
    # The "Edit Commits" dialog's searches (`wip/differential-tail-9`).
    commit_sources = differential_commit_source_queries()
    for viewer in users:
        token = csrf_token(minted[viewer])
        for kind, path, fields in commit_sources:
            asked.append((path, minted[viewer], urllib.parse.urlencode(
                {"__ajax__": "true", "__metablock__": "1", **fields, "__csrf__": token}), token))
            shown.append((viewer, kind, f"POST {path} query={fields['query']}"
                          f"&filter={fields['filter']}"))
    print(f"{len(asked)} requests in all", file=sys.stderr)
    answers = ask_rust(asked, jobs)
    # Then the links of PHP's pages (`wip/differential-tail-9`), as the
    # browser follows them: pages, and workflow links as `JX.Workflow`
    # posts them; the raw diff downloads last.
    linked_asked, linked_shown = [], []
    for number, viewer in enumerate(viewers):
        if number:
            # The sockets of PHP's MySQL connections in TIME_WAIT.
            time.sleep(60)
        token = csrf_token(minted[viewer]) if viewer in users else ""
        for kind, link, workflow in differential_linked(viewer, minted[viewer], listed, jobs):
            if workflow:
                linked_asked.append((link, minted[viewer], urllib.parse.urlencode(
                    {"__wflow__": "true", "__ajax__": "true", "__metablock__": "1",
                     "__csrf__": token}), token or None))
                linked_shown.append((viewer, kind, f"POST {link}"))
            else:
                linked_asked.append((link, minted[viewer]))
                linked_shown.append((viewer, kind, link))
    downloads = [i for i, (_, _, url) in enumerate(linked_shown) if "download=" in url]
    first = [i for i in range(len(linked_shown)) if i not in set(downloads)]
    linked_answers = {}
    for batch in (first, downloads):
        for index, answer in zip(batch, ask_rust([linked_asked[i] for i in batch], jobs)):
            linked_answers[index] = answer
    shown += linked_shown
    answers += [linked_answers[i] for i in range(len(linked_shown))]
    rows = []
    for (viewer, kind, url), (status, reason) in zip(shown, answers):
        path = "/api/" + url.split(" ")[0] if kind.startswith("conduit ") else url
        path = path.removeprefix("POST ").split(" ")[0]
        if not routed(path.split("?")[0].split("#")[0], patterns):
            reason = "(not routed) " + (reason or "Rust's")
        rows.append((viewer, kind, url, status, reason))
    if writes and users:
        if DB == "phabricator-phabdb-1":
            raise SystemExit("--differential writes only run on a parity copy")
        time.sleep(60)
        differential_edit_posts(rows, users, minted, jobs)
        differential_writes(rows, jobs)
    return rows


def harbormaster_conduit_calls():
    """The `harbormaster.*` reads of the bots (libmozdata's
    `find_diff_build()`, `find_target_buildable()`, `search_buildable()`,
    `search_build()`, `search_build_target()`; Lando's and moz-phab's
    lookups of a diff's build status) on every object of the copy, with
    their parameters, `(kind, method, params)`."""
    hm = "phabricator_harbormaster"
    calls = [("buildable.search", "harbormaster.buildable.search", {}),
             ("build.search", "harbormaster.build.search", {}),
             ("target.search", "harbormaster.target.search", {}),
             ("buildplan.search", "harbormaster.buildplan.search", {}),
             ("step.search", "harbormaster.step.search", {}),
             ("log.search", "harbormaster.log.search", {}),
             ("querybuildables", "harbormaster.querybuildables", {}),
             ("querybuilds", "harbormaster.querybuilds", {})]
    for (diff,) in query("SELECT phid FROM phabricator_differential.differential_diff "
                         "ORDER BY id DESC LIMIT 60"):
        calls += [("buildable.search objectPHIDs", "harbormaster.buildable.search",
                   {"constraints": {"objectPHIDs": [diff]}}),
                  ("querybuildables buildablePHIDs", "harbormaster.querybuildables",
                   {"buildablePHIDs": [diff]})]
    for (rev,) in query("SELECT phid FROM phabricator_differential.differential_revision "
                        "ORDER BY id DESC LIMIT 30"):
        calls.append(("buildable.search containerPHIDs", "harbormaster.buildable.search",
                      {"constraints": {"containerPHIDs": [rev]}}))
    for (buildable,) in query(f"SELECT phid FROM {hm}.harbormaster_buildable ORDER BY id"):
        calls += [("buildable.search phids", "harbormaster.buildable.search",
                   {"constraints": {"phids": [buildable]}}),
                  ("build.search buildables", "harbormaster.build.search",
                   {"constraints": {"buildables": [buildable]}})]
    plans = [p for (p,) in query(f"SELECT phid FROM {hm}.harbormaster_buildplan ORDER BY id")]
    for build, buildable in query(
            f"SELECT phid, buildablePHID FROM {hm}.harbormaster_build ORDER BY id"):
        calls += [("build.search phids", "harbormaster.build.search",
                   {"constraints": {"phids": [build]}}),
                  ("build.search buildables plans", "harbormaster.build.search",
                   {"constraints": {"buildables": [buildable], "plans": plans[:1]}}),
                  ("target.search buildPHIDs", "harbormaster.target.search",
                   {"constraints": {"buildPHIDs": [build]}}),
                  ("querybuilds buildablePHIDs", "harbormaster.querybuilds",
                   {"buildablePHIDs": [buildable]})]
    for (target,) in query(f"SELECT phid FROM {hm}.harbormaster_buildtarget ORDER BY id"):
        calls += [("target.search phids", "harbormaster.target.search",
                   {"constraints": {"phids": [target]}}),
                  ("artifact.search buildTargetPHIDs", "harbormaster.artifact.search",
                   {"constraints": {"buildTargetPHIDs": [target]}}),
                  ("log.search buildTargetPHIDs", "harbormaster.log.search",
                   {"constraints": {"buildTargetPHIDs": [target]}})]
    for plan in plans:
        calls += [("buildplan.search phids", "harbormaster.buildplan.search",
                   {"constraints": {"phids": [plan]}}),
                  ("step.search plans", "harbormaster.step.search",
                   {"constraints": {"buildPlanPHIDs": [plan]}})]
    return calls


def libmozdata_lint(index):
    """A lint result as libmozdata's `LintResult` sends it (`None`s
    left out)."""
    lint = {"name": f"Lint issue {index}", "code": f"rule-{index}",
            "severity": ("error", "warning", "advice")[index % 3],
            "path": f"dom/base/File{index}.cpp"}
    if index % 4:
        lint["line"] = 10 + index
    if index % 4 > 1:
        lint["char"] = index
    if index % 2:
        lint["description"] = f"Issue {index}: **bold**, `code`."
    return lint


def libmozdata_unit(index, coverage=False):
    """A unit result as libmozdata's `UnitResult` and the code review bot
    send them."""
    unit = {"name": f"Test {index}", "result": ("fail", "pass", "skip", "broken")[index % 4]}
    if coverage:
        unit.update(name="Aggregate coverage information", result="pass",
                    coverage={f"dom/base/File{index}.cpp": "NNCCUUC",
                              f"dom/base/Other{index}.h": "CCN"})
        return unit
    unit.update(namespace="code-review", engine="clang-tidy", duration=index * 1.5,
                path=f"dom/base/File{index}.cpp",
                details=f"Build error {index}:\n```\nerror: x\n```", format="remarkup")
    return unit


def harbormaster_writes(rows, bot, jobs):
    """`harbormaster.*` writes as the bots make them, on the copy: for
    each diff, `queryautotargets` of the Arcanist lint and unit targets as
    the diff's author (libmozdata's `upload_lint_results()` and
    `upload_coverage_results()`), then the results sent to them; for each
    target Herald's HTTP steps created, the code review bot's results
    (`work` with lint and unit, then `pass`), a URI artifact
    (`create_harbormaster_uri()`, external or not), as `bot`; then the
    reads of the same objects again. Appends `(viewer, kind, url, status,
    reason)` to `rows`."""
    import concurrent.futures
    hm = "phabricator_harbormaster"
    diffs = query(
        "SELECT d.id, d.phid, u.userName FROM phabricator_differential.differential_diff d "
        "JOIN phabricator_user.user u ON u.phid = d.authorPHID "
        "WHERE d.revisionID IS NOT NULL ORDER BY d.id DESC LIMIT 40")
    targets = [t for (t,) in query(
        f"SELECT t.phid FROM {hm}.harbormaster_buildtarget t "
        f"JOIN {hm}.harbormaster_build b ON b.phid = t.buildPHID "
        f"JOIN {hm}.harbormaster_buildplan p ON p.phid = b.buildPlanPHID "
        f"WHERE p.planAutoKey IS NULL ORDER BY t.id")]
    keys = api_tokens(sorted({author for _, _, author in diffs} | {bot}))

    def call(user, kind, method, params, label):
        status, reason, result = conduit_rust(method, params, keys[user])
        return (user, f"conduit write {kind}", f"{method} {label}", status, reason), result

    def one_diff(diff):
        did, phid, author = diff
        done = []
        for key in ("arcanist.lint", "arcanist.unit"):
            row, result = call(author, f"queryautotargets {key}",
                               "harbormaster.queryautotargets",
                               {"objectPHID": phid, "targetKeys": [key]}, f"diff {did}")
            done.append(row)
            target = ((result or {}).get("targetMap") or {}) if isinstance(result, dict) else {}
            target = target.get(key) if isinstance(target, dict) else None
            if not target:
                continue
            if key == "arcanist.lint":
                lint = [libmozdata_lint(i) for i in range(int(did) % 5 + 1)]
                done.append(call(author, "sendmessage lint", "harbormaster.sendmessage",
                                 {"receiver": target, "type": "fail" if lint else "pass",
                                  "unit": [], "lint": lint}, f"diff {did}")[0])
            else:
                done.append(call(author, "sendmessage coverage", "harbormaster.sendmessage",
                                 {"receiver": target, "type": "pass",
                                  "unit": [libmozdata_unit(int(did), True)], "lint": []},
                                 f"diff {did}")[0])
        # Both again, as libmozdata asks on every upload.
        row, _ = call(author, "queryautotargets both", "harbormaster.queryautotargets",
                      {"objectPHID": phid, "targetKeys": ["arcanist.lint", "arcanist.unit"]},
                      f"diff {did}")
        done.append(row)
        return done

    def one_target(target):
        done = []
        lint = [libmozdata_lint(i) for i in range(3)]
        unit = [libmozdata_unit(i) for i in range(2)]
        done.append(call(bot, "sendmessage work", "harbormaster.sendmessage",
                         {"receiver": target, "type": "work", "unit": unit, "lint": lint},
                         target)[0])
        done.append(call(bot, "createartifact uri", "harbormaster.createartifact",
                         {"buildTargetPHID": target, "artifactType": "uri",
                          "artifactKey": "treeherder", "artifactData": {
                              "uri": "https://treeherder.mozilla.org/#/jobs?repo=try",
                              "name": "Treeherder Jobs", "ui.external": True}}, target)[0])
        done.append(call(bot, "createartifact uri internal", "harbormaster.createartifact",
                         {"buildTargetPHID": target, "artifactType": "uri",
                          "artifactKey": "report", "artifactData": {
                              "uri": "https://example.com/report?a=1&b=<2>",
                              "name": "Report <html>", "ui.external": False}}, target)[0])
        done.append(call(bot, "sendmessage pass", "harbormaster.sendmessage",
                         {"receiver": target, "type": "pass", "unit": [], "lint": []},
                         target)[0])
        done.append(call(bot, "sendmessage deprecated buildTargetPHID",
                         "harbormaster.sendmessage",
                         {"buildTargetPHID": target, "type": "work"}, target)[0])
        return done

    with concurrent.futures.ThreadPoolExecutor(max_workers=jobs) as pool:
        for done in pool.map(one_diff, diffs):
            rows += done
    # Targets one at a time: their messages are processed in order.
    for target in targets:
        rows += one_target(target)


def harbormaster_dialogs():
    """The dialogs of Harbormaster's curtains and lists, which browsers
    open as `JX.Workflow` requests (`setWorkflow()`): each build's and
    buildable's commands, each plan's enable or disable, run, behaviors,
    "Add Build Step" and "Edit Plan", each step's deletion and edit form,
    each log's download; `(kind, path)`."""
    hm = "phabricator_harbormaster"
    found = []
    for (b,) in query(f"SELECT id FROM {hm}.harbormaster_build ORDER BY id"):
        found += [("workflow build command", f"/harbormaster/build/{action}/{b}/")
                  for action in ("pause", "resume", "restart", "abort")]
        found.append(("workflow build command", f"/harbormaster/build/restart/{b}/buildable/"))
    for (b,) in query(f"SELECT id FROM {hm}.harbormaster_buildable ORDER BY id"):
        found += [("workflow buildable command", f"/harbormaster/buildable/{b}/{action}/")
                  for action in ("pause", "resume", "restart", "abort")]
    for (p,) in query(f"SELECT id FROM {hm}.harbormaster_buildplan ORDER BY id"):
        found += [("workflow plan", f"/harbormaster/plan/{page}/{p}/")
                  for page in ("disable", "run")]
        found += [("workflow plan behavior", f"/harbormaster/plan/behavior/{p}/{key}/")
                  for key in ("hold-drafts", "restartable", "runnable", "buildable", "arc-land")]
        # "Add Build Step" and "Edit Plan" are workflow links for viewers
        # who can't edit the plan (`setWorkflow(!$can_edit)`).
        found.append(("workflow step add", f"/harbormaster/step/add/{p}/"))
        found.append(("workflow plan edit", f"/harbormaster/plan/edit/{p}/"))
    for (s,) in query(f"SELECT id FROM {hm}.harbormaster_buildstep ORDER BY id"):
        found.append(("workflow step delete", f"/harbormaster/step/delete/{s}/"))
        found.append(("workflow step edit", f"/harbormaster/step/edit/{s}/"))
    # "Download Log" is a workflow link while the log has no file.
    for (log,) in query(f"SELECT id FROM {hm}.harbormaster_buildlog ORDER BY id"):
        found.append(("workflow log download", f"/harbormaster/log/download/{log}/"))
    return found


def harbormaster_web_writes(rows, users, minted):
    """What Harbormaster's users post, on the copy (one at a time, in
    order): each dialog's form as the browser submits it (`JX.Workflow`:
    the dialog's fields with `__wflow__`), the plans' behaviors posted
    unchanged, then each changed to every other option and back, plans
    disabled and enabled again, "Run Plan Manually" with the newest
    revision and with nothing, the edit forms of plans and steps posted
    unchanged, a plan and an HTTP step created from their forms and the
    step deleted, then each build's and buildable's commands (pause,
    resume, abort, restart). Appends `(viewer, kind, url, status,
    reason)` to `rows`."""
    hm = "phabricator_harbormaster"
    tokens = {user: csrf_token(minted[user]) for user in users}
    plans = [p for (p,) in query(f"SELECT id FROM {hm}.harbormaster_buildplan ORDER BY id")]
    steps = [s for (s,) in query(f"SELECT id FROM {hm}.harbormaster_buildstep ORDER BY id")]
    revision = (query("SELECT id FROM phabricator_differential.differential_revision "
                      "ORDER BY id DESC LIMIT 1") or [("1",)])[0][0]
    behaviors = {"hold-drafts": ("always", "building", "never"),
                 "restartable": ("always", "failed", "never"),
                 "runnable": ("edit", "view"),
                 "buildable": ("always", "building", "never"),
                 "arc-land": ("always", "building", "complete", "never")}

    def post(user, kind, path, fields, workflow=True):
        body = list(fields)
        if workflow:
            body += [("__wflow__", "true"), ("__ajax__", "true"), ("__metablock__", "1")]
        body.append(("__csrf__", tokens[user]))
        status, reason = ask_rust(
            [(path, minted[user], urllib.parse.urlencode(body), tokens[user] or None)], 1)[0]
        shown = "&".join(f"{k}={v}" for k, v in fields if not k.startswith("__"))
        rows.append((user, f"web write {kind}", f"POST {path} {shown}".rstrip(),
                     status, reason))

    def dialog(user, path):
        fields = form_fields(path, minted[user])
        return [(k, v) for k, v in fields if k not in ("__wflow__", "__ajax__")]

    for user in users:
        for p in plans:
            for key, options in behaviors.items():
                path = f"/harbormaster/plan/behavior/{p}/{key}/"
                fields = dialog(user, path) or [("__form__", "1")]
                current = dict(fields).get("option")
                post(user, "plan behavior unchanged", path, fields)
                for option in options:
                    if current and option != current:
                        changed = [(k, option if k == "option" else v) for k, v in fields]
                        post(user, "plan behavior changed", path, changed)
                        post(user, "plan behavior back", path, fields)
            path = f"/harbormaster/plan/disable/{p}/"
            for _ in range(2):
                post(user, "plan disable", path, dialog(user, path) or [("__form__", "1")])
            path = f"/harbormaster/plan/run/{p}/"
            fields = [(k, v) for k, v in dialog(user, path) if k != "buildablePHID"]
            post(user, "plan run empty", path, fields + [("buildablePHID", "")])
            post(user, "plan run revision", path, fields + [("buildablePHID", f"D{revision}")])
            path = f"/harbormaster/plan/edit/{p}/"
            fields = dialog(user, path)
            post(user, "plan edit unchanged", path, fields, workflow=False)
            name = dict(fields).get("name", "")
            post(user, "plan edit renamed", path,
                 [(k, f"{v} (census)" if k == "name" else v) for k, v in fields], workflow=False)
            post(user, "plan edit renamed back", path,
                 [(k, name if k == "name" else v) for k, v in fields], workflow=False)
            post(user, "plan edit empty name", path,
                 [(k, "" if k == "name" else v) for k, v in fields], workflow=False)
        for s in steps:
            path = f"/harbormaster/step/edit/{s}/"
            fields = dialog(user, path)
            post(user, "step edit unchanged", path, fields, workflow=False)
            post(user, "step edit empty URI", path,
                 [(k, "" if k == "std:harbormaster:core:uri" else v) for k, v in fields],
                 workflow=False)
        path = "/harbormaster/plan/edit/form/default/"
        fields = dialog(user, path)
        post(user, "plan create", path,
             [(k, f"Census plan of {user}" if k == "name" else v) for k, v in fields],
             workflow=False)
        post(user, "plan create empty name", path,
             [(k, "" if k == "name" else v) for k, v in fields], workflow=False)
        phid = query(f"SELECT phid FROM phabricator_user.user WHERE userName = '{user}'")
        if phid:
            post(user, "plan create with a subscriber", path,
                 [(k, f"Census plan of {user}, subscribed" if k == "name" else
                   phid[0][0] if k == "subscriberPHIDs" else v) for k, v in fields],
                 workflow=False)
        if plans:
            path = (f"/harbormaster/step/new/{plans[0]}/"
                    "HarbormasterHTTPRequestBuildStepImplementation/")
            values = {"name": f"Census step of {user}",
                      "std:harbormaster:core:uri": "https://example.com/census",
                      "std:harbormaster:core:method": "POST",
                      "std:harbormaster:core:builtin.wait-for-message": "wait"}
            fields = [(k, values.get(k, v)) for k, v in dialog(user, path)]
            before = query(f"SELECT IFNULL(MAX(id), 0) FROM {hm}.harbormaster_buildstep")[0][0]
            post(user, "step create", path, fields, workflow=False)
            first = query(f"SELECT s.phid FROM {hm}.harbormaster_buildstep s "
                          f"JOIN {hm}.harbormaster_buildplan p ON p.phid = s.buildPlanPHID "
                          f"WHERE p.id = {int(plans[0])} ORDER BY s.id LIMIT 1")
            if first:
                post(user, "step create with a dependency", path,
                     fields + [("dependsOn[]", first[0][0])], workflow=False)
            for (s,) in query(f"SELECT id FROM {hm}.harbormaster_buildstep "
                              f"WHERE id > {int(before)} ORDER BY id"):
                path = f"/harbormaster/step/delete/{s}/"
                post(user, "step delete", path, dialog(user, path) or
                     [("__form__", "1"), ("__dialog__", "1")])
    for user in users:
        for (b,) in query(f"SELECT id FROM {hm}.harbormaster_build ORDER BY id"):
            for action in ("pause", "resume", "abort", "restart"):
                path = f"/harbormaster/build/{action}/{b}/"
                post(user, f"build {action}", path,
                     dialog(user, path) or [("__form__", "1"), ("__dialog__", "1")])
        for (b,) in query(f"SELECT id FROM {hm}.harbormaster_buildable ORDER BY id"):
            for action in ("pause", "resume", "abort", "restart"):
                path = f"/harbormaster/buildable/{b}/{action}/"
                post(user, f"buildable {action}", path,
                     dialog(user, path) or [("__form__", "1"), ("__dialog__", "1")])


def ask_harbormaster(viewers, minted, jobs, bot, writes=True):
    """`--harbormaster`: asks every viewer Harbormaster's pages
    (`harbormaster()`) and the revision pages which show build results,
    the bots' `harbormaster.*` reads (`harbormaster_conduit_calls()`, as
    JSON and as form fields), then the bots' writes
    (`harbormaster_writes()`, a copy only) and everything again on the
    objects they created. Returns `(viewer, kind, url, status, reason)`
    rows."""
    patterns = nginx_locations()
    users = [viewer for viewer in viewers if viewer not in ("anonymous", "nobody")]
    keys = api_tokens(users)

    def listed():
        kinds = collections.OrderedDict()
        harbormaster(kinds)
        hm = "phabricator_harbormaster"
        kinds["harbormaster buildable page"] = [f"/B{b}" for (b,) in query(
            f"SELECT id FROM {hm}.harbormaster_buildable ORDER BY id")]
        kinds["revision with builds"] = sorted({page for rev, diff in query(
            "SELECT r.id, d.id FROM phabricator_differential.differential_revision r "
            "JOIN phabricator_differential.differential_diff d ON d.revisionID = r.id "
            f"JOIN {hm}.harbormaster_buildable b ON b.buildablePHID = d.phid")
            for page in (f"/D{rev}", f"/D{rev}?id={diff}",
                         f"/differential/diff/{diff}/")}, key=natural)
        return [(kind, url) for kind, urls in kinds.items() for url in urls]

    tokens = {viewer: csrf_token(minted[viewer]) if viewer in users else ""
              for viewer in viewers}

    def ask(phase, pages, calls):
        asked, shown = [], []
        for viewer in viewers:
            for kind, url in pages:
                asked.append((url, minted[viewer]))
                shown.append((viewer, f"{phase}{kind}", url))
            # The dialogs, as JX.Workflow opens them (nothing written).
            for kind, url in harbormaster_dialogs():
                body = {"__wflow__": "true", "__ajax__": "true", "__metablock__": "1",
                        "__csrf__": tokens[viewer]}
                asked.append((url, minted[viewer], urllib.parse.urlencode(body),
                              tokens[viewer] or None))
                shown.append((viewer, f"{phase}{kind}", f"POST {url}"))
        for viewer in users:
            for kind, method, params in calls:
                for encoding in ("json", "form"):
                    asked.append((f"/api/{method}", None,
                                  conduit_body(encoding, params, keys.get(viewer)), None))
                    shown.append((viewer, f"{phase}conduit {kind} {encoding}",
                                  f"{method} {encoding} "
                                  + json.dumps(params, separators=(",", ":"))))
        print(f"{len(asked)} requests", file=sys.stderr)
        answers = ask_rust(asked, jobs)
        found = []
        for (viewer, kind, url), (status, reason) in zip(shown, answers):
            path = "/api/" + url.split(" ")[0] if " conduit " in f" {kind}" else url
            path = path.removeprefix("POST ")
            if not routed(path.split("?")[0], patterns):
                reason = "(not routed) " + (reason or "Rust's")
            found.append((viewer, kind, url, status, reason))
        return found

    rows = ask("", listed(), harbormaster_conduit_calls())
    if writes and users:
        if DB == "phabricator-phabdb-1":
            raise SystemExit("--harbormaster writes only run on a parity copy")
        harbormaster_writes(rows, bot, jobs)
        harbormaster_web_writes(rows, users, minted)
        # Every page and read again: the same URLs now show the bots'
        # results, and the new objects have their own.
        rows += ask("after writes: ", listed(), harbormaster_conduit_calls())
    return rows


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
    tokens = {viewer: csrf_token(minted[viewer]) if minted[viewer] else "" for viewer in viewers}
    first, last = phases
    results = []
    # Only the revisions whose page the viewer sees: their browser asks
    # nothing of the others.
    # (A policy exception is a page too: "You Shall Not Pass".)
    revisions = sorted({str(request[0]) for request in first + last}, key=int)
    asked = [(viewer, rev) for viewer in viewers for rev in revisions]
    lines = "".join(f"{index} {f'phsid={minted[viewer]}' if minted[viewer] else 'none=1'} /D{rev}\n"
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
        f"{index} {f'phsid={phsid}' if phsid and phsid != '-' else 'none=1'} {path} "
        f"{data or '-'} {token or '-'}\n"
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
        files_edits(viewer, minted, csrf, record)


def files_edits(viewer, minted, csrf, record):
    """What the owner of a file does with its edit form (as PHP's form posts
    it, `.initial` tokens included): narrow its view policy and widen it
    again, subscribe another user and unsubscribe them, rename it. The file
    pages the census asks afterwards then have these transactions in their
    timelines."""
    rows = query(
        "SELECT f.id, f.name, f.viewPolicy FROM phabricator_file.file f "
        "JOIN phabricator_user.user u ON u.phid = f.authorPHID "
        f"WHERE u.userName = '{viewer}' AND f.name = 'notes.txt' ORDER BY f.id DESC LIMIT 1")
    others = query("SELECT phid FROM phabricator_user.user WHERE userName = 'bob'")
    if not rows or not others:
        return
    fid, name, policy = rows[0]
    bob = others[0][0]
    form = ["Content-Type: application/x-www-form-urlencoded"]

    def post(what, fields, initial):
        body = [("__csrf__", csrf), ("__form__", "1"), ("editEngine", "true")] + fields
        body += [("subscriberPHIDs.initial[]", phid) for phid in initial]
        status, reason, _ = post_rust(
            f"/file/edit/{fid}/", urllib.parse.urlencode(body).encode(), form, minted[viewer])
        record("web write", f"POST /file/edit/{fid}/ {what}", status, reason)

    base = [("name", name), ("alt", "")]
    post("view policy", base + [("policy.view", "admin")], [])
    post("view policy back", base + [("policy.view", policy)], [])
    post("subscribe bob", base + [("policy.view", policy), ("subscriberPHIDs[]", bob)], [])
    post("unsubscribe bob", base + [("policy.view", policy)], [bob])
    post("rename", [("name", f"renamed-{name}"), ("alt", "a note"), ("policy.view", policy)], [])


def parity_copy(environ, proxy, database, php=None):
    """The parity copy `PARITY_COPY` names, when `proxy` is its proxy (the
    port `parity-copy.sh` wrote in `/tmp/parity-<copy>/port`), `database`
    its database (`<copy>-db`) and `php`, when given, its PHP container
    (`<copy>-php`); else the script stops. The modes that have PHP write
    check it before any request."""
    copy = environ.get("PARITY_COPY", "")
    if not re.fullmatch(r"fab[0-9]+", copy):
        raise SystemExit("PARITY_COPY must name a parity copy: "
                         "eval \"$(rust/scripts/parity-copy.sh env <copy>)\"")
    try:
        with open(f"/tmp/parity-{copy}/port") as f:
            port = f.read().strip()
    except OSError:
        raise SystemExit(f"no port file for the parity copy {copy}")
    if not port.isdigit() or proxy != f"http://127.0.0.1:{port}":
        raise SystemExit(f"PHAB_COMPARE_PROXY {proxy!r} isn't {copy}'s proxy")
    if database != f"{copy}-db":
        raise SystemExit(f"PHAB_COMPARE_DB {database!r} isn't {copy}'s database")
    if php is not None and php != f"{copy}-php":
        raise SystemExit(f"PHAB_COMPARE_PHP {php!r} isn't {copy}'s PHP container")
    return copy


def php_thumbnails():
    """`--thumbnails`: has PHP make the thumbnails of every image the copy
    has (the transforms `files_census()` asks), as real browsing does when
    nginx hands PHP the 421s of transforms not made yet; returns how many
    it asked. A copy only, reads and requests alike: PHP stores new
    files."""
    parity_copy(os.environ, PROXY, DB, PHP)
    asked = 0
    for phid, key in query(
            "SELECT phid, secretKey FROM phabricator_file.file "
            "WHERE mimeType LIKE 'image/%' ORDER BY id"):
        for transform in ("preview", "thumbgrid", "profile"):
            subprocess.run(["curl", "-q", "--noproxy", "", "-s", "-o", "/dev/null", "-x", PROXY,
                            "-H", "X-Phab-Skip-Rust: 1",
                            f"{STACK}/file/xform/{transform}/{phid}/{key}/"], check=False)
            asked += 1
    return asked


def files_census(viewers, minted, jobs, thumbnails=False):
    """`--files`: what real use writes, then every request of every file's
    pages (its edit and delete forms too), the list (its queries, the
    parameters of links, the search form's posts) and the detach dialogs
    of attachments, as each viewer, and the Conduit reads of each file as
    alice and admin. Returns `(viewer, kind, url, status, reason)` rows."""
    results = []
    users = [viewer for viewer in viewers if viewer not in ("anonymous", "nobody")]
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
    if thumbnails:
        print(f"PHP made {php_thumbnails()} thumbnails", file=sys.stderr)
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
    # The list, its builtin queries, the advanced search, the parameters
    # of links and its pager.
    urls += [("file list", url) for url in (
        "/file/", "/file/query/all/", "/file/query/authored/", "/file/query/advanced/",
        "/file/?order=oldest", "/file/?explicit=true", "/file/?authors=alice",
        "/file/?name=notes", "/file/?createdStart=7%20days%20ago")]
    # The edit and delete forms, and the detach dialogs of attached files
    # (as pages: those of others' files are PHP's policy exceptions).
    for fid, phid in files:
        urls += [("file edit", f"/file/edit/{fid}/"), ("file delete", f"/file/delete/{fid}/")]
    urls += [("detach", f"/file/ui/detach/{obj}/{phid}/") for obj, phid in query(
        "SELECT objectPHID, filePHID FROM phabricator_file.file_attachment "
        "WHERE attachmentMode = 'attach' ORDER BY id")]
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
    # The search form's posts (each saves a query), as the form sends its
    # fields.
    searches = [{"authorPHIDs": "", "explicit": "", "name": "", "subscriberPHIDs": "",
                 "order": "newest", "createdStart": "", "createdEnd": ""},
                {"authorPHIDs": "viewer()", "explicit": "true", "name": "", "subscriberPHIDs": "",
                 "order": "oldest", "createdStart": "", "createdEnd": ""},
                {"authorPHIDs": "", "explicit": "", "name": "log", "subscriberPHIDs": "",
                 "order": "newest", "createdStart": "30 days ago", "createdEnd": ""}]
    requests = []
    for viewer in viewers:
        if viewer in csrfs:
            for fields in searches:
                requests.append((viewer, "search post", "/file/", urllib.parse.urlencode(
                    dict(fields, __csrf__=csrfs[viewer], __form__="1")), None))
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


# --system: the administration and infrastructure applications. ---------

# Run in the copy's PHP container: the applications (installed or not),
# those with help articles, the typeahead datasources with functions (whose
# help `/typeahead/help/` shows), the Conduit methods and the
# alternate file domain, as JSON.
SYSTEM_LISTS = r'''<?php
require_once "/app/phabricator/scripts/init/init-script.php";
$viewer = PhabricatorUser::getOmnipotentUser();
$out = array("apps" => array(), "installed" => array(), "help" => array(),
  "datasources" => array(), "methods" => array());
foreach (PhabricatorApplication::getAllApplications() as $app) {
  $class = get_class($app);
  $out["apps"][] = $class;
  if ($app->isInstalled()) {
    $out["installed"][] = $class;
  }
  if ($app->getHelpDocumentationArticles($viewer)) {
    $out["help"][] = $class;
  }
}
$sources = id(new PhutilClassMapQuery())
  ->setAncestorClass("PhabricatorTypeaheadDatasource")
  ->execute();
foreach ($sources as $source) {
  $source->setViewer($viewer);
  try {
    $functions = $source->getAllDatasourceFunctions();
  } catch (Exception $ex) {
    // Proxies of a configured datasource.
    $functions = array();
  }
  if ($functions) {
    $out["datasources"][] = get_class($source);
  }
}
$methods = id(new PhabricatorConduitMethodQuery())->setViewer($viewer)->execute();
foreach ($methods as $method) {
  $out["methods"][] = $method->getAPIMethodName();
}
sort($out["methods"]);
$out["cdn"] = PhabricatorEnv::getEnvConfig("security.alternate-file-domain");
echo json_encode($out);
'''

# The shortcuts a revision page's "?" sends (`JX.KeyboardShortcut`):
# the page's and the global ones, with their groups.
SYSTEM_SHORTCUTS = json.dumps([
    {"keys": ["?"], "description": "Show keyboard shortcut help for the current page.",
     "group": "global"},
    {"keys": ["s"], "description": "Give keyboard focus to the search box.", "group": "global"},
    {"keys": ["f"], "description": "Toggle file tree.", "group": "diff-nav"},
    {"keys": ["j"], "description": "Jump to next change.", "group": "diff-nav"},
    {"keys": ["k"], "description": "Jump to previous change.", "group": "diff-nav"},
    {"keys": ["J"], "description": "Jump to next file.", "group": "diff-nav"},
    {"keys": ["K"], "description": "Jump to previous file.", "group": "diff-nav"},
    {"keys": ["n"], "description": "Jump to next inline comment.", "group": "inline"},
    {"keys": ["r"], "description": "Reply to selected inline comment or change.",
     "group": "inline"},
    {"keys": ["h"], "description": "Collapse or expand inline comment.", "group": "inline"},
    {"keys": ["esc"], "description": "Close any dialog, including this one.", "group": "global"},
], separators=(",", ":"))


# What `JX.Workflow` adds to the fields of its posts (`JX.Request`'s).
WORKFLOW = {"__wflow__": "true", "__ajax__": "true", "__metablock__": "1"}


def system_lists():
    """`SYSTEM_LISTS` of the copy."""
    done = subprocess.run(
        ["docker", "exec", "-i", PHP, "sh", "-c",
         "cat > /tmp/sweep-system.php && php /tmp/sweep-system.php"],
        input=SYSTEM_LISTS, capture_output=True, text=True, check=True)
    return json.loads(done.stdout[done.stdout.index("{"):])


def system_searches():
    """What users type in the header's search box: monograms and names of
    the copy's objects (jumps), and words and phrases of their titles
    (fulltext searches), with PHP's query syntax."""
    titles = [title for (title,) in query(
        "SELECT title FROM phabricator_differential.differential_revision ORDER BY id")]
    words = collections.Counter(
        word.lower() for title in titles for word in re.findall(r"[A-Za-z]{4,}", title))
    common = [word for word, _ in words.most_common(12)]
    users = [name for (name,) in query(
        "SELECT userName FROM phabricator_user.user WHERE isDisabled = 0 ORDER BY id LIMIT 4")]
    projects = [slug for (slug,) in query(
        "SELECT slug FROM phabricator_project.project_slug ORDER BY id LIMIT 3")]
    repositories = query(
        "SELECT id, callsign, repositorySlug FROM phabricator_repository.repository ORDER BY id")
    commits = [ident for (ident,) in query(
        "SELECT commitIdentifier FROM phabricator_repository.repository_commit "
        "ORDER BY id LIMIT 2")]
    revisions = [rid for (rid,) in query(
        "SELECT id FROM phabricator_differential.differential_revision ORDER BY id LIMIT 3")]
    files = [fid for (fid,) in query("SELECT id FROM phabricator_file.file ORDER BY id LIMIT 2")]
    rules = [rid for (rid,) in query("SELECT id FROM phabricator_herald.herald_rule "
                                     "ORDER BY id LIMIT 2")]
    searches = [("jump", q) for q in ["D", "F", "R", "A", "d"]]
    searches += [("jump", f"D{rid}") for rid in revisions] + [("jump", "D999999")]
    searches += [("jump", f"@{name}") for name in users]
    searches += [("jump", f"u {name}") for name in users[:2]]
    searches += [("jump", f"#{slug}") for slug in projects]
    searches += [("jump", f"p {slug}") for slug in projects[:2]]
    for rid, callsign, slug in repositories:
        searches += [("jump", f"R{rid}")]
        if callsign and callsign != "NULL":
            searches += [("jump", f"r{callsign}"), ("jump", f"r {callsign}")]
        if slug and slug != "NULL":
            searches += [("jump", f"r {slug}")]
    searches += [("jump", ident[:12]) for ident in commits]
    searches += [("jump", f"F{fid}") for fid in files] + [("jump", f"H{rid}") for rid in rules]
    searches += [("jump", q) for q in ["B1", "S1", "W1", "T1", "P1", "PHID-USER-none"]]
    searches += [("fulltext", word) for word in common]
    searches += [("fulltext", " ".join(common[i:i + 2])) for i in range(0, 6, 2)]
    searches += [("fulltext", f'"{common[0]} {common[1]}"'), ("fulltext", f"-{common[0]}"),
                 ("fulltext", f"title:{common[0]}"), ("fulltext", f"{common[0][:3]}*"),
                 ("fulltext", f"~{common[1]}"), ("fulltext", "bug 1234567"),
                 ("fulltext", "Bug"), ("fulltext", "crash"), ("fulltext", "Ölmühle"),
                 ("fulltext", "a"), ("fulltext", "core:"), ("fulltext", users[0])]
    return searches


def system_requests(lists):
    """The census's requests of `--system`: `(gets, posts, conduit)`;
    `gets` are `(kind, url)`, `posts` `(kind, path, fields)` posted with the
    viewer's CSRF token (as `JX.Workflow` posts them when `__wflow__` is
    among the fields), `conduit` `(kind, method, params)`."""
    gets = [("applications", url) for url in (
        "/applications/", "/applications/query/launcher/", "/applications/query/all/")]
    gets += [("application", f"/applications/view/{cls}/") for cls in lists["apps"]]
    gets += [("application policies", f"/applications/edit/{cls}/")
             for cls in lists["installed"]]
    gets += [("application policy", f"/policy/explain/PHID-APPS-{cls}/view/")
             for cls in lists["installed"]]
    gets += [("help", f"/help/documentation/{cls}/") for cls in lists["help"]]
    gets += [("keyboard shortcuts", "/help/keyboardshortcut/"),
             ("keyboard shortcuts", "/help/keyboardshortcut/?keys="
              + urllib.parse.quote(SYSTEM_SHORTCUTS))]
    gets += [("typeahead help", f"/typeahead/help/{cls}/") for cls in lists["datasources"]]
    gets += [("conduit", url) for url in (
        "/conduit/", "/conduit/query/modern/", "/conduit/query/all/", "/conduit/log/",
        "/conduit/log/query/all/", "/conduit/log/query/viewer/",
        "/conduit/log/query/deprecated/", "/conduit/log/view/all/")]
    gets += [("conduit method", f"/conduit/method/{m}/") for m in lists["methods"]]
    calls = [cid for (cid,) in query(
        "SELECT id FROM phabricator_conduit.conduit_methodcalllog ORDER BY id DESC")]
    gets += [("conduit log pager", f"/conduit/log/?after={calls[at]}")
             for at in range(99, min(len(calls), 2000), 100)]
    gets += [("conduit log pager", f"/conduit/log/query/all/?after={calls[at]}")
             for at in range(99, min(len(calls), 600), 100)]
    gets += [("daemons", url) for url in (
        "/daemon/", "/daemon/log/", "/daemon/bulk/", "/daemon/bulk/query/all/",
        "/daemon/bulk/query/authored/")]
    gets += [("daemon log", f"/daemon/log/{lid}/") for (lid,) in query(
        "SELECT id FROM phabricator_daemon.daemon_log ORDER BY id")]
    gets += [("daemon task", f"/daemon/task/{tid}/") for (tid,) in query(
        "SELECT id FROM phabricator_worker.worker_archivetask UNION "
        "SELECT id FROM phabricator_worker.worker_activetask ORDER BY id")]
    mails = [mid for (mid,) in query("SELECT id FROM phabricator_metamta.metamta_mail "
                                     "ORDER BY id DESC")]
    gets += [("mail", url) for url in (
        "/mail/", "/mail/query/inbox/", "/mail/query/outbox/")]
    gets += [("mail pager", f"/mail/query/outbox/?after={mails[at]}")
             for at in range(99, len(mails), 100)]
    gets += [("mail detail", f"/mail/detail/{mid}/") for mid in mails]
    gets += [("spaces", url) for url in ("/spaces/", "/spaces/query/all/",
                                         "/spaces/query/active/", "/S1")]
    gets += [("readonly", f"/readonly/{reason}/") for reason in (
        "config", "unreachable", "severed", "replication-lag", "unknown")]
    names = ["D1", "@alice", "#bmo-core-security", "F1", "H1", "B1", "S1", "W1", "T1",
             "P1", "R1", "rVCT"]
    names += [f"r{callsign}" for (callsign,) in query(
        "SELECT callsign FROM phabricator_repository.repository WHERE callsign IS NOT NULL")]
    gets += [("object", f"/object/{urllib.parse.quote(name)}/") for name in names]
    gets += [("site", url) for url in ("/robots.txt", "/favicon.ico")]
    gets += [("search", url) for url in (
        "/search/", "/search/query/all/", "/search/query/open/", "/search/query/advanced/")]
    gets += [(f"search box ({kind})", "/search/?query=" + urllib.parse.quote(text))
             for kind, text in system_searches()]
    posts = [(f"search box post ({kind})", "/search/",
              {"query": text, "search:primary": "true", "search:scope": "all"})
             for kind, text in system_searches()]
    posts += [("keyboard shortcuts dialog", "/help/keyboardshortcut/",
               {**WORKFLOW, "keys": SYSTEM_SHORTCUTS})]
    posts += [("services", "/services/encoding/", {**WORKFLOW}),
              ("services", "/services/encoding/", {**WORKFLOW, "encoding": "utf8"}),
              ("services", "/services/highlight/", {**WORKFLOW}),
              ("services", "/services/highlight/", {**WORKFLOW, "highlight": "rust"}),
              ("services", "/services/viewas/", {**WORKFLOW}),
              ("services", "/services/viewas/", {**WORKFLOW, "engine": "source"})]
    conduit = [("conduit", "conduit.query", {}), ("conduit", "conduit.ping", {}),
               ("conduit", "conduit.getcapabilities", {})]
    return gets, posts, conduit


def rust_head(path, phsid=None, data=None, token=None, host=HOST):
    """Rust's status, fallback reason and `Location` for one request, as
    nginx sends it (with `host` as its `Host`)."""
    command = ["docker", "exec", NGINX, "curl", "-s", "-o", "/dev/null", "-D", "-",
               "--max-time", "120", "-H", f"Host: {host}"]
    if phsid:
        command += ["-b", f"phsid={phsid}"]
    if token:
        command += ["-H", f"X-Phabricator-Csrf: {token}"]
    if data is not None:
        command += ["--data-raw", data]
    command.append(RUST_URL + path)
    head = subprocess.run(command, capture_output=True, text=True, errors="replace",
                          check=False).stdout
    lines = head.splitlines()
    status = lines[0].split(" ")[1] if lines and " " in lines[0] else "000"
    found = {line.split(":", 1)[0].lower(): line.split(":", 1)[1].strip()
             for line in lines[1:] if ":" in line}
    reason = found.get("x-phab-fallback")
    if status == "421" and reason is None:
        reason = "(421 without a reason)"
    if status == "000":
        reason = "(no answer)"
    return status, reason, found.get("location")


def ask_system(viewers, minted, jobs):
    """`--system`: asks every viewer the census's requests
    (`system_requests()`), the results of the fulltext searches the search
    box's posts save, robots.txt and the favicon on the alternate file
    domain, and notes what nginx doesn't route to the service. Returns
    `(viewer, kind, url, status, reason)` rows."""
    lists = system_lists()
    print(f"{len(lists['apps'])} applications ({len(lists['installed'])} installed), "
          f"{len(lists['datasources'])} datasources with functions, "
          f"{len(lists['methods'])} Conduit methods", file=sys.stderr)
    gets, posts, conduit = system_requests(lists)
    patterns = nginx_locations()
    users = [viewer for viewer in viewers if viewer not in ("anonymous", "nobody")]
    tokens = {viewer: csrf_token(minted[viewer]) for viewer in users}
    keys = api_tokens(users)
    print(f"{len(gets)} pages, {len(posts)} posts, {len(conduit)} Conduit calls "
          f"for {len(viewers)} viewers", file=sys.stderr)
    rows = []
    asked = [(viewer, kind, url) for viewer in viewers for kind, url in gets]
    answers = ask_rust([(url, minted[viewer], None) for viewer, kind, url in asked], jobs)
    rows += [(viewer, kind, url, status, reason)
             for (viewer, kind, url), (status, reason) in zip(asked, answers)]
    # The posts, one at a time: the search box's save a query, whose
    # results are then asked.
    results = []
    for viewer in viewers:
        for kind, path, fields in posts:
            body = urllib.parse.urlencode({**fields, "__csrf__": tokens.get(viewer, "")})
            status, reason, location = rust_head(path, minted[viewer], body,
                                                 tokens.get(viewer))
            shown = "&".join(f"{k}={v}" for k, v in fields.items()
                             if k not in ("keys", "__ajax__", "__metablock__"))
            rows.append((viewer, kind, f"POST {path} {shown}", status, reason))
            if location and "/search/query/" in location:
                results.append((viewer, kind.replace("post", "results"),
                                urllib.parse.urlparse(location).path))
    answers = ask_rust([(url, minted[viewer], None) for viewer, kind, url in results], jobs)
    rows += [(viewer, kind, url, status, reason)
             for (viewer, kind, url), (status, reason) in zip(results, answers)]
    for viewer in users:
        for kind, method, params in conduit:
            body = urllib.parse.urlencode({
                "params": json.dumps({**params, "__conduit__": {"token": keys.get(viewer)}}),
                "output": "json", "__conduit__": "1"})
            status, reason, _ = rust_head(f"/api/{method}", None, body)
            rows.append((viewer, kind, f"{method} {json.dumps(params)}", status, reason))
    cdn = urllib.parse.urlparse(lists.get("cdn") or "").netloc
    if cdn:
        for viewer in viewers:
            for path in ("/robots.txt", "/favicon.ico"):
                status, reason, _ = rust_head(path, None, None, None, cdn)
                rows.append((viewer, "site (file domain)", f"//{cdn}{path}", status, reason))
    routed_rows = []
    conduit_kinds = {kind for kind, _, _ in conduit}
    for viewer, kind, url, status, reason in rows:
        if kind in conduit_kinds and not url.startswith(("/", "POST ")):
            path = "/api/" + url.split(" ")[0]
        elif url.startswith("POST "):
            path = url.split(" ")[1]
        elif url.startswith("//"):
            path = "/" + url[2:].split("/", 1)[1]
        else:
            path = url
        if not routed(path.split("?")[0], patterns):
            reason = "(not routed) " + (reason or "Rust's")
        routed_rows.append((viewer, kind, url, status, reason))
    return routed_rows


# Run in the copy's nginx container for each page (`id cookie path`):
# prints the id and each action link of the page to the policy,
# subscription, flag and saved query applications (their JSON escapes
# undone): policy dialogs and custom policy forms, subscribe, unsubscribe
# and mute actions, flags, subscriber lists, saved query management.
ACTION_REFERENCES = (
    r"""curl -s --max-time 120 -H "Host: %s" -b "$2" "%s$3" | sed 's/&quot;/"/g; s/&amp;/\&/g; s/\\//g' """
    r"""| grep -oE '/policy/explain/PHID-[A-Za-z0-9_-]+/[a-z.]+/|/policy/edit/[A-Za-z0-9_/-]+"""
    r"""|/subscriptions/(add|delete|mute|list)/PHID-[A-Za-z0-9-]+/"""
    r"""|/flag/(edit/PHID-[A-Za-z0-9-]+|delete/[0-9]+)/"""
    r"""|/search/(edit/(key|id)/[^/"]+|delete/(id/[0-9]+|key/[^/"]+/[^/"]+)|order/[^/"]+"""
    r"""|default/[^/"]+/[^/"]+)/' | sort -u | sed "s/^/$1 /" > "$0/$1" """
)

# Subscribable (`PhabricatorSubscribableInterface`) and flaggable
# (`PhabricatorFlaggableInterface`) objects of Mozilla's install, by table.
SUBSCRIBABLE = [
    ("phabricator_differential.differential_revision", 5),
    ("phabricator_repository.repository_commit", 40),
    ("phabricator_file.file", 40),
    ("phabricator_herald.herald_rule", 0),
    ("phabricator_harbormaster.harbormaster_buildplan", 0),
]
FLAGGABLE = SUBSCRIBABLE + [
    ("phabricator_user.user", 0),
    ("phabricator_project.project", 0),
    ("phabricator_repository.repository", 0),
    ("phabricator_dashboard.dashboard", 0),
    ("phabricator_dashboard.dashboard_panel", 0),
]


def action_pages():
    """The pages whose action links `--search-actions` follows: the
    census's object pages, Harbormaster's plans, dashboards and panels,
    and the edit forms of objects with policies (their custom policy
    links)."""
    kinds = pages()
    urls = [url for kind in REFERENCING_KINDS + ("buildable", "harbormaster plan")
            for url in kinds.get(kind, [])]
    boards = dashboard_pages()
    urls += [url for kind in ("dashboard", "panel", "portal") for url in boards.get(kind, [])]
    urls += [f"/differential/revision/edit/{i}/" for (i,) in query(
        "SELECT id FROM phabricator_differential.differential_revision ORDER BY id")]
    urls += [f"/project/edit/{i}/" for (i,) in query(
        "SELECT id FROM phabricator_project.project ORDER BY id")]
    urls += [f"/herald/edit/{i}/" for (i,) in query(
        "SELECT id FROM phabricator_herald.herald_rule ORDER BY id")]
    urls += [f"/file/edit/{i}/" for (i,) in query(
        "SELECT id FROM phabricator_file.file ORDER BY id DESC LIMIT 40")]
    urls += ["/search/", "/differential/query/edit/", "/people/query/edit/",
             "/project/query/edit/", "/herald/query/edit/", "/file/query/edit/",
             "/diffusion/commit/query/edit/", "/feed/query/edit/",
             "/project/edit/", "/herald/create/", "/dashboard/edit/", "/dashboard/panel/edit/"]
    return list(dict.fromkeys(urls))


def action_references(urls, phsid, jobs):
    """The action links of each page of `urls` (`ACTION_REFERENCES`), as
    `{link: pages}`."""
    lines = "".join(f"{index} phsid={phsid} {url}\n" for index, url in enumerate(urls))
    folder = "/tmp/sweep-actions"
    subprocess.run(["docker", "exec", NGINX, "sh", "-c", f"rm -rf {folder}; mkdir {folder}"],
                   check=True)
    subprocess.run(
        ["docker", "exec", "-i", NGINX, "xargs", "-P", str(jobs), "-n", "3", "sh", "-c",
         ACTION_REFERENCES % (HOST, RUST_URL), folder],
        input=lines, capture_output=True, text=True, errors="replace", check=True)
    done = subprocess.run(
        ["docker", "exec", NGINX, "sh", "-c", f"cat {folder}/*; rm -rf {folder}"],
        capture_output=True, text=True, errors="replace", check=True)
    found = collections.defaultdict(set)
    for line in done.stdout.splitlines():
        index, _, reference = line.partition(" ")
        if index.isdigit() and reference:
            found[reference].add(urls[int(index)])
    return found


def action_kind(path):
    """A short kind for an action link: its route and object type."""
    parts = path.strip("/").split("/")
    phid = next((p for p in parts if p.startswith("PHID-")), "")
    kind = " ".join(parts[:2]) if parts[0] in ("subscriptions", "flag", "policy", "search") \
        else parts[0]
    if parts[:2] == ["policy", "edit"] and len(parts) > 2:
        kind += " " + parts[2]
    return (kind + (" " + phid[5:9] if phid else "")).strip()


def action_requests(path):
    """What a browser sends for an action link, as `(suffix, fields)`:
    the dialog of a workflow link, then the dialog's own post (the
    subscribe actions are forms posted as workflow requests)."""
    if re.match(r"/subscriptions/(add|delete)/", path):
        return [("post", {"__wflow__": "true", "__form__": "1"})]
    dialog_post = {"__wflow__": "true", "__form__": "1", "__dialog__": "1"}
    if path.startswith("/subscriptions/mute/"):
        return [("dialog", {"__wflow__": "true"}), ("post", dialog_post)]
    if path.startswith("/flag/edit/"):
        return [("dialog", {"__wflow__": "true"}),
                ("post", {**dialog_post, "color": "3", "note": "census"})]
    if path.startswith("/flag/delete/"):
        return [("post", {"__wflow__": "true"})]
    if path.startswith(("/policy/", "/subscriptions/list/")):
        # Workflow links only.
        return [("dialog", {"__wflow__": "true"})]
    return [("dialog", {"__wflow__": "true"}), ("page", None)]


# The search engines of the applications installed on the dump, with their
# base URI and builtin query keys as PHP lists them for the omnipotent
# viewer (`getQueryBaseURI()`, `getBuiltinQueryNames()`; viewers' own
# builtins, like "authored", are the lists' of the default census).
SEARCH_ENGINES = [
    ("DifferentialRevisionSearchEngine", "/differential/", ["all"]),
    ("DifferentialDiffSearchEngine", "/differential/diff/", ["all"]),
    ("DiffusionRepositoryIdentitySearchEngine", "/diffusion/identity/", ["all"]),
    ("DiffusionSyncLogSearchEngine", "/diffusion/synclog/", ["all"]),
    ("HarbormasterArtifactSearchEngine", "/harbormaster/artifact/", ["all"]),
    ("HarbormasterBuildLogSearchEngine", "/harbormaster/log/", ["all"]),
    ("HarbormasterBuildPlanSearchEngine", "/harbormaster/plan/", ["active", "all"]),
    ("HarbormasterBuildSearchEngine", "/harbormaster/build/",
     ["initiated", "all", "waiting", "active", "completed"]),
    ("HarbormasterBuildStepSearchEngine", "/harbormaster/step/", ["all"]),
    ("HarbormasterBuildTargetSearchEngine", "/harbormaster/target/", ["all"]),
    ("HarbormasterBuildableSearchEngine", "/harbormaster/", ["all"]),
    ("HeraldRuleSearchEngine", "/herald/", ["active", "all"]),
    ("HeraldTranscriptSearchEngine", "/herald/transcript/", ["all"]),
    ("HeraldWebhookSearchEngine", "/herald/webhook/", ["active", "all"]),
    ("PhabricatorAppSearchEngine", "/applications/", ["launcher", "all"]),
    ("PhabricatorCommitSearchEngine", "/diffusion/commit/", ["all"]),
    ("PhabricatorConduitLogSearchEngine", "/conduit/log/", ["all", "deprecated"]),
    ("PhabricatorConduitSearchEngine", "/conduit/", ["modern", "all"]),
    ("PhabricatorDashboardPanelSearchEngine", "/dashboard/panel/", ["active", "all"]),
    ("PhabricatorDashboardPortalSearchEngine", "/portal/", ["all"]),
    ("PhabricatorDashboardSearchEngine", "/dashboard/", ["open", "all"]),
    ("PhabricatorEditEngineConfigurationSearchEngine",
     "/transactions/editengine/differential.revision/", ["all", "create", "modify"]),
    ("PhabricatorEditEngineSearchEngine", "/transactions/editengine/", ["all"]),
    ("PhabricatorFeedSearchEngine", "/feed/", ["all"]),
    ("PhabricatorFeedTransactionSearchEngine", "/feed/transactions/", ["all"]),
    ("PhabricatorFileSearchEngine", "/file/", ["all"]),
    ("PhabricatorFlagSearchEngine", "/flag/", ["all"]),
    ("PhabricatorMetaMTAMailSearchEngine", "/mail/", ["inbox", "outbox"]),
    ("PhabricatorNotificationSearchEngine", "/notification/", ["all", "unread"]),
    ("PhabricatorPeopleLogSearchEngine", "/people/logs/", ["all"]),
    ("PhabricatorPeopleSearchEngine", "/people/", ["active", "all"]),
    ("PhabricatorProjectSearchEngine", "/project/", ["active", "all"]),
    ("PhabricatorRepositorySearchEngine", "/diffusion/", ["active", "all"]),
    ("PhabricatorSearchApplicationSearchEngine", "/search/", ["all", "open"]),
    ("PhabricatorSpacesNamespaceSearchEngine", "/spaces/", ["active", "all"]),
    ("PhabricatorUserPreferencesSearchEngine", "/settings/", ["all"]),
    ("PhabricatorWorkerBulkJobSearchEngine", "/daemon/bulk/", ["all"]),
]


def ask_search_forms(viewers, minted, jobs):
    """Asks `SEARCH_ENGINES`' pages of every viewer (the advanced search,
    the builtin queries, the Saved Queries page, the order page), then
    what those pages reference as that viewer (`referenced_requests()`:
    tokenizers' sources, hovercards, policy and subscriber links); returns
    `(viewer, kind, url, status, reason, pages)` rows, `pages` 1 for the
    engines' pages and the number of pages referencing the others."""
    listed = []
    for engine, base, builtins in SEARCH_ENGINES:
        listed.append(("search form", f"{base}query/advanced/"))
        listed += [("search builtin query", f"{base}query/{key}/") for key in builtins]
        listed.append(("saved queries page", f"{base}query/edit/"))
        listed.append(("search order page", f"/search/order/{engine}/"))
    urls = [url for _, url in listed]
    tokens = {viewer: csrf_token(minted[viewer]) if viewer not in ("anonymous", "nobody")
              else "" for viewer in viewers}
    asks, shown = [], []
    for viewer in viewers:
        found = page_references(urls, minted[viewer], jobs)
        referenced = referenced_requests(found)
        print(f"{viewer}: {len(urls)} pages, {len(found)} references", file=sys.stderr)
        for kind, url in listed:
            asks.append((url, minted[viewer]))
            shown.append((viewer, kind, url, 1))
        for kind, path, data, weight in referenced:
            if data is None:
                asks.append((path, minted[viewer]))
                shown.append((viewer, kind, path, weight))
                continue
            fields = {"__wflow__": "true"} if data == "workflow" else dict(data)
            body = {"__ajax__": "true", "__metablock__": "1", **fields,
                    "__csrf__": tokens[viewer]}
            asks.append((path, minted[viewer], urllib.parse.urlencode(body),
                         tokens[viewer] or None))
            shown.append((viewer, kind, f"POST {path}", weight))
    print(f"{len(asks)} requests in all", file=sys.stderr)
    answers = ask_rust(asks, jobs)
    patterns = nginx_locations()
    results = []
    for (viewer, kind, url, weight), (status, reason) in zip(shown, answers):
        path = url.removeprefix("POST ")
        if not routed(path.split("?")[0], patterns):
            reason = "(not routed) " + (reason or "Rust's")
        results.append((viewer, kind, url, status, reason, weight))
    return results


def ask_search_actions(viewers, minted, jobs):
    """Asks, as each viewer, the action links real pages draw
    (`action_pages()`, weighted by the pages drawing each link), then the
    same actions on every subscribable and flaggable object of the copy
    (weight 0), as a browser sends them: dialogs, their posts (writes: a
    copy only). Returns `(viewer, kind, url, status, reason, pages)`
    rows; requests nginx doesn't send to the service are marked."""
    users = [viewer for viewer in viewers if viewer not in ("anonymous", "nobody")]
    tokens = {viewer: csrf_token(minted[viewer]) if viewer in users else ""
              for viewer in viewers}
    urls = action_pages()
    listed = []
    for table, limit in FLAGGABLE:
        order = "ORDER BY id DESC LIMIT %d" % limit if limit else "ORDER BY id"
        phids = [p for (p,) in query(f"SELECT phid FROM {table} {order}")]
        for phid in phids:
            listed.append((f"/flag/edit/{phid}/", 0))
            if (table, limit) in SUBSCRIBABLE:
                listed += [(f"/subscriptions/mute/{phid}/", 0),
                           (f"/subscriptions/add/{phid}/", 0)]
            if table.endswith(("harbormaster_buildplan", "dashboard", "dashboard_panel",
                               "repository_commit", "user")):
                listed.append((f"/policy/explain/{phid}/view/", 0))
                listed.append((f"/policy/edit/object/{phid}/", 0))
    routed = nginx_routes()
    results = []
    for viewer in viewers:
        found = action_references(urls, minted[viewer], jobs)
        print(f"{viewer}: {len(urls)} pages, {len(found)} action links", file=sys.stderr)
        mine = [(path, len(pages_)) for path, pages_ in sorted(found.items())] + listed
        asks, shown = [], []
        for path, weight in mine:
            for suffix, fields in action_requests(path):
                kind = f"{action_kind(path)} {suffix}"
                if not routed(path.split("?")[0]):
                    results.append((viewer, kind, f"{path} ({suffix})", "-",
                                    "(nginx sends it to PHP)", weight))
                    continue
                if fields is None:
                    asks.append((path, minted[viewer]))
                else:
                    body = {"__ajax__": "true", "__metablock__": "1", **fields,
                            "__csrf__": tokens[viewer]}
                    asks.append((path, minted[viewer], urllib.parse.urlencode(body),
                                 tokens[viewer] or None))
                shown.append((viewer, kind, f"{path} ({suffix})", weight))
        # The posts write: one at a time, in order (a dialog before its post).
        answers = ask_rust(asks, 1)
        results += [(viewer, kind, url, status, reason, weight)
                    for (viewer, kind, url, weight), (status, reason) in zip(shown, answers)]
    return results


# The source files `rule_census()` reads Rust's lists from.
RUST_SOURCES = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "crates")


def rust_list(path, start, end="];"):
    """The string literals between `start` and `end` in a Rust source."""
    text = open(os.path.join(RUST_SOURCES, path), encoding="utf-8").read()
    begin = text.index(start)
    return re.findall(r'"([^"]+)"', text[begin:text.index(end, begin + len(start))])


def herald_support():
    """What Rust evaluates, read from its sources: the conditions of the
    engine, and for each content type the fields and actions of its
    adapter (`None`: any enabled rule of the type sends the write to
    PHP)."""
    conditions = set(rust_list("apps/herald/src/engine.rs", "const CONDITIONS"))
    adapters = {
        "differential": (
            set(rust_list("apps/differential/src/edit/herald_fields.rs", "const FIELDS")),
            set(rust_list("apps/differential/src/edit.rs", "fn has_action", "\n    }\n")),
            {"global", "personal"}),
    }
    diff_fields = os.path.join(RUST_SOURCES, "apps/differential/src/diff_herald.rs")
    if os.path.exists(diff_fields):
        adapters["differential.diff"] = (
            set(rust_list("apps/differential/src/diff_herald.rs", "const FIELDS")),
            set(rust_list("apps/differential/src/diff_herald.rs", "const ACTIONS")),
            {"global"})
    return conditions, adapters


# Where each content type's rules run, for the census.
HERALD_WRITES = {
    "differential": "revision edits",
    "differential.diff": "diff creation (`creatediff`, `createrawdiff`, the web form)",
    "commit": "commit imports",
    "PhabricatorProjectHeraldAdapter": "project edits",
    "HeraldRuleAdapter": "rule edits",
    "PhabricatorMailOutboundMailHeraldAdapter": "outbound mail",
    "PhabricatorCalendarEventHeraldAdapter": "calendar edits",
}


def rule_census():
    """Every enabled rule of the copy, with what Rust can't evaluate of it
    (the first reason), and the conditions and actions all rules use;
    printed as Markdown."""
    conditions, adapters = herald_support()
    rules = query("SELECT id, contentType, ruleType, repetitionPolicy FROM "
                  "phabricator_herald.herald_rule WHERE isDisabled = 0 ORDER BY id")
    used = collections.Counter()
    acts = collections.Counter()
    for rule_id, field, condition in query(
            "SELECT c.ruleID, c.fieldName, c.fieldCondition FROM "
            "phabricator_herald.herald_condition c JOIN phabricator_herald.herald_rule r "
            "ON r.id = c.ruleID WHERE r.isDisabled = 0"):
        used[rule_id, field, condition] += 1
    for rule_id, action in query(
            "SELECT a.ruleID, a.action FROM phabricator_herald.herald_action a JOIN "
            "phabricator_herald.herald_rule r ON r.id = a.ruleID WHERE r.isDisabled = 0"):
        acts[rule_id, action] += 1
    verdicts = collections.Counter()
    by_type = collections.defaultdict(collections.Counter)
    pairs = collections.Counter()
    actions = collections.Counter()
    for rule_id, content_type, rule_type, repetition in rules:
        support = adapters.get(content_type)
        reason = None
        if support is None:
            reason = f"no Rust adapter: {HERALD_WRITES.get(content_type, content_type)} go to PHP"
        else:
            fields, actions_ok, types = support
            if rule_type not in types:
                reason = f"{rule_type} rules"
            elif repetition not in ("every", "first", "change"):
                reason = "repetition policies"
        for (rid, field, condition), count in used.items():
            if rid != rule_id:
                continue
            ok = support is not None and field in support[0] and condition in conditions
            pairs[content_type, field, condition, ok] += count
            if reason is None and support is not None:
                if field not in support[0]:
                    reason = f"field {field}"
                elif condition not in conditions:
                    reason = f"condition {condition}"
        for (rid, action), count in acts.items():
            if rid != rule_id:
                continue
            ok = support is not None and action in support[1]
            actions[content_type, action, ok] += count
            if reason is None and support is not None and action not in support[1]:
                reason = f"action {action}"
        verdicts[reason or "Rust evaluates it"] += 1
        by_type[content_type][rule_type] += 1
    print("| Content type | Rules (by type) |")
    print("|---|---|")
    for content_type, types in sorted(by_type.items()):
        print(f"| `{content_type}` | " + ", ".join(f"{t} {n}" for t, n in sorted(types.items()))
              + " |")
    print()
    print("| Verdict | Rules |")
    print("|---|---|")
    for reason, count in verdicts.most_common():
        print(f"| {reason} | {count} |")
    print()
    print("| Content type | Field | Condition | Conditions | Rust |")
    print("|---|---|---|---|---|")
    for (content_type, field, condition, ok), count in sorted(pairs.items()):
        print(f"| `{content_type}` | `{field}` | `{condition}` | {count} | "
              f"{'yes' if ok else 'no'} |")
    print()
    print("| Content type | Action | Actions | Rust |")
    print("|---|---|---|---|")
    for (content_type, action, ok), count in sorted(actions.items()):
        print(f"| `{content_type}` | `{action}` | {count} | {'yes' if ok else 'no'} |")
    print()


def herald_pages():
    """`(kind, url)` of Herald's pages: the lists and their builtin
    queries, every rule (its page, edit form, history and disable dialog),
    the creation steps of each adapter and rule type, every transcript in
    each view, the test console and the webhooks."""
    listed = [("herald list", url) for url in (
        "/herald/", "/herald/query/all/", "/herald/query/active/",
        "/herald/query/authored/", "/herald/transcript/", "/herald/transcript/query/all/",
        "/herald/webhook/", "/herald/webhook/query/all/", "/herald/test/",
        "/herald/create/", "/herald/new/",
        # The advanced searches and Saved Queries pages of the three
        # engines, and the webhook creation form.
        "/herald/query/advanced/", "/herald/query/edit/",
        "/herald/transcript/query/advanced/", "/herald/transcript/query/edit/",
        "/herald/webhook/query/advanced/", "/herald/webhook/query/edit/",
        "/herald/webhook/edit/")]
    for (rule_id,) in query("SELECT id FROM phabricator_herald.herald_rule ORDER BY id"):
        listed += [("herald rule", f"/H{rule_id}"),
                   ("herald rule edit", f"/herald/edit/{rule_id}/"),
                   ("herald rule disable", f"/herald/disable/{rule_id}/disable/"),
                   ("herald rule disable", f"/herald/disable/{rule_id}/enable/")]
    for content_type in HERALD_WRITES:
        listed.append(("herald create", f"/herald/create/?adapter={content_type}"))
        for rule_type in ("global", "personal", "object"):
            listed += [
                ("herald create", f"/herald/create/?adapter={content_type}&type={rule_type}"),
                ("herald rule form",
                 f"/herald/edit/?content_type={content_type}&rule_type={rule_type}")]
    for (transcript,) in query("SELECT id FROM phabricator_herald.herald_transcript "
                               "ORDER BY id"):
        listed += [("herald transcript", f"/herald/transcript/{transcript}/{view}")
                   for view in ("", "fields/", "xactions/", "profile/")]
    for (hook,) in query("SELECT id FROM phabricator_herald.herald_webhook ORDER BY id"):
        listed += [("herald webhook", f"/herald/webhook/view/{hook}/"),
                   ("herald webhook", f"/herald/webhook/edit/{hook}/"),
                   ("herald webhook dialog", f"/herald/webhook/test/{hook}/"),
                   ("herald webhook dialog", f"/herald/webhook/key/view/{hook}/"),
                   ("herald webhook dialog", f"/herald/webhook/key/cycle/{hook}/")]
    for hook, request in query("SELECT webhookPHID, id FROM "
                               "phabricator_herald.herald_webhookrequest ORDER BY id DESC "
                               "LIMIT 20"):
        hook_id = query("SELECT id FROM phabricator_herald.herald_webhook "
                        f"WHERE phid = '{hook}'")
        if hook_id:
            listed.append(("herald webhook request",
                           f"/herald/webhook/view/{hook_id[0][0]}/request/{request}/"))
    return listed


def herald_test_objects():
    """The names the test console is asked about: every revision, a commit
    of each repository, every project and rule."""
    names = [("revision", f"D{rid}") for (rid,) in query(
        "SELECT id FROM phabricator_differential.differential_revision ORDER BY id")]
    names += [("commit", f"R{repo}:{ident}") for repo, ident in query(
        "SELECT repositoryID, MAX(commitIdentifier) FROM "
        "phabricator_repository.repository_commit GROUP BY repositoryID ORDER BY 1")]
    names += [("project", f"#{slug}") for (slug,) in query(
        "SELECT MIN(slug) FROM phabricator_project.project_slug GROUP BY projectPHID")]
    names += [("rule", f"H{rid}") for (rid,) in query(
        "SELECT id FROM phabricator_herald.herald_rule ORDER BY id LIMIT 5")]
    return names


# The test console's adapters, by the kind of object (the event a user
# picks once the object is known).
TEST_ADAPTERS = {"revision": "differential", "commit": "commit",
                 "project": "PhabricatorProjectHeraldAdapter", "rule": "HeraldRuleAdapter"}


def unescaped(value):
    """A value of `mysql -B`'s output as stored (it escapes backslashes,
    tabs, newlines and NULs)."""
    return re.sub(r"\\(.)", lambda m: {"t": "\t", "n": "\n", "0": "\0"}.get(
        m.group(1), m.group(1)), value)


def herald_rule_body(rule_id):
    """The edit form's post of rule `rule_id` unchanged, as the editor's
    script fills its `rule` field (tokenizer values as maps)."""
    name, must_match_all, repetition = query(
        "SELECT name, mustMatchAll, repetitionPolicy FROM phabricator_herald.herald_rule "
        f"WHERE id = {int(rule_id)}")[0]
    conditions = []
    for field, condition, value in query(
            "SELECT fieldName, fieldCondition, value FROM phabricator_herald.herald_condition "
            f"WHERE ruleID = {int(rule_id)} ORDER BY id"):
        value = json.loads(unescaped(value))
        if isinstance(value, list):
            value = {item: item for item in value}
        conditions.append([field, condition, value])
    actions = []
    for action, target in query(
            "SELECT action, target FROM phabricator_herald.herald_action "
            f"WHERE ruleID = {int(rule_id)} ORDER BY id"):
        target = json.loads(unescaped(target))
        if isinstance(target, list):
            target = {item: item for item in target}
        actions.append([action, target])
    return {"name": name, "must_match": "all" if must_match_all == "1" else "any",
            "repetition_policy": repetition, "save": "1",
            "rule": json.dumps({"conditions": conditions, "actions": actions})}


def ask_herald(viewers, minted, jobs):
    """`--herald`: asks every viewer's Herald pages (`herald_pages()`),
    then posts the test console about every object (`herald_test_objects()`,
    both steps: the object, then its event; the dry runs write transcripts)
    and each rule's edit form unchanged as admin (writes: a copy only).
    Returns `(viewer, kind, url, status, reason)` rows."""
    patterns = nginx_locations()
    listed = herald_pages()
    print(f"{len(listed)} Herald pages", file=sys.stderr)
    asked, shown = [], []
    for viewer in viewers:
        for kind, url in listed:
            asked.append((url, minted[viewer]))
            shown.append((viewer, kind, url))
    answers = ask_rust(asked, jobs)
    rows = []
    for (viewer, kind, url), (status, reason) in zip(shown, answers):
        if not routed(url.split("?")[0], patterns):
            reason = "(not routed) " + (reason or "Rust's")
        rows.append((viewer, kind, url, status, reason))
    users = [viewer for viewer in viewers if viewer not in ("anonymous", "nobody")]
    if not users:
        return rows
    if DB == "phabricator-phabdb-1":
        raise SystemExit("--herald posts only run on a parity copy")
    tokens = {viewer: csrf_token(minted[viewer]) for viewer in users}
    asked, shown = [], []
    for viewer in users:
        for kind, name in herald_test_objects():
            for step, fields in (("object", {"object_name": name}),
                                 ("event", {"object_name": name,
                                            "adapter": TEST_ADAPTERS[kind]})):
                body = urllib.parse.urlencode({**fields, "__csrf__": tokens[viewer],
                                               "__form__": "1"})
                asked.append(("/herald/test/", minted[viewer], body, tokens[viewer]))
                shown.append((viewer, f"test console {kind} {step}",
                              f"POST /herald/test/ {name} ({step})"))
    answers = ask_rust(asked, jobs)
    rows += [(viewer, kind, url, status, reason)
             for (viewer, kind, url), (status, reason) in zip(shown, answers)]
    if "admin" in users:
        asked, shown = [], []
        for (rule_id,) in query("SELECT id FROM phabricator_herald.herald_rule "
                                "WHERE ruleType = 'global' ORDER BY id"):
            body = urllib.parse.urlencode({**herald_rule_body(rule_id),
                                           "__csrf__": tokens["admin"], "__form__": "1"})
            asked.append((f"/herald/edit/{rule_id}/", minted["admin"], body, tokens["admin"]))
            shown.append(("admin", "rule save unchanged", f"POST /herald/edit/{rule_id}/"))
        answers = ask_rust(asked, 1)
        rows += [(viewer, kind, url, status, reason)
                 for (viewer, kind, url), (status, reason) in zip(shown, answers)]
    # Each personal rule's form posted unchanged by its author.
    asked, shown = [], []
    for rule_id, author in query(
            "SELECT r.id, u.userName FROM phabricator_herald.herald_rule r JOIN "
            "phabricator_user.user u ON u.phid = r.authorPHID WHERE r.ruleType = 'personal' "
            "ORDER BY r.id"):
        if author not in users:
            continue
        body = urllib.parse.urlencode({**herald_rule_body(rule_id),
                                       "__csrf__": tokens[author], "__form__": "1"})
        asked.append((f"/herald/edit/{rule_id}/", minted[author], body, tokens[author]))
        shown.append((author, "personal rule save unchanged", f"POST /herald/edit/{rule_id}/"))
    answers = ask_rust(asked, 1)
    rows += [(viewer, kind, url, status, reason)
             for (viewer, kind, url), (status, reason) in zip(shown, answers)]
    return rows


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
    parser.add_argument("--search-actions", action="store_true",
                        help="the action links real pages draw to the subscription, flag, "
                        "policy and saved query applications, and the same actions on every "
                        "subscribable and flaggable object, as browsers send them instead "
                        "(writes: a copy only)")
    parser.add_argument("--search-forms", action="store_true",
                        help="the search engines' advanced searches, builtin queries, Saved "
                        "Queries and order pages, and the typeaheads they draw, instead")
    parser.add_argument("--search-corpus", metavar="USER",
                        help="print an ajax-compare.py corpus of the Ajax requests of "
                        "--search, with the pages' references as USER")
    parser.add_argument("--write-corpus", metavar="USER[:author]",
                        help="print a web-write corpus of a reviewer's (or with :author, an "
                        "author's) writes on the real revisions, for web-write-parity.py")
    parser.add_argument("--dashboards", action="store_true",
                        help="the pages of dashboards, panels, portals and profile menus "
                        "instead, the posts of their asynchronous panels, their links, then "
                        "the users' edit form posts (tags, team policies; writes: a copy "
                        "only, --no-writes leaves them out) and the pages they changed")
    parser.add_argument("--projects", action="store_true",
                        help="the forms, dialogs, writes and Conduit calls of the copy's "
                        "projects instead (writes on the copy)")
    parser.add_argument("--people", action="store_true",
                        help="the people lists, profiles, settings panels, their Ajax, "
                        "user.* Conduit calls and preference saves instead (writes on the copy)")
    parser.add_argument("--file-ajax", action="store_true",
                        help="also post the Ajax requests of the file pages "
                        "(blame, each engine's document)")
    parser.add_argument("--feed", action="store_true",
                        help="the feed's and notifications' pages, Ajax, Conduit and "
                        "writes instead")
    parser.add_argument("--transactions", action="store_true",
                        help="the transaction dialogs and pages PHP's timelines and mail "
                        "link to, the edit engines' pages and Conduit's core calls instead")
    parser.add_argument("--diffusion", action="store_true",
                        help="Diffusion's pages, the links PHP's pages show, their Ajax and "
                        "the diffusion.* Conduit calls instead (file and diff calls store "
                        "temporary files: a copy only)")
    parser.add_argument("--differential", action="store_true",
                        help="Differential's pages, lists and forms, the clients' "
                        "differential.* Conduit reads, then their writes on every real revision "
                        "instead (writes: a copy only)")
    parser.add_argument("--harbormaster", action="store_true",
                        help="Harbormaster's pages, the revision pages showing builds, the "
                        "bots' harbormaster.* reads, then their writes (autotargets, lint, "
                        "unit and coverage results, URI artifacts) and everything again "
                        "instead (writes: a copy only)")
    parser.add_argument("--bot", default="admin",
                        help="with --harbormaster, the user the CI bot's calls are made as")
    parser.add_argument("--no-writes", action="store_true",
                        help="with --differential or --harbormaster, leave the writes out")
    parser.add_argument("--unread", type=int, metavar="N",
                        help="first mark each viewer's N newest notifications unread")
    parser.add_argument("--files", action="store_true",
                        help="what real use writes in Files (moz-phab's and arc's uploads, "
                        "drops, raw diffs), then every file's pages, data, transforms, "
                        "documents, forms and Conduit reads, the list and its search "
                        "form's posts instead")
    parser.add_argument("--thumbnails", action="store_true",
                        help="with --files, first let PHP make the thumbnails of every "
                        "image (preview, thumbgrid, profile), as browsers have it do when "
                        "nginx hands it Rust's 421s (a copy only): the census then sees "
                        "the thumbnail files and their own thumbnails, as after real use")
    parser.add_argument("--system", action="store_true",
                        help="the pages, dialogs, search box posts and Conduit calls of the "
                        "administration and infrastructure applications instead")
    parser.add_argument("--remarkup", action="store_true",
                        help="the previews and remarkup.process of every revision text, "
                        "comment and inline comment, and of a text per construct, instead")
    parser.add_argument("--herald", action="store_true",
                        help="Herald's pages, the test console about every object and the "
                        "rule forms posted unchanged instead (writes: a copy only), after a "
                        "census of the copy's rules")
    parser.add_argument("--cold-caches", action="store_true",
                        help="delete the caches PHP fills as it draws pages first")
    args = parser.parse_args()
    if args.thumbnails:
        # PHP writes files: the copy is checked before the sessions, the
        # favicon and the census write anything.
        parity_copy(os.environ, PROXY, DB, PHP)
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
    if args.unread:
        mark_unread(viewers, args.unread)
    warm_favicon(next(iter(minted.values())))
    if args.files:
        results = files_census(viewers, minted, args.jobs, args.thumbnails)
        if args.only:
            results = [r for r in results if re.search(args.only, r[2])]
        urls = sorted({r[2] for r in results})
    elif args.dashboards:
        kinds = dashboard_pages()
        urls = [(kind, url) for kind, listed in kinds.items() for url in listed
                if not args.only or re.search(args.only, url)]
        jobs = [(viewer, kind, url) for viewer in viewers for kind, url in urls]
        users = [viewer for viewer in viewers if viewer not in ("anonymous", "nobody")]
        shown = [url for kind, url in urls
                 if kind in ("home and lists", "dashboard", "panel", "portal", "menu items")
                 and ("/view/" in url or url.startswith("/W") or url in ("/", "/home/"))]
        posts = async_panels(shown, minted, viewers)
        print(f"{len(urls)} URLs, {len(jobs)} requests, {len(posts)} panel posts",
              file=sys.stderr)
        answers = ask_rust([(url, minted[viewer], None) for viewer, kind, url in jobs],
                           args.jobs)
        # Pages nginx doesn't send to the service are PHP's, whatever Rust
        # would answer.
        routed = nginx_routes()
        results = [(viewer, kind, url, status,
                    reason if routed(url.split("?")[0]) else "(nginx sends it to PHP)")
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
        # The links of those pages (dialogs, forms, item and panel actions,
        # since `wip/dashboards-tail-2`'s second pass), each as a click
        # sends it: a page, or a workflow link's request (no `__form__`:
        # nothing is written).
        links = dashboard_links([url for kind, url in urls], minted, viewers, args.jobs)
        asks, shown = [], []
        for viewer in viewers:
            for link, workflow in sorted(links[viewer]):
                if args.only and not re.search(args.only, link):
                    continue
                for suffix, fields in (("dialog", {"__wflow__": "true"}),) if workflow \
                        else (("page", None),):
                    kind = f"{dashboard_link_kind(link)} {suffix}"
                    if not routed(link.split("?")[0]):
                        results.append((viewer, kind, f"{link} ({suffix})", "-",
                                        "(nginx sends it to PHP)"))
                        continue
                    if fields is None:
                        asks.append((link, minted[viewer]))
                    else:
                        body = {"__ajax__": "true", "__metablock__": "1", **fields,
                                "__csrf__": tokens.get(viewer, "")}
                        asks.append((link, minted[viewer], urllib.parse.urlencode(body),
                                     tokens.get(viewer) or None))
                    shown.append((viewer, kind, f"{link} ({suffix})"))
        print(f"{len(shown)} link requests", file=sys.stderr)
        for (viewer, kind, url), (status, reason) in zip(shown, ask_rust(asks, args.jobs)):
            results.append((viewer, kind, url, status, reason))
        if users and not args.no_writes:
            # Then what users change on their edit forms, and the pages of
            # what they changed (the timelines' new transactions).
            written_rows, written = dashboard_writes(users, minted, tokens)
            results += written_rows
            again = [(viewer, url) for viewer in viewers for url in written]
            print(f"{len(written_rows)} edit form posts, {len(again)} pages again",
                  file=sys.stderr)
            for (viewer, url), (status, reason) in zip(
                    again, ask_rust([(url, minted[viewer]) for viewer, url in again],
                                    args.jobs)):
                results.append((viewer, "after the edit form posts", f"{url} (written)",
                                status, reason))
        urls = sorted({r[2] for r in results})
    elif args.people:
        results = ask_people(viewers, minted, args.jobs)
        if args.only:
            results = [r for r in results if re.search(args.only, r[2])]
        urls = sorted({r[2] for r in results})
    elif args.projects:
        results = ask_projects(viewers, minted, args.jobs)
        if args.only:
            results = [r for r in results if re.search(args.only, r[2])]
        urls = sorted({r[2] for r in results})
    elif args.search_actions:
        weighted = ask_search_actions(viewers, minted, args.jobs)
        if args.only:
            weighted = [r for r in weighted if re.search(args.only, r[2])]
        print_referenced(weighted)
        results = [r[:5] for r in weighted]
        urls = sorted({r[2] for r in results})
    elif args.search_forms:
        weighted = ask_search_forms(viewers, minted, args.jobs)
        if args.only:
            weighted = [r for r in weighted if re.search(args.only, r[2])]
        print_referenced(weighted)
        results = [r[:5] for r in weighted]
        urls = sorted({r[2] for r in results})
    elif args.search:
        weighted = ask_search(viewers, minted, args.jobs)
        if args.only:
            weighted = [r for r in weighted if re.search(args.only, r[2])]
        print_referenced(weighted)
        results = [r[:5] for r in weighted]
        urls = sorted({r[2] for r in results})
    elif args.diffusion:
        weighted = ask_diffusion(viewers, minted, args.jobs)
        if args.only:
            weighted = [r for r in weighted if re.search(args.only, r[2])]
        print_referenced(weighted)
        results = [r[:5] for r in weighted]
        urls = sorted({r[2] for r in results})
    elif args.harbormaster:
        results = ask_harbormaster(viewers, minted, args.jobs, args.bot, not args.no_writes)
        if args.only:
            results = [r for r in results if re.search(args.only, r[2])]
        urls = sorted({r[2] for r in results})
    elif args.differential:
        results = ask_differential(viewers, minted, args.jobs, not args.no_writes)
        if args.only:
            results = [r for r in results if re.search(args.only, r[2])]
        urls = sorted({r[2] for r in results})
    elif args.herald:
        rule_census()
        results = ask_herald(viewers, minted, args.jobs)
        if args.only:
            results = [r for r in results if re.search(args.only, r[2])]
        urls = sorted({r[2] for r in results})
    elif args.transactions:
        weighted = ask_transactions(viewers, minted, args.jobs)
        if args.only:
            weighted = [r for r in weighted if re.search(args.only, r[2])]
        print_referenced(weighted)
        results = [r[:5] for r in weighted]
        urls = sorted({r[2] for r in results})
    elif args.system:
        results = ask_system(viewers, minted, args.jobs)
        if args.only:
            results = [r for r in results if re.search(args.only, r[2])]
        urls = sorted({r[2] for r in results})
    elif args.remarkup:
        results = ask_remarkup(viewers, minted, args.jobs)
        if args.only:
            results = [r for r in results if re.search(args.only, r[2])]
        urls = sorted({r[2] for r in results})
    elif args.feed:
        results = ask_feed(viewers, minted, args.jobs)
        if args.only:
            results = [r for r in results if re.search(args.only, r[2])]
        urls = sorted({r[2] for r in results})
    elif args.ajax:
        first, last = ajax_requests()
        keep = (lambda listed: [r for r in listed if not args.only
                                or re.search(args.only, r[2] + " " + str(r[3]))])
        results = ask_ajax((keep(first), keep(last)), viewers, minted, args.jobs)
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
