#!/usr/bin/env python3
"""Seeds a parity copy for page-compare's `system-tail-5` list as admin
(`wip/system-tail-5`): email invites, which the development data has
none of, for the invites' list Rust draws (`/people/invite/`). Sending
invites through PHP's form mails them, so the seed writes the rows
`PhabricatorAuthInviteAction::sendInvite()` saves (`user_authinvite`),
in one transaction:

- `parity-invite-1@example.com`, sent by admin, accepted by alice;
- `parity-invite-2+tag@example.com`, sent by admin, not accepted;
- `parity <invite-3@example.com>`, sent by alice (an address with a
  name and angle brackets, which the table escapes).

    eval "$(rust/scripts/parity-copy.sh env fab65)"
    rust/scripts/seed-system-tail-5.py

Where it runs in the tag script's order: anywhere on the private copy
before the `system-tail-5` list as admin (only that list and
`fallback-sweep.py --people` as admin load the invites' list; alice gets
PHP's 403 either way); it stops if the copy has an invite already. It
writes only to a parity copy: `PARITY_COPY` must name one, the proxy must
be that copy's (`/tmp/parity-<copy>/port`) and the database its own
(`<copy>-db`), else it stops before any write.
"""

import os
import re
import subprocess

ADMIN = "PHID-USER-p2ejxxxls4jnndhjs4qb"
ALICE = "PHID-USER-smtgbo5evsea6efnaz7m"
WHEN = 1767300000


def copy_database(environ):
    """The database container of the parity copy `PARITY_COPY`, when
    `PHAB_COMPARE_PROXY` is that copy's proxy (the port `parity-copy.sh`
    wrote) and `PHAB_COMPARE_DB` its database; else the script stops."""
    copy = environ.get("PARITY_COPY", "")
    proxy = environ.get("PHAB_COMPARE_PROXY", "")
    database = environ.get("PHAB_COMPARE_DB", "")
    if not re.fullmatch(r"fab[0-9]+", copy):
        raise SystemExit("PARITY_COPY must name a parity copy: "
                         "eval \"$(rust/scripts/parity-copy.sh env <copy>)\"")
    try:
        with open(f"/tmp/parity-{copy}/port") as f:
            port = f.read().strip()
    except OSError:
        raise SystemExit(f"no port file for the parity copy {copy}")
    if not port.isdigit() or proxy != f"http://127.0.0.1:{port}":
        raise SystemExit(f"PHAB_COMPARE_PROXY {proxy!r} isn't {copy}'s proxy")
    if database != f"{copy}-db":
        raise SystemExit(f"PHAB_COMPARE_DB {database!r} isn't {copy}'s database")
    return database


def mysql(database, sql):
    done = subprocess.run(
        ["docker", "exec", "-i", database, "mysql", "-uroot", "-ppassword", "-N"],
        input=sql, capture_output=True, text=True, check=False)
    if done.returncode:
        raise SystemExit(f"mysql: {done.stderr.strip()}")
    return done.stdout.strip()


def main():
    database = copy_database(os.environ)
    if mysql(database, "SELECT COUNT(*) FROM phabricator_user.user_authinvite") != "0":
        raise SystemExit("the copy has invites already: seed a fresh copy")
    users = mysql(database, "SELECT COUNT(*) FROM phabricator_user.user "
                  f"WHERE phid IN ('{ADMIN}', '{ALICE}')")
    if users != "2":
        raise SystemExit("no admin and alice on the copy")
    # (address, author, accepted by, verification hash)
    invites = [
        ("parity-invite-1@example.com", ADMIN, ALICE, "paritytail51"),
        ("parity-invite-2+tag@example.com", ADMIN, None, "paritytail52"),
        ("parity <invite-3@example.com>", ALICE, None, "paritytail53"),
    ]
    sql = ["SET autocommit = 0;", "START TRANSACTION;"]
    for number, (address, author, accepted, code) in enumerate(invites, 1):
        accepted_sql = f"'{accepted}'" if accepted else "NULL"
        sql.append(
            "INSERT INTO phabricator_user.user_authinvite (authorPHID, emailAddress, "
            "verificationHash, acceptedByPHID, dateCreated, dateModified, phid) VALUES "
            f"('{author}', '{address}', '{code}', {accepted_sql}, {WHEN + number}, "
            f"{WHEN + number}, 'PHID-AINV-paritytail5000{number}');")
    sql.append("COMMIT;")
    mysql(database, "\n".join(sql))
    print(f"seed-system-tail-5: {len(invites)} invites")


if __name__ == "__main__":
    main()
