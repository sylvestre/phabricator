# Fallback audit (2026-12-21, branch `wip/fallback-audit`)

The parity corpora are nearly exhausted (writes 1122 / 0 / 0, web writes 1878 / 43 / 0 at `fabrique-20261221.4`), but Rust still hands many requests to PHP: a page answers `421` with `X-Phab-Fallback: <reason>` (`PageError::Fallback`, `fallback_response()`), and nginx replays it against PHP; a Conduit method, worker or shared crate returns `MethodError::Unsupported(<reason>)`, and PHP answers. The corpora only exercise some of these. This page lists every such site, groups them, estimates how often real users would hit each group, and says what was probed and ported.

## How the list is made

`rust/scripts/fallback-sites.py` finds every `Fallback(…)`, `fallback_response(…)` and `Unsupported(…)` outside tests, with its reason string (`<expr>` when the reason is passed along from a callee: "forwarded"), and prints the tables below (`--tsv` prints the sites themselves). Each site gets:

- an **area**, from its module;
- a **family**, from its reason, by the first matching rule of the script's `FAMILIES`;
- from the family, a **class**: (a) PHP by rule (MFA, passwords, OAuth, tokens, login, `/config/`), (b) not reproducible or PHP fails, (c) portable, (n) not applicable to Mozilla's install (configuration it doesn't use: read-only mode, cluster storage, other mailers, custom fields...);
- a **frequency**: *common* (real users hit it every day: pagers, query strings on list pages, saved queries), *medium* (Ajax and workflow variants, orders), *rare* (malformed input, unusual data, odd configuration);
- a **size** for class (c): S (< 1 h), M (half a day), L (a day or more).

The rules are keyword heuristics: they sort 3,300 sites into families a reader can check, not a verdict per site. The "Most frequent reasons" columns show what each family holds. The hand-written ranking below is what matters for planning.

## Summary

At the tag (before the ports below), 3,330 sites: 2,307 web (421), 1,023 Conduit, workers and shared crates (`Unsupported`).

| Class | Sites | |
|---|---|---|
| (a) by rule | 87 | auth: MFA, passwords, OAuth, one-time and Conduit tokens, BMO login, certificates |
| (b) PHP fails / not reproducible | 19 | PHP's warnings and unhandled exceptions |
| (c) portable | 2,720 | below |
| (n) not applicable | 171 | read-only mode, cluster databases and storage, Celerity maps, other mailers, custom fields |
| forwarded | 333 | a reason from a callee, counted at its origin |

| Frequency | Sites |
|---|---|
| common | 241 |
| medium | 116 |
| rare | 2,640 |

Most portable sites are rare: malformed input (594 sites: IDs which aren't integers, lists which aren't lists, huge limits), unusual data (`other`, 1,026: "revisions without an author", "a commit which vanished"), objects or policies Rust can't describe (245), and features not ported (396: inline comments which don't load, hunks Rust can't read, Herald fields). Each of those is a small branch of a page or method real users seldom reach; together they are the long tail and are not worth porting one by one.

The common ones are few families, but each covers whole pages for many users:

### What real users hit, ranked

| # | Fallback | Where | Who hits it | Class / size | State |
|---|---|---|---|---|---|
| 1 | **Saved and reordered queries** ("saved search queries", "saved global searches", "saved global search scopes") | every Differential page (the revision page, diffs, changesets, edit forms: `revision_list::application_menu`), every list page through `search_page::Engine::check`, and **every page** for a viewer with a saved fulltext query or a search scope other than "all"/"application" (`phui::page::Chrome::load`) | every user who saved a Differential query or a global search, or chose the "Open Documents" scope: likely most active reviewers | (c) M | **ported** (below): navigation and scope menu with named queries; pinned queries, a saved default query and the "Saved Queries" page stay PHP's |
| 2 | **Pagers of list pages** ("a search query" for `?after=`/`?before=`, "more than a page of …") | every builtin query of every search engine: `/differential/query/all/` and `authored/` (Mozilla has far more than 100 revisions: the first page itself fell back), `/people/` (thousands of users), `/file/`, `/project/`, Herald rules, repositories, commits, builds, dashboards, notifications | anyone browsing a list past its first page, and on production the first page of the big lists | (c) S per list | **ported** for revisions (builtin and saved queries), people and files; the other lists are S each (same helpers) |
| 3 | **Query strings PHP saves a query from** (`/differential/?authors=…`, `?order=` on the default query) | every search engine | links built by hand or by tools; less common than pagers | (c) M (a GET which writes a `search_savedquery` row, as `wip/sweep` did for posts) | left |
| 4 | **Logged-out viewers** ("logged out", "the logged-out chrome of public installs") | every page, as Mozilla's install is public (`policy.allow-public`) | every anonymous reader with the opt-in cookie | (c) L (the anonymous viewer through every policy check and the public chrome) | left |
| 5 | **Ajax variants of pages** ("Quicksand and Ajax requests", "a query string" for `?large=true`, "timelines without quote targets") | `/D…?__ajax__`, Quicksand navigation (only with the persistent chat column, which Mozilla doesn't install), "Show Older" on long timelines, `?large=true` | medium | (c) S–M each | left |
| 6 | **Query parameters on object pages** ("query parameters" on `/H…`, `/F…`, `/project/view/…`, `/p/…`, Diffusion's browse and history `?offset=`) | links with tracking parameters, Diffusion's history pager | medium (Diffusion's history pager is common for repository browsers) | (c) S each | left |
| 7 | **Long timelines** ("more than a page of transactions", "pages of newer transactions") | revisions with more than 100 events | old, busy revisions | (c) M | left |
| 8 | **Profile images and favicons PHP must cache** | every page whose chrome or list shows a profile image without its cached thumbnail | a user who uploaded a picture PHP never resized | (c) M (writes a file transform) | left |

The Ajax endpoints the pages call all the time (hovercards, typeaheads, the notification menu) are Rust's already: they answer 200 without `X-Phab-Style`, so `page-compare.py` reports them as PHP's (see the probe).

### Conduit

The `Unsupported` sites of Conduit methods are almost all malformed input (huge limits, lists which aren't lists, IDs which aren't integers: 305 sites) and unusual data; arc, moz-phab and Lando send well-formed calls, which the write corpora (1122 / 0 / 0) and `phab-replay` cover. The common one is the same as the web's: **saved or builtin queries** (`queryKey` of `*.search`, "saved or builtin queries", `phab-conduit/src/search.rs`), which moz-phab doesn't use; and **order vectors** / "the relevance order" (11 sites). None is worth porting before the web families above.

## Probe

`page-compare.py --style phabricator --viewer-pages common <alice's phsid>` compares `COMMON_PAGES`: the GET variants of common pages listed above (pagers, parameters, Ajax endpoints), on a fresh copy. PROBE_RESULTS

## Ported

PORTED

## Per area

The tables `fallback-sites.py` printed at the tag, by area. "forwarded" sites pass a callee's reason along.

AREAS
