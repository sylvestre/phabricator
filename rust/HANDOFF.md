# Fabrique: where the port stands (handoff, 2026-12-15)

Written when the work moved to another machine. This page covers the state of the branch, the unfinished work and how to resume. `RUST_PORT_STATUS.md` (root) has the full history; `rust/PORT_INVENTORY.md` has the per-route status.

## Branch and tags

- `rust-port` on the `sylvestre` fork is the integration tip. Push only to `sylvestre`.
- Every merged step has an annotated tag `fabrique-YYYYMMDD.N`. The last is `fabrique-20261221.4`: `wip/tail-misc` (workflows and Quicksand answers, dashboard leftovers, edit engine defaults, locks, preambles and subtypes, repository tags and URI errors, Mercurial dialogs, manual plan runs), `wip/last-misc` (Differential saved queries page, form menu item errors, URIs as `parse_url()` reads them, Diffusion raw error, history and URI view) and `wip/diff-editors` (author changes and foist, several text fields, reviewer adds and removes, AI change request and approve, comment edits and removals, inline save, commit mentions with subscribers, project file attachments) merged. `20261221.3`: `wip/modern-read` (modern style of the remaining read pages), `wip/revision-stacks` (dependency cycles, parents and children with Depends on, hidden stack members), `wip/commits-hg` (commit relationships, Mercurial management and URI pages, manual plan runs) and `wip/sweep` (scattered leftovers, and the classification of what is left) merged. `20261221.2`: `wip/modern-tail` (modern style of 28 newer forms and dialogs), `wip/conduit-diffusion` (diff creation with Mercurial, Subversion and floats; ref rules and staging; plan and URI edits; dashboard install and diff creation exception pages) and `wip/file-attach` (files embedded in object texts and attached through editors, revision curtain attach and detach, stale profile image URIs) merged. `20261221.1`: `wip/remarkup-edges` (mention edges from project, repository, panel and space texts; dashboard and portal tags; commit auditor edits) and `wip/review-herald` (reviews by non-reviewers, AI change approvals PHP refuses, Herald create posts and flag actions, custom policy rules, mute/comment refusals) merged. `20261220.4`: `wip/differential-tail` (diff forms' errors, revision form validation, relationship dialogs, revision search saves), `wip/people-herald` (people admin, Herald webhooks and test console, search jumps, previews, files), `wip/projects-tail` (project forms and dialogs, spaces, flags, settings refusals, Harbormaster and edit engine forms) and `wip/unported-routes` (application policy form and panels, admin user creation, repository picture reset) merged. `20261220.3`: `wip/conduit-features` (Conduit writes with mentions, commit references and custom fields) and `wip/diffusion-dash` (dashboard install dialogs, commit inline errors and replies, repository form errors) merged. `20261220.2`: `wip/modern-errors` (forms, error pages and dialogs in the modern style) and `wip/policy-tail` (policies which exclude the actor on revision, build plan and project forms, the policy dialog's errors, workflow requests) merged. `20261220.1`: `wip/step-forms` (build step forms, new build plans, identities and repository URIs), `wip/auth-admin-mail` (auth administration pages, read only, and more mail pages) and `wip/panel-policy` (dashboard query panel forms, build plan and project policy writes) merged, and `web-write-parity.py` ignores PHP's changeset parse cache. `20261219.1`: `wip/conduit-tail` (Conduit writes PHP refuses answered by Rust with PHP's errors, and saves PHP makes) and `wip/web-policies` (policy exceptions, posts without their policies, policy changes on web forms) merged. `20261218.1`: `wip/editengine-forms` (edit-engine, URI, identity, commit and build plan forms in the Phabricator style) and `wip/datasource-forms` (menu item forms with datasources and as dialogs, the panel type chooser, the Add Panel to Dashboard dialog) merged. `20261217.1`: `wip/dashboard-form` (dashboard, panel, portal and menu item forms in the Phabricator style) and `wip/revision-buildables` (coverage columns, linked revisions with buildables) merged. `.3` of 2026-12-16 merged `wip/diff-buildables`, `wip/csrf-styles` and `wip/edit-errors`. `.2` was the error pages of form posts and workflow requests (`wip/error-pages-forms`), `.1` drafts with builds. On cebu, `.21` merged `wip/webhooks-daemons-spaces`, `.22` merged `wip/mail-auth-admin` and `.23` merged `wip/conduit-write-fallbacks`. `.20` was the revision page (commits, landed transactions, Mozilla's AI box, removed comments) and the diff page's moves.
- The commit after that tag makes the parity scripts dump with `--default-character-set=utf8mb4`. It has not been through a full parity run yet (see below).

## Verified state

- **Full parity run of the merged tree on cebu, 2026-12-15**: binary at `10e60b5cb3`, scripts at `452f5f7366`. Fresh copies `fab20`–`fab22` from a dump of pulau's dev database. 41 min.
  - `writes/`: 846 same / 107 left to PHP / 0 DIFFERENT (953 scenarios, verdicts == scenarios)
  - `web-writes/`: 1136 / 440 / 0 (1576 scenarios, verdicts == scenarios)
  - This checks tags .16–.20 together and the utf8mb4 dump change. The first attempt had DIFFERENT scenarios in 7 corpora, where PHP and Rust named different hosts in resource URLs (`parity-copy.sh`'s hardcoded tailscale URI, fixed in `452f5f7366`).

Earlier state, from the old machine:

- **Last full parity run** at `c7b75556e8`, on three fresh copies:
  - `writes/`: 846 same / 107 left to PHP / 0 DIFFERENT (953 scenarios)
  - `web-writes/`: 1043 / 433 / 0 (1476 scenarios)
- **Merged since that run** (tags .16–.20): Projects/transactions/home/settings, Herald/Conduit console/small apps, Files/Diffusion/dashboards, auth/login/search/mail, revision page.
  - Each agent's own full run on its branch had 0 DIFFERENT.
  - Each merge passed `test-nginx-routing.sh` (0 non-ok) and workspace clippy `-D warnings`.
  - A full run of the merged tree was started and interrupted there (done on cebu, above).
- **Dev stack** rebuilt on cebu at `a6cc8fa61f` (tag `fabrique-20261216.1`), 2026-12-16, without the tailscale overlay. `phab-replay http://phabricator.test http://phab-rust:8080 rust/parity/*.json` (through the stack's proxy, `HTTP_PROXY=http://localhost:1090`, `PHAB_REPLAY_TOKEN` the user's API token): alice 978 ok / 110 answered 421 / 0 different, admin 990 / 98 / 0.
- **Full parity run of `fabrique-20261221.4`** (`fbf903b341`) on cebu, 2026-12-21, on two fresh copies (fab50, fab51): writes 1122 / 0 / 0 (1122 scenarios: every Conduit write scenario is Rust's), web-writes 1878 / 43 / 0 (1921), verdicts == scenarios. page-compare (fresh fab52, 8 new pages from `wip/last-misc`): alice 850 / 10 / 4, admin 906 / 22 / 4 (D9115's 4). nginx routing ok, workspace tests 2134 passed / 0 failed (`CARGO_BUILD_JOBS=3`), fmt and clippy clean.
- **Full parity run of `fabrique-20261221.3`** (`f9deaf7cb0`) on cebu, 2026-12-21, on two fresh copies (fab52, fab53): writes 1118 / 4 / 0 (1122 scenarios), web-writes 1827 / 89 / 0 (1916). fab52's database container shut down cleanly mid-run (cause unknown: not OOM, not the scripts), so 11 corpora had no verdicts; they were rerun on a fresh fab55 (writes 42 / 0 / 0, web-writes 17 / 1 / 0) and the totals above combine both. page-compare (fresh fab56): alice 842 / 10 / 4, admin 898 / 22 / 4 (D9115's 4). nginx routing ok, workspace tests 2129 passed / 0 failed (with `CARGO_BUILD_JOBS=3`: at 6 rustc got SIGTERM while two agents built), fmt and clippy clean.
- **Full parity run of `fabrique-20261221.2`** (`f41fc4213b`) on cebu, 2026-12-21, on two fresh copies (fab50, fab51): writes 1080 / 12 / 0 (1092 scenarios), web-writes 1740 / 110 / 0 (1850), verdicts == scenarios. page-compare (fresh fab52): alice 841 / 10 / 4, admin 897 / 22 / 4 (D9115's 4). nginx routing ok, workspace tests 2125 passed / 0 failed, fmt and clippy clean. Agents now start their own tmpfs test MySQL (13317, 13318) and remove it at the end; 13307 is the coordinator's.
- **Full parity run of `fabrique-20261221.1`** (`7eb1f81e38`) on cebu, 2026-12-21, on two fresh copies (fab50, fab51): writes 1027 / 31 / 1 (1059 scenarios), web-writes 1699 / 129 / 0 (1828), verdicts == scenarios. The one DIFFERENT is `herald-actions` "Herald tags D50 while the edit tags it too": PHP and Rust queued different `worker_taskdata` for its publish task. It differed again on one fresh copy, then passed 48 / 0 / 0 on another. It is flaky, cause not yet seen: the report truncates rows at 300 characters (rerun with `WRITE_PARITY_WIDTH=20000` to see the whole row). page-compare (fresh fab53): alice 841 / 10 / 4, admin 897 / 22 / 4 (D9115's 4). nginx routing ok, workspace tests 2120 passed / 0 failed, fmt and clippy clean. The tmpfs test MySQL on 13307 filled its 16 GB again when two agents ran their test suites at once; it was recreated. Run one workspace test suite at a time on it.
- **Full parity run of `fabrique-20261220.4`** (`cfaa6885b5`) on cebu, 2026-12-21, on two fresh copies (fab58, fab59): writes 1014 / 35 / 0 (1049 scenarios), web-writes 1656 / 148 / 0 (1804), verdicts == scenarios. page-compare (fresh fab57, 23 new pages): alice 841 / 10 / 4, admin 897 / 22 / 4 (D9115's 4). nginx routing ok, workspace tests 2116 passed / 0 failed, fmt and clippy clean. **The shared test MySQL `phab-rust-test-mysql` (13306) crashed when cebu's disk filled on 2026-12-20 and doesn't recover (InnoDB stuck); it is left stopped for the user to decide.** Tests now use a tmpfs server, `phab-rust-test-mysql-tmp` on 13307 (16 GB tmpfs; 8 GB filled up under parallel test runs): `PHAB_TEST_MYSQL_URL=mysql://root:password@127.0.0.1:13307`, with `RUST_TEST_THREADS=6`.
- **Full parity run of `fabrique-20261220.3`** (`6ca580cf9d`) on cebu, 2026-12-20, on two fresh copies (fab53, fab54): writes 1012 / 36 / 0 (1048 scenarios), web-writes 1501 / 236 / 0 (1737), verdicts == scenarios. page-compare (fresh fab55): alice 818 / 10 / 4, admin 873 / 23 / 4 (D9115's 4). nginx routing ok, workspace tests with MySQL 2114 passed / 0 failed, fmt and clippy clean. The workspace tests' debug target took cebu's disk from 11 GB free to 3.2 GB at its peak: don't run them while agents build.
- **Full parity run of `fabrique-20261220.2`** (`8c051abea2`) on cebu, 2026-12-20, on two fresh copies (fab50, fab51): writes 957 / 47 / 1 (the 1 is `herald-actions`' "Herald tags D50 while the edit tags it too", twice in a row now; the corpus gives 48 / 0 / 0 on a fresh copy), web-writes 1440 / 275 / 0 (1715), verdicts == scenarios. page-compare (fresh fab52): alice 818 / 10 / 4, admin 873 / 23 / 4 (D9115's 4). nginx routing ok, workspace tests with MySQL 2107 passed / 0 failed, fmt and clippy clean.
- **Full parity run of `fabrique-20261220.1`** (`3b8b00654f`) on cebu, 2026-12-20, on two fresh copies (fab46, fab47): writes 957 / 47 / 1 (1005 scenarios; the 1 is `herald-actions`' known PHP race, same on a fresh copy), web-writes 1402 / 286 / 5 (1693), verdicts == scenarios. The 5 were `changeset-view-state-alice`: PHP's parse cache rows of the dump are collected after 14 days (`DifferentialParseCacheGarbageCollector`), so on copies of `cebu-20261216.sql` from 2026-12-20 on PHP parses and stores a row Rust never writes, with the same answer; `web-write-parity.py` now ignores that table (`3b8b00654f`) and the corpus gives 19 / 3 / 0 on a fresh copy, so web-writes 1407 / 286 / 0. page-compare: alice 818 / 5 / 4, admin 873 / 5 / 4 (D9115's 4). nginx routing ok, workspace tests with MySQL 2103 passed / 0 failed, fmt and clippy clean.
- **Full parity run of `fabrique-20261219.1`** (`1b2f1f3ec1`) on cebu, on two fresh copies: writes 958 / 47 / 0 (1005 scenarios), web-writes 1345 / 281 / 0 (1626), verdicts == scenarios. page-compare: alice 801 / 12 / 4, admin 849 / 32 / 4 (D9115's 4). nginx routing ok, workspace tests with MySQL 205/205, fmt and clippy clean. Agents must give `parity-all.sh` an `--out` of their own: two agents' runs sharing one directory mixed their results.
- **Full parity run of `fabrique-20261218.1`** (`ae3f0daf00`) on cebu, 2026-12-18, on two fresh copies: writes 921 / 84 / 0 (1005 scenarios), web-writes 1310 / 311 / 0 (1621), verdicts == scenarios (the Herald order is now normalized). page-compare: alice 799 / 14 / 4, admin 849 / 32 / 4 (D9115's 4). nginx routing ok, workspace tests with MySQL 205/205, fmt and clippy clean.
- **Full parity run of `fabrique-20261217.1`** (`f5d99cdaa7`) on cebu, 2026-12-17, on two fresh copies (fab44, fab45; fab43 failed when a local mail bridge held port 1143: `parity-copy.sh create` now falls back to 2100 + the number when 1100 + it is taken): writes 921 / 84 / 0 (1005 scenarios), web-writes 1272 / 322 / 0 (1594), verdicts == scenarios; the Herald subscriber-order flake didn't trigger. page-compare: alice 798 / 15 / 4, admin 847 / 34 / 4 (D9115's 4). nginx routing ok, workspace tests with MySQL 205/205, fmt and clippy clean.
- **Full parity run of `fabrique-20261216.3`** (`0a13b9efb5`) on cebu, 2026-12-16, on two fresh copies: writes 916 / 84 / 2 (1002 scenarios), web-writes 1266 / 328 / 0 (1594), verdicts == scenarios. page-compare: alice 798 / 15 / 4, admin 847 / 34 / 4 (D9115's 4). nginx routing ok, workspace tests with MySQL ok, fmt and clippy clean.
  - **The 2 DIFFERENT are a known flake, not a regression.** They're always in `writes/herald-actions` and differ only in the order of the subscribers (`mailCCPHIDs`, `feedNotifyPHIDs`, the `subscriber` stamp).
    - The actor's implicit CC and Herald's subscriber are both written during the edit. PHP dates each edge with `time()` when it writes it, and the order comes from those dates, so it flips when a second ticks over between the two writes. Rust dates the whole edit once.
    - A different pair of scenarios fails on each run, and the corpus alone gives 48 / 0 / 0. A rerun of all writes with `WRITE_PARITY_WIDTH=20000` (full rows) showed it.
    - It was already seen at `.23`. **Fixed in the comparison** (2026-12-18, `write-parity.py`): it now sorts these three lists in `worker_taskdata` before comparing. All four DIFFERENT saved from the `.3` and full-width runs compare same with it, and the Herald corpora give writes 48 / 0 / 0, web-writes 32 / 19 / 0 on a fresh copy.
- **Clean full parity run of the tip** `74c6016f13` (tag `fabrique-20261216.2`) on cebu, 2026-12-16, on two fresh copies from `cebu-20261216.sql`: writes 908 / 86 / 0 (994 scenarios), web-writes 1205 / 389 / 0 (1594), verdicts == scenarios. page-compare in the Phabricator style: alice 798 same / 15 PHP / 4 DIFFERENT, admin 847 / 34 / 4; the 4 are D9115's pages (open item below). nginx routing ok, workspace tests with MySQL 205/205, fmt and clippy clean. (The earlier run of `.23` had one flaky Herald DIFFERENT and a copy reused after a killed run: always use fresh copies.)
- Previously, the dev stack was rebuilt at `c7b75556e8`. Every Conduit method is served by Rust (empty `PHAB_SHADOW_METHODS`). `phab-replay` gave alice 976 ok / 112 answered 421 / 0 different, admin 988 / 100 / 0.
  - Production keeps its own shadow list (DEPLOY.md). Don't change production without the user.
- **Inventory**:
  - Web routes: 71 Rust / 251 partial / 4 ported, not routed / 46 not ported (372).
  - Conduit: 41 Rust / 76 shadowed in production / 1 ported, not routed / 2 not ported (120).

## Unfinished work (WIP branches on the fork, unverified)

Three agents were stopped mid-work. On cebu, all three branches have `rust-port` merged in, pass clippy, and pass their tests with MySQL. Their committed steps plus a final "WIP (unverified)" commit of their uncommitted changes are pushed. Each needs its checks finished before merging into `rust-port`.

| Branch | Based on | State |
|---|---|---|
| `wip/webhooks-daemons-spaces` | `afb006777e` | **Merged** into `rust-port` on cebu (`46e0065845`, tag `fabrique-20261215.21`): tests with MySQL, clippy, fmt and nginx routing clean; parity-all writes 846 / 107 / 0 (953), web-writes 1142 / 443 / 0 (1585). |
| `wip/mail-auth-admin` | `5d7913eced` | **Merged** on cebu (tag `fabrique-20261215.22`). It holds only the mail pages in the Phabricator style; the auth admin pages stay in PHP. page-compare on mail pages: 0 DIFFERENT. parity-all: 0 DIFFERENT. |
| `wip/conduit-write-fallbacks` | `5153c06fc3` | **Merged** on cebu (tag `fabrique-20261215.23`), after fixing two DIFFERENT scenarios (a build plan behavior set to its own value; Review Helper's string IDs). parity-all writes 908 / 86 / 0 (994): 86 left to PHP, down from 107. |

## Next steps

1. ~~Full parity run of `rust-port`'s tip~~: done on cebu, 0 DIFFERENT (above).
2. ~~Finish and merge the three WIP branches~~: done on cebu (tags .21–.23).
3. ~~Rebuild the dev stack at the new tip and run `phab-replay` as alice and admin~~: done on cebu at `a6cc8fa61f` (above). Clean full run of the tip done after `.2` (above).
4. Remaining areas:
   - ~~drafts with builds~~ (`.1`) and ~~diffs with buildables~~ (`.3`: updates, Herald's nudge, the diff page without coverage). Merged (`20261217.1`): the coverage columns of the revision and diff pages, and linked revisions with buildables preparing builds (PHP's inverse edge editors run no Herald). The revision page with buildables was already Rust's. Its "a diff with several buildables" case is PHP's unhandled exception, so it stays with PHP;
   - ~~invalid CSRF tokens~~ and ~~edits PHP refuses / without effect~~: merged (`.3`); `/conduit/login/` and `/search/` stay in PHP by design;
   - ~~the error pages of form posts and workflow requests~~: merged (`.2`; on its 35 corpora 555 / 143 / 0, from 501 / 197 / 0). Risk to watch: a handler's NotFound on a POST is now drawn by Rust, not PHP;
   - ~~auth admin and mail~~ (`20261220.1`: `/auth/`, provider and message pages read only, the message form's GET; saves, provider edits and MFA stay PHP's);
   - the many "partial" routes' fallbacks (the 43 web-write and 0 write scenarios left to PHP at `20261221.4`, see "What is left to PHP, by class"; from 281 and 47 at `20261219.1`; RUST_PORT_STATUS.md's 2026-12-19 sections list them by reason). ~~Dashboard, panel, portal and menu item forms~~ (`20261217.1`), ~~the edit-engine, URI, identity, commit and plan forms, menu item forms with datasources and as dialogs, the panel type chooser and install dialog~~ (`20261218.1`). ~~Dashboard query panel forms, the Harbormaster step form, new URIs / identities / plans~~ (`20261220.1`). ~~The modern style of these errors and dialogs, policies which exclude the actor, the policy dialog's errors and workflow requests~~ (`20261220.2`). Left: webhooks' and spaces' policies which exclude the viewer, Quicksand and non-Ajax workflow requests, coverage values that aren't strings, and cases where PHP shows its own Unhandled Exception page.
   - `/config/` is skipped (to be replaced by a CLI).
   - MFA, passwords, OAuth, one-time tokens and `conduit.connect`/`getcertificate` stay in PHP by rule.

### Fallbacks real users hit (`wip/fallback-audit`, 2026-12-21)

The corpora don't show what real users hit: `rust/FALLBACK_AUDIT.md` lists every fallback site (3,330 at `20261221.4`, by area, family, class and frequency, from `rust/scripts/fallback-sites.py`) and ranks the common ones. `page-compare.py --viewer-pages common` probes them. `wip/fallback-audit` ported the first two: saved and reordered queries (Differential pages, list pages, the header's scope menu) and the cursor pagers of the revision, people and file lists. Next: the pagers of the other lists (S each), query strings PHP saves a query from (M), logged-out viewers (L). `wip/common-fallbacks` then ported the pagers of the other lists, parameters on named queries' and object pages, `/D…?__ajax__` and `?large=`, Diffusion's history offsets and the default Differential query with parameters (which saves its query as PHP does); `COMMON_PAGES` is 56 / 20 / 0.

### What is left to PHP, by class (`wip/sweep`, 2026-12-21)

`wip/diff-editors` (2026-12-21) then took 4 writes and 13 web writes of class (c): its full run on a fresh copy gives writes 1122 / 0 / 0 and web writes 1840 / 76 / 0.

`wip/last-seven` (2026-12-21) took the last 7 web writes of class (c): its full run on a fresh copy gives writes 1122 / 0 / 0 and web writes 1885 / 36 / 0 (1921 scenarios), the 36 being classes (a) and (b).

At `20261221.2` the full run left 12 write and 110 web-write scenarios to PHP. `wip/sweep` ports 6 writes and 26 web writes (RUST_PORT_STATUS.md's 2026-12-21 section). Merged in from `rust-port`, `wip/revision-stacks` took the 2 stack writes, and `wip/commits-hg` took commit relationships, the 2 Mercurial scenarios and the manual plan run on D1. `wip/commits-hg` also added 9 web-write scenarios that it leaves to PHP. After the merge, the full run leaves 4 writes and 89 web writes to PHP (writes 1118 / 4 / 0, web writes 1827 / 89 / 0). "Done" means only classes (a) and (b) are left.

| Class | Writes | Web writes | Scenarios |
|---|---|---|---|
| (a) PHP by rule | 0 | 30 | `login-bmo` 7, `login-once` 4, `login-pages` 4, `login-finish` 2, `emailverify-alice` 2, `conduit-tokens(-alice)` 6 (arc handshake, certificate page, bad CSRF without a controller), `settings-alice` 2 (another user's tokens, token termination), `auth-actions(-alice)` 2 (unlinking another user's external account), `people-create` 1 (the welcome mail writes a one-time login token) |
| (b) PHP fails or can't be reproduced | 0 | 6 | `diffusion-picture` "without a choice" and "without `__form__`", `people-admin` "picture form without a choice": the form builds the builtin images with PHP's image library, and two PHP runs already differ; `menu-item-forms` "without the form key's separator" (added by `wip/last-misc`): PHP's warning, a 500; `diffusion-hg` `manage/` and `manage/basics/` (since `wip/last-misc`): Basics shows whether PHP's webserver finds `hg`, and Rust's host (the `phab-rust` image) has none, so Rust can't tell; with `hg` on Rust's host they are Rust's (the "Raw Error" section and the new repository notice are drawn, checked on rFAB's Basics) |
| ~~Added by `wip/commits-hg`, left by it~~ | 0 | 0 | `diffusion-hg`: rVCT's URI page and `manage/history/` are Rust's since `wip/last-misc`; `manage/` and `manage/basics/` moved to (b) |
| (c) portable | 0 | 0 | below (`wip/tail-misc` ported 25 of the 47; `wip/last-misc` 3, and added 1; `wip/diff-editors` 4 writes and 13 web writes; `wip/last-seven` the last 7) |

(c), with sizes S (< 1 h), M (half a day) and L (a day or more):

| Corpus | Scenario(s) | Why it's portable | Size |
|---|---|---|---|
| ~~`subscriptions`~~ | a post to the subscribers list without a workflow | PHP shows the plain page of the same dialog | S (Rust since `wip/tail-misc`) |
| ~~`notifications-alice`~~ | mark all read from the menu's workflow | the workflow answer of a write Rust already does | S (Rust since `wip/tail-misc`) |
| ~~`menu-workflows`~~ | disable a home item with Quicksand; the link dialog with a `name` parameter | Quicksand answer of an existing write; a prefilled form | S each (Rust since `wip/tail-misc`) |
| ~~`dashboard-workflows`~~ | archive a dashboard with Quicksand | as above | S (Rust since `wip/tail-misc`) |
| ~~`application-edit`~~ | save Herald's policies unchanged | PHP writes the config entry all the same | S (Rust since `wip/tail-misc`) |
| ~~`herald-rules`~~ | post the adapter menu | a redirect to the rule form | S (Rust since `wip/tail-misc`) |
| ~~`dashboard-create`, `dashboard-query-panels`, `dashboards`~~ | text and query panels visible to a project (2); a query limit PHP reads as a float; W914 without its limit and W901 without its text; a portal tagged with a user | the policy check Rust has for other objects; PHP's float and null reads; the user-tag edge error | M (Rust since `wip/tail-misc`) |
| ~~`dashboard-create`~~ | a hashtag tag (PHP's edge exception, raised after validation); a text panel in a column the dashboard lacks | a dry run of the editor's validation, then PHP's page; the layout's new column | M (Rust since `wip/tail-misc`) |
| ~~`differential-saved-queries-alice`~~ | the query editor post (a project slug in a query: Rust since `wip/tail-misc`) | the "Saved Queries" management page | M (Rust since `wip/last-misc`) |
| ~~`editengine-forms`, `editengine-subtype`~~ | defaults of a revision form; a preamble mentioning D1; locks with keys 1 and 0; subtypes of configured quick-create forms (3) | the engine's fields and remarkup references; the quick-create config | M (Rust since `wip/tail-misc`) |
| ~~`people-admin`~~ | a blurb mentioning D1 | remarkup references of the blurb (the people editor has the others) | M (Rust since `wip/tail-misc`) |
| ~~`differential-comment-edits-alice`~~ | a comment edit mentioning someone; editing a removed comment | the comment editor's remarkup effects; PHP's error for removed comments | M (Rust since `wip/diff-editors`) |
| ~~`fallbacks`~~ | blank comment dialog, comments on drafts, a configured revision form, "foist upon" | the comment form's remaining paths | M (Rust since `wip/diff-editors`) |
| ~~`file-lightbox`~~ | a lightbox comment | PHP's editor refuses it on this install: the mention of bob asks for the "interact" capability files lack, an unhandled exception before any write; Rust draws that dialog (with the hovercards of the comment's renderings). Comments PHP saves would need the file editor's comments and the timeline of a file with comments | M (Rust since `wip/last-seven`) |
| ~~`herald-transactions`~~ | remove another user's comment on D1 | the comment removal editor | M (Rust since `wip/diff-editors`) |
| ~~`lists`~~ | make a reviewer blocking (adds and removes) | list edits that both add and remove | M (Rust since `wip/diff-editors`) |
| ~~`revision-edit`~~ | edit everything with the edit form; change the author | the transactions the form editor doesn't write yet | M (Rust since `wip/diff-editors`) |
| ~~`differential-diffs`~~ | a diff that isn't UTF-8 | PHP stores the bytes (hunks without `dataEncoding`) and reads them in `mb_detect_encoding()`'s guess; Rust takes the bytes it can prove PHP reads as ISO-8859-1 | M (Rust since `wip/last-seven`) |
| ~~`differential-diffs`~~ | a new revision from a diff (`/differential/revision/attach/<diff>/to/`) | the editor's policy transactions on creation, and the form's default values (`core.default` on the update, the hidden policies and the uplift field) | M (Rust since `wip/last-seven`) |
| ~~`differential-inline-editor-alice`~~ | save an inline edit | the inline editor's remaining operation | M (Rust since `wip/diff-editors`) |
| ~~`diffusion-admin`~~ | a URI PhutilURI reads differently (two validation errors at once and tags on R2: Rust since `wip/tail-misc`) | PhutilURI parsing of markup in URIs: `parse_url()` keeps paths as written | M (Rust since `wip/last-misc`) |
| ~~`changeset-view-state-alice`~~ | another encoding, hiding a comparison, highlighting a comparison | the changeset renderer's view state | L (Rust since `wip/last-seven`) |
| ~~`menu-item-forms`~~ | ~~a form item of an engine this install lacks~~ (Rust since `wip/last-misc`, with the form and a form left empty); a form item of the revision form (added by `wip/last-misc`; Rust since `wip/last-seven`, the forms' tokens stay PHP's) | the forms of real engines: `PhabricatorEditEngineConfigurationQuery` (builtin and stored forms, the engine's application installed for the viewer, the forms' view policies), their tokens (`PhabricatorEditEngineDatasource`), then the item's save and its menu entry | M |
| ~~writes: `ai-change`, `commit-edit`, `legacy-alice`, `file-attachments`~~ | request and approve in one edit; mentions with subscriber edits; `differential.updaterevision` with all of arc's fields; files attached to other objects | editor paths Rust lacks; each is a separate transaction family | M each (Rust since `wip/diff-editors`) |

The "Left:" list above is out of date for the ports of `wip/sweep`: webhooks' creation errors, the policy dialog, spaces' and projects' null policies, picture files that don't exist, saved queries' exception pages and unnamed queries, and the encoding chooser are now Rust's.

## Open items for the user

- **D9115 on the shared dev DB.** The comment row `differential_transaction_comment` id 38 lost its emoji in an old 3-byte `mysqldump`; the remarkup cache still has it. A one-row fix was proposed (run with `mysql --default-character-set=utf8mb4`) and not applied:
  `UPDATE phabricator_differential.differential_transaction_comment SET content = CONCAT(LEFT(content, CHAR_LENGTH(content)-1), CONVERT(0xF09F998F USING utf8mb4)) WHERE phid='PHID-XCMT-tb5zizhiqvfxru3jy7nt' AND content LIKE '%completely ?'`
- **Security questions** for the review team, not the user, are in `rust/SECURITY_REVIEW.md`, in the "Ajouts du …" sections. The latest:
  - empowering a user without MFA when the viewer has no factor;
  - saved-query writes' CSRF;
  - typeahead and jump visibility;
  - the file attach dialog routed to Rust;
  - removed comments' edit policy.
- Review Helper's successful-answer path is only covered by Rust tests with a fake service (`reviewhelper.url` must be https).

## Moving the dev data to another machine

A new machine has the branch but no dev stack, and `parity-copy.sh create` has nothing to copy until it does. A copy needs these four things from the old machine:

- the shared database (`phabricator-phabdb-1`): `rust/scripts/parity-copy.sh dump X.sql`, which dumps in utf8mb4 since `5153c06fc3`;
- the repository volume `phabricator_phabricator-repo` (Diffusion's git repositories, mounted at `/var/repo`);
- the app volume `phabricator_phabricator-app`;
- the `phabricator-phabricator` image. Rebuilding it from the dev checkout's `docker compose … build` also works.

Copy the volumes with `docker run --rm -v phabricator_phabricator-repo:/v:ro alpine tar -C /v -czf - . > repo.tgz`, and restore them on the new machine into a volume of the same name. Then start the stack with the compose command below, load the dump into `phabricator-phabdb-1` (`mysql --default-character-set=utf8mb4`), and the copies work as before.

Rebuilding from `seed-dev-stack.sh` and the `seed-dev-*` scripts gives a different database. That database lacks the Mozilla sample import, D9115 and other data built by hand, so the scenario counts aren't comparable with the runs above.

## How the work was run

- One integration worktree. Agents worked in their own git worktrees, each on a disjoint area, up to three at a time.
- Each agent made its own tmpfs copies of the dev stack with `rust/scripts/parity-copy.sh create fabNN --dump …`, and its own tmpfs test MySQL with 8 GB (3 GB crashed). The shared `phab-rust-test-mysql` is slow (thousands of leaked `phabtest*` schemas); don't scan its `information_schema`.
- Builds: `export RUSTC_WRAPPER=sccache CARGO_INCREMENTAL=0 SCCACHE_CACHE_SIZE=40G CARGO_BUILD_JOBS=4`. Without sccache (cebu has none), set `RUSTC_WRAPPER=` because `parity-copy.sh` defaults to it.
  - Never share `CARGO_TARGET_DIR` between worktrees. Two worktrees of this workspace overwrite each other's artifacts in a shared directory. On 2026-12-15 that gave a bogus "cannot find function" from clippy, and a test that failed because it was linked against another branch's `phab-web`.
  - A worktree's debug `target/` with every test binary takes 30–70 GB. `CARGO_PROFILE_DEV_DEBUG=0` makes it much smaller. Delete `target/debug` once a branch's tests are done, or the disk fills up, as it did on cebu.
- Before each push: `bash rust/scripts/test-nginx-routing.sh | grep -vc '^ok '` prints 0, and `cargo clippy -q --workspace --all-targets -- -D warnings` is clean.
- Full run: `rust/scripts/parity-copy.sh dump /tmp/parity-dumps/X.sql`, create three copies from it, then `rust/scripts/parity-all.sh fabA fabB fabC`. Verdicts must equal scenarios.
  - Known PHP races: `writes/herald-actions`, and `writes/create-alice` (`races` note). Rerun a single DIFFERENT once.
  - Run nothing else on the copies during a run.
  - Ajax corpora: `ajax-compare.py` per file. `dashboard-panels` needs `seed-dev-dashboards.php` on the copy.
- Inventory conflicts: keep both sides' rows, then recount with
  `grep -oP '^\| \`/.*?\` \| \`[^\`]*\`(?: \(.*?\))? \| \K(Rust|partial|ported, not routed|not ported)(?= \|)' rust/PORT_INVENTORY.md | sort | uniq -c`
  and fix the "| Web routes |" totals line.
- Dev stack rebuild, from the dev checkout:
  `TS_NAME=phab-rust-1 TS_TAILNET=tail153c3.ts.net docker compose -f docker-compose.yml -f rust/docker-compose.rust.yml -f rust/docker-compose.tailscale.yml up -d --build phab-rust`
  then `docker exec phabricator-phabricator.test-1 nginx -s reload`.
