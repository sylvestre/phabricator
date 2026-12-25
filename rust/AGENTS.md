# Deploying the Rust service

How to build, run and roll out `phab-server`, the Rust service that takes
over Phabricator one route at a time. [`README.md`](README.md) explains the
design, [`TESTING.md`](TESTING.md) the tests a component needs before it
serves traffic. [`DEPLOY.md`](DEPLOY.md) is the one-page version.

## What gets deployed

Three pieces, which ship separately:

| Piece | Where | Ships with |
|---|---|---|
| `phab-server` image | `rust/Dockerfile` | Built by hand (see "Production" below) |
| Routing rules | `rust/nginx/*.conf`, `*.inc` | Mounted at `/app/nginx/rust/` |
| Shadow list | `PHAB_SHADOW_METHODS` of the service | The service's environment |

nginx (`nginx/site.conf`) includes `/app/nginx/rust/*.conf`. With no file
there, every request goes to PHP and the Rust service is inert. That is
the state of a PHP image built from the root `Dockerfile`: it copies
`nginx/` but not `rust/nginx/`.

## Before deploying

Run from `rust/`, all must pass:

```sh
eval "$(scripts/test-mysql.sh)"   # without it, database tests are skipped
cargo +nightly fmt --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
scripts/test-nginx-routing.sh      # after any change to rust/nginx/ (needs Docker)
```

A green `cargo test` without `PHAB_TEST_MYSQL_URL` proves nothing about
queries or the policy loader: set `PHAB_TEST_REQUIRE_MYSQL=1` to make
skipped database tests fail, as CI does.

## Build the image

```sh
docker build -t mozilla/phabricator-rust rust
```

The image is `debian:trixie-slim` with the `phab-server` binary, running as
uid 10001 and listening on 8080. It installs BusyBox because PHP's image
realigns changesets with BusyBox `diff`; don't drop it, or diff pages stop
matching PHP. It installs Pygments 2.19.2 too, the version of PHP's image:
comparisons of diffs and text files are highlighted with it as PHP does,
and another version highlights differently.

## Development stack

From the repository root:

```sh
docker compose -f docker-compose.yml -f rust/docker-compose.rust.yml up -d --build phab-rust
```

The overlay adds the `phab-rust` service, mounts `rust/nginx` into the
nginx container and shares the PHP container's `/app` read-only, so both
stacks read the same `conf/local/local.json`. `scripts/seed-dev-stack.sh`
fills the database with users and revisions. To reach the stack from
other machines, add `rust/docker-compose.tailscale.yml` (its header lists
the one-time setup).

After changing `rust/nginx/`, reload nginx (adding or removing a file
needs it too):

```sh
docker compose -f docker-compose.yml -f rust/docker-compose.rust.yml \
  exec phabricator.test nginx -s reload
```

## Configuration

| Variable | Default | Meaning |
|---|---|---|
| `PHAB_CONFIG_DIR` | `/app/phabricator/conf/local` | Where `local.json` is; the `config_entry` table is read after it, as PHP does |
| `PHAB_LISTEN` | `0.0.0.0:8080` | Listen address |
| `PHAB_PHP_URL` | none | PHP's base URL, for shadow mode and the forms of the Rust pages |
| `PHAB_SHADOW_METHODS` | none | Comma-separated Conduit methods answered by PHP and only compared by Rust |
| `PHAB_DIFF_COMMAND` | `busybox diff` in the image | `diff` used to realign changesets |
| `PHAB_PYGMENTS_COMMAND` | `/usr/local/bin/pygmentize` in the image | The `pygmentize` code is highlighted with, Pygments 2.19.2 as in PHP's image |
| `PHAB_SEARCHFOX_TREES` | none | `repo=tree` pairs whose files link to Searchfox |
| `SENTRY_DSN` | none | Error reporting; off without it |
| `RUST_LOG` | | Log level (`info`) |

The database credentials come from Phabricator's own configuration, not
from the service's environment.

In `rust/nginx/proxy.inc`, `resolver 127.0.0.11` is Docker's DNS and
`phab-rust:8080` the service's address. Outside Docker Compose, change both
to the platform's resolver and service name. Keep the variable in
`proxy_pass`: with a literal host name, nginx refuses to start when the
name doesn't resolve, which takes PHP down with it.

## Rolling out a Conduit method

Never skip a step, and never move a method past shadow mode without the
user's go-ahead.

1. **Shadow.** Add the method to the `location` regex of
   `rust/nginx/rust-routes.conf` *and* to `PHAB_SHADOW_METHODS`, restart the
   service, reload nginx. PHP still answers; Rust compares and logs the
   differences.
2. **Watch.** `curl http://phab-rust:8080/status` (from inside the network)
   shows, per method, how many calls matched, differed or were skipped.
   Replay the scenario files too:
   `cargo run -p phab-replay -- <php-url> <rust-url> parity/*.json`
   (exits 1 on any difference).
3. **Serve.** Once shadow traffic shows no differences, remove the method
   from `PHAB_SHADOW_METHODS` and restart the service. nginx doesn't change.

Only route read-only methods: nginx replays a request against PHP when the
service times out or is down, which would apply a write twice.

## Rolling out a web page

Pages go to Rust only for users with the `phab_ui=rust` cookie
(`/rust-ui/on`, `/rust-ui/off`); everyone else gets PHP. Rust renders them
in the user's style (`phab_style` cookie): the modern templates, or by
default PHP's markup for the pages that have it, the others answering 421
so that PHP shows them. Add a `location`
with `include /app/nginx/rust/page.inc;` to `rust/nginx/rust-web.conf` and
reload nginx. Writes from Rust pages go through PHP (`PHAB_PHP_URL`) and
must answer failures with 503, which nginx doesn't replay. The settings
pages write preferences themselves, as PHP's editor does: they answer 421
only before writing, so the replay writes once. So do the actions of the
account panels: email addresses, Conduit API tokens
(`/conduit/token/{edit|terminate}/`) and sessions
(`/auth/session/{terminate/<id>|downgrade}/`), behind the TOTP high
security prompt where PHP requires one
(`crates/phab-web/src/settings/dialog.rs`). So do PHP's comment form of
revisions (`/differential/revision/edit/N/comment/`) and the subscribe
action (`/subscriptions/add|delete/PHID-DREV-.../`), through the Rust
editor with a web content source (`crates/phab-web/src/web_edit.rs`),
which also publishes the viewer's draft inline comments; the revision
page's own form (`/DN/action`) is that comment form, which it posts to
PHP as the user when Rust doesn't write it, and with inline comments a
`differential.revision.edit` call, which the Rust editor makes (with a
Conduit content source, as PHP's would) or else PHP's Conduit API as the
user. So does the edit form of revisions
(`/differential/revision/edit/N/`: title, summary, test plan, reviewers,
tags, subscribers and Bugzilla bug ID, `crates/phab-web/src/revision_edit.rs`),
with the Rust editor's edit form source; changes to the author, the
repository or the policies, and the errors PHP shows on the form, go to
PHP. So do the project edit form (`/project/edit/N/`: name, icon,
color and hashtags), joining and leaving (`/project/update/N/join|leave/`),
watching (`/project/watch|unwatch/N/`), adding and removing members and
watchers (`/project/members/N/add/`, `/project/{members|watchers}/N/remove/`),
silencing project mail (`/project/silence/N/`), archiving and locking
(`/project/{archive|lock}/N/`) and choosing the default picture
(`/project/picture/N/`, `project:image` to none), through the Rust
project editor with a web content source (`crates/phab-web/src/project_edit.rs`,
`project_members.rs`), for archived projects, subprojects (their ancestors'
materialized members rewritten), milestones and parents too; their dialogs
answer PHP's workflow requests (`JX.Workflow`) with PHP's JSON
(`project_edit_page::answer()`, through `workflow.rs`). Description and
policy changes, the edit form of subprojects, parents and archived
projects, other pictures and creating subprojects and milestones go to PHP.
So do the edit forms of panels and portals (`/dashboard/panel/edit/N/`:
the name, a text panel's text and the policies Rust sets; `/portal/edit/N/`:
the name), the create forms of dashboards and of text and tab panels
(`/dashboard/edit/`, `/dashboard/panel/edit/?panelType=`, on a dashboard
with `contextPHID`), query panels installed from a search
(`/dashboard/panel/install/<engine>/<query>/`: the dialog's post, the
dialog stays PHP's) and archiving panels and dashboards
(`/dashboard/panel/archive/N/`, `/dashboard/archive/N/`), through the
Rust dashboard editor with a web content source
(`crates/phab-web/src/dashboards/edit.rs`,
`phab_app_dashboard::edit::{create, install_query_panel}`). The dialogs
of the dashboard controllers answer JX.Workflow as PHP does
(`dashboards/dialogs.rs`, through `workflow.rs`), and so do the portal
menus (`profile_menu/`). Scenarios: `parity/web-writes/dashboard-create.json`,
`dashboard-panel-install.json` (and `-alice.json`) and
`dashboard-workflows.json`.
So does the edit form of Git commits (`/diffusion/commit/edit/N/`:
auditors, tags and subscribers), through the Rust `diffusion.commit.edit`
editor with a web content source (`crates/phab-web/src/diffusion/commit_edit.rs`);
its comment form goes to PHP, and it isn't routed yet.
So does the identity edit form (`/diffusion/identity/edit/N/`: the
assignee), through the Rust identity editor
(`crates/apps/diffusion/src/identity_edit.rs`, `diffusion/identity_edit.rs`);
it isn't routed yet.
So do the dashboard edit form (`/dashboard/edit/N/`: name, icon and
layout), the panels of dashboards (`/dashboard/adjust/{add|remove|move}/`)
and the tabs of tab panels (`/dashboard/panel/tabs/N/{add|move|remove|rename}/`),
through the Rust dashboard editor (`crates/phab-web/src/dashboards/edit.rs`,
`adjust.rs`, `tabs.rs`); they aren't routed yet, and installing dashboards
and rendering panels go to PHP.
So do the item forms of the profile menus (`new/{global|custom}/<type>/`,
`builtin/<item>/` and `edit/<id>/` under `/home/menu/`, `/favorites/menu/`,
`/portal/view/N/` and `/project/N/item/`: links, dividers, labels,
dashboards, projects, applications and the builtin items' names), through
the Rust menu item editor (`crates/apps/dashboard/src/menu.rs`,
`profile_menu/forms.rs`); they aren't routed yet. Their scenarios are in
`parity/web-writes/menu-item-forms.json` (admin's session) and
`menu-item-forms-alice.json` (alice's).
So do the pages which manage the forms of edit engines
(`/transactions/editengine/<engine>/{edit|sort|save|reorder|lock|defaultcreate|defaultedit|disable}/...`),
through the Rust `PhabricatorEditEngineConfigurationEditor`
(`crates/phab-web/src/edit_engines/editor.rs`, `forms.rs`); the dialogs
listing an engine's fields (`reorder/`, `lock/`, `defaults/`) stay PHP's,
and the routes aren't routed yet. Their scenarios are in
`parity/web-writes/editengine-forms.json` (admin's session).
So do the edit form of spaces (`/spaces/edit/N/`: the name) and
archiving and activating them (`/spaces/{archive|activate}/N/`), through
the Rust `PhabricatorSpacesNamespaceEditor`
(`crates/phab-web/src/system/spaces_edit.rs`); creating spaces,
description and policy changes go to PHP, and the routes aren't routed
yet. Their scenarios are in `parity/web-writes/spaces.json` (any user's
session). So does the edit form of Herald webhooks
(`/herald/webhook/edit/N/`: name, URI and status), through a Rust
`HeraldWebhookEditor` (`crates/phab-web/src/herald/webhook_edit.rs`);
creations, policy and tag changes go to PHP, and it isn't routed yet.
Its scenarios are in `parity/web-writes/herald-webhook-forms.json` (any
user's session). So do the edit forms of build plans
(`/harbormaster/plan/edit/N/`: the name, through the editor of
`harbormaster.buildplan.edit`) and of build steps
(`/harbormaster/step/edit/N/`: name, settings and description, through
the editor of `harbormaster.step.edit`), with the page listing the step
implementations (`/harbormaster/step/add/N/`,
`crates/phab-web/src/harbormaster/step_forms.rs`), and the post creating
a step (`/harbormaster/step/new/N/<class>/`, `create_step_from_web()`:
the step row and its create, description, dependency, name and setting
transactions); creating plans, the creation form of steps, new steps
with dependencies, dependency, policy, tag and subscriber changes, and
plan posts without their policies (PHP saves null policies and fails) go
to PHP. Their scenarios are in
`parity/web-writes/harbormaster-edit-forms.json` (admin's session).
So does the header's search form (`POST /search/` with `search:primary`,
`crates/phab-web/src/system/search.rs`): Rust jumps to applications and
revisions, or saves the fulltext query of the viewer's scope as PHP does
(a `search_savedquery` row, `saved_query_store.rs`) and redirects to its
results, which PHP shows; other jumps, the search page's own posts and
invalid CSRF tokens go to PHP. Its scenarios are in
`parity/web-writes/search-primary-alice.json` (alice's session).
So do the posts editing and removing a revision comment
(`/transactions/edit|remove/PHID-XACT-DREV-.../`, `comment_edit.rs`), from
the pages or the dialogs of PHP's timelines (workflow requests), and
the inline comment editor's operations which don't render
(`/differential/comment/inline/edit/N/`: hiding, "Done", deleting,
restoring, cancelling and versioned drafts, `inline_edit.rs`); the
editor's `new`, `reply`, `edit` and `save` go to PHP.
`rust/scripts/web-write-parity.py`
compares these writes with PHP's on the dev stack, with the scenarios of
`parity/web-writes/`:

```sh
rust/scripts/web-write-parity.py <phsid cookie of alice> rust/parity/web-writes/*.json
```

Run them on a copy of the dev stack (`scripts/parity-copy.sh`), and every
corpus with `scripts/parity-all.sh`: `TESTING.md` says how.

One GET writes, as PHP's does: "Download Raw Diff" (`/DN?download=true`)
stores the patch as a temporary file attached to the revision, then
redirects to it (`crates/phab-web/src/raw_diff.rs`); nginx replaying it
after a timeout stores a second file, which expires as well. The Ajax
requests PHP's revision and diff pages make to `/differential/changeset/`
(each changeset and its "show more" context) are answered from the parse
cache PHP stored when it rendered the changeset, with PHP's JSON
(`crates/phab-web/src/changeset_ajax.rs`); Rust never writes that cache
or the viewer's view state, and leaves the rest to PHP. Comparisons of two
diffs (`ref=<id>/<vs>`), which PHP never caches, are parsed and highlighted
with Pygments on every request, as PHP does
(`crates/phab-web/src/changeset_parse.rs`). When PHP's
changeset renderer changes, regenerate `crates/phab-web/tests/oracle/changeset.json`
with `tests/oracle/changeset.php` (it needs Arcanist, see its header).

## Running task classes in Rust

`phab-worker` runs the task queue classes ported to Rust
(`bins/phab-worker/src/handlers`) next to PHP's `phd`. Its lease query adds
`taskClass IN (<ported classes>)` to PHP's, so it never leases another
class and the two can run on the same queue. It reads the same
configuration as `phab-server` (`PHAB_CONFIG_DIR`), plus:

| Variable | Default | Meaning |
|---|---|---|
| `PHAB_WORKER_CLASSES` | every ported class | Comma-separated classes to run; the others stay with PHP |
| `PHAB_WORKER_TASKMASTERS` | `1` | Tasks run at once |

To hand a class back to PHP, remove it from `PHAB_WORKER_CLASSES` and
restart: tasks it holds are leased again by PHP once their lease expires.

A class can be ported for only some of its tasks: its handler inspects
each task before the lease and declines the others, which are never
leased, so PHP's taskmasters take them as if `phab-worker` didn't exist
(`Task N (...) left to PHP` in the log). `FeedPublisherWorker` declines
stories about objects other than revisions, projects and users. A task
declined after its lease (its story changed in between) gets its lease
columns back as they were.

`PhabricatorMetaMTAWorker` sends queued mail with the mailers of
`cluster.mailers` (read like PHP's, from `local.json` and `config_entry`):
`test` and `smtp` are ported. Mail nobody receives through Phabricator (on
Mozilla's deployment, everyone with the default `email.default` of `2` gets
Mozilla's own mail instead) is voided whatever the mailers; without mailers
it is voided too. Mail to deliver with another mailer (`ses`, which
production uses), with attachments, error mail, mail to subprojects or
milestones, mail truncated by `metamta.email-body-limit`, mail to a user
without a settings cache, and addresses PHPMailer might reject are left to
PHP.

`PhabricatorApplicationTransactionPublishWorker` publishes edits of
Differential revisions (`crates/apps/transactions`): the search indexing
task, the feed story with its notifications, and one mail per recipient
(`metamta_mail` rows with their recipient edges and tasks, which
`PhabricatorMetaMTAWorker` sends later). It declines other objects,
webhooks (Herald's or firehose), outbound mail Herald rules, the first
broadcast of a revision (summary and test plan in the mail), diff
updates and inline comments in mail, comments which mention or reference
objects, transaction types whose mail title isn't ported, reply addresses
(`metamta.reply-handler-domain`, `metamta.public-replies`), mail to all
recipients at once (`metamta.one-mail-per-recipient` off), custom
`differential.fields`, recipients who use another language or have no
settings cache, and subprojects among the recipients.

`PhabricatorSearchWorker` rebuilds the search index of Differential
revisions, users and projects (`crates/apps/search`): the Ferret rows
(`*_fdocument`, `*_ffield`, `*_fngrams`, without the common ngrams), the
`search_indexversion` row, and for projects the datasource tokens and the
materialized members. Up-to-date indexes are left as they are unless the
task forces them, as PHP does; it takes PHP's `index` lock and yields when
another process holds it. It declines other objects, subprojects,
milestones and projects with any, configured custom fields
(`*.custom-field-definitions`, `projects.fields`, `projects.subtypes`, a
`differential.fields` which doesn't list the summary, test plan and revert
plan, or enables the revert plan), `cluster.search` services other than
`mysql`, and text with an uppercase character beyond ASCII (whose case
folding by `mb_convert_case()` Rust doesn't reproduce) or not in UTF-8.
The Porter stemmer, term corpora and ngrams are checked against PHP's own
code by `crates/apps/search/tests/oracle/ferret.php`, and the query compiler
(`PhutilSearchQueryCompiler`) and `stemToken()` by `compiler.php`. Fulltext
queries (`phab_app_search::fulltext`) build the Ferret engine's joins and
conditions on the document table alone, as a subquery on the object's PHID
(`object_condition()`, `search_condition()` for the `query` constraint of
`*.search` methods) or with the relevance (`ranked()`, the results pages of
`/search/query/<key>/`); a change to PHP's `buildFerret*Clause()` methods
must be mirrored there.

`HarbormasterBuildWorker` and `HarbormasterTargetWorker` run the build
engine (`crates/apps/harbormaster/src/engine`) for builds of diffs'
buildables: build commands (restart, abort, pause, resume) as
`message/*` transactions with their publish task, target messages
(`pass`, `fail`), build and buildable status changes, new targets with
their tasks, artifact releases and buildable messages, and the buildable
status Differential publishes to the revision when the diff is its
active one (the Rust revision editor's `harbormaster:buildable`
transaction, as the Harbormaster application, with its Herald rules);
and the targets of
"Make HTTP Request" steps and Arcanist autotargets. They take PHP's
`harbormaster.build:<id>` and `harbormaster.buildable:<id>` locks. An HTTP
step whose URI PHP wouldn't fetch (`phabricator.silent`, a domain which
doesn't resolve or is blacklisted) logs and fails as PHP's does; one which
would send a request is left to PHP (the handler sends requests only
through an `HttpClient` it is given, `TargetWorker::with_client()`, and
none is configured). Also left to PHP: buildables of commits, a buildable
status the revision editor leaves to PHP (Herald rules it doesn't
evaluate, project watchers...), revisions in a repository whose remote
URI `PhutilURI` may rewrite (the `repository.uri` variable), restarts of plans restartable only if failed, the
other step implementations, and lock logs
(`daemon.lock-log`).

`HarbormasterLogWorker` (`crates/apps/harbormaster/src/engine/finalize.rs`)
finalizes closed build logs under PHP's `build.log(...)` lock: the line map
and length rebuilt when missing (or forced), the text chunks compressed
into `gzip` chunks of 1 MiB of text (`gzdeflate()`, byte for byte), and the
log archived into a file (`harbormaster-log-<id>.log`, no one may see it,
`application/octet-stream`) attached to the log. It plans everything
before writing; left to PHP: logs of buildables of other objects than
diffs, logs large enough for a chunked file, storage engines other than
MySQL, and forced rebuilds of logs which have a file (PHP destroys it).
Its scenarios are `parity/workers/HarbormasterLogWorker.json`.

The import of Git commits (`crates/apps/diffusion/src/import`) runs the
three steps discovery queues for each commit:
`PhabricatorRepositoryGitCommitMessageParserWorker` (author, committer,
message, identities), `PhabricatorRepositoryGitCommitChangeParserWorker`
(paths, then a `PhabricatorSearchWorker` task for PHP) and
`PhabricatorRepositoryCommitPublishWorker`. A commit the publisher holds
(the repository is importing or doesn't publish, or the commit is on no
permanent ref) only gets its hold reasons. A commit which publishes gets
the revision its message names recorded (with Mozilla's
`diffusion.legacy-repos-mapping`) and a `DiffusionUpdateObjectAfterCommitWorker`
task, which PHP runs to close it; its patch as a temporary file (the
MIME type comes from `PHAB_MIME_COMMAND`: without it, publishing is left
to PHP); the `audit:commit` transaction, Herald's transcript and the
transaction publish task whose feed and mail PHP sends; and Mozilla's
merge conflict rechecks. Left to PHP: commits with audits, projects or
buildables, enabled Herald rules on commits, messages naming auditors,
mentioning users or objects (but the revision they close), reverting or
depending on objects, revisions found by commit hash, patches too large
or slow for the `metamta.diffusion.*` limits, Mercurial,
repositories served by a cluster and working copies this host doesn't
have.

`PhabricatorRepositoryIdentityChangeWorker`, which address and user
changes queue, resolves again the repository identities related to the
users (`relatedPHIDs`, older tasks' `userPHID`) or with the addresses
(`emailAddresses`), as the message parser resolves them
(`crates/apps/diffusion/src/import/identity.rs`). Its scenarios are
`parity/workers/PhabricatorRepositoryIdentityChangeWorker.json`.
`FileDeletionWorker`, which deleting a file queues, destroys it as
`PhabricatorDestructionEngine` does (`bins/phab-worker/src/destruction.rs`):
the `system_destructionlog` row (`F<id>`, the first row of the engine the
root of the later ones), the file's row, its data when no other file uses
the same storage (the `file_storageblob` row, or the file under
`storage.local-disk.path`), then the extensions: its edges and their
inverses, flags, notifications, search index version, mail properties,
file name ngrams, and its transactions with their comments (each with its
log row). A missing file or task data without `objectPHID` fails for good,
as in PHP. Left to PHP, before the lease: files with transforms (either
side), other storage engines (chunks, S3), local disk storage this host
doesn't have, objects with queued tasks, passwords or Herald transcripts
(their extensions destroy more objects or archive tasks), and edges whose
type's inverse isn't known. File attachments (`file_attachment`) stay, as
in PHP. Its scenarios are `parity/workers/FileDeletionWorker.json`.

`PhabricatorWorkerBulkJobCreateWorker` and
`PhabricatorWorkerBulkJobTaskWorker` (bulk edits) stay with PHP: the task
worker applies a job's edit engine transactions to arbitrary objects with
the job author's policies (`PhabricatorEditEngineBulkJobType`), through
each object's editor, which Rust has for revisions and a few objects only,
and the create worker updates the job through
`PhabricatorWorkerBulkJobEditor`'s transactions; porting the create step
alone would only queue tasks for PHP.

`DiffusionUpdateObjectAfterCommitWorker` fails the tasks PHP fails for
good (no commit or object PHID, a commit or a revision which doesn't
load); closing the revision is left to PHP, as it needs the commit's
diff (`newDiffFromCommit()`, `diffusion.rawdiffquery`), the comparison
with the active diff, the landing warnings and a close-by-commit edit
which the Rust editor doesn't make yet (the handler's header lists each
step), and so are objects other than revisions. The scenarios to compare
once it is ported are `parity/workers/update-after-commit.json`
(`worker-parity.py parity/workers/update-after-commit.json`).

`RevisionMergeConflictWorker` (Mozilla's merge conflict detection,
`crates/apps/diffusion/src/merge_check`) checks whether a revision's
active diff, on top of the open revisions below it, merges into the
default branch of its Git repository, with PHP's Git commands in the
working copy (a temporary index and object directory, `git apply
--cached`, `git merge-tree --write-tree --merge-base`), and stores the
verdict, its reason and what it was checked against in the merge conflict
field's `differential_customfieldstorage` row, which
`phab_app_differential::merge_conflict` reads. A stored verdict for the
same diff, stack and branch tip is kept. Left to PHP, before the lease: a
working copy this host doesn't have, and stacks with binary changes,
multicopies or hunks Rust can't read. A database error during the check
fails the task (PHP stores an `unknown` verdict). Its scenarios are
`parity/workers/RevisionMergeConflictWorker.json`, against R2's working
copy.

`ReviewHelperAutoRequestWorker` asks Review Helper (`reviewhelper.url`) to
review a revision on its author's behalf, with PHP's request
(`ReviewHelperService::requestReview()`: the JSON payload, the bearer key,
the `Origin`), sent with `reqwest` (`bins/phab-worker/src/http.rs`; tests
give the handler a client of their own). It writes no row: whatever the
service answers is logged and the task succeeds. Left to PHP: revisions
without diffs, a `phabricator.timezone` other than UTC, unusual option
values and installs without `phabricator.base-uri`. Its scenarios,
`parity/workers/ReviewHelperAutoRequestWorker.json`, point both sides at
the `fake-http` service (`rust/docker/fake-http`, started with
`docker compose -f docker-compose.yml -f rust/docker-compose.rust.yml up -d
fake-http`), whose recorded requests `worker-parity.py --fake-http
phabricator-fake-http-1` compares.

`HeraldWebhookWorker` sends Herald's webhook requests: the
`PhutilJSON` payload signed with the webhook's HMAC key, to the address
`requireSafeRemoteURIForFetch()` resolves (`security.outbound-blacklist`),
under PHP's `webhook(<phid>)` lock, after the error backoff check (10
failures in 5 minutes: a yield), and records the outcome on the
`herald_webhookrequest` row as PHP does (`sent`; `failed`, for good, or
kept `queued` and retried for `forever` requests; hook errors: silent,
disabled, URI, object). Requests about objects other than revisions,
commits and webhooks, and `daemon.lock-log`, are left to PHP. Its
scenarios are `parity/workers/HeraldWebhookWorker.json`, against
`fake-http` like Review Helper's.

`diffusion.commit.edit` (`crates/apps/diffusion/src/commit_edit.rs`)
applies comments, audit actions, auditors, subscribers and projects to Git
commits as `PhabricatorAuditEditor` does and queues the publish task,
whose mail and feed PHP sends (`phab-worker` declines commits). Herald
doesn't run on these edits in PHP either. `parity/writes/commit-edit.json`
has its scenarios, run as alice.

`phab-worker repository discover|refs|update <repository>` is
`bin/repository`'s workflow for one Git repository (what
`PhabricatorRepositoryPullLocalDaemon` runs): it takes PHP's repository
locks and writes PHP's rows, or exits 3 before writing when something is
not ported. The pull (`crates/apps/diffusion/src/import/pull.rs`) creates
a missing working copy (`git init --bare`, in a parent directory it creates
too), follows the fetch rules (`fetch-rules`, fetched as `+X:X`), and
reaches remotes as `getRemoteCommandFuture()` does
(`crates/apps/diffusion/src/import/remote.rs`): local paths and `file://`,
`http://`, `https://` (without credentials: repository credentials went
with Passphrase in Bug 2077950) and `git://`, the process environment passed through as PHP's daemons do,
each command killed after the repository's copy time limit
(`limit.copy`, 15 minutes). It writes the `init` and `fetch` status
messages PHP writes; when Git fails, their text is what Git printed (PHP's
quotes its `CommandException`, command line included). PHP doesn't check
`security.outbound-blacklist` for remotes, and neither does Rust. Branch
filters (`track-only`, `autoclose-only`) may use `regexp(...)`, matched
with PCRE2 as `preg_match()` does. Left to PHP (exit 3): SSH remotes,
URIs with a query, credentials or a form `PhutilURI` would print
differently, mirrors, broken working copies (PHP destroys and creates them again),
Mozilla's `diffusion.shallow-repos`, cluster repositories, expressions
with the `u`, `A` or `D` modifiers or which don't compile, and
Mercurial.

`phab-worker pull-daemon [--no-discovery] [--not <repository>]...
[<repository>...]` (`bins/phab-worker/src/pull_daemon.rs`) replaces phd's
`PhabricatorRepositoryPullLocalDaemon`: the same repositories (tracked,
named or not excluded, not served by a cluster), the same schedule
(`diffusion.looksoon`'s `needs-update` messages at once, each seen once;
else `loadUpdateInterval()`: 15 seconds per failure in a row, 15 while
importing, then from the age of the last commit, up to 6 hours), at most 4
updates at once, each `phab-worker repository update -- <monogram>` in a
process of its own killed after 15 minutes (4 hours while importing). An
update left to PHP (exit 3) is logged (`Update of repository "..." left to
PHP: ...`) and tried again after the interval, so PHP's daemon must keep
those repositories. SIGTERM stops it from starting updates and it exits
once the running ones end; a second SIGTERM kills them. On a cluster device
(`conf/keys/device.id`) it exits 3. It logs JSON to stdout like the task
worker. To move repositories from phd to it, run it with the repositories
which update in Rust, and PHP's daemon without them:

```sh
phab-worker pull-daemon R2 R3
./bin/phd launch repositorypulllocal -- --not R2 --not R3
```

Both must never update the same repositories: running both on one is safe
(each update takes PHP's `repo.pull`, `repo.look` and `repo.ref` MySQL
locks, `GET_LOCK()` on the same names, so the second one prints "Another
process is currently updating..." and skips), but does the work twice and
their schedules fight.

`phab-worker trigger-daemon [--once]` (`bins/phab-worker/src/trigger_daemon.rs`)
replaces phd's `PhabricatorTriggerDaemon`, with its loop: it takes PHP's
`trigger` lock (`GET_LOCK()` on PHP's name, waiting 5 seconds; another
daemon holding it is an error, exit 1, as PHP's daemon throws and exits),
schedules the triggers updated since the `trigger.cursor` counter, runs the
due events (100 at most), releases the lock, then collects garbage until the
next event (3 minutes at most: one batch of one collector at a time, a cycle
of every collector at start and every 4 hours) and checks Calendar's
reminders under PHP's `calendar.notify` lock; then it sleeps. Ported: the
metronomic, one-time, never and daily routine clocks, and the schedule task
action (Calendar's imports use it), whose task data carries the epochs as
the strings PHP reads; triggers PHP's query skips (classes it doesn't have,
properties its type checks reject) are skipped. It exits 3 before writing
(`left to PHP: ...` in its JSON log) on the subscription clock, the log
action, task options PHP rejects or `delayUntil`, Calendar reminders to
send (Calendar installed, a prototype, and an attended event in the
window), and `daemon.lock-log` (PHP logs its locks): then run PHP's
trigger daemon instead. `--once` runs one iteration.

The garbage collectors (`bins/phab-worker/src/gc.rs`) are PHP's 25, in
PHP's order, with PHP's SQL, batch sizes (100, 5000 for the parse cache),
default retentions and `phd.garbage-collection` policies (`bin/garbage
set-policy`; null or 0 keeps forever), each run under PHP's
`gc(collector=<key>)` lock (5 seconds, else skipped as PHP skips it). The
ones which destroy objects go through the destruction engine above: expired
files (`files.ttl`), sent mail older than 90 days (`metamta.sent`, with its
recipient edges; mail with attachments is left to PHP) and expired external
file requests with their files (`files.externalttl`); as PHP's, one engine
serves a whole batch, so its first log row is the root of the batch's. A
batch with an object Rust can't destroy is left to PHP before anything is
written: the daemon logs `garbage collection left to PHP` and moves on to
the next collector until the next cycle; `bin/garbage collect --collector
<key>` collects it. `phab-worker garbage collect --collector <key>` is
`bin/garbage collect`: it runs one collector until it finds no more
garbage, with the same messages, and exits 3 when a batch is left to PHP.

To compare the collectors with PHP's on the dev stack (the Rust image
rebuilt with this `phab-worker`), from the repository root:

```sh
rust/scripts/worker-parity.py rust/parity/workers/garbage-collectors.json
rust/scripts/worker-parity.py rust/parity/workers/FileDeletionWorker.json
```

Each garbage scenario adds old and fresh rows, runs `bin/garbage collect
--collector <key>` in the PHP container and `phab-worker garbage collect
--collector <key>` in the Rust one from the same snapshot, and compares the
rows each removed or changed (the destruction log's epochs are the current
time, masked). One collector by hand, without the comparison (this writes
to the dev database):

```sh
docker exec phabricator-phabricator-1 /app/phabricator/bin/garbage collect --collector files.ttl
docker exec phabricator-phab-rust-1 phab-worker garbage collect --collector files.ttl
```

The trigger daemon's phases take the locks PHP's take, so running both
daemons is safe (they alternate), but pointless: run one. Mozilla's
install has no triggers (only Calendar's imports create them, and Calendar
is a prototype, off unless `phabricator.show-prototypes`).

### Replacing `phd`

`phd start` launches three daemons; their Rust counterparts:

| phd daemon | Rust | What stays with PHP |
|---|---|---|
| `PhabricatorTaskmasterDaemon` (`phd.taskmasters`, 4) | `phab-worker` (`PHAB_WORKER_TASKMASTERS`) | the task classes not ported (`FeedPublisherHTTPWorker`, `PhabricatorAuthInviteWorker`, `PhabricatorRebuildIndexesWorker`, `PhabricatorCalendarImportReloadWorker`, the bulk job workers, the Mercurial parsers) and the tasks the ported classes decline |
| `PhabricatorRepositoryPullLocalDaemon` | `phab-worker pull-daemon <repositories>` | the repositories whose updates exit 3 |
| `PhabricatorTriggerDaemon` | `phab-worker trigger-daemon` | everything, while it exits 3 (see above) |

PHP's taskmasters are still needed for the classes and tasks Rust leaves:
launch them alone, without the pull and trigger daemons, with `./bin/phd
launch 4 PhabricatorTaskmasterDaemon` and `./bin/phd launch
PhabricatorRepositoryPullLocalDaemon -- --not <repositories Rust pulls>`.
Never run `phd start` or `phd restart` while `phab-worker` runs: they free
every active lease (`UPDATE worker_activetask SET leaseExpires =
UNIX_TIMESTAMP()`), so PHP's taskmasters would run the tasks `phab-worker`
is running. What keeps the two from overlapping: `phab-worker` leases only
its classes with PHP's lease query (a leased task is never leased again
before it expires); the pull daemons take PHP's `repo.pull`, `repo.look`
and `repo.ref` locks per repository; the trigger daemons take `trigger`
(scheduling and execution), `gc(collector=<key>)` (each collector) and
`calendar.notify`. Neither Rust daemon writes `daemon_log` rows, so the
Daemons application (`/daemon/`) doesn't list them; follow their JSON logs.

`phab-cli` (`bins/phab-cli`) replaces the `bin/` workflows the port
keeps, with the configuration of `PHAB_CONFIG_DIR`:

```sh
phab-cli config get <key>                     # bin/config get: local.json and the database, as JSON
phab-cli config set [--database] <key> <value>  # or --stdin; local.json, or config_entry
phab-cli config delete [--database] <key>
phab-cli config list
phab-cli repository discover|refs|update <repository>  # phab-worker repository
phab-cli worker execute --id <task>           # bin/worker execute, for phab-worker's classes
phab-cli storage status                       # bin/storage status, read-only
```

`config set` checks values as `bin/config` does and rewrites `local.json`
in `PhutilJSON`'s format; types whose checks are PHP code of their own
(`custom:*`, `cluster.mailers` and the other JSON types of applications,
the Review Helper options) exit 3 before writing, as do task classes
`phab-worker` doesn't run and the `bin/` workflows not listed. Usage
errors exit 77, like `bin/`.

The option, application, Conduit method and schema patch catalogs the
pages and `phab-cli` read instead of PHP's classes
(`crates/apps/config/options.json`, `crates/phab-web/catalog/*.json`,
`bins/phab-cli/patches.json`) come from `scripts/generate-catalogs.php`,
run in the PHP container: regenerate them when PHP's options, applications,
methods or patches change. `generate-catalogs.php conduitdocs` renders
the Conduit console's documentation pages (`catalog/conduitdocs.json`)
with the install's custom fields, subtypes, applications and Spaces,
which it records: the console leaves the pages to PHP when they differ,
so regenerate it on the install when they change.

`phab-worker --once [--id N]` leases and runs one task, prints the outcome
as JSON and exits (3 when the task was left to PHP).
`rust/scripts/worker-parity.py` compares its rows with PHP's
`bin/worker execute --id` on the dev stack (`--feed N`, `--metamta N` and
`--publish N` requeue the newest stories, mails and revision publish
tasks; `--search N` indexes the newest revisions, users and projects, as
queued, forced and from scratch; `--harbormaster` sends messages to builds
1 and 2 and buildables B1 and B2 and runs their build and target workers;
`--update-after-commit` queues `DiffusionUpdateObjectAfterCommitWorker`
tasks; `--repository 3` runs the import pipeline of R3, and
`--repository-remote <URI>` adds its updates from that remote, to an
existing and to a missing working copy; scenario files
such as `parity/workers/RevisionMergeConflictWorker.json` queue tasks of
their own; those with a `"tool"` run a `bin/` workflow instead, like
`parity/workers/garbage-collectors.json`, which compares one full pass of
each garbage collector, `bin/garbage collect --collector <key>` against
`phab-worker garbage collect --collector <key>`, after adding old and fresh
rows for it).

## Checking a deployment

- `GET /status` on the service: 200 with `"database": "ok"` and the list of
  ported methods; 503 if MySQL is unreachable (the error itself is only
  in the log).
- `/__heartbeat__` is rewritten to `/api/conduit.ping`, which is routed to
  Rust: it checks the Rust path when the service is up, and PHP when it's
  down (nginx falls back on 502/504).
- The `X-Phab-Fallback` response header says why Rust handed a request to
  PHP (`421`).

## Rolling back

Rolling back is a config change, no rebuild needed:

- One method or page: remove it from `rust/nginx/*.conf`, reload nginx.
- A method serving bad answers: put it back in `PHAB_SHADOW_METHODS`.
- Everything: remove the files from `/app/nginx/rust/` (or stop mounting
  them) and reload nginx. Stopping the service also works: nginx falls
  back to PHP on 502/504, but every request then waits for the 2 s
  connect timeout first.

## Production

There is no automated production deployment yet. `.github/workflows/build-and-push.yaml`
builds and pushes only the PHP image (`phabricator`); nothing builds or
pushes `rust/Dockerfile`, and the PHP image doesn't ship `rust/nginx/`.
Deploying to production needs, first:

1. A CI job that builds and pushes the Rust image.
2. A way to put `rust/nginx/*.conf` at `/app/nginx/rust/` in the nginx
   container, with `proxy.inc` pointing at the platform's resolver and
   service.
3. The service deployed next to PHP, with access to the same configuration
   and MySQL.

Do these only when the user asks, and start with every ported method in
`PHAB_SHADOW_METHODS`. The policy code (`crates/phab-policy`) is a security
boundary: changes to it need a dedicated review before they deploy.
