#!/usr/bin/env python3
"""Compares what PHP and Rust write when they get the same post of a web
form, on the development stack.

    rust/scripts/web-write-parity.py [--sides php,rust] [--show]
        [--csrf-page /D1] [--snapshots tables|full|verify]
        <phsid> <scenarios.json>...

`phsid` is the session cookie of the user who posts the forms (log in to
the stack and copy it from the browser). A scenario posts one form:

    {"name": "accept D3", "path": "/differential/revision/edit/3/comment/",
     "fields": {"editengine.actions": [{"type": "accept", "value": true,
                "initialValue": null}], "comment": "", "comment_metadata": "{}"},
     "sql": ["INSERT INTO phabricator_draft.draft_versioneddraft ..."]}

`fields` are the form's fields; a list or an object is sent JSON-encoded
(as `editengine.actions` is), a null drops the field. `__form__` and a
`__csrf__` token are added unless the scenario gives its own, drops them
or names them in `omit`. With `"csrf_header": true`, the token goes in
the `X-Phabricator-Csrf` header too, as `JX.Request` sends it: a workflow
request (`JX.Workflow`) is a scenario with `"__wflow__": "true",
"__ajax__": "true", "__metablock__": "1"` in its fields, without
`__form__` and `__csrf__` when it opens a dialog or reorders, with them
when it submits one. The token comes from the `__csrf__`
input of `--csrf-page`, fetched from PHP before the first snapshot. `{D3}`
in a path, a field or a field's name is the PHID of revision D3, `{@alice}`
the PHID of user alice. A scenario with `files` (a field name mapped to
the `filename` and the `data` of an upload, or its `data_base64`) posts a
`multipart/form-data` form instead, as browsers post file inputs. A
scenario with `raw` (`data_base64`, `type`) posts that data as the body,
as Javelin sends dropped files, its `fields` in the query string and the
CSRF token in the `X-Phabricator-Csrf` header. A scenario's `headers`
(lines) are sent too, such as the `X-Phabricator-Via` header of Ajax
requests. The optional `sql`
statements run on both sides before the post, and are undone with the
rest.

The login pages are visited by logged-out visitors and set cookies: a
scenario with `cookies` sends that `Cookie` header instead of the session
(`{phsid}` in it is the session of the command line, `{phsid:alice}` and
`{phsid:admin}` the copy's sessions of alice and admin, `{oauth_state:<phcid>}`
in a field the OAuth state of a client ID cookie, `{weak_digest:<text>}`
the HMAC digest of a text, such as a one-time login key's hash), and `"method":
"GET"` makes a GET request, its `fields` in the query string, without
`__form__` and `__csrf__` unless the scenario gives them. With
`csrf_page`, the CSRF token comes from that page fetched from PHP with the
scenario's cookies (the token of an anonymous session).

The `Set-Cookie` headers of every answer are compared, in their order,
the values each run makes up (new anonymous sessions, client IDs,
sessions, the times in `next_uri`, expiry dates) normalized: the submit
cookie of edit forms (`phfrm`), the cookies of the login pages. Rust gets
the `Host` header PHP sees behind nginx, on which cookies are set.

For each scenario, the script posts the form to the first side, records
the rows added and removed and the answer (its status, `Location` and
page), restores the databases as they were (`--snapshots`, as in
`write-parity.py`: the tables the post changed by default, every database
it changed with `full`), then does the same on the second side, and
compares, once the
values each run makes up are normalized, as `write-parity.py` does (it
reuses its code). The pages of answers which aren't redirects (the
dialogs of PHP's refusals, forms with errors) are compared too when Rust
draws them in the Phabricator style (`X-Phab-Style`), their CSRF tokens
and the main menu's brand aside, as `page-compare.py` does; the pages
Rust keeps in its own layout after a form, as a write may be behind them,
aren't PHP's by design. The session's own row is ignored: both sides extend it when
they load the user.

As in `write-parity.py`, a corpus compares the caches its scenarios name
in `compare`, and `"reload_php": true` reloads PHP-FPM (empties APC)
before each side's request and after the scenario.

A side is `php` (through nginx, with X-Phab-Skip-Rust) or `rust` (the
Rust service itself, from inside the PHP container, without following
redirects). When Rust answers 421, it left the form to PHP: the scenario
is reported `left to PHP`, with the reason Rust gives (`X-Phab-Fallback`).
`--sides php,php` checks the harness.

The daemons are stopped while it runs, so queued tasks stay in the queue
and are compared too; they are started again at the end.
"""

import argparse
import base64
import importlib.util
import json
import os
import re
import subprocess
import sys
import time
import urllib.parse

HERE = os.path.dirname(os.path.abspath(__file__))
SPEC = importlib.util.spec_from_file_location(
    "write_parity", os.path.join(HERE, "write-parity.py"))
WP = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(WP)

RUST_URL = "http://phab-rust:8080"
# The container which posts to the Rust service: it must be on the stack's
# network and have PHP.
CLIENT = os.environ.get("WEB_PARITY_CLIENT", WP.PHP)

# The sessions are compared: the settings actions delete them and take them
# out of high security. Both sides extend the posting session when they
# load the user, so its expiry is left out (`session_rows()`). Conduit
# tokens are compared too: the posts make none of their own.
WP.IGNORED.discard("phabricator_user.phabricator_session")
WP.IGNORED.discard("phabricator_conduit.conduit_token")
# PHP's parse cache: PHP stores a changeset's parse when it renders one the
# cache lacks; Rust reads it but never writes it (`changeset_ajax.rs`), so
# both answer the same and only PHP adds a row. The dump's rows are
# collected after 14 days (`DifferentialParseCacheGarbageCollector`), so
# every changeset misses the cache on copies of an older dump.
WP.IGNORED.add("phabricator_differential.differential_changeset_parse_cache")

# `phabricator_session` rows: (id, userPHID, type, sessionKey,
# sessionStart, sessionExpires, ...).
SESSION_EXPIRES = re.compile(
    r"^(\(\d+,(?:_binary )?'[^']*',(?:_binary )?'[^']*',(?:_binary )?'[^']*',\d+,)\d+")
# A new token's secret (`api-` and 28 random characters).
TOKEN_SECRET = re.compile(r"'(api|cli|clr)-[a-z2-7]{28}'")
# A new certificate token (`Filesystem::readRandomCharacters(40)`).
CERTIFICATE_TOKEN = re.compile(r"'[a-z2-7]{40}'")
# A webhook's HMAC key, which "cycle" regenerates at random (32 characters).
WEBHOOK_KEY = re.compile(r"'[a-z2-7]{32}'(?=,\d+,(?:<now>|\d+)\);?$)")
# The random keys of a dashboard's panels (8 characters) and of a tab
# panel's tabs inserted after another (12), from readRandomCharacters().
PANEL_KEY = re.compile(r'(panelKey\\*":\\*")[a-z2-7]{8}(?=\\*")')
TAB_KEY = re.compile(r'(\\*")[a-z2-7]{12}(\\*":\{)')
# A new address's verification code, and the link mail carries it in.
VERIFICATION_CODE = re.compile(r"'[a-z2-7]{24}'")
VERIFICATION_LINK = re.compile(r"(emailverify\\*/)[a-z2-7]{24}")
# What the activity log records about the request, which differs between
# PHP behind nginx and the Rust service called directly: the host, the
# user agent and the remote address (the column after the dates).
LOG_HOST = re.compile(r'(\\"host\\":\\")[^\\"]*')
LOG_AGENT = re.compile(r'(\\"user_agent\\":)(?:null|\\".*?\\")(?=[,}])')
LOG_ADDRESS = re.compile(r"(,\d+,\d+,)'[^']*'(,(?:'[^']*'|NULL)\);?$)")


# The digest of a new session's token (`sessionKey`, and the `session` of
# its log rows): 64 hexadecimal characters, made up by each login.
SESSION_DIGEST = re.compile(r"'[0-9a-f]{64}'")
LOG_SESSION = re.compile(r"'[0-9a-f]{64}'(\);?)$")


# The digest of a new registration key on an external account, and the
# account secret of a new account.
REGISTRATION_KEY = re.compile(r'(registrationKey\\*":\\*")[0-9a-f]{40}')
ACCOUNT_SECRET = re.compile(r"^(\(\d+,_binary '[^']*',[^,]*,'[^']*','[^']*',)'[a-z0-9]{32}'")


# A new user's conduit certificate (255 random characters) and account
# secret (64), which `PhabricatorUser::save()` makes up (`/people/new/`).
USER_CERTIFICATE = re.compile(r"'[a-z2-7]{255}'")
USER_SECRET = re.compile(r"'[a-z2-7]{64}'")


def settings_values(table, values):
    """Normalizes what a run of the settings actions makes up."""
    if table == "phabricator_user.user":
        values = USER_CERTIFICATE.sub("'<certificate>'", values)
        return USER_SECRET.sub("'<account secret>'", values)
    if table == "phabricator_user.user_externalaccount":
        values = ACCOUNT_SECRET.sub(r"\1'<account secret>'", values)
        return REGISTRATION_KEY.sub(r"\1<registration key>", values)
    if table == "phabricator_user.phabricator_session":
        values = SESSION_DIGEST.sub("'<session key>'", values)
        return SESSION_EXPIRES.sub(r"\1<expires>", values)
    if table == "phabricator_conduit.conduit_token":
        return TOKEN_SECRET.sub(r"'\1-<secret>'", values)
    if table == "phabricator_conduit.conduit_certificatetoken":
        return CERTIFICATE_TOKEN.sub("'<certificate token>'", values)
    if table == "phabricator_herald.herald_webhook":
        return WEBHOOK_KEY.sub("'<hmac key>'", values)
    if table.startswith("phabricator_dashboard.dashboard"):
        values = PANEL_KEY.sub(r"\1<panel key>", values)
        return TAB_KEY.sub(r"\1<tab key>\2", values)
    if table == "phabricator_user.user_email":
        return VERIFICATION_CODE.sub("'<code>'", values)
    if table == "phabricator_metamta.metamta_mail":
        return VERIFICATION_LINK.sub(r"\1<code>", values)
    if table == "phabricator_user.user_log":
        values = LOG_HOST.sub(r"\1<host>", values)
        values = LOG_AGENT.sub(r"\1<agent>", values)
        values = LOG_SESSION.sub(r"'<session>'\1", values)
        return LOG_ADDRESS.sub(r"\1'<address>'\2", values)
    return values


_ROWS = WP.rows
_NORMALIZE = WP.normalize


def session_rows(snapshot):
    return {(table, SESSION_EXPIRES.sub(r"\1<expires>", values))
            if table == "phabricator_user.phabricator_session"
            else (table, values)
            for table, values in _ROWS(snapshot)}


def normalize_settings(changes, known, started, finished):
    changes = {(table, settings_values(table, values))
               for table, values in changes}
    return _NORMALIZE(changes, known, started, finished)


WP.rows = session_rows
WP.normalize = normalize_settings

CSRF = re.compile(r'name="__csrf__" value="([^"]+)"')
REVISION = re.compile(r"\{D([1-9][0-9]*)\}")
USER = re.compile(r"\{@([A-Za-z0-9_.-]+)\}")

# Posts a form without following redirects; prints the status line, the
# Location and the body.
POST = r"""
$in = json_decode(stream_get_contents(STDIN), true);
$context = stream_context_create(array('http' => array(
  'method' => $in['method'],
  'header' => 'Content-Type: '.$in['type']."\r\n".
    'Cookie: '.$in['cookies']."\r\n".
    implode('', array_map(function ($h) { return $h."\r\n"; },
      $in['headers'])),
  'content' => base64_decode($in['body']),
  'follow_location' => 0,
  'ignore_errors' => true,
  'timeout' => 60,
)));
$body = @file_get_contents($in['url'], false, $context);
echo json_encode(array(
  'headers' => isset($http_response_header) ? $http_response_header : array(),
  // In base64: json_encode() refuses bodies which aren't UTF-8 (files).
  'body' => base64_encode((string)$body),
));
"""


def revision_phid(match):
    out = WP.sh(["docker", "exec", WP.DB, "sh", "-c",
                 f"{WP.MYSQL} -N -e \"SELECT phid FROM "
                 "phabricator_differential.differential_revision WHERE id = "
                 f"{int(match.group(1))}\" 2>/dev/null"]).decode().strip()
    if not out:
        raise SystemExit(f"no revision D{match.group(1)}")
    return out


def user_phid(match):
    out = WP.sh(["docker", "exec", WP.DB, "sh", "-c",
                 f"{WP.MYSQL} -N -e \"SELECT phid FROM "
                 "phabricator_user.user WHERE userName = "
                 f"'{match.group(1)}'\" 2>/dev/null"]).decode().strip()
    if not out:
        raise SystemExit(f"no user {match.group(1)}")
    return out


# `{W1}`, `{dashboard:1}` and `{portal:1}`: the PHIDs of a panel, a
# dashboard and a portal by ID (`seed-dev-dashboards.php` creates them on
# a copy, with PHIDs of their own).
DASHBOARD_OBJECT = re.compile(r"\{(W|dashboard:|portal:)([1-9][0-9]*)\}")
DASHBOARD_TABLES = {"W": "dashboard_panel", "dashboard:": "dashboard",
                    "portal:": "dashboard_portal"}


def dashboard_object_phid(match):
    table = DASHBOARD_TABLES[match.group(1)]
    out = WP.sh(["docker", "exec", WP.DB, "sh", "-c",
                 f"{WP.MYSQL} -N -e \"SELECT phid FROM "
                 f"phabricator_dashboard.{table} WHERE id = "
                 f"{int(match.group(2))}\" 2>/dev/null"]).decode().strip()
    if not out:
        raise SystemExit(f"no {table} {match.group(2)}")
    return out


# `{file:145}`: the PHID of a file by ID (`seed-dev-file-edits.py` makes
# files on a copy, with PHIDs of their own).
FILE_OBJECT = re.compile(r"\{file:([1-9][0-9]*)\}")


def file_phid(match):
    out = WP.sh(["docker", "exec", WP.DB, "sh", "-c",
                 f"{WP.MYSQL} -N -e \"SELECT phid FROM phabricator_file.file "
                 f"WHERE id = {int(match.group(1))}\" 2>/dev/null"]).decode().strip()
    if not out:
        raise SystemExit(f"no file {match.group(1)}")
    return out


# `{oauth_state:<phcid>}`: the OAuth state of the login buttons for that
# client ID cookie (`getAuthCSRFCode()`, with the copy's HMAC key).
OAUTH_STATE_OF = re.compile(r"\{oauth_state:([a-z0-9]+)\}")
# `{weak_digest:<text>}`: `PhabricatorHash::weakDigest()` of the text, the
# hash of a one-time login key (`<key>:<account secret>[:<code>]`).
WEAK_DIGEST_OF = re.compile(r"\{weak_digest:([A-Za-z0-9:]+)\}")


def oauth_state_of(match):
    return WP.sh(["docker", "exec", WP.PHP, "php", "-r",
                  'require_once "/app/phabricator/scripts/init/init-script.php";'
                  f' echo PhabricatorHash::weakDigest("{match.group(1)}");']
                 ).decode().strip()


# `{session_key:<token>}`: the `sessionKey` of a session cookie
# (`newSessionDigest()`, with the copy's `session.digest` key), for the
# sessions a scenario's `sql` makes.
SESSION_KEY_OF = re.compile(r"\{session_key:([A-Za-z0-9]+)\}")


def session_key_of(match):
    return WP.sh(["docker", "exec", WP.PHP, "php", "-r",
                  'require_once "/app/phabricator/scripts/init/init-script.php";'
                  " echo PhabricatorAuthSession::newSessionDigest("
                  f'new PhutilOpaqueEnvelope("{match.group(1)}"));']
                 ).decode().strip()


def expand(text):
    text = OAUTH_STATE_OF.sub(oauth_state_of, text)
    text = WEAK_DIGEST_OF.sub(oauth_state_of, text)
    text = SESSION_KEY_OF.sub(session_key_of, text)
    text = FILE_OBJECT.sub(file_phid, DASHBOARD_OBJECT.sub(dashboard_object_phid, text))
    return USER.sub(user_phid, REVISION.sub(revision_phid, text))


def csrf_token(phsid, page, cookies=None):
    out = WP.sh(["curl", "-q", "--noproxy", "", "-s", "-H", "X-Phab-Skip-Rust: 1",
                 "-x", WP.PROXY, "-H", f"Cookie: {cookies or 'phsid=' + phsid}",
                 f"{WP.STACK}{page}"]).decode("utf-8", "replace")
    found = CSRF.search(out)
    if not found:
        raise SystemExit(f"no CSRF token on {page}: is the session valid?")
    return found.group(1)


# The boundary of the multipart posts.
BOUNDARY = "----parity0boundary0e5f"


def cookie_header(scenario, phsid):
    """The `Cookie` header of the scenario's request."""
    cookies = scenario.get("cookies")
    if cookies is None:
        return f"phsid={phsid}"
    cookies = cookies.replace("{phsid}", phsid)
    for name in ("alice", "admin"):
        value = os.environ.get(f"PARITY_{name.upper()}_PHSID", "")
        cookies = cookies.replace("{phsid:%s}" % name, value)
    return cookies


def form_body(scenario, token):
    """The content type, the body (bytes), the query string and the extra
    headers of the scenario's post."""
    raw = scenario.get("raw")
    if raw:
        fields = {}
        for key, value in scenario.get("fields", {}).items():
            if value is not None:
                fields[expand(key)] = expand(value)
        return (raw["type"], base64.b64decode(raw["data_base64"]),
                "?" + urllib.parse.urlencode(fields),
                [f"X-Phabricator-Csrf: {token}"])
    fields = ({} if scenario.get("method") == "GET"
              else {"__form__": "1", "__csrf__": token})
    for key in scenario.get("omit", []):
        fields.pop(key, None)
    for key, value in scenario.get("fields", {}).items():
        if value is None:
            # A field the request doesn't have, like the `__form__` of the
            # workflow requests links make.
            fields.pop(key, None)
            continue
        if key.endswith("[]") and isinstance(value, list):
            # The values of a tokenizer, posted as `name[]` each.
            fields[expand(key)] = [expand(item) for item in value]
            continue
        if not isinstance(value, str):
            value = json.dumps(value)
        fields[expand(key)] = expand(value)
    files = scenario.get("files")
    if scenario.get("method") == "GET":
        query = urllib.parse.urlencode(fields)
        return ("application/x-www-form-urlencoded", b"",
                "?" + query if query else "", [])
    if not files:
        return ("application/x-www-form-urlencoded",
                urllib.parse.urlencode(fields, doseq=True).encode(), "", [])
    parts = []
    for key, value in fields.items():
        parts.append(f'--{BOUNDARY}\r\nContent-Disposition: form-data; '
                     f'name="{key}"\r\n\r\n{value}\r\n'.encode())
    for key, upload in files.items():
        if "data_base64" in upload:
            data = base64.b64decode(upload["data_base64"])
        else:
            data = upload["data"].encode()
        parts.append(f'--{BOUNDARY}\r\nContent-Disposition: form-data; '
                     f'name="{key}"; filename="{upload["filename"]}"\r\n'
                     'Content-Type: application/octet-stream\r\n\r\n'
                     .encode() + data + b"\r\n")
    parts.append(f"--{BOUNDARY}--\r\n".encode())
    return (f"multipart/form-data; boundary={BOUNDARY}", b"".join(parts),
            "", [])


def answer(headers):
    """The status and the Location of an answer's header lines."""
    status = None
    location = None
    for line in headers:
        if line.upper().startswith("HTTP/"):
            status = int(line.split()[1])
        elif line.lower().startswith("location:"):
            location = normalize_location(line.split(":", 1)[1].strip())
    return status, location


# What the login pages make up: new sessions (anonymous `A/...` or a
# user's, 40 characters), client IDs (16), the time `next_uri` was set,
# expiry dates, and the OAuth state and one-time keys in Locations.
COOKIE_DATE = re.compile(r"expires=[^;]+")
RANDOM_COOKIES = {
    "phsid": re.compile(r"^(?:A%2F)?[a-z2-7]{40}$"),
    "phcid": re.compile(r"^[a-z2-7]{16}$"),
    "phreg": re.compile(r"^[a-z2-7]{32}$"),
}
NEXT_URI_TIME = re.compile(r"^next_uri=\d+%2C")
LOCATION_KEY = re.compile(r"([?&](?:key|state)=)[A-Za-z0-9]+")
# The account secret of a new external account, in the registration and
# link confirmation URIs.
LOCATION_ACCOUNT_KEY = re.compile(r"(/auth/(?:register|confirmlink)/)[a-z2-7]{32}/")


# A file's data URI (the raw files and diffs stored on a GET): the new
# file's random secret key, and its PHID unless the file was there before.
LOCATION_FILE = re.compile(
    r"(/file/(?:data|download)/(?:@[^/]+/)?)[a-z2-7]{20}/(PHID-FILE-[a-z0-9]{20})/")

# The expiry in the name of a revision's raw diff (`D123.<ttl>.diff`).
LOCATION_TTL_NAME = re.compile(r"\.\d{10}\.diff$")

# The secret key of a file each side stores (Diffusion's file pages store
# the file they show), in its data URI.
FILE_DATA_KEY = re.compile(r"(/file/data/(?:@[^/]+/)?)[a-z0-9]{20}/")


def normalize_location(location):
    location = LOCATION_ACCOUNT_KEY.sub(r"\1<account key>/", location)
    location = LOCATION_FILE.sub(
        lambda found: found.group(1) + "<key>/" + (
            found.group(2) if found.group(2) in KNOWN_PHIDS
            else "PHID-FILE-<new>") + "/", location)
    location = LOCATION_TTL_NAME.sub(".<ttl>.diff", location)
    location = FILE_DATA_KEY.sub(r"\1<key>/", new_phids(location))
    return LOCATION_KEY.sub(r"\1<random>", location)


def set_cookies(headers, known):
    """The answer's `Set-Cookie` headers, normalized, in their order. A
    value is made up when the request didn't send it (`known`)."""
    found = []
    for line in headers:
        if not line.lower().startswith("set-cookie:"):
            continue
        cookie = line.split(":", 1)[1].strip()
        cookie = COOKIE_DATE.sub("expires=<date>", cookie)
        cookie = NEXT_URI_TIME.sub("next_uri=<now>%2C", cookie)
        name, _, rest = cookie.partition("=")
        value, _, attributes = rest.partition(";")
        pattern = RANDOM_COOKIES.get(name)
        if pattern and pattern.match(value) and value not in known:
            value = "<random>"
        found.append(f"{name}={value};{attributes}")
    return tuple(found)


def sent_cookie_values(cookies):
    return {pair.split("=", 1)[1].strip() for pair in cookies.split(";")
            if "=" in pair}


# The brand of the main menu (Fabrique's on Rust's pages) and the CSRF
# tokens, which `page-compare.py` replaces too.
BRAND = re.compile(r'<a class="phabricator-main-menu-brand" href="/">.*?</a>')
CSRF_TOKEN = re.compile(r"B@[a-z0-9]+")
# The tokens the pages of `arc install-certificate` make and show: a
# command line API token (`/conduit/login/`) and a certificate token in
# its text area (`/conduit/token/`).
SHOWN_TOKEN = re.compile(r'(value=")cli-[a-z2-7]{28}(")'
                         r'|(data-sigil="select-on-click">\n)[a-z2-7]{40}(<)')
# A webhook's HMAC key in the read-only text input of its key dialog, on a
# page or in a workflow's JSON: "cycle" makes a random one on each side.
SHOWN_WEBHOOK_KEY = re.compile(r'(text\\?" value=\\?")[a-z2-7]{32}(\\?" id=)')


# The PHIDs which were in the databases before the scenarios ran (set by
# `main()`): the others are those each side makes up, which pages show
# (the new inline comments of the inline editors) and are compared as
# placeholders, as `write-parity.py` normalizes them in rows.
KNOWN_PHIDS = set()


def new_phids(body):
    """The page with the PHIDs it made up replaced, in order."""
    made = {}

    def replace(found):
        phid = found.group(0)
        if phid in KNOWN_PHIDS:
            return phid
        return made.setdefault(phid, f"PHID-NEW-{len(made)}")

    return WP.PHID.sub(replace, body)


def page(body):
    """A page as the sides are compared: its CSRF tokens, the tokens
    it shows, the PHIDs it made up, the keys of new files and its brand
    replaced."""
    body = FILE_DATA_KEY.sub(r"\1<key>/", new_phids(body))
    body = SHOWN_TOKEN.sub(
        lambda found: "".join(part or "" for part in (
            found.group(1), found.group(3), "TOKEN", found.group(2),
            found.group(4))), body)
    body = SHOWN_WEBHOOK_KEY.sub(r"\1KEY\2", body)
    return BRAND.sub("BRAND", CSRF_TOKEN.sub("CSRF", body), count=1)


def phabricator_style(headers):
    """Whether Rust drew the page in the Phabricator style (PHP's markup):
    the pages Rust keeps in its own layout after a form (a write may be
    behind them, `style::resolve()`) aren't PHP's by design."""
    return any(line.lower().replace(" ", "") == "x-phab-style:phabricator"
               for line in headers)


def extra_headers(scenario, token):
    """The headers the scenario adds: the CSRF header of Ajax requests,
    and its own (`headers`, lines such as `X-Phabricator-Via: /project/`,
    which every `JX.Request` sends)."""
    extra = list(scenario.get("headers", []))
    if scenario.get("csrf_header"):
        extra.insert(0, f"X-Phabricator-Csrf: {token}")
    return extra


def post(side, scenario, phsid, token):
    """The status, the Location, the page of the answer, whether it is in
    the Phabricator style, and the cookies it sets."""
    content_type, body, query, extra = form_body(scenario, token)
    extra += [line for line in extra_headers(scenario, token)
              if line not in extra]
    path = expand(scenario["path"]) + query
    cookies = cookie_header(scenario, phsid)
    known = sent_cookie_values(cookies)
    method = scenario.get("method", "POST")
    if side == "php":
        command = ["curl", "-q", "--noproxy", "", "-s", "-D", "-",
                   "-H", "X-Phab-Skip-Rust: 1", "-x", WP.PROXY,
                   "-H", f"Cookie: {cookies}"]
        if method == "GET":
            out = WP.sh(command + extra_args(extra) + [f"{WP.STACK}{path}"])
        else:
            command += ["-H", f"Content-Type: {content_type}"]
            out = WP.sh(command + extra_args(extra)
                        + ["--data-binary", "@-", f"{WP.STACK}{path}"],
                        stdin=body)
        head, _, page_body = out.partition(b"\r\n\r\n")
        while page_body.startswith(b"HTTP/"):
            head, _, page_body = page_body.partition(b"\r\n\r\n")
        lines = head.decode("latin-1").splitlines()
        status, location = answer(lines)
        return (status, location,
                oauth_state(page(page_body.decode("utf-8", "replace")),
                            cookies),
                True, set_cookies(lines, known))
    if side == "rust":
        # The host PHP sees behind nginx, on which cookies are set.
        extra = extra + [f"Host: {WP.STACK.split('://', 1)[1].rstrip('/')}"]
        request = json.dumps({"url": f"{RUST_URL}{path}", "cookies": cookies,
                              "method": method,
                              "body": base64.b64encode(body).decode(),
                              "type": content_type, "headers": extra})
        out = WP.sh(["docker", "exec", "-i", CLIENT, "php", "-r", POST],
                    stdin=request.encode())
        answered = json.loads(out)
        headers = answered["headers"]
        status, location = answer(headers)
        if status == 421:
            # Rust leaves the form to PHP, and wrote nothing.
            WP.fallback_reason("\n".join(headers))
            return None
        body = base64.b64decode(answered["body"]).decode("utf-8", "replace")
        return (status, location, oauth_state(page(body), cookies),
                phabricator_style(headers), set_cookies(headers, known))
    raise ValueError(side)


# The OAuth state of the login buttons: a digest of the client ID cookie,
# made up when the request has none.
OAUTH_STATE = re.compile(r'(name="state" value=")[0-9a-f]{40}(")')


def oauth_state(body, cookies):
    if "phcid=" in cookies:
        return body
    return OAUTH_STATE.sub(r"\1<state>\2", body)


def extra_args(extra):
    args = []
    for header in extra:
        args += ["-H", header]
    return args


def same_pages(answer_a, answer_b):
    """Whether two answers show the same page: the pages of redirects
    aren't compared, nor those Rust keeps in its own layout after a form;
    the others (dialogs, forms with errors) must be the same, CSRF tokens
    and brand aside."""
    if 300 <= (answer_a[0] or 0) < 400 or not (answer_a[3] and answer_b[3]):
        return True
    return answer_a[2] == answer_b[2]


def save_page(side, scenario, result):
    """With `WEB_PARITY_SAVE_PAGES` set to a directory, writes each side's
    answer there (its status and Location, then its page as compared), to
    study the pages of the scenarios Rust leaves to PHP or draws
    differently."""
    directory = os.environ.get("WEB_PARITY_SAVE_PAGES")
    if not directory or result is None:
        return
    os.makedirs(directory, exist_ok=True)
    slug = re.sub(r"[^A-Za-z0-9]+", "-", scenario["name"]).strip("-")[:100]
    with open(os.path.join(directory, f"{slug}.{side}.html"), "w") as out:
        out.write(f"{result[0]} {result[1]}\n{result[2]}")


def run_side(side, scenario, phsid, token, state):
    state.begin()
    started = int(time.time())
    for statement in scenario.get("sql", []):
        WP.sh(["docker", "exec", "-i", WP.DB, "sh", "-c",
               f"{WP.MYSQL} 2>/dev/null"], stdin=expand(statement).encode())
    if scenario.get("reload_php"):
        WP.reload_php()
    result = post(side, scenario, phsid, token)
    finished = int(time.time())
    save_page(side, scenario, result)
    found = state.finish(result is not None)
    if result is None:
        return None
    before, after = found
    added = WP.normalize(after - before, state.known, started, finished)
    removed = WP.normalize(before - after, state.known, started, finished)
    return result, added, removed


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--sides", default="php,rust")
    parser.add_argument("--show", action="store_true",
                        help="print every row change of the first side")
    parser.add_argument("--csrf-page", default="/D1",
                        help="the PHP page whose form gives the CSRF token")
    parser.add_argument("--snapshots", choices=WP.Snapshots.METHODS,
                        default="tables",
                        help="how runs are undone (see write-parity.py)")
    parser.add_argument("phsid")
    parser.add_argument("files", nargs="+")
    args = parser.parse_args()
    sides = args.sides.split(",")

    token = csrf_token(args.phsid, args.csrf_page)
    WP.sh(["docker", "exec", WP.PHP, "/app/phabricator/bin/phd", "stop"])
    WP.IGNORED.difference_update(WP.compare_tables(args.files))
    state = WP.Snapshots(args.snapshots)
    KNOWN_PHIDS.update(state.known)
    failures = 0
    try:
        for path in args.files:
            with open(path) as scenarios:
                for scenario in json.load(scenarios):
                    scenario_token = token
                    if scenario.get("csrf_page"):
                        scenario_token = csrf_token(
                            args.phsid, scenario["csrf_page"],
                            cookie_header(scenario, args.phsid))
                    results = [run_side(side, scenario, args.phsid,
                                        scenario_token, state)
                               for side in sides]
                    if scenario.get("reload_php"):
                        # Empty APC again, and undo what PHP writes on its first
                        # request.
                        state.begin()
                        WP.reload_php()
                        state.finish(False)
                    if None in results:
                        print(f"left to PHP: {scenario['name']} "
                              f"({WP.last_fallback})")
                        continue
                    (answer_a, added_a, removed_a) = results[0]
                    (answer_b, added_b, removed_b) = results[1]
                    pages_same = same_pages(answer_a, answer_b)
                    cookies_same = answer_a[4] == answer_b[4]
                    same = (added_a == added_b and removed_a == removed_b
                            and answer_a[:2] == answer_b[:2] and pages_same
                            and cookies_same)
                    status = "same" if same else "DIFFERENT"
                    print(f"{status}: {scenario['name']} "
                          f"({len(added_a)} rows added, "
                          f"{len(removed_a)} removed, answers "
                          f"{answer_a[:2]} {answer_b[:2]})")
                    if not pages_same:
                        page_a, page_b = answer_a[2], answer_b[2]
                        at = next((i for i, (a, b) in
                                   enumerate(zip(page_a, page_b)) if a != b),
                                  min(len(page_a), len(page_b)))
                        print(f"    {sides[0]} page: "
                              f"{page_a[max(at - 80, 0):at + 120]!r}")
                        print(f"    {sides[1]} page: "
                              f"{page_b[max(at - 80, 0):at + 120]!r}")
                    if not cookies_same:
                        print(f"    {sides[0]} cookies: {answer_a[4]}")
                        print(f"    {sides[1]} cookies: {answer_b[4]}")
                    if args.show:
                        WP.show("added", added_a)
                        WP.show("removed", removed_a)
                    if not same:
                        failures += 1
                        WP.show(f"only {sides[0]} added", added_a - added_b)
                        WP.show(f"only {sides[1]} added", added_b - added_a)
                        WP.show(f"only {sides[0]} removed",
                                removed_a - removed_b)
                        WP.show(f"only {sides[1]} removed",
                                removed_b - removed_a)
    finally:
        WP.sh(["docker", "exec", WP.PHP, "/app/phabricator/bin/phd", "start"])
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
