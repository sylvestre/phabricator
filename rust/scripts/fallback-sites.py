#!/usr/bin/env python3
"""Lists the places where Rust hands a request to PHP, for `FALLBACK_AUDIT.md`.

    rust/scripts/fallback-sites.py [--tsv] [rust/]

Finds every `PageError::Fallback(...)`, `fallback_response(...)` (web: a 421
with `X-Phab-Fallback`) and `MethodError::Unsupported(...)` (Conduit,
workers and the shared crates: PHP answers) outside tests, with the reason
string when it is a literal (`<expr>` otherwise: a reason passed along from
a callee). Each site gets an area (from its module), a family (from its
reason, by the first rule of `FAMILIES` which matches) and, from the family,
a class and how often real users would hit it:

- class (a): PHP by rule (MFA, passwords, OAuth, tokens, login, `/config/`);
- class (b): not reproducible, or PHP fails (its warnings, exceptions);
- class (c): portable;
- class (n): not applicable to Mozilla's install (configuration it doesn't
  use: read-only mode, cluster storage, other mailers...).

`--tsv` prints the sites themselves (file, line, kind, area, family, reason);
without it, the Markdown tables of the audit.
"""

import os
import re
import sys
from collections import Counter, defaultdict

CALL = re.compile(
    r"(?<![\w])(PageError::Fallback|Fallback|MethodError::Unsupported|Unsupported"
    r"|fallback_response)\(\s*", re.S)
LITERAL = re.compile(r'"((?:[^"\\]|\\.)*)"', re.S)
# Patterns, type definitions and forwarding which aren't sites.
SKIP_TOKENS = {"_", "&'static str", "String", "pub &'static str", "pub(crate"}

# (family, regex on the reason, class, frequency, size of a port)
FAMILIES = [
    ("csrf", r"csrf", "c", "rare", "S"),
    ("by rule: auth", r"mfa|multi-factor|\bfactor|totp|password|bcrypt|oauth|one-time|\bonce\b"
     r"|certificate|\blogin\b|logout|registration|\bsession|high security|email verif"
     r"|external account|\bbmo\b|auth provider|invite|api token|conduit token|\btoken key"
     r"|challenge|signed request|cluster api", "a", "rare", "-"),
    ("install config", r"read-only|celerity|cluster|storage engine|\bs3\b|chunk|encrypted"
     r"|local disk|cookie-prefix|mailer|\bses\b|lock-log|timezone|[a-z]+\.[a-z-]+\.?[a-z-]*"
     r"(?<!\.\.)$|custom field|differential\.fields|\.fields", "n", "rare", "-"),
    ("PHP fails", r"php's warning|php fails|unhandled|exception|php's error|a 500", "b",
     "rare", "-"),
    # The edges of the pagers ported on 2026-12-21 (`wip/common-fallbacks`):
    # cursors PHP's query refuses or which aren't in the list Rust pages,
    # lists too long to page in memory.
    ("pager edges", r"invalid cursor|cursor outside|unusual cursor|several cursors|cursors? on a"
     r" bucketed|past one round|more than ten pages|cursors the viewer|pager links rust"
     r"|archived spaces on paged", "c", "rare", "S"),
    ("saved queries", r"saved (search |revision |notification |)quer|named quer|pinned"
     r"|reordered", "c", "common", "M"),
    ("query strings", r"query string|query parameter|^parameters|with parameters"
     r"|a search query|search queries|unusual saved query", "c", "common", "S-M"),
    ("pagers", r"cursor|pager|more than a page|a page of|older|newer transactions|offset"
     r"|\bafter\b|\bbefore\b", "c", "common", "S-M"),
    ("order", r"\border\b|relevance", "c", "medium", "S"),
    ("Ajax / workflow", r"workflow|quicksand|ajax|dialog", "c", "medium", "S"),
    ("malformed input", r"unusual|huge|not integers|not a map|not lists|which are not|which "
     r"aren't|isn't a|aren't|other than strings|longer than|carriage|malformed|invalid|"
     r"negative|out of range|not ascii|not base32|without a list|not a phid|not a dictionary"
     r"|nested|sent as objects|float", "c", "rare", "S"),
    ("visibility / policies", r"can't see|cannot see|policy|policies|visible|space|"
     r"capabilit|may not|can't edit|can't use|permission|omnipotent", "c", "rare", "M"),
    ("PHP refuses", r"refuse|reject|without effect|no effect|no_effect|validation|error",
     "c", "rare", "S-M"),
    ("not ported", r"not ported|rust can't|rust doesn't|php must|cache|not yet|unknown"
     r"|don't load|doesn't load|which don't|not drawn|not shown", "c", "rare", "M-L"),
]


def area(path):
    p = path.replace("crates/", "").replace("phab-web/src/", "web/")
    rules = [
        ("Differential", r"differential|revision|diff_|changeset|inline|web_edit|comment_edit"
         r"|relationships|legacy|review_helper|jupyter|raw_diff"),
        ("Diffusion", r"diffusion"),
        ("Harbormaster", r"harbormaster"),
        ("Herald", r"herald"),
        ("Dashboards and menus", r"dashboard|profile_menu|home_page|favorites|portal"),
        ("Files", r"files|lightbox|file_"),
        ("People, settings and auth", r"people|settings|login|auth|user"),
        ("Projects", r"project"),
        ("Feed and notifications", r"feed|notification"),
        ("Transactions and edit engines", r"transactions|edit_engine|editengine|timeline"),
        ("Conduit core", r"phab-conduit|apps/conduit"),
        ("Workers", r"bins/phab-worker|apps/metamta|apps/search"),
        ("Search, flags, subscriptions, policies", r"search|flag|subscription|polic|datasource"
         r"|typeahead|hovercard"),
        ("System and other apps", r"system|apps/config|daemon|mail|spaces"),
    ]
    for name, rule in rules:
        if re.search(rule, p):
            return name
    return "Shared (rendering, remarkup, routing)"


def family(reason):
    if reason.startswith("<"):
        return ("forwarded", "-", "-", "-")
    lower = reason.lower()
    for name, rule, cls, freq, size in FAMILIES:
        if re.search(rule, lower):
            return (name, cls, freq, size)
    return ("other", "c", "rare", "M")


def sites(root):
    for directory, _, files in os.walk(root):
        if "/tests" in directory or "/target" in directory or "/parity" in directory:
            continue
        for name in files:
            if not name.endswith(".rs"):
                continue
            path = os.path.join(directory, name)
            source = open(path, encoding="utf-8").read()
            tests = re.search(r"#\[cfg\(test\)\]\s*mod tests", source)
            if tests:
                source = source[:tests.start()]
            for match in CALL.finditer(source):
                rest = source[match.end():match.end() + 400]
                literal = LITERAL.match(rest)
                if literal:
                    reason = re.sub(r"\\\n\s*", "", literal.group(1))
                else:
                    token = re.match(r"[^,)\n]*", rest).group(0).strip()
                    if token in SKIP_TOKENS or token.startswith("_") or not token:
                        continue
                    reason = f"<{token}>"
                kind = "web" if "allback" in match.group(1) else "conduit"
                line = source.count("\n", 0, match.start()) + 1
                yield os.path.relpath(path, root), line, kind, reason


def main():
    args = sys.argv[1:]
    tsv = "--tsv" in args
    args = [arg for arg in args if arg != "--tsv"]
    root = args[0] if args else os.path.join(os.path.dirname(__file__), "..")
    rows = []
    for path, line, kind, reason in sites(root):
        fam = family(reason)
        rows.append((path, line, kind, area(path), fam, reason))
    if tsv:
        for path, line, kind, where, fam, reason in rows:
            print(f"{path}\t{line}\t{kind}\t{where}\t{fam[0]}\t{reason}")
        return
    print(f"{len(rows)} sites: {sum(r[2] == 'web' for r in rows)} web (421), "
          f"{sum(r[2] == 'conduit' for r in rows)} Conduit, workers and shared "
          "(`Unsupported`).\n")
    by_class = Counter(r[4][1] for r in rows)
    by_freq = Counter(r[4][2] for r in rows)
    print("| Class | Sites |\n|---|---|")
    for cls in ("a", "b", "c", "n", "-"):
        print(f"| {cls} | {by_class[cls]} |")
    print("\n| Frequency | Sites |\n|---|---|")
    for freq in ("common", "medium", "rare", "-"):
        print(f"| {freq} | {by_freq[freq]} |")
    print("\n| Family | Class | Frequency | Size | Web | Conduit |\n|---|---|---|---|---|---|")
    fams = defaultdict(Counter)
    for r in rows:
        fams[r[4]][r[2]] += 1
    for fam, counts in sorted(fams.items(), key=lambda kv: -sum(kv[1].values())):
        print(f"| {fam[0]} | {fam[1]} | {fam[2]} | {fam[3]} | {counts['web']} | "
              f"{counts['conduit']} |")
    areas = defaultdict(list)
    for r in rows:
        areas[r[3]].append(r)
    for name in sorted(areas, key=lambda a: -len(areas[a])):
        group = areas[name]
        print(f"\n### {name} ({len(group)} sites)\n")
        print("| Family | Sites | Most frequent reasons (sites) |\n|---|---|---|")
        by_family = defaultdict(Counter)
        for r in group:
            by_family[r[4][0]][r[5]] += 1
        for fam, reasons in sorted(by_family.items(), key=lambda kv: -sum(kv[1].values())):
            top = "; ".join(f"{reason.replace('|', '/')} ({n})"
                            for reason, n in reasons.most_common(6))
            print(f"| {fam} | {sum(reasons.values())} | {top} |")


if __name__ == "__main__":
    main()
