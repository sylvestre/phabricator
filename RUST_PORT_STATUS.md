# Fabrique (the Rust port): status and handoff (2026-11-13)

Implements `RUST_PORT_PLAN.md`: Phase 0 plus the plan's §8 first steps,
moved over one component at a time. Branch: `rust-port`. Nothing is pushed.

## Commits on `rust-port` (oldest first)

1. `rust: add the Cargo workspace and phab-core`: PHIDs, `PhabricatorHash`, Config stack
2. `rust: add phab-db`: MySQL, edges, PHP serialize codec, schema contract, `TestDatabase`
3. `rust: add phab-policy`: `PhabricatorPolicyFilter` port (pure core + DB loader)
4. `rust: add phab-auth`: Conduit API tokens and session cookies
5. `rust: add phab-conduit`: decoding (PhutilQueryStringParser), dispatch, envelope, call log
6. `rust: add phab-server and route requests to it through nginx`: axum, `/status`, 421 fallback
7. `rust: serve conduit.ping from Rust`: first component, `rust/nginx/rust-routes.conf`
8. `rust: keep PHP serving when the Rust service is missing`: runtime resolver, 504
9. `rust: add the parity harness`: phab-parity, shadow mode, phab-replay, X-Phab-Skip-Rust
10. `rust: port user.whoami, in shadow mode`
11. `rust: run the Rust checks in CI`: `.github/workflows/ci.yml` rust job, dependabot cargo
12. `rust: add the Differential objects needed by feed`: subjects and shouldHideForFeed
13. `rust: port feed.query_id, in shadow mode`: crate `crates/apps/feed`
14-26. Style pass (Google Rust style guide, see below), the docs, test
    databases built with the newer autopatches, then
27. `rust: port the BMO account searches, in shadow mode`:
    `bugzilla.account.search`, `bmoexternalaccount.search` (people crate)

Commit conventions used: subject `rust: ...`, back-dated to the previous
evening (2026-11-12, 19:07 to 23:34), following the user's coreutils-claude
rules. Back-dating stopped at 23:59:58 on 2026-11-12: from now on commits keep
their actual dates (the user's decision, 2026-11-13).

## Rust interface (§9 of the plan), 2026-11-13

Commits after `46cad8efff`, on `rust-port`:

- **CSRF** (`phab_auth::csrf`): tokens PHP makes and accepts; checked on
  the dev stack (PHP accepted a Rust token for a session Conduit call).
- **W0** (`crates/phab-web`): viewer from `phsid`, page shell, MOTD,
  hashed static files, error pages, opt-in with `phab_ui=rust`
  (`/rust-ui/on`, `/rust-ui/off`), `rust/nginx/rust-web.conf` +
  `page.inc` + `proxy.inc`. Viewers Rust can't serve get a 421 and PHP.
- **W1** (`crates/phab-remarkup`): the whole generic engine on PCRE2,
  byte-exact with PHP on the 86-file corpus and 30k random documents
  (`tests/oracle/generate.php` + `PHAB_REMARKUP_ORACLE`); Phabricator
  rules D123/{D123}, #project, @user, bug links, review-helper
  frontmatter; two-phase prepare/finish so references resolve under
  policy (`phab_web::remarkup`). Finished on 2026-11-15, see "Remarkup,
  finished" below.
- **W3** (`crates/phab-diff`, by a sub-agent): hunk storage, parser,
  intraline, realign, view model; 29 PHP golden cases. Parity blocker:
  PHP realigns with BusyBox `diff`, the Rust image has GNU diff; install
  busybox and use `DiffCommand::parse("busybox diff")` before the page
  relies on realignment.
- **Projects** (`crates/apps/project`): loading by PHID/slug and the
  project policy (milestones, parents, materialized members).
- **W2**: `/p/<user>/` (profile, roles, review queue count, blurb,
  projects, recent activity), `/tag/<slug>/`, `/project/view|profile/<id>/`,
  and `/feed/` (by a sub-agent, cherry-picked): titles of Differential and
  core transactions checked against PHP itself (62 cases,
  `crates/apps/differential/tests/oracle/titles.php`), handles under
  policy, PHP's paging. Stories about other objects, and titles not
  ported, are counted and left out with a link to the old interface.
- **W4**: `/D<id>`: header, reviewers, Bugzilla bug, stack, Lando link,
  secure revision warnings, summary, test plan, timeline (feed titles,
  not PHP's `getTitle()` wording), active diff (unified, intraline,
  BusyBox diff in the image) with published inline comments. Left:
  inlines of older diffs (line adjustment maps), diff history and
  diff-vs-diff, merge conflict status, uplift request, syntax highlight.
- **W5**: `/` and `/differential/`: the queue with the three buckets
  (stock, Mozilla's with-needs-changes and not-accepted), `?bucket=`.
- **W6, part 1**: the revision page's form sends a comment and an action
  to PHP's `differential.revision.edit` as the user (`phab_web::php`,
  `PHAB_PHP_URL`). Checked on the dev stack: a revision made through
  PHP Conduit shows in Rust, and a comment posted from the Rust form
  reaches PHP and shows in the Rust timeline. Left: inline comment
  drafts, reviewers and subscribers, comment preview.
- **Not started**: W7 (BMO login, sessions; needs the BMO dev service and
  a security review), W8-W15.

The dev stack has revision D1 (made through PHP Conduit with the
`rusttest` token) and the web session `rustwebsessiontoken` for
`rusttest` (inserted by SQL). Note for scripts: in zsh, `path` is
`PATH`.

Dates on pages are UTC until user preferences are ported.

## Session of 2026-11-14: hardening, then "no PHP" (user's direction)

The user's direction (2026-11-14): **no PHP in the end**; don't add new
fallbacks to PHP, replace the existing ones; external crates are welcome
to go faster (syntect for code, Searchfox instead of Diffusion). An
evaluation of the port found the issues fixed by the first commits below.
Commits after `8b56cab441`, oldest first:

- diffs rendered in `spawn_blocking`, `diff` killed after 10 s
  (`DiffCommand::with_timeout`, output to a temp file);
- PHP clients time out (2 s connect, 45 s), 55 s request timeout,
  `CatchPanicLayer`, graceful shutdown; failed writes answer **503**
  (nginx replays 502/504 to PHP, which 404s on `/D123/action`);
  `/status` no longer returns the DB error;
- `WebUser::require_application()` in every handler (installed, app
  policy), Spaces "no access" page, MFA enrollment page
  (`security.require-multi-factor-auth`, factors read each time);
- `remarkup::render_all()`: a page's comments resolve their references
  together;
- PCRE: `(*LIMIT_MATCH=1000000)(*LIMIT_DEPTH=100000)` prefix = PHP's
  limits (the pcre2 crate has no API for them, `unsafe` is forbidden);
- milestones in their parent's space; `need.saturating_mul(10)` in
  feed.query_id;
- tests for the secure revision warnings and hidden/draft inlines;
- syntax highlighting with **syntect** (`phab_web::highlight`, hl-* CSS
  classes, 256 KiB limit like PHP); intraline runs no longer cut chars;
- repository line on the revision page (`phab_app_differential::
  repository`) and **Searchfox** links (`PHAB_SEARCHFOX_TREES`,
  `slug-or-callsign=tree`, set in docker-compose.rust.yml only: check the
  real repository slugs before setting it in production);
- Rust pages for disabled and unapproved accounts (email verification
  still falls back: resending needs mail, W12);
- comment preview (`/rust-ui/preview`, first script `assets/phab.js`);
- add reviewers (`name!` = blocking) and subscribers from the action
  form, resolved server side; typeahead `/rust-ui/typeahead`.
- inline comments and replies written on the diff (kept in localStorage,
  published as this fork's `inline` transactions with the action form);
- `rust/scripts/browser-check.mjs`: headless **Firefox** over WebDriver
  BiDi (the user wants Firefox, never Chromium), passes on D2.

Then: subscribers shown, "×" to remove reviewers and subscribers, Edit
on kept inline comments. W6 left: editing or deleting *published*
inline comments; PHP-side drafts made in the old interface (PHP
publishes them automatically with the next comment). Next big steps: W7 login (needs
the BMO dev service and a security review: ask the user first), W9.

- `phab_conduit::pager` shared by feed.query_id and the search methods;
- `phab_policy::QueryMemory`: PHP's filter keeps the custom policies of
  the first page of a query (`+=` in loadCustomPolicies), so per-object
  rules (subscribers, reviewers, project members) reject objects of later
  pages. Found by shadow mode, reproduced on purpose;
- **differential.revision.search** in shadow mode: all fields and
  attachments, constraints ids, phids, authorPHIDs, repositoryPHIDs,
  statuses, created/modified dates, the orders newest/oldest/updated/
  outdated (and aliases), search limits (1..100). 89 scenarios in
  `parity/differential.json` via `scripts/shadow-replay.py <token>
  parity/differential.json`: 85 match, 4 left to PHP on purpose.
  Left to PHP: responsiblePHIDs, reviewerPHIDs, subscribers, projects,
  query (fulltext), affectedPaths, saved/builtin queryKeys, order
  vectors, relevance, usernames and functions (viewer(), open()) in
  constraint values, cursors the viewer can't see.
  Only alice was used for the shadow runs (her API token is in
  /tmp/alice-api-token on pulau); other viewers would widen coverage.
  PHP oracle trick: a php script in the container (see /tmp/fields.php
  pattern) lists the engine's fields, attachments and orders.
- The tailscale container must not be named `phab-rust` (Docker DNS).

Remaining fallbacks to PHP (421): logged out, partial session (MFA
prompt), unverified email, missing CSRF key, no `PHAB_PHP_URL`, unported
Conduit methods/parameters.

Known: the page tests take ~2 min (each builds ~9 databases from
quickstart.sql, in parallel); failed tests leak `phabtest*` databases
(drop them by hand, `phabe2e*` is the e2e namespace to keep).

## Remarkup, finished (2026-11-15)

Every rule of `PhabricatorMarkupEngine::newMarkupEngine()` is ported,
except those of the applications §9.3 drops (calendar `E1`, credentials
`K1`, builds `B1`, dashboard panels `W1`: their monograms stay text).

- Engine (`phab-remarkup`): `${{{eval}}}`, `{nav}`, `{key}`,
  `@{config:...}`, `{icon}`, `:emoji:`, YouTube (when
  `remarkup.enable-embedded-youtube`), `{img}`, `{PHID-...}`, `H1`, `S1`,
  `rCALLSIGN`, `R1`, commits, `F1`/`{F1, size=full}` (images, video,
  audio, links), `{src}`, links to the install (`https://phab/D1`,
  Diffusion browse links), code blocks highlighted by syntect through
  `Config::highlighter` (console and invisible stay built in; mail stays
  plain). Tables from the PHP sources in `src/generated/` by
  `data/generate.py` (emoji, Font Awesome icons and colours, config keys,
  PHID types). Keys, emoji and eval were compared with PHP on 421
  documents (byte-exact); the 5000-document oracle still passes.
- Loading under policy (`phab_web::remarkup`): new crates
  `phab-app-files` (view policy, author, files attached to a visible
  revision, thumbnails of a visible file; URIs and preview sizes like
  PHP) and `phab-app-herald` (Herald rules: adapter application visible,
  object rules need their project/repository; spaces);
  `phab_app_differential::commit` (`withIdentifiers()`: scoped and bare
  hashes, ambiguity) and repository identifiers (ID, monogram, PHID,
  callsign, short name). `HRUL` is now a PHID type of the policy crate.
- Font Awesome 4.7 (font + CSS from webroot) is served in `phab.css`.

Left, on purpose or for later:

- File contents are still PHP routes: `/file/data/`, `/file/download/`,
  `/file/xform/` (thumbnails not made yet), `/file/imageproxy/` (`{img}`
  always goes through the proxy; PHP's cache of fetched images is not
  read). They move when Files is ported.
- `{src}` without a Searchfox tree, and `@{config:...}`, link to PHP
  pages (Diffusion, config UI); W13/W14 decide.
- `{PHID-...}` shows revisions, projects, users, repositories and files;
  other types stay as written (PHP would show them).
- Files attached to objects other than revisions don't count towards
  visibility (safe side). Commit rewrite hints (`♻`) are not shown.
  Links to the install don't add their objects to the mentioned PHIDs.
- HTML differs from PHP by design for the Phabricator rules (own
  classes, no hovercards/Javelin metadata); the generic rules stay
  byte-exact.

## W8, read Conduit (2026-11-17)

Shared pieces in `phab-conduit`: `search` (constraints with the Conduit
parameter types and PHP's errors, `strict` from form-encoded calls,
attachments, `IdOrder`, the response, `Clauses` for joins and
conditions) and `order` (`formatOrderClause()` and
`buildPagingClauseFromMultipleColumns()`, nullable columns included,
byte-for-byte PHP's SQL). PHP detail worth knowing: string-list and
checkbox fields take an empty list (no constraint); PHID, ID and
datasource fields refuse it. Valid constraint keys are the field keys
(`members`, `parents`), not `memberPHIDs`.

Shadow mode on the dev stack (all in `rust/parity/*.json`, routed in
`nginx/rust-routes.conf` and `PHAB_SHADOW_METHODS`):

| Method | Matched | Differed | Left to PHP |
|---|---|---|---|
| `user.search` | 30 | 0 | 2 |
| `project.search` | 34 | 0 | 3 |
| `diffusion.repository.search` | 22 | 0 | 2 |
| `differential.diff.search` | 15 | 0 | 1 |
| `edge.search` | 12 | 0 | 2 |
| `differential.revision.search` | 117 | 0 | 8 |
| `transaction.search` | 25 | 0 | 5 |
| `phid.query` | 8 | 0 | 1 |
| `phid.info` | 7 | 0 | 0 |
| `phid.lookup` | 7 | 0 | 2 |
| `diffusion.commit.search` | 38 | 0 | 6 |
| `differential.changeset.search` | 13 | 0 | 3 |
| `differential.querydiffs` | 11 | 0 | 0 |
| `differential.getrawdiff` | 11 | 0 | 0 |
| `differential.query` | 27 | 0 | 4 |
| `user.query` | 15 | 0 | 0 |
| `project.query` | 15 | 0 | 2 |
| `file.search` | 14 | 0 | 2 |
| `file.info` | 11 | 0 | 0 |
| `user.find` | 5 | 0 | 4 |
| `differential.getcommitpaths` | 9 | 0 | 4 |
| `repository.query` | 27 | 0 | 3 |
| `conduit.getcapabilities` | 3 | 0 | 0 |
| `differential.getalldiffs` | 7 | 0 | 2 |
| `differential.getdiff` | 20 | 0 | 2 |
| `differential.getrevisioncomments` | 8 | 0 | 1 |
| `differential.getrevision` | 8 | 0 | 4 |
| `diffusion.querycommits` | 18 | 0 | 2 |
| `differential.custom.revision.visibility` | 10 | 0 | 2 |
| `policy.query` | 10 | 0 | 4 |

Left to PHP on purpose: fulltext `query` and `relevance`, saved queries,
order vectors; `user.search` availability; `project.search` member and
watcher usernames; repository `uris`/`projects` constraints and
`uris`/`metrics` attachments; `edge.search` sources other than
revisions and commits, invalid cursors; cursors the viewer can't see
(PHP's policy exception). The dev data is small (one repository, no
subprojects or milestones); diff 8, which has no revision, was made
through PHP (`differential.createrawdiff`, `setdiffproperty`) to cover
`arc:onto` and `local:commits`.

`transaction.search` covers revisions (`objectIdentifier` as a `DREV`
PHID or `D123`, `objectType: "DREV"`): every Differential modular type's
Conduit type and fields (reviewer operations, inline diff/path/
suggestion, update and close commits), the core comment, create,
subscribers and project-edge fallbacks, comment versions (removed ones
withheld), `groupID`. Other object types, unknown or `null` constraints
and cursors on hidden transactions go to PHP. The dev database got an
edited comment (transaction 85), a removed one (87) and a suggestion
(comment 14), inserted by hand, to cover those paths.

`phid.*` (new crate `phab-app-phid`) gives handles of users, revisions,
diffs, projects and repositories under policy; `phid.lookup` takes
PHIDs, `D123`, `@user` and plain `#hashtag`s. Other types and names
(repositories' `rVCT`, tasks) go to PHP.

Integration tests against MySQL: `differential/tests/transaction_search.rs`
and `phid/tests/phid.rs`.

`diffusion.commit.search`: `ids`, `phids`, `repositories`, `authors`,
`statuses`, `unreachable`, `permanent` and `identifiers`, every order but
`relevance`, the fields and the `auditors` attachment. Commits with
audits, `responsible`, `auditors`, `ancestorsOf`, `query`, `subscribers`
and `projects` go to PHP. The dev repository rVCT got five hg commits
(committed in /repo/1 and discovered with `bin/repository discover`);
commit 3 was marked unreachable by hand. Tests:
`diffusion/tests/commit_search.rs`.

`differential.revision.search` now also takes `reviewerPHIDs` (resigned
reviewers don't count), `responsiblePHIDs` (PHP's union of authored and
reviewed, users expanded to their projects), `subscribers` (any) and
`projects` (all; projects with subprojects or milestones go to PHP, as
they also match descendants). Tests: `differential/tests/revision_search.rs`.

`differential.changeset.search`: `diffPHIDs`, `ids`, `phids`, both
orders, the fields. PHP fails ("data is not actually attached") on any
page holding a changeset of a diff without a revision, so those pages,
Subversion repositories and diffs with a source control path go to PHP.
Tests: `differential/tests/changeset_search.rs`.

`differential.querydiffs` (legacy, used by Lando and moz-phab): the
diffs with their changes, hunks (through `phab-diff`), properties and
authorship. Its integers are MySQL's strings, as the Lisk objects keep
them. Tests: `differential/tests/query_diffs.rs`.

`differential.getrawdiff`: `ArcanistBundle::toGitPatch()` for text
changes (`phab_diff::git_patch`: adds, deletes, renames, copies, mode
changes, hunks split with 5 lines of context, tab-terminated paths with
spaces). Binary and image files and multicopies go to PHP. Diff 9 was
made through PHP `differential.createrawdiff` with an add, a rename, a
mode change, a delete, a long hunk and missing final newlines.

`differential.query` (legacy) goes through the `revision.search` query:
`ids`, `phids`, `authors`, `reviewers`, `ccs`/`subscribers`,
`responsibleUsers` (not expanded to projects, unlike the search engine),
legacy `status` constants (accepted counts as closed with
`differential.close-on-accept`), `order` (by update by default),
`limit` and `offset` (counted before revisions without an active diff
are dropped). `commitHashes`, `branches`, `paths` and `none()` go to
PHP. Project and depends-on edges load in one query, as PHP's do: edges
created at the same second come in MySQL's order for that query.
Tests: `differential/tests/legacy_query.rs`.

`user.query` (legacy): users by name, email, real name, PHID and ID,
newest first, with limit and offset, as `user.whoami` describes them
(without the email) plus availability. PHP rebuilds an expired
availability cache from calendar events and writes it; Rust reads a
valid cache, treats users invited to nothing as available, and leaves
the others to PHP. Tests: `people/tests/query.rs`.

`project.query` (legacy) goes through the `project.search` query by
name: `ids`, exact `names`, `phids`, `slugs` (with the slug map),
`colors`, legacy `status` constants, materialized `members` and `limit`.
It declares no cursors, so PHP rejects `after`/`before` as undefined
parameters. `icons` (PHP passes an empty list to `withIcons()`) and
`offset` go to PHP. Tests: `project/tests/legacy_query.rs`.

`file.search` (in `phab-app-files`, which now depends on differential
for the attached objects): `authorPHIDs`, `explicit`, created dates,
`ids`, `phids`, both orders, the fields. Visibility follows
`PhabricatorFileQuery::loadPage()`: the file's policy, its author, an
attached revision or repository the viewer sees, or the original of a
thumbnail (which must be visible too). Other attached objects,
thumbnails of thumbnails and `name` (ngrams) go to PHP. Tests:
`files/tests/search.rs`. `file.info` (legacy) uses the same visibility,
finds deleted files too, and returns MySQL's strings. A file the viewer
can't see goes to PHP: `executeOne()` raises a policy exception.
`differential.getrawdiff` does the same for a hidden diff without a
revision; a diff of a hidden revision is not found, as in PHP.

`user.find` (deprecated) maps usernames to PHIDs, newest first; empty
or unusual alias lists go to PHP (`qsprintf()` throws on an empty list).
Tests: `people/tests/find.rs`.

`differential.getcommitpaths` lists the files of the revision's latest
diff (whatever that diff's policy). Hidden revisions (PHP's `executeOne()`
raises a policy exception) and revisions without a diff (PHP fails) go to
PHP. Tests: `differential/tests/query_diffs.rs`.

`repository.query` (frozen) runs `diffusion.repository.search`'s query
by ID by default (`getDefaultOrderVector()`), with the `order`, `limit`
and cursor parameters `newQueryForRequest()` adds; IDs are MySQL's
strings. `remoteURIs`, order vectors and remote URIs `PhutilURI` would
rewrite (passwords, queries, Git-style `user@host:path`) go to PHP. Dev
data gained repository 2 (git mirror, staging URI, a UUID). Tests: `diffusion/tests/legacy_query.rs`.

The full workspace suite passed on 2026-11-18 after `cargo clean` (the
disk had filled up; `rust/target` had reached 61G).

`differential.getrevision` names commits as their handles do, rewritten
ones with the `♻` hint (`DiffusionCommitHintQuery`); hidden or missing
commits go to PHP. Dev data: D6 has commits 1 and 2, D7 the unreachable
commit 3, rewritten to commit 4.

`diffusion.querycommits` uses `diffusion.commit.search`'s query by ID
(`getDefaultOrderVector()`), with the commit ref read as
`getCommitRef()` does: the `ref` detail's keys win, even null ones, and
the other details complete it. Commits without data get PHP's empty
record. A hidden `repositoryPHID`, and a page cut short while `names` are
mapped (PHP maps the extra row too), go to PHP. Dev data: commit 2 got
the newest date, so the ID and date orders differ.

`differential.custom.revision.visibility` (moz-extensions) reads as the
omnipotent user and returns only the revision ID and its state:
"public", "unprocessed" (the view policy still grants #secure-revision)
or "secure". Dev data: D50 (public) and D51 (a processed custom policy,
`PHID-PLCY-parityprocessed`), each with its own diff (950, 951).

`policy.query` (moz-extensions, `crates/apps/policy`) describes custom
policies in ID order, as MySQL reads them; global, project and user
policies, and more than the limit, go to PHP. Dev data:
`PHID-PLCY-aaaparity` sorts first by PHID but has the highest ID.

Subversion is not ported (only Git matters; Mercurial keeps its two
existing lines, the `default` branch and short hashes, for the dev
repository): `isSVN()` branches were removed.

Not done in W8: commit audits, `transaction.search`
for objects other than revisions, and the `differential.revision.search`
`query` (fulltext), `affectedPaths`, functions like `viewer()`, order
vectors and saved queries.

## Code style

The user asked for the Google Rust style guide
(https://google.github.io/styleguide/rustguide.html):

- `rustfmt.toml` sets `imports_granularity = "Module"` and friends, which
  need nightly rustfmt: format with `cargo +nightly fmt`; CI checks with
  nightly too.
- Call functions through their module (`loader::load_facts()`,
  `call::dispatch()`); import types unqualified.
- `lib.rs` only declares modules and re-exports; enums instead of bool
  parameters; named structs instead of tuples; `expect` over `unwrap`.
- `missing_docs` is on, and Clippy runs with `-D warnings`: document every
  public item, naming the PHP class or method it mirrors.
- PHP value semantics (truthiness, `%s` casts) live in `phab_core::php`.

Not done from the style review: `ApplicationPolicies` is still rebuilt
from the configuration three times per request (store it in `Context`),
and two policy-crate type changes that need a separate parity review:
`Viewer` as an enum (anonymous / user / omnipotent) and
`PolicySubject::space: Option<Option<Phid>>` as an enum.

## `feed.query_id` (done, shadowed)

`crates/apps/feed`: `story.rs` loads pages (`load_page`) and filters them
(`visible_stories`); `query_id.rs` has the parameters, the
`PhabricatorPolicyAwareQuery::execute()` loop and the cursor pager. The
design notes that were here are now in the code and its doc comments.

What is left to PHP (`MethodError::Unsupported`), so shadow traffic will
show how much the Rust side really answers:

- any page with a story about something other than a DREV, or with an
  XACT that isn't XACT-DREV (Mozilla feed has other objects, so expect
  many fallbacks until those object types are ported);
- `core:customfield` and mentioned-by edge transactions, when no other
  transaction of the story is visible;
- stories without an `objectPHID` (renderView() would fail and PHP skips
  them) and story data that isn't a dictionary;
- `view` html, html-summary or text when stories are returned;
- limits other than integers or integer strings, cursors other than
  digit strings or integers, non-string views.

Known gap: PHP calls `renderView()` on every story and skips the ones
that throw. Rust assumes rendering succeeds. Look for this in the shadow
diffs.

Tests: `crates/apps/feed/tests/query_id.rs` covers paging forwards and
backwards, string versus int limits, invalid cursors, ERR-UNKNOWN-TYPE,
fallbacks and overheating. `rust/parity/feed.json` has replay scenarios.
They need a PHP stack with feed data; they have not been run.

## BMO account searches (done, shadowed)

`crates/apps/people/src/{external_account,bugzilla}.rs`. Left to PHP: no
or several BMO provider configs, an account without identifiers, empty
lists, parameters that aren't lists of strings or integers. Accounts and
identifiers are visible to every logged-in user, so no policy filtering.

## Test databases

`quickstart.sql` is a 2019 dump. `TestDatabase` now also applies the `.sql`
autopatches missing from its `patch_status`, so tests and the schema
contract see the current schema (fixtures must fill the newer NOT NULL
columns, e.g. `differential_transaction_comment.attributes`,
`user_email.phid`).

## Running the whole stack (done 2026-11-13)

```sh
docker compose -f docker-compose.yml -f rust/docker-compose.rust.yml up -d --build phabricator.test
curl -x http://localhost:1090 http://phabricator.test/api/conduit.ping     # tinyproxy -> nginx -> Rust
curl -x http://localhost:1090 -H 'X-Phab-Skip-Rust: 1' http://phabricator.test/api/conduit.ping  # PHP
docker compose -f docker-compose.yml -f rust/docker-compose.rust.yml exec phabricator.test \
  wget -qO- http://phab-rust:8080/status                                   # shadow counters
```

The dev database starts empty. A test user `rusttest` with token
`api-rusttestrusttestrusttestrust` was inserted by SQL. With it,
`user.whoami`, `feed.query_id` and `bugzilla.account.search` matched PHP
in shadow mode (feed and bugzilla on empty data only).

Found while running it:

- MySQL 5.7 needed the `nofile` ulimit in `docker-compose.yml` (fixed).
- nginx resolves `fastcgi_pass phabricator:9000` once at startup. After
  the PHP container is recreated, nginx answers 502 until it restarts.
  This affects the PHP stack itself, not the Rust routes, and is not fixed.
- Non-JSON PHP answers were counted as shadow differences (fixed).
- `conduit.ping` answers each container's own host name, so PHP and Rust
  differ there by design.
- Next: seed revisions and feed stories (through PHP, e.g. with arc), then
  run `phab-replay` with `PHAB_REPLAY_TOKEN` set to the token above.

## How to build and test

```sh
cd rust
eval "$(scripts/test-mysql.sh)"   # MySQL 5.7 in Docker on 127.0.0.1:13306 (container phab-rust-test-mysql, still running)
export PHAB_TEST_REQUIRE_MYSQL=1
cargo +nightly fmt && cargo clippy --all-targets --all-features -- -D warnings && cargo test
scripts/test-nginx-routing.sh     # nginx + php-fpm + stub service
```

Gotchas found along the way:

- The file-writing tool decodes `\uXXXX` escapes inside content. Write
  expected JSON escapes through python with `chr(92)`.
- MySQL 5.7 in Docker needs `--ulimit nofile=262144:262144` (the script
  does it).
- Test fixtures must fill NOT NULL columns without defaults: `subtype` on
  project, `options` on differential_reviewer, `activeDiffPHID` on
  revisions, `isNewFile`/`lineNumber`/`lineLength`/`hasReplies` on comments.
- `pkill -f phab-server` kills the calling shell too; kill by PID.
- Scratch files outside the repo: `/tmp/e2e.sql` and `/tmp/e2econf` (an
  end-to-end namespace `phabe2e_*` in the test MySQL),
  `/tmp/arcanist` (clone of libphutil, useful for reading PHP helpers).

## Not done yet (beyond feed)

- `rust/Dockerfile` builds (checked 2026-11-13).
- Running shadow mode and `phab-replay rust/parity/feed.json` against a
  real stack, to see the fallback rate and any differences.
- The remaining Phase 1 methods: `*.search`, `feed.for_email.*`,
  `policy.query`, `differential.custom.revision.visibility` and others.
- Phases 2 to 7 of the plan.

## W9, transaction editor (started 2026-11-18)

Write parity: `rust/scripts/write-parity.py [--sides php,rust] [--show]
<token> rust/parity/writes/*.json`. For each scenario it dumps the
`phabricator_*` databases, runs the write on one side, records the rows it
added and removed, restores the databases it changed, and does the same on
the other side; then it compares the changes once PHIDs made by the run,
the current time, durations (also inside serialized Herald transcripts) and
transaction group IDs are normalized. The daemons are stopped meanwhile,
so queued tasks are compared too. `--sides php,php` matches on
`parity/writes/comments.json` (about 50 s per scenario).

A PHP comment on D1 (`differential.revision.edit`, `comment`) writes: the
revision row (`dateModified`), the transaction and its comment, a Herald
transcript (even when no rule matches), and the publish worker task
(`PhabricatorApplicationTransactionPublishWorker`, with the editor state:
mail recipients, feed PHIDs, Herald header). Plan: the Rust editor applies
transactions and Herald, then queues that same PHP worker, so mail, feed
and search indexing stay in PHP until W11 and W12.

The first write: `differential.revision.edit` with one `comment`
(`crates/apps/differential/src/edit.rs`). It plans the edit (every read
and check, Herald, the publish state) and only then writes, in one MySQL
transaction: the revision's `dateModified`, the transaction and comment,
the reviewer's `lastCommentDiffPHID`, the Herald transcript (byte for byte
PHP's, see `crates/apps/herald/tests/transcript.rs`), the rules' applied
state and saved header, and PHP's publish task. PHP's daemons publish the
task (checked: archived as a success, with its feed story and mail).
`crates/apps/herald/src/engine.rs` ports `HeraldEngine` for global rules
repeating on every edit, the `new-object`, `rule` and `projects` fields
and the `email.must-encrypt` action. Left to PHP: comments with remarkup
references or mentions, status changes, draft inline states, buildables,
project watchers and subprojects, other Herald rules, fields and effects.
Accepts and requests for changes (`accept` or `reject` as the defaults,
alone or with a comment) act for the actor and the project reviewers they
belong to (accepts leave out the reviewers who already accepted), and the review status
change they cause is a `differential.revision.status` transaction, as in
`updateReviewStatus()`; so is a stale status a comment fixes. Accepts PHP
refuses (closed, draft, own revision, already accepted), accepts by
non-reviewers and lists of reviewers go to PHP. `resign` only affects the
actor; the author's `plan-changes`, `abandon`, `request-review` and `reclaim` set
the status (abandoning a revision with a repository, which may queue merge
conflict checks, goes to PHP, as do drafts). "Request Review" adds the
`differential.revision.void` transaction which voids accepts (sticky ones
survive "Changes Planned") and rejections; its value is keyed by reviewer
row ID, as `mpull()` leaves it. Write parity on
`parity/writes/accept.json`: 3 the same, 2 left to PHP; on
`parity/writes/reject.json`: 2 the same, 2 left to PHP; on
`parity/writes/actions.json`: 8 the same, 3 left to PHP. Dev data: D51
is abandoned. Dev data: alice
reviews D7.

A new `title` needs `CAN_EDIT` (`storage::can_edit()`); an unchanged
title (no transaction, yet PHP saves and publishes) goes to PHP. Write
parity on `parity/writes/fields.json`: 4 the same, 1 left to PHP.

A comment subscribes its author when nothing else does
(`applyImplicitCC()`: a `core:subscribers` transaction first, and both
edges), and the users it `@mentions` who can see the revision and aren't
subscribed or implicitly subscribed (`buildSubscribeTransaction()`); the
two merge into one transaction (`combineTransactions()`, mentions first),
which comes before the comment when there are only mentions. Mentions are
found with `phab-remarkup` (not in code) and listed newest user first, the
`mention` stamp keyed by PHID. Subscribing others without `CAN_EDIT` makes
PHP throw (revisions have no `CAN_INTERACT`): left to PHP. Write parity on
`parity/writes/mentions.json`: 7 the same.

A comment referencing one revision the actor can see (`D123`, not itself)
adds the "mentions" edge (52) with a `core:edge` transaction before the
comment, then the inverse edit of the mentioned revision
(`applyInverseEdgeTransactions()`): edge 51, its `core:edge` transaction
of the same group, its `dateModified`, and its own publish task after the
revision's, with the parent's `mustEncrypt` and no Herald. References to
other objects (commits, files, tasks) and to several revisions go to PHP.
Write parity on `parity/writes/references.json`: 3 the same, 1 left to
PHP. Dev data: D50's edit policy is
"users". Write parity on `parity/writes/comments.json`: 8 the same, 3 left
to PHP (two hidden revisions, a mention), 0 different. Dev data: D50 is
authored by another user and has a subscriber. The method is not routed by
nginx yet.

A new `summary` or `testPlan` needs `CAN_EDIT` and writes the column with
a `differential.revision.summary` or `differential.revision.testplan`
transaction; an unchanged text goes to PHP. The users it newly mentions
(mentioned in the new text, not in the old one) are subscribed like a
comment's mentions, and so are the revisions it newly references (with
their inverse edits); `Depends on D2` (parent revisions) goes to PHP. A
subscription made of mentions only is written after the other
transactions, as PHP's IDs show. Write parity on
`parity/writes/text-fields.json`: 4 the same, 1 left to PHP; on every
`parity/writes/*.json`: 40 the same, 12 left to PHP, 0 different.

`reviewers.add`, `reviewers.remove` and `reviewers.set` with user and
project PHIDs or `blocking(PHID)` (`crates/apps/differential/src/edit/reviewers.rs`)
need `CAN_EDIT` and write a `differential.revision.reviewers`
transaction, its value the reviewer map in PHP's array order
(`generateNewValue()`: reviewers who stay keep their accept or rejection
unless they become blocking or stop being). Rows of removed reviewers are
deleted, changed ones updated, new ones inserted, and the status
transaction follows when the reviewers call for one. Mail state:
`applyOldRecipientLists()` appends who the edit took off the lists to
`mailToPHIDs` / `mailCCPHIDs` and to the `removed` stamp, not to the feed.
Left to PHP: names and other datasource functions, the author, unknown
users, hidden projects, edits without effect, reviewer edits with a
subscription. Write parity on `parity/writes/reviewers.json`: 9 the same,
2 left to PHP; on every `parity/writes/*.json`: 49 the same, 14 left
to PHP, 0 different.

`subscribers.add`, `.remove` and `.set` (users and projects) and
`projects.add`, `.remove` and `.set` (`edit/subscribers.rs`, `edit/tags.rs`,
`edit/lists.rs` for `getPHIDList()`): subscribing or unsubscribing others
needs `CAN_EDIT`, tags too. Subscriptions write `core:subscribers` with the
whole lists; `PhabricatorSubscriptionsEditor::save()` removes the
"unsubscribed" edge (23/24) of who it subscribes and adds one for who it
unsubscribes, the new edges of the revision numbered in that order. Tags
write `core:edge` (41, inverse 42 in the project database) in the slim
format PHP stores edge transactions in: the removed and the added PHIDs
(`getModernOldEdgeTransactionData()`). The mention edge transactions now
use it too: they used to write the whole lists, wrong once a revision had
mentioned something. Herald then sees the new tags (dropping
secure-revision drops `mustEncrypt`). Left to PHP: names, unknown users,
projects the actor can't see (PHP doesn't check: it tags them), subprojects
and milestones (`applyProjectConflictRules()`), projects with watchers,
edits without effect, subscriber edits with implicit subscriptions. Write
parity on `parity/writes/subscribers-projects.json`: 9 the same, 2 left to
PHP; `references.json` gained a revision which mentioned one before and a
revision mentioned before (5 the same, 1 left to PHP). On every
`parity/writes/*.json`: 60 the same, 16 left to PHP, 0 different.

"Depends on D123" in a new summary or test plan (`edit/dependencies.rs`,
a port of `DifferentialCustomFieldDependsOnParser` without regexes) adds the
"depends on" edge (5) with its `core:edge` transaction and the inverse edit
of the parent (edge 6, its own transaction and publish task), like a
mention, which the dependency comes before. The revisions a dependency
names are not mentioned (`addUnmentionablePHIDs()`); hidden ones are
neither. Mentions and dependencies share `Link` and `plan_link()`. Left to
PHP: several dependencies, cycles (PHP refuses them), reverts. Write parity
on `parity/writes/text-fields.json`: 7 the same, 2 left to PHP; on every
`parity/writes/*.json`: 63 the same, 17 left to PHP, 0 different.

Links now go to several revisions (`Link{edge_type, phid, removed, added,
targets}`): a comment mentioning D7 and D2, or "Depends on D7 and D6", writes
one `core:edge` transaction listing every added PHID, the new edges numbered
seq 0, 1, ... in the order of `DifferentialRevisionQuery` (updated, then ID),
and for each target its inverse transaction, `dateModified` and publish task
in that order. Revisions linked already are dropped. `parents.add`, `.remove`
and `.set`, and the same for `children` (`edit/stack.rs`), edit edges 5 and 6
with PHIDs (monograms go to PHP) and need `CAN_EDIT`: the transaction lists
the removed and the added PHIDs in the request's order, removed targets get an
inverse transaction from `[source]` to `[]`. Hidden revisions to add, the
revision itself and cycles go to PHP.

Comments, summaries and test plans are no longer filtered by a character
heuristic (any `:`, `#`, `{`, URL or digit went to PHP): the remarkup engine,
configured like the pages (`markup::engine_config()`, so self links such as
`http://phabricator.test/D2` count), lists the references, and only commits
(`rVCT…`) and files (`F1`, `{F1}`, which attach) go to PHP; projects, Herald
rules, Spaces and repositories are not mentionable. `T123` is plain text since
Maniphest was removed.

Files referenced in remarkup (`F1` or `{F1}`, outside quotes:
`PhabricatorEmbedFileRemarkupRule`'s attach intent) get the implicit
`core:file` transaction (`edit/files.rs`): old value `[]`, new value
`{"PHID-FILE-…":"reference"}` in order, metadata `attach.implicit` and the
group, and a `file_attachment` row (mode `reference`, the actor as attacher).
Files the old summary or test plan referenced already are dropped. Files the
revision has an attachment for already go to PHP. The files application
depends on Differential, so the editor finds visible files through a
`FileFinder` the files crate registers (`RevisionEdit::with_files()`); without
one (Differential's own tests) file references go to PHP.

Commits referenced in remarkup (`rVCT152e0f678058`, `R2:…`, bare hashes) get
the mention edge (`edit/commits.rs`): newest commit ID first
(`DiffusionCommitQuery`), the inverse edge in `phabricator_repository.edge`,
the inverse `core:edge` transaction in `phabricator_audit.audit_transaction`
(`PHID-XACT-CMIT-…`), no `dateModified` change, and a publish task with the
audit editor's state: mail to the author and the actor, the commit's
subscribers in CC, Diffusion stamps with the full-hash monogram, `custom`
`rawPatch` = base64(`N;`), `affectedFiles` null, `auditorPHIDs` []. Left to
PHP: commits with audit requests or a status other than `none` (the audit
editor would recompute it), commits which don't publish (importing or
herald-disabled repository, not on a permanent ref, not mostly imported),
non-Git repositories, commits whose projects have watchers, and a text
referencing both revisions and commits (the object query's order is unknown).
Linked objects' publish tasks carry the saved Herald header as PHP's
sub-editors load it: `null` when the object has no `herald_savedheader` row
(it was `"none"`; the dev revisions all have rows, so parity hadn't shown it).
The dev stack's Mercurial `rVCT` commits go to PHP (Git only); the Git
scenarios use commits 101–103 of `R2`, which `rust/scripts/seed-dev-git.sql`
adds (`seed-dev-stack.sh` loads it).

Explicit subscriber edits now merge with the comment's implied subscription
(`combineTransactions()` / `mergePHIDOrEdgeTransactions()`): one
`core:subscribers` transaction whose `+` is the mentions, the explicit
additions, then the actor, resolved by `getPHIDList()` (old kept by a set, the
set, the additions, less the removals). It stays first when it holds an
implicit CC, and sits at the explicit edit's place otherwise. Reviewer edits
combine with a subscription too: PHP plans the subscription from the
reviewers before the edit, so a mentioned future reviewer is still subscribed.
Scenarios: `parity/writes/combined.json` (12, all the same).

Several actions in one edit are ported (`Wanted.order`, `Actions`): PHP's
`sortTransactions()` keeps the request's order and moves only the comment
last, so the transactions are written and listed in that order (title then
summary, accept then title, subscribers then tags...). Left to PHP: stack
edits with other actions (their edge is written with the links), "Request
Review" with others (its void is written last), and reviews or author actions
with a reviewer edit (both change the reviewers). Scenarios:
`parity/writes/several.json` (13: 11 the same, 2 left to PHP).

Reverts in a summary or test plan ("Reverts D2", "Backs out commit abcdef",
`DifferentialCustomFieldRevertsParser`) are ported (`edit/reverts.rs`). The
hand-written parser of "Depends on" became a shared
`PhabricatorCustomFieldMonogramParser` (`edit/monograms.rs`) with the two
grammars. Reverted objects get edge 55 (inverse 56) and their inverse edit:
commits first, newest first, then revisions in `DifferentialRevisionQuery`
order; the revision itself and hidden ones are dropped. Reverted objects are
not then mentioned (a reverted commit's bare hash isn't a mention either).
The edge transactions come in PHP's order: dependencies, reverts, mentions.
Reverting a commit that has a revision is left to PHP (PHP reverts the
revision too). The keyword guard on summaries ("revert", "back", "undo")
is gone. Scenarios: `parity/writes/reverts.json` (14, all the same).

Merge conflict rechecks (moz-extensions' `RevisionMergeConflictWorker`) are
queued by the Rust editor (`edit/merge_checks.rs`): abandoning a revision,
or an edge of type 5/6 (parents, children, "Depends on"), queues a
`RevisionMergeConflictWorker` task (priority 3000, data `revisionPHID` and
`diffPHID`) for the revision and everything stacked above it that is open with
an active diff, newest first, when `merge.conflict.enabled` is on and the
revision's Git repository is listed. Linked revisions' sub-editors queue
theirs first; all come before the publish tasks. Before this, Rust only
guarded abandon and would have skipped the checks on stack edits. The dev
stack now enables the check for `R2`, and D1 lands in `R2`
(`seed-dev-git.sql`, `seed-dev-stack.sh`). Scenarios:
`parity/writes/merge-checks.json` (8, all the same).

Herald (H1–H3 of the roadmap):
- Fields (`edit/herald_fields.rs`), computed only when a rule reads them, as
  PHP's adapter returns them: title, summary, test plan (the edit's new
  text), author, author projects (materialized members, by name, keyed by
  project ID), reviewers (keyed by PHID), repository and its projects,
  `revision.status`, `cc`, `contentsource` (`conduit`),
  `herald.acting-user`, `always`, and the active diff's affected paths and
  content, added and removed lines (changesets in ID order, hunks joined
  by newlines, keyed by absolute path). Revisions have no Spaces here, so
  `space` is not a revision field.
- Conditions `is`/`!is` (PHP 8 `==`, numeric strings compared as numbers),
  `regexp`/`!regexp` and `regexp-pair` on PCRE2 itself
  (`phab_remarkup::preg::compile_php()`), modifiers `imsxUS`; `A`, `D`,
  `u`, invalid patterns and PCRE limit errors go to PHP
  (`Evaluation::unsupported`).
- Dev rules 3–8 (`rust/scripts/seed-dev-herald.sql`) read every field on
  every edit; rules 5, 7 and 8 fire on accepted revisions, empty test plans
  and dom/base paths. Rules are inserted only when Rust supports them, since
  one unsupported rule sends every edit to PHP.
- Inserting rules while write-parity runs shows up as a difference (the
  script restores its start snapshot): load rules between runs.
- Actions `subscribers.add` and `subscribers.remove` (`edit/herald_actions.rs`)
  log as `applySubscribe()` does (`do.standard.*`, `do.previously-unsubscribed`
  listing every unsubscriber, `do.autosubscribed`, `do.subscribed` keyed by
  PHID) against the revision as the edit leaves it. Their queued changes
  become the Herald editor's `core:subscribers` transaction, written after
  the transcript: author `PHID-APPS-PhabricatorHeraldApplication`, edit policy
  `no-one`, content source `herald`, metadata `herald:transcriptID` and the
  group. The publish task lists it and sees its effect. When both the edit
  and Herald add subscribers, their edges tie on date and number, and MySQL
  returns them by PHID descending (the `(src, type, dateCreated, seq)` index
  read backwards). Left to PHP: several targets in one action (the object
  query orders them), and adding subscribers when the edit unsubscribes
  someone. Other actions are not ported yet. Dev rules 9 and 10;
  scenarios `parity/writes/herald-actions.json` (10, all the same).
- Actions `differential.reviewers.add` and `.blocking` log as
  `applyReviewers()` (`do.authors`, `do.standard.no-effect` for reviewers
  with a stronger status, the standard target checks,
  `do.add-reviewers`/`do.add-blocking-reviewers`). Unlike subscriptions, the
  reviewer transactions they queue are not merged: each is its own Herald
  transaction whose old value is the reviewers before Herald (old values
  are read before any applies), applied in turn to the rows. A review
  status Herald's reviewers would change goes to PHP. Dev rules 11 and 12;
  `parity/writes/herald-actions.json` now has 21 scenarios, all the same.
- Actions `projects.add`/`projects.remove` (global rules only; merged into
  one `core:edge` Herald transaction whose metadata names `edge:type` first;
  new tags go through `tags::check_added()`), `email.other` (fills
  `heraldEmailPHIDs` in insertion order, logs `do.send`) and `nothing`
  (`do.nothing`). Herald scenarios: 31, all the same.
- Known timing case: "Herald subscribes dave with a comment on D50" differs
  only when the machine is loaded enough for PHP's main editor and its
  Herald editor to write their subscriber edges in different seconds (then
  the tie Rust reproduces doesn't happen). It matched 3 times out of 3 when
  re-run on a quiet machine.

Ported in parallel by three agents, cherry-picked onto rust-port, verified
with the full MySQL suite (752 tests) and shadow replay (0 differences):
audit.query, internal.commit.search, flag.query, remarkup.process (where the
pages' engine and a libphutil-only engine agree), the Harbormaster search and
query methods (not queryautotargets, which creates rows in PHP), and
feed.for_email.query/query_id/status/status_id. Shadowed methods must also be
in `nginx/rust-routes.conf`'s regex, or nginx never sends them to Rust. The
`remarkup` app crate depends on `phab-web` for the renderer (to move to a
shared crate).
- Personal rules (H5): loaded alongside global ones (object rules still go
  to PHP). A personal rule's author must be activated (`isUserActivated()`:
  not disabled, approved, email verified when
  `auth.require-email-verification`) or the rule result is `owner`, and
  must see the revision or it is `view-policy`, checked in PHP's order after
  `version` and `empty`. Actions check `supportsRuleType()`: the self
  actions (`subscribers.self.*`, `differential.reviewers.self.*`,
  `email.self`, which forces mail) only in personal rules, tags only in
  global ones, the others anything but personal; otherwise the effect is
  `applied: false` with PHP's raw `[do.standard.wrong-rule-type, type]`
  log. Dev rules 18–22; Herald scenarios: 37.
- The same timing case shows for tags: "Herald tags D50 while the edit tags
  it too" differs when PHP's two editors write a second apart (machine
  under load).
- Herald checks policies against the revision as the edit leaves it: a
  personal rule's author, and user targets of actions, are checked with
  `storage::visible_after_edit()`, which loads the policy facts and then sets
  "subscribed" and "reviewing" from the post-edit subscribers and reviewers
  (the secure-revision custom policy allows subscribers and reviewers).
  Checking the stored revision instead gave `view-policy` for dave right
  after an edit subscribed him (found by write parity).
- Drafts forbid Herald's mail actions (`email.other`, `email.self`); edits
  of drafts with such rules go to PHP.
- Repetition policies: `first` rules which applied to the revision before
  (`herald_ruleapplied`) get `already-applied` without evaluation; `change`
  rules which match again get `last-match` (a match without effects, which
  rule conditions read as not applying). Then, as `applyEffects()`: rows of
  every non-`first` rule are deleted, and `first`/`change` rules which acted,
  plus `change` rules which matched again, are inserted (INSERT IGNORE).
  Dev rules 23 and 24, with D7 pre-applied; Herald scenarios: 42.
- Herald actions on several targets: `loadStandardTargets()` dedupes them
  (`array_fuse()`) and loads them through `PhabricatorObjectQuery`, which
  groups PHIDs by type in the order types come and returns each type in its
  query's order: users newest first, projects by name. Logs and queued
  transactions follow that order. Dev rules 25 and 26; Herald scenarios: 45.
- Harbormaster pages (agent, merged): `/B<id>`, build, plan and list pages,
  unit results, the revision's Lint and Unit fields and warnings.
  `rust/scripts/seed-dev-harbormaster.php` seeds a plan, revisions D52/D53
  with buildables B1/B2 and builds 1/2 (lint, unit results, a log); its step
  creation needed custom field transactions (fixed).

## W7 login: security review list (2026-11-22)

Rust login is off unless `PHAB_RUST_LOGIN=1` (every login route answers 421,
`auth.logout` isn't registered). Not routed in nginx yet. Needs human review:

- phab-auth/src/session.rs: `SessionDigest::digest`, `anonymous_token`, `establish_session`,
  `upgrade_partial_session`, `logout_session`, `terminate_login_sessions`; `load_user_for_session` exposes `key_digest`
- phab-auth/src/csrf.rs: `CsrfSecret::for_logged_out`, `is_valid_token`
- phab-auth/src/oauth.rs: `client_state`, `is_valid_state` (constant time), `exchange_code`, `load_account`
- phab-auth/src/password.rs: `bcrypt_hash`, `bcrypt_cost`, `is_valid_account_password` (admins only)
- phab-auth/src/rate_limit.rs: `is_blocked`, `record`
- phab-auth/src/external_account.rs: `for_identifiers`, `for_user`, `save`
- phab-web/src/login/mod.rs: `Context::new`, `issue_anonymous_session`, `csrf`, `is_form_post`, `refuse_restricted_parameters`
- phab-web/src/login/request.rs: `rawurldecode`, `parse_cookies`, `cookie`, `remote_address` (last XFF hop),
  `cookie_domain` (Host parsing), `push_cookie`, `redirect`, `redirect_external`, `is_valid_local_uri`
- phab-web/src/login/provider.rs: `handle`, `bmo_login`, `continue_with_account`, `login_user`, `escape_html`,
  `password_login`, `admin_login`
- phab-web/src/login/finish.rs: `show_validate`, `show_finish`; logout.rs `handle`; start.rs `show`
- crates/apps/auth/src/lib.rs: `AuthLogout::execute`

Left to PHP: MFA (TOTP not ported), registration page, linking/refresh, failed password attempts,
`conduit.connect`/`conduit.getcertificate`. Open question: production `X-Forwarded-For` trust.

## 2026-11-23: verified batch

Merged and checked against PHP (write parity, shadow replay):
flag.edit/delete, project.create/edit, differential.creatediff/createrawdiff/setdiffproperty,
file.upload/allocate/uploadchunk/querychunks/download/uploadhash, user.edit/enable/disable,
policy.create, harbormaster.sendmessage/createartifact, 16 diffusion.* Git queries,
getcommitmessage/parsecommitmessage, portal.search; pages for Herald, dashboards/portals,
Diffusion (Git), settings; phab-worker with FeedPublisherWorker; W7 login (off).

Full write parity: 409 scenarios, 326 same, 83 left to PHP, 0 different (two same-second
timing cases pass alone). Workspace tests: 996 passed.

Open: `merge.conflict.status` (DifferentialMergeConflictStatusField) is missing from Rust's
revision.search / differential.query / getrevision since merge conflicts are enabled on the
dev stack; being ported. New write methods are not routed in nginx yet (need a location
without the 502/504 replay to PHP).

Routed to Rust (nginx write location, no 502/504 replay): flag.edit/delete, project.create/edit,
policy.create, user.edit/enable/disable, file.* writes, differential.creatediff/setdiffproperty.
Contract run: moz-phab 2.15.3 submit to R3 (FAB, `/var/repo/3`, created for contract runs)
gave identical diff rows from PHP (D954) and Rust (D955). Revision creation is refused by
PHP's Mozilla checks (alice has no BMO account; test plan required). Run moz-phab with an
isolated HOME (`.moz-phab-config`: self_auto_update False, report_to_sentry False) and
HTTP_ALLOWED=1 against http://phab-rust-1.tail153c3.ts.net/.

## W7 login, part 2: security review list (2026-11-23)

Still off unless `PHAB_RUST_LOGIN=1`; nothing routed in nginx. TOTP MFA on `/auth/finish/` and
the hisec prompt, BMO registration (`/auth/register/<key>/`), account link/refresh/confirmlink.
Needs human review (all under `rust/crates/`):
- phab-core/src/hash.rs `hmac_sha1_raw`
- phab-auth/src/totp.rs: `TotpSecret::new`, `key`, `code`, `window_contains`, `valid_timestep`
- phab-auth/src/rate_limit.rs `TRY_FACTOR`
- phab-auth/src/mfa.rs: `is_answered`, `is_reused`, `is_high_security`, `load_factors`,
  `load_challenges`, `TokenKey::digest`, `attach_response_tokens`, `wait_reason`, `response`,
  `plan`, `insert_challenge`, `update_challenge`, `execute`
- phab-auth/src/register.rs: `is_valid_username`, `is_valid_address`, `username_exists`,
  `email_exists`, `create`, `write_approval_mail`
- phab-auth/src/external_account.rs: `for_secret`, `user_has_account`, `save_on`
- phab-web/src/login/mod.rs: `is_form_post`, `validate_csrf`; finish.rs `show_finish`
- phab-web/src/login/link.rs: `logged_in_context`, `show_link`, `load_linkable_account`,
  `registration_key_matches`, `show_confirm`
- phab-web/src/login/provider.rs: `handle` (logged-in callers), `link_account`,
  `set_account_key_and_continue`; register.rs `handle`; viewer.rs `WebUser::from_headers`
Not yet compared with live PHP (rows matched by reading PHP; TOTP codes checked against PHP 8.4).

## Settings actions: security review list (2026-11-23)

Behind the `phab_ui=rust` opt-in cookie (like every Rust page), not behind `PHAB_RUST_LOGIN`:
Conduit API token generate/view/terminate, session terminate/downgrade, email add/delete/
verify/make-primary (with TOTP hisec), External Editor panel. Review (under `rust/crates/`):
- phab-auth/src/conduit_token.rs: `load_live`, `load_live_for_object`, `create_standard`, `touch`, `terminate`
- phab-auth/src/session_actions.rs: `terminate`, `exit_high_security`
- phab-auth/src/email.rs: `load`, `verification_link`, `removal_has_side_effects`, `lock_user`,
  `reload`, `is_add_rate_limited`, `add`, `remove`, `save_primary_flag`, `make_primary`,
  `send_verification`, `revoke_password_reset_links`, `queue_mail`
- phab-auth/src/rate_limit.rs `record_on`; user_log.rs `insert_on`
- phab-web/src/settings/dialog.rs: `is_form_post`, `require_csrf`, `require_high_security`
- phab-web/src/settings/tokens.rs: `token_owner` (bot/admin authorization), `load_token`,
  `generate`, `view` (shows the secret), `terminate_all`, `terminate`, `terminate_tokens`
- phab-web/src/settings/sessions.rs: `terminate`, `downgrade`; emails.rs `new_address`,
  `delete_address`, `verify_address`, `primary_address`
- phab-web/src/viewer.rs `session_user` (exposes the CSRF secret to the MFA engine);
  login/request.rs `passthrough_parameters`

## 2026-11-24: final verification against PHP

Same dev-stack snapshot on both sides, PHP's daemons stopped:
- Conduit writes (full regression): 368 same, 128 left to PHP, 0 different.
- New Conduit + editor writes (conduit2, editor2): 33 same, 50 left to PHP, 0 different.
- Web form writes: 72 + settings 16 same, 0 different after harness fixes (59 + 7 left to PHP).
- Workers: publish/feed/mail 42 same (26 to PHP); search 45; Harbormaster 37; Git import and
  publish 31 (1 to PHP); update-after-commit 4 (1 to PHP); 0 different.
- Read replay (shadow): 75 methods, 0 differences.
- Workspace tests: 1445 passed, 0 failed (private tmpfs MySQL on :13399).
- Pages (`scripts/page-compare.py`): same data; presentation differs (no advanced search
  forms, ISO dates, no remarkup toolbar, no calendar panel). Feed, profile and notification
  pages omit commit and buildable stories with a "not shown here yet" notice linking to PHP.
Intermittent: same-second edge ordering in two-editor writes (createrevision with a tag,
accept D7, a Harbormaster target); they pass when re-run alone.

## 2026-11-25: the three WIP branches merged

Merged from `fabrique-wip/commit-audits`, `feed-herald-transactions` and
`dashboard-home-favorites`:
- `diffusion.commit.edit` (comments, auditors, accept and concern, subscribers,
  projects), routed to Rust with `diffusion.uri.edit` and `diffusion.updatecoverage`.
  `diffusion.findsymbols` is shadowed (13 calls, 0 differences).
- Feed: commit, build, project and application policy stories render, so the
  "not shown here yet" notice no longer shows on the dev stack.
- Herald disable confirmation, test console form and webhook lists; revision comment
  raw, quote, edit and remove pages (their saves still go to PHP).
- Dashboard console, portal list and items, menu configure routes, panel and portal
  edit forms, panel and dashboard archive dialogs.

Fixed while comparing: `mfa` is not a Harbormaster edit type (PHP's MFA extension is
disabled); archiving an object the viewer can see but not edit goes to PHP (its policy
dialog); the project member scenarios' SQL (MySQL 1046) and the dashboard scenarios'
PHIDs. The Diffusion scenarios need `rust/scripts/seed-dev-git.sql` loaded.

Verified: workspace tests 1494 passed, 0 failed; fmt and clippy clean; nginx routing
test passes. Write parity: commit edits 14 same / 5 to PHP, Diffusion writes 16 / 9,
Harbormaster edits 17 / 4, project member forms 7 / 4, dashboard forms 7 / 10, all 0
different. Inventory: Conduit 28 Rust, 76 shadowed, 13 ported not routed, 3 not ported;
web routes 52 Rust, 64 partial, 20 ported not routed, 242 not ported.

### What is left

- Close-on-commit (`DiffusionUpdateObjectAfterCommitWorker`'s close and the commit
  message edits): the missing pieces are listed in
  `rust/bins/phab-worker/src/handlers/update_after_commit.rs`.
- Saving the forms whose pages are ported: Herald rules and test console, comment
  edit and removal, dashboard edits beyond names and archiving.
- Routing the 13 ported write methods (`differential.revision.edit`, the frozen
  Differential writes, `createinline`, the Harbormaster messaging and edit methods):
  waits for moz-phab, Lando and CI contract runs.
- 3 Conduit methods (`conduit.connect`, `conduit.getcertificate`,
  `reviewhelper.request`) and 242 web routes, mostly Diffusion (33), Auth (30, behind
  the W7 review), Transactions, People, Files, Dashboard, Config and Project.
- `phd` still runs the task classes phab-worker doesn't take.
- User decisions: the W7, MFA and settings security review; the demo date.
- W15 (removing PHP): only when asked.

## 2026-11-25 (later): Differential and Herald web pages

One agent at a time from here (three in parallel overloaded the disk).
- Diff forms: `/differential/diff/create/`, `/differential/revision/update/N/` and the
  attach form for existing revisions; `differential.createrawdiff` stores `viewPolicy`,
  refusing policies which exclude the actor as PHP does. Left to PHP: file uploads
  (multipart), creating a revision from a diff, whitespace-only update comments.
- Revision pages: close explanation, inline comment list, affected paths; the inline
  editor's hide/show/done/delete/undelete/refdelete/cancel/draft; saving comment edits
  and removals (plain comments by their author); comment quotes routed. Left to PHP:
  new, reply, edit and save of inlines (PHP's editor HTML), `/differential/preview/`.
- Herald: `HeraldRuleEditor`, the rule editor (plain HTML form posting PHP's rule
  JSON), the disable post, the test console's dry run, the webhook page, test requests
  about the webhook, the HMAC key. Left to PHP: object rules, other adapters, unported
  fields and actions, the webhook edit form.

Verified against PHP, 0 different: diff forms and revision edit 17 same / 17 to PHP,
`creatediff.json` 30 / 6, inline editor and comments 32 / 4, Herald web writes (run as
admin) 18 / 9, Herald actions (Conduit) 48 same; nginx routing 163 ok; page comparison
shows only the known presentation gaps. Workspace tests: 1519 passed.

Bugs the comparisons caught: diffs no one may see were accepted; the attach form didn't
subscribe the actor nor mark the default diff (`core.default`); Herald edits upgraded
`configVersion` (PHP reloads the rule first); dry runs skipped already-applied rules.

## 2026-11-28: AI change review (Bug 2091563)

- `differential.revision.search` returns `fields.aiChange` (none, pending, approved,
  lapsed); `differential.revision.edit` takes `ai-change.request` and
  `ai-change.approve` (with PHP's checks, combined with accept too); the revision page
  shows the AI change box and the "I checked the AI change" checkbox, whose comment form
  post is ported. `feed.for_email.*` sends the Bugzilla key as a header (Bug 2096675).
- Left to PHP: refused requests and approvals (PHP's error messages), approvals by
  daemons, two AI change transactions in one edit or with update/close/buildables, the
  mail of these edits, unusual stored values.
- Herald's diff fields now use the revision's highest-ID diff, as PHP's
  `needActiveDiffs()`; `activeDiffPHID` differs only when a revision has a newer diff
  than its active one.
- The dev seed (`seed-dev-ai-change.sql`) had stored PHIDs as MySQL binary JSON and
  properties in MySQL's JSON spacing; both are fixed, and the older diff is on D52.

Verified against PHP, 0 different: Conduit writes 412 same / 236 to PHP before the seed
fix, then the 46 seed-affected scenarios same or to PHP; web writes 104 / 94, then the
15 likewise; Herald web writes (admin) 18 / 9; workers 55 / 14; AI change writes 6 / 22,
web 2 / 3; shadow replay 0 differed. Workspace tests: 1548 passed.

## 2026-11-28 (later): routing what is verified

- Web (opt-in users): the diff forms (create, update, attach), the Herald rule editor,
  new rules, webhook test and key, project members/watchers/silence/subproject warning,
  dashboard and panel archiving, panel and portal renaming, build commands: 17 routes,
  now "partial" (what Rust doesn't port is replayed against PHP with its body).
- Conduit: `differential.createinline`, the legacy `close`, `createcomment`,
  `createrevision`, `updaterevision`, and `harbormaster.build.edit`, `buildable.edit`,
  `step.edit`, `createartifact`, `queryautotargets`, `sendmessage`. The Harbormaster
  ones have no CI client on the dev stack: write parity only.
- Not routed: `differential.revision.edit` (moz-phab contract below) and the W7 login.
- Inventory: Conduit 39 Rust / 76 shadowed / 2 ported not routed / 3 not ported; web
  55 Rust / 84 partial / 10 ported not routed (all W7) / 229 not ported. nginx routing
  test: 181 ok.
- `scripts/client-parity.py` + `parity/clients/moz-phab.json`: real moz-phab 2.26
  submits on both sides. moz-phab 2.26 talks urllib3 directly (no proxy), so the client
  gets a `sitecustomize.py` resolving only the stack's name (which also stops its Sentry
  reports). Result: rows identical, but Rust handed every `differential.revision.edit`
  of moz-phab to PHP ("creations PHP refuses", "several actions") and
  `differential.setdiffproperty` `local:commits` too ("values with floats"); porting
  these call shapes is under way.

## 2026-11-28 (evening): moz-phab through Rust

- Ported moz-phab's call shapes: `setdiffproperty` `local:commits` with integral float
  times (PHP 8.4 writes `1795176000.0` as `1795176000`), creations with `parents.add`
  last (stacks), updates with `request-review` (both voids, `draft.broadcast`, and the
  author's promotion of a draft: `promotion.source`, first broadcast).
- `parity/writes/mozphab.json` (admin, after `scripts/seed-dev-mozphab.sql`): 9 same /
  2 to PHP (no test plan; a fractional time). `actions.json`: 8 / 3. moz-phab contract
  (`client-parity.py`): 4 / 4 the same, Rust answering every call but the refused one.
- `differential.revision.edit` is now routed (Conduit 40 Rust / 76 shadowed / 1 ported
  not routed). No Lando contract run yet.
- Still to PHP for moz-phab: WIP submits (`plan-changes` with an update or creation),
  creations by non-admins with a bug ID (checked against BMO), mentions or "Depends on"
  in new revisions' texts.

## 2026-11-28 (night): BMO bug checks and --wip

- `differential.revision.edit` checks non-administrators' bug IDs with BMO
  (`/rest/phabbugz/check_bug/{bug}/{bmo id}`) as `DifferentialBugzillaBugIDValidator`
  does, proceeding only on `result` 1; everything else goes to PHP before writing.
- moz-phab `--wip`: `plan-changes` on creation (after `update` and `parents.add`) and
  with a new diff; "Request Review" of a revision planned before it ever broadcast.
- Dev stack: a fake BMO (`rust/docker/fake-bmo/`, service `fake-bmo`, alias
  `bmo.test`), BMO accounts for alice and bob (`seed-dev-bmo.sql`), more moz-phab
  revisions (`seed-dev-mozphab.sql`), and an API token for carol (no BMO account).
- Verified against PHP: `mozphab.json` (admin) 16 same / 3 to PHP; `mozphab-users.json`
  (alice) 7 / 4; `mozphab-no-bmo.json` (carol) 1 / 1; `stack.json`, `actions.json`,
  `merge-checks.json` 21 / 10; moz-phab contract 9 / 9 the same (two are expected
  refusals: stacks can't pass `--test-plan`), Rust answering every call but those.
- PHP itself is time-dependent when a new revision is stacked on a parent: the merge
  conflict checks of the stack are ordered by `dateModified DESC, id DESC`, so a sub-edit
  of the parent landing in a later second puts the parent first. Rust matches PHP when
  the edit fits in one second; a rare DIFFERENT on those two scenarios is that tie.
- Question for production: the dev stack requires test plans (the PHP default), so every
  moz-phab stack submit is refused there; production presumably sets
  `differential.require-test-plan-field` to false.

## 2026-11-29: mentions in new revisions, the revision list queries

- `differential.revision.edit` writes mentions in new revisions' texts as PHP does.
  Commit references, "Depends on" and embedded files in new revisions still go to PHP.
- `/differential/query/{active,authored,all,action-not-accepted}/` are Rust pages
  (routed for opt-in users); saved queries and query actions go to PHP.
- `/differential/preview/` and the inline editor's rendering operations stay with PHP;
  the inventory says what blocks them.
- Verified: `mozphab.json` (admin) 19 same / 6 to PHP / 1 DIFFERENT, the known
  same-second tie of merge checks (same on 2 of 3 reruns alone); `mentions.json`,
  `references.json`, `create.json`, `stack.json` 23 / 32; nginx routing 183 ok; pages:
  the new queries render in Rust with the known gaps (no advanced search form).
  `phab-app-differential` and `phab-web` tests: 475 passed.
- A reboot during the merge left the 13 files it touched empty in the main checkout
  (restored from git), and nginx restarted with the empty `rust-web.conf`, serving every
  page from PHP until it was reloaded. tinyproxy didn't restart either.

## 2026-11-29 (later): Diffusion and Transactions read pages

- Rust pages (opt-in users): `/diffusion/commit/` and its builtin queries (with audit
  buckets), `/diffusion/identity/` and identity views, `/diffusion/lint/`,
  `/diffusion/external/`, `/transactions/{old|new}/` for policy transactions (custom
  policy rules), `/transactions/editengine/` and each engine's form list.
- Left to PHP: `/transactions/showolder/` (PHP's full timeline markup) and the edit engine
  form view (every field of the engine); saved queries, filters and dialog variants.
- Verified: page comparison shows the same data, with the known gap (no search or filter
  forms; the lint page also lacks the empty table's headers); nginx routing 196 ok.

## 2026-11-29 (night): People and Files

- Rust pages (routed for opt-in users): `/people/commits/{id}/`, `/people/logs/` (admins)
  and `/people/logs/{id}/`, `/file/transforms/{id}/`. Page comparison: same data, known
  gaps (ISO dates, no search form, profile menu).
- Ported, NOT routed (security review): the People admin dialogs
  (`crates/phab-web/src/people_admin.rs`): disable, disapprove and empower write through
  the user editor; approve, rename and edit-profile posts go to PHP. Checks to review:
  admin-only pages (`require_admin`), "Can Disable Users" (`require_disable_capability`,
  repeated in `crates/apps/people/src/editor.rs`), self-disable and self-demotion
  refusals, CSRF/workflow through `web_edit::check_form_post`, and `require_no_mfa`
  (421 when the session is in high security or the viewer has an MFA factor). Web-write
  parity (`parity/web-writes/people-admin.json`, admin session): 13 same / 6 to PHP.
- Fix: transactions of the omnipotent actor (disapprove) get the "no one" edit policy,
  as `populateTransaction()` gives them (`phab_db::editor::insert_transaction_as`).
- Inventory: web 56 Rust / 95 partial / 16 ported not routed / 211 not ported.

## 2026-11-29 (early morning): Harbormaster forms, project archive and lock

- Rust (opt-in users): build log fragments (`/harbormaster/log/render/`, PHP's Ajax JSON
  byte for byte, logs with "Show More"/"Follow Log" rows left to PHP) and log downloads
  (the same redirect to the archived file); buildable commands, plan disable and
  behaviors, the "Run Plan" dialog (running a plan on a buildable stays PHP), step
  deletion; project archive/activate and lock (`project.can.lock`).
- Verified against PHP (admin session): `harbormaster-forms.json` and
  `project-archive.json` 20 same / 8 to PHP; `harbormaster.json`, `project-members.json`,
  `projects.json` (alice) 14 / 22; 0 different. Routing 215 ok.
- Inventory: web 56 Rust / 104 partial / 16 ported not routed (W7 login and People admin,
  both for the security review) / 202 not ported.

## 2026-11-29 (morning): relationships, handles, hovercards

- Rust (opt-in users): the "Edit Parent/Child Revisions" dialogs (`/search/rel/`) and
  their revision selector (`/search/source/`, exact for an empty query; searches go to
  PHP), `/search/handle/` for users, projects and revisions, and `/search/hovercard/`
  for users and revisions (PHP's JSON with Javelin metadata and Celerity resources, read
  from PHP's `resources/celerity/map.php`; `PHAB_CELERITY_MAP`).
- New `scripts/ajax-compare.py` replays JSON endpoints against both sides
  (`parity/ajax/*.json`).
- Fix: revision reviewers are read in ID order, as `loadReviewers()` does (they came in
  MySQL's order before).
- Verified: relationships web writes (alice) 6 same / 6 to PHP; hovercards and selectors
  10 same / 6 to PHP; read replay 0 differed; reviewers/accept/Herald actions 59 / 4 / 1
  (the one: a same-second ordering, same when rerun alone twice); routing 223 ok;
  Differential and web tests 504 passed.
- Inventory: web 56 Rust / 108 partial / 16 ported not routed / 198 not ported.

## 2026-11-29 (late morning): the profile menu engine

- One engine (`crates/phab-web/src/profile_menu/`) for the home, favorites, portal and
  project menus: item pages (`view/`), configure lists, and hiding, pinning and
  reordering items, written as `PhabricatorProfileMenuEditor` writes them. The item
  forms (`edit/`, `new/`, `builtin/`) and unported item types stay with PHP.
- Fix: the home menu shows no "There is nothing here." on an item page; PHP's home engine
  adds its upload target to every item's content.
- Verified: `menu-items.json` + `dashboards.json` (admin) 27 same / 11 to PHP,
  `menu-items-alice.json` 7 same; pages: the same data with the known gaps; routing
  236 ok; phab-web, dashboard and conduit tests 366 passed.
- Inventory: web 57 Rust / 127 partial / 16 ported not routed (W7 login and People admin)
  / 178 not ported.

## 2026-11-29 (afternoon): more phd task classes in phab-worker

- New handlers: `RevisionMergeConflictWorker` (Mozilla's merge check, Git in the working
  copy, objects in a temporary directory), `ReviewHelperAutoRequestWorker` (POST to
  `reviewhelper.url`), `HeraldWebhookWorker` (signed requests, locks, backoff, request
  rows), `HarbormasterLogWorker` (line map, gzip chunks, archive file in MySQL storage),
  `PhabricatorRepositoryIdentityChangeWorker`. `FileDeletionWorker` stays with PHP (the
  destruction engine isn't ported).
- Dev stack: `fake-http` service records outbound requests; `worker-parity.py
  --fake-http phabricator-fake-http-1 rust/parity/workers/*.json` compares them too.
- Verified: the new worker scenarios 53 same / 2 to PHP; `--harbormaster --publish 20
  --update-after-commit` 54 / 9 / 1, the one a build log's `duration` (seconds; PHP took
  1, Rust 0), and `--harbormaster` alone again 37 same.
- Deployment note: `PHAB_WORKER_CLASSES` defaults to every ported class, so a deployed
  `phab-worker` now also sends Review Helper and webhook requests; list the classes
  explicitly while `phd` still runs.

## 2026-12-01: remote pulls and the pull daemon

- `phab-worker repository update` fetches Git repositories from http(s) and git://
  remotes (Passphrase passwords in the URI as PHP does), with fetch rules and regexp
  branch filters; `phab-worker pull-daemon` schedules updates as
  `PhabricatorRepositoryPullLocalDaemon` does (rust/DEPLOY.md "5b": split repositories
  between it and `phd`). SSH remotes, mirrors, hosted and shallow repositories go to PHP.
- Fix: a failed remote command's status message is PHP's `CommandException` text
  (`Command failed with error #N!`, the command with `********` for the URI, STDOUT,
  STDERR, summarized and with credentials censored), not Git's stderr alone.
- Verified against PHP (origin served over HTTP from the PHP container, Rust side in a
  one-off container with `/var/repo` writable): the 5 remote updates the same, and the
  32 existing repository scenarios 31 same / 1 to PHP. Diffusion and worker tests: 205
  passed.
- Builds and tests now go through sccache (`RUSTC_WRAPPER=sccache CARGO_INCREMENTAL=0`).

## 2026-12-01 (later): Jujutsu

- `RUST_PORT_JJ.md` says what moz-phab sends from jj working copies (the Git calls, with
  `creationMethod` `moz-phab-jj`, 12-character base revisions, and for new revisions the
  commit ID from before moz-phab added the "Differential Revision:" line), how PHP stores
  it, and a ranked list of what Fabrique could do for jj users (two items need the
  user's decision: a key for jj change IDs in `local:commits`, a Rust-only lookup by
  change ID).
- The Rust revision page shows the "Commits" section (local commits, as PHP), and, as a
  Fabrique-only line, which tool and working copy submitted the diff.
- `client-parity.py --jj` runs the moz-phab contract in a colocated jj working copy;
  spinner statuses printed mid-line are now normalized out of the compared output.
- Verified: `mozphab-jj.json` (admin) 10 same; jj contract 9 / 9 the same (the stack is
  the expected refusal); web tests 300 passed; revision pages unchanged in the page
  comparison.

## 2026-12-01 (evening): Files

- Rust pages (opt-in users): thumbnails PHP made already (`/file/xform/`), the hexdump,
  image, void and source document engines (`/file/document/`, Ajax byte for byte), the
  Referenced Files list, the icon picker (its Ajax answer byte for byte); and, routed
  after parity, uploads (form, drag and drop, the upload dialog's answer), renaming and
  alt text (`/file/edit/`), deleting (a Rust `PhabricatorFileEditor`, which queues
  `FileDeletionWorker`). Left to PHP: new thumbnails (GD bytes), lightbox comments,
  attach/detach posts (the object's own editor), compose and the image proxy.
- Fixes: the upload dialog's answer gives file IDs as strings (read back through Lisk);
  a location regex with `{4}` broke `nginx -t` (now quoted; agents must run the routing
  test whenever they touch rust/nginx/).
- Verified: `files.json` web writes (admin) 12 same / 7 to PHP; Ajax (files, hovercards,
  relationship sources) 17 same / 15 to PHP; pages match; routing 249 ok.
- Inventory: web 57 Rust / 136 partial / 18 ported not routed / 167 not ported.

## 2026-12-01 (night): notifications, flags, saved queries, settings, Review Helper

- Rust (opt-in users, routed after parity): the notification menu's JSON (revision
  stories rendered exactly; others 421) and marking notifications read; flagging and
  removing flags; saving, renaming, deleting and pinning saved queries of Rust's search
  engines; the settings calls PHP pages make (a preference, the time zone, setup
  issues); Review Helper requests and feedback; the subscriber dialog of a transaction.
  Left to PHP: muting, builtin query deletion and reordering, dashboard editing.
- Fixes found by the comparison:
  - a global saved query alice can see but not edit raises PHP's policy exception
    (left to PHP), not a 404;
  - PHP's web requests reset an option its validator refuses to the default
    (`PhabricatorInvalidConfigSetupCheck`): a `reviewhelper.url` that isn't a
    fetchable https URL, or set without an auth key, means "not configured"
    (`WebState::check_service_uris()`, off only in tests);
  - subscriber lists show users under `getFullName()`, "bob (Bob)".
- Verified: Ajax (notifications, settings, Review Helper) 6 same / 6 to PHP; web writes
  (alice) notifications 3/1, flags 4/3, Review Helper 3/1, saved queries 7/3, settings
  5/2, (admin) saved queries 3; pages match; routing 263 ok.
- Inventory: web 57 Rust / 151 partial / 18 ported not routed / 152 not ported.

## 2026-12-02: the trigger daemon and the garbage collectors

- `phab-worker garbage collect --collector <key>` (PHP's 25 collectors, their SQL,
  batches and `phd.garbage-collection` retentions), the destruction engine for files,
  sent mail and external requests, `FileDeletionWorker` (MySQL and local disk storage,
  files without transforms), and `phab-worker trigger-daemon` (triggers, garbage
  collection, Calendar's reminder check) under PHP's global locks (`trigger()`,
  `gc(collector=...)`, `calendar.notify()`), so PHP's and Rust's daemons never run the
  same phase. Bulk jobs stay with PHP. rust/AGENTS.md "Replacing phd" and rust/DEPLOY.md
  5c/5d say what each daemon becomes; never `phd start`/`restart` while phab-worker runs
  (they free every task lease).
- `worker-parity.py`: both sides' setups share one `UNIX_TIMESTAMP()` (`SET timestamp`)
  and start from the snapshot of the databases they write (same auto-increment IDs);
  garbage scenarios compare and restore the daemon log tables.
- Verified against PHP: garbage collectors and file deletion 30 same / 4 to PHP;
  workspace tests 1690 passed (the agent's run).

## 2026-12-02 (later): Diffusion pages and repository management

- Rust pages (opt-in users): the clone dialog, the refs table, repository lint, document
  engines (hexdump, void, image Ajax), the inline diff's redirects, URI pages, push and
  pull logs (while empty, as at Mozilla), the path typeahead and validation of PHP forms
  (Ajax byte for byte); and, routed after parity, activating, publishing, updating,
  the dangerous/enormous protections and delete instructions of observed repositories,
  and disabling or editing their URIs. Left to PHP: hosted repositories, builtin URIs,
  new URIs, credentials, the commit and identity edit forms, commit inline comments,
  symbols.
- Fix: Diffusion's redirects (canonical repository paths, commits, the inline diff, the
  external commit page) are absolute, as `AphrontRedirectResponse` makes them.
- Verified: `diffusion-services.json` 5 same / 4 to PHP; `diffusion-admin.json` (admin)
  14 / 8; pages match (known search-form gap); routing 278 ok; web tests pass.
- Inventory: web 61 Rust / 166 partial / 18 ported not routed / 133 not ported.

## 2026-12-02 (evening): commit, identity and dashboard forms

- Rust (opt-in users, routed after parity): the commit edit form (auditors, tags,
  subscribers through `diffusion.commit.edit`), assigning identities (a new Rust identity
  editor, `repository:identity:assign`), editing dashboards (name, icon, layout), adding,
  removing and moving their panels, and the tabs of tab panels. Left to PHP: the commit
  comment form, panel rendering (PHP's markup), dashboard install workflows.
- Fixes found by the comparison: the commit editor's mail stamp `via` comes from the
  content source (it said `conduit` for web edits); a tab added to a tab panel keeps
  PHP's string panel ID (`getID()` of a loaded panel). `web-write-parity.py` normalizes
  the random keys of dashboard panels and tabs; `commit-edit.json` inserted audit
  requests with a NULL `auditReasons` (now `[]`), which crashed the run.
- Verified (alice): commit edits 7 same / 2 to PHP, identities 4 / 3, dashboards 15 / 5;
  routing 282 ok.
- Inventory: web 61 Rust / 171 partial / 18 ported not routed / 128 not ported.

## 2026-12-02 (night): menu item forms and form configurations

- Rust (opt-in users, routed after parity): the item forms of the home, favorites,
  portal and project menus (new, builtin and stored items of the simple types, through a
  Rust menu item editor), and managing edit engine forms (the edit form, the toggles,
  saving builtins, form and field order, locks, through a Rust form configuration
  editor). Left to PHP: other item types, field defaults, subtypes, policy changes.
- Fix found by the comparison: transactions whose posted value is the one the form
  started with get `core.default` (`setIsDefaultTransaction()`), in both new editors.
- Verified: menu item forms (admin) 16 same / 5 to PHP, (alice) 6 same; form
  configurations (admin) 19 / 6; routing 286 ok; web tests pass.
- Inventory: web 61 Rust / 191 partial / 18 ported not routed / 108 not ported.

## 2026-12-02: two page styles

- The Rust pages come in two styles, per user (`phab_style` cookie,
  `crates/phab-web/src/style.rs`): **Phabricator**, the default, draws a page as PHP
  does (PHP's markup, classes, `core.pkg.css`, Javelin, main menu and crumbs), and
  **modern** keeps the Rust templates. `/rust-ui/style/modern` and
  `/rust-ui/style/phabricator` switch (303 back to a local `next=`).
- A page without a Phabricator-style rendering answers 421 in the default style, so
  users see PHP's page: the middleware hands over every page built on the modern
  layout, for `GET`/`HEAD` and for forms refused with a 4xx (other form answers may
  follow a write and keep the modern look).
- Tests: the cookie, the switch (redirect, cookie attributes, open redirects), the
  fallback; the existing page tests ask for the modern style.
- `crates/phab-web/src/phui/`: PHP's views for the Phabricator style, rendered in
  PHP's order so the Javelin metadata and node IDs match (`phutil_tag()`,
  `javelin_tag()`, `AphrontTagView`, icons, buttons, action lists, crumbs, headers,
  object boxes and lists, search forms with tokenizers) and the page chrome
  (`PhabricatorStandardPageView`: favicons from PHP's immutable cache, Celerity
  resources, the main menu with notifications, search, favorites and account menus,
  the side navigation, the Javelin initializers, PHP's response headers).
- Converted: `/differential/` and its five builtin queries (`revision_list.rs`),
  byte-identical to PHP (CSRF tokens aside) for alice on a copy of the development
  database. Left to PHP in that style: query strings, more than a page of results,
  pinned queries, the new user view, administrators (setup issues in the menu),
  unverified addresses, read-only mode, custom logos/favicons/fonts/footers, and
  favicons, notification counts or profile images PHP hasn't cached.
- Fixes found by the comparison, in both styles: the revision lists sort newest
  first (the search engine's first builtin order), not by update; the favorites menu
  shows every builtin quick-create form whose application the viewer can use (PHP
  doesn't check the create capability there).
- Still falling back in the default style (modern-only): every other page, including
  the revision page, people, projects, feed, the home page and the system pages.
- `scripts/page-compare.py --style phabricator <phsid>` compares the converted pages
  byte for byte.

## 2026-12-02 (later): more pages in the Phabricator style, and the Fabrique brand

- Every page Rust draws shows a Fabrique logo and name (`assets/fabrique.svg`, served
  under `/rsrc-rust/`) instead of Phabricator's: in the Phabricator style with PHP's
  markup for a custom logo (the menu keeps its layout), in the modern header too. PHP's
  pages keep Phabricator's, so users can tell which side drew a page.
  `page-compare.py --style phabricator` replaces the `phabricator-main-menu-brand` link
  of both pages with the same placeholder before comparing.
- Converted (PHP's page byte for byte for alice on a copy of the development database,
  CSRF tokens and the brand aside): the people list and its builtin queries
  (`/people/`, `active`, `all`), the project list and its builtin queries (`/project/`,
  `joined`, `watching`, `active`, `all`), on a search page now shared with the revision
  list (`search_page.rs`); a project's members and watchers (`/project/members/<id>/`,
  with the project's profile menu, curtain and policy panel); the project profile
  (`/project/profile/<id>/`) when its recent activity holds only project creation
  stories (`feed_builder.rs`, PHP's `PhabricatorFeedBuilder`), which is the case of the
  31 imported reviewer projects.
- Left to PHP in that style: query strings, more than a page of results, pinned or
  saved queries, administrators, profile images PHP hasn't cached, subprojects,
  milestones, projects in spaces or with details or subtypes, join or view policies
  other than "All Users", feed stories other than project creations (revision and
  commit stories need each transaction's title, whose discarded handle renders number
  the metadata), `/project/view/<id>/` and `/tag/<slug>/` (the menu's default item,
  "Manage" on the stack), user profiles, the feed, the home page and the revision page.

## 2026-12-02 (evening): the feed and user profiles in the Phabricator style

- Revision stories in `feed_builder.rs`: the story's primary transaction is a new diff,
  a comment, inline comments, a review action (accept, request changes, plan changes,
  abandon, close, commandeer, reclaim, reopen, resign), a status change, the creation, a
  subscriber change or the Bugzilla bug field. `DifferentialTransaction::getTitleForFeed()`
  renders the author and the revision before it hands the title to the modular type (or
  `PhabricatorApplicationTransaction`), so those discarded links take metadata IDs too;
  inline comments use its own title and render them once. Stories show the revision's
  projects as tags and their comments as bodies.
- Comments in feed: `PhabricatorMarkupEngine::summarize()`, then Rust's Remarkup engine
  with a new `phui_tags` option: mentions render as PHP's `PHUITagView` (with a grey dot
  for disabled users), and `restore()` numbers their hovercards in the order PHP renders
  them (storage order: a nested reply's mention comes first). PHP renders the comments of
  every story the query loads (the pager's extra row, stories hidden from feed) before
  anything else, so their mentions take the first metadata IDs. Comments naming objects
  that exist (PHP draws tags with hovercards), code blocks (Pygments), images, icons,
  embeds, `B`/`E`/`K`/`W` objects (rules Rust lacks), or users who are away or
  unverified go to PHP.
- `/feed/`, `/feed/query/all/`, `/feed/query/projects/` (`feed_search.rs`), with their
  `?after=` pages: the search form's date controls (`AphrontFormDateControl`) and the
  cursor pager are in `phui`. `/project/profile/<id>/` shows the same stories.
- `/p/<user>/` (`people_profile.rs`): the people profile menu's builtin items, the header
  (image, edit link for the user, status tag), the details (since, roles, availability,
  Mozilla's review queue), recent activity, projects and the calendar's three days.
- Fix found by the comparison: `PHUIObjectItemListView` renders its tail buttons before
  its items, which matters for the metadata of the items' icons.
- Checked byte for byte against PHP as alice on a copy of the development database: the
  first four pages of `/feed/` and its two builtin queries, the 33 project profiles that
  render, and 86 of the 92 user profiles (the others go to PHP: commit stories of the
  seeded users, the administrator).
- Left to PHP in that style: commit, buildable, application and other stories, `?before=`
  pages and other query strings, overheated queries, profiles of administrators, bots,
  mailing lists and unverified users, blurbs, users who are away or invited to events,
  custom people menu items and the revision page.
- `/` and `/home/` (`home_page.rs`): the home menu (stored and builtin items, with the
  tooltips of applications and links and the `rel` of external links, now also on project
  menus) and the builtin home page, `PHUIHomeView`: its three dashboard panels rendered as
  `PhabricatorDashboardPanelRenderingEngine` does (the `active` revision groups that have
  revisions as headed lists, rendered at once when there is only one; the five newest active
  repositories; the 40 newest stories with a "View All Results" tail), in PHP's order (the
  panels' queries and result lists first, their boxes, whose metadata renders before their
  content, then), and the global upload target (`global-drag-and-drop`, with the Files
  application's default view policy and the chunk threshold of the storage engines).
- Not ported: the revision page (`/D<id>`) still goes to PHP in the Phabricator style.

## 2026-12-02 (night): the revision page in the Phabricator style

- `/D<id>` (`crates/phab-web/src/revision_view/`): `DifferentialRevisionViewController`
  as PHP renders it, in its order (the security warning, the curtain's action list, the
  contents box and the comment textarea IDs first; then the paths panel, crumbs, main
  column, curtain, footer, header and chrome): the formation view with the paths panel
  (`DifferentialFileTreeEngine`), the header (bug link, status tag, policy), the author,
  the curtain (actions with their submenus, Mozilla's "New Changes", subscriptions, mute,
  flag; tags, referenced files and subscribers), the details (reviewers with their status
  icons, group reviewers, the Bugzilla bug, summary, test plan), the diff detail box, the
  timeline, the revision contents (table of contents with `ArcanistDiffVectorTree`, the
  update history), the changesets' placeholders (`DifferentialChangesetListView`: PHP
  loads their content through `/differential/changeset/`, which `changeset_ajax.rs`
  answers) and the comment form with its actions (accept, request changes, commandeer;
  reviewers, tags and subscribers with their tokens) and remarkup control.
- The timeline (`timeline.rs`): hidden transactions, inline comments grouped with their
  comment, display groups by action strength, titles which render (and discard) handle
  links as PHP's `getTitle()` does, Herald transcript links, change details links,
  comment menus, inline comment summaries. Inline comments on older diffs move to the
  shown diff's file (`PhabricatorInlineCommentAdjustmentEngine`, `adjust.rs`), their lines
  through `DifferentialLineAdjustmentMap`: maps come from PHP's cache (`diffadjust.v1`),
  or are known without it (same old file: empty; several hunks: none); the others go to
  PHP, which builds and caches them.
- Remarkup in the Phabricator style: `{icon}` renders as `PHUIIconView` (its metadata
  numbered when PHP restores it), mentions in the timeline carry the revision as context.
  Review Helper's frontmatter labels render their icon as PHP marks the block up: PHP's
  markup cache keeps the metadata IDs of that first render, so the page shows the cached
  IDs (`cache_markupcache`) and numbers none, or numbers them when PHP hasn't cached the
  comment. Navigation sequences (same caching, and a rendering Rust doesn't share) and
  Pygments code blocks go to PHP.
- Checked byte for byte against PHP as alice on a copy of the development database, after
  PHP rendered the pages (its markup and line map caches): 37 of the 50 Mozilla revisions
  (D9112–D9161). The others go to PHP: 12 with code blocks (Pygments) or navigation
  sequences in comments, 1 with a draft comment of alice's. The older dev revisions go to
  PHP: repositories (D1, D54, D9101–D9111), custom policies (D2, D3, D6, D7, D51–D53),
  policy exceptions of the visibility check (D4, D5), the reviewers' warning (D50).
- Left to PHP in that style: query strings (other diffs, `?vs=`), `/D<id>/new/`, viewers
  who are the author or a reviewer (or member of a reviewing project), revisions with a
  repository, stacks, drafts and revisions not broadcasting, buildables, local commits,
  large diffs, moved, copied and generated files, AI changes and uplift requests, flags,
  referenced files, subscribers other than a few users, the paths panel shown, comments the
  viewer wrote earlier in a long timeline (hidden events), more than 100 transactions,
  deleted comments, and transaction types whose titles aren't ported (custom fields,
  buildables, legacy actions, commits, edges other than projects).
- `page-compare.py --style phabricator` lists the 37 revisions.

## 2026-12-03: the revision page in the Phabricator style for every viewer

- Authors, reviewers and members of reviewing projects (`revision_view/comment.rs`): the
  comment actions `isActionAvailable()` offers them, in the edit engine's order ("Foist
  Upon"; plan changes, request review, close, reopen, abandon; accept, reclaim, request
  changes, commandeer, resign), with `differential.allow-self-accept`,
  `always-allow-abandon`, `always-allow-close`, `allow-reopen` and `sticky-accept`; the
  reviewers they have authority over (`loadReviewerAuthority()`, highlighted); "Automatically
  Subscribed" for the author and active reviewers; their comments' "Edit Comment" and "Remove
  Comment" items; the events before their latest comment hidden behind "Show Older Changes"
  (`buildEvents()` with hiding); the form's `draft.version` and their draft's text. Accepting
  for other reviewers (checkboxes) and drafts with actions or attachments go to PHP.
- Comments' code blocks and navigation sequences (`remarkup.rs`, `CachedMarkup`): PHP keeps a
  comment's marked up blocks in `cache_markupcache`; Rust's engine highlights code blocks with
  the code PHP's Pygments produced there (by language and code) and replaces its navigation
  sequences with PHP's cached ones, whose views keep the metadata IDs of the render which
  filled the cache. Comments PHP hasn't cached go to PHP.
- Revisions in a Git repository: the diff detail's repository and branch (`arc:onto`), the
  history's base commit (a full hash Diffusion knows links to it: PHP's), the changesets'
  Diffusion paths (`showPathURI`, `showDirectoryURI`) and symbol lookups
  (`repository-crossreference`); symbol languages or sources, other open revisions affecting
  the same files (`loadOtherRevisions()`) and diffs of another repository go to PHP.
- Custom policies ("Custom Policy" in the header); without `CAN_EDIT` the edit actions are
  disabled workflows and only the review actions are offered. With a custom view policy,
  reviewers who can't see the revision go to PHP. The reviewers' warning of revisions which
  need review (no reviewers, all disabled, all resigned).
- `?id=<diff>`: an older diff (selected in the history, kept by "Download Raw Diff"); the
  reviewers' statuses and the actions stay the latest diff's. `?vs=` and other parameters go
  to PHP.
- Fixes found by the comparison: the comment textarea starts with PHP's newline (the earlier
  check normalised whitespace and missed it), the files at a diff's root show `./`, empty
  timelines draw one spacer and empty tables "No data available.", "Unmute Notifications" and
  "Remove Comment" are `action-item-red`, and revisions not broadcasting read
  `draft.broadcast` (not `wasBroadcast`).
- Checked byte for byte (CSRF tokens and brand aside) on a copy of the development database,
  against PHP served from the same copy, as alice, emilio, valentin, mayankleoboy1, gsvelto and
  florian: all 50 Mozilla revisions D9112–D9161 for each of them, the 86 older diffs of those
  (`?id=`) for alice, emilio and valentin, and of the older development revisions D50, D9102,
  D9103, D9111 for everyone and D51 for alice (the others see PHP's "You Shall Not Pass" for
  D1–D7 and D51–D54). Left to PHP among them: D1 and D2 (stacks), D3 and D6 (Mozilla's AI
  change box), D7 (an object reference in the summary), D52 and D53 (buildables), D54 and
  D9101 (drafts), D9104 (not broadcasting), D4 and D5 (PHP refuses alice).
- `page-compare.py --style phabricator --viewer-pages <name> <phsid>` checks the revision
  pages as another viewer (`VIEWER_PAGES`); `test_page_compare.py` tests its arguments.

## 2026-12-03 (evening): aligned with upstream PHP after two merges

`rust-port` merged mozilla-conduit/phabricator master (576d800c06) and, ahead of its landing,
mozilla-conduit/phabricator#166 (Bug 2077950: Subversion, repository hosting and Passphrase
removed). Fabrique now does what the new PHP does, and nothing PHP no longer does.

- Removed with Bug 2077950, from Rust too (no fallback: the routes are gone, nginx sends them
  to PHP, whose repository default controller or 404 answers): the push and pull logs
  (`/diffusion/pushlog/`, `/diffusion/pulllog/`, `diffusion/logs.rs`), the dangerous and
  enormous changes dialogs (`edit/dangerous/`, `edit/enormous/`) with their actions and
  properties on the Basics panel, the repository home's "View Pull Logs", the push policy
  (`diffusion.push` of `diffusion.repository.search` and of the repositories' policy subjects,
  "Pushable By", the default policies of the Policies panel's icon), the filesize and touched
  paths limits (the Limits panel's icon follows `limit.copy`), URI credentials (the URI page's
  property and actions, the credential the URI editor cleared or copied to the repository),
  `hosting-enabled` (the URI editor no longer writes it, `repository.query` answers
  `isHosted: false`, and the pages, Diffusion and the pull engine no longer leave such
  repositories to PHP), builtin URIs (`PhabricatorRepositoryURIQuery` ignores their rows:
  unknown URIs, 404s on the pages), the read and read/write I/O types, the special case of Git
  clients (PHP no longer serves repositories: they get the pages), Git LFS pointers (shown as
  files), the VCS Password settings panel, the Herald commit hook adapters,
  `DiffusionPullEventGarbageCollector`, Passphrase (its application, policy rule and `K1`
  references, which both engines leave as text; the HTTP passwords of the pull engine; the
  credential of HTTP build steps, `custom.credential`, "authenticated" step descriptions),
  Subversion's names and special cases, and the `diffusion.allow-http-auth`,
  `diffusion.allow-git-lfs`, `diffusion.ssh-host`, `diffusion.ssh-port` and `log.ssh.*`
  options. The catalogs (`conduit.json`, `applications.json`, `options.json`) and
  phab-remarkup's generated tables were regenerated from the new PHP; the schema contract no
  longer names the retired tables. `PORT_INVENTORY.md`: 6 routes fewer (372).
- Web writes measured against the new PHP:
  - EditEngine forms (`readValueFromSubmit()`): PHP reads a field missing from the post as its
    HTTP type's default, null for a policy (its save then fails: the 500s of "rename build plan
    1, posting the name only" and "rename webhook 1 only"), null for a text or select field (a
    validation error: "make webhook 1 a firehose, posting only the status") and an empty list
    for a tokenizer (the object's tags or subscribers removed). PHP did so before the merge too
    (the edit engine didn't change): the Rust webhook and build plan forms assumed a missing
    field kept its value. They now leave such posts to PHP (`web_edit::check_kept_fields()`),
    and their own forms post the policies, tags and subscribers as they are.
  - Archiving and activating a space: the old value is the column as MySQL gives it, a string
    (`"0"`), as PHP stores it; Rust wrote an integer (older than the merge).
  - "admin reorders portal 901's menu": noise (a draft row of a revision rewritten by a
    concurrent page view on PHP's side).
  - The shadow replay's `ccs` order of `differential.query`: not caused by the merge (seen
    before it; no code it touches changed). The subscribers involved have edges with the same
    `dateCreated` and `seq`, whose order MySQL doesn't define; direct calls to both sides
    agree, only the shadow comparison shows it.
- Upstream master: changesets link the `http://` and `https://` URLs of their source lines
  (#179, `DifferentialSourceLinkifier`): the Phabricator style reads PHP's parse cache, whose
  version is 16 now (older caches go to PHP, which renders them again with the links); the
  modern style links them too (`source_link.rs`, PHP's test cases and more cases checked
  against PHP), after marking the changed runs. AI change summaries may be 32768 bytes long
  (#176). #181 (dark mode colors) and the review helper's feedback color change PHP's CSS and
  Celerity map only, which Rust reads from PHP's tree.
- Found while checking #179 on real data: every parse cache PHP stores gives the first line of
  a hunk a string number (the offset as MySQL gives it), which the changeset Ajax refused as
  "an unusual parse cache", so it handed every real changeset to PHP. It reads them now.
- Checked against the new PHP on a copy of the development database (PHP from the
  `phabricator-phabricator` image on the app volume, read-only, nginx with `rust/nginx`, the
  Rust service, a proxy, on their own network): web writes 287 same, 237 left to PHP, 0
  different (admin's session, alice's for the `-alice` corpora); Conduit writes of the
  corpora this touches (`diffusion`, `harbormaster-edits`, `ai-change`, `policies`) 38 same,
  53 left to PHP, 0 different; Ajax 30 same, 30 left to PHP; shadow replay of every
  `rust/parity/*.json` without differences but the `ccs` order above (`repository.search` and
  `conduit.query` match again); page compare in the Phabricator style 91 same, 5 PHP's, 0
  different; the changesets of the Mozilla revisions with URLs in their source, after PHP
  rendered them: 26 identical, 14 left to PHP (inline comments, not rendered); workers:
  garbage collectors 23 same, 2 left to PHP, 1 different (a daemon log event which turned 7
  days old between the two runs), Harbormaster's build and target workers 37 same.

## 2026-12-04: closing revisions on landing

`DiffusionUpdateObjectAfterCommitWorker` runs in `phab-worker`: the revision a landed Git
commit names is closed as `DifferentialDiffExtractionEngine::updateRevisionWithCommit()` closes
it, so W13 no longer leaves close-on-commit to PHP.

- The commit's diff (`newDiffFromCommit()`, `crates/apps/diffusion/src/extraction.rs`): the
  unattached diff an earlier attempt made is reused (T10968); otherwise
  `diffusion.rawdiffquery`'s temporary file (attached to the repository), arcanist's parser,
  the first parent as base, the binary files of the changes (Bug 2095239: each side a temporary
  file, its PHID, size and MIME type in the metadata, then attached to the diff without its
  TTL), the diff and its changesets without an editor (`creationMethod` `commit`, the commit's
  epoch and monogram, the acting PHID as author), and `local:commits`. Everything is built
  before anything is written; the files are stored one after the other, so a file with the
  content of an earlier one shares its storage as PHP's does.
- `isDiffChangedBeforeCommit()` against the revision's diff with the highest ID: the paths,
  the binary files (`diffusion.filecontentquery` of the commit, a temporary file until the
  first change; a file the commit deleted counts as a change) and the changes with three lines
  of context rebuilt into the old and new files; `changedPriorToCommitURI` names the new diff's
  ID once it is saved. Contents PHP compares as numbers (`!=`) are left to PHP.
- `loadConcerningBuilds()` (not strict): the builds of the automatic buildables of that diff
  whose plan's "Warn When Landing" isn't "never" ("complete" never warns here, "building" only
  for running builds) and which haven't passed.
- The editor (`crates/apps/differential/src/edit/close_by_commit.rs`), as the omnipotent
  viewer acting as the committer's or author's identity (its user, else itself) or Diffusion,
  with a daemon content source: `differential.revision.wrong`, `differential.builds.wrong`
  (`wrong.builds`, set before the line counts), the update (`isCommitUpdate`, `commitPHIDs`;
  no review requested again, no void; no effect on a closed revision), the inline state it
  expands, the "has commit" edge with the commit's inverse edit and publish task, and the close
  (`isCommitClose`, `revisionMatchData`, `commitPHID`, without validation). Herald reads the
  unsaved diff's changesets. Updates now write `local:commits` hashes as `qsprintf()` does (a
  missing tree is an empty hash), which other updates left to PHP.
- Left to PHP: drafts (their first broadcast), `differential.close-on-accept`, revisions
  without diffs and commits without their data (PHP fails), Git failures, output large enough
  to be chunked, images and other storage engines, commits with audits, and what the editor
  leaves to PHP.
- `parity/workers/update-after-commit.json`: 19 scenarios on D1 and D2 (needing review,
  accepted, changes planned, published or abandoned already, a draft; diffs the commit's matches
  or not; the commit's unattached diff; builds warning when landing; inline comments marked
  done in a draft; acting as alice or Diffusion; binary files added, changed, compared equal
  and different). Its binary scenarios need `/var/repo/2-binary`
  (`scripts/seed-dev-git-repo.sh /var/repo/2-binary --binary`). Checked against PHP on a copy
  of the development database (PHP from the `phabricator-phabricator` image on the app volume,
  `phab-worker` in the `phabricator-phab-rust` image, both on copies of the seeded working
  copies): 16 same, 3 left to PHP (the draft, a commit Git doesn't have, an object which isn't
  a revision), 0 different. Found by the comparison: the temporary file of a binary compared
  with the revision's shares the storage of the diff's file of the same content, so the files
  are stored one after the other rather than planned against the database as it was.

## 2026-12-04 (later): the remaining user-facing web writes

- **Mute** (`/subscriptions/mute/<phid>/`, `crates/phab-web/src/mute.rs`): the dialog (modern
  style) and the post, a hidden `core:edge` transaction of `PhabricatorMutedByEdgeType` (68)
  through the revision editor (`edit/mute.rs`, a new `Action::Mute`): the edge and its inverse
  (67) in the user database, no inverse transaction (PHP records none for users), Herald, the
  saved revision, and the publish task with `mailMutedPHIDs` as the edit leaves them. Other
  objects, hidden revisions and workflow requests go to PHP.
- **Custom policies** (`/policy/edit/...`, `policy_edit.rs`): the dialog as a modern page (the
  rules as the JSON PHP's rule editor posts, `default`) and the post, a `PHID-PLCY` row stored as
  `policy.create` stores it (`phab_app_policy::create::create()`, now shared), answered with
  PHP's `AphrontAjaxResponse` for the Rust page and for the workflow posts of PHP's policy
  controls alike. Revisions (an object the viewer sees, or the type), projects and users, with
  the rules Mozilla uses (users, any/all projects, administrators, reviewers, subscribers,
  project members; the dev stack's policies use projects, subscribers and reviewers). The lunar
  phase, `select:project` (which saves the viewer's favorite projects), other types and what PHP
  refuses go to PHP.
- Forms which take custom policies now: the revision edit form, and `differential.revision.edit`,
  change the view and edit policies (`edit/policies.rs`: `core:view-policy` and
  `core:edit-policy` between the reviewers and the tags, `CAN_EDIT` required, the actor must keep
  the capability under the new policy as `requireCapabilityWithForcedPolicy()` checks; object
  policies, policies which don't exist, changes with subscriber or reviewer edits (PHP's rule
  hints) and new view policies which would scramble attached files' secrets go to PHP);
  `differential.createrawdiff` and the diff form take a custom view policy (checked by the policy
  filter on the new diff); the space form keeps a space's custom policies.
- **Saved query order and builtin queries** (`saved_queries.rs`): the engines of Rust's pages
  share one list of their builtin queries (`search_engines.rs`, `getBuiltinQueryNames()` of a
  logged-in viewer, the administrators' approval queue apart), which the search pages read too.
  `/search/order/<engine>/` saves every query of `loadAllNamedQueries()` again with its new
  sequence and stores the builtin queries without rows as global rows, for any viewer, as PHP
  does; `/search/delete/key/<key>/<engine>/` stores a builtin query as a disabled global row, for
  administrators; `/search/default/` pins builtin queries without rows too. Found while testing:
  Mozilla's revision keys (`action-with-needs-changes`, `action-not-accepted`) are longer than
  `queryKey` (`text12`), so PHP fails, under `STRICT_ALL_TABLES`, when it stores them (ordering
  Differential's queries, disabling those two by key) after saving the queries before them:
  left to PHP.
- **Space creation** (`/spaces/create/`, `/spaces/edit/`): the form with the application's
  default policies, and the post creating the space (`spaces:name`, `core:view-policy`,
  `core:edit-policy`, `spaces:default` for the first space) for viewers with "Can Create Spaces".
- **Not ported: commit inline comments** (`/diffusion/inline/edit/<phid>/`): the Ajax editor of
  PHP's commit page, which the Rust commit page doesn't have. Its operations which answer with
  the editor's or the comment's markup can't be answered exactly, and the others would need
  `DiffusionDiffInlineCommentQuery`'s context cache, audit inline rows and the commit's draft
  engine for drafts only the commit comment form (left to PHP) publishes; Mozilla audits no
  commits (the dev stack has no audit comment).
- Parity scenarios (to run against PHP, the `-alice` files with alice's session, the others
  with admin's): `parity/web-writes/mute{,-alice}.json`, `policy-edit{,-alice}.json`,
  `revision-edit-policies{,-alice}.json`, `saved-query-order{,-alice}.json`,
  `spaces-create{,-alice}.json`, and the Conduit `parity/writes/revision-policies.json`.
  Not run against PHP yet.
- Routed already, so changed by this work once merged (verify first): the revision edit form
  (policy changes), `differential.revision.edit` (`view`, `edit`), `differential.createrawdiff`
  and the diff form (custom view policies), `/search/default/` (builtin queries without rows).
- Inventory: web 63 Rust / 200 partial / 29 ported not routed / 80 not ported.

The "What is left" list of 2026-11-25 is out of date: close-on-commit is done (2026-12-04);
mute, custom policies, saved query order and builtin query removal and space creation are done
(above); Herald rules, comment edits and dashboard edits are partly ported since (their rows in
`rust/PORT_INVENTORY.md` say what each leaves to PHP). Left, besides routing what is ported and
those partial rows: commit inline comments and the commit comment form, the 3 Conduit methods (`conduit.connect`, `conduit.getcertificate`,
`reviewhelper.request`), the admin and auth pages (behind the W7 review), and the user decisions
(W7/MFA/settings review, the demo date, W15).

## 2026-12-04 (evening): verified on the dev stack and routed

- Close-on-commit against PHP on the dev stack (`/var/repo/2-binary` built with
  `seed-dev-git-repo.sh --binary`): `update-after-commit.json` and `--update-after-commit` 20
  same, 4 left to PHP, 0 different. Conduit writes touching diffs (`creatediff`, `mozphab`,
  `mozphab-jj`, `stack`), after the `local:commits` change of `update.rs`: 75 same, 16 left
  to PHP, 0 different.
- The forms above against PHP: admin's session (`mute`, `policy-edit`,
  `revision-edit-policies`, `saved-query-order`, `spaces-create`, `spaces`,
  `harbormaster-edit-forms`, `herald-webhook-forms`, `people-admin`, `revision-edit`) 61 same,
  55 left to PHP, 0 different; alice's (the `-alice` files) 23 same, 30 left to PHP, 0
  different; Conduit (`revision-policies`, `policies`, `fields`, `creatediff`) 57 same, 13
  left to PHP, 0 different.
- Routed (`rust/nginx/rust-web.conf`, checks in `test-nginx-routing.sh`, 318 ok): muting
  revisions, the custom policy dialog, ordering saved queries and disabling builtin ones by
  key, creating, editing, archiving and activating spaces, the edit forms of build plans,
  build steps and webhooks, disabling and disapproving users.
- Inventory: web 63 Rust / 212 partial / 17 ported not routed / 80 not ported.

## 2026-12-04 (night): settings, lists and the fixed page compare in the Phabricator style

- **The page compare compared nothing.** `page-compare.py --style phabricator` decoded curl's
  output as text, which turned the CRLFs ending the headers into newlines: the body was never
  found, both sides were empty strings, and every page Rust served came out "same" since the
  script was written (2026-12-02). It now splits the output as bytes (`split_response()`,
  tested). Run again on a copy of the development database (PHP and nginx with `rust/nginx`
  on the copy, the Rust service of this branch): the default list as alice 120 same, 2 PHP's,
  3 different; `--viewer-pages emilio` 84 same, 3 PHP's, 3 different; valentin likewise. The
  3 differences are D9115 and two of its older diffs: a comment's emoji is a `?` in the
  database (the import of the Mozilla sample wrote it through a 3-byte connection) while PHP
  renders it from its markup cache, filled from the original text; that is the copy's data,
  not the port. The earlier claims were otherwise right.
- Found by it: the revision page in a repository gives each changeset the viewer's external
  editor links (`editorURITemplate`, from PHP's settings cache); viewers with an editor setting
  now go to PHP there.
- **Settings** (`settings/phabricator.rs`): `/settings/user/<user>/` and the panels Rust serves
  (Date and Time, Language, Diff and Display Preferences, External Editor with its variable and
  protocol tables, Email Delivery and Format, Email Preferences, and the lists of addresses,
  factors when there are none, Conduit API tokens and sessions), with the side navigation,
  the edit engine's crumbs and "Changes saved." notice, and the forms posted to the request's
  path. Form instructions render without preserved line breaks, as `PHUIRemarkupView` does
  for them (`remarkup::render_instructions()`, both styles). Left to PHP: authentication
  factors, stored editor patterns which no longer validate (PHP's settings cache drops them,
  so whether it warns depends on the cache), viewers who are away, query strings but `?saved=`
  and `?id=`.
- **Notifications** (`notification_search.rs`): `/notification/`, `all` and `unread`, with the
  panel's rendering of each notification, the comments of the loaded stories rendered first
  (their mentions take the first metadata IDs, as in feed) and "Mark All Read" among the
  result actions (`search_page::Query::result_actions`). More than a page of notifications and
  the stories the panel doesn't render go to PHP.
- **Flags** (`flag_search.rs`): `/flag/`, `/flag/query/all/`, `/flag/view/<view>/`, with the
  color control (`Control::FlagColors`, Celerity's flag images) and the flags of revisions the
  viewer can see; flags of other objects go to PHP.
- **Files** (`files/search.rs`): `/file/`, `authored` and `all`, with the global upload target
  after the files (`home_page::global_upload_target()`, shared) and the next page's link.
  Files' crumb actions are listed under "Create" in the mobile menu
  (`Engine::menu_crumb_actions`), and "Add to Dashboard" is offered only for engines usable in
  panels (`Engine::can_use_in_panel`).
- **Herald** (`herald/search.rs`): `/herald/`, `authored`, `active`, `all`, with the utilities
  and webhooks after the queries (`Engine::more_navigation` takes several groups now) and the
  content types of the applications the viewer can use.
- **Diffusion** (`diffusion/search.rs`): `/diffusion/`, `active` and `all` (inactive repositories
  greyed with "Inactive"), with the commits and identities after the queries and the disabled
  "Create Repository" crumb (`CrumbAction::disabled`); viewers who can create repositories go
  to PHP.
- Checked byte for byte (CSRF tokens and brand aside) as alice, emilio, valentin and, for the
  notifications, tschuster, florian, farre, jgraham, smaug, mak and mayankleoboy1: every page
  above "same" where Rust serves it, also with non-default settings (time zone, formats,
  pronoun, editor pattern, mail tags and delivery), "Changes saved.", unverified and
  secondary addresses, a session in high security, unread notifications and flags (a note,
  a closed revision). Alice's and bob's notifications include titles the panel doesn't
  render: PHP's.
- Not converted, and why:
  - The global search results (`/search/query/<key>/`): Rust has no results page (its
    `/search/` only jumps), and they need Ferret queries over every document type.
  - A file's page (`/F<id>`): the document engine's views with their "View Options" menu, the
    metadata tabs, the curtain's subscription, mute and flag items and the comment form of
    `PhabricatorApplicationTransactionCommentView`, which only the revision page's code
    renders today (tied to revisions).
  - A Herald rule (`/H<id>`): the description renders every condition's value as PHP's handle
    lists (hovercards, "Restricted Project" with its lock icon, repositories), which the modern
    page renders as plain links; with the curtain and the empty timeline it is the next page to
    convert.
  - A repository's home and commit pages: not started.
- `page-compare.py` lists the new pages (`settings_pages()`, `LIST_PAGES`, in the default list
  and for emilio and valentin).

## 2026-12-05: Herald rules and Git repository pages in the Phabricator style

- **Herald rules** (`/H<id>`, `herald/rule_page.rs`): `HeraldRuleViewController` in PHP's order:
  the description renders in the controller (`renderRuleAsText()`), the conditions' values as
  `PHUIHandleListView`s after their item's icon, the actions' targets before it (PHP's
  `HeraldAction::renderHandleList()` renders at once); then the main column (details,
  description, timeline), the curtain and the header. New shared pieces:
  - `page_handles.rs`: PHP's handles of users, projects and repositories (closed repositories,
    "Restricted Project" with its lock icon), and handles callers add (Herald rules, for
    "Another Herald rule", which only the Phabricator page renders).
  - `object_curtain.rs`: the subscription, mute and flag actions of the event listeners and the
    "Referenced Files" and "Subscribers" panels, for objects other than revisions.
  - `phui/timeline.rs`: the timeline of minor events (titles grouped by author, content source
    and two minutes), with `contentSource` now read by Harbormaster's transaction loader.
- **Git repositories** (`diffusion/home_page.rs`, `refs_page.rs`, `phabricator.rs`): the
  repository home when its default branch has no ref cursor or the repository no commits (the
  profile header with its search form, the action bar with "Locate File", the actions menu and
  "Clone", the description, the warning; the two-column view renders its footer before its
  header), the branches (status icons, commit tags, summaries and dates of imported commits,
  "Compare" and "Browse" buttons) and the tags. `phui` gained `PHUITagView`'s types, borders,
  slim tags and links, header tags and action items, simple buttons with tooltips in a
  `PHUIButtonBarView`, an item's side column, and the two-column view with tabs.
- Checked byte for byte (CSRF tokens and brand aside) on a copy of the development database in a
  separate MySQL, against PHP (and nginx with `rust/nginx`) served from the same copy, as alice,
  emilio and valentin: the 27 rules H1–H28 (H16 doesn't exist), the homes of R2 and Fabrique
  Contract, R2's branches and tags (on master and feature); also, on the copy only, rules with
  subscribers, a muted rule, a personal rule's "Automatically Subscribed", and a branch whose
  commit Diffusion imported. Full `page-compare.py --style phabricator` run: alice 152 same,
  3 PHP's, 3 different; emilio and valentin 119 same, 1 PHP's, 3 different. The 3 differences
  are the known D9115 emoji of the copy's data (2026-12-04 night). Administrators get PHP's pages
  (the chrome counts setup issues).
- Left to PHP, and why:
  - Rules: object rules, other adapters, transactions other than the rule's own (subscriber
    changes, policies), flagged rules, referenced files, more than eight or non-user subscribers.
  - Repository home with content (the branch has a ref cursor): the browse table with its
    `lastmodified` placeholders, the README, the branch menu. The dev stack's daemons never
    imported R2's refs, so PHP shows "No Default Branch" there; the content needs the browse
    pieces below.
  - History (`/history/`): `DiffusionCommitGraphView` lays each commit out as a
    `PHUIObjectItemView` with a `FuelGridView`, a `FuelMenuView` of "Browse Repository", builds
    and audit, and an item map of the author and revisions; none of the Fuel views is in `phui`
    yet (the graph rows themselves are ported, `diffusion/graph.rs`).
  - Browse (`/browse/`): `DiffusionBrowseTableView`, "Recent Open Revisions" (revision items with
    their size bars and status), the README box and, for files, the document engine.
  - Commit pages: the commit's header, properties, audit and revision boxes, the changesets
    (which could load like the revision page's) and the comment form.
  - A file's page (`/F<id>`), not converted: (1) the document engine's view, whose "View
    Options" metadata lists every engine which can render the file (image, PDF, hexdump, text,
    source, Jupyter, ...) with each one's loading markup, so each engine's applicability and
    order must be ported; (2) the comment form, `PhabricatorApplicationTransactionCommentView`
    with its remarkup assist bar, draft and preview timeline, which only `revision_view/comment.rs`
    renders today, bound to the revision's edit engine; (3) the "File Metadata" tab group
    (Details with the storage attributes, Attached). The curtain (`object_curtain.rs`) and the
    timeline of minor events are now there for it.
- `page-compare.py` lists the rules (`HERALD_RULE_PAGES`) and repository pages
  (`DIFFUSION_PAGES`) in the default list and for emilio and valentin.

## 2026-12-05 (later): the comment form and file pages in the Phabricator style

- **The comment form** (`phui/comment.rs`): `PhabricatorApplicationTransactionCommentView` out of
  `revision_view/comment.rs`: the viewer's versioned draft and the form's version (from the
  object's transaction table), the remarkup control with its assist bar, the submit button,
  the preview panel and the `editengine` comment URI; with comment actions (`comment-actions`,
  the "Add Action..." menu with its groups, `tokenizer_action()`) or without them
  (`phabricator-transaction-comment-form`, whose preview IDs come in the other order). The
  revision page builds its actions and renders through it, unchanged byte for byte.
- **File pages** (`/F<id>`, `/file/view/<id>/`, `files/page.rs`): `PhabricatorFileViewController`
  in PHP's order. The document view is the first engine of `getEnginesForRef()` for files which
  aren't text: each engine's applicability (Mozilla's PDF engine takes any viewable MIME
  type), byte limits, partial rendering and content score, sorted stably in the class map's
  order (depth first: audio, hexdump, image, jupyter, PDF, remarkup, JSON, source, video,
  void); the "View Options" metadata lists every engine with a label and its loading markup.
  Rust renders the image, audio, video and void engines' documents. Then the "File Metadata"
  box (Details; Attached, with the revisions the viewer can see, newest first, their modes and
  "Detach File" buttons), the empty timeline and the comment form; the curtain with the file's
  actions, "Authored By" (`object_curtain::user_ref()`, with the upload date), "Size" and
  "Dimensions" before the extensions' panels (`ObjectCurtain::render()`, now shared with
  Herald rules); the header with the view policy (builtin and profile images take the most
  open one). The author edits the file, is automatically subscribed and gets the "Change
  Subscribers" comment action.
- Found on the way: the header's policy of installs which allow public access is "Public"
  (`getShortName()`), not "Public (No Login Required)": fixed on Herald rules and repository
  homes (checked with `policy.allow-public` on the copy).
- Checked byte for byte (CSRF tokens and brand aside) on a copy of the development database in a
  separate MySQL, against PHP and nginx with `rust/nginx` served from the same copy, as alice,
  emilio, valentin and bob: the stack's 111 image files (profile images, builtins, favicons),
  and, on the copy only, files without an author (a binary, the void engine's message; a PDF
  and audio and video files, which aren't viewable on Mozilla's config: void; with audio,
  video and PDFs made viewable in both configs, the audio and video engines), an image alice
  subscribes to, mutes and drafts a comment on, files bob uploaded (as bob and as others, with
  subscribers), files attached to and referenced by revisions some viewers can't see, and a
  "No One" file visible through a revision. Full `page-compare.py --style phabricator` run:
  alice 164 same, 4 PHP's, 3 different; emilio and valentin 131 same, 2 PHP's, 3 different.
  The 3 differences are the known D9115 emoji of the copy's data (2026-12-04 night); PHP's
  are the two Harbormaster logs (text) and, for alice, two notification queries the panel
  doesn't render.
- Left to PHP, and why:
  - Text files: the source engine comes first and highlights them with Pygments by file name
    (`.log` goes to Pygments too), and renders `PhabricatorSourceCodeView`.
  - PDFs shown first (`PhabricatorFileLinkView`), files with transactions (the file timeline's
    titles and comments), temporary, partial or chunked files, other storage, policies other
    than global ones, files attached to objects other than revisions, MIME types with
    capitals (the document ref lowercases them, the file's checks don't).
  - Commit pages (`/r<CALLSIGN><hash>`, `/diffusion/<id>/commit/<hash>/`), not started: the
    stack's Git commits aren't in its repositories ("This commit no longer exists"), and the
    page needs the commit's property list (provenance with the author's status list, audits,
    revisions), the "Edit Related Objects..." submenu, the Tags panel, the unreachable and
    empty-commit notices, the changesets, and the audit comment actions (accept, concern,
    auditors, projects, subscribers), which the new comment form takes once they are built.
- `page-compare.py` lists the stack's files (`FILE_PAGES`) in the default list and for emilio
  and valentin.

## 2026-12-05 (night): Diffusion's history, directories and commits in the Phabricator style

- **R2 imported, on a copy only.** The dev stack's R2 has no refs (its daemons never ran on it),
  so PHP shows "No Default Branch" there. On a copy of the development database (a separate
  MySQL, PHP and nginx with `rust/nginx`, the working copy of `rust/scripts/seed-dev-git-repo.sh`
  at `/var/repo/2/`), in the PHP container: `bin/repository discover --verbose R2`, then
  `bin/repository refs R2` (it refuses to run before discovery), then
  `timeout 90 bin/phd debug taskmaster` until the queue is empty (the message, change and publish
  workers of the five commits, which also write their "committed" transactions, alice's
  repository identity and commit stories in the feed). The same commands on the dev stack would
  give it the pages below; its feed, home page and notifications then show commit stories, which
  the feed builder leaves to PHP.
- **Fuel views** (`phui/fuel.rs`): `FuelGridView`, `FuelMenuView` (and its items), `FuelMapView`
  and `FuelHandleListView`, rendering their children after requiring their CSS, and
  `PHUIObjectItemView`'s `newMenuItem()` (the item in a "tablet" grid next to its menu) and
  `newMapView()` (a property grid after the attributes).
- **History** (`diffusion/history_page.rs`): `DiffusionCommitGraphView` of a branch: the graph's
  rows render first (`commit-graph` metadata, `diffusion-commit-graph`), then one flush list per
  commit with the day's header, each item with "Browse Repository", the buildable's status (or
  "No Builds") and the audit status in its menu, and its author (`FuelHandleListView` of the user's
  handle and profile image); the single page's empty pager.
- **Directories** (`diffusion/browse_page.rs`): `browseDirectory()`: the header with the path
  links, the commit and branch tags and the search form; "Compare" and "History"; the browse
  table (`DiffusionBrowseTableView`, its last-modified placeholders and their behavior); the recent
  open revisions touching the path (`DifferentialRevisionListView` without a box, from
  `revision_list.rs`); the README (`DiffusionReadmeView`: remarkup with the `diffusion-readme`
  ruleset, `remarkup::render_phui_readme()`, or text).
- **Repository homes with content** (`diffusion/home_page.rs`): the listing of the branch's root
  and its README with the tabs, the branch menu (`buildBranchList()`, with "See More Branches"
  past 15), and other branches (their tag in the header, "No Such Branch").
- **Tags of imported commits** (`diffusion/refs_page.rs`): the author line ("**alice** on ...")
  and the commit's summary for lightweight tags.
- **Commits** (`diffusion/commit_page.rs`): `DiffusionCommitController` for imported, published
  commits without audits, by both routes, as alice (the author: "Automatically Subscribed", no
  audit actions) and others ("Accept Commit" and "Raise Concern"): the header with the commit tag,
  the curtain ("Edit Commit", "Download Raw Diff" with PHP's encoding of the request path, "Edit
  Related Objects..." with "Edit Revisions", subscription, mute and flag; the Tags, Referenced
  Files and Subscribers panels), the description, the details (provenance, the parents with
  their hovercards one per line, branches and tags loaded later, references), the timeline of the
  import's "committed" transaction (its author's unused hovercard included), the merged changes,
  the table of contents with Diffusion's history and browse links (the revision page's
  `table_of_contents()` with a context column), the changesets' placeholders (the revision page's
  `changeset_list()` with a `ListSource` for commits: rendering refs, `diff/` URIs, path IDs) and
  the comment form, in the paths panel's formation.
- The page's own resources (`Chrome::will_render()`, `willRenderPage()`) can now be required
  before the body renders, as PHP does, so the packages a page's views require later come after
  `core.pkg.css`.
- Checked byte for byte (CSRF tokens and brand aside) on the copy, against PHP and nginx with
  `rust/nginx` served from it, as alice, emilio, valentin and bob: R2's history (master, feature),
  directories (`/`, `dir/` on both branches), homes (master, feature, "No Such Branch"), branches
  and tags, the five commits by `/R2:<hash>`, `/R2:<12 characters>` and
  `/diffusion/2/commit/<hash>/`; also, on the copy only, audit statuses and a passed buildable in
  the history, an unreachable commit, subscribers, a muted commit and drafts on a commit. Full
  `page-compare.py --style phabricator --imported` run: alice 174 same, 8 PHP's, 3 different;
  emilio and valentin 145 same, 2 PHP's, 3 different. The 3 differences are the known D9115 emoji
  of the copy's data (2026-12-04 night); PHP's are the two Harbormaster logs and, for alice, the
  feed, home and notification pages which now hold commit stories.
- Left to PHP, and why:
  - History: paths (the header's path links and no graph), symbolic commits, more than a page,
    commits Diffusion hasn't imported or still importing ("Discovering...", "Importing..."),
    commits with revisions (the "Revisions" map item), authors who aren't users (identities and
    raw names).
  - Directories: files (the document engines: source code with Pygments, images...), symbolic
    commits ("Back to HEAD", the tag's properties), deleted, empty or missing paths
    (`DiffusionEmptyResultView`), more than a page, submodules, branches with lint, READMEs which
    are highlighted (`.rainbow`) or larger than PHP reads at once.
  - Commits: audits and audit statuses (the "Auditors" properties, the header's status, the other
    audit actions), revisions, reverts and reviewers, projects (the Tags panel's list), comments
    and other transactions, unpublished, unreachable or unimported commits, empty commits and
    more than 100 paths ("Show All Changes"), moves and copies, more than 50 merged commits,
    committers other than the author when they aren't users, `?diff=`, Bugtraq links, abbreviated
    hashes shorter than 12 characters (PHP resolves them through Git, which refuses short or
    ambiguous ones), and viewers with the paths panel shown.
- `page-compare.py --imported` adds the pages which only exist once R2 is imported
  (`IMPORTED_DIFFUSION_PAGES`: history, directories, the feature branch's home and the commits).

## 2026-12-05 (morning): every story of the dev stack in the Phabricator feed, and the pages around revisions

- **Feed stories** (`feed_builder.rs`): the dev stack's `feed_storydata` holds stories of revisions,
  projects, rVCT's commits (Mercurial, but their stories don't depend on it) and Differential's
  application; importing R2 adds Git commit stories. A story's title is now a `TitlePlan`: the links
  `getTitleForFeed()` renders and throws away, the title's parts, the handles rendered with
  `renderHandle()` (a plain link, no hovercard) and the order its hovercard links render in:
  - commits (`audit:commit`): `PhabricatorAuditTransaction` renders the author's link (thrown away)
    and the commit's, then the author's and the committer's, which the title shows as "committer
    committed commit (authored by author)": the metadata follows the rendering, not the title. The
    body is the summary (`renderSummary()`), the tags the commit's projects. Identities as actors
    (the default avatar, linking to the identity), names without a user as text, unreachable and
    rewritten commits (`♻`) as PHP's handles;
  - application policy changes: the capability's label and the policies as
    `PhabricatorPolicyRef::newTransactionLink()` draws them (global names, users' full names,
    projects with "(Project)", custom policies as workflow links);
  - Harbormaster's failed buildables on revisions (the application as actor, with its icon; the
    buildable without a hovercard);
  - project stories whose primary transaction has a title (renames, policies, member edges), not
    only creations;
  - deleted (empty) comments have no body (`VisibleStory::commented` maps comments to their
    transactions).
- **Tag order.** PHP loads the projects of every object of the stories it loads (shown or not), and
  `PhabricatorEdgeQuery` puts every source PHID in each edge table's condition, whatever its type;
  MySQL's order of edges created in the same second follows the rows and the plan, so carol's
  profile showed a revision's two projects in the other order. `phab_db::edges::load_edges()` now
  queries each table with every source, as PHP does, and the feed loads the edges of every visible
  object of the loaded rows (`Stories::objects`).
- **Notifications** (`notification_panel.rs`, `notification_search.rs`): their titles are the feed
  builder's (`TitlePlan`, `StoryHandles`), so alice's and bob's (the Bugzilla bug field, failed
  builds) render; the oracle test of `titles.expected` checks them through it.
- **Pages around revisions in the Phabricator style:**
  - `/differential/revision/paths/<id>/`: the affected path index;
  - `/differential/revision/inlines/<id>/`: the inline comments, whose reply icons render with the
    rows (`renderSingleDisplayLine()` renders at once) and status icons with the table;
  - `/differential/diff/<id>/` (a diff without a revision): the properties box with the "Attach To"
    form (`Control::Markup`, the `<optgroup>`s of the viewer's revisions), the table of contents and
    the changesets' placeholders of the revision page (`ListSource::Diff`: no raw file URIs, no
    formation, no inline comment endpoints).
- Checked byte for byte (CSRF tokens and brand aside) on a copy of the development database (a
  separate MySQL, PHP and nginx with `rust/nginx` on it, R2 imported as in the 2026-12-05 (night)
  section), as alice, emilio, valentin and bob: every `/feed/` page (6) and `/feed/query/projects/`,
  `/`, `/home/`, the 92 user profiles and 38 project profiles (all "same" where Rust serves them:
  admin's profile, projects with descriptions and the projects alice can't see are PHP's for other
  reasons), the notification lists and panels of the four (emilio's and valentin's panels hold
  comments with links: PHP's), the 60 affected path indexes, the 42 inline comment lists and the
  standalone diffs; with R2 imported and without. Full `page-compare.py --style phabricator` runs:
  with `--imported`, alice 199 same, 3 PHP's, 3 different; emilio and valentin 145 same, 2 PHP's,
  3 different; bob 37 same; without, alice 185 same, emilio and valentin 131, bob 23, with the same
  PHP's and differences. The differences are the known D9115 emoji of the copy's data (2026-12-04
  night); PHP's are the two Harbormaster logs (text) and diff 9 (a moved file).
- Found by the run without R2: a next page (`?after=`) renders the comments of its cursor's story
  first: PHP loads that story with a query of its own (`newInternalCursorFromExternalCursor()`),
  whose `loadAllFromRows()` renders them, so a mention there takes the page's first metadata ID.
  `feed_builder::cursor_story()` loads it the same way (a cursor the viewer can't load goes to PHP).
- Left to PHP, and why:
  - Feed: audit actions and other commit transactions (no story on the stack has them), `?before=`
    pages, revision titles not ported (reviewers, retitles), project icons and colors (configuration).
  - The changeset's standalone view (`/differential/changeset/?ref=`): it renders the changeset in
    the page (`setParser()`), with the parse cache's markup and its metadata in the page's order;
    the Ajax answer is ported (`changeset_ajax.rs`), the page around it isn't.
  - Herald transcripts (`/herald/transcript/`): 728 on the stack, each with the object's handle
    (revisions, commits, ...), the search form and the pager: not started.
  - `/differential/revision/edit/`, dashboards and portals, project edit pages: not started.
- `page-compare.py` lists the new pages (`REVISION_ADJACENT_PAGES`, `STORY_PAGES`) and bob's
  (`--viewer-pages bob`: his notifications and diff 9003).

## 2026-12-05 (day): the revision edit form, changesets alone and Herald transcripts in the Phabricator style

- **Profiles left to PHP** (`project_profile.rs`, `people_profile.rs`): a project's description
  renders in the "Details" box (`buildPropertyListView()`: the property list's "Description"
  section with the remarkup `render_phui()` draws, its mentions numbered when the box renders,
  after the feed's), so projects 1 and 2 are Rust's; administrators get their "Administrator"
  header tag (and unverified addresses "Email Not Verified", whose handles go to PHP anyway).
  Still PHP's: projects 3–5, which alice can't see (PHP's policy exception page), descriptions
  naming objects (`D1`, `#project`: the remarkup engine leaves them to PHP), bots, mailing lists
  and unapproved accounts.
- **The revision edit form** (`/differential/revision/edit/<id>/`, `revision_edit_page.rs`):
  `buildEditResponse()` in PHP's order: the "Configure Form" menu (before the form), then the
  engine's fields (title and test plan "Required", the author and repository tokenizers with
  `limit: 1`, the summary and test plan remarkup controls, reviewers with "Blocking:" functions,
  the policy extension's "Visible To" and "Editable By", tags, subscribers and Mozilla's Bugzilla
  bug ID with its caption) in a white box, the two-column view without a header. New shared
  pieces:
  - `phui/form.rs`: `EditText` (the error span in and after the label, the caption),
    `EditTokenizer` (`<name>.initial[]`, disabled tokens of closed objects), `Remarkup`
    (`comment.rs`'s control, now `remarkup_input()` with `RemarkupInput`, without the pin),
    `Policy` (`AphrontFormPolicyControl` and its `policy-control` behavior) and `SubmitCancel`;
  - `policy_control.rs`: `PhabricatorPolicyQuery` for an object (the viewer's five newest active
    projects, the viewer, the object's policies, the global policies, the object policies of
    Mozilla's reviewers rule and the subscribers rule, sorted by `getSortKey()`) and each
    control's `getOptions()` (public only for viewing, the custom group with the control's own
    value or "Custom Policy...", projects sorted, "Other Project...");
  - `phui/views.rs`: `Dialog` (`AphrontDialogView` as a page) and `two_column_without_header()`.
  The create form without a diff (`/differential/revision/edit/`, newly routed: a read page) is
  PHP's "Diff Required" dialog, and the attach route's diff already attached is "Diff Already
  Attached" (dialog pages name no application in their title and have no application menu).
  Posts are unchanged: the edit route writes as before in both styles.
- **A changeset alone** (`/differential/changeset/?ref=<id>`, `changeset_view.rs`): the
  changeset list of `revision_view/contents.rs` with `ListSource::Standalone`: the parser's
  rendering (`changeset_ajax::standalone()`, the Ajax answer's table, whose metadata are the
  page's first) inside the detail view (`loaded`, the `changesetState` of the answer, no
  `autoload`), no view URIs, the inline comment URI of the diff's revision, `isStandalone`; the
  "Changeset View" header after the box. The page requires its packages first
  (`Chrome::will_render()`). Found on the way: the path icons of moved and copied files
  (`getPathIconDetails()`: `fa-circle-o grey` away, `fa-plus-circle create-color` here) were the
  generic file's; fixed (the revision and diff pages still leave moves to PHP).
- **Herald transcripts**: the list (`/herald/transcript/`, `/herald/transcript/query/all/`,
  `herald/search.rs`) on `search_page`, whose engines now say their controller's application
  URI and parent crumbs (`Engine::application_uri`, `parent_crumbs`: the transcript engine's
  "Edit Query" links to `/herald/query/advanced/`, its crumbs name "Transcripts"); its next
  pages (`?after=`) with "First", "Prev" and "Next". A cursor the viewer can't see is PHP's
  policy exception ("You Shall Not Pass: Restricted Herald Transcript"): PHP loads the cursor's
  transcript as the viewer (`newInternalCursorFromExternalCursor()`), so Rust checks it and
  leaves those pages to PHP. The transcript page (`herald/transcript.rs`): the profile view
  (field names of the revision and diff adapters, and "Another Herald rule") and the
  transcripts whose details were garbage collected, in every view, with the side navigation
  (the page's application menu too) and the "Dry Run" tag.
- Checked byte for byte (CSRF tokens and brand aside) on a copy of the development database (a
  separate MySQL, PHP and nginx with `rust/nginx` on it), as alice, emilio, valentin and bob:
  the edit forms of all 67 revisions (alice 65 same, emilio and valentin 56, bob 58; the others
  are revisions they can't see or edit: PHP's), and, on the copy only, disabled subscribers,
  archived tags and an inactive repository, a description with mentions, bold text, links and
  lists; the 914 changesets alone (alice 568 same, emilio and valentin 555, bob 554; the rest are
  PHP's for the reasons the Ajax answer has: inline comments, no parse cache yet, document
  engines, lint, property changes, or changesets they can't see); every page of the transcript
  list and the profile view of all 723 transcripts (634 same as alice; the others are adapters
  other than revisions or objects alice can't see), garbage-collected transcripts in every view
  as emilio and alice. Full `page-compare.py --style phabricator` runs: without R2
  imported, alice 224 same, 4 PHP's, 3 different; emilio and valentin 156 same, 13 PHP's, 3
  different; bob 50 same, 9 PHP's; with `--imported` (R2 imported on the copy as in the
  2026-12-05 (night) section), alice 238, emilio and valentin 170, bob 64 same, with the same
  PHP's and differences. The differences are the known D9115 emoji of the copy's data
  (2026-12-04 night); PHP's are the two Harbormaster logs (text), diff 9 (a moved file), the
  transcript list after a cursor alice can't see and, for the others, the edit forms of
  revisions they can't edit and the changesets of revisions they can't see (PHP's 404 and
  policy pages).
- Left to PHP, and why:
  - Transcripts' rules, field values and transactions views: their conditions, values and
    effects render handle lists with hovercards (`PHUIHandleListView`) as the controller builds
    the page, before the list, so their metadata come first; `transcript.rs` has the logic in
    the modern page's markup, the Phabricator one needs those lists from `page_handles.rs`.
  - Dashboards and portals (`/dashboard/view/<id>/`, `/portal/view/<id>/`): not started. The
    development database has no dashboard, panel or portal to compare against, and panels
    render through `PhabricatorDashboardPanelRenderingEngine` (asynchronous panels load later,
    query panels render their engine's results with a "View All" header).
  - Project edit pages (`/project/edit/<id>/`): not started; nginx doesn't send them to Rust.
    The edit engine's controls now exist (`phui/form.rs`, `policy_control.rs`), with
    "Joinable By", the icon and color selects and the hashtags tokenizer to add.
- `page-compare.py` lists the new pages (`REVISION_EDIT_PAGES`, `CHANGESET_PAGES`,
  `TRANSCRIPT_LIST_PAGES`), for alice and, but D51, for emilio, valentin and bob.

## 2026-12-05 (evening): Herald transcripts in every view, project forms, dialogs and "Manage" pages in the Phabricator style

- **Herald transcripts' other views** (`herald/transcript.rs`): the rules, field values and
  transactions views of revision transcripts, in the order PHP renders them:
  - rules (`buildActionTranscriptPanel()`): the effects' descriptions render their handle lists
    (`renderHandleList()`, a `PHUIHandleListView` which `HeraldAction` renders at once) as the
    controller builds the panel, so their metadata come before the page's; Rust draws the panel
    twice, first to collect the PHIDs of those lists, which `page_handles.rs` loads, then for the
    page. The rules are `PHUIObjectItemView`s whose children (`ObjectItem::children`,
    `phui/views.rs`'s `LazyHtml`) are `PHUIBoxView`s of status lists. New: the "Forbidden" effect
    and the "Forbidden" condition result with `HeraldStateReasons::getExplanation()` (core and
    Differential's reasons), in both styles;
  - field values (`buildObjectTranscriptPanel()`): a stacked property list
    (`property_list_view()`), whose values' handle lists render with it, one per line;
    "Another Herald rule" (`HeraldAnotherRuleField`, a select without options) and the long
    texts' `<textarea>` without the `readonly` the modern page had added;
  - transactions (`buildTransactionsTranscriptPanel()`): `getTitle()` of each transaction, from
    the revision page's titles (`revision_view/timeline.rs`, now `TitledTransaction` and
    `load_titles()`): the title alone, without the timeline's "(Show Details)" and "View Herald
    Transcript" links, which the timeline view adds (`title()` wraps `get_title()`); the
    reviewer lists of `DifferentialRevisionReviewersTransaction` are `PHUIHandleListView`s
    (`<span class="">`, `Piece::List`), which `pht()` renders at once; the dates in the viewer's
    format; transactions the viewer can't load show their PHID.
  `status_list()` now requires its CSS before its rows render, as `getTagAttributes()` does.
- **Project edit pages** (`project_edit_page.rs`): `/project/edit/<id>/` with the edit engine's
  controls: name, the description's remarkup control, `PHUIFormIconSetControl` (new
  `Control::IconSet`: the icon rendered at once, then the table and its `choose-control`
  behavior), the color select ("disabled", which isn't offered, for archived projects), the
  additional hashtags and the "Visible To", "Editable By" and "Joinable By" policy controls
  (`policy_control.rs` now takes the object rules' icons: "Project Members" is `fa-users`); the
  "Configure Form" menu (`revision_edit_page::form_actions()`, per engine). Already routed:
  nginx sends `/project/edit/<id>/` to Rust, and its posts are unchanged.
- **The project controllers' dialogs**, as pages: watching and unwatching (the `via` hidden
  input, `aphront-dialog-application-input`), joining, leaving and "Membership Locked",
  silencing ("Not a Member", "Enable Mail", "Disable Mail"), archiving and activating (an
  `AphrontDialogView` of its own: no submit URI, its text as a child), locking ("Membership
  Immutable" too; viewers without `project.can.lock` get PHP's policy exception), adding members
  (`appendForm()`: the tokenizer, `form::layout_view()`), removing members and watchers (names in
  `<strong>`) and the first subproject's warning (its remarkup); the dialogs of controllers which
  set the project name it in the crumbs. `phui/views.rs`'s `Dialog` now has the submit button,
  hidden inputs, HTML paragraphs, children, the form width and object lists;
  `revision_edit_page::application_dialog_page()` draws any application's dialog page.
- **Projects' "Manage" page** (`project_manage_page.rs`): `/project/manage/<id>/`, and
  `/project/view/<id>/` and `/tag/<slug>/`, which show the menu's default item
  (`PhabricatorProjectViewController`): without one, the "Manage" page, which is what every
  project of the development database shows there; a default profile item shows the profile.
  The page: the profile menu, the "Project History" header with its status and policy, the
  "Details" box ("Looks Like", hashtags, Mozilla's review queue), the timeline of a project whose
  visible transactions are its creation only (`getTitle()` renders the author's link and throws
  it away first), and the curtain with "Flag For Later" and "Referenced Files".
- **A revision's subscribers** (`/subscriptions/list/<phid>/`, `subscriptions.rs`): the dialog's
  page (`SubscriptionListDialogBuilder`: an object list of the users with their profile images,
  the newest first, in a box; "Close"), with the "Subscriptions" crumb, a `span` with an empty
  `href` (the application has no URI; `crumbs()` now draws empty URIs as PHP does).
- Checked byte for byte (CSRF tokens and brand aside) on a copy of the development database (a
  separate MySQL, PHP and nginx with `rust/nginx` on it), as alice, emilio, valentin and bob:
  - the rules and field values views of all 723 transcripts (alice 634 and 632 same, emilio and
    valentin 601, bob 615; the others are adapters other than revisions, objects they can't see
    and two field values naming objects `page_handles.rs` doesn't load) and the transactions view
    of all 723 (alice 616, emilio and valentin 590, bob 602 same; the others as before, and 18
    titles the revision page leaves to PHP: parent revisions, edges);
  - the edit forms of all projects (35 same for each of alice, emilio and bob; the others are
    projects they can't see; administrators manage the form: PHP's) and, on the copy only,
    additional hashtags, other icons and colors, project and object policies, an archived
    project; every dialog of 8 projects (49 same each; locking is a policy exception for them)
    and, on the copy only, a locked membership, an archived project and a silenced member;
  - the "Manage" page, `/project/view/` and `/tag/` of every project (99 same for each of alice,
    emilio and bob; the others are projects they can't see and projects with a description),
    and, on the copy only, a project the viewer can't edit;
  - the subscribers of all 67 revisions (alice 65, emilio 56, bob 58 same: the others are
    revisions they can't see).
  Full `page-compare.py --style phabricator` runs: without R2 imported, alice 282 same, 17 PHP's, 3 different; emilio and valentin 203 same, 37 PHP's, 3 different; bob 101 same, 29 PHP's; with `--imported` (R2 imported on the copy as in the 2026-12-05 (night) section), alice 296, emilio and valentin 217, bob 115 same, with the same PHP's and differences. The differences are the known
  D9115 emoji of the copy's data (2026-12-04 night); PHP's are the two Harbormaster logs (text),
  diff 9 (a moved file), the transcript list after a cursor alice can't see, transcript 139's
  transactions (a parent revision), the projects alice can't see (3) or lock, project 1's
  "Manage" page (a description) and, for the others, revisions they can't see or edit.
- `page-compare.py` lists the new pages (`TRANSCRIPT_LIST_PAGES` with every view,
  `PROJECT_EDIT_PAGES`, `PROJECT_MANAGE_PAGES`, `SUBSCRIBER_LIST_PAGES`).

### Survey: the routes whose Phabricator-style page always goes to PHP

Every location of `rust/nginx/rust-web.conf`, probed with a sample URL as alice (`421` and its
`X-Phab-Fallback`), without the requests which are not pages (posts, Ajax endpoints,
redirects, raw text) and the fallbacks which depend on the object or the viewer (stacks,
policy exceptions). Ordered by how often a reviewer reaches them from a revision or the home
page. The first two rows are ported now (above); rows 3 to 9 on 2026-12-06 (below), and the
comparisons of row 3, the rest of rows 4 and 9, row 10 and part of row 11 on 2026-12-06 (later),
as the table says.

| # | Routes | Why the page goes to PHP | How reviewers reach it |
|---|---|---|---|
| 1 | `/tag/<slug>/`, `/project/view/<id>/`, `/project/manage/<id>/` | Ported now, for projects whose timeline shows their creation only; descriptions and other transactions are PHP's | every project tag on a revision |
| 2 | `/subscriptions/list/<phid>/` | Ported now, for subscribers who are users | "View All" subscribers of a revision |
| 3 | `/D<id>/new/` | Ported 2026-12-06, when it shows all the changes ("No Actions", "No Recent Updates"); the comparison with the diff of the viewer's last action ("New Changes Shown", as `?vs=`) 2026-12-06 (later); the changesets of a comparison are PHP's Ajax answers | "Show changes since your last action" when re-reviewing |
| 4 | `/B<id>`, `/harbormaster/build/<id>/[<run>/]`, `/harbormaster/{lint,unit,unit/view}/<id>/`, `/harbormaster/{plan,step/view,log/view}/<id>/` | Ported 2026-12-06, without transactions in the timelines (but plans' creation and HTTP steps' own); plans run by Herald rules, artifacts other than URIs and deleted steps are PHP's. The lists (`/harbormaster/`, `/harbormaster/build/`, `/harbormaster/plan/` and their builtin queries) ported 2026-12-06 (later) | a revision's build status and its "Lint" and "Unit" fields |
| 5 | `/transactions/detail/<xact>/` | Ported 2026-12-06 for summary and test plan edits (`phab_diff::prose`); the details of other transactions (Herald rule edits...) are PHP's | "(Show Details)" in a revision's timeline |
| 6 | `/flag/edit/<phid>/`, `/flag/delete/<id>/` | The dialog ported 2026-12-06; `/flag/delete/` is a write PHP does on any request (Rust's confirmation page is modern only) | "Flag For Later" on every revision |
| 7 | `/subscriptions/transaction/{add,rem}/<xact>/` | Ported 2026-12-06 (subscribers who are users) | "N others" in a timeline title |
| 8 | `/differential/revision/closedetails/<xact>/` | Ported 2026-12-06 (checked on the copy: the development database has no close transaction) | a closed revision's "closed by commit" details |
| 9 | `/search/rel/revision.has-{parent,child}/<phid>/`, `/search/handle/<phid>/` | Handle pages ported 2026-12-06 (users, projects, revisions); the stack dialogs (`PhabricatorObjectSelectorDialog`) 2026-12-06 (later) | "Edit Parent/Child Revisions" in a revision's curtain |
| 10 | `/feed/<id>/` | Ported 2026-12-06 (later), for the stories the feed builder draws | a story's date in the feed |
| 11 | `/people/{revisions,commits,manage}/<id>/`, `/project/subprojects/<id>/` | `/people/revisions/<id>/` ported 2026-12-06 (later); the commits (`DiffusionCommitGraphView` of every repository, Mercurial ones included), "Manage" and subprojects are modern only | a user's or project's menu |
| 12 | `/differential/diff/<id>/changesets/`, `/differential/revision/update/<id>/`, `/differential/revision/attach/<diff>/to/<id>/` (but "Diff Already Attached"), `/differential/diff/create/` | Ported 2026-12-08 (the forms' GET; their error pages go to PHP before writing); diffs without a revision's changesets are PHP's failure | authors updating a revision by hand |
| 13 | `/policy/explain/PHID-APPS-…/<capability>/`, `/policy/edit/…/` | The explanations of applications' and revisions' policies ported 2026-12-08 (revisions' now routed); the custom policy dialog fails in PHP as a page (it is an Ajax dialog), so it stays PHP's | an application's policies, a revision's header; custom policies on edit forms |
| 14 | `/help/keyboardshortcut/`, `/help/documentation/<application>/` | The documentation ported 2026-12-08; the shortcuts as a page are PHP's `400` (an Ajax dialog) | "?" and the help menu |
| 15 | `/notification/clear/`, `/notification/panel/` as a page | The dialog ported 2026-12-08; the panel is an Ajax answer (already Rust's) | "Mark All Read" |
| 16 | `/diffusion/commit/[query/<key>/]`, `/diffusion/identity/…`, `/diffusion/{lint,external}/`, `/{repo}/{clone,compare,change,uri/view,manage}/…` | Modern only (Diffusion's lists and repository management); files of a repository are the document engines'; Identities' list (`/diffusion/identity/`) ported 2026-12-08 (later); unknown externals (`/diffusion/external/`) 2026-12-09; the commit lists (`DiffusionCommitGraphView` in lists, with authors of every kind and audit buckets) 2026-12-09 (later), with the "Clone Repository" dialog of repositories without URIs and "Compare Against"; `/diffusion/lint/` 2026-12-10; the clone URIs, the comparisons and the management panels which are property lists (Policies, Storage, Limits, Branches, Staging Area, Symbols) 2026-12-10 (later); a repository's lint (PHP fails on it), Basics, URIs and History, changes, URI pages, refs, identities and the edit forms are modern only | Diffusion, which Mozilla's reviewers rarely browse (Searchfox) |
| 17 | `/herald/{test,new,create}/`, `/herald/webhook/…` | Modern only: the test console, the rule creation forms and webhooks; The webhook lists and the test console's first form ported 2026-12-08 (later); rule creation menus and the object form ported 2026-12-09; the console's posts are PHP's | Herald's administrators |
| 18 | `/dashboard/…`, `/W<id>`, `/portal/…`, `/home/menu/view/<id>/`, `/project/<id>/item/view/…`, `/favorites/`, menu reordering | The lists of dashboards, panels and portals, the dashboard console and the dashboard items of profile menus (their pencil, favorites linking to the item) ported 2026-12-09, against `rust/scripts/seed-dev-dashboards.php`'s data; dashboards (arrange mode included), panels (`/W<id>`, `/dashboard/panel/render/<id>/` and its Ajax answers), portals and the dashboard items' pages 2026-12-09 (later), with the panel rendering engine; menus without content ("No Content"), text panels' cached code and navigation sequences, and the results of the people's and repositories' query panels 2026-12-10 (later); other query panels' results and other menu items are PHP's | custom menus |
| 19 | `/file/{info,transforms}/…`, `/file/document/…`, `/file/ui/curtain/list/…`, `/file/iconset/…/select/`, `/file/upload/` | Modern only: file details, document engines and the icon chooser; The icon picker and "Referenced Files" ported 2026-12-08 (later), and notebooks on `/F<id>` with the Jupyter engine's Ajax answer; transforms (`/file/transforms/<id>/`) and the standalone page of the `hexdump`, `image` and `void` engines and of the errors 2026-12-09 (`/file/info/` is a redirect); the source engine's standalone page 2026-12-09 (later); the other engines are PHP's | file links and uploads |
| 20 | `/transactions/{history,raw,edit,remove}/<xact>/`, `/transactions/{new,old}/…`, `/transactions/editengine/…` | The comment dialogs and the custom policy values ported 2026-12-08 (revision comments; inline comments' histories, deleted comments and MFA are PHP's); `/transactions/showolder/` is an Ajax answer; the form configurations are modern only | editing one's comments; administrators |
| 21 | `/applications/…`, `/conduit/…`, `/daemon/bulk/`, `/spaces/…`, `/S<id>`, `/mail/detail/<id>/`, `/readonly/…`, `/typeahead/help/…`, `/search/edit/…`, `/reviewhelper/request/<id>/`, `/auth/session/downgrade/`, `/people/logs/<id>/`, `/people/disapprove/<id>/`, `/harbormaster/` lists, plans and logs | Modern only; the lists of spaces and bulk jobs of installs without them (the new user view of spaces, empty lists) ported 2026-12-09; the lists of applications and Conduit methods (`/applications/[query/<key>/]`, `/conduit/[query/<key>/]`) 2026-12-10; `/typeahead/help/…` (`PHUIRemarkupView` from PHP's markup cache in a `PHUIDocumentView`) 2026-12-10 (later); the rest are still PHP's | administrators and developers |

## 2026-12-06: the new changes, Harbormaster, change details and the revision's dialogs in the Phabricator style

Rows 3 to 9 of the survey above (2026-12-05 evening), in its order; the table says what each
row left.

- **`/D<id>/new/`** (`revision_view/`): the revision page with `getOldDiffID()`'s notice after
  the contents' anchor ("No Actions", "No Recent Updates", `PHUIInfoView` with its icon), the
  download link keeping the path and Mozilla's "New Changes" action disabled
  (`NewChangesLinkEventListener` reads the request path). When the diff changed since the
  viewer's last action PHP compares the two diffs (`vs`): still PHP's, as `?vs=` is. The
  development database has no such case.
- **Harbormaster** (`harbormaster/phabricator.rs`), with Harbormaster's application menu
  (`HarbormasterBuildableSearchEngine`, or the plan engine for `HarbormasterPlanController`s):
  - buildables (`/B<id>`): the properties (`renderHandle()` links), the first lint messages
    (`HarbormasterLintPropertyView`), the unit test summary (`HarbormasterUnitSummaryView`: the
    worst result's tag, the icons' tooltips, durations, text and Remarkup details, "View Full
    Test Results"; `phui/layout.rs`'s `Table` now has column widths), the builds with the targets
    of their current run, the empty timeline and the curtain's commands with "Referenced
    Files" (buildables aren't subscribable);
  - a buildable's lint messages and unit tests (`/harbormaster/{lint,unit}/<id>/`), and a result
    (`/harbormaster/unit/view/<id>/`, whose details' CSS the controller requires first);
  - builds (`/harbormaster/build/<id>/[<run>/]`): the older run's warning, the runs, each
    target's box with its six tabs (overview with external links, dates in the viewer's format,
    status and the step's description; configuration, variables, artifacts, messages and
    metadata), the logs' boxes (`ShellLogView`, `?l=`; the controller renders the hidden boxes
    of empty logs and the link showing them, before the page) and `PHUIHeaderView`'s subheader
    (new `Header::subheader`);
  - build steps (`/harbormaster/step/view/<id>/`) of HTTP requests, with their timeline: the
    step's transactions (creation, edits) and the settings' custom field titles ("set URI to
    ..."), grouped as `groupDisplayTransactions()` does;
  - build plans (`/harbormaster/plan/<id>/`): the warning of plans without steps or
    deadlocking, the steps in their run order (their dependencies rendered by the controller,
    so their tooltips' metadata come first; missing ones as PHP's errors), the behaviors, "Run
    By Herald Rules" when no rule runs the plan, the recent builds (`HarbormasterBuildView`),
    the creation in the timeline (`getCreateObjectTitle()`, which renders the plan's hovercard
    link and throws it away) and the curtain with subscription and mute (plans aren't
    flaggable) and the Tags, Referenced Files and Subscribers panels;
  - build logs (`/harbormaster/log/view/<id>/`): the box whose lines the `harbormaster-log`
    behavior loads from `/harbormaster/log/render/`.
  Timelines with other transactions (commands, plan edits), artifacts other than URIs, steps of
  other implementations or deleted, plans run by rules or with tags, autoplans and logs without
  a line map stay PHP's. The lists (`/harbormaster/`, `build/`, `plan/`) are not started.
- **Change details** (`/transactions/detail/<xact>/`, `transactions.rs`) of summary and test
  plan edits: the dialog as a page with its Old, New and Diff tabs. The diff is a port of
  `PhutilProseDifferenceEngine` and `PhutilProseDiff` (`phab_diff::prose`): paragraphs compared
  by their hashes with the system `diff` (`newTwoUpLayout()` through `raw_diff()`, the
  arcanist parser and `DifferentialHunkParser`, as the changeset realignment already did), then
  sentences, words and characters with the edit distance matrix (`reached_maximum_length()`
  added), `reorderParts()` and `combineRuns()`; `PhutilProseDiffTestCase`'s cases are ported
  (the summary parts, which only mail uses, are not).
- **The flag dialog** (`/flag/edit/<phid>/`, `flags.rs`): as a page, a new flag blue as
  `PhabricatorFlag` defaults it (the modern page checked none); `phui/form.rs` has the radio
  button and text area controls, and HTML appended to a form.
- **A transaction's subscribers** (`/subscriptions/transaction/{add,rem}/<xact>/`): the
  subscriber list's dialog with its HTML title, which PHP renders as it is in the page's
  `<title>`, the crumb and the header (`application_dialog_page_titled()`).
- **The commit close explanation** (`/differential/revision/closedetails/<xact>/`): found on
  the way, PHP escapes the sentences which are text (`phutil_implode_html()`: `&quot;`,
  `&#039;`) and links the revision without the closed class; fixed for the modern page too.
- **Handle dialogs** (`/search/handle/<phid>/`, `system/search.rs`) of users, projects and
  revisions, with the handle's icon (the user's profile icon, the project's display icon), its
  tag (`setTagColor()` keeps the shades) and its link.
- Checked byte for byte (CSRF tokens and brand aside) on a copy of the development database (a
  separate MySQL, PHP and nginx with `rust/nginx` on it), as alice, emilio, valentin and bob: the
  `/new/` page of all 67 revisions (alice 54 same, the others 53; the rest are revisions Rust's
  page leaves to PHP, and D9115's known emoji); the Harbormaster pages of both buildables (only
  alice sees them), each unit test result, both steps and the plan for every viewer; the change
  details of all 101 summary and test plan transactions (alice 97, emilio 82 same, the others
  revisions they can't see); the subscribers of all 57 subscriber transactions, both ways; the
  handles of every user, project and revision (alice 192 of 197, bob 185). On the copy only:
  a manual buildable without builds and one of a diff without a revision, a build's older runs
  (the warning and the history), empty logs (hidden by the controller), plans without steps,
  deadlocking or with a missing dependency, a disabled plan with other behaviors, edits of
  summaries and test plans (paragraphs, sentences, words, accents and HTML), a flag with a color
  and a note, and every kind of commit close explanation.
  Full `page-compare.py --style phabricator` runs: without R2 imported, alice 340 same, 17 PHP's,
  4 different; emilio and valentin 228 same, 69 PHP's, 4 different; bob 133 same, 54 PHP's, 1
  different; with `--imported` (R2 imported on the copy as in the 2026-12-05 (night) section),
  alice 354, emilio and valentin 242, bob 147 same, with the same PHP's and differences. The differences are the known D9115 emoji of the copy's data
  (2026-12-04 night), now on its `/new/` page too; PHP's are as on 2026-12-05 (evening), plus the
  Harbormaster pages and change details the others can't see (PHP's 404 and policy pages).
- `page-compare.py` lists the new pages (`NEW_CHANGES_PAGES`, `HARBORMASTER_PAGES`,
  `CHANGE_DETAIL_PAGES`, `FLAG_EDIT_PAGES`, `SUBSCRIBER_TRANSACTION_PAGES`, `HANDLE_PAGES`), for
  every viewer.
- Left to PHP, and why: see the survey's rows 3 to 9 above; next in the survey are the stack
  dialogs (row 9), single feed stories (row 10) and the profile menu items (row 11).

## 2026-12-06 (later): comparisons of diffs, the stack dialogs, Harbormaster's lists, single stories and users' revisions in the Phabricator style

The survey's row 3 (the comparisons), the rest of rows 4 and 9, row 10 and part of row 11
(2026-12-05 evening); the table says what each row leaves.

- **Comparing two diffs** (`revision_view/versus.rs`): `/D<id>?vs=<a>[&id=<b>]`, and `/D<id>/new/`
  when the diff changed since the viewer's last action ("New Changes Shown", a notice, with the
  diff of that action as `vs`). `loadChangesetsAndVsMap()`: the changesets of the diff shown
  paired by absolute path with those of the other diff, the files the other diff had alone
  added (`vs` `-1`), sorted as `msort()` does; the files both diffs change the same way
  (`hasSameEffectAs()`: the effect hash and the new properties, `ksort()`ed, `[]` and `{}`
  alike) hidden behind "Showing Only Differences" when there are two or more, unless an inline
  comment shows on them (the controller's adjustment engine with its own sides: comments on
  other diffs move to the first file of the name, then only those on a side the file is shown
  on count; the viewer's draft inline comments are PHP's). The page: the download link keeps the
  request's query, the diff detail has the "Left (Diff a)" and "Right (Diff b)" tabs (the tab
  keys are PHP's integers in `tabKey`), the history checks the `vs` radio, the table of contents
  and the changeset list show the files left, each changeset's reference is `<id>/<vs>` (or
  `<id>/-1`, with `left`/`right` metadata as `DifferentialChangesetDetailView` sets them and
  URL-encoded view URIs), and the timeline's view data and inline comments follow both sides
  (`PhabricatorInlineCommentAdjustmentEngine` with distinct old and new changesets, the
  "(On Diff #N)" link of a comment whose side shows another diff, and `addCommentGroup()`
  merging the groups of one file name). The changesets of a comparison
  (`/differential/changeset/?ref=<id>/<vs>`) stay PHP's: PHP never caches them, it highlights
  the interdiff with Pygments on every request, so Rust has no cache to answer from. The raw
  diff of a comparison and the modern page's comparisons stay PHP's too.
- **The stack dialogs** (`relationships.rs`): `/search/rel/revision.has-{parent,child}/<phid>/`
  as `PhabricatorObjectSelectorDialog`'s page: the filters' select, the search form, the boxes,
  the dialog drawn as a `div` with its own form of buttons and the resize handle, the
  `phabricator-object-selector` behavior with the related revisions' data
  (`PhabricatorHandleObjectSelectorDataView`, "Restricted Differential Revision" without a URI for
  those the viewer can't see), `phids` and `initialPHIDs`. Posts are unchanged; Rust's own posts
  (the modern dialog's) go to PHP in this style.
- **Harbormaster's lists** (`harbormaster/list_pages.rs`, on `search_page.rs`): the buildables
  (`/harbormaster/`, and `/harbormaster/query/<key>/`, now routed in `rust/nginx/rust-web.conf`
  with a check in `test-nginx-routing.sh`) with the navigation the list controller adds; the
  builds and every builtin query (the statuses' tokens, whose type is `null`: `Token::kind`
  empty, `HarbormasterBuildView`'s items); the plans (`active`, `all`), by name as the query's
  default order sorts them, with the disabled "Create Build Plan" crumb and "No Projects".
- **A story alone** (`/feed/<key>/`, `feed_search.rs`): the builder's view of one chronological
  key (`feed_builder::Query::keys`), titled "Story", without an application menu.
- **A user's recent revisions** (`/people/revisions/<id>/`, `people_profile.rs`): the profile's
  header and menu (now `ProfileFrame`, shared with `/p/<user>/`), "Revisions" selected, the
  people queries as the application menu, and `DifferentialRevisionListView`
  (`RevisionList`, without the search engine's "Open Dependencies").
- Checked byte for byte (CSRF tokens and brand aside) on a copy of the development database (a
  separate MySQL, PHP and nginx with `rust/nginx` on it), as alice, emilio, valentin and bob:
  every comparison of the multi-diff revisions (each older diff against the latest, the latest
  against the first, the first against the one before the latest) and the `/new/` page of all 67
  revisions (alice 193, the others 192 same of 213, the D9115 emoji of the copy's data aside,
  the rest revisions the page leaves to PHP; 64 or 65 of them hide unchanged files); on the copy
  only, "New Changes Shown" for alice, bob, emilio (D9127) and alice, valentin (D9117) after they
  commented and the author updated the revision (through PHP's `differential.revision.edit`);
  the stack dialogs of all 67 revisions (alice 130, emilio and valentin 112, bob 115 same; the
  others are PHP's policy pages), and on the copy stacks with several parents, a child, a closed
  one and one only alice sees; the Harbormaster lists for each viewer, and on the copy a
  disabled plan, a manual buildable, a diff without a revision and builds pending, building and
  paused; all 553 stories (alice 545, emilio and valentin 515, bob 529 same; the others are
  PHP's 404s); the profile and revisions page of all 92 users for each viewer (184 same each).
  Full `page-compare.py --style phabricator` runs: without R2 imported, alice 357 same, 40
  PHP's, 4 different; emilio and valentin 242 same, 95 PHP's, 4 different; bob 160 same, 67
  PHP's, 1 different; with `--imported`, alice 371, emilio and valentin 256, bob 174 same, with
  the same PHP's and differences. The differences are the known D9115 emoji of the copy's data
  (2026-12-04 night); PHP's are as on 2026-12-06, plus `/D9127?vs=9148&id=9149` on the copy
  only (the stack the copy's checks added to D9117 and D9127).
- `page-compare.py` lists the new pages (`COMPARISON_PAGES`, `STACK_DIALOG_PAGES`,
  `HARBORMASTER_LIST_PAGES`, `FEED_STORY_PAGES`, `USER_REVISION_PAGES`), for every viewer.
- Left to PHP, and why: the changesets of comparisons (Pygments, no cache), draft inline
  comments when files would be hidden, the users' commits (`DiffusionCommitGraphView` across
  repositories, Mercurial ones included), "Manage" and subprojects (row 11); next in the survey
  are rows 11 to 13.

## 2026-12-06 (evening): syntax highlighting as PHP does it, comparisons' changesets and text files

Pages fell back to PHP only because PHP highlights code with Pygments at request time. PHP
doesn't reimplement Pygments, and neither does Rust: both run `pygmentize`.

- **The highlighter** (`phab_remarkup::syntax`): `PhutilDefaultSyntaxHighlighterEngine` as
  `PhabricatorSyntaxHighlighter::newEngine()` sets it up (`pygments.enabled`, `syntax.filemap`
  with its PHP patterns and group indexes, then the extension; `syntax-highlighter.engine`
  other than the default goes to PHP), `PhutilLanguageGuesser` when there is no language, the
  Diviner/Remarkup, rainbow and invisible highlighters, and `PhutilPygmentsSyntaxHighlighter`:
  `pygmentize -O encoding=utf-8 -O stripnl=False [-O startinline=True] -f html -l <lexer>` with
  its map of languages to lexers, no lexer for files with a bare `\r`, `0`, `text` or `txt`, the
  source on standard input, the `<div class="highlight"><pre>` fluff stripped, and the source
  escaped (`PhutilDefaultSyntaxHighlighter`) when the command can't start, fails, prints
  nothing or runs longer than PHP's 15 seconds. `PHAB_PYGMENTS_COMMAND` names the binary (like
  `PHAB_DIFF_COMMAND`); `rust/Dockerfile` installs Pygments 2.19.2, the PHP image's version
  (Alpine's `py3-pygments`), at `/usr/local/bin/pygmentize`. `tests/syntax.rs` checks 146 cases
  (40 languages and file names, guesses, fallbacks, CRLF, empty, unicode, invalid UTF-8, with
  and without Pygments) against PHP's output (`tests/oracle/syntax.php` in the PHP container);
  the Pygments cases run with `PHAB_TEST_PYGMENTS_COMMAND` (all same with the PHP container's
  `pygmentize` and with the Rust image's).
- **The changesets of comparisons** (`/differential/changeset/?ref=<id>/<vs>`, Ajax, and their
  "show more" ranges; `changeset_parse.rs`, `changeset_view.rs`): `newComparisonChangeset()`
  (the left side's new file against the right side's, or a file against its own old file with
  `vs` `-1`; `generateChangesetFromFileContent()` with the system `diff`, the sides' state
  metadata and the right side's shared metadata), the parser's `process()` without a cache
  (realignment, special attributes, intraline runs, the visible lines; highlighting both
  corpora with the engine, `HIGHLIGHT_BYTE_LIMIT`, `processHighlightedSource()`, then on each
  line `DifferentialSourceLinkifier`, `applyIntralineDiff()` on the highlighted HTML and
  `adjustRenderedLineForDisplay()`: tabs as spans, suspicious characters), `diffOriginals()`
  (`parseHunksForHighlightMasks()`, the "rebase" lines) and the renderer's line ID prefixes
  (`C<left>NL`, `C<right>NL`, `C<id>OL`). The comparison has no change or file type, so no
  change header and no encoding message, as in PHP. Left to PHP: inline comments on either
  side (237 of the 507 changesets of the dev data's comparisons), lint messages and coverage,
  document engines (JSON, Jupyter: 26), property changes, the unified renderer, view state
  changes and the standalone page of a comparison.
- **Text files on `/F<id>`** (`files/page.rs`, `phui/source.rs`): the text engines join
  `getEnginesForRef()` in the class map's order (Jupyter, Remarkup, then JSON and Source) with
  their scores (by name, `isProbablyJSON()`), "View Options" with `canEncode`,
  `canHighlight` and `canBlame`, and the source engine's document when it comes first:
  `highlightWithFilename()` (or the "larger than 256 KB" message), `PhabricatorSourceCodeView`
  with its behaviors and metadata, and the `document-engine` behavior's `next: blame`. Files
  archiving build logs (F42, F43) are shown too: `HarbormasterBuildLogPHIDType` handles ("Build
  Log N") and the logs granting the files (`phab_app_files::search::OtherObjects`). Text the
  JSON, Jupyter, Remarkup or PDF engine shows first stays PHP's.
- Checked byte for byte on a copy of the development database (its own MySQL, PHP from the
  `phabricator-phabricator` image on the app volume, nginx with `rust/nginx`, the Rust service
  with Pygments 2.19.2): the comparison Ajax answers of every multi-diff revision
  (`parity/ajax/comparison-changesets.json`, 507 changesets and 242 of their ranges) as alice,
  emilio, valentin and bob: 348 same, 401 left to PHP, 0 different each; F42 and F43, and on the
  copy only 13 text files (Python, Rust, plain text, Makefile, a 400 KB log, an empty file, no
  final newline, control characters, CRLF, no extension: all same; JSON and Remarkup: PHP's).
  Full `page-compare.py --style phabricator` runs: alice 378 same, 19 PHP's, 4 different;
  emilio and valentin 259 same, 78 PHP's, 4 different; bob 170 same, 57 PHP's, 1 different;
  with `--imported` (R2 not imported on this copy) 379, 260, 260 and 171 same. The differences
  are the known D9115 emoji of the copy's data (2026-12-04 night).
- `page-compare.py`, `ajax-compare.py` and `write-parity.py` take another stack:
  `PHAB_COMPARE_PROXY`, `PHAB_COMPARE_NGINX`, `PHAB_COMPARE_DB`, `PHAB_COMPARE_PHP`.
- Left to PHP, and why: Diffusion's file browse pages (`DiffusionDocumentRenderingEngine` with
  blame, symbols and the browse page's header, history and curtain around it; R2's history
  isn't imported on this copy, so nothing was compared), code blocks not in PHP's markup cache
  (the remarkup engine still takes them from the cache), the source engine's Ajax answer
  (`/file/document/source/...`, whose resources the Ajax answer lists) and the inline diffs of
  Diffusion's commit pages (ephemeral changesets, next to port with `changeset_parse.rs`).

## 2026-12-07: inline comments in the changeset Ajax answers, the unified renderer, code blocks PHP hasn't cached

The changeset Ajax (`/differential/changeset/`, a changeset alone and comparisons with `vs`) left
every changeset with an inline comment to PHP (237 of the 507 comparison changesets of the dev
data, most changesets of the Mozilla sample with review comments).

- **Inline comments** (`changeset_inlines.rs`): `DifferentialDiffInlineCommentQuery` as the
  controller runs it (the revision's published comments and the viewer's drafts which aren't
  void, with the versioned drafts of those being edited; `needHidden()`), then
  `PhabricatorInlineCommentAdjustmentEngine` with the controller's sides (one changeset as old
  and new; both new files of a comparison; a file against its own old file), the ghosts' reasons,
  links and line maps (PHP's cached `diffadjust` maps), `parseInlineComment()`'s sides, the void
  drafts `render()` drops, the shields of files whose comments are all collapsed ("This file has
  N collapsed inline comment(s)."), comments on lines a side doesn't have moved back to the
  nearest line (with the ghost's extra reason), the feedback mask around them,
  `PHUIDiffInlineThreader`, and `PHUIDiffInlineCommentDetailView` in the scaffolds of either
  renderer (pairs of compatible comments in the two-up one): done states (the author's checkbox,
  drafts' done states), replies, ghosts, the "Author" and "Unsubmitted" tags, the menu items,
  the metadata with PHP's types (columns read from MySQL are strings, lines PHP computes are
  integers: `PhpInt`, and the parse cache's lines keep their type, `LineSpec::line_is_text`), and
  the Ajax answer's `javelin_resources`. PHP renders the scaffolds when it joins the rows: their
  metadata come after the rows' (copy gutters, "show more" links). The comments' markup is the
  controller's engine's (`digestRemarkupContent()` of a `DifferentialInlineComment`, PHP's markup
  cache for published ones), rendered before the parser, for every comment of the revision.
- **No parse cache**: a changeset without a cache PHP would use (none yet, a shielded file's
  partial cache with comments, files Pygments fails on, which PHP never caches) is parsed and
  highlighted as PHP does (`changeset_parse.rs`), without writing the cache; the oracle's cases
  are checked without their cache too.
- **The unified renderer** (`DifferentialChangesetOneUpRenderer`): `buildPrimitives()`,
  `processPrimitivesForOneUp()`, `renderPrimitives()` (aural signs, "Context not available."),
  its scaffolds and undo templates, for the viewer's setting, the view state and the device.
- **Code blocks PHP hasn't cached** (`remarkup.rs`): drafts and comments missing from the markup
  cache get their code blocks highlighted as `PhutilRemarkupCodeBlockRule::highlightSource()`
  does (`phab_remarkup::syntax`, Pygments), in a blocking task, then render again; in the
  changesets' comments and the revision timeline.
- Checked byte for byte on a copy of the development database (its own MySQL, PHP and nginx
  with `rust/nginx`, the Rust service with Pygments 2.19.2), as alice, emilio, valentin and bob:
  the 811 changesets of every revision with inline comments (as alice 705 same, 0 different
  after the fixes, the rest PHP's: document engines, property changes, suggestions, contexts PHP
  throws on, line maps PHP hasn't cached), and on the copy only
  drafts, replies (published and draft), done, undone and draft-done states, collapsed comments
  (and a deleted file whose only comment is collapsed), drafts being edited with and without a
  versioned draft, a void draft, mentions and code blocks (guessed, console, `lang=text`, named,
  counterexample, unknown lexer, `lines=`); `ajax-compare.py` on
  `parity/ajax/comparison-changesets.json` and the new `parity/ajax/inline-changesets.json`:
  alice 869, emilio and valentin 866, bob 868 same of 950, 0 different (comparisons alone: 688
  same of 749, up from 348); `parity/ajax/unified-changesets.json` (the same scenarios with
  `device=1up`): alice 869, emilio and valentin 866, bob 868 same of 950, 0 different. Full `page-compare.py --style phabricator`: alice 381 same, 16 PHP's,
  emilio 262/75, valentin 263/74, bob 169/58, with only the known D9115 emoji differences (bob's
  one more PHP page is a comparison with his draft on the copy).
- `ajax-compare.py` takes `PHAB_COMPARE_RUST`, where another stack's nginx reaches Rust.
- Left to PHP, and why: lint messages and coverage, document engines (JSON, Jupyter), property
  changes, suggestions (`newSuggestionView()` renders a diff), comments with custom policies or
  deleted published ones, comments whose context PHP throws on (a comment on the new side of a
  deleted file of one hunk: PHP answers an error), navigation sequences PHP hasn't cached, line
  maps PHP hasn't cached, the standalone page with comments, and Diffusion's file browse pages
  (not started).

## 2026-12-07 (coordinator): verified on the dev stack

- Workspace tests with MySQL: 1889 passed, 0 failed. Pages (`page-compare.py --style
  phabricator`): only the D9115 emoji differences (alice 381 same, emilio and valentin 262, bob
  169). Ajax: `comparison-changesets.json` 688 same, 61 left to PHP, 0 different and
  `unified-changesets.json` 866–869 same, 0 different, for alice, emilio, valentin and bob;
  `inline-changesets.json` 178–181 same, 0 different for each.
- Open: on the first run, alice's `inline-changesets.json` gave 9 differences, which a second
  run no longer showed (181 same). Those were the first views of comments since PHP's markup
  cache was last filled: Rust's rendering of a comment PHP hasn't cached yet (or of its Review
  Helper labels, whose metadata IDs depend on PHP's cache) can differ from PHP's first render.
  To reproduce: empty the markup cache rows of a few comments on a copy, then compare once.

## 2026-12-07 (later): suggestions, lint, coverage, property changes and JSON documents in changesets; the standalone changeset page with comments

- **The open point of the coordinator's run** (comments PHP hasn't cached). Checked on a copy of
  the development database with its markup cache emptied (all of it, then the comments of a
  few changesets of D9112–D9161: code blocks, Review Helper labels, mentions, links, navigation
  sequences), asking Rust before PHP re-caches (`ajax-compare.py --rust-first`, new): Rust's
  uncached renderings equal PHP's first render (alice, `inline-changesets.json`: 181 same, 0
  different with an empty cache). The coordinator's 9 differences came from the order of the
  comparison: PHP answered first, numbering metadata for the Review Helper icons it rendered
  and caching them; Rust then read that cache, which a render after PHP's would also do (PHP
  against PHP shows the same). Reproduced on the copy (PHP first, cache emptied: 2 different;
  Rust first: 0). Navigation sequences PHP hasn't cached no longer go to PHP: the rule renders
  PHP's shade `PHUITagView`s (grey, indigo for instructions, external links) with their icons'
  metadata numbered as the text is marked up (`early` marks, the tag's CSS before the icon's),
  in the changesets' comments and the revision timeline.
- **Suggestions** (`newSuggestionView()`): the comment's context (`needInlineContext()`, from its
  own changeset before the adjustment engine moves it: one hunk from the first lines, the
  commented lines with the closest useful line before and after them) with the commented lines,
  against the same context with the suggestion, as a changeset
  (`generateChangesetFromFileContent()`, named after the file), from PHP's parse cache of the
  suggestion (`inline(<phid>).suggestion-view(v1, <digest>)`) or parsed and highlighted as PHP
  does, drawn by the unified renderer's simple mode (only the text, `diff-1up-simple-table`)
  above the comment's text. Suggestions changing nothing and comments without context show none.
- **The standalone changeset page** (`/differential/changeset/?ref=`): its inline comments (marked
  up before the page renders), without PHP's parse cache, and in the unified renderer the
  viewer picked, as the Ajax answer renders them.
- **Lint messages and coverage**: the build targets' lint messages on the file as synthetic
  comments (`buildLintInlineComments()`: "Lint: <name>", no anchor, ID, PHID, done state or
  actions, after the revision's comments, first in the threaded order; void ones without a
  description dropped as PHP does; both sides of a comparison), and the unit results' coverage
  merged (`mergeCoverage()`, newest first) in the side by side renderer's `cov` column and the
  modified coverage of the answer (PHP's float percentage, truncated).
- **Property changes** (`renderPropertyChangeHeader()`): file modes (without the default on both
  sides), MIME types and sizes from the metadata, in PHP's order and types, above top-level
  renders (a mode change alone has no "not modified" notice).
- **Document engines**: `newDocumentEngine()` for text changesets: only the Jupyter engine can
  diff, and only JSON (`isProbablyJSON()` of both sides); the state lists `jupyter` and `source`
  then, and JSON files (or JSON in other files, or `.ini` files starting with a bracket, which
  aren't JSON) render as text. Notebooks (the Jupyter engine first, `.ipynb`) stay PHP's.
- Checked byte for byte on the copy (its own MySQL, PHP and nginx with `rust/nginx`, the Rust
  service with Pygments 2.19.2), with cases created through PHP's own inline comment controller
  and Conduit (`differential.createcomment`, `harbormaster.sendmessage`,
  `differential.createrawdiff`): new scenario files `parity/ajax/suggestion-changesets.json`,
  `lint-changesets.json`, `property-changesets.json` and `document-changesets.json` (both
  renderers). All Ajax scenario files (comparison, inline, unified and the new ones): alice 1960
  same, 14 left to PHP; emilio and valentin 1904/70; bob 1914/60; 0 different (the cases are
  alice's or on revisions others can't see: PHP's 404). Standalone pages of the 203 changesets
  with comments: alice 184 same, 19 PHP's (document engines then, now 2), also without parse
  cache and unified. Full `page-compare.py --style phabricator` (R2 imported on the copy):
  alice 393 same / 15 PHP's (407 with `--imported`), emilio and valentin 272/76 (286), bob
  180/58 (194), with only the known D9115 emoji differences of the copy's data (now also on
  `/D9115/new/`). Workspace tests with MySQL: 1896 passed.
- `page-compare.py`'s standalone changesets include changesets with inline comments.
- Left to PHP, and why:
  - **Diffusion's file browse pages**: each PHP render uploads the file's content as a new
    temporary file (`diffusion.filecontentquery`), whose PHID the document engines' render URIs
    (`filePHID=`) and embeds (the PDF engine's link to `/file/data/...`) carry: two renders of
    PHP differ, and Rust doesn't write files. Checked on the copy with R2 imported.
  - Jupyter notebooks, changesets with file objects, lint messages of diffs without a revision
    (the views' context comes from the revision), suggestions on lines before the first (PHP's
    `array_slice()` counts from the end), comments whose context PHP fails to read, and line
    maps PHP hasn't cached.

## 2026-12-08: comment dialogs, the authors' pages, policy explanations, help and read-only pages in the Phabricator style

The survey's rows 20, 12, 13, 15 and 14, and part of row 21 (2026-12-05 evening), in that
order; the table says what each row leaves.

- **Comment dialogs** (`transactions.rs`), as pages under the transactions' application crumb:
  "Edit Comment" (the full width form of the remarkup control, `phui::form::full_width_layout_view()`),
  "Remove Comment", "Raw Comment" (the dialog without a submit URI, its `anchor` hidden input and
  a read only text area: `Control::TextArea` gained its read only state and always renders its
  class, as PHP does), and "Comment History": the full width, flush dialog
  (`Dialog::width_full`, `Dialog::flush`) of the comment's versions as the revision timeline's
  events (`revision_view::timeline::comment_history()`: the transaction cloned per version, with
  the version's date and content source, no menu or "Edited", no pager, and the markup engine
  without a context object, so mentions' hovercards have no `contextPHID`; the comments' markup
  rendering is now `render_comments()`, shared with the timeline). The custom policy of a policy
  transaction (`/transactions/{old,new}/`) is the "Custom Policy" dialog with
  `system::policy::RulesView`: `PhabricatorPolicyRulesView` in PHP's markup (`Icon::text`,
  `PHUIIconView::setText()`, and the inline handle lists). Left to PHP: inline comments'
  histories, deleted or removed comments, comments signed with MFA, more than four versions
  (PHP hides older ones), requests with parameters, the Ajax dialogs and the posts.
- **The authors' pages**: `/differential/diff/create/` and `/differential/revision/update/<id>/`
  (`diff_create.rs`): the Lando warning (the option's default is an empty string: `href=""`),
  the multipart form (`form_view_encoded()`, `Control::File`, the repository tokenizer with its
  token, the view policy control of a new diff, `/policy/edit/type/DIFF/`), Arcanist's notice
  and, for an update, the revision's handle and "Continue"; the form's error pages (an empty
  diff, Rust's repository field) go to PHP before writing. `/differential/revision/attach/<diff>/to/<id>/`
  (`revision_edit_page.rs`): "Update Revision", the `update[]` handles control
  (`Control::Handles`), the instructions, the comment, "Save Changes" and the divider
  (`Control::Divider`) before the edit fields. `/differential/diff/<id>/changesets/`
  (`diff_page.rs`): `search_page::Engine` now takes an object's URIs and crumbs (a lifetime
  instead of `'static`), and `search_page::Query` a table's results (the box collapses) and the
  controller's application menu (Differential's revisions); diffs without a revision are PHP's
  fatal error.
- **Policy explanations** (`system/policy.rs`): applications' (with a custom policy's rules,
  which render as the controller builds the section, before the dialog:
  `revision_edit_page::application_dialog_page_in()` takes those resources) and revisions'
  (`/policy/explain/PHID-DREV-.../`, now routed in `rust/nginx/rust-web.conf` with a check in
  `test-nginx-routing.sh`): the repository's view capability as a tag, the special rules and
  the object section. The custom policy dialog (`/policy/edit/...`) is an Ajax dialog: as a page
  PHP fails ("Attempting to add more metadata after metadata has been locked"), left to PHP.
- **`/notification/clear/`** (`notification_panel.rs`): the dialog, whose text is the body's
  child, with `chronoKey`. **`/help/documentation/<application>/`** (`system/help.rs`): the help
  menu's items, its divider an empty item; `/help/keyboardshortcut/` as a page is PHP's `400`.
  **`/readonly/<reason>/`** (`system/readonly.rs`): the dialog; `pht()` with an HTML argument
  leaves its format's quotes unescaped (fixed in the modern page too).
- Checked byte for byte (CSRF tokens and brand aside) on a copy of the development database (its
  own MySQL, PHP from the `phabricator-phabricator` image, nginx with `rust/nginx`, the Rust
  service with Pygments 2.19.2, run as the repositories' user), as alice, emilio, valentin and
  bob: the four comment dialogs of all 324 commented transactions (alice 147 same of the history,
  323 edit, the others the inline comments' histories, the removed comment and revisions they
  can't see: PHP's); on the copy only, comments edited through PHP's controller (code blocks,
  mentions, lists, four versions, an emptied one: PHP's) and policy transactions to custom
  policies (users, projects, deny rules); the update form of all 67 revisions (alice 65 same,
  the others 56–58), the changesets of all 165 diffs (alice 152, the others 142–144), attaching
  diffs of alice, bob and others; the explanations of 34 application capabilities (all same for
  each viewer) and of both capabilities of all 67 revisions (alice 128, emilio and valentin 112,
  bob 116 same; the others revisions they can't see and a custom policy naming a project which
  doesn't exist); the help of 30 applications; the clear dialog with and without unread
  notifications. Full `page-compare.py --style phabricator` runs: without R2 imported, alice 446
  same, 28 PHP's, 6 different; emilio and valentin 309/107/4; bob 231/74/2; with `--imported`
  (R2 imported on the copy), alice 459/29/6, emilio and valentin 327/103/4, bob 245/74/2. The
  differences are the known D9115 emoji of the copy's data, and `/p/bob/` and `/p/emilio/`,
  whose recent activity holds a comment the checks above edited on the copy: the feed story
  shows the comment's latest version in Rust, PHP's the original one (open, below).
  Workspace tests with MySQL: 1902 passed.
- `page-compare.py` lists the new pages (`COMMENT_DIALOG_PAGES`, `AUTHOR_PAGES`,
  `POLICY_EXPLAIN_PAGES`, `NOTIFICATION_CLEAR_PAGES`, `HELP_PAGES`, `READ_ONLY_PAGES`), for
  every viewer.
- Open: the feed builder renders an edited comment's latest version where PHP's feed story
  shows the version the story was published with; the development data has no edited comment
  in a story, so this only shows on a copy whose comments were edited.
- Left to PHP, and why: rows 16–19 and the rest of row 21 are not started; row 18 has no
  dashboards or portals in the development data, and row 19's "Referenced Files" dialog only
  five attachments, all of a repository.

## 2026-12-08 (later): edited comments in feed stories, Jupyter notebooks, and survey rows 16, 17 and 19 in the Phabricator style

- **Edited comments in feed stories** (the open point of 2026-12-08). PHP renders a story's
  comments through its markup cache, whose key (`PhabricatorFeedStory::getMarkupFieldKey()`:
  `feed:<chronological key>:comment/<transaction ID>@<engine version>@<rules digest>`) doesn't
  name the comment's version: once a story rendered, it keeps the version it rendered then,
  however the comment is edited later; a story first rendered after an edit shows the edit.
  `phab_app_feed::story::load_visible()` now picks the latest version created before the
  story's cache entry (the current one without an entry), so the feed, `/feed/<key>/`, the home
  page, profiles, project profiles, `/notification/` and the notification menu show what PHP
  shows; an entry cached in the second of an edit (either version) goes to PHP. Removed and
  emptied comments have no body, whatever was cached (no markup field), as before. Checked
  against every other place Rust renders a comment from a story or a transaction: the revision
  timeline and the comment dialogs render the transaction's current comment (their cache key
  names the comment's PHID, so a version), `feed.for_email` and the publish worker's mail read
  the current version as PHP does (no cache); nothing else needed changing. Cases created on the
  copy through PHP's comment edit and remove controllers (bob's D1 comment and emilio's D9141
  ones edited after PHP cached their stories, one after its cache entry was deleted,
  valentin's removed and emptied ones, D9144's edited twice): `EDITED_COMMENT_PAGES`.
- **Jupyter notebooks** (`jupyter.rs`): `PhabricatorJupyterDocumentEngine` byte for byte.
  - On `/F<id>`, the engine shows first for `.ipynb` JSON and renders later
    (`shouldRenderAsync()`: "Rendering Jupyter Notebook...", `next: render`); every candidate's
    `loadingMarkup` now has its engine's text. The engine's Ajax answer
    (`/file/document/jupyter/<phid>/`, `newDocumentContent()`): Markdown as text, code
    highlighted with Pygments as Python or a `%%` magic's language (the magic line as a
    `language-tag`), outputs (images as data URIs, streams, text, and HTML or JavaScript
    escaped, as `phutil_tag()` escapes strings, stderr's class), and PHP's messages for
    notebooks of another format, without `nbformat` or cells, or JSON lists.
  - In changesets: the Ajax answer of a notebook changeset (`renderDocumentEngineBlocks()` of
    both renderers): `newDiffBlocks()` (Markdown split in paragraphs, code in lines and
    outputs, other cells whole), aligned by `PhabricatorDocumentEngineBlocks::newTwoUpLayout()`
    (`phab_diff::blocks`: their difference hashes as lines through `diff`, the visible mask of
    blocks with two of context), each block's content view, and the block diffs of changed rows
    (`newBlockDiffViews()`: prose diffs of paragraphs, intraline diffs applied to the
    highlighted lines, raw cells through `PhutilJSON::encodeFormatted()`), the gaps' "Show All
    N Blocks" links, revealed rows and ranges; the state's `responseDocumentEngineKey` is
    `jupyter`, and no highlighting message shows under the shield.
  - Left to PHP: raw cells and values PHP casts or warns about (non-string cell types, float
    counts, outputs without data), notebooks PHP explains with a message in a diff,
    notebooks with inline comments, in comparisons or on the standalone changeset page, ranges
    in the unified renderer (PHP indexes the sliced layout by position), and `?engine=`.
  - Created on the copy through PHP's Conduit (`rust/scripts/seed-dev-notebooks.py`: five
    notebooks as files, F149 to F153, and with `--diff` diff 9250 with a changed, an added and
    a deleted notebook, changesets 92011 to 92013): `parity/ajax/file-notebooks.json` (5 same,
    2 left to PHP), `parity/ajax/notebook-changesets.json` (9 same, 1 left to PHP, for alice,
    emilio, valentin and bob), `NOTEBOOK_PAGES`.
- **Survey rows 16, 17 and 19** (2026-12-05 evening), what can be exact:
  - `/diffusion/identity/`, `/diffusion/identity/query/all/` (`diffusion/identity_search.rs`):
    the identities newest first, with the users they match or are assigned to ("Explicitly
    Unassigned"), the search form's tokenizers and the "Create Identity" crumb.
  - `/herald/webhook/`, `/herald/webhook/query/{active,all}/` (`herald/webhook_search.rs`):
    the webhooks the viewer can see, with their URI and status, under Herald's "Webhooks"
    crumb with Herald's application menu; viewers who can create webhooks go to PHP. The
    development data has none: four were created on the copy through PHP's edit engine
    (firehose, enabled, disabled, one only administrators see).
  - `/herald/test/` (`herald/test_console.rs`): the console's first form; its posts (the dry run
    writes a transcript) stay PHP's in this style.
  - `/file/iconset/<key>/select/` (`files/iconset.rs`): the icon picker's dialog as a page (the
    icons of projects, users, profile menu items and dashboards, a line break after each row of
    the square grid); `/file/ui/curtain/list/<phid>/` (`files/curtain.rs`): "Referenced Files"
    as a page (D9144's references to F149 and F150 were created on the copy with
    `differential.createcomment`); a repository's temporary files, which PHP shows through the
    repository, go to PHP.
  - Not done: row 18 (dashboards, portals, menu items: no data was created), the rest of row 16
    (commit lists, lint, clone, compare and repository management) and of row 19 (file details
    and transforms, the other document engines), and row 17's rule creation forms.
- Checked byte for byte (CSRF tokens and brand aside) on a copy of the development database
  (its own MySQL, PHP from the `phabricator-phabricator` image, nginx with `rust/nginx`, the
  Rust service of this branch run as uid 10001), as alice, emilio, valentin and bob. Full
  `page-compare.py --style phabricator` runs with `--imported` (R2 imported on the copy):
  alice 484 same, 36 PHP's; emilio and valentin 342/118; bob 269/78; the one difference of each
  was the repository's temporary files of "Referenced Files", since left to PHP (above). Without
  `--imported` (on the same copy): alice 470 same, 37 PHP's; emilio and valentin 328/119; bob 255/79; 0 different (after the fix). No D9115 emoji difference shows on this
  copy. Workspace tests with MySQL: 1917 passed.
- `page-compare.py` lists `EDITED_COMMENT_PAGES`, `NOTEBOOK_PAGES` and `SURVEY_PAGES` for every
  viewer; they name objects created on the copy (the files and diff of
  `seed-dev-notebooks.py`, the webhooks, the edits): on the development stack they compare
  their unedited or missing versions.

## 2026-12-09: dashboard lists, Herald's rule creation, file transforms and documents, and more of survey rows 16 to 21 in the Phabricator style

- **Row 18, dashboards.** `rust/scripts/seed-dev-dashboards.php` creates, on a copy, what the
  development data lacks, through PHP's editors with the transactions of the edit engines'
  forms (`core:create` first): a text panel (W1, with `{D1}` and `@bob`), a query panel (W2), a
  tab panel of both (W3), a panel only alice sees (W4), an archived panel (W5), alice's
  dashboards (1: the panels in two columns, 2: W1 alone, 3: archived), a portal showing
  dashboard 2, and dashboard items in the home menu (global), project 1's menu and alice's
  favorites (search_profilepanelconfiguration 21 to 24). Ported:
  - the dashboard items of profile menus in every Phabricator-style page drawing a menu (home
    page, project profiles and members): `PHUIListItemView::setActionIcon()`, the pencil linking
    to the dashboard (`ListItem::action_icon`, rendered before the item, as PHP renders it);
    the favorites menu links a dashboard item to its own page (`/favorites/menu/view/<id>/`),
    with "Archived Dashboard", "Restricted Dashboard" or "Invalid Dashboard" and `fa-ban` (the
    modern favorites page too);
  - `/dashboard/`, `/dashboard/query/<key>/`, `/dashboard/panel/[query/<key>/]`,
    `/portal/[query/<key>/]` (`dashboards/phabricator.rs` on `search_page.rs`): image icons
    (`ObjectItem::image_icon`), dates, authors' `renderLink()` and the "No Tags" list of
    dashboards; panels' types and query classes; the portals' own "Portals" crumb
    (`Engine::application_crumb`); `/dashboard/console/`: the launcher of big clickable items
    (`ObjectList::big`, `ObjectItem::clickable`).
  - Left to PHP: `/dashboard/view/<id>/`, `/W<id>`, `/portal/view/<id>/` and the items' pages.
    They need the panel rendering engine in PHP's markup (text panels' remarkup with object
    references, which Rust's Phabricator-style remarkup leaves to PHP; tab panels' navbar
    lists with their dropdowns; query panels' asynchronous placeholders and behaviors;
    arrange mode with "Manage Panel" menus and drag targets for editors), the "Used By" tables
    and the timelines of dashboard and panel transactions (policy changes' titles render
    discarded handles).
- **Row 17**: `/herald/new/` and `/herald/create/` (`herald/create.rs`): the content type and
  rule type menus as PHP's launcher (adapters' application icons, disabled rule types,
  "Back to Content Types" as the box's tail button, `ObjectBox::tail_buttons`, rendered before
  the list as `phutil_tag()` does) and the object form ("Choose Object", with
  `Control::SubmitCancelText`'s "Back"); posts go to PHP.
- **Row 19**: `/file/transforms/<id>/` (the two tables, the files as `PHUIHandleView`s) and
  the standalone page of `/file/document/<engine>/<phid>/` for the `hexdump`, `image` and
  `void` engines and PHP's errors (unknown engine or file, with their icon); the `source`
  engine's page (`PhabricatorSourceCodeView`) is PHP's. `/file/info/<phid>/` is a redirect in
  both styles.
- **Row 16**: `/diffusion/external/` without a matching commit ("Unknown External"); exact
  matches redirect in both styles, several matches go to PHP. The commit lists
  (`/diffusion/commit/[query/<key>/]`: `DiffusionCommitGraphView` items with auditors, authors
  of every kind (users, identities, "nobody" with its tooltip), revisions, Fuel menus, and the
  audit buckets of "Active Audits"), lint, clone, compare and management pages are still PHP's.
- **Row 21**: `/spaces/[query/<key>/]` and `/daemon/bulk/[query/<key>/]`
  (`system/search_lists.rs`) while the viewer sees no space or bulk job: the new user view of
  spaces ("Welcome to Spaces", `search_page::Query::new_user`, which drops "Use Results") and
  empty lists; spaces and jobs go to PHP. `/applications/`, `/conduit/`, `/typeahead/help/...`
  (navigation sequences in remarkup) and the rest are still PHP's.
- Checked byte for byte (CSRF tokens and brand aside) on a copy of the development database
  (its own MySQL, PHP from the `phabricator-phabricator` image on a copy of the app and repo
  volumes, nginx with `rust/nginx`, the Rust service of this branch as uid 10001 in the
  `phabricator-phab-rust` image), with the dashboards seeded, as alice, emilio, valentin and
  bob: the lists, the console and the menus (admin goes to PHP), the Herald menus for every
  adapter, the transforms of all 113 files and the document pages of all 113 files and five
  engines (alice 556 same, the others PHP's: files attached to other objects). Full
  `page-compare.py --style phabricator` runs: without R2 imported, alice 522 same, 25 PHP's;
  emilio and valentin 374/113; bob 299/78; with `--imported` (R2 imported on the copy with
  `bin/repository discover` and `refs`, then the taskmaster, which also ran the queued publish
  tasks of the development data and the seeds), alice 536/26, emilio and valentin 388/114,
  bob 313/79. The only differences are the known D9115 emoji of the copy's data (4 pages for
  alice, emilio and valentin, 1 for bob). Workspace tests with MySQL: 1923 passed.
- `page-compare.py` lists `DASHBOARD_PAGES`, `HERALD_CREATE_PAGES`, `FILE_TRANSFORM_PAGES`,
  `DOCUMENT_PAGES`, `EMPTY_LIST_PAGES` and an unknown external (`LATER_SURVEY_PAGES`) for every
  viewer; the dashboard pages compare the seeded data on a copy, PHP's empty lists elsewhere.


## 2026-12-09 (later): the dashboard panel rendering engine, dashboards, menu items, commit lists and Diffusion's dialogs in the Phabricator style

- **Remarkup object references** (`phab_remarkup::rules::object`): with `phui_tags`, references
  to revisions (`D1`, `D1#anchor`, `{D1}`) render as PHP's `renderHovertag()` tags
  (`PHUITagView` of type `object`, struck out when closed), whose hovercards are numbered as
  `didMarkupText()` renders them, before the mentions `restore()` renders
  (`phab_remarkup::storage::OBJECT_MARK`, `remarkup::number_all_marks()`); other objects stay
  PHP's. `remarkup::render_phui_oneoff()` is `PhabricatorMarkupOneOff`'s `nolinebreaks` engine
  with a context object (mentions of disabled users go to PHP). Every page rendering comments
  (timelines, feed, profiles) now draws references to revisions instead of falling back.
- **The panel rendering engine** (`dashboards/phui_panels.rs`,
  `PhabricatorDashboardPanelRenderingEngine`): the panel's content and header render as the
  engine builds them, its box (`renderPanelDiv()`) when the page renders it (`PanelBox`).
  Header modes `normal` (query panels' "View All"), `none` and `edit` (the monogram and the
  "Manage Panel" menu: "Customize Query", "Edit Panel", "View Panel Details", "Remove Panel",
  rendered at once by `setDropdownMenu()`); error boxes ("Restricted Panel", "Invalid Panel",
  unknown types); text panels (the remarkup above, the panel as context); tab panels (the
  navbar, each tab's action icon menu in edit mode, "Add Tab..." rendered twice as PHP does,
  `getID()` keeping its items' IDs: `views::dropdown_metadata_keeping_ids()`, `ListItem::dropdown`,
  then each tab's panel rendered at once); query panels' asynchronous placeholders (the
  `dashboard-async-panel` behavior) and, rendered at once, the active revisions
  (`revision_list::Panel`, the home page's panel). Left to PHP: other query panels' results,
  tab panels without tabs or whose tabs aren't a list, nested panels and cycles.
- **Pages** (`dashboards/phui_pages.rs`): `/W<id>` (the panel in edit mode, "Panel Used By",
  the curtain with "Flag For Later" and "Referenced Files", the timeline), `/dashboard/view/<id>/`
  (`PhabricatorDashboardRenderingEngine` in arrange mode for editors: the columns' "Create
  Panel" and "Add Existing Panel", the move behavior; "Dashboard Used By"), and
  `/dashboard/panel/render/<id>/`, its "Standalone View" and the Ajax answers which fill the
  asynchronous panels (`panelMarkup`), now routed in `rust/nginx/rust-web.conf` (checked in
  `test-nginx-routing.sh`). The "Used By" tables list what PHP's indexer records (the
  dashboards and tab panels holding a panel, the home, favorites, portal and project menus
  showing a dashboard: `bin/search index` fills them on a copy). Transaction titles: creation,
  renames, icons, layouts, panels, archiving and policies (global, custom and user policies,
  as `PhabricatorPolicyRef::newTransactionLink()` renders them; user policies in headers too).
  The dashboard and panel transactions now carry their ID and content source.
- **Menu items** (`profile_menu/phabricator.rs`): `/portal/view/<id>/[view/<item>/]`,
  `/home/menu/view/<item>/` (with the upload target), `/project/<id>/item/view/<item>/` and
  `/favorites/[menu/view/<item>/]`: the dashboard of a dashboard item without arrange mode,
  the menu and its crumbs. Fixed on the way: the favorites menu's builtin forms show to every
  viewer who can use their application, as its dropdown lists them (`profile_menu::resolve()`
  checked the create capability: "Create Repository" was missing for alice). Other items,
  archived or invalid dashboards and menus without content go to PHP.
- **Survey row 16**: `/diffusion/commit/[query/<key>/]` (`commit_list.rs` on `search_page.rs`):
  the engine's form, `DiffusionCommitGraphView`'s items without a repository (no "Browse
  Repository"), their fuel menus, auditors (`<em>None</em>`, users with their pictures),
  authors (users with their pictures, identities with the default avatar, raw names through
  `DiffusionView::renderName()`, whose tooltip renders at once), the revisions the viewer sees
  (`loadRevisionMapForCommits()`), and the five groups of "Active Audits"; the audit requests
  are read in MySQL's order of PHP's query (by commit then auditor). Audits were created on the
  copy through PHP's `diffusion.commit.edit` (alice's R2 commits audited by bob and emilio,
  bob's rVCT commit by alice). `/source/<x>/clone/` ("Repository has no URIs set.") and
  `/source/<x>/compare/` ("Compare Against" before both refs are named) as pages
  (`diffusion/dialogs.rs`). Lint, the clone URIs, the comparisons and repository management
  are still PHP's.
- **Survey row 19**: the source engine's standalone page (`/file/document/source/<phid>/`),
  highlighted with Pygments in `PhabricatorSourceCodeView` (checked on a file uploaded on the
  copy through `file.upload`); larger files' message goes to PHP.
- Not done: row 21 (`/applications/`, `/conduit/`, `/typeahead/help/`), lint and repository
  management.
- Checked byte for byte (CSRF tokens and brand aside) on a copy of the development database
  (its own MySQL, PHP from the `phabricator-phabricator` image on copies of the app and repo
  volumes, nginx with `rust/nginx`, the Rust service of this branch as uid 10001 in the
  `phabricator-phab-rust` image), with the dashboards seeded and indexed, as alice, emilio,
  valentin and bob. Full `page-compare.py --style phabricator` runs: without R2 imported (on a
  fresh copy, PHP restarted so that it caches the copy's favicons), alice 549 same, 25 PHP's;
  emilio and valentin 397/117; bob 322/82; with `--imported` (R2 imported with `bin/repository
  discover` and `refs` and the taskmaster, the queued publish tasks held; the audits above),
  alice 558/30, emilio and valentin 406/122, bob 331/87. The only differences are the known
  D9115 emoji of the copy's data (4 pages for alice, emilio and valentin, 1 for bob).
  `parity/ajax/dashboard-panels.json`: alice 9 same, 1 left to PHP (the rendering cycle);
  emilio, valentin and bob 8/2 (W4 is alice's). Workspace tests with MySQL: 1932 passed.
- `page-compare.py` lists `DASHBOARD_VIEW_PAGES` (panels, dashboards, their render pages and
  the menu items' pages), `COMMIT_LIST_PAGES` and the clone and compare dialogs for every
  viewer; `parity/ajax/dashboard-panels.json` posts the asynchronous panels' requests
  (`ajax-compare.py`, with `{W1}`, `{dashboard:1}` and `{portal:1}`, which `web-write-parity.py`
  now expands to the copy's PHIDs).


## 2026-12-10: administrators and the chrome's other fallbacks, the lists of applications and Conduit methods, and all lint in the Phabricator style

- **Administrators.** The menu counts `PhabricatorSetupCheck::getOpenSetupIssueKeys()`, which
  reads PHP's setup cache (APCu, shared by the PHP-FPM pool, which Rust can't read). The keys
  get there two ways: `PhabricatorSetupEngine::execute()` runs the checks on the first request
  after PHP-FPM starts, or after a configuration change (`PhabricatorConfigEditor` clears APC),
  and writes the unignored keys (`getUnignoredIssueKeys()`, after `config.ignore-issues`) to APC
  and to the general cache (`phabricator_cache.cache_general`, key
  `phabricator.setup.issue-keys`, JSON); and `willProcessRequest()`, while APC holds open
  issues, reads the general cache again on every request and puts its value back in APC (T10876).
  So the count PHP draws is the general cache's whenever APC holds issues, and when APC holds
  none, the general cache holds the empty list the same run wrote. Rust reads that row
  (`phui::page::setup_issue_count()`) and draws the bubble, its dropdown behavior and the aural
  text as `renderNotificationMenu()` does (the setup bubble takes the notification bubble's
  classes, as PHP adds its own to the same list), and the `setup-check-https` behavior of
  administrators (the request's protocol, `X-Forwarded-Proto`). What goes to PHP: no row (PHP
  never ran its checks, a fatal issue deleted it, or the garbage collector removed it after 30
  days), a row in another format, and a configuration entry modified after the row was written
  (the checks run again on PHP's next request; a change made with `bin/config` from the command
  line doesn't clear APC, so those pages stay PHP's until PHP-FPM restarts). Not exact: a pool
  restarted since its last check, until its first request (PHP runs the checks again then), and
  installs with several web hosts, whose APC may hold none while another host wrote issues. A
  value PHP writes on each check would remove both (a timestamp of the pool's start next to the
  keys); PHP isn't changed. Pages which differ for administrators otherwise: "Remove Comment"
  on every comment of a revision's timeline (`setIsRemovable()` for administrators), the people
  application's menu ("Approval Queue", "User Administration") on `/people/revisions/<id>/`,
  the paragraph of `/readonly/<reason>/`; the people lists (their "Has MFA" field and the users'
  actions) still go to PHP.
- **The chrome's other fallbacks** (`phui/page.rs`): unverified addresses (the user bubble
  linking to the viewer's addresses), read-only mode (`cluster.read-only`: the
  `read-only-warning` behavior; with cluster databases PHP may be read-only for other reasons:
  PHP's), custom logos (the brand is Fabrique's anyway), custom favicons (`ui.favicons`, whose
  resources enter the cache keys' configuration digest as `getAllResources()` merges them),
  monospaced fonts (`filterMonospacedCSSRule()`, the style after the CSS), footers
  (`ui.footer-items`, valid as `PhabricatorCustomUIFooterConfigType` checks them, else PHP
  repairs them to none: PHP's; in formation views the footer goes in the content column,
  `Formation::footer`), and notification counts PHP hasn't cached (counted as
  `newValueForUsers()` counts them, the panel's Ajax answer too). Favicons and profile images
  PHP hasn't cached are still PHP's: building them writes files.
- **Survey row 21**: `/applications/[query/<key>/]` and `/conduit/[query/<key>/]`
  (`system/phabricator_lists.rs`): the launcher's groups and each application's item (image
  icon, Extension and Prototype tags, "Uninstalled", the "Configure" button as a single side
  column, `ObjectItem::side_button`), the methods by application name with their statuses
  (icons and status icons) and the stability checkboxes (`Control::NamedCheckboxes`). Left:
  `/typeahead/help/<class>/` (`PHUIRemarkupView` in a `PHUIDocumentView`: its navigation
  sequences come from PHP's markup cache under the one-off's key, `remarkup(<digest>,
  <digest>)@…`, which Rust doesn't compute yet) and the rest of the row.
- **Survey row 16**: `/diffusion/lint/` (`diffusion/global.rs`): the owner filter (a `GET` form,
  `phui::form::get_form_view()`, with the viewer's token) and the table of codes; its links now
  encode the code with `rawurlencode()`, as `PhutilURI` does (`%20`, not `+`), in both styles.
  Left: a repository's lint, the clone URIs of repositories with URIs to show, the comparisons
  and repository management, and the query panels of other engines (the copy's panels only use
  the revision engine, which Rust renders).
- Checked byte for byte (CSRF tokens and brand aside) on a copy of the development database
  (its own MySQL, PHP from the `phabricator-phabricator` image on copies of the app and repo
  volumes, nginx with `rust/nginx`, the Rust service of this branch as uid 10001), with the
  dashboards seeded and indexed, as alice, emilio, valentin, bob and admin; the custom favicon,
  logo, footer, read-only mode, monospaced font (emilio, set through PHP's settings editor),
  unverified address (carol) and uncached notification counts checked on sample pages (footers
  on revision and commit pages too), the lint table with lint messages inserted on the copy.
  Full `page-compare.py --style phabricator` runs: without R2 imported, alice 556 same, 25 PHP's;
  emilio and valentin 404/117; bob 329/82; admin (`--viewer-pages admin`, new) 523/71; with
  `--imported` (R2 imported with `bin/repository discover` and `refs` and the taskmaster, the
  queued publish tasks held; the audits of 2026-12-09), alice 565/30, emilio and valentin
  413/122, bob 338/87, admin 532/76. The only differences are the known D9115 emoji of the copy's
  data (4 pages for alice, emilio, valentin and admin, 1 for bob). Workspace tests with MySQL:
  1938 passed.
- `page-compare.py` lists the administrator's pages (`VIEWER_PAGES["admin"]`: alice's list and
  admin's settings) and `APPLICATION_LIST_PAGES` and `/diffusion/lint/` for every viewer.


## 2026-12-10 (later): administrators' remaining pages, one-off remarkup caches, Diffusion's comparisons, clone URIs and management panels in the Phabricator style

- **Administrators.** The people lists (`people_search.rs`): the engine as administrators see it
  ("Approval Queue" with the users' addresses and the "Disable" and "Approve" actions, the "Has
  MFA" field and icon read from `isEnrolledInMultiFactor` as `getIsEnrolledInMultiFactor()` does,
  "Create New User" and the "User Administration" links). The lists of repositories, build plans
  and webhooks of viewers who can create them: the builtin form's crumb
  (`search_page::CreateForm`, `addActionToCrumbs()`; configured forms of the engine go to PHP).
  The revision and project edit forms of viewers who can manage the form: "Edit Form
  Configuration" links to the form `loadDefaultEditConfiguration()` picks
  (`web_edit::edit_form_identifier()`: the first enabled edit form by `getEditSortKey()`, by ID,
  or `default` for a builtin never saved; forms some viewers can't see, and stored forms next to
  a builtin form never saved, go to PHP). Profile menus without content (an item the viewer
  can't see, or none): the "Empty" page with "No Content" (`newNoContentView()`). What admin's
  run leaves to PHP now is the same as for other viewers: policy exception pages ("You Shall
  Not Pass", 29 pages: objects only alice sees, alice's settings), pages without a Phabricator
  style, commits not imported and project 1's "Manage" page.
- **One-off remarkup.** `PHUIRemarkupView`'s markup cache key is `remarkup(<digest of the text>,
  <digest of serialize(array('toc' => null))>)@<version>@<custom rules>`
  (`remarkup::oneoff_cache_fragment()`, `GsQsT4XwhXMx` for the options); Rust reads the entry
  under that prefix (the version and the digest of the custom rules PHP appends are matched by
  `LIKE`, as for comments) and takes its code blocks and navigation sequences, with the metadata
  IDs of the render which filled the cache (`render_phui_views()`); text with navigation
  sequences PHP hasn't cached goes to PHP ("one-off markup PHP hasn't cached"). Used by every
  `PHUIRemarkupView` Rust renders: revisions' summaries and test plans, project descriptions,
  repository and build step descriptions, unit test details, the subproject warning. Dashboard
  text panels (`PhabricatorMarkupOneOff` without a fragment) read `<digest>:oneoff@…` the same
  way. `/typeahead/help/<class>/` (`system/typeahead_help.rs`): the remarkup in a
  `PHUIDocumentView` (`phui::layout::document_view()`, `Header::tall`).
- **Diffusion.** "Clone Repository" with URIs to show (`DiffusionCloneURIView`: the input, the
  "External" select and credential buttons); the comparisons of two refs
  (`history_page::compare()`): the commit graph with parents filtered (`setFilterParents()`) or
  "Up To Date" (`renderStatusMessage()`, flush), the curtain ("Reverse Comparison", "Compare
  Against..."), and the "Compare Against" dialog with the refs when they are the same, unknown
  or defaulted (the default branch proposed); the management panels which are property lists
  (`manage::phabricator()`): Policies (global policies), Storage, Limits, Branches (with "View
  Branches" on the default branch), Staging Area and Symbols (without sources), in the panels'
  navigation, under the profile header. A repository's lint page stays PHP's: PHP fails on it
  (`pht()` of `renderPathLinks()`'s array: "Array to string conversion"; a code's details
  without a branch: a `TypeError`). Basics (the working copy's status), URIs and History are
  PHP's.
- **Query panels.** The results of query panels of the people (`people_search::items()`) and of
  the repositories (`diffusion::list::panel_items()`), without a limit;
  `seed-dev-dashboards.php` now creates them last (W6 and W7).
- Checked byte for byte (CSRF tokens and brand aside) on a copy of the development database
  (its own MySQL, PHP from the `phabricator-phabricator` image on copies of the app and repo
  volumes, nginx with `rust/nginx`, the Rust service of this branch as uid 10001), with the
  dashboards seeded and indexed, as alice, emilio, valentin, bob and admin; the approval queue
  and "Has MFA" with carol unapproved and bob enrolled, clone URIs with R2's URIs displayed and
  text panels with code and navigation sequences checked on samples. Full `page-compare.py
  --style phabricator` runs: without R2 imported, alice 580 same, 28 PHP's; emilio and valentin
  430/118; bob 355/83; admin 574/48; with `--imported` (R2 imported with `bin/repository
  discover` and `refs` and the taskmaster, the queued publish tasks held; the audits of
  2026-12-09), alice 597/25, emilio and valentin 447/115, bob 373/79, admin 591/45. The only
  differences are the known D9115 emoji of the copy's data (4 pages for alice, emilio, valentin
  and admin, 1 for bob). `parity/ajax/dashboard-panels.json` as alice: 11 same, 1 left to PHP
  (the rendering cycle). Workspace tests with MySQL: 1942 passed.
- `page-compare.py` lists `ADMIN_PAGES` (the approval queue), `TYPEAHEAD_HELP_PAGES`,
  `COMPARE_PAGES`, `MANAGE_PAGES`, the query panels W6 and W7 and the menus' "No Content" items.

### Survey, final state (2026-12-11)

The routes whose Phabricator-style GET still always goes to PHP (probed as alice; the survey
table above is updated; 2026-12-10's state, before the error pages, is in the section of that
day's git history):

| Routes | Why |
|---|---|
| `/project/subprojects/<id>/` of projects with subprojects or milestones | Their lists aren't rendered (row 11; none in the development data) |
| `/policy/edit/…/`, `/help/keyboardshortcut/` | Ajax dialogs PHP fails on as pages (rows 13, 14) |
| `/{repo}/lint/` | PHP fails on it |
| `/{repo}/manage/` (Basics), `/{repo}/manage/{uris,history}/`, `/{repo}/{change,uri/view}/…`, `/diffusion/{commit,identity}/edit/<id>/` | Modern only (row 16) |
| `/herald/edit/`, `/herald/webhook/view/<id>/` of webhooks the viewer sees | Modern only (row 17) |
| query panels of other engines (projects, Herald, files…) | Their results aren't rendered (row 18) |
| `/file/{info,upload}/…` | Modern only (row 19) |
| `/transactions/editengine/…` | Modern only (row 20) |
| `/S<id>`, `/mail/detail/<id>/` of objects which exist, `/auth/session/downgrade/`, `/people/disapprove/<id>/`, `/conduit/method/<name>/`, `/harbormaster/log/render/<id>/`, `/daemon/` and `/config/` for administrators | Modern only (row 21); their 404s and the 403 of non-administrators render in Rust |
| policy exceptions of applications the viewer can't see, of objects with custom policies explained (their rules), of revisions hidden by their repository, in installs with Spaces, of steps without a name, and of portals | `error_pages.rs` doesn't explain them yet |

## 2026-12-11: PHP's error pages, users' commits and "Manage" pages, subprojects, identities and ref tables in the Phabricator style

- **Error pages** (`crates/phab-web/src/error_pages.rs`). `PageError::NotFound` renders PHP's
  404 page (`Aphront404Response`: its dialog in a page of no controller, no application in the
  search form, status 404, after the resources the controller required, e.g. Diffusion's
  `diffusion-repository-css`), the new `PageError::Forbidden` PHP's 403 of the pages for
  administrators (`shouldRequireAdmin()`, `Aphront403Response`), and the new
  `PageError::Rejected` the policy exception's dialog
  (`PhabricatorPolicyRequestExceptionHandler`, as `PhabricatorController::willSendResponse()`
  shows dialogs: the controller's crumbs and application, no application in the title): the
  rejection, "Users with the "<capability>" capability:" and the three items of
  `getMoreInfo()` (the explanation, a custom policy's rules, the special rules joined). The
  errors leave an `ErrorPage` in their answer; the `error_pages::render` middleware, between the
  handlers and `style::resolve`, draws it with the viewer's chrome from the state the server
  puts in the requests' extensions (`axum::Extension<Arc<AppState>>` in `phab-server`); without
  it, for forms, Ajax and Quicksand requests and in developer mode (the stack trace), the
  modern page goes to PHP as before. View rejections (`view_rejection()`: "Restricted <type>",
  `getOpaquePolicyExplanation()`, `describeAutomaticCapability()`): projects (every project
  controller, the menus, the dialogs), revisions (the revision page and `/new/`, inline
  comments and paths, edit and update forms, subscribers, transactions' dialogs and change
  details, stack dialogs, policy explanations, close details; `visible_or_rejected()`:
  revisions whose own policy passes are hidden by their repository, PHP's), diffs without a
  revision, files and transforms, Herald transcripts (and a list cursor the viewer can't see),
  panels and dashboards, repositories (after Diffusion's styles), activity logs ("Unknown
  Object (VOID)"). Edit rejections (`edit_rejection()`: the object's name,
  `getPolicyExplanation()` with the project's or user's full name): revisions, Herald rules
  (global and personal), build plans (`HarbormasterBuildPlanPolicyCodex`'s rules unless the plan
  runs without edit) and steps, dashboards and panels (forms and archive dialogs), files, users
  (settings, profile edits). Application capabilities (`application_rejection()`): "Can Lock
  Project Membership", "Can Disable Users". Several handlers answered 404 where PHP raises
  the policy exception (the project edit and dialog controllers, transactions, subscribers,
  relationships, policy explanations, panels' render and edit forms): they raise it now. The
  modern style shows Rust's 404 and a 403 "Access Denied" page instead of handing them to PHP;
  the HTTP tests expect 403 there. `phabricator.serious-business` titles say "Access Denied".
  Workspace tests with MySQL: 1951 passed.
- **Survey row 11**: `/people/commits/<id>/` (`people_profile::commits()`: the profile's frame and
  `DiffusionCommitGraphView` without a repository nor auditors,
  `commit_list::UserCommitGraph`, its CSS after the page's packages), `/people/manage/<id>/`
  (`people_profile::manage()`: `buildCurtain()` with the flag's action and "Referenced
  Files", the custom fields' "Details", the empty timeline; users with transactions, a blurb,
  files or the viewer's flag go to PHP), `/project/subprojects/<id>/`
  (`project_manage_page::subprojects()`, projects without children).
- **Survey row 16**: `/diffusion/identity/view/<id>/` (`diffusion/identity.rs`: the
  assignments with their tag, the curtain, the empty timeline) and `/{repo}/refs/<ref>/`
  (`diffusion/ref_table.rs`: the cached and the working copy's resolutions in a collapsed box).
- Checked byte for byte (CSRF tokens and brand aside) on a copy of the development database
  (its own MySQL, PHP from the `phabricator-phabricator` image on copies of the app and repo
  volumes, nginx with `rust/nginx`, the Rust service of this branch as uid 10001), with the
  dashboards seeded and indexed, as alice, emilio, valentin, bob and admin, a hidden repository
  checked on the copy (R3's view policy set to alice). Full `page-compare.py --style phabricator`
  runs (before the ref tables): without R2 imported, alice 700 same, 15 PHP's; emilio and
  valentin 650/5; bob 538/7; admin 701/28; with `--imported` (R2 imported with `bin/repository
  discover` and `refs` and the taskmaster, the queued publish tasks held), alice 715/17,
  emilio and valentin 665/7, bob 553/9, admin 716/30. The only differences are the known D9115
  emoji of the copy's data. What admin's run leaves to PHP are forms and dialogs without a
  Phabricator style (Herald, Harbormaster and dashboard edit forms admin may use) and the
  stacks of D1. The ref tables were checked on their pages as alice and bob.
- `page-compare.py` lists `NOT_FOUND_PAGES`, `POLICY_EXCEPTION_PAGES` (with the edit and
  application capabilities and the 403s) and `PROFILE_PAGES` (users' commits and "Manage"
  pages, subprojects, refs, identities, the row 21 404s and 403s) for every viewer.

## 2026-12-11 (coordinator): full write regression and the error pages on the dev stack

- Every write corpus on the dev stack, at f0fbf3feb9 (admin's token and session; alice's for
  the `-alice` files): web forms 625 scenarios in 52 corpora, 0 different; Conduit 752
  scenarios in 41 corpora, 3 different: `mozphab.json` "create a revision on top of D9102"
  (with and without `--wip`: the two `RevisionMergeConflictWorker` tasks queued in the other
  order) and `conduit2.json` "rename and describe R2 at once" (the repository row). Being
  fixed.
- Pages in the Phabricator style after the error pages (a99035943e): alice 707 same / 11
  PHP's, emilio and valentin 652 / 6, bob 540 / 8, admin 703 / 29; the only differences are
  D9115's emoji. Changeset Ajax answers: 0 different.
## 2026-12-11 (later): the two Conduit write regressions of the full run

The coordinator's full run of `parity/writes/*.json` on the development stack found two
differences; every other corpus was the same.

- **`conduit2.json`, "rename and describe R2 at once"**: a real Rust bug, there since the
  port of `diffusion.repository.edit` (1df2ff70b4). `"publish": true` on a repository which
  publishes has no effect (`repo:notify`, old `1`, new `1`), so PHP drops the transaction
  before `applyInternalEffects()` and R2's `details` get no `herald-disabled`; Rust dropped the
  transaction but kept its effect, writing `"herald-disabled":0`. It shows whenever R2's details
  have no `herald-disabled` key, as in the current development data. `plan()` now leaves the
  repository as it was for every transaction without effect (`tests/repository_edit.rs`:
  repository 4).
- **`mozphab.json`, the creations on top of D9102**: not a regression, and nothing changed in
  Rust or PHP. PHP queues the `RevisionMergeConflictWorker` tasks in two orders: the parent's
  inverse edit runs after the new revision commits (`didCommitTransactions()`), and its
  `queueChecks()` lists the parent and the new revision by `DifferentialRevisionQuery`'s
  order, `dateModified` then ID. When the parent is saved in the same second as the new
  revision, the new one comes first (as Rust always queues them); when it is saved in the next
  second, the parent comes first, as in the coordinator's run. `write-parity.py --sides
  php,php` shows the race (about one run in four on the copy). `tests/edit_update.rs`
  (`queues_the_merge_checks_of_new_revisions_like_php`) pins Rust's order.
- `write-parity.py`: a scenario with `races` (why PHP's rows depend on timing) runs again while
  the sides differ, up to four times in all, and is the same when one run is ("same after N
  runs"); `mozphab.json`'s four creations on top of D9102 have it.
- Checked on a copy of the development database (its own MySQL, PHP from the
  `phabricator-phabricator` image on copies of the app and repo volumes, nginx with
  `rust/nginx`, the Rust service of this branch as uid 10001): `conduit2.json` 37 same, 19
  PHP's, 0 different; `mozphab.json` 20 same, 6 PHP's, 0 different. Every
  `parity/writes/*.json` with admin's token: 518 same, 234 left to PHP, 0 different (none
  needed a second run). Every `parity/web-writes/*.json` (admin's session, the `-alice` ones
  with alice's): 337 same, 288 left to PHP, 0 different. Workspace tests with MySQL: 1952
  passed.

## 2026-12-12: write corpora which tested nothing

Several write corpora were all or mostly "left to PHP" on the development data, so they
checked nothing of Rust. Why, scenario by scenario (`write-parity.py` and
`web-write-parity.py` now print the reason of Rust's `421` after each "left to PHP"):

- **The wrong token or session.** The runs give admin's token or session to every file but the
  `-alice` ones, and most of these corpora were written for alice ("reject D1 (own
  revision)", "a diff alice can't see", "alice disables bob"): admin isn't D1's author nor D3's
  reviewer, and can't see alice's diffs. Renamed to `-alice`: `parity/writes/` `reject`,
  `accept`, `actions`, `users`, `mozphab-users`, `editor2`, `legacy`, `create`, and
  `parity/web-writes/` `actions`, `settings`, `differential-comment-edits`,
  `differential-inline-editor`, `projects`. `ai-change.json` stays admin's (alice can't see
  D4 and D5); `subscriptions.json` too: its setup subscribes admin now, and "own revision"
  is admin's D9103 (with alice, D7 is a revision she reviews, so every subscription there is
  automatic, and D5 is hidden from her by the dev stack's custom policy).
- **Data the dev stack moved.** A `createrevision` run outside `write-parity.py` attached diff
  9001 to a new D54 (2026-11-23): every creation and update with it went to PHP since ("diffs
  attached to revisions"). The scenarios using 9001–9003 (`create-alice`, `editor2-alice`,
  `legacy-alice`) detach them in their own `sql`, which `write-parity.py` now runs as
  `web-write-parity.py` does (before the call, on both sides, undone with the rest), and
  `scripts/seed-dev-update.sql` detaches them too. `projects-alice.json` named projects 1 and
  2, "Build Reviewers" and "Frontend Reviewers" in the old seed; they are 6 and 7 since the
  demo data, project 1 being `bmo-core-security`. `users-alice.json` edited "user 2 (herself
  in the seed)": phab-bot now, alice is 4.
- **Rust fallbacks broader than PHP's behaviour**, ported with tests:
  `differential.revision.edit` refuses AI change requests and approvals PHP refuses with its
  validation errors (`ai_change.rs`: every message of `validateRequest()`,
  `validateAction()` and the pending diff check, `PhutilNumber`'s `32,768` included) when the
  Conduit call has no other transaction than a comment, so that no other transaction type can
  add its errors; a Conduit approval whose value isn't an integer gets
  `ConduitIntParameterType`'s exception (`phab_conduit::edit::integer`, strict or
  form-encoded), raised once the revision is loaded, as `getConduitTransactions()` does.
  `user.edit` answers unknown users (`No object exists with ID/PHID`) and values which aren't
  booleans (`ConduitBoolParameterType`) with PHP's exceptions, in PHP's order (types, object,
  values). The messages were compared with PHP's on the copy (all the same). Herald's test
  console in the Phabricator style sent every post to PHP; the dry run's post answers only a
  redirect to the transcript, whatever the style, so Rust runs it there too (posts which render
  the form again stay PHP's: "forms of posts").
- **A Rust bug the corpora had hidden**: a new revision's empty title equals its initial empty
  one, so Rust dropped the transaction as without effect and created the revision; PHP
  validates it all the same ("Revisions must have a title."). Refusals now come before the
  no-effect check (`plan_title`).
- **PHP's own race**: the publish task of a new revision lists its tags by their edges'
  `dateCreated`, so Herald's tag and the transaction's swap when Herald adds its edge a second
  later (`--sides php,php` shows it): `races` on "create a revision with reviewers, a
  subscriber and a tag".

Before / after on a copy of the development database (its own MySQL, PHP from the
`phabricator-phabricator` image on copies of the app and repo volumes, nginx with
`rust/nginx`, the Rust service of this branch as uid 10001), same / left to PHP / different:

| corpus | before (admin) | after |
|---|---|---|
| `writes/create` → `create-alice` | 0 / 26 / 0 | 18 / 8 / 0 |
| `writes/reject` → `reject-alice` | 0 / 4 / 0 | 2 / 2 / 0 |
| `writes/actions` → `actions-alice` | 1 / 10 / 0 | 8 / 3 / 0 |
| `writes/accept` → `accept-alice` | 2 / 3 / 0 | 3 / 2 / 0 |
| `writes/editor2` → `editor2-alice` | 10 / 17 / 0 | 18 / 9 / 0 |
| `writes/legacy` → `legacy-alice` | 17 / 22 / 0 (coordinator's run) | 33 / 6 / 0 |
| `writes/ai-change` (admin) | 8 / 22 / 0 | 27 / 3 / 0 |
| `writes/users` → `users-alice` | 6 / 9 / 0 | 9 / 6 / 0 |
| `writes/mozphab-users` → `mozphab-users-alice` | 3 / 8 / 0 | 7 / 4 / 0 |
| `web-writes/actions` → `actions-alice` | 4 / 17 / 0 | 14 / 7 / 0 |
| `web-writes/settings` → `settings-alice` | 6 / 17 / 0 | 15 / 8 / 0 |
| `web-writes/differential-comment-edits` → `-alice` | 0 / 6 / 0 | 4 / 2 / 0 |
| `web-writes/differential-inline-editor` → `-alice` | 2 / 9 / 0 | 10 / 1 / 0 |
| `web-writes/projects` → `projects-alice` | 7 / 12 / 0 | 9 / 10 / 0 |
| `web-writes/subscriptions` (admin) | 4 / 4 / 0 | 3 / 5 / 0 |
| `web-writes/herald-transactions` (admin) | 1 / 8 / 0 | 3 / 6 / 0 |

What stays with PHP, by reason (each scenario's name says so, or the reason is a refusal):

- PHP's refusals, whose messages Rust doesn't write (Rust falls back rather than answer them):
  reviews and author actions PHP refuses (own revision, closed, already in that state, not the
  author; `reject-alice`, `accept-alice`, `actions-alice`, `legacy-alice`, `web-writes/actions-alice`),
  closes PHP refuses (`editor2-alice`), creations without a test plan, a diff or a title, diffs
  alice can't see or which don't exist, reviewers PHP refuses (`create-alice`, `legacy-alice`),
  bug IDs BMO doesn't confirm (`mozphab-users-alice`, 4), users alice may not edit or disable
  (`users-alice`, PHP's policy exceptions), custom field values PHP refuses (`editor2-alice`).
- Not ported: edits whose every transaction has no effect (`editor2-alice` 3,
  `subscriptions`, `projects-alice`), several actions in one edit, texts PHP reads as commit
  message fields, the `title` custom field and monograms of `user.edit`, creating users, comment
  actions (commandeer, reopen, close), inline editor's "save an edit", edits of removed comments
  or comments with remarkup effects, the request and approval of an AI change in one edit, the
  forms' own errors (AI change approvals, tokens, addresses, editor links on a refused domain),
  workflow and non-dialog posts, automatic subscriptions.
- `web-writes/spaces-create-alice.json` (1 / 8): alice has no "Can Create Spaces" on the
  development stack (the application's default, administrators); the scenarios need the
  `spaces.create` policy set to users, which their `sql` can't do (PHP caches the
  configuration). `saved-query-order-alice.json` (5 / 6): disabling builtin queries by key is
  for administrators (PHP's policy exception). `revision-edit-policies-alice.json` (3 / 6)
  and `policy-edit-alice.json` (7 / 7): policies which exclude alice and the scenarios named
  "left to PHP". `mozphab-no-bmo.json` is meant for carol's token, which the runs don't use.
- The other corpora the 2026-12-11 totals list with many PHP's (`dashboards`,
  `herald-webhook-forms`, `harbormaster-edit-forms`, `harbormaster`,
  `spaces`, `differential-diffs`, `fallbacks`, `relationships`) leave to PHP what their names
  say, or PHP's refusals and pages Rust has no Phabricator-style rendering of (the 404 of a
  missing build, space or revision, dialogs of refused commands).

Workspace tests with MySQL: 1953 passed.

## 2026-12-12 (later): PHP's refusals in Rust

Many write scenarios went to PHP only because PHP refuses them and Rust didn't write PHP's
answer. Rust answers them now, before anything is written (the tests check that no row
changes):

- **`differential.revision.edit`** (`edit/refusals.rs`), and the legacy `createcomment`,
  `createrevision`, `updaterevision` and `close`, which run it. Once the editor leaves an edit
  to PHP (valid edits don't validate twice, nor ask BMO twice), Rust checks whether PHP refuses
  it, and answers PHP's `PhabricatorApplicationTransactionValidationException` when every
  transaction of the call is one whose validation it knows: comments and texts without
  remarkup effects (which would add transactions), the review and author actions, "Close",
  "Commandeer" and "Reopen" (`validateAction()`'s texts: own revision, closed, already in that
  state, not the author, not accepted, `differential.allow-self-accept`, the `always-allow-*`
  settings, #secure-revision for "Request Review"), a title (too long), a summary or a test
  plan (`validateMessageCorpus()`, with the keys it parsed), a diff (unknown, attached to
  another revision or as an older version), users as reviewers (unknown, the author),
  Mozilla's Bugzilla bug ID (format, `bugzilla.require_bugs`, actors without a BMO account or
  identifier, and BMO's documented answers: no, 404, 500) and the AI change request (with
  `DifferentialAIChangeEditorExtension`'s error of a request with a diff update). PHP
  validates every type of the editor, even without a transaction of it: a new revision's
  missing title, test plan and diff are errors (missing fields are dropped on existing
  revisions, `setContinueOnMissingFields()`). The errors come in `getTransactionTypes()`'s
  order, which is neither the call's nor alphabetical: the custom fields, then the
  descendants of `DifferentialRevisionTransactionType` depth first, library by library
  (`PhutilSymbolLoader`): the actions, then the reviews (Accept, Reject and Resign extend
  `DifferentialRevisionReviewTransaction`), then the other types, then Mozilla's; checked on
  the copy with several errors at once. A diff the actor can't see raises the policy
  exception of `executeOne()` in the update's validation, over every other error: `[You Shall
  Not Pass: Restricted Differential Diff] (Can View) ... // <author> can take this action. The
  author of a diff can see it.` (`diff_search::rejection()`, for diffs without a revision whose
  own view policy the actor fails); `differential.getrawdiff`, `getdiff`, `setdiffproperty`,
  `createrevision` and `updaterevision` raise it the same way.
- **`user.edit`**: the policy exceptions of disabling users without "Can Disable Users" and of
  an empty edit of another user (`CAN_EDIT`, "Only you can edit your information."), for global
  policies (`phab_conduit::edit::policy_exception()`), and several validation errors at once.
- **The comment form** drops the revision actions the viewer can't take, as PHP's form does
  (their fields have no comment action: `isActionAvailable()`, the same `validateAction()`),
  and "Close" is ported. A post which then amounts to an empty comment alone gets PHP's
  "Empty Comment" dialog (`PhabricatorApplicationTransactionNoEffectResponse`) as a page,
  when nothing else comes with it: no inline comment in a pending state (which makes an inline
  state transaction, even without effect) and no implicit subscription (even an empty comment
  subscribes its author, `isCommentTransaction()`, and PHP then asks whether to apply that):
  "accept D6 (abandoned)", "request review of D1 (needs review already)", "reopen D6". "Accept
  D1" by its author with a comment posts the comment alone. (A blank comment is posted: PHP
  saves it.)
- **Subscribe and Unsubscribe** of a revision's author or reviewer: PHP's "Automatically
  Subscribed" dialog, as a page.

The parity scripts compare more: `write-parity.py` compares the texts of the errors
(`error_info`), not only their codes, and `web-write-parity.py` the pages of answers which
aren't redirects, when Rust draws them in the Phabricator style (CSRF tokens and the brand
aside, as `page-compare.py`). That comparison found dialogs Rust drew in its own layout for
viewers in the Phabricator style, after a post but before any write: the profile menus'
("Mandatory Item", "Not Defaultable", "Already Default"), a saved form's "Already Editable",
Harbormaster's buildable commands and manual runs, Diffusion's repository actions, the
session terminations. They are PHP's now (`style::Unwritten`: replaying the post can't write
twice); the pages Rust keeps in its own layout after a form, as a write may be behind them,
stay so by design and aren't compared. New scenarios: `parity/writes/refusals-alice.json` and
`parity/web-writes/refusals-alice.json` (alice's token and session), `getdiff.json`'s hidden
diff. PHP's races: `races` on `mozphab.json`'s creation depending on D9102 and
`legacy-alice.json`'s "createrevision with a tag", which the runs hit.

Every `parity/writes/*.json` (admin's token, alice's for the `-alice` files) and
`parity/web-writes/*.json` (admin's session, alice's for the `-alice` files) on a copy of the
development database (its own MySQL, PHP from the `phabricator-phabricator` image on copies of
the app and repo volumes, nginx with `rust/nginx`, the Rust service as uid 10001), before (this
branch's base, da7ee089dd) and after, same / left to PHP / different, for the corpora which
changed (the web "before" compared statuses and rows only):

| corpus | before | after |
|---|---|---|
| `writes/accept-alice` | 3 / 2 / 0 | 5 / 0 / 0 |
| `writes/actions-alice` | 8 / 3 / 0 | 11 / 0 / 0 |
| `writes/ai-change` | 27 / 3 / 0 | 29 / 1 / 0 |
| `writes/create-alice` | 18 / 8 / 0 | 26 / 0 / 0 |
| `writes/editor2-alice` | 18 / 9 / 0 | 23 / 4 / 0 |
| `writes/legacy-alice` | 33 / 6 / 0 | 37 / 2 / 0 |
| `writes/merge-checks` | 6 / 2 / 0 | 8 / 0 / 0 |
| `writes/mozphab` | 19 / 6 / 1 (PHP's race) | 22 / 4 / 0 |
| `writes/mozphab-users-alice` | 7 / 4 / 0 | 11 / 0 / 0 |
| `writes/refusals-alice` | (new) | 24 / 0 / 0 |
| `writes/reject-alice` | 2 / 2 / 0 | 3 / 1 / 0 |
| `writes/reviewers` | 9 / 2 / 0 | 10 / 1 / 0 |
| `writes/several` | 9 / 4 / 0 | 11 / 2 / 0 |
| `writes/users-alice` | 9 / 6 / 0 | 12 / 3 / 0 |
| `web-writes/actions-alice` | 14 / 7 / 0 | 20 / 1 / 0 |
| `web-writes/inlines` | 5 / 1 / 0 | 6 / 0 / 0 |
| `web-writes/refusals-alice` | (new) | 8 / 0 / 0 |
| `web-writes/subscriptions` | 3 / 5 / 0 | 5 / 3 / 0 |
| `web-writes/diffusion-admin` | 11 / 9 / 0 | 10 / 10 / 0 (`Unwritten`) |
| `web-writes/editengine-forms` | 17 / 8 / 0 | 16 / 9 / 0 (`Unwritten`) |
| `web-writes/harbormaster-forms` | 12 / 8 / 0 | 8 / 12 / 0 (`Unwritten`) |
| `web-writes/menu-items` | 16 / 5 / 0 | 12 / 9 / 0 (`Unwritten`) |
| `web-writes/settings-alice` | 15 / 8 / 0 | 13 / 10 / 0 (`Unwritten`) |

Totals: `parity/writes/` 595 / 156 / 1 (752 scenarios) before, 659 / 117 / 0 (776) after;
`parity/web-writes/` 371 / 254 / 0 (625) before, 376 / 257 / 0 (633) after. The scenarios
`Unwritten` moves to PHP were "same" on their status alone: Rust's page was its own layout, not
PHP's. Workspace tests with MySQL: 1959 passed.

Still left to PHP:

- "Commandeer" (the author and reviewers swap), "Reopen" where configuration allows it, and
  several valid actions in one edit ("accept and reject": PHP applies both).
- Edits without effect which PHP's editor continues on (Conduit, the subscribe action, the
  project and Herald forms): PHP saves the object, runs Herald and publishes all the same.
- The comment form's other dialogs: actions with no effect ("N Action(s) Have No Effect",
  "Post as Comment"), an empty comment with inline states or an implicit subscription ("Action
  With No Effect", "Apply Remaining Actions"); blank comments.
- Refusals with transactions whose validation isn't ported (subscribers, tags, policies,
  other custom fields, AI change approvals, remarkup with effects), diffs hidden by their
  revision or repository alone, policy exceptions of custom or project policies, BMO's other
  answers and failed requests (which PHP logs).
- The forms' own errors (addresses, tokens, project names) and the web's policy exceptions.

## 2026-12-12 (coordinator): the refusals verified on the dev stack

- Every write corpus on the dev stack at 806261ed2a (alice's token and session for `-alice`
  files, admin's otherwise): Conduit 776 scenarios, 659 same, 0 different; web forms 633
  scenarios, 376 same, 0 different. The same totals as on the agent's copy.

## 2026-12-13: what the revision editor still left to PHP

The five gaps the 2026-12-12 (later) section listed, ported in that order, each step committed once
its corpora showed no difference:

- **"Commandeer" and "Reopen"** (`edit.rs`, `plan_commandeer()`; `edit/reviewers.rs`,
  `swapped()`). Commandeering sets the author to the actor, then the reviewers transaction
  `expandTransaction()` adds (`newSwapReviewersTransaction()`: `-` of the actor, `+` of the old
  author, without the author check, as `setIsCommandeerSideEffect()` skips it), and the status
  `updateReviewStatus()` derives from the new reviewers (an accept of the actor's goes with them).
  It needs `CAN_EDIT`; abandoned revisions may be commandeered (PHI985), published ones and one's
  own are PHP's refusals, which Rust already answered. With other actions than a title or texts
  it stays with PHP. "Reopen" sets "needs-review" (then "accepted" if the accepts still count) and
  queues the stack's merge checks as abandoning does; it needs `differential.allow-reopen`
  (false on the dev stack, where every reopen is PHP's refusal, which Rust answers) and `CAN_EDIT`.
  The comment form takes both (`web_edit.rs`'s `ACTIONS`).
- **Several actions in one edit** (`plan_review_actions()`). PHP validates every action against
  the revision as loaded, computes each review's reviewers then (`adjustTransactionValues()`,
  `getActionOptions()`), and applies them in the request's order: each review writes its rows as
  the previous one left them, the last status wins. Rust does the same for any reviews and
  revision actions, once each, with reviewer, subscriber and tag edits; one refused action refuses
  the edit (PHP's errors, as before). Still PHP's: several actions with a new diff, closing or a
  stack edit, reviewers of a new revision with an author action, "Commandeer" with other actions.
  `differential.allow-self-accept` now lets the author accept, as PHP does (it was left to PHP).
  PHP's comment form only posts one revision action (the conflict key is the browser's); Rust
  applies what is posted, as PHP's controller does.
- **Edits without effect** which PHP's editors save and publish anyway (`continueOnNoEffect`):
  Conduit and the edit form of revisions, the subscribe action (whose controller continues on no
  effect: it now runs with the edit form's source, `Source::EditForm`, which only differs from
  the web's by that), `project.edit` and every project form, and Herald's rule forms and
  "Disable". The object is saved (its `dateModified`), Herald runs and its transcript is written,
  and the publish task is queued with no transaction, as PHP does. The daemons' edits without
  effect stay with PHP.
- **The comment form's other no-effect dialogs** (`web_edit.rs`, `no_effect_dialog()`;
  `edit::comment_no_effect()` plans the edit again, dropping what has no effect, without
  writing): "Action With No Effect" / "Actions With No Effect" (something else takes effect,
  the author's implicit subscription by an empty comment included), "Post as Comment" (a comment
  with text), "Action Has No Effect" / "Actions Have No Effect", with
  `getNoEffectDescription()`'s texts and, for the first two, the post's fields as hidden inputs
  (`getPassthroughRequestParameters()`, sorted as `flattenData()` sorts them) and `__continue__`;
  the continue post stays with PHP. A no-effect subscriber edit merged with the commenter's
  implicit subscription has an effect, so PHP saves it (and so does Rust). Inline states
  without effect with an empty comment stay with PHP.
- **Policy exceptions of custom and project policies** (`error_pages.rs`, `explanation()`): for
  an object or application the viewer sees, `getPolicyExplanation()` names a project by its
  handle (`Members of the project "Restricted Project"` when the viewer can't see it, `Unknown
  Object (Project)` when it doesn't exist), and a custom policy is followed by its rules
  (`PhabricatorPolicyRulesView` in `phui-policy-section-view-rules`, rendered when the
  exception is raised, so its CSS comes before the dialog's, as in PHP). Checked on a copy with
  revisions whose edit policy was set to the dev stack's custom policy, a visible project, a
  project alice can't see and one which doesn't exist (`/differential/revision/edit/<id>/` as
  alice: same). No page of the development data shows one (alice can edit every revision she
  sees), so no page was added to `page-compare.py`'s list; `tests/styles.rs` checks it.

New scenarios: `parity/writes/commandeer.json` (admin; its reopen scenarios compare writes when
`differential.allow-reopen` is set, refusals otherwise), `several-actions-alice.json` (alice;
the self-accepts compare writes with `differential.allow-self-accept` set, refusals otherwise),
`no-effect.json` (admin); `parity/web-writes/commandeer.json` (admin's session),
`several-actions-alice.json` (alice's), `no-effect-dialogs.json` (admin's). Checked with the
options set on the copy too: same. No `races` were added.

Every `parity/writes/*.json` (admin's token, alice's for the `-alice` files) and
`parity/web-writes/*.json` (admin's session, alice's for the `-alice` files) on a copy of the
development database (its own MySQL, PHP from the `phabricator-phabricator` image on copies of
the app and repo volumes, nginx with `rust/nginx`, the Rust service as uid 10001), before (this
branch's base, 6814fea5ad) and after, same / left to PHP / different, for the corpora which
changed:

| corpus | before | after |
|---|---|---|
| `writes/commandeer` | (new) | 14 / 0 / 0 |
| `writes/editor2-alice` | 23 / 4 / 0 | 26 / 1 / 0 |
| `writes/fields` | 3 / 2 / 0 | 4 / 1 / 0 |
| `writes/inline-done` | 8 / 5 / 0 | 9 / 4 / 0 |
| `writes/no-effect` | (new) | 7 / 0 / 0 |
| `writes/projects` | 29 / 18 / 0 | 31 / 16 / 0 |
| `writes/reject-alice` | 3 / 1 / 0 | 4 / 0 / 0 |
| `writes/reviewers` | 10 / 1 / 0 | 11 / 0 / 0 |
| `writes/several-actions-alice` | (new) | 19 / 0 / 0 |
| `writes/subscribers-projects` | 10 / 1 / 0 | 11 / 0 / 0 |
| `web-writes/actions-alice` | 20 / 1 / 0 | 21 / 0 / 0 |
| `web-writes/commandeer` | (new) | 5 / 0 / 0 |
| `web-writes/fallbacks` | 2 / 12 / 0 | 3 / 11 / 0 |
| `web-writes/herald-rules` | 9 / 5 / 0 | 11 / 3 / 0 |
| `web-writes/herald-transactions` | 3 / 6 / 0 | 4 / 5 / 0 |
| `web-writes/lists` | 16 / 3 / 0 | 18 / 1 / 0 |
| `web-writes/no-effect-dialogs` | (new) | 7 / 0 / 0 |
| `web-writes/project-members` | 8 / 3 / 0 | 10 / 1 / 0 |
| `web-writes/projects-alice` | 9 / 10 / 0 | 12 / 7 / 0 |
| `web-writes/several-actions-alice` | (new) | 4 / 0 / 0 |
| `web-writes/subscriptions` | 5 / 3 / 0 | 7 / 1 / 0 |

Totals: `parity/writes/` 659 / 117 / 0 (776 scenarios) before, 709 / 107 / 0 (816) after;
`parity/web-writes/` 376 / 257 / 0 (633) before, 406 / 243 / 0 (649) after. Workspace tests
with MySQL: 1962 passed.

Still left to PHP:

- Several actions with a new diff, closing or a stack edit; "Commandeer" with other actions;
  reviewers of new revisions with an author action; the daemons' edits without effect.
- The comment form's "continue" posts (`__continue__`), inline states without effect with an
  empty comment.
- Policy exceptions with Spaces, of applications the viewer can't see, and extended policies;
  custom policies whose rules Rust can't render (unknown rule classes) go to PHP as before.
- Refusals with transactions whose validation isn't ported, BMO's other answers, and the forms'
  own errors (unchanged since 2026-12-12).

## 2026-12-14: continue posts, more combined actions, the daemons' edits without effect and the remaining policy exceptions

What the 2026-12-13 section left to PHP, ported in that order, each step committed once its
tests and corpora showed no difference:

- **The comment form's "continue" posts** (`web_edit.rs`, `__continue__`; `edit.rs`,
  `Source::Web { continues }`, `continues_on_no_effect()`). After a no-effect dialog the form
  posts the same fields again with `__continue__`; the editor then drops what has no effect
  (`setContinueOnNoEffect(true)`) and saves and publishes the revision even when nothing is
  left, as Conduit's and the edit form's edits do. An empty comment continued subscribes its
  author alone (`applyImplicitCC()`, then the comment is dropped). An empty comment with pending
  inline states makes the inline state transaction alone, no comment and no subscription (the
  form's `newInlineStateTransaction()`); it needs `CAN_EDIT`. Previews (`__preview__`) stay
  with PHP.
- **More actions in one edit** (`check_combination()`, `plan_review_actions()`).
  "Commandeer" goes with a title, texts, subscribers, tags, custom fields or muting; with
  reviews, other revision actions, reviewer edits or a diff, PHP writes two reviewer
  transactions whose old values it computed before either applies, which stays with PHP.
  "Close" goes with other revision actions, reviews and reviewer edits: it is validated with
  them against the revision before the edit (`check_close()`: accepted, `CAN_EDIT`, the author
  or `differential.always-allow-close`; drafts stay with PHP) and sets the status, with
  `wasAcceptedBeforeClose`, at its place in the order. With "Request Review" (its own rule) or
  a diff it stays with PHP. New revisions with reviewers and an author action ("Plan Changes")
  are Rust's. Several actions with a new diff or a stack edit stay with PHP: a new diff voids
  the reviews the other actions would see, and PHP's reviewer transactions then hold old
  values computed before the update, which the planner doesn't model.
- **The daemons' edits without effect** (`Source::Daemon` in `saves_without_effect()`): a commit
  closing a revision which is published and linked to it already
  (`DiffusionUpdateObjectAfterCommitWorker`) saves the revision and queues its publish task with
  no transaction, as PHP does.
  Harbormaster's status updates never have this case (PHP returns early when the status is
  unchanged).
- **The remaining policy exceptions** (`error_pages.rs`), byte for byte with PHP in the
  Phabricator style:
  - with Spaces, a project or repository in a space the viewer can't see is rejected for its
    space first (`rejectObjectFromSpace()`): the rejection alone, no capability or list, titled
    with the handle the handle query can't load from the space ("Unknown Object (Project)",
    `buildSpacesWhereClause()`); in a space the viewer sees, the policy is explained as before
    (`view_rejection_in_space()`, `phab_policy::filter::can_see_space()`). The objects of the
    other rejections have no space, so Spaces no longer send them to PHP;
  - an application the viewer can't see ("Restricted Application", the application's view
    policy explained; `application_view_rejection()`, `WebUser::require_application_or_reject()`)
    on the revision and diff pages;
  - extended policies: a revision hidden by its repository is rejected with its own view policy
    (`DifferentialRevisionQuery` drops it before the policy filter, `didRejectResult()`); a diff
    without a revision whose own policy the viewer passes, hidden by its repository, with the
    repository's (`applyExtendedPolicyChecks()`), on its page and in Conduit's error
    (`diff_search.rs`, `DiffLookup::Denied { policy }`; that page drew the diff's own policy
    before, which no page of the development data showed).
  Checked with `page-compare.py --style phabricator` as alice on the copy: a revision in a
  repository she can't see, a diff in such a repository (the page, its changesets and the attach
  route), the Differential application restricted to administrators (`/D1`, `/D3`, a diff), and
  with Spaces (a default space, a secret one holding a project and a repository): the space
  rejections and every page of the default list. With Spaces, the project and repository
  searches (their "Spaces" field) and the repository management pages (the policies panel) were
  Rust's and differed from PHP; they now go to PHP when spaces exist. The default list with
  Spaces: 0 different besides the four pages with the badly imported emoji (as without them).

New scenarios: `parity/writes/commandeer-with.json` (admin), `close-alice.json` (alice, D2),
`create-actions.json` (admin); `parity/web-writes/continue.json` (admin's session),
`continue-alice.json` (alice's; pending inline states set up on D1), `commandeer-with.json`
(admin's), `close-alice.json` (alice's); `parity/workers/update-after-commit.json` gained "close
D1 with C2 again, published and linked already". No `races` were added.

Every `parity/writes/*.json` (admin's token, alice's for the `-alice` files) and
`parity/web-writes/*.json` (admin's session, alice's for the `-alice` files) on a copy of the
development database (its own MySQL, PHP from the `phabricator-phabricator` image on copies of
the app and repo volumes, nginx with `rust/nginx`, the Rust service as uid 10001), before (this
branch's base, c1c9e8dad2) and after, same / left to PHP / different, for the corpora which
changed:

| corpus | before | after |
|---|---|---|
| `writes/close-alice` | (new) | 11 / 1 / 0 |
| `writes/commandeer-with` | (new) | 6 / 3 / 0 |
| `writes/create-actions` | (new) | 3 / 0 / 0 |
| `web-writes/close-alice` | (new) | 3 / 0 / 0 |
| `web-writes/commandeer-with` | (new) | 2 / 1 / 0 |
| `web-writes/continue` | (new) | 8 / 0 / 0 |
| `web-writes/continue-alice` | (new) | 6 / 0 / 0 |
| `web-writes/fallbacks` | 3 / 11 / 0 | 4 / 10 / 0 |
| `workers/update-after-commit` | 16 / 3 / 0 | 17 / 3 / 0 |

Totals: `parity/writes/` 709 / 107 / 0 (816 scenarios) before, 729 / 111 / 0 (840) after;
`parity/web-writes/` 406 / 243 / 0 (649) before, 426 / 243 / 0 (669) after. Workspace tests
with MySQL: 1966 passed.

Still left to PHP:

- Several actions with a new diff or a stack edit; "Commandeer" with reviews, revision actions,
  reviewer edits or a diff; "Close" with "Request Review" or a diff, and closes of drafts.
- The comment form's previews (`__preview__`) and drafts' workflows.
- Project and repository searches and repository management pages when spaces exist;
  custom policies whose rules Rust can't render, diffs whose repository doesn't load
  ("<bad-ref>"), as before.
- Refusals with transactions whose validation isn't ported, BMO's other answers, and the forms'
  own errors (unchanged since 2026-12-12).

## 2026-12-14 (coordinator): verified on the dev stack

- Every write corpus on the dev stack at 08f474731c (the Rust service rebuilt there; alice's token
  and session for `-alice` files, admin's otherwise): Conduit 840 scenarios, 729 same, 111 left to
  PHP, 0 different; web forms 669 scenarios, 426 same, 243 left to PHP, 0 different. The same
  totals as on the agent's copy, a verdict for every scenario.

## 2026-12-15: Spaces in the searches and repository management, "Commandeer" with reviews, "Close" with "Request Review" and closes of drafts

What the 2026-12-14 section left to PHP, ported in that order, each step committed once its
tests and corpora showed no difference:

- **Project and repository searches and the repository management pages with Spaces**
  (`system/spaces.rs`'s `ViewerSpaces`), byte for byte with PHP in the Phabricator style. The
  searches get the "Spaces" field before "Order By" (`PhabricatorSpacesSearchEngineExtension`,
  `search_form::spaces_control()`) when the viewer sees more than one space; objects of archived
  spaces are left out (`withSpaceIsArchived(false)`); each item in a space other than the
  default one is prefixed with its space (`PHUISpacesNamespaceContextView`, `ObjectItem.space`),
  in the project and repository lists, the home page and dashboard panels and users' profile
  projects. The repository management pages: "Visible To" names the repository's space before
  its policy when the viewer sees several spaces, and the Policies icon is grey only when the
  repository's space is the viewer's default one (`PhabricatorUser::getDefaultSpacePHID()`).
  Handles of objects in a space the viewer can't see are unknown, not restricted
  (`buildSpacesWhereClause()`; `drop_hidden_by_space()` in the page handles, relationships and
  Harbormaster's handles): those pages go to PHP, which names them "Unknown Object". Checked
  with `page-compare.py --style phabricator` on the copy with four spaces (a default one, a
  secret one for admin, an archived one, a public one; projects and repositories in each), as
  admin and alice, and with alice seeing one space, without a default space, and with a project
  and a repository in an archived space: every page of the default list the same, besides the
  pages with the badly imported emoji (as without Spaces). With the final binary and these
  spaces, the default list as admin (650 same, 68 PHP's) and alice (651, 67) and the viewer
  pages of emilio (619, 39), valentin (619, 39) and bob (496, 52): only the D9115 pages with
  the badly imported emoji differ. Conduit's `project.search` (shadow
  only) still ignores `withSpaceIsArchived()`.
- **"Commandeer" with reviews, revision actions and reviewer edits** (`plan_review_actions()`,
  `plan_commandeer()`, `reviewers::values()`, `reviewers::apply()`). PHP computes the old and
  new values of both reviewer transactions (the swap `newSwapReviewersTransaction()` adds, and
  an explicit reviewer edit) from the reviewers the revision was loaded with
  (`adjustTransactionValues()`), before any transaction applies; each then applies at its place
  in the order to the rows as the reviews before it left them
  (`DifferentialRevisionReviewersTransaction::applyExternalEffects()`: rows of the old value
  missing from the new one deleted, entries whose status differs from the old value updated,
  or inserted when the row doesn't exist; a review's `applyReviewerEffect()` inserts the rows
  it needs too). Both are validated against the revision before the edit: commandeering and
  adding the author before as a reviewer is refused with PHP's error ("The author of a revision
  can not be a reviewer."). Reviews and reviewer edits without commandeering apply in order
  the same way.
- **"Close" with "Request Review", and closes of drafts** (`check_combination()`,
  `plan_states()`, `broadcast()`). The actions apply in order: "Request Review" after closing
  opens the revision again (needs review, `wasAcceptedBeforeClose` kept), "Request Review"
  before closing leaves it closed, not accepted when it closes; the `draft.broadcast` property
  is set before or after the close's properties, which matters for revisions without it.
  Closing a draft (by its author or a commit, T13300) broadcasts it (`setShouldBroadcast(true)`):
  its first broadcast (`didApplyTransactions()` compares with the revision before the edit),
  which the publish task's `firstBroadcast` and Herald (no "draft" forbidden actions) see.
  "Request Review" of an accepted revision which never broadcast stays with PHP (an unusual
  state, as before).
- **Several actions with a new diff or a stack edit: still PHP's.** The new diff expands into a
  void (`DifferentialRevisionVoidTransaction`) whose reviewer list is computed from the rows
  before the edit (`generateNewValue()` in `adjustTransactionValues()`) and which applies at its
  place in the order: after a review earlier in the order, it voids that review too (`accept`
  then `update` leaves the accept voided, `update` then `accept` doesn't), and every review's
  `lastActionDiffPHID` is the new diff whatever the order (the update's internal effect comes
  before every external one). The Rust editor plans one void before every action
  (`plan_void()` marks the rows voided at planning, `write_void()` writes it before the
  actions' rows), and its update planning (status back to review, line counts, Herald with the
  new diff, build plans) assumes no review in the same edit. Modelling it means planning the
  void as an ordered step against the rows as they are at its place and writing it there, and
  reviews against the new active diff; a stack edit of an existing revision adds the parent and
  child edges' inverse edits on the linked revisions (sub-editors, merge-conflict rechecks)
  with the other actions. Left for a later step.
- **The comment form's previews (`__preview__`) and drafts' workflows: still PHP's.** A preview
  saves the viewer's versioned draft (`PhabricatorVersionedDraft`, the draft engine's
  "has draft" state), runs the editor in preview mode and answers the would-be transactions
  rendered as a timeline (`PhabricatorApplicationTransactionResponse` with
  `newCommentPreviewContent()`: the draft inline comments' previews), which Rust doesn't draw.

New scenarios: `parity/writes/commandeer-reviews.json` (admin: commandeering D4, D3 and D2 with
accepts, rejections, resignations and reviewer edits in both orders, PHP's refusals, a blocking
reviewer, the author reviewing; reviews and reviewer edits in both orders without
commandeering), `parity/web-writes/commandeer-reviews.json` (admin's session, the comment
form); `parity/writes/close-alice.json` and `parity/web-writes/close-alice.json` gained "Close"
with "Request Review" in both orders (with and without the `draft.broadcast` property) and
closes of drafts; `parity/workers/update-after-commit.json` gained "close D1, a draft in review
(changes planned, not broadcast), with C2". Scenario names which said "left to PHP" lost it.

Every `parity/writes/*.json` (admin's token, alice's for the `-alice` files) and
`parity/web-writes/*.json` (admin's session, alice's for the `-alice` files) on copies of the
development database (their own MySQL, PHP from the `phabricator-phabricator` image on copies of
the app and repo volumes, nginx with `rust/nginx`, the Rust service as uid 10001; three such
copies ran a third of the corpora each), before (the 2026-12-14 section) and after, same / left
to PHP / different, for the corpora which changed:

| corpus | before | after |
|---|---|---|
| `writes/close-alice` | 11 / 1 / 0 | 21 / 2 / 0 |
| `writes/commandeer-reviews` | (new) | 30 / 0 / 0 |
| `writes/commandeer-with` | 6 / 3 / 0 | 8 / 1 / 0 |
| `writes/several` | 11 / 2 / 0 | 12 / 1 / 0 |
| `web-writes/close-alice` | 3 / 0 / 0 | 6 / 0 / 0 |
| `web-writes/commandeer-reviews` | (new) | 6 / 0 / 0 |
| `web-writes/commandeer-with` | 2 / 1 / 0 | 3 / 0 / 0 |
| `workers/update-after-commit` | 17 / 3 / 0 | 19 / 2 / 0 |
Totals: `parity/writes/` 729 / 111 / 0 (840 scenarios) before, 772 / 109 / 0 (881) after;
`parity/web-writes/` 426 / 243 / 0 (669) before, W772 / 109 / 0 (881) after. Workspace tests with
MySQL: 1970 passed.

Still left to PHP:

- Several actions with a new diff or a stack edit; "Commandeer" or "Close" with a diff (the
  diff's void, ordered with the reviews, above).
- "Request Review" of an accepted revision which never broadcast.
- The comment form's previews (`__preview__`) and drafts' workflows.
- Custom policies whose rules Rust can't render, diffs whose repository doesn't load
  ("<bad-ref>"), as before; Conduit's `project.search` with archived spaces (shadow only).
- Refusals with transactions whose validation isn't ported, BMO's other answers, and the forms'
  own errors (unchanged since 2026-12-12).

## 2026-12-16: a new diff with other actions, stack edits of existing revisions, the comment form's previews, "Request Review" of revisions which never broadcast, archived spaces in `project.search`

What the 2026-12-15 section left to PHP, ported in that order, each step committed once its
tests and corpora showed no difference:

- **The diff's void as an ordered step, and several actions with a new diff**
  (`plan_review_actions()`, `plan_update()`, `write_actions()`). A new diff is now one of the
  ordered actions: its internal effect on the status at its place (needs revision, changes
  planned or abandoned back to needs review, or draft when the revision doesn't broadcast) and
  its void (`DifferentialRevisionVoidTransaction`), whose reviewers come from the rows before the
  edit (`generateNewValue()` in `adjustTransactionValues()`, sticky accepts kept unless forced)
  and which applies at its place to the rows as the actions before it left them: `accept` then
  `update` leaves the new accept voided, `update` then `accept` doesn't. Every review acts on the
  new diff (`lastActionDiffPHID`), the active one once the internal effects apply. Author
  actions are written at their place too (the late author actions of before are gone). This
  covers reviews, revision actions and reviewer edits with a new diff, "Commandeer" with a diff
  and "Close" with a diff.
- **Stack edits of existing revisions, alone and with other actions** (`write_actions()`,
  `write_edges()`, `write_inverse_edits()`). The edge transaction (parents or children) is
  saved at its place in the order; the edges are written with the external effects and the
  inverse edits on the linked revisions (`didCommitTransactions()`) after the status
  transaction, before or after the new diff's view states as the stack comes before or after
  the update in the order, then the remarkup's, a commit's and the mute's inverse edits.
  "Commandeer" and "Request Review" combine with a stack edit.
- **The comment form's previews (`__preview__`)** (`web_edit::preview()`,
  `edit::preview()`, `timeline::preview()`), Ajax in the Phabricator style, byte for byte with
  PHP. The versioned draft is saved first when the post's `draft.version` is current
  (`loadDraftVersion()`: the viewer's last transaction on the revision, compared as PHP compares
  an integer and a null; `loadOrCreateDraft()` keeps the newest draft's version and updates its
  `comment`, `metadata` and `actions`, decoded as `phutil_json_decode()` decodes them) with the
  draft engine's "has draft" edge (`synchronize()`). The would-be transactions come from the
  editor itself: the edit is planned as a post would be (continuing on no effect, an empty
  comment alone previewing nothing), then written in a database transaction which is rolled
  back, its transactions and comment kept instead of saved and nothing written after the
  comments (no status transaction, inverse edits, Herald or publishing, as PHP's preview returns
  after `sortTransactions()`). They render as `PhabricatorApplicationTransactionResponse` draws
  them: `buildEvents()` without hiding, each event without anchor, date or edit actions and with
  "PREVIEW" (`renderExtra()`), the comment's span with a null PHID, the shell with the
  `anchor-container` sigil alone; the editor's three markups of the comment (mentioned users and
  objects, `extractPHIDsFromMentions()` and `expandRemarkupBlockTransactions()`) number their
  views' metadata first, and the comment's `didMarkupText()` requires the remarkup style as the
  engine is built, which orders the answer's resources. The metadata block is the post's
  `__metablock__`. The rolled-back transaction leaves gaps in the `differential_reviewer`
  counter when a preview adds reviewers (no ID shows); the transactions and comments take no ID.
  Left to PHP (421, before anything is written): previews with draft inline comments (PHP draws
  them apart, `newCommentPreviewContent()`'s `PHUIDiffInlineCommentPreviewListView`), with a new
  diff or file references, reviewer changes without additions or removals (resigning,
  commandeering: titles Rust doesn't draw), reviews by people who don't review (as for posts),
  view data whose diffs aren't the revision's (`DifferentialRevisionTimelineEngine` loads them,
  and fails without), without Ajax (a redirect) and in the modern style.
- **"Request Review" of an accepted revision which never broadcast** (`check_author_action()`):
  the author may request review of any open revision not in review, its first broadcast as for
  drafts.
- **Conduit's `project.search` with archived spaces** (shadow): once spaces exist, the projects
  of archived spaces, and those without a space while the default one is archived, are left out
  (`withSpaceIsArchived(false)`, which `PhabricatorSpacesSearchEngineExtension` adds);
  `project.query` doesn't. Checked with `scripts/shadow-replay.py` (which now takes
  `PHAB_COMPARE_PROXY`, `PHAB_COMPARE_NGINX` and `PHAB_COMPARE_RUST`) on the copy with a default
  space, an archived one holding two projects and an open one holding a third, as admin and
  alice: `parity/projects-spaces.json` and `parity/projects.json`, no difference.

New scenarios: `parity/writes/update-actions.json` (admin) and `update-actions-alice.json`
(alice): new diffs with accepts, rejections, resignations, reviewer edits and revision actions
in both orders, accepts sticky or not, "Commandeer" and "Close" with a diff, PHP's refusals;
`parity/writes/stack-actions.json` and `stack-actions-alice.json`: parents and children of
existing revisions with titles, summaries, reviews, revision actions, subscribers, comments
mentioning revisions, "Commandeer", "Request Review" and a new diff, in both orders; `parity/writes/request-review-alice.json` and
`parity/web-writes/request-review-alice.json`: "Request Review" of accepted revisions which
never broadcast; `parity/web-writes/previews.json` and `previews-alice.json`: previews of
comments (remarkup, mentions of users, projects, other revisions and the revision itself,
icons), of actions with and without comments, empty, stale and missing draft versions, a draft
saved before, missing or foreign view data; `parity/projects-spaces.json` (shadow).

Every `parity/writes/*.json` (admin's token, alice's for the `-alice` files) and
`parity/web-writes/*.json` (admin's session, alice's for the `-alice` files) on copies of the
development database (their own MySQL, PHP from the `phabricator-phabricator` image on copies of
the app and repo volumes, nginx with `rust/nginx`, the Rust service as uid 10001; three such
copies ran a third of the corpora each), and `parity/workers/update-after-commit.json`
(`worker-parity.py` with the new `phab-worker`), before (the 2026-12-15 binary, rerun on the
corpora which could change) and after, same / left to PHP / different, for the corpora which
changed:

| corpus | before | after |
|---|---|---|
| `writes/close-alice` | 21 / 2 / 0 | 23 / 0 / 0 |
| `writes/editor2-alice` | 26 / 1 / 0 | 27 / 0 / 0 |
| `writes/several` | 12 / 1 / 0 | 13 / 0 / 0 |
| `writes/request-review-alice` | (new) | 4 / 0 / 0 |
| `writes/stack-actions` | (new) | 9 / 1 / 0 |
| `writes/stack-actions-alice` | (new) | 6 / 0 / 0 |
| `writes/update-actions` | (new) | 16 / 0 / 0 |
| `writes/update-actions-alice` | (new) | 16 / 0 / 0 |
| `web-writes/previews` | (new) | 14 / 9 / 0 |
| `web-writes/previews-alice` | (new) | 8 / 0 / 0 |
| `web-writes/request-review-alice` | (new) | 2 / 0 / 0 |

`workers/update-after-commit` is unchanged (19 / 2 / 0). Totals: `parity/writes/` 772 / 109 / 0
(881 scenarios) before, 827 / 106 / 0 (933) after; `parity/web-writes/` 436 / 242 / 0 (678; the
2026-12-15 section's line for it is garbled) before, 460 / 251 / 0 (711) after. Workspace tests
with MySQL: 1974 passed; `cargo +nightly fmt --check` and `cargo clippy --workspace
--all-targets --all-features -- -D warnings` clean.

Still left to PHP:

- Previews with draft inline comments (`PHUIDiffInlineCommentPreviewListView`, drawn apart from
  the timeline), with a new diff or file references, with reviewer changes which neither add
  nor remove anyone (resigning, commandeering: the timeline doesn't title those), with view data
  of other revisions, without Ajax, and in the modern style.
- Stack edits PHP refuses or finds without effect (cycles, a revision depending on itself, an
  edge it has, monograms instead of PHIDs), and two reviews by someone reviewing only one, as
  before.
- Custom policies whose rules Rust can't render, diffs whose repository doesn't load
  ("<bad-ref>"), refusals with transactions whose validation isn't ported, BMO's other answers,
  the forms' own errors, and drafts' other workflows (unchanged since 2026-12-12).

Nothing needed a security decision: the preview applies PHP's checks (the interaction and edit
capabilities, the actions the viewer can take) before the dry run, and writes only the viewer's
own draft.

## 2026-12-16 (coordinator): the 2026-12-15 and 2026-12-16 changes verified on the dev stack

- Every write corpus on the dev stack at 99e403e46e (the code of both sections; the Rust service
  rebuilt there; alice's token and session for `-alice` files, admin's otherwise): Conduit 933
  scenarios, 827 same, 106 left to PHP, 0 different; web forms 711 scenarios, 460 same, 251 left
  to PHP, 0 different. The same totals as on the agent's copies, a verdict for every scenario.

## 2026-12-17: PHP's previews, older timeline events and lightbox panels, the pages of `arc install-certificate`, CSRF refreshes, the health check

The Ajax endpoints PHP's own pages call, and the token pages `arc`/moz-phab users open, ported
in that order, each step committed once its tests and comparisons showed no difference:

- **Text previews** (`preview.rs`, `remarkup.rs`'s `render_phui_uncached()`):
  `/transactions/remarkuppreview/` (the remarkup controls' `PHUIRemarkupView`, from PHP's markup
  cache when it holds the text, rendered as PHP renders what it hasn't cached otherwise) and
  `/differential/preview/` (a one-off without the cache), Ajax answers byte for byte with PHP's.
  Left to PHP: files, projects and the remarkup Rust can't render, requests without `text`,
  Quicksand.
- **Older timeline events** (`timeline_ajax.rs`, `revision_view/timeline.rs`'s `Page::Older`):
  `/transactions/showolder/<revision PHID>/`, the events before the cursor as
  `buildPHUITimelineView(false)` draws them, with the page's view data (checked against the
  revision's diffs). Left to PHP: other objects, newer pages (`before`), cursors which aren't the
  revision's transactions (PHP's policy exception), timelines without quote targets, unusual
  view data.
- **The lightbox's comment panel** (`files/lightbox.rs`): `/file/thread/<PHID>/` for files
  without comments (the name, the empty timeline, the form with the viewer's draft). Left to
  PHP: posted comments (a write), files with comments, files which don't load.
  `ajax-compare.py` now compares CSRF tokens as placeholders.
- **The pages of `arc install-certificate`** (`system/conduit_tokens.rs`,
  `phab-auth/src/conduit_token.rs`): `/conduit/token/` replaces the viewer's certificate token
  with 40 random characters and shows it, `/conduit/login/` saves a `cli-` API token which
  expires in an hour and shows it in the "Grant Account Access" dialog, on every request, `GET`
  included, as PHP does. The page renders first, with a placeholder where the token goes, then
  the token is saved and put in its place: nothing can fall back after the write. Left to PHP
  before anything is written: the high security prompt (Rust answers only when
  `requireHighSecuritySession()` lets the request through without writing), posts without a
  valid CSRF token (PHP doesn't check it), Ajax and workflow requests, the modern style,
  read-only installs, and `/conduit/login/` while PHP hasn't cached its instructions (the
  navigation sequence's metadata). Listed in `rust/SECURITY_REVIEW.md` ("Ajouts du 17
  décembre") for the review team, with an open question on writing tokens on a `GET` without
  CSRF.
- **CSRF refreshes and the health check** (`system/status.rs`): `/login/refresh/`, PHP's
  `AphrontAjaxResponse` with a fresh token, routed; `/status/` (`ALIVE`) ported but not routed:
  the health check stays with PHP while it serves pages (Rust doesn't set the anonymous `phsid`
  cookie PHP gives visitors without one).

New scenarios: `parity/ajax/remarkup-previews.json` (44, run with `--rust-first`: 38 / 6 / 0 as
admin and alice), `parity/ajax/show-older.json` (168, alice: 152 / 16 / 0),
`parity/ajax/file-lightbox.json` (9: 8 / 1 / 0 as admin and alice), `parity/ajax/csrf-refresh.json`
(2: 2 / 0 / 0 as admin and alice), `parity/web-writes/file-lightbox.json`,
`parity/web-writes/conduit-tokens.json` and `conduit-tokens-alice.json` (new tokens, a token
replacing an old one, a handshake, a bad CSRF token and a workflow left to PHP).
`web-write-parity.py` normalizes certificate tokens and the tokens the pages show;
`write-parity.py` the expiry of command line tokens (`+1h`). The token pages' HTML was also
compared by hand as admin and alice (cache miss and hit): same.

On one copy of the development database (its own MySQL, PHP, nginx with `rust/nginx`, the Rust
service as uid 10001), same / left to PHP / different:

| corpus | before | after |
|---|---|---|
| `web-writes/conduit-tokens` | (new) | 3 / 2 / 0 |
| `web-writes/conduit-tokens-alice` | (new) | 3 / 2 / 0 |
| `web-writes/file-lightbox` | (new) | 1 / 1 / 0 |

Totals: `parity/web-writes/` 460 / 251 / 0 (711) before, 467 / 256 / 0 (723) after (every file
rerun). `parity/writes/`: 827 / 106 / 0 (933) before; after, the run was stopped by the
session's memory guard after 36 of the 54 files (`accept-alice` to `projects`, 719 scenarios):
626 / 92 / 1, the one difference (`herald-actions`, "Herald tags, subscribes and reviews D50",
the publish task's data) the same on two reruns, so flaky; the 18 files from `references` to
`users-alice` (214 scenarios) weren't rerun. Nothing in Conduit's write code changed (only the
normalization above). Workspace tests with MySQL: 1978 passed; `cargo +nightly fmt --check`
and `cargo clippy --workspace --all-targets --all-features -- -D warnings` clean.

Still left to PHP:

- The lightbox's comments (posting one writes a transaction and renders the timeline PHP
  draws), files with comments, newer timeline pages and timelines of other objects.
- The high security prompt of the token pages, and the pages themselves for users with factors
  outside high security; posts with tokens PHP accepts without checking.
- `/status/`, by design, while PHP serves pages.
- `reviewhelper.request` (step 5 of the plan) wasn't started.

## 2026-12-17 (coordinator): the Conduit corpora the 2026-12-17 run didn't reach

- The 18 `parity/writes/` files the agent's run didn't reach (`references` to `users-alice`) and
  `herald-actions`, on the dev stack with the 2026-12-17 code (alice's token for `-alice` files,
  admin's otherwise): 262 scenarios, 248 same, 14 left to PHP, 0 different, a verdict for every
  scenario; `herald-actions` 48 / 48 same, so its one difference on the copy was a race. Tagged
  `fabrique-20261214.2`.


## 2026-12-17 (tooling): copies of the dev stack in one command, every corpus in one command, quicker snapshots

No change to the port's code. `rust/TESTING.md` ("Copies of the dev stack and full write runs")
says how to use these:

- `rust/scripts/parity-copy.sh`: `dump` (the shared database, once no parity script runs on
  the shared stack), `create <prefix>` (the copy the agents of 2026-12-13 to 2026-12-16 made by
  hand: MySQL 5.7 with its datadir on a tmpfs and durability off, PHP from the
  `phabricator-phabricator` image on copies of the app and repo volumes, nginx with
  `rust/nginx`, the worktree's Rust service as uid 10001, fake-http, fake-bmo, a tinyproxy on
  127.0.0.1:11NN; about 20 s from a dump), `deploy`, `env` and `destroy`. It writes
  `/tmp/parity-<prefix>/env.sh` with the `PHAB_COMPARE_*` variables and admin's and alice's
  tokens and fresh sessions.
- `rust/scripts/parity-all.sh <copy>...`: every `parity/writes/*.json` and
  `parity/web-writes/*.json` (admin's token or session, alice's for `-alice` files), sharded
  over the copies, with the totals of each set, the check verdicts == scenarios, and a verdict
  list per scenario (`verdicts.txt`) to diff two runs.
- `write-parity.py` and `web-write-parity.py` take `--snapshots tables|full|verify`. `tables`,
  the default, finds the tables a run changed (`CHECKSUM TABLE` or AUTO_INCREMENT different
  from the first snapshot's, or UPDATE_TIME moved during the run), dumps only those to compare
  rows, and restores only those (row by row when the primary key is an integer, from the first
  dump otherwise); `full` is the old method; `verify` checks `tables` against a full dump after
  every run and that the databases are back to the first snapshot.

Every corpus (121, 1656 scenarios) at d307a5ce80, on three copies made from the same dump:

| method | wall clock (3 copies) | corpus runs in all (≈ one copy) |
|---|---|---|
| `full` | 119 min | 356 min (writes 220, web-writes 136) |
| `tables` | 47 min | 143 min (writes 101, web-writes 42) |

The shared stack (on disk) took 6 to 14 hours for the same set with `full`. Totals with
`tables`: `parity/writes/` 827 / 106 / 0 (933 scenarios), `parity/web-writes/` 465 / 258 / 0
(723), verdicts == scenarios; the Conduit totals are the coordinator's of 2026-12-16 (the web
forms have 12 new scenarios since, `conduit-tokens` and `file-lightbox`). The two verdict lists
are the same scenario by scenario (rows added and removed, errors and fallback reasons
included) except one: `writes/herald-actions` "Personal rules fire with a comment on D50" was
DIFFERENT in the `full` run. It is a race of that corpus, not of the snapshots: rerun, it is
the same with both methods, and two more runs of the corpus with each method showed it once
with `full` and once with "Herald tags, subscribes and reviews D50" with `tables`, both times
the `mailCCPHIDs` of the publish task in another order. With `--snapshots verify`,
every `parity/web-writes/` corpus (60 min on the three copies) and `writes/herald-actions`
found no change `tables` missed and every restore complete; the web verdicts were again the
same as the `tables` run's.


## 2026-12-18 (shadow differences): the three shadowed methods which differed on the read corpora

A shadow replay of every read corpus (`rust/scripts/shadow-replay.py <token> parity/*.json`)
showed 73 of the 76 shadowed methods without differences. The three others:

- `differential.getdiff` and `differential.getrawdiff`, for a hidden diff without a revision
  which has changesets. PHP's `DifferentialDiffQuery` loads the changesets in
  `willFilterPage()` (`needChangesets(true)`), before the policy filter checks the diff, and
  the changeset query inherits the parent's policy exceptions: it refuses the first changeset,
  whose policy is its diff's own view policy and automatic capability (no extended policy, no
  special rule), titled after the changeset's handle, which doesn't load since its diff is
  hidden: `[You Shall Not Pass: Unknown Object (Differential Changeset)] (Can View) … // admin
  (Administrator) can take this action.` Rust does the same; a diff without changesets (901),
  or one whose own policy the viewer passes and its repository hides, is still refused as a
  diff (`Restricted Differential Diff`, "The author of a diff can see it."). Other callers of
  the diff query (setdiffproperty, createrevision, updaterevision, the `update` transaction)
  don't load changesets and keep the diff's exception. `getdiff.json` and `rawdiffs.json`
  have diffs 9101 and 9104 (admin's, seeded by `seed-dev-mozphab.sql`); with admin's token,
  diffs 8 and 9 (alice's) were already the case.
- `differential.query`: the order of `ccs` (`/result/2/ccs`, `/result/21/ccs`). Both sides sort
  the subscriber edges by `dateCreated DESC, seq DESC`, but edges added in the same second get
  the same `seq`, and their order is the plan's. `PhabricatorEdgeQuery` selects `edge.*`, so
  MySQL scans the table and sorts; Rust selected `src, type, dst`, which the `src` key covers,
  and got the ties in the key's order. `phab_db::edges::load_edges()` now sends PHP's query
  (`SELECT edge.* FROM edge edge WHERE edge.src IN (…) AND edge.type IN ('21') ORDER BY
  edge.dateCreated DESC, edge.seq DESC`), which every edge reader of the port goes through.
  With the old query redeployed on the copy, the replay showed the difference again (alice 1,
  admin 2); with the new one, none.

`parity-copy.sh dump` waited for any process whose command line named a parity script, which
includes the shell of an agent running `parity-copy.sh dump && … write-parity.py …`: two
dumps waited on each other. It now counts only Python processes running the script.

Verified on the copy `fab70` (dump of the shared stack of 2026-12-14):

- Shadow replay of every `parity/*.json`, alice's token then admin's: 76 shadowed methods,
  `differed: 0` for each (`conduit.ping` and `harbormaster.queryautotargets` aren't shadowed);
  `differential.getdiff`, `differential.getrawdiff` and `differential.query` again with the
  new scenarios, 0 differed with both tokens.
- `parity-all.sh fab70 --only differential` (3 web corpora): 23 / 14 / 0, 37 scenarios.
  Every `parity/writes/` corpus as well, since the edge query changed for every reader
  (`--only '^writes/|differential'`, 107 min): `parity/writes/` 837 / 107 / 1 (945 scenarios,
  verdicts == scenarios), the one DIFFERENT being the known race of `writes/herald-actions`
  ("Personal rules fire with a comment on D50", the publish task's data); rerun, 48 / 0 / 0.
- `cargo test -p phab-db -p phab-app-differential` with MySQL, clippy `-D warnings`, `fmt`.

## 2026-12-18: `reviewhelper.request`, the administrators' user actions and their mail, revoking temporary tokens and unlinking external accounts

Ported in the plan's order, each step committed once its tests and comparisons showed no
difference:

- **`reviewhelper.request`** (`review_helper.rs`, `ReviewHelperRequest`): Review Helper's request
  as the request page sends it (eligibility, acting capacity, the payload, the service's answers
  and errors as PHP's `ConduitException`s, the answer re-encoded as PHP's arrays). Calls without
  an integer revision ID go to PHP before anything is sent, and nginx doesn't replay the method
  after a timeout (502/504), so the service is never asked twice. Successful answers can't be
  compared live (the copy's fake service is reached over TLS, which PHP's check refuses); a unit
  test covers them.
- **Approving and renaming users** (`people_admin.rs`, the user editor
  `apps/people/src/editor.rs`): `user.approve` and `user.rename` (username, name tokens, the SSH
  key cache dirtied) with their mail, written by `phab-auth/src/mail.rs`
  (`PhabricatorMetaMTAMail::save()`: the row, its recipient edges and its task), shared with the
  registration's approval mail. `user.edit`'s approvals by Conduit too.
- **Welcome mail, profile, picture, deletion** (`people_admin.rs`): the welcome mail's one-time
  login link (`auth_temporarytoken`, the HMAC of the key, the account secret and the primary
  address's code) and its mail; the profile form's custom field transactions (real name, title,
  icon, blurb) with the profile row; the default profile picture (the user saved as
  `PhabricatorUser::save()` does: name tokens and the search task, no transaction); the deletion
  dialog (nothing to write).
- **Temporary tokens and external accounts** (`settings/auth_actions.rs`): revoking the viewer's
  revocable tokens (one or `all`) on a dialog post; unlinking the viewer's own accounts (the
  permanent-link and last-account refusals, the dialog post which deletes the account, other
  requests, a `GET` included as Mozilla's controller does, which unlink it after the high
  security token; both end the viewer's other sessions).
- nginx routes for all of them (`rust-routes.conf`, `rust-web.conf`; `test-nginx-routing.sh`:
  345 checks, all pass). `write-parity.py` normalizes one-time login keys and temporary token
  codes. Listed in `rust/SECURITY_REVIEW.md` ("Ajouts du 18 décembre") with two open questions:
  unlinking on a `GET` without CSRF, and the welcome link's lifetime.

New scenarios: `parity/writes/review-helper-alice.json` (12), `parity/web-writes/people-admin.json`
(19 → 41), `people-admin-alice.json` (7), `auth-actions.json` (5) and `auth-actions-alice.json`
(16).

On one copy of the development database (`parity-copy.sh`, prefix `fab40`; no `parity-all.sh`
or `--snapshots tables` in this tree, so each script's defaults), same / left to PHP / different:

| corpus | before | after |
|---|---|---|
| `writes/review-helper-alice` | (new) | 10 / 2 / 0 |
| `web-writes/people-admin` | 14 / 5 / 0 (19) | 17 / 24 / 0 (41) |
| `web-writes/people-admin-alice` | (new) | 2 / 5 / 0 |
| `web-writes/auth-actions` | (new) | 2 / 3 / 0 |
| `web-writes/auth-actions-alice` | (new) | 5 / 11 / 0 |

Totals, every file of both corpora rerun at the end (125 files, verdicts equal to scenarios in
each): `parity/web-writes/` 467 / 256 / 0 (723) before, 479 / 294 / 0 (773) after;
`parity/writes/` 827 / 106 / 0 (933) before, 838 / 107 / 0 (945) after (the 12 new scenarios,
and one scenario of another file now same instead of left to PHP; the 2026-12-17 flake in
`herald-actions` didn't recur). Workspace tests with MySQL: 1983 passed; `cargo +nightly fmt
--check` and `cargo clippy --workspace --all-targets --all-features -- -D warnings` clean.

Still left to PHP:

- Profile and project pictures other than the default, and `/file/compose/`: thumbnails and
  composed icons are made by PHP's image library (GD), which Rust can't reproduce byte for byte;
  the project's default picture is a `project:image` transaction the project editor doesn't
  port yet.
- Welcome mails with a custom or configured default message (remarkup rendered as text), blurbs
  which may reference objects, non-ASCII names, posts without every profile field.
- The high security and multi-factor prompts, other users' accounts and tokens (PHP's policy
  exceptions), workflow requests, and the dialogs in the Phabricator style.
- Step 5 of the plan (posted comments in `/file/thread/`, `/transactions/showolder/` for other
  objects) wasn't started.

## 2026-12-18 (Diffusion and edit engines): commit inline comments, the repository form, form subtypes, installing dashboards

PHP-only write routes, ported in that order, each step committed once its tests, page
comparisons and write corpora showed no difference:

- **Commit inline comments** (`diffusion/inline_edit.rs`): `/diffusion/inline/edit/<PHID>/`,
  the Ajax editor of PHP's commit pages (`DiffusionInlineCommentController`), every operation
  with PHP's `AphrontAjaxResponse` byte for byte: `new`, `edit`, `save`, `cancel`, `delete`,
  `undelete`, `refdelete`, `draft`, `done`, and `hide`/`show` without IDs; the
  `audit_transaction_comment` drafts, versioned drafts and the commit's "has draft" edge as PHP
  writes them. Left to PHP: `hide`/`show` with IDs (PHP fails), replies, the `refdelete`
  confirmation, comments whose context PHP's cache holds, comments the viewer may not edit,
  invalid CSRF tokens.
- **The repository edit form, Basics page** (`diffusion/repository_form.rs`):
  `/diffusion/edit/<id>/` and `/diffusion/edit/<id>/page/basics/` (`DiffusionRepositoryEditEngine`):
  name, callsign, short name, description and tags; the Phabricator style is PHP's page byte for
  byte, the modern style a template; the post runs the Rust `diffusion.repository.edit` editor
  (`apply_form()`, with the description's `remarkup.control` metadata). Left to PHP: creating
  repositories, the other pages (Limits, Policies, Branches, Text Encoding, Extensions, Symbols,
  Staging Area: the editor doesn't write their transactions; nginx sends them to PHP), changes
  to tags, description metadata (uploads), edits without effect and PHP's validation errors.
- **Form subtypes** (`edit_engines/forms.rs`): `/transactions/editengine/projects.project/subtype/<key>/`,
  the dialog (Phabricator style, byte for byte) and its post, which saves the form with its
  `editengine.config.subtype` transaction; other engines answer 404 as PHP. Left to PHP:
  configured `projects.subtypes`, invalid subtypes (PHP's uncaught validation exception), the
  dialog in the modern style.
- **Installing dashboards** (`dashboards/install.rs`, `phab_app_dashboard::menu::install()`):
  the posts of `/dashboard/install/<id>/<workflow>/[<mode>/]` (home and favorites, personal or
  global; projects and portals, confirmed): a new `dashboard` menu item without transactions
  and its publish task, as `installDashboard()`. Left to PHP: every dialog (they don't write).

Not ported, with the reason in `PORT_INVENTORY.md`: the form preview
(`/transactions/editengine/<engine>/view/<key>/`) and field defaults (`defaults/<key>/`), which
build every field of an engine; `/dashboard/panel/install/`, which creates a query panel (the
Rust dashboard editor doesn't create panels); the `/{repo}[/*]` catch-all redirects (not
started).

New scenarios: `parity/web-writes/diffusion-inlines.json` (39) and `-alice.json` (8),
`diffusion-repository-form.json` (22) and `-alice.json` (2), `editengine-subtype.json` (8) and
`-alice.json` (1), `dashboard-install.json` (18) and `-alice.json` (8); page comparison entries in
`ADMIN_PAGES` (repository form pages, the subtype dialog). `web-write-parity.py` replaces PHIDs
made up by an answer (not in the snapshot) with `PHID-NEW-n`. `SECURITY_REVIEW.md`: "Ajouts du
18 décembre".

On one copy of the development database (`parity-copy.sh`, prefix `fab50`; `parity-all.sh` and
`--snapshots tables` aren't in this tree, so the scripts' defaults), same / left to PHP /
different:

| corpus | before | after |
|---|---|---|
| `web-writes/diffusion-inlines` | (new) | 27 / 12 / 0 |
| `web-writes/diffusion-inlines-alice` | (new) | 8 / 0 / 0 |
| `web-writes/diffusion-repository-form` | (new) | 8 / 14 / 0 |
| `web-writes/diffusion-repository-form-alice` | (new) | 0 / 2 / 0 |
| `web-writes/editengine-subtype` | (new) | 3 / 5 / 0 |
| `web-writes/editengine-subtype-alice` | (new) | 0 / 1 / 0 |
| `web-writes/dashboard-install` | (new) | 11 / 7 / 0 |
| `web-writes/dashboard-install-alice` | (new) | 4 / 4 / 0 |

Totals, every file rerun, a verdict for every scenario: `parity/web-writes/` 467 / 256 / 0
(723) before, 526 / 303 / 0 (829) after; of the existing files, `conduit-tokens` and
`conduit-tokens-alice` went from 3 / 2 to 2 / 3: the handshake falls back while PHP hasn't
cached `/conduit/login/`'s instructions, which a fresh copy hasn't (as documented on
2026-12-17). `parity/writes/` 827 / 106 / 0 (933) before and after (all 54 files). Workspace
tests with MySQL: 1981 passed; `cargo +nightly fmt --check` and `cargo clippy --workspace
--all-targets --all-features -- -D warnings` clean; `test-nginx-routing.sh` all ok.

## 2026-12-19 (Harbormaster and search)

The routes of Harbormaster and Search which `PORT_INVENTORY.md` listed as partial, not routed or
not ported, taken by how much Mozilla uses them, each step committed once its tests and
comparisons showed no difference:

- **The header's search** (`POST /search/` with `search:primary`, `system/search.rs`,
  `saved_query_store.rs`): what every search typed in the main menu posts. Rust makes the jumps it
  already made on `GET` (`f`, `d`, `r`, `a`, `D123` to a revision the viewer sees), or saves the
  fulltext query as `PhabricatorSearchController` does: the template of the viewer's scope (all
  documents, open documents, the current application's documents for Differential, Diffusion,
  People and Projects, or a saved query of the fulltext engine, whose creation date the copy keeps
  as Lisk does), plus the query; the key is `digestForIndex()` of the engine and the PHP
  serialization of the parameters, the JSON `phutil_json_encode()`'s; a repeated search keeps the
  row (PHP ignores the duplicate key; the failed insert moves the counter on both sides). Then the
  redirect to `/search/query/<key>/#R`, whose results PHP shows. `D<n>` of a revision which doesn't
  exist is a search, as in PHP. Left to PHP before anything is written: queries which might be
  jumps Rust doesn't make (object names and monograms of other types, commit hashes, `@user`,
  `#project`, PHIDs, `p`, `u`, and `p`, `r`, `s`, `u` followed by a space, URIs), revisions whose
  handle has no URI, the search page's own posts (no `search:primary`), saved queries of other
  engines as scope, posts without a scope, text which isn't UTF-8, and invalid CSRF tokens: PHP
  saves the query without checking one (unguarded write), which is in `SECURITY_REVIEW.md`.
- **Saved queries of builds and of the fulltext search**: `HarbormasterBuildSearchEngine` (its five
  builtin queries) and `PhabricatorSearchApplicationSearchEngine` (whose saved queries are the
  header's scopes) join the engines whose queries `/search/edit/`, `/search/delete/`,
  `/search/default/` and `/search/order/` save, rename, delete, pin, order and disable in Rust.
- **Creating a build step** (`/harbormaster/step/new/<plan>/<class>/`,
  `create_step_from_web()`): the post of the creation form, through the step editor with a web
  content source: the create, description, dependency (an empty list), name and setting
  transactions, every old value null, settings left empty dropped as PHP drops transactions
  without effect, the row with PHP's defaults (sequence 0, no automatic key, the details the
  transactions set) and the publish task. Implementations which don't exist or which only
  applications create (Arcanist lint and unit) are PHP's 404. Left to PHP: the creation form
  itself, new steps with dependencies, required settings left empty (the form's error), plans the
  viewer can't edit. `/harbormaster/step/new/` and `/harbormaster/step/add/` (the list of
  implementations, a Rust page) are routed.
- **Project hovercards** (`hovercard.rs`): the cards of projects the viewer sees,
  `PhabricatorProjectCardView` byte for byte (the display name, the icon's tag, the status, the
  "All Users" view policy's link, the profile image). Other view policies, Spaces, icons PHP
  doesn't know and builtin images PHP hasn't created go to PHP.
- `ajax-compare.py` read `PHAB_COMPARE_RUST`, which the copies of `parity-copy.sh` set to the
  Rust container's name, as the URL of the service: on a copy every request failed and was reported
  left to PHP. It now takes `http://phab-rust:8080` unless the variable is a URL.

New and extended scenarios: `parity/web-writes/search-primary-alice.json` (30),
`parity/web-writes/saved-queries-harbormaster.json` and `-alice` (18 each),
`parity/web-writes/harbormaster-edit-forms.json` (11 new, the old "create a build step (left to
PHP)" now written by Rust), `saved-query-order.json` and `-alice` (the fulltext engine's order, now
Rust's), `parity/ajax/hovercards.json` (5 new: 3 same and 2 left to PHP as alice and as admin; the
old project card, left to PHP before, now the same).

Still left to PHP, by design or for later:

- The results of fulltext searches (`/search/query/<key>/`, Ferret's query and ranking over every
  document type) and the object selector's queries (`/search/source/` with a query), which need
  the Ferret query compiler; the search page's form posts.
- Creating build plans (the edit engine's create: policies, tags, subscribers, the create
  transaction and the index task), running a plan on a buildable, and the creation form of steps.
- Hovercards of commits, repositories and Harbormaster objects; project cards with other view
  policies.

Verified on the copies `fab80`, `fab81` and `fab82` (dump of the shared stack of 2026-12-14):

- `parity-all.sh fab80 fab81 fab82` over every corpus (136): `parity/writes/` 838 / 107 / 0
  (945 scenarios, verdicts == scenarios), `parity/web-writes/` 604 / 352 / 0 (956 scenarios,
  verdicts == scenarios).
- `ajax-compare.py` on `parity/ajax/hovercards.json`: alice 9 / 5 / 0, admin 10 / 4 / 0.
- `cargo test -p phab-web -p phab-app-harbormaster` with MySQL, clippy `-D warnings` (the
  workspace but `phab-auth`, whose test module before `index_user()` in `register.rs` clippy
  rejects since the people step before this one), `fmt`, `test-nginx-routing.sh` (358 ok).

## 2026-12-19 (coordinator): the merged tree verified on copies

- Every corpus over the merge of the 2026-12-17 tooling, the 2026-12-18 shadow differences, people and auth, and Diffusion and edit engines (4b1b38ce0f + the Diffusion status section), on three tmpfs copies with `parity-all.sh` and `--snapshots tables`:
  - `parity/writes/`: 838 same / 107 left to PHP / 0 DIFFERENT (945 scenarios, verdicts == scenarios);
  - `parity/web-writes/`: 540 / 339 / 0 (879 scenarios, verdicts == scenarios).
- The Conduit shadow replay over every `parity/*.json` (2026-12-18, shadow differences) shows all 76 shadowed methods without a difference, with alice's and admin's tokens. No method moved out of shadow mode: that waits for the user's decision.
- Harbormaster and search (2026-12-19) merged after this run, on its own copies 838 / 107 / 0 and 604 / 352 / 0; the next combined run covers it.
- `ajax-compare.py` reached no Rust service on parity copies before 8a28856142 (`PHAB_COMPARE_RUST` holds a container name there), so the Ajax corpora run on copies before that commit counted their scenarios as left to PHP rather than comparing them.

## 2026-12-19 (Herald, settings, flags, spaces)

Routes of Herald, Settings, Flags and Spaces which were partial, picked by what Mozilla users
reach first, each step committed once its tests, page comparisons and write corpora showed no
difference:

- **Workflow dialogs** (`workflow.rs`, new): the JX.Workflow answers PHP's `willSendResponse()`
  makes, byte for byte: a dialog becomes `{"dialog": html}` (standalone, `Dialog.standalone`), a
  redirect `{"redirect": uri|null, "close": null}`, in PHP's `for (;;);` envelope with the
  metadata block of `__metablock__`. `check_post()` makes every check (POST, no `__hisec__`,
  `__form__` when a form is expected, Ajax, the CSRF token of the body or of
  `X-Phabricator-Csrf`, the Celerity map, the base URI) before anything is written. Used by the
  curtain's actions: the flag dialog and its post (`/flag/edit/<PHID>/`), removing a flag
  (`/flag/delete/<id>/`, a link which posts without a form), disabling and enabling a Herald
  rule (`/herald/disable/<id>/<action>/`) and archiving and activating a space
  (`/spaces/{archive,activate}/<id>/`). Left to PHP: Quicksand, hisec, other users' flags,
  edits without effect.
- **The Herald rule editor in the Phabricator style** (`herald/rule_form.rs`, new): PHP's page of
  `/herald/edit/[<id>/]` for global and personal rules, byte for byte: the `herald-rule-editor`
  configuration (conditions and actions with their values; tokenizer values as PHP's wire tokens;
  the rules a rule may depend on), and the static field and action catalog of every adapter and
  rule type, generated from PHP (`scripts/generate-catalogs.php herald` →
  `catalog/herald.json`). Served for a GET, a post without `save` and the posts PHP answers with
  its form errors (one error, or the list; the name's "Required"). Before, the Phabricator style
  sent the editor to PHP. Left to PHP: unknown adapters, fields or actions, object rules,
  Quicksand, Ajax and print requests, and the rule names the editor can't decide (as before).
- **Two settings panels in the Phabricator style** (`settings/lists.rs`, `people_logs.rs`):
  "Temporary Tokens" (`tokens`: readable types, expiries or "Expired", revoke buttons for the
  revocable tokens, "Revoke All") and "Activity Logs" (`activity`: `PhabricatorUserLogView` of
  the entries the viewer took or which affected them, `Chrome::time()` for
  `phabricator_time()`, the single page's pager); more than a page of entries goes to PHP. The
  modern style has no page for them (421). nginx routes both panels to Rust.

Not ported: the SSH keys panel (whether PHP offers to generate a key depends on `ssh-keygen` in
its container), the external accounts and password panels (left to PHP as before), Herald
transcripts beyond what was already served.

Scenarios: `parity/web-writes/flags-alice.json` 7 → 14 (the workflow dialog, its post, removing
from the curtain, other users' flags and Quicksand left to PHP), `herald-rules.json` 14 → 21
(workflow disable and enable, the editor's form errors, a post without `save`, a personal rule
with a bad regexp), `spaces.json` 11 → 15 (workflow archive and activate); `web-write-parity.py`
drops a field whose value is `null` (workflow links post no `__form__`). Page comparisons:
`HERALD_EDIT_PAGES` (admin) and `HERALD_EDIT_ALICE_PAGES` (alice) in `page-compare.py`, the
`tokens` and `activity` panels in `settings_pages()`; on a copy, every Herald editor page Rust
serves and every settings panel (with live, expired, unknown-type and escaped tokens) is the same
as PHP's. `SECURITY_REVIEW.md`: "Ajouts du 19 décembre".

`parity-all.sh fab80 fab81 fab82` over every corpus: `parity/writes/` 838 / 107 / 0 (945
scenarios), `parity/web-writes/` 556 / 341 / 0 (897 scenarios), a verdict for every scenario;
`flags-alice` 10 / 4 / 0, `herald-rules` 18 / 3 / 0, `spaces` 7 / 8 / 0. `phab-web` tests with
MySQL: 563 passed; `cargo +nightly fmt --check` and `cargo clippy --workspace --all-targets
--all-features -- -D warnings` clean; `test-nginx-routing.sh` all ok. No route changed status, so
the totals of `PORT_INVENTORY.md` are unchanged.

## 2026-12-19 (coordinator): every Ajax corpus rerun on a copy

- Every `parity/ajax/*.json` with `ajax-compare.py` (after 8a28856142), one file at a time, on a tmpfs copy of the dev database at f75a684543 with `scripts/seed-dev-dashboards.php` run first (the dashboard corpora need `{dashboard:1}` and `{portal:1}`):
  - admin: 2176 same / 113 left to PHP / 2 DIFFERENT (2291 scenarios, verdicts == scenarios);
  - alice: 2185 / 106 / 0 (2291).
- The 2 DIFFERENT are `remarkup-previews.json`'s "remarkuppreview: a navigation sequence" and "navigation sequences and icons" as admin; rerun alone on the same copy both are the same (a first-request effect on a fresh copy).
- Herald, settings, flags and spaces (2026-12-19) merged after this run, on its own copies 838 / 107 / 0 and 556 / 341 / 0.

## 2026-12-19 (profile menus)

The writes of `PhabricatorProfileMenuEngine` on the home menu, the favorites and the project
menus (`/home/menu/...`, `/favorites/menu/...`, `/project/<id>/item/...`) as Mozilla's users
reach them: from PHP's "Configure Menu" page, whose actions are workflow links and whose
drag-and-drop reordering is a `JX.Workflow` post.

- **Workflow answers** (`crates/phab-web/src/workflow.rs`, new): PHP's
  `PhabricatorController::willSendResponse()` for Ajax requests. A dialog becomes the
  `AphrontAjaxResponse` of the standalone dialog (`{"dialog": ...}`, the
  `aphront-dialog-view-standalone` class, metadata in the request's `__metablock__`), a redirect
  `{"redirect": <absolute URI>, "close": null}`, both with the resources the controller required
  (the project menus' navigation requires `people-picture-menu-item-css` before any action).
  `validate_csrf()` reads `__csrf__`, or the `X-Phabricator-Csrf` header `JX.Request` sends when
  it is empty, as `validateCSRF()` does.
- **Hiding and pinning** (`profile_menu/writes.rs`): the dialogs of workflow requests as PHP's JSON
  and the posts which submit them answered with the redirect's JSON; the dialogs of other requests
  in the Phabricator style as PHP's page (the controller's crumbs: Home, Favorites, or Projects and
  the project). A post without `__form__` shows the dialog, as `isFormPost()` does (it was a 421).
- **Reordering**: PHP's drag-and-drop post (no form, the token in the header), answered with the
  redirect's JSON.
- **Item forms** (`profile_menu/forms.rs`): the posts of the form as PHP's dialog (workflow), with
  the redirect's JSON and the submit cookie; the dialog itself stays PHP's.
- **Motivators** (`profile_menu/motivator.rs`): the home menu's `PhabricatorMotivatorProfileMenuItem`
  in every menu Rust draws (its name, "Cat Facts" with `selectFact()`'s fact of the day in PHP's
  default time zone as its tooltip), and its form (`new/{global|custom}/motivator/`, `edit/<id>/`:
  the source, whose default is always null as PHP's select field has no value). Menus with
  motivators no longer go to PHP.
- `web-write-parity.py`: scenarios may `omit` the default `__form__` and `__csrf__` fields and send
  the token as `X-Phabricator-Csrf` (`csrf_header`), to post as `JX.Workflow` does; Rust's Ajax
  answers carry `X-Phab-Style: phabricator`, so their JSON is compared with PHP's, CSRF tokens aside.

Left to PHP: invalid CSRF tokens (PHP's exception), Quicksand requests, the dialog of an item form
and its validation errors, workflow requests ending in a 404, portals' workflow requests and
Phabricator-style dialogs (outside this step), menus with items not ported (user profile items,
forms other than the default project and repository ones, configured forms). Not started:
posted comments of `/file/thread/` (they need a `PhabricatorFileEditor` with mentions, subscribers,
drafts and the publish task, and the file timeline's comment events) and `/transactions/showolder/`
for objects other than revisions.

New corpora: `parity/web-writes/menu-workflows.json` (45 scenarios, admin) and
`menu-workflows-alice.json` (16, alice): 37 same and 8 left to PHP, and 13 same and 3 left to
PHP (the 404s, invalid tokens, Quicksand, the item form's dialog). `menu-items.json`'s Ajax reorder,
a 421 before, is now Rust's (same): 16/5, `menu-items-alice` 5/2, `menu-item-forms` 14/7,
`menu-item-forms-alice` 4/2, none DIFFERENT.

`parity-all.sh fab90 fab91 fab92` (135 corpora): `parity/writes/` 838 same, 107 left to PHP,
0 DIFFERENT of 945 (`herald-actions`' known race, "Herald subscribes dave with a comment on D50",
same on its rerun, 48/0/0); `parity/web-writes/` 594 same, 346 left to PHP, 0 DIFFERENT of 940;
verdicts == scenarios. `test-nginx-routing.sh`: 355 ok (no route changed).

Merged with the integration branch (Herald, settings, flags, spaces; Harbormaster and search):
the two `workflow.rs` are one module. Both batches share `csrf_token()` (`__csrf__`, or the
`X-Phabricator-Csrf` header when it is empty as PHP's `empty()` reads it, `"0"` included),
`validate_csrf()`/`has_valid_csrf()`, and `resources()`, which checks before any write what the
answer needs (not Quicksand, `__ajax__`, an English viewer with the default postprocessor, a
numeric `__metablock__`, the Celerity map, the base URI); `dialog()`/`redirect()` answer with the
dialog's resources, `dialog_in()`/`redirect_in()` with the controller's (the menus' navigation).
The menus' Ajax posts now make these checks before writing. `web-write-parity.py` keeps both
null-field dropping and `omit`/`csrf_header`. On fresh copies, `parity-all.sh fab90 fab91 fab92`:
`parity/writes/` 838 / 107 / 0 (945), `parity/web-writes/` 674 / 361 / 0 (1035), verdicts ==
scenarios, no rerun needed; both batches' corpora unchanged (`menu-workflows` 37 / 8 / 0,
`-alice` 13 / 3 / 0, `menu-items` 16 / 5 / 0, `flags-alice` 10 / 4 / 0, `herald-rules`
18 / 3 / 0, `spaces` 7 / 8 / 0). `phab-web`: 570 tests pass; workspace clippy -D warnings and
fmt clean; `test-nginx-routing.sh` 360 ok.

--all-targets --all-features -- -D warnings` clean; 

## 2026-12-19 (Diffusion): the repository catch-all, the repository form's other pages, revisions of commits, the history of a path

Each step was checked with its tests, page comparisons and write corpora (no difference):

- **The `/{repo}[/*]` catch-all** (`diffusion/default.rs`, `DiffusionRepositoryDefaultController`):
  every `/source/<short>…` and `/diffusion/<callsign or id>…` URI none of PHP's Diffusion routes
  match (the routes of the repository submap replayed by `is_catch_all()`, and by a negative
  lookahead in `rust-web.conf` so nginx sends only those to Rust) redirects to the repository's
  page after `loadDiffusionContext()` (404, policies, the canonical redirect first), byte for
  byte, Git's `info/refs` included when the HTTP clone handler isn't reached. Left to PHP: posts,
  Ajax requests (`__…__` parameters: PHP answers JSON), and paths nginx would normalize for PHP
  (`%`, `//`, dot segments, control bytes).
- **The repository form's Limits, Branches, Staging Area and Text Encoding pages**
  (`diffusion/repository_form.rs`, `repository_edit.rs`): `/diffusion/edit/<id>/page/<page>/`
  in the Phabricator style (PHP's page byte for byte) and their posts, through the Rust editor's
  new transactions `limit.copy`, `repo:default-branch`, `fetch-refs`, `repo:permanent-refs`,
  `repo:track-only`, `repo:staging-uri`, `repo:encoding` (also new `diffusion.repository.edit`
  types). Left to PHP: the modern style of these pages, the Policies, Extensions and Symbols
  pages, ref rules with `regexp(…)`/integer keys, unknown encodings, staging URIs with
  credentials or other schemes, values posted as arrays, edits without effect and PHP's
  validation errors.
- **Revisions of commits**: the "Differential Revision" property of the commit page and the
  "Revisions" map of history and comparison items (`commit_list::revision_items()`), for the
  revisions the viewer sees. Left to PHP: commits with several revisions or a revision the
  viewer can't see (commit page).
- **The history of a path** (`history_page.rs`): the path's links as header and no graph, as
  `DiffusionHistoryController` for a path.

New scenarios: `parity/web-writes/diffusion-repository-form-pages.json` (37) and `-alice.json`
(2); page comparison entries `CATCH_ALL_PAGES`, the form pages in `ADMIN_PAGES`, path histories
in `IMPORTED_DIFFUSION_PAGES` (all "same" on `fab50`, R2 imported for the latter, as alice, bob
and emilio for revisions). `SECURITY_REVIEW.md`: "Ajouts du 19 décembre".

`parity-all.sh fab50 fab51 fab52`, same / left to PHP / different:

| corpus | before | after |
|---|---|---|
| `web-writes/diffusion-repository-form-pages` | (new) | 20 / 17 / 0 |
| `web-writes/diffusion-repository-form-pages-alice` | (new) | 0 / 2 / 0 |
| `web-writes/diffusion-repository-form` | 8 / 14 / 0 | 9 / 13 / 0 (Limits now in Rust) |

Totals, a verdict for every scenario: `parity/writes/` 839 / 106 / 0 (945);
`parity/web-writes/` 561 / 357 / 0 (918). Tests of `phab-web`, `phab-app-diffusion` and
`phab-server` with MySQL: 675 passed; `cargo +nightly fmt --check` and clippy `-D warnings` clean;


## 2026-12-20 (Projects)

The project routes Mozilla's users reach first, from PHP's project pages, whose actions are
workflow links (`JX.Workflow`):

- **Workflow answers of the project dialogs** (`project_edit_page::answer()`, `is_form_post()`,
  `redirect()`, `workflow_result()`, on the shared `workflow.rs`): joining and leaving
  (`/project/update/N/{join|leave}/`), watching (`/project/{watch|unwatch}/N/`), adding and
  removing members and watchers, silencing, archiving, locking and the warning before a first
  subproject. Opening a dialog gets PHP's `{"dialog": ...}` JSON, submitting it the write and
  `{"redirect": ..., "close": null}`. Invalid CSRF tokens, Quicksand, requests without Ajax and
  workflow requests which end in an error (404, policy exceptions) go to PHP before writing.
  Parents and milestones now get PHP's "Unsupported Project" dialog when joined or left
  (it was a 421), and "Membership Immutable" has its text as PHP's child, not a paragraph.
- **Archived projects** in the project editor (and `project.edit`): members, watchers, silenced
  members, lock and picture; the old color of a `project:color` transaction is "disabled", as
  `getColor()` reads it. Their edit form stays PHP's.
- **Subprojects, milestones and parents** in the editor, for the web actions only (members,
  watchers, silenced members, status, lock, default picture; `is_hierarchy_edit()`): member
  edits of a subproject rematerialize it and each ancestor as
  `PhabricatorProjectsMembershipIndexEngineExtension` does (sources: the leaf descendants,
  PHP's `ipull()` keeping each member's first position and last row); milestones' datasource
  tokens use `getDisplayName()` ("Parent (Milestone)"); members of parents and milestones are
  PHP's validation error (421). Left to PHP: "Watching Ancestor" (a subproject whose parent
  the viewer watches), silencing parents and milestones, the edit form of subprojects and
  parents, other `project.edit` edits of them, and creating subprojects and milestones
  (`/project/edit/?parent=N`, `?milestone=N`).
- **The default project picture** (`POST /project/picture/N/` with `phid` = `PHID-VOID-…`): a
  `project:image` transaction to none (new `Change::Image`), after the `needImages()` check
  (a builtin image PHP would create goes to PHP). The form, uploads and other pictures (GD
  thumbnails) go to PHP; nginx now sends the route to Rust (`test-nginx-routing.sh`: 376 ok).
- Workboards and columns are not in this tree.

New corpora: `web-writes/project-workflows-alice.json` (29: 24 same, 5 left to PHP),
`project-workflows.json` (9: 8 / 1), `project-hierarchy-alice.json` (23: 19 / 4),
`project-hierarchy.json` (3: 3 / 0); three archived-project scenarios in `writes/projects.json`
(34 / 16 / 0). The workflow scenarios of `project-members`, `project-archive` and
`projects-alice` and the archived lock are now Rust's (11 / 0, 6 / 2, 13 / 6).

`parity-all.sh fab90 fab91 fab92` (144 corpora): `parity/writes/` 842 same, 106 left to PHP,
0 DIFFERENT (948); `parity/web-writes/` 753 / 385 / 0 (1138); verdicts == scenarios, no rerun
needed. Tests of `phab-app-project`, `phab-web` and `phab-server` with MySQL: 600 passed;
`cargo +nightly fmt --check` and workspace clippy `-D warnings` clean.

## 2026-12-20 (Files)

Routes of Files which were partial or not routed, picked by what Mozilla users reach first, each
step committed once its tests, comparisons and corpora showed no difference:

- **Images measured as GD measures them** (`phab_app_files::image`, new): `file.upload`, the
  upload form and drag and drop no longer leave every image to PHP. Well formed PNG (CRCs, critical
  chunks, the zlib stream inflated in 64 KiB steps to exactly the rows the header announces), GIF
  (the first image covering the screen) and baseline JPEG (tables, scan and entropy data checked)
  files get the `width` and `height` PHP's `updateDimensions()` stores; anything Rust can't prove
  GD decodes the same (progressive JPEGs, broken or unknown chunks, ...) goes to PHP before
  anything is written. An oracle of PHP's `imagecreatefromstring()` over 243 generated files
  (`crates/apps/files/tests/oracle/images.php`): Rust never gives other dimensions, and measures
  146 of them. `web-write-parity.py` posts binary files (`data_base64`) and raw drop bodies
  (`raw`).
- **File pages with an engine selected or lines highlighted** (`/file/view/<id>/<engine>/[$lines]`,
  `/F<id>$lines`), Phabricator style: the selected engine's document (hexdump on the page too),
  the source view's highlighted rows and line linker anchor (`phui/source.rs`
  `render_highlighted`), PHP's 1000 line clamp; routed in nginx.
- **File timelines** (`files/page.rs`): name and alternate text changes (`file:name`, `file:alt`)
  through `PhuiTimeline` (not terminated, as PHP's file page); other transactions and files made by
  the edit form 421. `scripts/seed-dev-file-edits.py` makes such files through PHP on a copy (and
  references and attaches two of them on D1); `page-compare.py`'s `FILE_TIMELINE_PAGES`.
- **"Detach File" dialog routed** (`/file/ui/detach/<object>/<file>/`, ported, not routed →
  partial): PHP's dialog in the workflow of file pages' buttons and as a page in the Phabricator
  style, byte for byte; the confirmed post (the object's editor), files Rust sees restricted, users
  as objects and invalid CSRF tokens 421. `parity/ajax/file-detach.json`, with a `{file:N}`
  placeholder in `web-write-parity.py` / `ajax-compare.py`.

Left to PHP: GD-built images (thumbnails, profile pictures, `/file/compose/`), the attach dialog
(`/file/ui/curtain/attach/`, its first dialog mixes remarkup and paragraphs), text files whose
first engine is Mozilla's PDF engine, engines Rust doesn't run (PDF, Remarkup, JSON).

Scenarios: `web-writes/files.json` 16 / 11 / 0 (PNG, GIF and JPEG drops and form uploads
measured; a broken PNG, a GIF whose first image is smaller and a progressive JPEG left to PHP),
`writes/files.json` 35 / 4 / 0. On a copy: every file page of `page-compare.py` (engines, lines,
timelines, the detach dialog as a page) the same as PHP's; `ajax-compare.py` over
`parity/ajax/file-*.json` as alice and admin: no difference (`file-detach` 7 / 5 / 0;
`file-documents`, `file-notebooks` and `file-uploads` are all left to PHP on today's dump: the
files they name, F32, F41 and the notebooks F149 to F153, are not in it).
`SECURITY_REVIEW.md`: "Ajouts du 20 décembre".

`parity-all.sh fab80 fab81 fab82`: `parity/writes/` 841 / 108 / 1 (950 scenarios, verdicts ==
scenarios), `parity/web-writes/` 625 / 357 / 0 (982); the DIFFERENT, `create-alice` "create a
revision depending on D1", ran on the copy where D1 had the seeded comment and attachments, and is
26 / 0 / 0 rerun alone on another copy. `phab-web`, `phab-app-files` and `phab-app-harbormaster`
tests with MySQL pass; `cargo +nightly fmt --check` and `cargo clippy --workspace --all-targets --
-D warnings` clean; `test-nginx-routing.sh` 369 ok. Totals of `PORT_INVENTORY.md`: web routes
partial 233 → 234, ported, not routed 14 → 13.

## 2026-12-20 (merge-conflict task order)

- `parity/writes/create-alice.json`'s "create a revision depending on D1" was DIFFERENT in
  some full runs: the `RevisionMergeConflictWorker` tasks of D1 and of the new revision in
  opposite orders. Not a PHID or hash order: D1's inverse edit
  (`applyInverseEdgeTransactions()`, from `didCommitTransactions()`) runs its own
  `queueMergeConflictChecks()`, whose `queueChecks()` lists D1 and the revisions above it (its
  child D2 and the new revision) as `DifferentialRevisionQuery` orders them, latest
  `dateModified` first, then highest ID. PHP saves the new revision, then D1, each with
  `time()`: when a second ticks in between, D1 comes first; otherwise the new revision (higher
  ID) does. Rust saves the whole edit at the request's time, so it always gives PHP's
  same-second order, and no Rust code changed. `--sides php,php` shows the race (2 of 20 runs
  of PHP against PHP differ). The same race of `mozphab.json` got its `races` note on
  2026-12-06 (4271a2b221, 1191736cf8); this scenario now has one too, so `write-parity.py`
  runs it again while the sides differ (up to 4 runs).
- New test `orders_the_merge_checks_of_a_new_dependent_revision_whatever_the_phids`
  (`crates/apps/differential/tests/edit_update.rs`): "Depends on D2" in the summary, D2 with a
  child saved later, and D2's PHID before (`PHID-DREV-000...`) and after (`PHID-DREV-zzz...`)
  any PHID the new revision gets; it fails when the checks are ordered by PHID (either way) or
  by ID alone.
- On `fab70`, 12 runs of the scenario against PHP, and 8 runs each with D1 renamed to
  `PHID-DREV-000...` and `PHID-DREV-zzz...` (both PHID orders): all same, 4 of them after a
  rerun of PHP's race.
- `parity-all.sh fab70 fab71 fab72`, every corpus: `parity/writes/` 839 / 106 / 0 (945
  scenarios), `parity/web-writes/` 695 / 379 / 0 (1074), verdicts == scenarios;
  `writes/create-alice` 26 / 0 / 0. Tests of `phab-app-differential` with MySQL: 229 passed;
  `cargo +nightly fmt --check` and clippy `-D warnings` clean.

## 2026-12-20 (coordinator): the merged tree verified on copies

- Every corpus over fb5032a627 (Harbormaster and search, Herald/settings/flags/spaces, profile menus, Diffusion, Projects, Files and the create-alice `races` note merged), on three tmpfs copies with `parity-all.sh`:
  - `parity/writes/`: 846 same / 107 left to PHP / 0 DIFFERENT (953 scenarios, verdicts == scenarios);
  - `parity/web-writes/`: 758 / 388 / 0 (1146 scenarios, verdicts == scenarios).
- Transactions and edit engines (2026-12-20) merged after this run, on its own copies 839 / 106 / 0 and 709 / 380 / 0.

## 2026-12-20 (transactions and edit engines)

The `/transactions/...` routes which were partial, picked by what Mozilla users and admins reach
from PHP's pages: the dialogs of timelines, the older events of Herald rules, and the dialogs of
the edit engines' form pages. Each step committed once its tests, page comparisons and corpora
showed no difference:

- **Transaction dialogs in workflow** (`transactions.rs`, `comment_edit.rs`): change details,
  comment history, raw text, the edit and remove forms and custom policies (`old/`, `new/`)
  answer the JX.Workflow requests of PHP's timelines with the dialog alone, through the shared
  `workflow.rs` (`workflow::payload()` added for PHP's empty `AphrontAjaxResponse`). The edit
  and remove posts of the dialogs save as before and answer `[]`. Refusals (404, policy
  exceptions, 400) and workflow requests without Ajax go to PHP.
- **Change details of Herald rules and forms** (`/transactions/detail/PHID-XACT-{HRUL,FORM}-…/`,
  page and dialog): Herald rule edits, and forms' preamble (prose diff), field order and locks
  (`PhutilJSON::encodeFormatted()`, then the prose diff); other form transactions and object
  rules go to PHP. nginx routes the two PHID types.
- **Older events of Herald rules** (`/transactions/showolder/PHID-HRUL-…/`, `timeline_ajax.rs`,
  `herald/rule_page.rs`): the whole timeline without a cursor (`buildEvents()` without end
  spacers, `phui::timeline::render_older()`); pages with an `after` cursor go to PHP.
- **The dialogs of edit engines' forms** (`edit_engines/forms.rs`): `disable/`,
  `defaultcreate/`, `defaultedit/`, `save/`, `sort/{create,edit}/`, `reorder/`, `lock/` and
  `subtype/` answer PHP's workflow requests (the dialog; the form post checked by
  `workflow::check_post()` before writing, then PHP's Ajax redirect) and render as pages in the
  Phabricator style (crumbs Transactions › Edit Engines › the engine). The reorder and sort
  dialogs list grippable object items (`ObjectItem.grippable`, `sigils`, `metadata`, added to
  `phui::views`) for `editengine-reorder-fields` / `editengine-reorder-configs`; the lock dialog
  has a select per lockable field. The fields of a form are `getFieldsForConfig()`
  (`edit_engines/fields.rs`): the engine's fields for a new object from
  `catalog/editengine.json` (`scripts/generate-catalogs.php editengine`, revisions, forms of
  forms, Files, projects), then the form's locks, order and preamble. Configuration the catalog
  doesn't describe (`differential.fields`, project custom fields and subtypes), unusual locks or
  orders, Calendar, the field dialogs in the modern style and the refusals of workflow requests
  go to PHP.

Not ported: the form page (`view/`) and `defaults/`, which render every field's control; the
pages of older events with a cursor and for objects other than revisions and Herald rules;
`quote/` for other objects.

Scenarios: `parity/ajax/transaction-dialogs.json` (new, 42), `show-older.json` 168 → 173,
`editengine-dialogs.json` (new, 34) and `-alice.json` (new, 6);
`parity/web-writes/differential-comment-edits-alice.json` 6 → 11, `editengine-forms.json` 25 → 34
(the workflow posts), `editengine-subtype.json` 8 → 9. Page comparisons: the HRUL and FORM
details in `CHANGE_DETAIL_PAGES`, the edit engine dialogs in `ADMIN_PAGES`, all the same as PHP's
on a copy. `SECURITY_REVIEW.md`: "Ajouts du 20 décembre".

`parity-all.sh fab50 fab51 fab52` over every corpus: `parity/writes/` 839 / 106 / 0 (945
scenarios), `parity/web-writes/` 709 / 380 / 0 (1089 scenarios), a verdict for every scenario.
`ajax-compare.py` on a copy: `transaction-dialogs` 37 / 5 / 0, `show-older` 155 / 18 / 0,
`editengine-dialogs` 27 / 7 / 0, `editengine-dialogs-alice` 2 / 4 / 0. `phab-web` tests with MySQL: 578 passed; `cargo +nightly fmt --check` and
`cargo clippy --workspace --all-targets --all-features -- -D warnings` clean;
`test-nginx-routing.sh` all ok. `PORT_INVENTORY.md`: `disable/`, `defaultcreate/`,
`defaultedit/` and `save/` become Rust (web routes 65 → 69 Rust, 233 → 229 partial).

## 2026-12-20 (dashboards and portals)

The Dashboards and Portals routes which were partial or not ported:

- **Portal menus** (`/portal/view/N/{hide|default|reorder|edit|new|builtin}/...`) answer
  `JX.Workflow` as the home, favorites and project menus do (PHP's dialog and redirect JSON,
  drag-and-drop reorders), and their dialogs are PHP's pages in the Phabricator style under the
  "Portals" and portal crumbs (`profile_menu/writes.rs`, `forms.rs`).
- **Dialogs of the dashboard controllers** (`dashboards/dialogs.rs`, on `workflow.rs`): archiving
  dashboards and panels, removing a dashboard's panel, the tab operations (remove, move, rename, the
  notices) answer workflow requests with PHP's JSON; a move link with a valid header token writes at
  once (`hasCSRF()`); the add dialogs' posts are answered with JSON (their tokenizer dialogs stay
  PHP's); posts which aren't form posts show the dialog.
- **Creating dashboards and text and tab panels** (`/dashboard/edit/`,
  `/dashboard/panel/edit/?panelType=text|tabs`, on a dashboard with `contextPHID` and `columnKey`,
  else its first column): `phab_app_dashboard::edit::create()` writes the row, `core:create`, then
  each field with an effect (`core.create`, `core.default` for the form's defaults), the publish
  task; the panel is then placed as `didApplyTransactions()` does. Panel texts without references
  and the policies Rust sets (all users, administrators for administrators, the actor) are now
  written on existing dashboards and panels too.
- **Query panels installed from a search** (`/dashboard/panel/install/<engine>/[<query>/]`): the
  dialog's post creates the panel (`query.application`, `search.query`, `dashpanel:name`, no
  `core:create`, as the controller applies them) and adds it to the dashboard's first column
  (`install_query_panel()`); the engine must be one of PHP's search engines.

Left to PHP: other policies (public, projects, custom), texts with references, tags, configured
forms and query parameters, query panel forms and the panel type chooser, new portals, the install
dialog (its tokenizer) and its errors, the add dialogs, invalid CSRF tokens, Quicksand, workflow
requests ending in a 404 or a policy exception. nginx routes `/dashboard/(panel/)?edit/` and
`/dashboard/panel/install/...` (`test-nginx-routing.sh`: all ok).

New corpora: `web-writes/dashboard-workflows.json` (40: 33 same, 7 left to PHP),
`dashboard-create.json` (24: 14 / 10), `dashboard-panel-install.json` (14: 6 / 8) and `-alice`
(2: 1 / 1); 16 portal scenarios in `menu-workflows.json` (61: 52 / 9). Scenarios of
`dashboards.json` and `dashboard-edits.json` which Rust now writes were renamed.

`parity-all.sh fab90 fab91 fab92`: `parity/writes/` 842 same, 106 left to PHP, 0 DIFFERENT (948);
`parity/web-writes/` 829 / 405 / 0 (1234); verdicts == scenarios, no rerun needed.
`ajax-compare.py` on `parity/ajax/dashboard-panels.json` (seeded copy, alice): 11 same, 1 left to
PHP, 0 DIFFERENT. Tests of `phab-app-dashboard` and `phab-web` with MySQL pass; workspace clippy
`-D warnings` and `cargo +nightly fmt --check` clean. PORT_INVENTORY: web routes 65 / 235 partial /
14 / 58 not ported (panel install now partial).

## 2026-12-21 (Differential)

The revision page's fallbacks Mozilla's reviewers hit most, on the dev stack's revisions (a
census of `X-Phab-Fallback` over every revision on a copy: stacks on D1, D2, D4 and D5,
buildables on D52 and D53), now Rust's in the Phabricator style, byte for byte:

- **The "Stack" tab** (`revision_view/stack.rs`, new): PHP's `DifferentialRevisionGraph`, a
  breadth-first walk of the depends-on edges (types 5 and 6), `getNodesInTopologicalOrder()`
  (the last end node popped first), the graph traces of `PHUIDiffGraphView` (through
  Diffusion's `graph::render`) and the `diffusion-commit-graph` behavior, the table's
  highlighted and closed rows, and "Stack (N Open)" in red. Mozilla's
  `DifferentialRevisionWarning` builds the graph of a secure revision too (one more set of
  metadata and behavior) and warns "A public revision is depending on this secure revision."
  when an open child is not in the security project. Stacks with a cycle or with a revision the
  viewer can't see go to PHP. `ListItem` gets PHP's `phui-list-item-<color>` class for colored
  tabs.
- **The "Commits" tab**: the diff's local commits as `DifferentialLocalCommitsView` shows them
  (tree, local hash, parents, author, the summary in an `AphrontMoreView`, the date), with the
  commits Diffusion knows linked; values PHP's view fails on still go to PHP. The tab panels are
  now built lazily (`ExtraTab`), in PHP's order.
- **Builds of the diff** (`harbormaster/revision.rs` `diff_builds()`): the "Build Status"
  property, the "Unit Tests" box (`HarbormasterUnitSummaryView`, remarkup details in a
  `phabricator-remarkup` div), the history's unit status of diffs whose builds failed
  (`loadHistoryDiffStatus()`), buildable handles. Test coverage still goes to PHP.
- **Timeline titles**: parent and child revisions added, removed or both (`core:edge` 5 and 6),
  Mozilla's Bugzilla bug ID (`bugzilla.url`, PHP when unset), and "failed remote builds in" /
  passed buildables (other build statuses go to PHP).
- **Deleted comments** (D2): "This comment has been deleted." in a `comment-deleted` span,
  with the menu PHP gives it (edit and remove for its author, remove for administrators, raw
  remarkup and edit history, no quote). Comments an administrator removed and deleted inline
  comments go to PHP; the edit history dialog is left as it was.
- **Repository of the changesets**: as PHP's controller reassigns `$repository` to the
  revision's, the Diffusion paths and "other open revisions" follow the revision's repository,
  not the diff's.

Left to PHP on the dev stack: Mozilla's AI change box (D3, D6),
accepting for other reviewers (D7), drafts (D54, D9101), revisions not broadcasting (D9104).
`/differential/diff/<id>/`, the revision edit form and the lists are as before.

`page-compare.py --style phabricator` as alice and admin: D1, D50, D52, D53, `D52?vs=940`,
`D52?id=940`, `D52/new/`, `/B1`, the 50 production revisions and their comparisons the same as
PHP's (except the known D9115 emoji of the copy's data); seeded stacks (D50 above D1 and an
abandoned D6, D1's secure warning) and local commits (Git trees, Jujutsu dates, long
summaries), compared then removed. `the_revision_page_shows_its_stack`,
`_the_local_commits`, `_the_builds_of_its_diff` (`tests/styles.rs`) and the topological order's
unit tests. `SECURITY_REVIEW.md`: "Ajouts du 21 décembre".

Commits: `31bb7bc387` (stacks, local commits, builds), `1e74383dbc` (deleted comments). No route
changes its status, so the totals of `PORT_INVENTORY.md` are unchanged; nginx unchanged
(`test-nginx-routing.sh` 385 ok). Tests of `phab-web` and `phab-server` with MySQL: 588
passed; `cargo +nightly fmt --check` and workspace clippy `-D warnings` clean.

`parity-all.sh fab70 fab71 fab72` (fresh copies, every corpus): `parity/writes/` 846 / 107 / 0
(953 scenarios), `parity/web-writes/` 758 / 388 / 0 (1146), verdicts == scenarios, no rerun
needed.

## 2026-12-21 (coordinator): the merged tree verified on copies

- Every corpus over 85aee2c233 (transactions and edit engines, dashboards and portals, the revision page's stacks, commits, builds and deleted comments merged since the last combined run), on three tmpfs copies with `parity-all.sh`:
  - `parity/writes/`: 846 same / 107 left to PHP / 0 DIFFERENT (953 scenarios, verdicts == scenarios);
  - `parity/web-writes/`: 848 / 409 / 0 (1257 scenarios, verdicts == scenarios).

## 2026-12-21 (auth and login)

The `/auth/...`, `/login/...`, `/logout/` and `/emailverify/...` routes Mozilla users reach, in
PHP's markup for the Phabricator style; every session, token, cookie and redirect written as PHP
writes it, and what Rust can't reproduce exactly left to PHP (421) before anything is written:

- **Logged-out chrome** (`phui/page.rs`, `Chrome::logged_out()`): the brand alone, no search, no
  timezone or HTTPS checks; `policy.allow-public`, read-only hosts, translations and global
  rendering settings go to PHP. `phui::views::Dialog` gets footers and dialogs without a cancel
  button.
- **Login page** (`/login/`, `/auth/start/`, `/auth/loggedout/`; `login/start.rs`,
  `login/phabricator.rs`): PHP's page byte for byte, the BMO button form (OAuth state, `form-action`
  CSP through `php_headers::add_form_action()`) and the administrators' password dialog. Fixed:
  the authorize URI's scope is always `user:read` (`PhutilBMOAuthAdapter::getScope()`); Rust took
  a `scope` parameter of the request. Logged-in visitors go home as in PHP.
- **BMO callback** (`/auth/login/<pkey>/`, `login/provider.rs`): in the Phabricator style, the
  chrome is loaded before the code is spent, and the errors after it are PHP's `renderErrorPage()`
  (an error `PHUIInfoView` with its icon). BMO's own failures (code refused, profile failing) go to
  PHP, which shows its exception page. The fake BMO (`docker/fake-bmo/server.py`) answers
  `/oauth/access_token` and `/api/user/profile`.
- **End of the login** (`/auth/validate/`, `/auth/finish/`, `login/finish.rs`): the cookie check's
  failure pages in PHP's markup; the partial session made full and the `next_uri` redirect (local
  URIs only).
- **Logout** (`/logout/`, `login/logout.rs`), served without `PHAB_RUST_LOGIN`: the dialog as a
  page and as the account menu's workflow dialog, the post (`logout` log row, session deleted,
  cookie cleared, PHP's Ajax redirect in a workflow).
- **One-time login links** (`/login/once/...`, `login/once.rs`, new): the dialogs of logged-out
  visitors (invalid or spent links, bots and mailing lists, the confirmation), as
  `willSendResponse()` makes pages of them (`logged_out_dialog_page()`); the post which logs in
  stays PHP's.
- **Email verification** (`/emailverify/<code>/`, `login/email_verify.rs`, new; served without
  `PHAB_RUST_LOGIN`): the dialog page and the post verifying the address
  (`phab_auth::email::verify()`, `email-verify` log row) for users whose account is email verified;
  unverified accounts (PHP saves the user), logged-out, unapproved and disabled visitors go to PHP.
- nginx routes the login page, the BMO callback, `/auth/validate/`, `/auth/finish/`,
  `/login/once/...`, `/logout/` and `/emailverify/...` to Rust (with the `phab_ui` cookie); the
  routes creating sessions still answer 421 without `PHAB_RUST_LOGIN=1`. Parity copies run with
  `PHAB_RUST_LOGIN=1` (`parity-copy.sh deploy` recreates the container).
- `web-write-parity.py`: scenarios with their own cookies (`"cookies"`, `{phsid:alice}`), `GET`
  requests, a CSRF page per scenario, `Set-Cookie` headers compared (random values normalized),
  `{oauth_state:<phcid>}`, `{session_key:<token>}` and `{weak_digest:<text>}` placeholders, and
  normalizations of session keys, log rows' session digests, external accounts' secrets and
  registration keys.

Left to PHP: the must-verify roadblock (only with `auth.require-email-verification` or
`auth.email-domains`, unset at Mozilla), `/login/email/`, MFA enrollment and the Phabricator
style's MFA prompt (no factor providers on the dev stack), the admin pages of auth providers, MFA
providers and auth messages (the guidance engine and the Auth navigation aren't ported),
registration and account linking routes (not in nginx), invites, SSH keys, passwords.

New corpora: `parity/web-writes/login-pages.json` (19), `login-bmo.json` (16), `login-finish.json`
(13), `login-once.json` (16), `logout-alice.json` (9), `emailverify-alice.json` (12): 64 same, 21
left to PHP, 0 DIFFERENT. `SECURITY_REVIEW.md`: "Ajouts du 21 décembre", four open questions.

`Set-Cookie` headers are compared for the scenarios which send their own cookies only: compared
everywhere, they showed that PHP's edit forms set the `phfrm` cookie (the last form used,
`edit-engine/search.profilemenu` in `menu-workflows.json`) and Rust's don't — a difference left
for the owners of those forms.

`parity-all.sh fab50 fab51 fab52`: `parity/writes/` 846 / 107 / 0 (953 scenarios, verdicts ==
scenarios), `parity/web-writes/` 836 / 410 / 0 (1246, verdicts == scenarios; `menu-workflows`
rerun alone after the cookie comparison was limited, 37 / 8 / 0). `phab-web` and `phab-auth` tests
with MySQL pass; `cargo +nightly fmt --check` and `cargo clippy --workspace --all-targets -- -D
warnings` clean; `test-nginx-routing.sh` all ok. Totals of `PORT_INVENTORY.md`: web routes
partial 231 → 240, ported, not routed 13 → 6, not ported 59 → 57.

## 2026-12-21 (fulltext search)

The results of fulltext searches and the fulltext `query` constraint of the shadowed searches:

- **Query compiler and stemmer** (`phab_app_search::compiler`, `text::stem_token()`): a port of
  `PhutilSearchQueryCompiler::newTokens()` (1024-byte limit, quotes, `-`/`~`/`=`/`+` operators,
  `title:`-style functions which stick, absent and present fields, the syntax errors with PHP's
  messages) and of `stemToken()`. `tests/oracle/compiler.php` runs PHP's own code on a word list
  (American English and French, 463,023 lines: `stems.tsv.gz`) and on 4,082 hand-written and random
  queries with and without functions (`compiler.json`: tokens or error, field keys, terms, stems,
  term and substring ngrams); `tests/compiler.rs` matches them.
- **Ferret constraint** (`phab_app_search::fulltext`): `buildFerretJoinClause()`,
  `buildFerretWhereClause()` and the rank of `buildFerretSelectClause()` on the document table alone
  (ngram joins without the common ngrams, field joins, `LIKE` conditions on the raw, term and normal
  corpora, all values bound); `ranked()` reads each document's `_ft_rank` and `epochModified`,
  `object_condition()` / `search_condition()` turn the constraint into `phid IN (SELECT ...)`.
- **Results pages** (`/search/query/<key>/`, `phab-web/src/system/fulltext.rs`, Phabricator style):
  `all`, `open` and saved queries of `PhabricatorSearchApplicationSearchEngine`, as
  `PhabricatorFerretFulltextStorageEngine::executeSearch()` (each type's query with the omnipotent
  viewer, in PHP's class order, ordered by relevance or by ID without tokens, merged by type
  relevance and rank) and `PhabricatorSearchDocumentQuery` (the viewer's handles of users,
  revisions, projects, repositories, commits, dashboards, panels and portals, pages until full,
  overheating at ten times the page); the "Searched For" tags (tooltips, rendered before the page),
  the matches in bold (`preg_quote()`, PCRE2 with `u`/`i`), the form filled with the saved query,
  "Save Query", the offset pager. nginx routes `^/search/query/[^/]+/$`
  (`test-nginx-routing.sh`: all 399 ok).
- **`query` constraint** of `user.search`, `project.search`, `differential.revision.search` and
  `diffusion.repository.search` (still shadowed): the subquery added to each query's conditions;
  20–30 fulltext scenarios added to `parity/people.json`, `projects.json`, `differential.json`,
  `diffusion.json`; `shadow-replay.py` as admin and alice: 0 differed.

Left to PHP: queries PHP's compiler rejects (its error page and Conduit error), the `relevance`
order of the Conduit searches, saved queries with authors, owners, subscribers or tags, calendar
events among the results, installs with spaces, named or pinned queries, the modern style,
`query/advanced/`, `/search/?query=` (which saves a query), the web list pages' saved queries with
a fulltext query, and an overheated filter.

`page-compare.py --style phabricator` on 118 results pages (49 saved queries, each with
`?offset=100`, and the builtin queries; restricted revisions and projects among the matches) as
admin, alice, bob, emilio and gsvelto: 112 same, 6 PHP's (compiler errors), 0 DIFFERENT; the
default page list as alice: 744 same, 10 PHP's, 4 DIFFERENT, all D9115 (an emoji in a comment,
Differential's, not touched here). `parity-all.sh fab90 fab91 fab92` on fresh copies:
`parity/writes/` 846 same, 107 left to PHP, 0 DIFFERENT (953); `parity/web-writes/` 848 / 409 / 0
(1257); verdicts == scenarios. Tests of `phab-app-search`, `phab-web` (new `tests/fulltext.rs`),
`phab-app-people`, `-project`, `-differential`, `-diffusion` with MySQL pass; workspace clippy
`-D warnings` and `cargo +nightly fmt` clean. PORT_INVENTORY totals unchanged (`/search/` was
already partial).

## 2026-12-21 (coordinator): every Conduit method served by Rust on the dev stack

- With the user's go-ahead, the dev stack runs with an empty `PHAB_SHADOW_METHODS` (0a3062f459): the 76 methods which were shadowed, whose shadow replay showed no difference with alice's and admin's tokens (2026-12-18), are now answered by Rust there; a 421 still hands a call to PHP through nginx. Production keeps its list (`DEPLOY.md`) in shadow mode until its real traffic has been watched.
- The dev stack was rebuilt at 0a3062f459 (it ran d307a5ce80 before), so every page and write merged since is served there too; the login routes stay with PHP (no `PHAB_RUST_LOGIN`). `test-nginx-routing.sh`: all ok.
- `phab-replay http://phabricator.test http://<phab-rust>:8080 parity/*.json` on the dev stack (PHP with `X-Phab-Skip-Rust`, Rust directly):
  - alice: 976 same, 112 answered 421 by Rust (left to PHP), 0 different;
  - admin: 988 same, 100 answered 421, 0 different.

## 2026-12-22 (cookies)

`Set-Cookie` headers compared on every answer, and Rust's cookies made PHP's:

- **Harnesses**: `web-write-parity.py` compares the `Set-Cookie` headers of every scenario, in
  their order (no longer sorted), random values normalized as for the login corpora, and sends
  Rust the `Host` PHP sees behind nginx (without it, Rust had no domain to set cookies on and
  dropped them silently). `ajax-compare.py` (Rust asked with `curl`, no redirect followed) and
  `page-compare.py --style phabricator` compare them too.
- **Differences found** (all corpora on fresh copies, cookies compared everywhere): 3 DIFFERENT,
  each an edit-engine form whose Rust post didn't set PHP's submit cookie
  (`phfrm=edit-engine/<engine>`, `newEditResponse()`): build plans (`harbormaster.buildplan`,
  `harbormaster-edit-forms`), Herald webhooks (`herald.webhook`, `herald-webhook-forms`) and
  repository URIs (`diffusion.uri`, `diffusion-admin`). `menu-workflows` no longer differed (its
  menu item forms set `phfrm` since 2026-12-21). No `phcid`, `phsid`, `next_uri` or other
  difference outside the login corpora, which already matched; the Ajax answers (2245 same, 119
  left to PHP) and the Phabricator-style pages (750 same; the 4 D9115 pages differ by the copy
  data's emoji, as before) set no cookie on either side.
- **Shared code** (`crates/phab-web/src/cookies.rs`): the `Set-Cookie` line of PHP's
  `setcookie()`, `getCookieDomainURI()` and the submit cookie, used by `LoginRequest`
  (`set_submit_cookie(engine)`, replacing the twelve per-page `SUBMIT_COOKIE` constants), and
  `cookies::ephemeral()`, a middleware on every page and `/api/` doing
  `updateEphemeralCookies()`: a request sending a non-empty `phfrm` gets it cleared, first of the
  answer's cookies, as PHP does before any controller (the settings form no longer clears it
  itself). Left to PHP (421): such a request on a host PHP sets no cookies on (PHP fails it), and
  every request when `phabricator.cookie-prefix` is set (Rust reads and sets unprefixed names).
- **Found by the new corpus** `parity/web-writes/submit-cookie-alice.json` (10 scenarios: pages,
  a 404 and posts sent with a `phfrm`): the Phabricator-style settings page after a save drew the
  "Changes saved." notice without the icon of PHP's `PHUIInfoView` notice.

`SECURITY_REVIEW.md`: "Ajouts du 22 décembre" (cookie flags). `parity-all.sh fab50 fab51 fab52`:
`parity/writes/` 846 / 107 / 0 (953 scenarios, verdicts == scenarios), `parity/web-writes/` 923 /
429 / 0 (1352, verdicts == scenarios). `phab-web` and `phab-server` tests with MySQL pass;
`cargo +nightly fmt --check` and `cargo clippy --workspace --all-targets --all-features -- -D
warnings` clean; `test-nginx-routing.sh` all ok.

## 2026-12-22 (Differential diffs, changesets and lists)

What the revision page's neighbours still left to PHP, now Rust's in the Phabricator style, byte
for byte, with every write proven against PHP's rows:

- **Changeset view state** (`changeset_view.rs`): the Ajax requests which pick a renderer, a
  language to highlight with or hide and show a changeset (`?renderer=`, `?highlight=`,
  `?hidden=`, `?discard=`) save the viewer's `differential_viewstate` row as
  `PhabricatorChangesetViewStateEngine` does (once the answer is ready; `?discard=` answers
  PHP's empty Ajax answer). A picked language skips PHP's parse cache and highlights with
  Pygments in that language (`changeset_parse.rs`). Encodings, document engines, the standalone
  page's and comparisons' view state changes, comparisons and notebooks with a picked language
  go to PHP. The changeset Ajax answers carry `X-Phab-Style`, so `web-write-parity.py` compares
  them. New corpus `parity/web-writes/changeset-view-state-alice.json` (22).
- **The diff page's "Attach To"** (`diff_page.rs`): the post redirects to the revision's update
  form as PHP does (no write). **`/differential/diff/create/`** reads PHP's multipart form
  (`files::multipart::parse_with_array_names()`, a file chosen for `diff-file` replacing the
  pasted diff); unusual multipart bodies, uploads over 2 MiB or not UTF-8 go to PHP. New corpus
  `differential-diff-attach-alice.json` (8), `differential-diffs.json` + 6 multipart posts.
- **Saved revision queries** (`revision_queries.rs`, `revision_list.rs`, `search_page::Mode`):
  the search form's post saves the query (`buildSavedQueryFromRequest()`'s 17 parameters, in
  order) and redirects to `/differential/query/<key>/#R`; a saved query's page ("Advanced
  Search", its form open, "Save Query") and `/differential/query/advanced/[?query=]` (which saves
  the empty query on its `GET`, like PHP). Tokens Rust evaluates like PHP's datasources: users,
  projects and repositories by PHID, `viewer()`, status keys, `open()`, `closed()`; the orders
  but `relevance`. Usernames, `members()`, packages, fulltext queries (the other agent's),
  dates, Conduit-only parameters, buckets, aliases, named queries and the advanced search of a
  builtin query go to PHP. New corpus `differential-saved-queries-alice.json` (15);
  `web-write-parity.py` posts `name[]` lists.
- **Revision page**: drafts and revisions which don't broadcast yet (D9101, D9104: the "Draft"
  header tag, the draft's warning, the comment form's warning, "Submit Quietly", "Request
  Review"/"Begin Review Now" for members of secure-revision with "Publish Revision", no accept or
  reject), and "Accept Revision" for other reviewers (its checkboxes, checked on a seeded project
  reviewer of D50, then removed). Revisions with commits (`DifferentialCommitsField`, D7) now go
  to PHP: D7's page had hidden it behind the accept fallback. Drafts with builds or with the
  reviewers' warning too go to PHP.

Still PHP's on the dev stack: Mozilla's AI change box (D3–D6; needs the moz-extensions Celerity
map, which Rust doesn't read), D7 (commits), D54 (base revisions Diffusion knows), diff 9
(moves and copies), admin-removed comments and deleted inline comments, stacks with hidden
revisions or cycles.

Checks: `page-compare.py --style phabricator` as alice and admin over the lists, D1–D7, D50–D54,
D9101, D9104, comparisons, diffs 8/9/954, the create form and changesets list: the same as PHP's
or left to PHP; the 50 production revisions the same except the known D9115 emoji of the copy's
data. `ajax-compare.py` over every `parity/ajax/*changesets*.json` as alice and admin: no
difference. Tests of `phab-web` (583) and `phab-app-differential` (229) with MySQL;
`cargo +nightly fmt --check` and workspace clippy `-D warnings` clean; `test-nginx-routing.sh`
397 ok. No route changes its status: the totals of `PORT_INVENTORY.md` are unchanged.
`SECURITY_REVIEW.md`: "Ajouts du 22 décembre" (Differential).

`parity-all.sh fab70 fab71 fab72` (every corpus): `parity/writes/` 845 / 107 / 1 (953
scenarios; the DIFFERENT is the known `herald-actions` race, rerun alone: 48 / 0 / 0),
`parity/web-writes/` 883 / 425 / 0 (1308), verdicts == scenarios.

Commits: `a633ca4a92` (view state), `e813d450d5` (highlight), `bd063eabb0` (Attach, multipart),
`955178d926` (saved queries), `cdffd3e272` (drafts, accept for others).
## 2026-12-22 (People and Harbormaster)

The People and Harbormaster routes `PORT_INVENTORY.md` listed as partial or not routed, the most
used first, each step committed once its tests and comparisons showed no difference:

- **People's administration dialogs in PHP's markup** (`people_admin.rs`, through `workflow.rs`):
  disabling and enabling, disapproving, approving, making and removing administrators, renaming,
  deleting (the dialog only) and the welcome mail (its refusals and, new, its form: the three
  remarkup instructions and the custom message's `PhabricatorRemarkupControl`). The "Manage"
  page's curtain opens them with `JX.Workflow`: Rust answers the standalone dialog as PHP's JSON,
  and the dialog's post with PHP's redirect JSON; without a workflow, in the Phabricator style,
  PHP's page of the dialog under the People crumb (`setShortTitle()` as the last crumb). The
  dialogs keep PHP's children in order (`appendParagraph()`, `appendChild()`, `appendCommand()`,
  the rename form's layout view, the empty paragraph of PHP's `null` instruction) and show
  validation errors (`setValidationException()`, now in the shared `phui::views::Dialog`, with
  `short_title`). Posts which aren't form posts show the dialog, as `isFormPost()` does.
  `/people/empower/` is routed in nginx (ported, not routed before); viewers with MFA factors, high
  security sessions and `__hisec__` posts go to PHP. PHP's errors to workflow requests (404, 403,
  policy exceptions), the remarkup message of the rename refusal and a configured default welcome
  message go to PHP.
- **Harbormaster's dialogs in PHP's markup** (`harbormaster/dialogs.rs`): disabling and enabling
  plans, deleting steps, the commands of a build (and PHP's dialog explaining a command the build
  can't take, which the modern style leaves to PHP) and of a buildable's builds, under
  `buildApplicationCrumbs()` ("Harbormaster", then "Build Plans" in the plan controllers). The
  buildable's dialog renders its table of builds before anything else, as the controller does: the
  icons' metadata come first in the dialog and even in the redirect's JSON after a post.
- **Profiles** (`people_profile.rs`): bots and mailing lists (their header tags; administrators
  may edit their picture, `CAN_EDIT`; no welcome mail on the "Manage" page), blurbs
  (`PhabricatorUserBlurbField`'s block after the properties, `phui::views::property_list_with_text`,
  a `PHUIRemarkupView` from PHP's markup cache) on the profile and the "Manage" page, and the
  "Approve User" action of unapproved users. `page-compare.py --style phabricator` on a copy, with
  a bot, a mailing list, an unapproved and a disabled user and two blurbs set by hand (then
  restored): `/p/`, `/people/manage/`, `/people/revisions/` and `/people/commits/` the same as
  admin and alice; unapproved and disabled users' profiles still go to PHP (handles PHP marks as
  unreachable).

New corpora: `parity/web-writes/people-workflows.json` (41: 37 same, 4 left to PHP),
`people-workflows-alice.json` (7: 5 / 2), `harbormaster-workflows.json` (25: 24 / 1);
`people-admin.json` 27 / 14 (17 / 24 on 2026-12-18), its refusals now Rust's dialogs.
`SECURITY_REVIEW.md`: Ajouts du 22 décembre (who may disable, empower, approve; the CSRF of
workflow posts; the routing of `/people/empower/`) and an open question on empowering without
MFA.

Still left to PHP: invitations and user creation (`/people/invite/`, `/people/create/`,
`/people/new/`), the profile picture form (GD), the behavior and run dialogs of plans in PHP's
markup, running a plan on a buildable, creating plans and the creation form of steps.

Verified on fresh copies `fab90`, `fab91`, `fab92` (dump of the shared stack of 2026-12-15):
`parity-all.sh` over every corpus (157): `parity/writes/` 846 same / 107 left to PHP / 0
DIFFERENT (953, verdicts == scenarios), `parity/web-writes/` 997 / 418 / 0 (1415, verdicts ==
scenarios). `cargo test -p phab-web -p phab-app-people -p phab-app-harbormaster` with MySQL (646
passed), workspace clippy `-D warnings`, `cargo +nightly fmt --check`, `test-nginx-routing.sh` (414
ok). PORT_INVENTORY totals: web routes 69 Rust / 242 partial / 5 ported, not routed / 56 not ported.

## 2026-12-22 (Projects, transactions, home and settings)

What the most used requests of projects, transactions, home, typeahead, policy and help still
left to PHP, now Rust's, byte for byte (read-only: none of them writes):

- **Typeahead** (`datasource.rs`): the subscribers of every edit form and of Herald's actions
  (`PhabricatorMetaMTAMailableDatasource`), Herald's users or projects
  (`PhabricatorProjectOrUserDatasource`), and the search forms' users and subscribers with the
  results of the `viewer()` and `members()` functions (`PhabricatorPeopleUserFunctionDatasource`,
  `PhabricatorMetaMTAMailableFunctionDatasource`, `PhabricatorProjectMembersDatasource`,
  `PhabricatorViewerDatasource`; unique results sort first, as `getSortKey()` does). Names with
  uppercase Latin or Cyrillic letters are lowercased as `mb_convert_case()` does (they all went
  to PHP: the dev stack has some); other uppercase letters, typed functions (`members(...`),
  browsing, away users and pages PHP would query again (a full page thinned by the phase filter)
  go to PHP. New corpus `parity/ajax/typeaheads.json` (83).
- **Keyboard shortcuts** (`system/help.rs`): the dialog `JX.KeyboardShortcut` opens with "?"
  (a workflow post of the page's shortcuts), and in the Phabricator style the dialog as a page;
  the vertical `PHUITabGroupView` (`phui::layout::vertical_tab_group()`: its menu renders in the
  table before the group's tag, so its metadata comes first, unlike the horizontal one's).
  Shortcuts which aren't JSON (PHP's 400) or of unusual types go to PHP. The route becomes
  **Rust**. New corpus `parity/ajax/keyboard-shortcuts.json` (5).
- **Policy dialogs** (`system/policy.rs`): projects (their special rules for viewing and
  joining, the object section with the project's icon), and the dialog of PHP's workflow
  requests (the policy links of the headers) for applications, revisions and projects.
  Subprojects and milestones (the parent's extended policy), object policies, projects the
  viewer can't see and the refusals of workflow requests go to PHP. New corpus
  `parity/ajax/policy-dialogs.json` (22).
- **Change details of project descriptions** (`/transactions/detail/PHID-XACT-PROJ-.../`,
  `project_manage::description_edit()`): the `core:customfield` transactions of
  `std:project:internal:description`, as pages and dialogs. New corpus
  `parity/ajax/project-details.json` (5).
- **Home** (`home_page.rs`): a pinned dashboard as the home menu's default item (personal or
  global) renders as its item's page (`profile_menu::phabricator::item_page_with_classes()`,
  `phabricator-home` at `/`, not at `/home/`); checked with a dashboard pinned for alice on a
  copy (`/`, `/home/`, `/home/menu/view/901/` the same as PHP's).

Still PHP's: the header search's typeahead (`PhabricatorSearchDatasource`: applications,
repositories, symbols and monograms of every object type), the "External Accounts" settings
panel (the BMO OAuth provider refreshes tokens as it renders), the global default settings
(`/settings/builtin/global/`), removed comments (PHP's 400) and comments of other objects than
revisions (the dev stack has none), and Workboards, which aren't in this tree.

Checks: `ajax-compare.py` over the four new corpora as alice and admin (typeaheads 80 / 3 / 0 as
alice; policy dialogs 18 / 4 / 0 as alice, 21 / 1 / 0 as admin; keyboard shortcuts 3 / 2 / 0;
project details 2 / 3 / 0 as alice, the projects she can't see going to PHP) and over every
other `parity/ajax/*.json`: no difference (`remarkup-previews` showed 2 once, 0 on its rerun:
the known cache-order flake; `dashboard-panels` and `file-detach` need seeds the copies lack).
`page-compare.py --style phabricator` over the help pages, the project description details,
the project policy pages, the home pages with a pinned dashboard and the default page list: the
same as PHP's or left to PHP, except the known D9115 emoji of the copy's data. Tests of
`phab-web` (613) with MySQL; `cargo +nightly fmt --check` and workspace clippy `-D warnings`
clean; `test-nginx-routing.sh` 421 ok. `PORT_INVENTORY.md`: `/help/keyboardshortcut/` becomes
**Rust** (web routes 70 / – / 240 / 6 / 56, 372). `SECURITY_REVIEW.md`: "Ajouts du 22
décembre" (projets, transactions, accueil et réglages).

`parity-all.sh fab80 fab81 fab82` (every corpus): `parity/writes/` 845 / 108 / 0 (953
scenarios), `parity/web-writes/` 939 / 464 / 0 (1403), verdicts == scenarios (8 corpora whose
output stopped short while another ajax run shared a copy, rerun alone: 69 / 20 / 0 and
78 / 54 / 0).

Commits: `75f06353da` (typeaheads, keyboard shortcuts, policy dialogs, project details, home).

## 2026-12-22 (coordinator): the merged tree verified on copies, the dev stack rebuilt

At `c7b75556e8` (the Differential follow-up and People/Harbormaster merged), `parity-all.sh` over the 161 corpora on three fresh copies of the dev stack:

| Corpora | same | left to PHP | DIFFERENT | scenarios |
|---|---|---|---|---|
| `writes/` | 846 | 107 | 0 | 953 |
| `web-writes/` | 1043 | 433 | 0 | 1476 |

Verdicts == scenarios in both. The dev stack was rebuilt at the same commit (cookie fix included). Every Conduit method is still served by Rust (`shadow: null`). `phab-replay` of every read corpus gave alice 976 same / 112 answered 421 / 0 different, and admin 988 / 100 / 0, unchanged from 2026-12-21. Projects, transactions, home and settings were merged after this run.
## 2026-12-22 (Herald, Conduit console and small apps)

Read pages of the smaller applications in PHP's markup for the Phabricator style; nothing new is
written, so no corpus changes:

- **Conduit method pages** (`/conduit/method/<method>/`, `system/conduit_console.rs`, new):
  `PhabricatorConduitConsoleController` byte for byte: the properties (stability, returns, errors,
  OAuth scope), the description, PHP's "Call Method" form (posted to `/api/<method>`, which stays
  PHP's), the arc / curl / PHP examples quoted as PHP quotes them, the navigation and the
  application menu. Methods with documentation pages (46 on dev), saved or pinned Conduit queries,
  query strings and call URIs PHP would quote differently go to PHP. 88 method pages are the same
  on dev.
- **Application pages** (`/applications/view/<class>/`, `system/application_page.rs`, new):
  `PhabricatorApplicationDetailViewController`: details, overview, the capabilities' policies
  (global and custom policies; user and project policies go to PHP), the empty timeline, the
  curtain (edit policies, install / uninstall) and the header's status. Applications with
  configuration panels (Differential, Files, Search) or transactions go to PHP.
- **Conduit call logs** (`/conduit/log/`, its builtin queries and `/conduit/log/view/<view>/`,
  `system/conduit_log_page.rs`, new): the search form with the caller token, the calls with the
  status icons' tooltips and the callers' handles, the cursor pager and its next pages (`?after=`);
  empty results, `?before=` and unknown cursors go to PHP.
- **Herald transcripts of the other adapters** (`herald/transcript.rs`): transcripts of projects,
  commits, Herald rules... where no rule ran and no field was read, in the rules, fields and
  profile views, with the adapter's application checked as `getEnabledAdapterMap()` does; their
  transactions and the transcripts where a rule ran go to PHP.
- `page-compare.py`: `/herald/edit/3/` and the admin's rule editors listed once (fixes
  `test_page_compare.py`'s two failures); method, application and call log pages and the
  transcripts above added to the lists.

Left to PHP: the daemon pages (`/daemon/...`), `/spaces/create/`, the Herald webhook pages (edit,
view, test, key), the `/api/<method>` web call form's result, application install / uninstall /
policy edits, `/config/...`.

`parity-all.sh fab50 fab51 fab52`: `parity/writes/` 846 / 107 / 0 (953 scenarios, verdicts ==
scenarios), `parity/web-writes/` 923 / 429 / 0 (1352, verdicts == scenarios). `page-compare.py
--style phabricator`: alice 771 same, admin's viewer pages 815 same; the only DIFFERENT pages are the four
pages of D9115 (Differential, not touched here): the imported comment's text holds `?` where
the production emoji was (the import lost 4-byte characters) and PHP shows its markup cache.
`phab-web` tests with MySQL pass; `cargo +nightly fmt` and `cargo clippy --workspace
--all-targets --all-features -- -D warnings` clean; `test-nginx-routing.sh` all ok.
## 2026-12-22 (Files, Diffusion, dashboards and portals)

The Files, Diffusion (Git) and Dashboards routes `PORT_INVENTORY.md` listed as partial or not
routed, the most used first, each step committed once its tests and comparisons showed no
difference:

- **Files' dialogs answer `JX.Workflow`** (`files/delete.rs`, `files/curtain.rs`): deleting a file
  (PHP's dialog, its `appendChild()` of the escaped sentence, the post's redirect JSON; posts which
  aren't form posts show the dialog) and "Referenced Files" in a workflow. The attach dialog
  (`/file/ui/curtain/attach/<object>/<file>/`, ported, not routed before) is routed in nginx with
  the opt-in: the question and its confirmation with `appendRemarkup()`'s `(WARNING)` and
  `(IMPORTANT)` blocks, as workflow dialogs and Phabricator-style pages; the confirmed post
  (attaching through the object's editor) goes to PHP before writing.
- **The file edit form and the upload form in the Phabricator style** (`files/edit.rs`,
  `files/upload.rs`): PHP's pages byte for byte (the edit engine's "Configure Form" with its
  documentation only, the name, the alternate text, the view policy with the subscribers' object
  policy, the subscribers' tokenizer; the upload form's file control marked Required, the view
  policy of new files, the drag and drop instructions and the global upload target shown if
  supported). Uploads themselves are unchanged: anything Rust doesn't write exactly (storage rows,
  chunks) stays PHP's.
- **Every management panel of a Git repository in the Phabricator style** (`diffusion/manage.rs`):
  Basics (the state and the working copy's status as `PHUIStatusListView`s, "Updates OK" in the
  viewer's zone, the description's `PHUIRemarkupView`, the panel's own action list with its
  dividers and workflows), URIs (the observed notice, each URI's status, I/O and display) and the
  History of repositories without transactions. The modern Basics gains PHP's "Repository Active"
  item. `phui::views::curtain_with_list_id()`.
- **The dialogs choosing a panel** (`dashboards/adjust.rs`, `dashboards/tabs.rs`): adding a panel to
  a dashboard's column (the instructions, then PHP's panel tokenizer marked Required) and adding a
  tab to a tab panel, as workflow dialogs and Phabricator-style pages; their posts were Rust's
  already. `phui::form::Control::Required`.

Corpora: `parity/web-writes/files.json` (+11 delete and attach scenarios: 24 same / 14 left to PHP),
new `parity/ajax/file-attach.json` (11: 7 / 4), `dashboard-workflows.json` (45: 40 / 5, 5 new).
`page-compare.py --style phabricator` as admin and alice: the attach pages, the curtain list,
`/file/delete/`, `/file/edit/` (subscribers, no-one and object policies), `/file/upload/`, and
`/diffusion/2/manage/{,basics,uris,history,policies,storage}` with R2 active and inactive: same.
`SECURITY_REVIEW.md`: Ajouts du 22 décembre (Files, Diffusion, tableaux de bord), mainly the
routing of the attach dialog.

Still left to PHP: the confirmed attach post, new repositories, raw working-copy errors and the
History of repositories with transactions, repository edits touching daemons or the working copy,
the panel dialogs' errors, file forms with query parameters, and every write Rust doesn't
reproduce exactly.

Verified on fresh copies `fab40`, `fab41`, `fab42` (dump of the shared stack of 2026-12-15):
`parity-all.sh` over every corpus (161): `parity/writes/` 846 same / 107 left to PHP / 0
DIFFERENT (953, verdicts == scenarios), `parity/web-writes/` 1058 / 434 / 0 (1492, verdicts ==
scenarios). `cargo test -p phab-web` with MySQL (611 passed), workspace clippy `-D warnings`,
`cargo +nightly fmt --check`, `test-nginx-routing.sh` (416 ok). PORT_INVENTORY totals: web routes
69 Rust / 243 partial / 4 ported, not routed / 56 not ported (372); Conduit unchanged.

## 2026-12-22 (auth, login, search and mail)

The Search, Services and Review Helper routes `PORT_INVENTORY.md` listed as partial, the most used
first, each step committed once its tests and comparisons showed no difference:

- **Saved queries' forms and dialogs in PHP's markup** (`saved_query_pages.rs`, `saved_queries.rs`):
  the Save Query and Edit Saved Query pages in the Phabricator style, and the dialogs deleting,
  disabling, enabling and pinning queries, as pages and as PHP's JSON to `JX.Workflow`, with PHP's
  redirect JSON after their posts. Workflow posts without `__dialog__` and PHP's errors to workflow
  requests go to PHP.
- **The header search's typeahead** (`PhabricatorSearchDatasource`, `datasource.rs`, routed in
  nginx): repositories, symbols, applications, the object a name names, users (with their handles)
  and projects, as PHP's composite browses them, overfetch of composite children included. Names
  are lowercased as `mb_strtolower()` for the Latin, Greek and Cyrillic blocks (checked against PHP
  8.4's); other scripts, profile images PHP hasn't cached and names of objects Rust doesn't look up
  go to PHP. `find_symbols::symbol_path()` is shared with Diffusion (small, additive).
- **Review Helper's dialogs in PHP's markup** (`review_helper.rs`): the answer, the errors and the
  closed revision's warning, as JSON to `JX.Workflow` and as dialog pages. Fix: in the Phabricator
  style, Rust asked the service and then fell back to PHP, which asked again; everything that can
  fall back is now checked before the request. Policy exceptions and PHP's 404 to workflow requests
  go to PHP.
- **The highlighting and document engine choosers** (`system/services.rs`): their dialogs as JSON
  to `JX.Workflow` and as pages. The encoding chooser lists PHP's `mb_list_encodings()`, which
  depends on PHP's build, so it stays with PHP, as does a configured `pygments.dropdown-choices`.
- **The search's jumps to named objects** (`system/search.rs`, `datasource::object_jump()`):
  `@user`, `#project`, `rCALLSIGN` and `R12` jump to the object when the viewer can see it, and
  otherwise run a fulltext search, as PHP does. This works from the header's post and from
  `GET /search/?query=`. `GET` jumps now return PHP's 302 to the absolute URI (they returned a
  relative 303 before).

Left to PHP, recorded in `SECURITY_REVIEW.md`: everything that verifies MFA, hashes passwords,
exchanges OAuth tokens or spends one-time tokens (MFA enrollment and challenges, `/login/email/`,
`/auth/password/`, account link and refresh), the admin pages for auth providers, MFA providers
and auth messages, SSH keys (no hosting), and the Phabricator-style Mail pages.

New corpora: `parity/web-writes/saved-query-pages.json` (22: 21 same, 1 left to PHP),
`saved-query-pages-alice.json` (15: 13 / 2), `services-dialogs.json` (15: 13 / 2),
`services-dialogs-alice.json` (9 / 0), `parity/ajax/search-typeahead.json` (44: 40 / 4, as alice
and admin). Extended: `review-helper-alice.json` (15: 12 / 3), `search-primary-alice.json` (42:
34 / 8), `parity/ajax/system-services.json` (6 / 1).

Verified on fresh copies `fab30`, `fab31`, `fab32` (dump of the shared stack of 2026-12-15):
`parity-all.sh` over every corpus (165): `parity/writes/` 846 same / 107 left to PHP / 0 DIFFERENT
(953, verdicts == scenarios), `parity/web-writes/` 1122 / 438 / 0 (1560, verdicts == scenarios).
`cargo test -p phab-web -p phab-app-diffusion` with MySQL (all passed), workspace clippy
`-D warnings`, `cargo +nightly fmt --check`, `test-nginx-routing.sh` (all ok). PORT_INVENTORY
totals are unchanged (the routes stay partial): web routes 69 Rust / 242 partial / 5 ported, not
routed / 56 not ported; Conduit 41 / 76 / – / 1 / 2.

## 2026-12-22 (revision page: commits, AI box and remaining cases)

The revision page cases which still went to PHP, in PHP's markup for the Phabricator style:

- **Landed revisions** (`revision_view/mod.rs`, `timeline.rs`): the "Commits" property
  (`DifferentialCommitsField`, the commits' handles rendered before the curtain as PHP's eager
  `renderHandleList()`, so the metadata IDs follow), and the transactions of landed revisions:
  "Closed by commit ... (authored by ..., committed by ...)" from the commit's identities, with the
  "Explain Why" link when the transaction keeps the commit message's match data
  (`revisionMatchData`), "... closed this revision." when the viewer
  can't see the commit, the automatic update ("This revision was automatically updated to reflect
  the committed changes."), "not accepted when it landed" and "landed with ongoing or failed
  builds" (strength 400, pink), commit and mention edges, and inline comments marked done or not
  done (with PHP's translation quirks; the author's own done comments don't count). Identities
  (`RIDT`) and Diffusion render as PHP's handles, with the default avatar for non-users. D7 and
  the 19 `workers/update-after-commit` scenarios' pages are the same.
- **Mozilla's AI change box** on D3–D6 (`revision_view/ai_box.rs`, new): `DifferentialAIChangeView`
  in its info view, with the confidence tag, the details and the approval; its style comes from
  moz-extensions' Celerity map, which `celerity.rs` now reads as a second source (rendered after
  Phabricator's, as `CelerityStaticResourceResponse` groups them). The comment form gets "Approve AI
  Change" and its checkbox. Boxes with a comparison button (`baseDiffID`) and approvers who aren't
  users go to PHP.
- **D54**: the history's base commit links to Diffusion when the viewer can see the commit.
- **Removed comments**: "This comment was removed by ..." with the trash icon and no actions; the
  transaction's edit policy, which the removal sets to the remover, is accepted only there.
  Removed or deleted inline comments, which only hand-made requests make, go to PHP.
- **Diff 9** (`/differential/diff/9/`): files moved or copied within their directory show their
  old name under the new one in the table of contents (`newTreeVector()` pairs the file names; the
  edit string is a single substitution). Other moves, copy sources and multicopies, and moves on
  the revision page (whose comparisons match changesets across diffs), go to PHP.

Left to PHP: drafts with builds (no draft has a buildable in the corpus; it needs
`loadImpactfulBuilds()` with the build plans' "Hold Drafts" behavior and the builds' handles). A
draft can't have the reviewers' warning: `DifferentialReviewersField` only warns on revisions
needing review, so "several revision warnings" never happens for drafts.

**D9115**: the row is wrong, not the cache. `differential_transaction_comment` 38
(`PHID-XCMT-tb5zizhiqvfxru3jy7nt`) ends with `?` (0x3F) on the shared dev DB and on every copy;
`cache_markupcache` 236 (`XCMT:PHID-XCMT-tb5zizhiqvfxru3jy7nt@22@...`), written by PHP at import
time (2026-12-02 15:16), holds 🙏 (`F0 9F 99 8F`). The import wrote the emoji; a later dump and
restore lost it: MySQL 5.7's `mysqldump` writes `SET NAMES utf8` (3 bytes) by default, and
4-byte characters become `?`. No comment row in the dev DB holds a 4-byte character any more.
Fix, not applied here: `--default-character-set=utf8mb4` on the `mysqldump` calls of
`write-parity.py` (`dump()`, `dump_tables()`) and `parity-copy.sh dump`; then, on the shared DB,
with `mysql --default-character-set=utf8mb4`:
`UPDATE phabricator_differential.differential_transaction_comment SET content =
CONCAT(LEFT(content, CHAR_LENGTH(content) - 1), CONVERT(0xF09F998F USING utf8mb4)) WHERE phid =
'PHID-XCMT-tb5zizhiqvfxru3jy7nt' AND content LIKE '%completely ?'`. On a copy this makes D9115
the same for alice and admin.

`page-compare.py --style phabricator` on a copy, over D1–D7, D50–D54, D9101, D9104, D9112–D9161
and `/differential/diff/9/`: alice 64 same, admin 64 same, every page served by Rust; the only
DIFFERENT page is D9115 for both (the row above). `parity-all.sh fab20 fab21 fab22`:
`parity/writes/` 846 / 107 / 0 (953 scenarios, verdicts == scenarios), `parity/web-writes/`
1043 / 433 / 0 (1476 scenarios, verdicts == scenarios). `phab-web`, `phab-server` and `phab-db`
tests with MySQL pass; `cargo +nightly fmt` and `cargo clippy --workspace --all-targets
--all-features -- -D warnings` clean; `test-nginx-routing.sh` all ok.

## 2026-12-15 (webhooks, daemons, spaces and subscribers; finished on cebu)

The branch `wip/webhooks-daemons-spaces`, stopped mid-work on the old machine, finished and verified on cebu:

- **Herald's webhooks** in PHP's markup (`herald/webhook_page.rs`, `webhook_view.rs`, `webhook_edit.rs`):
  the webhook page (details, the rules calling it, the collapsed recent requests with the request's
  row highlighted, its timeline and curtain), its edit form and policy exception, and the test and
  key dialogs as pages and `JX.Workflow` dialogs. The test request about the webhook itself is
  queued as PHP does (the `herald_webhookrequest` row and its `HeraldWebhookWorker` task), with no
  HTTP request from Rust. The key is regenerated only on a form post. Webhook handles (`HWBH`) in
  Herald's pages follow each webhook's view policy. `seed-dev-webhooks.py` makes webhooks on a copy
  for `page-compare.py`; `web-write-parity.py` masks the shown HMAC key.
- **The daemons' console, a daemon and a task** (`system/daemons.rs`, `daemon_logs.rs`) in PHP's
  markup. A daemon PHP would downgrade and save, and tasks about users, go to PHP. The console no
  longer fails on `MIN(failureTime)` (unsigned).
- **Space create and edit forms** for a `GET` (`system/spaces_edit.rs`): the default space's note,
  the application's default policies and their controls.
- **Subscribers dialogs** of a revision and of a transaction answer `JX.Workflow` (PHP's JSON; the
  transaction's HTML title through `workflow::dialog_titled`). Other posts and refused workflow
  requests go to PHP.

Verification on cebu (copies `fab20`–`fab22` from a dump of pulau's dev database, branch merged
with `rust-port` at `6d8820f97c`): `parity-all.sh`: `parity/writes/` 846 / 107 / 0 (953
scenarios, verdicts == scenarios), `parity/web-writes/` 1142 / 443 / 0 (1585 scenarios, verdicts
== scenarios); `herald-webhooks` 8 / 3 / 0, `subscriptions` 8 / 2 / 0. Workspace tests with MySQL
(`PHAB_TEST_REQUIRE_MYSQL=1`) pass; `cargo +nightly fmt --check` and `cargo clippy --workspace
--all-targets --all-features -- -D warnings` clean; `test-nginx-routing.sh` 424 ok, 0 non-ok.

## 2026-12-15 (mail in the Phabricator style; finished on cebu)

The branch `wip/mail-auth-admin`, stopped before its first build on the old machine, finished and
verified on cebu. Despite its name, it holds only the mail pages: the auth admin pages stay in PHP.

- **`/mail/`, `/mail/query/{inbox|outbox}/` and `/mail/detail/<id>/`** in PHP's markup
  (`system/mail_page.rs`, new): the builtin queries of `PhabricatorMetaMTAMailSearchEngine` on
  `search_page` (a cursor pager of 100 mails), and the page of a mail
  (`PhabricatorMetaMTAMailViewController`: its header with the status, the "No One" policy and
  "Must Encrypt", and the message, headers, delivery and metadata tabs). `phui/page.rs` and
  `phui/views.rs` gain what these pages need.
- Left to PHP, as with the modern pages: mail to projects or lists, mail the viewer can't see
  (PHP's policy exception), previous pages (`?before=`) and cursors the viewer can't see, attached
  files, Herald's routing rules, handles of objects other than users, revisions and Herald rules,
  and users or objects PHP marks (disabled, away, restricted).

Verification on cebu (copy `fab30` from a dump of pulau's dev database, branch merged with
`rust-port`): `page-compare.py --style phabricator` over `MAIL_PAGES` plus `/mail/` and
`/mail/query/outbox/`: alice 10 same / 2 PHP's; admin, over `MAIL_PAGES`, 2 same / 8 PHP's; none different. Over
alice's whole list (`--viewer-pages alice`): 781 same, 13 PHP's, 4 DIFFERENT, all D9115 (the
comment row which lost its emoji, see "D9115" above). `parity-all.sh fab30 fab31 fab32`:
`parity/writes/` 846 / 107 / 0 (953 scenarios, verdicts == scenarios), `parity/web-writes/`
1136 / 440 / 0 (1576 scenarios, verdicts == scenarios). Workspace tests with MySQL pass;
`cargo +nightly fmt --check` and `cargo clippy --workspace --all-targets --all-features -- -D
warnings` clean; `test-nginx-routing.sh` 424 ok, 0 non-ok.

## 2026-12-15 (fewer Conduit write fallbacks; finished on cebu)

The branch `wip/conduit-write-fallbacks`, a single unverified WIP commit on the old machine,
finished and verified on cebu:

- **Unknown objects** (`dashboard.panel.edit`, `portal.edit`, `project.edit`,
  `harbormaster.buildplan.edit`, `diffusion.uri.edit`): PHP's `newObjectFromIdentifier()`
  exception ("No object exists with ID/PHID ...") when no row has the identifier. Objects the
  caller can't see, and `PHID-...` identifiers without a four-letter type, stay with PHP.
- **Refused `inline` and `inline.done` values** of `differential.revision.edit`: PHP's
  exceptions, in the transactions' order, once the revision is loaded with the caller's visibility
  filter (`edit/inlines.rs`, `edit/inline_state.rs`). Comments with a policy other than `public`,
  and callers not acting for themselves, stay with PHP.
- **Edits without effect** through Conduit (`harbormaster.buildplan.edit`, `diffusion.uri.edit`,
  `diffusion.repository.edit`): the object is saved as is and its publish task queued, as PHP's
  editor does with `setContinueOnNoEffect(true)`.
- **Two fixes made on cebu**, after the first full run found them DIFFERENT:
  `harbormaster.buildplan.edit` no longer stores a behavior's property when its transaction has
  no effect (setting the option the plan already has, its default included), as PHP's editor drops
  the transaction before `applyInternalEffects()`; and `reviewhelper.request` leaves string
  revision IDs such as `"D1"` to PHP, whose `withIDs()` throws on `%Ld` (`ERR-CONDUIT-CORE`), where
  the WIP assumed revision 0.
- Corpora extended (+41): `conduit2` (+9), `inline` (+17), `inline-done` (+9), `diffusion` (+2),
  `projects` (+2), `review-helper-alice` (+2).

Verification on cebu (copies `fab20`–`fab22` from a dump of pulau's dev database, branch merged
with `rust-port` at `6232df00e4`): `parity-all.sh`: `parity/writes/` 908 / 86 / 0 (994 scenarios,
verdicts == scenarios; before: 846 / 107 / 0 of 953), `parity/web-writes/` 1142 / 443 / 0 (1585
scenarios, verdicts == scenarios). Workspace tests with MySQL pass.

## 2026-12-16 (drafts with builds)

Branch `wip/drafts-with-builds`, on `rust-port` at `e880a51c82`.

- **The revision page names the builds holding a draft**
  (`DifferentialDraftField::getWarningsForRevisionHeader()`), which it left to PHP ("drafts with
  builds") whenever the draft's active diff had an automatic buildable.
  `DifferentialRevision::loadImpactfulBuilds()` is ported as
  `phab_app_harbormaster::web::impactful_builds()`: the active diff's automatic buildables and
  their builds as the viewer sees them (the plan table joined for `withAutobuilds(false)`, the
  eight statuses of the query, newest first), then the plans' "Hold Drafts" behavior: "Never"
  drops the build, "While Building" drops it once complete, and a plan the viewer can't see has
  the generic options (T13526). The builds are split as the field does: failed, aborted, error,
  paused and deadlocked builds block ("will not be submitted for review because N build(s)
  failed: ...", then "Fix build failures and update the revision.", in a list); otherwise the
  others are waited for ("once this build passes: ...", "once these builds pass: ...", PHP's
  English translation). The lists are `renderHandleList()->setAsInline(true)`: hovercard links to
  the builds' handles ("Build N: <plan>", "Build N: Build" when the plan is hidden), rendered
  when the controller builds the warnings, after the curtain's action list ID. A draft held as
  such (`draft.hold`), or whose builds don't hold it, keeps the plain draft warning.
- The statuses and the hold filter (`phab_app_harbormaster::drafts`) are shared with the
  engine's `revision_buildable_status()`.
- Left to PHP: drafts with 1,000 builds or more ("drafts with many builds": `phutil_count()`
  separates thousands). The editor's `loadCompletedBuildableStatus()` has no caller in PHP, so
  there is nothing to port. Not taken on: `differential.revision.edit` updates with a diff that
  has buildables ("diffs with buildables", `edit/update.rs`: `didCommitTransaction()` sends each
  automatic buildable a `container` message), and the diff page's buildables ("diffs with
  buildables", `diff_page.rs`); neither is about drafts, and neither could be checked on a
  parity copy here.
- Test: `the_revision_page_names_the_builds_holding_a_draft` (`crates/phab-web/tests/styles.rs`):
  builds which don't hold the draft (passed, autoplan, manual buildable, "Never", complete with
  "While Building"), one and several builds waited for, a hidden plan, failures, a held draft.
- Corpus: `parity/web-writes/drafts-with-builds-alice.json` (9 GET scenarios of D52, made a draft
  by its `sql`, with its build's status and plan changed).
- **Fixed on the way: the diff's "Build Status" when a build's plan is hidden.** The corpus's
  hidden-plan scenario differed on a copy: Rust drew the "Build Status" property of the diff
  detail, PHP none. `HarbormasterUIEventListener` loads the buildable with `executeOne()`, so a
  child query which rejects an object (the plan of a build, which the viewer can't see) raises a
  policy exception, and the listener hides the property (PHI430). Rust now hides it when a
  build's plan exists and the viewer can't see it. The "Unit Tests" box loads with `execute()`
  and stays. This was there before the branch, on any revision.
- Checked on cebu, a copy (`fab30`) from a dump of the dev database: `drafts-with-builds-alice`
  9 / 0 / 0 (same / left to PHP / DIFFERENT) after the fix. Before it, the 18 Differential,
  revision, Harbormaster and drafts corpora gave writes 47 / 6 / 0 and web-writes 155 / 68 / 1,
  the one DIFFERENT being the hidden plan.

## 2026-12-16: PHP's error pages for form posts and workflow requests (branch `wip/error-pages-forms`)

The biggest group of web writes left to PHP was "a page without its Phabricator style": 404, 403
and policy answers to posts and workflow dialogs, which `error_pages.rs` only drew for page loads.

- **What PHP answers**: `Aphront404Response` and `Aphront403Response` are HTML pages whatever the
  request (post, `__ajax__`, `__wflow__`), in the metadata block `__metablock__` names
  (`CelerityStaticResourceResponse`); a policy exception is a dialog, which
  `PhabricatorController::willSendResponse()` turns into `{"dialog": ...}` for Ajax requests, with
  a "Close" button. Ajax requests without `__wflow__` get `PhabricatorAjaxRequestExceptionHandler`'s
  error instead (left to PHP), and so do Quicksand requests and printable pages.
- **The middleware** reads the parameters of `application/x-www-form-urlencoded` bodies (up to the
  service's 32 MiB) before the handler and draws these answers; other bodies stay with PHP. A post
  with `__form__` (or `__hisec__`) needs a valid CSRF token, since PHP may check it
  (`isFormPost()`) before its 404.
- **`workflow_result()`** (projects, people, Harbormaster, saved queries, dashboards, webhooks,
  Review Helper) now lets 404, 403 and policy exceptions through in the Phabricator style; the
  other errors of workflow requests, and all of them in the modern style, stay with PHP.
- **Fixes the parity run found**, as posts now get Rust's 404: the profile menus' 404s after
  `buildResponse()` built the navigation link its resources (a project's picture CSS,
  `PageError::NotFoundRequiring`); Diffusion's 404s after `loadDiffusionContext()` link
  `diffusion-repository-css` (URI disable, edit and view, management panels); the policy edit page
  of a revision the viewer can't see is PHP's policy exception (left to PHP), not a 404.
- **Still left to PHP** in these corpora: `PageError::PolicyDenied` answers (policies Rust doesn't
  explain, "(left to PHP: policy)"), "the dialog again" cases (the settings and Harbormaster run
  dialogs, which have no Phabricator rendering yet), the auth dialogs, and invalid tokens.

Verification on cebu, copy `fab31` from `/tmp/parity-dumps/cebu-20261216.sql`: `parity-all.sh`
over the 35 web-write corpora which had these fallbacks: 555 same / 143 left to PHP / 0 DIFFERENT
(698 scenarios, verdicts == scenarios; the first run gave 2 DIFFERENT, fixed above, then the
corpora concerned and `policy-edit`, `diffusion-*` were run again: 0 DIFFERENT). Before, in the
2026-12-15 full run (`/tmp/parity-run-conduit2`, lost in a reboot; counts noted before it):
501 / 197 / 0 over the same corpora. HTTP tests: `tests/styles.rs`
(`error_pages_of_forms_and_workflows_render_in_the_phabricator_style`).

## 2026-12-16 (diffs with buildables)

- `differential.revision.edit` (and the web edits sharing its writer) now updates revisions with diffs that have buildables, which went to PHP before.
  - Like `DifferentialRevisionUpdateTransaction::didCommitTransaction()`: each of the diff's buildables that isn't manual gets a `container` message from the actor, and its `HarbormasterBuildWorker` task (`{"buildablePHID":…}`) is queued, newest buildable first.
- Herald's nudge in `applyHeraldRules()` is ported too.
  - Every automatic buildable of the active diff (after the update) that is still `preparing` gets a `build` message and its worker task, after the inverse edits and before the merge-conflict checks.
  - "revisions with buildables preparing builds" no longer falls back for the edited revision. It still does for linked revisions whose inverse edits would run Herald ("linked revisions with buildables preparing builds").
- `/differential/diff/N/` with buildables is drawn by Rust when none of their builds' unit results has coverage: the buildable only feeds `loadCoverageMap()`. Coverage goes to PHP ("diffs with coverage").
- The revision page's "diffs with buildables" fallback stays.
- Verified on the copy `fab70`:
  - the new corpus `writes/diff-buildables`, 8 / 0 / 0. The first run, before the nudge, had 4 DIFFERENT: the `build` message PHP's Herald sends;
  - `writes/update-actions` and `writes/creatediff` unchanged;
  - page-compare in the Phabricator style, as alice and admin, of unattached diffs given buildables (automatic, manual, preparing, failed with unit results without coverage): all same. With coverage: PHP's.

## 2026-12-16: PHP's invalid CSRF token exception, settings dialogs (branch `wip/csrf-styles`)

The 2026-12-16 full run left 29 web-write scenarios to PHP for a bad CSRF token ("invalid CSRF
tokens", "an invalid CSRF token") and 15 for "a page without its Phabricator style".

- **What PHP answers**: `AphrontRequest::validateCSRF()` throws `AphrontMalformedRequestException`.
  `PhabricatorDefaultRequestExceptionHandler` shows it as the dialog
  `Unhandled Exception ("AphrontMalformedRequestException")` (`aphront-exception-dialog`). For page
  loads that dialog sits in the controller's page under its crumbs, with status 500. For workflow
  requests it is `{"dialog": ...}` with a "Close" button to `/`. An Ajax request without
  `__wflow__` gets `PhabricatorAjaxRequestExceptionHandler`'s error (`{"error": {"code", "info"}}`)
  instead. The message has three lines: the explanation, "Ajax" or "Web", then "invalid" or "no"
  token. The token is read from `__csrf__`, or from `X-Phabricator-Csrf` when the field is
  PHP-empty.
- **How Rust does it**: handlers return `PageError::InvalidCsrf(controller)` at the same check
  that used to fall back, before any write. This is still a 421 with the reason "invalid CSRF
  tokens". The `error_pages::render` middleware replaces it with PHP's answer only in the
  Phabricator style, for an urlencoded body, outside developer mode, and only when it knows the
  controller's crumbs (pages). Otherwise the 421 still goes to PHP. Controllers given crumbs:
  Differential (comments, diff page, saved queries with "Create Diff"), people, files, Diffusion
  (management crumbs for the repository pages), edit engines, profile menus, Conduit tokens, Auth
  (settings dialogs, logout, address verification).
- **Settings dialogs in the Phabricator style**: revoke tokens, unlink, terminate sessions, and
  Diffusion's "Delete Repository" dialog. The builtin form of an edit engine now gives the
  application edit policy exception ("Unknown Object (VOID)") to users who can't edit.
- **Order kept**: the comment form loads and checks the revision first, as PHP does, so its 404
  and policy answers come first. High security no longer checks the token before granting an
  existing hisec session or a user without factors (PHP doesn't); each caller still checks
  `isFormPost()` before writing. With MFA challenges a bad token still goes to PHP.
- **Fixes the parity run found**: Conduit's dialog title had its glyph; Diffusion's activate dialog
  lacked the repository and "Manage" crumbs (PHP's `DiffusionRepositoryManageController`).
- **Still left to PHP**: `/conduit/login/` ×2 (PHP writes the certificate token without checking
  the CSRF token, so matching it would mean writing with a bad token); `/search/` (PHP saves the
  query before the check); Harbormaster's "run build plan" dialog with an error (a remarkup
  field, not ported); the login page's stale cookie error (login territory). Also left to PHP:
  unlinking outside the dialog, the modern style, developer mode, Quicksand, and bodies that
  aren't urlencoded. Security notes: `rust/SECURITY_REVIEW.md` ("jetons CSRF invalides").

Verification on cebu, fresh copies `fab60`–`fab62` from `/tmp/parity-dumps/cebu-20261216.sql`.
`parity-all.sh` over all of `parity/web-writes/` gave 1244 same / 350 left to PHP / 0 DIFFERENT
(1594 scenarios, verdicts == scenarios), up from 1205 / 389 / 0 at `fabrique-20261216.2`. The CSRF
reasons went from 29 to 3 and "a page without its Phabricator style" from 15 to 2. An earlier run
on the touched corpora found the 2 DIFFERENT fixed above; the rerun gave 0.
`page-compare.py --style phabricator` on a fresh copy gave 798 same as alice and 847 as admin
(`--viewer-pages admin`). The only DIFFERENT pages are D9115's 4, a known data issue. HTTP tests:
`tests/styles.rs` (`invalid_csrf_tokens_get_php_exception_and_write_nothing`: a forged, missing or
header token writes no row and leaves the revision's `dateModified` unchanged; a valid token goes
through).

## 2026-12-16: edits without effect and edits PHP refuses (branch `wip/edit-errors`)

The clean run of `fabrique-20261216.2` left 45 scenarios to PHP for "edits without effect" (20)
and "edits PHP refuses" (25).

- **Edits without effect** are saved as PHP saves them where PHP's editor continues on no effect
  (`setContinueOnNoEffect(true)`: the edit engine's form and Conduit edits, the relationship
  dialogs, the spaces, Harbormaster plan and Diffusion management controllers, the dashboard
  archive, tab and adjust controllers): the no-effect transactions are dropped, the object is
  still saved (`dateModified`), and a publish task is queued without transactions. Now so in
  spaces (a rename to the same name; archiving is always an effect, PHP compares `"0"` with `0`),
  files, dashboards and portals, revision relationships (an empty selection is the current list
  set again), commit edits (web and Conduit), stack edits of revisions (`parents.add` of a parent
  already there), identities, build plans, repositories and repository URIs. Still left to PHP:
  the panel archive dialog and the people rename, whose controllers don't continue on no effect
  (PHP's answer is its unhandled exception page).
- **PHP's form errors** in the Phabricator style (`PHUIObjectBoxView::setValidationException()`:
  the errors after the header, each field's short message, "Required", "Invalid" or "Duplicate",
  in its label and after it, the posted values kept, and no "Required" on a submitted form's
  fields without error): a file without a name, a repository's invalid or taken callsign or
  short name (Basics), a project renamed to another project's name. `phui::form::Control::Error`
  and `ObjectBox::validation_errors` draw them; `phab_conduit::edit::validation_messages()` reads
  the messages back from the Conduit error.
- **Still left to PHP**, with the reason: validation errors PHP doesn't catch (an unknown
  Harbormaster behavior option, a policy rule PHP refuses, a dashboard panel name too long on
  install: PHP's unhandled exception page); forms Rust only draws in the modern style (repository
  URIs, edit engine forms, menu items, the policy dialog), whose error pages can't be compared;
  dashboards and panels created or renamed to nothing (no Phabricator rendering of their edit
  forms yet).

Verification on cebu, copies `fab51` and `fab52` from `/tmp/parity-dumps/cebu-20261216.sql`
(commit `469f68c3f8`), the full run of every corpus: writes 910 / 84 / 0, web writes
1227 / 367 / 0 (verdicts == scenarios), from 908 / 86 / 0 and 1205 / 389 / 0 in the clean run
of the tip: 24 of the 45 scenarios now answered by Rust (commit-edit ×2, dashboard-edits,
dashboards, diffusion-repository-form ×5, diffusion-repository-form-pages ×5, files ×2,
harbormaster-forms, identity-edit, projects-alice, relationships, spaces ×3, stack), no other
verdict changed. An earlier targeted run (`fab50`) found the 4 repository form pages
DIFFERENT, fixed above (the "Required" of a submitted form). The 21 left: dashboard-create ×2,
dashboard-edits, dashboards, dashboard-panel-install, diffusion-admin ×4, editengine-forms,
harbormaster-forms, menu-item-forms ×3, menu-workflows, people-admin, people-workflows,
policy-edit ×2, policy-edit-alice ×2, for the reasons above. Tests: `tests/styles.rs`
(`file_forms_render_in_the_phabricator_style`,
`project_edit_forms_render_in_the_phabricator_style`), the no-effect saves in `tests/system.rs`,
`tests/files.rs`, `tests/diffusion.rs`, `tests/relationships.rs`, `tests/dashboard_edit.rs`,
`tests/harbormaster.rs` and the apps' `tests/edit.rs` and `tests/commit_edit.rs`.

## 2026-12-17: dashboard, panel and portal edit forms in the Phabricator style (branch `wip/dashboard-form`)

- **The forms** of `PhabricatorDashboardEditEngine`, `PhabricatorDashboardPanelEditEngine` and
  `PhabricatorDashboardPortalEditEngine` (`/dashboard/edit/[<id>/]`,
  `/dashboard/panel/edit/[<id>/]` with `panelType`, `contextPHID` and `columnKey`,
  `/portal/edit/<id>/`) are now drawn by Rust in the Phabricator style, PHP's
  `buildEditResponse()` byte for byte (`dashboards/edit_page.rs`): no "Configure Form" menu (the
  engines aren't configurable), the name, a dashboard's icon and layout or a text panel's text,
  the view and edit policies, the tags of dashboards and portals; the create forms' title and
  last crumb are the builtin form's name (`getObjectCreateShortText()`: "Create Dashboard", and
  PHP's "Edit Panel" for panels), the panel form keeps its context parameters as hidden inputs.
  They were Rust pages in the modern style only, so the Phabricator style sent them to PHP.
- **PHP's validation errors** (a name which is empty or too long) show the form again in the
  Phabricator style, with the posted values, the errors above the form and the name's short
  message ("Invalid": the name transactions' `newInvalidError()`); nothing is written. Rust only
  draws them when PHP would list no other error: the posted layout must be one PHP knows, a
  create form's policies ones Rust sets, a text panel's remarkup metadata the form's (`{}`).
  `apply_or_refuse()` and `create_object()` return the editor's messages
  (`phab_conduit::edit::validation_messages()`); in the modern style these posts still go to PHP.
- Left to PHP as before: query panels and the panel type chooser, configured forms of either
  engine, query strings on the edit forms, tag and other policy changes, objects the viewer
  can't edit.

Verification: copies `fab80` and `fab81` from `/tmp/parity-dumps/cebu-20261216.sql`. On the
dashboard and menu corpora (`--only 'web-writes/(dashboard|menu|portal)'`, 14 corpora, 280
scenarios) 235 / 45 / 0 before, 239 / 41 / 0 after: dashboard-create ×2 (a dashboard and a text
panel created without a name), dashboard-edits and dashboards (renamed to nothing) now answered
by Rust, their pages compared with PHP's; no other verdict changed. The GET forms (dashboards 1
to 3, panels W1, W3, W4 and W5, the create forms with and without a dashboard context, portal 1,
a dashboard and a portal with a tag) byte for byte PHP's on a copy seeded with
`seed-dev-dashboards.php`. Test: `tests/styles.rs`, `dashboard_forms_render_in_the_phabricator_style`.

### Menu item forms in the Phabricator style (same branch)

- **The forms** of `PhabricatorProfileMenuEditEngine` (`new/<mode>/<type>/`, `builtin/<item>/`,
  `edit/<id>/` of the home, favorites, portal and project menus) are drawn by Rust in the
  Phabricator style, PHP's byte for byte (`profile_menu/form_page.rs`): the menu controller's
  crumbs then "Edit Menu Item" (or "Edit Menu Item" to the configuration and "Edit"), the title
  "Edit Menu Item" or "Edit Menu Item: <name>", the item type's fields (text inputs, a builtin
  name's placeholder, the link's icon, the motivator's source, the divider's and motivator's
  instructions), the navigation's resources required though it isn't shown. Item types with
  datasource fields (dashboards, projects, applications: tokenizers) stay PHP's.
- **PHP's validation errors** of links and labels (a name or URI left empty: "Required"; a URI
  `isValidURIForLink()` refuses: "Invalid") show the form again with the posted values, every
  message above the form and each field's own short message
  (`getValidationExceptionShortMessage()` of the engine), the other fields without their
  "Required" marker; nothing is written. In the modern style, as PHP's dialog (workflow
  requests), and for errors about objects, PHP still answers.

Verification: fresh copies; `--only 'web-writes/(dashboard|menu|portal)'` 239 / 41 / 0 before
this step, 241 / 39 / 0 after (menu-item-forms: a link without a name, a `javascript:` link).
The GET forms (home link, divider, label, motivator, stored link, link named " ", stored builtin,
project and favorites forms, personal forms) and error posts (both errors, an unknown icon,
a label, a stored link, a project link with markup in the name and the URI) byte for byte PHP's
on a copy. Test: `tests/styles.rs`, `menu_item_forms_render_in_the_phabricator_style`.

Branch verification (both steps): full `parity/web-writes/` run on fresh copies `fab80`/`fab81`
(from `cebu-20261216.sql`): 1272 same / 322 left to PHP / 0 different, 1594 scenarios, a verdict
for every scenario (1266 / 328 / 0 at `fabrique-20261216.3`: the 6 scenarios above).
`cargo +nightly fmt --check`, `cargo clippy --workspace --all-targets --all-features -- -D
warnings` clean; `cargo test --workspace` with MySQL: 2089 passed, 0 failed.

## 2026-12-17: coverage in the table of contents, linked revisions with buildables (branch `wip/revision-buildables`)

What `.3` left of "diffs with buildables":

- **The revision page with buildables** was already drawn by Rust (the diff's "Build Status", the "Unit Tests" box, broken diffs in the history: `harbormaster/revision.rs` `diff_builds()`). The fallback left there, "a diff with several buildables", is PHP's unhandled exception: `HarbormasterUIEventListener`'s `executeOne()` throws "Expected a single result!" (checked on a copy, D52 given a second automatic buildable). It stays with PHP.
- **Coverage** (`loadCoverageMap()`): the revision page ("diffs with test coverage") and `/differential/diff/N/` ("diffs with coverage") now draw the table of contents' "Coverage (All)" and "Coverage (Touched)" columns (`PHUIDiffTableOfContentsItemView::renderCoverage()` and `renderModifiedCoverage()`), shown when one file has truthy coverage.
  - The map is read as the viewer sees it: the automatic buildable, its builds, the targets of their current generation (`harbormaster::revision::coverage_map()`), then the unit results, newest first, each path's reports merged (`ArcanistUnitTestResult::mergeCoverage()`, `changeset_view::merge_coverage()`).
  - The share is PHP's float division truncated by `%d` (29 covered of 100 shows 28%). Every changeset is visible on both pages, so the touched cell is the `differential-mcoverage-<md5(path)>` "Loading..." div, which the changeset's Ajax answer (already ported) fills in.
  - Left to PHP: coverage values which aren't strings ("unusual coverage"), and a diff with several automatic buildables.
- **Linked revisions with buildables preparing builds** (`check_target_buildables`, "linked revisions with buildables preparing builds"): the fallback is gone. PHP's inverse edge editors don't run Herald (`getIsInverseEdgeEditor()`, T13114), so the linked revision's buildables get no `build` message. Only the edited revision's are nudged, as before.
- New corpus `writes/linked-buildables` (3 scenarios: a parent added, a mention, both revisions with preparing buildables). Test: `tests/styles.rs` (`diffs_without_revisions_render_in_the_phabricator_style`: the columns, then "unusual coverage").

Verification on cebu, fresh copies from `/tmp/parity-dumps/cebu-20261216.sql`, binary at `72c4d91e40` (the commits after it only add the corpus, a unit test and notes):

- Targeted run (`fab90`): `writes/linked-buildables` 3 / 0 / 0, `diff-buildables` 8 / 0 / 0, and `stack`, `stack-actions`, `update-actions`, `files`, `combined`, `comments`, `several` unchanged: 115 / 9 / 0 writes, 44 / 7 / 0 web writes.
- Full run (`fab90`, `fab91`, 62 min): writes 921 / 84 / 0 (1005 scenarios), web-writes 1266 / 328 / 0 (1594), verdicts == scenarios. At `.3`: 916 / 84 / 2 (the Herald subscriber-order flake) and 1266 / 328 / 0. The 3 new scenarios are Rust's, the rest is unchanged.
- page-compare in the Phabricator style on a fresh copy (`fab92`): alice 798 same / 15 PHP / 4 DIFFERENT, admin 847 / 34 / 4 (D9115's 4), as at `.3`. The dev data has no coverage, so these lists don't touch it. Then the same copy got seeded coverage: D52's and D53's unit results, and builds with coverage on the unattached diffs 8 and 9. The seeds cover two merged reports, `"0"`, `""`, `"NNN"`, paths not in the diff, a target of an older generation, and 29 covered out of 100. `/D52`, `/D53`, `/differential/diff/8/` and `/differential/diff/9/` are same as alice and admin, drawn by Rust. Before this branch, all four were PHP's.
- Workspace tests with MySQL (205 test binaries ok), clippy `-D warnings`, fmt, nginx routing (0 non-ok).

## 2026-12-18: edit engine forms in the Phabricator style (branch `wip/editengine-forms`)

- **`phui/edit_page.rs`**: `PhabricatorEditEngine::buildEditResponse()` in the Phabricator style for any engine: the white box whose header is the title and, for configurable engines, the "Configure Form" menu (`buildEditFormActions()`), the validation errors above the form, `editEngine` and the context parameters as hidden inputs, the controller's crumbs and resources, a two column view without a page header. `revision_edit_page::form_actions()` takes an optional object ID (create forms link `edit/parameters/`).
- **Forms now drawn by Rust with PHP's markup** (they were Rust pages in the modern style only, so the Phabricator style sent them to PHP):
  - the form of forms, `/transactions/editengine/<engine>/edit/[<id>/]` (`PhabricatorEditEngineConfigurationEditEngine`, configurable): name, preamble, view policy; the create form's title is the builtin form's name ("Create Form") and its button "Create New Form"; "Edit Form Configuration" points at the builtin form of forms for viewers with `CAN_EDIT` on Transactions, at `nomanage/` otherwise (configured forms of forms stay PHP's, as before);
  - the URI form of Diffusion, `/diffusion/<repo>/uri/edit/<id>/` (`DiffusionURIEditEngine`): the Git or Mercurial instructions (remarkup), the URI, the I/O and display types, `diffusion-repository-css` required first as `loadContext()` does;
  - the identity form, `/diffusion/identity/edit/<id>/` ("Assigned To", single-value tokenizer with its `.initial`); the `unassigned()` token stays PHP's;
  - the commit form, `/diffusion/commit/edit/<id>/` (auditors, tags, subscribers);
  - the build plan form, `/harbormaster/plan/edit/<id>/` (name, policies with the subscribers' object policy, tags reversed as the projects extension reads them, subscribers, the plan search engine's application menu).
- **PHP's validation errors, nothing written** (Phabricator style; in the modern style they stay PHP's): a form name left empty ("Form name is required.", "Required"), a URI post the editor refuses with one error (another URI observes, an unknown I/O or display type, an invalid URI: "Invalid" on the field, the URI loses its "Required"), an identity assigned to something which isn't a user (`User "<PHID>" is not a valid user.`, with the posted `.initial`), a build plan renamed to nothing ("You must choose a name for your build plan."). Rust draws them only when the other checks pass (fields present, policies, tags and subscribers unchanged, empty remarkup metadata, preambles which mention no object), so PHP would list no other error; several errors go to PHP.
- Left to PHP as before: the step form (`HarbormasterStepEditController`, not an edit engine), new URIs, identities and plans, edit actions, query strings on the forms, the forms of viewers who can't edit (the policy pages), and the other cases each module lists.

New scenarios: `editengine-forms` (+3: a form renamed to nothing, a files form and a saved form without a name), `diffusion-admin` (+3: an unknown display type, two errors, a URI with markup which `PhutilURI` may read differently), `identity-edit` (+1, with an initial value), `harbormaster-edit-forms` (+2: a plan renamed to nothing, with and without a tag and a subscriber). Tests: `tests/styles.rs` (`edit_engine_forms_…`, `uri_forms_…`, `identity_commit_and_plan_forms_render_in_the_phabricator_style`).

Verification on cebu, from `/tmp/parity-dumps/cebu-20261216.sql`, binary at the branch's code commits:

- Targeted corpora (`editengine*`, `diffusion-admin`, `commit-edit`, `identity-edit`, `harbormaster-edit-forms`, `harbormaster-forms`): 93 / 32 / 0 (125 scenarios) before, 106 / 28 / 0 (134) after; every new scenario is Rust's except the two left to PHP on purpose, and the pages of the error forms are compared with PHP's.
- Full run on three fresh copies (`fab80`–`fab82`): writes 921 / 84 / 0 (1005 scenarios), web-writes 1285 / 318 / 0 (1603), verdicts == scenarios (1272 / 322 / 0 of 1594 at `fabrique-20261217.1`).
- page-compare in the Phabricator style on a fresh copy: alice 799 same / 14 PHP / 4 DIFFERENT, admin 849 / 32 / 4 (D9115's 4), from 798 / 15 / 4 and 847 / 34 / 4. The GET forms (revision, Files and project forms of forms, new and saved; URIs 101 and 102 of R2; commit 101; identities 1 and 4; plan 1), also seeded with auditors, tags, subscribers and an assignee, are PHP's byte for byte as admin and alice.
- Workspace tests with MySQL (205 test binaries ok), `cargo clippy --workspace --all-targets --all-features -D warnings`, `cargo +nightly fmt --check`, nginx routing (0 non-ok).

## 2026-12-18: menu item forms with datasources, the panel type chooser, the "Add Panel to Dashboard" dialog, menu item dialogs (branch `wip/datasource-forms`)

- **Menu item forms with datasources** (`profile_menu/form_page.rs`, `forms.rs`): the dashboard,
  project and application items' forms are drawn by Rust in the Phabricator style, PHP's byte for
  byte. Their field is `PhabricatorDatasourceEditField` with a single value: PHP's
  `AphrontFormTokenizerControl` (`aphront-basic-tokenizer` init data with a limit of 1, the
  datasource's placeholder and browse URI), its tokens from the handles (`newFromHandle()`: a
  dashboard's name and the application's icon, a project's as the revision form draws it, an
  application's name and icon; "Restricted Dashboard"/"Restricted Project" with `fa-lock` and the
  `disabled` color for objects the viewer can't see, "Unknown Object (…)" for missing ones), the
  initial value sent back as `<key>.initial[]` (the stored PHID, or once posted the posted one).
  PHP's errors about those objects show the form again with the posted tokens: "You must choose a
  dashboard/project/application." ("Required") and "<Type> "<PHID>" is not a valid <type> which
  you have permission to see." ("Invalid"); nothing is written. Left to PHP: values which aren't
  PHIDs of the field's type, applications Rust doesn't know or the viewer can't see, milestones,
  the form item type (`editengine`).
- **The panel type chooser** (`dashboards/panel_type.rs`): `/dashboard/panel/edit/` without a
  known `panelType` answers PHP's "Choose Panel Type" dialog (a flush big object list of the
  query, tab and text panel types, each linking to the request's URI with `panelType` replaced as
  `replaceQueryParam()` does), as the page of the dialog in the Phabricator style and JSON to
  workflow requests; canceling to the context dashboard or `/dashboard/panel/`. Missing or
  uneditable contexts (PHP's 404), posts with an invalid CSRF token and the modern style stay PHP's.
- **The "Add Panel to Dashboard" dialog** (`dashboards/install_dialog.rs`): opening it
  (`/dashboard/panel/install/<engine>/[<query>/]` without a form post) shows PHP's dialog, named
  after the query (`loadEnabledNamedQueries()`: the viewer's or a global saved query, else the
  builtin one unless disabled), with the engine and query as hidden inputs and the query's results
  as the cancel URI; a post PHP refuses (no name, no dashboard, a dashboard the viewer can't edit)
  shows it again with PHP's errors. Left to PHP: engines Rust doesn't know, a dashboard which
  doesn't exist (PHP's unhandled exception), the modern style.
- **Menu item forms as PHP's dialog** (`profile_menu/form_page.rs`): a workflow request which
  doesn't submit the form gets PHP's full width dialog (the form's layout with its `editEngine`
  input, no submit row), and a refused workflow post gets it again with the errors. A dialog with
  parameters (a new item's values from the request) and Quicksand stay PHP's.
- **Not ported** (left as before): query panel forms (`/dashboard/panel/edit/?panelType=query`
  and editing a query panel: `PhabricatorDashboardQueryPanelQueryEditField` needs the enabled
  named queries of every panel-capable search engine, most of which Rust doesn't know), the
  edit-engine forms and the diffusion-admin URI form (another branch), panel install posts
  without a query or with a name the editor refuses.

Verification (fresh copies from `/tmp/parity-dumps/cebu-20261216.sql`):

- `--only 'web-writes/(dashboard|menu|portal)'`: 241 / 39 / 0 on 280 scenarios before; 249 / 38
  / 0 after the tokenizers (7 new scenarios), 261 / 33 / 0 after the chooser and the install
  dialog (7 more), 266 / 32 / 0 after the dialogs (4 more; 298 scenarios), every new scenario
  answered by Rust except the two meant for PHP.
- page-compare in the Phabricator style on the menu item forms (new and stored dashboard, project
  and application items in the home, portal, project and favorites menus, restricted and unknown
  objects) and the chooser (with and without an unknown type): every page Rust serves the same as
  PHP's (one application item, Pholio's, stays PHP's).
- Full run (`fab90`–`fab92`, 39 min): writes 921 / 84 / 0 (1005 scenarios), web-writes 1297 /
  315 / 0 (1612), verdicts == scenarios (1272 / 322 / 0 on 1594 at `fabrique-20261217.1`).
- page-compare (fresh `fab93`): alice 799 same / 14 PHP / 4 DIFFERENT, admin 848 / 33 / 4 (D9115's
  4, as before).
- Tests: `tests/styles.rs` (`menu_item_forms_render_in_the_phabricator_style`, now with the
  tokenizer and its errors; `panel_type_chooser_renders_in_the_phabricator_style`),
  `tests/dashboard_edit.rs`. Workspace tests with MySQL: 2091 passed, 0 failed; clippy `-D
  warnings`, fmt, nginx routing (0 non-ok).

## 2026-12-19: Conduit writes PHP refuses, answered by Rust (branch `wip/conduit-tail`)

The clean run of `fabrique-20261218.1` left 84 of 1005 Conduit write scenarios to PHP. Each
reason was read against PHP (probes on a parity copy, PHP against PHP, for the answer and the rows
written) and ported where PHP's answer is a refusal Rust can give exactly, or a write Rust already
makes the same way; anything whose answer depends on more than Rust knows stays PHP's.

- **Identifiers** (`phab_conduit::edit::identifier()`, `names_no_object()`): a name no PHID type
  can load (no digit, no `#`, `@`, `r` or `R` prefix, not a commit hash) gets
  `newObjectFromIdentifier()`'s 'Monogram "X" does not identify a valid object.'. Revisions:
  `D<id>` only as `/^D[1-9]\d*$/i` (`D051` loaded D51 before), a monogram of a revision the viewer
  can't see or which doesn't exist and `D0…` get the monogram error, an ID no revision has 'No
  object exists with ID'; these come before the other errors, as in PHP. Projects by hashtag
  (`#slug`, visible projects only). Users by `@username` (ASCII, case-insensitive), and `user.edit`
  without an identifier gets the edit engine's policy exception ("Unknown Object (????)").
- **Projects** (`apps/project/src/{edit,editor,create}.rs`): edits without transactions (saved
  without effect), an empty name on an edit (PHP lets it through), repeated colors and icons,
  hashtag errors in PHP's words ('Hashtags must contain at least one letter or number. The hashtag
  "X" is not valid.', 'These hashtags are invalid: a, b.', 'Project hashtag "x" is already used
  by another project.'; several taken hashtags stay PHP's), value type errors ("Exception when
  processing transaction of type …"), `project.create` without a name ("Projects must have a
  name.") or without members.
- **Flags** (`apps/flag/src/edit.rs`): a PHID with no object gets PHP's "Unknown Object (<type>)"
  handle (an object the viewer can't see stays PHP's), `null` colors and notes their defaults
  (`getValue()` coalesces), a color word MySQL's "#1366: Incorrect integer value", a missing object
  "#1048: Column 'objectPHID' cannot be null".
- **Revisions** (`apps/differential/src/edit*`): dependency cycles of one or two revisions
  (`parents.add` of the revision itself or of a parent depending on it, `Depends on` in the
  summary) get the edge editor's "Graph cycle detected (type=5, cycle=…)." with nothing written
  (PHP writes and rolls back); longer cycles stay PHP's, as do the forms'. `subscribers.*` with
  user PHIDs no longer stop the refusals PHP gives first (a commandeer of a closed revision).
  `differential.setdiffproperty` with scalar JSON: `ERR_INVALID_DATA`.
- **Commits and URIs** (`apps/diffusion/src/{commit_edit,uri_edit}.rs`): an audit action PHP's
  `validateAction()` refuses gets its message (accept, concern, resign, verify), when it is the only
  action and no auditors change; URI edits check the edit types first ("Valid types are:
  repository, uri, io, display, disable.": credentials went with Passphrase).
- **Harbormaster**: `harbormaster.sendmessage` to a buildable by monogram (`B1`, as by PHID), a
  revision receiver's 'Receiver object (of class "DifferentialRevision") is not a valid receiver.',
  an artifact without target ('No such build target ""!'), a step created with transactions (no
  types), a build created (PHP's attach-data exception).
- **Users and policies**: `user.disable` of an empty list (`%Ls` exception), `policy.create` of an
  unknown object type (`{}`, PHP's 404 encoded, nothing written), a rule value of the wrong type
  (`list<string>` type error), no default ("#1048: Column 'defaultAction' cannot be null").
- **`reviewhelper.request`** (`phab-web/src/review_helper.rs`, one function): a revision ID string
  PHP's `is_numeric()` surely refuses (a letter, empty) gets the `%Ld` exception; other syntaxes
  stay PHP's.

Still left to PHP, by reason (47 scenarios): PHP successes needing features Rust lacks
(descriptions and other custom fields, comments with mentions or commit references, Mercurial and
Subversion diffs and coverage, build plan creation and empty renames, panel text, new URIs, empty
URIs, progressive JPEGs, mozphab's local commits with floats, usernames and unknown users as
project members, D7 accept-and-reject, revision titles PHP refuses or keeps); errors whose order or
text depends on more than Rust checks (Git command errors, `diffusion.looksoon` type errors,
malformed raw diffs and changes, a view policy which would lock the viewer out, unknown project
types whose list depends on the context, `inline.done` type errors, `user.disable` partial writes,
the `D2` edge-key error after validation, `file.upload` with a numeric name, which PHP refuses after
writing a blob).

Verification on cebu, from `/tmp/parity-dumps/cebu-20261216.sql`:

- Targeted run of the 20 touched write corpora (fresh `fab90`): 428 / 38 / 0, from 393 / 73 / 0;
  0 DIFFERENT. By corpus (now / base left to PHP): projects 6 / 15, flags 0 / 4, policies 0 / 4,
  harbormaster 0 / 3, commit-edit 2 / 4, stack 1 / 3, users-alice 1 / 3, review-helper-alice 0 / 2,
  users-admin 1 / 2, commandeer-with, comments, conduit2, creatediff, diffusion, text-fields one
  fewer each.
- Full run on three fresh copies (`fab90`–`fab92`, binary at `0bf773928f`): writes 958 / 47 / 0
  (1005 scenarios), web-writes 1314 / 307 / 0 (1621), verdicts == scenarios, from 921 / 84 / 0
  and 1310 / 311 / 0. The 37 writes are the targeted run's 35 and harbormaster-edits' 2 (a build
  and a step created); in web-writes, diffusion-repository-form-alice and
  diffusion-repository-form-pages-alice are 2 / 0 each (0 / 2 in the base run; no web code changed
  here but `review_helper.rs`).
- Tests: the apps' `tests/edit.rs` (flag, project, people, differential `edit` and `inline`),
  `diffusion/tests/{commit_edit,uri_edit}.rs`, `harbormaster/tests/{object_edit,writes}.rs`,
  `policy/tests/policy_create.rs`, `differential/tests/creatediff.rs`,
  `phab-web/tests/review_helper.rs`, unit tests for `names_no_object()`,
  `is_surely_not_numeric()` and the buildable monogram. Workspace tests with MySQL: 2097 passed,
  0 failed; clippy `-D warnings`, `cargo +nightly fmt --check`.

## Web policies (2026-12-19, `wip/web-policies`)

Web-write scenarios PHP answered around policies, now Rust's, byte for byte in the Phabricator
style:

- **Policy exceptions drawn** ("You Shall Not Pass", `error_pages::edit_rejection()` and
  `application_rejection()`): global named queries a non-administrator edits or disables
  (`PHID-VOID`, "Unknown Object (VOID)", the private-queries rule), revisions the viewer can't see
  in the custom policy dialog and Review Helper's, viewers without "Can Create Spaces", spaces and
  repositories the viewer can't edit (repository forms and the diffusion-admin pages).
- **PHP's unhandled exceptions** (`PageError::Unhandled`, `error_pages::exception_page()`): a
  form post without a policy field is null for PHP, which then fails to save
  (`AphrontQueryException`, "#1048: Column 'viewPolicy' cannot be null", viewPolicy first): the
  500 dialog under the controller's crumbs, nothing written (build plans, webhooks); the custom
  policy dialog's invalid action (`Invalid action '...'!`). The page's node IDs follow those the
  controller made first (`Unhandled::node_ids`).
- **Policy changes written** (`core:view-policy`, `core:edit-policy`, after
  `validatePolicyTransaction()`: known policies only — users, administrators, no one, public when
  allowed, existing users, projects and custom policies — and the actor keeps the capability):
  spaces (with the name; posts without their policies or with description changes stay PHP's),
  webhooks, edit engine forms (`web_edit::check_forced_policy()`), and portals (the dashboard
  editor's `Change::Portal`, with `is_settable_policy()`, as dashboards and panels). A view policy
  change of an object with attached files which aren't public stays PHP's (it scrambles their
  secrets). Build plans validate theirs, then go to PHP.

Left to PHP: "policies which exclude the actor" (revision form errors, the differential crate),
project policy changes, build plan policy writes, workflow requests (9), the rest of "edits PHP
refuses" (4: the policy dialog's errors), forms whose errors Rust doesn't draw (webhooks, spaces
"no one"), the non-canonical diffusion paths (Rust redirects before PHP's exception; unchanged).

By reason (web-writes, before → after): a form post without its policies 10 → 1, policy
exceptions 9 → 0, viewers who may not create spaces 8 → 0, repositories the viewer can't edit 4 →
0, policy changes 4 → 1, description and policy changes 2 → 0, spaces the viewer can't edit 1 →
0, edits PHP refuses 6 → 4; policies which exclude the actor 4 and a workflow request 9
unchanged.

Verification (fresh copies of `/tmp/parity-dumps/cebu-20261216.sql`):

- Full run (`fab80`–`fab82`, 40 min): writes 921 / 84 / 0 (1005 scenarios), web-writes 1343 /
  281 / 2 (1626 scenarios, 5 new), verdicts == scenarios. The 2 DIFFERENT (the invalid action
  page's node IDs) fixed after it: `web-writes/policy-edit*` 17 / 10 / 0 on a fresh copy, so
  1345 / 279 / 0 (from 1310 / 311 / 0).
- page-compare in the Phabricator style (fresh `fab81`): alice 801 / 12 / 4 (799 / 14 / 4
  before), admin 849 / 32 / 4 (D9115's 4, as before).
- Workspace tests with MySQL: 2094 passed, 0 failed; clippy `--all-features -D warnings`, fmt.

## 2026-12-20: Harbormaster step forms, new build plans, identities and repository URIs in the Phabricator style (branch `wip/step-forms`)

Web writes and forms still left to PHP (421 + `X-Phab-Fallback`), now Rust's in the Phabricator
style, byte for byte:

- **Build step forms** (`HarbormasterStepAddController`, `HarbormasterStepEditController`;
  `harbormaster/step_pages.rs`, `step_forms.rs`): the list of step implementations by group
  (`/harbormaster/step/add/<plan>/`), the edit form (`/harbormaster/step/edit/<id>/`: name, the
  implementation's settings, "Depends On" with `HarbormasterBuildDependencyDatasource`'s
  parameters, description, the "Build Variables" box and the step's timeline) and the creation
  form (`/harbormaster/step/new/<plan>/<class>/`). The required URI left empty shows the form
  again with "URI is required." (nothing written). Dependencies are written on edits and
  creations (`harbormaster:step:depends` between the description and the name, as PHP), and
  edits without effect are saved as PHP's controller does (`setContinueOnNoEffect(true)`).
  `phui::form::Control::SourceTokenizer`: a tokenizer with its own datasource URI and no browse
  URI.
- **New build plans** (`/harbormaster/plan/edit/`; `harbormaster/forms.rs` `plan_create`,
  `apps/harbormaster/src/plan_edit.rs` `create_plan_from_web()`): the form, for viewers with
  "Can Create Plans", with the application's default policies; the post writes the plan, the
  `core:create`, name and policy transactions (`core.create`, and `core.default` when a policy is
  the default) and the publish task; an empty name shows the form again with PHP's error. Tags,
  subscribers, policies Rust doesn't set, viewers who can't create plans, and the modern style
  stay PHP's.
- **New identities** (`/diffusion/identity/edit/`; `diffusion/identity_edit.rs` `create`): the
  form; PHP can't save an identity without a name, so a post with a user, `unassigned()` or no
  assignee gets PHP's exception page ("#1048: Column 'authorPHID' cannot be null", 500, nothing
  written), and one with another assignee the form again with PHP's error.
- **New repository URIs** (`<repository>/uri/edit/`; `diffusion/edit.rs` `create_uri`,
  `apps/diffusion/src/uri_edit.rs` `create_from_web()`): the form ("Create Repository URI", the
  Git instructions, I/O and display types) and its post: the URI row, `core:create` and the
  transactions with an effect (`core.create`), then the final effects of edits (the repository's
  `remote-uri`, the URI index, the status message) and the publish task. One validation error
  (an empty URI: "A repository URI must have a nonempty URI.", short "Required"; an Observe URI
  when another observes; unknown types) shows the form again; several, Mercurial repositories and
  the modern style stay PHP's.
- nginx: `/diffusion/identity/edit/` and `<repository>/uri/edit/` routed to Rust; tests in
  `scripts/test-nginx-routing.sh`.

Not done: build plan policy writes and dashboard query panel forms (out of time).

Verification (fresh copies `fab60`, `fab61` of `/tmp/parity-dumps/cebu-20261216.sql`, built from
this branch):

- `parity-all.sh` on `web-writes/{harbormaster-edit-forms,harbormaster-forms,identity-edit,diffusion-admin}`:
  62 / 16 / 0 (78 scenarios, on `rust-port` 62c62797bc) → 91 / 14 / 0 (105 scenarios, 27 new:
  the GET forms, plan creations, step dependencies and edits without effect, identity and URI
  creations), verdicts == scenarios. harbormaster-edit-forms 21 / 6 → 38 / 3, identity-edit
  7 / 1 → 12 / 1, diffusion-admin 18 / 5 → 25 / 6 (the new Mercurial URI creation is PHP's),
  harbormaster-forms 16 / 4 unchanged. Left to PHP in these corpora: workflow requests, invalid
  CSRF tokens, Mercurial repositories, posts without `editEngine` or a field, several validation
  errors, URIs `PhutilURI` may read differently, tags of new plans, assignees named by username,
  running plans manually and behavior posts PHP refuses.
- page-compare `--style phabricator` (fresh `fab61`), admin and alice: the plan, step, identity
  and URI forms (edit and create), the step list, plan 1 and step 1: all `same` (alice, who may
  not create plans, gets PHP's `/harbormaster/plan/edit/`).
- Tests with MySQL: `phab-web`, `phab-app-harbormaster`, `phab-app-diffusion`: 797 passed, 0
  failed; `cargo clippy --workspace --all-targets --all-features -D warnings`, `cargo +nightly
  fmt --check`, `test-nginx-routing.sh` (0 failures).

## 2026-12-20: auth admin and mail (branch `wip/auth-admin-mail`)

Auth's administration pages, read only, in both styles (`rust/crates/phab-web/src/system/auth_admin.rs`;
nginx routes `/auth/`, `/auth/config/view/<id>/`, `/auth/message/[<id|key>/]`, `/auth/message/edit/[<id>/]`):

- `/auth/`: the providers (newest first, enabled or not, their domains), the guidance of
  `auth.lock-config` and registration; "Add Provider" disabled for viewers without "Can Manage
  Auth Providers" (any user sees the list, as in PHP).
- `/auth/config/view/<id>/`: type and flags, the curtain (its edit/enable/disable actions stay
  PHP's) and the timeline (enable/disable and the flags' transactions; others, which may hold
  secrets, go to PHP; provider properties are never read).
- `/auth/message/` (the seven types and their stored messages), `/auth/message/<id>/` (type,
  default text, remarkup preview, timeline), `/auth/message/<key>/` (redirect to the stored
  message, or the placeholder page), and the message form (`GET`; the save posts 421 and nginx
  replays them to PHP; the modern style's form stays PHP's).
- PHP's refusal ("You do not have permission to manage authentication providers.") on the
  provider, message and form pages, before the 404 as `requireApplicationCapability()` does.
- `herald::rule_page`'s titled timeline gained an icon color (`load_colored_timeline()`).

Mail (`system/mail_page.rs`): PHP's policy exception ("Restricted MetaMTA Mail") for a mail or a
cursor the viewer can't see, previous pages (`?before=`, `sliceResults()` and the pager's links
as PHP's), handles of projects and commits. Still PHP: mail to projects or lists, mail sent by
an application (`PHID-APPS-…`, 2 of the dump's 1810), attachments, routing rules, saved queries,
cursors which don't exist.

Stays PHP by rule: MFA, passwords, OAuth, tokens, provider config new/edit/enable/disable (they
hold secrets), SSH keys, invites, `/config/`.

PORT_INVENTORY web routes: 70 Rust / 242 partial / 4 / 56 not ported → 70 / 247 / 4 / 51 (372).

Verification (fresh `fab70` of `/tmp/parity-dumps/cebu-20261216.sql`):

- page-compare in the Phabricator style, with 11 new auth pages and 4 new mail pages: alice
  818 / 10 / 4 (801 / 12 / 4 before: the two mails PHP served are Rust's), admin 872 / 24 / 4
  (849 / 32 / 4: eight mail pages, the policy exceptions, are Rust's); the 4 DIFFERENT are D9115's,
  as before.
- `phab-web` and `phab-app-harbormaster` tests with MySQL: 691 passed, 0 failed (new
  `tests/admin_pages.rs::auth_administration_renders_in_the_phabricator_style`); clippy
  `--all-features -D warnings`, fmt, `test-nginx-routing.sh` all ok.

## 2026-12-20: query panels and policy writes (branch `wip/panel-policy`)

Web writes still left to PHP (421 + `X-Phab-Fallback`), now Rust's, byte for byte in the
Phabricator style:

- **Dashboard query panel forms** (`/dashboard/panel/edit/?panelType=query`,
  `/dashboard/panel/edit/<id>/` of query panels; `dashboards/query_panel.rs`, `edit.rs`,
  `edit_page.rs`, `apps/dashboard/src/edit.rs`): "Search For" lists the panel search engines of
  the applications the viewer can see, by description; "Query" is filled by the
  `dashboard-query-panel-select` behavior with each engine's named queries: the builtin ones
  (with the administrators' extra ones) and those of `search_namedquery` of the viewer and
  `scope.global`, disabled builtins left out, by name as `asort` orders them. Celerity IDs follow
  PHP's (the engine and query controls get theirs before the behavior, the others at rendering:
  `phui::form::Control::WithId`). Posts write `query.application`, `search.query` (with
  `core.default` when empty) and `search.limit` (0 is null) on creation, the changed ones on
  edits; PHP's errors (no name, unknown engine, negative limit) show the form again with PHP's
  markers. Left to PHP: the modern style's form, limits PHP may read as floats (`1e2`), named
  queries saved twice or numeric, posts without every field, policies Rust doesn't set, panels
  with unusual properties. Fixed on the way: the `utf8mb4_bin` columns of `search_namedquery`
  are decoded as bytes (they made the query panel install dialog fall back too).
- **Build plan policy changes** (`/harbormaster/plan/edit/<id>/`; `harbormaster/forms.rs`,
  `apps/harbormaster/src/plan_edit.rs` `PlanChange::Form`): `core:view-policy` and
  `core:edit-policy`, after the name, for global, user and project policies the viewer keeps.
- **Project policy changes** (`/project/edit/<id>/`; `project_edit.rs`,
  `apps/project/src/editor.rs`): view, edit and join policies, in PHP's order; view and edit
  validated as `validatePolicyTransaction()` does (the viewer must keep the capability), the
  join policy, which PHP doesn't validate, when Rust knows it.
- Still PHP's: policies which exclude the viewer (PHP's validation error, not drawn by Rust),
  custom policies of these subscribable objects, object policies; and the revision form's
  "policies which exclude the actor" errors (not done: out of time).

Verification (fresh copies `fab60`, `fab61` of `/tmp/parity-dumps/cebu-20261216.sql`, built from
this branch):

- `parity-all.sh` on `web-writes/(dashboard|harbormaster|project|policy|revision-edit)*`
  (24 corpora before, 26 after): 334 / 74 / 0 (408 scenarios, on `rust-port` ac9fc0d5f1) →
  367 / 81 / 0 (448 scenarios, 40 new), verdicts == scenarios. New corpora
  `dashboard-query-panels` 22 / 3 and `dashboard-query-panels-alice` 4 / 0 (the GET forms, with
  named queries, creates, edits and errors); dashboard-create 19 / 8 → 20 / 7 (its query panel
  creation), harbormaster-edit-forms 38 / 3 → 41 / 6 (6 new plan policy scenarios, 3 left to
  PHP: policies excluding the viewer, a custom policy), projects-alice 14 / 5 →
  17 / 7 (5 new project policy scenarios, 2 left to PHP: a policy excluding alice, an object
  policy). The other touched corpora unchanged.
- page-compare `--style phabricator` (fresh `fab61`), admin and alice: the query and text panel
  create forms, the edit form and page of plan 1, the edit forms of projects 6 and 8 and the
  manage page of project 6: all `same`.
- `cargo +nightly fmt --check`, `cargo clippy --workspace --all-targets --all-features -D
  warnings`, `test-nginx-routing.sh` (0 failures); tests with MySQL of `phab-web`,
  `phab-app-dashboard`, `phab-app-harbormaster`, `phab-app-project`: 724 passed, 0 failed.

## 2026-12-20: modern style of forms and error pages (branch `wip/modern-errors`)

Forms, error pages and dialogs that Rust drew only in the Phabricator style, and sent to PHP (421)
in the modern style (`phab_style=modern`), are now drawn with the modern templates too. Each one
uses the same handler: same application, capability, policy and CSRF checks, same validation,
nothing written on an error (`style::unwritten`). Only the rendering differs. New shared pieces:
`templates/form_errors.html` (the `ul.errors` list, `role="alert"`), `src/modern_dialog.rs`
(`ModernDialog`, with paragraphs, items, links, text and select fields, hidden fields and
errors; template `modern_dialog.html`), `error::modern_error_page()`, and the `.errors` and
`span.error` styles in `phab.css`.

Now drawn in the modern style (24 sites):

- Error pages (`error_pages::render`): "Invalid Request (CSRF)" (500), and PHP's unhandled
  exceptions (`Unhandled Exception (<class>)`, 500, for example an identity whose assignee is
  missing: `#1048: Column 'authorPHID' cannot be null`), shown only after a valid CSRF token.
  Without one, the CSRF page is shown. Workflow, Ajax and Quicksand requests stay with PHP.
- Dashboards, panels and portals: the form errors PHP shows ("edits PHP refuses": empty names,
  bad links, unknown dashboards, query panel class or limit), the query panel forms (edit and
  create, with engines and named queries grouped by engine), the panel type chooser, the "Add
  Panel to Dashboard" dialog (name and dashboard PHID, with its errors), and the tab rename
  dialog.
- Menu item forms: their errors, with the posted values.
- Edit-engine forms (`/transactions/editengine/`): the empty-name error, and the reorder, lock
  and subtype dialogs.
- Harbormaster: plan edit errors, the plan creation form and its empty-name error (after "Can
  Create Plans"), the step creation form, and its required-field errors ("URI is required.",
  with a `Required` marker on the field).
- Diffusion: URI edit errors, the new URI form and its errors, identity "not a valid user" errors
  (edit and create), and the new identity form.
- The auth message form (`GET /auth/message/edit/[<id>/]`): saving still goes to PHP.
- Revision comments: "Action Has No Effect" and "Empty Comment" (hidden passthrough fields and
  `__continue__`), and the revision form's "Diff Required" dialog.

Counts: modern-style fallback sites in `phab-web/src` went from 45 to 23. The count is a
heuristic: it counts each `Fallback` reached only in the modern style, and includes a few false
positives.

Still with PHP in the modern style:

- By rule: one-time login links, email verification, conduit tokens, temporary tokens, and MFA,
  passwords and OAuth.
- Not part of this branch: the welcome mail form and remarkup dialogs of people admin, the
  services chooser, files curtain forms and engine keys, fulltext, revision diff comparisons
  and query editor, web_edit previews, the repository form's other pages, panel rendering, and
  the activity logs panel.
- Errors Rust doesn't reproduce: a menu item without an icon, limits PHP may read as floats,
  policies not ported, assignees given by username. Workflow and Ajax requests.

Verification (fresh `fab70` of `/tmp/parity-dumps/cebu-20261216.sql`, built from this branch):

- page-compare `--style phabricator`: alice 818 / 10 / 4 (818 / 10 / 4 before), admin
  (`--viewer-pages admin`) 873 / 23 / 4 (872 / 24 / 4 before). The 4 DIFFERENT are D9115's, as
  before.
- `parity-all.sh` on the touched web-writes corpora
  (`web-writes/(dashboard|menu|portal|editengine|harbormaster|diffusion-admin|identity-edit|policy|revision-edit|auth-actions|comments|differential-comment)*`,
  34 corpora, Phabricator style): 535 / 85 / 0 (620 scenarios, verdicts == scenarios). The
  corpora counted in the previous section are unchanged (for example dashboard-create
  20 / 7, harbormaster-edit-forms 41 / 6, dashboard-query-panels 22 / 3).
- Tests with MySQL of `phab-web`: 660 passed, 0 failed. Updated tests: `dashboard_edit`,
  `edit_engine_forms`, `harbormaster`, `diffusion` and `web_edit`. New tests in `styles.rs`:
  `dashboard_forms_and_their_errors_render_in_the_modern_style`,
  `exception_pages_render_in_the_modern_style`,
  `edit_forms_and_their_errors_render_in_the_modern_style`,
  `refused_revision_forms_render_dialogs_in_the_modern_style`. `cargo +nightly fmt --check`,
  `cargo clippy --workspace --all-targets --all-features -- -D warnings`, and
  `test-nginx-routing.sh` (0 failures) all pass.

## 2026-12-20: policy errors and workflow requests (branch `wip/policy-tail`)

Web writes still left to PHP for three reasons ("policies which exclude the actor/viewer",
"edits PHP refuses" of the policy dialog, "a workflow request"), counted on a fresh copy of
`rust-port` f7952163de: 9 workflow requests, 2 workflow requests without Ajax, 4 edits PHP
refuses, 4 policies which exclude the actor, 7 policies which exclude the viewer.

- **Policies which exclude the actor** (`revision_edit.rs`, `revision_edit_page.rs`,
  `apps/differential/src/edit.rs` `excluded_policies()`): the revision form posted with view or
  edit policies the editor would lose gets PHP's form again, byte for byte in the Phabricator
  style: the posted values, no "Required" markers, "Invalid" on the refused policy controls,
  the box's errors ("You can not select this view policy, because you would no longer be able
  to view the object."), the posted policy listed in its own control only (`getOptions()`), and
  the CSS `rejectObject()` requires when it explains a custom edit policy. The editor runs in a
  "report" mode which plans everything without writing; any other refusal still goes to PHP.
  Nothing is written.
- **Policies which exclude the viewer**, build plans (`harbormaster/forms.rs`) and projects
  (`project_edit.rs`, `project_edit_page.rs`, policy changes alone; members keep the view
  capability as `hasAutomaticCapability()` gives it): PHP's form again with its errors. Renames
  with such a policy, webhooks and spaces stay PHP's.
- **The policy dialog's error** (`policy_edit.rs`, "None of these policy rules have any
  effect."): to workflow requests, PHP's JSON dialog (the rule editor's root, the hidden
  `rules` input, the rules' inset, the default action, the `policy-rule-editor` behavior whose
  templates are rendered after the dialog, their metadata lost as `renderAjaxResponse()` loses
  them). As a page PHP fails ("metadata has been locked"): left to PHP. The rule classes now
  list Mozilla's reviewers rule after Phabricator's rules of the same order, as PHP's class
  map does.
- **Workflow requests** (`workflow.rs` `check_post()`, CSRF checked before writing):
  subscribe/unsubscribe (with the "Automatically Subscribed" dialog), mute (the dialog and the
  post), the comment form's post, revision relationships, and the activate, publish and update
  dialogs of repositories (with the repository CSS `loadDiffusionContextForEdit()` requires).
  Quicksand, workflow requests without Ajax, the comment form's no-effect dialogs of workflow
  requests, API token termination (high security) and the project join dialog without Ajax
  stay PHP's.

Verification (fresh copies `fab60`–`fab64` of `/tmp/parity-dumps/cebu-20261216.sql`):

- `parity-all.sh --only '^web-writes/'`: 1402 / 286 / 5 (1693 verdicts for 1715 scenarios: the
  22 new scenarios weren't in that build's run) on `rust-port` → 1435 / 275 / 5 (1715
  scenarios, verdicts == scenarios; the 4 policy dialog scenarios rerun on a fresh copy after
  their fix: policy-edit 10 / 5 / 0, policy-edit-alice 11 / 5 / 0). The 5 DIFFERENT are
  `changeset-view-state-alice`'s, already DIFFERENT on `rust-port` and untouched here. Touched
  corpora: diffusion-admin 25 / 6 → 28 / 5, fallbacks 5 / 9 → 6 / 9, harbormaster-edit-forms
  41 / 6 → 46 / 4, mute-alice 7 / 3 → 10 / 2, policy-edit 8 / 5 → 10 / 5, policy-edit-alice
  9 / 5 → 11 / 5, projects-alice 17 / 7 → 21 / 6, relationships 8 / 4 → 10 / 3,
  revision-edit-policies 5 / 4 → 8 / 3, revision-edit-policies-alice 3 / 6 → 8 / 3,
  subscriptions 8 / 2 → 11 / 1 (22 new scenarios). The five reasons: 26 → 14 left to PHP.
- page-compare `--style phabricator`, alice and admin: the revision edit forms of D1 and D2,
  the plan edit form, the project edit forms of 6 and 8, D1, the repository manage page: all
  `same`.
- `cargo +nightly fmt --check`, `cargo clippy --workspace --all-targets --all-features -D
  warnings`, `test-nginx-routing.sh` (0 failures); tests with MySQL of `phab-web`,
  `phab-app-differential`, `phab-app-policy`: 656, 230 and 5 passed, 0 failed.

## 2026-12-20: Conduit writes with mentions and custom fields (branch `wip/conduit-features`)

Conduit writes that Rust left to PHP (`MethodError::Unsupported`), now written by Rust with the
rows PHP writes:

- Comments with mentions or commit references. Revision comments that mention commits of
  Mercurial repositories, commits that don't publish yet (the commit's inverse edge, with a
  publish task that sends no mail and publishes no story, like `shouldPublishRepositoryActivity()`),
  and revisions and commits together (revisions first in the `core:edge` value, as the remarkup
  engine collects them). Commit comments (`diffusion.commit.edit`, Git and Mercurial) that mention
  users: mentioned users who can see the commit are subscribed before the actor
  (`buildSubscribeTransaction()`, then `applyImplicitCC()`), and the `mention` mail stamp is
  set. `phab_conduit::remarkup` (new) holds the engine configuration and `is_inert()`, shared by
  differential, diffusion and project.
- Custom fields. Project descriptions (`project.edit`, `description`: a `core:customfield`
  transaction, `project_customfieldstorage`), user titles (`user.edit`, `title`), text panel
  texts (`dashboard.panel.edit`, `text`). Unknown project transaction types answer PHP's error.
- Others. Project members by username (case-insensitive) and unknown user PHIDs through Conduit
  (PHP's edge editor doesn't check them), build plan creation (`harbormaster.buildplan.edit`
  with only a name, after "Can Create Plans") and empty plan names, empty titles of existing
  revisions, revision edits and `differential.createcomment` without transactions (saved after
  `CAN_EDIT`), and a title set to its current value, which leaves the user profile alone.

Still with PHP, and why:

- Subversion commits, and Mercurial/Subversion diffs and coverage (out of scope).
- Remarkup that mentions objects or attaches files in descriptions, panel texts and repository
  descriptions (the inverse edges of other applications), mentions together with an explicit
  subscriber edit on commits, mentions of inactive users, commits with audits referenced from
  revisions.
- Unknown usernames as members, titles that aren't strings, new build plans without a name or
  with other transactions, query panel texts.
- Errors Rust doesn't reproduce: failing Git commands, `looksoon` of a string, raw diff errors,
  partial `user.disable`, mozphab floats and files.

Verification (fresh copies of `/tmp/parity-dumps/cebu-20261216.sql`):

- `parity-all.sh --only '^writes/'`: before (fresh `fab70`, branch point `7f0229117f`) 958 / 47 / 0
  on the 1005 scenarios of `rust-port`; after (fresh `fab70`, this branch) 979 / 26 / 0 on those
  same scenarios, and 1012 / 36 / 0 with the 43 new scenarios (1048, verdicts == scenarios). New
  scenarios in `projects`, `conduit2`, `commits`, `commit-edit`, `fields`, `no-effect`,
  `legacy-alice`, `users-admin` and `users-alice`.
- Touched web-writes corpora
  (`web-writes/(comments|commit-edit|revision-edit|differential-comment|harbormaster|project|people|dashboard|no-effect|fallbacks)*`,
  fresh `fab71`, 33 corpora): 477 / 94 / 0 (571 scenarios, verdicts == scenarios). Corpora that
  `wip/policy-tail` didn't change give the counts of the `fabrique-20261220.2` run; the five it
  changed (`fallbacks`, `harbormaster-edit-forms`, `projects-alice`, `revision-edit-policies*`)
  give the counts of this branch point (for example harbormaster-edit-forms 41 / 6).
- Tests with MySQL of the touched crates (`phab-conduit`, `phab-app-project`,
  `phab-app-harbormaster`, `phab-app-people`, `phab-app-dashboard`, `phab-app-diffusion`,
  `phab-app-differential`): all passed. New tests: project
  `writes_descriptions_and_members_by_username_like_php`, harbormaster
  `creates_plans_and_empties_names`, people `edits_titles_like_php`, dashboard
  `edits_the_text_of_text_panels`, diffusion `subscribes_mentioned_users`, differential
  `references_revisions_and_unpublished_commits`. `cargo +nightly fmt --check`,
  `cargo clippy --workspace --all-targets --all-features -- -D warnings` and
  `test-nginx-routing.sh` clean.

## 2026-12-20: Diffusion forms and inlines, dashboard installs (branch `wip/diffusion-dash`)

Web writes still left to PHP (421 + `X-Phab-Fallback`) in six corpora of the last full run
(`diffusion-repository-form-pages` 12, `diffusion-inlines` 11, `diffusion-repository-form` 8,
`diffusion-admin` 5, `dashboard-install` 7 + `-alice` 4, `dashboard-create` 7), now Rust's,
byte for byte in the Phabricator style:

- **Dashboard install dialogs** (`dashboards/install.rs`, every request of
  `PhabricatorDashboardInstallController` and its workflows): the workflow menu ("Add Dashboard
  to Menu", for no workflow or one PHP doesn't know; nginx now sends `/dashboard/install/<id>/`
  and every `/dashboard/install/<id>/<workflow>/[<mode>/]` to Rust), the mode menus of `home` and `favorites` (global items disabled for viewers who
  can't edit the application), their confirmations (gets), the "No Permission" dialog of the
  global menus, the selection of a project or portal (`pick`, with PHP's errors: none picked,
  one which doesn't exist or the viewer can't see, one they can't edit; the tokenizer with the
  selected object's token; PHP titles the portals' selection as the projects') and its
  confirmation (hidden `confirm` and `target`). The workflows' dialogs have no submit URI, as
  PHP's `newDialog()`. Dashboards which don't exist get PHP's 404, those the viewer can't see
  its policy exception. Pages in the Phabricator style, JSON to workflow requests (and the
  install's redirect as JSON to them); the modern style and Quicksand stay PHP's.
- **Commit inline editor** (`diffusion/inline_edit.rs`): PHP's exceptions as its Ajax errors
  (`{"error":{"code":…,"info":…}}`, drawn by the error pages after the CSRF check): saves and
  cancels without a content state, comments the viewer may not edit ("Inline comment … is not
  editable.") or which don't exist ("Unable to load inline …", "Failed to load comment …"),
  done marks the viewer may not make, `hide`/`show` with IDs
  (`PhutilMethodNotImplementedException`), commits which don't exist ("Invalid commit PHID …!")
  and paths which don't ("Invalid path ID!"). Replies (`replyToCommentPHID`): the comment
  replied to is loaded first, whatever the operation (PHP's exception when it doesn't exist),
  the reply takes its path, side and lines, keeps its PHID and is answered with the "Reply to
  Inline Comment" editor. `refdelete`'s confirmation follows `isFormPost()` (`__hisec__`, not
  `__via__`, which PHP ignores).
- **Repository form** (`diffusion/repository_form.rs`): PHP's 404 for repositories which don't
  exist; posts without `editEngine` show the form again as a get does (the URI form too,
  `diffusion/edit.rs`); the validation errors of the Limits, Branches, Staging Area and Text
  Encoding pages, which the web layer checks before the editor as PHP's transactions do (time
  limits which aren't digits; unknown encodings, from the list of `mb_list_encodings()` names
  and aliases of PHP's image, with PHP's `mb_convert_encoding()` message; staging URIs of other
  protocols; fetch rules with colons; matching functions other than `regexp(...)`), shown with
  the posted values (lists one rule per line), the box's errors and "Invalid" markers, nothing
  written; string lists posted as arrays (`fetchRefs[]`) or missing (the empty list); a
  missing callsign or short name (the empty string, as their transactions read `null`); an
  empty name ("Repositories must have a name.", "Required") when it is the only error
  (`repository_edit::form_errors_without_name()`, web only).
- **Dashboards** (`dashboards/edit.rs`, `panel_type.rs`): icons outside the icon set saved as
  PHP does (any icon the `varchar(32)` column holds; PHP's form with such an icon after a
  validation error stays PHP's); the panel type chooser answers PHP's 404 for a context which
  doesn't exist.

Still PHP's, and why: Mercurial repositories (activation, URIs); edits which need the shared
`diffusion.repository.edit` / `diffusion.uri.edit` editors to change (also Conduit's, out of
this branch's scope): ref rules with regular expressions or integers, SSH staging URIs, tags,
descriptions with mentions or files, several URI validation errors, URIs `PhutilURI` may read
differently; dashboards and panels with tags, references or mentions, project policies which
exclude the viewer, and the panel PHP creates before failing on a column the dashboard doesn't
have; `refdelete`'s confirmation dialog (no `__form__`).

PORT_INVENTORY: the rows of `/dashboard/install/…`, `/diffusion/edit/…`,
`/diffusion/inline/edit/…` and `/{repo}/uri/edit/…` updated (still partial).

Parity (fresh copy `fab62`, `parity-all.sh --only` on the touched corpora and their neighbours;
same / left to PHP / DIFFERENT, before from the last full run):

| corpus | before | after |
|---|---|---|
| `diffusion-repository-form-pages` | 25 / 12 / 0 | 38 / 3 / 0 (+4 scenarios) |
| `diffusion-repository-form` | 14 / 8 / 0 | 21 / 3 / 0 (+2) |
| `diffusion-inlines` | 28 / 11 / 0 | 45 / 0 / 0 (+6) |
| `diffusion-admin` | 28 / 5 / 0 | 29 / 4 / 0 |
| `dashboard-install` | 11 / 7 / 0 | 26 / 0 / 0 (+8) |
| `dashboard-install-alice` | 4 / 4 / 0 | 10 / 0 / 0 (+2) |
| `dashboard-create` | 20 / 7 / 0 | 22 / 5 / 0 |

The `-alice` corpora of the repository form and inlines, `dashboard-edits`,
`dashboard-panel-install(-alice)`, `dashboard-query-panels(-alice)` and `dashboard-workflows`
unchanged (all same but the cases they already left to PHP). In all: 307 / 25 / 0 over 332
scenarios, verdicts == scenarios. `page-compare.py --style phabricator`: the repository edit
form and its pages, a repository which doesn't exist, the URI form, the manage page, the
dashboard list and the install dialogs (`/dashboard/install/1/`, an unknown workflow, `home`,
`project`, `favorites/personal`): all `same`.

`cargo +nightly fmt --check`, `cargo clippy --workspace --all-targets --all-features -D
warnings`, `test-nginx-routing.sh` (0 failures); tests with MySQL of `phab-web`,
`phab-app-diffusion`, `phab-app-dashboard`: 777 passed, 0 failed.

## 2026-12-20: Differential diffs, saved queries and revision forms (branch `wip/differential-tail`)

Web writes still left to PHP (421 + `X-Phab-Fallback`) in six corpora of the last full run
(`differential-diffs` 12, `differential-saved-queries-alice` 6, `revision-edit` 5,
`revision-edit-policies` 3 + `-alice` 3, `relationships` 3), now mostly Rust's:

- **Diff create form** (`diff_create.rs`, `apps/differential/src/create_raw_diff.rs`): in the
  Phabricator style, PHP's form again with its error and the posted values (an empty diff or
  upload, "Required" on the fields; view policies which exclude the actor, object view
  policies included, which no diff has). PHP's unhandled exceptions (a diff which isn't one,
  an unknown repository) and uploads which aren't UTF-8 stay PHP's.
- **Revision forms** (`revision_edit.rs`, `revision_edit_page.rs`, `policy_control.rs`,
  `apps/differential/src/edit.rs`, `edit/policies.rs`, `edit/refusals.rs`): PHP's validation
  errors drawn on the form in PHP's order (`getTransactionTypes()`): summaries and test plans
  which read as commit message fields ("Invalid"), an empty title ("Required"), and on the
  attach form a diff which doesn't exist or is attached to another revision, and an update
  without `update[]`. Custom policies which don't exist and unknown object policies exclude
  the actor as `PhabricatorPolicyFilter` has it (the authors' stay PHP's); the policy control
  shows them without a label, as PHP does. Policy changes with subscriber changes are written
  (the new subscribers are the subscribers rule's hint, as `adjustObjectForPolicyChecks()`
  has them) unless a reviewer changes or the edit policy is custom or an object policy. A post
  without `editEngine` shows the form again; whitespace update comments are saved; "Diff
  Already Attached" for any method. Nothing is written for a refused form (`Unwritten`).
  Left to PHP: new revisions from a diff (the editor doesn't set new revisions' policies),
  two texts changed in one edit, author changes.
- **Relationships** (`relationships.rs`): PHP's "Invalid Relationship" dialog of a revision
  related to itself (parent or child) and "Circular Dependency" for a parent whose only
  parent is the revision, as pages in the Phabricator style; commit relationships posted
  without a change are saved as PHP saves them (no transaction). Other commit changes and
  longer cycles stay PHP's.
- **Revision search saves** (`revision_queries.rs`, `revision_list.rs`): fulltext queries,
  usernames (one user each, `withUsernames()`, after the PHIDs, `array_unique()`), the fields'
  aliases (the key wins) and any datasource function token are saved as
  `buildSavedQueryFromRequest()` saves them; the advanced search posted without `__form__`
  saves the request's query and shows its form; the form of a saved query with an empty order
  is drawn. Project slugs and the query editor stay PHP's.

19 new scenarios in the six corpora (and the renamed ones now Rust's).

Verification (fresh copy `fab61` of `/tmp/parity-dumps/cebu-20261216.sql`, a91656ab6e):

- The six corpora: 58 / 32 / 0 (90 scenarios) → 100 / 9 / 0 (109 scenarios, verdicts ==
  scenarios): differential-diffs 14 / 12 → 27 / 4, differential-saved-queries-alice 9 / 6 →
  18 / 2, relationships 10 / 3 → 14 / 1, revision-edit 9 / 5 → 15 / 2,
  revision-edit-policies 8 / 3 → 13 / 0, revision-edit-policies-alice 8 / 3 → 13 / 0.
- page-compare `--style phabricator`, alice and admin: `/differential/diff/create/`, the
  revision edit forms of D1 and D2, the parent and child relationship dialogs of D53,
  `/differential/query/all/`, D1: all `same`.
- `cargo +nightly fmt --check`, `cargo clippy --workspace --all-targets --all-features -D
  warnings`, `test-nginx-routing.sh` (0 failures); unit tests of `phab-web` and
  `phab-app-differential`: 375 and 121 passed. Their MySQL tests weren't rerun after the last
  changes: the shared test MySQL crashed when the disk filled up and doesn't finish its
  recovery. Before that, `diff_create`, `relationships`, `saved_queries` and the new
  Phabricator-style test in `styles.rs` passed.

## 2026-12-20: People admin, Herald webhooks and test console, search, previews and files (branch `wip/people-herald`)

Writes left to PHP (421 + `X-Phab-Fallback`) in seven corpora of the last full run
(`/tmp/parity-run-tip10`: `people-admin` 9, `previews` 9, `search-primary-alice` 8,
`herald-webhook-forms` 8, `web-writes/files` 7, `herald-transactions` 5, `herald-webhooks` 3,
`writes/files` 2), now mostly Rust's:

- **People admin** (`people_admin.rs`, `apps/people/src/editor.rs`, `phab-auth/src/user.rs`):
  a rename to the same name and `/people/editprofile/` posted without `user:blurb` (PHP's
  500 pages, Phabricator style); PHP's policy exception for another user's picture and its
  500 page for a picture file which doesn't exist; real names with letters other than ASCII
  whose lowercase `mbstring` gives as Rust does (`is_tokenizable()`, also for `user.edit`);
  the welcome mail with a custom or configured default message (remarkup rendered as text).
- **Herald webhooks** (`herald/webhook_edit.rs`, `webhook_view.rs`, `apps/herald/src/webhook.rs`,
  `apps/harbormaster/src/engine/http.rs`): the edit form's validation errors drawn as PHP's page
  (name, status, URIs `requireValidRemoteURIForFetch()` refuses for IPv4 literals, policies
  which exclude the actor); posts without `__form__`; creations (`herald.webhooks`, a random
  `hmacKey`, the transactions). Test requests about a revision, with its transaction PHIDs keyed
  by ID as PHP sends them (also for the webhook itself).
- **Herald test console** (`herald/test_console.rs`, `phui/form.rs`): the posts which draw the
  form again in the Phabricator style: the event form, "Required" and "Invalid", commit names
  whose callsign has no repository; radio controls with captions.
- **Comment edits** (`comment_edit.rs`): "You Shall Not Pass: Unknown Object (Transaction)" for
  another user's comment.
- **Header search** (`system/search.rs`): the jumps `u`, `p`, `u <name>` and `p <project>`;
  commit hashes without a commit and D monograms the viewer can't see go to the fulltext search;
  the search page's own posts, posts with an empty scope, saved queries of another engine as
  scope, and posts without a valid CSRF token (PHP checks none, and saves the query).
- **Comment previews** (`web_edit.rs`, `revision_view/timeline.rs`): PHP's RuntimeException
  answer for missing or non-JSON view data (after the draft is saved), view data of another
  revision the viewer sees, the titles and icons of resigning, commandeering, reclaiming and
  reopening, and unknown comment action types skipped (letters and dashes which aren't a
  revision field key).
- **Files** (`files/edit.rs`, `files/upload.rs`, `apps/files/src/{editor,image}.rs`): view policy
  edits ("public" saved even where the install doesn't allow it, as PHP; a policy narrower than
  users regenerates the secret key, `scrambleFileSecrets()`; policies excluding a viewer other
  than the author, and files with attached files to scramble, stay PHP's); the upload form
  posted without a file (PHP's form and its error); GD measures of PNG text chunks with a bad
  CRC, GIFs whose first image is offset or smaller than the screen, and progressive JPEGs,
  checked against `imagecreatefromstring()` (152 of the oracle's 243 files measured by Rust).

Still PHP's: accepting or rejecting by a viewer who isn't a reviewer (3 previews and 1 unknown
action preview: a change to the Differential review editor), the commandeer preview (profile
images PHP caches), blurbs mentioning objects (inverse edges, a revision transaction), the
picture form posted without a choice (builtin image transforms), an administrator removing
another user's comment (subscriber, Herald and feed effects), attaching a file through D1's
editor, a webhook creation with errors (the creation form's error page), and a numeric file name
in `file.upload` (`writes/files`).

Verification (fresh copies `fab71` and `fab72` of `/tmp/parity-dumps/cebu-20261216.sql`, after the
merge of `rust-port` 9681a1cbdd):

- The ten corpora (the seven, their `-alice` corpora and `writes/files`): 188 / 11 / 0 web
  writes (199 scenarios) and 38 / 1 / 0 Conduit writes (39), verdicts == scenarios. Before (the
  same corpora in `/tmp/parity-run-tip10`): `people-admin` 32 / 9 → 39 / 2, `previews` 14 / 9 →
  19 / 5, `search-primary-alice` 34 / 8 → 43 / 0, `herald-webhook-forms` 4 / 8 → 13 / 1,
  `herald-transactions` 4 / 5 → 10 / 1, `herald-webhooks` 8 / 3 → 11 / 0, `web-writes/files`
  31 / 7 → 38 / 2, `writes/files` 37 / 2 → 38 / 1; `people-admin-alice` 7 / 0 and
  `previews-alice` 8 / 0 unchanged. Eight new scenarios; the ones now Rust's renamed.
- page-compare `--style phabricator` on `fab71`, alice and admin: `/herald/test/`,
  `/herald/webhook/`, `/file/upload/`, `/F5`, `/file/edit/5/`, `/search/query/all/`, a comment's
  `/transactions/edit/`, `/people/rename/4/`, `/people/welcome/4/`, `/people/manage/4/`: all
  `same`; `/people/editprofile/`, `/people/picture/` and `/herald/webhook/edit/` (creation) are
  PHP's.
- Tests (MySQL on a private tmpfs instance, `PHAB_TEST_REQUIRE_MYSQL=1`): `phab-web` 662 passed,
  `phab-app-files` 23, `phab-app-people` 19, `phab-auth` 113, `phab-app-herald` 12,
  `phab-app-harbormaster` 41, none failed. The tests which expected the old fallbacks now check
  Rust's answers (another user's comment and picture refused, file view policies and their new
  secret key, webhook creations, the console's form posts in `styles.rs`, the search posts, the
  custom welcome message, preview view data). `cargo +nightly fmt --check`, `cargo clippy
  --workspace --all-targets --all-features -- -D warnings` and `test-nginx-routing.sh` (441 ok,
  0 failures) pass.

## 2026-12-20: projects, settings, spaces, flags and forms (branch `wip/projects-tail`)

Web writes still left to PHP (421 + `X-Phab-Fallback`) in twelve corpora of the last full run
(46 over projects-alice, project-hierarchy-alice, project-workflows-alice, settings-alice,
spaces, spaces-create, flags-alice, harbormaster-forms, harbormaster-edit-forms,
editengine-forms, editengine-subtype, saved-query-order), now mostly Rust's:

- **Project forms** (`project_edit.rs`, `project_edit_page.rs`, `apps/project/src/editor.rs`):
  inert description changes (the custom field transaction, last, as the extensions' order has
  it), any icon or color (PHP doesn't check them), "members" join policies, edits of
  subprojects and parents, renames with policies PHP refuses (the form again with the posted
  name, `is_valid_rename()`). Refused forms answer a workflow request (`__wflow__`) without
  Ajax with the page.
- **Project dialogs** (`project_edit.rs`, `project_members.rs`, `workflow.rs`,
  `error_pages.rs`): "Watching Ancestor" with the parent's tag; joining without "Can Join"
  gets PHP's policy rejection (`capability_rejection()`, GET too); silencing milestones and
  parents (members from the materialized edges), "Not a Member"; form posts without
  `__dialog__` show the dialog; Quicksand requests get the dialog as Ajax, as
  `willSendResponse()` does (`dialog_resources()`).
- **Spaces** (`system/spaces_edit.rs`, `policy_control.rs`): descriptions (inert remarkup,
  user mentions; `remarkup::has_object_effects()` sends references and files to PHP); PHP's
  refusals drawn on the form in the Phabricator style (empty or too long names, policies which
  exclude the viewer); the policy controls of objects outside spaces (`load_unspaced()`), so
  the GET form is Rust's with spaces too.
- **Flags** (`flags.rs`): colors read as `getInt()` (words are 0); other users' flags get
  PHP's "400 Bad Request".
- **Settings** (`settings/{dialog,emails,form,phabricator}.rs`): the new address dialog's
  refusals (required, invalid, another user's address) and the editor pattern PHP refuses
  (`editor_uri::validate()`'s message) in the Phabricator style, nothing written.
- **Harbormaster** (`harbormaster/forms.rs`, `apps/harbormaster/src/plan_edit.rs`): a behavior
  posted without an option saves null while the behavior is unset; the run dialog in the
  Phabricator style (GET and the post without a buildable, remarkup instructions with their
  highlighted command); a plan edit posted without `editEngine` shows the form; new plans
  posted without policies (defaults, no policy transactions) or with one root project tag
  everyone sees (`core:edge`, edges 41/42); custom policies which don't exist exclude the
  viewer (the form again with PHP's error).
- **Edit engine forms** (`edit_engines/{forms,editor,mod}.rs`): locks keyed `0`, `1`, ... in
  order are saved as PHP's list; the subtype dialog's post repairs a form whose subtype isn't
  the builtin one.

Left to PHP: PHP's own failures (unknown behavior options, null options of set behaviors,
subtypes which don't exist, null policies of spaces and projects, saved query keys longer
than their column, builtin queries disabled twice, picture thumbnails), running plans
manually (buildables, builds and their messages), API tokens of other users and token
workflows, revision form defaults (every field of the engine), preambles which reference
objects, locks keyed out of order.

7 new scenarios (the GET of the join rejection, the space form and the run dialog, a silence
post without `__dialog__`, two lists of locks, a set behavior) and the renamed ones now Rust's.

Verification (fresh copy `fab60` of `/tmp/parity-dumps/cebu-20261216.sql`, d2f55f3a74):

- The twelve corpora: 224 / 46 / 0 (270 scenarios) → 261 / 16 / 0 (277 scenarios, verdicts
  == scenarios): projects-alice 21 / 6 → 26 / 1, project-hierarchy-alice 19 / 4 → 22 / 1,
  project-workflows-alice 26 / 3 → 31 / 0, settings-alice 18 / 5 → 21 / 2, spaces 14 / 4 →
  18 / 1, spaces-create 6 / 3 → 9 / 0, flags-alice 10 / 4 → 14 / 0, harbormaster-forms
  16 / 4 → 19 / 3, harbormaster-edit-forms 46 / 4 → 50 / 0, editengine-forms 34 / 3 →
  36 / 3, editengine-subtype 6 / 3 → 7 / 2, saved-query-order 8 / 3 → 8 / 3.
- page-compare `--style phabricator`: as alice `/project/edit/6/`, `/project/silence/6/`,
  `/project/update/7/join/`, `/project/watch/6/`, the email and editor settings panels, the
  flag dialog of D1; as admin `/harbormaster/plan/run/1/`, `/harbormaster/plan/edit/1/` and
  `edit/`, `/spaces/edit/1/`, `/spaces/create/`, the lock dialog of revision form 2,
  `/project/edit/6/`: all `same` (the behavior dialog is PHP's, as before).
- `cargo +nightly fmt --check`, `cargo clippy --workspace --all-targets --all-features -D
  warnings`, `test-nginx-routing.sh` (0 failures); tests of `phab-web`, `phab-app-project`,
  `phab-app-harbormaster` and `phab-conduit` with the test MySQL (the tests asserting the old
  fallbacks updated).

## 2026-12-20: routes not ported before (branch `wip/unported-routes`)

Five groups of routes the inventory listed as "not ported", in the order asked, read pages
first:

- `/applications/edit/<application>/` (`system/application_edit.rs`, new `application_edit.html`
  for the modern style): the policy form, byte for byte in the Phabricator style. One select per
  capability (`Control::Captioned` adds the catalog's captions), the template object's rules for
  the default policies of Differential (DREV), Diffusion (REPO), Projects (PROJ), Files (FILE),
  Harbormaster plans (HMCP) and Spaces (SPCE), the static "All Users" of required applications'
  view policy, the 404 and the policy exceptions of the view and edit checks (titles without the
  application glyph, as PHP's dialog). Saves stay PHP's: they write
  `phabricator.application-settings` in `config_entry`, which Rust loads once at startup; the
  post is answered by Rust only for the 404 and the refusals, then replayed (`421`).
- `/applications/panel/<application>/<panel>/[<path>]`: Rust's. The checks as PHP, then 404:
  the only panels, the storage panels of Files and Search, answer 404 to `handlePanelRequest()`.
- `/people/create/` and `/people/new/<type>/` (`people_create.rs`, `people_create.html`,
  `people_new.html`): the account type choice and the standard, bot and list forms with their
  errors (validation order, duplicate names, `Can Create (Standard) Users`), administrators only
  (403), behind the high security check. The creation goes through
  `phab_auth::register::create_by_admin()` (the user row, name tokens, the address verified for
  bots and lists, the search and identity tasks, then the bot or list flag and the second index
  PHP's `makeSystemAgentUser()`/`makeMailingListUser()` saves cause). Left to PHP: the welcome
  mail (a one-time login link), addresses another account has, `auth.email-domains`, event
  listeners, names Rust can't tokenize, high security prompts and workflow requests.
- `/diffusion/picture/<id>/` (`diffusion/picture.rs`): the choice of the default picture
  (`PHID-VOID`: `profileImagePHID` cleared, `details` re-encoded as Lisk saves every column), after
  the repository's 404, view and edit refusals and the CSRF check. The form
  (`PhabricatorFile::loadBuiltin()` writes the builtin files it lacks), uploads and other pictures
  (thumbnails from PHP's image library) are replayed.
- Not ported, reasons in the inventory: `/settings/builtin/global/` (its panels are the settings
  forms another branch works on), `/feed/transactions/` (merges every application's transaction
  table with each object's policy and title), and the edit engine form preview and default values
  (`/transactions/editengine/<engine>/view|defaults/<key>/`: every field of each engine).

nginx sends the new paths to Rust (`page.inc`, bodies replayed); `test-nginx-routing.sh` checks
the policy form, its replayed save, two panels, uninstall still PHP's, the type choice, a bot's
creation, a standard user's replayed post, invites still PHP's, the picture's default choice and
an upload replayed. `web-write-parity.py` normalizes a new user's random certificate (255
characters) and account secret (64).

Inventory: web routes 70 Rust / 247 partial / 4 ported, not routed / 51 not ported → 71 / 251 /
4 / 46 (372).

Verification (fresh copy `fab71` of `/tmp/parity-dumps/cebu-20261216.sql`, `--snapshots tables`):

- New corpora: `people-create` 16 / 2 / 0, `people-create-alice` 3 / 0 / 0, `application-edit`
  1 / 1 / 0, `diffusion-picture` 5 / 3 / 0, `diffusion-picture-alice` 2 / 0 / 0; neighbours
  unchanged: `people-admin` 39 / 2 / 0, `people-admin-alice` 7 / 0 / 0, `previews` 19 / 5 / 0,
  `previews-alice` 8 / 0 / 0. In all 100 / 13 / 0 (113 scenarios), verdicts == scenarios.
- page-compare `--style phabricator`, admin and alice: the 23 new pages (`UNPORTED_ROUTE_PAGES`:
  twelve policy forms with an unknown application, six panels, the type choice, three forms and
  an unknown type) and `/applications/`, Herald's details, `/people/`, `/people/manage/4/`: all
  `same` (alice: the refusals and 403s); Differential's details and `/diffusion/1/` stay PHP's as
  before. The modern style answers 200 with its forms.

## 2026-12-21: remarkup edges in object texts (branch `wip/remarkup-edges`)

The remarkup side effects of object texts which PHP's editors expand before dropping
transactions without effect (`expandSupportTransactions()`), and list edits the web forms left
to PHP:

- **Mention edges of descriptions and texts** (`phab_conduit::remarkup::plan_mentions()`, the
  `ObjectMentions`/`MentionPlanner` hooks, implemented by
  `phab_app_differential::edit::mentions`): the revisions and commits a text references
  (`PhabricatorMentionableInterface`, visible to the actor, not the object itself) get the
  `core:edge` transaction of type 52 after the edit's own, the edges, then after the commit the
  targets' inverse edits (type 51, the parent's group ID, the revision's `dateModified`) and
  their publish tasks after the object's. Wired into `project.edit` and the project form,
  `diffusion.repository.edit` and the repository form, `dashboard.panel.edit` and the panel
  forms (new panels: `core.create`), and the space forms (edit and create). User mentions have no
  effect on these objects (not subscribable), as in PHP. Texts which embed files
  (`remarkup::attaches_files`) stay PHP's: `core:file` and file policies aren't ported.
- **Tags of dashboards and portals** (web forms, edit and create): project PHIDs as
  `PhabricatorPHIDListEditField` computes them against `.initial`, edges 41/42, nonexistent
  projects kept as `applyProjectConflictRules()` keeps them; hashtags, users, subprojects and
  milestones stay PHP's. Dashboard edges now resolve to the `dashboard` database
  (`phab_db::edges::edge_database`).
- **Auditors added and removed at once** on the commit form: one `{"+", "-"}` transaction
  (`auditors.edit`, accepted from the web only), as `DiffusionCommitAuditorsTransaction` reads it.
- A text on a query panel (`dashboard.panel.edit`) now answers PHP's type error.

Left to PHP: embedded files in any text and attaching files through an object's editor (the
revision editor's Herald and mail, another branch's area), tag and subscriber changes which add
and remove on the commit form, reviewer edits ("make a reviewer blocking"), and the
differential transactions not ported (AI change, inline, legacy `updaterevision`).

Parity on fresh copies (same / left to PHP / DIFFERENT):

- Before (fresh `fab60`, `rust-port` at 6094bd4376) → after (fresh `fab61`, this branch):
  `writes/` (projects, conduit2) 129 / 11 / 0 (140 scenarios) → 137 / 8 / 0 (145):
  conduit2 66 / 8 → 70 / 6, projects 63 / 3 → 67 / 2. `web-writes/` (dashboard-create,
  dashboards, diffusion-repository-form, files, commit-edit, lists, revision-edit, spaces,
  spaces-create, spaces-create-alice) 173 / 17 / 0 (190) → 188 / 15 / 0 (203):
  dashboard-create 22 / 5 → 29 / 4, dashboards 15 / 2 → 17 / 2, diffusion-repository-form
  21 / 3 → 23 / 2, commit-edit 8 / 1 → 10 / 0, spaces 18 / 1 → 19 / 2 (two new scenarios, one
  of them a file left to PHP), spaces-create 9 / 0 → 10 / 0; files, lists, revision-edit and
  spaces-create-alice unchanged. Verdicts == scenarios everywhere.
- page-compare `--style phabricator`, admin and alice: `/dashboard/edit/`,
  `/dashboard/panel/edit/?panelType=text`, `/diffusion/edit/2/`, `/project/edit/1/`,
  `/spaces/create/`, `/diffusion/commit/edit/102/` (and the 404s of objects the base copy
  lacks): all `same`.
- `cargo +nightly fmt --check`, `cargo clippy --workspace --all-targets --all-features -D
  warnings`, `test-nginx-routing.sh` (0 failures); tests of `phab-conduit`, `phab-db`,
  `phab-app-project`, `phab-app-dashboard`, `phab-app-diffusion`, `phab-app-differential` and
  `phab-web`: 1161 passed, 0 failed.

## 2026-12-21: reviews, AI change approvals and Herald rules (branch `wip/review-herald`)

Scenarios left to PHP in the last full run (`/tmp/parity-run-tip11`) for reviews by people who
don't review (5), AI change approvals PHP refuses (3), rule types not ported (4), the two
Herald gaps of `herald-rules`, revisions which don't exist (2), revisions the viewer can't see
(1), unusual revision IDs (1) and the no-effect dialogs of workflow requests (1), now Rust's:

- **Reviews by someone who isn't a reviewer** (`apps/differential/src/edit.rs`,
  `review_authority()`): accepting or requesting changes makes the actor a reviewer, as
  `applyReviewerEffect()` does (`$map[$viewer->getPHID()] = $status` always): a new
  `differential_reviewer` row, first among an accept's reviewers (the actor heads
  `getActionOptions()`), after the others for a rejection. Resigning without a review needs
  authority over one (PHP's refusal otherwise) and adds a resigned row. A non-reviewer is never
  "fully" accepted or rejected (`isViewerReviewerStatusFully()`). The same editor serves the
  comment form, its previews and `differential.revision.edit`. The stack scenario "accept and
  reject" PHP was thought to refuse is saved by both (renamed).
- **AI change approvals PHP refuses** (`edit/ai_change.rs`, `web_edit.rs`): the comment form's
  unticked approval (`null`, `Wanted::Unticked`) and a stale diff get PHP's "Validation Errors"
  dialog (as a page in the Phabricator style, as JSON to workflow requests), when the approval
  is the post's only action; an approval the viewer can't take (already approved, a bot, a closed
  revision) is dropped as PHP's form drops it (`isActionAvailable()`), so the comment alone is
  saved.
- **Herald** (`herald/create.rs`, `herald/rule_edit.rs`): posts to `/herald/create/` choosing a
  global or personal rule redirect to the editor (PHP checks no CSRF token there); the object
  form ("Choose Object") posted with an empty name or a name no object can have
  (`names_no_object()`) shows PHP's form with its error ("Required", "Invalid"), other names stay
  PHP's (object query, edit policy, the adapter's objects). Rules save the flag and unflag
  actions, which PHP saves on any rule type (the Rust Herald engine doesn't apply them: edits
  matching such rules stay PHP's, as before).
- **Custom policies** (`policy_edit.rs`): the moon's rule ("rule types not ported") is saved; a
  rule of another object type (the reviewers rule on a project) gets PHP's exception ("Invalid
  rule class") in the Phabricator style.
- **Refusals**: muting a revision which doesn't exist gets PHP's "400 Bad Request", one the
  viewer can't see its policy exception page ("Restricted Differential Revision", the
  Subscriptions crumb); a comment on a revision which doesn't exist gets PHP's 404 page (before
  the CSRF check, as the edit engine loads the object first); the comment form's no-effect and
  validation dialogs answer workflow requests as PHP's JSON; the diff page's "Attach To" post
  casts revision IDs as PHP's `(int)` (`1x` is 1, `x1` is 0; fractions and exponents stay PHP's).

Still PHP's in these corpora: a request and an approval of an AI change in one edit, comments
with attached files, on drafts or with a configured form, "foist", the commandeer preview, the
policy dialog's project selection, repository policies and rules without effect as a page,
mutes of other objects and muting from workflows a revision the viewer can't see.

New scenarios: `writes/reviewers` (3), `writes/accept-alice` (2), `web-writes/actions-alice`
(2), `web-writes/herald-rules` (6), `web-writes/ai-change` (1), `web-writes/mute` (1),
`web-writes/differential-diff-attach-alice` (1); the scenarios now Rust's renamed.

Verification:

- Before (fresh copy `fab70` of `/tmp/parity-dumps/cebu-20261216.sql` at `6094bd4376`, the 17
  corpora touched): writes 90 / 2 / 0 (92 scenarios), web-writes 104 / 32 / 0 (136).
- After (fresh copies `fab71` and `fab72` of the same dump, `ae6ac99772`; the final commit only
  moves the policy rule checks into a function for clippy): the same 17 corpora writes 96 / 1 / 0
  (97 scenarios), web-writes 130 / 15 / 0 (145); `web-writes/actions-alice` 21 / 0 → 23 / 0.
- Full run (`parity-all.sh`, the two copies, 65 min): writes 1020 / 34 / 0 (1054 scenarios),
  web-writes 1684 / 131 / 0 (1815), verdicts == scenarios; at `fabrique-20261220.4` it was
  1014 / 35 / 0 (1049) and 1656 / 148 / 0 (1804).
- page-compare `--style phabricator`, alice and admin (`fab70`): `/herald/new/`, the object form
  of commit rules (with and without `objectName`), the rule type menu, the mute dialog of a
  revision which doesn't exist (400) and of D4 for alice (the policy exception), `/differential/diff/8/`,
  D1, D3, D5: all `same`; the mute dialog of visible revisions and the policy dialog stay PHP's,
  as before.
- `cargo +nightly fmt --check`, `cargo clippy --workspace --all-targets --all-features -- -D
  warnings`, `test-nginx-routing.sh` (0 failures); tests of `phab-web`, `phab-app-differential`
  and `phab-app-policy` with the test MySQL (13307): 901 passed, none failed (new: a review by
  someone who isn't a reviewer, the mute 400, the moon's rule saved, Herald's creation posts,
  revision IDs cast as PHP; the tests which expected the old fallbacks updated).

## 2026-12-21: modern style of the newer forms and dialogs (branch `wip/modern-tail`)

This branch continues `wip/modern-errors` for the forms and dialogs ported since then. They were
still sent to PHP (421) in the modern style (`phab_style=modern`). Each one keeps its handler:
the same application, capability, policy and CSRF checks, and the same validation. Nothing is
written on an error, and the response is marked `style::unwritten`, so the Phabricator style
keeps PHP's page. Only the rendering differs. The shared pieces are reused:
`templates/form_errors.html`, `ModernDialog`, and the modern templates of each form.
`DialogField` gained `textarea()` (a `multiline` field), `with_error()` and `with_hint()`.
Workflow, Ajax and Quicksand requests stay with PHP's JSON.

Now drawn in the modern style (28 sites):

- Repository form (`/diffusion/edit/<id>/page/<page>/`):
  - The pages other than Basics that Rust writes (Branches, Encoding, Staging, Automation,
    Storage, …) are modern dialogs. They post the same fields with `editEngine=true`, and PHP's
    warnings (Track Only, staging instructions) are shown as hints.
  - Posts without `editEngine` show these dialogs, as a GET does.
  - The validation errors of the other pages are shown on the dialogs, with the posted values.
  - Basics: the empty-name and lowercase-callsign errors (`Callsign Invalid`), and the
    Conduit-side validation errors, with `Required` / `Invalid` markers.
- Spaces (`/spaces/edit/<id>/`, `/spaces/create/`): PHP's refusals ("Spaces must have a name.",
  invalid policies), with a `Required` marker on the name.
- Webhooks (`/herald/webhook/edit/<id>/`):
  - The form errors (name, URI, status, policies), with the posted values.
  - A post without `editEngine` shows the form (CSRF checked when `__form__` is there).
- Relationships (`/search/rel/…`): the "Invalid Relationship" and "Circular Dependency"
  refusals (the cycle path as text), as dialogs.
- Revision form (`/differential/revision/edit/<id>/`):
  - The errors (empty title, policies which exclude the actor, texts which read as commit
    message fields), on the form with the posted values. The policy checks are the same in
    both styles.
  - Posts without `editEngine` show the form.
- Projects (`/project/edit/<id>/`): policies which exclude the viewer (the form, with the
  posted policies and name), and refused renames (another project's name).
- People admin: the welcome mail form (`/people/welcome/<id>/`), with PHP's three paragraphs
  and the "Custom Message" text area.
- Subscriptions: the "Automatically Subscribed" refusal.
- Services: the syntax highlighting and "view as" choosers (`/services/highlight/`,
  `/services/viewas/`), as dialogs with a select.
- Files:
  - The upload form (`/file/upload/`) and its "You must select a file to upload." error,
    with the posted name.
  - The curtain posts which aren't a form.
- Diffs (`/differential/diff/create/`): the attach and policy errors, on the modern form.
- Settings: the external editor pattern refusal, with the posted value and an `Invalid` marker.
- Harbormaster:
  - Build command refusals (pause, restart, …; "No Build Plan Permission", "Already
    Restarting", …), as dialogs.
  - Plan edit: a policy which excludes the viewer (the posted name and policies), and posts
    without `editEngine`.
- Diffusion URI edit: posts without `editEngine` show the form.
- Dashboards: every dialog of the install workflow (`/dashboard/install/<id>/…`): the menu
  choice, the modes, "No Permission", the confirmations and the object chooser with its errors
  ("Choose a valid object.").
- Revision searches (`/differential/`): the saved query posts. Only the advanced search form
  posted without `__form__` stays with PHP.

Counts: modern-style fallback sites in `phab-web/src` went from about 46 to 18. This uses the
same heuristic as `wip/modern-errors`: each `Fallback` reached only in the modern style,
outside workflow requests.

Still with PHP in the modern style (18):

- Read pages and features not drawn by Rust's modern templates (13):
  - revision lines and comparisons between diffs (`revision.rs`);
  - dashboard panel rendering, fulltext results, and file engine keys and lines;
  - conduit method doc pages;
  - two home page cases (a query string, a customized menu);
  - the settings activity logs panel;
  - Harbormaster saved buildable queries;
  - `web_edit` previews;
  - the revision advanced search form without `__form__`.
- By rule (4): one-time login, email verification, conduit tokens and the temporary tokens
  panel (with MFA, passwords and OAuth, out of scope).
- Workflow requests (`error_pages::workflow_result`, 1).

Verification:

- page-compare `--style phabricator` on a fresh `fab60` (from `/tmp/parity-dumps/cebu-20261216.sql`,
  built from this branch): alice 841 / 10 / 4, admin (`--viewer-pages admin`) 897 / 22 / 4.
  This is the same as `fabrique-20261220.4`. The 4 DIFFERENT are D9115's, as before.
- `parity-all.sh` on a fresh `fab61`, run on the touched web-writes corpora
  (`web-writes/(dashboard-install|differential-diffs|differential-saved-queries|diffusion-admin|diffusion-repository-form|files$|harbormaster|herald-webhook|people-admin|projects-alice|relationships|revision-edit|settings|spaces|subscriptions)`,
  29 corpora, Phabricator style): 539 / 34 / 0 (573 scenarios, verdicts == scenarios).
- Tests with MySQL of `phab-web`: 40 test targets, 0 failed. These tests asserted the old
  fallbacks and now assert the modern pages, their structure, escaping and "nothing written":
  `dashboard_edit`, `diff_create`, `diffusion`, `files`, `harbormaster`, `herald_edit`,
  `people_admin`, `project_edit`, `relationships`, `revision_edit`, `saved_queries`,
  `settings_actions`, `system` and `web_edit`.
- `cargo +nightly fmt --check`, `cargo clippy --workspace --all-targets --all-features -- -D
  warnings`, and `test-nginx-routing.sh` (0 failures) are clean.
- The shared tmpfs test MySQL (`phab-rust-test-mysql-tmp`, 13307) crashed during this branch's
  test run (InnoDB abort after "table is full"). The tests ran on a separate tmpfs server
  started for this branch on 13318 instead.

## 2026-12-21: Conduit, Diffusion and dashboard tail (branch `wip/conduit-diffusion`)

Scenarios that the 2026-12-20 runs (`/tmp/parity-run-tip12`) left to PHP in the Conduit writes
(`conduit2`, `diffusion`, `creatediff`, `mozphab`, `projects`) and in twelve web-writes corpora
(Diffusion, diffs, dashboards, Harbormaster, edit engine forms). PHP was asked first
(`--sides php,php --show`, on a copy) so that Rust answers exactly what PHP answers, errors
included.

Now Rust's (Conduit):

- `differential.creatediff`:
  - Mercurial and Subversion diffs (stored like Git's, with their system).
  - Without `repositoryPHID`, the repository PHP finds: the newest visible repository of the
    UUID, else the one visible repository holding the commit of a full or 7+ character base
    revision (`LIKE`, 40 characters), else none. Base revisions starting with `r` or holding
    a newline go to PHP.
  - PHP's warning for a change or hunk missing a key (`Undefined array key "metadata"`), in
    PHP's read order.
  - Fractional floats in properties, which PHP prints like serde (between 1e-4 and 1e15).
    serde now reads floats exactly (workspace feature `float_roundtrip`). Its default parser
    read `999999999999999.9` as `1e15`.
- `differential.createrawdiff`:
  - Subversion diffs (`Index:` headers, `(revision N)` targets).
  - The parser's `Diff Parse Exception` (hunks with the wrong number of lines, a Subversion
    diff without its divider), with the numbered lines around, as `didFailParse()`.
- `differential.setdiffproperty`: fractional floats, as above.
- `diffusion.filecontentquery`: PHP's `CommandException` message for a Git command that
  fails, when PHP doesn't quote its arguments and the short standard error has no URI.
- `diffusion.looksoon`: PHP's `TypeError` for a string or integer `repositories`.
- `diffusion.updatecoverage`:
  - Mercurial repositories.
  - Commits named with the repository's monogram (another repository's is "No commit
    exists").
  - Unknown paths (path ID 0).
- `diffusion.uri.edit`:
  - Creations (`repository` first, `uri` second, then the others; `core.create`; final
    effects).
  - Empty URIs, which Conduit doesn't check.
- `harbormaster.buildplan.edit`:
  - New plans without a name (PHP's validation error).
  - New plans with behaviors after the name (properties and `behavior` transactions).
  - A null option on a set behavior (PHP's validation error).
- `project.edit`: an unknown username in one member list gets PHP's edge exception.
- `diffusion.repository.edit` (and the branches and staging pages): `regexp(...)` ref rules
  PHP compiles, integer rules, and SSH staging URIs.

Now Rust's (web, Phabricator style):

- PHP's unhandled exception pages (drawn after the CSRF check, nothing written):
  - Query panel installs: a dashboard that doesn't exist (`TypeError`), an unknown engine or
    a long name (validation, the name's error first), an empty query (no effect).
  - Diff creation: an empty diff, an unknown repository, diffs the parser refuses.
  - Edit engine subtypes: invalid subtypes.
  - Build plan behaviors: refused options, the empty option.
- The dashboard add dialog posted without a panel: the dialog again, with PHP's error.

Still with PHP, and why:

- Files in texts (`describe R2/Build Reviewers with a file`, the moz-phab summary that embeds
  a file, the text panel that embeds a file): the other agent's `wip/file-attach`.
- moz-phab's revision on top of D9102 that depends on D2: parent and child edges with their
  inverse transactions.
- Dashboards: a hashtag tag (PHP's PHID resolver), a portal tagged with a user, a column the
  dashboard doesn't have, project policies, query panel limits PHP reads as floats, form posts
  without every field, Quicksand.
- Diffs: non-UTF-8 uploads, a revision created from a diff.
- Diffusion: Mercurial repositories in the web pages (activate, new URIs), two validation
  errors at once, URIs that `PhutilURI` may read differently, repository pictures (image
  transforms, posts without a choice or `__form__`).
- Edit engine forms: the defaults of a revision form (engine fields), preambles that may
  reference objects, locks with the keys 1 and 0.
- Harbormaster: running a plan manually.
- Edit engine subtypes: the exception pages are Rust's, but the chrome of the corpus's
  quick-create form goes to PHP (see below).

Parity (fresh copy `fab70` from `/tmp/parity-dumps/cebu-20261216.sql`, built from this
branch, the 17 corpora above), same / left to PHP / DIFFERENT:

| Corpus | Before | After |
|---|---|---|
| `writes/conduit2` | 70 / 6 / 0 | 80 / 1 / 0 |
| `writes/creatediff` | 39 / 5 / 0 | 53 / 0 / 0 |
| `writes/diffusion` | 22 / 5 / 0 | 30 / 1 / 0 |
| `writes/mozphab` | 23 / 3 / 0 | 24 / 2 / 0 |
| `writes/projects` | 67 / 2 / 0 | 69 / 1 / 0 |
| `web-writes/dashboard-create` | 29 / 4 / 0 | 29 / 4 / 0 |
| `web-writes/dashboard-panel-install` | 14 / 4 / 0 | 21 / 0 / 0 |
| `web-writes/dashboard-query-panels` | 22 / 3 / 0 | 22 / 3 / 0 |
| `web-writes/dashboard-workflows` | 43 / 2 / 0 | 44 / 1 / 0 |
| `web-writes/dashboards` | 17 / 2 / 0 | 17 / 2 / 0 |
| `web-writes/differential-diffs` | 27 / 4 / 0 | 30 / 2 / 0 |
| `web-writes/diffusion-admin` | 29 / 4 / 0 | 29 / 4 / 0 |
| `web-writes/diffusion-picture` | 5 / 3 / 0 | 5 / 3 / 0 |
| `web-writes/diffusion-repository-form-pages` | 38 / 3 / 0 | 41 / 0 / 0 |
| `web-writes/editengine-forms` | 36 / 3 / 0 | 36 / 3 / 0 |
| `web-writes/editengine-subtype` | 7 / 2 / 0 | 7 / 3 / 0 |
| `web-writes/harbormaster-forms` | 19 / 3 / 0 | 22 / 1 / 0 |
| writes, total | 221 / 21 / 0 (242) | 256 / 5 / 0 (261) |
| web-writes, total | 286 / 37 / 0 (323) | 303 / 26 / 0 (329) |

Verdicts == scenarios in both runs. The subtype pages are drawn by Rust but fall back in the
page chrome: the corpus's form 901 is a configured quick-create form, which the chrome leaves
to PHP. So `editengine-subtype` stays with PHP for its 3 invalid subtypes, the added one
included.

Added scenarios (25):

- Writes (19):
  - A missing file path in a directory.
  - Build plans with two behaviors, an invalid option and a null option, and a null behavior
    on a set plan.
  - A user and an unknown username in one list.
  - Raw diffs: too long, a short second file, three Subversion diffs (two files, no divider,
    a short hunk).
  - Diffs with repository lookups: a short revision, a revision in no repository, Mercurial.
  - A malformed hunk.
  - Coverage by another repository's monogram and by an unknown callsign.
  - URI creations without a repository, and with I/O and display.
- Web writes (6):
  - Query panel installs: an unknown engine with a long name, no name with a missing
    dashboard, an unknown engine without a query.
  - The subtype `Default`.
  - An empty behavior option.
  - A diff with a short hunk.

Verification:

- page-compare `--style phabricator` (fresh `fab71`), admin and alice: `/diffusion/edit/2/`
  and its branches and staging pages, `/dashboard/panel/install/PhabricatorProjectSearchEngine/all/`,
  `/transactions/editengine/projects.project/subtype/default/`, `/differential/diff/create/`,
  the dashboard add dialog: all `same` or PHP's (no DIFFERENT).
- Tests with MySQL (own tmpfs server on 13318) of `phab-diff`, `phab-core`,
  `phab-app-differential`, `phab-app-diffusion`, `phab-app-project`, `phab-app-harbormaster`,
  `phab-app-dashboard` and `phab-web`: 1293 passed, 0 failed.
- `cargo +nightly fmt --check`, `cargo clippy --workspace --all-targets --all-features -- -D
  warnings`, `test-nginx-routing.sh` (0 failures).

## 2026-12-21: files in object texts and editors (branch `wip/file-attach`)

The `core:file` transaction PHP's editors add in `expandSupportTransactions()`
(`newFileTransaction()`), and the attachments it writes, now come from Rust for the texts it
already writes:

- **Shared planner** (`phab_conduit::files`): the files a text embeds (`{F…}`, quoted ones
  skipped) that the actor can see (the files app registers its finder,
  `phab_app_files::search::embedded_files`), `attachedFilePHIDs` of the remarkup metadata
  upgrading only referenced files to `attach`, then `newFileTransactionInternalValues()` against
  the object's `file_attachment` rows (a file it has already adds nothing; the transaction
  without effect is dropped), the metadata (`attach.implicit`, then `core.create` and
  `core.groupID`), and `applyFileTransaction()`'s insert and delete. As in PHP, remarkup old
  values are generated after the expansion, so every text counts as new.
- **Wired into** `project.edit` and the project form (the description custom field; an
  unchanged description which embeds files still references them), `diffusion.repository.edit`
  and the repository form (Basics; `description_metadata` with `attachedFilePHIDs` is kept as
  `remarkup.control`), `dashboard.panel.edit` and the panel forms (new text panels too), the
  space forms (edit and create), and the revision editor (new revisions, comments whose
  metadata lists dropped files, summaries and test plans of revisions which already have some
  of the files). The transaction follows the mention edge; the attachments are written after
  the edges, in the edit's database transaction.
- **Curtain dialogs**: the confirmed posts of `/file/ui/curtain/attach/<object>/<file>/` and
  `/file/ui/detach/<object>/<file>/` on revisions go through the revision editor
  (`apply_file_change()`: explicit `core:file`, web content source, continue on no effect),
  then PHP's redirects (the revision; the file). Other objects stay PHP's.
- **`file.upload` with a `name` which isn't a string** (int, float, bool): the data is stored as
  PHP's engine stores it (nothing when a file with its content hash exists), then PHP's type
  error, as `PhutilTypeSpec::checkMap()` fails after the write.
- **Profile images PHP must cache** (`phab-web/src/profile_images.rs`): when `user_cache`
  holds no valid entry, the URI `newValueForUsers()` computes for users whose picture is a file
  (custom, or the default avatar of version `v1`): its best URI, the file loaded as the
  omnipotent viewer. Rust doesn't write the cache. Avatars PHP must compose stay PHP's, and so
  does the viewer's own picture in the page's menu when its row is stale: PHP then reads the row
  as it is (`requireCacheData()` → `PhabricatorUserCache::readCaches()`, unvalidated), unless
  the request rewrote it first, which Rust can't tell.

Left to PHP: attaching through other objects' editors (projects, repositories... from the
curtain), files visible only through objects of other applications ("files attached to other
objects"), lightbox comments (the file editor), and "one-off markup PHP hasn't cached": the arc
handshake page, which shows a Conduit certificate token (one-time tokens stay PHP's by rule).

Parity on fresh copies (same / left to PHP / DIFFERENT), 30 corpora (`writes/` comments,
conduit2, fields, files, markup, mentions, mozphab, projects, references, text-fields,
file-attachments; `web-writes/` comments, conduit-tokens(-alice), dashboard-create, dashboards,
diffusion-repository-form, fallbacks, file-lightbox, files, previews(-alice), projects-alice,
revision-edit, spaces, spaces-create(-alice), submit-cookie-alice, file-attachments(-alice)):

- Before (fresh `fab60`, `rust-port` at be940449fd) → after (fresh copy, this branch):
  `writes/` 251 / 23 / 0 (274 scenarios) → 265 / 9 / 0: conduit2 70 / 6 → 71 / 5, files
  38 / 1 → 39 / 0, mozphab 23 / 3 → 24 / 2, projects 67 / 2 → 68 / 1, file-attachments (new,
  14) 3 / 11 → 13 / 1. `web-writes/` 255 / 44 / 0 (299) → 277 / 22 / 0: dashboard-create
  29 / 4 → 30 / 3, diffusion-repository-form 23 / 2 → 24 / 1, fallbacks 10 / 5 → 11 / 4, files
  38 / 2 → 40 / 0, previews 23 / 1 → 24 / 0, spaces 19 / 2 → 20 / 1, submit-cookie-alice
  9 / 1 → 10 / 0, file-attachments (new, 12) 0 / 12 → 11 / 1, file-attachments-alice (new, 4)
  1 / 3 → 4 / 0; the others unchanged. Verdicts == scenarios everywhere.
  (Final run: fresh `fab65`, `wip/file-attach` at abaa00f629.)
- page-compare `--style phabricator` on a fresh copy, admin and alice: the curtain attach,
  detach and list pages of D1, `/spaces/create/`, `/spaces/edit/1/`, `/project/edit/1/`,
  `/dashboard/panel/edit/?panelType=text`, `/diffusion/edit/2/`, `/D1`, `/D7`, `/p/alice/`,
  `/people/`, `/feed/`, `/`: all `same` (admin's curtain pages are PHP's, as on `rust-port`:
  admin's menu picture has a stale cache row), and `/p/dave/`, `/p/zybo/`, `/p/pmenzel/`,
  `/people/`, `/D7`, `/D50`, `/feed/` with stale rows for other users: `same`.
- `cargo +nightly fmt --check`, `cargo clippy --workspace --all-targets --all-features -D
  warnings`, `test-nginx-routing.sh` (0 failures); tests of `phab-conduit`,
  `phab-app-project`, `phab-app-diffusion`, `phab-app-differential`, `phab-app-dashboard`,
  `phab-app-files`, `phab-app-people` and `phab-web`: 1150 passed, 0 failed.

## 2026-12-21: modern style of the remaining read pages (branch `wip/modern-read`)

After `wip/modern-tail`, 18 places still sent the modern style (`phab_style=modern`) to PHP
(421). 13 of them were read pages or features with no modern template. They are now drawn by
Rust in the modern style, with the existing modern templates and pieces (`PageBuilder` /
`system.html`, `revision.html`, `file.html`, `settings.html`, `profile_menu.html`,
`search_form.html`). Each one keeps its handler's data and checks (application, policy,
visibility); only the rendering differs. The Phabricator style is unchanged: its code paths are
the same, and a modern page answered to a viewer in the Phabricator style still goes to PHP.

Now drawn in the modern style (13 sites):

- **Comparisons between diffs** (`/D<id>?vs=<id>`, and `/D<id>/new/` when the diff changed since
  the viewer's last action): `revision.rs` `comparison_changesets()`. Changesets of the same file
  in both diffs show what changed between their new files (`changeset_view::comparison_changeset()`,
  the comparison the Ajax renderer uses). A file only the diff shown has shows as it is, and a
  file only the other diff had shows reverted. Inline comments the viewer may see show on the
  side they were made on, when that side is shown. A notice names the two diffs and links to the
  diff alone. The raw diff of a comparison (`&download=true`) stays with PHP in both styles.
- **File lines and engine keys** (`/F<id>$<lines>`, `/file/view/<id>/[<engine>/][$<lines>]`):
  text files show numbered lines, with the selected ones highlighted (`.file-lines`). An engine
  key changes nothing on the modern page (PHP also shows its default engine for a key it doesn't
  know).
- **Panel rendering** (`/dashboard/panel/render/<id>/`): the standalone page of a panel the
  viewer can see ("Standalone View"), drawn by the modern panel renderer. A panel they can't
  see gets the policy exception. The Ajax answer (`panelMarkup`) is the dashboards' protocol, the
  same JSON in both styles: in the modern style PHP's fallback gave the same answer.
- **Fulltext results** (`/search/query/<key>/`): the same query, filtering and pager
  (`Results::load()`, shared with the Phabricator style), as a list with the terms in bold, the
  type and "Closed" as attributes, the terms searched for as tags, and the builtin queries as
  navigation. Queries PHP's compiler rejects, saved and pinned queries, and the advanced form
  stay PHP's in both styles.
- **Conduit method pages** (`/conduit/method/<name>/`): methods with engine documentation pages
  (search and edit engines) get the modern page, with a section linking to PHP's documentation.
  A query string is ignored, as the page has no form to fill.
- **Home page**: a query string other than the bucket is ignored. A customized home menu (stored
  items) is drawn as `/home/menu/view/` draws it (`profile_menu::customized_home()`): the menu and
  its default item (the builtin home, a dashboard, an empty state).
- **Settings activity logs** (`/settings/user/<name>/page/activity/`): the same entries
  (`RelatedLogs`) and the same address rule, as a settings table.
- **Harbormaster saved buildable queries** (`/harbormaster/query/<key>/`): a saved query which
  constrains nothing (empty fields, the default order) lists what "All Buildables" lists. Queries
  with constraints stay with PHP.
- **Comment previews** (`web_edit`, `__preview__`): the Ajax answer is the same in both styles
  (the comment form's protocol, which PHP's fallback answered with the same JSON).
- **The revision advanced search form posted without `__form__`**: the query is validated and
  saved as PHP saves it, then shown on the modern "Advanced Search" form (`search_form.html`),
  with its tokens as text and its order and bucket selected. A fulltext query in that post is
  read by PHP as a saved query's key, so it stays with PHP in both styles.

Counts: modern-style fallback sites in `phab-web/src` went from 18 to 5. The heuristic is the
one `wip/modern-errors` and `wip/modern-tail` used: each `Fallback` reached only in the modern
style, outside workflow requests. The 5 left:

- By rule (4): one-time login, email verification, Conduit tokens and the temporary tokens panel
  (with MFA, passwords and OAuth).
- Workflow requests (`error_pages::workflow_result`, 1).

Verification (fresh copies `fab70` of `/tmp/parity-dumps/cebu-20261216.sql`, built from this
branch):

- page-compare `--style phabricator`: alice 841 / 10 / 4, admin (`--viewer-pages admin`)
  897 / 22 / 4, as on `rust-port`. The 4 DIFFERENT are D9115's, as before.
- `parity-all.sh` on the corpora of the touched handlers (`previews`, `previews-alice`,
  `fallbacks`, `differential-saved-queries-alice`, `saved-queries`, `saved-queries-alice`,
  `saved-queries-harbormaster`, `saved-queries-harbormaster-alice`; Phabricator style, a second
  fresh copy): 107 / 9 / 0 (116 scenarios, verdicts == scenarios).
- Tests with MySQL of `phab-web`: 665 passed, 0 failed. Tests that asserted the old fallbacks
  now assert the modern pages (structure, escaping, policy filtering, no fallback):
  `changeset_pages` (comparisons, with inline comments of both sides and one not shown),
  `fulltext` (`results_render_in_the_modern_style`), `styles` (file lines, the activity logs
  panel with another user's entry hidden, the panel page, its policy exception and its Ajax
  answer equal in both styles), `system` (method documentation, customized home), `web_edit`
  (the same preview in both styles), `harbormaster` (saved buildable queries) and
  `saved_queries` (the advanced form posted without `__form__`).
- `cargo +nightly fmt --check`, `cargo clippy --workspace --all-targets --all-features -- -D
  warnings`, and `test-nginx-routing.sh` (0 failures) are clean.

## 2026-12-21: revision stacks (branch `wip/revision-stacks`)

Parent and child revisions (the "depends on" edges 5 and 6), which moz-phab writes through
`differential.revision.edit` (`parents.add`, `parents.set`, `children.*`) and through "Depends
on D123" in summaries. Most of it was already Rust's; the cases left to PHP are now Rust's:

- **Every dependency cycle** (`apps/differential/src/edit/cycles.rs`): PHP's edge editor writes
  the edges, then `AbstractDirectedGraph::detectCycles()` walks the graph from each source of the
  new edges (the revision first), depth first along every path, each node's edges newest first
  (`PhabricatorEdgeQuery`'s `dateCreated DESC, seq DESC`: the new edges, the last added first,
  before the old ones), and the first edge back to a node of the path is the cycle. Rust walks
  the same graph without writing (all edges, no policy, as `PhabricatorEdgeGraph`), and refuses
  the edit before writing with PHP's message (`Graph cycle detected (type=5, cycle=…)`). This
  replaces the two known shapes (a revision depending on itself, a parent depending only on the
  revision): longer cycles, children making cycles, a revision with itself among other parents,
  and dependencies from summaries. The walk is bounded (100,000 steps, then PHP).
- **Parents with "Depends on"** in the summary or test plan: `combineTransactions()` merges the
  dependency's edge transaction (`+`) into the parents' (type 5 both), at the parents' place:
  the set, the additions, the dependencies, less the removals (`getEdgeTransactionNewValue()`).
  This is moz-phab's "revision on top of D9102 that depends on D2".
- **Children with "Depends on"**: two edge transactions (the children's at its place, the
  dependency after the texts), the second editor's cycle walk seeing the first's edges
  (`cycles::detect_after()`).
- **Parents and children the actor can't see, which don't exist, or are users**: PHP writes the
  edges without checking (no edge validation), and gives the inverse transaction only to the
  revisions the actor sees; Rust now does the same. Other PHID types stay PHP's ("Edges are not
  available…" at write time).
- **Values which aren't PHIDs**: `checkEdgeList()`'s exception (`D2`, `nope`, `""`) when the edge
  is the only transaction of an existing revision, and `ConduitPHIDListParameterType`'s errors
  (a number in the list, a string or an object for the list) in JSON calls.
- **The relationship dialogs**: every "Circular Dependency" dialog of parents and children, with
  the cycle above (`relationships.rs::find_cycle()`).
- **The revision page's "Stack" tab**: revisions of the stack the viewer can't see are drawn as
  PHP draws them (a restricted handle, no status, no author, not counted as open); they were left
  to PHP (alice's `/D5`, whose parent D4 she can't see, now in page-compare's list).

Still PHP's: related commits in the relationship dialogs (`revision.has-commit` edges, not
ported), the dialogs' hidden or unknown revisions ("Invalid Relationship", policy exception),
edge lists PHP refuses with other transactions or in new revisions (their order against the
validation errors), form-encoded values which aren't strings, PHIDs of other types, stack tabs
with nodes which aren't revisions, and stacks with cycles.

New scenarios: `writes/stack.json` (26: cycles of every shape, several parents, removals with
dependencies, parents with dependencies, children with dependencies, closed and nonexistent
revisions, users, monograms, numbers, strings and objects), `writes/stack-alice.json` (5:
revisions alice can't see as parents, children and dependencies, and a cycle through one),
`web-writes/relationships.json` (4 cycles); the mozphab scenario renamed.

Verification:

- Before (fresh copy `fab60` of `/tmp/parity-dumps/cebu-20261216.sql`, `rust-port` at
  f41fc4213b), the 13 corpora touched (`writes/` stack, stack-actions(-alice), stack-alice,
  mozphab, mozphab-jj, several, text-fields, merge-checks, linked-buildables, reverts,
  create-alice; `web-writes/relationships`): with the old scenarios writes 135 / 2 / 0 (137),
  web-writes 14 / 1 / 0 (15); with the new ones writes 140 / 27 / 0 (167: stack 15 / 22,
  stack-alice 1 / 4, mozphab 25 / 1), web-writes 14 / 5 / 0 (19).
- After (fresh copy `fab62`, this branch at 77d149fb53; later commits change tests and
  documents only): writes 167 / 0 / 0 (167 scenarios), web-writes 18 / 1 / 0 (19), verdicts ==
  scenarios. The one left is "alice adds a commit to D53" (commit relationships).
- page-compare `--style phabricator` (fresh `fab63`): alice 841 / 10 / 4, admin 897 / 22 / 4,
  as at `fabrique-20261221.1` (D9115's 4); `/D5`, `/D4`, `/D1`, `/D2`, `/D7` for both: `same`
  (alice's `/D5`, with D4's restricted row, was PHP's; it is added to the list).
- `cargo +nightly fmt --check`, `cargo clippy --workspace --all-targets --all-features -- -D
  warnings`, `test-nginx-routing.sh` (0 failures); tests of `phab-app-differential` and
  `phab-web` with a tmpfs MySQL: 899 passed, 0 failed (updated: longer cycles and hidden parents
  are Rust's, the stack tab's restricted row, parents with dependencies).

## 2026-12-21: commit relationships, Mercurial pages, pictures and plan runs (branch `wip/commits-hg`)

Things left to PHP by the earlier branches, ported where Rust matches PHP row for row:

- **Commit relationships** (`/search/rel/revision.has-commit/<D>/` and
  `/search/rel/commit.has-revision/<commit>/`, edges 31 and 32): the dialog's form post. From a
  revision, through the Rust revision editor (`edit/stack.rs` plans edge 31 without cycles, the
  commits loaded with the actor as viewer); from a commit, through
  `phab_app_differential::edit::commit_revisions::apply()`, the audit editor's edge transaction
  with the inverse edge transactions of the revisions (sub-editors without Herald, the parent's
  saved Herald header, the commit's publish task first, then the revisions'). Git and Mercurial
  commits. PHP's "Invalid Relationship" dialogs, in the order PHP checks them (an object which
  doesn't exist, the object itself, an object of the wrong type: a revision as a commit, a commit
  as a parent), and PHP's policy exception for a hidden commit or revision in the post (one; a
  hidden commit's page explains the unknown policy `""` and "Commits inherit the policies of the
  repository they belong to."); a commit page which doesn't exist is a 404.
  Still PHP's: the dialogs' GETs and non-form posts for commit relationships (the commit side's
  dialog isn't drawn by Rust), users and other PHID types in the list, several hidden objects.
- **Mercurial repositories in the management and edit pages**: the Diffusion context of the
  `manage` and `uri`/`edit` actions loads Mercurial repositories without running commands
  (`Context::load_without_commands()`, `DiffusionRequest::from_query_without_commands()`); the
  panels drop "Limits" and "Staging Area" (Git only, 404 as in PHP) and "Fetch Refs" for
  Mercurial. The URI editor (`uri_edit.rs`) takes Mercurial repositories (Subversion stays PHP's):
  creation, edits and disabling, with the URI index normalized as
  `ArcanistRepositoryURINormalizer` does for `TYPE_MERCURIAL` (`remote_uri::normalized_hg()`: the
  path, or the whole text of a URI without protocol, `.git` kept). Activation, publishing and
  updates of rVCT go through the editors already ported. Still PHP's: the Basics and main manage
  panels when the working copy reports a raw error (as for Git), History with transactions, the
  modern-style dialogs' GETs, `uri/view` with a Mercurial URI's timeline.
- **Running Harbormaster plans manually** (`/harbormaster/plan/run/<id>/`): a post naming a
  revision (`D<id>`, case-insensitive, its active diff) or a commit (`rXYZ<hash>`,
  `R<id>:<hash>`, one visible match) creates the manual buildable (`isManualBuildable`,
  `preparing`), its `build` message, the build (`pending`, generation 0, the actor as initiator)
  and the build worker's task (priority 2000, `{"buildID": …}`), and redirects to `/B<id>`
  (`phab_app_harbormaster::manual`); a name PHP doesn't find shows the dialog again with
  "Invalid". Still PHP's: other names (`B1`, `@alice`), commits not found (hidden, unknown) or ambiguous, hidden revisions or
  revisions without an active diff, plans with steps other than HTTP requests, waits, `arc unit`
  and `arc lint`.
- **Repository pictures**: a post choosing a file which doesn't exist ends in PHP's unhandled
  exception page (`Call to a member function isTransformableImage() on null`), drawn by Rust.
  Still PHP's: the form and posts without a choice, where PHP's `loadBuiltin()` writes the
  builtin files with random keys (PHP against PHP differs: no parity possible), uploads and
  thumbnails.

Measured but left to PHP: uploads of diffs which aren't UTF-8 (PHP stores the hunks with the
encoding `detectEncodingForStorage()` finds, through byte strings the Rust parser and
`differential.createrawdiff` don't carry), new revisions from a diff
(`/differential/revision/attach/<diff>/to/`: the form's policies on creation, which the Rust
editor doesn't set), new URIs without a repository first (`writes/diffusion`).

New scenarios: `web-writes/relationships-commits-alice.json` (21), `web-writes/diffusion-hg.json`
(31: rVCT's activation, publishing, updates, URIs created, moved, disabled, the panels and
dialogs), `web-writes/harbormaster-forms.json` (+10 runs: revisions, commits, names PHP refuses,
names left to PHP); renamed: the D1 run and the nonexistent picture file (now Rust's), and
`relationships.json`'s nonexistent commit. `diffusion-admin.json` (another branch's corpus) has
two scenarios whose names still say "left to PHP" and which Rust now answers the same: the
Mercurial rVCT's activation and the creation of one of its URIs.

Verification:

- Before (fresh copy `fab60` of `/tmp/parity-dumps/cebu-20261216.sql`, `rust-port` at
  d102069eaa): `writes/diffusion` 30 / 1 / 0; `web-writes/` differential-diffs 30 / 2,
  diffusion-admin 29 / 4, diffusion-picture 5 / 3, diffusion-picture-alice 2 / 0,
  diffusion-repository-form 24 / 1, diffusion-repository-form-alice 2 / 0,
  diffusion-repository-form-pages 41 / 0, diffusion-repository-form-pages-alice 2 / 0,
  harbormaster-forms 22 / 1, relationships 18 / 1: 175 / 12 / 0 (187).
- After (fresh copy `fab61`, this branch at 1553615ac1; later commits change documents only),
  19 corpora (those above, the new ones and the revision editor's `writes/` stack, stack-alice,
  mozphab, reverts, mentions, references): writes 129 / 1 / 0 (130 scenarios), web-writes
  233 / 16 / 0 (249), verdicts == scenarios. The corpora measured before: 180 / 7 / 0 on their
  187 old scenarios (diffusion-admin 31 / 2, diffusion-picture 6 / 2, harbormaster-forms
  23 / 0, relationships 19 / 0), harbormaster-forms 31 / 2 with its 10 new runs;
  relationships-commits-alice 21 / 0 / 0, diffusion-hg 24 / 7 / 0.
- page-compare `--style phabricator` (fresh `fab62`): alice 842 / 10 / 4, admin 898 / 22 / 4
  (D9115's 4; one page more in each list than at `fabrique-20261221.2`, as many left to PHP,
  `/D5` same for both).
- `cargo +nightly fmt --check`, `cargo clippy --workspace --all-targets --all-features -- -D
  warnings`, `test-nginx-routing.sh` (0 failures); tests of `phab-app-differential`,
  `phab-app-diffusion`, `phab-app-harbormaster` and `phab-web` with a tmpfs MySQL: 1050 passed,
  0 failed (updated: hidden and nonexistent revisions in the relationship dialog are Rust's; new:
  the Mercurial URI normalization).

## 2026-12-21: sweep of the scattered leftovers (branch `wip/sweep`)

The scattered leftovers the full run of `20261221.2` left to PHP: 12 write and 110 web-write
scenarios. `rust/HANDOFF.md` ("What is left to PHP, by class") sorts what remains into four
groups: PHP by rule, PHP fails or can't be reproduced, the stacks agent's, and portable. Each
portable one has a reason and a size.

Now Rust's:

- Conduit refusals PHP explains:
  - `user.edit` titles which are not strings: the type error;
  - `user.disable`/`user.enable` failing after some edits: the earlier users are written, then
    the error, as PHP does;
  - `differential.revision.edit`: unknown transaction types, with PHP's list of valid types,
    checked before anything else;
  - policies which exclude the actor: "You can not select this view/edit policy…";
  - `inline.done` with a list as `done`: PHP's `TypeError`;
  - `diffusion.uri.edit` creating a URI without a repository: the validation error.
- The policy dialog:
  - rules without effect: PHP's standalone 500 page (`AphrontUnhandledExceptionResponse`,
    `error_pages::standalone_exception`);
  - "select a project": writes `policy.favorites` and answers the token;
  - custom policies of repositories.
- Saved queries:
  - builtin keys longer than `queryKey`'s column, and builtin queries disabled twice: PHP's
    exception pages, after the same partial writes;
  - queries without a name: the form again with "You must name the query.".
- Settings:
  - `/settings/adjust/` with a key neither PHP nor Rust knows: PHP's validation error;
  - the time zone dialog in workflows.
- Small pages and dialogs:
  - muting objects that aren't subscribable: PHP's 400;
  - the encoding chooser: PHP 8.4's mbstring list.
- Webhooks: the creation form's validation errors (Phabricator style).
- People:
  - a bot created with another account's address: the form's error, after the orphan search
    task PHP leaves;
  - the welcome form with a default message: its linked instruction.
- Null policies: spaces and projects posted without a policy get PHP's `#1048` exception page.
- Picture files that don't exist: PHP's `Error` page, for project pictures (Diffusion's came
  from `wip/commits-hg`).
- Projects: archiving a project the viewer can't edit gets PHP's policy exception, as a page and
  as a workflow dialog.
- Identities: assignees named by username are resolved as `AphrontUserListHTTPParameterType`
  does.

Merged `rust-port` at `a0e8d56365` (`wip/commits-hg`). Its two Mercurial `diffusion-admin`
scenarios are renamed, as Rust answers them.

Verification (fresh copies `fab70`/`fab71` of `/tmp/parity-dumps/cebu-20261216.sql`, built from
this branch after the merge):

- parity-all, all corpora:
  - writes: 1080 / 12 / 0 -> 1118 / 4 / 0 (1122 scenarios);
  - web writes: 1740 / 110 / 0 -> 1827 / 89 / 0 (1916 scenarios);
  - verdicts == scenarios, 0 DIFFERENT.
  - The new scenarios came from the merged branches. Of those left, 9 web writes come from
    `wip/commits-hg`'s new corpora; HANDOFF.md classifies them all.
- page-compare `--style phabricator` (a fresh copy, after the merge): alice 842 / 10 / 4, admin
  (`--viewer-pages admin`) 898 / 22 / 4. Before the merge it was 841 / 10 / 4 and 897 / 22 / 4.
  No regression; the 4 DIFFERENT are D9115's.
- Tests with MySQL of `phab-app-people`, `phab-app-differential`, `phab-app-diffusion`,
  `phab-app-policy`, `phab-app-settings` and `phab-web`: 1064 passed, 0 failed. Tests that
  asserted the old fallbacks now assert the errors and pages.
- These are clean:
  - `cargo +nightly fmt --check`;
  - `cargo clippy --workspace --all-targets --all-features -- -D warnings`;
  - `test-nginx-routing.sh` (0 failures).

## 2026-12-21: remaining dashboards, menus, forms and Mercurial pages (branch `wip/tail-misc`)

This branch ports the portable class (c) scenarios of HANDOFF.md that fall outside Differential, plus what `wip/commits-hg` left. Branched from `rust-port` at f9deaf7cb0.

What Rust now answers:

- **Workflow and Quicksand answers to writes Rust already makes.**
  - A subscribers-list post without a workflow gets the plain page, as in PHP.
  - "Mark all read" from the notifications menu's workflow.
  - Disabling a home menu item and archiving a dashboard or panel with Quicksand: PHP's JSON redirect, once the form post and its CSRF token are checked.
  - The link item dialog with prefilled text fields (`name`).
- **Saving an application's policies unchanged** (Herald): only PHP's publish task without transactions is written.
- **Herald.** A post without an adapter shows the adapter menu.
- **Dashboards.**
  - Text and query panels visible only to a project that doesn't exist: PHP's "excludes" errors, nothing written.
  - A query limit PHP reads as a float or exponent (`(int)` semantics).
  - W914 without its limit and W901 without its text (null values with `remarkup.control: null`).
  - A portal tagged with a user.
  - A hashtag tag: a dry run of the editor's validation, then PHP's edge exception page.
  - A text panel in a column the dashboard lacks: the panel is created, then the form shows PHP's error.
- **Revision search** with a project slug: resolved as `PhabricatorProjectQuery::withSlugs()` does, using only projects the viewer can see.
- **Edit engine forms.**
  - Defaults of a revision form (title only; the other defaultable fields take their default values, read from the field catalog, which now records `defaultable` and the field class).
  - A preamble mentioning D1: mention edges, the inverse edits and publish tasks of the revisions. `FORM` edges live in `phabricator_search`.
  - Locks keyed `1` and `0`.
  - The three subtype pages of a project form, beside other stored project forms: the quick-create menus now fall back only when a builtin `default` form is stored.
- **People.** A blurb mentioning D1, through the registered mention planner.
- **Harbormaster.** Manual plan runs on `@alice` (PHP's "Invalid" dialog) and on `B1` (the buildable's object and container are copied).
- **Diffusion.**
  - Two URI validation errors at once, in the order of the transaction types (`getTransactionTypes()`), from the web and from Conduit.
  - Tags on R2: `projects.add|remove|set` in the repository editor, through `plan_object_tags()` of the Differential editor.
  - rVCT's activate, publish and update dialogs in the Phabricator style.

What stays with PHP, and why:

- `differential-saved-queries-alice` "post to the query editor": PHP answers with the "Saved Queries" management page, which Rust doesn't draw (M).
- `diffusion-admin` "a URI with markup": PhutilURI reads `<b>&amp;"x"` differently from Rust's URI parser. PHP shows no URI error where Rust can't tell.
- `menu-item-forms` "add a form item": the form item type's validation queries the forms of every edit engine. Its error form draws the edit engine datasource's "Unknown Object (????)" token. Neither is ported (M).
- `diffusion-hg`:
  - rVCT's URI page: the Phabricator-style URI view, with its curtain and properties, isn't drawn (M).
  - `manage/` and `manage/basics/`: the stored status message's raw error, a Mercurial traceback from the PHP container. It is reproducible from the database, but the "Raw Error" section isn't drawn (M).
  - `manage/history/`: the repository's transactions (M).
- `people-admin` "picture form without a choice": class (b), image transforms.

Measures. Before is the `wip/sweep` full run on the same code as f9deaf7cb0. After is a fresh copy `fab71` at this branch's final code. Each corpus shows same / left to PHP / DIFFERENT.

| Corpus | Before | After |
|---|---|---|
| subscriptions | 11 / 1 / 0 | 12 / 0 / 0 |
| notifications-alice | 3 / 1 / 0 | 4 / 0 / 0 |
| menu-workflows | 63 / 2 / 0 | 65 / 0 / 0 |
| dashboard-workflows | 44 / 1 / 0 | 45 / 0 / 0 |
| application-edit | 1 / 1 / 0 | 2 / 0 / 0 |
| herald-rules | 26 / 1 / 0 | 27 / 0 / 0 |
| dashboard-create | 30 / 3 / 0 | 33 / 0 / 0 |
| dashboard-query-panels | 22 / 3 / 0 | 25 / 0 / 0 |
| dashboards | 17 / 2 / 0 | 19 / 0 / 0 |
| differential-saved-queries-alice | 18 / 2 / 0 | 19 / 1 / 0 |
| editengine-forms | 36 / 3 / 0 | 39 / 0 / 0 |
| editengine-subtype | 7 / 3 / 0 | 10 / 0 / 0 |
| people-admin | 39 / 2 / 0 | 40 / 1 / 0 |
| menu-item-forms | 26 / 1 / 0 | 26 / 1 / 0 |
| diffusion-admin | 31 / 2 / 0 | 32 / 1 / 0 |
| diffusion-repository-form | 24 / 1 / 0 | 25 / 0 / 0 |
| diffusion-hg | 24 / 7 / 0 | 27 / 4 / 0 |
| harbormaster-forms | 31 / 2 / 0 | 33 / 0 / 0 |
| **Total of these** | **453 / 38 / 0** | **483 / 8 / 0** |

Three related corpora were also run on `fab71`, all with 0 left to PHP and 0 DIFFERENT: `projects-alice` 27, `diffusion-repository-form-pages` 41, `writes/diffusion` 31.

The full `fab71` run covered 21 corpora: writes 31 / 0 / 0, web-writes 551 / 8 / 0. Verdicts equal scenarios.

Checks:

- `cargo +nightly fmt --check` and `cargo clippy --workspace --all-targets --all-features -- -D warnings` are clean.
- `test-nginx-routing.sh` reports 0 failures.
- Tests of `phab-db`, `phab-app-dashboard`, `phab-app-people`, `phab-app-diffusion`, `phab-app-differential` and `phab-web`, run with a tmpfs MySQL, all pass. Six tests were updated for the new behaviour:
  - several URI errors over Conduit;
  - tags PHP refuses;
  - empty lock keys;
  - a slug that isn't normal;
  - the adapter menu;
  - a preamble mentioning a user.
- page-compare `--style phabricator` on a fresh `fab72`: alice 842 / 10 / 4 and admin 898 / 22 / 4. These match the previous numbers; the 4 DIFFERENT are D9115's known emoji pages.

## 2026-12-21: saved query editor, form menu items and the last Mercurial pages (branch `wip/last-misc`)

This branch ports the class (c) scenarios of HANDOFF.md that `wip/tail-misc` left outside Differential's editors, and the four `diffusion-hg` pages `wip/commits-hg` left. Branched from `rust-port` at 239237cf3b.

What Rust now answers:

- **Differential's "Saved Queries" page** (`/differential/query/edit/`, `search_page.rs`'s `manage()`, `revision_list.rs`'s `render_manage()`), in the Phabricator style:
  - the "Edit Queries..." nav item, the personal list and the global list of builtins, with the administrators' "Disable", "Make Default" and "Builtin" actions and grips (`search-reorder-queries`);
  - on a `GET` and on a post: `processEditRequest()` reads nothing of the post and doesn't check its CSRF token, so neither does Rust.
  - Viewers with named or pinned queries of the engine, query strings, workflow requests and the modern style 421.
- **Form menu items** (`editengine`, `profile_menu/forms.rs` and `form_page.rs`): the form with its `PhabricatorEditEngineDatasource` tokenizer, and PHP's errors for a form left empty ("You must choose a form.") or a form of an engine this install lacks (the "Unknown Object (????)" token and "is not a valid form which you have permission to see."). The 34 engines of this install are listed (`EDIT_ENGINE_KEYS`, from `getAllEditEngines()`).
- **Repository URIs with markup in their path** (`remote_uri.rs`): paths are read as `parse_url()` reads them (printable ASCII but `?`, `#` and `%`), so `https://example.com/<b>&amp;"x".git` is valid, as in PHP.
- **Diffusion management in the Phabricator style** (`diffusion/manage.rs`):
  - Basics of a new repository (the `PHUIInfoView` notice) and with a raw update error (the "Raw Error" section of `PHUIPropertyListView`, escaped then `nl2br`; `property_list_with_sections()`);
  - History with transactions: the timeline of `core:create` and `repo:activate` (the transactions table gained `repository_transaction` and `repository_uritransaction`; Herald's visibility and grouping are shared, `visible_transactions()` and `group_shown()`).
- **A repository URI's page in the Phabricator style** (`diffusion/uris.rs`'s `view_phabricator()`): the header and its Active/Disabled tag, the details (URI, I/O, display), the curtain (Edit URI, Disable/Enable URI, "Referenced Files") and the timeline of creations.

What stays with PHP, and why:

- `diffusion-hg` `manage/` and `manage/basics/` of rVCT: Basics says whether the webserver finds `hg` ("Missing Binary"), and the `phab-rust` image has no `hg` where PHP's has, so Rust falls back (`a binary this host lacks`). With `hg` on Rust's host they would be Rust's: the same panel (notice, raw error) is drawn byte for byte on rFAB, a Git repository. Adding Mercurial to the Rust image is a deployment decision. Moved to class (b).
- `menu-item-forms` "a form item of the revision form" (new scenario): forms of real engines go through `PhabricatorEditEngineConfigurationQuery` (builtin and stored forms, the application installed for the viewer, view policies) and then the item's save; not ported (M). Rust never writes a form item.
- `menu-item-forms` "a form key without separator" (new scenario): PHP answers 500 with a warning; class (b).
- Repository and URI transactions other than creation and activation, and Saved Queries pages of viewers with saved or pinned queries, 421.

Measures. Before is a fresh copy `fab70` at 239237cf3b. After is a fresh copy `fab70` at this branch's final code. Each corpus shows same / left to PHP / DIFFERENT.

| Corpus | Before | After |
|---|---|---|
| differential-saved-queries-alice | 19 / 1 / 0 | 21 / 0 / 0 (1 new scenario: the post with an invalid CSRF token) |
| diffusion-admin | 32 / 1 / 0 | 33 / 0 / 0 |
| diffusion-hg | 27 / 4 / 0 | 29 / 2 / 0 |
| menu-item-forms | 26 / 1 / 0 | 29 / 2 / 0 (4 new scenarios) |
| **Total of these** | **104 / 7 / 0** | **112 / 4 / 0** |

The after run covered 29 related corpora (`herald*`, `saved-quer*`, `diffusion*`, `menu*`, `differential-saved*`): web-writes 529 / 7 / 0, verdicts equal scenarios. The other three left to PHP are `diffusion-picture`'s two class (b) scenarios and `herald-transactions`' comment removal (the comment editor, `wip/diff-editors`' area).

page-compare `--style phabricator` on a second fresh copy (`fab71`) with eight new pages (`LAST_MISC_PAGES`: the Saved Queries page, R2's two URIs, the history of rVCT, rFAB and R2, rFAB's Basics): alice 850 / 10 / 4 and admin 906 / 22 / 4 (was 842 / 10 / 4 and 898 / 22 / 4; the 4 DIFFERENT are D9115's known emoji pages).

Checks:

- `cargo +nightly fmt --check` and `cargo clippy --workspace --all-targets --all-features -- -D warnings` are clean.
- `test-nginx-routing.sh` reports 0 failures.
- Tests of `phab-web`, `phab-app-diffusion` and `phab-app-harbormaster` pass with a MySQL container. Updated: the form item tests (`dashboard_edit.rs`), the query editor's fallback and a new Saved Queries test (`saved_queries.rs`), the URI parser and form key unit tests.

## 2026-12-21: remaining Differential and file editors (branch `wip/diff-editors`)

The portable Differential and file scenarios of `rust/HANDOFF.md`'s class (c): 4 writes and
19 web writes left to PHP in 17 corpora, measured on a fresh copy built from `rust-port`
(`f9deaf7cb0`).

Now Rust's:

- Revision editor (`rust/crates/apps/differential/src/edit.rs`):
  - "Request Review" for an AI change and its approval in one edit (`ai-change`): the approval
    is checked against the revision before the edit, then copies the approver into the request;
  - several texts in one edit of an existing revision (arc's `differential.updaterevision` with
    every field, `legacy-alice`);
  - `differential.revision.author` (the edit form's author and "Foist Upon"), with the reviewer
    swap of "Commandeer"; the same author and PHIDs which aren't users stay PHP's;
  - reviewer lists which both add and remove (`reviewers.edit`, `{"+":…,"-":…}`, the web
    tokenizers' value): removed first, then added with the statuses kept (`lists`);
  - comments of whitespace from the forms, saved as PHP saves them;
  - the support edit of a comment edit (`plan_comment_support()`): the implicit CC and the
    mentioned users' subscriptions, with the web content source.
- Comment edits and removals (`phab-web/src/comment_edit.rs`): edits mentioning users, edits
  which subscribe the viewer, administrators removing another user's comment, and PHP's 400 for
  a removed comment.
- The comment form (`web_edit.rs`): comments on drafts, "Foist Upon" (dropped unless the viewer
  is the author, as PHP's form drops it), configured revision forms when the post has no action.
- The edit form (`revision_edit.rs`): author changes; reviewers added and removed together.
- Commit editor (`apps/diffusion/src/commit_edit.rs`): mentions with subscriber edits, merged in
  PHP's order (`combineTransactions()`, `getPHIDList()`).
- Inline editor (`inline_edit.rs`): `save`, with PHP's view of the comment
  (`PHUIDiffInlineCommentDetailView` in its scaffold) and `canSuggestEdit` from the context PHP
  builds (its cache isn't written). The answer helpers are shared with Diffusion's editor.
- The diff page posted without `__form__`: PHP shows the page, so does Rust (Phabricator style).
- Files: a file attached to a project is visible to those who see the project (Conduit and web
  editors); the curtain's attach and detach posts on projects go through the project editor
  (`core:file` alone).

Left to PHP (HANDOFF.md class (c)):

- `differential-diffs`, a diff which isn't UTF-8: PHP parses and stores bytes (hunks without
  `dataEncoding`, `hash.effect` of the bytes); Rust's parser and storage work on UTF-8 text.
- `differential-diffs`, a new revision from a diff on the web: the Rust editor creates
  revisions for Conduit but writes no policy transactions on creation, and the form marks its
  default values (`core.default`).
- `file-lightbox`, a comment: the file editor's comments and the timeline of a file with
  comments.
- `changeset-view-state-alice` (3): the renderer's view state (encodings, comparisons).

Verification (fresh copies of `/tmp/parity-dumps/cebu-20261216.sql`; `fab61` for parity-all,
`fab62` for page-compare):

- the 17 corpora: writes 107 / 4 / 0 -> 111 / 0 / 0; web writes 156 / 19 / 0 -> 169 / 6 / 0.
- parity-all, all corpora: writes 1122 / 0 / 0, web writes 1840 / 76 / 0 (1916 scenarios),
  verdicts == scenarios, 0 DIFFERENT (`rust-port`'s last full run: 1118 / 4 / 0 and
  1827 / 89 / 0).
- page-compare `--style phabricator`: alice 842 / 10 / 4, admin (`--viewer-pages admin`) 898 / 22 / 4,
  unchanged; the 4 DIFFERENT are D9115's.
- Tests with MySQL of `phab-app-differential`, `phab-app-diffusion`, `phab-app-files`,
  `phab-app-project`, `phab-conduit` and `phab-web`: 1125 passed, 0 failed. Tests which asserted
  the old fallbacks now assert the writes. The modern revision page still hands drafts' comment
  forms to PHP's form.
- `cargo +nightly fmt --check`, `cargo clippy --workspace --all-targets --all-features -- -D
  warnings` and `test-nginx-routing.sh` (0 failures) are clean.

## 2026-12-21: fallback audit (branch `wip/fallback-audit`)

The corpora are nearly exhausted, but Rust still answers many requests with a fallback the
corpora don't exercise. `rust/FALLBACK_AUDIT.md` is the audit: every fallback site
(`rust/scripts/fallback-sites.py`: 3,330 at `fabrique-20261221.4`, 2,307 web 421s and 1,023
`Unsupported`), by area and family, with a class ((a) by rule 87, (b) PHP fails 19, (c) portable
2,720, (n) configuration Mozilla doesn't use 171, forwarded 333) and a frequency (common 241,
medium 116, rare 2,640), then a hand-written ranking of what real users hit.

- **Probe**: `page-compare.py --viewer-pages common <alice's phsid>` compares `COMMON_PAGES`, GET
  variants of common pages (list pagers, query strings, Ajax endpoints). page-compare now prints
  the `X-Phab-Fallback` reason when it sees one. At the tag (fresh fab70): 8 same / 43 PHP's
  (32 of them Rust's 421s; the others are Ajax endpoints Rust answers without `X-Phab-Style`).
- **Ported**, the two most common families:
  - saved and reordered queries (`search_namedquery`): the navigation of list pages, the
    application menu of every Differential page and the header's search scope menu list them
    (`loadEnabledNamedQueries()`); any search scope. Before, a viewer who saved a Differential
    query got PHP for every Differential page, and one who saved a global search or chose "Open
    Documents" got PHP for every page. Pinned queries, a personal default query, disabled
    builtins' pages, named saved queries' pages and "Saved Queries" stay PHP's;
  - cursor pagers (`?after=`, `?before=`, and the first page past 100 items) of the revision lists
    (builtin and saved queries), the people list and the file list.
- **Checks** on fresh copies from `cebu-20261216.sql`: fab71, `COMMON_PAGES` 15 same / 36 PHP's
  (25 Rust's 421s) / 0 DIFFERENT; alice 850 / 10 / 4 and admin 906 / 22 / 4 (D9115's 4), as at the
  tag. On a copy where alice has named queries in seven engines and the "Open Documents" scope
  (seeded with SQL and PHP's `/settings/adjust/`): 39 pages, 23 same, 16 PHP's by design, 0
  DIFFERENT (before: all 39 PHP's).
- Next (FALLBACK_AUDIT.md): the pagers of the other lists (projects, Herald rules,
  notifications, commits, repositories, builds, dashboards: S each), the default query with
  parameters (a GET which saves a query: M), logged-out viewers on a public install (L).
- Tests of the touched crates (`phab-web`, `phab-app-differential`) with MySQL: 917 passed, 0
  failed (the styles test which asserted the file list's `?after=1` fallback now asserts Rust's
  page). `cargo +nightly fmt --check`, workspace clippy `-D warnings` and `test-nginx-routing.sh`
  (0 failures) are clean.

## 2026-12-21: the last portable scenarios (branch `wip/last-seven`)

The last 7 web-write scenarios of `rust/HANDOFF.md`'s class (c), measured on a fresh copy built
from `rust-port` (`fbf903b341`), 22 corpora (the 4 with the scenarios and those whose code paths
they share).

Now Rust's:

- Form menu items naming a configurable engine's form (`menu-item-forms`, the revision form):
  the forms load as `PhabricatorEditEngineConfigurationQuery` loads them (builtin and stored
  forms, the engine's application installed for the viewer, the forms' view policies,
  `edit_engines::viewer_sees_form()`), then the item is saved. The tokens of real forms stay
  PHP's.
- New revisions from a diff on the web form (`differential-diffs`,
  `POST /differential/revision/attach/<diff>/to/`, `revision_edit::attach_new()`): the default
  create form (`loadDefaultCreateConfiguration()`; forms with defaults, a field order or locks
  other than on the policies stay PHP's), the diff, title and texts, both policies, then the
  custom fields. The revision editor now writes policy transactions on creation (old value
  `null`, as for new objects) and marks the form's defaults with `core.default`: the update, the
  policies the form hides or locks (which keep the new revision's), and the empty uplift request.
  Conduit's creations with policies are Rust's too.
- Diff uploads which aren't UTF-8 (`differential-diffs`): PHP stores the bytes (no
  `dataEncoding`) and reads them in `mb_detect_encoding()`'s guess among JIS, EUC-JP, Shift JIS
  and ISO-8859-1. Rust takes the bytes no Japanese encoding allows and without C1 bytes
  (`phab_diff::build::reads_as_latin1()`): parsed and hashed as ISO-8859-1 text, stored as the
  bytes. Other bytes and paths beyond ASCII stay PHP's.
- Changeset view state (`changeset-view-state-alice`, 3): the encoding the viewer picks
  (`?encoding=`: hunks read in that encoding, PHP's cache skipped, `characterEncoding` in the
  state, the renderer's conversion message), and the view state of comparisons (hiding, and a
  language to highlight with), keyed by the comparison's path without diff or changeset IDs, on
  the left diff's container. The standalone page with an encoding and comparisons in a forced
  encoding stay PHP's.
- A lightbox comment (`file-lightbox`): PHP's editor refuses it on this install. The comment
  mentions bob; the actor can't edit the file, so the subscription asks for the "interact"
  capability, which files don't support, and PHP raises an exception before writing. Rust draws
  that dialog, after the hovercards of the comment's three renderings (`Unhandled::metadata`),
  when the token is valid and every mentioned user is active and sees the file. Comments PHP
  saves stay PHP's (the file editor's comments and the timeline of a file with comments).

Left to PHP: nothing of class (c). Classes (a) and (b) are unchanged (30 + 6 web writes).

Verification (fresh copies of `/tmp/parity-dumps/cebu-20261216.sql`; `fab62` and `fab63` for
parity-all, `fab64` for page-compare):

- the 22 corpora: writes 135 / 0 / 0 -> 135 / 0 / 0; web writes 272 / 8 / 0 -> 279 / 1 / 0 (the
  one left is the class (b) separator scenario).
- parity-all, all corpora: writes 1122 / 0 / 0; web writes 1885 / 36 / 0 (1921 scenarios),
  verdicts == scenarios, 0 DIFFERENT. The 36 are classes (a) and (b).
- page-compare `--style phabricator`: alice 850 / 10 / 4, admin (`--viewer-pages admin`) 906 / 22 / 4,
  unchanged; the 4 DIFFERENT are D9115's.
- Tests with MySQL of `phab-diff`, `phab-app-differential` and `phab-web`: 1056 passed, 0
  failed. Tests which asserted the old fallbacks now assert the writes.
- `cargo +nightly fmt --check`, `cargo clippy --workspace --all-targets --all-features -- -D
  warnings` and `test-nginx-routing.sh` (0 failures) are clean.

## 2026-12-21: common fallbacks (branch `wip/common-fallbacks`)

The next families of `rust/FALLBACK_AUDIT.md`'s ranking (long timelines moved to `wip/timelines-images`).

- **Cursor pagers of the other lists**: projects, Herald rules and transcripts (`?before=`), notifications (both ways, `?before=` as `PhabricatorNotificationQuery` really pages: newest rows past the cursor), the feed's `?before=`, commits, repositories, buildables, builds, dashboards and panels; their first page past 100 items too. `search_page::page_list()` pages lists Rust loads whole around their cursor; the others go through `phab_conduit::pager`. Build plans, bucketed queries, spaces and cursors outside a list stay PHP's.
- **Parameters a named query's page ignores**, kept in the pager's links (`PageCursor::parse_on()`).
- **The default Differential query with parameters** (`GET /differential/?authors=…`): Rust saves the same `search_savedquery` row (6 parameter sets Rust served, compared row for row after deleting PHP's or Rust's row, on fab70 and fab71) and shows it.
- **Ajax variants**: `/D…?__ajax__` and `?large=`. "Show Older" without view data is class (b).
- **Object pages with parameters**: `/p/…`, `/project/profile/…`, `/H…`, `/F…`; Diffusion's history `?offset=` (`PHUIPagerView`).
- **Checks** on a fresh fab71 from `cebu-20261216.sql` (after merging `rust-port` 359eddd2e2): alice 850 / 10 / 4 and admin 906 / 22 / 4 (D9115's 4), as before; `COMMON_PAGES` (76 pages, 25 added) 56 same / 20 PHP's (9 Rust 421s, listed in FALLBACK_AUDIT.md) / 0 DIFFERENT, from 15 / 36 / 0. On a seeded copy (120 rules, 120 dashboards, 424 notifications for alice, `R2`'s commits imported): 29 first, cursor and offset pages, all the same.
- Fallback sites: 3,356 → 3,369 (common 230 → 225; broad guards replaced by narrow ones, see FALLBACK_AUDIT.md).
- Tests of the touched crates with MySQL (phab-web, project, diffusion, harbormaster, herald, feed): 895 passed, 0 failed; `cargo +nightly fmt --check` and workspace clippy `-D warnings` clean; `test-nginx-routing.sh`: 0 failures.

## 2026-12-21: long timelines, cached images and medium fallbacks (branch `wip/timelines-images`)

Three families of `rust/FALLBACK_AUDIT.md`'s ranking: long timelines (#7), images PHP must
cache (#8), and the medium-frequency workflow requests the other branch didn't take.

- **Long timelines** (`AphrontCursorPagerView` of 100 transactions): the revision page
  (`revision_view/timeline.rs`) loads the newest 100 transactions (`ORDER BY id DESC LIMIT 101`,
  then in order) and draws "Show Older Changes" with PHP's "There are a very large number of
  changes, so older changes are hidden." when older ones remain, or with "Changes from before
  your most recent comment are hidden." when the viewer's comment hides events (that link's
  cursor wins, as in `buildEvents()`). `/transactions/showolder/` answers the older pages the
  same way, each with the link to the next. Herald rules (`herald/rule_page.rs::page_of()`):
  the rule page and the older pages after a cursor, which must be a visible transaction of the
  rule. Harbormaster's pages without a comment form (build plans, steps, and the dashboard
  pages built on `PhuiTimeline`) show the newest page and the link; pages with a comment form
  (files) stay PHP's past 100 (their quote target). Build plan renames are drawn in the plan's
  timeline (`HarbormasterBuildPlanNameTransaction`). Left to PHP: `before` cursors (timelines
  never link with them), older pages of objects other than revisions and rules, repository
  history past 100 (its other transactions aren't drawn anyway), the modern style's timelines.
- **Images PHP must cache** (`profile_images.rs`, `phui/page.rs`): a picture whose file is gone
  is PHP's default image (`getDefaultProfileImageURI()`), and the viewer's own picture in the
  menu, without a `user_cache` row, is the value PHP computes and caches (`requireCacheData()`
  then `newValueForUsers()`). What stays PHP's, as it can't be done without writing: users
  without a picture whose default avatar PHP composes (`PhabricatorFilesComposeAvatarBuiltinFile`
  draws a PNG with GD and saves it as a new file and in the user's row), the viewer's picture
  when its row is stale (PHP shows the stale value unless the request rewrote the row first,
  which depends on what the page loaded), favicons (`PhabricatorFaviconRef` composes images and
  caches them), and Conduit's `user.whoami` / `user.query` (their crate can't reach the file
  storage; PHP computes and writes there too). The default image takes no postprocessor (that
  of the viewer whose request fills PHP's cache; none in the default theme).
- **Workflow requests** (medium): the revision curtain's "Edit Parent Revisions" and "Edit Child
  Revisions" open their dialog with `JX.Workflow` (a post without `__form__`): Rust answers the
  object selector dialog alone, standalone, in PHP's JSON (`relationships.rs`). The other medium
  sites are Ajax variants (`wip/common-fallbacks`), workflow GETs of rare dialogs, or Conduit
  order vectors which arc and moz-phab don't send.
- **Scripts**: `seed-long-timelines.sh` (D2: alice's comment then 210 of admin's through Conduit;
  H28: 230 renames, plan 1: 120 renames, in SQL), `page-compare.py --viewer-pages timelines`
  (`TIMELINE_PAGES`), `parity/ajax/long-timelines.json` and `relationship-dialogs.json`,
  `profile-image-check.sh` (deletes a picture's cache row before each page and asks Rust first:
  `PAGE_COMPARE_RUST_FIRST=1`).
- **Checks** on a fresh fab61 from `cebu-20261216.sql` (after merging `rust-port` 333e420e11):
  alice 850 / 10 / 4 and admin 906 / 22 / 4 (D9115's 4), as before; `COMMON_PAGES` 56 / 20 / 0,
  as before; `show-older.json` 167 / 6 / 0 (166 / 7 before: H1's page after a cursor);
  `relationship-dialogs.json` 4 / 2 / 0 as alice and admin (before: all 6 left to PHP; the 2 left
  are the commits dialog and a revision which doesn't exist). Then seeded: `TIMELINE_PAGES` 3 / 0
  / 0 and `long-timelines.json` 6 / 1 / 0, as alice and as admin (before: D2 "more than a page of
  transactions", H28 "a long timeline", plan 1's renames, and every older page past 100, all
  PHP's; the 1 left is a cursor of another rule). `profile-image-check.sh`: 10 / 0 / 0 (before:
  all 10 PHP's, "profile images PHP must cache").
- Fallback sites: 3,369 at `rust-port` 333e420e11 and after (common 225 → 222; broad guards
  replaced by narrow ones, see FALLBACK_AUDIT.md).
- Tests of the touched crates with MySQL (phab-web, phab-app-people): 709 passed, 0 failed (the
  styles test which asserted a rule's page after a cursor was PHP's now asserts Rust's page, and
  a cursor which isn't the rule's stays PHP's). `cargo +nightly fmt --check`, workspace clippy
  `-D warnings` and `test-nginx-routing.sh` (0 failures) are clean. No write path changed: no
  write corpus touched.

## 2026-12-21: the fallback tail (branch `wip/fallback-tail`)

What `rust/FALLBACK_AUDIT.md`'s ranking still marked as left in rows #2, #3, #6 and #7 (merged
from `wip/timelines-images` a095db7466).

- **PHP's invalid cursor page** (`PhabricatorInvalidQueryCursorException`, `search_page.rs`
  `invalid_cursor()` and `render_errors()`): a cursor which names no row of the list's table
  draws "Query Errors" in the search box (`setFormErrors()`, a titled `PHUIInfoView` between the
  info view and the form: `ObjectBox::form_errors`), no results, no "Use Results", no pager,
  with ``Cursor "N" does not identify a valid object in query "<QueryClass>".``. On every list
  Rust pages: notifications and feed (by `chronologicalKey`), revisions, people, projects,
  files, Herald rules and transcripts, commits, repositories, buildables, builds, build plans,
  dashboards, panels, spaces.
- **Pagers left** (#2): build plans by name (`apps/harbormaster/src/web.rs::all_plans()`, then
  `ORDER BY name, id DESC` and `page_list()`); spaces (`system/search_lists.rs`: the spaces the
  viewer sees by ID, "S1" items with the default space's icon, archived ones disabled); the
  bucketed queries with cursors, "Active Audits" (`diffusion/commit_list.rs`) and Differential's
  dashboard, `active` and `action-not-accepted` (`queue.rs::bucket_groups_paged()`): buckets
  over a page of 1,000 objects and PHP's "Buckets Overflowing" warning when the pager shows. The
  dashboard panel's bucketed revisions past a page stay PHP's.
- **Default query with parameters** (#3), people (`people_search.rs`, `search_form.rs::RequestQuery`):
  `/people/?nameLike=…` reads the fields as `buildSavedQueryFromRequest()` (the engine's field
  order, unknown keys ignored), saves the same `search_savedquery` row as PHP (digest key,
  duplicate ignored) and draws the saved query with "Save Query"; the saved queries' pages
  (`/people/query/<key>/`) too. The MFA constraint, dates, fulltext queries, IDs and orders
  Rust doesn't run stay PHP's, checked before writing. Other engines (projects, commits,
  Herald, files, feed) left.
- **Diffusion directory browse with parameters** (#6, `diffusion/phabricator.rs::check_browse()`):
  the parameters PHP's controller doesn't read are ignored; an empty `?grep=` is the search
  form's empty value; a non-empty `grep` (the code search page), `offset` and `lint` stay
  PHP's. `before`, `view` and line ranges are file pages' parameters (file pages are PHP's).
- **Older timeline pages** (#7, `timeline_ajax.rs`, `harbormaster/phabricator.rs`,
  `herald/rule_page.rs::page_at()`, `revision_view/timeline.rs::Page::Newer`): build plans'
  older pages, and `before` cursors for revisions, Herald rules and build plans (the 100
  transactions just newer than the cursor, `setIsQueryOrderReversed()`, with the link to the
  page's oldest when more remain); both cursors at once stay PHP's. Steps' and dashboards'
  older pages left.
- **Scripts**: `page-compare.py --viewer-pages tail` (`TAIL_PAGES`, as alice: the pages
  above); `parity/ajax/long-timelines.json` gains build plan pages and `before` cursors (on a
  copy seeded by `seed-long-timelines.sh`).
- **Checks** on a fresh fab71 from `cebu-20261216.sql`: alice 850 / 10 / 4 and admin 906 / 22 /
  4 (D9115's 4), as before; `COMMON_PAGES` 56 / 20 / 0 → 60 / 16 / 0 (the invalid cursor pages
  of notifications, twice, and dashboards, and `/diffusion/2/browse/master/?x=1`);
  `TAIL_PAGES` 42 / 0 / 0; `show-older.json` 167 / 6 / 0, as before. People's GET writes: the
  rows Rust writes equal PHP's for six parameter sets as alice and as admin (`/people/?mfa=true`
  as admin is PHP's, nothing written by Rust). On a seeded throwaway copy (fab70): 130 extra
  build plans (some disabled or admin-only), lists and cursors 8 / 0 / 0 as alice and admin;
  three spaces (default, admin-only, archived with an HTML name) 6 / 0 / 0 as both; three
  commits raised concerns, the bucketed pages 10 / 0 / 0; 18 saved people queries and their
  pages 19 / 1 / 0 (the 1: the MFA query, PHP's); after
  `seed-long-timelines.sh`, `long-timelines.json` 14 / 1 / 0 as alice and admin (before 6 / 1
  / 0; the 1 left is a cursor of another rule).
- Fallback sites: 3,369 at a095db7466 → 3,380 (common 222 → 226). Broad guards removed ("more
  than a page of build plans", "spaces the viewer can see", "a cursor on a bucketed query"
  twice, "more than a page of commits", "pages of newer transactions") and narrow ones added
  on the newly ported paths (see FALLBACK_AUDIT.md).
- Tests of the touched crates with MySQL (phab-web, phab-app-harbormaster): 730 passed, 0
  failed (styles tests now assert the spaces list, the invalid cursor page, `before` pages and
  the approval queue's 404 for non-administrators). `cargo +nightly fmt --check`, workspace
  clippy `-D warnings` and `test-nginx-routing.sh` (0 failures) are clean.


## 2026-12-21: logged-out viewers (branch `wip/logged-out`)

FALLBACK_AUDIT.md row #4. Mozilla's install is public (`policy.allow-public`): a reader without a
session sees public revisions, files, rules, profiles and the feed. Rust used to send every such
request to PHP ("logged out"). It now draws some of these pages for them, byte for byte, and
sends PHP everything else.

- **The anonymous viewer** (`viewer.rs`): `PublicViewer` is a `WebUser` which may be anonymous.
  Only the pages PHP opens to visitors and Rust draws for them take it. The visitor must be on a
  public install, send a GET or HEAD, and use the Phabricator style. Their `User` has an empty
  PHID, and `User::viewer()` gives the policy layer `Viewer::anonymous()`: `public` objects are
  visible, while `users`, `admin`, projects, users and `no-one` are not. Their CSRF token comes
  from the `csrf.alternate` HMAC of their session token, like PHP's. A request without a
  `phsid` cookie gets a fresh `A/<40 chars>` token, and the answer sets PHP's cookie (five
  years, before the page's other cookies) when Rust served the page. A `421` sets none: PHP
  sets its own. Stale or anonymous cookies are kept, as in PHP. Every other page still takes
  `WebUser`. Error pages still refuse visitors, so a missing or invisible object goes to PHP,
  which shows its login page.
- **The public chrome** (`phui/page.rs`): the application menu, the search, the brand and the
  "Log In" button to `/auth/start/?next=<path>`. It has no notifications, account menu,
  favorites or time zone detection, and four favicons.
- **Pages** (Phabricator style):
  - home `/` and `/home/`: no "Active Revisions" panel, "Edit Menu" or upload target;
  - the feed and its queries, without "Projects" and "Edit Queries...";
  - profiles `/p/…`;
  - revisions `D…`: disabled actions (edit, Subscribe, Mute, Flag, New Changes, relationship
    submenus), no file tree settings or "Add Comment" key, no inline comment URIs. In place of
    the comment form, nothing and a terminated timeline when the visitor can't see the edit
    form (Mozilla's forms are `users`), else "Log In to Comment";
  - files `F…` and Herald rules `H…`: the same actions disabled, "Log In to Comment" for files,
    no "Authored" query in their menus;
  - `/differential/` and "All Revisions".

  The search engines' builtin queries which PHP lists only for users (`getBuiltinQueryNames()`)
  are removed and refused.
- **Left to PHP**:
  - revisions tagged with a secure project the visitor can't see (PHP's login page), or with a
    reviewer they can't see;
  - `/new/`, `?download=true` and revisions with parameters;
  - the other revision queries and revision lists with a restricted handle;
  - projects (policy names, join and watch actions not ported for visitors);
  - Diffusion (its repositories are `users` in the dump), and every page PHP draws only for
    users (`/people/`, settings, notifications, flags, Conduit, ...);
  - all posts and the modern style.
- **Scripts**:
  - `seed-public-install.sh <copy>`: sets `policy.allow-public` and makes the `secure-revision`
    project, the reviewer projects but `webrtc-reviewers`, and R2 public;
  - `page-compare.py --viewer-pages anonymous [A/<token>]`: no session cookie, or an anonymous
    one. Set-Cookie values are normalized to `phsid=<anonymous>`. `ANONYMOUS_PAGES` has 43
    pages.
- **Tests**:
  - `tests/anonymous.rs`: restricted files (`users`, a project, `no-one`, missing) and the pages
    PHP draws only for users are `421`s without a cookie, as are posts, the modern style and a
    private install;
  - `styles.rs` `logged_out_visitors_see_public_objects_only`: the public file drawn with the
    public chrome and PHP's cookie, and the others PHP's;
  - `phab-policy` `logged_out_visitors_of_a_public_install`.

  Policy decisions are in SECURITY_REVIEW.md, "Ajouts du 21 décembre, visiteurs anonymes".
- **Checks** (fresh copies of `cebu-20261216.sql`):
  - Logged-in regression on fab61, without the seed: alice 850 / 10 / 4 and admin
    (`--viewer-pages admin`) 906 / 22 / 4 (D9115's 4), as before; `COMMON_PAGES` 56 / 20 / 0;
    after `seed-long-timelines.sh`, `TIMELINE_PAGES` 3 / 0 / 0 as alice and as admin.
  - Visitors on fab62 after `seed-public-install.sh`: 18 same / 25 PHP's / 0 DIFFERENT, both
    without a cookie and with an anonymous one.
    - Same: `/`, `/home/`, the feed (2), `/p/alice/`, `/p/bob/`, D9113, D9114, D9120, D9130,
      D9140, D9150, D9161, F1, F5, F44, H3, H9.
    - PHP's: D9112 (restricted reviewer), D1 (custom policy) and D50 (`users`), which get the
      login page; `/D9113/new/`, `?id=`; the revision lists (a restricted reviewer); projects;
      F42 (`no-one`); the pages which require a login.
  - Before: every page a visitor reads was PHP's.
- Fallback sites: 3,369 → 3,386 (common 222 → 223): explicit "logged out" guards on the branches
  Rust doesn't draw for visitors.
- Tests of the touched crates with MySQL (phab-web, phab-auth, phab-policy): 849 passed, 0
  failed. `cargo +nightly fmt --check`, workspace clippy `-D warnings` and
  `test-nginx-routing.sh` (0 failures) are clean. No write path changed.

## 2026-12-21: ranking leftovers (branch `wip/ranking-leftovers`)

The last rows of `rust/FALLBACK_AUDIT.md`'s "what real users hit" ranking (from `rust-port`
63ceaf6ce6).

- **Default query with parameters** (#3) for projects, Herald rules, files, the feed and
  Diffusion's commits (`project_search.rs`, `herald/search.rs`, `files/search.rs`,
  `feed_search.rs`, `diffusion/commit_list.rs`, on `search_form.rs::RequestQuery`, which gains
  `parse_with_lists()` for `name[]` arrays, `list_of()` (`getListFromRequest()`), `users()`
  (usernames resolved newest first, `array_unique()` holes 421), `user_tokens()` and
  `save_query_button()`): the request is read as `buildSavedQueryFromRequest()` (every field of
  the engine in `buildSearchFields()` order, ending with `order` and, for commits, `bucket`),
  the same `search_savedquery` row as PHP is saved (digest key, duplicate ignored), and the
  saved query is drawn as "Advanced Search" with its form open, "Save Query" and "Edit Query".
  The saved queries' pages (`/<app>/query/<key>/`) are Rust's too; the keys `advanced` and
  `edit` are never looked up as saved queries (people too). Herald filters in memory
  (`active`, `disabled`, `oldest`); commits gain `ListQuery::Saved` (authors, auditors,
  statuses with the legacy digits, repositories, unreachable, permanent, four orders). Left to
  PHP: fulltext queries, the relevance order, dates, IDs and PHIDs, spaces, project depths,
  parents and ancestors, responsible users, subscribers, commit identifiers and ancestors,
  function tokens other than `viewer()`, limits; before writing when the request tells, else
  after a write identical to PHP's (PHP then ignores the duplicate).
- **Older timeline pages** (#7): build steps (`harbormaster/phabricator.rs::step_older_events()`,
  HTTP steps), dashboards and panels (`dashboards/phui_pages.rs::older_events()`) and files
  (`files/page.rs::older_events()`) in `/transactions/showolder/`; and file pages with more
  than 100 transactions (`PhuiTimeline::render_quoted()`: the link carries the comment form's
  quote target and `F<id>`, as `setQuoteTargetID()`/`setQuoteRef()`).
- **Medium list and common review** (#3, #4 of the task): not reached; the medium sites are
  almost all Ajax/workflow variants of dialogs (FALLBACK_AUDIT.md, "What's left and why").
- **Scripts**: `page-compare.py --viewer-pages leftovers` (`LEFTOVER_PAGES`: 39 default URLs,
  their 32 saved pages, `advanced`, `edit` and an unknown key per engine);
  `seed-long-timelines.sh` also gives build step 1, dashboard 1, panel W1 and the first renamed
  file 120 renames (the last two need `seed-dev-dashboards.php` and `seed-dev-file-edits.py`);
  `parity/ajax/long-timelines.json` gains 11 scenarios.
- **Checks** on a fresh fab71 from `cebu-20261216.sql` (deployed 17f8936985): alice 850 / 10 /
  4 and admin (`--viewer-pages admin`) 906 / 22 / 4, as before; `COMMON_PAGES` 60 / 16 / 0 and
  `TAIL_PAGES` 42 / 0 / 0, as before; `show-older.json` 167 / 6 / 0, as before;
  `LEFTOVER_PAGES` 69 / 20 / 0 as alice and as admin (at `rust-port` every default page with
  parameters and every saved page of these engines was PHP's; the 20: six parameter sets Rust
  doesn't run and four of their saved pages, `advanced` and `edit`). GET writes row for row
  (each URL: PHP's row, table emptied, Rust's row): 33 same / 6 PHP's / 0 different, as alice
  and as admin. On a seeded throwaway copy (fab70): `long-timelines.json` 14 / 1 / 0 → 24 / 2 /
  0 as alice and admin (the 2: cursors of another object); step 1, dashboard 1, W1 and the
  long file's source and hexdump pages the same.
- Tests of the touched crates with MySQL (phab-web, phab-app-project, phab-app-diffusion): 578
  passed, 0 failed. `cargo +nightly fmt --check`, workspace clippy `-D warnings` and
  `test-nginx-routing.sh` (0 failures) are clean.
- Fallback sites: 3,380 → 3,446 (common 226 → 260, medium 116 → 117); see FALLBACK_AUDIT.md.

## 2026-12-22: logged-out viewers, continued (branch `wip/logged-out-2`)

FALLBACK_AUDIT.md row #4, after `wip/logged-out`. More of what a visitor of a public install
(`policy.allow-public`) reads is drawn by Rust, byte for byte, in the Phabricator style:

- **Diffusion**: `/diffusion/` and its builtin queries; a repository's home, `browse`,
  `history`, `branches` and `tags`; commit pages (`r<CALLSIGN><hash>`, `R<n>:<hash>`) with
  "Edit Commit", "Edit Related Objects..." and "Edit Revisions" disabled, no "Configure Editor"
  link, and "Log In to Comment" (or nothing) in place of the comment form; `/diffusion/commit/`
  with "All Commits". Every other action of Diffusion's dispatcher, the branch switcher's Ajax
  and the modern style stay PHP's.
- **Projects**: `/project/`, "Active" and "All" ("Create Project" to PHP's `nocreate` dialog;
  "Joined" and "Watching" are PHP's 404), profiles (`/project/profile/`, `/project/view/`,
  `/tag/`) and manage pages, with the policies "Public" and "All Users".
- **The login page** (when Rust login is on): for an object the visitor can't see (a policy
  exception: the resources the controller required, no `next_uri` cookie), and for `/settings/`
  and `/notification/`, which PHP shows only to users (`next_uri` is the path). `/people/`,
  `/flag/` and `/conduit/` stay PHP's unless their application is hidden.
- **Revision lists**: reviewers the visitor can't see as PHP's restricted handles, so
  `/differential/` and "All Revisions" are Rust's; no "Export Data" for visitors on any list.

Stays PHP's: revision pages with a restricted reviewer (D9112), `/D…/new/` and `?id=`, saved
queries and queries with parameters, `/people/` (the "Browse User Directory" capability isn't
ported), Diffusion's other views.

Evidence. Before the merge of `rust-port` 7d4d9a0e87 (fresh copies of a dump made after `/tmp`
was emptied by a reboot): anonymous probe 18 / 25 / 0 before, 34 / 9 / 0 after on the same 43
pages; 49 / 12 / 0 on the 61 pages of the extended list, with no cookie, an `A/` cookie and an
encoded `A%2F` cookie; 67 / 11 / 0 with `--imported` (R2's history imported). After the merge,
on a fresh copy: alice 850 / 10 / 4, admin 906 / 22 / 4 (D9115's 4), common 60 / 16 / 0, tail
42 / 0 / 0, leftovers 69 / 20 / 0 as alice and 68 / 21 / 0 as admin (`/feed/?userPHIDs=viewer()`
fell back on "setup issues PHP hasn't recorded", unrelated to visitors), timelines 3 / 0 / 0 as
both; then, on the same copy made public after `seed-long-timelines.sh`, anonymous 47 / 14 / 0
with each cookie: `/` and `/home/` fall back on "an overheated feed query" because the seeded
comments on D2 fill the feed with stories a visitor can't see (PHP draws the page). Full
parity run on two fresh copies (fab60, fab61): writes 1126 / 1 / 0 (1127), web-writes 1897 / 39 / 0
(1936), verdicts == scenarios, as at `rust-port`. Workspace
tests 2162 passed / 0 failed. Fallback sites 3,463 at `rust-port` 7d4d9a0e87 → 3,473 (common
261 → 261).

## 2026-12-22: image caches (branch `wip/image-cache`)

Row #8 of `rust/FALLBACK_AUDIT.md`'s ranking, "Profile images and favicons PHP must cache" (from
`rust-port` cdf54741b4).

- **Profile image cache rows** (`phab-web/src/profile_images.rs`): when the `user_cache` row of
  a picture is missing or stale, Rust computes the URI as before (a custom picture, a default
  avatar of version `v1`, PHP's default image when the file is gone) and now writes the row as
  `PhabricatorUserProfileImageCacheType` / `fillUserCaches()` do: `cacheIndex`
  `digestForIndex('user.profile.image.uri.v1')`, `cacheData` `<version>,<uri>` (the version from
  the CDN URI, `cluster.instance` and the image PHID), `cacheType` `user.profile`,
  `INSERT … ON DUPLICATE KEY UPDATE`, nothing on a read-only install. A page writes the rows of
  the pictures it draws in one statement. `user.whoami` and `user.query` do the same through
  `phab_app_people::profile_image::ProfileImages` (implemented by `phab_web::ProfileImageUris`
  and injected by `phab-server`, as `phab-app-people` can't depend on `phab-app-files`), and only
  write when the call may write (not in shadow traffic).
- **Favicon cache rows** (`phui::page::favicon_uris()`, shared by every page and
  `/favicon.ico`): a favicon missing from `cache_general` (the general cache collects the rows
  after 30 days; PHP, which reads APC first, writes them again only from a PHP-FPM which just
  started, so every page fell back until then) is found as PHP's `PhabricatorFaviconRef` finds
  it: the template builtin of the closest size (larger preferred), its stored transform, the
  transform's view URI; the misses are written as `PhabricatorKeyValueDatabaseCache::setKeys()`
  writes them (`raw`, `cacheCreated` now, no expiry). If one favicon misses its template or its
  transform, nothing is written and the page is PHP's.
- **Left to PHP, and why**: avatars PHP composes (`PhabricatorFilesComposeAvatarBuiltinFile`) and
  favicons it draws (`imagecopyresampled`): the PNGs are GD's (libpng, zlib 1.4 of Alpine 3.23,
  PHP 8.4's bundled GD), which Rust can't reproduce byte for byte (and unsafe code, needed to call
  the system zlib, is forbidden in the workspace); moreover the avatar's glyph pack comes from
  `FileFinder`'s listing of `resources/builtin/alphanumeric/` in the file system's order: on the
  dev copy, 62 of the 92 users' stored avatars are of another pack than the copy's PHP picks now
  (the 30 others matched byte for byte). Also PHP's: templates PHP must create, custom
  `ui.favicons`, the viewer's stale row on a page which doesn't draw their picture first (PHP
  shows the stale value), and the rows of user handles PHP loads without drawing their pictures
  (PHP's handle query always fills them; the value is the same whenever either side writes it).
- **Scripts**: `write-parity.py` and `web-write-parity.py` compare the cache tables a corpus
  names in `compare` (`<db.table>:<text>` keeps only the rows containing the text; cache row IDs
  are left out) and reload PHP-FPM around scenarios with `"reload_php": true` (empty APC, as on a
  PHP-FPM which just started, and nothing left in APC after the restore). New corpora:
  `parity/web-writes/image-cache.json` (12 scenarios as admin), `image-cache-alice.json` (3) and
  `parity/writes/image-cache.json` (5).
- `dashboard_edit`'s test deletes the form items' transactions through a subquery: MySQL 5.7
  sometimes refuses the aliased multi-table `DELETE` without a default database (1046).
- **Checks** (deployed 8d6c4a3d46, docs since): full `parity-all.sh` on two fresh copies (fab66,
  fab67) from `cebu-20261216.sql`: writes 1126 / 1 / 0 (1127 scenarios: 1122 / 0 / 0 before, plus
  `image-cache` 4 / 1), web-writes 1897 / 39 / 0 (1936: 1885 / 36 / 0 before, plus `image-cache`
  9 / 3 and `image-cache-alice` 3 / 0), verdicts == scenarios. page-compare on a fresh fab68: alice
  850 / 10 / 4, admin 906 / 22 / 4 (D9115's 4), common 60 / 16 / 0, tail 42 / 0 / 0, leftovers
  69 / 20 / 0 as alice and as admin, timelines (after `seed-long-timelines.sh`) 3 / 0 / 0 as
  alice and as admin. Workspace tests with MySQL 2161 passed / 0 failed, nginx routing ok, fmt
  and clippy clean.

## 2026-12-22: common tail (branch `wip/common-tail`)

The "common" fallback sites of `rust/FALLBACK_AUDIT.md` (from `rust-port` 7d4d9a0e87), by
production frequency: Differential's lists first, then people, Diffusion, projects, Herald, files
and the feed.

- **Named and pinned saved queries** (`search_page.rs`, the seven engines whose saved queries
  Rust runs: Differential, people, projects, Herald, files, the feed, commits): a query the viewer
  named is drawn as PHP draws it (`Query: <name>` and its crumb, the form hidden, no "Save Query",
  its navigation item selected); the default page follows `getDefaultQueryKey()`
  (`search_namedqueryconfig` pins, personal before global, else the first enabled query) to a
  builtin or to the viewer's saved query; pins no longer send the pages with parameters or the
  saved pages to PHP; the "Saved Queries" page lists `loadAllNamedQueries()` (personal and global
  groups, Delete/Disable/Enable, Edit/Builtin, the default's pin). A default page with no object
  at all is PHP's new user view, and stays PHP's.
- **Differential's saved parameters** (`revision_queries.rs`, `phab_app_differential::search`):
  required-action buckets with the evaluated responsible users (`queue::evaluated_responsibles()`,
  pages of 1,000; none is PHP's exception, left to PHP), creation dates (epochs and `YYYY-MM-DD`
  at midnight in the viewer's time zone, as `parseDateTime()`; texts only `strtotime()` reads stay
  PHP's, checked before the default page writes) and fulltext `query`.
- **The revision page with parameters** it doesn't read (plain names and values, each once): the
  same page, kept in the download link.
- **Diffusion's offset pagers**: tags, branches and directories past 100 entries, and `?offset=`
  (`PHUIPagerView` in the box); other parameters with an offset stay PHP's.
- **Scripts and corpora**: `parity/web-writes/named-queries.json` and `-alice.json` (45 GET pages
  each, with their `search_named*` and `search_savedquery` rows), `saved-query-parameters.json`
  and `-alice.json` (13 each); `page-compare.py`'s `COMMON_PAGES` gains three revision pages with
  parameters and `--viewer-pages refs` (after `seed-wide-refs.sh`, which gives R2 120 tags, 110
  branches and a 130-file directory) Diffusion's long lists.
- **Left to PHP, and why**: relative or loose dates (`strtotime()`), IDs and PHIDs, spaces,
  function tokens other than `viewer()`, the relevance order, buckets without responsible users;
  named defaults of engines whose saved pages Rust doesn't draw (repositories, identities,
  Harbormaster, dashboards...); the advanced search of a named query; the new user view; the
  repository home page's pager.
- Fallback sites: 3,463 → 3,456 (common 261 → 249: saved queries 99 → 87 web).
- **Checks** (deployed 72ae5c8257, tests and docs since): full `parity-all.sh` on two fresh copies
  (fab71, fab72) from `cebu-20261216.sql`: writes 1126 / 1 / 0 (1127 scenarios, as before),
  web-writes 2003 / 49 / 0 (2052: 1897 / 39 / 0 before, plus `named-queries` and
  `named-queries-alice` 44 / 1 each, `saved-query-parameters` and `-alice` 9 / 4 each), verdicts
  == scenarios. page-compare on a fresh fab73: alice 850 / 10 / 4, admin 906 / 22 / 4 (D9115's
  4), common 63 / 16 / 0 (the three new revision pages the same), tail 42 / 0 / 0, leftovers 69 /
  20 / 0 as alice and as admin, timelines (after `seed-long-timelines.sh`) 3 / 0 / 0 as alice and
  admin, then refs (after `seed-wide-refs.sh`) 9 / 0 / 0. Workspace tests with MySQL 2162 passed
  / 0 failed (three tests of removed fallbacks updated), nginx routing ok, fmt and clippy clean.

## 2026-12-22 (Conduit queries)

Branch `wip/conduit-queries`, from `rust-port` faf9f5ce9b (merged with 3c2ece3bca): the common and
medium Conduit fallback sites of the `*.search` methods Rust answers (Differential's revisions,
diffs and changesets, Diffusion's repositories and commits, `internal.commit.search`, projects,
users, files, portals and the seven Harbormaster searches), each step committed and compared on
fab60:

- **Saved and builtin queries** (`queryKey`, `phab_conduit::search::SavedQuery`):
  `buildConduitResponse()`'s cases. Builtin keys are each engine's `buildSavedQueryFromBuiltin()`
  for the viewer (`SAVED_FIELDS` and `builtin()` in each crate, from PHP's own engines); other keys
  load their `search_savedquery` row (whatever its engine, as `PhabricatorSavedQueryQuery`; a key
  nobody saved is PHP's exception). Saved parameters merge under the request's constraints, by
  field key, empty ones skipped; `viewer()` in user fields, Differential's `open()` and `closed()`
  (also in requests now), projects' and repositories' saved `status`; the saved `order` if it is a
  builtin order, else the first builtin order; a saved limit. `query.queryKey` echoes the key.
- **Orders** (`phab_conduit::search::Orders`): keys and aliases, order vectors with
  `setOrderVector()`'s errors, matched against the builtin orders' vectors once the Ferret columns
  are dropped (no fulltext constraint), so the relevance order pages like its other columns.
  Without an order, the first builtin order: `harbormaster.buildplan.search` is by name, as PHP
  (Rust answered newest first).
- **Cursors** (`phab_conduit::pager`, `CURSOR_ID_CONDITION`): read as `qsprintf()`'s `%Ld`, then
  `intval()`: non-numeric cursors (`abc`, but also `2abc` and `3x`, which Rust read as numbers) are
  PHP's `Expected a numeric scalar or null for %Ld conversion. Query: <alias>.id IN (%Ld)`; ` 3`
  and `1e1` are IDs. Cursors on revisions and top-level projects the viewer can't see are PHP's
  policy exceptions (`phab_conduit::edit::opaque_policy_explanation()`, moved from the diff search),
  and `edge.search`'s invalid cursors PHP's cursor exception.
- **Corpora and scripts**: `parity/search-queries.json` (582 read scenarios: builtin keys, unknown
  and empty keys, orders, vectors, odd cursors, `edge.search` cursors), `parity/writes/
  search-queries.json` and `-alice.json` (38 each: `search_savedquery` rows of every engine);
  `write-parity.py` compares the `result` of scenarios with `"result": true`.
- **Left to PHP, and why**: saved dates (`strtotime()` texts), saved queries of another engine,
  saved limits of 65,535 and more without a request limit, saved `mfa` and the saved constraints
  Rust doesn't run from requests either (Diffusion's `responsible` and `auditors`: the `active`
  and `audited` builtins), order vectors which are no builtin order's (`["-name"]`,
  `["status", "id"]`), the relevance order of fulltext queries (Ferret ranking),
  `internal.commit.search` with a saved key, cursors on objects hidden by a parent project, a space
  or other queries' policies.
- Fallback sites: 3,466 → 3,478 (Conduit 1,033 → 1,045: the broad guards "saved or builtin
  queries", "saved revision queries", "order vectors" and the cursor checks are replaced by the
  narrow cases above).
- **Checks** (deployed after merging `rust-port` 3c2ece3bca, docs since): full `parity-all.sh` on
  two fresh copies (fab61, fab62) from `cebu-20261216.sql`: writes 1194 / 9 / 0 (1203 scenarios:
  1126 / 1 / 0 before, plus `search-queries` and `search-queries-alice` 34 / 4 each), web-writes
  2003 / 49 / 0 (2052, as before), verdicts == scenarios. page-compare on a fresh fab63: alice
  850 / 10 / 4, admin (`--viewer-pages admin`) 906 / 22 / 4 (D9115's 4), as before.
  `phab-replay` of `parity/search-queries.json` as admin and alice: 558 ok, 24 PHP's, 0
  different each; the other read corpora 1554 ok, 0 different. Workspace tests with MySQL 2169
  passed / 0 failed (the tests of removed fallbacks updated), nginx routing ok, fmt and clippy
  clean.

## 2026-12-22: workflows (branch `wip/workflows`)

Row #5 of `rust/FALLBACK_AUDIT.md` ("Ajax / workflow", 104 web sites, medium), from `rust-port`
3c2ece3bca. JX.Workflow always posts (`__wflow__`, `__ajax__`, `__metablock__`, the CSRF token in a
header), so the `?__ajax__` guards of GET pages and the workflow requests to plain form pages are
only reached by hand; probed as alice on a copy, four dialogs real pages open were PHP's.

- **Dialogs**: the upload dialog of remarkup areas (`files/upload.rs`: `PHUIFormFileControl`,
  `Control::FileUpload`, and its post without a file: "You must choose a file to upload."); the
  time zone dialog and its posts in a workflow (`settings/menus.rs`); the commit close details in
  Ajax (`revision_pages.rs`); the custom policy dialog opened from a policy control
  (`policy_edit.rs`, `select:custom`).
- **Refusals**: workflow requests of transaction, policy, edit engine, flag and subscriber dialogs
  about objects which don't exist get PHP's 404 page (status 404, as PHP's `Aphront404Response`
  stays a page in Ajax); policy exceptions in a workflow stay PHP's.
- **`AphrontAjaxResponse`** bodies of `diffusion::ajax_response()` (quotes, empty inline answers,
  dashboard moves) with `json_encode()`'s escapes (`phab_conduit::json::encode`).
- **The inline comment editor** (`inline_edit.rs`, the busiest workflow request): `new`, `reply`
  (and the operations PHP doesn't know) and `edit` on revisions, answered with
  `PHUIDiffInlineCommentEditView` in its row scaffold (Diffusion's renderer, now shared), the
  suggestion table of comments with a context (new files and other one-hunk changesets from the
  first lines: computed as PHP does, PHP's cache of it not written, as `save` already did), and
  the rows PHP writes (the comment saved deleted, then undeleted with its initial state; "Done" as
  a draft on the viewer's own revision; versioned drafts purged; the "has draft" edge). `delete`,
  `cancel`, `done` and `draft` now run on comments with a context too.
- **Left to PHP, and why**: Quicksand (the chat column isn't installed); auth, sessions and tokens
  (by rule); `?__ajax__` on GET pages and workflow requests to form pages (no page sends them);
  policy exception dialogs; the editor of a comment whose context PHP's cache holds (Rust doesn't
  read PHP's serialized contexts); changesets of other revisions and editors without a side.
- New corpora: `parity/ajax/workflow-dialogs.json` (28), `parity/web-writes/workflow-dialogs-alice.json`
  (7) and `differential-inline-new-alice.json` (28); `ajax-compare.py` compares Rust's 404 pages
  too (brand and CSRF masked).
- Fallback sites: 3,466 → 3,477 (broad guards replaced by narrow ones: Ajax / workflow 104 → 104,
  not ported 363 → 368).
- **Checks** (release build of `ed8a6dc0a6`'s tree with the `load_for_edit` change, tests and docs
  since): full `parity-all.sh` on two fresh copies (fab81, fab82) from `cebu-20261216.sql`: writes
  1126 / 1 / 0 (1127 scenarios, as before), web-writes 2035 / 52 / 0 (2087: 2003 / 49 / 0 before,
  plus `workflow-dialogs-alice` 7 / 0 and `differential-inline-new-alice` 25 / 3), verdicts ==
  scenarios. page-compare on a fresh fab83: alice 850 / 10 / 4, admin 906 / 22 / 4 (D9115's 4),
  common 63 / 16 / 0, tail 42 / 0 / 0, leftovers 69 / 20 / 0 as alice and as admin. Ajax corpora
  on fab83 (all but `dashboard-panels`, as alice and admin): 4916 / 280 / 2, the 2 in
  `remarkup-previews` as alice on the copy's first run (38 / 6 / 0 on the rerun, as seen before
  this branch); `workflow-dialogs` 28 / 0 / 0 as both. Workspace tests with MySQL 2164 passed / 0
  failed (five tests of removed fallbacks updated), nginx routing ok, fmt and clippy clean.

## 2026-12-22 (real data)

Branch `wip/real-data`, from `rust-port` a0654344f4: which fallbacks the Mozilla sample
(`cebu-20261216.sql`) triggers, ranked by pages, and the top ones ported.

- **`scripts/fallback-sweep.py`**: on a parity copy, every object Rust draws in the Phabricator
  style (revisions with each `?id=`, `?vs=` and `/new/`, diffs, every changeset, commits,
  people, projects, files, Herald rules and transcripts, repositories, buildables, transaction
  details, comment histories, feed stories, the lists) asked of Rust directly from the copy's
  nginx container (GET only) as alice, admin, emilio and valentin, or `anonymous` on a public
  copy; `--cold-caches` empties the caches PHP fills. Ranked table in `FALLBACK_AUDIT.md`
  ("What real data hits").
- **Line maps** (`revision_view/adjust.rs`): `DifferentialLineAdjustmentMap::loadMaps()`, maps
  built from the hunks or re-diffed (`phab_diff::realign`) and cached as PHP caches them
  (`diffadjust.v1`, deflated as `maybeDeflateData()`); the 329 rows of a cold copy byte for byte
  PHP's. Cold caches: 342 → 54 URLs falling back.
- **Comments on the new side of a deleted file**: PHP's `TypeError` page on the standalone
  changeset (12 changesets).
- **Project policies** that are projects the viewer sees (BMO security groups: profile and
  members pages, "Joinable By"), the description on the Manage page.
- **Logged-out visitors**: revisions with `?id=`, `?vs=` and `/D{id}/new/` ("Log In to Comment"
  with `getRequestURI()`); Rust draws 636 of 2,916 URLs for a visitor (454 before).
- Warm caches, four viewers: 55 URLs (167 requests) fell back, 36 (109) now: project
  timelines with creation-time policy/icon/color transactions (15), Mercurial commits (PHP fails
  too), seeded commits, `/people/logs/` and `/transactions/editengine/`, a removed comment,
  `/settings/`, `/diffusion/2/history/`.
- page-compare lists `--viewer-pages realdata` (306 pages, as admin) and `realdata-anonymous`
  (182, on a public copy).
- Shared files touched: `error_pages.rs` (`RaisedOnPage`: unhandled-exception pages drawn on a
  GET skip the CSRF check), `phui/comment.rs` (`login_to_comment()` encodes `next` with
  `rawurlencode()`), `changeset_view.rs`, `changeset_inlines.rs`, `revision_view/mod.rs`,
  `revision.rs`, `project_profile.rs`, `project_manage_page.rs`, `tests/styles.rs`.
- **Checks** (release build of 154386fbca's code): full `parity-all.sh` on two fresh copies
  (fab62, fab63): writes 1194 / 9 / 0 (1203), web-writes 2003 / 49 / 0 (2052), as before.
  page-compare on a fresh fab64: alice 850 / 10 / 4, admin 908 / 20 / 4 (906 / 22 / 4 before),
  common 63 / 16 / 0, `--imported` 855 / 22 / 4, `realdata` (as admin) 302 / 0 / 4, then
  public: `realdata-anonymous` 177 / 0 / 5; every DIFFERENT is D9115's. Workspace tests with
  MySQL 2173 passed / 0 failed, nginx routing ok, fmt and clippy clean.

## 2026-12-22 (logged-out visitors, project timelines)

Branch `wip/logged-out-3`, from `rust-port` 1450c756b8: what a logged-out visitor of a public
install sends to PHP, by `scripts/fallback-sweep.py --viewers anonymous`, and the project
timelines real data has.

- **Users-only controllers** (`shouldAllowPublic()` false, checked one by one): the `UsersOnly`
  extractor gives PHP's login page (with `next_uri`) before anything loads: feed stories,
  people's revisions, commits and activity logs, Herald transcripts, project members, revision
  affected paths, `/mail/`, Diffusion identities and manage pages.
- **Visitor pages**: standalone changesets (page only: the Ajax answers write view state),
  diffs, revision inline lists, project Manage and subproject pages, `/file/info/` (an
  absolute `Location`, as PHP, for users too; files attached to visible objects are visible to
  visitors, `hasAutomaticCapability()`), the login page for a diff the visitor can't see, the
  user directory's "Browse User Directory" capability (`people.browse`), "Restricted Project"
  reviewers with PHP's hovercard (D9112, D9125). The subprojects page's "Create Subproject"
  action is disabled again when the viewer can't edit (a struct update overrode it).
- **Project timelines** (`project_manage_page.rs`): creation, icon, color, policies (global, and
  projects the viewer sees; at creation and changed) and member and watcher edges, grouped as
  `groupDisplayTransactions()` groups them, titles before events as `buildEvents()` renders.
- Visitor: Rust draws 2,829 of 2,918 URLs (636 of 2,916 before); what stays PHP's: PHP's 404 and
  500 pages for visitors (65 changesets and diffs), the application lists visitors open (13),
  comment histories and buildables (4), the seeded commits (7). Warm, four viewers: 36 URLs (109
  requests) → 21 (76).
- page-compare: `realdata-anonymous` gains the branch's 104 visitor pages (`VISITOR_PAGES`).
- Shared files touched: `viewer.rs` (`UsersOnly`), `changeset_inlines.rs`, `revision_view/mod.rs`
  (restricted handles), `apps/files` (`File::subject`), `apps/differential/diff_search.rs`,
  `apps/harbormaster/web.rs` (`TransactionTable::Project`), `project_manage.rs` (helpers made
  `pub(crate)`), `scripts/page-compare.py` (the `next_uri` cookie's time normalized).
- Checks: `parity-all.sh` on two fresh copies (fab62, fab63): writes 1194 / 9 / 0 (1203),
  web-writes 2035 / 52 / 0 (2087), as before. page-compare on a fresh fab64: alice 851 / 9 / 4
  (850 / 10 / 4 before), admin 911 / 17 / 4 (908 / 20 / 4), common 63 / 16 / 0, `realdata` 302 /
  0 / 4, then public: `anonymous` 55 / 6 / 0 (49 / 12 / 0), `realdata-anonymous` 281 / 0 / 5
  (177 / 0 / 5, plus the 104 new pages); every DIFFERENT is D9115's. Workspace tests with MySQL
  2174 passed / 0 failed, nginx routing ok, fmt and clippy clean.

## 2026-12-23 (sweep tail)

Branch `wip/sweep-tail`, from `rust-port` 01cb4112a4: what `fallback-sweep.py` still found for
logged-in viewers, then the URLs real users reach which the sweep didn't ask.

- **First sweep** (36 URLs, 109 requests, warm and cold alike): `/people/logs/` (the search
  engine's list for administrators), `/transactions/editengine/`, the administrators'
  `/settings/` (global default settings 421), emptied comments in comment histories ("This
  comment has been deleted.", PHP's 400 for removed versions) and Diffusion histories with
  commits not imported ("Discovering…") in the Phabricator style. 36 → 31 URLs; what is left is
  project timelines (`wip/logged-out-3`'s), Mercurial commits (PHP fails too) and the seeded
  commits.
- **Widened census** (`fallback-sweep.py`): comparisons, raw files, branch and path histories and
  listings, the working copy's commits and their changes, the four views of each object's latest
  Herald transcript, activity logs and user management pages, the lists profiles link. 5,697
  URLs; 2,100 of the 2,779 new ones fell back, 1,767 now (52 without the raw files, which PHP
  stores before redirecting).
- **Ported from it**: the standalone page of comparisons (`?ref=<id>/<vs>`, the ephemeral
  comparison changeset, 200 / 200 same), indexed list parameters of the revision list (the
  review queue links of profiles; unusual indexes and mixed lists 421, four web-write
  scenarios), activity log entries, and "Commit Still Parsing" (with PHP's 404 for a commit Git
  doesn't know).
- Left to PHP: raw files and `?diff=1` (PHP writes a file), Herald's transactions view of project
  transcripts, Diffusion files (document engines) and files at a commit, `/{repo}/change/` in the
  Phabricator style, the seeded commits. Ranked tables in `FALLBACK_AUDIT.md` ("The sweep's tail
  and the widened census").
- page-compare's `realdata` list gains the ported URLs (359 pages).
- Shared files touched: `changeset_view.rs`, `revision_view/contents.rs` (`ListSource::Standalone`
  of a comparison), `revision_view/timeline.rs`, `transactions.rs`, `revision_queries.rs`,
  `diffusion/history_page.rs`, `diffusion/commit_page.rs`, `edit_engines/mod.rs`,
  `people_logs.rs`, `settings/`, `tests/styles.rs`.
- **Checks** (release build of e197165ee0's code): full `parity-all.sh` on two fresh copies
  (fab82, fab83): writes 1194 / 9 / 0 (1203), web-writes 2037 / 54 / 0 (2091: the four new
  scenarios, two same and two left to PHP), verdicts == scenarios. page-compare on a fresh fab84:
  alice 853 / 7 / 4 (850 / 10 / 4 before), admin 912 / 16 / 4 (908 / 20 / 4), common 64 / 15 / 0
  (63 / 16 / 0), `realdata` (as admin) 355 / 0 / 4 of 359 (302 / 0 / 4 of 306); every DIFFERENT
  is D9115's. Sweeps on fresh copies: fab80 warm, fab81 `--cold-caches`, the same tables.
  Workspace tests with MySQL 2176 passed / 0 failed, nginx routing ok, fmt and clippy clean.

## 2026-12-23 (raw files)

Branch `wip/raw-files`, from `rust-port` 5cf1077952: the biggest family of the widened census,
the raw files of changesets (`/differential/changeset/?view=old|new`, 1,715 URLs, 6,720
requests) and the raw diffs of commits (`?diff=1`, 5 URLs).

- **What PHP writes on these `GET`s**: a changeset's side rebuilt from its hunks becomes a
  temporary file (`newFromFileData()`: the path as its name, `text/plain`, 24 hours, view policy
  "no one", no author, not an explicit upload; a `file_storageblob` row, or the storage of a file
  with the same content hash), queued for indexing, attached to the diff, and the changeset is
  saved with the file's PHID in its metadata (`raw:new:phid` / `raw:old:phid`; `save()` encodes
  the serialized columns again, sets `dateModified` and gives a PHID to a changeset without one);
  a stored file the viewer sees is redirected to without writing. A commit's raw diff is
  `diffusion.rawdiffquery`'s file (48 hours, attached to the repository). Both redirect to the
  file's data URI. Rust now does the same (`raw_file.rs`, `diffusion/mod.rs`
  `Context::raw_diff()`, `diffusion/commit.rs`), row for row, for users and for logged-out
  visitors of a public install (PHP writes the same for them), on
  `/diffusion/<x>/commit/<hash>/?diff=`, `/R<id>:<hash>?diff=` and `/r<CALLSIGN><hash>?diff=` too.
- **Files attached to diffs** are visible to whoever sees the diff in every file query Rust runs
  (`DifferentialDiffQuery`): the raw files PHP and Rust store had sent `/file/query/all/` to PHP.
- Left to PHP before writing: viewers who can't see Files, unknown views, stored files attached
  to objects Rust doesn't check, unusual metadata, read-only installs, what `newFromFileData()`
  and `diffusion.rawdiffquery` leave to PHP, raw diffs through non-canonical URIs, Mercurial.
- **Parity**: `parity/web-writes/raw-files.json` (admin) and `raw-files-alice.json` (alice); the
  new file's secret key and PHID in `Location`, and the expiry in the name of a revision's raw
  diff, are normalized (`web-write-parity.py`, `write-parity.py`).
  `parity/web-writes-public/raw-files-anonymous.json` for a copy made public
  (`seed-public-install.sh`): 5 same, 1 left to PHP.
- Shared files touched: `changeset_view.rs`, `raw_diff.rs`, `diffusion/mod.rs`,
  `diffusion/commit.rs`, `apps/files/src/search.rs`, `tests/changeset_pages.rs`,
  `tests/diffusion.rs`, `scripts/web-write-parity.py`, `scripts/write-parity.py`.
- **Census** (`fallback-sweep.py`, default viewers, fresh copies): raw files 1,715 URLs / 6,720
  requests → 0, `?diff=1` 5 / 20 → 0 (6,740 redirects, 148 404s of hidden diffs); every reason
  1,783 URLs / 6,992 requests → 63 / 252.
- **Checks** (release build of 6c94549f46's code): full `parity-all.sh` on two fresh copies
  (fab62, fab63): writes 1194 / 9 / 0 (1203), web-writes 2070 / 56 / 0 (2126: the 35 new
  scenarios, 33 same and 2 left to PHP by design), verdicts == scenarios. page-compare on a fresh
  fab64: alice 854 / 6 / 4 (853 / 7 / 4 before), admin 915 / 13 / 4 (912 / 16 / 4), common
  64 / 15 / 0, `realdata` (as admin) 355 / 0 / 4; every DIFFERENT is D9115's.
  Workspace tests with MySQL 2177 passed / 0 failed (`styles.rs`'s raw diff case updated after
  the first run), nginx routing ok, fmt and clippy clean.

## 2026-12-23 (Diffusion files)

Branch `wip/diffusion-files`, from `rust-port` 5cf1077952: Diffusion's files and the change of a
path, in the Phabricator style.

- **Files** (`diffusion/file_page.rs`, `DiffusionBrowseController::browseFile()`), at a branch tip
  or at a commit (`<path>;<commit>`): the file stored as `diffusion.filecontentquery` stores it (a
  temporary file, 48 hours, viewable by no one, attached to the repository; `file_future::prepare`
  and `write`, every decision made before the write so a `421` stores nothing), in the view of the
  document engine the request picks: the engines of `/F<id>` moved to `files/engines.rs` and
  shared (source with Pygments, blame placeholders, symbol metadata, `$<lines>`, `?highlight=`;
  image; hexdump; void), plus the PDF engine's link, JSON formatted as `PhutilJSON` formats it and
  Remarkup PHP has cached. The header (path links, search, commit and branch tags), "Last Change"
  and "Raw File", the `follow` and `renamed` notices, the too-large box and the open revisions;
  `?view=raw` stores the whole file and redirects to it. Logged-out visitors of public
  repositories too.
- **`change/`** (`diffusion/change_page.rs`, `DiffusionChangeController`): the effective commit's
  header with the repository's policy, and `DifferentialChangesetListView` of the one ephemeral
  changeset (`ListSource::Change`: no IDs, raw files in Diffusion, "View History" and "Browse
  Content"); its content is `diff/`'s. Visitors too.
- Sweep (`fallback-sweep.py` now asks every file at each branch tip, paths encoded as
  `generateURI()` writes them): Diffusion on a fresh copy, 80 URLs, 35 → 17 fall back (the rest:
  Mercurial, `?diff=1`, the seeded commits, a deleted file at its deleting commit). Tables in
  `FALLBACK_AUDIT.md` ("Diffusion's files and changes").
- Left to PHP: `before`, `lint`, `encode`, text and diffs which aren't UTF-8, coverage, external
  editors, JSON PHP explains with a message or with floats, Remarkup PHP hasn't cached, chunked
  files, query strings on `change/`, paths without a change, Mercurial.
- New: `seed-diffusion-files.sh` (R2's branch `files`, 33 files of every kind), page-compare
  `--viewer-pages diffusion-files` (120 pages; file PHIDs and keys named in order),
  `parity/web-writes/diffusion-files-alice.json` (eight GET scenarios: the rows each page writes);
  `web-write-parity.py` normalizes the keys of new files.
- Shared files touched: `files/{page,mod}.rs`, `phui/source.rs` (`SourceView`: blame cells,
  symbols), `revision_view/contents.rs`, `diffusion/{browse_page,change,mod}.rs`, `raw_diff.rs`,
  `apps/diffusion/src/{file_future,file_content_query}.rs`, `apps/files/src/lib.rs`
  (`File::unwritten`), `tests/styles.rs`.
- **Checks** (release build of the branch): full `parity-all.sh` on two fresh copies (fab83,
  fab84): writes 1194 / 9 / 0 (1203), web-writes 2045 / 54 / 0 (2099: the eight new scenarios
  same), verdicts == scenarios. page-compare on a fresh fab80: alice 854 / 6 / 4 (853 / 7 / 4
  before), admin 915 / 13 / 4 (912 / 16 / 4), common 64 / 15 / 0, `realdata` 355 / 0 / 4, `refs`
  9 / 0 / 0 (after `seed-wide-refs.sh`), `diffusion-files` 116 / 4 / 0 (after
  `seed-diffusion-files.sh`); then public: `anonymous` 56 / 5 / 0 (55 / 6 / 0), `realdata-anonymous`
  281 / 0 / 5, `diffusion-files` as a visitor 91 / 29 / 0; every DIFFERENT is D9115's. Workspace
  tests with MySQL 2180 passed / 0 failed, nginx routing ok, fmt and clippy clean.

## 2026-12-23 (visitors' error pages and lists)

Branch `wip/logged-out-4`, from `rust-port` ce4c8a9e7c: what `wip/logged-out-3` left to PHP for
logged-out visitors of a public install, and the users' tail of the sweep.

- **The visitor's 404 and unhandled exceptions** (`error_pages.rs`): a handler marks the answers
  whose page PHP shows visitors as it shows users (`ShownToVisitors`, checked page by page on a
  public copy); the error middleware then draws them for the visitor, rebuilt as `PublicViewer`
  builds them (the same anonymous session cookie), in the logged-out chrome (`Chrome::
  load_without_controller()`: no `next` on "Log In" for the pages without a controller).
  Marked: standalone changesets, raw files and comparisons (404s and the `TypeError` page),
  diffs, buildables (`/B<id>`, an object the visitor can't see), and the builtin queries of
  logged-in viewers on the revision, file, Herald, dashboard, project, commit and feed engines
  (`search_page.rs` `check_hidden_builtin()`: PHP looks the key up as a saved query, a 404, a
  saved query with the key stays PHP's). Every other 404 of a visitor stays PHP's.
- **The application lists for visitors** (`PublicViewer`, Phabricator style only): Herald,
  Files (no drag-and-drop upload), Harbormaster's buildables and plans, dashboards ("Create
  Dashboard" is the `nocreate/` workflow), applications, Conduit, flags, edit engines; the
  engines are in `LOGGED_OUT_ENGINES` with the builtins PHP hides from visitors.
- **Comment histories**: a visitor gets the login page for a comment on a revision they can't
  see; the history of one they see stays PHP's.
- **Users: the transactions view of project transcripts** (`/herald/transcript/<id>/xactions/`,
  `PhabricatorProjectHeraldAdapter`): the creation transactions titled as
  `PhabricatorProjectTransaction::getTitle()` titles them, the author's link it throws away
  included (`revision_view/timeline.rs` `load_project_titles()`); other transactions 421.
- Not ported: PHP's "This commit no longer exists in the repository" for the seeded commits is a
  notice on the full commit page (unpublished, empty), not a plain page; the visitor's review
  queue links, `/project/?member=` and `/people/manage/<id>/` of the widened census.
- **Sweeps** (`fallback-sweep.py`, fresh copies): visitor 449 URLs → 297 (the 152 of this
  branch's families: 65 changesets and diffs, 64 raw files, 6 comparisons, 13 lists, 2
  histories, 2 buildables); users 63 URLs / 252 requests → 32 / 128.
- page-compare: `realdata-anonymous` gains 163 visitor pages (`VISITOR_PAGES`), `realdata` the 31
  project transcripts.
- Shared files touched: `viewer.rs` (`WebUser::public_from()`), `error_pages.rs`, `phui/page.rs`,
  `search_page.rs`, `changeset_view.rs`, `diff_page.rs`, `revision.rs` (`/B<id>` for visitors),
  `revision_list.rs`, `queue.rs`, `projects.rs`, `feed.rs`, `transactions.rs`,
  `revision_view/timeline.rs`, `herald/`, `files/`, `harbormaster/`, `dashboards/`, `system/`,
  `edit_engines/mod.rs`, `flags.rs`, `diffusion/commit_list.rs`, `tests/styles.rs`,
  `scripts/page-compare.py`.
- Checks: `parity-all.sh` on fresh fab60 and fab61: writes 1194 / 9 / 0 of 1203, web-writes
  2070 / 56 / 0 of 2126. page-compare on fresh copies: alice 855 / 5 / 4 (854 / 6 / 4 before),
  admin 916 / 12 / 4 (915 / 13 / 4), common 64 / 15 / 0, `realdata` (as admin) 386 / 0 / 4;
  on a public copy, anonymous 61 / 0 / 0 (55 / 6 / 0), `realdata-anonymous` 444 / 0 / 5; every
  DIFFERENT is D9115's. Workspace tests with MySQL 2178 passed / 0 failed, nginx routing ok, fmt
  and clippy clean.

## 2026-12-23 (Diffusion file pages' Ajax, encodings)

Branch `wip/diffusion-files-2`, from `rust-port` 3cabd53de4 (`fabrique-20261223.2`): what
`wip/diffusion-files` left to PHP on Diffusion's file pages.

- **`blame/`** in the Phabricator style (`diffusion/blame_answer.rs`): PHP's Ajax answer byte for
  byte (per line the "Skip Past This Commit" link, the author with profile picture and tooltip, the
  commit and revision links, epochs as PHP's strings); `git blame` read with a cap (64 MiB, 15
  seconds, `WorkingCopy::exec_capped`) and written to PHP's immutable cache (`blame(...)`,
  `cache_general`, 14 days, deflated when it halves: `apps/diffusion/src/{blame,cache}.rs`).
- **`document/`** (Diffusion) and **`/file/document/`** Ajax: every engine of the shared renderer
  (`files::render_response()`: source, JSON, Remarkup, Jupyter, PDF, image, hexdump, void), PHP's
  errors for an unknown engine or a missing file, the file loaded with the viewer (Files
  visibility, build logs through their objects).
- **`?before=<commit>`** (blame's "Skip Past This Commit"): the redirect to the file's previous
  commit, through renames (`DiffusionRenameHistoryQuery`), with `follow=first`/`created`.
- **Encodings**: `?encode=ISO-8859-1`/`Windows-1252` (mbstring's tables, PHP's message) on pages and
  documents; on `change/`, a one-hunk diff which isn't UTF-8 makes the change binary or is
  converted from the repository's encoding (`setDetectBinaryFiles()`, `setTryEncoding()`).
- **JSON**: floats as `json_encode()` writes them (`serialize_precision` -1), PHP's message for an
  empty list.
- Visitors of public repositories get `blame/` and `document/` (Diffusion's POST routes take the
  public viewer; other posts still give them the login page).
- Sweep (`fallback-sweep.py --file-ajax`, new: the blame and documents of each file page): 414
  URLs, 194 fall back before; after, with the seed's new `json` branch, 650 URLs, 77 fall back (on
  the URLs both runs asked, 193 → 48). Tables in `FALLBACK_AUDIT.md`.
- Left to PHP: invalid JSON (`PhutilJSONParser`'s message), text which isn't UTF-8 without `encode`
  (PHP guesses with `mb_detect_encoding()`) and other encodings, `before` with a line, numeric
  blame identifiers, read-only installs for the blame, `lint` and coverage (no copy has any data to
  compare), the file at the commit that deleted it (PHP's 500), Mercurial.
- New: `seed-diffusion-files.sh` adds a branch `json` (floats, an empty list); `DIFFUSION_FILE_PAGES`
  132 pages (encodings, JSON, `before`); `parity/ajax/diffusion-services.json` blame and document
  scenarios; `fallback-sweep.py --file-ajax`.
- **Checks** (release build of the branch): full `parity-all.sh` on two fresh copies (fab83,
  fab84): writes 1194 / 9 / 0 (1203), web-writes 2078 / 56 / 0 (2134), verdicts == scenarios.
  page-compare on a fresh copy: alice 854 / 6 / 4, admin 915 / 13 / 4, common 64 / 15 / 0,
  `realdata` 355 / 0 / 4, then after `seed-diffusion-files.sh` `diffusion-files` 127 / 5 / 0 as
  alice and admin (132 pages; 116 / 4 / 0 of 120 before); on a public copy `anonymous` 56 / 5 / 0,
  `realdata-anonymous` 281 / 0 / 5, `diffusion-files` as a visitor 102 / 30 / 0 (91 / 29 / 0);
  every DIFFERENT is D9115's. Ajax: `diffusion-services` 8 / 4 / 0, `file-documents` 6 / 0 / 0,
  `file-notebooks` 7 / 0 / 0. Workspace tests with MySQL 2184 passed / 0 failed (phab-web 900 / 0
  again after the visitor posts), nginx routing ok, fmt and clippy clean. The page-compare runs
  used the build before the visitor-post commit (`03f7527233`, which changes only posts); the
  visitors' blame and documents were compared by hand after it.
- **After merging `rust-port` 5b33bfe7a7** (`fabrique-20261223.3`, merge `7eab5a92cd`, release
  build of the merge): full `parity-all.sh` on fresh fab81 and fab82: writes 1194 / 9 / 0, web-writes
  2078 / 56 / 0 (2134), verdicts == scenarios. page-compare on fresh fab83: alice 855 / 5 / 4, admin
  916 / 12 / 4, common 64 / 15 / 0, `realdata` 386 / 0 / 4, `diffusion-files` 127 / 5 / 0 as alice
  and admin; on fab84 after `seed-public-install.sh`: `anonymous` 61 / 0 / 0, `realdata-anonymous`
  444 / 0 / 5, `diffusion-files` as a visitor 102 / 30 / 0 (the 20261223.3 baselines, plus this
  branch's pages); every DIFFERENT is D9115's. Workspace tests with MySQL 2185 passed / 0 failed,
  nginx routing ok, fmt and clippy clean.

## 2026-12-23 (Differential's tail)
Branch `wip/differential-tail`, from `rust-port` 4befa005f6. The GET sweep had no Differential
URL left, so the census widened to what reviewers' browsers send from revision pages
(`fallback-sweep.py --ajax`, `--write-corpus`, and the GET sweep's raw diffs, history
comparisons and changeset lists; rust/FALLBACK_AUDIT.md has the method and the tables).

- **Previews with draft inline comments** (`__preview__`): the editor's transactions sorted as
  `sortTransactions()` sorts them, "added inline comments", and the drafts' list
  (`PHUIDiffInlineCommentPreviewListView`) as `previewContent`; suggestions and document
  engines 421.
- **The preview's delete confirmation** (`refdelete`, "Really delete comment?").
- **PHP's exception dialog** in the changeset Ajax answers PHP fails on (its `TypeError` on
  the context of comments on deleted files).
- **Download Raw Diff without a Git or Mercurial repository** (`toUnifiedDiff()`,
  `phab_diff::git_patch::to_unified_diff`), and the revision page's **"Referenced Files"**
  with the raw diffs those downloads attach (eight, then "View All N Files"), which had sent
  the revision's pages to PHP until the file expired.
- **Census**: Ajax 432 requests left to PHP → 272 (`engine=source` 238, the document engines
  of `wip/diffusion-files-2`'s area; 28 view state changes PHP fails on; 6 previews on
  drafts); writes on real data as alice 430 same / 17 PHP → 749 same / 0 PHP; GET widened
  187 URLs / 680 requests → 30 / 88 (the 18 of before, 9 changeset lists PHP fails on, 3 empty
  raw diffs).
- **Parity**: `parity/web-writes/previews-alice.json` +9, `differential-inline-editor-alice.json`
  +4, `raw-files.json` +12, `parity/ajax/inline-changesets.json` +5; every unified raw diff of
  the dump (148: 146 same, 2 empty ones 421).
- Shared files touched: `web_edit.rs`, `inline_edit.rs`, `changeset_inlines.rs`,
  `changeset_view.rs`, `raw_diff.rs`, `revision_view/mod.rs`, `revision_view/timeline.rs`,
  `apps/differential/src/edit.rs`, `edit/inlines.rs`, `phab-diff/src/git_patch.rs`,
  `tests/changeset_pages.rs`, `scripts/fallback-sweep.py`.
- Checks (release build of 165d516e2f): full `parity-all.sh` on two fresh copies (fab65, fab66):
  writes 1194 / 9 / 0 (1203), web-writes 2102 / 57 / 0 (2159), verdicts == scenarios; the
  first run lost 12 corpora to a `docker exec` failure on fab65-db (0 verdicts) and one Herald
  transcript duration under load (`diff-buildables`), all rerun on fresh copies: 443 same, 8
  left to PHP, 0 DIFFERENT. page-compare on a fresh fab67: alice 855 / 5 / 4, admin 916 / 12 / 4,
  common 64 / 15 / 0, `realdata` (as admin) 416 / 0 / 4; on a public fab68, anonymous
  61 / 0 / 0, `realdata-anonymous` 720 / 0 / 5; every DIFFERENT is D9115's. Workspace tests
  with MySQL 2186 passed / 0 failed (2186 announced), nginx routing ok, fmt and clippy clean.

## 2026-12-23 (Herald's remaining actions and fields on revisions)

Branch `wip/herald-tail`, from `rust-port` a5d4f3b0a9 (`fabrique-20261223.4`): the "not ported"
family of Herald's fallbacks.

- **Real rules first**: the dump's 27 rules are all revision rules (22 global, 5 personal, no
  object, diff, commit or project rule, no webhook), and every field, condition and action they use
  was Rust's already (27 / 27 before and after). Against PHP's own lists for the revision adapter,
  Rust lacked 3 of 23 fields and 6 of 20 actions; it now lacks one action, "Add comment".
- **Ported** (`apps/differential/src/edit/{herald_actions,herald_fields}.rs`,
  `apps/herald/src/builds.rs`): "Call webhooks" (the effect and the publish task's `webhookMap`;
  deliveries stay PHP's), "Mark with flag" and "Remove flag" (personal rules, the author's `flag`
  rows, PHP's strict color comparison), Mozilla's "Request AI review" (eligibility, forbidden on
  drafts, `ReviewHelperAutoRequestWorker`), "Run build plans" (forbidden without a diff update or on
  landing; then `applyBuildPlans()`: buildable, build, `HarbormasterBuildWorker` task, the
  buildable's nudge, for plans whose steps do nothing when a build starts); the fields "Projects
  added", "Projects removed" and "Comments". Transcripts show the new effects; rule pages and
  transcripts name webhooks and build plans.
- **Left to PHP**: "Add comment"; diff and commit rules (their adapters); the rule editor with the
  new actions; plans whose steps act at start, several plans in one rule, several flag effects of
  one author in one run; the test console's dry run of rules reading the new fields.
- New: `parity/writes/herald-tail.json` (31 scenarios, rules inserted by each scenario's `sql`),
  `scripts/seed-herald-tail.py` (rules H201–H208, transcripts 9001–9006 of D50's edits through PHP)
  and page-compare's `HERALD_TAIL_PAGES` in `realdata` (run the seed after the other lists).
- **Checks** (release build of the branch): full `parity-all.sh` on two fresh copies (fab73,
  fab74): writes 1225 / 9 / 0 (1234: herald-tail's 31 new scenarios all same), web-writes
  2078 / 56 / 0 (2134), verdicts == scenarios (an earlier run on fab71/fab72 had the same totals
  but two web corpora without output, which passed when run again alone). page-compare on a fresh
  copy: alice 855 / 5 / 4, admin 916 / 12 / 4, common 64 / 15 / 0, then after
  `seed-herald-tail.py` `realdata` 432 / 0 / 4 (416 + the 16 Herald pages); every DIFFERENT is
  D9115's. Workspace tests with MySQL 2188 passed / 1 failed of 2189 announced: the build worker's
  test of revision publishing left to PHP used a build plan rule, which Rust now runs; it uses
  "Add comment" now and passes. nginx routing ok, fmt and clippy clean.

## 2026-12-24 (Harbormaster's tail: build, buildable and plan histories)

Branch `wip/harbormaster-tail`, from `rust-port` 63b56166af: Harbormaster's remaining fallbacks.

- **Census**: the dump's Harbormaster rows are the development seeds (1 plan, 2 HTTP steps, B1 and
  B2, 2 builds, 4 targets, 2 logs, 2 artifacts; no build or buildable transaction), so the ranking
  came from the code and a new `fallback-sweep.py` family (`harbormaster()`: lists, plans and
  behavior dialogs, steps, builds and commands, buildables, unit results, logs). What production
  hits: build pages once a build was restarted (every `harbormaster.sendmessage` writes a build
  transaction through the worker), buildable pages once restarted from the buildable, plan pages
  after a status, behavior or policy change, steps other than HTTP requests, targets of deleted
  steps, restricted plans. Sites 195 → 197 (broad guards replaced by narrow ones).
- **Ported** (`phab-web/src/harbormaster/phabricator.rs`, `timeline_ajax.rs`,
  `apps/harbormaster/src/web.rs`): build timelines (`message/restart|abort|pause|resume`) and
  buildable timelines (`harbormaster:buildable:command`) with "Show Older Changes"; plan titles for
  status, behaviors (PHP's names) and view/edit policies; step pages of the other implementations
  (no setting rendered); targets of deleted or invisible steps with PHP's form error; plans the
  viewer can't see, and their steps: PHP's "Restricted Build Plan" exception on the plan, edit,
  behavior, disable, run, step add/new/view/edit/delete pages; headers of admin-only plans.
- **Left to PHP**: comments in Harbormaster timelines, application-authored commands, build plan
  policies, tags and subscribers over Conduit, the create form for non-creators, behavior dialogs
  and log renderings asked as pages, log views with a line range; HTTP steps are never run by Rust.
- New: `scripts/seed-harbormaster-tail.py` (through PHP), page-compare's `harbormaster-tail` list
  (33 pages), `parity/ajax/harbormaster-show-older.json` (7 requests).
- **Checks** (release build of the branch): full `parity-all.sh` on two fresh copies (fab71,
  fab72): writes 1225 / 9 / 0 (1234), web-writes 2102 / 57 / 0 (2159), verdicts == scenarios.
  page-compare on fresh fab73: alice 855 / 5 / 4, admin 916 / 12 / 4, common 64 / 15 / 0, after
  `seed-herald-tail.py` realdata 432 / 0 / 4, then after `seed-harbormaster-tail.py`
  harbormaster-tail 32 / 1 / 0 as admin (plan 2's behavior dialog asked as a page) and 33 / 0 / 0
  as alice, `harbormaster-show-older.json` 5 / 2 / 0; on fab74 after `seed-public-install.sh`:
  anonymous 61 / 0 / 0, realdata-anonymous 720 / 0 / 5. Every DIFFERENT is D9115's. Workspace
  tests with MySQL 2191 passed / 0 failed of 2191 announced, nginx routing ok, fmt and clippy clean.

## 2026-12-23 (Dashboards, panels and menus)
Branch `wip/dashboards-tail`, from `rust-port` fbcb50f1d8. The dump has no dashboard, panel or
portal, so the census (`fallback-sweep.py --dashboards`) ran on fresh copies as they are and
after `seed-wide-dashboards.php` (query panels of every builtin query of fifteen engines, with
and without limits, saved queries, text and tab panels, personal menus); rust/FALLBACK_AUDIT.md
has the method and the tables.

- **Query panels' results** for every engine whose list Rust draws: revisions (builtin, bucketed
  and saved queries), commits, projects, people, repositories, flags, the feed, Harbormaster's
  buildables, builds and plans; the panel's limit as page size, "View All Results" in the list
  or in the empty list PHP appends after content results. Applications the viewer can't use,
  logged-out viewers, Herald, notification, identity and portal panels 421.
- **Menu configuration in the Phabricator style** (`buildMenuEditModeContent()`,
  `buildItemConfigureContent()`) for the home, favorites, portal and project menus.
- **Menu items without page content** show the item's empty view; archived and invalid
  dashboards theirs.
- **Form items of every engine's builtin form** (`favorites.rs::BUILTIN_FORMS`, 34 engines),
  and builtin forms saved unchanged.
- **Census**: real data 197 requests left to PHP → 6 (the builtin home item, Diviner and Pholio
  item forms); seeded 1398 → 247 (Herald, notification, identity and portal panels, saved
  commit queries).
- **Parity**: `parity/ajax/dashboard-query-panels.json` (164 posts; as admin and alice 124 same,
  40 left to PHP, 0 DIFFERENT); `page-compare.py --viewer-pages dashboards` (after the seed:
  admin 156 / 0 / 42, alice 152 / 0 / 46).
- Shared files touched: `queue.rs`, `revision_list.rs`, `people_search.rs`, `project_search.rs`,
  `flag_search.rs`, `diffusion/commit_list.rs`, `harbormaster/list_pages.rs` (item builders
  shared with panels), `favorites.rs`, `profile_menu/{mod,phabricator,configure}.rs`,
  `dashboards/phui_panels.rs`, `tests/styles.rs`, `scripts/fallback-sweep.py`,
  `scripts/page-compare.py`.
- Checks (release build of b9357be0ed): `parity-all.sh` on two fresh copies (fab66, fab67; a first run on other copies lost its output to a full `/tmp` and was redone): writes 1194 / 9 / 0 (1203), web-writes 2102 / 57 / 0 (2159), verdicts == scenarios. page-compare on a fresh fab68: alice 855 / 5 / 4, admin 917 / 11 / 4 (one more page Rust's), common 64 / 15 / 0, `realdata` 416 / 0 / 4; on fab69 after `seed-public-install.sh`: anonymous 61 / 0 / 0, `realdata-anonymous` 720 / 0 / 5; every DIFFERENT is D9115's. Workspace tests with MySQL 2188 passed / 0 failed (2188 announced), nginx routing ok, fmt and clippy clean.

## 2026-12-24 (search, subscriptions and policies: what pages ask)

Branch `wip/search-tail`, from `rust-port` 63b56166af: the "Search, flags, subscriptions,
policies" family of the fallback audit, ranked by what rendered pages make browsers ask.

- **Census** (`fallback-sweep.py --search`, `--search-corpus USER`): policy dialogs, handles,
  hovercards as `JX.HovercardList` asks them (with their context), subscriber lists and typeahead
  prefixes of every object of a fresh copy, for alice, admin, emilio and valentin (11,101
  requests), weighted by the pages that reference them. Before: 5,042 fall back, 10,429 page
  references (emoji autocomplete 6,420, hovercards with a context 1,886, application and other
  cards 879, file and Herald policy dialogs 564). After: 1,698, 733 page references (search forms'
  function datasources 665, commit cards 48). The dump has no saved query, flag, space or
  non-user subscriber: those guards stay as they were.
- **Ported**: user cards in the context of a revision or its diff ("This user can not see this
  object."); plain cards of applications, repositories, files, diffs, Herald rules and hidden or
  unknown objects; policy explanations of files, Herald rules and repositories (routed now);
  project and unknown subscribers; `PhabricatorEmojiDatasource`.
- **Left to PHP**: commit cards, other contexts, objects the viewer can't see in policy
  explanations, Herald's object rules, other subscriber types, the search forms' function
  datasources, `/search/handle/` of other types and the policies of diffs and commits (no page
  links them), logged-out visitors on these routes
  (`parity/web-writes-public/search-tail-anonymous.json`: 21 left to PHP).
- New: `parity/web-writes/search-tail.json` and `search-tail-alice.json` (59 scenarios each),
  `parity/web-writes-public/search-tail-anonymous.json`, page-compare's policy pages of F54, H12,
  H19 and R2 (6 pages in `POLICY_EXPLAIN_PAGES`), `catalog/emoji.json`.
- **Checks** (release build of the branch): full `parity-all.sh` on two fresh copies (fab67,
  fab68): writes 1225 / 9 / 0 (1234), web-writes 2211 / 66 / 0 (2277: search-tail 54 / 5 / 0,
  search-tail-alice 55 / 4 / 0), verdicts == scenarios. page-compare on a fresh fab69: alice
  861 / 5 / 4, admin 922 / 12 / 4 (the 6 new policy pages same), common 64 / 15 / 0, then after
  `seed-herald-tail.py` `realdata` 432 / 0 / 4; on a fresh public fab69 anonymous 61 / 0 / 0,
  `realdata-anonymous` 720 / 0 / 5; every DIFFERENT is D9115's. `ajax-compare.py` on the census
  corpus as alice: 1,147 same / 229 PHP / 0 DIFFERENT (674 / 702 before); 851 emoji prefixes same.
  Workspace tests with MySQL 2192 passed / 0 failed (2192 announced), nginx routing ok, fmt and
  clippy clean.

## 2026-12-24 (Feed and notifications)
Branch `wip/feed-tail`, from `rust-port` 92ec081458. Census with `fallback-sweep.py --feed
--unread 15` (lists, pagers, user and project feeds, every story page, the notification menu with
unread notifications, `feed.query`/`feed.query_id` in every view and filter, `feed.for_email.*`
page by page, as alice, admin, emilio and valentin); rust/FALLBACK_AUDIT.md has the tables.

- **`feed.query` and `feed.query_id` as text** (`renderText()`): titles of revision, commit,
  project and application stories in the text target, handles by link name, policies by full
  name; buildables and applications through `phab-web` (`FeedTitleNames`). `html` views, object
  policies, other handles and calls without a user 421.
- **Notification menu**: the comments of the loaded stories rendered as `/notification/` does,
  instead of leaving links and mentions to PHP.
- **`feed.for_email.*`**: commit stories counted against the limit (no event), instead of
  leaving the first page to PHP.
- **`FeedPublisherWorker`**: stories about commits and applications.
- **Census**: 339 requests left to PHP of 3,704 → 29 (project tokens the viewer can't see, a
  cursor on a story hidden from two viewers, the `html` views), plus 48 `feed.for_email`
  requests the copy's configuration (no `lando.url`) sends to PHP.
- **Parity**: `parity/writes/feed-text.json` and `feed-text-alice.json` (17 same, 2 PHP's, 0
  DIFFERENT each), `parity/web-writes/notification-panel-alice.json` (3 same),
  `parity/workers/FeedPublisherWorker.json` (19 same); scratch runs over every user filter (0
  differences) and the menu of all 88 users with notifications (88 / 88 same).
- Shared files touched: `apps/feed/src/story.rs` (`APPLICATIONS`), `apps/feed/src/handles.rs`
  (short and full names, commits as title handles), `phab-web/src/harbormaster/mod.rs`
  (`Scope::for_user`), `phab-web/src/{ai_change,timeline}.rs` (patterns),
  `bins/phab-server/src/main.rs`, `scripts/fallback-sweep.py`, `scripts/page-compare.py`,
  `scripts/worker-parity.py` (the copy's Rust container).
- Checks (release build of 43a05f52fa): `parity-all.sh` on two fresh copies (fab71, fab72): writes 1259 / 13 / 0 (1272: the 38 scenarios of `feed-text` and `feed-text-alice`, 34 same and 4 left to PHP), web-writes 2105 / 57 / 0 (2162: the 3 of `notification-panel-alice`), verdicts == scenarios. page-compare on a fresh fab73: alice 855 / 5 / 4, admin 917 / 11 / 4, common 64 / 15 / 0, after `seed-herald-tail.py` realdata 447 / 0 / 4 (15 more pages, all same); on fab74 after `seed-public-install.sh`: anonymous 61 / 0 / 0, realdata-anonymous 720 / 0 / 5; every DIFFERENT is D9115's. Workspace tests with MySQL 2195 passed / 0 failed of 2195 announced, nginx routing ok, fmt and clippy clean.

## 2026-12-24 (Projects' tail: what users do on projects)

Branch `wip/projects-tail`, from `rust-port` 5c8997635b: the remaining Projects fallbacks, ranked
by what the copy's 38 real projects make users reach (no subproject, milestone, space, subtype or
custom field in the data).

- **Census** (`fallback-sweep.py --projects`, new: every project's forms and dialogs as pages and
  workflow requests, each viewer's writes one at a time, the Conduit calls of arc, moz-phab, Lando
  and BMO's group sync), alice, admin, emilio and valentin: before 5,410 requests, 291 fall back
  (description edits from browsers 143, the picture form 143, the advanced search 4, BMO's policy
  edits 12); after 5,452, 156 (the picture form 143, `project.edit` of hidden projects 7, policies
  excluding the actor 4, groups created with policies 2). Project pages after those writes: 572 of
  1,288 fell back (Manage timelines 429), 143 after (profiles' feed stories, `wip/feed-tail`).
- **Ported**: descriptions from browsers (CRLF, `getStr()`) and emptied descriptions; the advanced
  search's form (Phabricator style, the empty query saved as PHP saves it, saved queries); PHP's
  policy exception of root projects the viewer can't edit (edit form, member and watcher dialogs,
  picture form); `project.edit`'s `view`, `edit` and `join` (`validatePolicyTransaction()`);
  Manage timelines with renames, hashtags, descriptions ("Show Details"), the status, the lock and
  the default picture chosen again.
- **Fix**: a project's new view policy from the web form didn't scramble its attached files'
  secrets (`scrambleFileSecrets()`): such edits now go to PHP, from the form and from Conduit.
- **Left to PHP**: the picture form (builtins in `find`'s order, GD), pictures set, projects created
  with policies, policies excluding the actor, `project.edit` of hidden projects, subprojects,
  milestones, spaces, subtypes, custom fields, builtin and named advanced searches.
- New: `fallback-sweep.py --projects`, `seed-projects-tail.py` and page-compare's `projects-tail`
  list (admin 12 / 1 / 0: the picture form is PHP's; alice 13 / 0 / 0),
  `parity/writes/projects-tail.json` (17), `projects-tail-alice.json` (6),
  `parity/web-writes/projects-tail-alice.json` (20).
- **Checks** (release build of the branch): full `parity-all.sh` on two fresh copies (fab65,
  fab67): writes 1237 / 20 / 0 (1257: projects-tail 8 / 9 / 0, projects-tail-alice 4 / 2 / 0),
  web-writes 2230 / 67 / 0 (2297: projects-tail-alice 19 / 1 / 0), verdicts == scenarios. page-compare on a fresh fab68: alice
  861 / 5 / 4, admin 923 / 11 / 4 (one page more Rust's than the baseline), common 64 / 15 / 0, after
  `seed-herald-tail.py` `realdata` (admin) 432 / 0 / 4; on a fresh public fab69 anonymous
  61 / 0 / 0, `realdata-anonymous` 720 / 0 / 5; every DIFFERENT is D9115's. Workspace tests with
  MySQL 2197 passed / 0 failed (2197 announced), nginx routing ok, fmt and clippy clean.

## 2026-12-24 (Transactions, edit engines and Conduit core)
Branch `wip/transactions-tail`, from `rust-port` 37fda6c83a. Census with `fallback-sweep.py
--transactions` (every transaction link of the census's pages as page and workflow request, the
edit engine pages three levels deep, the Conduit core in every encoding and the error paths of
seven `*.edit` methods, as alice, admin, mak and sthompson, and as a visitor of a public
install); rust/FALLBACK_AUDIT.md has the tables.

- **Emptied and removed comments**: an emptied comment's raw, edit and remove dialogs and pages
  as PHP (empty text), its quote PHP's 404; a removed comment PHP's `400 Bad Request` on every
  dialog, page and post, the history's included.
- **Malformed transaction lists of every `*.edit` method**: `getRawConduitTransactions()`'s
  exceptions (missing or not a list, items which aren't dictionaries or lack `type` or
  `value`), before the object loads.
- **Visitors of a public install**: raw comments, change details, comment histories and custom
  policy rules as pages and dialogs; the login page for the quote, edit and remove pages.
- **Harbormaster's "Show Older"** (builds, buildables, plans, steps) routed to Rust.
- **Census**: users 503 → 409 of 2,466 requests left to PHP (what's left: the edit engine form
  lists and form pages, Conduit's console and human output, `*.edit` refusals about the
  object); visitors 500 → 214 of 502 (their quote posts and the edit engine pages).
- **Parity**: `parity/writes/conduit-edit-errors.json` (130 same),
  `parity/web-writes/transactions-tail-alice.json` (22 same),
  `parity/web-writes-public/transactions-tail-anonymous.json` (16 same, run on the public
  copy); page-compare's `realdata` and `realdata-anonymous` lists gained the transaction pages.
- Shared files touched: `phab-conduit/src/edit.rs`, `apps/differential/src/edit.rs`,
  `nginx/rust-web.conf`, `scripts/fallback-sweep.py`, `scripts/page-compare.py`,
  `scripts/test-nginx-routing.sh`.
- Checks (release build of the branch): `parity-all.sh` on two fresh copies (fab65, fab66):
  both copies' MySQL shut down cleanly near the end of the run (cause not seen; memory was
  short on cebu), leaving 40 small corpora without verdicts; they were rerun on two fresh
  copies (fab67, fab68: writes 51 / 1 / 0, web-writes 104 / 7 / 0). Combined: writes
  1389 / 13 / 0 (1402: the 130 of `conduit-edit-errors`), web-writes 2236 / 66 / 0 (2302: the
  22 of `transactions-tail-alice`), verdicts == scenarios. page-compare on a fresh fab67:
  alice 861 / 5 / 4, admin 923 / 11 / 4, common 64 / 15 / 0, after `seed-herald-tail.py`
  realdata 448 / 0 / 4 (one more page); on fab68 after `seed-public-install.sh`: anonymous
  61 / 0 / 0, realdata-anonymous 739 / 0 / 5 (19 more pages, all same), the visitors' web
  corpora 6 / 0, 7 / 2, 0 / 21 and 16 / 0; every DIFFERENT is D9115's. Workspace
  tests with MySQL 2198 passed / 0 failed of 2198 announced, nginx routing ok, fmt and clippy
  clean.

## 2026-12-24 (Files' tail: what real use writes and asks)

Branch `wip/files-tail`, from `rust-port` 5c8997635b: the remaining Files fallbacks of the audit,
ranked by what real use does (`fallback-sweep.py --files`).

- **Census** (`fallback-sweep.py --files`): moz-phab's and arc's uploads (allocate, upload,
  chunked uploads of 9 MiB), drag and drop, raw diffs and changeset files stored by browsing, then
  every file's pages, thumbnails, curtain lists, download dialogs and posts, documents and
  Conduit reads for alice, admin, emilio and valentin. Before: 8,185 requests, 1,707 fall back
  (1,416 thumbnails not made yet, which PHP makes with GD). After: on the same requests, the
  fallbacks other than thumbnails went from 235 to 50; the pages now drawn link 2,408 more
  requests (documents of files other viewers can't see 405, engines over text files, thumbnails).
  The dump's 113 files are all in MySQL; production's engine can't be told from it (S3 would stay
  PHP's).
- **Bug fixed**: axum's 2 MiB `DefaultBodyLimit` answered 413 (not replayed by nginx) to
  moz-phab's `file.upload` of a few MiB and every 4 MiB `file.uploadchunk`; bodies up to 32 MiB
  reach the handlers now.
- **Ported**: the download dialog (page and workflow; no CSRF token in forms posting to absolute
  URIs, as `phabricator_form()`), its post, the redirect to the alternate file domain; file pages
  of temporary files, user and custom policies, chunked files (the "Chunks" tab) and files attached
  to diffs, repositories and build logs; documents of chunked files; `file.info` and
  `file.download`'s policy exception; file handles through Files' own visibility; files their
  policy shows kept whatever they're attached to; repository handles closed when untracked.
- **Left to PHP**: thumbnails not made yet, partial uploads, ranges of chunked files, inline PDFs,
  other storage engines and encryption, Conduit on files attached to build logs, documents of
  hidden files (PHP's policy dialog), JSON/Remarkup engines Rust doesn't run, the upload dialog's
  page, empty raw diffs.
- New: `parity/web-writes/files-tail.json` (23) and `files-tail-alice.json` (8), 4 scenarios in
  `parity/writes/files.json`; `web-write-parity.py` handles bodies which aren't UTF-8.
- **Checks** (release build of d7c09cc085): full `parity-all.sh` on two fresh copies (fab73,
  fab74; an earlier run lost both copies' databases, killed from outside, and was redone): writes
  1229 / 9 / 0 (1238), web-writes 2241 / 67 / 0 (2308: files-tail 22 / 1 / 0, files-tail-alice
  8 / 0 / 0), verdicts == scenarios. page-compare on a fresh fab70: alice 861 / 5 / 4, admin
  923 / 11 / 4, common 64 / 15 / 0, after `seed-herald-tail.py` `realdata` 432 / 0 / 4; on a fresh
  public fab71 anonymous 61 / 0 / 0, `realdata-anonymous` 720 / 0 / 5; every DIFFERENT is D9115's.
  Workspace tests with MySQL 2196 passed / 0 failed (2196 announced), nginx routing ok, fmt and
  clippy clean.

## 2026-12-24 (People and settings' tail)

Branch `wip/people-tail`, from `rust-port` 0f98da75e7: the remaining fallbacks of people and
settings, authentication excluded by rule (MFA, passwords, OAuth, one-time links, sessions,
`conduit.connect`, SSH keys, API tokens, registration, login and logout stay PHP's).

- **Census** (`fallback-sweep.py --people`, new: profiles, people lists and searches, every
  settings panel as a page, a workflow request and a post of its own form, the people datasources,
  `user.*` Conduit calls, preference saves), alice, admin, emilio and valentin: before 9,144
  requests, 753 fall back; after 9,152, 721 (routes nginx sends to PHP 284, the picture form 368,
  settings workflow requests 56, people search posts without `__form__`, dates, the relevance
  order, the logs' advanced search 13).
- **Ported**: the profile edit form in the Phabricator style, and its posts read as `getStr()`
  (CRLF blurbs were a DIFFERENT); people search form posts (list, saved query and advanced search
  forms, fulltext), the advanced search's form; `user.search`'s `availability` attachment, stale
  caches rebuilt and written as PHP writes them; settings forms' invalid CSRF tokens as PHP's
  exception page.
- **Left to PHP**: authentication, the picture form, typeahead browse dialogs and the Owner
  datasources, settings panels as workflow requests, global default settings, dates and the
  relevance order in people searches, users with calendar invitations in `availability`.
- New: `fallback-sweep.py --people`, page-compare's `people-tail` list (9 / 0 / 0 as alice and
  admin, 5 / 4 / 0 as a visitor), `parity/writes/people-tail.json` (10),
  `parity/web-writes/people-tail-alice.json` (25).
- **Checks** (release build of the branch): full `parity-all.sh` on two fresh copies (fab66,
  fab67): writes 1279 / 26 / 0 (1305: people-tail 8 / 2 / 0), web-writes 2253 / 72 / 0 (2325:
  people-tail-alice 20 / 5 / 0), verdicts == scenarios. page-compare on a fresh fab68: alice
  861 / 5 / 4, common 64 / 15 / 0, after `seed-herald-tail.py` `realdata` (admin) 447 / 0 / 4 and
  admin 917 / 17 / 4 (run after the seed: its 6 extra PHP pages are feed pages with the seed's
  Herald stories, "feed stories Rust can't render"); on a fresh public fab69 anonymous 61 / 0 / 0,
  `realdata-anonymous` 720 / 0 / 5; every DIFFERENT is D9115's. Workspace tests with MySQL 2202
  passed / 0 failed (2202 announced), nginx routing ok, fmt and clippy clean.

## 2026-12-24 (Diffusion tail)
Branch `wip/diffusion-tail`, from `rust-port` 38239ffb1c. Census with `fallback-sweep.py
--diffusion` (Diffusion's pages, every spelling of each repository, their links two rounds
deep, the Ajax PHP's scripts send, nine typeaheads, and Diffusion's Conduit as moz-phab,
Lando, arc and bugbug call it, in JSON and form encoding; as alice and admin);
rust/FALLBACK_AUDIT.md has the tables.

- **`diffusion.repository.search`**: the `projects` constraint (moz-phab's `uplift` asks by
  hashtag; a project the viewer can't see gives no result, as PHP's empty query), the `uris`
  constraint (arc's normalized remote URIs on `repository_uriindex`), the `uris` and `metrics`
  attachments, attachments in the request's order. `repository.query`'s `remoteURIs`; a form
  `limit` of `diffusion.querycommits` and `repository.query`.
- **`lastmodified`** reads the CSRF token of `X-Phabricator-Csrf`, as `JX.Workflow` sends it:
  browsers' requests no longer go to PHP.
- **Pages at a symbolic commit**: histories, directories ("Back to HEAD"), the branches which
  contain a commit, the tags of a commit, and comparisons with `?commit=`; a tag's directory
  stays PHP's.
- **Typeaheads** of repositories and symbols (`DiffusionRepositoryDatasource`,
  `DiffusionSymbolDatasource`), routed.
- **Census**: 1,122 → 680 of about 2,640 requests left to PHP (what's left: Mercurial, the
  other Diffusion typeaheads, R3's missing working copy, repository forms, commit
  hovercards, saved queries).
- **Parity**: `parity/writes/diffusion-search.json` (37 same, 1 PHP's),
  `diffusion-search-alice.json` (4 same, 1 PHP's), `parity/ajax/diffusion-typeaheads.json`
  (32 same as alice and as admin); 22 pages at symbolic commits joined page-compare's
  `diffusion-files` list.
- Shared files touched: `nginx/rust-web.conf`, `scripts/fallback-sweep.py`,
  `scripts/page-compare.py`, `scripts/test-nginx-routing.sh`, `phab-web/src/datasource.rs`.
- Checks (release build of the branch): parity-all.sh on fresh fab71 and fab72, writes 1442 / 26 / 0 of 1468 (1401 / 24 / 0 of 1425 before, and the 43 new scenarios), web-writes 2255 / 67 / 0 of 2322. page-compare on a fresh fab73: alice
  861 / 5 / 4, admin 923 / 11 / 4, common 64 / 15 / 0, after `seed-herald-tail.py` realdata
  448 / 0 / 4, after `seed-diffusion-files.sh` diffusion-files as alice and admin 146 / 8 / 0
  each (127 / 5 / 0 before: the 22 new pages, 19 same, a tag's directory, the tags of a
  commit without tags and an empty history PHP's); on fab74 after `seed-public-install.sh`:
  anonymous 61 / 0 / 0, realdata-anonymous 739 / 0 / 5, diffusion-files as a visitor
  102 / 52 / 0 (the 22 new pages PHP's for visitors: the login link of a URI with `;` and
  comparisons, as before); every DIFFERENT is D9115's. Workspace tests with MySQL 2206
  passed / 0 failed of 2206 announced, nginx routing ok, fmt and clippy clean.

## 2026-12-24 (System, other applications and workers)

Branch `wip/system-tail`, from `rust-port` ec81c2dcd0: the remaining fallbacks of "System and
other apps" and "Workers" in the audit, ranked by what real use asks (`fallback-sweep.py
--system`).

- **Census** (`fallback-sweep.py --system`): applications, Conduit's method pages, lists and call
  log, help, keyboard shortcuts, typeahead help, daemons, mail, spaces, read-only reasons,
  `/object/` names, robots.txt and the favicon, the header's search box (`GET` and posts, every
  monogram and prefix), the services' choosers and Conduit's core calls, for alice, admin, emilio
  and valentin, then visitors of a public install (anonymous session, no cookie). Users: 724
  requests of 9,505 fell back (harness error aside), 564 of 9,523 after; visitors: 1,050 of
  4,688 before, 452 of 4,770 after. The dump has no data for the small applications (spaces,
  calendar, Almanac, bulk jobs, invites); its queue only held file indexing tasks.
- **Ported**: visitors of public installs on every public system page (robots.txt and the favicon
  with PHP's anonymous cookie, read-only reasons, `/object/`, application, Conduit method, help,
  keyboard shortcut and typeahead help pages, spaces, the services' choosers, the search box's
  jumps and saved fulltext queries), PHP's login page for the users-only ones (daemons, tasks,
  call log, policy panels, space forms); jumps to files, Herald rules, buildables and panels
  through each application's visibility, monograms of missing applications as fulltext searches;
  the empty call log; `PhabricatorSearchWorker` for files in `phab-worker` (name ngrams and the
  `ngrams` index version).
- **Bug fixed**: revisions' fulltext corpus took the newest thousand comments, newest first;
  PHP's `-id` is the first thousand, oldest first (forced reindexing rewrote every commented
  revision differently).
- **Left to PHP**: Conduit method pages with documentation pages, typeahead help of 34 datasources,
  fulltext searches from `GET /search/?query=`, the search page and advanced form, commit-name
  jumps, daemon status writes, configuration panels and policy edits, mail to lists, spaces,
  events and bulk jobs, private installs' visitors, and the worker classes nothing queues on
  Mozilla's install (invites, calendar imports, `bin/search index`, bulk jobs, feed HTTP hooks).
- New: `parity/web-writes/system-tail-alice.json` (35), `parity/web-writes-public/
  system-tail-anonymous.json` (31), `worker-parity.py --search N` covers files, page-compare
  lists `system-tail` and `system-tail-anonymous` (and in `realdata`, `realdata-anonymous`).
- **Checks** (release build of 15b45b6ba1): full `parity-all.sh` on two fresh copies (fab67,
  fab68): writes 1405 / 24 / 0 (1429), web-writes 2320 / 68 / 0 (2388: system-tail-alice 35 / 0 /
  0), verdicts == scenarios; `system-tail-anonymous.json` 31 / 0 / 0 on a public copy. page-compare on a fresh fab69: alice
  861 / 5 / 4, admin 923 / 11 / 4, common 64 / 15 / 0, after `seed-herald-tail.py` `realdata`
  453 / 34 / 4 (39 system pages added: their redirects count as PHP's, checked equal by the
  web-write corpora; `/feed/query/projects/` goes to PHP once the Herald seed's stories are in
  alice's projects' feed), `system-tail` as admin 7 / 32 / 0 and emilio 12 / 27 / 0; on a fresh
  public fab65 anonymous 61 / 0 / 0, `realdata-anonymous` 772 / 15 / 5; every DIFFERENT is
  D9115's. `worker-parity.py --search 5`: 72 same, 1 left to PHP. Workspace tests with MySQL
  2206 passed / 0 failed (2206 announced), nginx routing ok, fmt and clippy clean.

## 2026-12-24 (Shared rendering and remarkup's tail)

Branch `wip/shared-tail`, from `rust-port` 11f5061a57 (merged with a5e1acf310): the "Shared"
fallbacks of FALLBACK_AUDIT.md. Pages give few shared reasons of their own (Harbormaster's log
pages, generic policy exceptions, settings panels' workflow requests); the shared traffic is
remarkup.

- **Census** (`fallback-sweep.py --remarkup`, new: every summary, test plan, comment and inline
  comment of the data, 437 texts, through both preview endpoints as alice, admin, emilio and
  valentin and `remarkup.process` as alice and admin, plus a probe per construct; and
  `fallback-tally.py`, new, which counts a sweep's reasons by area): before 5,244 requests, 714
  fall back (338 of 1,748 URLs; `remarkup.process` "remarkup Phabricator's rules render" 606);
  after 52 (18 URLs: probes of builds, handles, external images and links to users, and one
  comment naming a build).
- **Ported**: `remarkup.process` through the pages' Phabricator-style rendering (the request's
  viewer, metadata numbered across contents as PHP's one response); project tags as PHP's shade
  tags with icon and color; links to revisions as tags; Herald rules, repositories, commits and
  files as PHP's references; image embeds as lightboxable links with their metadata; a spinning
  icon without a color as PHP's `fa-bug  ph-spin` (a DIFFERENT).
- **Left to PHP**: builds and handles, links to users, external images, image links, hidden files
  (an attachment may show them to PHP), unreachable commits, hashtags PHP rewrites, custom
  highlighters; revision pages whose comments embed files still go to PHP for their curtain
  ("referenced files").
- New: `parity/writes/remarkup-process.json` (59: 51 same, 8 left to PHP),
  `remarkup-process-alice.json` (15: 12 / 3), 20 new entries in
  `parity/ajax/remarkup-previews.json` (80 as admin and alice: 68 same, 12 left to PHP),
  `seed-shared-tail.py` and page-compare's `shared-tail` list.
- **Checks** (release build of the branch merged with `rust-port` a5e1acf310): full
  `parity-all.sh` on two fresh copies (fab73, fab74): writes 1517 / 39 / 0 (1556: remarkup-process
  51 / 8 / 0, remarkup-process-alice 12 / 3 / 0), web-writes 2305 / 73 / 0 (2378), verdicts ==
  scenarios. page-compare on a fresh fab70: alice 861 / 5 / 4, admin 923 / 11 / 4, common
  64 / 15 / 0, after `seed-herald-tail.py` `realdata` 448 / 0 / 4, after `seed-shared-tail.py`
  `shared-tail` 2 / 1 / 0 as alice and as admin; on a fresh public fab71 anonymous 61 / 0 / 0,
  `realdata-anonymous` 739 / 0 / 5, `shared-tail` as a visitor 3 / 0 / 0; every DIFFERENT is
  D9115's. Workspace tests with MySQL 2213
  passed / 0 failed of 2213 announced, nginx routing ok, fmt and clippy clean.

## 2026-12-24 (Differential's tail 2)
Branch `wip/differential-tail-2`, from `rust-port` a5e1acf310. Census with `fallback-sweep.py
--differential` (Differential's pages, forms, lists and changesets, the clients' `differential.*`
reads in JSON and form encoding, and their writes on every real revision: reviews, author
actions, by ID, PHID and monogram, `createcomment`, `setdiffproperty`, `createrawdiff`,
`creatediff`; as alice, admin, emilio and valentin), `--ajax`, and `--differential --viewers
anonymous --no-writes` on a public copy; rust/FALLBACK_AUDIT.md has the tables.

- **`differential.revision.edit` by PHID** (Lando's `objectIdentifier`), through the revision
  query; unknown PHIDs are PHP's `No object exists with PHID`.
- **Policy exceptions of hidden revisions** in `revision.edit`, `getcommitmessage`,
  `getcommitpaths`, `query`, `getrevision`, `createcomment`, `updaterevision`: PHP's
  `[You Shall Not Pass: Restricted Differential Revision]` with its opaque explanation.
- **Form-encoded limits** of `edge.search` (Lando's stack lookups, `"10000"`) and
  `transaction.search`, echoed as PHP 8.4's `min()`/`max()` return them.
- **The history form's `?vs=on&id=`** on the revision page (`getInt()` reads 0).
- **`engine=source`** and other non-Jupyter engines the viewer picks: saved in the view state,
  rendered as builtin.
- **"Download Raw Diff" for logged-out visitors** of a public install.
- **Census**: GET/Conduit/writes 2,394 → 2,071 of 33,361 requests (1,379 without the 690
  forced-encoding requests the Ajax sweep's own view states caused on the same copy and two
  deadlocks between the census's concurrent writes; most of what's left is census artefacts,
  view options sent as GET parameters, then `?reviewers=<username>` 120); Ajax 272 → 38 of
  12,429 (D9124's view states PHP fails on, previews on drafts); visitors: the 136 downloads
  are Rust's. `fallback-sites.py`: Differential 896 → 894.
- **Parity**: `parity/writes/differential-tail-2-alice.json` (25 same),
  `differential-tail-2.json` (admin, 10 same), `parity/web-writes/changeset-engines-alice.json`
  (13 same, 2 Jupyter left to PHP), `parity/web-writes-public/raw-files-anonymous.json` (+7:
  6 same, a comparison left to PHP); 11 `vs=on` pages of real revisions joined page-compare's
  `realdata` and `realdata-anonymous` lists, all same.
- Shared files touched: `scripts/fallback-sweep.py`, `scripts/page-compare.py`,
  `phab-conduit/src/edit.rs` (`has_phid_type` public).
- Checks (release build of f1b75e6bb5): parity-all.sh on fresh fab65 and fab66, writes 1489 / 28 / 0
  of 1517, web-writes 2318 / 75 / 0 of 2393 (the two Jupyter scenarios are the new ones left to
  PHP). page-compare on a fresh fab67: alice 861 / 5 / 4, admin 923 / 11 / 4, common 64 / 15 / 0,
  after `seed-herald-tail.py` realdata 459 / 0 / 4 (the 11 `vs=on` pages, all same); on fab68
  after `seed-public-install.sh`: anonymous 61 / 0 / 0, realdata-anonymous 750 / 0 / 5; every
  DIFFERENT is D9115's. Workspace tests with MySQL 2211 passed / 0 failed of 2211 announced,
  nginx routing ok, fmt and clippy clean.

## 2026-12-24 (search, flags, subscriptions and policies: the actions)

Branch `wip/search-tail-2`, from `rust-port` 989fc4875a: the second pass on the "Search, flags,
subscriptions, policies" family of the audit, ranked by the action links real pages draw
(`fallback-sweep.py --search-actions`).

- **Census** (`--search-actions`): from 2,029 Rust pages per viewer (every revision, project,
  file, Herald rule, commit, repository, build plan, buildable, their edit forms, the search
  pages), the policy explanations and custom policy dialogs, subscribe, unsubscribe and mute
  forms, subscriber lists, flag dialogs and saved query actions they link, asked as browsers ask
  them (dialogs, then their posts), as alice, admin, emilio and valentin. Before (fresh copy):
  9,363 requests, 5,305 fall back; alice 1,038 Rust / 1,333 PHP, the rest by page references:
  subscribing to and muting files and Herald rules (nginx) 1,700, their flag dialogs 1,120,
  projects' custom policy dialogs 143. After (fresh copy): alice 1,912 / 459 (muting files 154,
  commits', plans' and buildables' actions 134, users', commits' and the plan's custom policy
  dialogs 101, the census subscribing again 65). The census writes: the later viewers see what
  alice wrote (files and rules whose timelines hold a subscription go to PHP, as before). The dump
  has no saved or named query, flag, dashboard or panel.
- **Ported**: subscribe and unsubscribe on files and Herald rules through their editors (the
  edges, Herald on rules, the publish task) with PHP's "Automatically Subscribed" dialog; muting
  Herald rules; the mute dialog of files; flag dialogs of files, Herald rules, commits and build
  plans; the custom policy dialog of existing projects.
- **Bug fixed**: flag notes kept a browser's CRLF; PHP's `getStr()` stores LF.
- **Left to PHP**: muting files (`PhabricatorFileEditor` has no `core:edge`: PHP answers a 500
  or an exception dialog), subscriptions to commits and build plans, object Herald rules,
  deleted files, objects the viewer can't see or which don't exist, subscriptions without effect,
  the custom policy dialogs of users, commits, plans and other types, the timelines of files and
  rules with subscription transactions, saved query actions (none in the dump), `/search/handle/`.
- New: `parity/web-writes/search-tail-2-alice.json` (47 scenarios) and `search-tail-2.json`
  (admin, 9), page-compare list `search-tail-2` (13 pages), `fallback-sweep.py --search-actions`,
  nginx `/subscriptions/(add|delete|mute)/PHID-(DREV|FILE|HRUL)`.
- **Checks** (release build of f469905757): full `parity-all.sh` on two fresh copies (fab73,
  fab74): writes 1454 / 28 / 0 (1482), web-writes 2387 / 82 / 0 (2469: search-tail-2-alice
  39 / 8 / 0, search-tail-2 8 / 1 / 0), verdicts == scenarios. page-compare on a fresh fab72: alice
  861 / 5 / 4, admin 923 / 11 / 4, common 64 / 15 / 0, after `seed-herald-tail.py` `realdata`
  455 / 32 / 4, `search-tail-2` 10 / 3 / 0 as alice and as admin; on a fresh public fab72
  anonymous 61 / 0 / 0, `realdata-anonymous` 772 / 15 / 5; every DIFFERENT is D9115's.
  Workspace tests with MySQL 2216 passed / 0 failed (2216 announced), nginx routing ok, fmt and
  clippy clean.

## 2026-12-24 (Dashboards, panels and menus, second pass)
Branch `wip/dashboards-tail-2`, from `rust-port` 989fc4875a. The dump still has no dashboard,
panel or portal: real users reach the home menu's 20 global items. The census
(`fallback-sweep.py --dashboards`) ran on fresh copies as they are and after
`seed-wide-dashboards.php`; rust/FALLBACK_AUDIT.md has the tables.

- **Query panels of five more engines**: Herald rules and webhooks, notifications (the builder's
  box, without "Mark All Read"), repository identities and portals (builtin queries, with and
  without limits, logged-in viewers who can use the application); saved commit queries.
- **The builtin home page item** (`/home/menu/view/<id>/`): `PHUIHomeView`, shared with `/`.
- **Item forms' tokens**: application items whose class PHP doesn't have (the dump's Diviner and
  Pholio items, "Unknown Object (Application)"), form items whose key names no datasource result
  ("Unknown Object (????)").
- **Panel timelines with edits** of query, text and tab panel properties ("edited this Panel.").
- **Census**: real data 6 requests left to PHP → 0; seeded 247 → 0.
- **Parity**: `dashboard-query-panels.json` 164 / 0 / 0 as admin and alice (124 same before);
  the dashboard and menu write corpora 358 / 1 / 0 on a fresh copy.
- New: `seed-wide-dashboards.php` seeds panels edited after their creation (W83-W85);
  page-compare's `dashboards` list adds `/home/menu/view/3/`, the Diviner and Pholio item forms,
  alice's favorites form item and W83-W85, `realdata` the three home menu pages;
  `ajax-compare.py --dump DIR`.
- Left to PHP: dashboards with tags, panels of engines whose lists Rust doesn't draw (files,
  dashboards, panels...), saved queries of other engines, logged-out visitors' panels of most
  engines, overheated panel queries, "Manage Portal", tokens of real forms.
- **Checks** (release build of 09cae8cadc): full `parity-all.sh` on two fresh copies (fab66,
  fab67): writes 1454 / 28 / 0 (1482), web-writes 2340 / 73 / 0 (2413), verdicts == scenarios.
  page-compare on a fresh fab68: alice 861 / 5 /
  4, admin 923 / 11 / 4, common 64 / 15 / 0, after `seed-herald-tail.py` `realdata` 457 / 33 / 4
  (three home menu pages added: the item forms same, the builtin home item PHP's because the
  Herald seed's feed stories are, as `/` is), after `seed-wide-dashboards.php` dashboards as
  admin 199 / 9 / 0 and as alice 193 / 15 / 0 (was 156 / 42 / 0 and 148 / 50 / 0); on a fresh
  public fab69 anonymous 61 / 0 / 0, `realdata-anonymous` 772 / 15 / 5; every DIFFERENT is
  D9115's. Workspace tests with MySQL 2213 passed / 0 failed (2213 announced), nginx routing ok,
  fmt and clippy clean.

## 2026-12-25 (Harbormaster's tail 2: CI bots)
Branch `wip/harbormaster-tail-2`, from `rust-port` 539ea83612. Census with the new `fallback-sweep.py
--harbormaster` (Harbormaster's pages, buildables and revisions with builds, the bots' reads in JSON
and form encoding as libmozdata sends them, then their writes on 40 diffs: `queryautotargets` of
`arcanist.lint`/`arcanist.unit`, lint, unit and coverage messages, `work`/`pass`, URI artifacts;
then everything again), as alice, admin and emilio; rust/FALLBACK_AUDIT.md has the tables.

- **`harbormaster.queryautotargets` creates what it returns** (`engine/autobuild.rs`): the
  `arcanist` autoplan, its steps, the diff's buildable and the build, whose worker tasks run in
  process as PHP's `setRunAllTasksInProcess(true)` (`Sim::run_in_process()`: the build worker, the
  new Arcanist targets' worker, each task saved then archived). Before, every new diff's first call
  went to PHP.
- **Build variables of revisions in a repository** (`repository.*`): builds of Mozilla's revisions
  (all in a repository) were PHP's in the worker; now Rust's, but for remote URIs `PhutilURI` would
  rewrite.
- **Duplicate artifact keys**: MySQL's error as PHP shows it (`#1062: ...`).
- **Build pages of Arcanist targets**: their empty configuration as PHP renders it.
- **Census**: 172 of 1,544 requests → 104 of 7,938 (the second pass of reads on the 42 new
  buildables included); autotargets 120 → 0 (6 racing calls on the new autoplan: Rust rolls back,
  PHP answers); what's left is log views with line ranges and pages nginx doesn't route, log
  renderings and dialogs asked as pages, the autoplan's page. `fallback-sites.py`: Harbormaster
  197 → 200 (narrow guards replace the broad one).
- **Parity**: `parity/writes/harbormaster-tail-2.json` (admin, 14: 11 same, 3 left to PHP),
  `harbormaster-tail-2-alice.json` (3 same); `worker-parity.py --harbormaster` 49 same (the new
  repository scenarios included); page-compare's new `harbormaster-tail-2` list after
  `seed-harbormaster-tail-2.py`: 29 / 0 / 0 as admin and alice.
- Shared files touched: `scripts/fallback-sweep.py`, `scripts/page-compare.py`,
  `scripts/worker-parity.py`, `apps/differential/src/repository.rs` (`remote_uri()`,
  `round_trips()` moved from Diffusion).
- Checks (release build of de4aba3a9c): parity-all.sh on fresh fab72 and fab73, writes 1566 / 42 / 0
  of 1608, web-writes 2353 / 75 / 0 of 2428, verdicts == scenarios. page-compare on a fresh fab74: alice
  861 / 5 / 4, admin 923 / 11 / 4, common 64 / 15 / 0, after `seed-herald-tail.py` realdata
  466 / 32 / 4, after `seed-harbormaster-tail.py` harbormaster-tail 32 / 1 / 0 (admin) and
  33 / 0 / 0 (alice), after `seed-harbormaster-tail-2.py` harbormaster-tail-2 29 / 0 / 0 (both); on
  fab70 after `seed-public-install.sh`: anonymous 61 / 0 / 0, realdata-anonymous 783 / 15 / 5;
  every DIFFERENT is D9115's. Workspace tests with MySQL 2220 passed / 0 failed of 2220 announced,
  nginx routing ok, fmt and clippy clean.

## 2026-12-25 (Herald's tail, second pass)
Branch `wip/herald-tail-2`, from `rust-port` 5c29cd389d. The census is `fallback-sweep.py
--herald` (new): first the dump's rules (27 enabled, all revision rules, 22 global and 5
personal; 27 / 27 evaluated by Rust, before and after), then Herald's pages, forms, dialogs,
transcripts and test console as four viewers; rust/FALLBACK_AUDIT.md has the tables.

- **Diff rules** (`HeraldDifferentialDiffAdapter`) in `differential.creatediff`,
  `differential.createrawdiff` and the web diff form, which went to PHP once any diff rule was
  enabled: global rules repeating every time, every field of the adapter, "Block diff with
  message" as PHP's validation error before any write, no transcript (as PHP).
- **The rule editor**: "Another Herald rule" (H2, a real rule, is now Rust's), tags added and
  removed, comment content; "Call webhooks", "Run build plans", "Request AI review" for global
  rules, with webhook and build plan tokens.
- **Disable and enable dialogs** as Phabricator-style pages.
- **Census** (requests left to PHP, 4 viewers): 538 → 488; "a Herald condition not ported"
  2 → 0, GET disable dialogs 48 → 0; the rest is the test console of projects, commits and
  rules (360), other adapters' rule forms (44), transcripts' transaction views (44).
- **Parity**: `herald-diffs.json` + `herald-diffs-alice.json` 32 / 5 / 0 (37);
  `herald-rule-forms.json` (web) 11 / 1 / 0.
- New: `fallback-sweep.py --herald`; page-compare's `realdata` adds `HERALD_TAIL_2_PAGES` (the
  forms of `seed-herald-tail.py`'s rules, two dialogs).
- Left to PHP: personal, object and non-"every" diff rules, Subversion and non-UTF-8 diffs;
  "Add comment"; other adapters' rules, forms and test consoles; object rules.
- **Checks** (release build of the branch's tip): full `parity-all.sh` on two fresh copies (fab73,
  fab74): writes 1584 / 44 / 0 (1628), web-writes 2411 / 85 / 0 (2496), verdicts == scenarios.
  page-compare on a fresh fab72: alice 861 / 5 / 4, admin 925 / 9 / 4 (H2's form and a disable
  dialog now Rust's), common 64 / 15 / 0, after `seed-herald-tail.py` `realdata` 476 / 33 / 4
  (the 8 new pages same); on a fresh public fab70 anonymous 61 / 0 / 0, `realdata-anonymous`
  783 / 15 / 5; every DIFFERENT is D9115's. Workspace tests with MySQL 2223 passed / 0 failed
  (2223 announced), nginx routing ok, fmt and clippy clean.

## `wip/feed-tail-2`: feed and notifications, second pass (2026-12-25)

Branch `wip/feed-tail-2`, from `rust-port` c9d7051941. The dump alone leaves 21 of 938 feed URLs to PHP; what users write sends far more: after the Herald seed, `/`, `/home/` and the wide dashboards fell back ("feed stories Rust can't render"); after alice's subscriptions every file and Herald rule page (149 / 592 requests); after the project census writes 443 feed URLs (1,733 requests, project descriptions); after the Differential census writes 202 (773, reviewer changes). Details and tables in FALLBACK_AUDIT.md, "Feed and notifications 2".

- **Ported**: revision stories' retitles, reviewer changes (an inline `PHUIHandleListView`), edges and view and edit policies; project description stories (pages, notification menu, `feed.query` text); `core:subscribers` in file and Herald rule timelines (up to four subscribers, `PieceTimeline`). Its own Home item and notification panels were dropped at the merge of `rust-port` f4cab270f3 for `wip/dashboards-tail-2`'s.
- **Bug fixed**: story tags merged every round's projects into one edge query, whose plan ordered edges of the same second unlike PHP's per-round queries.
- **After**: `--feed` after the project writes 19 / 73 (the dump's), after the Differential writes 40 / 153 (`feed.for_email` without `lando.url`, `html` views, project tokens, a cursor); files and rules 0; `--dashboards` 65 → 53 before the merge.
- **Left to PHP**: edge metadata not starting with `edge:type`, more than four subscribers in a title, project custom fields other than the description, Harbormaster story titles, the `html` views, `/feed/transactions/`.
- New: `parity/web-writes/feed-tail-2-alice.json` (52 scenarios: 45 same, 7 left to PHP), `parity/writes/feed-tail-2-text-alice.json` (10: 8 same, 2 left to PHP), page-compare `realdata` gains 8 pages (`FEED_TAIL_2_PAGES`).
- **Checks** (release build of 586d78cc0e; later commits change only tests, scripts and docs): `parity-all.sh` on two fresh copies (fab65, fab66): writes 1560 / 41 / 0 (1601), web-writes 2445 / 91 / 0 (2536), verdicts == scenarios. A first run had one DIFFERENT in `herald-actions` ("Herald tags D50 while the edit tags it too", the publish task's data, a path this branch does not touch) while page-compare ran on another copy; that corpus was 48 / 48 same three times on a fresh copy, and the whole second run is clean. page-compare on a fresh fab67: alice 861 / 5 / 4, admin 923 / 11 / 4, common 64 / 15 / 0, then `seed-herald-tail.py` and realdata 474 / 32 / 4 (8 pages more, all same); on fab68 after `seed-public-install.sh`: anonymous 61 / 0 / 0, realdata-anonymous 783 / 15 / 5; every DIFFERENT is D9115's. Workspace tests with MySQL 2222 passed / 0 failed (2222 announced), nginx routing ok, fmt and clippy clean.
- **After the merge of `rust-port` f4cab270f3** (release build of 50aa17e99b): `parity-all.sh` on two fresh copies writes 1574 / 44 / 0 (1618), web-writes 2445 / 91 / 0 (2536), verdicts == scenarios; page-compare on a fresh copy alice 861 / 5 / 4, admin 923 / 11 / 4, common 64 / 15 / 0, after `seed-herald-tail.py` realdata 477 / 32 / 4, after `seed-harbormaster-tail.py` and `seed-wide-dashboards.php` dashboards 206 / 2 / 0 as admin and 202 / 6 / 0 as alice; on a public copy anonymous 61 / 0 / 0, realdata-anonymous 783 / 15 / 5; every DIFFERENT is D9115's. Workspace tests 2224 passed / 0 failed (2224 announced), nginx routing ok, fmt and clippy clean.

## 2026-12-25 (Projects' tail 2: search forms, security groups' cards, visitors)

Branch `wip/projects-tail-2`, from `rust-port` f4cab270f3: a second pass on Projects, ranked by what
the copy's real projects (reviewer groups, `secure-revision`, the BMO security groups only its
members see) make users and clients still send to PHP.

- **Census before** (fresh copy; alice, admin, emilio, valentin): project pages 1,288 requests, 0
  fall back; `fallback-sweep.py --projects` (now with member adds and removals, watcher removals,
  locks, more `project.search`/`project.query` calls) 6,706, 158 (the picture form 143,
  `project.edit` of hidden projects 7, policies excluding the actor 4, `project.query`'s offset 2,
  new projects with policies 2); `--search` 8,345, 1,223, of which 288 about projects (the
  datasources of search forms 240, policy explanations of hidden projects 36, the security groups'
  hovercards 6, handles of hidden projects 6); visitors of the public copy: 845 of 923 project
  requests "logged out".
- **Ported**: the typeaheads of search forms (`PhabricatorProjectLogicalDatasource`, project-or-user
  functions, revision reviewers and responsible users, Diffusion's auditors); hovercards of projects
  whose view policy is a project the viewer sees; policy explanations and `project.edit` of projects
  the viewer can't see (PHP's policy exception); visitors get PHP's login page on the project forms
  and dialogs PHP shows only to users. `viewer()` is no longer offered to visitors in typeaheads
  (PHP doesn't).
- **Census after** (fresh copy, release build): `--projects` 6,698, 151 (the picture form 143,
  policies excluding the actor 4, `project.query`'s offset 2, new projects with policies 2);
  `--search` 8,345, 941 (projects: handles of hidden projects 6); visitors 465 of 923 (workflow
  posts, the profile menus' configuration, the lock dialog, removal dialogs with a query string).
- **Left to PHP**: the picture form (GD, builtins in `find`'s order), policies excluding the actor,
  new projects with policies, `project.query` offsets, typed typeahead functions, handles of hidden
  projects, the lock dialog for visitors, visitors' Ajax posts, the profiles' feed stories after
  writes (`wip/feed-tail-2`).
- New: `parity/ajax/projects-tail-2.json` (159: same as alice and as admin),
  `parity/writes/projects-tail-2-alice.json` (7), page-compare's `projects-tail-2` (13 / 0 / 0 as
  alice and as admin) and `projects-tail-2-anonymous` (21 / 5 / 0) lists.
- **Checks** (release build of the branch): full `parity-all.sh` on two fresh copies (fab72,
  fab73): writes 1573 / 42 / 0 (1615: projects-tail-2-alice 7 / 0 / 0), web-writes 2401 / 83 / 0
  (2484), verdicts == scenarios;
  page-compare on a fresh fab74: alice 861 / 5 / 4, admin 923 / 11 / 4, common 64 / 15 / 0, after
  `seed-herald-tail.py` realdata 468 / 33 / 4, after `seed-projects-tail.py` projects-tail admin
  12 / 1 / 0 and alice 13 / 0 / 0, projects-tail-2 13 / 0 / 0 (both); on a fresh public fab74:
  anonymous 61 / 0 / 0, realdata-anonymous 783 / 15 / 5, projects-tail-2-anonymous 21 / 5 / 0;
  every DIFFERENT is D9115's. Ajax corpora (typeaheads, hovercards, policy dialogs, search
  typeahead) unchanged or better, 0 DIFFERENT. Workspace tests with MySQL 2223 passed / 0 failed of
  2223 announced, nginx routing ok, fmt and clippy clean.

## 2026-12-25 (People and settings' tail, second pass)
Branch `wip/people-tail-2`, from `rust-port` 1e9ad0cbd9. Census `fallback-sweep.py --people`
(alice, admin, emilio, valentin; it now draws PHP's own picture form once first, so the builtin
images exist as on real installs): 9152 requests, 721 left to PHP (274 URLs) → 349 (178 URLs);
rust/FALLBACK_AUDIT.md has the table.

- **The profile picture form** (`GET /people/picture/<id>/`, `people_picture.rs`) in the
  Phabricator style: current picture, builtin images, default picture, upload form; for the user
  themself and administrators of bots and lists. Census 368 → 0. Left to PHP: builtin images PHP
  never wrote, external accounts with pictures, files whose visibility Rust can't tell, workflow
  requests; choosing another picture and uploading (PHP's image library).
- **"SSH Public Keys"** settings panel (list and actions menu, routed by nginx); upload,
  generation and revocation stay PHP's.
- **Administrators' settings of bots**: the SSH keys and Conduit API tokens panels, with the menu
  of `isManagementPanel()` and the username crumb; other panels of bots and lists, posts, to PHP.
  Non-administrators' refusal names PHP's "Administrators" policy.
- **Unknown panel keys** go to PHP (Rust drew the first panel).
- **Parity**: `people-tail-2-alice.json` 11 / 6 / 0 (17), `people-tail-2.json` (admin) 6 / 6 / 0
  (12); page-compare's `people-tail` list (4 new pages) 13 / 0 / 0 as alice and admin, 5 / 8 / 0 as a
  visitor of a public install.
- Left to PHP: authentication (by rule), picture choices and uploads, the Owner datasources and
  browse dialogs, settings panels as workflow requests, global default settings, preference
  panels of bots and lists, dates and the relevance order in people searches, "users who can't
  be reached" on disabled and unapproved users' profiles (the shared handle loader: the top real-use
  item left, Shared code).
- **Checks** (release build of the branch's tip): full `parity-all.sh` on two fresh copies (fab66, fab67):
  writes 1598 / 47 / 0 (1645), web-writes 2428 / 97 / 0 (2525), verdicts == scenarios.
  page-compare on a fresh fab68: alice 861 / 5 / 4, admin 925 / 9 / 4, common 64 / 15 / 0, after
  `seed-herald-tail.py` `realdata` 476 / 33 / 4, `people-tail` 13 / 0 / 0 (alice and admin); on a
  fresh public fab69 anonymous 61 / 0 / 0, `realdata-anonymous` 783 / 15 / 5, `people-tail` as a
  visitor 5 / 8 / 0; every DIFFERENT is D9115's. Workspace tests with MySQL 2227 passed / 0 failed
  (2227 announced), nginx routing ok, fmt and clippy clean.

## `wip/files-tail-2`: Files, second pass (2026-12-25)

Branch `wip/files-tail-2`, from `rust-port` 256c205819. `fallback-sweep.py --files` now also asks the list (builtin queries, advanced search, links' parameters, search form posts), every file's edit and delete forms and the detach dialogs. Details and tables in rust/FALLBACK_AUDIT.md, "Files' tail, second pass".

- **Ported**: policy exceptions of Ajax requests outside a workflow as PHP's Ajax error (`PhabricatorAjaxRequestExceptionHandler`, `rejectObject()`'s message), so documents of hidden files are PHP's exception (Ajax error or 403 page); `file.info`, `file.download` and `file.search` of files attached to build logs (through `HarbormasterBuildLogQuery`, `set_object_checker`); the JSON and Remarkup engines on file pages; the upload dialog as a page; the file search form's posts (the query saved, then `/file/query/<key>/#R`) and `/file/query/advanced/`.
- **Census** (on the 10,025 requests of the earlier sweep): 2,079 → 1,562 left to PHP (hidden documents 421 → 0, engines 148 → 0, build logs' files in Conduit 12 → 0, the upload dialog's page 8 → 0); with the new requests, 1,598 of 11,689. What remains: thumbnails not made yet (1,416, GD), JSON PHP rejects with JsonLint's message (144), detach dialogs of files seen through repositories (28), `?name=` and dates in searches (8), empty raw diffs (2, PHP's 500).
- **Left to PHP**: as above, plus subscriptions without effect and mutes on files, storage other than MySQL, profile pictures.
- New: `parity/web-writes/files-tail-2.json` (30: 28 same, 2 left to PHP), `files-tail-2-alice.json` (23: 20 same, 3 left to PHP), `parity/writes/files-tail-2.json` and `files-tail-2-alice.json` (8 + 8 same).
- **Checks** (release build of 9c7a3ba643; later commits change only tests and docs): `parity-all.sh` on two fresh copies (fab71, fab72): writes 1622 / 49 / 0 (1671), web-writes 2504 / 97 / 0 (2601), verdicts == scenarios. page-compare on a fresh fab70: alice 861 / 5 / 4, admin 925 / 9 / 4, common 65 / 14 / 0, then `seed-herald-tail.py` and realdata 484 / 33 / 4; on a fresh fab70 after `seed-public-install.sh`: anonymous 61 / 0 / 0, realdata-anonymous 783 / 15 / 5; every DIFFERENT is D9115's. Workspace tests with MySQL 2229 passed / 0 failed (2229 announced), nginx routing ok, fmt and clippy clean.

## 2026-12-25 (Differential's tail 3: moz-phab's reorganisations, previews, moves)

Branch `wip/differential-tail-3`, from `rust-port` 76f4edf1aa: a third pass on Differential, ranked
by what moz-phab, reviewers and the revision pages still send to PHP.

- **Census before** (fresh copies; `fallback-sweep.py --differential` as alice, admin, emilio and
  valentin, now with moz-phab's creation and reorganisation, resign, commandeer, close and reopen):
  1,479 fall back, of which the census's changeset view options 1,190, `?reviewers=<username>`
  120, bug IDs of dump users without a BMO account 54, moz-phab's reorganisation ("transactions not
  ported") 29, seeded diffs with a source control path 44, blocking reviewers of refused creations
  16; Ajax 38 (D9124's contexts 32, previews on drafts 6); visitors 586 (login pages by design 302,
  view options 250). The dump has no file moved to another directory; Mozilla's revisions have many.
- **Ported**: later `parents`/`children` transactions of the same edge type merged as
  `mergePHIDOrEdgeTransactions()` (moz-phab's `children.set` twice, `children.remove` then
  `children.set`); creation refusals with stack edges and `blocking()` reviewers; previews of
  comments on drafts; mentions of users who can't see the revision exiled as `didMarkupText()`
  does (the crossed eye, each user's own policy check); files moved and copied to other
  directories, copy sources and multicopies in the table of contents (`newTreeVector()` with
  `PhutilEditDistanceMatrix`). Revision pages with a merge conflict status to show go to PHP
  (Rust drew them without the row).
- **Census after** (fresh copies, release build): 1,379 (the census's view options 1,190,
  `?reviewers=` 120, seeded diffs 44, others 25: the creations, reorganisations and blocking
  reviewers are Rust's); Ajax 32 (D9124's contexts); visitors 586, unchanged. Sites in
  `fallback-sites.py`: Differential 900 → 903 ("comments on drafts" gone; the merge conflict
  statuses, unusual moves and the merges PHP keeps added).
- **Left to PHP**: `?reviewers=<username>`, `?order=created`, `?limit=`; the census's changeset view
  options; bug IDs of users without a BMO account; comparisons of diffs with moves; the merge
  conflict status row; D9124's contexts; visitors' edit forms.
- New: `parity/writes/differential-tail-3-alice.json` (27), `parity/web-writes/draft-previews-alice.json`
  (9) and `draft-previews.json` (2), `seed-differential-tail-3.py` and page-compare's
  `differential-tail-3` list. Fixed on the way: page-compare's `realdata` listed
  `/home/menu/view/3/` twice.
- **Checks** (release build of the branch): full `parity-all.sh` on two fresh copies (fab72,
  fab73): writes 1636 / 53 / 0 (1689: differential-tail-3-alice 23 / 4 / 0), web-writes 2468 / 91 / 0
  (2559: draft-previews-alice 9 / 0 / 0, draft-previews 2 / 0 / 0), verdicts == scenarios;
  page-compare on a fresh fab74: alice 861 / 5 / 4, admin 925 / 9 / 4, common 64 / 15 / 0, after
  `seed-herald-tail.py` realdata 484 / 32 / 4 (one duplicate page fewer), timelines 3 / 0 / 0, after
  `seed-differential-tail-3.py` differential-tail-3 alice and admin: every revision, diff and
  changeset page same, comparisons left to PHP; on a fresh public fab74: anonymous 61 / 0 / 0,
  realdata-anonymous 783 / 15 / 5; every DIFFERENT is D9115's. Workspace tests with MySQL 2229
  passed / 0 failed of 2229 announced, nginx routing ok, fmt and clippy clean.

## 2026-12-25 (Shared rendering, second pass: users who can't be reached)
Branch `wip/shared-tail-2`, from `rust-port` 76f4edf1aa. The top real-use fallback `wip/people-tail-2`
left in Shared code: the shared handle loader sent to PHP every page naming a disabled, unapproved
or unverified user. The dump has none: `seed-shared-tail-2.py` (new) disables bob, unapproves carol
and unverifies dave; rust/FALLBACK_AUDIT.md has the tables.

- **Census** (fresh copy, alice, admin, emilio and valentin): unseeded, Shared reasons are 624 of
  13,440 requests falling back (`/search/handle/` of other objects 472, the edit engine's
  configuration pages 141, a few probes). Seeded, before: "users who can't be reached" 5,227
  requests on 1,049 URLs (default 3,537, `--feed` 896, `--people` 311, `--search` 483), mentions
  PHP marks 22, tokens of users Rust can't describe 32; after: none of them.
- **Ported**: user handles' availability as `PhabricatorPeopleUserPHIDType::loadHandles()` sets it
  (`disabled`, `no-email`) and `renderLink()` draws it (`handle-availability-*`, the bullet), for
  every page through the shared loader; disabled users' and archived projects' tokens
  (`TYPE_DISABLED`), unapproved and unverified users' plain tokens, disabled blocking reviewers'
  function tokens; the violet dot of mentions of users who can't be reached; manual user links
  which ignored the state (dashboards' authors, menu owners, the commit graph, identities, Conduit
  logs) and a disabled user's profile menu picture item.
- **After the independent review**: "no-email" kept as PHP's `isResponsive()` (the address counts whatever the configuration); exiled mentions on revisions are `wip/differential-tail-3`'s (merged in); texts with another context object are PHP's when they mention someone the object may hide from.
- **Left to PHP**: users who are away (calendar; none in the dump), `/search/handle/` of commits,
  files, diffs and Herald rules, the edit engine's configuration pages, comments mentioning inactive
  users.
- New: `parity/web-writes/shared-tail-2-alice.json` and `shared-tail-2.json` (pages, hovercards,
  previews and a comment naming the three users, made unreachable by each scenario's `sql`),
  `parity/ajax/shared-tail-2.json`, page-compare's `shared-tail-2` list.
- **Checks** (release build of the branch): full `parity-all.sh` on two fresh copies (fab66, fab67): writes 1613 / 49 / 0 (1662), web-writes 2503 / 97 / 0 (2600: shared-tail-2-alice 22 / 3 / 0, shared-tail-2 24 / 3 / 0), verdicts == scenarios; page-compare on a fresh fab68: alice 861 / 5 / 4, admin 925 / 9 / 4, common 64 / 15 / 0, after `seed-herald-tail.py` realdata 484 / 33 / 4, people-tail 9 / 0 / 0 (both), after `seed-shared-tail.py` shared-tail 2 / 1 / 0 (both), after `seed-shared-tail-2.py` shared-tail-2 alice 29 / 3 / 0 and admin 28 / 4 / 0, then realdata 475 / 42 / 4, alice 841 / 25 / 4, admin 907 / 27 / 4, timelines 3 / 0 / 0 (both), dashboards 199 / 9 / 0, diffusion-files 24 / 130 / 0, `ajax-compare.py` of `shared-tail-2.json` and `hovercards.json` 17 / 1 / 0 (both); on a fresh public fab69: anonymous 61 / 0 / 0, realdata-anonymous 783 / 15 / 5; every DIFFERENT is D9115's. Workspace tests with MySQL 2227 passed / 0 failed of 2227 announced, nginx routing ok, fmt and clippy clean.
- **Checks after the independent review** and the merge of `rust-port` (differential-tail-3), release build: full `parity-all.sh` on two fresh copies (fab77, fab78): writes 1652 / 53 / 0 (1705), web-writes 2589 / 110 / 0 (2699: shared-tail-2-alice 27 / 1 / 0 and shared-tail-2 29 / 1 / 0 with the previews of comments on D1 mentioning users who can and can't see it), verdicts == scenarios; page-compare on a fresh fab79: alice 861 / 5 / 4, admin 925 / 9 / 4, common 65 / 14 / 0, after `seed-herald-tail.py` realdata 483 / 33 / 4, people-tail 13 / 0 / 0 (both), after `seed-shared-tail.py` shared-tail 2 / 1 / 0 (both), after `seed-shared-tail-2.py` shared-tail-2 30 / 2 / 0 (both; D5's exiled bob now Rust's), then realdata 475 / 41 / 4, alice 848 / 18 / 4, admin 913 / 21 / 4, timelines 3 / 0 / 0 (both), dashboards 199 / 9 / 0, diffusion-files 24 / 130 / 0, `ajax-compare.py` of `shared-tail-2.json` and `hovercards.json` 17 / 1 / 0 (both), after `seed-differential-tail-3.py` differential-tail-3 17 / 1 / 0 (both); on a fresh public fab79: anonymous 61 / 0 / 0, realdata-anonymous 783 / 15 / 5; every DIFFERENT is D9115's. Workspace tests with MySQL 2235 passed / 0 failed of 2235 announced, nginx routing ok, fmt and clippy clean.

## `wip/transactions-tail-2`: transactions, edit engines and Conduit core, second pass (2026-12-25)

Branch `wip/transactions-tail-2`, from `rust-port` 3d16671038. Census with `fallback-sweep.py
--transactions` (alice, admin, mak, sthompson) and `--system` (alice, admin, mak) on fresh copies;
details and the table in rust/FALLBACK_AUDIT.md.

- **Ported**: the edit engines' form lists and builtin queries in the Phabricator style, for
  users and visitors (`edit_engines/mod.rs` on `search_page.rs`, which gained the controller's
  navigation items); PHP's policy exceptions of saved forms and of the sort pages, with each
  engine's create policy (calendar events, projects' `project.create`, files: no one); the
  Conduit console's documentation pages of the 46 methods which have them, PHP's HTML from the
  new `catalog/conduitdocs.json` (`generate-catalogs.php conduitdocs`, with the configuration and
  Spaces it was made with, checked on each request); `harbormaster.buildplan.edit` and
  `diffusion.commit.edit`'s unknown types and refused values (`phab_conduit::edit::list_value()`),
  unknown commits and repositories, and the editor's policy exception for plans the viewer
  can't edit (autoplans included).
- **Census**: `--transactions` 387 → 192 of 2,467 requests left to PHP (form lists 80, policy
  exceptions 48, create policies 24, `*.edit` errors 43 → 0); `--system` 422 → 284 of 7,182
  (documentation pages 138 → 0).
- **Left to PHP**: the pages nginx sends to PHP (form previews, field defaults, `nocreate`, the
  form of forms), the form lists' advanced search and saved queries, Conduit's console output
  and `output=human`, the edit methods' documentation pages for visitors, `R1`-style identifiers,
  objects the viewer can't see, `differential.revision.edit` list values (revision code).
- New: `parity/writes/transactions-tail-2.json` (32, admin) and `-alice.json` (35), all same;
  `parity/web-writes/transactions-tail-2-alice.json` (32), all same; page-compare's
  `transactions-tail-2` list (67 pages: 67 / 0 / 0 as alice and admin).
- **Checks** (release build of 1b7d35e8b3's code; later commits change only docs): full `parity-all.sh`
  on two fresh copies (fab66, fab67): writes 1696 / 49 / 0 (1745), web-writes 2554 / 108 / 0 (2662),
  verdicts == scenarios. page-compare on a fresh fab68: alice 862 / 4 / 4, admin 926 / 8 / 4,
  common 65 / 14 / 0, `transactions-tail-2` 67 / 0 / 0 as alice and admin, after
  `seed-herald-tail.py` realdata 485 / 32 / 4, after `seed-long-timelines.sh` timelines 3 / 0 / 0,
  `system-tail` (admin) 7 / 32 / 0; on a fresh fab69 after `seed-public-install.sh`: anonymous
  61 / 0 / 0, realdata-anonymous 784 / 14 / 5, the form lists and method pages as a visitor 35 / 19 / 0
  (the 19 edit methods' pages PHP's); every DIFFERENT is D9115's. Workspace tests with MySQL 2234
  passed / 0 failed (2234 announced), nginx routing ok, fmt and clippy clean.

## 2026-12-25 (System, other applications and workers, second pass)
Branch `wip/system-tail-2`, from `rust-port` db0b997da1: a second pass on "System and other apps"
and "Workers" (`fallback-sweep.py --system`); rust/FALLBACK_AUDIT.md has the tables.

- **Census** (fresh copies, alice, admin, emilio and valentin, then visitors of a public install):
  users 564 of 9,523 requests fell back, 544 after (412 once PHP drew each typeahead help page
  once, as production has); visitors 452 of 4,768, 368 after (302 warm).
- **Ported**: the typeahead help of every datasource from a catalog PHP generates
  (`catalog/typeahead.json`, `generate-typeahead-catalog.php`; composites filtered by their
  components' application view policies); `/search/` (the default query's results) and the
  advanced fulltext form (saving PHP's empty query); PHP's 400 for keyboard shortcuts without
  keys; bulk job lists and applications' policy dialogs for visitors of public installs;
  application pages with policy edits (their timeline, PHP's policy names) and Files' storage
  engines panel.
- **Bug fixed**: visitors got "Save Query" on saved fulltext results.
- **Workers**: nothing to port (the dump's queue only holds file indexing, Rust's already).
- **Left to PHP**: method documentation pages (`wip/transactions-tail-2`), fulltext searches from
  `GET /search/?query=`, commit-name jumps, daemon status writes, Search's configuration panel,
  mail to lists, the file domain on private installs, pagers' next URIs, the test datasource;
  `/status/` and `/res/` by design.
- New: page-compare lists `system-tail-2` and `system-tail-2-anonymous` (PHP draws the pages
  whose one-off markup it caches once first).
- **Checks** (release build of the branch): full `parity-all.sh` on two fresh copies (fab65,
  fab66): writes 1652 / 53 / 0 (1705), web-writes 2589 / 110 / 0 (2699), verdicts == scenarios;
  page-compare on a fresh fab67: alice 864 / 2 / 4, admin 928 / 6 / 4, common 65 / 14 / 0, after
  `seed-herald-tail.py` realdata 484 / 32 / 4, system-tail 7 / 32 / 0, system-tail-2 84 / 5 / 0
  (admin and alice); on a fresh public fab67: anonymous 61 / 0 / 0, realdata-anonymous
  785 / 13 / 5, system-tail-2-anonymous 92 / 7 / 0; every DIFFERENT is D9115's. Workspace tests
  with MySQL 2237 passed / 0 failed of 2237 announced, nginx routing ok, fmt and clippy clean.

## 2026-12-25 (Diffusion's tail, second pass)

Branch `wip/diffusion-tail-2`, from `rust-port` db0b997da1. Same census as `wip/diffusion-tail`
(`fallback-sweep.py --diffusion`, alice and admin) plus `--search` restricted to Diffusion objects;
rust/FALLBACK_AUDIT.md has the tables. Lando's and moz-phab's calls (`diffusion.repository.search`,
`diffusion.looksoon`) were already Rust's; neither calls `diffusion.commit.search`.

- **Commit hovercards** (`diffusion/hovercard.rs`): commits of repositories the viewer sees,
  Mercurial ones too (database only): message cut at 512 glyphs, repository, author and committer
  (users or identities), commit date, audit status; hidden ones the "Restricted" card.
- **Commit pages**: the Reviewer detail, identity and raw-name authors and committers, Reverts and
  Reverted By of visible commits; identity authors in history graphs.
- **Commit policy explanations** (`/policy/explain/PHID-CMIT-…`), dialog and page.
- **Typeaheads**: `DiffusionAuditorDatasource`, `DiffusionAuditorFunctionDatasource`,
  `DiffusionIdentityAssigneeDatasource`, routed.
- **Tags pages without tags** ("No Tags") and histories without commits.
- **Census**: `--diffusion` 680 → 590 of 2,645 requests left to PHP; `--search` 160 → 62 of 254.
  Left: Mercurial, R3's missing working copy, commit/ref/repository-function typeaheads, saved
  queries, repository forms, a tag's directory, `/search/handle/` of commits.
- New: `parity/ajax/commit-hovercards.json` (9 same as alice and admin), 30 more scenarios in
  `parity/ajax/diffusion-typeaheads.json` (59 / 3 / 0 both), `parity/web-writes/diffusion-tail-2-alice.json`
  (27 / 7 / 0), `parity/web-writes-public/diffusion-tail-2-anonymous.json` (7 PHP's: visitors keep
  PHP's answers), `phab-web/tests/hovercard.rs` (commit cards).
- Shared files touched: `nginx/rust-web.conf`, `scripts/test-nginx-routing.sh`,
  `phab-web/src/{datasource,hovercard}.rs`, `phab-web/src/system/policy.rs`.
- **Checks** (release build of the branch): full `parity-all.sh` on two fresh copies (fab72,
  fab73): writes 1652 / 53 / 0 (1705), web-writes 2618 / 115 / 0 (2733), verdicts == scenarios;
  page-compare on a fresh fab70: alice 862 / 4 / 4, admin 926 / 8 / 4, common 66 / 13 / 0, after
  `seed-herald-tail.py` realdata 483 / 33 / 4, after `seed-diffusion-files.sh` diffusion-files
  148 / 6 / 0 as alice and as admin (146 / 8 / 0 before: the tags of a commit without tags and an
  empty history now Rust's); on a fresh public fab71: anonymous 61 / 0 / 0, realdata-anonymous
  783 / 15 / 5, diffusion-files as a visitor 102 / 52 / 0; every DIFFERENT is D9115's.
  Workspace tests with MySQL 2238 passed / 0 failed of 2238 announced (after the checks, an
  empty history page past the end, `?offset=`, put back to PHP as before, and `styles.rs` updated
  for identity authors), nginx routing ok, fmt and clippy clean.

## 2026-12-26 (Search, flags, subscriptions and policies, third pass)

Branch `wip/search-tail-3`, from `rust-port` 615064fa89 with `wip/system-tail-2`, then `rust-port`
17878ea6d9 merged: a third pass on "Search, flags, subscriptions, policies"; rust/FALLBACK_AUDIT.md
has the tables.

- **Census** (fresh copies, alice, admin, emilio and valentin, then visitors of a public install):
  `--search` users 10,074 of 21,887 requests fell back, 9,712 after (almost all Diffusion cache
  files with the no-one policy, not real traffic); visitors 10,112 of 10,112 (all "logged out"),
  5,150 after; `--system` users 380 → 233, visitors 398 → 236 (with `wip/system-tail-2`).
- **Ported**: `GET /search/?query=` which isn't a jump (PHP's saved query from the request, same
  key, insert-only, its results at `/search/`); hovercards, typeahead results, objects' policy
  dialogs, subscriber lists and handle pages for logged-out visitors of public installs; the owner,
  revision status and repository-function typeaheads of search forms, and nginx routes for the
  search forms' typeaheads Rust already answered.
- **Left to PHP**: objects the viewer can't see, diffs' policies, custom policies for visitors,
  searches which might be jumps, fulltext searches with options, read-only installs, muting files.
- New: `parity/web-writes/search-tail-3-alice.json`, `parity/web-writes-public/search-tail-3-anonymous.json`,
  `parity/ajax/search-tail-3-typeaheads.json`, page-compare lists `search-tail-3` and
  `search-tail-3-anonymous`.
- **Checks**: full `parity-all.sh` on two fresh copies (fab65, fab66): writes 1718 / 53 / 1 (1772; the 1 is `herald-actions`' known flaky "Herald tags D50 while the edit tags it too", 48 / 0 / 0 on a fresh fab67), web-writes 2666 / 120 / 0 (2786: search-tail-3-alice 16 / 5 / 0), verdicts == scenarios; page-compare on a fresh fab67: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, after `seed-herald-tail.py` realdata 485 / 31 / 4, search-tail-2 10 / 3 / 0 and search-tail-3 16 / 0 / 0 (alice and admin); on a fresh public fab67 (session `none`): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5, search-tail-3-anonymous 27 / 1 / 0, system-tail-2-anonymous 92 / 7 / 0; every DIFFERENT is D9115's. Public corpora on a fresh public copy: search-tail-3-anonymous 63 / 10 / 0, the others unchanged with 0 DIFFERENT; `ajax/search-tail-3-typeaheads.json` 58 / 0 / 0 as alice, admin and a visitor. Workspace tests with MySQL 2243 passed / 0 failed of 2243 announced, nginx routing ok, fmt and clippy clean.

## 2026-12-26 (Logged-out visitors of public installs, sixth pass)
Branch `wip/logged-out-6`, from `rust-port` 615064fa89 (then `rust-port` 17878ea6d9 merged): row #4
of rust/FALLBACK_AUDIT.md's ranking, what visitors of a `policy.allow-public` install still got
from PHP; rust/FALLBACK_AUDIT.md has the tables, rust/SECURITY_REVIEW.md the choices.

- **Census** (`fallback-sweep.py`, every mode, as a visitor with PHP's anonymous session and one
  without any cookie, on a fresh public copy; `--ajax` and every mode now run as visitors): the
  anonymous visitor's requests to PHP 36,830 → 20,211 ("logged out" 35,680 → 18,992; "a login
  link Rust can't encode" 162 → 0); pages 257 → 56, Ajax 2,956 → 411, files 24,535 → 12,125,
  Diffusion 414 → 223, Differential 586 → 421, Harbormaster 81 → 56.
- **Ported** (Phabricator style, PHP's anonymous viewer): changeset Ajax with PHP's ephemeral
  view state (nothing read or saved, no render cache write); hovercards (when the visitor may use
  every application whose cards Rust draws) and typeaheads (as `wip/search-tail-3`, merged); file document Ajax and file pages with an
  engine; diff changeset lists (and their 404s); revisions' "Show Older"; Harbormaster plans and
  steps, builds, logs and results only for their 404s (PHP checks the plan's policy after loading
  the builds); login links of paths with a semicolon (`%3B`).
- **Left to PHP**: what PHP shows only to users (its login page: dialogs, edit forms, menus,
  file edit/delete/detach), policy dialogs, subscribers and handles (Search's area), Harbormaster
  pages Rust would draw, the log Ajax and commands, `/file/transforms/N/` (the visitor chrome's
  IDs differ), Diffusion's `lastmodified` (dates), commit refs and repository edit pages, view
  state changes, quotes and comment previews; visitors without a cookie post no CSRF token (PHP).
- New: `page-compare.py --viewer-pages logged-out-6-anonymous` (355 pages), ajax corpus
  `parity/ajax/logged-out-6-anonymous.json` (947 requests, with an anonymous session).
- **Checks** (release build of the branch, `rust-port` b9acb3e7b2 merged): full `parity-all.sh` on two fresh copies (fab73, fab74): writes 1719 / 53 / 0 (1772), web-writes 2666 / 120 / 0 (2786), verdicts == scenarios; page-compare on a fresh fab70: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, after `seed-herald-tail.py` realdata 485 / 31 / 4; on a fresh public fab70 (session `none`): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5, people-tail 5 / 8 / 0, projects-tail-2-anonymous 21 / 5 / 0, transactions-tail-2 35 / 32 / 0, search-tail-3-anonymous 27 / 1 / 0, system-tail-2-anonymous 92 / 7 / 0, logged-out-6-anonymous 227 / 128 / 0, after `seed-diffusion-files.sh` diffusion-files 131 / 23 / 0 (102 / 52 / 0 before: the login links of paths with `;`); `ajax/logged-out-6-anonymous.json` with an anonymous session 844 / 102 / 1; every DIFFERENT is D9115's. Public corpora (`web-writes-public/`) on a fresh public copy: 156 / 14 / 0. Workspace tests with MySQL 2244 passed / 0 failed of 2244 announced, nginx routing ok, fmt and clippy clean.

## 2026-12-26 (Differential, fourth pass: what the dump hides from the revision page)

Branch `wip/differential-tail-4`, from `rust-port` 1a1bdad248, then `rust-port` b9acb3e7b2 merged
(`wip/search-tail-3`); rust/FALLBACK_AUDIT.md has the tables.

- **Census** (fresh copies, release builds; alice, admin, emilio, valentin): `--differential`
  1,380 of 34,545 before, 1,378 after (the census's changeset view options 1,190, `?reviewers=`
  120, seeded diffs 44, others 24; the 2 gone were deadlocks between the census's own writes);
  `--ajax` 32 (D9124's contexts); default 108, none of them revision pages; realdata: nothing of
  Differential. The dump has none of what sends Mozilla's revision pages to PHP: merge conflict
  statuses, preferences, flags, uplift forms, recent updates, many subscribers, drafts on
  comparisons. `seed-differential-tail-4.py` (new) stores them.
- **Ported** (the revision page, byte for byte): the merge conflict status row (its stylesheet
  first, as PHP's controller requires it); the "Similar" tab (`loadOtherRevisions()`); comparisons
  hiding files with the viewer's draft inline comments (void drafts dropped); the paths panel
  shown (`nav-collapsed`, "History" selected); "Remove <color> Flag"; Mozilla's uplift request
  form; more than eight subscribers ("View All N Subscribers") and subscribers who can't see the
  revision ("No View Permission"). Fixed on the way: revision lists outside the search engine
  (Diffusion's "Recent Open Revisions", people profiles) showed merge conflicts PHP doesn't.
- **Left to PHP**: `?reviewers=<username>`, `?order=created`, `?limit=`; the census's changeset
  view options; D9124's contexts; project subscribers, flags of unknown colors, unusual uplift
  values; single-user view policies.
- New: `seed-differential-tail-4.py`, page-compare's `differential-tail-4` list (23 pages).
- **Checks** (release build of the branch with `rust-port` 34b07900cb merged, `wip/logged-out-6`): full `parity-all.sh` on two fresh copies (fab65, fab66): writes 1719 / 53 / 0 (1772), web-writes 2666 / 120 / 0 (2786), verdicts == scenarios; page-compare on a fresh fab67: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, after `seed-herald-tail.py` realdata 484 / 32 / 4, after `seed-differential-tail-3.py` differential-tail-3 17 / 1 / 0 (alice and admin), after `seed-differential-tail-4.py` differential-tail-4 22 / 1 / 0 (alice and admin; `/D53`'s single-user policy is PHP's); on a fresh public fab67 (session `none`): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5; every DIFFERENT is D9115's. Sites in `fallback-sites.py`: Differential 902 → 899. Workspace tests with MySQL 2244 passed / 0 failed of 2244 announced, nginx routing ok, fmt and clippy clean.

## 2026-12-26 (Harbormaster's tail 3: build logs, and what the worker leaves)
Branch `wip/harbormaster-tail-3`, from `rust-port` 8ef8b5adae, merged with 34b07900cb
(`wip/logged-out-6`). Census with `fallback-sweep.py --harbormaster` (alice, admin, emilio) and the
dump's worker tables (no Harbormaster task queued or archived); rust/FALLBACK_AUDIT.md has the
tables and the worker's analysis.

- **Log pages with a line range** (`/harbormaster/log/view/N/$A[-B]`, the link of every line
  number of a log): nginx didn't route them; now Rust's page, its behavior loading the range's
  fragment first. Visitors: the 404 only, as the page without a range; modern style: PHP.
- **Log fragments with "Show More" and "Follow Log" rows** (the Ajax of every log longer than 24
  lines, and of live logs): PHP's markup, the links' metadata in PHP's order and the icons' CSS
  package (`Resources::ajax_answer()`).
- **What stays PHP's**: `HarbormasterTargetWorker` of "Make HTTP Request" steps (the engine plans
  them, but no client reproduces cURL's answer as PHP logs it: header names as sent, gzip, 100
  Continue, cURL's error numbers, CA bundle and proxy); a live log's poll past its end; pages asked
  by hand (fragments, dialogs, step pages without an ID); the plan creation form for non-creators.
- **Census**: 101 of 7,925 requests → 97 of 7,997 (log line ranges 24 → 0; logs 3 and 4 add their
  render pages asked as pages). `fallback-sites.py`: Harbormaster 201 → 203 (3,760 → 3,762).
- **Parity**: `parity/ajax/harbormaster-tail-3.json` (13, after the new `seed-harbormaster-tail-3.py`):
  12 same, 1 left to PHP, as alice and admin; page-compare's new `harbormaster-tail-3` list: 13 / 0 / 0
  as alice and admin, 13 / 0 / 0 for visitors of a public copy (all 404s).
- Checks (merged with `rust-port` 61fbe8d5cc, `wip/differential-tail-4`; release build of
  0237d54d68): parity-all.sh on fresh fab72 and fab73, writes 1719 / 53 / 0 of 1772, web-writes
  2666 / 120 / 0 of 2786, verdicts == scenarios (the same before the merge). page-compare on a fresh
  fab74: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, after `seed-herald-tail.py`
  realdata 484 / 32 / 4 (one more redirect counted as PHP's than the last baseline, 485 / 31 / 4,
  stable over two runs, on the same pages both sides; the list has no Harbormaster page), after
  `seed-harbormaster-tail.py` harbormaster-tail 33 / 0 / 0 (alice) and 32 / 1 / 0 (admin),
  harbormaster-tail-2 29 / 0 / 0 (both, without its seed; was 26 / 3 / 0); harbormaster-tail-3 and
  the Ajax corpus on a fresh fab70 (above); on a fresh public fab71 anonymous 61 / 0 / 0,
  `realdata-anonymous` 786 / 12 / 5; every DIFFERENT is D9115's. Workspace tests with MySQL 2245
  passed / 0 failed (2245 announced), nginx routing ok, fmt and clippy clean.

## 2026-12-26 (Herald's tail 3: the test console, other adapters' forms, transcripts)
Branch `wip/herald-tail-3`, from `rust-port` 6e7bbaeb86 (`fabrique-20261226.5`), merged with
84c3b6bd0f (`wip/harbormaster-tail-3`). The census (`fallback-sweep.py --herald`) still finds 27
enabled rules, all revision rules, all evaluated by Rust: what Herald traffic sent to PHP was its
own pages. rust/FALLBACK_AUDIT.md ("Herald's tail 3") has the tables.

- **Test console**: objects no adapter tests (projects, users, repositories, files, buildables,
  panels) get PHP's "There are no available Herald events for this object."; Herald rules get the
  event "Herald Rules" and the dry run of `HeraldRuleAdapter` (`rule_dry_run()`: the transcript
  only) when no enabled rule is about rules. Phabricator style only.
- **Rule editor**: the creation forms of every adapter's global and personal rules from the
  catalog (their saves stay PHP's), PHP's "Invalid Rule Type", "Invalid Content Type" and
  "Rule/Content Mismatch" dialogs as pages, the "Can Manage Global Rules" policy exception.
- **Transcripts**: voids (`differential.revision.void`) titled with `getTitle()`'s default;
  other adapters' empty transaction lists.
- **What stays PHP's**: commits in the test console, rules about rules, saves of other adapters'
  rules, object rule forms, rule transaction titles in transcripts.
- **Census**: 484 → 21 of 13,158 requests (fresh copies). `fallback-sites.py`: 3,761 → 3,770
  (Herald 187 → 195, narrow guards).
- **Parity**: `parity/web-writes/herald-tail-3.json` 18 / 1 / 0 (19), `herald-tail-3-alice.json`
  18 / 0 / 0; page-compare's new `herald-tail-3` list 33 / 0 / 0 as alice and admin.
- Checks (merged tree, release build): parity-all.sh on fresh fab72 and fab73, writes 1719 / 53 / 0
  of 1772, web-writes 2702 / 121 / 0 of 2823 (2666 / 120 / 0 plus the new corpora), verdicts ==
  scenarios. page-compare on a fresh fab74: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0,
  after `seed-herald-tail.py` realdata 517 / 32 / 4 (484 / 32 / 4 as `wip/harbormaster-tail-3`
  counted it, plus the 33 new pages), herald-tail-3 33 / 0 / 0 (alice, admin); every DIFFERENT is
  D9115's. Workspace tests with MySQL 2247 passed / 0 failed (2247 announced), nginx routing 0
  non-ok of 486 ok, fmt and clippy clean.

## 2026-12-26 (Feed and notifications, third pass: stories about users and files)

Branch `wip/feed-tail-3`, from `rust-port` b8ec64e489 (then 61fbe8d5cc, `wip/differential-tail-4` merged). The dump and every census write leave the feed to Rust but for `feed.for_email` without `lando.url`, the `html` views, project tokens and cursors (53 of 3,099 URLs after all the writes); two everyday PHP forms wrote stories Rust couldn't load: an administrator renaming or promoting a user (every feed, `/`, `/home/`, story pages, profiles and `feed.query` then went to PHP for everyone: 22 URLs per viewer) and a user editing a file (stories, and notifications for its subscribers). Details in FALLBACK_AUDIT.md, "Feed and notifications 3".

- **Ported**: stories about users (renames, promotions, demotions; approvals, disabling and test notifications hidden as PHP hides them) and files (names, alternate texts, deletion, visibility, subscribers, comments) in the feed pages, story pages, profiles, the notification menu, `/notification/` and `feed.query`'s text and data; file handles; the People and Files icons.
- **Bugs fixed**: notification lists store each round's results by position, as `PhabricatorPolicyAwareQuery::execute()` does with the list `willFilterPage()` returns (PHP shows fewer notifications when an earlier round hid one); the home page's empty "No revisions found." list initializes its tooltips first, as PHP renders it.
- **After**: `--feed --unread 15` with a rename, a promotion and file edits made through PHP: 19 of 942 URLs (73 of 3,768 requests: `feed.for_email` 12, `html` views 4, project tokens 3).
- **Left to PHP**: files seen only through their attachments, thumbnails, renames with a non-string value, test notifications, phantom notifications, `feed.for_email` (pending decision), `FeedPublisherHTTPWorker` (only with `feed.http-hooks`, empty on the install).
- New: `parity/web-writes/feed-tail-3-alice.json` (45: 41 same, 4 left to PHP), `feed-tail-3.json` (34: 31 same, 3 left to PHP), `parity/writes/feed-tail-3-text-alice.json` (34: 29 same, 5 left to PHP), `seed-feed-tail-3.py` and page-compare's `feed-tail-3` list (13 pages, same as alice and admin).
- **Checks** (release build of 50f48ee4f5, `rust-port` 84c3b6bd0f merged: `wip/harbormaster-tail-3`): `parity-all.sh` on two fresh copies (fab65, fab66): writes 1748 / 58 / 0 (1806), web-writes 2738 / 127 / 0 (2865), verdicts == scenarios once `merge-checks`, whose run stopped on a failed request to the copy after 5 of 8 scenarios, was rerun on a fresh copy (8 / 0 / 0). page-compare on a fresh fab67: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, then `seed-herald-tail.py` and realdata 485 / 31 / 4, then `seed-feed-tail-3.py` and `feed-tail-3` 13 / 0 / 0 as alice and as admin; on a fresh copy after `seed-public-install.sh`: anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5; every DIFFERENT is D9115's. Workspace tests with MySQL 2247 passed / 0 failed (2247 announced), nginx routing 486 ok / 0 other, fmt and clippy clean.

## 2026-12-26 (People and settings, third pass: user transactions, the Browse Users dialog)

Branch `wip/people-tail-3`, from `rust-port` f9e18811cf, merged with e7aaa82013 (`wip/feed-tail-3`
and its review). rust/FALLBACK_AUDIT.md ("People and settings' tail, third pass") has the tables.

- **Manage page**: users with transactions (`user_transaction`) in the Phabricator style, their
  timeline titled as `PhabricatorUserTransaction` titles approvals, disabling, empowering, renames,
  test notifications and the profile's four fields; configured fields and other transactions stay
  PHP's.
- **Feed**: stories about the profile's fields ("updated"), with feed-tail-3's renames and
  promotions; other custom fields stay PHP's.
- **Browse Users** (`/typeahead/browse/PhabricatorPeopleDatasource/`, routed by nginx): the
  dialog, its `format=html` results and `select` tokens, byte for byte; later pages, more than a
  page of results, functions, other datasources and non-Ajax requests stay PHP's.
- **What stays PHP's**: admin actions and authentication (by rule), AnyOwner/NoOwner datasources
  and the other browse dialogs, settings workflow requests, unrouted panels, dates and the
  relevance order in people searches, the logs' advanced search.
- **Census** (`fallback-sweep.py --people`, fresh copies, 9,152 requests): 301 → 293 unseeded;
  after `seed-people-tail-3.py` and `seed-shared-tail-2.py` 317 → 293. `fallback-sites.py`:
  3,785 → 3,798.
- New: `seed-people-tail-3.py`, page-compare's `people-tail-3` list, `parity/ajax/people-browse.json`
  (11 / 3 / 0 as alice and admin); tests `styles.rs`, `feed.rs` `user_stories`, `typeahead.rs`
  `browse`.
- **Checks** (release build of bf357b6d57, `rust-port` e7aaa82013 merged): `parity-all.sh` on two
  fresh copies (fab67, fab68): writes 1748 / 58 / 0 (1806), web-writes 2774 / 128 / 0 (2902),
  verdicts == scenarios. page-compare on a fresh fab69: alice 865 / 1 / 4, admin 929 / 5 / 4,
  common 65 / 14 / 0, after `seed-herald-tail.py` realdata 518 / 31 / 4, herald-tail-3 33 / 0 / 0
  (alice, admin); after `seed-people-tail-3.py` people-tail-3 14 / 0 / 0 as alice and admin (the
  first alice pass found `/p/RuslanSemchenko/` different: the seed's feed stories were still being
  published between PHP's answer and Rust's; the same page compared again, and the list rerun,
  were the same); after `seed-feed-tail-3.py` feed-tail-3 13 / 0 / 0 (alice, admin); every
  DIFFERENT is D9115's. Workspace tests with MySQL 2251 passed / 0 failed (2251 announced), nginx
  routing 0 non-ok of 488 ok, fmt and clippy clean.

## 2026-12-26 (Files, third pass: JsonLint's messages, name searches, files with transforms)

Branch `wip/files-tail-3`, from `rust-port` bac1c1b319 (`fabrique-20261226.6`), merged with e7aaa82013 (`wip/herald-tail-3`, `wip/feed-tail-3`). Details and tables in rust/FALLBACK_AUDIT.md, "Files' tail 3".

- **Ported**: the JSON engine's messages over text it can't format (`PhutilJSONParser`: Arcanist's JsonLint parser and lexer, `files/jsonlint.rs`, checked against `tests/oracle/jsonlint.php`'s 673 texts), on file pages, documents and Diffusion, and `isProbablyJSON()` as PHP's (what JsonLint reads after `json_decode()` refused it); file name searches (`withNameNgrams()`) in `file.search`, the list's query strings and saved queries; `FileDeletionWorker` and the `files.ttl` collector destroy files with transforms as `PhabricatorFile::delete()` does.
- **Census** (`fallback-sweep.py --files` on fresh copies, 11,689 requests): 1,598 → 1,450 left to PHP (JSON messages 144 → 0, `?name=` 4 → 0); the default mode with `--file-ajax` (24,956 requests): 136 → 108; Files' tally over both: 208 → 32. What remains: thumbnails not made yet (1,416, GD), detach dialogs of files seen through repositories (28), relative dates in searches (4), empty raw diffs (2, PHP's 500).
- **Left to PHP**: as above, plus CDN and alternate-domain data (routing, by design), `/file/imageproxy/` and `/file/compose/`, invalid JSON over 64 KiB or with numbers beyond a float, names with more than 16 ngrams, thumbnails of thumbnails and files marked as several files' transforms, storage other than MySQL and local disk (S3: the user's decision).
- New: `parity/web-writes/files-tail-3.json` (50: 50 same), `parity/writes/files-tail-3.json` (10: 9 same, 1 left to PHP), five `FileDeletionWorker` scenarios (12 in all: 10 same, 2 left to PHP).
- **Checks** (release build of e168a6a7d2; later commits change docs and clippy style only): `parity-all.sh` on two fresh copies (fab70, fab71): writes 1757 / 59 / 0 (1816), web-writes 2827 / 125 / 0 (2952), verdicts == scenarios (a first run was void: the host's OOM killer stopped both copies' databases at 15:37 UTC, with other agents' copies). page-compare on a fresh fab72: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, then `seed-herald-tail.py` and realdata 518 / 31 / 4 (485 / 31 / 4 plus Herald's 33 pages); every DIFFERENT is D9115's. Workspace tests with MySQL 2251 passed / 0 failed (2251 announced), nginx routing 486 ok / 0 other, fmt and clippy clean.

## 2026-12-26 (Projects, third pass: visitors' workflow clicks, project.edit's refused policies)

Branch `wip/projects-tail-3`, from `rust-port` e7aaa82013, merged with d5cf2a7cf6
(`fabrique-20261226.7` and `wip/people-tail-3`). rust/FALLBACK_AUDIT.md ("Projects' tail 3") has
the tables.

- **"Login Required" dialog** (`login/start.rs`, `ajax_login_required()`): the login controller's
  `processAjaxRequest()` for logged-out visitors of a public install: Ajax requests on pages PHP
  shows only to users (`UsersOnly` now lets visitors' posts reach `require_login()`; the handler
  never runs for them) and workflow requests raising a policy exception (the lock dialog, which
  takes visitors' posts now); the `X-Phabricator-Via` page as the `next_uri` cookie; the Log In
  post (token checked) redirects to the request's URI. Served without `PHAB_RUST_LOGIN` (no
  session made). Form posts without Ajax, `code`, visitors without a session cookie, invalid
  tokens and URIs Rust doesn't write as PHP stay PHP's.
- **Delegated login pages**: `next_uri` with plain query strings (`request_uri()`), the removal
  dialogs' `?phid=`.
- **`project.edit`**: new view and edit policies which would exclude the actor get PHP's
  validation errors (view first) when the edit changes only policies.
- **What stays PHP's**: the picture form (builtin images in `find`'s order, GD), new projects with
  policies (BMO's rare group creation), `project.query`'s offset, visitors' menu configuration,
  refused policies with other transactions, subprojects, milestones, spaces, custom fields.
- **Census** (fresh copies): `--projects` 6,698 requests, 151 → 147 fall back; visitors'
  `--projects` 923, 465 → 77; project pages 1,288 and visitors' 322: 0 before and after.
  `fallback-sites.py`: 3,798 → 3,810 (Projects 128 → 128).
- New: `parity/web-writes-public/projects-tail-3-anonymous.json` (33 / 5 / 0 on a public copy),
  `parity/writes/projects-tail-3-alice.json` (7 / 2 / 0); `web-write-parity.py` scenarios take
  `headers`; tests `anonymous.rs` `login_required_dialogs_of_visitors`, `login::start`
  `request_uris_rust_writes_as_php`, project `edit.rs`
  `refuses_policies_which_exclude_the_actor_like_php`.
- **Checks** (release build of the branch, d5cf2a7cf6 merged): `parity-all.sh` on two fresh copies
  (fab65, fab66): writes 1758 / 56 / 0 (1814), web-writes 2774 / 128 / 0 (2902), verdicts ==
  scenarios. page-compare on a fresh fab67: alice 865 / 1 / 4, admin 929 / 5 / 4, common
  65 / 14 / 0, after `seed-herald-tail.py` realdata 518 / 31 / 4, projects-tail-2 13 / 0 / 0
  (alice); on a fresh public fab67 (session `none`): anonymous 61 / 0 / 0, realdata-anonymous
  786 / 12 / 5, projects-tail-2-anonymous 26 / 0 / 0 (21 / 5 / 0 before), logged-out-6-anonymous
  231 / 124 / 0, search-tail-3-anonymous 27 / 1 / 0, system-tail-2-anonymous 92 / 7 / 0; every
  public web-write corpus without DIFFERENT; every DIFFERENT is D9115's. Workspace tests with MySQL 2254 passed / 0 failed
  (2254 announced; `styles.rs` now expects a plain query string in `next_uri`), nginx routing 0
  non-ok of 488 ok, fmt and clippy clean.
- **After the review** (one low parity point): `project.edit` checks policies sent unchanged too,
  as `validatePolicyTransaction()` does (a user who can't edit the project and sends its edit
  policy gets PHP's error); project corpora on a fresh copy writes 111 / 9 / 0, web-writes
  131 / 1 / 0. `logged-out-6-anonymous` 231 / 124 / 0 is also what `rust-port` d5cf2a7cf6 gives
  on a fresh public copy (the same pages PHP's): copy state, not the branch.

## 2026-12-27 (Diffusion, third pass: visitors' pages, login routes, Saved Queries, tags)

Branch `wip/diffusion-tail-3`, from `rust-port` a53e56833a, merged with 942b48dea2
(`wip/projects-tail-3`). rust/FALLBACK_AUDIT.md ("Diffusion's tail 3") has the tables.

- **Visitors of public installs**: clone, compare, refs, lint and diff pages, a commit's branches
  and tags, the last modified columns' posts (token checked against the anonymous session),
  `/diffusion/lint/` and `/diffusion/external/`, through the same policy-checked context as users.
- **PHP's login page** (or "Login Required" dialog) for visitors on the routes PHP shows only to
  users: path trees, URIs, repository edit actions, the repository form, commit and identity
  forms, the picture form; only on paths PHP's routes match exactly, before the repository loads.
- **Saved Queries pages** of repositories, commits and identities; **the commits' advanced search**
  (the empty query saved from the request as PHP's `GET` does; builtin and named queries PHP's).
- **Directories at a tag**: the "Details" box with the tag and an annotated tag's message.
- **What stays PHP's**: Mercurial (its commits' edit form too, by rule), Git failures PHP quotes,
  the advanced searches of repositories and identities, the commit, ref and tagged repository
  typeaheads (census artifacts), the repository form's other pages and creation, the synclog.
- **Census** (fresh copies, `--diffusion --file-ajax`): users 2,645 requests, 544 → 524 fall back;
  visitors 1,296, 400 → 145 (`fallback-sweep.py` now sends visitors' tokens with Ajax posts).
  `fallback-sites.py`: 3,816 → 3,822 (Diffusion 484 → 488).
- New: `parity/web-writes/diffusion-tail-3-alice.json` (7 / 1 / 0),
  `parity/web-writes-public/diffusion-tail-3-anonymous.json` (18 / 1 / 0), page-compare lists
  `diffusion-tail-3` and `diffusion-tail-3-anonymous`; tests `anonymous.rs`
  `diffusion_login_routes_of_visitors`, `styles.rs` (lint for visitors, Saved Queries, advanced
  search, tag directories), `diffusion::route_tests`.
- **Checks** (release build of 345756431b): `parity-all.sh` on fresh fab70 and fab71: writes
  1768 / 57 / 0 (1825), web-writes 2834 / 126 / 0 (2960), verdicts == scenarios. page-compare on a
  fresh fab72: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, diffusion-tail-3 8 / 0 / 0
  (both), realdata 518 / 31 / 4 after `seed-herald-tail.py`, diffusion-files 150 / 4 / 0 (both,
  149 / 5 / 0 before) after `seed-diffusion-files.sh`; on a fresh public copy
  logged-out-6-anonymous 238 / 117 / 0 (231 / 124 / 0 before); on a public copy anonymous
  61 / 0 / 0, realdata-anonymous 786 / 12 / 5, diffusion-tail-3-anonymous 15 / 0 / 0,
  diffusion-files as a visitor 135 / 19 / 0 (132 / 22 / 0 before); every DIFFERENT is D9115's;
  every public web-write corpus without DIFFERENT. Workspace tests with MySQL 2259 passed / 0
  failed (2259 announced), nginx routing 488 ok / 0 other, fmt and clippy clean.

## 2026-12-26 (Logged-out visitors of public installs, seventh pass)

Branch `wip/logged-out-7`, from `rust-port` 942b48dea2 (unmoved at the checks). Details in
`rust/FALLBACK_AUDIT.md` ("Logged-out visitors of public installs, seventh pass").

- **Users-only controllers**: `UsersOnly` (the login page of a `GET` with Rust login on, the
  "Login Required" dialog of Ajax and workflow requests, before anything is loaded) on people's
  administration dialogs and forms, Herald's rule forms, disable dialogs, test console and webhook
  forms, project and favorites menu items, Harbormaster's plan and step forms and build commands,
  edit engines' form pages, revision and diff forms, comment previews, subscriptions and mute,
  notification lists, menu and clear, settings panels, adjust and time zone.
- **Visitors' 404s** (`ShownToVisitors`) of revisions, files (`/F`, `/file/view/`, `/file/info/`),
  Herald rules, build plans and steps which don't exist.
- **nginx** routes only `[1-9][0-9]*` IDs (as PHP's routes) for revisions, people, projects and
  project menus.
- **File policy dialogs** use the file pages' visibility (diffs, repositories, projects, build logs
  too), for users and visitors; files a visitor can't see get PHP's policy exception.
- **What stays PHP's**: changesets a visitor can't see, `/differential/preview/`, view state
  changes and query parameters, the home menu (a public controller) and portals, policy dialogs of
  commits and repositories a visitor can't see, handles of other objects, Diffusion
  (`wip/diffusion-tail-3`), `/tag/<missing slug>` and `/p/<missing user>` (as for users), visitors
  without a session, form posts without Ajax, the modern style.
- **Census** (anonymous visitor, every mode, fresh public copies): 5,487 → 1,320 requests to PHP
  (people 1,771 → 54, search 2,083 → 250, differential 421 → 285, dashboards 185 → 87, Herald
  135 → 2, projects 77 → 1, pages 56 → 21, Harbormaster 56 → 23, transactions 55 → 20).
- New: `parity/web-writes-public/logged-out-7-anonymous.json` (55 / 2 / 0), page-compare list
  `logged-out-7-anonymous` (29 / 0 / 0); tests `anonymous.rs`
  `login_required_dialogs_of_users_only_pages`, `logged_out_visitors` (file dialogs), `styles.rs`
  `logged_out_visitors_get_404s_of_missing_objects_and_login_pages`; nginx routing checks.
- **Checks** (release build of the branch): `parity-all.sh` on two fresh copies (fab65, fab66):
  writes 1768 / 57 / 0 (1825), web-writes 2827 / 125 / 0 (2952), verdicts == scenarios.
  page-compare on a fresh fab67: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0; on a
  fresh public fab68 (session `none`): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5,
  logged-out-6-anonymous 340 / 15 / 0 (232 / 123 / 0 before), logged-out-7-anonymous
  29 / 0 / 0, people-tail 13 / 0 / 0 (5 / 8 / 0), transactions-tail-2 48 / 19 / 0 (35 / 32 / 0),
  projects-tail-2-anonymous 26 / 0 / 0, search-tail-3-anonymous 27 / 1 / 0,
  system-tail-2-anonymous 92 / 7 / 0, system-tail-anonymous 37 / 12 / 0, diffusion-files
  132 / 22 / 0; every DIFFERENT is D9115's. Every `web-writes-public` corpus without DIFFERENT
  (diffusion-tail-2 6 / 1, logged-out-7 55 / 2, projects-tail-3 33 / 5, raw-files 12 / 1,
  search-queries 7 / 2, search-tail-3 65 / 8, search-tail 21 / 0, system-tail 31 / 0,
  transactions-tail 16 / 0). Workspace tests with MySQL 2259 passed / 0 failed (2259 announced),
  nginx routing 494 ok / 0 non-ok, fmt and clippy clean.

## 2026-12-27 (Differential, fifth pass: changesets as browsers load them, visitors' Ajax)

Branch `wip/differential-tail-5`, from `rust-port` 08e1e29251 (`fabrique-20261226.9`);
rust/FALLBACK_AUDIT.md has the tables ("Differential's tail 5").

- **Found**: every changeset a browser loaded went to PHP: `JX.Workflow` sends the CSRF token in
  the `X-Phabricator-Csrf` header only, and Rust read only `__csrf__` (the census sends it in the
  body, so it didn't show); Review Helper's feedback likewise. In full runs, D1 (mentioned by a
  dashboard text panel and by D53, which alice and admin can't see) and D53 (a single user's view
  policy) went to PHP; D52 stays PHP's by design (remarkup with a hashtag and a link to a user).
- **Ported**: the CSRF token from the header (`validateCSRF()`'s order) for changeset loads, view
  options and Review Helper's feedback; PHP's 404 of changesets the viewer doesn't see or which
  don't exist (both sides loaded first), Ajax or not, for users and visitors; visitors' Ajax 404s
  and unhandled exceptions of pages (D9124, in and out of workflows) as users get them; Show
  Older's 404 and policy exception; `/differential/preview/` for users only; timeline mentions by
  dashboard panels and without the mentions PHP hides (policy-filtered first object); single-user
  view policies in the revision header; changeset ranges without rows render nothing.
- **Census** (fresh copies, same order): visitors `--ajax` 294 → 2 (hovercards of revisions whose
  author isn't a user), visitors `--differential` 285 → 285 (the census's `GET`s of changeset
  options, `?reviewers=`), users `--ajax` 32 → 32 (D9124's view options), users `--differential`
  2,071 → 2,069. Sites in `fallback-sites.py`: Differential 907 → 904.
- **Left to PHP**: `?reviewers=<username>`, `?order=created`, `?limit=`; the census's changeset
  option `GET`s; D9124's view options; hovercards of revisions with non-user authors; D52's
  remarkup; mentions by other objects or missing ones; policies of users who don't exist; visitors
  without a session.
- New: `parity/web-writes/differential-tail-5-alice.json` (16 / 0 / 0),
  `parity/web-writes-public/differential-tail-5-anonymous.json` (20 / 1 / 0); tests in
  `changeset_pages.rs`, `review_helper.rs`, `styles.rs`.
- **Checks** (release build of the branch, `rust-port` 08e1e29251 unchanged): full `parity-all.sh` on two fresh copies (fab65, fab66): writes 1768 / 57 / 0 (1825), web-writes 2850 / 126 / 0 (2976; the 16 new scenarios all same), verdicts == scenarios. Page-compare on a fresh fab67, in the tag run's seed order: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, after `seed-herald-tail.py` realdata 517 / 32 / 4 as alice (the extra one is `/settings/`, alice's redirect, which page-compare counts as PHP's; the tag run's list was admin's, 518 / 31 / 4), differential-tail-3 17 / 1 / 0 and, after every seed of the full run, differential-tail-4 22 / 1 / 0 as alice and admin (19 / 4 / 0 at the tag; `/D52` is PHP's by design); on a fresh public fab68 (session `none`): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5, logged-out-6-anonymous 346 / 9 / 0, logged-out-7-anonymous 29 / 0 / 0; every DIFFERENT is D9115's. Every `web-writes-public` corpus without DIFFERENT (differential-tail-5 20 / 1, diffusion-tail-2 6 / 1, diffusion-tail-3 18 / 1, logged-out-7 55 / 2, projects-tail-3 33 / 5, raw-files 12 / 1, search-queries 7 / 2, search-tail-3 65 / 8, search-tail 21 / 0, system-tail 31 / 0, transactions-tail 16 / 0). Workspace tests with MySQL 2264 passed / 0 failed (2264 announced), nginx routing 499 ok / 0 non-ok, fmt and clippy clean.

## 2026-12-27 (System's tail 3: system pages, search and the common leftovers, third pass)

Branch `wip/system-tail-3`, from `rust-port` 08e1e29251 (`fabrique-20261226.9`, unmoved at the
checks). Details in `rust/FALLBACK_AUDIT.md` ("System's tail 3").

- **Remarkup**: hashtags PHP's slug normalization would rewrite stay text unless a project has the
  slug as written (`loadNamedObjects()`); links to profiles render as the user's handle tag
  (profile icon, a mailing list's envelope). This was the full run's "remarkup Rust can't render
  like PHP" on `/feed/`, `/notification/` and `/p/admin/` (seed-shared-tail.py's D52 comment).
- **Project feed titles**: statuses, membership locks, hashtags and images (seed-projects-tail.py's
  stories, which sent the same feeds to PHP).
- **Visitors' dashboard pages**: panel and portal lists (without "Authored", its page PHP's 404),
  the dashboard console and the home menu's items, in the Phabricator style; the dashboard, panel
  and portal forms and archive dialogs give PHP's login page (`UsersOnly`). A home menu label viewed
  alone is selected, as PHP selects it.
- **Handles of files, diffs and Herald rules**, and **diff policy dialogs** (pages and workflow
  requests, users and visitors: a revision's diff inherits its policies, a diff without one has its
  own and its author's rule; hidden diffs and diffs in a repository without a revision stay PHP's);
  nginx routes them.
- **What stays PHP's**: `--system`'s jumps (`r <name>`, commit hashes, PHIDs), daemon statuses,
  compiler errors, mail to projects or lists, the test datasource, Search's panel; the home menu's
  forms for visitors (PHP's 404, 500, redirects); commit and repository handles (Diffusion's);
  handles and policies of hidden objects; saved queries and their parameters.
- **Census** (fresh copies; alice and admin, and a visitor on a public copy): `--search` users
  412 → 38, visitor 250 → 63; `--dashboards` visitor 87 → 55 (users 0); `--system` unchanged
  (53 users, 41 visitor).
- New: page-compare lists `system-tail-3` (alice 24 / 3 / 0, admin 19 / 8 / 0) and
  `system-tail-3-anonymous` (54 / 8 / 0); tests `remarkup.rs`
  `unnormalized_hashtags_and_links_to_profiles_render_as_php`, `system.rs` (handles of files, diffs
  and rules), `styles.rs` `policies_of_diffs_are_explained`,
  `visitors_see_the_dashboard_lists_and_home_items` and the dashboard forms in
  `logged_out_visitors_get_the_login_page`, `title.rs`
  `project_statuses_locks_hashtags_and_images`; nginx routing checks.
- **Checks** (release build of the branch): `parity-all.sh` on two fresh copies (fab70, fab71):
  writes 1770 / 55 / 0 (1825), web-writes 2834 / 126 / 0 (2960), verdicts == scenarios.
  page-compare on a fresh fab70: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0,
  leftovers 75 / 14 / 0, system-tail 8 / 31 / 0, system-tail-2 84 / 5 / 0, search-tail-2
  10 / 3 / 0, shared-tail-2 32 / 0 / 0, dashboards (alice) 202 / 6 / 0, system-tail-3 (admin
  19 / 8 / 0, alice 24 / 3 / 0), after `seed-herald-tail.py` realdata 518 / 31 / 4; on a fresh
  public fab71 (session `none`): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5,
  logged-out-6-anonymous 346 / 9 / 0, logged-out-7-anonymous 29 / 0 / 0, system-tail-anonymous
  37 / 12 / 0, system-tail-2-anonymous 92 / 7 / 0, system-tail-3-anonymous 54 / 8 / 0,
  search-tail-3-anonymous 27 / 1 / 0; every DIFFERENT is D9115's. Every `web-writes-public`
  corpus without DIFFERENT (diffusion-tail-2 6 / 1, diffusion-tail-3 18 / 1, logged-out-7 55 / 2,
  projects-tail-3 33 / 5, raw-files 12 / 1, search-queries 7 / 2, search-tail-3 66 / 7,
  search-tail 21 / 0, system-tail 31 / 0, transactions-tail 16 / 0). Workspace tests with MySQL
  2265 passed / 0 failed (2265 announced), nginx routing 501 ok / 0 non-ok, fmt and clippy clean.

## 2026-12-27 (Diffusion, fourth pass: handles and policies of commits and repositories)

Branch `wip/diffusion-tail-4`, from `rust-port` d5a387504d (`fabrique-20261226.10`). Details in
`rust/FALLBACK_AUDIT.md` ("Diffusion's tail 4").

- **Handles of commits and repositories** (`/search/handle/`), for users and visitors: names,
  the Diffusion icon, closed unreachable commits and inactive repositories; hidden ones get PHP's
  "Restricted" handle (lock, disabled tag) and missing ones "Unknown Object", as PHP's handle
  query loads them; nginx routes `CMIT` and `REPO`.
- **Policy dialogs of commits and repositories a visitor can't see**: PHP's policy exception (the
  login page, the "Login Required" dialog of workflow requests) before the capability is read;
  missing objects and `diffusion.push` are PHP's 404 page, shown to visitors as to users. Users'
  exceptions and Spaces stay PHP's.
- **Repository form pages**: nginx routes every `page/<key>/` (visitors' login page from Rust;
  users' Policies, Symbols and Extensions pages 421, replayed with the body).
- **Advanced searches of repositories and identities** (users): the form of the empty query PHP
  saves from a request without parameters (PHP's keys), of a saved query with those parameters,
  PHP's 404 page of unknown keys.
- **Conduit**: `diffusion.getlintmessages` reads `files` only for a branch with lint; an empty
  repository identifier is not found (`diffusion.getrecentcommitsbypath`'s `ERR_NOT_FOUND`).
- **What stays PHP's**: Mercurial, R3's missing working copy, Git failures and the pages quoting
  PHP's commands, the census's datasources (nobody requests them), repository creation, the sync
  log and symbol pages, users' repository form pages Rust doesn't write, builtin, named and other
  saved advanced searches and the visitors', users' policy exceptions.
- **Census** (fresh copies, same seeds and order): `--search` users 38 → 16 (no Diffusion
  reason left), visitor (`nobody`) 125 → 101; `--diffusion --file-ajax` users 524 → 500,
  visitors 145 → 133.
- New: page-compare lists `diffusion-tail-4` and `diffusion-tail-4-anonymous`; tests `styles.rs`
  `handles_of_commits_and_repositories_render_in_the_phabricator_style`,
  `visitors_get_the_policies_and_handles_of_commits_and_repositories`,
  `the_repository_advanced_search_renders_in_the_phabricator_style`, `anonymous.rs`
  `commits_and_repositories_of_visitors`, the empty queries' keys, `git_queries.rs`; nginx routing
  checks.

## 2026-12-27 (CSRF tokens of header-only requests, the rest of the handlers)

Branch `wip/csrf-tail`, from `rust-port` d5a387504d (`fabrique-20261226.10`);
rust/FALLBACK_AUDIT.md has the table ("CSRF tokens of header-only requests").

- **Found**: `JX.Request` sends the CSRF token in the `X-Phabricator-Csrf` header only, and
  several handlers still read `__csrf__` alone: every `/settings/adjust/` call a browser made (the
  file tree's column, the time zone check) and every Harbormaster log fragment went to PHP; a
  `GET /notification/clear/` or `/flag/delete/` link with the token in the header got Rust's
  dialog where PHP writes. Five handlers had their own copy of the header rule, two of them
  slightly off (`empty()`, `"0"`).
- **Ported**: one token reader for every handler (`workflow::csrf_token()` / `csrf_token_of()`,
  `validateCSRF()`'s order); the file tree's settings (`nav-collapsed`, `filetree.width`) in Rust's
  preferences editor; `hasCSRF()` for Mark All Read links; Show Older's 404 (not Differential's
  policy exception) for viewers who can't use Differential; `?reviewers=<username>` on revision
  lists, kept as given as PHP does (unknown token, no results, the query saved).
- **Left to PHP**: the search scope setting, `GET` clears and flag deletions carrying a token,
  reviewers' packages and functions, visitors' Harbormaster logs; login, MFA, OAuth, one-time
  tokens.
- New: `parity/web-writes/csrf-tail-alice.json` (11 / 3 / 0),
  `parity/web-writes-public/csrf-tail-anonymous.json` (4 / 1 / 0); tests in `settings_menus.rs`,
  `harbormaster.rs`, `notification_panel.rs`, `mail_pages.rs`, `styles.rs`, `workflow.rs`,
  `revision_queries.rs`.
- **Checks**: release build of the branch (`c1f85f6328`), `rust-port` d5a387504d unchanged: full `parity-all.sh` on two fresh copies (fab65, fab66): writes 1770 / 55 / 0 (1825), web-writes 2861 / 129 / 0 (2990; the 14 new scenarios 11 / 3 / 0, the others as at the tag), verdicts == scenarios. Page-compare on a fresh fab67: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0 (as at the tag; every DIFFERENT is D9115's). `web-writes-public/csrf-tail-anonymous` on a public copy 4 / 1 / 0. Workspace tests with MySQL 2271 passed / 0 failed (2268 at the tag, 3 new), nginx routing 503 ok / 0 non-ok (no route changed), `cargo +nightly fmt --check` and clippy `--workspace --all-targets -D warnings` clean.

## 2026-12-27 (Differential, sixth pass: view options as links, orders of revision lists, restricted handles)

Branch `wip/differential-tail-6`, from `rust-port` 13c09ae1b0 (`fabrique-20261226.11`);
rust/FALLBACK_AUDIT.md has the tables ("Differential's tail 6").

- **Found**: the visitors' two hovercards were revisions whose reviewer project visitors can't see,
  not authors which aren't users; PHP draws comparisons in a forced encoding as they are (the
  synthetic hunks' lines are split before the encoding is forced).
- **Ported**: the standalone changeset saves the view state changes of a `GET` as PHP does
  (renderer, language, forced encoding, engine, hiding; drawn first, saved after; nothing for
  visitors) and ignores the parameters nobody reads (`whitespace`, `large`); comparisons in a forced
  encoding, page and Ajax; every saved order of revision lists (`created`, `order-modified`,
  unknown orders as `newest`) and the parameters no field reads ignored (`limit`); tokens and
  hovercards naming hidden projects and repositories as PHP's restricted handles; the visitors'
  empty advanced search; `differential.changeset.search` with moz-phab's source control path `/`;
  the raw diff of a diff without changesets (PHP's unhandled exception page).
- **Security review**: for a viewer who can't use Projects or Diffusion, tokens and handles of
  projects and repositories are PHP's ("Unknown Object" whether they exist or not), closing an
  existence oracle of the restricted handles and an older leak of visible names.
- **Census** (fresh copies, same order): visitors `--ajax` 2 → 0, visitors `--differential`
  255 → 0, users `--ajax` 32 → 32 (D9124's view options), users `--differential` 1,952 → 25
  (D9124 12, changesets of diffs without a revision 9, the census's concurrent writes 4). Sites in
  `fallback-sites.py`: Differential 909 → 906.
- **Left to PHP**: D9124's view options (PHP saves, then fails); changesets of diffs without a
  revision (PHP's aggregate exception); raw diffs empty for other reasons; `relevance` and the
  parameters of fields Rust doesn't read; reviewers' packages and functions; the Jupyter engine;
  non-Ajax posts of view options.
- New: `parity/web-writes/differential-tail-6-alice.json` (20 / 1 / 0),
  `parity/web-writes-public/differential-tail-6-anonymous.json` (12 / 0 / 0), page-compare lists
  `differential-tail-6` and `differential-tail-6-anonymous`; tests in `styles.rs`, `hovercard.rs`,
  `changeset_search.rs`, `revision_queries.rs`.
- **Checks** (release build of the branch, `rust-port` 13c09ae1b0 unchanged): full `parity-all.sh` on two fresh copies (fab65, fab66): writes 1770 / 55 / 0 (1825, as at the tag), web-writes 2881 / 130 / 0 (3011; the 21 new scenarios 20 / 1 / 0, the others as at the tag), verdicts == scenarios. Page-compare on a fresh fab65, in the tag run's seed order: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, realdata 517 / 32 / 4 (alice), differential-tail-3 17 / 1 / 0, differential-tail-4 23 / 0 / 0 and, last, differential-tail-6 17 / 0 / 0, as alice and admin; on a fresh public fab66 (session `none`): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5, logged-out-6-anonymous 346 / 9 / 0, logged-out-7-anonymous 29 / 0 / 0, differential-tail-6-anonymous 11 / 0 / 0; every DIFFERENT is D9115's. Every `web-writes-public` corpus without DIFFERENT (differential-tail-6 12 / 0, differential-tail-5 20 / 1, csrf-tail 4 / 1, the others as at the tag). Workspace tests with MySQL 2283 passed / 0 failed (2277 at the tag), nginx routing 507 ok / 0 non-ok (no new route), fmt and clippy clean.

## 2026-12-27 (Transactions, edit engines and Conduit core, third pass)

Branch `wip/transactions-tail-3`, from `rust-port` 13c09ae1b0 (`fabrique-20261226.11`);
rust/FALLBACK_AUDIT.md has the table ("Transactions, edit engines and Conduit core, third pass").

- **Ported**: the edit engines' form previews (`view/<key>/`, `edit_engines/forms/view.rs`: every
  field of the form drawn disabled as `setIsPreview()` does, "Hidden" and "Locked" marks, the
  form's timeline) and field defaults forms (`defaults/<key>/`), for users and visitors;
  `edit/nocreate/` and the form of forms by its key; the advanced search and saved queries of the
  engine and form lists; logged-out visitors' policy controls; `diffusion.repository.edit` by
  monogram, with the engine's type check and the editor's policy exception;
  `diffusion.commit.edit` with an empty list; `phid.lookup` of names no PHID type loads. nginx
  routes `view`, `defaults`, `nocreate` and `edit/form/<key>/` of the form engine to Rust.
- **Census** (`fallback-sweep.py --transactions`, fresh copies): users 192 → 53 of 2,467
  requests left to PHP; a visitor 20 → 1 of 502.
- **Left to PHP**: Conduit's console output and `output=human` (security), unknown methods and
  methods of removed applications (not routed), the calendar event engine's forms (fields not in
  the catalog), previews of forms with a preamble or defaults, `differential.revision.edit` list
  values (Differential's); MFA, passwords, OAuth, tokens, `conduit.connect` by rule.
- New: `parity/writes/transactions-tail-3.json` (8) and `-alice.json` (7), `parity/web-writes/
  transactions-tail-3.json` (9) and `-alice.json` (9), `parity/web-writes-public/
  transactions-tail-3-anonymous.json` (8), all same; page-compare's `transactions-tail-3` and
  `transactions-tail-3-anonymous` (28 pages each), all same.
- **Checks**: release build of the branch (`b017f0b85d`), `rust-port` 13c09ae1b0 unchanged: full `parity-all.sh` on two fresh copies (fab70, fab71): writes 1785 / 55 / 0 (1840; the 15 new scenarios all same, the others as at the tag), web-writes 2879 / 129 / 0 (3008; the 18 new all same), verdicts == scenarios. Page-compare on a fresh fab72: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, `transactions-tail-2` 67 / 0 / 0 (alice and admin), `transactions-tail-3` 28 / 0 / 0 (alice and admin); on a fresh public fab73 (session `none`): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5, `transactions-tail-2` 48 / 19 / 0, logged-out-6-anonymous 346 / 9 / 0 (345 / 10 / 0 at the tag), `transactions-tail-3-anonymous` 28 / 0 / 0; every DIFFERENT is D9115's. `web-writes-public/transactions-tail-3-anonymous` on a public copy 8 / 0 / 0. Workspace tests with MySQL 2286 passed / 0 failed (2277 at the tag, 9 new), nginx routing 512 ok / 0 non-ok (507 at the tag, 5 new checks), `cargo +nightly fmt --check` and clippy `--workspace --all-targets -D warnings` clean.

## 2026-12-28 (Logged-out visitors of public installs, eighth pass)

Branch `wip/logged-out-8`, from `rust-port` d8686bcb52 (`fabrique-20261226.12`, unmoved at the
checks). Details in `rust/FALLBACK_AUDIT.md` ("Logged-out visitors of public installs, eighth
pass").

- **Visitors without a session cookie** get the "Login Required" dialog of users-only
  controllers, with the anonymous session PHP's `willBeginExecution()` makes (`A/` and 40
  characters, no `phabricator_session` row, the cookie before `next_uri`).
- **The dialog's posts with a token which isn't the session's** get PHP's CSRF exception
  (dialog or Ajax error), for visitors' Ajax and workflow requests.
- **Changeset loads and Diffusion's last modified columns** of visitors without the session's
  token (PHP checks none; a visitor's view state is ephemeral); users' invalid tokens stay PHP's.
- **`UsersOnly`** on Files' delete, edit, upload, upload dialog, drop upload, icon set, detach and
  attach controllers, flag edit and delete, the custom policy dialog; nginx routes only PHP's IDs
  and policy kinds there.
- **Public Files pages for visitors**: referenced files (posted by the curtain's link) and
  transforms (the Files menu PHP draws for visitors).
- **Hidden handles** of revisions and projects: "Restricted Differential Revision", "Restricted
  Project" (users and visitors).
- **Home's menu for visitors** (no edit mode, `isLoggedIn()`): Configure Menu's 404, PHP 8's
  exception of the undefined `$custom_phid` on the new and edit forms, a stored builtin item's
  redirect.
- **What stays PHP's**: transforms not made yet (PHP writes them), Harbormaster's visitor pages
  (the Harbormaster agent's), datasources not ported, Diffusion's Git failures, the system mode's
  documentation pages and one-off markup, a few visitor lists (`/project/query/advanced/`,
  `/herald/webhook/`, `/S1`), builtin menu items not stored yet, form posts without Ajax, the
  modern style; authentication, MFA, OAuth, tokens, `/config/` and Mercurial by rule.
- **Census** (every mode, visitors with and without a session cookie, fresh public copies, same
  seeds and order): 52,442 → 1,090 requests to PHP (files 19,614 → 674, search-actions
  28,542 → 0, ajax 2,602 → 0, people 742 → 68, projects 348 → 2, search 121 → 0, dashboards
  110 → 0, diffusion 133 → 118).
- New: `parity/web-writes-public/logged-out-8-anonymous.json` (37 / 1 / 0), page-compare list
  `logged-out-8-anonymous` (34 / 4 / 0); tests `anonymous.rs`
  `visitors_without_a_session_and_stale_tokens`, `login_required_dialogs_of_users_only_pages`,
  `styles.rs` `visitors_get_phps_answers_on_home_menu_forms` and the transforms, referenced files,
  handles and changeset tests, `diffusion.rs` `visitors_last_modified`; nginx routing checks.
- **Checks** (release build of the branch): `parity-all.sh` on two fresh copies (fab70, fab71):
  writes 1785 / 55 / 0 (1840), web-writes 2899 / 130 / 0 (3029), verdicts == scenarios.
  page-compare on a fresh fab70: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0; on a
  fresh public fab71 (session `none`): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5,
  logged-out-6-anonymous 346 / 9 / 0, logged-out-7-anonymous 29 / 0 / 0, transactions-tail-2
  48 / 19 / 0, logged-out-8-anonymous 34 / 4 / 0; every DIFFERENT is D9115's. Every
  `web-writes-public` corpus without DIFFERENT (logged-out-8 37 / 1; the no-session scenarios of
  differential-tail-5, diffusion-tail-2, diffusion-tail-3, logged-out-7, projects-tail-3 and
  search-tail-3 now Rust's). Workspace tests with MySQL 2295 passed / 0 failed, nginx routing
  517 ok / 0 non-ok, fmt and clippy clean.

## 2026-12-28 (Harbormaster, fourth pass)

Branch `wip/harbormaster-tail-4`, from `rust-port` d8686bcb52 (`fabrique-20261226.12`);
rust/FALLBACK_AUDIT.md has the table ("Harbormaster's tail 4").

- **Ported**: Harbormaster for logged-out visitors of public installs (buildables, builds and their
  runs, lint and unit lists, unit messages, logs and downloads, the build lists and "My Builds" of
  the null PHID), with the plan's policy exception PHP's build query raises for builds of plans the
  viewer can't see; autoplans' pages and plan pages with more than ten builds; plan behavior
  dialogs in PHP's markup and their workflow submits; PHP's 404 for unknown query keys of the three
  Harbormaster lists; in the worker, targets of "Abort Older Builds" and of "Wait for Previous
  Builds" of diffs pass at once.
- **Census** (fresh copies, same steps): `--harbormaster` users 112 → 93 of 7,938; a visitor
  282 → 30 of 900; default sweep, visitor 256 → 13 of 6,813; users 105 → 96 of 27,284.
- **Left to PHP**: HTTP build steps (a request can't be taken back), `willStartBuild()` of "Abort
  Older Builds", "Wait for Previous Builds" of commits, log renderings asked as pages, the plan
  creation form for non-creators, downloads of logs without a file; MFA, passwords, OAuth, tokens,
  `conduit.connect` by rule.
- New: `parity/web-writes/harbormaster-tail-4.json` (6) and `-alice.json` (2),
  `parity/workers/harbormaster-steps.json` (4), all same; page-compare's `harbormaster-tail-4` and
  `harbormaster-tail-4-anonymous` (43 pages, after `seed-harbormaster-tail-4.py`).
- **Checks**: (branch release build; `rust-port` d8686bcb52 unchanged): full `parity-all.sh` on fresh fab65 and fab66: writes 1785 / 55 / 0 (1840, as at the tag), web-writes 2907 / 130 / 0 (3037; the 8 new scenarios all same, the others as at the tag), verdicts == scenarios. Page-compare on a fresh private copy, seeds in the tag run's order: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, harbormaster-tail 33 / 0 / 0 as alice and as admin (32 / 1 / 0 at the tag: the autoplan's page), harbormaster-tail-2 29 / 0 / 0, harbormaster-tail-4 41 / 2 / 0 as alice and as admin (the 2: downloads of logs without a file, which PHP writes); on a fresh public copy (session `none`): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5, logged-out-6-anonymous 346 / 9 / 0 (345 / 10 / 0 at the tag), harbormaster-tail-3 13 / 0 / 0 (visitor, alice, admin), harbormaster-tail-4-anonymous 43 / 0 / 0; every DIFFERENT is D9115's. Workspace tests with MySQL 2297 passed / 0 failed (2293 at the tag), nginx routing 512 ok / 0 non-ok (no new route), `cargo +nightly fmt --check` and clippy `--workspace --all-targets -D warnings` clean. On a public copy, `seed-public-install.sh` can record PHP's setup issues a second before its config change; Rust then leaves admin's pages to PHP ("setup issues PHP hasn't recorded") until PHP records them again: a seed race, not a regression.

## 2026-12-28 (Dashboards, panels, portals and menus, second pass)

Branch `wip/dashboards-tail-2`, from `rust-port` 285c59e4ec (`fabrique-20261228.1`);
rust/FALLBACK_AUDIT.md has the table ("Dashboards, panels, portals and menus, second pass").

- **Ported**: dashboards, panels (`/W<id>`, standalone and asynchronous renderings) and portals for
  logged-out visitors of public installs, in the Phabricator style (PHP's exception on query panels
  of builtin queries only users have, no flags, "Flag For Later" disabled, no "Manage Portal"
  item); builtin quick-create forms stored with "users" stay builtin for logged-in users of public
  installs; portal creation (`/portal/edit/`, `/portal/edit/form/default/`) and
  `/dashboard/edit/form/default/`; the advanced search and "Saved Queries" pages of dashboards,
  panels and portals; the tokens of form items; the install dialogs' login page for visitors.
- **Census** (fresh copies, same seeds and steps): `--dashboards` users on the dump 46 → 13 of
  3,561, seeded 50 → 17 of 5,916; visitors and alice on the seeded public copy 1,697 → 30 of 2,905;
  the default sweeps unchanged (54 of 12,398 and 12 of 6,191, none of them dashboards').
- **Left to PHP**: the advanced search of builtin keys, visitors' advanced search, portal item forms
  and configuration, `nocreate/` dialogs, the "Manage Portal" page, the repository form item, the
  modern portal form; MFA, passwords, OAuth, tokens, `conduit.connect` by rule.
- New: `parity/web-writes/dashboards-tail-2.json` (9), `parity/web-writes-public/dashboards-tail-2-anonymous.json`
  (92), page-compare's `dashboards-tail-2` and `dashboards-tail-2-anonymous`,
  `rust/scripts/seed-dashboards-tail-2.php`; `fallback-sweep.py --dashboards` follows the pages'
  links and marks what nginx sends to PHP.
- **Checks**: (branch release build 0fe9cafe7d; `rust-port` 285c59e4ec unchanged): full `parity-all.sh` on fresh fab65 and fab66: writes 1785 / 55 / 0 (1840, as at the tag), web-writes 2914 / 132 / 0 (3046: the tag's 3037 as at the tag, and `dashboards-tail-2.json`'s 9: 7 same, 2 left to PHP), verdicts == scenarios. Page-compare on a fresh private copy (one copy alive at a time): alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, dashboards-tail-2 9 / 0 / 0 as alice and as admin, then after `seed-wide-dashboards.php` dashboards 202 / 6 / 0 as alice and 206 / 2 / 0 as admin (as at the tag); on a fresh public copy (session `none`, after `seed-public-install.sh` and a restart of PHP): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5, logged-out-6-anonymous 346 / 9 / 0 (345 / 10 / 0 at the tag), logged-out-8-anonymous 34 / 4 / 0, then after `seed-wide-dashboards.php` and `seed-dashboards-tail-2.php` dashboards-tail-2-anonymous 195 / 0 / 0 (the first pass right after the seeds had `/W1` DIFFERENT by a Javelin metadata counter, `0_16` against `0_18`, which a rerun of the page and of the whole list did not reproduce) and `web-writes-public/dashboards-tail-2-anonymous.json` 91 same / 1 left to PHP / 0; every DIFFERENT is D9115's. Workspace tests with MySQL 2306 passed / 0 failed (2299 at the tag), nginx routing 521 ok / 0 non-ok (517 at the tag, and the 4 new checks), `cargo +nightly fmt --check` and clippy `--workspace --all-targets -D warnings` clean. Two earlier parity runs lost their copies' databases under memory pressure (MySQL's clean shutdown, exit 0, not OOM-killed: the host's earlyoom) and were thrown away.

## 2026-12-28 (search, flags, subscriptions and policies, fourth pass)

Branch `wip/search-tail-4`, from `rust-port` 285c59e4ec (`fabrique-20261228.1`);
rust/FALLBACK_AUDIT.md has the tables ("Search, flags, subscriptions and policies, fourth pass").

- **Ported**: policy dialogs of users, build plans and buildables (pages and workflow dialogs, users
  and visitors; nginx routes them), the custom policy dialog of an existing user; the Saved Queries
  pages (`query/edit/`) of fourteen list engines; commit hash jumps of the search box (the one
  visible commit a hash names); PHP's structure exception for muting files and its CSRF exception
  on loads of `/search/order/`; visitors' "Login Required" for subscriptions and mutes of commits
  and build plans. `fallback-sweep.py --search-forms` (advanced, builtin and Saved Queries pages of
  37 engines and their datasources).
- **Census** (fresh copies, same steps): `--search-actions` users 12,550 → 428 of 73,935, visitors
  240 → 0 of 31,374; `--search-forms` users 467 → 259 of 1,447, visitors 234 → 160 of 688;
  `--system` users 233 → 217, visitors 148 → 140; default and `--search` unchanged.
- **Left to PHP**: Harbormaster's, search document types' and user log types' datasources; the
  advanced searches of the other engines; the Saved Queries pages of the Conduit log and webhooks;
  users' subscriptions, mutes and custom policies of commits and build plans; edits without effect;
  `r <name>` jumps; MFA, passwords, OAuth, tokens, `conduit.connect` by rule.
- New: `parity/web-writes/search-tail-4-alice.json` (13) and
  `parity/web-writes-public/search-tail-4-anonymous.json` (5), all same; page-compare lists
  `search-tail-4` and `search-tail-4-anonymous`; nginx routing checks (524 ok).
- **Checks**: (branch release build; `rust-port` 285c59e4ec unchanged): full `parity-all.sh` on fresh fab70 and fab71: writes 1785 / 55 / 0 (1840, as at the tag), web-writes 2925 / 125 / 0 (3050; the 13 new scenarios all same, 5 scenarios of older corpora now Rust's), verdicts == scenarios. Page-compare on a fresh private copy, seeds in the tag run's order: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, search-tail-2 10 / 3 / 0 and search-tail-3 16 / 0 / 0 (alice and admin), search-tail-4 29 / 3 / 0 as alice and as admin (the 3: the custom policy dialog of a user as a page, a 500 in both, and the Saved Queries pages of the Conduit log and webhooks, PHP's); on a fresh public copy (session `none`): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5, logged-out-6-anonymous 346 / 9 / 0, logged-out-8-anonymous 34 / 4 / 0, search-tail-3-anonymous 27 / 1 / 0, search-tail-4-anonymous 11 / 0 / 0; every DIFFERENT is D9115's. Every `web-writes-public` corpus on the public copy without DIFFERENT (358 / 15 / 0 in all; search-tail-4-anonymous 5 / 0 / 0). Workspace tests with MySQL 2305 passed / 0 failed (2299 at the tag), nginx routing 524 ok / 0 non-ok, fmt and clippy clean.

## 2026-12-29 (Diffusion, fifth pass)

Branch `wip/diffusion-tail-5`, from `rust-port` df52d02950 (`fabrique-20261228.2`);
rust/FALLBACK_AUDIT.md has the tables ("Diffusion's tail 5").

- **Ported**: the typeaheads `DiffusionRefDatasource` (ref cursors of visible repositories by raw
  name prefix, newest first, with `refTypes` and `repositoryPHIDs`) and
  `DiffusionTaggedRepositoriesFunctionDatasource`, and PHP's empty payload for datasource classes
  PHP doesn't have (`DiffusionCommitDatasource`), routed by nginx; `/diffusion/external/` of a
  commit of a hidden repository (PHP's `RuntimeException` page, users and visitors); the advanced
  search of the builtin repository queries; visitors' advanced repository and commit searches; the
  URI disable dialog as a page; visitors' login page for repository creation, `nocreate/`, its
  forms, the sync log, symbols and identity forms (routed; users' replayed to PHP).
- **Census** (fresh copies, same steps): `--diffusion --file-ajax` users 500 → 446 of 2,645,
  visitors 118 → 44 of 1,296; `--search` unchanged (users 10 of 5,589, none Diffusion's; visitor
  0 of 2,670).
- **Left to PHP**: Mercurial (by rule), missing working copies, Git failures and commits Git can't
  read, unpublished and unimported commits; users' repository creation, sync log, symbols, identity
  forms and `nocreate/`; the repository form pages whose fields Rust doesn't write, the picture
  form, identity edit actions, commit edits of other repositories; MFA, passwords, OAuth, tokens,
  `conduit.connect` by rule.
- New: `parity/ajax/diffusion-tail-5-typeaheads.json` (26),
  `parity/web-writes/diffusion-tail-5-alice.json` (13),
  `parity/web-writes-public/diffusion-tail-5-anonymous.json` (15), page-compare's
  `diffusion-tail-5` and `diffusion-tail-5-anonymous`; nginx routing checks.
- **Checks** (branch release build of 99a096b853, later commits fmt, clippy and docs only;
  `rust-port` df52d02950 unchanged): page-compare on a fresh private copy, seeds in the tag run's
  order: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, diffusion-tail-5 4 / 0 / 0 as
  alice and as admin, after `seed-herald-tail.py` realdata 518 / 31 / 4; on a fresh public copy
  (session `none`): realdata-anonymous 786 / 12 / 5, diffusion-tail-5-anonymous 14 / 0 / 0; every
  DIFFERENT is D9115's. `ajax-compare.py` of `diffusion-tail-5-typeaheads.json` 26 / 0 / 0 as
  alice, admin and a visitor; the new web-writes corpora 12 same + 1 left to PHP and 15 same.
  Workspace tests 2313 passed, 0 failed; `cargo +nightly fmt --check` and clippy `-D warnings`
  clean; nginx routing 540 ok, 0 non-ok. Full `parity-all.sh` on fresh fab65 and fab66: writes
  1785 / 55 / 0 (1840, as at the tag), web-writes 2944 / 128 / 0 (3072: the tag's 3059 as at the tag,
  and `diffusion-tail-5-alice.json`'s 13: 12 same, 1 left to PHP), verdicts == scenarios.

## 2026-12-29 (People and settings, fourth pass: owners' functions, browse dialogs, settings workflows)

Branch `wip/people-tail-4`, from `rust-port` df52d02950 (`fabrique-20261228.2`). rust/FALLBACK_AUDIT.md
("People and settings, fourth pass") has the tables.

- **Typeaheads**: `PhabricatorPeopleAnyOwnerDatasource` and `PhabricatorPeopleNoOwnerDatasource`
  (`anyone()`, `none()`), routed, for visitors too.
- **Browse dialogs** of users and functions, owners, `viewer()`, `anyone()` and `none()` (routed):
  titles, placeholders, the "Reference: Advanced Functions" footer, the functions' attributes,
  selections (PHP's 404 outside the results); more than a page of results with PHP's "More
  Results" link. Later pages and typed functions stay PHP's.
- **Settings**: workflow clicks on the menu's panels (the edit engine's dialog, or the list
  panel's page in the request's metadata block); PHP's 404 for unknown panel keys and the panels
  Mozilla removed; `/settings/query/<key>/` (users' redirect, administrators' `all`); users'
  policy exception on `/settings/builtin/global/[page/<key>/]`. nginx routes every panel key.
- **Invites**: PHP's 403 for users who aren't administrators, the login page for visitors.
- **What stays PHP's**: authentication panels (by rule), `search` (outside the menu),
  administrators' global defaults, settings searches and invites, people search posts which
  aren't form posts, `createdStart`, the relevance order, the logs' advanced search.
- **Census** (`fallback-sweep.py --people`, fresh copies, 9,152 requests): 293 → 46; visitors
  (4,422 requests) 108 → 0.
- New: `parity/web-writes/people-tail-4-alice.json` (93: 87 same, 6 left to PHP),
  `parity/web-writes-public/people-tail-4-anonymous.json` (59: 58 same, 1 left to PHP),
  page-compare's `people-tail-4` and `people-tail-4-anonymous` lists; tests `typeahead.rs`
  `browse_more_results` and additions to `typeahead`, `browse`, `styles.rs`, `settings.rs`,
  `anonymous.rs`.
- **Checks** (release build of f6040a979d): `parity-all.sh` on two fresh copies (fab70, fab71):
  writes 1785 / 55 / 0 (1840), web-writes 3022 / 130 / 0 (3152), verdicts == scenarios.
  page-compare on fresh copies: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0,
  people-tail 13 / 0 / 0 (alice, admin), people-tail-4 12 / 0 / 0; after `seed-herald-tail.py`
  realdata 518 / 31 / 4; after `seed-people-tail-3.py` people-tail-3 14 / 0 / 0 as admin, and as
  alice once the seed's feed stories were published (a first pass found `/feed/query/all/`
  different while they were, as people-tail-3 noted); on a public copy realdata-anonymous
  786 / 12 / 5 and people-tail-4-anonymous 16 / 0 / 0; every DIFFERENT is D9115's. nginx routing
  544 ok / 0 other, fmt clean. Workspace tests with MySQL 2315 passed / 0 failed; after the
  clippy fixes (`select_panel()` extracted, tests split, no behaviour change) phab-web's 800
  passed / 0 failed and `cargo clippy --workspace --all-targets -D warnings` is clean.
- **Security review fixes** (three lows): the settings edit engine's default page `extra` is
  PHP's (it was Rust's 404); stored global defaults (`builtinKey = 'global'`) are PHP's, whose
  exception names them ("Unknown Object (VOID)" only without them); posts with a body Rust
  doesn't read (multipart) are no longer taken for bare workflow clicks and go to PHP. A
  visitor's `viewer()` selection: Rust answers the 404, PHP draws a visitor's Ajax error page.

## 2026-12-29 (Harbormaster, fifth pass)

Branch `wip/harbormaster-tail-5`, from `rust-port` 1a0c5f19ae (`fabrique-20261229.1`);
rust/FALLBACK_AUDIT.md has the tables ("Harbormaster's tail 5").

- **Ported**: log fragments asked as pages (`/harbormaster/log/render/<id>/[$<lines>]`, PHP's
  "Standalone Log Fragment" in the Phabricator style), for users and logged-out visitors, with
  the visitors' Ajax posts of the log view; the plan's policy exception for logs of builds whose
  plan the viewer can't see, in the page and in the Ajax answer (a fix: the Ajax answer showed
  the lines); `/harbormaster/step/{add,edit,delete}/` without an ID (PHP's 404, the login page
  for visitors); PHP's policy exception on the plan creation form for viewers without "Can
  Create Build Plans", and the builtin form `/harbormaster/plan/edit/form/default/`; the
  application settings read under PHP's keys (`harbormaster.plans`, and the misspelled
  `harbomaster.plan.default.view`: configured policies were ignored, a configured create policy
  stricter than administrators let administrators create plans PHP refused); visitors' login
  links of paths with `$` (log line ranges), which went to PHP.
- **Census** (fresh copies, same steps): `--harbormaster` users 51 → 5 of 7,942 (the five:
  `queryautotargets` racing another for the new autoplan, MySQL's duplicate key, once per
  install); a visitor 16 → 0 of 900; alice on the public copy 852 → 854 of 2,564, all but the
  race "a favicon PHP composes" (the unread dot's favicon PHP composes with GD once per install,
  after which Rust serves the pages: checked).
- **Left to PHP**: HTTP build steps (a request can't be taken back), `willStartBuild()` of
  "Abort Older Builds", "Wait for Previous Builds" of commits; the composed favicon; visitors'
  fragments of logs of plans they can't see (PHP's login page); plan forms other than `default`;
  MFA, passwords, OAuth, tokens, `conduit.connect` by rule.
- New: `parity/web-writes/harbormaster-tail-5.json` (6) and `-alice.json` (6),
  `parity/web-writes-public/harbormaster-tail-5-anonymous.json` (7), page-compare's
  `harbormaster-tail-5` and `harbormaster-tail-5-anonymous` (15 pages, after
  `seed-harbormaster-tail-4.py` and the new `seed-harbormaster-tail-5.py`; the seeded logs' IDs
  are read from the copy), nginx routes and checks for the steps without an ID and `form/default/`.
- **Checks**: parity-all on fresh fab70/fab71: writes 1785 / 55 / 0 (1840), web-writes 3046 / 131 / 0 (3177), verdicts == scenarios; the public corpus `harbormaster-tail-5-anonymous` 7 / 0 / 0. page-compare on fresh copies: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, realdata 518 / 31 / 4 (after `seed-herald-tail.py`), realdata-anonymous 786 / 12 / 5 (every DIFFERENT is D9115's); harbormaster-tail 33 / 0 / 0, -2 29 / 0 / 0, -4 41 / 2 / 0, -5 15 / 0 / 0, as alice and as admin; on the public copy harbormaster-tail-3 13 / 0 / 0 (visitor, alice, admin), -4-anonymous 43 / 0 / 0, -5-anonymous 15 / 0 / 0 (visitor, alice, admin). nginx routing 560 ok / 0, fmt, clippy clean, workspace tests 2323 passed (the two tests that expected the old fallback updated, then the crates rerun).

## 2026-12-29 (Projects, fourth pass: the picture form, new projects' policies, visitors' advanced search)

Branch `wip/projects-tail-4`, from `rust-port` 1a0c5f19ae (`fabrique-20261229.1`).
rust/FALLBACK_AUDIT.md ("Projects' tail 4") has the tables.

- **The project picture form** (`GET /project/picture/<id>/`, `project_picture.rs`, Phabricator
  style): the builtin images of PHP's `resources/builtin/projects/v3/`, read from the app volume
  Rust mounts in `find`'s order (`readdir()`, which `read_dir()` gives on the same directory), the
  current picture, the default picture, "Use Icon and Color" (the compose builtin's key), the icon
  composer and the upload form; the project's menu without crumbs. Builtin images PHP must write
  first (with GD for the icon and color one), milestones, directories Rust can't list as `find`,
  the modern style and workflow requests stay PHP's.
- **`project.edit` creating root projects with their policies** (BMO's group creation):
  `validatePolicyTransaction()` against the project `initializeNewProject()` makes, which has no
  members yet; its errors alone when the other transactions are valid; the policy transactions
  without old values (`getTransactionOldValue()` of a new object).
- **`project.query`'s `offset`**: the first visible projects skipped, then the page.
- **Visitors' advanced project search** (`/project/query/advanced/`): the form of the empty query
  PHP saves for them too.
- **Project pages of the Administrators and No One policies** (the groups BMO creates): their
  global names and icons.
- **Census** (fresh copies): `--projects` users 147 → 0 of 6,698; visitors 2 → 0 of 1,846;
  project pages users 0 of 1,312 (after the census writes; 5 before the global policies' names),
  visitors 0 of 644. `fallback-sweep.py --projects` now has PHP draw the picture form of the first
  project of each icon and color, as real installs have the builtin images.
- **What stays PHP's**: uploads and pictures other than the default one (GD thumbnails), builtin
  images PHP writes on first use, project creation whose policies exclude the actor along with
  other errors, the members' object policy, custom policies, subprojects, milestones, spaces,
  custom fields; MFA, passwords, OAuth, tokens and `conduit.connect` by rule.
- New: `parity/writes/projects-tail-4-alice.json` (15), `parity/writes/projects-tail-4.json` (3),
  `parity/web-writes/projects-tail-4-alice.json` (10),
  `parity/web-writes-public/projects-tail-4-anonymous.json` (5); page-compare lists
  `projects-tail-4` and `projects-tail-4-anonymous`; tests `styles.rs`
  (`project_picture_forms_render_in_the_phabricator_style`,
  `projects_of_administrators_render_in_the_phabricator_style`, the visitors' advanced search),
  `project_picture` unit tests, `apps/project` `creates_projects_with_policies_like_php` and
  `legacy_query.rs` offsets; each fails without its change.
- **Security review fixes**: new projects check the default view and edit policies of types without a transaction, as `validatePolicyTransaction()` does ("The selected edit policy excludes you…"; L1, low); the picture form's `GET` route has its nginx check and comment; the checkout's builtin directory is a fallback of debug builds only; a test of a current picture the viewer can't see.
- **Checks**: full run on fresh fab65, fab66 (cebu, 2026-12-29): writes 1799 / 59 / 0 (1858 = 1840 + 18), web-writes 3042 / 133 / 0 (3175 = 3165 + 10), verdicts == scenarios, 0 DIFFERENT; page lists on fresh copies: alice 865/1/4, admin 929/5/4, common 65/14/0, realdata 518/31/4, realdata-anonymous 786/12/5 (every DIFFERENT D9115's, unchanged), projects-tail 13/0/0, projects-tail-2 13/0/0, projects-tail-4 8/0/0 (alice and admin each), projects-tail-2-anonymous 26/0/0, projects-tail-4-anonymous 2/1/0; workspace tests 2325 passed, 0 failed; `cargo +nightly fmt --check` and clippy `-D warnings` clean; nginx routing 556 ok, 0 non-ok.

## 2026-12-29 (search and saved queries, fifth pass)

Branch `wip/search-tail-5`, from `rust-port` 2b0bc67e22;
rust/FALLBACK_AUDIT.md has the tables ("Search and saved queries, fifth pass").

- **Ported**: subscriptions without effect on files and Herald rules (PHP's editor goes on without
  the transaction: the object saved, a publish task without transactions, PHP's answer); the
  advanced searches (`query/advanced/`, the empty query saved under PHP's key, and the builtin
  queries' forms) of applications, Conduit methods, bulk jobs, buildables, builds, build plans,
  Herald rules, mail, feed, flags, notifications and Spaces; for logged-out visitors, the Saved
  Queries pages of the engines whose lists Rust draws for them, the advanced searches of
  dashboards, panels, portals and projects, and the webhook lists; the typeaheads
  `HarbormasterBuildStatusDatasource`, `HarbormasterBuildPlanDatasource` (PHP's inverted
  datasource query: every visible plan) and `PhabricatorSearchDocumentTypeDatasource` (nginx
  routes them); `r <text>` jumps of the search box (the one visible repository the Ferret index
  matches). Checked: buildables whose revision, diff or commit the viewer can't see are PHP's 404,
  as Rust answered (the `Lookup::Missing` comment fixed).
- **Census** (fresh copies, same steps): `--search-forms` users 237 → 129 of 1,447, visitors
  150 → 58 of 688; `--search-actions` users 428 → 162 of 9,585 (edits without effect 266 → 0);
  `--system` visitors 140 → 124 of 4,766.
- **Left to PHP**: build initiators' and user log types' typeaheads; the advanced searches and
  Saved Queries of the Conduit log, webhooks, people logs and settings; mutes without effect;
  users' mutes, subscriptions and custom policies of commits and build plans; PHID and `s` jumps;
  `almanac.*.search` and `calendar.event.search`; MFA, passwords, OAuth, tokens,
  `conduit.connect` by rule.
- New: `parity/web-writes/search-tail-5-alice.json` (5), `parity/web-writes-public/search-tail-5-anonymous.json`
  (6), `parity/ajax/search-tail-5-typeaheads.json` (21), page-compare lists `search-tail-5` and
  `search-tail-5-anonymous`, nginx routes and checks for the three typeaheads.
- **Checks**: Branch release build (a5e5318889): full `parity-all.sh` on fresh fab70 and fab71: writes 1785 / 55 / 0 (1840), web-writes 3054 / 128 / 0 (3182: the 5 new scenarios all same, 3 older ones now Rust's), verdicts == scenarios. page-compare on the private copy: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, realdata 518 / 31 / 4 (after `seed-herald-tail.py`); search-tail-2 10 / 3 / 0, -3 16 / 0 / 0, -4 29 / 3 / 0, -5 50 / 0 / 0, as alice and as admin; on the public copy (session `none`): realdata-anonymous 786 / 12 / 5, search-tail-3-anonymous 27 / 1 / 0, -4-anonymous 11 / 0 / 0, -5-anonymous 39 / 0 / 0; every DIFFERENT is D9115's. `search-tail-5-anonymous.json` 6 / 0 / 0 and the typeaheads corpus 21 / 0 / 0 on the public copy. Workspace tests with MySQL 2327 passed / 0 failed (three older tests which expected the old fallbacks updated), nginx routing 564 ok / 0 non-ok, fmt and clippy clean.


## 2026-12-29 (Differential, seventh pass: D9124's view options, diffs without a revision, the relationship selectors' searches)

Branch `wip/differential-tail-7`, from `rust-port` 4c9319fbfa (`fabrique-20261229.2`);
rust/FALLBACK_AUDIT.md has the tables ("Differential's tail 7").

- **Ported**: the view state changes of D9124's changeset (a comment PHP can't read the context
  of) saved as PHP saves them before its `TypeError`, then PHP's error, page and Ajax; the
  changesets list of a diff without a revision as PHP's `PhutilAggregateException` page (byte for
  byte); the parent and child selectors' searches (`PhabricatorSearchRelationshipSourceController`
  with a query: the named revision first, then the Ferret engine's visible results, filtered and
  without the excluded revision); the inline editor of a comment whose context PHP cached (the
  cached context, a broken entry a miss); comment form tokenizers posted unchanged as edits
  without effect (the "no effect" dialog, "Post as Comment", continue posts).
- **Census** (fresh copies, same steps): users `--ajax` 32 → 0 of 12,429; users `--differential`
  27 → 2 of 34,545 (the census's concurrent writes); the selectors' searches, now asked by the
  census, 1,920 → 300 of 1,920 (searches from revisions the viewer can't see); visitors `--ajax`
  and `--differential` 0 → 0; emilio's reviewer write corpus: 47 "list changes without effect"
  of 1,420 now Rust's.
- **Left to PHP**: selectors' searches from a hidden revision, queries PHP's compiler rejects,
  commit selectors; unusual cached contexts (a serialized `false`); the changesets list of a diff
  without a revision with parameters; MFA, passwords, OAuth, tokens, `conduit.connect` by rule.
- New: `parity/web-writes/differential-tail-7-alice.json` (31), page-compare lists
  `differential-tail-7` and `differential-tail-7-anonymous`; tests in `styles.rs`,
  `relationships.rs`, `inline_edit.rs`, `web_edit.rs`; no new nginx route.
- **Checks**: Branch release build (bc333e47d4): workspace tests with MySQL 2338 passed / 0 failed (2335 at the tag), `cargo +nightly fmt --check` and clippy `-D warnings` clean, nginx routing 565 ok / 0 non-ok (no new route). Full `parity-all.sh` on fresh fab65 and fab66: writes 1799 / 59 / 0 (1858, as at the tag), web-writes 3091 / 132 / 0 (3223: the 31 new scenarios 29 / 2 / 0, the others as at the tag), verdicts == scenarios. Page-compare on a fresh fab65: alice 866 / 0 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, then `seed-herald-tail.py` and realdata 518 / 31 / 4, differential-tail-3 18 / 0 / 0, differential-tail-4 23 / 0 / 0, differential-tail-6 17 / 0 / 0 and differential-tail-7 4 / 0 / 0, as alice and admin; on a fresh public fab66 (session `none`): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5, differential-tail-6-anonymous 11 / 0 / 0, differential-tail-7-anonymous 2 / 0 / 0. Every DIFFERENT is D9115's.

## 2026-12-29 (Herald's tail 4: rules of every adapter, rule transcripts, webhooks)

Branch `wip/herald-tail-4`, from `rust-port` 4c9319fbfa (`fabrique-20261229.2`).
rust/FALLBACK_AUDIT.md ("Herald's tail 4") has the tables.

- **Ported** (Phabricator style): the pages, edit forms and saves of global and personal rules of
  every adapter (commits, diffs, projects, outbound mail, calendar events, Herald rules) with the
  fields and actions the rule pages describe; the transaction views of rule transcripts; tagged
  webhooks' pages, the webhook creation form, the webhooks' advanced search and Saved Queries.
- **Bug fixed**: a rule about rules created or enabled again is evaluated by PHP's Herald on
  itself; the Rust editor wrote it without that evaluation. Now PHP's, before any write.
- **Security review notes**: comments of `object_subscriptions.rs` and the Herald editor,
  `build_plans()` paging, a test of advanced searches by viewers who can't use the application.
- **Census** (`fallback-sweep.py --herald` on fresh copies seeded with `seed-herald-tail-4.py`):
  179 → 52 of 13,617 requests; visitors after 10 of 6,344 (webhook pages, the object rule).
  `fallback-sites.py`: 3,892 → 3,894 (Herald 196 → 198).
- **What stays PHP's**: object rules, the commit test console, views of rule transcripts where a
  rule ran (but `xactions/`), H21's form, visitors' webhook pages, the modern style's saves of
  other adapters; MFA, passwords, OAuth, tokens, `conduit.connect` by rule.
- New: `seed-herald-tail-4.py`, `parity/web-writes/herald-tail-4{,-alice}.json` (9 / 2 / 0,
  4 / 0 / 0), `parity/web-writes-public/herald-tail-4-anonymous.json` (3 / 1 / 0), page-compare
  lists `herald-tail-4` (53 / 0 / 0 admin, 52 / 1 alice) and `herald-tail-4-anonymous`
  (52 / 1 / 0); no new nginx route.
- **Checks**: workspace tests 2339 passed / 0 failed (one full run, MySQL); `cargo +nightly fmt
  --check` and clippy `-D warnings` clean; nginx routing 565 ok / 0 non-ok. Full `parity-all.sh`
  on fresh fab70/fab71: writes 1799 / 59 / 0 (1858), web-writes 3075 / 132 / 0 (3207 = 3192 + 15),
  verdicts == scenarios. page-compare on fresh copies: alice 865 / 1 / 4, admin 929 / 5 / 4,
  common 65 / 14 / 0, after `seed-herald-tail.py` realdata 518 / 31 / 4, herald-tail-3 33 / 0 / 0,
  search-tail-5 50 / 0 / 0; public copy realdata-anonymous 786 / 12 / 5, search-tail-5-anonymous
  39 / 0 / 0; after `seed-herald-tail-4.py` herald-tail-4 alice 52 / 1 / 0, admin 53 / 0 / 0,
  herald-tail-4-anonymous 52 / 1 / 0 (same / PHP's / DIFFERENT; every DIFFERENT is D9115's).

## 2026-12-30 (Diffusion, sixth pass)

Branch `wip/diffusion-tail-6`, from `rust-port` a529c83b4a (`fabrique-20261230.1`);
rust/FALLBACK_AUDIT.md has the tables ("Diffusion's tail 6").

- **Ported**: PHP's `CommandException` of the Git commands PHP doesn't catch, with PHP's command
  line (`PhutilCommandString` quoting, `%Ls`'s trailing space): as Conduit errors
  (`internal.commit.search` of commits Git can't read, `diffusion.browsequery`'s `cat-file`,
  `diffusion.rawdiffquery`'s parents, `diffusion.branchquery` with `contains`) and as unhandled
  exception pages (browse, raw diffs, a commit's branches), for visitors too; working copies
  missing inside the repositories' directory (`repository.default-local-path`, which Rust's host
  shares with PHP's): PHP's `FilesystemException` and `resolverefs`' empty answer; a repository's
  lint without codes in the Phabricator style (PHP's `RuntimeException`, "Array to string
  conversion"); repository creation's policy exception for users without "Can Create
  Repositories" (`edit/`, `?vcs=`, `form/<key>/`, `nocreate/`) and the edit policy exception on
  the repository form pages Rust doesn't draw.
- **Census** (fresh copies of `cebu-20261216.sql`): `--diffusion --file-ajax` users 446 → 405 of
  2,645, visitors 44 → 16 of 1,296.
- **Left to PHP**: Mercurial (by rule); working copies outside the repositories' directory (R3's
  `/repo/3/`: Rust can't know PHP's filesystem there); commits Git can't read, unpublished and
  unimported commits on the commit page; users' creation forms (with the capability), the sync log,
  symbols, identity forms; the repository form pages whose fields Rust doesn't write (for editors),
  the picture form, identity edit actions, commit edits of other repositories; lint pages with
  codes; MFA, passwords, OAuth, tokens, `conduit.connect` by rule.
- New: page-compare's `diffusion-tail-6` and `diffusion-tail-6-anonymous`; no new nginx route.
- **Checks** (release build of acc825024c; later commits docs and page-compare lists only):
  workspace tests with MySQL 2345 passed, 0 failed (2345 announced, 209 binaries);
  `cargo +nightly fmt --check` and clippy `-D warnings` clean; nginx routing 565 ok, 0 non-ok.
  Full `parity-all.sh` on fresh fab65 and fab66: writes 1799 / 59 / 0 (1858, as at the tag),
  web-writes 3105 / 133 / 0 (3238; the tag's 3104 / 134), verdicts == scenarios. Then
  page-compare on those copies, seeds in the tag run's order: alice 866 / 0 / 4, admin 929 / 5 / 4,
  common 65 / 14 / 0, diffusion-tail-3 8 / 0 / 0, -4 40 / 0 / 0, -5 4 / 0 / 0 (alice and admin),
  diffusion-tail-6 alice 26 / 1 / 0 (R3's clone dialog), admin 16 / 11 / 0 (creation and form
  pages, PHP's for administrators), after `seed-herald-tail.py` realdata 518 / 31 / 4, after
  `seed-diffusion-files.sh` diffusion-files 150 / 4 / 0 (alice, admin); on the public copy
  (session `none`): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5,
  diffusion-tail-3-anonymous 15 / 0 / 0, -4 37 / 0 / 0, -5 14 / 0 / 0, -6 15 / 0 / 0,
  diffusion-files 142 / 12 / 0; every DIFFERENT is D9115's. `test_page_compare.py` OK after removing
  system-tail-3-anonymous's two duplicate menu items.

## 2026-12-30 (People and settings, fifth pass: the search page, global defaults, dates, relevance)

Branch `wip/people-tail-5`, from `rust-port` a529c83b4a (`fabrique-20261230.1`). rust/FALLBACK_AUDIT.md
("People and settings, fifth pass") has the tables.

- **Settings**: the `search` page of the edit engine (Phabricator style) with the Search Scope
  setting (All Documents, Current Application, enabled global queries; the viewer's own are
  refused as by PHP), its saves, workflow dialog and `/settings/adjust/`; administrators' global
  defaults forms (template panels, stored values, cancel button; saves stay PHP's); the empty
  advanced searches of the settings list and the activity logs.
- **People**: `createdStart`/`createdEnd` as `YYYY-MM-DD` or epochs (relative dates stay PHP's);
  posts to the advanced search without `__form__`; `user.search`'s `relevance` order on its
  first page (cursors stay PHP's).
- **Review items**: keyset paging of `build_plans()`, a 64 MiB cap on the inflation of
  Diffusion's cache entries, Herald tests (hidden transcript transaction, unusable webhook
  search, refused saves of other adapters' rules).
- **What stays PHP's**: authentication panels (by rule), administrators' invites list, saves of
  the global defaults, relevance cursors, relative dates.
- **Census** (`fallback-sweep.py --people`, fab70, 9,152 requests): 46 → 17 (16 by rule, 1 invites).
- New: `parity/writes/people-tail-5.json` (11: 10 same, 1 left to PHP),
  `parity/web-writes/people-tail-5-alice.json` (17: 11 same, 6 left to PHP),
  `parity/web-writes/people-tail-5.json` (3: 1 same, 2 left to PHP), page-compare's
  `people-tail-5` and `people-tail-5-anonymous` lists; tests `apps/people/tests/search.rs` and
  additions to `styles.rs`, `system.rs`, `setting.rs`, `datasource.rs`, `cache.rs`.
- **Review fixes** (independent review of 7bc5f71fcf: no high or medium): multipart posts of the
  people search go to PHP; `user.search`'s relevance ranks at most 1,000 matches (`load()` applies
  the fulltext condition, so the cap counts the users matching the term, not the install's
  users; past it, PHP); the global defaults are never saved by Rust; a 64 MiB inflation budget
  per read of Diffusion's cache; tests of the users' refusals.
- **Checks** (release build of de0f3fba67): `parity-all.sh` on fresh fab71 and fab72: writes
  1809 / 60 / 0 (1869), web-writes 3120 / 138 / 0 (3258), verdicts == scenarios. page-compare
  on fab71: alice 866 / 0 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, people-tail 13 / 0 / 0,
  people-tail-4 12 / 0 / 0 (alice) and 10 / 2 / 0 (admin: the invites), people-tail-5 17 / 0 / 0
  (alice, admin), herald-tail-3 33 / 0 / 0; after `seed-herald-tail.py` realdata 518 / 31 / 4;
  after `seed-people-tail-3.py` people-tail-3 14 / 0 / 0; after `seed-herald-tail-4.py`
  herald-tail-4 52 / 1 / 0 (alice) and 53 / 0 / 0 (admin); on fab72 made public
  realdata-anonymous 786 / 12 / 5, people-tail-4-anonymous 16 / 0 / 0, people-tail-5-anonymous
  17 / 0 / 0; every DIFFERENT is D9115's. fmt and clippy clean; workspace tests with MySQL
  2349 passed / 1 failed (an old assertion that `search-scope` adjustments are PHP's, updated),
  then the affected crates 1038 passed after the review fixes; nginx routing 565 ok / 0 other.


## 2026-12-30 (Dashboards, panels, portals and menus, third pass)

Branch `wip/dashboards-tail-3`, from `rust-port` d8f94aff8c (`fabrique-20261230.2`);
rust/FALLBACK_AUDIT.md has the tables ("Dashboards, panels, portals and menus, third pass").

- **Ported**: dashboards with tags (the list's slim tags, four then "…" with the names as its
  tooltip; the curtain's Tags; projects the viewer can't see as "Restricted Project", also on
  revisions' and webhooks' tags; the timeline's tag additions and removals); the advanced search of
  builtin dashboard, panel and portal queries; the portals' "Manage Portal" page (header, curtain,
  timeline, "created this portal."); saved builtin quick-create forms (renamed, disabled, other view
  policies, created from their ID) in favorites, the main menu and form items; the repository
  engine's form token; portal menus for visitors ("Configure Menu"'s 404, the item forms' PHP 8
  exception, the 404 of portals no one has); the login page of `nocreate/` dialogs for visitors
  (nginx routes `/dashboard/edit/nocreate/` and `/portal/edit/nocreate/`).
- **Census** (fresh copies, the tag's binary then the branch's, same seeds and steps):
  `--dashboards` users on the dump 13 → 0 of 3,561; after `seed-wide-dashboards.php`,
  `seed-dashboards-tail-2.php` and `seed-dashboards-tail-3.php` 4,391 → 0 of 5,984 (17 of 5,916
  with the two earlier seeds only, at the tag); visitors and alice on the seeded public copy
  1,127 → 0 of 2,937.
- **Left to PHP**: users' `nocreate/` dialogs, tag changes adding and removing at once, the modern
  "Manage Portal", configured create forms other than `default`; MFA, passwords, OAuth, tokens,
  `conduit.connect` by rule.
- New: `rust/scripts/seed-dashboards-tail-3.php`, page-compare's `dashboards-tail-3` and
  `dashboards-tail-3-anonymous`, tests in `styles.rs`; no write ported, no new parity scenario.
- **Checks** (branch release build 8974206e79; `rust-port` d8f94aff8c unchanged): full `parity-all.sh` on fresh fab65 and fab66 (118 minutes): writes 1809 / 60 / 0 (1869), web-writes 3117 / 141 / 0 (3258), as at the tag, verdicts == scenarios; on those copies afterwards, anonymous 61 / 0 / 0 (the other lists were stopped when the copies were handed back; they were run on fresh copies before the parity run, below). Page-compare on fresh fab65 (private) and fab66 (public, after `seed-public-install.sh` and a restart of PHP): alice 866 / 0 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, dashboards-tail-2 9 / 0 / 0 as alice and as admin; after `seed-wide-dashboards.php` dashboards 202 / 6 / 0 as alice and 206 / 2 / 0 as admin; after `seed-dashboards-tail-2.php` and `seed-dashboards-tail-3.php` dashboards-tail-3 29 / 6 / 0 as alice and 32 / 3 / 0 as admin (the pages left to PHP: users' `nocreate/` dialogs and the redirects of "Configure Menu" pages); after `seed-herald-tail.py` realdata 506 / 43 / 4: 12 more left to PHP than the usual 518 / 31 / 4, project lists which the existing "configured project forms" fallback (`has_stored_forms()`, any stored project or repository form) leaves to PHP once `seed-dashboards-tail-3.php` has saved its forms, so realdata must be compared before that seed; anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5, then after the three seeds dashboards-tail-2-anonymous 195 / 0 / 0 (a first pass had `/dashboard/view/16/` DIFFERENT by one Javelin metadata index in the main menu, `0_54` against `0_55`, not reproduced by three reruns of the page nor by a rerun of the list: the counter HANDOFF.md notes) and dashboards-tail-3-anonymous 19 / 0 / 0; every DIFFERENT is D9115's. Workspace tests with MySQL (tmpfs, 13319) 2354 passed / 5 failed: four of this branch's tests in `styles.rs` (assertions fixed) and files' `uploads_chunks` (the test server's default 4 MB `max_allowed_packet`); then `-p phab-web -p phab-app-files` 854 passed / 0 failed with a 32 MB packet. nginx routing 568 ok / 0 non-ok (the 3 new checks), `test_page_compare.py` OK, `cargo +nightly fmt --check` and clippy `--workspace --all-targets -D warnings` clean.

## 2026-12-30 (Files, fourth pass: the edit form's subscribers, view policy timelines, hidden objects' dialogs, relative dates)

Branch `wip/files-tail-4`, from `rust-port` d8f94aff8c (`fabrique-20261230.2`). rust/FALLBACK_AUDIT.md ("Files' tail 4") has the tables.

- **Edit form**: subscriber changes (`+`/`-` against the posted `.initial` tokens, users who exist) written as PHP: `core:subscribers`, the subscription edges in `PhabricatorSubscriptionsEditor::save()`'s order (the shared helper fixed for Herald too), the publish task's removed recipients in Cc and the `removed` stamp. Other tokens, stale forms and changes with errors stay PHP's.
- **File pages**: `core:view-policy` titles (global, custom, users, projects) and timeline groups sorted by `getActionStrength()`.
- **Curtain dialogs**: hidden objects get `executeOne()`'s policy exception (revisions, diffs, projects; visitors' login page, repositories too; build logs 404) instead of Rust's 404; deleted files' attachments: "Unknown Object (File)" in the list, "Unknown Object (VOID)" in their dialogs.
- **File searches**: `<n> days/weeks ago` read as `strtotime()`.
- **Census** (`fallback-sweep.py --files`, fresh copies): 1,448 of 11,689 → 1,416 of 11,699 (the 10 new requests are the sweep's edit posts, all Rust's); visitors 674 → 666 of 1,848; what remains is thumbnails not made yet (GD). `fallback-sites.py`: 3,921 → 3,929 (Files 231 → 239).
- **What stays PHP's**: thumbnails not made yet, lightbox comments, other file transactions, other objects' policy exceptions for users, subscriber tokens other than existing users, other relative dates, empty raw diffs, CDN and alternate-domain data, S3 (the user's decision).
- New: `parity/web-writes/files-tail-4.json` (12: 8 same, 4 left to PHP by design), `files-tail-4-alice.json` (3 same); page-compare `files-tail-4` and `files-tail-4-anonymous` (`seed-files-tail-4.py`); tests in `files.rs`, `styles.rs`, `apps/files`, `revision_queries`.
- **Checks** (release build of ddb91c70c6, with the review fixes) `parity-all.sh` on fresh fab72 and fab73: writes 1809 / 60 / 0 (1869), web-writes 3128 / 145 / 0 (3273; the tag's 3117 / 141 / 0 plus `files-tail-4` 8 / 4 / 0 and `files-tail-4-alice` 3 / 0 / 0), verdicts == scenarios. page-compare on those copies: alice 866 / 0 / 4, admin 929 / 5 / 4, common 65 / 14 / 0; after `seed-herald-tail.py` realdata 518 / 31 / 4; after `seed-files-tail-4.py` files-tail-4 22 / 1 / 0 (alice, admin); after `seed-diffusion-files.sh` diffusion-files 150 / 4 / 0; fab73 made public: files-tail-4-anonymous 19 / 1 / 0, realdata-anonymous 786 / 12 / 5; every DIFFERENT is D9115's. Workspace tests with MySQL 2359 passed / 0 failed (2359 announced; then all phab-web and phab-app-files tests, 854, after the review fixes), nginx routing 565 ok / 0 other, fmt and clippy clean. Review (independent, of 7546b296b3): one low (quadratic token handling), one note (spaces), fixed; the shared spaces filter no longer queries `differential_revision.spacePHID`, a column this fork doesn't have.


## 2026-12-30 (Differential, eighth pass: the relationship selectors' sources of revisions which don't load)

Branch `wip/differential-tail-8`, from `rust-port` fcaf4fd3c3 (`fabrique-20261230.3`);
rust/FALLBACK_AUDIT.md has the tables ("Differential's tail 8").

- **Ported**: the parent and child selectors' searches (`/search/source/revision.has-{parent,child}/<PHID>/`)
  from a revision the viewer can't see, or sees and can't edit (`executeOne()`'s policy exception
  with `CAN_VIEW` and `CAN_EDIT`), and from a revision or relationship which doesn't exist (PHP's
  404): in the Phabricator style, Rust's error pages draw PHP's answer, byte for byte:
  `PhabricatorAjaxRequestExceptionHandler`'s Ajax error for the selector's posts, the exception's
  dialog for workflow requests, the policy page for a `GET`, the 404 page in the request's metadata
  block.
- **Fixed**: the Ajax policy error of an exception carrying a custom policy's rules (which PHP
  renders as it raises the exception: hovercard metadata, a behavior and the policy views'
  resources in the answer) now goes to PHP on every route; Rust drew it without them.
- **Census** (fresh copies, same steps, tag binary then branch binary): users `--differential`
  302 → 1 of 36,465 (300 selector searches from revisions which don't load → 0; the census's
  concurrent writes, a MySQL deadlock between two of its own requests, 2 → 1); users `--ajax`
  0 → 0 of 12,429; visitors `--ajax` 0 → 0 of 3,201 and `--differential` 0 → 0 of 4,818.
- **Left to PHP**: Ajax policy errors with a custom policy's rules, the modern style, Quicksand,
  commit sources, logged-out visitors' posts, developer mode; the census's concurrent writes;
  MFA, passwords, OAuth, tokens, `conduit.connect` by rule.
- New: `parity/web-writes/differential-tail-8-alice.json` (15) and `differential-tail-8.json` (3),
  page-compare lists `differential-tail-8` and `differential-tail-8-anonymous`; tests in
  `relationships.rs`; no seed script, no new nginx route.
- **Review fix**: no revision (commit) loads for a viewer who can't use Differential (Diffusion):
  PHP's 404 before any policy check, as `canViewerUseQueryApplication()`.
- **Checks**: Branch release build (39f44b4b2a, with the review fix): workspace tests with MySQL 2364 passed / 0 failed (on 7a34078668; after the review fix `relationships` 9 / 9 and `styles` 177 / 177), `cargo +nightly fmt --check` and clippy `-D warnings` clean, nginx routing 568 ok / 0 non-ok (no new route), `test_page_compare.py` OK. Full `parity-all.sh` on fresh fab65 and fab66 (the valid run; a first run on 7a34078668 was stopped when the host's memory pressure killed the copies' databases): writes 1809 / 60 / 0 (1869, as at the tag), web-writes 3145 / 146 / 0 (3291: the tag's 3128 / 145 / 0 plus `differential-tail-8-alice` 14 / 1 / 0, the custom edit policy left to PHP by design, and `differential-tail-8` 3 / 0 / 0), verdicts == scenarios. Page-compare on a fresh private copy (7a34078668): alice 866 / 0 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, then `seed-herald-tail.py` and realdata 518 / 31 / 4; on a fresh public copy (session `none`): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5; every DIFFERENT is D9115's. `differential-tail-8` (39f44b4b2a, fresh copies) alice 4 / 1 / 0, admin 3 / 2 / 0, `differential-tail-8-anonymous` 0 / 2 / 0 (the "PHP serves it" entries are Rust's JSON answers for revisions the viewer can edit, which carry no `X-Phab-Style`, and the visitors' pages, which stay PHP's).

## 2026-12-30 (search, flags and subscriptions, sixth pass)

Branch `wip/search-tail-6`, from `fabrique-20261230.3` (fcaf4fd3c3);
rust/FALLBACK_AUDIT.md has the tables ("Search, flags and subscriptions, sixth pass").

- **Ported**: users' subscriptions and mutes of Git commits (`PhabricatorAuditEditor`: `subscribers.add`/`.remove`
  and a web-only `mute` transaction, PHP's "Automatically Subscribed" dialog for the author) and of build plans
  (`HarbormasterBuildPlanEditor`: the plan saved, no feed or mail), dialog and post; build plan timelines draw
  subscriber titles and hide mutes; custom policy dialogs of commits and build plans (objects and types) and of the
  dashboard type, `policy.create` for these types; the typeaheads `PhabricatorUserLogTypeDatasource` and
  `HarbormasterBuildInitiatorDatasource` (Herald rules by name prefix or `H<id>`), nginx routes them; visitors' login
  page or "Login Required" dialog for every saved-query controller and the sync log's queries; the global search's
  Saved Queries page (Rust answered 404, users and visitors); the Conduit call log's advanced search and Saved Queries
  page (Conduit's application menu); administrators' Saved Queries pages of the activity logs and the settings list;
  Harbormaster's engines without pages (`artifact`, `log`, `step`, `target` query pages: PHP's 404, visitors' login).
- **Census** (fresh copies, same steps): `--search` users 12 → 7 of 11,101 (visitors 0 of 5,340); `--search-forms`
  users 119 → 36 of 1,447, visitors 54 → 12 of 688; `--search-actions` users 162 → 61 of 9,585 (60 Mercurial
  commits, by rule), visitors 44 → 0 of 4,250.
- **Left to PHP**: Mercurial commits (by rule); mutes without effect; hidden commits and plans; the users' sync log;
  `differential/diff` (Differential) and `feed/transactions` queries; revision handles in `/policy/explain/`, `RIDT`
  hovercards; the modern style's subscriber titles on build plans; MFA, passwords, OAuth, tokens, `conduit.connect`
  by rule.
- **Shared code** (minimal; nothing in Differential's crates): `apps/diffusion/src/commit_edit.rs` (the web-only
  mute), `apps/herald/src/web.rs` (`RuleFilter::name_prefix`), `apps/policy/src/create.rs` (three types),
  `phab-web/src/datasource.rs` (two classes; the people functions' composite factored).
- **Review** (independent, of e7e97a9d83): no high or medium; L1 (two concurrent plan subscriptions or commit mutes
  wrote two transactions: edges now read under the row lock, commits changed during the edit go to PHP) and L2 (an
  escaping test which couldn't fail) fixed with tests which failed before; the notes (hidden commits, applications
  the viewer can't use, posts without a valid CSRF token) added as tests. `phab-db/src/edges.rs` gains
  `load_edges_in` (shared, the query factored, `load_edges` unchanged).
- **Seeds**: none; realdata is compared after `seed-herald-tail.py` (its transcripts 9001 to 9006).
- New: `parity/web-writes/search-tail-6-alice.json` (23), `parity/web-writes-public/search-tail-6-anonymous.json` (5),
  `parity/ajax/search-tail-6-dialogs.json` (11), `parity/ajax/search-tail-6-typeaheads.json` (26), page-compare lists
  `search-tail-6` and `search-tail-6-anonymous`, nginx routes and checks.
- **Checks**: (release build of 5564cb9d98, with the review fixes): full `parity-all.sh` on fresh fab72 and fab73: writes 1809 / 60 / 0 (1869, as at the tag), web-writes 3150 / 146 / 0 (3296: the tag's 3128 / 145 / 0 and `search-tail-6-alice` 22 / 1 / 0, the one left to PHP its Mercurial commit by rule), verdicts == scenarios; then on fab73 made public `web-writes-public/search-tail-6-anonymous.json` 5 / 0 / 0 and search-tail-6-anonymous 23 / 0 / 0, on fab72 search-tail-6 19 / 0 / 0 as alice and as admin. Page-compare on fresh copies (binary of 1f1092980c): alice 866 / 0 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, after `seed-herald-tail.py` realdata 518 / 31 / 4 (binary of e7e97a9d83), on a public copy realdata-anonymous 786 / 12 / 5; every DIFFERENT is D9115's. Ajax corpora `search-tail-6-dialogs` and `-typeaheads` 36 / 1 / 0 as alice and as admin. Workspace tests with MySQL 2365 passed / 0 failed (the new checks are in existing test functions), nginx routing 572 ok / 0 non-ok, `test_page_compare.py` OK, `cargo +nightly fmt --check` and clippy `--workspace --all-targets -D warnings` clean.

## 2026-12-31 (Projects, fifth pass: the creation forms nginx sent to PHP)

Branch `wip/projects-tail-5`, from `fabrique-20261231.1` (2fa3442195).
rust/FALLBACK_AUDIT.md ("Projects' tail 5") has the tables.

- **The census's blind spot**: `fallback-sweep.py --projects` didn't check nginx's routes, and Rust
  answered 404 to `/project/edit/` without an ID: the creation, subproject and milestone forms (312
  users' and 156 visitors' requests of the census) went to PHP while the census showed 0. The
  census now marks requests nginx doesn't route, and posts the creation form as browsers do.
- **The creation form** (`GET /project/edit/`, `/project/edit/form/default/`,
  `project_create_page.rs`, Phabricator style): the edit form's fields with
  `initializeNewProject()`'s values, the "Initial Members" tokenizer, the application's default
  policies with the type's custom policy URI; `project.create` checked first.
- **Subproject and milestone forms** (`?parent=N`, `?milestone=N`, by ID or PHID): the parent's
  handle field (`Control::LabeledHandles`), crumbs and cancel URI; the parent's policy exceptions
  as the edit form's; milestones without icon, color, members or policies.
- **Creating root projects from the form** (`POST`, `web::create()`): `core:create` and the
  fields' transactions in the form's order, `core.default` on those posting the empty form's value
  (`editor::apply_with_defaults()`), through the editor of `project.edit`'s new projects; the
  redirect to `/project/view/<id>/` with the submit cookie.
- **Census** (fresh copies, before with the tag's binary and nginx configuration, after with the
  branch's, same copies): `--projects` users 324 of 6,710 → 5 of 6,898 (the four subproject posts,
  PHP's by design, and one artifact of the second run on a copy), visitors 156 → 0 of 1,846.
- **What stays PHP's**: subproject and milestone creation posts, forms PHP shows again with
  errors, members by username, attached files, object and custom policies, other query strings
  (prefilled fields, templates), parents which don't exist, milestones and subprojects as parents,
  milestone forms with a previous milestone, configured forms; MFA, passwords, OAuth, tokens and
  `conduit.connect` by rule.
- **Shared code**: `phui/form.rs` gains a `LabeledHandles` control (a new variant; the other
  controls unchanged), `apps/project/src/editor.rs` `apply_with_defaults()` (`apply()` unchanged
  for its callers); nothing in Harbormaster's code.
- **Seeds**: none.
- New: `parity/web-writes/projects-tail-5-alice.json` (12), `parity/web-writes/projects-tail-5.json`
  (2); page-compare lists `projects-tail-5` and `projects-tail-5-anonymous`; nginx location
  `^/project/edit/(form/default/)?$` and six routing checks; tests `styles.rs`
  (`project_creation_forms_render_in_the_phabricator_style`,
  `project_creation_forms_leave_the_rest_to_php`), `project_edit.rs`
  (`projects_are_created_from_the_web_form`), the `project_create_page` unit test; each fails
  without its change.
- **Security review** (independent, read-only; no high or medium): parents posted in the form
  (`parent[]`, `milestone[]`), repeated or nested `members[...]` keys and a concurrent creation
  refused by MySQL's unique keys (a 500 before, now PHP's form with its error on the replay) fall
  back to PHP with nothing written; tests `creation_posts_php_refuses_write_nothing`
  (`project_edit.rs`) and `project_creation_forms_of_parents_the_viewer_cant_edit` (`styles.rs`),
  which also cover the CSRF token, `project.create` and policies which exclude the viewer.
- **Checks** (fresh copies): page-compare alice 866/0/4, admin 929/5/4, common 65/14/0, realdata
  518/31/4, realdata-anonymous 786/12/5, anonymous 61/0/0, `projects-tail-5` 11/3/0 (alice and
  admin), `projects-tail-5-anonymous` 4/0/0 (every DIFFERENT D9115's); nginx routing 577 ok, 0
  other; `--projects` census on a fresh copy 4 of 6,710 (the subproject posts); parity-all writes
  1809/60/0 (the tag's), web-writes 3174/154/0 (the tag's 3167/147/0 plus `projects-tail-5-alice`
  5/7 and `projects-tail-5` 2/0); workspace tests with MySQL 2374 passed, 0 failed; fmt, clippy
  clean.

## 2026-12-31 (Harbormaster, sixth pass: workflows and step settings)

Branch `wip/harbormaster-tail-6`, from `fabrique-20261231.1` (2fa3442195);
rust/FALLBACK_AUDIT.md has the tables ("Harbormaster's tail 6").

- **Census tool**: `fallback-sweep.py --harbormaster` now posts Harbormaster's dialogs as
  JX.Workflow requests for every viewer (`harbormaster_dialogs()`), and, with the writes, what
  users post from Harbormaster's dialogs and forms (`harbormaster_web_writes()`: plan behaviors,
  disabling, runs, renames and empty names, step edits, new plans and HTTP steps, deletions, the
  builds' and buildables' commands). The tag's figures below are with this script.
- **Ported**: HTTP steps' "When Complete" setting (`builtin.wait-for-message`,
  `HarbormasterBuildStepCoreCustomField`) on the step page, under its "Next Steps" header, and in
  the timeline (select settings named by their options; a method which isn't an option shows no
  property, as PHP): every step page fell back after an edit; `/harbormaster/step/add/<id>/`
  posts (routed): the plan's policy exception as a workflow dialog, the page in the request's
  metadata block; "Run Plan Manually" as a workflow, its opening (not a form post: the dialog)
  and its submission (the redirect JSON after the run, resources checked before writing), the
  autoplan's "Can Not Run Plan" through the workflow dialog; "Download Log" as a workflow: the
  dialogs of logs without their file, the redirect which closes the dialog
  (`{"redirect": ..., "close": true}`) once the log has its file, for users and visitors
  (PHP checks no CSRF token there; nothing is written).
- **Census** (fresh copies, same steps, tag binary then the branch's): `--harbormaster` users
  (alice, admin, emilio, private copy) 52 → 12 of 10,581 / 10,865; visitors (alice, anonymous,
  nobody, public copy) 24 → 7 of 6,277 / 6,287 (the seven: `queryautotargets` racing: the census
  asks lint and unit of a new diff at once, both create its autobuild, the unique key on
  `(buildablePHID, planAutoKey)` refuses the second; PHP fails the same way, its target engine says
  so and catches nothing; Rust rolls back and PHP answers the replayed call, which then finds the
  build: no client sees an error).
- **Review** (independent, of 05ea1ad057): no high or medium; L1 (tests of run-plan submissions
  without a CSRF token or `__form__`: nothing runs), notes (log downloads whose file the viewer
  can't see, the redirect closing the dialog: tests; the "Next Steps" header spliced before the
  list's last `</div>`: the section now built from its parts) handled on the branch.
- **Left to PHP**: administrators' plan and step edit forms asked as workflow requests (no
  browser sends them: the links aren't workflow links; PHP's edit engine answers a full-width
  dialog), new plans with subscribers, live logs without a line map on the log page, posts in
  the modern style of the step list, visitors' posts without a session; HTTP steps in the worker;
  MFA, passwords, OAuth, tokens, `conduit.connect` by rule.
- **Shared code** (minimal): `phui/views.rs` gains `property_part()` (a property list part
  without its container, for the custom fields' section headers).
- **Seed**: `seed-harbormaster-tail-6.py` ("Waiting Build": an HTTP step saved with "Wait For
  Message", then "Continue Build Normally" and `PUT`, then unchanged; a live log without its file
  on build 1's first target). It writes no build and starts no task: it may run anywhere in the
  tag script's order after `seed-public-install.sh` (on a public copy); the page lists read its
  IDs from the copy.
- New: `parity/web-writes/harbormaster-tail-6.json` (13), `-alice.json` (7),
  `parity/web-writes-public/harbormaster-tail-6-anonymous.json` (4), page-compare's
  `harbormaster-tail-6` and `harbormaster-tail-6-anonymous` (8 pages).
- **Checks**: parity-all on fresh fab68/fab69 (release build of 0d971998b8, 126 min): writes 1809 / 60 / 0 (1869, as at the tag), web-writes 3187 / 147 / 0 (3334: the tag's 3167 / 147 / 0 and the new `harbormaster-tail-6` 13 / 0 / 0 and `-alice` 7 / 0 / 0), verdicts == scenarios; the public corpus `harbormaster-tail-6-anonymous` 3 / 1 / 0 (same / left to PHP / DIFFERENT: the post without a session). page-compare on fresh copies (same / PHP serves / DIFFERENT): alice 866 / 0 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, realdata 518 / 31 / 4 (after `seed-herald-tail.py`), realdata-anonymous 786 / 12 / 5 (every DIFFERENT is D9115's); harbormaster-tail-6 14 / 2 / 0 (alice and admin; the two: the live log's page, "logs without a line map"), -anonymous 22 / 2 / 0 (visitor, alice, admin). nginx routing exit 0, 572 ok / 0 other; `test_page_compare.py` OK; `cargo +nightly fmt --check`, clippy `--workspace --all-targets -D warnings` clean; workspace tests with MySQL 2370 passed / 0 failed (before the review fixes; after them `styles` 179 / 179 and `harbormaster` 1 / 1, then, once the tests were split for clippy, `styles`' Harbormaster tests 8 / 8).

## 2026-12-31 (Herald's tail 5: object rules of repositories, the commit test console, visitors' webhooks)

Branch `wip/herald-tail-5`, from `rust-port` dce416143b (`fabrique-20261231.2`).
The tables are in rust/FALLBACK_AUDIT.md ("Herald's tail 5").

- **Ported** (Phabricator style):
  - Object rules whose object is a repository: the page, the edit form and the disable dialog, with the repository's edit policy and PHP's policy exception. PHP's exception for an object rule form without an object.
  - The test console's commit event, for Git commits named `R<id>:<full hash>`.
  - The rules, fields and profile views of rule transcripts where a rule about rules ran.
  - For visitors: the webhook's page, and PHP's login page for the test and key dialogs.
  - The policy exception of the webhook creation form, for viewers who can't create webhooks.
- **Census** (`fallback-sweep.py --herald`, tag then branch on the same fresh copies seeded with `seed-herald-tail-4.py`): users 52 of 13,617 → 13 of 18,353 requests (the first run's dry runs added transcripts). Visitors 10 → 0 of 6,344.
- **What stays PHP's**:
  - Writes of object rules: every post, before anything is read.
  - Object rules of projects, and the object step (`targetPHID`).
  - Mercurial commits and dry runs of commits in the test console.
  - H21's form.
  - By rule: MFA, passwords, OAuth, tokens, `conduit.connect`.
- **New**:
  - `parity/web-writes/herald-tail-5-alice.json` (4 same / 3 left to PHP / 0 DIFFERENT) and `herald-tail-5.json` (0 / 1 / 0).
  - page-compare lists `herald-tail-5` and `herald-tail-5-anonymous`, both run after `seed-herald-tail-4.py`. No new seed script.
  - The regenerated `catalog/herald.json`, which now has the commit object rule type.
  - No new nginx route.
- **Checks**:
  - Full `parity-all.sh` on fresh fab65 and fab66 (release build of e6d70c0b5f): writes 1809 / 60 / 0 (1869, as at the tag); web-writes 3200 / 158 / 0 (3358 scenarios), verdicts == scenarios. Against the tag (3194 / 154 / 0), the new corpora account for the whole delta:
    - `herald-tail-5-alice`: 4 same, 3 left to PHP (the commit dry run, a short hash, the refused webhook creation).
    - `herald-tail-5`: 2 same, 1 left to PHP (the object rule creation). The two same were H38 scenarios that both sides answered 404 on the unseeded copies; they were removed afterwards, so the expected total is 3198 / 158 / 0.
  - The review fixes (hidden object rules left to PHP, the narrowed exception mark) change nothing these runs touch: the only object rule, H38 on R2, is visible to everyone who asks for it.
  - Workspace tests: 2384 passed, 0 failed (MySQL, one full run). `cargo +nightly fmt --check` and clippy `-D warnings` clean. nginx routing: 577 ok, 0 non-ok. `test_page_compare.py`: OK.
  - page-compare on fresh fab67 (private) and fab68 (public), as same / PHP's / DIFFERENT. Every DIFFERENT is D9115's.

    | List | Result |
    |---|---|
    | alice | 866 / 0 / 4 |
    | admin | 929 / 5 / 4 |
    | common | 65 / 14 / 0 |
    | realdata, after `seed-herald-tail.py` | 518 / 31 / 4 |
    | realdata-anonymous | 786 / 12 / 5 |
    | herald-tail-4, alice and admin, after `seed-herald-tail-4.py` | 53 / 0 / 0 |
    | herald-tail-4-anonymous | 53 / 0 / 0 |
    | herald-tail-5, alice and admin | 13 / 0 / 0 |
    | herald-tail-5-anonymous | 13 / 0 / 0 |

## 2026-12-31 (People and settings, sixth pass)

Branch `wip/people-tail-6`, from `fabrique-20261231.2` (dce416143b). rust/FALLBACK_AUDIT.md
("People and settings, sixth pass") has the tables.

- **Census widened** (`fallback-sweep.py --people`): each user's hovercard, the approve dialog's
  `via/profile/` entry, the creation and invite forms, activity log entries, the list's next pages,
  administrators' panels of bots and mailing lists, more people searches (orders, `usernames[]`,
  "Has MFA"), and posts of values PHP refuses (an unknown time zone, an unsafe monospaced font, an
  unknown translation) and profile changes (title, blurb with mentions, real name).
- **`user.search`**: administrators' "Has MFA" constraint (`mfa`), given and saved. Rust answered
  PHP's "not a valid constraint" error to administrators, whom PHP answers; other viewers keep the
  error, and a saved `mfa` is no condition of theirs.
- **People searches**: every order (`created` as `newest` with its option selected, `relevance`
  through `user.search`, orders the query doesn't have as `newest`, PHP's with custom user fields,
  which add orders), "Has MFA" for administrators,
  and PHP's exception page (500, `phutil_string_cast()`) for a field given as an array
  (`usernames[]=alice`), before anything is saved.
- **Invite and creation forms**: `/people/invite/send/` routed: users' 403, visitors' login page
  (administrators' form, which mails invites, stays PHP's); visitors' login page for
  `/people/create/` and `/people/new/<type>/`.
- **Settings**: an unsafe monospaced font, the one refused setting of a Display post: PHP's form
  again with its message, the posted values and the font marked "Invalid" (both styles).
- **What stays PHP's**: authentication panels (by rule), administrators' invites list and form,
  values a settings select doesn't offer (an unknown time zone or translation: no browser posts
  them) and posts with several refused values, arrays of keys which aren't fields.
- **Census** (fresh copies of `cebu-20261216.sql`, the tag's release build then the branch's, same
  copies and steps): users 46 → 26 of 10,080 (16 by rule, 8 refused select values, 2 invites);
  visitors of a public install 12 → 0 of 4,858.
- New: `parity/writes/people-tail-6.json` (6) and `people-tail-6-alice.json` (1),
  `parity/web-writes/people-tail-6-alice.json` (17) and `people-tail-6.json` (6), page-compare's
  `people-tail-6` and `people-tail-6-anonymous` (20 pages); tests in `apps/people/tests/search.rs`,
  `styles.rs`, `settings.rs`, `anonymous.rs`; no seed script; nginx routes `/people/invite/send/`.

## 2027-01-01 (System's tail 4: system pages, applications and the common leftovers, fourth pass)

Branch `wip/system-tail-4`, from `fabrique-20261231.3` (2a0176ba45). rust/FALLBACK_AUDIT.md
("System's tail 4") has the tables.

- **Edit methods' documentation for visitors**: the Conduit catalog's anonymous variant is rendered
  with `policy.allow-public` on (`generate-catalogs.php`), as on a public install, where PHP renders
  the 19 edit methods' pages for visitors as for users.
- **Search's application page**: the "Search Engines" panel of the default MySQL service, with the
  `cluster.search` instructions as its notice (other services stay PHP's).
- **`/daemon/log/` in the Phabricator style**, for administrators (pages, query strings and stale
  statuses stay PHP's).
- **Visitors' 404s**: spaces which don't exist (`/S<id>`; existing ones stay PHP's for visitors)
  and the users-only `/daemon/bulk/query/authored/`. Shared code: the monogram route
  (`revision.rs`) sends visitors' `S` pages to `spaces::view_for_visitor()` in the Phabricator style.
- **Mail from an application** (Harbormaster's): the sender links to the application, and only
  projects expand as mail actors, as `PhabricatorMetaMTAMemberQuery` does.
- **Fulltext compiler errors**: PHP's message as the results page's "Query Errors" box (at
  `/search/?query=`, which saves the query, and at the saved query's page).
- **Searches for PHIDs no object has** (users, revisions, projects, files, Herald rules): fulltext
  searches, no jump; PHIDs of existing objects and other types stay PHP's.
- **What stays PHP's**: `Ölmühle` (case folding beyond ASCII), logged-out requests without a
  cookie on a private install (PHP's anonymous session), the test datasource, existing spaces for
  visitors.
- **Census** (`--system`, fresh copies, typeahead help warmed by PHP, the tag's release build then
  the branch's on the same copies): users 25 → 10 of 4,745, visitor 29 → 3 of 2,380.
- New: page-compare lists `system-tail-4` (11 pages, alice and admin) and `system-tail-4-anonymous`
  (31); tests `styles.rs` (`visitors_get_the_documentation_pages_of_edit_methods`,
  `the_daemon_list_renders_in_the_phabricator_style`, the Search panel, visitors' `/S7` and bulk
  query), `admin_pages.rs` (mail from Harbormaster), `fulltext.rs` (Query Errors, PHID searches),
  `application_page.rs`'s unit test of the listed services; no seed script, no new route.
- **Review** (read-only, another agent, at 501d61455d): no high or medium; fixed on the branch:
  space IDs Rust doesn't read (`/S99999999999999999999`, `/S07`) go to PHP instead of falling to
  the revision page; the Conduit catalog records the visitors' configuration (`anonymous_config`)
  and the script ends its scoped configuration in a `finally` block (the catalog regenerated on a
  fresh copy is identical to the committed one); stronger tests (visitors' "Login Required" and no
  call form, a private install's login page, a non-admin's daemon list refusal).
  `rust/SECURITY_REVIEW.md` has the details.
- **Checks** (release build of 501d61455d): full `parity-all.sh` on fresh fab72 and fab73: writes
  1816 / 60 / 0 (1876, as at the tag), web-writes 3221 / 158 / 0 (3379; the tag's 3220 / 159 / 0
  with one scenario from left to PHP to same: search-tail-3-alice's "alice searches from the URI
  with a query PHP's compiler rejects", now Rust's Query Errors page, which saves the same
  `search_savedquery` row), verdicts == scenarios. Page-compare on fresh fab72 / fab73: alice
  866 / 0 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, after `seed-herald-tail.py` realdata
  518 / 31 / 4, system-tail-4 11 / 0 / 0 (alice and admin); public: anonymous 61 / 0 / 0,
  realdata-anonymous 786 / 12 / 5, system-tail-4-anonymous 31 / 0 / 0; every DIFFERENT is D9115's.
  Workspace tests with MySQL 2391 / 2391 (at 501d61455d), nginx routing 577 ok / 0 non-ok, fmt and
  clippy clean.

## 2027-01-01 (Diffusion, seventh pass: commits Git no longer has, sync logs, creation and form pages)

Branch `wip/diffusion-tail-7`, from `rust-port` 2a0176ba45 (`fabrique-20261231.3`);
rust/FALLBACK_AUDIT.md has the tables ("Diffusion's tail 7").

- **Ported** (Phabricator style, Git only): the commit page of imported commits Git doesn't have
  (`loadCommitState()`'s three queries fail as PHP swallows them, then `diffusion.existsquery` is
  false: the warning, no branches or tags, "Empty Commit" / "Commit No Longer Exists" instead of the
  paths), of unpublished commits without hold reasons ("Unpublished Commit" panel and tag) and of
  commits without an author date; `?before=` through a commit Diffusion hasn't imported (PHP's
  `Error` page, for visitors too); the sync logs when the install has no sync event (`synclog/`,
  `query/all/`, `query/advanced/`, `query/edit/`); repository creation for administrators (the
  chooser on `/diffusion/edit/` and `form/default/`, the Git form with `?vcs=git`); the repository
  picture form; the Policies and Symbols pages of Git repositories (`GET`); the identity form's
  `form/default/`.
- **Census** (fresh copies of `cebu-20261216.sql`, release builds): `--diffusion --file-ajax` users
  405 → 368 of 2,645, visitors 16 → 0 of 1,296.
- **Left to PHP**: Mercurial (by rule: 251 of the 368, including `?vcs=hg` and R1's form pages); R3's
  working copy outside the repositories' directory (97); commit edits of R1's hg commits (10); R1's
  manage pages (`hg`, 4); the symbol search (PHP's external sources read PHP's own function and
  class tables; 2); the sync log's export (not routed, 2); `lastmodifiedquery` with `paths: {}`
  (malformed, 2). Also: commits with hints or hold reasons, sync logs with events, configured
  creation forms, Spaces, repositories with a picture, symbol sources, every post of these forms.
- **Shared code** (minimal): `phui/layout.rs` gains `info_view_icon_html_title()` (a `PHUIInfoView`
  whose title is HTML Rust built; `info_view_icon_view()` still escapes, through a common private
  function); `project_picture.rs` makes `FORMATS`, `Choice` and `buttons` `pub(crate)`;
  `phab-db/src/schema.rs` adds `repository_syncevent`'s contract (`id`); `apps/diffusion/src/git.rs`
  names its "a Git command which fails" reason `COMMAND_FAILS`.
- New: page-compare's `diffusion-tail-7` (22 pages) and `diffusion-tail-7-anonymous` (8); tests in
  `styles.rs` (`diffusion_tail_7_pages_render_in_the_phabricator_style`,
  `commits_without_changes_render` in the commit page test, `?before=` through an unimported
  commit); no seed script, no web-writes corpus (the only write is the empty saved query of
  `query/advanced/`, as PHP), no new nginx route.
- **Checks** (release build of 6ea9284622; later commits are docs only): workspace tests
  with MySQL 2389 passed, 0 failed (210 binaries); `cargo +nightly fmt --check` and clippy
  `--workspace --all-targets -D warnings` clean; nginx routing 577 ok, 0 other; `test_page_compare.py`
  OK (34 tests). Page-compare on fresh fab69 (private) and fab65 (public): alice 866 / 0 / 4, admin
  930 / 4 / 4, common 65 / 14 / 0, diffusion-tail-7 22 / 0 / 0 (alice and admin), after
  `seed-herald-tail.py` realdata 518 / 31 / 4; public copy (session `none`): anonymous 61 / 0 / 0,
  realdata-anonymous 786 / 12 / 5, diffusion-tail-7-anonymous 8 / 0 / 0; every DIFFERENT is
  D9115's.
- **Review** (read-only, another agent; no high or medium): `?before=` with an abbreviated commit
  now falls back (it drew PHP's 500 where PHP redirects); the Policies page checks Spaces itself
  (it already fell back through `policy_control.rs`); tests for the picture, configured form and
  partly read commit fallbacks; `info_view_icon_html_title()` documents its unescaped input
  (306cad67d3). Admin's list moved 929 / 5 to 930 / 4: `/diffusion/edit/2/page/policies/`.
- **Parity-all** (release build of 306cad67d3, fresh fab66 and fab67): writes 1816 / 60 / 0,
  web-writes 3220 / 159 / 0, verdicts == scenarios: the tag's totals exactly (no corpus added or
  changed). diffusion-tail-7 22 / 0 / 0 (alice, admin) and -anonymous 8 / 0 / 0 again on those
  copies.

## 2027-01-01 (Transactions, edit engines and Conduit core, fourth pass)

Branch `wip/transactions-tail-4`, from `fabrique-20270101.1` (865f4efd7a). Details in
`rust/FALLBACK_AUDIT.md` ("Transactions' tail 4").

- **Census** (`fallback-sweep.py --transactions`, fresh fab72 private and fab73 public, the tag's
  release build then the branch's): users 53 → 44 of 2,467 requests left to PHP; visitors 2 → 0
  of 1,004. `--ajax`: 0 before and after (12,429 and 6,402 requests).
- **Ported**: the calendar event form (a prototype: on with `phabricator.show-prototypes`) in the
  edit engine pages: its preview (a new event at the next hour of the viewer's zone, the viewer as
  invitee), defaults form, lock and reorder dialogs and their posts, through the `calendar.event`
  fields `generate-catalogs.php` now writes to `editengine.json`; `differential.revision.edit`'s
  refusal of subscriber and project values which aren't lists, with PHP's exception and order.
- **Applications affected**: Transactions (the edit engine form pages, all engines share
  `forms/view.rs`: their pages unchanged in every list), Calendar (its form's pages only),
  Differential (`differential.revision.edit` only). Shared code: `phui/form.rs` (`Control::Date`
  gains a value, `Control::BoolCheckbox`) and `phui/page.rs` (`date_control_at()`); the only other
  date controls, Feed's advanced search, are unchanged (page-compare same).
- **Left to PHP**: Conduit's console and human-readable output (by rule), unknown methods and
  methods of removed applications (not routed), calendar forms near a change of the viewer's zone
  offset, calendar events themselves, the field defaults' post.
- New: `parity/writes/transactions-tail-4.json` and `-alice.json` (10 each), `parity/web-writes/
  transactions-tail-4.json` (6: 5 same, the defaults' post PHP's) and `-alice.json` (3),
  `parity/ajax/transactions-tail-4.json` (6, as admin and alice); page-compare's
  `transactions-tail-4` and `transactions-tail-4-anonymous` (8 pages each, no seed); tests in
  `styles.rs` (`calendar_event_form_previews_render_in_the_phabricator_style`, users and
  visitors), `edit_engine_forms.rs` (`calendar_event_forms_list_their_fields`),
  `apps/differential/tests/refusals.rs` (`refuses_list_values_which_are_not_lists_like_php`) and
  unit tests (`new_events_start_at_the_next_hour_of_the_viewers_zone`,
  `refuses_values_which_are_not_lists_as_php`). No seed script, no nginx route.
- **Checks** (release build of 4ed7f114ef's code, later commits docs only): workspace tests with
  MySQL 2398 passed, 0 failed (210 binaries; 2389 at the tag); `cargo +nightly fmt --check` and
  clippy `--workspace --all-targets -D warnings` clean; nginx routing 577 ok, 0 other;
  `test_page_compare.py` OK (34 tests). Page-compare on fresh fab72 (private) and fab73 (public):
  alice 866 / 0 / 4, admin 930 / 4 / 4, common 65 / 14 / 0, `transactions-tail-4` 8 / 0 / 0 and
  `transactions-tail-3` 28 / 0 / 0 (alice and admin), after `seed-herald-tail.py` realdata
  518 / 31 / 4; public copy (session `none`): anonymous 61 / 0 / 0, realdata-anonymous
  786 / 12 / 5, `transactions-tail-4-anonymous` 8 / 0 / 0, `transactions-tail-3-anonymous`
  28 / 0 / 0; every DIFFERENT is D9115's: the tag's numbers.
- **Parity-all** (release build of 4ed7f114ef, fresh fab70 and fab71): writes 1836 / 60 / 0
  (1896), web-writes 3229 / 159 / 0 (3388), verdicts == scenarios: the tag's 1816 / 60 / 0 and
  3221 / 158 / 0 plus the new corpora exactly (writes +20 same; web-writes +8 same, +1 left to
  PHP: the calendar defaults' post).
- **Review** (read-only, another agent; no high or medium): a list value which isn't a list after
  an earlier value still to read (`inline`, `inline.done`, an unreadable `ai-change.approve`),
  whose exception PHP raises first, is now PHP's ("list values which aren't lists after values
  still to read"; test in `refusals.rs`, which fails without the fix; no corpus has such a call,
  so parity stands); tests of the calendar form without prototypes (the page 404 as PHP, the
  workflow dialogs PHP's) and of the defaults' post (421, no transaction written).
  After the fixes (4dbc2caf32): workspace tests with MySQL 2398 passed, 0 failed (210
  binaries), clippy and `cargo +nightly fmt --check` clean.

## 2027-01-01 (Feed and notifications, fourth pass: commit, project and revision stories everyday actions write)

Branch `wip/feed-tail-4`, from `fabrique-20270101.1` (865f4efd7a); rust/FALLBACK_AUDIT.md has the
tables ("Feed and notifications 4").

- **Ported** (every reader of stories: `/`, `/home/`, `/feed/` and its queries, story pages,
  profiles' and projects' feeds, the notification menu, `/notification/` and its queries,
  `feed.query`'s `text`): commit stories beyond the import (comments, acceptances, concerns,
  auditors with PHP's untranslated formats, subscribers, tags; `PhabricatorAuditTransaction`'s
  rendered-then-discarded links), project icons (by `projects.icons`' label), colors
  (`getShadeName()`) and watchers, revision author and repository changes (handles without
  hovercards), AI change requests and approvals, the uplift request and auditors fields. Also: the
  notification menu opened as a page (`GET /notification/panel/`, PHP's same JSON), unread
  notifications about commits and projects in the menu (phantoms stay PHP's), PHP's invalid cursor
  error for a cursor whose story the viewer can't load, visitors' `?viewerProjects=self` (Rust
  failed on the empty PHID) and no "Save Query" for visitors' feed queries.
- **Census** (fresh copies of `cebu-20261216.sql`, release builds, `fallback-sweep.py --feed`, widened
  on this branch): users 84 → 76 of 3,796; after `seed-feed-tail-4.py` (one of each story through
  PHP) 186 → 76 of 3,852; visitors 10 → 4 of 1,898.
- **Left to PHP**: `feed.for_email` without `lando.url` (48, the user's open decision), `feed.query`'s
  `html` views (16), `/feed/transactions/` (not routed, 8 and 4), `/notification/?unread=1` (4: PHP
  saves a query from it); phantom notifications, unknown audit actions, values of unexpected types.
- **Shared code** (minimal): `apps/differential/src/title.rs` (new titles, `shade_name`,
  `project_feed_title_with_icons`; used by the publisher and `feed.query`'s text too),
  `phab-web/src/project_manage.rs` (`shade_name` delegates to it), `apps/feed/src/story.rs`
  (`visible_commits`, `visible_projects` public). `fallback-sweep.py --feed` asks more pages,
  visitors' Conduit calls and checks nginx's routes.
- New: `seed-feed-tail-4.py` (PHP's Conduit methods and the watch form; run it after the other
  comparisons, realdata's included: after `seed-herald-tail.py`, before `feed-tail-4`), page-compare's
  `feed-tail-4` (14 pages) and `feed-tail-4-anonymous` (7), `parity/web-writes/feed-tail-4-alice.json`
  (46: 46 same), `parity/writes/feed-tail-4-text-alice.json` (37: 37 same); tests in `title.rs`,
  `feed_builder.rs`, `tests/notification_panel.rs` and `tests/styles.rs`; no new nginx route.
- **Security review** (nothing high or medium; fixed): stories about objects of an application
  whose view policy is configured (`phabricator.application-settings`, `policy.locked`) or which
  is uninstalled go to PHP (`story::application_view_is_default`: in `load_visible`, the title
  plans, `feed.query`'s text, a revision's repository handle and the menu's commits and projects);
  PHP drops those stories and purges their notifications. The dump configures only Differential's
  custom `differential.default.view`, so nothing changes on it. New tests: a revision moved to a
  repository nobody can see, an unread notification about an existing commit of such a
  repository, a cursor on an existing revision alice can't see, Diffusion restricted (the feed
  and the menu), an escaped configured icon label.
- **Checks** (release build of 962338d040, the review fixes; page lists rerun on it with the same
  results, on fresh fab66 and fab67): workspace tests with MySQL 2401 passed, 0 failed (210 binaries); `cargo +nightly fmt --check`
  and clippy `--workspace --all-targets -D warnings` clean; nginx routing 577 ok, 0 other; `test_page_compare.py` OK (34 tests). Page-compare on fresh fab69
  (private) and fab65 (public): alice 866 / 0 / 4, admin 930 / 4 / 4, common 65 / 14 / 0, after
  `seed-herald-tail.py` realdata 518 / 31 / 4, after `seed-feed-tail-4.py` feed-tail-4 14 / 0 / 0
  (alice and admin); public copy: anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5,
  feed-tail-4-anonymous 7 / 0 / 0; every DIFFERENT is D9115's.
  `parity-all.sh` on fresh fab68 and fab69 (120 min): writes 1853 / 60 / 0, web-writes
  3267 / 158 / 0; against the tag (1816 / 60 / 0, 3221 / 158 / 0) the only changes are the new
  corpora, `writes/feed-tail-4-text-alice` 37 same and `web-writes/feed-tail-4-alice` 46 same;
  no other scenario changed verdict.

## 2027-01-01 (Projects, sixth pass: subprojects and milestones)

Branch `wip/projects-tail-6`, from 3309880f3f. rust/FALLBACK_AUDIT.md ("Projects' tail 6") has the
tables.

- **The census's blind spot**: the copies have no subproject nor milestone, so
  `fallback-sweep.py --projects` never reached the hierarchy. It now makes one through PHP
  (a subproject of the first root project, two milestones, a subproject's milestone, another
  project's milestone; idempotent) and asks every project's pages, menus and forms, and the
  links they show (workflows as dialog requests).
- **Pages of subprojects and milestones** (Phabricator style): crumbs of the ancestors, root
  first (`project_crumbs()`, on the profile, members, subprojects, manage, menu, picture, edit
  dialog and subproject creation pages); the parent's "Milestones" and "Subprojects" lists on its
  profile ("View All", at most 25); a milestone's display name ("Parent (Milestone)") in its
  profile and Manage titles, its parent's members, policies and color; the members page's
  milestone note ("Members of the parent project are members of this project."), without join
  or leave; "Watching Ancestor" when the viewer watches the parent; the subprojects page with both
  lists, its curtain and notes, and for milestones PHP's notice.
- **Forms**: a milestone's edit form (no icon, color nor policies; its posts stay PHP's);
  milestone creation forms with a previous milestone (the "Previous Milestone" hint); PHP's "No
  Milestones" and "No Subprojects" dialogs for a milestone as parent.
- **Policies**: policy exceptions of subprojects and milestones (PHP rejects with the project's
  own policy, or its parent's when the extended policy fails); policy controls list subprojects
  and parents among the viewer's projects, the first five by name in the column's collation
  (`PhabricatorProjectQuery`'s default order; Rust kept the five newest before).
- **Other**: the advanced search forms of builtin queries (`/project/query/advanced/?query=all`,
  also for visitors); `/project/edit/nocreate/` for visitors (the login page; nginx now sends it
  to Rust; users keep PHP's dialog).
- **Census** (fresh copies, warm-up and before with 3309880f3f's binary, after with the branch's,
  same copies): `--projects` users 1,324 of 12,681 requests (408 URLs) → 239 of 12,649 (75 URLs),
  visitors 124 of 3,300 (62 URLs) → 2 (1 URL: a parent's profile whose feed has subproject
  stories, which Rust's feed leaves to PHP).
- **What stays PHP's**: milestone edit posts, subproject and milestone creation posts, silencing
  milestones and parents, unwatching a subproject whose parent the viewer watches, Conduit edits
  of projects with subprojects (descriptions, members), archived projects' Manage pages, pictures
  whose builtin image PHP must write, feed stories of hierarchy transactions; MFA, passwords,
  OAuth, tokens and `conduit.connect` by rule.
- **Shared code**: `profile_menu/` (the engine's ancestors, `chrome_and_crumbs()` without
  `Result`), `policy_control.rs` (`default_projects()` ordered by name), `diffusion/search.rs`
  (`builtin_advanced()` made `pub(crate)`); no edit-engine nor transaction code.
- **Seed**: `seed-projects-tail-6.py` (the "Tail6" hierarchy, through PHP), after the alice,
  admin, common and realdata lists on the private copy and after realdata-anonymous on the
  public one: its project stories show on `/feed/`, `/`, `/home/` and the people profiles.
- New: page-compare lists `projects-tail-6` and `projects-tail-6-anonymous`; nginx location
  `^/project/edit/((form/default|nocreate)/)?$` and two routing checks; tests `styles.rs`
  (`project_hierarchies_render_in_the_phabricator_style`,
  `project_hierarchies_title_milestones_and_list_five_projects`, and the updated creation and
  advanced search tests), the `project_picture` unit test; each fails without its change.
- **Checks** (release build of the branch; fresh fab72 private, fab73 public, in the tag run's
  seed order): page-compare alice 863/0/7 on the first run (D9115's four, and `/D9158` and two
  `/typeahead/help/` pages whose PHP markup cache PHP fills on its first visit: all three same
  with the base and the branch binary once visited, and on a rerun 859/7/4, the seven PHP's being
  the feed pages `seed-projects-tail-6.py`'s stories reach, hence its place after these lists),
  admin 930/4/4, common 65/14/0, realdata 518/31/4 (after `seed-herald-tail.py`),
  realdata-anonymous 783/12/8 first, 786/12/5 on a rerun (the same first-visit pages),
  `projects-tail-6` 82/9/0 (alice, admin), `projects-tail-6-anonymous` 40/0/0; every other
  DIFFERENT is D9115's. nginx routing 579 ok, 0 other; `test_page_compare.py` OK; workspace tests
  with MySQL 2401 passed, 0 failed (210 binaries); `cargo +nightly fmt --check` and clippy
  `--workspace --all-targets -D warnings` clean.
- **Parity** (fresh fab70, fab71, release build e42d5cdf0c): writes 1836/60/0 (1896), web-writes
  3229/159/0 (3388), verdicts == scenarios: the base's, no write being ported.
- **Security review** (independent, read-only; nothing high or medium), fixed after the parity
  run: a milestone of an archived parent's "Looks Like" tag is "disabled" on its Manage page
  (`getDisplayColor()`, as on the picture form); tests of children the viewer can't see under a
  visible parent (not listed on the profile and subprojects page), of the exceptions' explanations
  (the parent's "no one" for a subproject, the parent's policy for a milestone whose grandparent
  fails), of a member subproject whose parent doesn't exist (left out of the policy controls; a
  member of a subproject is a materialized member of its ancestors, who can always see them, so a
  hidden parent can't occur there), and of visitors (public subprojects, milestones and
  subprojects pages; the login page for a users-policy subproject; PHP's login on a private
  install); `default_projects()`' comment. styles.rs 198 passed, phab-web lib 457, clippy and fmt
  clean.

## 2027-01-01 (Differential, ninth pass: commit relationships, changeset queries, unchanged edit forms)

Branch `wip/differential-tail-9`, from `rust-port` dd4e2aa32d; rust/FALLBACK_AUDIT.md has the tables ("Differential's tail 9").

- **Census widened** (`fallback-sweep.py --differential`): the links and workflow links of every page it asks (two rounds), the workflow links posted as `JX.Workflow` does, the commit selector of the first 40 revisions, every revision's edit form posted unchanged. It found 5,959 requests of users and 337 of visitors which the narrower census (0 at `wip/differential-tail-8`) never made.
- **Ported**: the "Edit Related Commits" dialog of a revision (page and workflow opening, Phabricator style) and its commit selector (the commit the query names, then the Ferret engine's commit documents; nginx now routes `revision.has-commit`, whose form posts were already Rust's); the changesets' `query/advanced/` and `query/edit/` (users and visitors); "Edit Query" of the revision list's builtin queries; the edit form posted unchanged (saved and published without a transaction, as PHP's editor continuing on no effect) and the required test plan's error; the history's "Base" link (`/D<id>?id=`); visitors' relationship dialogs and selectors (PHP's login page and "Login Required" dialog); raw diffs downloaded from `/D<id>/new/` in "Referenced Files".
- **Census** (fresh copies of `cebu-20261216.sql` for each side, dd4e2aa32d's release binary then the branch's): users `--differential` 5,959 → 153 of 45,243 (what remains: 152 unchanged forms reaching Mozilla's Bugzilla field check, which asks BMO, and 1 deadlock between two of the census's own writes); users `--ajax` 0 → 0 of 12,429; visitors `--differential` 337 → 0 of 5,591; visitors `--ajax` 0 → 0 of 3,201.
- **Left to PHP**: Bugzilla bug IDs BMO doesn't confirm or of users without a BMO account; a commit's own relationship dialog and selector; changeset queries of diffs without a revision; viewers with another postprocessor (dark and color-blind themes: every page goes to PHP, a cross-cutting change in `phui/page.rs`); the census's concurrent writes; MFA, passwords, OAuth, tokens, `conduit.connect` by rule.
- **Shared code** (minimal): `search_page.rs` (the changesets' engine gets the revisions' queries as its application menu; `revision_list::ENGINE` made `pub(crate)`), `nginx/rust-web.conf` (the relationship route takes `has-commit`). No edit-engine, transaction or feed code changed.
- New: `parity/web-writes/differential-tail-9-alice.json` (11), `parity/web-writes-public/differential-tail-9-anonymous.json` (4), page-compare lists `differential-tail-9` and `differential-tail-9-anonymous`, nginx checks; tests in `relationships.rs`, `revision_edit.rs`, `styles.rs`, `anonymous.rs` and `revision_view`. No seed script.
- **Checks** (release build 8b387cd320, fresh fab67 and fab68): page-compare alice 866 / 0 / 4, admin 930 / 4 / 4, common 62 / 14 / 3 (the three `/notification/` cursor pages, a regression of `rust-port` dd4e2aa32d fixed below), realdata 518 / 31 / 4 (after `seed-herald-tail.py`), realdata-anonymous 786 / 12 / 5, differential-tail-9 8 / 0 / 0 (alice and admin), differential-tail-9-anonymous 4 / 0 / 0; every other DIFFERENT is D9115's. Web writes `differential-tail-9-alice` 11 / 11 same, `web-writes-public/differential-tail-9-anonymous` 4 / 4 same. nginx routing 579 ok, 0 other; `test_page_compare.py` OK; `cargo +nightly fmt --check` and clippy (`--workspace --all-targets -D warnings`) clean; workspace tests with MySQL 2411 passed, 0 failed.
- **Notification cursors** (with the coordinator's leave to touch feed code): `PhabricatorNotificationQuery`'s cursor query (`applyExternalCursorConstraintsToQuery()`: `withKeys()` alone, no `withUserPHIDs()`) loads anyone's notification of the story, so `?after=`/`?before=` with the key of a story the viewer may see but wasn't notified of is a valid cursor; Rust looked for the viewer's own notification and showed "Cursor ... does not identify a valid object" (`/notification/?after=7710881926747863418`, `/notification/query/all/?before=7707755249476607387`, `/notification/query/unread/?after=7710881968825828876` of common, as admin). `feed/story.rs`'s notification page takes an optional user; the pre-check and the pager's cursor row drop it.
- **After the review and the cursor fix** (3236ae16f0, fresh fab67): page-compare common 65 / 14 / 0, alice 870 / 0 / 0, admin 934 / 4 / 0 (a first alice run right after the copy's creation had 31 revision pages one metadata block apart, which the same pages fetched again and a second run didn't reproduce). `parity-all.sh` on fresh fab67 and fab68: writes 1873 / 60 / 0, web-writes 3286 / 159 / 0; against `rust-port` dd4e2aa32d (1873 / 60 / 0, 3275 / 159 / 0) the only change is the new corpus `web-writes/differential-tail-9-alice`, 11 same; no other scenario changed verdict.
- **The dump's markup cache expires** (data left as it is, the GC left running): `cebu-20261216.sql` has 737 `cache_markupcache` rows, dated 2026-12-01 to 2026-12-06; `PhabricatorCacheMarkupGarbageCollector` keeps them 30 days, and the trigger daemon of each fresh copy (`./bin/phd start` in the PHP container) deletes them once they are older. D9115's comment was cached on 2026-12-02 at 16:16:39 CET, so from 2027-01-01 16:16 CET PHP renders its stored `?` (the import's 3-byte connection) as Rust does, and D9115's emoji DIFFERENTs disappear (alice 870 / 0 / 0 and admin 934 / 4 / 0 instead of 866 / 0 / 4 and 930 / 4 / 4). Page-list baselines on this dump may shift until about 2027-01-06, as the other rows expire. The transient metadata differences of a first run right after a copy's creation possibly come from the GC deleting rows during that run.

## 2027-01-01 (Cold markup caches: pages PHP renders without a markup cache row)

Branch `wip/cold-markup-1`, from `fabrique-20270101.2` (2149a6ac51); rust/FALLBACK_AUDIT.md has the tables ("Cold markup caches").

- **What PHP does differently without a cache row**: `PhabricatorMarkupEngine::loadPreprocessorCaches()` finds no `cache_markupcache` row, so it runs `preprocessText()` during the request and stores the result. The block rules render some views while they mark the text up: Review Helper's severity and category icons (`PHUIIconView`, empty metadata), the icons in navigation sequences (`{nav icon=...}`), and the front matter's icons. Each of these calls `CelerityStaticResourceResponse::addMetadata()` and takes the next `data-meta` ID of *this* request. Their HTML, IDs included, is what the row stores. On a later visit the row is read and those views keep the IDs of the render that filled it; nothing new is numbered, so every metadata block after them (the rest of the timeline, the curtain, the main menu) is one ID lower per such view. That is the "extra metadata block" of PHP's first visit.
- **Rust already rendered both states like PHP**: with an empty cache it leaves the views' marks `early` and numbers them before the `restore()` views (`remarkup::number_all_marks()`, `revision_view::timeline::cached_early_ids()`, `changeset_inlines::markup()`); with a row it reuses the row's IDs. On a fresh copy emptied as `cold_caches()` does, with Rust fetched first (`PAGE_COMPARE_RUST_FIRST=1`, so both sides render cold), the alice list gave 868 same / 2 PHP / 0 DIFFERENT with the tag's binary. The 2 PHP pages are typeahead help pages, which go to PHP when uncached.
- **Where the first-run DIFFERENTs came from**: page-compare fetched PHP first. PHP rendered without a row and filled it, then Rust rendered with the row PHP had just written, so the two pages came from two different cache states. The same cold copy with the tag's binary and the tag's page-compare gave alice 834 / 0 / 36: 29 `/D91xx` pages, 5 changesets (`?ref=91279`, `91374`, `91611`, `91618`, `91699`, whose inline comments hold Review Helper blocks) and 2 typeahead help pages, all shifted by one or more `data-meta` IDs at the first view after the early ones.
- **page-compare compares at one cache state at a time** (`same_state_verdict()`). In the default order on a parity copy, the keys of `cache_markupcache` are read before PHP's fetch and again after it. If PHP wrote new keys, the first pair is thrown away, even when it matched. Two pairs are then fetched. *Cached*: PHP, then Rust, both with the rows PHP filled. *Uncached*: exactly those new keys are deleted (back to what the cache held), then Rust, then PHP, which fills them again. The page is "same" only if both pairs are byte-identical. DIFFERENT if either differs (the differing pair is printed), and "(PHP serves it uncached|cached: …)" if Rust falls back at either state. Without new keys, a single pair is compared as before. The new lists `cold-markup-1` and `cold-markup-1-anonymous` always compare both states: the cache is saved first (`CREATE TABLE … LIKE`, `INSERT … SELECT`), emptied before each page (Rust, PHP, then PHP, Rust), and restored afterwards in one transaction, so later lists see the dump's rows. The restore also runs on an error or SIGTERM. A saved table left by a run that died is never dropped or overwritten: the next cold list refuses to run until it is restored. page-compare changes the cache only on a parity copy (`copy_database()`): `PHAB_COMPARE_DB` must be `<prefix>-db` and `PHAB_COMPARE_PROXY` that copy's own port (`/tmp/parity-<prefix>/port`). Anything else (the shared stack, a container ID, another proxy) is never written: the cold lists refuse to run, and the default path compares a single pair. A list therefore gives the same verdicts whatever ran before it on the copy.
- **Ported**: the typeahead help pages' one-off (`/typeahead/help/<class>/`, whose text has `{nav icon=search}`) renders without a cache row as PHP's first visit does (`remarkup::render_phui_view_uncached_too()`, `Uncached::RenderNow`: the navigation sequence's icon takes the page's next metadata ID, before the `restore()` views and the chrome), instead of going to PHP ("one-off markup PHP hasn't cached"). The `PHP_FIRST_VISIT_PAGES` warm-up of the typeahead catalog's help pages is removed from page-compare.
- **Left to PHP when uncached** (unchanged): the other one-offs with block views (`render_phui_views()`, `render_phui_instructions()`, dashboards' text panels `render_phui_oneoff()`): revision summaries and test plans with navigation sequences, the Conduit token handshake (`/conduit/login/`, tokens stay PHP's by rule), and descriptions rendered into a throw-away `Resources` (file dialogs, repository manage page), where Rust can't give PHP's new IDs.
- **Shared code** (minimal): `remarkup.rs`: `render_phui_cached()` takes an `Uncached` argument; every existing caller passes `Uncached::Fallback` (unchanged behaviour). There is one new function, used only by `system/typeahead_help.rs`. No edit-engine, transaction, feed or dashboard code changed. Rust's pages with a warm cache are unchanged.
- New: page-compare lists `cold-markup-1` (alice, admin) and `cold-markup-1-anonymous` (visitors of a public copy), `same_state_verdict()`, tests in `test_page_compare.py` (a page differing only uncached, only cached, a fallback at either state) and `styles.rs` (`the_revision_page_shows_the_code_and_navigation_php_cached`: the uncached help's icon is `0_0`, the main menu's button `0_1`, as in PHP's first render). No seed script, no corpus.
- **Census** (`--viewers alice,admin,emilio,valentin --cold-caches`, each side on its own fresh copy, fab66 with the tag's release binary, fab67 with the branch's): `--remarkup` 52 of 5,244 requests left to PHP on both sides (the probes Rust can't render like PHP, references the pages don't resolve: no change); `--differential` 153 → 156 of 45,243, the same Bugzilla reasons (102 + 50) and 1 → 4 "internal error", all MySQL deadlocks between the census's own concurrent `differential.revision.edit` calls (in the Rust logs; the two censuses ran at the same time). Neither census asks the typeahead's help, the one page this branch ports; the page lists measure it.
- **Page lists** (branch release build, fresh fab68 private and fab69 public, cebu-20261216.sql, run on 2027-01-01 evening): alice 870 / 0 / 0 (first run after the copy's creation; the tag's first runs gave 839 / 0 / 31), admin 934 / 4 / 0, common 65 / 14 / 0, realdata 522 / 31 / 0 (after `seed-herald-tail.py`), realdata-anonymous 791 / 12 / 0 (the tag: 761 / 12 / 30), cold-markup-1 39 / 0 / 0 (alice and admin), cold-markup-1-anonymous 19 / 0 / 0. Again after emptying the caches as `cold_caches()` does: alice 870 / 0 / 0, admin 934 / 4 / 0, realdata-anonymous 791 / 12 / 0; a rerun of alice 870 / 0 / 0. The PHP-served pages are the usual ones (`/config/`, `/object/…` and search redirects, `/robots.txt`, `/favicon.ico`…). No DIFFERENT anywhere. Earlier, on cold fab65: the tag's binary and page-compare alice 834 / 0 / 36, Rust first 868 / 2 / 0; the branch 870 / 0 / 0.
- nginx routing exit 0, 581 ok, 0 other; `test_page_compare.py` 49 OK (after both reviews' fixes); `cargo +nightly fmt --check` clean; clippy `--workspace --all-targets -D warnings` clean; workspace tests with MySQL (port 13319, `PHAB_TEST_REQUIRE_MYSQL=1`, default TMPDIR) 2418 passed, 0 failed (210 binaries).
- **parity-all** (fresh fab68 and fab69, `PARITY_COPY_ROOT=/home/sylvestre/parity-copies`, output in `/home/sylvestre/parity-runs/cold-markup-1/parity`, about 113 min): writes 1873 / 60 / 0 (1933 scenarios), web-writes 3286 / 159 / 0 (3445), verdicts == scenarios. Both match `fabrique-20270101.2` exactly; the branch adds no corpus.
- **After the review's page-compare fixes** (fresh fab68): cold-markup-1 as alice 38 / 1 / 0, the first list run on the copy (its first page, `/D9115`, was the copy's first request to Rust and came back from PHP with no `X-Phab-Fallback`, as on fab65's first request: a fresh-copy effect, not a cache one), then 39 / 0 / 0 on a rerun; as admin 39 / 0 / 0; alice 870 / 0 / 0, and 870 / 0 / 0 again after emptying the caches. The markup cache held the same 201 rows before and after the cold list, and the saved table was dropped.
- Seed order: no new seed script; the `cold-markup-1` lists empty the markup cache themselves and can run anywhere in the tag script's order.


## 2027-01-01 (Dashboards, panels, portals and menus, fourth pass)

Branch `wip/dashboards-tail-4`, from `rust-port` 2149a6ac51 (`fabrique-20270101.2`);
rust/FALLBACK_AUDIT.md has the tables ("Dashboards, panels, portals and menus, fourth pass").

- **Census widened**: `fallback-sweep.py --dashboards` now also posts each user's edit forms
  (the dashboards and panels they wrote, the portals all users edit) with the tags replaced by
  another project and the view and edit policies given to the user's first team, each undone
  after, then asks the written pages again ("after the edit form posts"); `--no-writes` skips
  it. The new `seed-dashboards-tail-4.php` makes what teams do with dashboards: tags swapped,
  policies set to a project and set back, an administrators-only dashboard, a team's text panel
  and portal. On the dump alone nothing falls back before or after (0 of 3,561 private, 0 of
  1,269 public): the dump's users wrote no dashboard.
- **Ported**: tag changes adding and removing projects at once ("edited projects, added ...;
  removed ..."); pages with a project view policy (the header's project name and icon) or with
  administrators' (`fa-eye`, "Administrators"); policy transactions naming projects (the
  project's link and "(Project)", "Restricted Project (Project)" without a link for one the
  viewer can't see) and "Public (No Login Required)"; layout modes changed from none (the first
  edit form post of a dashboard which stored none); the dashboard view's policy exception with
  the profile controller's bordered crumbs; the edit and create forms of dashboards, panels and
  portals setting view and edit policies to a project the actor keeps the capability with
  (`requireCapabilityWithForcedPolicy()`) and "public" as a view policy of public installs.
- **Census** (fresh fab72 private and fab73 public, the tag's release binary then the branch's on
  the same copies, after `seed-wide-dashboards.php`, `seed-dashboards-tail-2.php`,
  `seed-dashboards-tail-3.php` and `seed-dashboards-tail-4.php`): users 106 → 3 of 6,260
  requests (51 → 1 URL; left: `/portal/edit/2/` for viewers who can't edit that portal, PHP's
  policy exception), visitors and alice on the public copy 73 → 0 of 3,107 (51 → 0 URLs; a
  first after-run had 57 fewer link requests, PHP's pages read for links timing out while the
  two censuses ran at once, and the rerun alone had 3,107 as before).
- **Kept with PHP**: projects the actor can't see, milestones and policies which would exclude
  the actor (PHP's errors), "public" as an edit policy (by choice: PHP forces it to all users), view policy changes of objects with
  attached files PHP would scramble (`scrambleFileSecrets`), nonexistent projects in policy
  transactions, tags posted both as a list and as the tokenizer's text input (PHP keeps the
  last one; Rust read the list, so this is now PHP's), the edit form's policy exception for
  viewers who can't edit a portal.
- **Shared code, minimal**: `project_profile::ProjectPolicy` gained the project's URI;
  `error_pages::Controller` and `Rejection` carry `crumbs_border` (false everywhere but the
  dashboard view), passed to `revision_edit_page::application_dialog_html_with()`.
- **Seed order**: `seed-dashboards-tail-4.php` runs inside the PHP container
  (`docker exec -i <php container> php -- < rust/scripts/seed-dashboards-tail-4.php`), after
  the other dashboard seeds if they run (it needs none of them), after `seed-herald-tail.py`
  and the realdata list (like `seed-dashboards-tail-3.php`); it stops if its dashboards exist.
- **Census script fixes**: the edit form posts leave out the tokenizer's disabled text input
  (posted after the tags, PHP read it as no tags and the policy posts removed the tags), and
  the tag undo posts the replaced tags as `projectPHIDs.initial[]` (else it changed nothing).
- New: page-compare lists `dashboards-tail-4` and `dashboards-tail-4-anonymous`; tests in
  `styles.rs` (`dashboards_shared_with_a_project_render_in_the_phabricator_style`, the mixed
  tag change in `dashboards_with_tags_render_in_the_phabricator_style`) and `dashboard_edit.rs`
  (`project_policies_are_set_from_the_web`), each failing on the tag's code; no new parity
  corpus (the writes are the existing policy transactions, compared by the tests and by
  PHP's replay in the census).
- **Checks** (release build of 8fcaefd47f, fresh copies; the page lists before the census on a release build without the last fix): page-compare alice
  839 / 0 / 31 (the 31 the tag's first runs have: data-meta numbering on revision pages PHP
  renders without a markup cache), admin 934 / 4 / 0, common 65 / 14 / 0, realdata 522 / 31 / 0
  (after `seed-herald-tail.py`), anonymous 61 / 0 / 0, realdata-anonymous 760 / 12 / 31 (the
  same data-meta numbering, one page more than the tag's first run); after the census on the
  seeded copies dashboards-tail-4 14 / 0 / 0 as alice and 13 / 1 / 0 as admin (`/portal/edit/2/`,
  the policy exception above), dashboards 202 / 6 / 0, dashboards-tail-3 29 / 6 / 0 as alice
  and 32 / 3 / 0 as admin, dashboards-tail-4-anonymous 8 / 0 / 0, dashboards-tail-2-anonymous
  195 / 0 / 0. Workspace tests with MySQL (13320) 2420 passed / 0 failed; the dashboard tests
  again after the last fix; nginx routing 581 ok / 0 other; `test_page_compare.py` OK;
  `cargo +nightly fmt --check` and clippy `--workspace --all-targets -D warnings` clean.
- **Write parity** (release build of 4bd46bf35e, fresh fab72 and fab73, after the review fix): full `parity-all.sh`: writes 1873 / 60 / 0 (1933), web-writes 3286 / 159 / 0 (3445), as at the tag, verdicts == scenarios. The review (coordinator, read-only) found one low issue: "public" checked as the view policy also let the editor set it as the edit policy (one flat list); fixed in 4bd46bf35e with per-capability checks and a test; the dashboard lists and the after-census were run again on fresh copies with the same results.

## 2027-01-02 (Diffusion, eighth pass: commit timelines with comments, subscribers and project tags)

Branch `wip/diffusion-tail-8`, from `rust-port` a3975f50e3 (`fabrique-20270102.1`);
rust/FALLBACK_AUDIT.md has the tables ("Diffusion's tail 8").

- **Census**: on the dump alone nothing is left but PHP's by rule or by host (users 368 of 2,645,
  visitors 0 of 1,296 before and after: Mercurial 251, R3's working copy 97, R1's commit edits 10
  and `hg` pages 4, the symbol search 2, the sync log's export 2, a malformed
  `lastmodifiedquery` 2). The dump's commits carry only the import's transaction, so the census
  ran on fresh fab67 (private) and fab66 (public) seeded with the new `seed-diffusion-tail-8.py`,
  the tag's release binary then the branch's on the same copies: `--diffusion --file-ajax` users
  376 → 368 of 2,645, visitors 8 → 0 of 1,296 ("commits with projects", and behind it "commits
  with other transactions" and "several transactions": R2's 101 and 102, both URIs).
- **Ported** (Phabricator style, Git): commit pages whose timeline has comments, subscribers
  added or removed and project tags added or removed, drawn by the revision timeline from the
  audit tables (the import's "committed" title with PHP's strength and author/committer names,
  comments with "Quote Comment", grouping and hiding as PHP's); the "Tags" panel (restricted
  projects as "Restricted Project"); the comment form's project tokens (none for visitors).
- **Left to PHP**: audit actions and auditors (the header's audit status, the Auditors
  properties: no copy has any), inline comments on commits, comments with mentions (context
  tags), timelines longer than a page, the commit comment form's preview and post (not routed);
  all of the seventh pass's leftovers.
- **Shared code** (minimal): `revision_view/timeline.rs`: the transaction loader takes its
  tables (`load_transactions()`, differential's or audit's; `load_page()` unchanged in
  behaviour), a `Committed` title piece and the `audit:commit` strength, `stands_alone()` for
  `diffusion.commit.state`, `load_commit()`; `Timeline`, `handles()`, `render()` and `terminate`
  `pub(crate)`. `object_curtain.rs`: `render_with()` draws the controller's panels after the
  action list (`render()` delegates to it). `revision_view/comment.rs`: `token()` `pub(crate)`.
- **Seed order**: `seed-diffusion-tail-8.py` (PHP's `diffusion.commit.edit` through the copy's
  proxy with `X-Phab-Skip-Rust`) runs at the end of the private and of the public run, after
  the diffusion-tail-7 lists; then the `diffusion-tail-8` lists (alice, admin) and
  `diffusion-tail-8-anonymous`. The diffusion-tail-7 lists give 22 / 0 / 0 and 8 / 0 / 0 before
  and after it.
- New: page-compare's `diffusion-tail-8` (4 pages) and `diffusion-tail-8-anonymous` (4); test
  `commit_timelines_render` in `styles.rs`'s commit page test (timeline, Tags, visitor, mention
  and audit fallbacks), failing on the tag's code; no web-writes corpus (no write), no new nginx
  route. The tag run's order-dependent diffusion-tail-7 16 / 6 / 0 for alice was not reproduced:
  on fresh fab67 Rust served the three commits on first request, before PHP had seen them (only
  the favicon, which PHP composes on any first page, fell back), and the list gave 22 / 0 / 0 as
  the first list run.
- **Checks** (release build of 4669680641): page lists on fresh fab68 (private) and fab69
  (public), first runs, same / PHP / DIFFERENT: alice 870 / 0 / 0 (887 / 0 / 0 with
  `--imported`), admin 934 / 4 / 0, common 65 / 14 / 0, after `seed-herald-tail.py` realdata
  522 / 31 / 0, diffusion-tail-7 22 / 0 / 0 (alice before the seed, admin after),
  diffusion-tail-8 4 / 0 / 0 (alice, admin); public: realdata-anonymous 791 / 12 / 0,
  anonymous 61 / 0 / 0, diffusion-tail-7-anonymous 8 / 0 / 0 (before and after the seed),
  diffusion-tail-8-anonymous 4 / 0 / 0: the tag's numbers. nginx routing 581 ok / 0 other;
  `test_page_compare.py` OK (50 tests); `cargo +nightly fmt --check` and clippy `--workspace
  --all-targets -D warnings` clean; workspace tests with MySQL (13319) 2420 passed, 0 failed (210 binaries).
- **Review** (read-only, another agent; no high or medium, three low, fixed in eb068ff990):
  transactions and comments whose view policy is "users" now go to PHP for logged-out visitors
  (commit and revision timelines, the cursor check, Herald transcripts' titles; PHP's filter
  hides them); the seed stops unless `PARITY_COPY` names a copy whose port file matches the
  proxy; visitor and hidden-project guards in the commit page test. Tests fail on the old
  code (the commit page's and `test_page_compare.py`'s; the revision test is a guard, revisions
  already went to PHP for visitors by another check).
- **Parity-all** (release build of 4669680641, fresh fab65 and fab66): writes 1873 / 60 / 0
  (1933), web-writes 3286 / 159 / 0 (3445), verdicts == scenarios: the tag's totals exactly
  (no corpus added or changed). Output in `/home/sylvestre/parity-runs/diffusion-tail-8`.
  Workspace tests after the review fixes: 2421 passed, 0 failed (210 binaries); clippy clean.
- **Second review** (5f18dd656d..bd48e4eef6; two low and a check, fixed after): the revision
  test now goes through visitors' "Show Older Changes" (users-only transaction, comment and
  cursor; `/D2`'s own "logged out" reason), failing with `visible_policy()` reverted; the seed
  calls `curl -q --noproxy '' -x <proxy>`; a users-only row just past a full page (100 events)
  leaves the pager to PHP for visitors (PHP's policy-aware pager skips it), tested. Only
  visitors' fallbacks change: no page output, no parity rerun.
- **After the review** (release build of eb068ff990, fresh fab67 private and fab68 public,
  first runs, the seed run with the copy's env as the tag script will): alice 870 / 0 / 0, admin
  934 / 4 / 0, common 65 / 14 / 0, diffusion-tail-7 22 / 0 / 0 (alice, admin), diffusion-tail-8
  4 / 0 / 0 (alice, admin); realdata-anonymous 791 / 12 / 0, anonymous 61 / 0 / 0,
  diffusion-tail-7-anonymous 8 / 0 / 0 (before and after the seed), diffusion-tail-8-anonymous
  4 / 0 / 0.


## 2027-01-02 (search, flags and subscriptions, seventh pass)

Branch `wip/search-tail-7`, from `fabrique-20270102.1` (a3975f50e3);
rust/FALLBACK_AUDIT.md has the tables ("Search, flags and subscriptions, seventh pass").

- **Ported**: the query pages of diffs (`/differential/diff/query/<key>/`: PHP has no route, the
  engine only serves `differential.diff.search`; PHP's 404 page, the login page for visitors);
  the transaction logs' advanced search (`/feed/transactions/query/advanced/`, the empty query
  saved under PHP's parameters) and "Saved Queries" page (`query/edit/`), for users and visitors,
  with the "Object Types" typeahead (`PhabricatorTransactionsObjectTypeDatasource`: the 39 types
  of PHP's transaction queries, listed from PHP's class map on the install); hovercards of
  repository identities (`PHID-RIDT`: PHP's plain card with the default avatar); custom policy
  rules naming a project which doesn't exist ("Unknown Object (Project)", as PHP's empty handle
  renders it, in policy explanations, rejections and transaction details). nginx routes the new
  pages and the typeahead.
- **Census** (fresh copies, same steps, release builds of a3975f50e3 and of the branch): `--search`
  users 7 → 0 of 11,121, visitors 0 of 5,340; `--search-forms` users 24 → 4 of 1,467 → 1,487 (the
  new typeahead's 20 requests, Rust's), visitors 12 → 2 of 688 → 698; `--search-actions` users
  61 → 60 of 9,604 (the 60 Mercurial commits, by rule), visitors 0 of 4,280.
- **Left to PHP**: the transaction logs' lists (`/feed/transactions/`, `query/all/` and saved
  queries: every application's transaction titles); Mercurial commits (by rule); identities
  which don't exist or whose names are stored in another encoding; other objects without a
  handle in policy rules; MFA, passwords, OAuth, tokens, `conduit.connect` by rule.
- **Shared code** (minimal): `router.rs` (the engines-without-pages router takes the diffs'
  path), `search_page.rs` (`LOGGED_OUT_ENGINES` lists the transaction engine),
  `datasource.rs` (one class; `PhabricatorTransactionsApplication` joins the applications
  checked per request), `hovercard.rs` (identity handles, the plain card's image),
  `system/policy.rs` (`RulesView`'s unknown projects). No edit-engine, transaction, remarkup or
  feed code.
- **Seeds**: none.
- New: page-compare lists `search-tail-7` (6 pages) and `search-tail-7-anonymous` (5),
  `parity/ajax/search-tail-7-ajax.json` (11: identity cards, the policy dialog, the typeahead),
  nginx routes and checks; tests `styles.rs` (`transaction_log_searches_and_diff_queries`,
  `custom_policy_rules_name_projects_which_dont_exist`), `hovercard.rs`
  (`identity_cards_are_php_answers`), `typeahead.rs` (`transaction_object_type_typeaheads`),
  `anonymous.rs` (visitors' diff query pages), each failing on the tag's code.
- **Review** (coordinator, read-only, of 359db21078): no high or medium issue; one low finding, the application gates had no tests. Now tested: the identity cards of a viewer who can't use Diffusion are PHP's ("plain hovercards of applications the viewer can't use", shown to fail when the gate is removed). Feed and Transactions can't be uninstalled, so PHP ignores a configured view policy for them (`getCustomPolicySetting()` checks `isCapabilityEditable()`). The tests pin that too: with "no-one" configured, the transaction logs' pages render and save as usual, and the Object Types typeahead answers as usual.
- **Checks** (release build of 359db21078; later commits change only tests and docs; fresh copies, first runs): page-compare alice 870 / 0 / 0, admin 934 / 4 / 0, common 65 / 14 / 0, realdata 522 / 31 / 0 (after `seed-herald-tail.py`), realdata-anonymous 790 / 12 / 1. The 1 DIFFERENT was `/D9120/new/`, a `Set-Cookie` Max-Age off by one second (the clock ticked between the two answers); it was same on three reruns. search-tail-7 6 / 0 / 0 as alice and as admin, search-tail-7-anonymous 5 / 0 / 0, `search-tail-7-ajax.json` 10 / 1 / 0 as alice, admin and a visitor. Workspace tests with MySQL (13320) 2424 passed / 0 failed; nginx routing 587 ok / 0 other; `test_page_compare.py` OK; `cargo +nightly fmt --check` and clippy `--workspace --all-targets -D warnings` clean.
- **Write parity** (release build of 359db21078, fresh fab72 and fab73): full `parity-all.sh`: writes 1873 / 60 / 0 (1933), web-writes 3286 / 159 / 0 (3445), as at the tag, verdicts == scenarios. There is no delta: the branch adds no write corpus, and its only write (the transaction logs' empty advanced query, a GET) is compared by `styles.rs`.

## 2027-01-02 (Files, fifth pass: thumbnails of thumbnails, the pager of searches from parameters)

Branch `wip/files-tail-5`, from `rust-port` e3689caf2f, with `rust-port` 100ab14f2a merged
(wip/search-tail-7); rust/FALLBACK_AUDIT.md has the tables ("Files' tail 5").

- **Census** (the tag's release build of e3689caf2f before, the branch's after, each on fresh
  copies; `--files`, then `--files --thumbnails`, then `--file-ajax`, in that order): users
  (alice, admin, emilio, valentin) `--files` 1,416 of 11,699 both; `--thumbnails` 5,316 of
  37,464 → 4,464 of 38,304; `--file-ajax` 281 → 40 of 27,644. Visitors (`anonymous`, `nobody`,
  public copy) `--files` 666 of 1,848 both; `--thumbnails` 2,184 → 1,998 of 7,176;
  `--file-ajax` 110 → 0 of 13,150. What is left is thumbnails not made yet (GD) and
  Mercurial.
- **Ported**: thumbnails of thumbnails (the previews, thumbgrids and profile images PHP makes of
  the favicons it composes, themselves transforms of builtins, which the file list shows): a
  thumbnail is visible when its original is, down the chain, as `PhabricatorFileQuery::loadPage()`
  loads originals through `PhabricatorObjectQuery`: the PHIDs an object query asked are "in
  flight" and aren't loaded again (a thumbnail whose chain of originals comes back to one is
  rejected: on a list page with F53 and its builtin, F53's preview is hidden; a loop hides its
  files), and the originals a query's pages loaded stay in its workspace for the next pages (the
  cursor's file has a query of its own). File handles (the transforms page) load as an object
  query, with the handles asked in flight. `file.info`, `file.download` and the file page of a
  thumbnail of a file the viewer can't see answer PHP's policy exception with the thumbnail's own
  `getPolicy(CAN_VIEW)` (the most open policy for builtins and profile images). The search
  worker indexes thumbnails of thumbnails (chains up to four originals). The pager of a file
  search built from parameters (`/file/?createdStart=7%20days%20ago`) writes its links as
  `PhutilURI` writes them again (`urldecode()` then `rawurlencode()`, `after` appended).
- **Left to PHP**: thumbnails not made yet (GD writes them: zlib and libpng bytes, no unsafe
  code), chains deeper than four originals, remarkup embeds of thumbnails of thumbnails, pager
  parameters without `=` or with names other than `[A-Za-z0-9_.-]`, S3, Mercurial;
  `FileDeletionWorker` and the garbage collection of thumbnails of thumbnails (not ported).
- **Shared code** (minimal): `remarkup.rs`: `visible_files()` sends an embed to PHP when a
  thumbnail's original is itself a thumbnail (`original_files()`; before, the original's own
  original wasn't followed). `harbormaster/mod.rs`: file handles through
  `files::visible_objects_with_logs()`.
- **Seed order**: `seed-files-tail-5.py` (F9501 to F9508: the preview of the favicon F53, its
  thumbgrid and profile image, admin's `secret.png` with a preview and its thumbgrid, two files
  each the preview of the other) runs at the end of the private run, before the `files-tail-5`
  lists (alice, admin), and at the end of the public run after `seed-public-install.sh`, before
  `files-tail-5-anonymous`. It changes only the file list's first page (`/file/`,
  `/file/query/all/`), which other lists compare before it, and writes no chain deeper than
  Rust follows. It stops unless `PARITY_COPY` names a copy whose port file matches the proxy and
  whose database is `<copy>-db`.
- New: page-compare's `files-tail-5` (22 pages) and `files-tail-5-anonymous` (20);
  `fallback-sweep.py --files --thumbnails` (asks PHP, through the copy's proxy, for the
  previews, thumbgrids and profile images of the listed images, as browsers do when they load
  the file list, before the census); worker-parity's search scenarios for the preview of a
  composed favicon, its thumbnail, and a thumbnail of a thumbnail of a file which is gone (`--search
  1`: 27 same, 1 PHP, 0 DIFFERENT). Tests: `thumbnails_of_thumbnails_follow_their_chain`
  (apps/files search), `refuses_uploads_like_php` (thumbnails of hidden files), `indexes_files`
  (phab-worker), `thumbnails_of_thumbnails` (phab-web files: list, transforms handles, loop),
  `embeds_of_thumbnails_of_thumbnails_go_to_php` (remarkup), `request_bases_are_written_as_phutil_uri_writes_them`; each fails on the tag's code.
- **`seed-feed-tail-3.py`** (main's request): in the tag's order it ran after
  `seed-files-tail-4.py`, whose F9401 it also wrote, and failed (duplicate key), so the
  feed-tail-3 lists ran unseeded. Its files now take the next free IDs (`LAST_INSERT_ID()`), the
  edits post to the IDs they got, and it has the copy guard (`PARITY_COPY`, the port file, the
  database, `curl -q --noproxy ''`). On a fresh copy in the tag's order (herald seed, realdata,
  files-tail-4 seed and lists, feed-tail-3 seed and lists): feed-tail-3 13 / 0 / 0 as alice and
  as admin. The first-run DIFFERENT the earlier tag run had on `/feed/query/all/` (data-meta
  0_599 / 0_595) was not reproduced. `seed-files-tail-5.py` writes F95001 to F95008 for the
  same reason, well above the IDs page renders and other seeds take.
- **Checks** (release build of 2bd0e47630; fresh fab65 private, fab66 public; first runs; same
  / PHP / DIFFERENT): alice 870 / 0 / 0, admin 934 / 4 / 0, common 65 / 14 / 0, realdata
  522 / 31 / 0 (after `seed-herald-tail.py`), files-tail-4 22 / 1 / 0 (alice, admin),
  feed-tail-3 13 / 0 / 0 (alice, admin), files-tail-5 15 / 7 / 0 (alice, admin);
  realdata-anonymous 791 / 12 / 0, files-tail-5-anonymous 13 / 7 / 0. The 7 are redirects
  (`/file/info/`, `/file/xform/` of thumbnails made already): Rust serves them (checked against
  the Rust service directly: the same `Location` as PHP's), but page-compare can't tell who
  served a redirect. nginx routing exit 0, 587 ok / 0 other; `test_page_compare.py` OK (58
  tests); `cargo +nightly fmt --check` and clippy `--workspace --all-targets -D warnings` clean;
  workspace tests with MySQL (13319) 2429 passed, 0 failed (210 binaries).
- **Review** (read-only, another agent; no high or medium, two low and a residual, fixed in
  7f5b90781f and f8b2dd9d6a): `fallback-sweep.py --files --thumbnails` checks the parity copy
  (`parity_copy()`: `PARITY_COPY`, the port file, `<copy>-db`, `<copy>-php`) right after its
  arguments, before the sessions, the favicon and the census write anything; `seed-files-tail-5.py` refuses existing blobs and writes in one transaction. Tests
  in `test_page_compare.py` fail on the old scripts.
- **Parity-all** (release build of 2bd0e47630, fresh fab65 and fab66): writes 1873 / 60 / 0
  (1933), web-writes 3286 / 159 / 0 (3445), verdicts == scenarios: the tag's totals exactly (no
  corpus added or changed). Output in `/home/sylvestre/parity-runs/files-tail-5`. The review
  fixes after it touch scripts only.

## 2027-01-02 (the tag order's fallbacks, and every Ajax corpus: `wip/tag-order-1`)

From `fabrique-20270102.2` (ea59f12599).

- **Cause**: in the tag run, R2's seeded commits went to PHP. `diffusion-tail-7-alice` gave 16 / 6 / 0, `diffusion-tail-8-alice` 0 / 4 / 0 and `-admin` 2 / 2 / 0; fresh copies gave 22 / 0 / 0 and 4 / 0 / 0. This reproduced exactly in the tag order on a fresh copy. The reasons come from the Rust service itself, because nginx doesn't pass `X-Phab-Fallback` on to the client. There were two:
  - "the paths panel shown", for alice only. `seed-differential-tail-4.py` sets alice's `nav-collapsed`, and the commit page fell back even for commits without changes, which have no panel.
  - "commits with audits", for alice and admin. `seed-feed-tail-4.py` accepts R2's second commit and raises a concern on its third.
- **Ported** (`diffusion/commit_page.rs`): the panel's settings are read only when the page draws the panel, as in `DifferentialFileTreeEngine`. A viewer who chose to show the panel gets it open, at their width. A visitor whose global default shows it goes to PHP, as on revision pages.
- **Order**: audits stay PHP's (`wip/diffusion-tail-8` leftovers), so Rust is right to fall back there. The tag order now runs `seed-diffusion-tail-8.py` and the `diffusion-tail-8` lists before `seed-feed-tail-4.py`. The new page lists `tag-order-1` (the three commits, as alice and admin) and `tag-order-1-anonymous` hold no audited commit. They give the same result early and late in the order.
- **Ajax runner**: `rust/scripts/ajax-all.sh private|public <out> [--only] [--skip]` runs the 53 corpora of `parity/ajax/` on a copy. Its tag-script lines and expected totals are in `rust/TESTING.md` ("Ajax corpora at tags"). `hovercards` and `shared-tail-2` run before `seed-feed-tail-3.py`, which renames dave. `ajax-compare.py` now runs only on a parity copy (security review). Host-side curls to PHP (`ajax-compare.py`, `web-write-parity.py`, `write-parity.py`) ignore `.curlrc` and the proxy variables.
- **Found by the runner, Rust's, fixed**:
  - The build plan typeahead named autoplans by their stored name; PHP uses `getName()`.
  - Project typeaheads gave archived projects their stored color; PHP's `getColor()` gives "disabled".
  - The feed's "Tags" query read direct memberships where `withMemberPHIDs()` reads materialized members, so milestones were missing from the projects feed panel. The review queue's responsible users and both profiles' project lists had the same bug and are fixed too.
- **Shared code** (minimal): `feed.rs`, where `viewer_projects` uses the materialized members; `datasource.rs`, with the two typeahead fixes; `project/storage.rs`, which gains `load_materialized_member_projects()`. No edit-engine, transaction or remarkup code.
- **Not changed**: Conduit's `harbormaster.build.search` and `harbormaster.buildplan.search` names, and the "Plan N name" handle names, use an autoplan's stored name where PHP uses `getName()`. The project list's "joined" markers (`projects.rs`) still read direct memberships; they haven't been checked against PHP.
- **Tests**: `styles.rs` covers commit pages: alice's, another user's, a visitor's and the global settings for the paths panel. `typeahead.rs` covers an autoplan's name with "no-one" policies and an archived project's color. `anonymous.rs` covers the build plan typeahead on a private install. `feed.rs` covers a milestone in the Tags query: its own policy and space don't apply, and its parent's secret space hides it. `pages.rs` covers the queue and the profile with materialized memberships only. `test_page_compare.py` covers the new lists, the copy guard of `ajax-compare.py`, and the curl argv of parity-all's PHP requests. It also covers the Conduit body `write-parity.py` builds in Python: it was byte-identical to curl's on all 1,933 write scenarios. Each of these tests fails on the tag's code.
- **Checks** (release build of 44d495d81a; later commits change only tests, scripts and docs; fresh copies, tag order):
  - Page lists: alice 870 / 0 / 0, admin 934 / 4 / 0, common 65 / 14 / 0, realdata 522 / 31 / 0, realdata-anonymous 791 / 12 / 0.
  - The R2 lists: diffusion-tail-7 22 / 0 / 0 and diffusion-tail-8 4 / 0 / 0 as alice and admin, the same in the tag order and on a fresh copy alone. tag-order-1 3 / 0 / 0 early and late; tag-order-1-anonymous 3 / 0 / 0.
  - No DIFFERENT in any list.
  - Ajax: early 34 / 2 / 0, private 6338 / 136 / 0, public 1045 / 18 / 0.
  - Workspace tests with MySQL: 2425 passed / 0 failed.
  - Tooling: nginx routing 587 ok / 0 other; `test_page_compare.py` OK (60); fmt and clippy clean.
- **Write parity** (same build, fresh fab72 and fab73): writes 1873 / 60 / 0 and web-writes 3286 / 159 / 0, verdicts == scenarios. This is the tag's result, with no delta: the branch adds no write corpus and no write path.

## 2027-01-02 (System, fifth pass: typeahead help, fulltext forms, diff handles and dialogs, settings refusals, invites)

Branch `wip/system-tail-5`, from `rust-port` d6ae9202a4; rust/FALLBACK_AUDIT.md has the tables ("System tail 5").

- **Census** (fresh fab67 private and fab68 public; the tag's release build first, then the branch's on the same copies; `--system`, `--transactions`, `--people`; users alice and admin, visitors `nobody`; counted on the requests both censuses made): `--system` users 10 of 4,745 → 4 of 4,693, visitors 3 of 2,380 → 0; `--people` users 14 of 5,040 → 9 of 5,028, visitors 0 of 2,429 both; `--transactions` users 22 of 1,636 both (Conduit's `output=human` 18, methods not routed 4), visitors 0 of 502 both. What is left: the file domain's `robots.txt` and favicon on the copy (its file domain is its main host), the password and external account panels (by rule), the invite form, Conduit's human output.
- **Ported**: the help of typeahead classes PHP doesn't know and of the custom field proxy (PHP's 404, for visitors too), and of the test datasource (PHP's unhandled `Undefined array key "description"`, drawn whatever the token, for visitors too); the advanced search of the builtin fulltext queries, and visitors' 404 for a saved query key no one has; fulltext queries with Latin uppercase letters (Latin-1 and Latin Extended-A lowered as `mb_convert_case()`); "Restricted Differential Diff" handles and policy dialogs of diffs without a revision the viewer can't see, the dialog of a diff in a repository (its tag as the extended policy), "Unknown Object (<type>)" handles of revisions, diffs and projects which don't exist; visitors' dialogs of applications' custom policies; settings posts with a value a select doesn't offer (PHP's message listing the keys, the field marked, no option selected); administrators' invites list (`/people/invite/`, `query/all/`, the "Saved Queries" page); an anonymous session cookie on `/file/xform/` redirects for visitors without a session, as `willBeginExecution()` sets it.
- **The notification panel's "Mark All Read" key** (found by the tag run of `fabrique-20270102.3`, ajax `notifications-admin` 0 / 0 / 3): `willFilterPage()` returns a list, which `execute()` stores by position, so when the first round of 10 rows has stories the viewer can't see, the next round's results replace the first positions. Rust already showed the same stories (the builder sorts them), but its link named the newest shown story, where PHP names `head($stories)`, the story at the first position (the second round's first). Rust now keeps that key. `/notification/` already took its key before sorting, through the pager's `RESULTS_BY_POSITION`, and the clear dialog runs no query.
- **Redirects marked**: every `GET`/`HEAD` 3xx Rust answers without a fallback now carries `X-Phab-Style: phabricator` (as `robots.txt` does), so page-compare counts it as Rust's. The tag's lists counted them as PHP's. realdata goes from 522 / 31 / 0 to 553 / 0 / 0, admin from 934 / 4 / 0 to 935 / 3 / 0, system-tail as admin from 6 / 33 / 0 to 39 / 0 / 0. This also showed one real difference the tag had hidden: PHP's `/file/xform/` redirects set a visitor's anonymous session cookie, Rust's didn't (fixed, see above).
- **Left to PHP**: Conduit's human-readable output (the console authenticates with the web session and CSRF token, which Rust's Conduit leaves to PHP); the invite form and the invites' advanced search and saved queries; several settings refused at once, and numeric texts PHP's `==` matches to another key (`01`); diffs of a repository which doesn't exist (`<bad-ref>`); other scripts in fulltext queries; an anonymous session on a private install's `/file/xform/`; indexing any text with uppercase letters beyond ASCII (`text::index_case()`, in every Ferret document: titles, bodies, comments and the other fields, user names; and in file names): queries lower Latin letters now, but worker-parity has not compared the index's writes for them, so the indexers leave those tasks to PHP before any write.
- **Seed order**: `seed-system-tail-5.py` (three invites, in one transaction; it stops unless `PARITY_COPY` names a copy whose port file matches the proxy and whose database is `<copy>-db`, and on a copy with invites) runs on the private copy before the `system-tail-5` list as admin. Only that list and `fallback-sweep.py --people` as admin load the invites list; alice gets PHP's 403 either way.
- **Checks** (release build of 0516b5de3b; fresh fab65 private and fab66 public, the census first, then the lists in the tag order; same / PHP / DIFFERENT): alice 870 / 0 / 0, admin 935 / 3 / 0, common 65 / 14 / 0, realdata (after `seed-herald-tail.py`) 553 / 0 / 0, realdata-anonymous 803 / 0 / 0; `system-tail-5` alice and admin 34 / 0 / 0 each, `system-tail-5-anonymous` 34 / 0 / 0; system-tail 39 / 0 / 0, -2 89 / 0 / 0, -3 27 / 0 / 0, -4 11 / 0 / 0 (alice and admin each), their visitors' lists 99, 60 and 31, all the same; dashboards 208 / 0 / 0, dashboards-tail-3 33 / 2 / 0, harbormaster-tail-4 43 / 0 / 0, people-tail-4 12 / 0 / 0, people-tail-5 17 / 0 / 0, people-tail-4-anonymous 16 / 0 / 0, files-tail-5 admin 22 / 0 / 0, files-tail-5-anonymous 20 / 0 / 0 (it was 16 / 0 / 4 before the `/file/xform/` session), diffusion-files alice 152 / 2 / 0, projects-tail-6 89 / 2 / 0, logged-out-8-anonymous 37 / 1 / 0. Then `seed-feed-tail-3.py` and the Ajax corpus `notifications`: admin 3 / 0 / 0 (the tag's 0 / 0 / 3; a first try, right after the seed, gave 2 / 0 / 1, with the same chronoKey on both sides, and 3 / 0 / 0 again a minute later), alice 3 / 0 / 0. files-tail-5 as alice gives 21 / 0 / 1 on a copy's first `/file/`, and 22 / 0 / 0 once more. This is not the branch's doing. alice has no files, and PHP's first page of the list draws its new-user view ("Welcome to Files"), having found no file she can see (`renderNewUserView()` runs `newQuery()` with a limit of 1). That page then writes the favicon file (PHP's lazy favicon cache, view policy "users"), so Rust's answer, requested next, and every later page, finds that file and draws no new-user view. On fab66 the favicon file appeared with that first `/file/`, and a second comparison gives the same page. nginx routing: exit 0, 587 ok, no other line; `test_page_compare.py` 72 OK; `cargo +nightly fmt --check` clean; clippy `--workspace --all-targets -D warnings` clean; workspace tests with MySQL 2437 passed, 0 failed.
- New: page-compare's `system-tail-5` (34 pages) and `system-tail-5-anonymous` (34); `parity/web-writes/system-tail-5-alice.json` (6 scenarios: refusals of week start, date format, translation, pronoun, a numeric `01` left to PHP, and a save after them); `people-tail-alice.json`'s unknown time zone scenario renamed (Rust's now). page-compare names the new file a raw view redirects to (`F<new>`) in the lists which name files.
