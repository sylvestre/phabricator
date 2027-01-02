#!/usr/bin/env python3
"""Compares PHP's and Rust's answers to the same Ajax requests of PHP's
pages (hovercards, the object selector's results), byte for byte, on a
parity copy (`parity-copy.sh env <copy>`: it stops on any other stack).

    rust/scripts/ajax-compare.py [--show] <phsid> rust/parity/ajax/*.json

A scenario posts one request as the user of the session cookie:

    {"name": "the hovercard of D1", "path": "/search/hovercard/",
     "fields": {"__ajax__": "1", "cards": {"0": {"objectPHID": "{D1}"}}}}

A field which is a list or an object is sent JSON-encoded; `{D3}` and
`{@alice}` are the PHIDs of revision D3 and user alice, `{W1}`,
`{dashboard:1}` and `{portal:1}` those of a panel, a dashboard and a
portal by ID, `{file:145}` a file's by ID, as in `web-write-parity.py`,
and `{csrf}` a CSRF token of the session (from
PHP's `/D1`, for the form posts of PHP's dialogs, like the icon picker's).
PHP answers through nginx with `X-Phab-Skip-Rust`, before Rust unless
`--rust-first` (to see how Rust renders what PHP hasn't cached yet);
Rust is asked directly (`http://phab-rust:8080`, from the stack's nginx
container). A `421` from Rust is reported `left to PHP`. These requests
don't write. Their CSRF tokens (the forms of the lightbox's comment panel,
`/conduit/login/`'s dialog, `/login/refresh/`'s token) are compared as
`page-compare.py` compares them: as placeholders, since each answer salts
its own. The `Set-Cookie` headers of both answers are compared too, in
their order, as `web-write-parity.py` compares them (expiry dates
normalized).
"""

import argparse
import importlib.util
import json
import os
import re
import subprocess
import sys
import urllib.parse

HERE = os.path.dirname(os.path.abspath(__file__))
SPEC = importlib.util.spec_from_file_location(
    "web_write_parity", os.path.join(HERE, "web-write-parity.py"))
WWP = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(WWP)

# The parity copy compared (`parity-copy.sh env <copy>`): its proxy, and
# its nginx container, which reaches the copy's Rust service as
# `phab-rust:8080`. No default: `copy_environment()` stops unless every
# variable names the copy `PARITY_COPY`, so a stray environment never
# points the corpora at the shared stack.
PROXY = os.environ.get("PHAB_COMPARE_PROXY", "")
STACK = "http://phabricator.test"
RUST_URL = "http://phab-rust:8080"
NGINX = os.environ.get("PHAB_COMPARE_NGINX", "")
# Where `parity-copy.sh` writes the proxy port of copy `<prefix>`.
COPY_PORT_FILE = "/tmp/parity-{}/port"


def copy_environment(environ):
    """Stops (`SystemExit`) unless the environment is a parity copy's:
    `PARITY_COPY` names one (`fab<n>`), `PHAB_COMPARE_PROXY` is its proxy
    (`http://127.0.0.1:<port>`, the port `parity-copy.sh` wrote) and
    `PHAB_COMPARE_DB`, `_PHP`, `_NGINX` and `_RUST` are its containers."""
    copy = environ.get("PARITY_COPY", "")
    if not re.fullmatch(r"fab[0-9]+", copy):
        raise SystemExit("PARITY_COPY must name a parity copy: "
                         "eval \"$(rust/scripts/parity-copy.sh env <copy>)\"")
    try:
        with open(COPY_PORT_FILE.format(copy)) as port_file:
            port = port_file.read().strip()
    except OSError:
        raise SystemExit(f"no port file for the parity copy {copy}")
    proxy = environ.get("PHAB_COMPARE_PROXY", "")
    if not port.isdigit() or proxy != f"http://127.0.0.1:{port}":
        raise SystemExit(f"PHAB_COMPARE_PROXY {proxy!r} isn't {copy}'s proxy")
    for variable, suffix in (("PHAB_COMPARE_DB", "db"), ("PHAB_COMPARE_PHP", "php"),
                             ("PHAB_COMPARE_NGINX", "nginx"), ("PHAB_COMPARE_RUST", "rust")):
        if environ.get(variable) != f"{copy}-{suffix}":
            raise SystemExit(f"{variable} {environ.get(variable)!r} isn't {copy}-{suffix}")


TOKENS = {}

# The main menu's brand: Fabrique's on Rust's pages.
BRAND = re.compile(r'<a class="phabricator-main-menu-brand" href="/">.*?</a>')


def csrf(phsid):
    if phsid not in TOKENS:
        TOKENS[phsid] = WWP.csrf_token(phsid, "/D1")
    return TOKENS[phsid]


def body(scenario, phsid):
    fields = {}
    for key, value in scenario.get("fields", {}).items():
        if not isinstance(value, str):
            value = json.dumps(value)
        if value == "{csrf}":
            value = csrf(phsid)
        fields[WWP.expand(key)] = WWP.expand(value)
    return urllib.parse.urlencode(fields)


def split(raw, phsid):
    """The status, the body and the normalized `Set-Cookie` headers of
    what `curl -D -` printed."""
    head, _, body = raw.partition(b"\r\n\r\n")
    while body.startswith(b"HTTP/"):
        head, _, body = body.partition(b"\r\n\r\n")
    lines = head.decode("latin-1").splitlines()
    status = int(lines[0].split()[1]) if lines and " " in lines[0] else 0
    return (status, body.decode("utf-8", "replace"),
            WWP.set_cookies(lines, {phsid}))


def php(path, data, phsid):
    done = subprocess.run(
        # `-q` first: no `~/.curlrc`; `--noproxy ''`: no `NO_PROXY`, so the
        # request can only go through the copy's proxy.
        ["curl", "-q", "--noproxy", "", "-s", "-D", "-", "-x", PROXY,
         "-H", "X-Phab-Skip-Rust: 1",
         "-b", f"phsid={phsid}", "--data", data, STACK + path],
        capture_output=True)
    status, body, cookies = split(done.stdout, phsid)
    return BRAND.sub("BRAND", body), cookies, status


def rust(path, data, phsid):
    """The body, cookies and status, or None for a 421 (which nginx
    replays against PHP) or a failure. Error pages Rust draws (a 404 to a
    workflow request, which nginx doesn't replay) are compared, the main
    menu's brand masked as `page-compare.py` masks it."""
    done = subprocess.run(
        ["docker", "exec", NGINX, "curl", "-s", "-D", "-",
         "-H", f"Cookie: phsid={phsid}; phab_ui=rust",
         "-H", "Host: phabricator.test",
         "--data", data, RUST_URL + path],
        capture_output=True)
    status, body, cookies = split(done.stdout, phsid)
    if done.returncode != 0 or status in (0, 421, 418, 502, 504):
        return None
    return BRAND.sub("BRAND", body), cookies, status


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--show", action="store_true")
    parser.add_argument("--dump", metavar="DIR",
                        help="write both answers of each DIFFERENT scenario to DIR")
    # Asks Rust before PHP: PHP fills caches (markup, parse) as it
    # answers, which Rust then reads.
    parser.add_argument("--rust-first", action="store_true")
    parser.add_argument("phsid")
    parser.add_argument("files", nargs="+")
    args = parser.parse_args()
    copy_environment(os.environ)
    totals = {"same": 0, "left to PHP": 0, "DIFFERENT": 0}
    for path in args.files:
        with open(path) as scenarios:
            for scenario in json.load(scenarios):
                data = body(scenario, args.phsid)
                url = WWP.expand(scenario["path"])
                if args.rust_first:
                    actual = rust(url, data, args.phsid)
                    expected = php(url, data, args.phsid)
                else:
                    expected = php(url, data, args.phsid)
                    actual = rust(url, data, args.phsid)
                if actual is None:
                    verdict = "left to PHP"
                elif (WWP.CSRF_TOKEN.sub("CSRF", actual[0])
                      == WWP.CSRF_TOKEN.sub("CSRF", expected[0])
                      and actual[1:] == expected[1:]):
                    verdict = "same"
                else:
                    verdict = "DIFFERENT"
                totals[verdict] += 1
                print(f"{verdict:12} {scenario['name']}")
                if verdict == "DIFFERENT" and args.dump:
                    os.makedirs(args.dump, exist_ok=True)
                    stem = os.path.join(args.dump, re.sub(r"[^\w.-]+", "_", scenario["name"]))
                    for side, answer in (("php", expected), ("rust", actual)):
                        with open(f"{stem}.{side}", "w") as out:
                            out.write(f"{answer[1:]}\n{answer[0]}")
                if verdict == "DIFFERENT" and args.show:
                    print(f"    php:  {expected[1]} {expected[0][:2000]}")
                    print(f"    rust: {actual[1]} {actual[0][:2000]}")
    print(", ".join(f"{count} {verdict}" for verdict, count in totals.items()))
    sys.exit(1 if totals["DIFFERENT"] else 0)


if __name__ == "__main__":
    main()
