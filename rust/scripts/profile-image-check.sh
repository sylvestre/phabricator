#!/bin/bash
# Compares pages whose profile images PHP must compute (and caches on its
# first visit), on a parity copy: before each page, the `user_cache` row of
# the picture is deleted and `page-compare.py` asks Rust first
# (`PAGE_COMPARE_RUST_FIRST=1`), so Rust draws the page without the row.
#
#   source /tmp/parity-<prefix>/env.sh
#   rust/scripts/profile-image-check.sh
#
# Two cases: alice's own row gone (the menu's picture and her handles:
# PHP computes the value), and bob's picture a file which doesn't exist
# (PHP's default image), seen by alice. It changes bob's row in `user`:
# run it last, or on a copy of its own.
set -euo pipefail

: "${PHAB_COMPARE_DB:?source the env.sh of the copy first}"
: "${PARITY_ALICE_PHSID:?source the env.sh of the copy first}"
HERE=$(cd "$(dirname "$0")" && pwd)
LIST=$(mktemp)
trap 'rm -f "$LIST"' EXIT

sql() {
  docker exec -i "$PHAB_COMPARE_DB" mysql -uroot -ppassword 2>/dev/null
}

check() {
  local user=$1 page=$2
  echo "DELETE FROM phabricator_user.user_cache WHERE cacheType = 'user.profile'
          AND userPHID = (SELECT phid FROM phabricator_user.user WHERE userName = '$user');" | sql
  echo "$page" > "$LIST"
  PAGE_COMPARE_RUST_FIRST=1 python3 "$HERE/page-compare.py" --style phabricator \
    "$PARITY_ALICE_PHSID" "$LIST" | tail -n +2
}

for page in / /D1 /D3 /p/alice/ /feed/ /people/; do
  check alice "$page"
done
echo "UPDATE phabricator_user.user SET profileImagePHID = 'PHID-FILE-doesnotexist00000'
        WHERE userName = 'bob';" | sql
for page in /D3 /p/bob/ /people/ /feed/; do
  check bob "$page"
done
