#!/usr/bin/env python3
"""A fake BMO for the development stack, at http://bmo.test (port 80).

    docker compose -f docker-compose.yml -f rust/docker-compose.rust.yml up -d fake-bmo

Phabricator asks BMO whether a user may see the bug a revision names
(`DifferentialBugzillaBugIDValidator`, and the Rust port of it), for users
who aren't administrators. The answers are fixed, whoever asks:

    GET /rest/phabbugz/check_bug/{bug}/{bmo user id}

    bug 1002, bugs 1890000-1890999   200 {"result":"1"}  (the user sees it)
    bug 1003                         200 {"result":"0"}  (hidden or missing)
    bug 1004                         404
    bug 1005                         500
    any other bug                    404

    without an X-Bugzilla-API-Key header      401

The BMO login's OAuth exchange and profile, for the login corpora
(`parity/web-writes/login-bmo.json`): the authorization code names the
account, whatever the client.

    POST /oauth/access_token   code=<code>: 200 {"access_token":
                               "fake-token-<code>", "token_type": "Bearer"};
                               code "refused": 400 {"error":
                               "invalid_grant"}
    GET /api/user/profile      Authorization: Bearer fake-token-<code>:
                               the profile of PROFILES[<code>] (a code
                               "broken" answers 500, an unknown one 401)

Everything else is 404, so the other callers of `bugzilla.url` on the stack
fail as they did when bmo.test didn't resolve, the same way in PHP and in
Rust: the bug summaries of `feed.for_email.*` (`BugStore`,
`/rest/bug/{id}`, shown as "(failed to fetch bug name)"). Bug links, the
remarkup rule and the checks of the URL itself ("http://bmo.test" in
`EmailAPIAuthorization` and `RiskAnalyzerEventListener`) make no request.

Each request is logged on stderr, without the API key. FAKE_BMO_PORT
changes the port, to run it by hand.
"""

import json
import os
import re
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs

CHECK_BUG = re.compile(r"^/rest/phabbugz/check_bug/(\d+)/(\d+)$")


def check_bug(bug):
    """The status and body of a `check_bug` answer."""
    if bug == 1002 or 1890000 <= bug <= 1890999:
        return 200, {"result": "1"}
    if bug == 1003:
        return 200, {"result": "0"}
    if bug == 1005:
        return 500, {"error": True, "message": "Internal Error"}
    return 404, {"error": True, "code": 101, "message": f"Bug #{bug} does not exist."}


# The BMO profiles of the authorization codes: alice and bob have linked
# accounts on the development stack (BMO IDs 11 and 12), "qaadmin" an
# account nobody claimed (ID 1), "newcomer" none; "noid" has no ID.
PROFILES = {
    "alice": {"id": 11, "login": "alice@bmo.test", "nick": "alice",
              "name": "Alice Liddell", "mfa": True},
    "bob": {"id": 12, "login": "bob@bmo.test", "nick": "bob",
            "name": "Bob Builder", "mfa": False},
    "qaadmin": {"id": 1, "login": "admin@mozilla.bugs", "nick": "QAAdmin",
                "name": "QA Admin", "mfa": True},
    "newcomer": {"id": 7001, "login": "newcomer@bmo.test", "nick": "newcomer",
                 "name": "New Comer", "mfa": True},
    "noid": {"login": "noid@bmo.test", "nick": "noid", "name": "No ID"},
}
TOKEN_PREFIX = "fake-token-"


class Handler(BaseHTTPRequestHandler):
    server_version = "fake-bmo"

    def answer(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(data)

    def do_GET(self):
        path = self.path.split("?", 1)[0]
        if path == "/api/user/profile":
            self.profile()
            return
        match = CHECK_BUG.match(path)
        if not match:
            self.answer(404, {"error": True, "message": "Not found."})
        elif not self.headers.get("X-Bugzilla-API-Key"):
            self.answer(401, {"error": True, "code": 410, "message": "Log in."})
        else:
            self.answer(*check_bug(int(match.group(1))))

    do_HEAD = do_GET

    def do_POST(self):
        path = self.path.split("?", 1)[0]
        if path == "/oauth/access_token":
            self.access_token()
            return
        self.answer(404, {"error": True, "message": "Not found."})

    def access_token(self):
        length = int(self.headers.get("Content-Length") or 0)
        fields = parse_qs(self.rfile.read(length).decode())
        code = (fields.get("code") or [""])[0]
        if code == "refused" or not code:
            self.answer(400, {"error": "invalid_grant"})
            return
        self.answer(200, {"access_token": TOKEN_PREFIX + code,
                          "token_type": "Bearer"})

    def profile(self):
        authorization = self.headers.get("Authorization") or ""
        code = authorization.removeprefix("Bearer ").removeprefix(TOKEN_PREFIX)
        if code == "broken":
            self.answer(500, {"error": True, "message": "Internal Error"})
        elif code in PROFILES:
            self.answer(200, PROFILES[code])
        else:
            self.answer(401, {"error": True, "code": 410, "message": "Log in."})


if __name__ == "__main__":
    port = int(os.environ.get("FAKE_BMO_PORT", "80"))
    ThreadingHTTPServer(("0.0.0.0", port), Handler).serve_forever()
