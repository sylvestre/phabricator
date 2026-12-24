#!/usr/bin/env python3
"""Tallies the fallback reasons of census outputs by the area of the code
which gives them: which pages real data sends to PHP *because of* shared
code (remarkup, handles, the page shell, routing, error pages), whatever
application draws the page.

    rust/scripts/fallback-tally.py [--area <regex>] <sweep.tsv>...

Each input is a `fallback-sweep.py --tsv` output (viewer, kind, URL,
status, reason) of any mode. A reason is matched against the reasons of
`fallback-sites.py`'s sites (every `Fallback(…)`, `fallback_response(…)`
and `Unsupported(…)`): a reason given by a site of several areas counts
for each of them; a reason no site gives literally (a forwarded or
formatted one) counts as "(no literal site)". `--area` keeps the areas
matching the regex (default: `Shared`). The output ranks the reasons by
the pages (distinct URLs) they send to PHP, with requests (viewer and
URL), the census kinds and modes they come from, and example URLs.
"""

import argparse
import collections
import importlib.util
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))


def site_areas():
    """The areas of each literal reason, from `fallback-sites.py`."""
    spec = importlib.util.spec_from_file_location(
        "fallback_sites", os.path.join(HERE, "fallback-sites.py"))
    sites = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(sites)
    areas = collections.defaultdict(set)
    for path, _line, _kind, reason in sites.sites(os.path.join(HERE, "..")):
        areas[reason].add(sites.area(path))
    return areas


def natural(url):
    return [int(part) if part.isdigit() else part for part in re.split(r"(\d+)", url)]


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--area", default="Shared")
    parser.add_argument("tsv", nargs="+")
    args = parser.parse_args()
    areas = site_areas()
    keep = re.compile(args.area)
    by_reason = collections.defaultdict(lambda: [set(), 0, collections.Counter(), set()])
    totals = collections.Counter()
    for path in args.tsv:
        mode = os.path.basename(path)
        for line in open(path, encoding="utf-8", errors="replace"):
            fields = line.rstrip("\n").split("\t")
            if len(fields) < 5 or not fields[4]:
                continue
            _viewer, kind, url, _status, reason = fields[:5]
            where = areas.get(reason) or {"(no literal site)"}
            totals["fall back"] += 1
            if not any(keep.search(area) for area in where):
                continue
            totals["kept"] += 1
            entry = by_reason[reason]
            entry[0].add(url)
            entry[1] += 1
            entry[2][kind] += 1
            entry[3].add(mode)
    print("| Reason | Areas | Pages | Requests | Kinds | Census | Examples |")
    print("|---|---|---|---|---|---|---|")
    for reason, (urls, count, kinds, modes) in sorted(
            by_reason.items(), key=lambda item: (-len(item[1][0]), -item[1][1], item[0])):
        where = ", ".join(sorted(areas.get(reason) or {"(no literal site)"}))
        examples = ", ".join(f"`{u}`" for u in sorted(urls, key=natural)[:3])
        kinds_text = ", ".join(k for k, _ in kinds.most_common(3))
        print(f"| {reason} | {where} | {len(urls)} | {count} | {kinds_text} | "
              f"{', '.join(sorted(modes))} | {examples} |")
    print(f"\n{totals['kept']} of {totals['fall back']} requests falling back "
          f"have a reason of an area matching `{args.area}`.", file=sys.stderr)


if __name__ == "__main__":
    main()
