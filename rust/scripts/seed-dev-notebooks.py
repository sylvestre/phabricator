#!/usr/bin/env python3
"""Uploads Jupyter notebooks through PHP's `file.upload`, as the owner of
an API token, and prints their PHIDs: the files of
`rust/parity/ajax/file-notebooks.json` and the notebook pages of
`page-compare.py` (F149 to F153 on the copy they were checked on).

    rust/scripts/seed-dev-notebooks.py <api-token> [name...]

`PHAB_COMPARE_PROXY` names another stack, as in `page-compare.py`.
"""
import base64
import json
import os
import subprocess
import sys

PROXY = os.environ.get("PHAB_COMPARE_PROXY", "http://localhost:1090")

PNG = ("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5E"
       "rkJggg==")


def notebook(cells, nbformat=4):
    return {"nbformat": nbformat, "nbformat_minor": 5, "metadata": {}, "cells": cells}


def code(source, count=None, outputs=()):
    return {"cell_type": "code", "execution_count": count, "metadata": {}, "source": source,
            "outputs": list(outputs)}


def markdown(source):
    return {"cell_type": "markdown", "metadata": {}, "source": source}


NOTEBOOKS = {
    "analysis.ipynb": notebook([
        markdown(["# Analysis <of> data\n", "\n", "Some *text* & more.\n", "\n",
                  "Second paragraph."]),
        code(["import numpy as np\n", "x = np.arange(10)  # <comment>\n", "print(x)"], 1,
             [{"output_type": "stream", "name": "stdout", "text": ["[0 1 2]\n", "done\n"]}]),
        code(["x.sum()"], 2, [{"output_type": "execute_result", "execution_count": 2,
                               "data": {"text/plain": ["45"]}, "metadata": {}}]),
        code(["%%bash\n", "echo 'hi' > /tmp/x\n", "ls"], 3,
             [{"output_type": "stream", "name": "stderr", "text": "warning: <x>\n"}]),
        code("import os\nos.getcwd()", 4, [
            {"output_type": "display_data", "data": {"image/png": PNG, "text/plain": ["<Figure>"]},
             "metadata": {}},
            {"output_type": "display_data", "data": {"text/html": ["<b>bold</b>\n", "<i>x</i>"],
                                                     "text/plain": "x"}, "metadata": {}},
            {"output_type": "execute_result", "data": {"application/javascript": "alert(1)"},
             "metadata": {}},
            {"output_type": "error", "ename": "E", "evalue": "v", "traceback": [],
             "text": "trace"},
        ]),
        code([], None, []),
        markdown("A *single* string, no list"),
        code(["def f(a, b):\n", "    return a + b\n"], 5, []),
    ]),
    "v3.ipynb": notebook([markdown(["old"])], nbformat=3),
    "empty-cells.ipynb": notebook([]),
    "no-format.ipynb": {"cells": [markdown(["x"])]},
    "list.ipynb": [1, 2, 3],
}


def upload(name, data):
    params = {"name": name, "data_base64": base64.b64encode(data).decode(),
              "viewPolicy": "users", "__conduit__": {"token": sys.argv[1]}}
    out = subprocess.run(["curl", "-s", "-x", PROXY, "-H", "X-Phab-Skip-Rust: 1",
                          "--data-urlencode", "params=" + json.dumps(params),
                          "--data-urlencode", "output=json",
                          "http://phabricator.test/api/file.upload"],
                         capture_output=True, text=True).stdout
    return json.loads(out)["result"]


def main():
    names = sys.argv[2:] or list(NOTEBOOKS)
    for name in names:
        data = json.dumps(NOTEBOOKS[name], indent=1).encode()
        print(name, upload(name, data))


main()
