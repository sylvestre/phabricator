#!/bin/bash
# `parity-copy.sh destroy` deletes only a copy directory it made: a link
# /tmp/parity-<prefix> planted or left pointing elsewhere keeps its target.
# Uses a prefix no copy has (no containers, networks or volumes exist for it).
#
#   rust/scripts/test-parity-copy-destroy.sh [path/to/parity-copy.sh]
set -euo pipefail
script=${1:-$(dirname "$0")/parity-copy.sh}
p=zzt$$
work=$(mktemp -d)
trap 'rm -rf "$work"; rm -f "/tmp/parity-$p"' EXIT
fail=0

check() {  # name, path that must survive
  if [ -d "$2" ]; then echo "ok $1"; else echo "FAIL $1: $2 was deleted"; fail=1; fi
}

# A link to a directory with another name.
mkdir -p "$work/precious"
ln -s "$work/precious" "/tmp/parity-$p"
"$script" destroy "$p" >/dev/null 2>&1 || true
check "link to another name" "$work/precious"

# A link to a directory named for the copy, outside PARITY_COPY_ROOT.
mkdir -p "$work/elsewhere/parity-$p" "$work/root"
ln -s "$work/elsewhere/parity-$p" "/tmp/parity-$p"
PARITY_COPY_ROOT=$work/root "$script" destroy "$p" >/dev/null 2>&1 || true
check "link outside PARITY_COPY_ROOT" "$work/elsewhere/parity-$p"

# The copy's own directory under PARITY_COPY_ROOT goes.
mkdir -p "$work/root/parity-$p"
rm -f "/tmp/parity-$p"
ln -s "$work/root/parity-$p" "/tmp/parity-$p"
PARITY_COPY_ROOT=$work/root "$script" destroy "$p" >/dev/null 2>&1 || true
if [ -e "$work/root/parity-$p" ] || [ -L "/tmp/parity-$p" ]; then
  echo "FAIL the copy's own directory stayed"; fail=1
else
  echo "ok the copy's own directory is deleted"
fi
exit $fail
