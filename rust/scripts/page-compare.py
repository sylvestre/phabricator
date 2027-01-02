#!/usr/bin/env python3
"""Compares what PHP's and Rust's versions of the same pages show, on the
development stack.

    rust/scripts/page-compare.py <phsid> [urls.txt]
    rust/scripts/page-compare.py --style phabricator <phsid> [urls.txt]
    rust/scripts/page-compare.py --style phabricator --viewer-pages <name> <phsid>
    rust/scripts/page-compare.py --style phabricator --imported [--viewer-pages <name>] <phsid>

Each page is fetched twice through the stack's proxy: with the `phab_ui=rust`
and `phab_style=modern` cookies (Rust's modern style, when it serves the
route) and with `X-Phab-Skip-Rust` (PHP).
The two pages don't share markup, so the comparison is of the words a reader
sees: how many of the words of PHP's page are on Rust's page, and the reverse,
ignoring the chrome both draw around the content: words found on most of
PHP's pages (menus, the search form's filters, footers). A page Rust doesn't
serve (no "old interface" link) is reported as PHP's.

With `--style phabricator`, the pages of the default style are compared
instead: Rust draws them with PHP's own markup (`X-Phab-Style: phabricator`),
so they must be PHP's page byte for byte, CSRF tokens aside; a page Rust hands
to PHP (421) is reported as PHP's. The brand of the main menu differs by
design (Rust's pages show Fabrique's logo and name, so users can tell which
side drew a page): the `phabricator-main-menu-brand` link is replaced by the
same placeholder on both sides before comparing, and only it. The
`Set-Cookie` headers of both answers are compared too, in their order,
their expiry dates normalized.

The default list is checked as alice. `--viewer-pages <name>` compares the
pages listed for another viewer instead (`VIEWER_PAGES`): the revision pages
as their author, a reviewer or someone who commented, and their own settings,
notifications and flags, with `<phsid>` that viewer's session. `--imported`
adds the pages of R2 which only exist once its history is imported
(`IMPORTED_DIFFUSION_PAGES`).
"""

import html
import json
import os
import re
import subprocess
import sys

# `PHAB_COMPARE_PROXY` and `PHAB_COMPARE_NGINX` name another stack (as in
# `write-parity.py`).
PROXY = os.environ.get("PHAB_COMPARE_PROXY", "http://localhost:1090")
# `PAGE_COMPARE_RUST_FIRST=1` asks Rust before PHP (in the Phabricator
# style), to compare how Rust draws what PHP caches on its first visit
# (a profile image's `user_cache` row deleted beforehand, for instance).
RUST_FIRST = os.environ.get("PAGE_COMPARE_RUST_FIRST") == "1"
STACK = "http://phabricator.test"

PAGES = [
    "/", "/D1", "/D2", "/D3", "/D50", "/D7", "/differential/",
    "/differential/diff/1/", "/p/alice/", "/p/bob/", "/people/",
    "/project/", "/project/view/1/", "/project/members/1/", "/tag/build_reviewers/",
    "/feed/", "/notification/", "/H3", "/H9", "/herald/", "/herald/transcript/",
    "/diffusion/", "/diffusion/2/", "/diffusion/2/browse/master/",
    "/diffusion/2/history/master/", "/diffusion/2/branches/", "/diffusion/2/tags/",
    "/harbormaster/", "/harbormaster/build/1/", "/harbormaster/plan/1/",
    "/B1", "/harbormaster/lint/1/", "/harbormaster/unit/1/", "/harbormaster/unit/view/1/",
    "/harbormaster/log/render/1/", "/harbormaster/log/render/1/$3-5",
    "/harbormaster/log/download/1/",
    "/settings/user/alice/", "/settings/user/alice/page/datetime/",
    "/dashboard/", "/applications/", "/file/", "/flag/", "/flag/view/all/", "/conduit/",
    "/subscriptions/transaction/add/PHID-XACT-DREV-pjbvxqe74uacnf3/",
    "/subscriptions/transaction/rem/PHID-XACT-DREV-al7lztvfqzw55hx/",
    "/feed/query/all/", "/feed/7709175067316311499/", "/feed/7710881926747863418/",
    "/feed/6497289955581676552/", "/feed/6496549796884286502/", "/feed/6538772384585922754/",
    "/herald/test/", "/herald/disable/1/disable/", "/herald/webhook/",
    "/herald/webhook/query/all/", "/transactions/raw/PHID-XACT-DREV-to3veya3jhdfy4p/",
    "/transactions/edit/PHID-XACT-DREV-to3veya3jhdfy4p/",
    "/transactions/remove/PHID-XACT-DREV-to3veya3jhdfy4p/",
    "/transactions/new/PHID-XACT-APPS-cxtyouf3bdhuewp/",
    "/differential/revision/inlines/1/", "/differential/revision/paths/1/",
    "/differential/revision/paths/2/", "/differential/query/active/",
    "/differential/query/action-not-accepted/",
    "/differential/query/action-with-needs-changes/", "/differential/query/authored/",
    "/differential/query/all/", "/diffusion/commit/", "/diffusion/commit/query/authored/",
    "/diffusion/commit/query/audited/", "/diffusion/commit/query/all/",
    "/diffusion/identity/", "/diffusion/identity/query/all/", "/diffusion/identity/view/1/",
    "/diffusion/identity/view/4/", "/diffusion/lint/",
    "/diffusion/external/?id=9f1c2e3d4b5a",
    "/diffusion/2/clone/", "/diffusion/2/refs/master/", "/diffusion/2/lint/",
    "/diffusion/2/manage/", "/diffusion/2/manage/policies/", "/diffusion/2/manage/limits/",
    "/diffusion/2/uri/view/101/", "/diffusion/2/uri/view/102/",
    "/transactions/editengine/", "/transactions/editengine/differential.revision/",
    "/transactions/editengine/differential.revision/query/create/",
    "/transactions/editengine/files.file/",
    "/people/commits/4/", "/people/commits/1/", "/people/logs/", "/people/logs/query/all/",
    "/people/logs/64/", "/people/logs/73/", "/file/transforms/14/", "/file/transforms/15/",
    "/file/document/hexdump/PHID-FILE-jpuhsdnkbtkrxye277fh/",
    "/file/document/source/PHID-FILE-fpussfnnrzknyahikh2r/",
    "/file/ui/curtain/list/PHID-REPO-tk2tekowvewl4wfqh24m/", "/file/iconset/projects/select/",
    "/file/iconset/dashboards/select/",
    "/search/handle/PHID-USER-smtgbo5evsea6efnaz7m/",
    "/search/handle/PHID-DREV-edjtusnk22iepdwjfktk/",
    "/search/handle/PHID-PROJ-fw4ppopw3mj73juscyek/",
    "/search/rel/revision.has-parent/PHID-DREV-edjtusnk22iepdwjfktk/",
    "/search/rel/revision.has-child/PHID-DREV-edjtusnk22iepdwjfktk/",
    "/home/menu/view/3/", "/home/menu/view/5/", "/home/menu/view/16/",
    "/home/menu/configure/", "/home/menu/configure/custom/", "/home/menu/configure/global/",
    "/favorites/menu/configure/custom/", "/favorites/menu/configure/global/",
    "/project/1/item/view/project.profile/", "/project/1/item/configure/",
    "/project/1/item/configure/global/",
    "/object/D1/", "/object/@alice/", "/readonly/config/", "/readonly/severed/",
    "/typeahead/help/DifferentialReviewerDatasource/",
    "/typeahead/help/PhabricatorPeopleDatasource/", "/robots.txt",
    "/daemon/log/", "/conduit/log/", "/conduit/log/query/all/",
    "/conduit/log/query/deprecated/", "/mail/", "/mail/query/outbox/",
]

# Revision pages, once PHP rendered them (its markup and line map caches):
# the imported Mozilla revisions Rust draws for every viewer.
REVISION_PAGES = [
    "/D9112", "/D9113", "/D9114", "/D9115", "/D9116", "/D9117", "/D9118", "/D9119",
    "/D9120", "/D9121", "/D9122", "/D9123", "/D9124", "/D9125", "/D9126", "/D9127",
    "/D9128", "/D9129", "/D9130", "/D9131", "/D9132", "/D9133", "/D9134", "/D9135",
    "/D9136", "/D9137", "/D9138", "/D9139", "/D9140", "/D9141", "/D9142", "/D9143",
    "/D9144", "/D9145", "/D9146", "/D9147", "/D9148", "/D9149", "/D9150", "/D9151",
    "/D9152", "/D9153", "/D9154", "/D9155", "/D9156", "/D9157", "/D9158", "/D9159",
    "/D9160", "/D9161",
]

# Older diffs of some of them (`?id=`), and the development revisions in a
# Git repository or warning that no one reviews them; D5 depends on D4,
# which alice can't see (a restricted row in its stack).
OTHER_REVISION_PAGES = [
    "/D9112?id=9114", "/D9115?id=9119", "/D9115?id=9120", "/D9117?id=9125",
    "/D9126?id=9143", "/D9127?id=9146", "/D9127?id=9149",
    "/D50", "/D52", "/D53", "/D52?vs=940", "/D9102", "/D9103", "/D9111", "/D5",
]



def settings_pages(name):
    """The settings panels Rust draws for `name`, who sees only theirs."""
    return [f"/settings/user/{name}/"] + [
        f"/settings/user/{name}/page/{panel}/" for panel in (
            "datetime", "language", "diff", "display", "editor", "emaildelivery",
            "emailformat", "emailpreferences", "email", "multifactor", "apitokens",
            "sessions", "tokens", "activity")]


# The viewer's notifications and flags, and the lists of files, Herald rules
# and repositories.
LIST_PAGES = [
    "/notification/", "/notification/query/all/", "/notification/query/unread/", "/flag/",
    "/flag/query/all/", "/flag/view/all/", "/file/", "/file/query/authored/",
    "/file/query/all/", "/herald/", "/herald/query/authored/", "/herald/query/active/",
    "/herald/query/all/", "/diffusion/", "/diffusion/query/active/", "/diffusion/query/all/",
]

# The Herald rules of the development stack (H16 was deleted).
HERALD_RULE_PAGES = [f"/H{id}" for id in (*range(1, 16), *range(17, 29))]

# The pages of the Git repositories: R2's home (no default branch: the
# stack's daemons never imported its refs), branches and tags, and Fabrique
# Contract (empty).
DIFFUSION_PAGES = ["/diffusion/2/", "/source/fabrique-contract/", "/diffusion/2/branches/",
                   "/diffusion/2/tags/", "/diffusion/2/branches/feature/",
                   "/diffusion/2/tags/feature/"]

# The pages of R2 which need its history imported: the stack's daemons never
# imported its refs, so they are only checked with `--imported`, once
# `bin/repository discover R2`, `bin/repository refs R2` and the import
# workers ran (`bin/phd debug taskmaster` until the queue is empty).
IMPORTED_DIFFUSION_PAGES = [
    "/diffusion/2/history/master/", "/diffusion/2/history/feature/",
    "/diffusion/2/history/master/dir/", "/diffusion/2/history/master/dir/a.txt",
    "/diffusion/2/history/feature/dir/", "/diffusion/2/browse/master/",
    "/diffusion/2/browse/master/dir/", "/diffusion/2/browse/feature/", "/diffusion/2/browse/feature/dir/",
    "/diffusion/2/repository/feature/",
    # The commits of R2's working copy (`rust/scripts/seed-dev-git-repo.sh`), by
    # both routes.
    "/R2:81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4", "/R2:20fb56cd8ff000f2f791dc647906b4c5a9bef267",
    "/R2:59965686ade70d003a571d2352862b01b4c3c3b8", "/R2:85948bd7ad4beca2df6fabad0d7f08b90365eff5",
    "/R2:d61f24fe3e14bb3307532a9bc02968d7462cb336", "/R2:20fb56cd8ff0",
    "/diffusion/2/commit/20fb56cd8ff000f2f791dc647906b4c5a9bef267/",
]

# The pages of revisions and diffs around the revision page: affected path
# indexes and inline comment lists (D54's paths are in R2), and the diffs
# without a revision (alice's; 9 has a moved file: PHP's).
REVISION_ADJACENT_PAGES = [
    "/differential/revision/paths/1/", "/differential/revision/paths/50/",
    "/differential/revision/paths/54/", "/differential/revision/paths/9115/",
    "/differential/revision/paths/9158/", "/differential/revision/inlines/1/",
    "/differential/revision/inlines/2/", "/differential/revision/inlines/9112/",
    "/differential/revision/inlines/9115/", "/differential/revision/inlines/9152/",
    "/differential/diff/8/", "/differential/diff/9/", "/differential/diff/954/",
    "/differential/diff/9002/", "/differential/diff/9111/",
    "/differential/diff/8/?revisionID=1",
]

# The profiles whose recent activity holds commit stories (of rVCT, through
# identities, and of R2 once imported), project edits, Harbormaster's
# failed builds and application policy changes.
STORY_PAGES = ["/p/alice/", "/p/bob/", "/p/carol/", "/p/dave/"]

# Files of the development stack: profile images (F1, F57), builtin images
# (F44, F52, F54, F56), favicons (F46, F147) and the two Harbormaster logs
# (text, which the source engine renders: PHP's), and F1 under its other
# route, then with another engine selected (an unknown one shows the
# first) or lines highlighted.
FILE_PAGES = ["/F1", "/F5", "/F42", "/F43", "/F44", "/F46", "/F52", "/F54", "/F56", "/F57",
              "/F99", "/F147", "/file/view/1/",
              "/F42$3", "/F42$5-2", "/F42$0", "/file/view/42/hexdump/",
              "/file/view/42/source/$4", "/file/view/42/$2-3", "/file/view/1/hexdump/",
              "/file/view/1/image/$2", "/file/view/46/nope/", "/F1$7"]

# Files with a timeline (renamed, alternate text set, changed and removed),
# as `seed-dev-file-edits.py` makes them on a copy of the stack (F145 to
# F147 on a fresh one): text files, which Mozilla's PDF engine shows by
# default (left to PHP), so seen through the source and hexdump engines.
# Check them with `<phsid> <urls.txt>`, a file of these pages.
FILE_TIMELINE_PAGES = ["/file/view/145/source/", "/file/view/146/source/$1",
                       "/file/view/147/hexdump/"]

# The edit forms of revisions (D51's custom policy lets only alice see
# it), the create form without a diff and the dialog of a diff already
# attached.
REVISION_EDIT_PAGES = [
    "/differential/revision/edit/1/", "/differential/revision/edit/2/",
    "/differential/revision/edit/7/", "/differential/revision/edit/50/",
    "/differential/revision/edit/54/", "/differential/revision/edit/9112/",
    "/differential/revision/edit/9115/", "/differential/revision/edit/9158/",
    "/differential/revision/edit/", "/differential/revision/attach/1/to/1/",
]

# Changesets alone: of dev revisions (D7), of diffs without a revision
# (diff 9's moved files) and of the imported Mozilla revisions, then
# changesets with inline comments (replies, ghosts, drafts, Review Helper's
# labels, navigation sequences, code blocks). PHP fills their parse caches
# as it renders them, which Rust reads or parses again the same way.
CHANGESET_PAGES = [f"/differential/changeset/?ref={id}" for id in (
    8, 9, 11, 12, 91021, 91131, 91200, 91300, 91400, 91500,
    1, 3, 91279, 91281, 91374, 91473, 91611, 91618, 91620, 91631, 91699)]

# Herald's transcripts: the list and its next pages (a cursor the viewer
# can't see is PHP's policy exception), and transcript pages.
TRANSCRIPT_LIST_PAGES = ["/herald/transcript/", "/herald/transcript/query/all/"] + [
    f"/herald/transcript/?after={id}" for id in (624, 524, 424, 324, 224, 124, 1)] + [
    # Profiles, and transcripts whose details were garbage collected (1-),
    # in each view.
    "/herald/transcript/723/profile/", "/herald/transcript/600/profile/",
    "/herald/transcript/300/profile/", "/herald/transcript/1/", "/herald/transcript/1/fields/",
    "/herald/transcript/1/xactions/", "/herald/transcript/1/profile/"] + [
    # The rules (the effects' handle lists, forbidden mail), field values
    # and transactions (their titles) views; 139's titles name a parent
    # revision: PHP's.
    f"/herald/transcript/{id}/{view}" for id in (723, 600, 300, 170, 135, 139)
    for view in ("", "fields/", "xactions/")] + [
    # Transcripts of a project (209), a Herald rule (178) and a commit
    # (167) where no rule ran; their transactions are PHP's.
    f"/herald/transcript/{id}/{view}" for id in (209, 178, 167)
    for view in ("", "fields/", "profile/", "xactions/")]

# The edit forms of projects and the dialogs of the project controllers
# (joining, leaving, watching, silencing, archiving, locking, adding and
# removing members and watchers, the first subproject's warning), of
# projects with and without descriptions (3 is one alice can't see).
PROJECT_EDIT_PAGES = [f"/project/{page}/{id}/" for id in (1, 6, 7, 3) for page in (
    "edit", "watch", "unwatch", "silence", "archive", "lock", "warning")] + [f"/project/{page}" for page in (
        "update/6/join/", "update/6/leave/", "update/7/leave/", "members/6/add/",
        "members/7/add/", "members/6/remove/?phid=PHID-USER-smtgbo5evsea6efnaz7m",
        "watchers/6/remove/?phid=PHID-USER-smtgbo5evsea6efnaz7m")]

# Projects' "Manage" pages, which `/project/view/` and `/tag/` show
# without a default menu item (1 has a description: PHP's).
PROJECT_MANAGE_PAGES = [f"/project/manage/{id}/" for id in (1, 3, 6, 7, 20, 38)] + [
    "/project/view/6/", "/project/view/20/", "/tag/build_reviewers/",
    "/tag/frontend_reviewers/", "/tag/xpcom-reviewers/"]

# The subscribers of revisions (D1, D2, D7, D50 and imported ones with
# several subscribers), as the dialog's page.
SUBSCRIBER_LIST_PAGES = [f"/subscriptions/list/PHID-DREV-{phid}/" for phid in (
    "edjtusnk22iepdwjfktk", "pw4eh5zhfr66pkgngvgf", "kfjm6nxt3s47z5w747zx", "paritypublic00",
    "xgj4sqpjetwrk56wkyii", "nxrb7nvl52zrgr3422iv", "47vmqwaqznndbhoczzhu")]

# The changes since the viewer's last action (`/D<id>/new/`): all of them,
# with the notice saying why ("No Actions", "No Recent Updates"), for the
# development and imported revisions; D51 is alice's only.
NEW_CHANGES_PAGES = [f"/D{id}/new/" for id in (
    50, 9102, 9103, 9111, 9112, 9113, 9114, 9115, 9117, 9126, 9127, 9152, 9158, 9161)]

# Harbormaster's pages: the buildables of the development stack (D52's
# and D53's diffs, which only alice sees), their lint messages and unit
# test results, each result, their builds (with their logs' line counts)
# and the plan with its build steps, which everyone sees.
HARBORMASTER_PAGES = [
    "/B1", "/B2", "/harbormaster/lint/1/", "/harbormaster/lint/2/", "/harbormaster/unit/1/",
    "/harbormaster/unit/2/", "/harbormaster/build/1/", "/harbormaster/build/2/",
    "/harbormaster/build/1/0/", "/harbormaster/build/1/?l=0", "/harbormaster/build/2/?l=50",
    "/harbormaster/step/view/1/", "/harbormaster/step/view/2/", "/harbormaster/plan/1/",
    "/harbormaster/log/view/1/", "/harbormaster/log/view/2/",
] + [f"/harbormaster/unit/view/{id}/" for id in range(1, 13)]

# The change details of summary and test plan transactions (their prose
# diff), of development and imported revisions.
CHANGE_DETAIL_PAGES = [f"/transactions/detail/PHID-XACT-DREV-{phid}/" for phid in (
    "eyziyfo52uxfxjs", "ionyimbhda7hi6r", "f4a5hcsbhemltgn", "j24h5th3xwvmck4",
    "fyyazfbmteyaul2", "7x3jqc3xgwnijda")] + [
    # Herald rule edits (their JSON), and the locks and preamble of forms.
    f"/transactions/detail/PHID-XACT-{phid}/" for phid in (
        "HRUL-lovjitxtnsjazhd", "HRUL-u6emajp4l453lem", "HRUL-7dttyztctc4zkve",
        "FORM-suvjuyptdbfbwao", "FORM-7gov7fnhampltqf")]

# The flag dialog of revisions and users, as a page.
FLAG_EDIT_PAGES = ["/flag/edit/PHID-DREV-paritypublic00/", "/flag/edit/PHID-DREV-hscfqol4k5fdjgiy6sel/",
                   "/flag/edit/PHID-USER-smtgbo5evsea6efnaz7m/"]

# The subscribers a revision transaction added or removed.
SUBSCRIBER_TRANSACTION_PAGES = [f"/subscriptions/transaction/{kind}/PHID-XACT-DREV-{phid}/"
                                for phid in ("pjbvxqe74uacnf3", "al7lztvfqzw55hx")
                                for kind in ("add", "rem")]

# The handle dialogs of a user, a revision and a project, as pages.
HANDLE_PAGES = ["/search/handle/PHID-USER-smtgbo5evsea6efnaz7m/",
                "/search/handle/PHID-DREV-edjtusnk22iepdwjfktk/",
                "/search/handle/PHID-PROJ-fw4ppopw3mj73juscyek/"]

# Comparisons of two diffs of the imported revisions (`?vs=`, with or
# without `id`): files hidden as unchanged, files of one diff only, inline
# comments of both diffs in one group (D9148).
COMPARISON_PAGES = [
    "/D9112?vs=9114", "/D9117?vs=9125", "/D9117?vs=9127&id=9125", "/D9126?vs=9142",
    "/D9127?vs=9146", "/D9127?vs=9148&id=9149", "/D9148?vs=9212", "/D9148?vs=9214",
    "/D9157?vs=9234&id=9237", "/D9161?vs=9245",
]

# The pages of `wip/ranking-leftovers`, as alice or admin on a fresh copy:
# the default queries of projects, Herald rules, files, the feed and
# Diffusion's commits with parameters (PHP saves a query from them: Rust
# saves the same `search_savedquery` row, or falls back before writing),
# then the pages of the saved queries they make (keys follow from the
# parameters, so they are the same on every copy of the dump; a page
# visited before its query exists is a 404 both ways), and the keys
# "advanced" and "edit", which aren't saved queries. `--viewer-pages
# leftovers <phsid>`.
LEFTOVER_PAGES = [
    '/project/?name=foo', '/project/?members=alice&status=all',
    '/project/?memberPHIDs=alice,bob&order=newest',
    '/project/?watchers=viewer()',
    '/project/?status=archived&isMilestone=true',
    '/project/?icons%5B%5D=project&colors%5B%5D=red',
    '/project/?icons=group,tag&isRoot=false', '/project/?utm_source=mail',
    '/project/?slugs=build_reviewers', '/project/?query=foo',
    '/project/?order=relevance', '/project/?member=nobody,alice,alice',
    '/herald/?authors=alice', '/herald/?authorPHIDs=viewer()&active=true',
    '/herald/?ruleTypes=global,object&order=oldest',
    '/herald/?contentTypes%5B%5D=differential&disabled=false',
    '/herald/?active=false', '/herald/?utm_source=x',
    '/herald/?subscribers=alice', '/file/?authors=alice',
    '/file/?author=admin&explicit=true&order=oldest', '/file/?explicit=false',
    '/file/?utm_source=x', '/file/?name=foo', '/file/?authorPHIDs=viewer()',
    '/feed/?userPHIDs=alice', '/feed/?userPHIDs=viewer()',
    '/feed/?viewerProjects=self',
    '/feed/?projectPHIDs=PHID-PROJ-fw4ppopw3mj73juscyek',
    '/feed/?utm_source=x', '/feed/?rangeStart_d=2020-01-01',
    '/diffusion/commit/?authors=alice',
    '/diffusion/commit/?statuses=needs-audit,audited',
    '/diffusion/commit/?status=1&order=oldest',
    '/diffusion/commit/?auditors=viewer()',
    '/diffusion/commit/?unreachable=false&permanent=true',
    '/diffusion/commit/?utm_source=x', '/diffusion/commit/?responsible=alice',
    '/diffusion/commit/?order=importnew',
    '/project/query/OB63muOQpbFD/', '/project/query/jzZKmdy2yHJG/',
    '/project/query/A8TkkXcNyXnM/', '/project/query/yTGWaDj4RVE8/',
    '/project/query/pXSYmD91It7L/', '/project/query/Ub4OMmewJfO1/',
    '/project/query/6ZUda0TM4WGt/', '/project/query/R8kVhIxQmyUA/',
    '/diffusion/commit/query/r.pbM7Z0Ixyf/', '/herald/query/WZGswJH3s69./',
    '/herald/query/8v2X4HDaCGNU/', '/herald/query/RQMmuS45r7CB/',
    '/herald/query/l98ndkSibgN2/', '/herald/query/3QqlUDUEPQPa/',
    '/herald/query/KAG3cncAfsfj/', '/herald/query/6l8Q70e0lusW/',
    '/file/query/MJgotTLu5Xxp/', '/file/query/IU753fyyiVWO/',
    '/file/query/8Fg7SKsncNxm/', '/file/query/eRf7nUAPzay0/',
    '/file/query/J.3FmeUuI.V5/', '/file/query/hh_n1OpIUkoy/',
    '/feed/query/4nHxIneC32wY/', '/feed/query/FnM84RJEJTMs/',
    '/feed/query/h2mjV9rKSi.C/', '/feed/query/Ig4Em.F.We_A/',
    '/feed/query/gA1cyDx3dxMQ/', '/feed/query/uThSQAfumi4f/',
    '/diffusion/commit/query/SgSRHp1UuNwR/',
    '/diffusion/commit/query/BXBKACgjsAca/',
    '/diffusion/commit/query/CDpEoHkl_K72/',
    '/diffusion/commit/query/PwLIGl0cDovy/',
    '/diffusion/commit/query/4eZ0W1fNxaVb/',
    '/diffusion/commit/query/yYcPa150ASbT/',
    '/diffusion/commit/query/2VFEIVblPtqo/',
    '/project/query/advanced/', '/project/query/edit/',
    '/project/query/nosuchkey/', '/herald/query/advanced/',
    '/herald/query/edit/', '/herald/query/nosuchkey/',
    '/file/query/advanced/', '/file/query/edit/', '/file/query/nosuchkey/',
    '/feed/query/advanced/', '/feed/query/edit/', '/feed/query/nosuchkey/',
    '/diffusion/commit/query/advanced/', '/diffusion/commit/query/edit/',
    '/diffusion/commit/query/nosuchkey/',
]

# The stack dialogs ("Edit Parent Revisions", "Edit Child Revisions") of
# D1 and D2, a stack, and of an imported revision.
STACK_DIALOG_PAGES = [f"/search/rel/revision.has-{kind}/PHID-DREV-{phid}/"
                      for phid in ("edjtusnk22iepdwjfktk", "pw4eh5zhfr66pkgngvgf",
                                   "hscfqol4k5fdjgiy6sel")
                      for kind in ("parent", "child")]

# Harbormaster's lists: the buildables, the builds and the build plans,
# with their builtin queries.
HARBORMASTER_LIST_PAGES = [
    "/harbormaster/", "/harbormaster/query/all/", "/harbormaster/build/",
    "/harbormaster/plan/", "/harbormaster/plan/query/active/", "/harbormaster/plan/query/all/",
] + [f"/harbormaster/build/query/{key}/"
     for key in ("initiated", "all", "waiting", "active", "completed")]

# Single feed stories: commits, project edits, revisions with comments,
# Harbormaster's failed builds.
FEED_STORY_PAGES = [f"/feed/{key}/" for key in (
    "7709175067316311499", "7710881926747863418", "6497289955581676552",
    "6496549796884286502", "6538772384585922754")]

# Users' recent revisions: the development users, and imported Mozilla
# authors and reviewers (emilio, valentin, florian).
USER_REVISION_PAGES = [f"/people/revisions/{id}/" for id in (1, 4, 5, 6, 7, 77, 83, 87)]

# The comment dialogs of revision transactions, as pages: editing,
# removing, the raw text and the versions of comments (bob's on D1, alice's
# edited one, comments with mentions), and the custom policy an
# application policy transaction set.
COMMENT_DIALOG_PAGES = [f"/transactions/{kind}/PHID-XACT-DREV-{phid}/"
                        for phid in ("to3veya3jhdfy4p", "7gfzpgtdblw5oh6", "yljzuyezw75drxw",
                                     "4copw5smfzegqf6", "nw2d23ng6zbhzpc")
                        for kind in ("edit", "remove", "raw", "history")] + [
    "/transactions/new/PHID-XACT-APPS-cxtyouf3bdhuewp/",
    "/transactions/old/PHID-XACT-APPS-cxtyouf3bdhuewp/"]

# The revision authors' pages: creating a diff, updating revisions with
# one (the development and imported ones), a diff's changesets (diff 9 has
# no revision: PHP fails), and attaching alice's and bob's diffs to
# revisions.
AUTHOR_PAGES = ["/differential/diff/create/"] + [
    f"/differential/revision/update/{id}/" for id in (1, 2, 50, 54, 9112, 9115, 9158)] + [
    f"/differential/diff/{id}/changesets/" for id in (1, 9, 9114, 9120, 9149)] + [
    "/differential/diff/1/changesets/query/all/"] + [
    f"/differential/revision/attach/{path}/" for path in (
        "8/to/1", "9/to/50", "954/to/54", "9111/to/9158", "9003/to/1", "9003/to/9126")]

# The policy explanations of applications (Differential's default view
# policy is custom) and of revisions (D1 and D2 in R2, D51's custom
# policy, an imported revision), as pages.
POLICY_EXPLAIN_PAGES = [
    f"/policy/explain/PHID-APPS-Phabricator{application}Application/{capability}/"
    for application, capability in (
        ("Differential", "view"), ("Differential", "edit"),
        ("Differential", "differential.default.view"), ("Diffusion", "diffusion.create"),
        ("Herald", "herald.global"), ("Project", "project.default.join"),
        ("People", "people.browse"))] + [
    f"/policy/explain/PHID-DREV-{phid}/{capability}/"
    for phid in ("edjtusnk22iepdwjfktk", "pw4eh5zhfr66pkgngvgf", "hscfqol4k5fdjgiy6sel",
                 "kfjm6nxt3s47z5w747zx")
    for capability in ("view", "edit")] + [
    # Files, Herald rules (a global one, alice's) and a repository
    # (`wip/search-tail`).
    f"/policy/explain/PHID-{phid}/{capability}/"
    for phid, capability in (
        ("FILE-w2zp4zhb3p575ymjr3ta", "view"), ("FILE-w2zp4zhb3p575ymjr3ta", "edit"),
        ("HRUL-actblocking00012", "edit"), ("HRUL-minealice000019", "edit"),
        ("REPO-paritygit000000", "view"), ("REPO-paritygit000000", "edit"))]

# "Mark All Read" of the notifications, with and without (bob's) unread
# ones.
NOTIFICATION_CLEAR_PAGES = ["/notification/clear/",
                            "/notification/clear/?chronoKey=7709556386791091835"]

# The help menus' documentation of applications (Feed has no articles).
HELP_PAGES = [f"/help/documentation/Phabricator{application}Application/"
              for application in ("Differential", "Diffusion", "Herald", "Feed", "Project")]

# Why an install is read-only, for each reason.
READ_ONLY_PAGES = [f"/readonly/{reason}/"
                   for reason in ("config", "masterless", "unreachable", "severed")]

# Jupyter notebooks (`seed-dev-notebooks.py`, on a copy: F149 to F153),
# which render later from the Jupyter engine's Ajax answer.
NOTEBOOK_PAGES = ["/F149", "/F150", "/F151", "/F152", "/F153", "/file/view/149/"]

# Survey rows 16, 17 and 19: Diffusion's identities, Herald's webhooks
# (created on a copy through PHP's edit engine: the development data has
# none) and test console, the icon picker's dialogs, and the "Referenced
# Files" dialogs of repositories and of D9144 (whose comment on a copy
# references F149 and F150).
SURVEY_PAGES = [
    "/diffusion/identity/", "/diffusion/identity/query/all/", "/herald/webhook/",
    "/herald/webhook/query/active/", "/herald/webhook/query/all/", "/herald/test/",
] + [f"/file/iconset/{key}/select/" for key in (
    "projects", "people", "profilemenuitem", "dashboards")] + [
    f"/file/ui/curtain/list/{phid}/" for phid in (
        "PHID-REPO-tk2tekowvewl4wfqh24m", "PHID-REPO-paritygit000000",
        "PHID-DREV-5fgap3ce554j55iyper7")]

# Dashboards, panels, portals and the profile menu items showing them,
# which `seed-dev-dashboards.php` creates on a copy of the development
# stack (the development data has none).
DASHBOARD_PAGES = [
    "/dashboard/", "/dashboard/query/authored/", "/dashboard/query/open/",
    "/dashboard/query/all/", "/dashboard/panel/", "/dashboard/panel/query/authored/",
    "/dashboard/panel/query/active/", "/dashboard/panel/query/all/", "/portal/",
    "/portal/query/all/", "/dashboard/console/",
]

# Herald's rule creation menus and object form.
HERALD_CREATE_PAGES = [
    "/herald/new/", "/herald/create/", "/herald/create/?adapter=differential",
    "/herald/create/?adapter=commit", "/herald/create/?adapter=differential.diff",
    "/herald/create/?adapter=HeraldRuleAdapter",
    "/herald/create/?adapter=PhabricatorCalendarEventHeraldAdapter",
    "/herald/create/?adapter=commit&type=object",
    "/herald/create/?adapter=differential&type=object",
]

# The transforms of files: images, the favicons made of them, and files
# which can't be transformed.
FILE_TRANSFORM_PAGES = [f"/file/transforms/{id}/" for id in (1, 42, 43, 45, 46, 47, 49)]

# The standalone pages of document engines, and their errors (an unknown
# engine or file).
DOCUMENT_PAGES = [
    f"/file/document/{engine}/{phid}/"
    for phid in ("PHID-FILE-fm5c34wxzbuct5hw454h", "PHID-FILE-uchtnruhq3csyxq54zhy")
    for engine in ("image", "hexdump", "void", "source", "nope")
] + ["/file/document/hexdump/PHID-FILE-doesnotexist00000/"]

# The lists of spaces (their new user view) and bulk jobs, which the
# development data doesn't have.
EMPTY_LIST_PAGES = [
    "/spaces/", "/spaces/query/active/", "/spaces/query/all/", "/daemon/bulk/",
    "/daemon/bulk/query/authored/", "/daemon/bulk/query/all/",
]

# The panels, dashboards and menu items `seed-dev-dashboards.php` creates
# on a copy (panels W1 to W5, dashboards 1 to 3, portal 1, and items 21 to
# 24 of the portal, the home menu, project 1 and alice's favorites): the
# panel rendering engine's pages, arrange mode for alice, and the items'
# pages.
DASHBOARD_VIEW_PAGES = [f"/W{id}" for id in range(1, 6)] + [
    f"/dashboard/view/{id}/" for id in range(1, 4)] + [
    f"/dashboard/panel/render/{id}/" for id in range(1, 6)] + [
    "/portal/view/1/", "/portal/view/1/view/21/", "/home/menu/view/22/",
    "/project/1/item/view/23/", "/favorites/menu/view/24/", "/favorites/",
    # The query panels of the people and of the repositories.
    "/W6", "/W7", "/dashboard/panel/render/6/", "/dashboard/panel/render/7/",
    # Items no one sees: "No Content".
    "/portal/view/1/view/99/", "/home/menu/view/99/", "/project/1/item/view/99/",
    "/favorites/menu/view/99/",
]

# Diffusion's commit lists: the builtin queries of
# `PhabricatorCommitSearchEngine` (R2's commits once imported; the audit
# buckets need audits, which a copy may add through PHP's Conduit).
COMMIT_LIST_PAGES = ["/diffusion/commit/"] + [
    f"/diffusion/commit/query/{key}/" for key in ("active", "authored", "audited", "all")]

# Survey row 21: the lists of applications (the launcher, by group) and
# Conduit methods (by application name, with their statuses).
APPLICATION_LIST_PAGES = [
    "/applications/", "/applications/query/launcher/", "/applications/query/all/",
    "/conduit/", "/conduit/query/modern/", "/conduit/query/all/",
]

# The typeahead's help, a one-off remarkup document (`PHUIRemarkupView`)
# PHP's markup cache holds once PHP rendered it.
TYPEAHEAD_HELP_PAGES = [f"/typeahead/help/{source}/" for source in (
    "DifferentialReviewerDatasource", "DifferentialBlockingReviewerDatasource",
    "PhabricatorPeopleDatasource", "PhabricatorProjectDatasource")]
# `wip/system-tail-2`: the help of every datasource of Rust's catalog
# (`catalog/typeahead.json`), and of those it leaves to PHP (the test
# datasource, custom field proxies, a class which doesn't exist).
TYPEAHEAD_CATALOG_HELP_PAGES = [
    f"/typeahead/help/{source['class']}/" for source in json.load(open(os.path.join(
        os.path.dirname(os.path.abspath(__file__)), "..", "crates", "phab-web", "catalog",
        "typeahead.json")))
    if f"/typeahead/help/{source['class']}/" not in TYPEAHEAD_HELP_PAGES] + [
    f"/typeahead/help/{source}/" for source in (
        "PhabricatorTypeaheadTestNumbersDatasource",
        "PhabricatorCustomFieldApplicationSearchDatasource", "NoSuchDatasource")]

# Comparisons of R2's refs: the commits of one but not the other (once
# R2 is imported), "Up To Date", and the dialog for the same or unknown
# refs.
COMPARE_PAGES = ["/diffusion/2/compare/?" + query for query in (
    "head=master&against=feature", "head=master&against=v1", "head=v2&against=v1",
    "head=feature&against=master", "head=v1&against=master", "head=master&against=master",
    "head=nope&against=master", "head=feature")]

# A repository's management panels which are property lists, for every
# viewer (alice and bob can't edit R2; admin can).
MANAGE_PAGES = [f"/diffusion/2/manage/{panel}/" for panel in (
    "policies", "storage", "limits", "branches", "staging", "symbols")] + [
    "/source/fabrique-contract/manage/branches/"]

# The catch-all of repository URIs (`DiffusionRepositoryDefaultController`):
# paths without their slash, clone URIs, the pages removed with repository
# hosting, paths no route takes, a repository by another identifier (its
# canonical path first), unknown repositories (404).
CATCH_ALL_PAGES = [
    "/diffusion/2", "/diffusion/1", "/source/fabrique-contract",
    "/source/fabrique-contract.git", "/source/fabrique-contract.git/info/refs",
    "/diffusion/2/manage", "/diffusion/2/manage/basics", "/diffusion/2/edit/",
    "/diffusion/2/edit/dangerous/", "/diffusion/2/uri/credential/101/edit/",
    "/diffusion/2/commit/ABC/", "/diffusion/2/foo/bar?x=1", "/source/R2/foo",
    "/diffusion/999", "/source/nosuchrepo.git",
]

# PHP's 404 page (`Aphront404Response`) on the routes Rust draws: objects
# which don't exist, and pages of Diffusion, whose controllers require the
# repository's styles first.
NOT_FOUND_PAGES = [
    "/D99999", "/D99999/new/", "/project/view/999/", "/project/profile/999/",
    "/project/members/999/", "/project/edit/999/", "/project/manage/999/", "/tag/no_such_tag/",
    "/H999", "/people/revisions/999/", "/F99999", "/file/transforms/99999/", "/B999",
    "/harbormaster/build/999/", "/harbormaster/plan/999/", "/harbormaster/unit/view/9999/",
    "/harbormaster/step/view/999/", "/harbormaster/lint/999/", "/W999", "/dashboard/view/999/",
    "/dashboard/panel/render/999/", "/portal/view/999/", "/diffusion/999/",
    "/source/nosuchrepo/", "/differential/diff/99999/", "/differential/revision/edit/99999/",
    "/differential/revision/paths/99999/", "/differential/revision/inlines/99999/",
    "/differential/changeset/?ref=999999", "/subscriptions/list/PHID-DREV-nosuchrevision00/",
    "/transactions/detail/PHID-XACT-DREV-nosuchxact00000/",
    "/transactions/raw/PHID-XACT-DREV-nosuchxact00000/",
    "/policy/explain/PHID-DREV-nosuchrevision00/view/", "/feed/12345/",
    "/diffusion/identity/view/999/", "/people/logs/99999/",
    "/flag/edit/PHID-DREV-nosuchrevision00/", "/herald/disable/999/disable/",
    "/D9112/new/?id=1", "/D9112/new/?id=9999999",
]

# The policy exceptions ("You Shall Not Pass") of objects some viewers can't
# see, on top of those of the other lists (D1 and D2, alice's diffs, F42,
# W4, the transcripts of hidden revisions, "Can Lock Project Membership"):
# project 3 (alice, emilio and bob) and D1 (emilio and valentin).
POLICY_EXCEPTION_PAGES = [
    "/project/view/3/", "/project/profile/3/", "/project/members/3/",
    "/project/3/item/view/project.profile/", "/project/3/item/configure/",
    "/project/members/3/add/", "/project/update/3/join/", "/D1", "/D1/new/", "/D1?id=1",
    "/differential/revision/closedetails/PHID-XACT-DREV-eyziyfo52uxfxjs/",
    # The edit capability of objects the viewer sees (global rules, alice's
    # dashboards and panels, the build plan, other users' files and
    # settings), "Can Disable Users", and the 403 of the pages for
    # administrators.
    "/herald/disable/3/disable/", "/herald/edit/1/", "/herald/edit/3/",
    "/harbormaster/plan/edit/1/", "/harbormaster/plan/disable/1/", "/harbormaster/plan/run/1/",
    "/harbormaster/step/edit/1/", "/harbormaster/step/delete/1/", "/people/disable/2/",
    "/dashboard/edit/1/", "/dashboard/archive/1/", "/dashboard/panel/edit/1/",
    "/dashboard/panel/archive/1/", "/dashboard/panel/edit/4/", "/file/edit/1/",
    "/file/delete/1/", "/settings/user/florian/", "/people/logs/query/all/",
]

# Survey row 11: the users' recent commits and "Manage" pages, and the
# projects' subprojects (project 3 hides from alice, emilio and bob).
PROFILE_PAGES = [f"/people/{page}/{id}/" for page in ("commits", "manage")
                 for id in (1, 2, 4, 5, 6, 7, 77, 83, 999)] + [
    f"/project/subprojects/{id}/" for id in (1, 2, 3, 6, 7, 20, 38, 999)] + [
    # Survey row 16: R2's refs and Diffusion's identities.
    f"/diffusion/2/refs/{ref}/" for ref in ("feature", "v1", "nope")] + [
    f"/diffusion/identity/view/{id}/" for id in (1, 2, 3, 4, 5)] + [
    # Survey row 21: 404s, and the 403 of the pages for administrators.
    "/herald/webhook/view/1/", "/S1", "/mail/detail/1/", "/daemon/", "/config/",
    "/daemon/task/1/", "/config/settings/"]

# The survey's rows ported on 2026-12-09 and later, for every viewer.
LATER_SURVEY_PAGES = (DASHBOARD_PAGES + HERALD_CREATE_PAGES + FILE_TRANSFORM_PAGES
                      + DOCUMENT_PAGES + EMPTY_LIST_PAGES
                      + ["/diffusion/external/?id=0123456789ab"]
                      + DASHBOARD_VIEW_PAGES + COMMIT_LIST_PAGES
                      + ["/diffusion/2/clone/", "/diffusion/2/compare/"]
                      + APPLICATION_LIST_PAGES + ["/diffusion/lint/"]
                      + TYPEAHEAD_HELP_PAGES + COMPARE_PAGES + MANAGE_PAGES
                      + NOT_FOUND_PAGES + POLICY_EXCEPTION_PAGES + PROFILE_PAGES
                      + CATCH_ALL_PAGES)

# The small applications (2026-12-22): Conduit's method pages (without
# documentation pages; a search method's goes to PHP), an unstable, a
# deprecated and a frozen one, the call logs, and the applications' pages (Files' storage
# panel and Differential's policy edits go to PHP).
SMALL_APP_PAGES = [
    "/conduit/method/conduit.ping/", "/conduit/method/flag.edit/",
    "/conduit/method/differential.query/", "/conduit/method/differential.getrawdiff/",
    "/conduit/method/user.disable/", "/conduit/method/conduit.connect/",
    "/conduit/method/differential.revision.search/",
    "/conduit/log/query/viewer/", "/conduit/log/query/viewerdeprecated/",
    "/conduit/log/view/all/",
    "/applications/view/PhabricatorHeraldApplication/",
    "/applications/view/PhabricatorDiffusionApplication/",
    "/applications/view/PhabricatorCalendarApplication/",
    "/applications/view/PhabricatorConduitApplication/",
    "/applications/view/PhabricatorDifferentialApplication/",
    "/applications/view/PhabricatorFilesApplication/",
]

# Herald's webhooks (2026-12-22, `seed-dev-webhooks.py` on a copy: the
# development data has none): their pages with the recent requests (one
# highlighted) and timelines, a webhook which doesn't exist, the test and
# key dialogs as pages and the edit forms (policy exceptions for alice);
# `/herald/webhook/view/1/` is among `PROFILE_PAGES`.
WEBHOOK_PAGES = [f"/herald/webhook/view/{id}/" for id in (2, 3, 99)] + [
    "/herald/webhook/view/1/request/4/", "/herald/webhook/view/2/request/6/"] + [
    f"/herald/webhook/{page}/{id}/" for page in ("test", "key/view", "key/cycle", "edit")
    for id in (1, 2, 3)]

# The forms creating a space (2026-12-22; the development data has none:
# the default space's form) and its edit form without a space; only
# administrators may create spaces.
SPACE_EDIT_PAGES = ["/spaces/create/", "/spaces/edit/"]

# The daemons' pages (2026-12-22), for administrators: the console (its
# counts and lease times move with the daemons of the stack), a daemon
# and tasks: about a revision, a diff, a mail (no object) and one which
# doesn't exist.
DAEMON_PAGES = ["/daemon/", "/daemon/log/2900/", "/daemon/task/4346/",
                "/daemon/task/4250/", "/daemon/task/4629/", "/daemon/task/99999/"]

# The Herald rule editor: global rules (only administrators may edit
# them), new rules of each type, a rule depending on another (left to PHP).
HERALD_EDIT_PAGES = [f"/herald/edit/{rule}/" for rule in (
    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 17, 21, 23, 24, 25, 26, 27)] + [
    "/herald/edit/?content_type=differential&rule_type=global",
    "/herald/edit/?content_type=differential&rule_type=personal"]

# alice's personal rules and a new one (the global rule she may not edit,
# `/herald/edit/3/`, is among the policy exceptions).
HERALD_EDIT_ALICE_PAGES = [
    "/herald/edit/19/", "/herald/edit/28/",
    "/herald/edit/?content_type=differential&rule_type=personal"]

# Pages only administrators have: the people lists' approval queue.
ADMIN_PAGES = HERALD_EDIT_PAGES + DAEMON_PAGES + ["/people/query/approval/"] + [
    # The repository edit form (only administrators edit the stack's
    # repositories): its default page and Basics, a repository with a
    # callsign and short name, and a page Rust leaves to PHP.
    "/diffusion/edit/2/", "/diffusion/edit/2/page/basics/", "/diffusion/edit/1/",
    "/diffusion/edit/1/page/basics/", "/diffusion/edit/2/page/limits/",
    # Its Limits, Branches, Staging Area and Text Encoding pages, and
    # Policies, which Rust leaves to PHP.
    "/diffusion/edit/1/page/limits/", "/diffusion/edit/2/page/branches/",
    "/diffusion/edit/1/page/branches/", "/diffusion/edit/2/page/staging/",
    "/diffusion/edit/1/page/staging/", "/diffusion/edit/2/page/encoding/",
    "/diffusion/edit/1/page/encoding/", "/diffusion/edit/2/page/policies/",
    # The subtype dialog of the builtin project form, and the 404 of an
    # engine without subtypes.
    "/transactions/editengine/projects.project/subtype/default/",
    "/transactions/editengine/differential.revision/subtype/default/",
    # The dialogs of the forms' pages, as pages: the toggles, the save
    # dialog (already editable, or making the builtin form editable), the
    # order of the forms and of the fields, and the locks.
    "/transactions/editengine/differential.revision/disable/2/",
    "/transactions/editengine/differential.revision/defaultcreate/default/",
    "/transactions/editengine/files.file/defaultedit/default/",
    "/transactions/editengine/differential.revision/save/default/",
    "/transactions/editengine/files.file/save/default/",
    "/transactions/editengine/differential.revision/sort/create/",
    "/transactions/editengine/transactions.editengine.config/sort/edit/",
    "/transactions/editengine/differential.revision/reorder/2/",
    "/transactions/editengine/projects.project/reorder/default/",
    "/transactions/editengine/differential.revision/lock/default/",
    "/transactions/editengine/files.file/lock/default/"]

# Stories whose comment was edited or removed after PHP first rendered
# them (on a copy, through PHP's comment edit and remove controllers):
# PHP's feed shows the version its markup cache kept, whose key doesn't
# name the version; and the versions of D9144's comment edited twice
# (its timeline is among the revision pages).
EDITED_COMMENT_PAGES = [f"/feed/{key}/" for key in (
    "7707755237004696070", "7714659631387042461", "7714659628268299684",
    "7714659512760987403", "7714659733293228427", "7708036901180375565")] + [
    "/p/valentin/", "/transactions/history/PHID-XACT-DREV-ismkfrgp5zg7lgc/"]

# The pages Rust draws in the Phabricator style.
# Mail (2026-12-22): the inbox and outbox with a next page, and mails of
# alice's (Herald's encryption reasons, a rule, a commit) and admin's.
MAIL_PAGES = [
    "/mail/query/inbox/", "/mail/?after=1229", "/mail/query/inbox/?after=1229",
    "/mail/detail/1823/", "/mail/detail/1583/", "/mail/detail/625/", "/mail/detail/82/",
    "/mail/detail/71/", "/mail/detail/14/", "/mail/detail/27/",
    # (2026-12-20) Previous pages, and a cursor of a mail the viewer
    # can't see (PHP's policy exception for alice).
    "/mail/?before=1217", "/mail/?before=653", "/mail/query/outbox/?before=600",
    "/mail/?after=1800",
]

# Auth's administration pages (2026-12-20): the providers and their
# guidance, a provider (with a transaction), the messages, a message type
# without a stored message, the form of a new message, and 404s. Alice
# lacks "Can Manage Auth Providers": she gets the lists and PHP's
# refusals of the rest.
AUTH_PAGES = [
    "/auth/", "/auth/config/view/1/", "/auth/config/view/2/", "/auth/config/view/999/",
    "/auth/message/", "/auth/message/mail.login/", "/auth/message/auth.login/",
    "/auth/message/bogus/", "/auth/message/99/", "/auth/message/edit/",
    "/auth/message/edit/?messageKey=auth.welcome",
]

# Routes not ported before (2026-12-20, `wip/unported-routes`): the
# application policy forms (templates of revisions, repositories, projects,
# files, build plans and spaces; required applications whose view policy
# is static; Differential's custom policy) and the configuration panels,
# which answer 404; alice gets PHP's policy exceptions.
UNPORTED_ROUTE_PAGES = [
    f"/applications/edit/Phabricator{name}Application/" for name in (
        "Differential", "Diffusion", "Project", "Harbormaster", "Files", "Spaces", "Herald",
        "People", "Auth", "Applications", "Conduit", "NoSuch")] + [
    "/applications/panel/PhabricatorFilesApplication/storage/",
    "/applications/panel/PhabricatorSearchApplication/search/",
    "/applications/panel/PhabricatorSearchApplication/search/x/y/",
    "/applications/panel/PhabricatorFilesApplication/search/",
    "/applications/panel/PhabricatorDifferentialApplication/storage/",
    "/applications/panel/PhabricatorNoSuchApplication/storage/",
    # Creating users: the type choice and the three forms (403 for alice).
    "/people/create/", "/people/new/standard/", "/people/new/bot/", "/people/new/list/",
    "/people/new/bogus/",
]

# The pages of `wip/last-misc`: Differential's "Saved Queries", R2's URIs
# in the Phabricator style, the history of repositories with transactions,
# and Basics of a new repository with a fetch error (its notice and "Raw
# Error"). Basics of rVCT is left out: Rust's host has no `hg`, so PHP draws
# it.
LAST_MISC_PAGES = [
    "/differential/query/edit/", "/diffusion/2/uri/view/101/", "/diffusion/2/uri/view/102/",
    "/source/vct/manage/history/", "/source/fabrique-contract/manage/",
    "/source/fabrique-contract/manage/basics/", "/source/fabrique-contract/manage/history/",
    "/diffusion/2/manage/history/",
]

PHABRICATOR_PAGES = [
    "/differential/", "/differential/query/active/",
    "/differential/query/action-with-needs-changes/",
    "/differential/query/action-not-accepted/", "/differential/query/authored/",
    "/differential/query/all/", "/people/", "/people/query/active/", "/people/query/all/",
    "/project/", "/project/query/joined/", "/project/query/watching/",
    "/project/query/active/", "/project/query/all/", "/project/members/1/",
    "/project/members/2/", "/project/members/6/", "/project/members/7/",
    "/project/members/20/", "/project/profile/8/", "/project/profile/20/",
    "/project/profile/30/", "/project/profile/38/", "/project/profile/6/",
    "/project/profile/7/",
    # Projects with descriptions, and an administrator's profile.
    "/project/profile/1/", "/project/profile/2/", "/p/admin/",
    "/feed/", "/feed/query/all/", "/feed/query/projects/",
    "/p/florian/", "/p/emilio/", "/p/tmarble/", "/p/reviewbot/", "/", "/home/",
    # D51 has a custom policy which only alice passes.
    "/D51",
] + (REVISION_PAGES + OTHER_REVISION_PAGES + settings_pages("alice") + LIST_PAGES
     + HERALD_RULE_PAGES + DIFFUSION_PAGES + FILE_PAGES + REVISION_ADJACENT_PAGES
     + STORY_PAGES + REVISION_EDIT_PAGES + ["/differential/revision/edit/51/"]
     + CHANGESET_PAGES + TRANSCRIPT_LIST_PAGES + PROJECT_EDIT_PAGES + PROJECT_MANAGE_PAGES
     + SUBSCRIBER_LIST_PAGES + NEW_CHANGES_PAGES + ["/D51/new/"] + HARBORMASTER_PAGES
     + CHANGE_DETAIL_PAGES + FLAG_EDIT_PAGES + SUBSCRIBER_TRANSACTION_PAGES
     + HANDLE_PAGES + COMPARISON_PAGES + STACK_DIALOG_PAGES + HARBORMASTER_LIST_PAGES
     + FEED_STORY_PAGES + USER_REVISION_PAGES
     + COMMENT_DIALOG_PAGES
     + AUTHOR_PAGES
     + POLICY_EXPLAIN_PAGES
     + NOTIFICATION_CLEAR_PAGES
     + HELP_PAGES
     + READ_ONLY_PAGES
     + EDITED_COMMENT_PAGES
     + NOTEBOOK_PAGES
     + SURVEY_PAGES
     + LATER_SURVEY_PAGES
     + HERALD_EDIT_ALICE_PAGES
     + SMALL_APP_PAGES
     + WEBHOOK_PAGES + SPACE_EDIT_PAGES + MAIL_PAGES + AUTH_PAGES
     + UNPORTED_ROUTE_PAGES + LAST_MISC_PAGES)

# The GET variants of common pages real users hit which Rust handed to PHP
# when the fallback audit started (`rust/FALLBACK_AUDIT.md`, 2026-12-21):
# the pagers of the lists (`?after=`, `?before=`), parameters a builtin
# query ignores, the default query with parameters (PHP saves a query
# from them: a GET which writes, left to PHP), and the Ajax endpoints the
# pages call (hovercards, typeaheads, the notification menu, older
# timeline events), as alice: `--viewer-pages common <alice's phsid>`.
COMMON_PAGES = [
    "/differential/query/all/?after=9131", "/differential/query/all/?before=9131",
    "/differential/query/authored/?after=1", "/differential/query/all/?order=updated",
    "/differential/query/active/?x=1", "/differential/?order=updated",
    "/differential/?authors=alice",
    "/feed/?after=7714659684026051861", "/feed/query/all/?after=7714659684026051861",
    "/herald/transcript/?after=624", "/herald/transcript/query/all/?after=624",
    "/herald/query/all/?after=20", "/file/?after=98", "/file/query/all/?after=98",
    "/people/?after=42", "/people/query/all/?after=42", "/people/query/active/?after=42",
    "/project/query/all/?after=20", "/project/query/active/?order=name",
    "/notification/?after=13", "/notification/query/all/?after=13",
    "/diffusion/commit/query/all/?after=3", "/diffusion/query/all/?after=1",
    "/harbormaster/query/all/?after=1", "/dashboard/query/all/?after=1",
    "/conduit/log/?after=20000", "/conduit/log/query/all/?after=20000",
    "/herald/transcript/?before=624",
    "/D1?__ajax__=true", "/D1?large=true", "/D2?id=2",
    "/search/hovercard/?phids[]=PHID-DREV-edjtusnk22iepdwjfktk&__ajax__=true",
    "/search/hovercard/?phids[]=PHID-USER-smtgbo5evsea6efnaz7m&__ajax__=true",
    "/search/hovercard/?phids[]=PHID-PROJ-fw4ppopw3mj73juscyek&__ajax__=true",
    "/search/hovercard/?phids%5B0%5D=PHID-DREV-edjtusnk22iepdwjfktk"
    "&phids%5B1%5D=PHID-USER-smtgbo5evsea6efnaz7m&__ajax__=true",
    "/typeahead/class/PhabricatorSearchDatasource/?q=D1&raw=D1&__ajax__=true",
    "/typeahead/class/PhabricatorSearchDatasource/?q=alice&raw=alice&__ajax__=true",
    "/typeahead/class/DifferentialReviewerDatasource/?q=al&raw=al&__ajax__=true",
    "/typeahead/class/PhabricatorProjectDatasource/?q=bu&raw=bu&__ajax__=true",
    "/typeahead/class/PhabricatorPeopleDatasource/?q=bo&raw=bo&__ajax__=true",
    "/typeahead/class/PhabricatorMetaMTAMailableDatasource/?q=a&raw=a&__ajax__=true",
    "/notification/panel/?__ajax__=true",
    "/transactions/showolder/PHID-DREV-edjtusnk22iepdwjfktk/?__ajax__=true",
    "/differential/changeset/?ref=1&__ajax__=true",
    "/p/alice/?x=1", "/project/view/1/?x=1", "/H3?x=1", "/F1?x=1",
    "/diffusion/2/browse/master/?x=1", "/diffusion/2/history/master/?offset=1",
    "/diffusion/2/history/master/?offset=100",
    # `wip/common-fallbacks`: the cursor pages of the other lists, both
    # ways, with cursors which name objects of the dump.
    "/herald/query/all/?before=20", "/herald/query/active/?after=20",
    "/herald/transcript/query/all/?before=100",
    "/project/query/all/?before=20", "/project/query/active/?after=8",
    "/notification/?after=7710881926747863418",
    "/notification/query/all/?before=7707755249476607387",
    "/notification/query/unread/?after=7710881968825828876",
    "/diffusion/commit/query/all/?before=3", "/diffusion/commit/query/authored/?after=3",
    "/diffusion/query/all/?before=2",
    "/harbormaster/query/all/?after=2", "/harbormaster/query/all/?before=1",
    "/harbormaster/build/?after=2", "/harbormaster/build/query/all/?before=1",
    "/feed/?before=7714659652825233002", "/feed/query/all/?after=7714659652825233002",
    # Parameters a named query's page ignores (kept in the pager's links),
    # the default query built from parameters (PHP saves it: Rust saves the
    # same row), the revision page's `__ajax__` and `large`, and object
    # pages with parameters their controller doesn't read.
    "/differential/query/all/?order=updated&after=9131", "/herald/query/all/?x=1&after=20",
    "/people/query/all/?utm_source=mail",
    "/differential/?authors=bob&order=oldest",
    "/differential/?authors%5B%5D=alice&statuses=needs-review,accepted",
    "/differential/?responsibles=viewer()&order=updated",
    "/D1?large=true&id=1", "/project/profile/1/?x=1",
    # `wip/common-tail`: the revision page with parameters its controller
    # doesn't read (kept in the download link).
    "/D1?utm_source=bugzilla", "/D2?id=2&utm_medium=email", "/D3?x=1&large=true",
]

# `wip/fallback-tail`: cursors which name no object (PHP's "Query Errors"
# box), bucketed queries with cursors (the overflowing buckets warning),
# build plans paged by name, the spaces list, the default people query
# with parameters (PHP saves it: Rust saves the same row; the saved query's
# key follows from its parameters) and the saved query's page, and a
# directory's browse page with parameters its controller doesn't read.
# As alice: `--viewer-pages tail <phsid>`.
TAIL_PAGES = [
    "/notification/?after=13", "/notification/query/all/?before=13",
    "/dashboard/query/all/?after=1", "/dashboard/panel/query/all/?after=99999",
    "/project/query/all/?after=999999", "/people/?after=999999",
    "/differential/query/all/?after=999999", "/differential/?after=999999",
    "/herald/query/all/?after=99999", "/herald/transcript/?after=9999999",
    "/file/?after=999999", "/diffusion/commit/query/all/?after=999999",
    "/diffusion/query/all/?after=99999", "/feed/?before=12",
    "/harbormaster/query/all/?after=999999", "/harbormaster/build/?after=999999",
    "/harbormaster/plan/?after=999999", "/spaces/query/all/?after=1",
    "/differential/?after=54", "/differential/?before=7",
    "/differential/query/active/?after=9111", "/differential/query/active/?before=1",
    "/differential/query/action-not-accepted/?after=3",
    "/diffusion/commit/?after=101", "/diffusion/commit/query/active/?before=1",
    "/harbormaster/plan/", "/harbormaster/plan/query/all/",
    "/spaces/", "/spaces/query/all/", "/spaces/query/active/",
    "/people/?nameLike=al", "/people/query/4UREkl1lJjpf/",
    "/people/?usernames=alice,bob", "/people/?isAdmin=true&order=oldest",
    "/people/?username=alice", "/people/?isDisabled=false&isBot=",
    "/people/?utm_source=x", "/people/?isSystemAgent=1",
    "/people/?nameLike=a&after=40", "/people/query/4UREkl1lJjpf/?after=40",
    "/diffusion/2/browse/master/?grep=", "/diffusion/2/browse/master/dir/?utm_source=x",
]

# Timelines longer than PHP's first page (100 transactions), on a copy
# seeded by `seed-long-timelines.sh` once the other lists are compared: D2
# (alice sees the newest page, admin the events from his latest comment),
# H28 and build plan 1, with their "Show Older Changes" links. Their older
# pages are `rust/parity/ajax/long-timelines.json` (`ajax-compare.py`).
# As alice or admin: `--viewer-pages timelines <phsid>`.
TIMELINE_PAGES = ["/D2", "/H28", "/harbormaster/plan/1/"]

# The pages a logged-out visitor reads on a public install
# (`policy.allow-public`), once `seed-public-install.sh` made some objects
# public: objects whose policy is public, users, a project or no one, the
# lists, the home page and pages which require a login (PHP's login page).
ANONYMOUS_PAGES = [
    # The home page, the feed, profiles.
    "/", "/home/", "/feed/", "/feed/query/all/", "/p/alice/", "/p/bob/",
    # Revisions: public with a secure tag (D9113), with a restricted
    # reviewer (D9112: PHP's), with public reviewer projects; a custom
    # policy (D1) and `users` (D50): PHP's login page.
    "/D9112", "/D9113", "/D9114", "/D9120", "/D9130", "/D9140", "/D9150", "/D9161",
    "/D1", "/D50", "/D9113/new/", "/D9113?id=1",
    # Revision lists: "All Revisions" only.
    "/differential/", "/differential/query/all/", "/differential/query/active/",
    # Projects: public, `users` and visible to a project.
    "/project/", "/project/query/all/", "/project/query/active/", "/project/query/joined/",
    "/project/view/2/", "/project/profile/2/", "/project/view/8/", "/project/profile/9/",
    "/project/view/1/", "/project/view/3/", "/project/view/6/",
    # Files: a profile picture (visible to all), `users`, no one.
    "/F1", "/F5", "/F42", "/F44",
    # Herald rules.
    "/H3", "/H9",
    # Pages which require a login: PHP's login page.
    "/people/", "/settings/", "/notification/", "/flag/", "/conduit/",
    # Diffusion (`wip/logged-out-2`): R2 is public, rVCT and Fabrique
    # Contract are `users` (PHP's login page for the policy exception);
    # `--imported` adds R2's history and commits.
    "/diffusion/", "/diffusion/query/all/", "/diffusion/2/", "/diffusion/2/browse/master/",
    "/diffusion/2/browse/master/dir/", "/diffusion/2/history/master/",
    "/diffusion/2/branches/", "/diffusion/2/tags/", "/diffusion/commit/",
    "/diffusion/commit/query/all/", "/diffusion/commit/query/active/", "/diffusion/1/",
    "/source/fabrique-contract/", "/rVCT152e0f67805823d528a774e975b081de4f64d19a",
    # Projects' other pages and lists (`wip/logged-out-2`).
    "/project/profile/8/", "/project/view/9/", "/project/profile/3/",
    "/tag/secure-revision/",
]

# `wip/common-tail`: Diffusion's lists longer than a page, on a copy
# seeded by `seed-wide-refs.sh` once the other lists are compared: R2's
# tags and branches, and a directory of 130 files, with PHP's offset pager
# (`PHUIPagerView`). As alice: `--viewer-pages refs <phsid>`.
REF_PAGES = [
    "/diffusion/2/tags/", "/diffusion/2/tags/?offset=100", "/diffusion/2/tags/?offset=1",
    "/diffusion/2/branches/", "/diffusion/2/branches/?offset=100",
    "/diffusion/2/browse/wide/wide/", "/diffusion/2/browse/wide/wide/?offset=100",
    "/diffusion/2/browse/wide/wide/?offset=30", "/diffusion/2/browse/master/?offset=",
]

# `wip/diffusion-files`: Diffusion's files and changes, on a copy seeded by
# `seed-diffusion-files.sh` (R2's branch `files`) once the other lists are
# compared: each file at the branch's tip in the view of the engine PHP
# picks, older versions, the views of `?as=`, line ranges, blame, the
# `highlight` setting, the notices of `follow` and `renamed`, the raw
# file's redirect, and each path's change. Each visit stores the file (PHP
# and Rust alike): the file PHIDs and keys are named in order. As alice:
# `--viewer-pages diffusion-files <phsid>`, or `none` for a logged-out
# visitor of a public install (`seed-public-install.sh` first).
SEEDED_FILES = [
    "Makefile", "README", "README.md", "bin/blob.bin", "bin/large.bin", "crlf.txt",
    "data.json", "dir%20with%20space/a%20file.txt", "dir/b.txt", "doc.pdf", "doc.remarkup",
    "empty.txt", "images/icon.svg", "images/logo.png", "images/pixel.gif", "large.txt",
    "latin1.txt", "link", "list.json", "no-newline.c", "notebook.ipynb", "notes.txt",
    "odd/dollar%24%24sign.c", "odd/percent%2520.txt", "odd/semi%3B%3Bcolon.txt",
    "src/app.js", "src/index.php", "src/lib.rs", "src/main.c", "src/many.py",
    "src/page.html", "src/script.sh", "src/style.css", "src/tool.py",
]
SEEDED_FIRST = "42259b14f5694486357190bf4ff5662a03bde1bf"
DIFFUSION_FILE_PAGES = [
    f"/diffusion/2/{action}/files/{name}" for action in ("browse", "change")
    for name in SEEDED_FILES
] + [
    f"/diffusion/2/{action}/files/{name};{SEEDED_FIRST}" for action in ("browse", "change")
    for name in ("src/main.c", "notes.txt", "images/logo.png", "bin/blob.bin")
] + [
    f"/diffusion/2/browse/files/src/main.c{suffix}" for suffix in (
        "$3", "$2-5", "$5-2", "$1-9999", "?blame=off", "?as=hexdump", "?as=void",
        "?as=source", "?as=pdf", "?as=bogus", "?highlight=python", "?highlight=",
        "?follow=first", "?follow=created", "?renamed=src/old.c", "?view=raw",
        "?view=other", "?utm=1", "?offset=0", "?grep=", "?as=source&blame=off")
] + [
    "/diffusion/2/browse/files/notes.txt?as=source", "/diffusion/2/browse/files/notes.txt?as=pdf",
    "/diffusion/2/browse/files/notes.txt?as=hexdump", "/diffusion/2/browse/files/notes.txt?as=remarkup",
    "/diffusion/2/browse/files/notes.txt$2", "/diffusion/2/browse/files/images/logo.png?as=hexdump",
    "/diffusion/2/browse/files/images/logo.png?as=pdf", "/diffusion/2/browse/files/images/logo.png?as=void",
    "/diffusion/2/browse/files/large.txt$2", "/diffusion/2/browse/files/bin/large.bin?as=hexdump",
    "/diffusion/2/browse/files/notebook.ipynb?as=source", "/diffusion/2/browse/files/data.json$2-3",
    "/diffusion/2/browse/files/notebook.ipynb?as=json", "/diffusion/2/browse/files/README.md?as=remarkup",
    "/diffusion/2/browse/files/doc.remarkup?as=source",
    "/diffusion/2/browse/master/README", "/diffusion/2/browse/feature/dir/a.txt",
    "/diffusion/2/browse/master/README;d61f24fe3e14bb3307532a9bc02968d7462cb336",
    "/diffusion/2/change/master/README", "/diffusion/2/change/feature/dir/a.txt",
    "/diffusion/2/change/master/README;d61f24fe3e14bb3307532a9bc02968d7462cb336",
    "/diffusion/2/change/master/nonexistent", "/diffusion/2/change/master/README?x=1",
    # `wip/diffusion-files-2`: text encodings, JSON of floats and an empty
    # list (the branch `json`), `?before=` (left to PHP without R2's
    # imported history).
    "/diffusion/2/browse/files/latin1.txt?encode=ISO-8859-1",
    "/diffusion/2/browse/files/latin1.txt?encode=Windows-1252",
    "/diffusion/2/browse/files/latin1.txt?encode=SJIS",
    "/diffusion/2/browse/files/README?encode=ISO-8859-1",
    "/diffusion/2/browse/files/data.json?encode=Windows-1252",
    "/diffusion/2/browse/files/latin1.txt?as=json&encode=ISO-8859-1",
    "/diffusion/2/browse/json/floats.json", "/diffusion/2/browse/json/empty-list.json",
    "/diffusion/2/browse/json/floats.json?as=source", "/diffusion/2/change/json/floats.json",
    f"/diffusion/2/browse/files/README;{SEEDED_FIRST}?before={SEEDED_FIRST}",
    "/diffusion/2/browse/master/README?before=d61f24fe3e14bb3307532a9bc02968d7462cb336",
    # `wip/diffusion-tail`: histories and directories at a symbolic commit
    # (a hash, a branch, a tag: a tag's directory is PHP's, for its
    # properties), the links of commit pages.
    "/diffusion/2/history/master/;85948bd7ad4beca2df6fabad0d7f08b90365eff5",
    "/diffusion/2/history/master/dir/;59965686ade70d003a571d2352862b01b4c3c3b8",
    "/diffusion/2/history/master/README;d61f24fe3e14bb3307532a9bc02968d7462cb336",
    "/diffusion/2/history/feature/;v1", "/diffusion/2/history/master/dir/b.txt;v2",
    "/diffusion/2/history/master/;feature", "/diffusion/2/history/files/;json",
    "/diffusion/2/browse/master/;85948bd7ad4beca2df6fabad0d7f08b90365eff5",
    "/diffusion/2/browse/master/dir/;81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4",
    "/diffusion/2/browse/master/dir;59965686ade70d003a571d2352862b01b4c3c3b8",
    "/diffusion/2/browse/feature/;d61f24fe3e14bb3307532a9bc02968d7462cb336",
    "/diffusion/2/browse/master/;feature", f"/diffusion/2/browse/files/src/;{SEEDED_FIRST}",
    "/diffusion/2/browse/master/;v1",
    # The branches which contain a commit, the tags of a commit (none:
    # PHP's), and the comparisons PHP's links write with `?commit=`.
    "/diffusion/2/branches/master/;85948bd7ad4beca2df6fabad0d7f08b90365eff5",
    "/diffusion/2/branches/feature/;d61f24fe3e14bb3307532a9bc02968d7462cb336",
    "/diffusion/2/branches/master/README;v1", "/diffusion/2/tags/master/;v1",
    "/diffusion/2/tags/master/dir/;85948bd7ad4beca2df6fabad0d7f08b90365eff5",
    "/diffusion/2/tags/master/;81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4",
    "/diffusion/2/compare/?commit=85948bd7ad4beca2df6fabad0d7f08b90365eff5",
    "/diffusion/2/compare/?commit=v1",
]

# `wip/real-data`: the pages of the Mozilla sample `fallback-sweep.py` found
# Rust handing to PHP, once ported. As admin (projects 3-5 are visible to
# members of secure-revision only), alice or emilio: the changesets with a
# comment on the new side of a deleted file (PHP's TypeError page), the
# profile and members pages of the BMO security groups (a project policy),
# and the pages whose ghost inline comments need line maps (with
# `PAGE_COMPARE_RUST_FIRST=1` after `fallback-sweep.py --cold-caches`,
# Rust builds and caches them first). `wip/sweep-tail`: the administrators'
# lists (activity logs, edit engines, settings; 403 for others), Diffusion
# histories with commits not imported, commits still parsing, and the
# standalone pages of comparisons (`?ref=<id>/<vs>`). `wip/logged-out-4`:
# the transactions of project transcripts (`/herald/transcript/<id>/xactions/`).
REALDATA_PAGES = """
    /differential/changeset/?ref=91284 /differential/changeset/?ref=91285
    /differential/changeset/?ref=91286 /differential/changeset/?ref=91287
    /differential/changeset/?ref=91288 /differential/changeset/?ref=91289
    /differential/changeset/?ref=91290 /differential/changeset/?ref=91291
    /differential/changeset/?ref=91292 /differential/changeset/?ref=91293
    /differential/changeset/?ref=91294 /differential/changeset/?ref=91295
    /project/profile/3/ /project/profile/4/ /project/profile/5/ /project/members/3/
    /project/members/4/ /project/members/5/
""".split() + """
    /D9112?id=9114 /D9114 /D9114/new/ /D9115 /D9115/new/ /D9115?id=9120 /D9115?id=9121
    /D9116 /D9116/new/ /D9120?id=9130 /D9120?id=9131 /D9121?id=9133 /D9122 /D9122/new/
    /D9124 /D9124/new/ /D9124?id=9138 /D9125?id=9140 /D9126 /D9126/new/ /D9126?id=9142
    /D9126?id=9144 /D9126?vs=9142&id=9145 /D9127 /D9127/new/ /D9127?id=9147
    /D9127?id=9148 /D9127?id=9149 /D9127?id=9150 /D9128 /D9128/new/ /D9128?id=9153
    /D9128?id=9154 /D9128?id=9155 /D9128?id=9156 /D9131 /D9131/new/ /D9131?id=9160
    /D9131?id=9161 /D9131?id=9162 /D9131?id=9163 /D9131?id=9164 /D9131?vs=9160&id=9165
    /D9132 /D9132/new/ /D9132?id=9166 /D9132?id=9167 /D9132?id=9169 /D9132?id=9170
    /D9132?vs=9166&id=9171 /D9133 /D9133/new/ /D9133?id=9172 /D9133?id=9173
    /D9133?id=9174 /D9133?vs=9172&id=9175 /D9134 /D9134/new/ /D9134?id=9176
    /D9134?id=9178 /D9134?vs=9176&id=9179 /D9139 /D9139/new/ /D9139?id=9185
    /D9139?id=9186 /D9139?id=9187 /D9139?id=9188 /D9139?id=9189 /D9139?vs=9185&id=9190
    /D9140 /D9140/new/ /D9140?id=9191 /D9140?id=9192 /D9140?id=9193 /D9140?id=9194
    /D9140?vs=9191&id=9195 /D9143 /D9143/new/ /D9145 /D9145/new/ /D9145?id=9203 /D9146
    /D9146/new/ /D9146?id=9205 /D9146?id=9206 /D9146?vs=9205&id=9207 /D9147 /D9147/new/
    /D9147?id=9208 /D9147?id=9209 /D9147?vs=9208&id=9210 /D9148 /D9148/new/
    /D9148?id=9211 /D9148?id=9212 /D9148?id=9213 /D9148?id=9214 /D9148?vs=9211&id=9215
    /D9149 /D9149/new/ /D9149?id=9216 /D9149?id=9217 /D9149?vs=9216&id=9218 /D9151
    /D9151/new/ /D9153 /D9153/new/ /D9153?id=9223 /D9153?id=9224 /D9153?vs=9223&id=9225
    /D9155 /D9155/new/ /D9155?id=9227 /D9155?id=9228 /D9155?id=9229
    /D9155?vs=9227&id=9230 /D9156 /D9156/new/ /D9156?id=9231 /D9156?id=9232
    /D9156?vs=9231&id=9233 /D9157 /D9157/new/ /D9157?id=9234 /D9157?id=9235
    /D9157?id=9236 /D9157?id=9237 /D9157?vs=9234&id=9238 /D9158 /D9158/new/ /D9161
    /D9161/new/ /D9161?id=9246 /D9161?id=9247 /D9161?id=9248
    /differential/changeset/?ref=91133 /differential/changeset/?ref=91134
    /differential/changeset/?ref=91136 /differential/changeset/?ref=91161
    /differential/changeset/?ref=91174 /differential/changeset/?ref=91175
    /differential/changeset/?ref=91180 /differential/changeset/?ref=91181
    /differential/changeset/?ref=91182 /differential/changeset/?ref=91183
    /differential/changeset/?ref=91188 /differential/changeset/?ref=91189
    /differential/changeset/?ref=91190 /differential/changeset/?ref=91191
    /differential/changeset/?ref=91193 /differential/changeset/?ref=91194
    /differential/changeset/?ref=91207 /differential/changeset/?ref=91268
    /differential/changeset/?ref=91270 /differential/changeset/?ref=91275
    /differential/changeset/?ref=91276 /differential/changeset/?ref=91282
    /differential/changeset/?ref=91296 /differential/changeset/?ref=91299
    /differential/changeset/?ref=91304 /differential/changeset/?ref=91305
    /differential/changeset/?ref=91318 /differential/changeset/?ref=91322
    /differential/changeset/?ref=91324 /differential/changeset/?ref=91331
    /differential/changeset/?ref=91335 /differential/changeset/?ref=91339
    /differential/changeset/?ref=91343 /differential/changeset/?ref=91347
    /differential/changeset/?ref=91353 /differential/changeset/?ref=91355
    /differential/changeset/?ref=91357 /differential/changeset/?ref=91359
    /differential/changeset/?ref=91361 /differential/changeset/?ref=91373
    /differential/changeset/?ref=91374 /differential/changeset/?ref=91377
    /differential/changeset/?ref=91378 /differential/changeset/?ref=91381
    /differential/changeset/?ref=91382 /differential/changeset/?ref=91385
    /differential/changeset/?ref=91386 /differential/changeset/?ref=91390
    /differential/changeset/?ref=91391 /differential/changeset/?ref=91392
    /differential/changeset/?ref=91395 /differential/changeset/?ref=91396
    /differential/changeset/?ref=91397 /differential/changeset/?ref=91401
    /differential/changeset/?ref=91411 /differential/changeset/?ref=91431
    /differential/changeset/?ref=91441 /differential/changeset/?ref=91452
    /differential/changeset/?ref=91460 /differential/changeset/?ref=91461
    /differential/changeset/?ref=91464 /differential/changeset/?ref=91467
    /differential/changeset/?ref=91468 /differential/changeset/?ref=91472
    /differential/changeset/?ref=91477 /differential/changeset/?ref=91480
    /differential/changeset/?ref=91481 /differential/changeset/?ref=91484
    /differential/changeset/?ref=91511 /differential/changeset/?ref=91513
    /differential/changeset/?ref=91514 /differential/changeset/?ref=91516
    /differential/changeset/?ref=91528 /differential/changeset/?ref=91529
    /differential/changeset/?ref=91536 /differential/changeset/?ref=91539
    /differential/changeset/?ref=91540 /differential/changeset/?ref=91547
    /differential/changeset/?ref=91550 /differential/changeset/?ref=91551
    /differential/changeset/?ref=91558 /differential/changeset/?ref=91561
    /differential/changeset/?ref=91562 /differential/changeset/?ref=91564
    /differential/changeset/?ref=91565 /differential/changeset/?ref=91567
    /differential/changeset/?ref=91568 /differential/changeset/?ref=91570
    /differential/changeset/?ref=91571 /differential/changeset/?ref=91573
    /differential/changeset/?ref=91576 /differential/changeset/?ref=91577
    /differential/changeset/?ref=91589 /differential/changeset/?ref=91596
    /differential/changeset/?ref=91597 /differential/changeset/?ref=91601
    /differential/changeset/?ref=91602 /differential/changeset/?ref=91606
    /differential/changeset/?ref=91608 /differential/changeset/?ref=91610
    /differential/changeset/?ref=91611 /differential/changeset/?ref=91612
    /differential/changeset/?ref=91613 /differential/changeset/?ref=91614
    /differential/changeset/?ref=91616 /differential/changeset/?ref=91618
    /differential/changeset/?ref=91620 /differential/changeset/?ref=91622
    /differential/changeset/?ref=91624 /differential/changeset/?ref=91625
    /differential/changeset/?ref=91626 /differential/changeset/?ref=91633
    /differential/changeset/?ref=91637 /differential/changeset/?ref=91683
    /differential/changeset/?ref=91685 /differential/changeset/?ref=91688
    /differential/changeset/?ref=91694 /differential/changeset/?ref=91698
    /differential/changeset/?ref=91699 /differential/changeset/?ref=91700
    /differential/changeset/?ref=91702 /differential/changeset/?ref=91706
    /differential/changeset/?ref=91707 /differential/changeset/?ref=91708
    /differential/changeset/?ref=91710 /differential/changeset/?ref=91714
    /differential/changeset/?ref=91716 /differential/changeset/?ref=91718
    /differential/changeset/?ref=91722 /differential/changeset/?ref=91725
    /differential/changeset/?ref=91730 /differential/changeset/?ref=91733
    /differential/changeset/?ref=91750 /differential/changeset/?ref=91755
    /differential/changeset/?ref=91758 /differential/changeset/?ref=91772
    /differential/changeset/?ref=91778 /differential/changeset/?ref=91781
    /differential/changeset/?ref=91792 /differential/changeset/?ref=91793
    /differential/changeset/?ref=91806 /differential/changeset/?ref=91821
    /differential/changeset/?ref=91822 /differential/changeset/?ref=91837
    /differential/changeset/?ref=91838 /differential/changeset/?ref=91853
    /differential/changeset/?ref=91854 /differential/changeset/?ref=91889
    /differential/changeset/?ref=91894 /differential/changeset/?ref=91941
    /differential/changeset/?ref=91964 /differential/changeset/?ref=91987
    /differential/changeset/?ref=92008
""".split() + """
    /people/logs/ /people/logs/query/all/ /people/logs/58/ /people/logs/61/
    /transactions/editengine/ /transactions/editengine/query/all/ /settings/
    /diffusion/2/history/ /diffusion/2/history/master/
    /R2:81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4
    /diffusion/2/commit/20fb56cd8ff000f2f791dc647906b4c5a9bef267/
""".split() + """
    /differential/changeset/?ref=91139/91132
    /differential/changeset/?ref=91144/91137
    /differential/changeset/?ref=91159/91151
    /differential/changeset/?ref=91190/91164
    /differential/changeset/?ref=91206/91195
    /differential/changeset/?ref=91213/91200
    /differential/changeset/?ref=91218/91205
    /differential/changeset/?ref=91245/91223
    /differential/changeset/?ref=91250/91228
    /differential/changeset/?ref=91278/91274
    /differential/changeset/?ref=91291/91285
    /differential/changeset/?ref=91307/91296
    /differential/changeset/?ref=91312/91301
    /differential/changeset/?ref=91317/91306
    /differential/changeset/?ref=91348/91328
    /differential/changeset/?ref=91395/91373
    /differential/changeset/?ref=91452/91401
    /differential/changeset/?ref=91457/91406
    /differential/changeset/?ref=91482/91469
    /differential/changeset/?ref=91500/91497
    /differential/changeset/?ref=91562/91514
    /differential/changeset/?ref=91582/91580
    /differential/changeset/?ref=91602/91592
    /differential/changeset/?ref=91613/91611
    /differential/changeset/?ref=91634/91629
    /differential/changeset/?ref=91688/91683
    /differential/changeset/?ref=91721/91697
    /differential/changeset/?ref=91761/91728
    /differential/changeset/?ref=91778/91733
    /differential/changeset/?ref=91842/91783
    /differential/changeset/?ref=91849/91788
    /differential/changeset/?ref=91854/91793
    /differential/changeset/?ref=91891/91859
    /differential/changeset/?ref=91896/91864
    /differential/changeset/?ref=91901/91869
    /differential/changeset/?ref=91906/91874
    /differential/changeset/?ref=91911/91879
    /differential/changeset/?ref=91916/91884
    /differential/changeset/?ref=91990/91924
    /differential/changeset/?ref=92003/91929
    /differential/changeset/?ref=91140/-1 /differential/changeset/?ref=91612/-1
""".split() + """
    /herald/transcript/179/xactions/ /herald/transcript/180/xactions/
    /herald/transcript/181/xactions/ /herald/transcript/182/xactions/
    /herald/transcript/183/xactions/ /herald/transcript/184/xactions/
    /herald/transcript/185/xactions/ /herald/transcript/186/xactions/
    /herald/transcript/187/xactions/ /herald/transcript/188/xactions/
    /herald/transcript/189/xactions/ /herald/transcript/190/xactions/
    /herald/transcript/191/xactions/ /herald/transcript/192/xactions/
    /herald/transcript/193/xactions/ /herald/transcript/194/xactions/
    /herald/transcript/195/xactions/ /herald/transcript/196/xactions/
    /herald/transcript/197/xactions/ /herald/transcript/198/xactions/
    /herald/transcript/199/xactions/ /herald/transcript/200/xactions/
    /herald/transcript/201/xactions/ /herald/transcript/202/xactions/
    /herald/transcript/203/xactions/ /herald/transcript/204/xactions/
    /herald/transcript/205/xactions/ /herald/transcript/206/xactions/
    /herald/transcript/207/xactions/ /herald/transcript/208/xactions/
    /herald/transcript/209/xactions/
""".split()

# The same sample's revision pages with `?id=`, `?vs=` and `/new/` as a
# logged-out visitor, after `seed-public-install.sh`:
# `--viewer-pages realdata-anonymous [<A/token>]`. D9115's differ as its
# pages do for users (its comment's emoji is "?" in the dump, PHP draws its
# markup cache).
REALDATA_ANONYMOUS_PAGES = """
    /D9114?id=9117 /D9115?id=9119 /D9115?id=9120 /D9115?id=9121 /D9116?id=9123
    /D9117?id=9125 /D9117?id=9126 /D9120?id=9130 /D9120?id=9131 /D9121?id=9133
    /D9122?id=9135 /D9124?id=9138 /D9126?id=9142 /D9126?id=9143 /D9126?id=9144
    /D9127?id=9146 /D9127?id=9147 /D9127?id=9148 /D9127?id=9149 /D9127?id=9150
    /D9128?id=9152 /D9128?id=9153 /D9128?id=9154 /D9128?id=9155 /D9128?id=9156
    /D9131?id=9160 /D9131?id=9161 /D9131?id=9162 /D9131?id=9163 /D9131?id=9164
    /D9132?id=9166 /D9132?id=9167 /D9132?id=9168 /D9132?id=9169 /D9132?id=9170
    /D9133?id=9172 /D9133?id=9173 /D9133?id=9174 /D9134?id=9176 /D9134?id=9177
    /D9134?id=9178 /D9137?id=9182 /D9139?id=9185 /D9139?id=9186 /D9139?id=9187
    /D9139?id=9188 /D9139?id=9189 /D9140?id=9191 /D9140?id=9192 /D9140?id=9193
    /D9140?id=9194 /D9141?id=9196 /D9143?id=9199 /D9145?id=9202 /D9145?id=9203
    /D9146?id=9205 /D9146?id=9206 /D9147?id=9208 /D9147?id=9209 /D9148?id=9211
    /D9148?id=9212 /D9148?id=9213 /D9148?id=9214 /D9149?id=9216 /D9149?id=9217
    /D9151?id=9220 /D9153?id=9223 /D9153?id=9224 /D9155?id=9227 /D9155?id=9228
    /D9155?id=9229 /D9156?id=9231 /D9156?id=9232 /D9157?id=9234 /D9157?id=9235
    /D9157?id=9236 /D9157?id=9237 /D9158?id=9239 /D9160?id=9242 /D9160?id=9243
    /D9161?id=9245 /D9161?id=9246 /D9161?id=9247 /D9161?id=9248 /D9114?vs=9117&id=9118
    /D9115?vs=9119&id=9122 /D9116?vs=9123&id=9124 /D9117?vs=9125&id=9127
    /D9120?vs=9130&id=9132 /D9121?vs=9133&id=9134 /D9122?vs=9135&id=9136
    /D9124?vs=9138&id=9139 /D9126?vs=9142&id=9145 /D9127?vs=9146&id=9151
    /D9128?vs=9152&id=9157 /D9131?vs=9160&id=9165 /D9132?vs=9166&id=9171
    /D9133?vs=9172&id=9175 /D9134?vs=9176&id=9179 /D9137?vs=9182&id=9183
    /D9139?vs=9185&id=9190 /D9140?vs=9191&id=9195 /D9141?vs=9196&id=9197
    /D9143?vs=9199&id=9200 /D9145?vs=9202&id=9204 /D9146?vs=9205&id=9207
    /D9147?vs=9208&id=9210 /D9148?vs=9211&id=9215 /D9149?vs=9216&id=9218
    /D9151?vs=9220&id=9221 /D9153?vs=9223&id=9225 /D9155?vs=9227&id=9230
    /D9156?vs=9231&id=9233 /D9157?vs=9234&id=9238 /D9158?vs=9239&id=9240
    /D9160?vs=9242&id=9244 /D9161?vs=9245&id=9249 /D1/new/ /D2/new/ /D3/new/ /D4/new/
    /D5/new/ /D6/new/ /D7/new/ /D50/new/ /D51/new/ /D52/new/ /D53/new/ /D54/new/
    /D9101/new/ /D9102/new/ /D9103/new/ /D9104/new/ /D9111/new/ /D9113/new/ /D9114/new/
    /D9115/new/ /D9116/new/ /D9117/new/ /D9118/new/ /D9119/new/ /D9120/new/ /D9121/new/
    /D9122/new/ /D9123/new/ /D9124/new/ /D9126/new/ /D9127/new/ /D9128/new/ /D9129/new/
    /D9130/new/ /D9131/new/ /D9132/new/ /D9133/new/ /D9134/new/ /D9135/new/ /D9136/new/
    /D9137/new/ /D9138/new/ /D9139/new/ /D9140/new/ /D9141/new/ /D9142/new/ /D9143/new/
    /D9144/new/ /D9145/new/ /D9146/new/ /D9147/new/ /D9148/new/ /D9149/new/ /D9150/new/
    /D9151/new/ /D9152/new/ /D9153/new/ /D9154/new/ /D9155/new/ /D9156/new/ /D9157/new/
    /D9158/new/ /D9159/new/ /D9160/new/ /D9161/new/
""".split()

# The pages of `wip/logged-out-3` as a logged-out visitor, after
# `seed-public-install.sh` (part of `realdata-anonymous`): standalone
# changesets and diffs, project manage, profile and subproject pages,
# revision inline lists, file info redirects, the restricted reviewers of
# D9112 and D9125, and PHP's login page for what it shows only to users
# (feed stories, people's commits, Herald transcripts, project members,
# mail, identities); then those of `wip/logged-out-4`: PHP's 404s and
# unhandled exceptions of changesets, raw files, comparisons, diffs and
# buildables, the application lists (the builtin queries of logged-in
# viewers are 404s) and the login page of comment histories.
VISITOR_PAGES = """
    /D9112 /D9112?id=9114 /D9112/new/ /D9125 /differential/changeset/?ref=91224
    /differential/changeset/?ref=91450 /differential/changeset/?ref=91589
    /differential/changeset/?ref=91613 /differential/changeset/?ref=91624
    /differential/changeset/?ref=91733 /differential/changeset/?ref=91741
    /differential/changeset/?ref=91786 /differential/changeset/?ref=91921
    /differential/changeset/?ref=91962 /differential/diff/9003/ /differential/diff/954/
    /differential/revision/paths/50/ /differential/revision/paths/51/
    /differential/revision/paths/52/ /differential/revision/paths/53/
    /differential/revision/paths/6/ /differential/revision/paths/7/
    /differential/revision/paths/9155/ /differential/revision/paths/9156/
    /differential/revision/paths/9157/ /differential/revision/paths/9158/
    /differential/revision/paths/9159/ /differential/revision/paths/9160/
    /diffusion/2/manage/ /diffusion/identity/ /F46 /F53 /feed/7707755231825217349/
    /feed/7710881968825828876/ /feed/7714659477333444900/ /feed/7714659481726231595/
    /feed/7714659488404203011/ /feed/7714659551332944156/ /feed/7714659561142864412/
    /feed/7714659585038023575/ /feed/7714659649521414092/ /feed/7714659653348532975/
    /feed/7714659679852477639/ /feed/7714659707703349157/
    /file/info/PHID-FILE-jatdmjztrkswwvsdnqrv/ /herald/transcript/
    /herald/transcript/672/ /herald/transcript/681/ /herald/transcript/682/
    /herald/transcript/683/ /herald/transcript/698/ /herald/transcript/702/
    /herald/transcript/707/ /herald/transcript/708/ /herald/transcript/709/
    /herald/transcript/718/ /herald/transcript/721/ /herald/transcript/722/ /mail/
    /people/ /people/commits/10/ /people/commits/11/ /people/commits/6/
    /people/commits/61/ /people/commits/62/ /people/commits/63/ /people/commits/64/
    /people/commits/65/ /people/commits/66/ /people/commits/7/ /people/commits/8/
    /people/commits/9/ /people/logs/ /people/query/all/ /project/manage/1/
    /project/manage/14/ /project/manage/2/ /project/manage/21/ /project/manage/3/
    /project/manage/4/ /project/manage/5/ /project/members/25/ /project/members/26/
    /project/members/28/ /project/members/38/ /project/members/5/ /project/members/8/
    /project/profile/1/ /project/profile/2/ /project/profile/3/ /project/profile/4/
    /project/profile/5/ /project/subprojects/1/ /project/subprojects/2/
    /project/subprojects/23/ /project/subprojects/3/ /project/subprojects/34/
    /project/subprojects/8/ /project/view/1/ /project/view/2/ /project/view/3/
    /project/view/4/ /project/view/5/ /tag/secure-revision/
""".split() + """
    /differential/query/active/ /differential/query/authored/ /herald/
    /herald/query/all/ /file/ /file/query/all/ /flag/ /harbormaster/ /harbormaster/plan/
    /dashboard/ /applications/ /conduit/ /transactions/editengine/ /differential/diff/1/
    /differential/diff/2/ /differential/diff/3/ /differential/diff/4/
    /differential/diff/5/ /differential/diff/6/ /differential/diff/7/
    /differential/diff/940/ /differential/diff/950/ /differential/diff/951/
    /differential/diff/952/ /differential/diff/953/ /differential/diff/9001/
    /differential/diff/9102/ /differential/diff/9103/ /differential/diff/9105/
    /differential/diff/9106/ /differential/diff/9112/ /differential/changeset/?ref=1
    /differential/changeset/?ref=2 /differential/changeset/?ref=3
    /differential/changeset/?ref=4 /differential/changeset/?ref=5
    /differential/changeset/?ref=6 /differential/changeset/?ref=7
    /differential/changeset/?ref=8 /differential/changeset/?ref=9
    /differential/changeset/?ref=10 /differential/changeset/?ref=11
    /differential/changeset/?ref=12 /differential/changeset/?ref=13
    /differential/changeset/?ref=14 /differential/changeset/?ref=15
    /differential/changeset/?ref=16 /differential/changeset/?ref=17
    /differential/changeset/?ref=18 /differential/changeset/?ref=19
    /differential/changeset/?ref=20 /differential/changeset/?ref=21
    /differential/changeset/?ref=22 /differential/changeset/?ref=90011
    /differential/changeset/?ref=90012 /differential/changeset/?ref=90021
    /differential/changeset/?ref=90031 /differential/changeset/?ref=91011
    /differential/changeset/?ref=91021 /differential/changeset/?ref=91031
    /differential/changeset/?ref=91041 /differential/changeset/?ref=91051
    /differential/changeset/?ref=91061 /differential/changeset/?ref=91111
    /differential/changeset/?ref=91121 /differential/changeset/?ref=91131
    /differential/changeset/?ref=91284 /differential/changeset/?ref=91285
    /differential/changeset/?ref=91286 /differential/changeset/?ref=91287
    /differential/changeset/?ref=91288 /differential/changeset/?ref=91289
    /differential/changeset/?ref=91290 /differential/changeset/?ref=91291
    /differential/changeset/?ref=91292 /differential/changeset/?ref=91293
    /differential/changeset/?ref=91294 /differential/changeset/?ref=91295 /B1 /B2
    /transactions/history/PHID-XACT-DREV-7gfzpgtdblw5oh6/
    /transactions/history/PHID-XACT-DREV-s45lwryo7wo7vmq/
    /differential/changeset/?ref=91290/91284 /differential/changeset/?ref=91291/91285
    /differential/changeset/?ref=91292/91286 /differential/changeset/?ref=91293/91287
    /differential/changeset/?ref=91294/91288 /differential/changeset/?ref=91295/91289
    /differential/changeset/?view=old&ref=1 /differential/changeset/?view=new&ref=1
    /differential/changeset/?view=new&ref=2 /differential/changeset/?view=old&ref=3
    /differential/changeset/?view=new&ref=3 /differential/changeset/?view=old&ref=4
    /differential/changeset/?view=new&ref=4 /differential/changeset/?view=old&ref=5
    /differential/changeset/?view=new&ref=5 /differential/changeset/?view=old&ref=6
    /differential/changeset/?view=new&ref=6 /differential/changeset/?view=old&ref=7
    /differential/changeset/?view=new&ref=7 /differential/changeset/?view=old&ref=8
    /differential/changeset/?view=new&ref=8 /differential/changeset/?view=old&ref=9
    /differential/changeset/?view=new&ref=9 /differential/changeset/?view=new&ref=10
    /differential/changeset/?view=old&ref=11 /differential/changeset/?view=new&ref=11
    /differential/changeset/?view=old&ref=12 /differential/changeset/?view=new&ref=12
    /differential/changeset/?view=old&ref=13 /differential/changeset/?view=new&ref=13
    /differential/changeset/?view=old&ref=14 /differential/changeset/?view=old&ref=15
    /differential/changeset/?view=new&ref=15 /differential/changeset/?view=old&ref=16
    /differential/changeset/?view=new&ref=16 /differential/changeset/?view=new&ref=17
    /differential/changeset/?view=new&ref=18 /differential/changeset/?view=old&ref=19
    /differential/changeset/?view=new&ref=19 /differential/changeset/?view=old&ref=20
    /differential/changeset/?view=new&ref=20 /differential/changeset/?view=old&ref=21
    /differential/changeset/?view=new&ref=21 /differential/changeset/?view=old&ref=22
    /differential/changeset/?view=new&ref=22 /differential/changeset/?view=old&ref=90011
    /differential/changeset/?view=new&ref=90011
    /differential/changeset/?view=new&ref=90012
    /differential/changeset/?view=old&ref=90021
    /differential/changeset/?view=new&ref=90021
    /differential/changeset/?view=old&ref=90031
    /differential/changeset/?view=new&ref=90031
    /differential/changeset/?view=old&ref=91011
    /differential/changeset/?view=new&ref=91011
    /differential/changeset/?view=old&ref=91021
    /differential/changeset/?view=new&ref=91021
    /differential/changeset/?view=old&ref=91031
    /differential/changeset/?view=new&ref=91031
    /differential/changeset/?view=old&ref=91041
    /differential/changeset/?view=new&ref=91041
    /differential/changeset/?view=old&ref=91051
    /differential/changeset/?view=new&ref=91051
    /differential/changeset/?view=old&ref=91061
    /differential/changeset/?view=new&ref=91061
    /differential/changeset/?view=old&ref=91111
    /differential/changeset/?view=new&ref=91111
    /differential/changeset/?view=old&ref=91121
    /differential/changeset/?view=new&ref=91121
    /differential/changeset/?view=old&ref=91131
    /differential/changeset/?view=new&ref=91131
    /file/query/authored/ /herald/query/authored/ /dashboard/query/authored/
    /project/query/joined/ /project/query/watching/ /diffusion/commit/query/active/
    /diffusion/commit/query/authored/ /diffusion/commit/query/audited/
    /differential/query/action-with-needs-changes/
    /differential/query/action-not-accepted/ /feed/query/projects/
""".split()

# The users of the sample, whose profiles link their review queue
# (`/differential/?responsiblePHIDs[0]=…`), their projects
# (`/project/?member=…`) and their "Manage" page: `wip/logged-out-5`
# draws them for logged-out visitors (queries saved as PHP saves them).
SAMPLE_USERS = """
    PHID-USER-2wl62w2vw6j2caiw7ok7 PHID-USER-3g2kq3neiuzb4ldrbvof
    PHID-USER-3ibzz27ppp2udrcwduzg PHID-USER-3ucy5iajyhcclu5bwjaw
    PHID-USER-56vhtin2imoezgfoafoj PHID-USER-5fhrwkaff4cbtd44svtw
    PHID-USER-5m4udx336jysxfinojss PHID-USER-5v55agd5rv4srfqinp5g
    PHID-USER-5waexigjh6osuwktofx7 PHID-USER-5yh4sustcqahibdapjrn
    PHID-USER-655d7hysnautq27ki4df PHID-USER-6lwqsnjuus22hfnlcsab
    PHID-USER-74pahl43zx45wcxxmpmc PHID-USER-76piaebpqirkseojy5wa
    PHID-USER-7e6dibwhy52icx7icf4u PHID-USER-7j5gfspzxry7vmz6q7n4
    PHID-USER-7rvjynxtyilbayx2zjgt PHID-USER-aiz4hjhx5q42oijoincd
    PHID-USER-any5lra6nkivgnfw2p5u PHID-USER-au5ul46vgfzwdrppebg4
    PHID-USER-bohtbnsmgxqe5umqcfcw PHID-USER-cgdjdfg3a4ml4xxxyi7h
    PHID-USER-cqdhzix2gdrkegxqxk7e PHID-USER-dblsgaqinvtotfwmtxyj
    PHID-USER-dfwv6iqoo6x3njc4johl PHID-USER-e3xedcqtjf7u4wch54wo
    PHID-USER-e3xwi7eoywow7ipl4ivj PHID-USER-eoin2sdgfblpmoxlf2qe
    PHID-USER-f5dwwixierfliiwr22pf PHID-USER-fbau7cb66alxfkmbzbkh
    PHID-USER-fif5kbialmk5jf3cg56r PHID-USER-fprow4zvojjdqzkumdnp
    PHID-USER-fxgukikorsldfe4elsiv PHID-USER-gjsswwcaxvzc2p3qhkkk
    PHID-USER-grrtggury77tasrlhghw PHID-USER-h4aqihzqsnytz7nsegsr
    PHID-USER-h7jlzfll5zr4tna2dcju PHID-USER-hilo7jew6nspuabtc4d5
    PHID-USER-htw4vold6mq46rudnm43 PHID-USER-iub7lauvhf2rhjup4msp
    PHID-USER-ivblwkn7s53wzsrxw5rz PHID-USER-ivdcvl2hrb4thyf2baed
    PHID-USER-jhr2xmsrwr3pczuu2b6p PHID-USER-jkudhyp5nqgqgqe2f2d2
    PHID-USER-kc2yvi5y6br2shvv3c44 PHID-USER-kt4yrzahq5gfksa6ubo5
    PHID-USER-kxlbw73w3gsykpyegwne PHID-USER-lfia6en3qduckqnil6p7
    PHID-USER-lsbq3b33gcbkdwuthkdp PHID-USER-ltvxekknz2suvalqauf6
    PHID-USER-mkhsjy3z67uuih4trfcs PHID-USER-mlu3j2gd5ikvupistm2c
    PHID-USER-mn32c2jec6enrvm3c3pm PHID-USER-mockit22mov4ia7e5fbz
    PHID-USER-mwlkcksxqmp3afnwzmo2 PHID-USER-ndic5hqwau2hf52k56my
    PHID-USER-nlb2mzzoecbx664q7cur PHID-USER-nstjtwjtvuiykafczolg
    PHID-USER-nyjf6z76bwygd5aki2kh PHID-USER-oqf26aifqpk7nzcvsy75
    PHID-USER-orb3njcr2xtx76taemai PHID-USER-os4cfnzc4ipy73yai4a4
    PHID-USER-oysstoyazxpqjkckesqg PHID-USER-p2ejxxxls4jnndhjs4qb
    PHID-USER-pqrura4qgwvlp2kwlwx5 PHID-USER-q47q7yf6v6vz3uuzglhr
    PHID-USER-qbdooesefsjpfiwuxtdu PHID-USER-qo6hffberaksfqif7bis
    PHID-USER-qtho2qargwhzuh5wzjaj PHID-USER-r3qk5w5q3cmfqcd3rq72
    PHID-USER-s2yymgitjbw5nolcvldg PHID-USER-sb3xlkb7oriyzc6ikhsp
    PHID-USER-smtgbo5evsea6efnaz7m PHID-USER-tbd4zlc3s75dwzssmmm2
    PHID-USER-umwveyfi36lvnwlcz4lv PHID-USER-utlzagkd5frtc7a4dx7i
    PHID-USER-uvkfdu47q6ipynu4p2ue PHID-USER-uxah5d65cmisb4docwkx
    PHID-USER-viicfay33brqe5s2vrwp PHID-USER-vl3shxj74gcedvwx76zu
    PHID-USER-vlx53dke3srgc7ldqzun PHID-USER-vshijt65jv466nu2mvm5
    PHID-USER-vy7dwaball6sxllpe6no PHID-USER-w6q5l3kaxetnw3ll5gbd
    PHID-USER-wptczpbzdxbexnqofovs PHID-USER-xa47raj45vdmjq5ckpms
    PHID-USER-y44tow5tj5i6n72iafgr PHID-USER-yguber7aq4nx6uqlrs3w
    PHID-USER-yykyf5w6ildw3nub46m4 PHID-USER-z2iwsx5hy5bhy65l3quz
    PHID-USER-zozul2sarep4bj4e3zvy PHID-USER-zpssbpc2bbrwtewt5nrx
""".split()
SAMPLE_USER_IDS = range(1, 93)
SAMPLE_USER_PAGES = [f"/people/manage/{id}/" for id in SAMPLE_USER_IDS] + [
    f"/differential/?responsiblePHIDs%5B0%5D={phid}&statuses%5B0%5D=open()"
    "&order=newest&bucket=action" for phid in SAMPLE_USERS
] + [f"/project/?member={phid}" for phid in SAMPLE_USERS]
VISITOR_PAGES += SAMPLE_USER_PAGES
# Ten users' pages of each kind as a logged-in viewer (`realdata`).
REALDATA_PAGES += SAMPLE_USER_PAGES[:10] + SAMPLE_USER_PAGES[92:102] + SAMPLE_USER_PAGES[184:194]
# `wip/herald-tail`: the rules with Herald's newly ported actions and
# fields (AI review, webhooks, build plans, flags, tags added and removed,
# comments) and the transcripts of D50's edits which ran them, seeded by
# `seed-herald-tail.py` once the other lists are compared (it edits D50).
HERALD_TAIL_PAGES = [f"/H{id}" for id in range(201, 209)] + [
    f"/herald/transcript/{id}/" for id in range(9001, 9007)] + [
    "/herald/transcript/9005/fields/", "/herald/transcript/9006/fields/"]
REALDATA_PAGES += HERALD_TAIL_PAGES
# `wip/herald-tail-2`: the rule forms of the actions and fields
# `seed-herald-tail.py`'s rules use (webhooks, build plans, Review Helper,
# the tags and comments of the applied transactions), and the disable and
# enable dialogs as pages.
HERALD_TAIL_2_PAGES = [f"/herald/edit/{id}/" for id in (201, 202, 203, 206, 207, 208)] + [
    "/herald/disable/202/disable/", "/herald/disable/203/enable/"]
REALDATA_PAGES += HERALD_TAIL_2_PAGES
# `wip/herald-tail-3`: the transaction views of the transcripts listing
# a void (`differential.revision.void`), the creation forms of rules of
# every adapter but object rules, the dialogs of rule types an adapter
# doesn't support, and the policy exception of a global rule's form as
# a user who can't manage them: `--viewer-pages herald-tail-3 <phsid>`,
# as alice and admin.
HERALD_TAIL_3_PAGES = [f"/herald/transcript/{id}/xactions/" for id in (
    248, 398, 428, 460, 473, 479, 497, 576, 601, 645, 713)] + [
    f"/herald/edit/?content_type={content_type}&rule_type={rule_type}"
    for content_type, rule_type in (
        ("commit", "global"), ("commit", "personal"), ("differential.diff", "global"),
        ("differential", "global"), ("differential", "personal"),
        ("HeraldRuleAdapter", "global"), ("HeraldRuleAdapter", "personal"),
        ("PhabricatorCalendarEventHeraldAdapter", "global"),
        ("PhabricatorCalendarEventHeraldAdapter", "personal"),
        ("PhabricatorMailOutboundMailHeraldAdapter", "global"),
        ("PhabricatorMailOutboundMailHeraldAdapter", "personal"),
        ("PhabricatorProjectHeraldAdapter", "global"),
        ("PhabricatorProjectHeraldAdapter", "personal"),
        ("differential.diff", "personal"), ("differential.diff", "object"),
        ("differential", "object"), ("HeraldRuleAdapter", "object"),
        ("PhabricatorCalendarEventHeraldAdapter", "object"),
        ("PhabricatorMailOutboundMailHeraldAdapter", "object"),
        ("PhabricatorProjectHeraldAdapter", "object"),
        ("nope", "global"), ("differential", "nope%22%3Cb%3E"))]
REALDATA_PAGES += HERALD_TAIL_3_PAGES
# `wip/feed-tail`: the stories whose text feed.query now renders
# (applications' policies, commits, failed builds), the feeds of the users
# with the most notifications, project profiles and the unread
# notifications.
FEED_TAIL_PAGES = [f"/feed/{key}/" for key in (
    "6496932462400408921", "6528173616811350796", "7709175074957792694",
    "7709175092066811416", "7710881968825828876")] + [
    f"/feed/?userPHIDs={phid}" for phid in (
        "PHID-USER-fif5kbialmk5jf3cg56r", "PHID-USER-w6q5l3kaxetnw3ll5gbd",
        "PHID-USER-z2iwsx5hy5bhy65l3quz", "PHID-USER-kxlbw73w3gsykpyegwne",
        "PHID-USER-kt4yrzahq5gfksa6ubo5")] + [
    f"/project/profile/{id}/" for id in range(1, 7)] + [
    "/notification/query/unread/", "/feed/query/projects/"]
REALDATA_PAGES += [page for page in FEED_TAIL_PAGES if page not in REALDATA_PAGES]
# `wip/feed-tail-2`: after `seed-herald-tail.py` (D50 retitled, projects
# added by Herald), the home page, its menu's Home item and the feed draw
# those stories; a Herald rule and a file whose timelines Rust draws.
FEED_TAIL_2_PAGES = ["/", "/home/", "/home/menu/view/3/", "/feed/", "/feed/query/all/",
                     "/notification/", "/H3", "/F1"]
REALDATA_PAGES += [page for page in FEED_TAIL_2_PAGES if page not in REALDATA_PAGES]
# `wip/transactions-tail`: the raw comments, change details and policy
# rules visitors' timelines link (every 14th public comment), and the
# login page of the users-only quote, edit and remove pages, as a
# visitor (`realdata-anonymous`); an emptied comment's raw page
# (`realdata`).
TRANSACTIONS_TAIL_VISITOR_PAGES = [f"/transactions/raw/PHID-XACT-DREV-{phid}/" for phid in (
    "27azw22wkrsdy4k", "5ud7etb37k5dbgx", "be3ro5ss7ne67lc", "fnzp53oouvt2noa",
    "i2ydjawustsjebw", "lknu4rxb2wsqc5d", "oakoo5ssgn2hqva", "teai5pq3nyl4jar",
    "weifc7i3hfxxqrs", "yfcau2722mmqa3e")] + [
    f"/transactions/detail/PHID-XACT-HRUL-{phid}/" for phid in (
        "7dttyztctc4zkve", "lovjitxtnsjazhd", "u6emajp4l453lem")] + [
    "/transactions/new/PHID-XACT-APPS-cxtyouf3bdhuewp/",
    "/transactions/history/PHID-XACT-DREV-27azw22wkrsdy4k/",
    "/transactions/raw/PHID-XACT-DREV-7gfzpgtdblw5oh6/"] + [
    f"/transactions/{kind}/PHID-XACT-DREV-27azw22wkrsdy4k/"
    for kind in ("quote", "edit", "remove")]
VISITOR_PAGES += TRANSACTIONS_TAIL_VISITOR_PAGES
REALDATA_PAGES += ["/transactions/raw/PHID-XACT-DREV-s45lwryo7wo7vmq/"]
# `wip/shared-tail`: the comments of `seed-shared-tail.py` (project tags,
# links to revisions, Herald rules, repositories, commits and spinning
# icons on D53; what stays PHP's on D52), seeded once the other lists are
# compared, as alice and admin: `--viewer-pages shared-tail`.
SHARED_TAIL_PAGES = ["/D53", "/D53/new/", "/D52"]
# `wip/shared-tail-2`: the pages naming the users `seed-shared-tail-2.py`
# makes unreachable (bob disabled, carol unapproved, dave unverified):
# their profiles, revisions they wrote or review (D5 mentions all three),
# lists, feeds, project members, commits, edit forms and searches, as
# alice and admin: `--viewer-pages shared-tail-2`.
SHARED_TAIL_2_PAGES = [
    "/p/bob/", "/p/carol/", "/p/dave/", "/people/revisions/5/", "/people/revisions/6/",
    "/people/commits/5/", "/people/manage/5/", "/people/manage/6/", "/people/manage/7/",
    "/D2", "/D3", "/D4", "/D5", "/D6", "/D50", "/D9112", "/D9130",
    "/differential/", "/differential/query/all/", "/feed/", "/project/members/6/",
    "/project/view/6/", "/people/", "/people/query/all/", "/diffusion/commit/query/all/",
    "/differential/revision/edit/1/", "/differential/revision/edit/3/",
    "/differential/revision/edit/4/",
    "/differential/?authors=PHID-USER-gjsswwcaxvzc2p3qhkkk",
    "/differential/?reviewers=PHID-USER-qtho2qargwhzuh5wzjaj",
    "/diffusion/identity/view/3/", "/diffusion/identity/view/5/",
]
# `wip/differential-tail-2`: the revision history form's "Show Diff" with
# the Base radio, which has no value (`vs=on`), on real revisions, for
# users (`realdata`) and visitors (`realdata-anonymous`).
DIFFERENTIAL_TAIL_PAGES = [f"/D{rev}?vs=on&id={diff}" for rev, diff in (
    (9112, 9115), (9112, 9114), (9117, 9127), (9117, 9126), (9126, 9145), (9131, 9165),
    (9131, 9163), (9139, 9190), (9148, 9215), (9148, 9213), (9157, 9238))]
REALDATA_PAGES += DIFFERENTIAL_TAIL_PAGES
VISITOR_PAGES += DIFFERENTIAL_TAIL_PAGES
# `wip/harbormaster-tail`: builds and buildables with their commands,
# plans with behaviors, statuses and policies changed, a new plan, steps
# of other implementations and targets of a deleted step, seeded through
# PHP by `seed-harbormaster-tail.py` once the other lists are compared:
# `--viewer-pages harbormaster-tail <phsid>`, as admin and alice.
# `wip/projects-tail`: project timelines with renames, hashtags,
# descriptions, the status, the lock and the default picture, the advanced
# search and the policy exceptions of a project alice sees but can't edit,
# seeded through PHP by `seed-projects-tail.py` once the other lists are
# compared: `--viewer-pages projects-tail <phsid>`, as admin and alice.
PROJECTS_TAIL_PAGES = [
    "/project/manage/6/", "/project/view/6/", "/tag/build_reviewers_co/", "/project/manage/7/",
    "/project/view/7/", "/project/edit/7/", "/project/members/7/add/", "/project/picture/7/",
    "/project/edit/6/", "/project/members/7/", "/project/query/advanced/", "/project/",
    "/project/query/all/",
]
# `wip/projects-tail-2`: the policy explanations of the three projects
# only the members of #secure-revision see (alice is no member: the policy
# exception `PhabricatorObjectQuery` raises, whatever the capability;
# admin is: their explanations), and a capability which doesn't exist:
# `--viewer-pages projects-tail-2 <phsid>`, as alice and admin, on any copy.
PROJECTS_TAIL_2_PAGES = [
    f"/policy/explain/{phid}/{capability}/"
    for phid in ("PHID-PROJ-j3yuddryzkdl7b777uln", "PHID-PROJ-3kt2nmhl44vlb2qkxazd",
                 "PHID-PROJ-c4buil3zjvfypggcn24f")
    for capability in ("view", "edit", "join")
] + ["/policy/explain/PHID-PROJ-j3yuddryzkdl7b777uln/bogus/", "/project/view/3/",
     "/project/members/3/", "/project/manage/3/"]
# `wip/differential-tail-3`: revisions with files moved and copied, to
# other directories, renamed, copied with changes, moved to two places
# (their table of contents), their diff pages and standalone changesets,
# after `seed-differential-tail-3.py`: `--viewer-pages differential-tail-3
# <phsid>`, as alice and admin. The comparison stays PHP's.
DIFFERENTIAL_TAIL_3_PAGES = [
    "/D9301", "/D9302", "/D9302?id=9302", "/D9303", "/differential/diff/9305/",
    "/D9302?vs=9302&id=9303",
    "/differential/revision/edit/9301/",
] + [f"/differential/changeset/?ref={changeset}" for changeset in (
    99001, 99002, 99004, 99006, 99009, 99010, 99011, 99012, 99013, 99022, 99023)]
# `wip/differential-tail-4`: revision pages with a merge conflict status
# (each verdict, stale ones, redacted for alice, without a time, on a
# draft and on a closed revision), their diffs, and comparisons with
# draft inline comments on files they hide, and the "Similar" tab of
# revisions which share a file with recently updated ones, after
# `seed-differential-tail-4.py`: `--viewer-pages differential-tail-4
# <phsid>`, as alice and admin.
DIFFERENTIAL_TAIL_4_PAGES = [
    "/D1", "/D1?id=1", "/D9101", "/D9102", "/D9103", "/D9104", "/D9111", "/D51",
    "/D9102?id=9103", "/D9111/new/",
    # Comparisons hiding unchanged files, with alice's drafts (void or
    # not) on some of them; admin has none.
    "/D9114?vs=9117&id=9118", "/D9114?vs=9117", "/D9114?id=9118",
    # "Similar": the other open revisions affecting the same files.
    "/D2", "/D3", "/D4", "/D5", "/D6", "/D7", "/D52", "/D53", "/D54", "/D9101?id=9102",
]
# `wip/differential-tail-6`: standalone changesets and comparisons with
# the view state changes PHP saves on a `GET` (renderer, language, forced
# encoding, hiding; comparisons in a forced encoding, non-ASCII lines
# included) and the parameters it ignores (`whitespace`, `large`), raw
# diffs of diffs without changesets (PHP's exception), and revision lists by order aliases, unknown orders and
# `?limit=`: `--viewer-pages differential-tail-6 <phsid>`, as alice and
# admin, last (the pages save view states and queries).
DIFFERENTIAL_TAIL_6_PAGES = [
    "/differential/changeset/?ref=2&whitespace=ignore-all",
    "/differential/changeset/?ref=3&large=true",
    "/differential/changeset/?ref=91146&renderer=1up",
    "/differential/changeset/?ref=91146&highlight=python",
    "/differential/changeset/?ref=91145&encoding=ISO-8859-1",
    "/differential/changeset/?ref=91145&hidden=1",
    "/differential/changeset/?ref=91139/91132&renderer=1up",
    "/differential/changeset/?ref=91156/91148&whitespace=ignore-all",
    "/differential/changeset/?ref=92434/-1&encoding=ISO-8859-1",
    "/differential/changeset/?ref=91237/91226&encoding=UTF-16",
    "/differential/?order=created", "/differential/?order=order-modified",
    "/differential/?order=nope", "/differential/?limit=10",
    "/differential/?statuses=open()&order=oldest&utm_source=x",
    "/D50?download=true", "/D52?id=940&download=true",
]
# The same for a logged-out visitor of a public install (nothing saved
# but the queries), with the advanced search and the tokens of the
# repositories visitors can't see. After `seed-public-install.sh`:
# `--viewer-pages differential-tail-6-anonymous`.
DIFFERENTIAL_TAIL_6_VISITOR_PAGES = [
    "/differential/changeset/?ref=91145&renderer=1up",
    "/differential/changeset/?ref=91145&highlight=python",
    "/differential/changeset/?ref=91145&encoding=ISO-8859-1",
    "/differential/changeset/?ref=91146&hidden=1",
    "/differential/changeset/?ref=91146&whitespace=ignore-all&large=true",
    "/differential/changeset/?ref=91139/91132&renderer=1up",
    "/differential/query/advanced/",
    "/differential/?repositoryPHIDs%5B0%5D=PHID-REPO-tk2tekowvewl4wfqh24m",
    "/differential/?repositoryPHIDs%5B0%5D=PHID-REPO-wsjgxglylx2klxfvabgk",
    "/differential/?order=created", "/differential/?limit=10",
]
# `wip/differential-tail-7`: the changesets of diffs without a revision
# (PHP's aggregate exception) and D9124's view options (saved, then PHP's
# `TypeError`): `--viewer-pages differential-tail-7 <phsid>`, as alice
# and admin, last (the changesets save view states). The relationship
# selectors' searches are Ajax posts only: `parity/web-writes/differential-tail-7-alice.json`.
DIFFERENTIAL_TAIL_7_PAGES = [
    "/differential/diff/8/changesets/", "/differential/diff/9101/changesets/query/all/",
    "/differential/changeset/?ref=91295&highlight=python",
    "/differential/changeset/?ref=91295&renderer=1up",
]
# The same for a logged-out visitor of a public install: D9124's view
# options (ephemeral, PHP's `TypeError`) and a diff's login page. After
# `seed-public-install.sh`: `--viewer-pages differential-tail-7-anonymous`.
DIFFERENTIAL_TAIL_7_VISITOR_PAGES = [
    "/differential/changeset/?ref=91295&highlight=python",
    "/differential/diff/8/changesets/",
]

# `wip/differential-tail-8`: the parent and child selectors' sources of
# revisions which don't load, as pages (PHP's policy page for D4 and D5,
# which alice can't see; the 404 page of revisions which don't exist): `--viewer-pages differential-tail-8 <phsid>`, as
# alice and admin. The selectors' own Ajax posts are
# `parity/web-writes/differential-tail-8-alice.json` and `differential-tail-8.json`.
DIFFERENTIAL_TAIL_8_PAGES = [
    "/search/source/revision.has-parent/PHID-DREV-jdmyrhgge3owijdnl6yr/?query=D4",
    "/search/source/revision.has-child/PHID-DREV-6n3cq3udqfedakzvnz6x/",
    "/search/source/revision.has-parent/PHID-DREV-paritysecure00/?query=D51&filter=open",
    "/search/source/revision.has-parent/PHID-DREV-doesnotexist0000/?query=D1",
    "/search/source/revision.has-child/PHID-DREV-doesnotexist0000/?filter=open",
]
# The same for a logged-out visitor of a public install. After
# `seed-public-install.sh`: `--viewer-pages differential-tail-8-anonymous`.
DIFFERENTIAL_TAIL_8_VISITOR_PAGES = [
    "/search/source/revision.has-parent/PHID-DREV-jdmyrhgge3owijdnl6yr/?query=D4",
    "/search/source/revision.has-parent/PHID-DREV-doesnotexist0000/?query=D1",
]

# `wip/differential-tail-9`: the builtin queries' "Edit Query" pages, the
# changesets' advanced search (which saves the empty query, once) and
# saved queries, D6's "Edit Related Commits" dialog (a commit of each
# author, as alice and admin see them), the history's "Base" link
# (`?id=`): `--viewer-pages differential-tail-9
# <phsid>`, as alice and admin. The selector's searches (by filter and by
# commit name, JSON) and the edit form posted unchanged are
# `parity/web-writes/differential-tail-9-alice.json`.
DIFFERENTIAL_TAIL_9_PAGES = [
    "/differential/query/advanced/?query=active",
    "/differential/query/advanced/?query=authored",
    "/differential/query/advanced/?query=all",
    "/differential/diff/9165/changesets/query/advanced/",
    "/differential/diff/9165/changesets/query/edit/",
    "/search/rel/revision.has-commit/PHID-DREV-shlou4tossmnyewccrq2/",
    "/D9112?id=", "/D50?id=",
]
# The same for a logged-out visitor of a public install: "All Revisions"'
# "Edit Query", the changesets' advanced search, the "Base" link, a
# relationship dialog's login page. After `seed-public-install.sh`: `--viewer-pages
# differential-tail-9-anonymous`.
DIFFERENTIAL_TAIL_9_VISITOR_PAGES = [
    "/differential/query/advanced/?query=all",
    "/differential/diff/9165/changesets/query/advanced/",
    "/D9112?id=",
    "/search/rel/revision.has-child/PHID-DREV-5fgap3ce554j55iyper7/",
]

# `wip/cold-markup-1`: pages whose remarkup holds views PHP renders as it
# marks the text up (`preprocessText()`: Review Helper's icons, navigation
# sequences), which take new metadata IDs when PHP renders the text
# without a markup cache row and keep the IDs of that render once it is
# cached. Each page is compared with an empty markup cache (Rust first,
# then PHP, which fills it) and again with the cache PHP filled
# (`compare_cold_and_warm()`), whatever the copy held before: the revision
# pages and changesets of the Mozilla sample with Review Helper comments,
# the typeahead's help, the projects feed. As alice and admin; on a public
# copy (after `seed-public-install.sh`), the revisions' diffs for a
# logged-out visitor.
COLD_MARKUP_1_PAGES = """
    /D9115 /D9116 /D9118 /D9119 /D9121 /D9123 /D9124 /D9126 /D9127 /D9128 /D9129
    /D9131 /D9132 /D9133 /D9138 /D9140 /D9143 /D9145 /D9146 /D9147 /D9148 /D9149
    /D9151 /D9152 /D9153 /D9155 /D9156 /D9157 /D9158
    /differential/changeset/?ref=91279 /differential/changeset/?ref=91374
    /differential/changeset/?ref=91611 /differential/changeset/?ref=91618
    /differential/changeset/?ref=91699
    /typeahead/help/DifferentialReviewerDatasource/
    /typeahead/help/PhabricatorPeopleDatasource/
    /typeahead/help/PhabricatorProjectLogicalDatasource/
    /typeahead/help/PhabricatorViewerDatasource/
    /feed/query/projects/
""".split()
COLD_MARKUP_1_VISITOR_PAGES = """
    /D9116?id=9123 /D9121?id=9133 /D9124?id=9138 /D9126?id=9142 /D9127?id=9149
    /D9128?id=9156 /D9131?id=9164 /D9132?id=9170 /D9133?id=9174 /D9140?id=9194
    /D9145?id=9203 /D9146?id=9206 /D9147?id=9209
    /D9116 /D9124 /D9128 /D9131 /D9146
    /typeahead/help/PhabricatorPeopleDatasource/
""".split()

# `wip/files-tail-4`, after `seed-files-tail-4.py`, as alice and admin:
# F9401's timeline (view policies, subscribers, a name) through its source
# and hexdump engines and its edit form; the detach dialogs of files which
# no longer exist (R2's seeded rows, the dump's on the Mercurial
# repository: the rejected attachment's exception); the files' dialogs of
# objects the viewer can't see (a project hidden from alice, carol's
# diff, the security revision, build logs: their policy exceptions or
# 404s) or which don't exist; file searches by relative dates.
FILES_TAIL_4_COMMON_PAGES = [
    "/file/ui/detach/PHID-REPO-paritygit000000/PHID-FILE-tail4missing000001/",
    "/file/ui/detach/PHID-REPO-paritygit000000/PHID-FILE-tail4missing000002/",
    "/file/ui/curtain/attach/PHID-REPO-paritygit000000/PHID-FILE-tail4missing000001/",
    "/file/ui/curtain/list/PHID-REPO-paritygit000000/",
    "/file/ui/detach/PHID-REPO-tk2tekowvewl4wfqh24m/PHID-FILE-74fzfhxytohhewazmelv/",
    "/file/ui/curtain/list/PHID-REPO-tk2tekowvewl4wfqh24m/",
    "/file/ui/curtain/list/PHID-PROJ-j3yuddryzkdl7b777uln/",
    "/file/ui/curtain/list/PHID-DIFF-hiddenparity00/",
    "/file/ui/detach/PHID-DIFF-hiddenparity00/PHID-FILE-74fzfhxytohhewazmelv/",
    "/file/ui/curtain/list/PHID-DREV-paritysecure00/",
    "/file/ui/curtain/list/PHID-DREV-edjtusnk22iepdwjfktk/",
    "/file/ui/curtain/list/PHID-HMCL-6qvliah5not4f3uih6sd/",
    "/file/ui/curtain/list/PHID-HMCL-coavy4td7bx6eomxtkz7/",
    "/file/ui/curtain/list/PHID-DREV-nosuchrevision00000/",
    "/file/ui/curtain/list/PHID-HMCL-nosuchlog0000000000/",
    "/file/?createdStart=7%20days%20ago",
    "/file/?createdStart=2%20WEEKS%20ago&createdEnd=1%20day%20ago",
    "/file/?createdStart=1%20day%20ago&order=oldest",
    "/file/?createdEnd=3650%20days%20ago",
    "/file/?createdStart=next%20monday",
]
FILES_TAIL_4_PAGES = FILES_TAIL_4_COMMON_PAGES + [
    "/file/view/9401/source/", "/file/view/9401/hexdump/", "/file/edit/9401/",
]
# The same dialogs and searches for a logged-out visitor of a public
# install (after `seed-public-install.sh`; the seed is optional): the
# login page for the objects visitors can't see, PHP's 404s.
FILES_TAIL_4_VISITOR_PAGES = FILES_TAIL_4_COMMON_PAGES
# `wip/files-tail-5`, after `seed-files-tail-5.py`: thumbnails of
# thumbnails (the preview of the favicon F53, its own thumbnails,
# thumbnails of a file alice can't see, two files each the thumbnail of the
# other), their pages, transforms and the redirects of the transforms
# made, and the file list whose newest files they are, and searches whose
# pager writes their parameters again. As alice and admin (for alice,
# F95006's original is hidden: the policy exception). PHP loads originals
# with an object query which doesn't load the PHIDs in flight again: the
# list hides F95001 (its original F53 and F53's are on the same page), the
# transforms pages' handles hide the thumbnails whose original's own
# original is among them, the loop hides F95007 and F95008.
FILES_TAIL_5_COMMON_PAGES = [
    "/F95001", "/F95002", "/F95003", "/F95005", "/F95006", "/F95007", "/F95008",
    "/file/info/PHID-FILE-paritytail5000095001/",
    "/file/info/PHID-FILE-paritytail5000095002/",
    "/file/info/PHID-FILE-paritytail5000095003/",
    "/file/info/PHID-FILE-paritytail5000095007/",
    "/file/transforms/53/", "/file/transforms/95001/", "/file/transforms/95002/",
    "/file/xform/preview/PHID-FILE-4namtmkuazl6ee44a4ws/ujylftwqntenhqjwru4c/",
    "/file/xform/thumbgrid/PHID-FILE-paritytail5000095001/paritykey500095001xx/",
    "/file/xform/profile/PHID-FILE-paritytail5000095001/paritykey500095001xx/",
    "/file/xform/thumbgrid/PHID-FILE-paritytail5000095005/paritykey500095005xx/",
    # Searches built from parameters PhutilURI writes again in the pager's
    # links (`rawurlencode()`): every file since ten years, so a second
    # page.
    "/file/?createdStart=3650%20days%20ago", "/file/?createdStart=3650+days+ago&order=oldest",
]
FILES_TAIL_5_PAGES = FILES_TAIL_5_COMMON_PAGES + ["/file/", "/file/query/all/"]
# The same for a logged-out visitor of a public install (after
# `seed-public-install.sh` and `seed-files-tail-5.py`): the thumbnails of
# files visible to users only answer the login page; transforms redirect.
FILES_TAIL_5_VISITOR_PAGES = FILES_TAIL_5_COMMON_PAGES
# `wip/feed-tail-3`: feeds with stories about users (a rename, a
# promotion, a demotion) and files (names, alternate texts, subscribers, a
# file hidden from all but its author), the notifications of a subscriber
# (one about a file they can no longer see), after `seed-feed-tail-3.py`:
# `--viewer-pages feed-tail-3 <phsid>`, as alice and admin.
FEED_TAIL_3_PAGES = [
    "/", "/home/", "/feed/", "/feed/query/all/", "/feed/?userPHIDs=PHID-USER-5fhrwkaff4cbtd44svtw",
    "/feed/?userPHIDs=PHID-USER-smtgbo5evsea6efnaz7m", "/p/dave2/", "/p/carol/", "/p/admin/",
    "/p/alice/", "/notification/", "/notification/query/unread/", "/notification/query/all/",
]
# `wip/feed-tail-4`: feeds with stories about commits (a comment, an
# acceptance, a concern, auditors, subscribers, tags), project icons,
# colors, members and watchers, revision authors, repositories, parents,
# AI changes, uplift requests and auditors, and the notifications of
# those they name, after `seed-feed-tail-4.py` (without it, the dump's
# stories): `--viewer-pages feed-tail-4 <phsid>`, as alice and admin.
FEED_TAIL_4_PAGES = [
    "/", "/feed/", "/feed/query/all/", "/feed/?userPHIDs=PHID-USER-p2ejxxxls4jnndhjs4qb",
    "/feed/?projectPHIDs=PHID-PROJ-cvurjiwfvh756mv2vhvi",
    "/feed/?userPHIDs=PHID-USER-gjsswwcaxvzc2p3qhkkk&projectPHIDs=PHID-PROJ-cvurjiwfvh756mv2vhvi",
    "/feed/?viewerProjects=self", "/p/admin/", "/p/alice/", "/p/bob/", "/project/profile/1/",
    "/notification/", "/notification/query/unread/", "/notification/query/all/",
]
# The feeds of `wip/feed-tail-4` for a logged-out visitor of a public
# install (after `seed-public-install.sh`): the viewer's projects (none),
# a user's and a project's stories.
FEED_TAIL_4_VISITOR_PAGES = [
    "/", "/feed/", "/feed/query/all/", "/feed/?viewerProjects=self",
    "/feed/?userPHIDs=PHID-USER-smtgbo5evsea6efnaz7m",
    "/feed/?projectPHIDs=PHID-PROJ-ny4vv46ou3q6czrebiig", "/project/profile/2/",
]
# `wip/logged-out-7`: PHP's 404 of revisions, files, Herald rules, build
# plans and steps which don't exist, and the login page of the forms PHP
# shows only to users (`shouldAllowPublic()` false), before anything is
# loaded, for a logged-out visitor of a public install. After
# `seed-public-install.sh`: `--viewer-pages logged-out-7-anonymous`.
LOGGED_OUT_7_VISITOR_PAGES = [
    '/F999999',
    '/file/view/999999/source/',
    '/file/view/2375/json/',
    '/file/info/PHID-FILE-nothing0000000000000/',
    '/D999999',
    '/D999999/new/',
    '/H99999',
    '/harbormaster/plan/9999/',
    '/harbormaster/step/view/999/',
    '/people/disable/1/',
    '/people/editprofile/1/',
    '/herald/edit/1/',
    '/herald/edit/?content_type=differential&rule_type=global',
    '/herald/disable/1/disable/',
    '/differential/revision/edit/1/',
    '/differential/revision/update/1/',
    '/differential/revision/edit/',
    '/differential/diff/create/',
    '/project/1/item/configure/',
    '/project/1/item/configure/global/',
    '/harbormaster/step/edit/1/',
    '/harbormaster/build/abort/1/',
    '/harbormaster/buildable/1/restart/',
    '/transactions/editengine/projects.project/sort/edit/',
    '/transactions/editengine/differential.revision/edit/2/',
    '/notification/query/all/',
    '/settings/user/alice/',
    '/settings/user/alice/page/ssh/',
    '/favorites/',
]

# `wip/logged-out-8`: for a logged-out visitor of a public install, the
# login page of Files' users-only controllers (delete, edit, upload, the
# upload dialog, icon sets, detach), the custom policy dialog and flags,
# the transforms and referenced files of files and objects, and the
# handles of revisions and projects the visitor can't see ("Restricted").
# After `seed-public-install.sh`: `--viewer-pages logged-out-8-anonymous`.
LOGGED_OUT_8_VISITOR_PAGES = [
    "/file/delete/1/",
    "/file/edit/5/",
    "/file/upload/",
    "/file/uploaddialog/",
    "/file/iconset/project/select/",
    "/file/ui/detach/PHID-REPO-tk2tekowvewl4wfqh24m/PHID-FILE-x2zoiu3b33apdqm4srcl/",
    "/file/ui/curtain/attach/PHID-DREV-47vmqwaqznndbhoczzhu/PHID-FILE-x2zoiu3b33apdqm4srcl/",
    "/flag/edit/PHID-DREV-47vmqwaqznndbhoczzhu/",
    "/flag/edit/PHID-FILE-226wh3pu2bfrjki64xw3/",
    "/flag/delete/1/",
    "/policy/edit/object/PHID-USER-p2ejxxxls4jnndhjs4qb/",
    "/policy/edit/type/DIFF/",
    "/file/transforms/1/",
    "/file/transforms/5/",
    "/file/transforms/53/",
    "/file/transforms/999999/",
    "/file/ui/curtain/list/PHID-DIFF-24l22bu33yx5lepjwaea/",
    "/file/ui/curtain/list/PHID-DIFF-2dcka5khimnpgrgovtjo/",
    "/search/handle/PHID-DREV-edjtusnk22iepdwjfktk/",
    "/search/handle/PHID-DREV-paritysecure00/",
    "/search/handle/PHID-PROJ-cvurjiwfvh756mv2vhvi/",
    "/search/handle/PHID-PROJ-gxytkijj7axglgf4awfp/",
    "/search/handle/PHID-DREV-nothing00000000000000/",
    # Home's menu, where a visitor has no edit mode: 404s, PHP 8's
    # exception of `$custom_phid`, a stored builtin item's redirect.
    "/home/menu/configure/",
    "/home/menu/configure/global/",
    "/home/menu/configure/custom/",
    "/home/menu/new/global/link/",
    "/home/menu/new/custom/motivator/",
    "/home/menu/new/global/portal/",
    "/home/menu/new/global/nothing/",
    "/home/menu/edit/1/",
    "/home/menu/edit/01/",
    "/home/menu/edit/0/",
    "/home/menu/edit/999999/",
    "/home/menu/builtin/home.dashboard/",
    "/home/menu/builtin/item.configure/",
    "/home/menu/builtin/nothing/",
    "/home/menu/builtin/PHID-APPS-PhabricatorAuthApplication/",
]

# `wip/projects-tail-2`: the project forms and dialogs PHP shows only to
# users (`shouldAllowPublic()` false), which a logged-out visitor of a
# public install asks: the login page; the lock dialog allows them but
# requires a capability, whose exception (a login page without the
# `next_uri` cookie) stays PHP's. After
# `seed-public-install.sh`: `--viewer-pages projects-tail-2-anonymous`.
PROJECTS_TAIL_2_VISITOR_PAGES = [
    f"/project/{page}/{pid}/{rest}"
    for pid in (2, 6)
    for page, rest in (("edit", ""), ("members", "add/"), ("update", "join/"),
                       ("update", "leave/"), ("watch", ""), ("unwatch", ""),
                       ("silence", ""), ("archive", ""), ("lock", ""), ("warning", ""),
                       ("picture", ""))
] + ["/project/members/6/remove/?phid=PHID-USER-smtgbo5evsea6efnaz7m",
     "/project/watchers/6/remove/?phid=PHID-USER-smtgbo5evsea6efnaz7m",
     "/project/edit/3/", "/project/lock/3/"]
# `wip/projects-tail-4`: the project picture forms (bmo-core-security,
# the group which only its members see, reviewer projects, a parameter
# PHP ignores, a project which doesn't exist) and the advanced search.
# PHP draws each page first and writes the builtin images it offers, so
# Rust draws them from the same rows: `--viewer-pages projects-tail-4
# <phsid>`, as alice and admin, on any copy.
PROJECTS_TAIL_4_PAGES = [
    "/project/picture/1/", "/project/picture/3/", "/project/picture/6/", "/project/picture/7/",
    "/project/picture/38/", "/project/picture/7/?x=1", "/project/picture/999/",
    "/project/query/advanced/",
]
# `wip/projects-tail-4` for a logged-out visitor of a public install
# (`seed-public-install.sh`): the advanced search of the empty query PHP
# saves for them, a builtin query's (PHP's), a picture form's login page:
# `--viewer-pages projects-tail-4-anonymous`.
PROJECTS_TAIL_4_VISITOR_PAGES = [
    "/project/query/advanced/", "/project/query/advanced/?query=all", "/project/picture/6/",
]
# `wip/projects-tail-5`: the creation form of projects (the builtin form
# by both of its URIs), of subprojects and milestones by ID and PHID
# (reviewer projects, a BMO group, the group only its members see,
# projects alice can't see or edit: PHP's policy exception pages), and
# what stays PHP's (a parent which doesn't exist, prefilled fields, both
# keys): `--viewer-pages projects-tail-5 <phsid>`, as alice and admin, on
# any copy.
PROJECTS_TAIL_5_PAGES = [
    "/project/edit/", "/project/edit/form/default/", "/project/edit/?parent=1",
    "/project/edit/?parent=6", "/project/edit/?parent=38", "/project/edit/?milestone=1",
    "/project/edit/?milestone=7", "/project/edit/form/default/?parent=7",
    "/project/edit/?parent=PHID-PROJ-cvurjiwfvh756mv2vhvi", "/project/edit/?parent=3",
    "/project/edit/?milestone=4", "/project/edit/?parent=999", "/project/edit/?name=x",
    "/project/edit/?parent=1&milestone=2",
]
# `wip/projects-tail-5` for a logged-out visitor of a public install
# (`seed-public-install.sh`): the creation forms' login pages:
# `--viewer-pages projects-tail-5-anonymous`.
PROJECTS_TAIL_5_VISITOR_PAGES = [
    "/project/edit/", "/project/edit/form/default/", "/project/edit/?parent=1",
    "/project/edit/?milestone=6",
]
# `wip/diffusion-tail-3`: directories at a tag (the tag's "Details"),
# the Saved Queries pages of repositories, commits and identities, the
# commits' advanced search: `--viewer-pages diffusion-tail-3 <phsid>`, as
# alice and admin.
DIFFUSION_TAIL_3_PAGES = [
    "/diffusion/2/browse/master/;v1", "/diffusion/2/browse/master/;v2",
    "/diffusion/2/browse/feature/;v2", "/diffusion/2/browse/master/dir/;v2",
    "/diffusion/query/edit/", "/diffusion/commit/query/edit/",
    "/diffusion/identity/query/edit/", "/diffusion/commit/query/advanced/",
]
# `wip/diffusion-tail-3`: the Diffusion pages a logged-out visitor of a
# public install now gets from Rust (clone, compare, refs, All Lint,
# directories at a tag; a commit's branches and tags are JSON, in
# `web-writes-public/diffusion-tail-3-anonymous.json`) and PHP's login page
# of the routes PHP shows only to users. After `seed-public-install.sh`:
# `--viewer-pages diffusion-tail-3-anonymous`.
DIFFUSION_TAIL_3_VISITOR_PAGES = [
    "/diffusion/2/clone/", "/diffusion/2/compare/",
    "/diffusion/2/compare/?head=feature&against=master", "/diffusion/2/refs/master/",
    "/diffusion/lint/", "/diffusion/2/browse/master/;v2", "/diffusion/2/browse/master/;v1",
    "/diffusion/2/pathtree/master/", "/diffusion/2/uri/view/101/",
    "/diffusion/2/edit/activate/", "/diffusion/commit/edit/1/",
    "/diffusion/identity/edit/1/", "/diffusion/picture/2/", "/diffusion/edit/2/",
    "/diffusion/edit/2/page/basics/",
]
# `wip/diffusion-tail-4`: the handles of every repository and commit of
# the dump (an unknown commit and repository too), their policy dialogs,
# `diffusion.push` (PHP's 404), the repositories' and identities'
# advanced searches (the empty query PHP saves, its key, a key no query
# has): `--viewer-pages diffusion-tail-4 <phsid>`, as alice and admin.
DIFFUSION_TAIL_4_REPOSITORIES = [
    "REPO-tk2tekowvewl4wfqh24m", "REPO-paritygit000000", "REPO-wsjgxglylx2klxfvabgk",
    "REPO-doesnotexist000"]
DIFFUSION_TAIL_4_COMMITS = [
    "CMIT-3eggks6trcbkxwbswzns", "CMIT-5c74hp4k2q2wuooxuvzs", "CMIT-cepxgumi2qreeyvpwcxh",
    "CMIT-ud2h6npg3j27sqabkmxy", "CMIT-vqemp2qgus42cz67dsut", "CMIT-paritygit0000001",
    "CMIT-paritygit0000002", "CMIT-paritygit0000003", "CMIT-doesnotexist000"]
DIFFUSION_TAIL_4_OBJECT_PAGES = [
    f"/search/handle/PHID-{phid}/"
    for phid in DIFFUSION_TAIL_4_REPOSITORIES + DIFFUSION_TAIL_4_COMMITS
] + [
    f"/policy/explain/PHID-{phid}/{capability}/"
    for phid in DIFFUSION_TAIL_4_REPOSITORIES
    for capability in ("view", "edit", "diffusion.push")
] + [f"/policy/explain/PHID-{phid}/view/" for phid in DIFFUSION_TAIL_4_COMMITS]
DIFFUSION_TAIL_4_PAGES = DIFFUSION_TAIL_4_OBJECT_PAGES + [
    "/diffusion/query/advanced/", "/diffusion/query/advanced/?query=rDRa0Sb8AFen",
    "/diffusion/query/advanced/?query=authored", "/diffusion/identity/query/advanced/",
    "/diffusion/identity/query/advanced/?query=GTc07d.4YXoK",
    "/diffusion/identity/query/advanced/?query=nope",
]
# The same objects for a logged-out visitor of a public install
# (`seed-public-install.sh`: R2 public, R1's and R3's commits hidden):
# "Restricted" handles, PHP's login page of hidden objects' policies
# (`diffusion.push` of R1 and R3 too), PHP's 404 page of R2's and of
# missing objects; and the repository form pages nginx now routes (PHP's
# login page). `--viewer-pages diffusion-tail-4-anonymous`.
DIFFUSION_TAIL_4_VISITOR_PAGES = DIFFUSION_TAIL_4_OBJECT_PAGES + [
    "/diffusion/edit/1/page/policies/", "/diffusion/edit/2/page/symbols/",
    "/diffusion/edit/3/page/extensions/",
]
# `wip/diffusion-tail-5`: the advanced searches of the builtin repository
# queries; the URI disable dialogs of R2 (admin edits R2, alice gets its
# policy exception): `--viewer-pages diffusion-tail-5 <phsid>`, as alice
# and admin. The typeaheads it ports are Ajax answers, which
# `ajax-compare.py` compares (`parity/ajax/diffusion-tail-5-typeaheads.json`).
DIFFUSION_TAIL_5_PAGES = [
    "/diffusion/query/advanced/?query=active", "/diffusion/query/advanced/?query=all",
    "/diffusion/2/uri/disable/101/", "/diffusion/2/uri/disable/102/",
]
# The same for a logged-out visitor of a public install, with their
# advanced searches (repositories, their builtin queries, commits), the
# externals of commits of hidden repositories (PHP's exception), and the
# login page of the users-only pages nginx now routes (repository creation,
# nocreate, its forms, the sync log, symbols, identity forms).
# `--viewer-pages diffusion-tail-5-anonymous`.
DIFFUSION_TAIL_5_VISITOR_PAGES = [
    "/diffusion/query/advanced/", "/diffusion/query/advanced/?query=active",
    "/diffusion/query/advanced/?query=all", "/diffusion/commit/query/advanced/",
    "/diffusion/external/?id=53c316589a07e2f2bc74c7f3937b525582e294db",
    "/diffusion/external/?id=152e0f67805823d528a774e975b081de4f64d19a",
    "/diffusion/external/?id=504eed9cbfad617bb9f226f7116a55bb11919e3c",
    "/diffusion/edit/", "/diffusion/edit/?vcs=git", "/diffusion/edit/nocreate/",
    "/diffusion/edit/form/default/", "/diffusion/synclog/", "/diffusion/symbol/main/",
    "/diffusion/identity/edit/form/default/",
]
# `wip/diffusion-tail-6`: R2's commits and paths Git can't read, whose
# `CommandException` PHP's controllers let through (the commit's branches,
# its raw diff, browsing a path missing at a commit), and R3's pages, whose
# working copy is outside the repositories' directory (PHP's, compared to
# check that), repository creation and the repository form pages:
# `--viewer-pages diffusion-tail-6 <phsid>`, as alice and admin.
DIFFUSION_TAIL_6_PAGES = [
    "/diffusion/2/commit/9f1c2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c/branches/",
    "/diffusion/2/commit/a0b1c2d3e4f5061728394a5b6c7d8e9f00112233/branches/",
    "/diffusion/2/commit/b1c2d3e4f5a6071829304a5b6c7d8e9f00112244/branches/",
    "/diffusion/2/commit/9f1c2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c/?diff=1",
    "/diffusion/2/commit/a0b1c2d3e4f5061728394a5b6c7d8e9f00112233/?diff=1",
    "/diffusion/2/commit/b1c2d3e4f5a6071829304a5b6c7d8e9f00112244/?diff=1",
    "/diffusion/2/browse/master/dir/;20fb56cd8ff000f2f791dc647906b4c5a9bef267",
    "/diffusion/2/browse/master/dir;20fb56cd8ff000f2f791dc647906b4c5a9bef267",
    "/diffusion/2/browse/master/dir/a.txt;20fb56cd8ff000f2f791dc647906b4c5a9bef267",
    "/diffusion/2/browse/master/dir/b.txt;v1", "/diffusion/2/browse/master/dir/b.txt;v2",
    "/diffusion/2/browse/master/dir;v1", "/diffusion/2/browse/master/link;v1",
    # A repository's lint, which PHP's controller can't draw
    # (RuntimeException), at the branch and at a path.
    "/diffusion/2/lint/", "/diffusion/2/lint/master/dir/",
    "/source/fabrique-contract/clone/", "/source/fabrique-contract/",
    # Repository creation without "Can Create Repositories" (alice: the
    # application's policy exception; admin: PHP's form) and the
    # repository form pages Rust doesn't draw (alice: the edit policy
    # exception).
    "/diffusion/edit/", "/diffusion/edit/?vcs=git", "/diffusion/edit/?vcs=hg",
    "/diffusion/edit/form/default/", "/diffusion/edit/form/default/?vcs=git",
    "/diffusion/edit/nocreate/", "/diffusion/edit/1/page/policies/",
    "/diffusion/edit/2/page/policies/", "/diffusion/edit/2/page/symbols/",
    "/diffusion/edit/3/page/symbols/",
]
# The same for a logged-out visitor of a public install (R2 is public
# there). `--viewer-pages diffusion-tail-6-anonymous`.
DIFFUSION_TAIL_6_VISITOR_PAGES = DIFFUSION_TAIL_6_PAGES[:15]
# `wip/diffusion-tail-7`: R2's imported commits Git doesn't have (empty,
# no longer existing, one unpublished), the previous commit of a file
# through a commit Diffusion hasn't imported (PHP's fatal error), the
# sync logs, repository creation (alice: the policy exception; admin: the
# chooser and the Git form), the picture form, the Policies and Symbols
# pages of the repository form and the identity form's builtin form:
# `--viewer-pages diffusion-tail-7 <phsid>`, as alice and admin.
DIFFUSION_TAIL_7_PAGES = [
    "/diffusion/2/commit/9f1c2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c/",
    "/diffusion/2/commit/a0b1c2d3e4f5061728394a5b6c7d8e9f00112233/",
    "/diffusion/2/commit/b1c2d3e4f5a6071829304a5b6c7d8e9f00112244/",
    "/R2:9f1c2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c",
    "/R2:a0b1c2d3e4f5061728394a5b6c7d8e9f00112233",
    "/R2:b1c2d3e4f5a6071829304a5b6c7d8e9f00112244",
    "/diffusion/2/browse/master/dir/b.txt;81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4"
    "?before=59965686ade70d003a571d2352862b01b4c3c3b8",
    "/diffusion/2/browse/master/dir/b.txt;59965686ade70d003a571d2352862b01b4c3c3b8"
    "?before=59965686ade70d003a571d2352862b01b4c3c3b8",
    "/diffusion/synclog/", "/diffusion/synclog/query/all/",
    "/diffusion/synclog/query/edit/",
    "/diffusion/edit/", "/diffusion/edit/?vcs=git", "/diffusion/edit/form/default/",
    "/diffusion/edit/form/default/?vcs=git",
    "/diffusion/picture/2/", "/diffusion/picture/3/",
    "/diffusion/edit/2/page/policies/", "/diffusion/edit/2/page/symbols/",
    "/diffusion/edit/3/page/policies/", "/diffusion/edit/3/page/symbols/",
    "/diffusion/identity/edit/form/default/",
]
# The same for a logged-out visitor of a public install (R2 is public
# there): the commits and the previous commit of a file.
# `--viewer-pages diffusion-tail-7-anonymous`.
DIFFUSION_TAIL_7_VISITOR_PAGES = DIFFUSION_TAIL_7_PAGES[:8]
# `wip/diffusion-tail-8`: the commits `seed-diffusion-tail-8.py` gives
# timelines (subscribers, project tags added and removed, comments by
# alice and admin), by their two URIs: `--viewer-pages diffusion-tail-8
# <phsid>`, as alice and admin, after the seed.
DIFFUSION_TAIL_8_PAGES = [
    "/diffusion/2/commit/9f1c2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c/",
    "/diffusion/2/commit/a0b1c2d3e4f5061728394a5b6c7d8e9f00112233/",
    "/R2:9f1c2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c",
    "/R2:a0b1c2d3e4f5061728394a5b6c7d8e9f00112233",
]
# The same for a logged-out visitor of a public install (R2 is public
# there), after the seed. `--viewer-pages diffusion-tail-8-anonymous`.
DIFFUSION_TAIL_8_VISITOR_PAGES = DIFFUSION_TAIL_8_PAGES
# `wip/tag-order-1`: commit pages with changes (their paths panel) and
# without (R2:9f1c2e3d4b5a, no panel), whose output depends on the
# viewer's paths panel setting: alice's is shown once
# `seed-differential-tail-4.py` has run, admin's stays hidden. Not R2's
# other two seeded commits, which `seed-feed-tail-4.py` audits (left to
# PHP then), so the list gives the same result anywhere in the tag order:
# `--viewer-pages tag-order-1 <phsid>`, as alice and admin.
TAG_ORDER_1_PAGES = [
    "/R2:81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4",
    "/diffusion/2/commit/20fb56cd8ff000f2f791dc647906b4c5a9bef267/",
    "/R2:9f1c2e3d4b5a69788796a5b4c3d2e1f00f1e2d3c",
]
# The same for a logged-out visitor of a public install (no global default:
# the panel hidden). `--viewer-pages tag-order-1-anonymous`.
TAG_ORDER_1_VISITOR_PAGES = TAG_ORDER_1_PAGES
# `wip/people-tail`: the profile form of alice (4), admin (1), emilio
# (87) and valentin (83), the advanced people search, people searches
# with a fulltext query: `--viewer-pages people-tail <phsid>`, as each.
# `wip/people-tail-2`: the picture forms of alice and admin, the SSH keys
# panels of alice and admin.
PEOPLE_TAIL_PAGES = [
    "/people/editprofile/4/", "/people/editprofile/1/", "/people/editprofile/87/",
    "/people/editprofile/83/", "/people/query/advanced/", "/people/?query=alice",
    "/people/?query=bob&isDisabled=false", "/people/manage/4/", "/people/manage/1/",
    "/people/picture/4/", "/people/picture/1/", "/settings/user/alice/page/ssh/",
    "/settings/user/admin/page/ssh/",
]
# `wip/people-tail-3`: the Manage pages of the users
# `seed-people-tail-3.py` gives transactions (zybo 8, pmenzel 9,
# waqar.ahmed 10, mferreiro 11, RuslanSemchenko 12), and of one without
# (alice 4); the profiles and the feed which show their stories (renames,
# administrators, profile edits; approvals and disabling are never in
# feed): `--viewer-pages people-tail-3 <phsid>`, as alice and admin.
PEOPLE_TAIL_3_PAGES = [
    "/people/manage/8/", "/people/manage/9/", "/people/manage/10/", "/people/manage/11/",
    "/people/manage/12/", "/people/manage/4/", "/p/RuslanSemchenko/", "/p/admin/",
    "/p/mferreiro/", "/p/waqar.ahmed/", "/p/zybo/", "/p/pmenzel/", "/feed/",
    "/feed/query/all/",
]
# `wip/people-tail-4`: the settings pages of panel keys PHP answers with
# a 404 (unknown keys, the panels Mozilla removed), the settings list's
# queries and the global defaults (PHP's redirect and policy exception for
# users, administrators' forms are PHP's), the invites' list (PHP's 403
# for users): `--viewer-pages people-tail-4 <phsid>`, as alice. Visitors
# get the login page of each: `people-tail-4-anonymous`.
PEOPLE_TAIL_4_PAGES = [
    "/settings/user/alice/page/bogus/", "/settings/user/alice/page/notifications/",
    "/settings/user/alice/page/conpherence/", "/settings/user/alice/page/vcspassword/",
    "/settings/user/emilio/page/bogus/", "/settings/query/all/",
    "/settings/query/advanced/", "/settings/builtin/global/",
    "/settings/builtin/global/page/datetime/", "/settings/builtin/global/page/display/",
    "/people/invite/", "/people/invite/query/all/",
]
PEOPLE_TAIL_4_VISITOR_PAGES = PEOPLE_TAIL_4_PAGES + [
    "/settings/user/alice/page/password/", "/settings/user/alice/page/external/",
    "/settings/user/alice/page/search/", "/settings/user/alice/page/datetime/",
]
# `wip/people-tail-5`: the `search` page of the settings edit engine
# (alice's and admin's own, and the other's policy exception), the global
# defaults' form (administrators; users get its policy exception), the
# empty advanced searches of the settings list and activity logs, people
# searches by creation date (`YYYY-MM-DD` dates and epochs):
# `--viewer-pages people-tail-5 <phsid>`, as alice and admin. Visitors get
# the login page of each: `people-tail-5-anonymous`.
PEOPLE_TAIL_5_PAGES = [
    "/settings/user/alice/page/search/", "/settings/user/admin/page/search/",
    "/settings/builtin/global/", "/settings/builtin/global/page/datetime/",
    "/settings/builtin/global/page/language/",
    "/settings/builtin/global/page/diff/",
    "/settings/builtin/global/page/display/",
    "/settings/builtin/global/page/editor/",
    "/settings/builtin/global/page/search/",
    "/settings/builtin/global/page/emaildelivery/",
    "/settings/builtin/global/page/emailformat/",
    "/settings/query/advanced/", "/people/logs/query/advanced/",
    "/people/?createdStart=2020-01-01", "/people/?createdEnd=2015-06-30",
    "/people/?createdStart=1500000000&order=oldest",
    "/people/?createdStart=2018-01-01&createdEnd=2019-01-01&isDisabled=false",
]
PEOPLE_TAIL_5_VISITOR_PAGES = PEOPLE_TAIL_5_PAGES
# `wip/people-tail-6`: people searches built from the request with orders
# the query doesn't have (its first builtin order), an alias, `relevance`
# with and without a fulltext query, "Has MFA" (administrators'; no field
# of other users), fields given as arrays (PHP's exception), the invite form (users' 403; administrators' form is
# PHP's) and the creation forms: `--viewer-pages people-tail-6 <phsid>`,
# as alice and admin. Visitors get the login page of each:
# `people-tail-6-anonymous`.
PEOPLE_TAIL_6_PAGES = [
    "/people/?order=username", "/people/?nameLike=bob&order=username",
    "/people/?order=created", "/people/?order=relevance",
    "/people/?query=al&order=relevance", "/people/?query=alice&order=relevance",
    "/people/?query=mozilla&order=relevance&isDisabled=false",
    "/people/?order=bogus&isBot=false", "/people/?mfa=1", "/people/?mfa=0",
    "/people/?mfa=true&order=oldest", "/people/invite/send/", "/people/create/",
    "/people/new/standard/", "/people/new/bot/", "/people/new/bogus/",
    "/people/?usernames[]=alice", "/people/?nameLike=a&order[]=oldest",
    "/people/?isSystemAgent[]=1", "/people/?mfa[]=1",
]
PEOPLE_TAIL_6_VISITOR_PAGES = PEOPLE_TAIL_6_PAGES
# `wip/transactions-tail-2`: the form lists of every edit engine and their
# builtin queries, the dialogs of saved forms and the sort pages (PHP's
# policy exceptions for alice), and the Conduit console's pages of the
# methods with documentation pages: `--viewer-pages transactions-tail-2
# <phsid>`, as alice and admin.
TRANSACTIONS_TAIL_2_PAGES = [
    "/transactions/editengine/differential.revision/",
    "/transactions/editengine/differential.revision/query/all/",
    "/transactions/editengine/differential.revision/query/create/",
    "/transactions/editengine/differential.revision/query/modify/",
    "/transactions/editengine/calendar.event/",
    "/transactions/editengine/files.file/query/create/",
    "/transactions/editengine/projects.project/query/modify/",
    "/transactions/editengine/transactions.editengine.config/",
    "/transactions/editengine/differential.revision/defaultcreate/1/",
    "/transactions/editengine/differential.revision/edit/2/",
    "/transactions/editengine/differential.revision/lock/1/",
    "/transactions/editengine/differential.revision/reorder/2/",
    "/transactions/editengine/differential.revision/disable/1/",
    "/transactions/editengine/differential.revision/sort/create/",
    "/transactions/editengine/differential.revision/sort/edit/",
    "/transactions/editengine/transactions.editengine.config/sort/create/",
    "/transactions/editengine/calendar.event/sort/create/",
    "/transactions/editengine/files.file/sort/create/",
    "/transactions/editengine/files.file/sort/edit/",
    "/transactions/editengine/projects.project/sort/create/",
    "/transactions/editengine/projects.project/sort/edit/",
] + [f"/conduit/method/{method}/" for method in (
    "almanac.binding.edit",
    "almanac.binding.search",
    "almanac.device.edit",
    "almanac.device.search",
    "almanac.interface.edit",
    "almanac.interface.search",
    "almanac.namespace.edit",
    "almanac.namespace.search",
    "almanac.network.edit",
    "almanac.network.search",
    "almanac.service.edit",
    "almanac.service.search",
    "calendar.event.edit",
    "calendar.event.search",
    "dashboard.panel.edit",
    "differential.changeset.search",
    "differential.diff.search",
    "differential.revision.edit",
    "differential.revision.search",
    "diffusion.commit.edit",
    "diffusion.commit.search",
    "diffusion.repository.edit",
    "diffusion.repository.search",
    "diffusion.uri.edit",
    "edge.search",
    "file.search",
    "harbormaster.artifact.search",
    "harbormaster.build.edit",
    "harbormaster.build.search",
    "harbormaster.buildable.edit",
    "harbormaster.buildable.search",
    "harbormaster.buildplan.edit",
    "harbormaster.buildplan.search",
    "harbormaster.log.search",
    "harbormaster.sendmessage",
    "harbormaster.step.edit",
    "harbormaster.step.search",
    "harbormaster.target.search",
    "internal.commit.search",
    "portal.edit",
    "portal.search",
    "project.edit",
    "project.search",
    "transaction.search",
    "user.edit",
    "user.search",
)]
# `wip/search-tail-2`: the mute dialogs of a file and of Herald rules
# (global, alice's, one which doesn't exist), the flag dialogs of a file,
# Herald rules, a commit, a build plan and a build log, as pages, and the
# pages whose curtains link them: `--viewer-pages search-tail-2 <phsid>`,
# as alice and admin.
SEARCH_TAIL_2_PAGES = [
    "/subscriptions/mute/PHID-FILE-w2zp4zhb3p575ymjr3ta/",
    "/subscriptions/mute/PHID-HRUL-qfiuh4wcceqot7c3zeoq/",
    "/subscriptions/mute/PHID-HRUL-minealice000019/",
    "/subscriptions/mute/PHID-HRUL-doesnotexist/",
    "/flag/edit/PHID-FILE-w2zp4zhb3p575ymjr3ta/",
    "/flag/edit/PHID-HRUL-qfiuh4wcceqot7c3zeoq/",
    "/flag/edit/PHID-HRUL-minedave0000018/",
    "/flag/edit/PHID-CMIT-3eggks6trcbkxwbswzns/",
    "/flag/edit/PHID-HMCP-o4d7wsnufwwlxwvd7zjk/",
    "/flag/edit/PHID-FILE-fpussfnnrzknyahikh2r/",
    "/F54", "/H1", "/H19",
]

# `wip/transactions-tail-3`: the edit engines' pages nginx sent to PHP
# (form previews, field defaults, "No Create Permission", the form of
# forms) and the advanced searches and "Saved Queries" pages of their
# lists: `--viewer-pages transactions-tail-3 <phsid>`, as alice and admin.
EDIT_ENGINE_KEYS = ("calendar.event", "differential.revision", "files.file",
                    "projects.project", "transactions.editengine.config")
TRANSACTIONS_TAIL_3_PAGES = [
    "/transactions/editengine/query/advanced/",
    "/transactions/editengine/query/edit/",
] + [f"/transactions/editengine/{engine}/{page}"
     for engine in EDIT_ENGINE_KEYS
     for page in ("query/advanced/", "query/edit/", "edit/nocreate/")] + [
    "/transactions/editengine/transactions.editengine.config/edit/form/default/",
    "/transactions/editengine/differential.revision/view/1/",
    "/transactions/editengine/differential.revision/view/2/",
    "/transactions/editengine/differential.revision/defaults/1/",
    "/transactions/editengine/differential.revision/defaults/2/",
] + [f"/transactions/editengine/{engine}/{page}/default/"
     for engine in ("files.file", "projects.project", "transactions.editengine.config")
     for page in ("view", "defaults")]
# The same pages for a logged-out visitor of a public install
# (`--viewer-pages transactions-tail-3-anonymous none`): the previews of
# builtin forms, the login page of the others.
TRANSACTIONS_TAIL_3_VISITOR_PAGES = TRANSACTIONS_TAIL_3_PAGES
# `wip/transactions-tail-4`: the builtin form of calendar events (a
# prototype, on in the development stack): its preview (a new event at the
# next hour of the viewer's zone, its invitee the viewer), its defaults
# form and its dialogs as pages: `--viewer-pages transactions-tail-4
# <phsid>`, as alice and admin, on any copy (the pages read no seed).
TRANSACTIONS_TAIL_4_PAGES = [
    f"/transactions/editengine/calendar.event/{page}/default/"
    for page in ("view", "defaults", "lock", "reorder", "disable", "defaultcreate",
                 "defaultedit", "save")]
# The same pages for a logged-out visitor of a public install
# (`--viewer-pages transactions-tail-4-anonymous none`): the preview (its
# invitee "Unknown Object (????)"), the login page of the others.
TRANSACTIONS_TAIL_4_VISITOR_PAGES = TRANSACTIONS_TAIL_4_PAGES
HARBORMASTER_TAIL_PAGES = [
    "/B1", "/B2", "/harbormaster/build/1/", "/harbormaster/build/1/0/",
    "/harbormaster/build/1/1/", "/harbormaster/build/2/", "/harbormaster/build/2/0/",
    "/harbormaster/build/2/1/", "/harbormaster/build/1/?l=0", "/harbormaster/plan/1/",
    "/harbormaster/plan/2/", "/harbormaster/step/view/1/", "/harbormaster/step/view/3/",
    "/harbormaster/step/view/4/", "/harbormaster/step/edit/3/", "/harbormaster/step/edit/4/",
    "/harbormaster/plan/edit/2/", "/harbormaster/", "/harbormaster/build/",
    "/harbormaster/plan/", "/harbormaster/unit/1/", "/harbormaster/lint/1/",
    "/harbormaster/log/view/1/", "/harbormaster/log/view/3/", "/harbormaster/log/view/4/",
    "/D52", "/D53",
    # Plan 2 is for administrators: its policy exception for the others.
    "/harbormaster/plan/behavior/2/arc-land/", "/harbormaster/plan/disable/2/",
    "/harbormaster/plan/run/2/", "/harbormaster/step/add/2/",
    "/harbormaster/step/new/2/HarbormasterHTTPRequestBuildStepImplementation/",
    "/harbormaster/step/delete/4/",
]

# `wip/harbormaster-tail-2`: after `seed-harbormaster-tail.py` then
# `seed-harbormaster-tail-2.py` on a fresh copy, the CI results of the
# autotargets PHP created (B3 on D1, B4 on D9104: Arcanist lint and unit
# targets, without configuration, with repository variables), and the
# bots' results on B1 and B2's builds: `--viewer-pages harbormaster-tail-2
# <phsid>`, as admin and alice. The autoplan's page (plan 3) is PHP's.
HARBORMASTER_TAIL_2_PAGES = [
    "/B1", "/B2", "/B3", "/B4", "/harbormaster/build/1/", "/harbormaster/build/2/",
    "/harbormaster/build/3/", "/harbormaster/build/4/", "/harbormaster/build/3/?l=0",
    "/harbormaster/unit/1/", "/harbormaster/unit/3/", "/harbormaster/unit/4/",
    "/harbormaster/lint/1/", "/harbormaster/lint/3/", "/harbormaster/lint/4/",
    "/harbormaster/unit/view/13/", "/harbormaster/unit/view/14/",
    "/harbormaster/unit/view/16/", "/harbormaster/unit/view/17/",
    "/harbormaster/step/view/5/", "/harbormaster/step/view/6/",
    "/harbormaster/", "/harbormaster/build/", "/harbormaster/plan/",
    "/D1", "/D9104", "/D52", "/D53", "/D1?id=1",
]

# The pages of `wip/harbormaster-tail-3`, after `seed-harbormaster-tail-3.py`
# (logs 3, closed, and 4, live, on build 1): build logs with a line range
# (each line number of a log links there), the logs' pages and their
# build's, and line ranges of a log which doesn't exist or of line 0.
HARBORMASTER_TAIL_3_PAGES = [
    "/harbormaster/log/view/1/$2", "/harbormaster/log/view/1/$2-4",
    "/harbormaster/log/view/2/$3-1", "/harbormaster/log/view/1/$0",
    "/harbormaster/log/view/3/", "/harbormaster/log/view/3/$150",
    "/harbormaster/log/view/3/$150-152", "/harbormaster/log/view/3/$1-2000",
    "/harbormaster/log/view/4/", "/harbormaster/log/view/4/$60",
    "/harbormaster/log/view/99/$3", "/harbormaster/build/1/", "/B1",
]

# The pages of `wip/harbormaster-tail-4`, after `seed-harbormaster-tail-4.py`
# (on a public copy for visitors): the buildables, builds, runs, lint and
# unit results, logs and build lists of public revisions (B3, B4: the
# autoplan's, visible to everyone; B5: a manual run of "Try Build", visible
# to users only, whose build, logs and results raise the plan's policy
# exception: the login page for visitors), as alice, admin and visitors.
HARBORMASTER_TAIL_4_PAGES = [
    "/B3", "/B4", "/B5", "/B1",
    "/harbormaster/build/3/", "/harbormaster/build/3/1/", "/harbormaster/build/4/",
    "/harbormaster/build/5/", "/harbormaster/build/5/1/", "/harbormaster/build/5/2/",
    "/harbormaster/build/1/",
    "/harbormaster/lint/3/", "/harbormaster/unit/3/", "/harbormaster/lint/4/",
    "/harbormaster/unit/4/", "/harbormaster/lint/5/", "/harbormaster/unit/5/",
    "/harbormaster/unit/view/13/", "/harbormaster/unit/view/14/",
    "/harbormaster/unit/view/15/", "/harbormaster/unit/view/1/",
    "/harbormaster/log/view/3/", "/harbormaster/log/view/4/$1-2",
    "/harbormaster/log/download/3/", "/harbormaster/log/download/1/",
    "/harbormaster/", "/harbormaster/build/", "/harbormaster/build/query/all/",
    "/harbormaster/build/query/active/", "/harbormaster/build/query/completed/",
    "/harbormaster/build/query/waiting/", "/harbormaster/build/query/failed/",
    "/harbormaster/plan/2/", "/harbormaster/plan/query/all/",
    "/harbormaster/plan/behavior/1/hold-drafts/", "/harbormaster/plan/behavior/1/arc-land/",
    "/harbormaster/plan/behavior/1/buildable/", "/harbormaster/plan/behavior/1/restartable/",
    "/harbormaster/plan/behavior/1/runnable/", "/harbormaster/plan/behavior/1/nope/",
    "/D9150", "/D9151", "/D9152",
]

# The pages of `wip/harbormaster-tail-5`, after `seed-harbormaster-tail-4.py`
# and `seed-harbormaster-tail-5.py` (on a public copy for visitors), as
# alice, admin and visitors: the standalone log fragments of the dump's
# logs (plan 1, users only), of the logs of "Admin Build" (administrators
# only: the plan's policy exception for alice, the login page for
# visitors) and of "Open Build" (everyone on a public install), the steps
# without an ID and the creation form of plans (the policy exception of
# viewers without "Can Create Build Plans"). The seeded logs' IDs depend
# on the seeds run before: they are read from the copy's database.
def harbormaster_tail_5_pages():
    logs = {}
    out = subprocess.run(
        ["docker", "exec", "-i", os.environ["PHAB_COMPARE_DB"], "mysql", "-uroot",
         "-ppassword", "-N"],
        input="SELECT p.name, MIN(l.id) FROM phabricator_harbormaster.harbormaster_buildlog l "
              "JOIN phabricator_harbormaster.harbormaster_buildtarget t "
              "ON t.phid = l.buildTargetPHID "
              "JOIN phabricator_harbormaster.harbormaster_build b ON b.phid = t.buildPHID "
              "JOIN phabricator_harbormaster.harbormaster_buildplan p "
              "ON p.phid = b.buildPlanPHID "
              "WHERE p.name IN ('Admin Build', 'Open Build') GROUP BY p.name",
        capture_output=True, text=True, check=True).stdout
    for line in out.strip().splitlines():
        name, log = line.split("\t")
        logs[name] = log
    if len(logs) != 2:
        raise SystemExit("harbormaster-tail-5: run seed-harbormaster-tail-5.py first")
    pages = [
        "/harbormaster/log/render/1/", "/harbormaster/log/render/1/$2-4",
        "/harbormaster/log/render/2/$3", "/harbormaster/log/render/99/",
        "/harbormaster/step/add/", "/harbormaster/step/edit/", "/harbormaster/step/delete/",
        "/harbormaster/plan/edit/", "/harbormaster/plan/edit/form/default/",
    ]
    for log in (logs["Admin Build"], logs["Open Build"]):
        pages += [f"/harbormaster/log/render/{log}/", f"/harbormaster/log/render/{log}/$1",
                  f"/harbormaster/log/view/{log}/"]
    return pages


# The pages of `wip/harbormaster-tail-6`, after `seed-harbormaster-tail-6.py`
# (on a public copy for visitors), as alice, admin and visitors: the HTTP
# step of "Waiting Build" (its "When Complete" setting under "Next Steps",
# its timeline of settings named by their options), its plan, edit form,
# step list and "Run Plan Manually" dialog (policy exceptions for alice,
# the login page for visitors), and the download dialog of the log still
# being written on build 1 ("Wait Patiently"). The IDs are read from the
# copy's database.
def harbormaster_tail_6_pages():
    out = subprocess.run(
        ["docker", "exec", "-i", os.environ["PHAB_COMPARE_DB"], "mysql", "-uroot",
         "-ppassword", "-N"],
        input="SELECT p.id, s.id FROM phabricator_harbormaster.harbormaster_buildplan p "
              "JOIN phabricator_harbormaster.harbormaster_buildstep s "
              "ON s.buildPlanPHID = p.phid WHERE p.name = 'Waiting Build'; "
              "SELECT id FROM phabricator_harbormaster.harbormaster_buildlog "
              "WHERE phid = 'PHID-HMCL-tail6livelog000'",
        capture_output=True, text=True, check=True).stdout.split()
    if len(out) != 3:
        raise SystemExit("harbormaster-tail-6: run seed-harbormaster-tail-6.py first")
    plan, step, log = out
    return [
        f"/harbormaster/step/view/{step}/", f"/harbormaster/step/edit/{step}/",
        f"/harbormaster/plan/{plan}/", f"/harbormaster/plan/run/{plan}/",
        f"/harbormaster/step/add/{plan}/", f"/harbormaster/log/download/{log}/",
        f"/harbormaster/log/view/{log}/", "/harbormaster/build/1/",
    ]


# The pages of `wip/herald-tail-4`, after `seed-herald-tail-4.py`, as alice
# and admin: the pages, edit forms and disable dialogs of the rules of every
# other adapter (commits, projects, outbound mail, calendar events, Herald
# rules, diffs; global and personal), the tagged webhook's page, the
# webhook creation form, the webhooks' advanced search and Saved Queries,
# and the transaction views of the transcripts the rules' saves wrote
# (`HeraldRuleAdapter`'s, with the rule transactions' titles). The IDs are
# read from the copy's database.
def herald_tail_4_pages():
    def rows(sql):
        out = subprocess.run(
            ["docker", "exec", "-i", os.environ["PHAB_COMPARE_DB"], "mysql", "-uroot",
             "-ppassword", "-N"], input=sql, capture_output=True, text=True,
            check=True).stdout
        return [line.split("\t") for line in out.strip().splitlines()]
    rules = [rule_id for (rule_id, rule_type) in rows(
        "SELECT id, ruleType FROM phabricator_herald.herald_rule "
        "WHERE name LIKE 'Tail 4:%' ORDER BY id") if rule_type != "object"]
    if not rules:
        raise SystemExit("herald-tail-4: run seed-herald-tail-4.py first")
    pages = []
    for rule_id in rules:
        pages += [f"/H{rule_id}", f"/herald/edit/{rule_id}/",
                  f"/herald/disable/{rule_id}/disable/", f"/herald/disable/{rule_id}/enable/"]
    hooks = rows("SELECT id FROM phabricator_herald.herald_webhook WHERE name = 'Tail 4 Hook'")
    pages += [f"/herald/webhook/view/{hook}/" for (hook,) in hooks]
    pages += ["/herald/webhook/edit/", "/herald/webhook/query/advanced/",
              "/herald/webhook/query/edit/"]
    pages += [f"/herald/transcript/{transcript}/xactions/" for (transcript,) in rows(
        "SELECT t.id FROM phabricator_herald.herald_transcript t JOIN "
        "phabricator_herald.herald_rule r ON r.phid = t.objectPHID "
        "WHERE r.name LIKE 'Tail 4:%' AND r.ruleType != 'object' ORDER BY t.id")]
    return pages


# The pages of `wip/herald-tail-5`, after `seed-herald-tail-4.py`, as alice
# and admin, and as a logged-out visitor of a public install: the commit
# object rule's page, edit form and disable dialogs, the object rule form
# without an object (PHP's exception), the webhook's page and dialogs (the
# login page for visitors), the webhook creation form (the policy
# exception for non-administrators), and the rules, fields and profile
# views of the transcripts where a rule about rules ran. The IDs are read
# from the copy's database.
def herald_tail_5_pages():
    def rows(sql):
        out = subprocess.run(
            ["docker", "exec", "-i", os.environ["PHAB_COMPARE_DB"], "mysql", "-uroot",
             "-ppassword", "-N"], input=sql, capture_output=True, text=True,
            check=True).stdout
        return [line.split("\t") for line in out.strip().splitlines()]
    rules = rows("SELECT id FROM phabricator_herald.herald_rule "
                 "WHERE name LIKE 'Tail 4:%' AND ruleType = 'object' ORDER BY id")
    if not rules:
        raise SystemExit("herald-tail-5: run seed-herald-tail-4.py first")
    pages = []
    for (rule_id,) in rules:
        pages += [f"/H{rule_id}", f"/herald/edit/{rule_id}/",
                  f"/herald/disable/{rule_id}/disable/", f"/herald/disable/{rule_id}/enable/"]
    pages.append("/herald/edit/?content_type=commit&rule_type=object")
    for (hook,) in rows("SELECT id FROM phabricator_herald.herald_webhook "
                        "WHERE name = 'Tail 4 Hook'"):
        pages += [f"/herald/webhook/view/{hook}/", f"/herald/webhook/test/{hook}/",
                  f"/herald/webhook/key/view/{hook}/", f"/herald/webhook/key/cycle/{hook}/"]
    pages.append("/herald/webhook/edit/")
    for (transcript,) in rows(
            "SELECT t.id FROM phabricator_herald.herald_transcript t JOIN "
            "phabricator_herald.herald_rule r ON r.phid = t.objectPHID "
            "WHERE r.name LIKE 'Tail 4:%' AND LENGTH(t.ruleTranscripts) > 0 "
            "AND t.ruleTranscripts != 'a:0:{}' ORDER BY t.id"):
        pages += [f"/herald/transcript/{transcript}/{view}"
                  for view in ("", "fields/", "profile/")]
    return pages


# The pages of `wip/projects-tail-6`, after `seed-projects-tail-6.py`, as
# alice and admin (`projects-tail-6`) and as a logged-out visitor of a
# public install (`projects-tail-6-anonymous`): the pages, menus and forms
# of subprojects and milestones, their parents' lists, the policy
# exceptions of subprojects and milestones the viewer can't see (their
# own policy, their parent's), the builtin queries' advanced searches, and
# for visitors the "No Create Permission" login page. The IDs are read
# from the copy's database, so the lists don't depend on what ran before.
def projects_tail_6_pages(anonymous=False):
    out = subprocess.run(
        ["docker", "exec", "-i", os.environ["PHAB_COMPARE_DB"], "mysql", "-uroot",
         "-ppassword", "-N"],
        input="SELECT name, id FROM phabricator_project.project WHERE name LIKE 'Tail6 %'",
        capture_output=True, text=True, check=True).stdout
    ids = dict(line.split("\t") for line in out.strip().splitlines() if line)
    if "Tail6 Parent" not in ids:
        raise SystemExit("projects-tail-6: run seed-projects-tail-6.py first")
    pages = []
    shown = ["Tail6 Parent", "Tail6 Sub", "Tail6 Sprint 1", "Tail6 Sub Sprint", "Tail6 Deep",
             "Tail6 Archived Sub"]
    for name in shown:
        pid = ids[name]
        pages += [f"/project/{page}/{pid}/" for page in (
            "profile", "view", "members", "subprojects", "manage")]
        if not anonymous:
            pages += [f"/project/{pid}/item/configure/", f"/project/{pid}/item/configure/global/",
                      f"/project/picture/{pid}/", f"/project/edit/{pid}/",
                      f"/project/warning/{pid}/", f"/project/members/{pid}/add/",
                      f"/project/edit/?parent={pid}", f"/project/edit/?milestone={pid}"]
    pages.append("/tag/tail6_sub/")
    for name in ("Tail6 Private Sub", "Tail6 Hidden Child"):
        pid = ids[name]
        pages += [f"/project/profile/{pid}/", f"/project/members/{pid}/",
                  f"/project/manage/{pid}/"]
    if anonymous:
        pages += ["/project/query/advanced/?query=active", "/project/query/advanced/?query=all",
                  "/project/edit/nocreate/"]
    else:
        pages += ["/project/query/advanced/?query=active", "/project/query/advanced/?query=all",
                  "/project/query/advanced/?query=joined",
                  "/project/query/advanced/?query=watching",
                  # The policy control of a member of subprojects.
                  "/project/edit/1/", f"/project/edit/{ids['Tail6 Parent']}/"]
    return pages


# The pages to check per viewer, with `--viewer-pages`: the imported
# Mozilla users author, review or commented on some of the revisions.
# The pages of `wip/dashboards-tail`, after `seed-wide-dashboards.php` on a
# fresh copy, as admin, alice or emilio: the menus' configuration and item
# pages, the dashboards of every engine's query panels (W1-W80, with and
# without limits), the text and tab panels (W81, W82) and alice's personal
# home dashboard and favorites form; since `wip/dashboards-tail-2`, the
# panels edited after their creation (W83-W85).
DASHBOARD_PAGES = [
    "/", "/home/", "/favorites/",
    "/home/menu/configure/", "/home/menu/configure/custom/", "/home/menu/configure/global/",
    "/favorites/menu/configure/", "/favorites/menu/configure/custom/",
    "/favorites/menu/configure/global/",
    "/project/1/item/configure/", "/project/2/item/configure/",
    "/project/2/item/configure/global/", "/project/3/item/configure/global/",
    "/home/menu/view/21/", "/home/menu/view/22/", "/home/menu/view/23/",
    "/project/2/item/view/24/", "/project/2/item/view/25/",
    # `wip/dashboards-tail-2`: the builtin home page item of the dump's
    # home menu, and the edit forms of its items of applications Mozilla's
    # install lacks (Diviner, Pholio).
    "/home/menu/view/3/", "/home/menu/edit/17/", "/home/menu/edit/20/",
    "/favorites/menu/edit/25/",
] + [f"/dashboard/view/{id}/" for id in range(1, 17)] + [
    f"/W{id}" for id in range(1, 86)
] + [f"/dashboard/panel/render/{id}/" for id in range(1, 86)]

# `wip/dashboards-tail-2` (second pass), as alice or admin, on the dump
# (`seed-wide-dashboards.php` changes none of them): the advanced search
# and "Saved Queries" pages of dashboards, panels and portals, the create
# forms of portals and the builtin create forms of dashboards and portals.
DASHBOARDS_TAIL_2_PAGES = [
    "/dashboard/query/advanced/", "/dashboard/query/edit/",
    "/dashboard/panel/query/advanced/", "/dashboard/panel/query/edit/",
    "/portal/query/advanced/", "/portal/query/edit/",
    "/portal/edit/", "/portal/edit/form/default/", "/dashboard/edit/form/default/",
]

# `wip/dashboards-tail-2` (second pass), for a logged-out visitor of a
# public install after `seed-public-install.sh`, a restart of the copy's
# PHP, then `seed-wide-dashboards.php` (whose dashboards and panels get the
# install's most open policy, "public"): every dashboard, panel and
# standalone panel page, the query panels of builtin queries only users
# have showing PHP's exception.
DASHBOARDS_TAIL_2_VISITOR_PAGES = [f"/dashboard/view/{id}/" for id in range(1, 17)] + [
    f"/W{id}" for id in range(1, 86)] + [f"/dashboard/panel/render/{id}/" for id in range(1, 86)] + [
    # Then `seed-dashboards-tail-2.php`: the portal, its items (two
    # dashboards, a label, a link) and its lists.
    "/portal/view/1/", "/portal/view/1/view/26/", "/portal/view/1/view/27/",
    "/portal/view/1/view/28/", "/portal/view/1/view/29/", "/portal/", "/portal/query/all/",
    # The install dialogs, for users only: PHP's login page.
    "/dashboard/install/1/", "/dashboard/install/16/"]

# `wip/dashboards-tail-3`, as alice or admin, on a fresh copy after
# `seed-wide-dashboards.php`, `seed-dashboards-tail-2.php` then
# `seed-dashboards-tail-3.php`: dashboards with tags (the list's slim tags,
# four then "…"; the curtain's Tags, a restricted project; the timeline's
# tag changes: dashboards 1 and 16-18), the advanced search of builtin
# queries, the portal's "Manage Portal" page, the saved builtin project and
# repository forms in favorites, the main menu and form items, and the
# "No Create Permission" dialogs (PHP's for users). Compare `realdata`
# before `seed-dashboards-tail-3.php`: once it stores its project and
# repository forms, the project lists of `realdata` are PHP's ("configured
# project forms").
DASHBOARDS_TAIL_3_PAGES = [
    "/dashboard/", "/dashboard/query/all/", "/dashboard/query/authored/",
    "/dashboard/view/1/", "/dashboard/view/16/", "/dashboard/view/17/", "/dashboard/view/18/",
    "/portal/view/1/", "/portal/view/1/view/manage/", "/portal/", "/portal/query/all/",
] + [f"/dashboard/query/advanced/?query={key}" for key in ("all", "authored", "open")] + [
    f"/dashboard/panel/query/advanced/?query={key}" for key in ("all", "authored", "active")] + [
    "/portal/query/advanced/?query=all",
    "/", "/home/", "/favorites/", "/D1",
    "/favorites/menu/configure/", "/favorites/menu/configure/global/",
    "/favorites/menu/configure/custom/", "/favorites/menu/edit/25/",
    "/home/menu/configure/global/",
    "/favorites/menu/builtin/editengine.form(i5_VimI3wSkJ)/",
    "/favorites/menu/builtin/editengine.form(yt2nsFOVQ8fb)/",
    "/portal/view/1/configure/", "/portal/view/1/configure/global/",
    "/portal/view/1/edit/26/", "/portal/view/99/configure/",
    "/dashboard/edit/nocreate/", "/portal/edit/nocreate/",
]

# `wip/dashboards-tail-3`, for a logged-out visitor of a public install
# after `seed-public-install.sh`, a restart of the copy's PHP, then the
# three seeds: the tagged dashboards and their list, the portal and its
# "Manage Portal" item (no view for visitors), the 404 of its "Configure
# Menu" (and of a portal no one has), PHP 8's exception of its menu forms,
# and the login page of the "No Create Permission" dialogs.
DASHBOARDS_TAIL_3_VISITOR_PAGES = [
    "/dashboard/", "/dashboard/query/all/", "/dashboard/view/1/", "/dashboard/view/16/",
    "/dashboard/view/17/", "/dashboard/view/18/",
    "/portal/view/1/", "/portal/view/1/view/manage/", "/portal/",
    "/portal/view/1/configure/", "/portal/view/1/configure/global/",
    "/portal/view/1/configure/custom/", "/portal/view/99/configure/",
    "/portal/view/1/edit/0/", "/portal/view/1/edit/26/", "/portal/view/1/edit/999/",
    "/portal/view/99/edit/26/",
    "/dashboard/edit/nocreate/", "/portal/edit/nocreate/",
]

# `wip/dashboards-tail-4`, after `seed-dashboards-tail-4.php`, as alice and
# admin (`dashboards-tail-4`) and as a logged-out visitor of a public
# install (`dashboards-tail-4-anonymous`): tag changes which add and
# remove projects in the timelines of a dashboard and a portal, the
# header and timeline of a dashboard and a panel shared with a team (a
# project policy; the policy exception for those outside it), a dashboard
# shared then opened again, one visible to administrators, and their
# edit forms (the project policies selected). The IDs are read from the
# copy's database by name, so the lists don't depend on what ran before.
def dashboards_tail_4_pages(anonymous=False):
    def ids(sql):
        out = subprocess.run(
            ["docker", "exec", "-i", os.environ["PHAB_COMPARE_DB"], "mysql", "-uroot",
             "-ppassword", "-N"],
            input=sql, capture_output=True, text=True, check=True).stdout
        return dict(line.split("\t") for line in out.strip().splitlines() if line)
    dashboards = ids("SELECT name, id FROM phabricator_dashboard.dashboard "
                     "WHERE name LIKE 'Tail4: %'")
    panels = ids("SELECT name, id FROM phabricator_dashboard.dashboard_panel "
                 "WHERE name LIKE 'Tail4: %'")
    portals = ids("SELECT name, id FROM phabricator_dashboard.dashboard_portal "
                  "WHERE name LIKE 'Tail4: %'")
    if "Tail4: Frontend Team" not in dashboards:
        raise SystemExit("dashboards-tail-4: run seed-dashboards-tail-4.php first")
    pages = []
    for name in ("Tail4: Swapped Tags", "Tail4: Frontend Team", "Tail4: Opened Again",
                 "Tail4: Administrators"):
        pages.append(f"/dashboard/view/{dashboards[name]}/")
        if not anonymous:
            pages.append(f"/dashboard/edit/{dashboards[name]}/")
    panel = panels["Tail4: Build Team Notes"]
    pages += [f"/W{panel}", f"/dashboard/panel/render/{panel}/"]
    portal = portals["Tail4: Frontend Portal"]
    pages += [f"/portal/view/{portal}/", f"/portal/view/{portal}/view/manage/"]
    if not anonymous:
        pages += [f"/dashboard/panel/edit/{panel}/", f"/portal/edit/{portal}/"]
    return pages


# The dump's home menu items left to PHP before `wip/dashboards-tail-2`
# (as admin): the builtin home page item and the forms of the Diviner and
# Pholio items.
REALDATA_PAGES += [page for page in ("/home/menu/view/3/", "/home/menu/edit/17/",
                                     "/home/menu/edit/20/") if page not in REALDATA_PAGES]

# `wip/system-tail`: object names and the header's search box's jumps to
# files, Herald rules, buildables and panels (and the monograms of types
# Mozilla's install lacks, which name nothing), the empty call log of a
# viewer who made no calls (`--viewer-pages system-tail` as emilio too),
# as alice and admin.
SYSTEM_TAIL_PAGES = [f"/object/{name}/" for name in (
    "F1", "F5", "F42", "F0005", "F99999", "H1", "H3", "H012", "h9", "B1", "B2", "b1", "W1",
    "R1", "R2", "rVCT", "rFAB", "T1", "P1", "D1", "D9113", "@alice", "%23secure-revision")] + [
    "/search/?query=" + query for query in (
        "F1", "F5", "H3", "H1", "B1", "W1", "R2", "rVCT", "u%20alice", "u%20nobody",
        "p%20secure-revision", "U", "P")] + [
    "/conduit/log/", "/conduit/log/query/all/", "/conduit/log/query/viewer/"]
REALDATA_PAGES += [page for page in SYSTEM_TAIL_PAGES if page not in REALDATA_PAGES]
# The administration and infrastructure pages of a public install for a
# logged-out visitor (`wip/system-tail`): robots.txt and the favicon
# (every crawler asks them), the read-only explanations, object names, the
# application, Conduit method, help and typeahead help pages, spaces, the
# search box's jumps and the builtin fulltext queries, and the login page of
# the pages PHP shows only to users (daemons, the call log, mail,
# application policies, space forms).
SYSTEM_TAIL_VISITOR_PAGES = [
    "/robots.txt", "/favicon.ico"] + [
    f"/readonly/{reason}/" for reason in ("config", "unreachable", "severed", "nonsense")] + [
    f"/object/{name}/" for name in ("D9113", "D1", "F1", "F5", "H3", "B1", "R2", "rVCT", "T1",
                                     "@alice", "%23secure-revision")] + [
    f"/applications/view/Phabricator{application}Application/" for application in (
        "Differential", "Herald", "Diffusion", "Conduit", "Calendar", "Files")] + [
    f"/conduit/method/{method}/" for method in (
        "conduit.ping", "differential.query", "user.whoami", "flag.edit",
        "differential.revision.search")] + HELP_PAGES[:2] + TYPEAHEAD_HELP_PAGES + [
    "/help/keyboardshortcut/?keys=%5B%5D", "/spaces/", "/spaces/query/all/",
    "/search/?query=D9113", "/search/?query=u%20alice", "/search/?query=F1",
    "/search/query/all/", "/search/query/open/",
    "/daemon/", "/daemon/log/", "/daemon/task/4631/", "/conduit/log/", "/mail/",
    "/applications/edit/PhabricatorDifferentialApplication/", "/spaces/create/"]
VISITOR_PAGES += [page for page in SYSTEM_TAIL_VISITOR_PAGES if page not in VISITOR_PAGES]

# `wip/system-tail-2`: the help of every typeahead datasource, the search
# page (the default query's results), the advanced search form (which
# saves the empty fulltext query, `QXE3J109LgkV` on every install) and that
# saved query's results and form, the keyboard shortcut help without keys
# (PHP's 400), the bulk job lists, as alice and admin.
SYSTEM_TAIL_2_PAGES = TYPEAHEAD_HELP_PAGES + TYPEAHEAD_CATALOG_HELP_PAGES + [
    "/search/", "/search/query/advanced/", "/search/query/QXE3J109LgkV/",
    "/search/query/advanced/?query=QXE3J109LgkV", "/search/query/advanced/?query=all",
    "/help/keyboardshortcut/", "/help/keyboardshortcut/?keys=",
    "/daemon/bulk/", "/daemon/bulk/query/all/", "/daemon/bulk/query/authored/",
    # The policy edits of Differential (its timeline) and Files' storage
    # engines panel.
    "/applications/view/PhabricatorDifferentialApplication/",
    "/applications/view/PhabricatorFilesApplication/",
    "/applications/view/PhabricatorSearchApplication/"]
# The same for a logged-out visitor of a public install, with the dialogs
# of the applications' policies as pages (the policy edits of Differential
# made its default view policy a user's).
SYSTEM_TAIL_2_VISITOR_PAGES = SYSTEM_TAIL_2_PAGES + [
    f"/policy/explain/PHID-APPS-{application}/{capability}/"
    for application, capability in [
        ("PhabricatorDifferentialApplication", "view"),
        ("PhabricatorDifferentialApplication", "differential.default.view"),
        ("PhabricatorFilesApplication", "view"),
        ("PhabricatorFilesApplication", "files.default.view"),
        ("PhabricatorHeraldApplication", "view"),
        ("PhabricatorHeraldApplication", "herald.webhooks"),
        ("PhabricatorProjectApplication", "view"),
        ("PhabricatorTypeaheadApplication", "view"),
        ("PhabricatorSearchApplication", "view"),
        ("PhabricatorDaemonsApplication", "view"),
    ]]
# `wip/system-tail-3`: the handles of files, diffs (of a revision, without
# one, in a repository) and Herald rules, the policy dialogs of diffs (a
# hidden one and one in a repository without a revision stay PHP's), the
# home menu's labels viewed alone, and the feeds naming the stories of
# `seed-projects-tail.py` (statuses, locks, hashtags, images), as alice and
# admin.
SYSTEM_TAIL_3_DIFFS = [
    "24l22bu33yx5lepjwaea", "2dcka5khimnpgrgovtjo", "34t3jhefouxl2tup4qnv",
    "3n47puuvhwazl5jztw3a", "4zrni7x2txdw4qts4ocn", "bmajaa62lq33gmfgup4y",
    "hiddenparity00", "5afxieajnnzhxfjb3pge"]
SYSTEM_TAIL_3_PAGES = [
    f"/search/handle/PHID-{phid}/" for phid in [
        "FILE-2fpqjkoio57siiclduze", "FILE-64npamwls6jm53cd4koc",
        "FILE-6bsskhij2q4jcxjmfhil", "FILE-at5ny77gwwv4xwxkwpwy",
        "HRUL-actblocking00012", "HRUL-actemail0000014", "HRUL-acttag0000000013"]
] + [f"/search/handle/PHID-DIFF-{diff}/" for diff in SYSTEM_TAIL_3_DIFFS] + [
    f"/policy/explain/PHID-DIFF-{diff}/view/" for diff in SYSTEM_TAIL_3_DIFFS] + [
    "/home/menu/view/2/", "/home/menu/view/18/", "/feed/", "/p/admin/"]
# The same for a logged-out visitor of a public install (the diffs whose
# view policy is "users" are hidden from them: PHP's), with the panel and
# portal lists, the dashboard console, the home menu's items and the
# forms PHP answers with its login page.
SYSTEM_TAIL_3_VISITOR_PAGES = SYSTEM_TAIL_3_PAGES + [
    "/dashboard/panel/", "/dashboard/panel/query/all/", "/dashboard/panel/query/active/",
    "/dashboard/panel/query/authored/", "/portal/", "/portal/query/all/",
    "/dashboard/console/", "/dashboard/edit/", "/dashboard/panel/edit/",
    "/dashboard/panel/edit/?panelType=text", "/dashboard/edit/1/",
    "/dashboard/panel/edit/1/", "/portal/edit/1/", "/dashboard/archive/1/",
    "/dashboard/panel/archive/1/"] + [
    # Every menu item, but those `SYSTEM_TAIL_3_PAGES` already holds.
    f"/home/menu/view/{item}/" for item in range(1, 21)
    if f"/home/menu/view/{item}/" not in SYSTEM_TAIL_3_PAGES]
# `wip/system-tail-4`: the Search application's page (its search services
# panel), the daemon list, mail Harbormaster sends (on the dump, from
# `PHID-APPS-PhabricatorHarbormasterApplication`), fulltext searches whose
# query PHP's compiler rejects (the "Query Errors" box, at `/search/` and
# at the saved query's page) and searches for PHIDs no object has (no jump,
# a fulltext search), as alice and admin. The `/search/?query=` pages save
# their query: PHP's page is fetched first, so Rust finds the row.
SYSTEM_TAIL_4_PAGES = [
    "/applications/view/PhabricatorSearchApplication/", "/daemon/log/",
    "/mail/detail/79/", "/mail/detail/81/", "/search/?query=core%3A",
    "/search/query/qmHahWLrdc0_/", "/search/?query=%22tab", "/search/?query=title%3A",
    "/search/?query=PHID-USER-none", "/search/?query=PHID-DREV-nothing",
    "/search/?query=PHID-PROJ-x&jump=yes"]
# The same for a logged-out visitor of a public install (the daemon list
# and mail are PHP's login page or 404), with the documentation pages of
# edit methods, a space's page and a builtin query only users have (PHP's
# 404s).
SYSTEM_TAIL_4_VISITOR_PAGES = [
    page for page in SYSTEM_TAIL_4_PAGES
    if not page.startswith(("/daemon/", "/mail/"))] + [
    f"/conduit/method/{method}.edit/" for method in [
        "almanac.binding", "almanac.device", "almanac.interface", "almanac.namespace",
        "almanac.network", "almanac.service", "calendar.event", "dashboard.panel",
        "differential.revision", "diffusion.commit", "diffusion.repository", "diffusion.uri",
        "harbormaster.build", "harbormaster.buildable", "harbormaster.buildplan",
        "harbormaster.step", "portal", "project", "user"]] + [
    "/S1", "/S2", "/S999", "/daemon/bulk/query/authored/"]
# `wip/system-tail-5`: the help of classes PHP doesn't know and of the
# custom field proxy (PHP's 404s) and of the test datasource (PHP's
# unhandled warning), the advanced search of the builtin fulltext queries,
# a saved query no one has (a 404, whether or not a search box post saved
# another key before), the handles and policy dialogs of diffs without a
# revision the viewer can't see ("Restricted Differential Diff", the
# policy exception) and of a diff in a repository (the repository as the
# extended policy), searches with uppercase Latin letters, and the
# redirects and robots.txt Rust answers (now marked as its pages are:
# object names, search box jumps, a menu's configuration, the favicon),
# the "Unknown Object" handles of revisions, diffs and projects which don't
# exist, and the invites' list and its "Saved Queries" (administrators';
# PHP's 403 for alice), as alice and admin, after `seed-system-tail-5.py`
# (invites, for admin's list; the list is the same without it, empty).
# Nothing here writes but the searches' saved queries (PHP's page first:
# both sides find the row).
SYSTEM_TAIL_5_PAGES = [
    f"/typeahead/help/{source}/" for source in (
        "NoSuchDatasource", "ManiphestTaskPriorityDatasource",
        "PhabricatorCustomFieldApplicationSearchDatasource",
        "PhabricatorTypeaheadTestNumbersDatasource")] + [
    "/search/query/advanced/?query=all", "/search/query/advanced/?query=open",
    "/search/query/zzzzzzzzzzzz/", "/search/query/advanced/?query=zzzzzzzzzzzz"] + [
    f"/search/handle/PHID-DIFF-{diff}/" for diff in SYSTEM_TAIL_3_DIFFS[4:]] + [
    f"/policy/explain/PHID-DIFF-{diff}/view/" for diff in SYSTEM_TAIL_3_DIFFS[4:]] + [
    "/search/?query=%C3%96lm%C3%BChle", "/search/?query=%C3%89T%C3%89%20%C5%81%C3%B3d%C5%BA",
    "/object/F1/", "/object/@alice/", "/object/D1/", "/object/R2/", "/search/?query=F1",
    "/search/?query=u%20alice", "/project/3/item/configure/",
    "/home/menu/builtin/home.dashboard/", "/favicon.ico", "/robots.txt"] + [
    f"/search/handle/PHID-{kind}-nothing00000000000000/" for kind in ("DREV", "DIFF", "PROJ")] + [
    "/people/invite/", "/people/invite/query/all/", "/people/invite/query/edit/"]
# The same for a logged-out visitor of a public install (the diffs are
# hidden from them: the login page of their policy dialogs), with the
# policy dialogs of applications whose policy is a custom one (its rules,
# as users see them).
SYSTEM_TAIL_5_VISITOR_PAGES = [
    page for page in SYSTEM_TAIL_5_PAGES
    if page not in ("/project/3/item/configure/", "/home/menu/builtin/home.dashboard/")] + [
    "/policy/explain/PHID-APPS-PhabricatorDifferentialApplication/differential.default.view/",
    "/policy/explain/PHID-APPS-PhabricatorDifferentialApplication/view/"]

# `wip/logged-out-6`: what logged-out visitors of a public install load
# besides the pages of the earlier lists, after `seed-public-install.sh`:
# Diffusion's pages at a commit (their login link's `next` with an escaped
# semicolon), the changeset lists of diffs, file pages with an engine
# selected, Harbormaster's builds, logs, lint and unit results (404s on the
# dump: their revisions are hidden from visitors), plans and steps. Their
# Ajax (changesets, hovercards, typeaheads, documents) is
# `parity/ajax/logged-out-6-anonymous.json`'s.
LOGGED_OUT_6_VISITOR_PAGES = ['/diffusion/2/branches/feature/;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/branches/feature/;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/branches/feature/;d61f24fe3e14bb3307532a9bc02968d7462cb336', '/diffusion/2/branches/master/;20fb56cd8ff000f2f791dc647906b4c5a9bef267', '/diffusion/2/branches/master/;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/branches/master/;81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4', '/diffusion/2/branches/master/;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/branches/master/;d61f24fe3e14bb3307532a9bc02968d7462cb336', '/diffusion/2/branches/master/dir;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/branches/master/dir/;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/branches/master/dir;81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4', '/diffusion/2/branches/master/dir;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/branches/master/dir/;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/branches/master/dir/a.txt;20fb56cd8ff000f2f791dc647906b4c5a9bef267', '/diffusion/2/branches/master/dir/a.txt;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/branches/master/dir/b.txt;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/branches/master/link;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/branches/master/README;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/branches/master/README;d61f24fe3e14bb3307532a9bc02968d7462cb336', '/diffusion/2/branches/master/;v1', '/diffusion/2/branches/master/;v2', '/diffusion/2/browse/feature/;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/browse/feature/;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/browse/feature/;d61f24fe3e14bb3307532a9bc02968d7462cb336', '/diffusion/2/browse/feature/dir/;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/browse/feature/dir/;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/browse/feature/dir/a.txt;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/browse/feature/dir/b.txt;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/browse/feature/link;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/browse/feature/link;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/browse/feature/README;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/browse/feature/README;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/browse/feature/README;d61f24fe3e14bb3307532a9bc02968d7462cb336', '/diffusion/2/browse/feature/;v1', '/diffusion/2/browse/feature/;v2', '/diffusion/2/browse/master/;20fb56cd8ff000f2f791dc647906b4c5a9bef267', '/diffusion/2/browse/master/;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/browse/master/;81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4', '/diffusion/2/browse/master/;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/browse/master/;d61f24fe3e14bb3307532a9bc02968d7462cb336', '/diffusion/2/browse/master/dir;20fb56cd8ff000f2f791dc647906b4c5a9bef267', '/diffusion/2/browse/master/dir/;20fb56cd8ff000f2f791dc647906b4c5a9bef267', '/diffusion/2/browse/master/dir;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/browse/master/dir/;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/browse/master/dir;81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4', '/diffusion/2/browse/master/dir/;81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4', '/diffusion/2/browse/master/dir;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/browse/master/dir/;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/browse/master/dir/a.txt;20fb56cd8ff000f2f791dc647906b4c5a9bef267', '/diffusion/2/browse/master/dir/a.txt;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/browse/master/dir/a.txt;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/browse/master/dir/a.txt;v2', '/diffusion/2/browse/master/dir/b.txt;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/browse/master/dir/b.txt;59965686ade70d003a571d2352862b01b4c3c3b8?before=59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/browse/master/dir/b.txt;81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4', '/diffusion/2/browse/master/dir/b.txt;81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4?before=59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/browse/master/dir/b.txt;v1', '/diffusion/2/browse/master/dir/b.txt;v2', '/diffusion/2/browse/master/dir;v1', '/diffusion/2/browse/master/dir;v2', '/diffusion/2/browse/master/dir/;v2', '/diffusion/2/browse/master/link;20fb56cd8ff000f2f791dc647906b4c5a9bef267', '/diffusion/2/browse/master/link;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/browse/master/link;81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4', '/diffusion/2/browse/master/link;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/browse/master/link;v1', '/diffusion/2/browse/master/link;v2', '/diffusion/2/browse/master/README;20fb56cd8ff000f2f791dc647906b4c5a9bef267', '/diffusion/2/browse/master/README;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/browse/master/README;81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4', '/diffusion/2/browse/master/README;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/browse/master/README;d61f24fe3e14bb3307532a9bc02968d7462cb336', '/diffusion/2/browse/master/README;v1', '/diffusion/2/browse/master/README;v2', '/diffusion/2/browse/master/;v1', '/diffusion/2/browse/master/;v2', '/diffusion/2/history/feature/;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/history/feature/;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/history/feature/;d61f24fe3e14bb3307532a9bc02968d7462cb336', '/diffusion/2/history/feature/dir/;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/history/feature/dir/;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/history/feature/dir/a.txt;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/history/feature/dir/b.txt;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/history/feature/link;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/history/feature/link;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/history/feature/README;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/history/feature/README;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/history/feature/README;d61f24fe3e14bb3307532a9bc02968d7462cb336', '/diffusion/2/history/feature/;v1', '/diffusion/2/history/feature/;v2', '/diffusion/2/history/master/;20fb56cd8ff000f2f791dc647906b4c5a9bef267', '/diffusion/2/history/master/;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/history/master/;81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4', '/diffusion/2/history/master/;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/history/master/;d61f24fe3e14bb3307532a9bc02968d7462cb336', '/diffusion/2/history/master/dir/;20fb56cd8ff000f2f791dc647906b4c5a9bef267', '/diffusion/2/history/master/dir;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/history/master/dir/;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/history/master/dir;81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4', '/diffusion/2/history/master/dir/;81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4', '/diffusion/2/history/master/dir;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/history/master/dir/;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/history/master/dir/a.txt;20fb56cd8ff000f2f791dc647906b4c5a9bef267', '/diffusion/2/history/master/dir/a.txt;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/history/master/dir/a.txt;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/history/master/dir/a.txt;v2', '/diffusion/2/history/master/dir/b.txt;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/history/master/dir/b.txt;81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4', '/diffusion/2/history/master/dir/b.txt;v1', '/diffusion/2/history/master/dir/b.txt;v2', '/diffusion/2/history/master/dir;v1', '/diffusion/2/history/master/dir;v2', '/diffusion/2/history/master/dir/;v2', '/diffusion/2/history/master/link;20fb56cd8ff000f2f791dc647906b4c5a9bef267', '/diffusion/2/history/master/link;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/history/master/link;81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4', '/diffusion/2/history/master/link;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/history/master/link;v1', '/diffusion/2/history/master/link;v2', '/diffusion/2/history/master/README;20fb56cd8ff000f2f791dc647906b4c5a9bef267', '/diffusion/2/history/master/README;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/history/master/README;81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4', '/diffusion/2/history/master/README;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/history/master/README;d61f24fe3e14bb3307532a9bc02968d7462cb336', '/diffusion/2/history/master/README;v1', '/diffusion/2/history/master/README;v2', '/diffusion/2/history/master/;v1', '/diffusion/2/history/master/;v2', '/diffusion/2/tags/feature/;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/tags/feature/;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/tags/feature/;d61f24fe3e14bb3307532a9bc02968d7462cb336', '/diffusion/2/tags/master/;20fb56cd8ff000f2f791dc647906b4c5a9bef267', '/diffusion/2/tags/master/;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/tags/master/;81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4', '/diffusion/2/tags/master/;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/tags/master/;d61f24fe3e14bb3307532a9bc02968d7462cb336', '/diffusion/2/tags/master/dir;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/tags/master/dir/;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/tags/master/dir;81bcc2f65c2b5d5a68333fc3df1f7dfe77482aa4', '/diffusion/2/tags/master/dir;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/tags/master/dir/;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/tags/master/dir/a.txt;20fb56cd8ff000f2f791dc647906b4c5a9bef267', '/diffusion/2/tags/master/dir/a.txt;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/tags/master/dir/b.txt;59965686ade70d003a571d2352862b01b4c3c3b8', '/diffusion/2/tags/master/link;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/tags/master/README;85948bd7ad4beca2df6fabad0d7f08b90365eff5', '/diffusion/2/tags/master/README;d61f24fe3e14bb3307532a9bc02968d7462cb336', '/diffusion/2/tags/master/;v1', '/diffusion/2/tags/master/;v2', '/harbormaster/build/1/', '/harbormaster/build/1/0/', '/harbormaster/build/2/', '/harbormaster/build/2/0/', '/harbormaster/lint/1/', '/harbormaster/lint/2/', '/harbormaster/log/view/1/', '/harbormaster/log/view/1/$2-4', '/harbormaster/log/view/1/$3', '/harbormaster/log/view/2/', '/harbormaster/log/view/2/$2-4', '/harbormaster/log/view/2/$3', '/harbormaster/plan/1/', '/harbormaster/step/view/1/', '/harbormaster/step/view/2/', '/harbormaster/unit/1/', '/harbormaster/unit/2/', '/harbormaster/unit/view/1/', '/harbormaster/unit/view/10/', '/harbormaster/unit/view/11/', '/harbormaster/unit/view/12/', '/harbormaster/unit/view/2/', '/harbormaster/unit/view/3/', '/harbormaster/unit/view/4/', '/harbormaster/unit/view/5/', '/harbormaster/unit/view/6/', '/harbormaster/unit/view/7/', '/harbormaster/unit/view/8/', '/harbormaster/unit/view/9/'] + [
    f"/differential/diff/{diff}/changesets/" for diff in [1, 6, 940, 954, 9101, 9106, 9115, 9120, 9125, 9130, 9135, 9140, 9145, 9150, 9155, 9160, 9165, 9170, 9175, 9180, 9185, 9190, 9195, 9200, 9205, 9210, 9215, 9220, 9225, 9230, 9235, 9240, 9245]] + [
    f"/file/view/{file}/{engine}/" for file in [1, 5, 6, 28, 29, 161, 284, 407, 530, 653, 776, 899, 1022, 1145, 1268, 1391, 1514, 1637, 1760, 1883, 2006, 2129, 2252, 2375]
    for engine in ("hexdump", "image", "json", "pdf", "remarkup", "source")]
# `wip/search-tail-3`: fulltext searches from the URI (`GET /search/?query=`,
# which PHP saves before showing the results: PHP's page is fetched first,
# so Rust finds the row), with the pager and its parameters, as alice and
# admin.
SEARCH_TAIL_3_PAGES = [
    "/search/?query=tab", "/search/?query=crash", "/search/?query=%22reviewers%20tests%22",
    "/search/?query=-test", "/search/?query=title%3Atest", "/search/?query=tes*",
    "/search/?query=bug%201234567", "/search/?query=alice", "/search/?query=",
    "/search/?query=D999999", "/search/?query=test&jump=no", "/search/?query=a+b",
    "/search/?query=%7Ee", "/search/?query=%7Ee&offset=100", "/search/?offset=100&query=%7Es",
    "/search/?jump=no&query=%7Ea&offset=100"]
# The same for a logged-out visitor of a public install, with the pages of
# the policy dialogs and subscriber lists of objects visitors see and the
# handle pages (the workflow requests are `web-writes-public/search-tail-3-anonymous.json`'s).
SEARCH_TAIL_3_VISITOR_PAGES = SEARCH_TAIL_3_PAGES + [
    "/policy/explain/PHID-DREV-hscfqol4k5fdjgiy6sel/view/",
    "/policy/explain/PHID-DREV-hscfqol4k5fdjgiy6sel/edit/",
    "/policy/explain/PHID-PROJ-ny4vv46ou3q6czrebiig/view/",
    "/policy/explain/PHID-PROJ-ny4vv46ou3q6czrebiig/edit/",
    "/policy/explain/PHID-REPO-paritygit000000/view/",
    "/policy/explain/PHID-FILE-wfc432ssxavtfxf3agq4/view/",
    "/policy/explain/PHID-HRUL-qfiuh4wcceqot7c3zeoq/edit/",
    "/subscriptions/list/PHID-DREV-47vmqwaqznndbhoczzhu/",
    "/subscriptions/list/PHID-DREV-5fgap3ce554j55iyper7/",
    "/search/handle/PHID-USER-p2ejxxxls4jnndhjs4qb/",
    "/search/handle/PHID-DREV-hscfqol4k5fdjgiy6sel/",
    "/search/handle/PHID-PROJ-ny4vv46ou3q6czrebiig/"]
# The pages of `wip/search-tail-4`, as alice and admin: the policy dialogs
# of users, build plans and buildables, the custom policy dialog of a
# user, the order page of an engine loaded (PHP's CSRF exception) and the
# "Saved Queries" pages of the list pages' engines.
SEARCH_TAIL_4_POLICY_PAGES = [
    "/policy/explain/PHID-USER-gjsswwcaxvzc2p3qhkkk/view/",
    "/policy/explain/PHID-USER-gjsswwcaxvzc2p3qhkkk/edit/",
    "/policy/explain/PHID-USER-h4aqihzqsnytz7nsegsr/edit/",
    "/policy/explain/PHID-USER-nonexistent00000/view/",
    "/policy/explain/PHID-USER-gjsswwcaxvzc2p3qhkkk/join/",
    "/policy/explain/PHID-HMCP-o4d7wsnufwwlxwvd7zjk/view/",
    "/policy/explain/PHID-HMCP-o4d7wsnufwwlxwvd7zjk/edit/",
    "/policy/explain/PHID-HMBB-etnpebvqiiydwo6iyz7r/view/",
    "/policy/explain/PHID-HMBB-etnpebvqiiydwo6iyz7r/edit/",
    "/policy/explain/PHID-HMBB-gb3hmgwxms3gclfmnwml/view/",
    "/policy/explain/PHID-HMBB-nonexistent00000/view/"]
SEARCH_TAIL_4_PAGES = SEARCH_TAIL_4_POLICY_PAGES + [
    "/policy/edit/object/PHID-USER-gjsswwcaxvzc2p3qhkkk/",
    "/policy/edit/object/PHID-USER-nonexistent00000/",
    "/search/order/DifferentialRevisionSearchEngine/",
    "/search/order/PhabricatorNoSuchSearchEngine/",
    "/applications/query/edit/", "/conduit/log/query/edit/", "/conduit/query/edit/",
    "/daemon/bulk/query/edit/", "/dashboard/panel/query/edit/", "/dashboard/query/edit/",
    "/feed/query/edit/", "/file/query/edit/", "/flag/query/edit/", "/herald/query/edit/",
    "/herald/webhook/query/edit/", "/mail/query/edit/", "/notification/query/edit/",
    "/people/query/edit/", "/portal/query/edit/", "/project/query/edit/",
    "/spaces/query/edit/"]
# The same policy dialogs for a logged-out visitor of a public install
# (the build plan's: the login page).
SEARCH_TAIL_4_VISITOR_PAGES = SEARCH_TAIL_4_POLICY_PAGES
# The pages of `wip/search-tail-6`, as alice and admin: the query pages
# of Harbormaster's engines without pages (PHP's 404s), the Conduit call
# log's advanced search and "Saved Queries" page, the global search's,
# and the administrators' (alice's are PHP's 403 and redirect). The mute
# and policy dialogs are `parity/ajax/search-tail-6-dialogs.json`.
SEARCH_TAIL_6_HARBORMASTER_PAGES = [
    f"/harbormaster/{engine}/query/{page}/"
    for engine in ("artifact", "log", "step", "target")
    for page in ("advanced", "all", "edit")]
SEARCH_TAIL_6_PAGES = [
    # The Conduit call log's advanced search and "Saved Queries" page,
    # the global search's, and the administrators' (alice's are PHP's
    # 403 and redirect).
    "/conduit/log/query/advanced/",
    "/conduit/log/query/advanced/?query=viewer",
    "/conduit/log/query/advanced/?query=deprecated",
    "/conduit/log/query/edit/",
    "/search/query/edit/",
    "/people/logs/query/edit/",
    "/settings/query/edit/",
] + SEARCH_TAIL_6_HARBORMASTER_PAGES
# For a logged-out visitor of a public install: the saved queries'
# controllers (the login page), and the same 404s.
SEARCH_TAIL_6_VISITOR_PAGES = [
    "/search/default/all/PhabricatorFileSearchEngine/",
    "/search/default/active/PhabricatorProjectSearchEngine/",
    "/search/order/DifferentialRevisionSearchEngine/",
    "/search/edit/key/all/",
    "/search/edit/id/1/",
    "/search/delete/id/1/",
    "/search/delete/key/all/PhabricatorFileSearchEngine/",
    "/search/query/edit/",
    "/diffusion/synclog/query/all/",
    "/diffusion/synclog/query/advanced/",
    "/diffusion/synclog/query/edit/",
] + SEARCH_TAIL_6_HARBORMASTER_PAGES
# The pages of `wip/search-tail-7`, as alice and admin: the query pages of
# diffs (PHP's 404: the engine has no pages), the transaction logs'
# advanced search and "Saved Queries" page, and the policy explanation of
# a revision whose custom policy names a project which doesn't exist
# (alice's: the rules, "Unknown Object (Project)"; admin's: PHP's
# refusal). The identity hovercards are
# `parity/ajax/search-tail-7-ajax.json`.
SEARCH_TAIL_7_DIFF_QUERY_PAGES = [
    "/differential/diff/query/all/",
    "/differential/diff/query/advanced/",
    "/differential/diff/query/edit/",
]
SEARCH_TAIL_7_TRANSACTION_PAGES = [
    "/feed/transactions/query/advanced/",
    "/feed/transactions/query/edit/",
]
SEARCH_TAIL_7_PAGES = SEARCH_TAIL_7_DIFF_QUERY_PAGES + SEARCH_TAIL_7_TRANSACTION_PAGES + [
    "/policy/explain/PHID-DREV-paritysecure00/view/",
]
# For a logged-out visitor of a public install: the login page for the
# diffs' query pages, the transaction logs' pages.
SEARCH_TAIL_7_VISITOR_PAGES = SEARCH_TAIL_7_DIFF_QUERY_PAGES + SEARCH_TAIL_7_TRANSACTION_PAGES
# The pages of `wip/search-tail-5`, as alice and admin: the advanced
# searches of twelve engines (the empty query PHP saves, and the builtin
# queries' forms), the "Saved Queries" pages and advanced searches Rust
# draws for logged-out visitors, and the webhook lists.
SEARCH_TAIL_5_PAGES = [
    "/applications/query/advanced/",
    "/conduit/query/advanced/",
    "/daemon/bulk/query/advanced/",
    "/harbormaster/build/query/advanced/",
    "/harbormaster/plan/query/advanced/",
    "/harbormaster/query/advanced/",
    "/herald/query/advanced/",
    "/mail/query/advanced/",
    "/feed/query/advanced/",
    "/flag/query/advanced/",
    "/notification/query/advanced/",
    "/spaces/query/advanced/",
    "/applications/query/advanced/?query=launcher",
    "/conduit/query/advanced/?query=modern",
    "/conduit/query/advanced/?query=all",
    "/daemon/bulk/query/advanced/?query=authored",
    "/harbormaster/build/query/advanced/?query=initiated",
    "/harbormaster/build/query/advanced/?query=waiting",
    "/harbormaster/plan/query/advanced/?query=active",
    "/harbormaster/query/advanced/?query=all",
    "/herald/query/advanced/?query=authored",
    "/herald/query/advanced/?query=active",
    "/mail/query/advanced/?query=inbox",
    "/mail/query/advanced/?query=outbox",
    "/feed/query/advanced/?query=projects",
    "/flag/query/advanced/?query=all",
    "/notification/query/advanced/?query=unread",
    "/spaces/query/advanced/?query=active",
    "/applications/query/edit/",
    "/conduit/query/edit/",
    "/daemon/bulk/query/edit/",
    "/dashboard/panel/query/advanced/",
    "/dashboard/panel/query/edit/",
    "/dashboard/query/advanced/",
    "/dashboard/query/edit/",
    "/differential/query/edit/",
    "/diffusion/commit/query/edit/",
    "/diffusion/query/edit/",
    "/feed/query/edit/",
    "/file/query/edit/",
    "/flag/query/edit/",
    "/herald/query/edit/",
    "/herald/webhook/",
    "/herald/webhook/query/active/",
    "/herald/webhook/query/all/",
    "/portal/query/advanced/",
    "/portal/query/edit/",
    "/project/query/advanced/",
    "/project/query/edit/",
    "/spaces/query/edit/"]
# The same pages for a logged-out visitor of a public install (the
# builtin queries of users are PHP's 404s, left to PHP).
SEARCH_TAIL_5_VISITOR_PAGES = [
    "/applications/query/advanced/",
    "/conduit/query/advanced/",
    "/daemon/bulk/query/advanced/",
    "/harbormaster/build/query/advanced/",
    "/harbormaster/plan/query/advanced/",
    "/harbormaster/query/advanced/",
    "/herald/query/advanced/",
    "/feed/query/advanced/",
    "/spaces/query/advanced/",
    "/applications/query/advanced/?query=launcher",
    "/conduit/query/advanced/?query=modern",
    "/conduit/query/advanced/?query=all",
    "/harbormaster/build/query/advanced/?query=waiting",
    "/harbormaster/plan/query/advanced/?query=active",
    "/harbormaster/query/advanced/?query=all",
    "/herald/query/advanced/?query=active",
    "/spaces/query/advanced/?query=active",
    "/applications/query/edit/",
    "/conduit/query/edit/",
    "/daemon/bulk/query/edit/",
    "/dashboard/panel/query/advanced/",
    "/dashboard/panel/query/edit/",
    "/dashboard/query/advanced/",
    "/dashboard/query/edit/",
    "/differential/query/edit/",
    "/diffusion/commit/query/edit/",
    "/diffusion/query/edit/",
    "/feed/query/edit/",
    "/file/query/edit/",
    "/flag/query/edit/",
    "/herald/query/edit/",
    "/herald/webhook/",
    "/herald/webhook/query/active/",
    "/herald/webhook/query/all/",
    "/portal/query/advanced/",
    "/portal/query/edit/",
    "/project/query/advanced/",
    "/project/query/edit/",
    "/spaces/query/edit/"]
# The lists whose pages are compared with and without their markup cache
# rows (`compare_cold_and_warm()`).
COLD_MARKUP_LISTS = {"cold-markup-1", "cold-markup-1-anonymous"}

VIEWER_PAGES = {
    "alice": PHABRICATOR_PAGES,
    "emilio": REVISION_PAGES + OTHER_REVISION_PAGES + settings_pages("emilio") + LIST_PAGES
    + HERALD_RULE_PAGES + DIFFUSION_PAGES + FILE_PAGES + REVISION_EDIT_PAGES + CHANGESET_PAGES
    + TRANSCRIPT_LIST_PAGES + PROJECT_EDIT_PAGES + PROJECT_MANAGE_PAGES + SUBSCRIBER_LIST_PAGES
    + NEW_CHANGES_PAGES + HARBORMASTER_PAGES + CHANGE_DETAIL_PAGES
    + FLAG_EDIT_PAGES + SUBSCRIBER_TRANSACTION_PAGES + HANDLE_PAGES + COMPARISON_PAGES
    + STACK_DIALOG_PAGES + HARBORMASTER_LIST_PAGES + FEED_STORY_PAGES + USER_REVISION_PAGES
    + COMMENT_DIALOG_PAGES
    + AUTHOR_PAGES
    + POLICY_EXPLAIN_PAGES
    + NOTIFICATION_CLEAR_PAGES
    + HELP_PAGES
    + READ_ONLY_PAGES
    + EDITED_COMMENT_PAGES
    + NOTEBOOK_PAGES
    + SURVEY_PAGES
    + LATER_SURVEY_PAGES,
    "valentin": REVISION_PAGES + OTHER_REVISION_PAGES + settings_pages("valentin") + LIST_PAGES
    + HERALD_RULE_PAGES + DIFFUSION_PAGES + FILE_PAGES + REVISION_EDIT_PAGES + CHANGESET_PAGES
    + TRANSCRIPT_LIST_PAGES + PROJECT_EDIT_PAGES + PROJECT_MANAGE_PAGES + SUBSCRIBER_LIST_PAGES
    + NEW_CHANGES_PAGES + HARBORMASTER_PAGES + CHANGE_DETAIL_PAGES
    + FLAG_EDIT_PAGES + SUBSCRIBER_TRANSACTION_PAGES + HANDLE_PAGES + COMPARISON_PAGES
    + STACK_DIALOG_PAGES + HARBORMASTER_LIST_PAGES + FEED_STORY_PAGES + USER_REVISION_PAGES
    + COMMENT_DIALOG_PAGES
    + AUTHOR_PAGES
    + POLICY_EXPLAIN_PAGES
    + NOTIFICATION_CLEAR_PAGES
    + HELP_PAGES
    + READ_ONLY_PAGES
    + EDITED_COMMENT_PAGES
    + NOTEBOOK_PAGES
    + SURVEY_PAGES
    + LATER_SURVEY_PAGES,
    # Bob's notifications hold Harbormaster's failed builds; diff 9003 is
    # his.
    "bob": LIST_PAGES + STORY_PAGES + ["/", "/feed/", "/differential/diff/9003/"]
    + REVISION_EDIT_PAGES + CHANGESET_PAGES + TRANSCRIPT_LIST_PAGES + PROJECT_EDIT_PAGES
    + PROJECT_MANAGE_PAGES + SUBSCRIBER_LIST_PAGES + NEW_CHANGES_PAGES + HARBORMASTER_PAGES
    + CHANGE_DETAIL_PAGES + FLAG_EDIT_PAGES + SUBSCRIBER_TRANSACTION_PAGES + HANDLE_PAGES
    + COMPARISON_PAGES + STACK_DIALOG_PAGES + HARBORMASTER_LIST_PAGES + FEED_STORY_PAGES
    + USER_REVISION_PAGES
    + COMMENT_DIALOG_PAGES
    + AUTHOR_PAGES
    + POLICY_EXPLAIN_PAGES
    + NOTIFICATION_CLEAR_PAGES
    + HELP_PAGES
    + READ_ONLY_PAGES
    + EDITED_COMMENT_PAGES
    + NOTEBOOK_PAGES
    + SURVEY_PAGES
    + LATER_SURVEY_PAGES,
    # An administrator: the menu counts the open setup issues, and pages
    # check the protocol.
    # The rule editors alice's list already holds (policy exceptions for
    # her) are compared once.
    "admin": PHABRICATOR_PAGES + settings_pages("admin")
    + [page for page in ADMIN_PAGES if page not in PHABRICATOR_PAGES],
    "mayankleoboy1": REVISION_PAGES + OTHER_REVISION_PAGES,
    "gsvelto": REVISION_PAGES + OTHER_REVISION_PAGES,
    "florian": REVISION_PAGES + OTHER_REVISION_PAGES,
    # Not a viewer: the common GET variants, as alice.
    "common": COMMON_PAGES,
    # Not a viewer: the seeded long timelines, as alice or admin.
    "timelines": TIMELINE_PAGES,
    # Not a viewer: the pages of `wip/fallback-tail`, as alice.
    "tail": TAIL_PAGES,
    # A logged-out visitor of a public install, after
    # `seed-public-install.sh`: `--viewer-pages anonymous [<A/token>]`.
    "anonymous": ANONYMOUS_PAGES,
    # Not a viewer: the pages of `wip/ranking-leftovers`, as alice or admin.
    "leftovers": LEFTOVER_PAGES,
    # Not a viewer: Diffusion's long lists, after `seed-wide-refs.sh`.
    "refs": REF_PAGES,
    # Not a viewer: Diffusion's files and changes, after
    # `seed-diffusion-files.sh`, as alice.
    "diffusion-files": DIFFUSION_FILE_PAGES,
    # Not a viewer: the pages of `wip/real-data`, as admin, alice or emilio.
    "realdata": REALDATA_PAGES,
    # Not a viewer: the pages of `wip/dashboards-tail`, after
    # `seed-wide-dashboards.php`, as admin, alice or emilio.
    "dashboards": DASHBOARD_PAGES,
    # The pages of `wip/real-data` for a logged-out visitor.
    "realdata-anonymous": REALDATA_ANONYMOUS_PAGES + VISITOR_PAGES,
    # Not a viewer: Harbormaster's histories, after
    # `seed-harbormaster-tail.py`, as admin and alice.
    "harbormaster-tail": HARBORMASTER_TAIL_PAGES,
    # Not a viewer: the CI results of `seed-harbormaster-tail-2.py`, as
    # admin and alice.
    "harbormaster-tail-2": HARBORMASTER_TAIL_2_PAGES,
    # Not a viewer: build logs with a line range and logs with "Show More"
    # and "Follow Log" rows, after `seed-harbormaster-tail-3.py`, as alice
    # and admin.
    "harbormaster-tail-3": HARBORMASTER_TAIL_3_PAGES,
    # Not a viewer: builds of public revisions, after
    # `seed-harbormaster-tail-4.py`, as alice and admin.
    "harbormaster-tail-4": HARBORMASTER_TAIL_4_PAGES,
    # The same pages for a logged-out visitor of a public install.
    "harbormaster-tail-4-anonymous": HARBORMASTER_TAIL_4_PAGES,
    # Not a viewer: standalone log fragments, steps without an ID and the
    # creation form of plans, after `seed-harbormaster-tail-4.py` and
    # `seed-harbormaster-tail-5.py`, as alice and admin (read from the
    # copy when asked).
    "harbormaster-tail-5": harbormaster_tail_5_pages,
    # Not a viewer: the rules of every adapter and their transcripts of
    # `wip/herald-tail-4`, after `seed-herald-tail-4.py`, as alice and
    # admin.
    "herald-tail-4": herald_tail_4_pages,
    # The same pages for a logged-out visitor of a public install, after
    # `seed-public-install.sh` and `seed-herald-tail-4.py`: PHP's login page.
    "herald-tail-4-anonymous": herald_tail_4_pages,
    # Not a viewer: the object rule, webhook dialogs and creation form, and
    # rule transcripts of `wip/herald-tail-5`, after `seed-herald-tail-4.py`,
    # as alice and admin.
    "herald-tail-5": herald_tail_5_pages,
    # The same pages for a logged-out visitor of a public install, after
    # `seed-public-install.sh` and `seed-herald-tail-4.py`.
    "herald-tail-5-anonymous": herald_tail_5_pages,
    # The same pages for a logged-out visitor of a public install.
    "harbormaster-tail-5-anonymous": harbormaster_tail_5_pages,
    # Not a viewer: the step settings, workflow dialogs and download dialog
    # of `wip/harbormaster-tail-6`, after `seed-harbormaster-tail-6.py`, as
    # alice and admin (read from the copy when asked).
    "harbormaster-tail-6": harbormaster_tail_6_pages,
    # The same pages for a logged-out visitor of a public install.
    "harbormaster-tail-6-anonymous": harbormaster_tail_6_pages,
    # Not a viewer: project histories and policy exceptions, after
    # `seed-projects-tail.py`, as admin and alice.
    "projects-tail": PROJECTS_TAIL_PAGES,
    # Not a viewer: policy explanations of hidden projects, as alice and
    # admin.
    "projects-tail-2": PROJECTS_TAIL_2_PAGES,
    "projects-tail-4": PROJECTS_TAIL_4_PAGES,
    # Not a viewer: the creation forms of `wip/projects-tail-5`, as alice
    # and admin.
    "projects-tail-5": PROJECTS_TAIL_5_PAGES,
    # `wip/projects-tail-6`, after `seed-projects-tail-6.py`, as alice and admin.
    "projects-tail-6": projects_tail_6_pages,
    # Not a viewer: moved and copied files, after
    # `seed-differential-tail-3.py`, as alice and admin.
    "differential-tail-3": DIFFERENTIAL_TAIL_3_PAGES,
    # Not a viewer: merge conflict statuses, after
    # `seed-differential-tail-4.py`, as alice and admin.
    "differential-tail-4": DIFFERENTIAL_TAIL_4_PAGES,
    # Not a viewer: standalone changesets with view state changes and
    # revision lists by order, as alice and admin, last.
    "differential-tail-6": DIFFERENTIAL_TAIL_6_PAGES,
    # The pages of `wip/differential-tail-6` for a logged-out visitor.
    "differential-tail-6-anonymous": DIFFERENTIAL_TAIL_6_VISITOR_PAGES,
    # Not a viewer: the pages of `wip/differential-tail-7`, as alice and
    # admin, last.
    "differential-tail-7": DIFFERENTIAL_TAIL_7_PAGES,
    # The pages of `wip/differential-tail-7` for a logged-out visitor.
    "differential-tail-7-anonymous": DIFFERENTIAL_TAIL_7_VISITOR_PAGES,
    # Not a viewer: the pages of `wip/differential-tail-8`, as alice and
    # admin.
    "differential-tail-8": DIFFERENTIAL_TAIL_8_PAGES,
    # The pages of `wip/differential-tail-8` for a logged-out visitor.
    "differential-tail-8-anonymous": DIFFERENTIAL_TAIL_8_VISITOR_PAGES,
    # Not a viewer: the pages of `wip/differential-tail-9`, as alice and
    # admin.
    "differential-tail-9": DIFFERENTIAL_TAIL_9_PAGES,
    # The pages of `wip/differential-tail-9` for a logged-out visitor.
    "differential-tail-9-anonymous": DIFFERENTIAL_TAIL_9_VISITOR_PAGES,
    # Not a viewer: the pages of `wip/cold-markup-1`, as alice and admin,
    # each with and without its markup cache rows.
    "cold-markup-1": COLD_MARKUP_1_PAGES,
    # The pages of `wip/cold-markup-1` for a logged-out visitor.
    "cold-markup-1-anonymous": COLD_MARKUP_1_VISITOR_PAGES,
    # Not a viewer: the pages of `wip/files-tail-4`, after
    # `seed-files-tail-4.py`, as alice and admin.
    "files-tail-4": FILES_TAIL_4_PAGES,
    # The pages of `wip/files-tail-4` for a logged-out visitor.
    "files-tail-4-anonymous": FILES_TAIL_4_VISITOR_PAGES,
    # Not a viewer: the pages of `wip/files-tail-5`, after
    # `seed-files-tail-5.py`, as alice and admin.
    "files-tail-5": FILES_TAIL_5_PAGES,
    # The pages of `wip/files-tail-5` for a logged-out visitor.
    "files-tail-5-anonymous": FILES_TAIL_5_VISITOR_PAGES,
    # Not a viewer: stories about users and files, after
    # `seed-feed-tail-3.py`, as alice and admin.
    "feed-tail-3": FEED_TAIL_3_PAGES,
    # Not a viewer: commit, project and revision stories, after
    # `seed-feed-tail-4.py`, as alice and admin.
    "feed-tail-4": FEED_TAIL_4_PAGES,
    # The feeds of `wip/feed-tail-4` for a logged-out visitor.
    "feed-tail-4-anonymous": FEED_TAIL_4_VISITOR_PAGES,
    # The project forms of `wip/projects-tail-2` for a logged-out visitor.
    "projects-tail-2-anonymous": PROJECTS_TAIL_2_VISITOR_PAGES,
    # The advanced search and picture form of `wip/projects-tail-4` for a
    # logged-out visitor.
    "projects-tail-4-anonymous": PROJECTS_TAIL_4_VISITOR_PAGES,
    # The creation forms of `wip/projects-tail-5` for a visitor.
    "projects-tail-5-anonymous": PROJECTS_TAIL_5_VISITOR_PAGES,
    # `wip/projects-tail-6` for a visitor, after `seed-projects-tail-6.py`.
    "projects-tail-6-anonymous": lambda: projects_tail_6_pages(anonymous=True),
    # Not a viewer: the pages of `wip/diffusion-tail-3`, as alice and admin.
    "diffusion-tail-3": DIFFUSION_TAIL_3_PAGES,
    # The Diffusion pages of `wip/diffusion-tail-3` for a logged-out visitor.
    "diffusion-tail-3-anonymous": DIFFUSION_TAIL_3_VISITOR_PAGES,
    # Not a viewer: the pages of `wip/diffusion-tail-4`, as alice and admin.
    "diffusion-tail-4": DIFFUSION_TAIL_4_PAGES,
    # The pages of `wip/diffusion-tail-4` for a logged-out visitor.
    "diffusion-tail-4-anonymous": DIFFUSION_TAIL_4_VISITOR_PAGES,
    # Not a viewer: the pages of `wip/diffusion-tail-5`, as alice and admin.
    "diffusion-tail-5": DIFFUSION_TAIL_5_PAGES,
    # The pages of `wip/diffusion-tail-5` for a logged-out visitor.
    "diffusion-tail-5-anonymous": DIFFUSION_TAIL_5_VISITOR_PAGES,
    # Not a viewer: the pages of `wip/diffusion-tail-6`, as alice and admin.
    "diffusion-tail-6": DIFFUSION_TAIL_6_PAGES,
    # The pages of `wip/diffusion-tail-6` for a logged-out visitor.
    "diffusion-tail-6-anonymous": DIFFUSION_TAIL_6_VISITOR_PAGES,
    # Not a viewer: the pages of `wip/diffusion-tail-7`, as alice and admin.
    "diffusion-tail-7": DIFFUSION_TAIL_7_PAGES,
    # The pages of `wip/diffusion-tail-7` for a logged-out visitor.
    "diffusion-tail-7-anonymous": DIFFUSION_TAIL_7_VISITOR_PAGES,
    # Not a viewer: the pages of `wip/diffusion-tail-8`, as alice and admin.
    "diffusion-tail-8": DIFFUSION_TAIL_8_PAGES,
    # The pages of `wip/diffusion-tail-8` for a logged-out visitor.
    "diffusion-tail-8-anonymous": DIFFUSION_TAIL_8_VISITOR_PAGES,
    # Not a viewer: commit pages and the paths panel (`wip/tag-order-1`),
    # as alice and admin; visitors of a public install.
    "tag-order-1": TAG_ORDER_1_PAGES,
    "tag-order-1-anonymous": TAG_ORDER_1_VISITOR_PAGES,
    # Not a viewer: profile forms and people searches, as anyone.
    "people-tail": PEOPLE_TAIL_PAGES,
    # Not a viewer: Manage pages with transactions, after
    # `seed-people-tail-3.py`, as alice and admin.
    "people-tail-3": PEOPLE_TAIL_3_PAGES,
    # `wip/people-tail-4`, as alice; visitors of a public install.
    "people-tail-4": PEOPLE_TAIL_4_PAGES,
    "people-tail-4-anonymous": PEOPLE_TAIL_4_VISITOR_PAGES,
    # `wip/people-tail-5`, as alice and admin; visitors of a public install.
    "people-tail-5": PEOPLE_TAIL_5_PAGES,
    "people-tail-5-anonymous": PEOPLE_TAIL_5_VISITOR_PAGES,
    # `wip/people-tail-6`, as alice and admin; visitors of a public install.
    "people-tail-6": PEOPLE_TAIL_6_PAGES,
    "people-tail-6-anonymous": PEOPLE_TAIL_6_VISITOR_PAGES,
    # Not a viewer: the dialogs of `wip/search-tail-2`, as alice and admin.
    "search-tail-2": SEARCH_TAIL_2_PAGES,
    # Not a viewer: the pages of `wip/system-tail`, as alice, admin and
    # emilio (an empty call log).
    "system-tail": SYSTEM_TAIL_PAGES,
    # The pages of `wip/system-tail` for a logged-out visitor.
    "system-tail-anonymous": SYSTEM_TAIL_VISITOR_PAGES,
    # Not a viewer: the pages of `wip/system-tail-2`, as alice and admin.
    "system-tail-2": SYSTEM_TAIL_2_PAGES,
    # The pages of `wip/system-tail-2` for a logged-out visitor.
    "system-tail-2-anonymous": SYSTEM_TAIL_2_VISITOR_PAGES,
    # Not a viewer: the pages of `wip/system-tail-3`, as alice and admin.
    "system-tail-3": SYSTEM_TAIL_3_PAGES,
    # The pages of `wip/system-tail-3` for a logged-out visitor.
    "system-tail-3-anonymous": SYSTEM_TAIL_3_VISITOR_PAGES,
    # Not a viewer: the pages of `wip/system-tail-4`, as alice and admin.
    "system-tail-4": SYSTEM_TAIL_4_PAGES,
    # The pages of `wip/system-tail-4` for a logged-out visitor.
    "system-tail-4-anonymous": SYSTEM_TAIL_4_VISITOR_PAGES,
    # Not a viewer: the pages of `wip/system-tail-5`, as alice and admin.
    "system-tail-5": SYSTEM_TAIL_5_PAGES,
    # The pages of `wip/system-tail-5` for a logged-out visitor.
    "system-tail-5-anonymous": SYSTEM_TAIL_5_VISITOR_PAGES,
    # The pages of `wip/logged-out-6` for a logged-out visitor.
    "logged-out-6-anonymous": LOGGED_OUT_6_VISITOR_PAGES,
    # The pages of `wip/logged-out-7` for a logged-out visitor.
    "logged-out-7-anonymous": LOGGED_OUT_7_VISITOR_PAGES,
    # The pages of `wip/logged-out-8` for a logged-out visitor.
    "logged-out-8-anonymous": LOGGED_OUT_8_VISITOR_PAGES,
    # Not a viewer: the pages of `wip/dashboards-tail-2`'s second pass, as
    # alice or admin.
    "dashboards-tail-2": DASHBOARDS_TAIL_2_PAGES,
    # The dashboards, panels and portals of `wip/dashboards-tail-2`'s
    # second pass for a logged-out visitor.
    "dashboards-tail-2-anonymous": DASHBOARDS_TAIL_2_VISITOR_PAGES,
    # Not a viewer: the pages of `wip/dashboards-tail-3`, as alice or admin.
    "dashboards-tail-3": DASHBOARDS_TAIL_3_PAGES,
    # The pages of `wip/dashboards-tail-3` for a logged-out visitor.
    "dashboards-tail-3-anonymous": DASHBOARDS_TAIL_3_VISITOR_PAGES,
    # Not a viewer: the pages of `wip/dashboards-tail-4`, as alice or admin,
    # and for a logged-out visitor.
    "dashboards-tail-4": dashboards_tail_4_pages,
    "dashboards-tail-4-anonymous": lambda: dashboards_tail_4_pages(anonymous=True),
    # Not a viewer: the pages of `wip/search-tail-3`, as alice and admin.
    "search-tail-3": SEARCH_TAIL_3_PAGES,
    "herald-tail-3": HERALD_TAIL_3_PAGES,
    # The pages of `wip/search-tail-3` for a logged-out visitor.
    "search-tail-3-anonymous": SEARCH_TAIL_3_VISITOR_PAGES,
    # The pages of `wip/search-tail-4`, as alice and admin, and for a
    # logged-out visitor.
    "search-tail-4": SEARCH_TAIL_4_PAGES,
    "search-tail-4-anonymous": SEARCH_TAIL_4_VISITOR_PAGES,
    # The pages of `wip/search-tail-5`, as alice and admin, and for a
    # logged-out visitor.
    "search-tail-5": SEARCH_TAIL_5_PAGES,
    "search-tail-5-anonymous": SEARCH_TAIL_5_VISITOR_PAGES,
    # The pages of `wip/search-tail-6`, as alice and admin, and for a
    # logged-out visitor.
    "search-tail-6": SEARCH_TAIL_6_PAGES,
    "search-tail-6-anonymous": SEARCH_TAIL_6_VISITOR_PAGES,
    # The pages of `wip/search-tail-7`, as alice and admin, and for a
    # logged-out visitor.
    "search-tail-7": SEARCH_TAIL_7_PAGES,
    "search-tail-7-anonymous": SEARCH_TAIL_7_VISITOR_PAGES,
    # Not a viewer: the comments of `seed-shared-tail.py`, as alice and
    # admin.
    "shared-tail": SHARED_TAIL_PAGES,
    # Not a viewer: the pages naming the users `seed-shared-tail-2.py`
    # makes unreachable, as alice and admin.
    "shared-tail-2": SHARED_TAIL_2_PAGES,
    # Not a viewer: edit engines' form lists and dialogs, the Conduit
    # console's documentation pages, as alice and admin.
    "transactions-tail-2": TRANSACTIONS_TAIL_2_PAGES,
    # Not a viewer: the edit engines' previews, defaults, dialogs and
    # searches of `wip/transactions-tail-3`, as alice and admin.
    "transactions-tail-3": TRANSACTIONS_TAIL_3_PAGES,
    # The same pages for a logged-out visitor.
    "transactions-tail-3-anonymous": TRANSACTIONS_TAIL_3_VISITOR_PAGES,
    # `wip/transactions-tail-4`: the builtin calendar event form's pages.
    "transactions-tail-4": TRANSACTIONS_TAIL_4_PAGES,
    "transactions-tail-4-anonymous": TRANSACTIONS_TAIL_4_VISITOR_PAGES,
}

# The brand of the main menu: Phabricator's eye and wordmark on PHP's pages,
# Fabrique's on Rust's.
BRAND = re.compile(r'<a class="phabricator-main-menu-brand" href="/">.*?</a>')

# Words of the page chrome (menus, footers) that differ by design.
CHROME = re.compile(r"\b(old interface|new interface|phabricator|log out|"
                    r"search|settings|notifications|help)\b", re.I)


def fetch(path, phsid, rust):
    headers = ["-b", f"phsid={phsid}" + ("; phab_ui=rust; phab_style=modern" if rust else "")]
    if not rust:
        headers += ["-H", "X-Phab-Skip-Rust: 1"]
    done = subprocess.run(
        ["curl", "-s", "-L", "-x", PROXY, "-w", "\n%{http_code}"] + headers
        + [STACK + path], capture_output=True, text=True, errors="replace")
    body, _, status = done.stdout.rpartition("\n")
    return status, body


def split_response(raw):
    """The status, headers and body of what `curl -D -` printed, as bytes:
    the last response's (after `100 Continue` and the like).

    The output is split as bytes: decoded as text, Python would turn the
    CRLF separators into newlines and the body would never be found."""
    head, _, body = raw.partition(b"\r\n\r\n")
    while body.startswith(b"HTTP/"):
        head, _, body = body.partition(b"\r\n\r\n")
    head = head.decode("latin-1")
    status = head.split(" ")[1] if " " in head else "?"
    return status, head, body.decode("utf-8", errors="replace")


# The expiry dates of cookies, which move with the time of the answer.
COOKIE_DATE = re.compile(r"expires=[^;]+")
# The random anonymous session a logged-out visitor gets on their first
# page (`establishSession()` without a user).
ANONYMOUS_TOKEN = re.compile(r"phsid=A%2F[a-z0-9]+")
# When the login page PHP delegates to set the `next_uri` cookie (its
# value starts with the time), which moves with the time of the answer.
NEXT_URI_TIME = re.compile(r"next_uri=[0-9]+%2C")
# The random client ID of the login page (`setClientIDCookie()`), and the
# OAuth state its BMO button derives from it.
CLIENT_ID = re.compile(r"phcid=[a-z0-9]{16}")
OAUTH_STATE = re.compile(r'name="state" value="[0-9a-f]{40}"')
# The session argument of a logged-out visitor: no `phsid` cookie.
ANONYMOUS = "none"
# Diffusion's file pages store the file on each visit, PHP's and Rust's
# alike (`diffusion.filecontentquery`): the PHIDs of files and the secret
# keys of their URIs are named in the order the page shows them, on the
# lists of `NEW_FILE_LISTS` (or any list, with `PAGE_COMPARE_NAME_FILES=1`).
FILE_PHID = re.compile(r"PHID-FILE-[a-z0-9]{20}")
FILE_KEY = re.compile(r"(/file/data/(?:@[^/]+/)?)[a-z0-9]{20}/")
NEW_FILE_LISTS = ("diffusion-files", "logged-out-6-anonymous")
NORMALIZE_FILES = os.environ.get("PAGE_COMPARE_NAME_FILES") == "1"


# The page of a file a request makes (a raw file view's redirect: each
# side writes its own file, `newFromFileData()`), in the lists of
# `NEW_FILE_LISTS`.
NEW_FILE_PAGE = re.compile(r"^(https?://[^/]+/)F[0-9]+$")


def name_files(body):
    """The page with its file PHIDs and keys named in order."""
    named = {}
    body = FILE_PHID.sub(lambda found: named.setdefault(
        found.group(0), f"PHID-FILE-<{len(named) + 1}>"), body)
    return FILE_KEY.sub(r"\1<key>/", body)


def fetch_phabricator(path, phsid, rust):
    """The page and whether Rust drew it, in the default style: `True`, or
    the reason of Rust's `X-Phab-Fallback`, or `None` (nginx didn't ask Rust,
    or Rust gave no reason)."""
    cookies = [] if phsid == ANONYMOUS else [f"phsid={phsid}"]
    if rust:
        cookies.append("phab_ui=rust")
    headers = ["-b", "; ".join(cookies)] if cookies else []
    if not rust:
        headers += ["-H", "X-Phab-Skip-Rust: 1"]
    done = subprocess.run(
        ["curl", "-s", "-D", "-", "-x", PROXY] + headers + [STACK + path],
        capture_output=True)
    status, head, body = split_response(done.stdout)
    served = "x-phab-style: phabricator" in head.lower()
    if not served:
        reason = next((line.split(":", 1)[1].strip() for line in head.split("\r\n")
                       if line.lower().startswith("x-phab-fallback:")), None)
        served = reason
    body = BRAND.sub("BRAND", re.sub(r"B@[a-z0-9]+", "CSRF", body), count=1)
    body = OAUTH_STATE.sub('name="state" value="STATE"', body)
    if NORMALIZE_FILES:
        body = name_files(body)
    if status.startswith("3"):
        # A redirect's body is empty: compare where it goes.
        location = next((line.split(":", 1)[1].strip() for line in head.split("\r\n")
                         if line.lower().startswith("location:")), None)
        if NORMALIZE_FILES and location:
            location = NEW_FILE_PAGE.sub(r"\1F<new>", name_files(location))
        body = f"Location: {location}\n{body}"
    cookies = [NEXT_URI_TIME.sub("next_uri=<time>%2C", CLIENT_ID.sub("phcid=<client>", ANONYMOUS_TOKEN.sub(
                   "phsid=<anonymous>",
                   COOKIE_DATE.sub("expires=<date>", line.split(":", 1)[1].strip()))))
               for line in head.split("\r\n") if line.lower().startswith("set-cookie:")]
    if cookies:
        body = "".join(f"Set-Cookie: {cookie}\n" for cookie in cookies) + body
    return status, body, served


# Where `parity-copy.sh` writes the proxy port of copy `<prefix>`.
COPY_PORT_FILE = "/tmp/parity-{}/port"
# The table `cache_markupcache` is saved in while a cold-markup list runs.
MARKUP_CACHE = "phabricator_cache.cache_markupcache"
MARKUP_CACHE_SAVED = "phabricator_cache.cache_markupcache_page_compare"


def copy_database():
    """The database container of the parity copy compared, or `None`:
    page-compare only changes the caches of a copy `parity-copy.sh` made,
    whose database is `<prefix>-db` and whose proxy (`PHAB_COMPARE_PROXY`)
    is that copy's (`/tmp/parity-<prefix>/port`). Anything else (the
    shared stack, a container ID, a copy's database behind another proxy)
    is left alone."""
    database = os.environ.get("PHAB_COMPARE_DB", "")
    match = re.fullmatch(r"([a-z][a-z0-9]*)-db", database)
    if not match:
        return None
    try:
        with open(COPY_PORT_FILE.format(match.group(1))) as port_file:
            port = port_file.read().strip()
    except OSError:
        return None
    if not port.isdigit() or PROXY not in (f"http://127.0.0.1:{port}",
                                           f"http://localhost:{port}"):
        return None
    return database


def sql_quote(value):
    return "'" + value.replace("\\", "\\\\").replace("'", "\\'") + "'"


def copy_sql(sql):
    """Runs `sql` on the copy's database (`copy_database()`, which must
    be set); its rows."""
    done = subprocess.run(
        ["docker", "exec", "-i", copy_database(), "mysql", "-uroot", "-ppassword", "-N"],
        input=sql, capture_output=True, text=True, check=True)
    return done.stdout.splitlines()


def markup_cache_keys():
    """The keys of the copy's markup cache rows, or `None` off a copy."""
    if copy_database() is None:
        return None
    return set(copy_sql(f"SELECT cacheKey FROM {MARKUP_CACHE}"))


def delete_markup_cache_keys(keys):
    """Deletes the copy's markup cache rows of `keys` (those PHP wrote
    while drawing a page), back to what the cache held before."""
    if copy_database() is None or not keys:
        return
    copy_sql(f"DELETE FROM {MARKUP_CACHE} WHERE cacheKey IN "
             f"({', '.join(sql_quote(key) for key in sorted(keys))})")


def save_markup_cache():
    """Saves the copy's markup cache before a cold-markup list empties it.
    A saved table left by a run which died before restoring it is the
    only copy of the cache: it is never dropped or overwritten, the list
    refuses to run instead (`CREATE TABLE` fails on it)."""
    try:
        copy_sql(f"CREATE TABLE {MARKUP_CACHE_SAVED} LIKE {MARKUP_CACHE}; "
                 f"INSERT INTO {MARKUP_CACHE_SAVED} SELECT * FROM {MARKUP_CACHE}")
    except subprocess.CalledProcessError as error:
        raise SystemExit(
            f"a previous run left its saved cache ({MARKUP_CACHE_SAVED}), or it can't be "
            f"saved: restore it first ({(error.stderr or '').strip()})") from None


def empty_markup_cache():
    copy_sql(f"DELETE FROM {MARKUP_CACHE}")


def restore_markup_cache():
    """Puts back the rows `save_markup_cache()` saved, and only them, in
    one transaction; the saved table is dropped only once it committed."""
    copy_sql(f"START TRANSACTION; DELETE FROM {MARKUP_CACHE}; "
             f"INSERT INTO {MARKUP_CACHE} SELECT * FROM {MARKUP_CACHE_SAVED}; COMMIT; "
             f"DROP TABLE {MARKUP_CACHE_SAVED}")


def same_state_verdict(cold, warm):
    """The verdict of a page compared at two cache states, each pair
    fetched at the same state on both sides: `cold` (PHP and Rust without
    the page's markup cache rows) and `warm` (both with the rows PHP
    filled), each `(php_status, php, rust_status, rust, served)`. "same"
    only if both pairs are the same; DIFFERENT if either differs (the pair
    which differs is the one shown); a fallback of Rust at either state is
    PHP's page. Returns the verdict and the pair to show."""
    for name, (php_status, php, rust_status, rust, served) in (("uncached", cold),
                                                               ("cached", warm)):
        pair = (php_status, php, rust_status, rust)
        if served is None:
            return f"(PHP serves it {name})", pair
        if isinstance(served, str):
            return f"(PHP serves it {name}: {served})", pair
        if php != rust or php_status != rust_status:
            return "DIFFERENT", pair
    return "same", warm[:4]


def compare_uncached(path, phsid, filled):
    """`wip/cold-markup-1`: PHP rendered `path` without markup cache rows
    and filled them (`filled`, their keys: `loadPreprocessorCaches()`, the
    block views its `preprocessText()` rendered took new metadata IDs),
    then Rust read them, so the two pages were fetched at different cache
    states. Compares again at the same state each time: with the rows PHP
    filled (PHP, then Rust), then without them (those keys deleted; Rust
    first, then PHP, which fills them again). `same_state_verdict()`."""
    php_status, php, _ = fetch_phabricator(path, phsid, rust=False)
    rust_status, rust, served = fetch_phabricator(path, phsid, rust=True)
    warm = (php_status, php, rust_status, rust, served)
    delete_markup_cache_keys(filled)
    rust_status, rust, served = fetch_phabricator(path, phsid, rust=True)
    php_status, php, _ = fetch_phabricator(path, phsid, rust=False)
    cold = (php_status, php, rust_status, rust, served)
    return same_state_verdict(cold, warm)


def compare_cold_and_warm(path, phsid):
    """The lists of `COLD_MARKUP_LISTS`: `path` with an empty markup
    cache (Rust first, then PHP, which fills it), then with the rows PHP
    filled (PHP, then Rust). `same_state_verdict()`. The list saves the
    cache before and restores it after (`compare_phabricator()`)."""
    empty_markup_cache()
    rust_status, rust, served = fetch_phabricator(path, phsid, rust=True)
    php_status, php, _ = fetch_phabricator(path, phsid, rust=False)
    cold = (php_status, php, rust_status, rust, served)
    php_status, php, _ = fetch_phabricator(path, phsid, rust=False)
    rust_status, rust, served = fetch_phabricator(path, phsid, rust=True)
    warm = (php_status, php, rust_status, rust, served)
    return same_state_verdict(cold, warm)


def compare_phabricator(phsid, pages, cold_lists=False):
    if cold_lists:
        if copy_database() is None:
            raise SystemExit("the cold-markup lists empty the markup cache: "
                             "a parity copy only (PHAB_COMPARE_DB and PHAB_COMPARE_PROXY)")
        import signal

        def terminated(signum, frame):
            # `kill` runs the `finally` below, which restores the cache.
            raise SystemExit(f"stopped by signal {signum}")
        save_markup_cache()
        previous = signal.signal(signal.SIGTERM, terminated)
        try:
            compare_pages(phsid, pages, cold_lists)
        finally:
            restore_markup_cache()
            signal.signal(signal.SIGTERM, previous)
        return
    compare_pages(phsid, pages, cold_lists)


def compare_pages(phsid, pages, cold_lists):
    print(f"{'page':48} {'php':>4} {'rust':>4}  verdict")
    for path in pages:
        if cold_lists:
            verdict, (php_status, php, rust_status, rust) = compare_cold_and_warm(path, phsid)
            report(path, verdict, php_status, php, rust_status, rust)
            continue
        before = None if RUST_FIRST else markup_cache_keys()
        if RUST_FIRST:
            rust_status, rust, served = fetch_phabricator(path, phsid, rust=True)
            php_status, php, _ = fetch_phabricator(path, phsid, rust=False)
        else:
            php_status, php, _ = fetch_phabricator(path, phsid, rust=False)
            filled = None if before is None else markup_cache_keys() - before
            rust_status, rust, served = fetch_phabricator(path, phsid, rust=True)
        if served is None:
            verdict = "(PHP serves it)"
        elif isinstance(served, str):
            verdict = f"(PHP serves it: {served})"
        elif not RUST_FIRST and filled:
            # PHP's page was its first render of texts it hadn't cached,
            # Rust's read the cache PHP filled: two cache states. Both are
            # compared again, each at one state on both sides, so the
            # page gives the same verdict whatever ran before it.
            verdict, (php_status, php, rust_status, rust) = compare_uncached(path, phsid, filled)
        elif php == rust and php_status == rust_status:
            verdict = "same"
        else:
            verdict = "DIFFERENT"
        report(path, verdict, php_status, php, rust_status, rust)


def report(path, verdict, php_status, php, rust_status, rust):
    print(f"{path:48} {php_status:>4} {rust_status:>4}  {verdict}")
    if verdict == "DIFFERENT":
        at = next((i for i, (a, b) in enumerate(zip(php, rust)) if a != b),
                  min(len(php), len(rust)))
        print(f"    PHP:  {php[max(at - 80, 0):at + 120]!r}")
        print(f"    Rust: {rust[max(at - 80, 0):at + 120]!r}")


def words(page):
    page = re.sub(r"(?is)<(script|style|head)\b.*?</\1>", " ", page)
    text = html.unescape(re.sub(r"(?s)<[^>]+>", " ", page))
    text = CHROME.sub(" ", text)
    return set(re.findall(r"[\w#@.-]{3,}", text.lower()))


def phabricator_pages(args):
    """The session and pages of `--style phabricator [--imported] <args>`:
    `--imported` adds the pages of R2's imported history to the lists."""
    imported = args[:1] == ["--imported"]
    if imported:
        args = args[1:]
    session, pages = listed_pages(args)
    if imported:
        pages = pages + IMPORTED_DIFFUSION_PAGES
    return session, pages


def listed_pages(args):
    """The session and pages of the arguments after the options."""
    global NORMALIZE_FILES
    NORMALIZE_FILES = NORMALIZE_FILES or (
        args[:1] == ["--viewer-pages"] and args[1:2] and args[1] in NEW_FILE_LISTS)
    pages = PHABRICATOR_PAGES
    if args[:1] == ["--viewer-pages"] and args[1:2] in (["anonymous"], ["realdata-anonymous"],
                                                      ["system-tail-anonymous"],
                                                      ["system-tail-2-anonymous"],
                                                      ["system-tail-3-anonymous"],
                                                      ["system-tail-4-anonymous"],
                                                      ["system-tail-5-anonymous"],
                                                      ["logged-out-6-anonymous"],
                                                      ["logged-out-7-anonymous"],
                                                      ["logged-out-8-anonymous"],
                                                      ["dashboards-tail-2-anonymous"],
                                                      ["dashboards-tail-4-anonymous"],
                                                      ["search-tail-3-anonymous"],
                                                      ["search-tail-4-anonymous"],
                                                      ["search-tail-5-anonymous"],
                                                      ["search-tail-6-anonymous"],
                                                      ["search-tail-7-anonymous"],
                                                      ["projects-tail-2-anonymous"],
                                                      ["projects-tail-4-anonymous"],
                                                      ["projects-tail-5-anonymous"],
                                                      ["projects-tail-6-anonymous"],
                                                      ["diffusion-tail-3-anonymous"],
                                                      ["diffusion-tail-4-anonymous"],
                                                      ["diffusion-tail-5-anonymous"],
                                                      ["diffusion-tail-6-anonymous"],
                                                      ["diffusion-tail-7-anonymous"],
                                                      ["diffusion-tail-8-anonymous"],
                                                      ["herald-tail-4-anonymous"],
                                                      ["herald-tail-5-anonymous"],
                                                      ["feed-tail-4-anonymous"],
                                                      ["differential-tail-9-anonymous"],
                                                      ["cold-markup-1-anonymous"],
                                                      ["tag-order-1-anonymous"]):
        # A logged-out visitor: no session, or an anonymous one
        # (`A/<token>`, as the visitor's later pages send it).
        pages = VIEWER_PAGES[args[1]]
        return (args[2] if len(args) > 2 else ANONYMOUS), (pages() if callable(pages) else pages)
    if args[:1] == ["--viewer-pages"]:
        if len(args) < 3 or args[1] not in VIEWER_PAGES:
            raise SystemExit(f"--viewer-pages takes one of {', '.join(VIEWER_PAGES)} "
                             "and a session")
        pages = VIEWER_PAGES[args[1]]
        # A list whose IDs are read from the copy.
        return args[2], (pages() if callable(pages) else pages)
    if len(args) > 1:
        pages = [line.strip() for line in open(args[1]) if line.strip()]
    return args[0], pages


def main():
    args = sys.argv[1:]
    if args[:2] == ["--style", "phabricator"]:
        cold_lists = args[2:3] == ["--viewer-pages"] and args[3:4] and args[3] in COLD_MARKUP_LISTS
        compare_phabricator(*phabricator_pages(args[2:]), cold_lists=bool(cold_lists))
        return
    phsid = args[0]
    pages = PAGES
    if len(args) > 1:
        pages = [line.strip() for line in open(args[1]) if line.strip()]
    fetched = []
    for path in pages:
        php_status, php = fetch(path, phsid, rust=False)
        rust_status, rust = fetch(path, phsid, rust=True)
        fetched.append((path, php_status, words(php), rust_status, words(rust),
                        "old interface" in rust))
    # The chrome: words on more than half of PHP's pages.
    counts = {}
    for _, _, a, _, _, _ in fetched:
        for word in a:
            counts[word] = counts.get(word, 0) + 1
    chrome = {word for word, count in counts.items() if count > len(fetched) / 2}
    print(f"{'page':40} {'php':>4} {'rust':>4}  php-in-rust  rust-in-php")
    for path, php_status, a, rust_status, b, served in fetched:
        if not served:
            print(f"{path:40} {php_status:>4} {rust_status:>4}  (PHP serves it)")
            continue
        a, b = a - chrome, b - chrome
        both = a & b
        cover = len(both) / len(a) if a else 1.0
        back = len(both) / len(b) if b else 1.0
        flag = "" if cover >= 0.85 and php_status == rust_status else "  <-- check"
        print(f"{path:40} {php_status:>4} {rust_status:>4}  {cover:10.0%}  "
              f"{back:10.0%}{flag}")
        if flag:
            print(f"    only on PHP's page: {' '.join(sorted(a - b)[:20])}")
            print(f"    only on Rust's page: {' '.join(sorted(b - a)[:12])}")


if __name__ == "__main__":
    main()
