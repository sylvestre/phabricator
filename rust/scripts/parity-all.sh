#!/bin/bash
# Runs every write corpus against copies of the development stack, and
# prints the totals of each set.
#
#   rust/scripts/parity-all.sh [--snapshots tables|full|verify] [--out <dir>]
#       [--only <regex>] <copy>...
#   rust/scripts/parity-all.sh --summary <dir>
#
# Each `<copy>` is a prefix given to `parity-copy.sh create`. Every
# `parity/writes/*.json` runs with `write-parity.py` and every
# `parity/web-writes/*.json` with `web-write-parity.py`, with admin's API
# token or web session, alice's for the files ending in `-alice` (as the
# totals of RUST_PORT_STATUS.md are counted). With several copies, each
# takes the next corpus left (the largest first) until none is: the corpora
# are sharded. `--only` keeps the corpora whose `writes/<name>` or
# `web-writes/<name>` matches.
#
# The output of each corpus is `<dir>/writes/<name>.txt` or
# `<dir>/web-writes/<name>.txt` (`<dir>` is `/tmp/parity-run-<date>` by
# default). At the end (or with `--summary`), it prints each corpus's same
# / left to PHP / DIFFERENT, the totals of each set, the corpora whose
# verdicts aren't as many as their scenarios, and the DIFFERENT scenarios,
# and writes `<dir>/verdicts.txt`: one line per scenario (corpus, verdict,
# the script's line), to compare two runs with `diff`. It exits with 1 when
# a scenario differs or a corpus lacks verdicts.
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
RUST=$(dirname "$HERE")
snapshots=tables
out=/tmp/parity-run-$(date +%Y%m%d-%H%M%S)
only=.
summary=""
copies=()
while [ $# -gt 0 ]; do
  case $1 in
    --snapshots) snapshots=$2; shift 2;;
    --out) out=$2; shift 2;;
    --only) only=$2; shift 2;;
    --summary) summary=$2; shift 2;;
    -*) echo "parity-all: unknown option $1" >&2; exit 2;;
    *) copies+=("$1"); shift;;
  esac
done

summarize() {
  python3 - "$1" "$RUST" <<'EOF'
import json, os, re, sys

out, rust = sys.argv[1], sys.argv[2]
VERDICT = re.compile(r"^(same|left to PHP|DIFFERENT)(?: after \d+ runs)?: (.*)$")
totals = {}
missing = []
different = []
verdicts = []
for kind in ("writes", "web-writes"):
    directory = os.path.join(out, kind)
    if not os.path.isdir(directory):
        continue
    for name in sorted(os.listdir(directory)):
        if not name.endswith(".txt"):
            continue
        corpus = f"{kind}/{name[:-4]}"
        with open(os.path.join(rust, "parity", f"{corpus}.json")) as scenarios:
            expected = len(json.load(scenarios))
        counts = {"same": 0, "left to PHP": 0, "DIFFERENT": 0}
        with open(os.path.join(directory, name), errors="replace") as lines:
            for line in lines:
                found = VERDICT.match(line.rstrip("\n"))
                if not found:
                    continue
                counts[found.group(1)] += 1
                verdicts.append(f"{corpus}\t{found.group(1)}\t{found.group(2)}")
                if found.group(1) == "DIFFERENT":
                    different.append(f"{corpus}: {found.group(2)}")
        got = sum(counts.values())
        print(f"{corpus:45} {counts['same']:4} / {counts['left to PHP']:3} / "
              f"{counts['DIFFERENT']:3}" + ("" if got == expected else
                                          f"  ({got} verdicts, {expected} scenarios)"))
        if got != expected:
            missing.append(f"{corpus}: {got} verdicts, {expected} scenarios")
        total = totals.setdefault(kind, [0, 0, 0, 0, 0])
        total[0] += counts["same"]
        total[1] += counts["left to PHP"]
        total[2] += counts["DIFFERENT"]
        total[3] += expected
        total[4] += got
print()
for kind, (same, php, diff, expected, got) in totals.items():
    check = "verdicts == scenarios" if got == expected else \
        f"{got} verdicts for {expected} scenarios"
    print(f"parity/{kind}/: {same} / {php} / {diff} "
          f"(same / left to PHP / DIFFERENT; {expected} scenarios, {check})")
for line in missing:
    print(f"MISSING VERDICTS {line}")
for line in different:
    print(f"DIFFERENT {line}")
with open(os.path.join(out, "verdicts.txt"), "w") as file:
    file.write("".join(f"{line}\n" for line in sorted(verdicts)))
sys.exit(1 if missing or different else 0)
EOF
}

if [ -n "$summary" ]; then
  summarize "$summary"
  exit
fi
[ ${#copies[@]} -gt 0 ] || { sed -n '2,/^set -euo/p' "$0" | sed '$d; s/^# \{0,1\}//'; exit 2; }
for copy in "${copies[@]}"; do
  [ -f "/tmp/parity-$copy/env.sh" ] || { echo "parity-all: no copy $copy" >&2; exit 1; }
done

mkdir -p "$out/writes" "$out/web-writes" "$out/claims"
# The corpora, the largest first, so the shards end together.
cd "$RUST"
python3 - "$only" > "$out/queue" <<'EOF'
import glob, json, re, sys
found = []
for path in glob.glob("parity/writes/*.json") + glob.glob("parity/web-writes/*.json"):
    corpus = path[len("parity/"):-len(".json")]
    if re.search(sys.argv[1], corpus):
        with open(path) as scenarios:
            found.append((-len(json.load(scenarios)), corpus))
for _, corpus in sorted(found):
    print(corpus)
EOF
echo "parity-all: $(wc -l < "$out/queue") corpora on ${copies[*]}, snapshots $snapshots, output in $out" >&2

shard() {
  local copy=$1 corpus name kind credential
  # shellcheck disable=SC1090
  source "/tmp/parity-$copy/env.sh"
  while read -r corpus; do
    # Claims the corpus: mkdir is atomic.
    mkdir "$out/claims/${corpus//\//_}" 2>/dev/null || continue
    kind=${corpus%%/*}
    name=${corpus#*/}
    if [ "$kind" = writes ]; then
      case $name in *-alice) credential=$PARITY_ALICE_TOKEN;; *) credential=$PARITY_ADMIN_TOKEN;; esac
      script=write-parity.py
    else
      case $name in *-alice) credential=$PARITY_ALICE_PHSID;; *) credential=$PARITY_ADMIN_PHSID;; esac
      script=web-write-parity.py
    fi
    local started=$SECONDS
    python3 "scripts/$script" --snapshots "$snapshots" "$credential" \
      "parity/$corpus.json" > "$out/$corpus.txt" 2>&1 || true
    echo "$copy $corpus $((SECONDS - started))s" >> "$out/timings"
  done < "$out/queue"
}

started=$SECONDS
for copy in "${copies[@]}"; do
  shard "$copy" &
done
wait
echo "parity-all: done in $(((SECONDS - started) / 60)) min" | tee -a "$out/timings" >&2
summarize "$out"
