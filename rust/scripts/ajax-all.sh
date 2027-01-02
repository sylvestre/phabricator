#!/bin/bash
# Runs every Ajax corpus of rust/parity/ajax/ with ajax-compare.py on a
# parity copy, as the viewers each was written for, and prints
# same / left to PHP / DIFFERENT per corpus and viewer, then the totals.
#
#   eval "$(rust/scripts/parity-copy.sh env fab70)"
#   rust/scripts/ajax-all.sh private <out-dir> [--only c1,c2] [--skip c1,c2]   # alice, admin
#   eval "$(rust/scripts/parity-copy.sh env fab71)"   # after seed-public-install.sh
#   rust/scripts/ajax-all.sh public <out-dir>    # a logged-out visitor (none)
#
# Where it runs in the tag script's order: last, after the last lists of
# the private run and of the public run, except `hovercards` and
# `shared-tail-2`, which name dave and run with `--only` before
# `seed-feed-tail-3.py` renames him (`--skip` them at the end).
# TESTING.md ("Ajax corpora at tags") has the lines, the expected totals
# and why each corpus gives what it gives. The corpora were recorded on different copies and seeds:
# those needing a seed the tag order doesn't run (seed-dev-file-edits.py,
# seed-dev-dashboards.php, seed-dev-notebooks.py, the hand-made changesets
# of the development database) stop on a missing object ("ERROR") or
# leave their requests to PHP; the table in TESTING.md says which.
#
# Each corpus's output is in <out-dir>/<corpus>-<viewer>.txt, the answers
# of its DIFFERENT scenarios in <out-dir>/dump/<corpus>-<viewer>/.
# ajax-compare.py's requests don't write; it reads PHP's answer first,
# except for the corpora in RUST_FIRST (PHP fills caches Rust then reads).
set -uo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
RUST=$(dirname "$HERE")
mode=${1:-}
out=${2:-}
only=""
skip=""
shift 2 2>/dev/null
while [ $# -gt 0 ]; do
  case $1 in
    --only) only=" ${2//,/ } "; shift 2;;
    --skip) skip=" ${2//,/ } "; shift 2;;
    *) out=""; break;;
  esac
done
[ -n "$out" ] && { [ "$mode" = private ] || [ "$mode" = public ]; } \
  || { echo "usage: $0 private|public <out-dir> [--only c1,c2] [--skip c1,c2]" >&2; exit 2; }
[ -n "${PHAB_COMPARE_PROXY:-}" ] && [ -n "${PHAB_COMPARE_DB:-}" ] \
  || { echo "ajax-all: source a parity copy's env.sh first" >&2; exit 2; }

# The corpora logged-out visitors check, on a public copy.
VISITOR_CORPORA="logged-out-6-anonymous diffusion-tail-5-typeaheads search-tail-3-typeaheads
search-tail-5-typeaheads search-tail-7-ajax"
# Corpora only visitors check (the others run as alice and admin).
VISITOR_ONLY="logged-out-6-anonymous"
# Corpora recorded with --rust-first.
RUST_FIRST="remarkup-previews"

mkdir -p "$out"
declare -A sums=([same]=0 [php]=0 [different]=0)
errors=0
run() {
  local corpus=$1 viewer=$2 session=$3 flags=()
  [[ " $RUST_FIRST " == *" $corpus "* ]] && flags+=(--rust-first)
  local file="$out/$corpus-$viewer.txt"
  python3 "$HERE/ajax-compare.py" "${flags[@]}" --dump "$out/dump/$corpus-$viewer" \
    "$session" "$RUST/parity/ajax/$corpus.json" > "$file" 2>&1
  local last
  last=$(tail -1 "$file")
  if [[ "$last" =~ ^([0-9]+)\ same,\ ([0-9]+)\ left\ to\ PHP,\ ([0-9]+)\ DIFFERENT$ ]]; then
    printf '%-32s %-6s %4d / %3d / %d\n' "$corpus" "$viewer" \
      "${BASH_REMATCH[1]}" "${BASH_REMATCH[2]}" "${BASH_REMATCH[3]}"
    sums[same]=$((sums[same] + BASH_REMATCH[1]))
    sums[php]=$((sums[php] + BASH_REMATCH[2]))
    sums[different]=$((sums[different] + BASH_REMATCH[3]))
  else
    printf '%-32s %-6s ERROR: %s\n' "$corpus" "$viewer" "${last:0:120}"
    errors=$((errors + 1))
  fi
}

for path in "$RUST"/parity/ajax/*.json; do
  corpus=$(basename "$path" .json)
  [ -n "$only" ] && [[ "$only" != *" $corpus "* ]] && continue
  [[ "$skip" == *" $corpus "* ]] && continue
  if [ "$mode" = public ]; then
    if [[ " $VISITOR_ONLY " == *" $corpus "* ]]; then
      # Recorded with PHP's anonymous session (`A/<token>`, the cookie a
      # visitor gets on their first page): its dialogs post a CSRF token.
      run "$corpus" none "A/$(tr -dc a-z < /dev/urandom | head -c 20)"
    elif [[ " $(echo $VISITOR_CORPORA) " == *" $corpus "* ]]; then
      run "$corpus" none none
    fi
  else
    [[ " $VISITOR_ONLY " == *" $corpus "* ]] && continue
    run "$corpus" alice "${PARITY_ALICE_PHSID:?}"
    run "$corpus" admin "${PARITY_ADMIN_PHSID:?}"
  fi
done
echo "total: ${sums[same]} same, ${sums[php]} left to PHP, ${sums[different]} DIFFERENT, $errors errors"
