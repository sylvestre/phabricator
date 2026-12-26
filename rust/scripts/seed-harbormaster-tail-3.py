#!/usr/bin/env python3
"""Gives a copy of the development stack the build logs `wip/harbormaster-tail-3`
ported the rendering of, through PHP's own `HarbormasterBuildLog`, for the
pages `page-compare.py --viewer-pages harbormaster-tail-3` lists
(`HARBORMASTER_TAIL_3_PAGES`) and the Ajax requests of
`parity/ajax/harbormaster-tail-3.json`.

    eval "$(rust/scripts/parity-copy.sh env fab70)"
    rust/scripts/seed-harbormaster-tail-3.py

On build target 1 (B1's first build), with the omnipotent viewer, as
`HarbormasterBuildStepImplementation` writes logs (`newLog()`, `append()`):

- log 3: 300 numbered lines, closed (`closeBuildLog()`, whose
  `HarbormasterLogWorker` task the copy's taskmaster runs: compressed
  chunks and an archived file);
- log 4: 120 lines, left open (live: "Follow Log").

Each log's ID is checked: run it once, on a fresh copy.
"""

import os
import subprocess
import time

PHP = os.environ["PHAB_COMPARE_PHP"]
DB = os.environ["PHAB_COMPARE_DB"]

SCRIPT = r"""<?php
require_once '/app/phabricator/scripts/init/init-script.php';
$viewer = PhabricatorUser::getOmnipotentUser();
$target = id(new HarbormasterBuildTargetQuery())
  ->setViewer($viewer)
  ->withIDs(array(1))
  ->executeOne();
$closed = $target->newLog('tail-3', 'long');
for ($ii = 1; $ii <= 300; $ii++) {
  $closed->append(sprintf("line %03d: %s\n", $ii, str_repeat('x', $ii % 50)));
}
$closed->closeBuildLog();
$live = $target->newLog('tail-3', 'live');
for ($ii = 1; $ii <= 120; $ii++) {
  $live->append(sprintf("live %03d <%s>\n", $ii, str_repeat('&', $ii % 7)));
}
// Unlocked but not closed: the log stays live.
$live->closeBuildLog(false);
echo $closed->getID().' '.$live->getID()."\n";
"""


def mysql(sql):
    out = subprocess.run(
        ["docker", "exec", "-i", DB, "mysql", "-uroot", "-ppassword", "-N"],
        input=sql, capture_output=True, text=True, check=True).stdout
    return [line.split("\t") for line in out.strip().splitlines() if line]


def main():
    done = subprocess.run(["docker", "exec", "-i", PHP, "php"], input=SCRIPT,
                          capture_output=True, text=True, check=True)
    ids = done.stdout.split()
    if ids != ["3", "4"]:
        raise SystemExit(f"unexpected log IDs {ids} (stderr: {done.stderr.strip()})")
    print("logs 3 (closed) and 4 (live) written")
    # The log worker finalizes log 3 (the copy's taskmaster).
    for _ in range(60):
        if not mysql("SELECT id FROM phabricator_worker.worker_activetask "
                     "WHERE taskClass = 'HarbormasterLogWorker'"):
            break
        time.sleep(2)
    else:
        raise SystemExit("HarbormasterLogWorker tasks still queued")
    print(mysql("SELECT id, live, byteLength, filePHID IS NOT NULL "
                "FROM phabricator_harbormaster.harbormaster_buildlog WHERE id IN (3, 4)"))


if __name__ == "__main__":
    main()
