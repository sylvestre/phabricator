#!/bin/bash
# Creates or destroys a copy of the development stack for the write parity
# scripts (`write-parity.py`, `web-write-parity.py`, `worker-parity.py`,
# `shadow-replay.py`), so they don't run on the shared stack and several
# can run at once.
#
#   rust/scripts/parity-copy.sh dump <file.sql>
#   rust/scripts/parity-copy.sh create <prefix> [--dump <file.sql>] [--port <port>] [--no-build]
#   rust/scripts/parity-copy.sh deploy <prefix> [--no-build]
#   rust/scripts/parity-copy.sh env <prefix>
#   rust/scripts/parity-copy.sh destroy <prefix>
#
# `dump` dumps the shared development database (`phabricator-phabdb-1`),
# once no parity script runs on the shared stack, so several copies can
# start from the same data. `create` makes the copy `<prefix>` (like
# `fab30`), as the agents of 2026-12-13 to 2026-12-16 did by hand:
#
# - `<prefix>-db`: MySQL 5.7 with the stack's configuration, its datadir on
#   a tmpfs and its durability off (nothing is synced to disk), loaded from
#   the dump (`--dump`, or a new one);
# - `<prefix>-php`: PHP from the `phabricator-phabricator` image, on copies
#   of the stack's app and repository volumes (`<prefix>_app`,
#   `<prefix>_repo`);
# - `<prefix>-rust`: the Rust service built from this worktree (`cargo build
#   --release`, through sccache; `--no-build` uses the last build), as uid
#   10001, from `/tmp/parity-<prefix>/bin`, with Rust login on
#   (`PHAB_RUST_LOGIN=1`, so the login corpora compare Rust's);
# - `<prefix>-nginx` with this worktree's `rust/nginx`, `<prefix>-fake-http`
#   and `<prefix>-fake-bmo`, and `<prefix>-proxy`, the tinyproxy the scripts
#   reach the stack through, on 127.0.0.1:<port> (1100 + the prefix's
#   number by default: 1130 for `fab30`; when that port is taken by another
#   program, 2100 + the number, then 3100 + …, the first one free).
#
# With `PARITY_COPY_ROOT` set (for example /home/you/parity-copies), the
# copy's files (binaries, env.sh, a dump it takes) live in
# `$PARITY_COPY_ROOT/parity-<prefix>` and `/tmp/parity-<prefix>` is a link
# to it, so a full /tmp (a RAM tmpfs on some hosts) doesn't stop copies.
#
# It then writes `/tmp/parity-<prefix>/env.sh` and prints it: the
# `PHAB_COMPARE_*` variables which point the parity scripts at the copy, and
# admin's and alice's API tokens and fresh web sessions
# (`PARITY_ADMIN_TOKEN`, `PARITY_ALICE_TOKEN`, `PARITY_ADMIN_PHSID`,
# `PARITY_ALICE_PHSID`):
#
#   eval "$(rust/scripts/parity-copy.sh create fab30)"
#
# `deploy` rebuilds the Rust service and restarts it on the copy; `env`
# prints the variables again; `destroy` removes the containers, volumes,
# network and temporary directory the copy made. A copy is lost when its
# database container stops (its datadir is a tmpfs): destroy it and create
# it again.
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
RUST=$(dirname "$HERE")
TOP=$(dirname "$RUST")
SHARED_DB=phabricator-phabdb-1
MYSQL="mysql -uroot -ppassword"

die() { echo "parity-copy: $*" >&2; exit 1; }
log() { echo "parity-copy: $*" >&2; }

check_prefix() {
  [[ "$1" =~ ^[a-z][a-z0-9]*$ ]] || die "bad prefix: $1"
  [[ "$1" != phabricator* ]] || die "the prefix can't be the shared stack's"
}

# The parity scripts running on the shared stack: those without
# PHAB_COMPARE_DB, or with the shared database.
shared_runs() {
  local pid db
  for pid in $(pgrep -f 'python[0-9.]* .*(write-parity|worker-parity|shadow-replay)\.py' || true); do
    # Only python itself: a shell whose command line names a parity
    # script (like the one running this) is not a run.
    case $(cat "/proc/$pid/comm" 2>/dev/null) in
      python*) ;;
      *) continue ;;
    esac
    db=$(tr '\0' '\n' < "/proc/$pid/environ" 2>/dev/null \
      | sed -n 's/^PHAB_COMPARE_DB=//p')
    if [ -z "$db" ] || [ "$db" = "$SHARED_DB" ]; then
      echo "$pid"
    fi
  done
}

dump() {
  local file=$1 waited=0
  while [ -n "$(shared_runs)" ]; do
    [ $waited = 1 ] || log "waiting for the parity runs on the shared stack to finish: $(shared_runs | tr '\n' ' ')"
    waited=1
    sleep 10
  done
  local dbs
  dbs=$(docker exec "$SHARED_DB" sh -c \
    "$MYSQL -N -e 'SHOW DATABASES LIKE \"phabricator%\"' 2>/dev/null" | tr '\n' ' ')
  log "dumping the shared database to $file"
  docker exec "$SHARED_DB" sh -c "mysqldump -uroot -ppassword --default-character-set=utf8mb4 --single-transaction \
    --routines --events --databases $dbs 2>/dev/null" > "$file.part"
  tail -1 "$file.part" | grep -q 'Dump completed' || die "the dump of $file is incomplete"
  mv "$file.part" "$file"
}

build() {
  log "building the Rust service"
  (cd "$RUST" && RUSTC_WRAPPER=${RUSTC_WRAPPER-sccache} CARGO_INCREMENTAL=0 \
    SCCACHE_CACHE_SIZE=${SCCACHE_CACHE_SIZE-40G} CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS-4} \
    cargo build --release -p phab-server -p phab-worker >&2)
}

install_binaries() {
  local dir=$1
  mkdir -p "$dir/bin"
  for bin in phab-server phab-worker; do
    [ -x "$RUST/target/release/$bin" ] || die "no $RUST/target/release/$bin: build it first"
    cp "$RUST/target/release/$bin" "$dir/bin/$bin.new"
    mv "$dir/bin/$bin.new" "$dir/bin/$bin"
  done
  chmod 755 "$dir" "$dir/bin"
}

wait_for() {
  local what=$1; shift
  for _ in $(seq 1 120); do
    if "$@" >/dev/null 2>&1; then return 0; fi
    sleep 1
  done
  die "$what didn't start"
}

shadow_methods() {
  sed -n 's/.*PHAB_SHADOW_METHODS=\${PHAB_SHADOW_METHODS:-\(.*\)}$/\1/p' \
    "$RUST/docker-compose.rust.yml"
}

# Mints a web session for each user named on the command line, as the end
# of `seed-dev-stack.php` does.
MINT='<?php
require_once "/app/phabricator/scripts/init/init-script.php";
foreach (array_slice($argv, 1) as $name) {
  $user = id(new PhabricatorPeopleQuery())
    ->setViewer(PhabricatorUser::getOmnipotentUser())
    ->withUsernames(array($name))
    ->executeOne();
  echo $name."\t".id(new PhabricatorAuthSessionEngine())
    ->establishSession(PhabricatorAuthSession::TYPE_WEB, $user->getPHID(), false)."\n";
}'

api_token() {
  docker exec "$1-db" sh -c "$MYSQL -N -e \"SELECT t.token FROM \
    phabricator_conduit.conduit_token t JOIN phabricator_user.user u \
    ON u.phid = t.objectPHID WHERE u.userName = '$2' AND t.tokenType = 'api' \
    AND t.expires IS NULL ORDER BY t.id LIMIT 1\" 2>/dev/null"
}

write_env() {
  local p=$1 dir=/tmp/parity-$1 port
  port=$(cat "$dir/port")
  local admin_token alice_token sessions
  admin_token=$(api_token "$p" admin)
  alice_token=$(api_token "$p" alice)
  [ -n "$admin_token" ] && [ -n "$alice_token" ] || die "no API token for admin or alice"
  sessions=$(echo "$MINT" | docker exec -i "$p-php" sh -c \
    'cat > /tmp/parity-mint.php && php /tmp/parity-mint.php admin alice')
  cat > "$dir/env.sh" <<EOF
export PHAB_COMPARE_PROXY=http://127.0.0.1:$port
export PHAB_COMPARE_DB=$p-db
export PHAB_COMPARE_PHP=$p-php
export PHAB_COMPARE_NGINX=$p-nginx
export PHAB_COMPARE_RUST=$p-rust
export PARITY_COPY=$p
export PARITY_ADMIN_TOKEN=$admin_token
export PARITY_ALICE_TOKEN=$alice_token
export PARITY_ADMIN_PHSID=$(echo "$sessions" | awk '$1 == "admin" {print $2}')
export PARITY_ALICE_PHSID=$(echo "$sessions" | awk '$1 == "alice" {print $2}')
EOF
  grep -q 'PHSID=[a-z0-9]\{40\}$' "$dir/env.sh" || die "no web sessions: $sessions"
  cat "$dir/env.sh"
}

# The shared stack's PHP URI (`PHABRICATOR_URI` or `PHABRICATOR_CDN_URI`):
# its entrypoint wrote them into the `local.json` the copy starts from. The
# copy's PHP gets the same, or its entrypoint would rewrite `local.json` while
# the Rust service reads the old one, and their pages would name two hosts
# (`phab-rust-1.tail153c3.ts.net` with the tailscale overlay, otherwise
# `phabricator.test`).
shared_uri() {
  docker inspect phabricator-phabricator-1 --format '{{range .Config.Env}}{{println .}}{{end}}' \
    2>/dev/null | sed -n "s/^$1=//p" | grep . || echo http://phabricator.test/
}

# Whether something listens on 127.0.0.1:<port> (or on every address).
port_in_use() {
  ss -Hltn "sport = :$1" 2>/dev/null | grep -q .
}

create() {
  local p=$1; shift
  local dump_file="" port="" build=1
  while [ $# -gt 0 ]; do
    case $1 in
      --dump) dump_file=$2; shift 2;;
      --port) port=$2; shift 2;;
      --no-build) build=0; shift;;
      *) die "unknown option $1";;
    esac
  done
  local dir=/tmp/parity-$p net=${p}_net
  if [ -z "$port" ]; then
    [[ "$p" =~ ([0-9]+)$ ]] || die "give --port: the prefix has no number"
    local n=$((10#${BASH_REMATCH[1]})) base
    for base in 1100 2100 3100 4100 5100; do
      port=$((base + n))
      port_in_use "$port" || break
      echo "parity-copy: port $port is taken, trying the next" >&2
    done
  fi
  ! port_in_use "$port" || die "port $port is taken: give --port"
  if docker ps -a --format '{{.Names}}' | grep -q "^$p-"; then
    die "containers $p-* exist: destroy the copy first"
  fi
  if [ -n "${PARITY_COPY_ROOT-}" ]; then
    # /tmp stays the copy's address (env.sh, scripts), its files live on
    # another disk: cebu's /tmp is a RAM tmpfs other work can fill.
    [[ "$PARITY_COPY_ROOT" == /* ]] || die "PARITY_COPY_ROOT must be absolute"
    [ ! -e "$dir" ] && [ ! -L "$dir" ] || die "$dir exists: destroy the copy first"
    mkdir -p "$PARITY_COPY_ROOT/parity-$p"
    ln -s "$PARITY_COPY_ROOT/parity-$p" "$dir"
  else
    mkdir -p "$dir"
  fi
  echo "$port" > "$dir/port"
  [ $build = 0 ] || build
  install_binaries "$dir"
  if [ -z "$dump_file" ]; then
    dump_file=$dir/dump.sql
    dump "$dump_file"
  fi
  [ -s "$dump_file" ] || die "no dump $dump_file"

  log "creating $p"
  docker network create "$net" >/dev/null
  for volume in app repo; do
    docker volume create "${p}_$volume" >/dev/null
    docker run --rm -v "phabricator_phabricator-$volume:/from:ro" \
      -v "${p}_$volume:/to" alpine sh -c 'cp -a /from/. /to/'
  done

  # Durability off: a copy lives as long as its container. The table
  # caches hold every table, so `information_schema.tables` keeps their
  # UPDATE_TIME (the parity scripts' quick snapshots rely on it).
  docker run -d --name "$p-db" --network "$net" --network-alias phabdb \
    --tmpfs /var/lib/mysql:rw,size=3g \
    -v "$TOP/docker/phabricator/mysql:/etc/mysql/conf.d:ro" \
    -e MYSQL_ROOT_PASSWORD=password mysql:5.7 mysqld \
    --innodb-flush-log-at-trx-commit=0 --sync-binlog=0 --innodb-doublewrite=0 \
    --skip-log-bin --innodb-buffer-pool-size=1G --innodb-flush-method=nosync \
    --table-definition-cache=4000 --table-open-cache=4000 >/dev/null
  # The entrypoint starts a temporary server first: wait for the real one.
  wait_for "MySQL" sh -c "docker logs $p-db 2>&1 | grep -q 'MySQL init process done' \
    && docker exec $p-db $MYSQL -e 'SELECT 1'"
  log "loading $dump_file"
  docker exec -i "$p-db" sh -c "$MYSQL 2>/dev/null" < "$dump_file"

  docker run -d --name "$p-php" --entrypoint /app/entrypoint.sh --user app \
    --network "$net" --network-alias phabricator \
    -v "${p}_app:/app" -v "${p}_repo:/var/repo" \
    -e MYSQL_PORT=3306 -e MYSQL_HOST=phabdb -e MYSQL_USER=root -e MYSQL_PASS=password \
    -e BUGZILLA_AUTOMATION_API_KEY=8G4ly8JkxbypZgh5XrdiHWExVEjPq5S3HvMBll1K \
    -e BUGZILLA_AUTOMATION_USER=phab-bot@bmo.tld \
    -e "PHABRICATOR_URI=$(shared_uri PHABRICATOR_URI)" \
    -e "PHABRICATOR_CDN_URI=$(shared_uri PHABRICATOR_CDN_URI)" \
    -e BUGZILLA_URL=http://bmo.test -e RISK_ANALYSIS_VERSION=v0.6.0 \
    -e REPOSITORY_LOCAL_PATH=/repo -e TMPDIR=/tmp \
    -e COMPOSER_VENDOR_DIR=/app/phabricator/externals/extensions \
    phabricator-phabricator dev_start >/dev/null
  docker run -d --name "$p-fake-http" --network "$net" \
    --network-alias fake-http --network-alias fake-http.test \
    -v "$RUST/docker/fake-http:/srv/fake-http:ro" \
    python:3.12-alpine python -u /srv/fake-http/server.py >/dev/null
  docker run -d --name "$p-fake-bmo" --network "$net" \
    --network-alias fake-bmo --network-alias bmo.test \
    -v "$RUST/docker/fake-bmo:/srv/fake-bmo:ro" \
    python:3.12-alpine python -u /srv/fake-bmo/server.py >/dev/null
  run_rust "$p"
  docker run -d --name "$p-nginx" --network "$net" --network-alias phabricator.test \
    -v "${p}_app:/app" -v "$RUST/nginx:/app/nginx/rust:ro" \
    -v "$TOP/docker/phabricator/site.conf:/etc/nginx/conf.d/default.conf:ro" \
    nginx:alpine >/dev/null
  docker run -d --name "$p-proxy" --network "$net" -p "127.0.0.1:$port:1090" \
    phabricator-tinyproxy -d -c /tinyproxy.conf >/dev/null

  wait_for "PHP" sh -c "curl -sf -o /dev/null -H 'X-Phab-Skip-Rust: 1' \
    -x http://127.0.0.1:$port http://phabricator.test/auth/start/"
  wait_for "the Rust service" docker exec "$p-nginx" wget -qO /dev/null \
    http://phab-rust:8080/status
  write_env "$p"
}

run_rust() {
  local p=$1 dir=/tmp/parity-$1 net=${1}_net
  docker run -d --name "$p-rust" --network "$net" --network-alias phab-rust --user 10001 \
    -v "${p}_app:/app:ro" -v "${p}_repo:/var/repo:ro" -v "$dir/bin:/opt/fab:ro" \
    -e PHAB_CONFIG_DIR=/app/phabricator/conf/local -e RUST_LOG=info \
    -e "PHAB_SHADOW_METHODS=$(shadow_methods)" \
    -e PHAB_PHP_URL=http://phabricator.test -e 'PHAB_MIME_COMMAND=file --brief --mime' \
    -e GIT_CONFIG_COUNT=1 -e GIT_CONFIG_KEY_0=safe.directory -e 'GIT_CONFIG_VALUE_0=*' \
    -e PHAB_SEARCHFOX_TREES=mozilla-central=mozilla-central \
    -e PHAB_LISTEN=0.0.0.0:8080 -e 'PHAB_DIFF_COMMAND=busybox diff' \
    -e PHAB_PYGMENTS_COMMAND=/usr/local/bin/pygmentize -e PHAB_RUST_LOGIN=1 \
    phabricator-phab-rust /opt/fab/phab-server >/dev/null
}

deploy() {
  local p=$1 build=1
  [ "${2-}" = --no-build ] && build=0
  [ -f "/tmp/parity-$p/port" ] || die "no copy $p"
  [ $build = 0 ] || build
  docker rm -f "$p-rust" >/dev/null
  install_binaries "/tmp/parity-$p"
  # A new container, so changes of its environment apply too.
  run_rust "$p"
  wait_for "the Rust service" docker exec "$p-nginx" wget -qO /dev/null \
    http://phab-rust:8080/status
  log "deployed $(cd "$RUST" && git rev-parse --short HEAD) to $p"
}

destroy() {
  local p=$1
  docker rm -f -v "$p-db" "$p-php" "$p-nginx" "$p-rust" "$p-proxy" \
    "$p-fake-http" "$p-fake-bmo" >/dev/null 2>&1 || true
  docker volume rm "${p}_app" "${p}_repo" >/dev/null 2>&1 || true
  docker network rm "${p}_net" >/dev/null 2>&1 || true
  if [ -L "/tmp/parity-$p" ]; then
    # Only a directory this script made: named for the copy, owned by us,
    # and under PARITY_COPY_ROOT when that is set.
    local target
    target=$(readlink -f "/tmp/parity-$p" || true)
    if [ -n "$target" ] && [ -d "$target" ] && [ "$(basename "$target")" = "parity-$p" ] \
      && [ -O "$target" ] \
      && { [ -z "${PARITY_COPY_ROOT-}" ] \
           || [ "$(dirname "$target")" = "$(readlink -f "$PARITY_COPY_ROOT")" ]; }; then
      rm -rf "$target"
    else
      echo "parity-copy: not deleting ${target:-the target} of /tmp/parity-$p" >&2
    fi
    rm -f "/tmp/parity-$p"
  else
    rm -rf "/tmp/parity-$p"
  fi
  log "destroyed $p"
}

[ $# -ge 2 ] || { sed -n '2,/^set -euo/p' "$0" | sed '$d; s/^# \{0,1\}//'; exit 2; }
command=$1; shift
case $command in
  dump) dump "$1";;
  create) check_prefix "$1"; create "$@";;
  deploy) check_prefix "$1"; deploy "$@";;
  env) check_prefix "$1"; cat "/tmp/parity-$1/env.sh";;
  destroy) check_prefix "$1"; destroy "$1";;
  *) die "unknown command $command";;
esac
