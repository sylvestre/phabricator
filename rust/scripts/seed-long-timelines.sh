#!/bin/bash
# Seeds a parity copy with a long timeline, for `page-compare.py
# --viewer-pages timelines` (see `TIMELINE_PAGES`): D2 (alice's) gets a
# comment by alice, then 210 comments by admin, through Conduit, so its
# timeline is more than two of PHP's pages (`AphrontCursorPagerView`, 100
# transactions each) and shows "Show Older Changes": alice sees the newest
# page ("There are a very large number of changes..."), admin the events
# from his latest comments on ("Changes from before your most recent
# comment are hidden.").
#
#   source /tmp/parity-<prefix>/env.sh
#   rust/scripts/seed-long-timelines.sh
#
# Run it once, on a fresh copy, after the other comparisons: it changes
# D2's dates, so lists ordered by modification (and D2's own pages) differ from an unseeded
# copy.
set -euo pipefail

: "${PHAB_COMPARE_PROXY:?source the env.sh of the copy first}"
: "${PHAB_COMPARE_DB:?source the env.sh of the copy first}"
: "${PARITY_ALICE_TOKEN:?source the env.sh of the copy first}"
: "${PARITY_ADMIN_TOKEN:?source the env.sh of the copy first}"

comment() {
  local token=$1 text=$2
  local answer
  answer=$(curl -sS -x "$PHAB_COMPARE_PROXY" http://phabricator.test/api/differential.revision.edit \
    --data-urlencode "api.token=$token" \
    --data-urlencode "objectIdentifier=D2" \
    --data-urlencode "transactions[0][type]=comment" \
    --data-urlencode "transactions[0][value]=$text")
  case $answer in
    *'"error_code":null'*) ;;
    *) echo "seed-long-timelines: $answer" >&2; exit 1 ;;
  esac
}

comment "$PARITY_ALICE_TOKEN" "Alice's comment before a long timeline."
for i in $(seq 1 210); do comment "$PARITY_ADMIN_TOKEN" "Long timeline comment $i."; done
count=$(docker exec "$PHAB_COMPARE_DB" mysql -uroot -ppassword -N -e "SELECT COUNT(*) FROM phabricator_differential.differential_transaction t JOIN phabricator_differential.differential_revision r ON r.phid = t.objectPHID WHERE r.id = 2" 2>/dev/null)
echo "seed-long-timelines: D2 has $count transactions"
