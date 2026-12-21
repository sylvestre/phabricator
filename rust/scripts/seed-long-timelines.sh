#!/bin/bash
# Seeds a parity copy with a long timeline, for `page-compare.py
# --viewer-pages timelines` (see `TIMELINE_PAGES`): D2 (alice's) gets a
# comment by alice, then 210 comments by admin, through Conduit, so its
# timeline is more than two of PHP's pages (`AphrontCursorPagerView`, 100
# transactions each) and shows "Show Older Changes": alice sees the newest
# page ("There are a very large number of changes..."), admin the events
# from his latest comments on ("Changes from before your most recent
# comment are hidden."). Herald rule H28 gets 230 renames (SQL, as PHP's
# editor writes `herald:name` transactions), and build plan 1 120 renames
# (`harbormaster:name`), so their timelines are longer than a page too.
#
#   source /tmp/parity-<prefix>/env.sh
#   rust/scripts/seed-long-timelines.sh
#
# Run it once, on a fresh copy, after the other comparisons: it changes
# D2's dates, so lists ordered by modification (and the pages of D2, H28
# and plan 1) differ from an unseeded copy.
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

# H28's renames, a thousand seconds apart (`groupDisplayTransactions()`
# would join those of one author within two minutes).
docker exec -i "$PHAB_COMPARE_DB" mysql -uroot -ppassword 2>/dev/null <<'SQL'
INSERT INTO phabricator_herald.herald_ruletransaction
  (phid, authorPHID, objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion,
   transactionType, oldValue, newValue, contentSource, metadata, dateCreated, dateModified)
SELECT CONCAT('PHID-XACT-HRUL-seedlong', LPAD(n, 7, '0')), r.authorPHID, r.phid, 'public',
    r.authorPHID, NULL, 0, 'herald:name',
    IF(n = 1, JSON_QUOTE(r.name), JSON_QUOTE(CONCAT('Renamed rule ', n - 1))),
    JSON_QUOTE(CONCAT('Renamed rule ', n)), '{"source":"web","params":[]}', '[]',
    1700000000 + n * 1000, 1700000000 + n * 1000
  FROM phabricator_herald.herald_rule r
  JOIN (SELECT a.i * 100 + b.i * 10 + c.i + 1 AS n
          FROM (SELECT 0 i UNION SELECT 1 UNION SELECT 2) a,
               (SELECT 0 i UNION SELECT 1 UNION SELECT 2 UNION SELECT 3 UNION SELECT 4
                UNION SELECT 5 UNION SELECT 6 UNION SELECT 7 UNION SELECT 8 UNION SELECT 9) b,
               (SELECT 0 i UNION SELECT 1 UNION SELECT 2 UNION SELECT 3 UNION SELECT 4
                UNION SELECT 5 UNION SELECT 6 UNION SELECT 7 UNION SELECT 8 UNION SELECT 9) c) numbers
    ON numbers.n <= 230
 WHERE r.id = 28;
UPDATE phabricator_herald.herald_rule SET name = 'Renamed rule 230' WHERE id = 28;
SQL
count=$(docker exec "$PHAB_COMPARE_DB" mysql -uroot -ppassword -N -e "SELECT COUNT(*) FROM phabricator_herald.herald_ruletransaction t JOIN phabricator_herald.herald_rule r ON r.phid = t.objectPHID WHERE r.id = 28" 2>/dev/null)
echo "seed-long-timelines: H28 has $count transactions"

# Plan 1's renames, in the same way.
docker exec -i "$PHAB_COMPARE_DB" mysql -uroot -ppassword 2>/dev/null <<'SQL'
INSERT INTO phabricator_harbormaster.harbormaster_buildplantransaction
  (phid, authorPHID, objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion,
   transactionType, oldValue, newValue, contentSource, metadata, dateCreated, dateModified)
SELECT CONCAT('PHID-XACT-HMCP-seedlong', LPAD(n, 7, '0')), t.authorPHID, p.phid, 'public',
    t.authorPHID, NULL, 0, 'harbormaster:name',
    IF(n = 1, JSON_QUOTE(p.name), JSON_QUOTE(CONCAT('Renamed plan ', n - 1))),
    JSON_QUOTE(CONCAT('Renamed plan ', n)), '{"source":"web","params":[]}', '[]',
    1700000000 + n * 1000, 1700000000 + n * 1000
  FROM phabricator_harbormaster.harbormaster_buildplan p
  JOIN phabricator_harbormaster.harbormaster_buildplantransaction t
    ON t.objectPHID = p.phid AND t.transactionType = 'core:create'
  JOIN (SELECT b.i * 10 + c.i + 1 AS n
          FROM (SELECT 0 i UNION SELECT 1 UNION SELECT 2 UNION SELECT 3 UNION SELECT 4
                UNION SELECT 5 UNION SELECT 6 UNION SELECT 7 UNION SELECT 8 UNION SELECT 9
                UNION SELECT 10 UNION SELECT 11) b,
               (SELECT 0 i UNION SELECT 1 UNION SELECT 2 UNION SELECT 3 UNION SELECT 4
                UNION SELECT 5 UNION SELECT 6 UNION SELECT 7 UNION SELECT 8 UNION SELECT 9) c) numbers
 WHERE p.id = 1;
UPDATE phabricator_harbormaster.harbormaster_buildplan SET name = 'Renamed plan 120' WHERE id = 1;
SQL
count=$(docker exec "$PHAB_COMPARE_DB" mysql -uroot -ppassword -N -e "SELECT COUNT(*) FROM phabricator_harbormaster.harbormaster_buildplantransaction t JOIN phabricator_harbormaster.harbormaster_buildplan p ON p.phid = t.objectPHID WHERE p.id = 1" 2>/dev/null)
echo "seed-long-timelines: plan 1 has $count transactions"

# `wip/ranking-leftovers`: build step 1, and, on a copy seeded by
# `seed-dev-dashboards.php` and `seed-dev-file-edits.py`, dashboard 1,
# panel W1 and the first renamed file get 120 renames each, so their
# older pages (`/transactions/showolder/`) exist too. `renames <database>
# <object table> <transaction table> <type> <where> <name prefix> <PHID
# type>` inserts them, a thousand seconds apart, by the object's first
# author.
renames() {
  local database=$1 objects=$2 transactions=$3 type=$4 where=$5 prefix=$6 kind=$7
  docker exec -i "$PHAB_COMPARE_DB" mysql -uroot -ppassword 2>/dev/null <<SQL
INSERT INTO $database.$transactions
  (phid, authorPHID, objectPHID, viewPolicy, editPolicy, commentPHID, commentVersion,
   transactionType, oldValue, newValue, contentSource, metadata, dateCreated, dateModified)
SELECT CONCAT('PHID-XACT-$kind-seedlong', LPAD(n, 7, '0')), t.authorPHID, o.phid, 'public',
    t.authorPHID, NULL, 0, '$type',
    JSON_QUOTE(CONCAT('$prefix ', n - 1)), JSON_QUOTE(CONCAT('$prefix ', n)),
    '{"source":"web","params":[]}', '[]', 1700000000 + n * 1000, 1700000000 + n * 1000
  FROM $database.$objects o
  JOIN (SELECT objectPHID, MIN(id) AS first FROM $database.$transactions GROUP BY objectPHID) f
    ON f.objectPHID = o.phid
  JOIN $database.$transactions t ON t.id = f.first
  JOIN (SELECT b.i * 10 + c.i + 1 AS n
          FROM (SELECT 0 i UNION SELECT 1 UNION SELECT 2 UNION SELECT 3 UNION SELECT 4
                UNION SELECT 5 UNION SELECT 6 UNION SELECT 7 UNION SELECT 8 UNION SELECT 9
                UNION SELECT 10 UNION SELECT 11) b,
               (SELECT 0 i UNION SELECT 1 UNION SELECT 2 UNION SELECT 3 UNION SELECT 4
                UNION SELECT 5 UNION SELECT 6 UNION SELECT 7 UNION SELECT 8 UNION SELECT 9) c) numbers
 WHERE $where;
SQL
  local count
  count=$(docker exec "$PHAB_COMPARE_DB" mysql -uroot -ppassword -N -e "SELECT COUNT(*) FROM $database.$transactions t JOIN $database.$objects o ON o.phid = t.objectPHID WHERE $where" 2>/dev/null)
  echo "seed-long-timelines: $objects ($where) has $count transactions"
}
renames phabricator_harbormaster harbormaster_buildstep harbormaster_buildsteptransaction \
  harbormaster:step:name "o.id = 1" "Renamed step" HMCS
renames phabricator_dashboard dashboard dashboard_transaction dashboard:name "o.id = 1" \
  "Renamed dashboard" DSHB
renames phabricator_dashboard dashboard_panel dashboard_paneltransaction dashpanel:name \
  "o.id = 1" "Renamed panel" DSHP
renames phabricator_file file file_transaction file:name \
  "o.id = (SELECT MIN(objectID) FROM (SELECT f.id AS objectID FROM phabricator_file.file f JOIN phabricator_file.file_transaction x ON x.objectPHID = f.phid WHERE x.transactionType = 'file:name') named)" \
  "Renamed file" FILE
