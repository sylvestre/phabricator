# Deploying the Rust service: quick guide

The one-page version, for whoever runs the deployment. [`AGENTS.md`](AGENTS.md)
has the details (every variable, the task workers, the rollout of each
method and page); [`TESTING.md`](TESTING.md) what must pass first.

## How it fits

`phab-server` runs next to PHP and uses PHP's own MySQL databases and
configuration: no copy, no migration. nginx sends it the Conduit methods and
pages listed in `rust/nginx/*.conf`. Everything else stays with PHP, and
anything Rust can't answer exactly it hands back to PHP (HTTP 421, before
writing anything). Without the nginx files, the service gets no traffic.

```
browser / moz-phab / Lando ──> nginx ──> PHP (php-fpm)          everything else
                                  └────> phab-server :8080      routes in rust/nginx/*.conf
                                              │
                               same MySQL, same conf/local/local.json
```

## 1. Check

From `rust/`, with a test MySQL (`eval "$(scripts/test-mysql.sh)"`):

```sh
cargo +nightly fmt --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
PHAB_TEST_REQUIRE_MYSQL=1 cargo test --workspace
scripts/test-nginx-routing.sh        # needs Docker
```

## 2. Build

```sh
docker build -t mozilla/phabricator-rust rust
```

The image (Debian trixie-slim, uid 10001) holds `phab-server` and
`phab-worker`, and listens on 8080. Keep BusyBox in it: changesets are
realigned with BusyBox `diff`, as in PHP's image. It also installs Pygments
2.19.2 (`/usr/local/bin/pygmentize`, `PHAB_PYGMENTS_COMMAND`), the version of
PHP's image (Alpine's `py3-pygments`): the pages Rust highlights (comparisons
of diffs, text files) run it as PHP does, and another version highlights
differently. Bump both images together.

## 3. Run phab-server

It needs, read-only, PHP's `conf/local/local.json` (the database credentials
come from there, then from the `config_entry` table, as in PHP), and network
access to MySQL.

```sh
docker run -d --name phab-rust \
  -v <php app dir>/phabricator/conf/local:/app/phabricator/conf/local:ro \
  -e PHAB_PHP_URL=https://<php internal url> \
  -e PHAB_SHADOW_METHODS=<methods, see step 5> \
  -e PHAB_MIME_COMMAND="file --brief --mime" \
  -e SENTRY_DSN=<dsn> -e RUST_LOG=info \
  mozilla/phabricator-rust
```

| Variable | Needed | Meaning |
|---|---|---|
| `PHAB_CONFIG_DIR` | set in the image | Where `local.json` is (`/app/phabricator/conf/local`) |
| `PHAB_PHP_URL` | yes | PHP's URL, for shadow mode and the forms of Rust pages |
| `PHAB_SHADOW_METHODS` | yes, at first | Methods PHP still answers; Rust only compares |
| `PHAB_MIME_COMMAND` | for commit import | How file types are detected |
| `PHAB_PYGMENTS_COMMAND` | set in the image | The `pygmentize` PHP's `PhutilPygmentsSyntaxHighlighter` runs (default `pygmentize`); a missing or failing one shows text unhighlighted, as PHP does |
| `SENTRY_DSN`, `RUST_LOG` | recommended | Error reporting, log level |
| `PHAB_RUST_LOGIN` | **no** | Rust's own login: off until its security review |

Repository working copies (`/var/repo`, read-only) are needed only for the
`diffusion.*` methods and pages.

## 4. Wire nginx

1. Put `rust/nginx/*.conf` and `rust/nginx/*.inc` at `/app/nginx/rust/` in
   the nginx container. PHP's `nginx/site.conf` already includes
   `/app/nginx/rust/*.conf`.
2. In `proxy.inc`, replace `127.0.0.11` (Docker's DNS) and `phab-rust:8080`
   with the platform's resolver and the service's address. Keep the
   variable in `proxy_pass`: with a literal name, nginx refuses to start
   when it doesn't resolve, which would take PHP down too.
3. `nginx -t && nginx -s reload`.

## 5. First deployment: compare only

Start with nothing answered by Rust:

- Put every method of the read location of `rust-routes.conf` (the first
  `location`) in `PHAB_SHADOW_METHODS`: PHP answers, Rust compares.
- Leave out the write location (the `location` after the "Write methods"
  comment): every write stays with PHP.
- The pages of `rust-web.conf` only go to Rust for people who set the
  `phab_ui=rust` cookie (`/rust-ui/on`); keep that to volunteers.
- Don't run `phab-worker` yet: PHP's `phd` keeps every task, every
  repository update, the triggers and the garbage collection.

Then move methods out of shadow mode, and writes into nginx, one at a time,
once they show no differences ([`AGENTS.md`](AGENTS.md), "Rolling out a
Conduit method").

## 5b. Repository updates: `phab-worker pull-daemon`

`phab-worker pull-daemon` replaces phd's pull daemon
(`PhabricatorRepositoryPullLocalDaemon`, `repositorypulllocal`), which
keeps the observed repositories' working copies up to date. Run it on the
host which has the working copies (`/var/repo`, read-write, owned by the
user it runs as), with the same `local.json`, `PHAB_MIME_COMMAND` set, and
Git installed:

```sh
docker run -d --name phab-pull \
  -v <php app dir>/phabricator/conf/local:/app/phabricator/conf/local:ro \
  -v /var/repo:/var/repo \
  -e PHAB_MIME_COMMAND="file --brief --mime" -e RUST_LOG=info \
  mozilla/phabricator-rust phab-worker pull-daemon R2 R3
```

Give it the repositories to update, and launch PHP's daemon without them
(`./bin/phd launch repositorypulllocal -- --not R2 --not R3`, or the same
`--not` arguments in phd's daemon configuration). A repository must be
updated by one of the two only: if both pick it, the repository locks
(MySQL `GET_LOCK()`, the same names in PHP and Rust) keep their updates
from overlapping, the second one skipping, but the work is done twice.
Updates Rust can't do (SSH remotes, mirrors...) exit 3
and show in its log as `left to PHP`: give those to PHP's daemon. Before
moving a repository, run `phab-worker repository update <repository>` once
by hand: exit 0 means Rust updates it.

To roll back, stop it (SIGTERM; it waits for the running updates) and
launch PHP's daemon without the `--not` arguments.

## 5c. Triggers and garbage collection: `phab-worker trigger-daemon`

`phab-worker trigger-daemon` replaces phd's trigger daemon
(`PhabricatorTriggerDaemon`): scheduled triggers, the garbage collectors
(`phd.garbage-collection`) and Calendar's reminders. It needs only the
configuration and MySQL:

```sh
docker run -d --name phab-trigger \
  -v <php app dir>/phabricator/conf/local:/app/phabricator/conf/local:ro \
  -e RUST_LOG=info mozilla/phabricator-rust phab-worker trigger-daemon
```

Run it instead of PHP's (`./bin/phd launch` the pull and task daemons
only, see below), never both: they take the same MySQL locks (`trigger`,
`gc(collector=...)`, `calendar.notify`), so they can't run a phase at
once, but each would do all the work. It exits 1 when another trigger
daemon holds the `trigger` lock, and 3 (`left to PHP` in its log) when it
meets something not ported (subscription or log triggers, Calendar
reminders to send, `daemon.lock-log` enabled): launch PHP's then
(`./bin/phd launch PhabricatorTriggerDaemon`). A garbage collection batch
it can't do (files in S3 or chunks, mail with attachments) is skipped with
a warning: collect those with PHP's `./bin/garbage collect --collector
<key>`, from cron for instance. Before switching, `phab-worker garbage
collect --collector <key>` runs one collector by hand, like `bin/garbage
collect`: exit 0 means Rust collects it.

To roll back, stop it (SIGTERM; it finishes the current iteration) and
`./bin/phd launch PhabricatorTriggerDaemon`.

## 5d. Without `phd start`

With the three Rust daemons, PHP's daemons are launched one by one:

```sh
./bin/phd launch 4 PhabricatorTaskmasterDaemon            # tasks Rust leaves
./bin/phd launch PhabricatorRepositoryPullLocalDaemon -- --not R2 --not R3
# and not PhabricatorTriggerDaemon: phab-worker trigger-daemon runs
```

PHP's taskmasters stay until every task class is ported ([`AGENTS.md`](AGENTS.md),
"Replacing `phd`", lists those left). Don't use `phd start` or `phd
restart` while `phab-worker` runs: they free every task lease, so PHP
would run the tasks Rust is running. `phd stop` stops PHP's daemons only.

## 6. Check it runs

- `GET /status` on the service: 200 with `"database": "ok"` (503 without
  MySQL), and per method how many shadowed calls matched or differed.
- `/__heartbeat__` goes through Rust when it is up, PHP when it is down.
- The `X-Phab-Fallback` response header says why Rust handed a request to
  PHP.

## 7. Roll back

No rebuild needed:

- One method or page: remove it from `rust/nginx/*.conf`, reload nginx.
- A method giving bad answers: put it back in `PHAB_SHADOW_METHODS`,
  restart the service.
- Everything: remove the files from `/app/nginx/rust/` and reload nginx.
  (Stopping the service works too, but each request then waits for the 2 s
  connect timeout before PHP answers.)

## Not there yet

- No CI job builds or pushes this image: `build-and-push.yaml` builds only
  the PHP one.
- The PHP image doesn't ship `rust/nginx/`: the deployment has to provide
  the files to nginx.
- The policy code (`crates/phab-policy`) decides who sees what: have it
  reviewed before the first production deployment.
