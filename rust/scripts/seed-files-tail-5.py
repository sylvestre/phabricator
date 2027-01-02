#!/usr/bin/env python3
"""Seeds a parity copy for page-compare's `files-tail-5` lists
(`wip/files-tail-5`): thumbnails of thumbnails, as PHP writes them when
browsers ask the thumbnails of the favicons it composes (the file list
shows them) and of other thumbnails. The development data has none, and
the rows PHP makes have IDs which depend on what ran before, so the seed
writes them with fixed IDs, as PHP's `newFromFileData()` and
`PhabricatorFileTransformController` write them (`file`,
`file_storageblob` and `file_transformedfile` rows; the bytes are the
favicon's, a real PNG):

- F9501 (`preview-favicon`), the `preview` of the favicon F53 (itself
  the transform of a builtin); F9502 (`thumbgrid-preview-favicon`), the
  `thumbgrid` of F9501; F9503 (`profile`), its `profile` (a profile
  image: the most open policy);
- F9504 (`secret.png`, admin's, visible to administrators), F9505 its
  `preview` and F9506 the `thumbgrid` of F9505 (which alice can't see:
  their original is hidden from her);
- F9507 and F9508 (`loop-a.png`, `loop-b.png`), each the `preview` of
  the other: PHP's object query doesn't load a PHID in flight again, so
  the loop ends and hides both.

No chain deeper than Rust follows (four originals): the file list
showing one would be PHP's, and other lists compare `/file/`.

    eval "$(rust/scripts/parity-copy.sh env fab65)"
    rust/scripts/seed-files-tail-5.py

Run it on the copy before the `files-tail-5` lists (alice, admin) and
before `files-tail-5-anonymous` (a visitor of a public copy, after
`seed-public-install.sh`); it changes no page other lists compare except
the file list's first page (`/file/`, `/file/query/all/`), whose newest
files these become. It writes only to a parity copy: `PARITY_COPY` must
name one, the proxy must be that copy's (`/tmp/parity-<copy>/port`) and
the database its own (`<copy>-db`), else it stops before any write.
"""

import os
import re
import subprocess

ADMIN = "PHID-USER-p2ejxxxls4jnndhjs4qb"
FAVICON = "PHID-FILE-4namtmkuazl6ee44a4ws"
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


def phid(fid):
    return f"PHID-FILE-paritytail500000{fid}"


def main():
    database = copy_database(os.environ)
    if mysql(database, "SELECT COUNT(*) FROM phabricator_file.file WHERE id BETWEEN 9501 AND 9508") != "0":
        raise SystemExit("the copy has files F9501 to F9508 already: seed a fresh copy")
    source = mysql(database, "SELECT storageHandle, contentHash, byteSize FROM "
                   f"phabricator_file.file WHERE phid = '{FAVICON}'")
    if not source:
        raise SystemExit(f"no favicon {FAVICON} on the copy")
    handle, content_hash, size = source.split("\t")
    # (id, name, author, view policy, profile, original, transform)
    files = [
        (9501, "preview-favicon", None, "users", False, FAVICON, "preview"),
        (9502, "thumbgrid-preview-favicon", None, "users", False, phid(9501), "thumbgrid"),
        (9503, "profile", None, "users", True, phid(9501), "profile"),
        (9504, "secret.png", ADMIN, "admin", False, None, None),
        (9505, "preview-secret.png", None, "admin", False, phid(9504), "preview"),
        (9506, "thumbgrid-preview-secret.png", None, "admin", False, phid(9505), "thumbgrid"),
        (9507, "loop-a.png", None, "users", False, phid(9508), "preview"),
        (9508, "loop-b.png", None, "users", False, phid(9507), "preview"),
    ]
    sql = [f"INSERT INTO phabricator_file.file_storageblob (id, data, dateCreated, dateModified) "
           f"SELECT {999500 + fid}, data, {WHEN}, {WHEN} FROM phabricator_file.file_storageblob "
           f"WHERE id = {int(handle)};" for fid, *_ in files]
    for fid, name, author, policy, profile, original, transform in files:
        metadata = '{"storage":[],"canCDN":1,' + ('"profile":true,' if profile else '') \
            + '"width":64,"height":64}'
        author_sql = f"'{author}'" if author else "NULL"
        explicit = 1 if author else 0
        sql.append(
            "INSERT INTO phabricator_file.file (id, phid, name, mimeType, byteSize, "
            "storageEngine, storageFormat, storageHandle, dateCreated, dateModified, authorPHID, "
            "secretKey, contentHash, metadata, ttl, isExplicitUpload, mailKey, viewPolicy, "
            f"isPartial, builtinKey, isDeleted) VALUES ({fid}, '{phid(fid)}', '{name}', "
            f"'image/png', {int(size)}, 'blob', 'raw', '{999500 + fid}', {WHEN + fid}, "
            f"{WHEN + fid}, {author_sql}, 'paritykey50000{fid}xx', '{content_hash}', "
            f"'{metadata}', NULL, {explicit}, 'paritymail5000{fid}xx', '{policy}', 0, NULL, 0);")
        if original:
            sql.append(
                "INSERT INTO phabricator_file.file_transformedfile (originalPHID, transform, "
                f"transformedPHID, dateCreated, dateModified) VALUES ('{original}', "
                f"'{transform}', '{phid(fid)}', {WHEN + fid}, {WHEN + fid});")
    mysql(database, "\n".join(sql))
    print("F9501 to F9508 written: thumbnails of the favicon F53's thumbnail, of a hidden "
          "file, and a loop")


if __name__ == "__main__":
    main()
