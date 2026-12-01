#!/usr/bin/env python3
"""Compares what a real Conduit client writes through PHP and through Rust,
on the development stack.

    rust/scripts/client-parity.py [--show] --methods m1,m2 <token> <scenarios.json>...

A scenario runs a client (moz-phab, lrv, ...) in a Git working copy:

    {"name": "submit a new revision",
     "setup": [["git", "commit", "--allow-empty", "-m", "Bug 1 - x r?bob"]],
     "command": ["moz-phab", "submit", "--yes", "--no-wip-prompt", "HEAD~1"]}

For each side, the script resets the working copy to its first commit,
runs `setup` and `command` there with fixed Git dates (so both sides make
the same commits), records the rows added and removed, as
`write-parity.py` does, and restores the databases. The PHP side runs with
`--methods` taken out of the write location of
`rust/nginx/rust-routes.conf`, the Rust side with them in it; the file is
put back afterwards.

The client's home holds an `.arcrc` with `token` for the stack, a Git
identity, and moz-phab's configuration without updates nor telemetry. Its output is
compared too (lines naming revisions and diffs are normalized).

With `--jj`, each side then makes the working copy a colocated Jujutsu
repository (`jj git init --colocate`, after removing the `.jj` directory and
the `refs/jj/` references the previous side left), whose first commit is
immutable, so that `moz-phab submit` without revisions submits the changes
on top of it (`jujutsu.py`). jj runs with fixed dates, user and host
(`JJ_TIMESTAMP`, `JJ_OP_TIMESTAMP`, `JJ_USER`, `JJ_EMAIL`, `JJ_OP_HOSTNAME`,
`JJ_OP_USERNAME`) and its own configuration (`JJ_CONFIG`), and each command
of a scenario with its own `JJ_RANDOMNESS_SEED`: the same seed for two
commands would give the changes they create the same change ID (a divergent
change), and the same seeds on both sides give both sides the same change
IDs and commits. At the end, the working copy is put back on its branch and
its first commit, without the `.jj` directory.

The daemons are stopped while it runs, and started again at the end.
"""

import argparse
import importlib.util
import json
import os
import re
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
SPEC = importlib.util.spec_from_file_location(
    "write_parity", os.path.join(HERE, "write-parity.py"))
WP = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(WP)

ROUTES = os.path.join(HERE, "..", "nginx", "rust-routes.conf")
# The write location: the `location` line after the comment block about
# write methods.
WRITE_LOCATION = re.compile(r"(location ~ \^/api/\((?:differential\\\.creatediff)[^)]*)\)")
# Commits made on both sides must be identical.
GIT_DATES = {"GIT_AUTHOR_DATE": "2026-11-20T12:00:00+00:00",
             "GIT_COMMITTER_DATE": "2026-11-20T12:00:00+00:00"}
# The same for Jujutsu (`--jj`), but `JJ_RANDOMNESS_SEED`, set per command.
JJ_ENV = {"JJ_TIMESTAMP": "2026-11-20T12:00:00+00:00",
          "JJ_OP_TIMESTAMP": "2026-11-20T12:00:00+00:00",
          "JJ_USER": "Alice", "JJ_EMAIL": "alice@example.com",
          "JJ_OP_HOSTNAME": "client-parity", "JJ_OP_USERNAME": "alice"}
JJ_CONFIG = """[user]
name = "Alice"
email = "alice@example.com"

[ui]
paginate = "never"
color = "never"
"""
MOZ_PHAB_CONFIG = """[updater]
self_last_check = 9999999999
self_auto_update = False
get_pre_releases = False

[submit]
auto_submit = True

[telemetry]
enabled = False

[error_reporting]
report_to_sentry = False
"""
# moz-phab asks about telemetry until it knows the user.
MOZ_PHAB_USER_INFO = {"is_employee": False, "last_check": 9999999999,
                      "user_code": "00000000-0000-0000-0000-000000000000",
                      "installation_id": "00000000-0000-0000-0000-000000000001"}
# Clients which ignore `http_proxy` (moz-phab 2.26 calls urllib3 itself)
# reach the stack through this: Python's resolver answers the stack's name
# with the web container's address, and nothing else, so crash reports
# (moz-phab's Sentry) and other requests leaving the machine fail.
SITECUSTOMIZE = """import socket

_getaddrinfo = socket.getaddrinfo


def getaddrinfo(host, *args, **kwargs):
    if host == "phabricator.test":
        return _getaddrinfo({address!r}, *args, **kwargs)
    if host in ("localhost", "127.0.0.1", "::1"):
        return _getaddrinfo(host, *args, **kwargs)
    raise socket.gaierror(socket.EAI_NONAME, "client-parity: " + str(host))


socket.getaddrinfo = getaddrinfo
"""
# What a client prints that each run makes up.
OUTPUT_NOISE = [
    (re.compile(r"D\d+"), "D<n>"),
    (re.compile(r"\b[0-9a-f]{7,40}\b"), "<hash>"),
    (re.compile(r"\d+(?:\.\d+)? ?s(?:ec)?\b"), "<time>"),
    # Spinner frames, and the statuses a slower call lets the spinner print
    # on the same line: everything from the first frame to the end of the
    # line ("Checking connection.  -Reading repository data  -\\").
    (re.compile(r"  [-\\|/][^\n]*$", re.M), ""),
    (re.compile(r"(?<=\.\.)[-\\|/ \x08]+$", re.M), ""),
    # Lines the spinner left blank.
    (re.compile(r"^[ \t\x08]*\n", re.M), ""),
]


def reload_nginx():
    WP.sh(["docker", "exec", WP.WEB, "nginx", "-t"])
    WP.sh(["docker", "exec", WP.WEB, "nginx", "-s", "reload"])
    time.sleep(1)


def routed(original, methods, to_rust):
    """The routes with `methods` in the write location (`to_rust`) or out
    of it."""
    def edit(match):
        names = [name for name in match.group(1)[len("location ~ ^/api/("):].split("|")
                 if name.replace("\\", "") not in methods]
        if to_rust:
            names += [re.escape(m) for m in methods]
        return "location ~ ^/api/(" + "|".join(names) + ")"
    edited, count = WRITE_LOCATION.subn(edit, original, count=1)
    if count != 1:
        raise SystemExit("no write location in rust-routes.conf")
    return edited


def client_home(token):
    home = tempfile.mkdtemp(prefix="client-parity-")
    with open(os.path.join(home, ".arcrc"), "w") as arcrc:
        json.dump({"hosts": {f"{WP.STACK}/api/": {"token": token}}}, arcrc)
    os.chmod(os.path.join(home, ".arcrc"), 0o600)
    with open(os.path.join(home, ".moz-phab-config"), "w") as config:
        config.write(MOZ_PHAB_CONFIG)
    os.makedirs(os.path.join(home, ".mozbuild", "moz-phab"))
    with open(os.path.join(home, ".mozbuild", "moz-phab", "user_info.json"),
              "w") as user_info:
        json.dump(MOZ_PHAB_USER_INFO, user_info)
    with open(os.path.join(home, ".gitconfig"), "w") as gitconfig:
        gitconfig.write("[user]\n\tname = Alice\n\temail = alice@example.com\n")
    with open(os.path.join(home, "jj.toml"), "w") as jj_config:
        jj_config.write(JJ_CONFIG)
    address = WP.sh(["docker", "inspect", "-f",
                     "{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}",
                     WP.WEB]).decode().split()[0]
    os.mkdir(os.path.join(home, "python"))
    with open(os.path.join(home, "python", "sitecustomize.py"), "w") as site:
        site.write(SITECUSTOMIZE.format(address=address))
    return home


def client_env(home):
    env = dict(os.environ, HOME=home, HTTP_ALLOWED="1",
               http_proxy=WP.PROXY, HTTP_PROXY=WP.PROXY,
               PYTHONPATH=os.path.join(home, "python"),
               JJ_CONFIG=os.path.join(home, "jj.toml"), **GIT_DATES, **JJ_ENV)
    # jj reads its configuration from there too.
    env.pop("XDG_CONFIG_HOME", None)
    env.pop("https_proxy", None)
    env.pop("HTTPS_PROXY", None)
    return env


def run(command, cwd, env):
    done = subprocess.run(command, cwd=cwd, env=env, capture_output=True,
                          text=True, timeout=600)
    return done.returncode, done.stdout + done.stderr


def normalized_output(output):
    for pattern, replacement in OUTPUT_NOISE:
        output = pattern.sub(replacement, output)
    return output


def seeded(env, index):
    """The environment of the `index`th command of a scenario: its own jj
    randomness seed."""
    return dict(env, JJ_RANDOMNESS_SEED=str(1000 + index))


def reset(workdir, env, branch):
    """Puts the working copy back on `branch` (if it was on one) and its
    first commit, without what is not committed (`.jj` included)."""
    if branch:
        run(["git", "checkout", "-q", "-f", branch], workdir, env)
    base = run(["git", "rev-list", "--max-parents=0", "HEAD"], workdir, env)[1]
    base = base.split()[0]
    run(["git", "reset", "-q", "--hard", base], workdir, env)
    run(["git", "clean", "-qfdx"], workdir, env)
    return base


def init_jj(workdir, env, base):
    """Makes the working copy a colocated Jujutsu repository whose first
    commit is immutable."""
    refs = run(["git", "for-each-ref", "--format=%(refname)", "refs/jj/"],
               workdir, env)[1].split()
    for ref in refs:
        run(["git", "update-ref", "-d", ref], workdir, env)
    for command in (["jj", "git", "init", "--colocate", "--quiet"],
                    ["jj", "config", "set", "--repo",
                     'revset-aliases."immutable_heads()"', base]):
        code, output = run(command, workdir, seeded(env, 0))
        if code:
            raise SystemExit(f"jj setup failed: {command}: {output}")


def run_side(scenario, workdir, env, saved, before, known, jj, branch):
    base = reset(workdir, env, branch)
    if jj:
        init_jj(workdir, env, base)
    initial = WP.counters()
    started = int(time.time())
    for index, command in enumerate(scenario.get("setup", []), start=1):
        code, output = run(command, workdir, seeded(env, index))
        if code:
            WP.restore(saved, WP.changed_databases(before, WP.rows(WP.dump()))
                       | WP.TOUCHED | {row[0] for row in WP.counters() ^ initial})
            raise SystemExit(f"setup failed: {command}: {output}")
    code, output = run(scenario["command"], workdir,
                       seeded(env, len(scenario.get("setup", [])) + 1))
    finished = int(time.time())
    moved = {row[0] for row in WP.counters() ^ initial}
    after = WP.rows(WP.dump())
    added = WP.normalize(after - before, known, started, finished)
    removed = WP.normalize(before - after, known, started, finished)
    WP.restore(saved, WP.changed_databases(before, after) | WP.TOUCHED | moved)
    return code, normalized_output(output), added, removed, output


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--show", action="store_true")
    parser.add_argument("--methods", required=True,
                        help="the methods the Rust side routes to Rust")
    parser.add_argument("--workdir", required=True,
                        help="a Git working copy with an .arcconfig")
    parser.add_argument("--jj", action="store_true",
                        help="make the working copy a colocated Jujutsu "
                        "repository on each side")
    parser.add_argument("token")
    parser.add_argument("files", nargs="+")
    args = parser.parse_args()
    methods = args.methods.split(",")

    with open(ROUTES) as routes:
        original = routes.read()
    env = client_env(client_home(args.token))
    branch = run(["git", "symbolic-ref", "-q", "--short", "HEAD"],
                 args.workdir, env)[1].strip()
    WP.sh(["docker", "exec", WP.PHP, "/app/phabricator/bin/phd", "stop"])
    saved = WP.snapshots()
    snapshot = WP.dump()
    before = WP.rows(snapshot)
    known = set(WP.PHID.findall(snapshot.decode("utf-8", "replace")))
    failures = 0
    try:
        for path in args.files:
            with open(path) as scenarios:
                for scenario in json.load(scenarios):
                    results = []
                    for side in ("php", "rust"):
                        with open(ROUTES, "w") as routes:
                            routes.write(routed(original, methods,
                                                side == "rust"))
                        reload_nginx()
                        results.append(run_side(scenario, args.workdir, env,
                                                saved, before, known, args.jj,
                                                branch))
                    (code_a, out_a, added_a, removed_a, raw_a) = results[0]
                    (code_b, out_b, added_b, removed_b, raw_b) = results[1]
                    same = (code_a == code_b and out_a == out_b
                            and added_a == added_b and removed_a == removed_b)
                    # Both sides failing proves little, unless the
                    # scenario expects the refusal (`"fails": true`).
                    status = ("FAILED" if code_a and code_b
                              and not scenario.get("fails") else
                              "same" if same else "DIFFERENT")
                    print(f"{status}: {scenario['name']} ({len(added_a)} rows "
                          f"added, {len(removed_a)} removed, exit codes "
                          f"{code_a} {code_b})")
                    if args.show or status != "same":
                        print("    php output:\n      " +
                              raw_a.strip().replace("\n", "\n      "))
                    if args.show:
                        WP.show("added", added_a)
                        WP.show("removed", removed_a)
                    if status != "same":
                        failures += 1
                        if out_a != out_b:
                            print("    rust output:\n      " +
                                  raw_b.strip().replace("\n", "\n      "))
                        WP.show("only php added", added_a - added_b)
                        WP.show("only rust added", added_b - added_a)
                        WP.show("only php removed", removed_a - removed_b)
                        WP.show("only rust removed", removed_b - removed_a)
    finally:
        if args.jj:
            reset(args.workdir, env, branch)
        with open(ROUTES, "w") as routes:
            routes.write(original)
        reload_nginx()
        WP.sh(["docker", "exec", WP.PHP, "/app/phabricator/bin/phd", "start"])
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
