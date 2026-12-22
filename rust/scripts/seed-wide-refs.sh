#!/bin/bash
# Seeds a parity copy with lists longer than Diffusion's pages (100), for
# `page-compare.py --viewer-pages refs` (see `REF_PAGES`): R2 gets 120 tags
# (on master), 110 branches (on feature) and a branch `wide` whose
# directory `wide/` holds 130 files, so the tag, branch and browse pages
# show PHP's offset pager (`PHUIPagerView`).
#
#   source /tmp/parity-<prefix>/env.sh
#   rust/scripts/seed-wide-refs.sh
#
# Run it once, on a fresh copy, after the other comparisons: R2's branch
# and tag lists change.
set -euo pipefail

: "${PHAB_COMPARE_PHP:?source the env.sh of the copy first}"

docker exec "$PHAB_COMPARE_PHP" sh -c '
  set -e
  cd /var/repo/2
  export GIT_AUTHOR_NAME=seed GIT_AUTHOR_EMAIL=seed@example.com
  export GIT_COMMITTER_NAME=seed GIT_COMMITTER_EMAIL=seed@example.com
  master=$(git rev-parse master)
  feature=$(git rev-parse feature)
  for i in $(seq -w 1 120); do git tag "v1.$i" "$master"; done
  for i in $(seq -w 1 110); do git branch "topic-$i" "$feature"; done
  blob=$(echo hello | git hash-object -w --stdin)
  sub=$(for i in $(seq -w 1 130); do printf "100644 blob %s\tfile%s.txt\n" "$blob" "$i"; done | git mktree)
  tree=$( (git ls-tree master; printf "040000 tree %s\twide\n" "$sub") | git mktree)
  git branch wide "$(git commit-tree "$tree" -p master -m wide)"
  echo "seed-wide-refs: $(git tag | wc -l) tags, $(git branch | wc -l) branches"
'
