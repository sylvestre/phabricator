#!/bin/bash
# Seeds a parity copy with files of every kind Diffusion's document engines
# show, for `page-compare.py --viewer-pages diffusion-files` (see
# `DIFFUSION_FILE_PAGES`): R2 gets a branch `files` (on master) whose
# commit adds code in several languages, text, Markdown and Remarkup,
# JSON, a notebook, a PDF, images, binaries (small, and larger than the
# hexdump engine's megabyte), text larger than the highlighting limit,
# text which isn't UTF-8, an empty file, CRLF lines and names with
# spaces, semicolons and dollars; then a second commit which changes
# some of them (for `change/` and `browse/<path>;<commit>`), and a branch
# `json` with JSON documents of floats and an empty list.
#
#   source /tmp/parity-<prefix>/env.sh
#   rust/scripts/seed-diffusion-files.sh
#
# Run it once, on a fresh copy, after the other comparisons: R2's branch
# list changes.
set -euo pipefail

: "${PHAB_COMPARE_PHP:?source the env.sh of the copy first}"

docker exec -i "$PHAB_COMPARE_PHP" python3 - <<'EOF'
import base64
import json
import os
import subprocess
import zlib

os.chdir("/var/repo/2")
env = dict(os.environ, GIT_AUTHOR_NAME="seed", GIT_AUTHOR_EMAIL="seed@example.com",
           GIT_COMMITTER_NAME="seed", GIT_COMMITTER_EMAIL="seed@example.com",
           GIT_AUTHOR_DATE="1700000000 +0000", GIT_COMMITTER_DATE="1700000000 +0000",
           GIT_INDEX_FILE="/tmp/seed-diffusion-files.index")


def git(*args, data=None):
    done = subprocess.run(["git", *args], input=data, capture_output=True, env=env, check=True)
    return done.stdout.decode().strip()


def png(width, height):
    """A PNG of one color, which GD measures."""
    def chunk(kind, body):
        return (len(body).to_bytes(4, "big") + kind + body
                + zlib.crc32(kind + body).to_bytes(4, "big"))
    rows = b"".join(b"\x00" + b"\xff\x80\x00" * width for _ in range(height))
    return (b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", width.to_bytes(4, "big") + height.to_bytes(4, "big")
                    + b"\x08\x02\x00\x00\x00")
            + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


GIF = base64.b64decode("R0lGODlhAQABAIAAAP///wAAACH5BAEAAAAALAAAAAABAAEAAAICRAEAOw==")
PDF = b"""%PDF-1.4
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 72 72] >> endobj
trailer << /Root 1 0 R >>
%%EOF
"""
NOTEBOOK = json.dumps({
    "cells": [
        {"cell_type": "markdown", "metadata": {}, "source": ["# A notebook\n", "Some *text*."]},
        {"cell_type": "code", "execution_count": 1, "metadata": {}, "outputs": [
            {"name": "stdout", "output_type": "stream", "text": ["2\n"]}],
         "source": ["print(1 + 1)"]},
    ],
    "metadata": {"language_info": {"name": "python"}},
    "nbformat": 4, "nbformat_minor": 2,
}, indent=1).encode()

files = {
    "src/main.c": b"#include <stdio.h>\n\n/* Says hello. */\nint main(void) {\n"
                  b"    printf(\"hello <world> & co\\n\");\n    return 0;\n}\n",
    "src/tool.py": b"#!/usr/bin/env python3\n\"\"\"A tool.\"\"\"\n\n\ndef main():\n"
                   b"    print('hello')  # a comment\n\n\nif __name__ == '__main__':\n    main()\n",
    "src/app.js": b"// An app.\nfunction add(a, b) {\n  return a + b;\n}\nexport default add;\n",
    "src/lib.rs": b"//! A library.\n\npub fn answer() -> u32 {\n    42\n}\n",
    "src/style.css": b"body {\n  color: #333;\n}\n",
    "src/page.html": b"<!DOCTYPE html>\n<html><body><p class=\"x\">Hi</p></body></html>\n",
    "src/script.sh": b"#!/bin/sh\necho \"$HOME\"\n",
    "src/index.php": b"<?php\n\necho 'hello';\n",
    "Makefile": b"all:\n\tcc -o main src/main.c\n",
    "notes.txt": b"Plain text, with <markup> & \"quotes\".\nA second line.\n",
    "README.md": b"# Files\n\nA **Markdown** file with `code`.\n",
    "doc.remarkup": b"= A Remarkup document =\n\nSome **bold** text.\n",
    "data.json": b"{\"a\": [1, 2, {\"b\": null}], \"c\": \"d\"}\n",
    "list.json": b"[1, 2, 3]\n",
    "notebook.ipynb": NOTEBOOK,
    "doc.pdf": PDF,
    "images/logo.png": png(3, 2),
    "images/pixel.gif": GIF,
    "images/icon.svg": b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1\" height=\"1\"/>\n",
    "bin/blob.bin": bytes(range(256)) * 4,
    "bin/large.bin": bytes(range(256)) * 4500,
    "large.txt": b"".join(b"line %06d of a large text file, past the highlighting limit\n" % i
                          for i in range(5000)),
    "latin1.txt": "caf\u00e9 cr\u00e8me br\u00fbl\u00e9e\n".encode("latin-1"),
    "empty.txt": b"",
    "crlf.txt": b"first line\r\nsecond line\r\n",
    "no-newline.c": b"int x = 1;",
    "dir with space/a file.txt": b"spaces\n",
    "odd/semi;colon.txt": b"semicolon\n",
    "odd/dollar$sign.c": b"int dollar;\n",
    "odd/percent%20.txt": b"percent\n",
    "src/many.py": b"".join(b"x%d = %d\n" % (i, i) for i in range(1, 61)),
}
git("read-tree", "master")
for path, data in sorted(files.items()):
    blob = git("hash-object", "-w", "--stdin", data=data)
    git("update-index", "--add", "--cacheinfo", f"100644,{blob},{path}")
first = git("commit-tree", git("write-tree"), "-p", git("rev-parse", "master"),
            "-m", "Add files of every kind")
changed = {
    "src/main.c": files["src/main.c"].replace(b"return 0;", b"return 1;"),
    "notes.txt": files["notes.txt"] + b"A third line.\n",
    "images/logo.png": png(4, 4),
    "bin/blob.bin": bytes(range(255, -1, -1)) * 4,
}
for path, data in sorted(changed.items()):
    blob = git("hash-object", "-w", "--stdin", data=data)
    git("update-index", "--add", "--cacheinfo", f"100644,{blob},{path}")
second = git("commit-tree", git("write-tree"), "-p", first, "-m", "Change some files")
git("branch", "-f", "files", second)
# A branch `json` on `files` with JSON the engine writes floats of, and an
# empty list PHP explains with a message.
more = {
    "floats.json": b"{\"pi\": 3.14159, \"big\": 1e25, \"small\": 1.5e-7, \"half\": -0.5,"
                   b" \"one\": 1.0, \"large\": 12345678901234567890}\n",
    "empty-list.json": b"[]\n",
}
for path, data in sorted(more.items()):
    blob = git("hash-object", "-w", "--stdin", data=data)
    git("update-index", "--add", "--cacheinfo", f"100644,{blob},{path}")
third = git("commit-tree", git("write-tree"), "-p", second, "-m", "Add JSON documents")
git("branch", "-f", "json", third)
os.remove("/tmp/seed-diffusion-files.index")
print(f"seed-diffusion-files: branch files at {second} (first commit {first}), json at {third}")
EOF
