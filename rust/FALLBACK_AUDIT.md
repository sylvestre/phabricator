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

**What's left and why** (after `wip/common-tail`): of the eight rows, #1, #2, #3, #6 and #7 are ported for every page Rust draws; what remains of them is narrow: saved queries with parameters Rust doesn't run (relative dates such as `7 days ago`, which PHP reads with `strtotime()`; IDs and PHIDs, which only Conduit sets; spaces; function tokens other than `viewer()`, `open()` and `closed()`: `members()`, `viewerprojects()`, `any()`, `not()`, `exact()`...; the relevance order), the saved queries of engines whose saved pages Rust doesn't draw (repositories, identities, Harbormaster, dashboards, webhooks, edit engines, spaces), the default page of those engines when the viewer made a named query their default, the advanced search of a named query, the repository home page's pager (its links go to the browse page), timelines of objects whose page isn't Rust's, and object pages' parameters on pages users seldom reach with them (diffs, changesets, transaction dialogs, edit forms prefilled from the URI). #4 (logged-out viewers) is another branch's (`wip/logged-out`, then `wip/logged-out-2`). #5's Quicksand needs the persistent chat column Mozilla doesn't install. #8's cache writes are Rust's since `wip/image-cache` (what's left draws images with GD, which Rust can't match byte for byte, or depends on handles PHP loads without drawing them). The 117 "medium" sites are almost all Ajax and workflow variants of dialogs (one site per dialog: a workflow request, Quicksand, the refusals of a dialog), each reached only by a click inside a page whose plain version is Rust's; they are left, as is the "rare" tail. The site count grows (3,380 → 3,446) because each newly ported path keeps its own narrow guards (saved queries 65 → 99: one per parameter Rust doesn't run, per engine), not because new pages fall back.

| # | Fallback | Where | Who hits it | Class / size | State |
|---|---|---|---|---|---|
| 1 | **Saved and reordered queries** ("saved search queries", "saved global searches", "saved global search scopes") | every Differential page (the revision page, diffs, changesets, edit forms: `revision_list::application_menu`), every list page through `search_page::Engine::check`, and **every page** for a viewer with a saved fulltext query or a search scope other than "all"/"application" (`phui::page::Chrome::load`) | every user who saved a Differential query or a global search, or chose the "Open Documents" scope: likely most active reviewers | (c) M | **ported** (below): navigation and scope menu with named queries; since `wip/common-tail` the pages of named queries, pinned queries, the default page a pinned or first named query makes and the "Saved Queries" page with personal, global, disabled and pinned queries (Differential, people, projects, Herald, files, feed, commits); engines whose saved pages aren't Rust's stay PHP's for named defaults |
| 2 | **Pagers of list pages** ("a search query" for `?after=`/`?before=`, "more than a page of …") | every builtin query of every search engine: `/differential/query/all/` and `authored/` (Mozilla has far more than 100 revisions: the first page itself fell back), `/people/` (thousands of users), `/file/`, `/project/`, Herald rules, repositories, commits, builds, dashboards, notifications | anyone browsing a list past its first page, and on production the first page of the big lists | (c) S per list | **ported** for every list Rust draws (`wip/fallback-audit`: revisions, people, files; `wip/common-fallbacks`: projects, Herald rules and transcripts, notifications, feed `before`, commits, repositories, buildables, builds, dashboards, panels); and (`wip/fallback-tail`) build plans (sorted by name), spaces, the bucketed queries ("Active Audits", the Differential dashboard: buckets of 1,000 with PHP's "Buckets Overflowing" warning) and cursors which name no object (PHP's "Query Errors" page) on every list Rust pages; and (`wip/common-tail`) the offset pagers of Diffusion's tags, branches and directories; cursors of objects the viewer can't see on lists paged in memory stay PHP's |
| 3 | **Query strings PHP saves a query from** (`/differential/?authors=…`, `?order=` on the default query) | every search engine | links built by hand or by tools; less common than pagers | (c) M (a GET which writes a `search_savedquery` row, as `wip/sweep` did for posts) | **ported** for Differential (`wip/common-fallbacks`: the same `search_savedquery` row, compared row for row); for people (`wip/fallback-tail`: the same row, alice and admin, and the saved query's page); and (`wip/ranking-leftovers`) for projects, Herald rules, files, the feed and Diffusion's commits (the same row as PHP's, row for row as alice and admin, and the saved queries' pages); parameters Rust doesn't run (fulltext, dates, IDs, spaces, depths, responsible users, slugs in project fields, subscribers) stay PHP's, before writing when Rust can tell from the request. Named queries' pages now ignore plain parameters like PHP. Since `wip/common-tail`, Differential runs fulltext queries, creation dates (epochs and `YYYY-MM-DD`) and buckets, on saved pages and on the default page with parameters |
| 4 | **Logged-out viewers** ("logged out", "the logged-out chrome of public installs") | every page, as Mozilla's install is public (`policy.allow-public`) | every anonymous reader with the opt-in cookie | (c) L (the anonymous viewer through every policy check and the public chrome) | **partly ported** (`wip/logged-out`): the anonymous viewer (`PublicViewer`, GET and HEAD on a public install, PHP's anonymous `phsid` cookie), the public chrome, and in the Phabricator style the home page, the feed, profiles, revisions, files, Herald rules and the revision lists' "All Revisions"; every object a visitor can't see, every page PHP draws only for users, projects, Diffusion, posts and the modern style stay PHP's (its login page). Fallback sites 3,369 → 3,386 (common 222 → 223): explicit "logged out" guards on the branches Rust doesn't draw for visitors. Then `wip/logged-out-2`: Diffusion (repository lists, home, browse, history, branches, tags, commits and the commit list), projects (lists, profiles, manage pages), restricted reviewers in the revision lists, and PHP's login page itself (when Rust login is on) for objects a visitor can't see and for `/settings/` and `/notification/`; see below. Anonymous probe 18 / 25 / 0 → 34 / 9 / 0 on the same 43 pages. Then `wip/logged-out-6`: the Ajax visitors post (changesets with ephemeral view state, hovercards, typeaheads, file documents, revisions' "Show Older"), file pages with an engine, diff changeset lists, Harbormaster plans and steps (builds, logs and results: their 404s), login links of paths with a semicolon; the anonymous visitor's census 36,830 → 20,211 requests to PHP (below); then `wip/logged-out-7`: the login page and "Login Required" dialog of every controller PHP shows only to users that Rust routes (people's administration, Herald's forms, project menus, Harbormaster's forms, edit engines, revision forms, settings, notifications), visitors' 404s of missing revisions, files, rules, plans and steps, file policy dialogs; the census 5,487 → 1,320 requests to PHP (below); then `wip/logged-out-8`: visitors without a session cookie (the "Login Required" dialog with PHP's anonymous session), the dialog's CSRF exception, visitors' changeset loads and last modified columns without the session's token, Files' users-only dialogs, flags and custom policies, public files' transforms and referenced files, hidden revisions' and projects' handles, Home's menu forms; the census (with and without a session cookie) 52,442 → 1,090 requests to PHP (below) |
| 5 | **Ajax variants of pages** ("Quicksand and Ajax requests", "a query string" for `?large=true`, "timelines without quote targets") | `/D…?__ajax__`, Quicksand navigation (only with the persistent chat column, which Mozilla doesn't install), "Show Older" on long timelines, `?large=true` | medium | (c) S–M each | **partly ported** (`wip/common-fallbacks`): `/D…?__ajax__` and `?large=` (the same page, kept in the download link); "Show Older" without view data is class (b) (PHP's `RuntimeException`); Quicksand left. JX.Workflow dialogs (`wip/workflows`): the dialogs real pages open (upload, time zone, close details, custom policy), PHP's 404 page to workflow requests about objects which don't exist, the inline editor's `new`, `reply` and `edit`; the rest of the family is rare (below) |
| 6 | **Query parameters on object pages** ("query parameters" on `/H…`, `/F…`, `/project/view/…`, `/p/…`, Diffusion's browse and history `?offset=`) | links with tracking parameters, Diffusion's history pager | medium (Diffusion's history pager is common for repository browsers) | (c) S each | **ported** (`wip/common-fallbacks`) for `/p/…`, `/project/profile/…`, `/H…`, `/F…` (parameters but `AphrontRequest`'s own) and Diffusion's history `?offset=` (`PHUIPagerView`); and (`wip/fallback-tail`) directory browse pages with the parameters PHP's controller doesn't read (ignored like PHP); `grep`, `offset`, `lint` and the file pages' parameters (`before`, `view`, line ranges: file pages aren't ported) left; since `wip/common-tail` the revision page ignores plain parameters (kept in the download link) and directories read `offset` |
| 7 | **Long timelines** ("more than a page of transactions", "pages of newer transactions") | revisions with more than 100 events | old, busy revisions | (c) M | **ported** (`wip/timelines-images`): revisions and Herald rules (the page and the older pages), Harbormaster's pages without a comment form (the page); since `wip/fallback-tail` build plans' older pages and `before` cursors (revisions, rules, plans); since `wip/ranking-leftovers` build steps', dashboards' and panels' older pages, and files (the page with its comment form's quote target, and the older pages); projects, users, commits and other objects whose timelines Rust doesn't draw stay PHP's |
| 8 | **Profile images and favicons PHP must cache** | every page whose chrome or list shows a profile image without its cache row; every page when the general cache lost the favicons (collected after 30 days: PHP, which finds them in APC, writes them again only from a PHP-FPM which just started) | users without a cache row (new users, a new CDN URI, a new picture); every viewer once a month | (c) M (cache writes) | **ported** (`wip/timelines-images`, `wip/image-cache`): pictures whose file is gone (PHP's default image), the viewer's menu picture without a cache row; since `wip/image-cache` Rust writes the `user_cache` rows of the URIs it computes (handles, the menu, `user.whoami`, `user.query`) and the favicons' `cache_general` rows from the transforms PHP stored (pages, `/favicon.ico`). Left: avatars PHP composes (GD; the glyph pack depends on PHP's directory listing order), favicons PHP draws (no stored transform) or whose template it creates, custom favicons, the viewer's stale row on a page which doesn't draw their picture first |

The Ajax endpoints the pages call all the time (hovercards, typeaheads, the notification menu) are Rust's already: they answer 200 without `X-Phab-Style`, so `page-compare.py` reports them as PHP's (see the probe).

### Conduit

The `Unsupported` sites of Conduit methods are almost all malformed input (huge limits, lists which aren't lists, IDs which aren't integers: 305 sites) and unusual data; arc, moz-phab and Lando send well-formed calls, which the write corpora (1122 / 0 / 0) and `phab-replay` cover. The common one was the same as the web's: **saved or builtin queries** (`queryKey` of `*.search`, "saved or builtin queries", `phab-conduit/src/search.rs`), which moz-phab doesn't use; and **order vectors** / "the relevance order" (11 sites). `wip/conduit-queries` ported both for every `*.search` method Rust answers, with PHP's cursors (see "Ported by `wip/conduit-queries`"); what remains are narrow sites: saved dates, saved queries of another engine or with a huge limit, order vectors which are no builtin order's, the relevance order of fulltext queries, cursors on objects hidden by a parent, a space or a repository.

## Probe

`page-compare.py --style phabricator --viewer-pages common <alice's phsid>` compares `COMMON_PAGES`: the GET variants of common pages listed above (pagers, parameters, Ajax endpoints), on a fresh copy. Rust's own answers (asked directly, `X-Phab-Fallback` read from Rust's response, as nginx hides it once it replays) are what counts: the Ajax endpoints answer without `X-Phab-Style`, so the script reports them as PHP's.

| | Same as PHP | Answered by PHP (page-compare) | of which Rust's 421 | DIFFERENT |
|---|---|---|---|---|
| At the tag (fab70, fresh) | 8 | 43 | 32 | 0 |
| `wip/fallback-audit` (fab71, fresh) | 15 | 36 | 25 | 0 |
| `wip/common-fallbacks` (fab71, fresh; 76 pages, 25 added) | 56 | 20 | 9 | 0 |

The 11 others are the Ajax endpoints Rust already answers (4 hovercards, 6 typeaheads, the notification menu). The 25 left: the default query with parameters (PHP saves a query: 4), the cursor pages of the other lists (projects, Herald rules, notifications, commits, repositories, builds, dashboards, a transcript list's `?before=`: 10), `/file/query/all/?after=98` (its second page holds files attached to other objects, an older fallback of that list), `/D1?__ajax__`, `/D1?large=true`, "Show Older" without quote targets, and parameters on object pages (`/p/…`, `/project/view/…`, `/H…`, `/F…`, Diffusion's browse and history `?offset=`: 7).

Viewers with saved queries: the dump has none, so a copy got alice's named queries (two personal Differential queries, a reordered and a disabled builtin, a fulltext query, one personal query in each of five other engines) and the "Open Documents" search scope (through PHP's `/settings/adjust/`). Before, every page of hers fell back ("saved global searches", then "saved global search scopes"); with `wip/fallback-audit`, of 39 pages (Differential pages, list pages with pagers, home, profiles, saved and advanced queries) 23 are Rust's and the same as PHP, and 16 stay PHP's by design: the default page of an engine whose first query is personal (`/differential/`, `/people/`, `/file/`, `/project/`, `/feed/`, `/herald/`, and their cursor pages), the disabled builtin (`/differential/query/all/` and its pages), saved queries she named, the "Saved Queries" page, the fulltext list, and a diff page PHP redirects.

## Ported

Branch `wip/fallback-audit`.

1. **Saved and reordered queries** (#1 above, M). `search_page::load_named_queries()` reads the viewer's and the global `search_namedquery` rows; `Engine::enabled_queries()` is `loadEnabledNamedQueries()` (personal queries first, by sequence and ID; builtins renamed, dropped or disabled; the other builtins after). The side navigation of every list page (through `Frame`), the application menu of every Differential page (revision, diff, changeset, edit, diff creation pages) and the header's search scope menu (every page) list them. A viewer's search scope may be any value ("Open Documents" included). Left to PHP: pinned queries (`search_namedqueryconfig`), an engine whose first enabled query isn't its first builtin (PHP's default page is that query), a disabled builtin's page, the page of a saved query the viewer named, the "Saved Queries" page, and two rows of one key.
2. **Cursor pagers** (#2, S each). `search_page::PageCursor` reads `?after=` or `?before=` alone (PHP passes them to the query without saving one), `Pager::from_cursor()` / `from_conduit()` draw `AphrontCursorPagerView`'s First, Prev and Next. Ported on the revision lists (`all/`, `authored/`, and saved queries: `phab_app_differential::search::list_paged()`, `saved_query_paged()` through `phab_conduit::pager`), and on the people and file lists (through `user.search` and `file.search`). The first page of these lists past 100 items, which fell back ("more than a page of revisions", "more than a page of users"), is Rust's too. A cursor which names no visible object, `0`, other parameters and bucketed queries stay PHP's.

Evidence: page-compare in the Phabricator style on fresh copies (alice and admin lists not regressed, `COMMON_PAGES`), the named-query pages on a copy with alice's named queries (above), unit tests of the cursor reader, the pager links and the named query order (`search_page::tests`).

With `wip/common-fallbacks` the 9 Rust 421s left are: cursors which name no object of the dump (`/notification/?after=13` twice, `/dashboard/query/all/?after=1`: PHP shows its invalid cursor error), `/file/query/all/?after=98` (files attached to other objects), "Show Older" without view data (PHP's `RuntimeException`, class (b)), `/project/view/1/?x=1` (the project page itself falls back: "projects with a description"), Diffusion's browse page with a parameter (its controller reads many), and Diffusion's history `?offset=1` and `?offset=100` (the dump hasn't imported the commits of `R2`, so the history page itself is PHP's; on a copy where `bin/repository discover R2` imported them, `?offset=1`, `?offset=2`, a path's and another branch's offset pages were the same as PHP's; an empty page past the end stays PHP's).

### Ported by `wip/common-fallbacks`

1. **Cursor pagers of the other lists** (#2). Projects (`project.search`'s query, by name, through `phab_conduit::pager`), commits (`commit_search::list_paged()`), buildables and builds (`harbormaster::web` with a `Paging`), notifications (`PhabricatorNotificationQuery` as a `PolicyAwareQuery`: its `loadPage()` keeps `ORDER BY chronologicalKey DESC` whichever way it pages, so `?before=` loads the newest rows past the cursor, which `didLoadResults()` turns oldest first; the list is drawn newest first and "Mark All Read" names the oldest, as PHP), the feed's `?before=`, Herald transcripts' `?before=`; Herald rules, repositories, dashboards and panels, which Rust loads whole, are paged in memory around the cursor (`search_page::page_list()`, a cursor outside the list is PHP's). Lists past 100 items are Rust's on their first page too. Build plans (the query orders by name, Rust's by ID), the bucketed "Active Audits" and spaces (Rust draws only an empty list) stay PHP's. On a copy seeded with 120 rules, 120 dashboards and 424 notifications for alice: 23 first and cursor pages (rules, dashboards, notifications both ways, transcripts, feed), all the same as PHP's.
2. **Parameters a named query's page ignores** (#3): `/differential/query/all/?order=updated` and the like are Rust's on every list, the parameters kept in the pager's links (`alter()`); `nux`, `overheated` and `AphrontRequest`'s own (`__…`) are PHP's.
3. **The default query with parameters** (#3, Differential): `GET /differential/?authors=…` builds the query (`getArr()`, else `getStrList()`), saves it (the same `search_savedquery` row: 6 parameter sets Rust served, compared row for row on fab70 and fab71) and shows it like a saved query's page, but "Edit Query" links to the advanced page without a key and the form posts to `/differential/`. Unknown parameters, several usernames in a field, lists given both ways and queries Rust doesn't run are PHP's, before anything is written.
4. **Ajax variants** (#5): `/D…?__ajax__` (not Quicksand) and `?large=`, the same page with the parameter in the download link.
5. **Object pages with parameters** (#6): `/p/…`, `/project/profile/…`, `/H…`, `/F…` ignore parameters but `AphrontRequest`'s own; Diffusion's history reads `?offset=` (`PHUIPagerView`'s links, the graph's head and tail).

Fallback sites (`fallback-sites.py`, with a new "pager edges" family: cursors PHP refuses or which aren't in the list Rust pages, rare): at `rust-port` 359eddd2e2, 3,356 sites (common 230, of them pagers 44 web + 12); with `wip/common-fallbacks`, 3,369 (common 225, pagers 38 + 12). The total grows by 13 because one broad guard per list ("more than a page of …", "query parameters", which every page past the first hit) is replaced by narrow ones (an invalid cursor, a cursor outside the list, a huge offset, lists of more than ten pages) which only odd requests reach. The common pagers left are the classic (modern style) lists' own cursor readers and lists Rust draws in only one style (bulk jobs, mail, flags, activity logs, refs).

## Ported by `wip/timelines-images`

1. **Long timelines** (#7, M): the newest 100 transactions and PHP's "Show Older Changes" block ("There are a very large number of changes…", or the viewer's comment hiding, whose cursor wins), on the revision page and `/transactions/showolder/` for revisions and Herald rules (each older page links to the next), and Harbormaster's pages without a comment form. A cursor which isn't a visible transaction of the object is PHP's ("a cursor outside the timeline", now a pager edge).
2. **Images PHP must cache** (#8, M): a picture whose file is gone is PHP's default image; the viewer's menu picture without a `user_cache` row is the value PHP computes. What needs a write or depends on what the page loaded stays PHP's (above).
3. **Workflow requests** (medium, S): the revision curtain's parent and child revision dialogs, opened with `JX.Workflow`, answered with the object selector dialog in PHP's JSON. The other medium sites are the Ajax variants of `wip/common-fallbacks`, workflow GETs of rare dialogs and Conduit order vectors.

Evidence (fresh fab61, then seeded with `seed-long-timelines.sh`): alice 850 / 10 / 4, admin 906 / 22 / 4 and `COMMON_PAGES` 56 / 20 / 0, unchanged; `--viewer-pages timelines` 3 / 0 / 0 and `parity/ajax/long-timelines.json` 6 / 1 / 0 as alice and admin (before: all PHP's); `relationship-dialogs.json` 4 / 2 / 0 (before: 0 / 6); `profile-image-check.sh` 10 / 0 / 0 (before: all PHP's).

Fallback sites: 3,369 at `rust-port` 333e420e11 and with `wip/timelines-images` (common 225 → 222: pagers 38 → 35 web, pager edges 25 → 27; malformed input 292 → 293). The broad guards removed ("more than a page of transactions", "pages of older transactions", a long Harbormaster timeline) are replaced by narrow ones only odd requests reach (a cursor outside the timeline, a long timeline with a comment form, an unusual build plan name), so the total doesn't move.

## Ported by `wip/fallback-tail`

1. **Pagers left** (#2): PHP's invalid cursor page (`PhabricatorInvalidQueryCursorException`: "Query Errors" in the search box, no results, no pager) on every list Rust pages (notifications, feed, revisions, people, projects, files, Herald rules and transcripts, commits, repositories, buildables, builds, build plans, dashboards, panels, spaces); build plans paged by name (all visible plans, `ORDER BY name, id DESC`); spaces with their items; the bucketed queries with cursors ("Active Audits", Differential's dashboard), buckets of 1,000 and the "Buckets Overflowing" warning.
2. **Default query with parameters** (#3): people (`/people/?nameLike=…`), the same `search_savedquery` row as PHP checked row for row as alice and admin, then the saved query's page (`/people/query/<key>/`); the MFA constraint, dates, fulltext queries and IDs stay PHP's before any write.
3. **Directory browse with parameters** (#6): parameters PHP's controller doesn't read are ignored; `grep` (code search), `offset` and `lint` stay PHP's.
4. **Older timeline pages** (#7): build plans' (`/transactions/showolder/PHID-HMCP-…/`), and `before` cursors on revisions, Herald rules and build plans (the 100 transactions just newer than the cursor, PHP's link to the next older page).

Evidence (fresh fab71 from `cebu-20261216.sql`, details in RUST_PORT_STATUS.md): alice 850 / 10 / 4 and admin 906 / 22 / 4, unchanged; `COMMON_PAGES` 56 / 20 / 0 → 60 / 16 / 0; `--viewer-pages tail` (`TAIL_PAGES`, new) 42 / 0 / 0; people's saved rows the same as PHP's, row for row, as alice and admin; on a seeded copy, build plan lists over 130 plans 8 / 0 / 0 as alice and admin, the spaces list 6 / 0 / 0, the bucketed queries 10 / 0 / 0, and `parity/ajax/long-timelines.json` 14 / 1 / 0 (before: 6 / 1 / 0 on 7 scenarios; the 8 new ones were all PHP's).

Fallback sites: 3,369 at `wip/timelines-images` a095db7466, 3,380 with `wip/fallback-tail` (common 222 → 226: pagers 35 → 34 web, saved queries 62 → 65, query strings 109 → 111; pager edges 27 → 27). The broad guards removed ("more than a page of build plans", "spaces the viewer can see", "a cursor on a bucketed query" twice, "more than a page of commits", "pages of newer transactions") are replaced by narrow ones only unusual requests reach: people's default page with parameters is a new ported path whose edges count as common families (pinned queries, saved parameters not ported, the MFA constraint, orders Rust doesn't run, pager links, request bodies PHP reads differently: non-UTF-8 or `[]` keys), the dashboard panel's bucketed revisions past a page, two cursors at once, and the browse page's `grep`/`offset`/`lint`.

## Ported by `wip/ranking-leftovers`

1. **Default query with parameters** (#3): projects (`/project/?members=…`), Herald rules, files, the feed and Diffusion's commits read the request as `buildSavedQueryFromRequest()` (every field of the engine in its order: `getListFromRequest()` lists and `name[]` arrays, usernames resolved newest first, `viewer()` kept, three-state and checkbox fields, legacy commit statuses), save the same `search_savedquery` row as PHP and draw "Advanced Search" with the form open; the saved queries' pages (`/<app>/query/<key>/`) too. Keys `advanced` and `edit` are never read as saved queries (people too).
2. **Older timeline pages** (#7): build steps (`PHID-HMCS-`), dashboards and panels (`PHID-DSHB-`, `PHID-DSHP-`) and files (`PHID-FILE-`) in `/transactions/showolder/`, and file pages with more than 100 transactions (the comment form's quote target and `F<id>` in the link). `seed-long-timelines.sh` seeds the four.

Evidence: see RUST_PORT_STATUS.md, section "2026-12-21: ranking leftovers". Rows compared one by one on a fresh fab71: 39 default URLs, each PHP's row then Rust's on an emptied table: same 33 / PHP 6 / different 0, as alice and as admin; `--viewer-pages leftovers` 69 / 20 / 0 as both (all PHP's at `rust-port`); the other lists as before. `parity/ajax/long-timelines.json` 14 / 1 / 0 → 24 / 2 / 0 on a seeded copy (alice and admin; the 11 new scenarios were all PHP's).

Fallback sites: 3,380 at `rust-port` 63ceaf6ce6, 3,446 with `wip/ranking-leftovers` (common 226 → 260: saved queries 65 → 99 web; query strings 111 → 111; pagers 34 → 34; medium 116 → 117; pager edges 27 → 33). The broad guards removed (the five engines' "a search query" on their default page and "saved search queries" on their saved pages, "timelines of objects not ported" for steps, dashboards, panels and files, "a long timeline with a comment form" for files) are replaced by narrow ones, one per parameter or order Rust doesn't run.

## Ported by `wip/logged-out-2`

Row #4, logged-out visitors of a public install (`policy.allow-public`), in the Phabricator style:

1. **Diffusion**: `/diffusion/` and its builtin queries, a repository's home, `browse`, `history`, `branches` and `tags`, commit pages (`r<CALLSIGN><hash>`, `R<n>:<hash>`) with the disabled edit actions, "Log In to Comment" and no "Configure Editor" link, and `/diffusion/commit/` with "All Commits" (the builtins PHP keeps for users are its 404). Every other action of Diffusion's dispatcher stays PHP's.
2. **Projects**: `/project/` with "Active" and "All" ("Create Project" to PHP's `nocreate` dialog), profiles (`/project/profile/`, `/project/view/`, `/tag/`) and manage pages, with the policies "Public" and "All Users".
3. **Login page**: when Rust login is on, the `/auth/start/` page PHP shows at the URI of an object the visitor can't see (`PhabricatorPolicyRequestExceptionHandler`: the controller's required resources, no `next_uri` cookie), and of the pages PHP shows only to users (`/settings/`, `/notification/`: `willBeginExecution()` delegates, so `next_uri` is the path); the public menu without "Log In" around it. `/people/` (the "Browse User Directory" capability), `/flag/` and `/conduit/` stay PHP's unless their application is hidden.
4. **Restricted handles** in the revision lists ("Restricted Project" with its lock, as `PhabricatorHandleQuery` names an object the viewer can't see), which made `/differential/` and "All Revisions" fall back.
5. No "Export Data" for visitors (`canExport()`), in every list.

What stays PHP's and why: revision pages with a restricted reviewer (D9112: the curtain, details and timeline would each need the restricted handle), `/D…/new/` and `?id=` (PHP writes or reads what Rust doesn't), saved queries and queries with parameters (they write `search_savedquery`), `/people/` (capability not ported), the projects with a description shown by the manage page (as for users), Diffusion's other views and the modern style.

## Ported by `wip/image-cache`

Row #8's writes (RUST_PORT_STATUS.md, "2026-12-22: image caches").

1. **Profile image cache rows** (`profile_images.rs`): a URI Rust computes (a custom picture, a default avatar of version `v1`, PHP's default image when the file is gone) is written to `user_cache` as `fillUserCaches()` / `requireCacheData()` write it (`<version>,<uri>`, `INSERT … ON DUPLICATE KEY UPDATE`, nothing on a read-only install). The viewer's stale row is still PHP's unless the page drew the viewer's picture before the menu (Rust then rewrote the row, as PHP's handle query does). `user.whoami` and `user.query` compute missing URIs through `phab-web` (`phab_app_people::profile_image::ProfileImages`, injected by `phab-server`, as the people crate can't depend on the files crate) and write them when the call may write (not in shadow traffic).
2. **Favicon cache rows** (`phui::page::favicon_uris()`, `/favicon.ico`): a favicon missing from `cache_general` whose transform PHP stored (`PhabricatorFaviconRef::loadCachedFile()`) is the transform's view URI, written to the cache as `PhabricatorKeyValueDatabaseCache::setKeys()` writes it. Before, every page fell back from the day the general cache collected the rows (30 days after PHP wrote them) until a PHP-FPM restart, as PHP reads APC first and never writes the database cache again while APC holds the keys.
3. **What stays PHP's**: avatars PHP composes (`PhabricatorFilesComposeAvatarBuiltinFile`): the glyph pack is picked from `FileFinder`'s listing of `resources/builtin/alphanumeric/`, in the file system's order (on the dev copy 62 of the 92 users' stored avatars are of another pack than the copy's PHP picks now), and the PNG is GD's, through libpng and zlib, which Rust can't reproduce byte for byte (`imagecopy`, a thick `imagerectangle` blended with alpha, then `imagepng`'s filters and deflate). Favicons with no stored transform (`imagecopyresampled`, same reason), templates PHP must create (builtin files), custom templates (`ui.favicons`). Handles PHP loads without drawing their pictures (a revision list's authors): PHP writes their rows, Rust doesn't; the value is the same whenever either writes it.

Evidence: the new corpora compare the cache rows (`compare` lists, `reload_php`): `web-writes/image-cache` 9 / 3 / 0, `image-cache-alice` 3 / 0 / 0, `writes/image-cache` 4 / 1 / 0 (the left ones: an avatar PHP composes twice, a favicon PHP composes, the viewer's stale row on the home page).

Fallback sites: 3,464 at `rust-port` cdf54741b4, 3,463 with `wip/image-cache`: the four "favicons PHP must cache" of a missing row and the two "profile image cache needs a rebuild" of `user.whoami`/`user.query` are replaced by the narrow ones (a favicon PHP composes, a template PHP creates, custom favicons, profile images PHP must compose); the `/favicon.ico` controller shares the page's.

## Ported by `wip/common-tail`

From `rust-port` 7d4d9a0e87. The common sites, by what a port needs, in the order of the brief (Differential first): (1) the shared search controller's named and pinned queries, which send every page of an engine to PHP for a viewer who named or pinned one (`search_page.rs`: "a named saved query", "a saved default query", "saved search queries" in the seven engines' default, saved and parameter pages); (2) Differential's saved query parameters (`revision_queries.rs`: buckets, dates, fulltext); (3) the revision page's query string (`revision_view`); (4) Diffusion's list pagers (`refs_page.rs`, `browse_page.rs`). The other common sites are one per engine whose saved pages Rust doesn't draw, function tokens, and pagers of lists Rust draws in one style only (bulk jobs, mail, activity logs): each is a small, rarely reached branch.

1. **Named and pinned queries** (#1): `Engine::default_key()` is `getDefaultQueryKey()` (the viewer's then the global `search_namedqueryconfig` pins, by `getStrengthSortVector()`, if enabled, else the first enabled query); `check()` gives a pinned builtin; `saved_default()` sends the default page to the engine's saved page when the default is a query the viewer saved; `check_saved()` gives the name of a named query, which titles the page (`Query: <name>`, the crumb), hides the form like a builtin's, drops "Save Query" and selects its navigation item. On Differential, people, projects, Herald, files, the feed and commits (`SavedQuery::load_any()`); a default page with no object at all is PHP's new user view (`require_objects()`). The pages with parameters and the saved pages no longer fall back on pins (pins only choose the default). The "Saved Queries" page (`search_page::manage()`) lists `loadAllNamedQueries()`: personal and global groups, "Delete", "Disable" or "Enable", "Edit" or "Builtin", disabled queries (hidden from those who can't edit them), the default's green pin.
2. **Differential's saved parameters** (#1, #3): buckets (`action`, `action-with-needs-changes`, `action-not-accepted`: the responsible users evaluated as `DifferentialResponsibleDatasource` does, users with their projects, pages of 1,000, "Buckets Overflowing"; no responsible user is PHP's exception, left to PHP), creation dates (`parseDateTime()`: epochs above 30000000, `YYYY-MM-DD` at midnight in the viewer's time zone; other texts PHP's `strtotime()` reads or refuses stay PHP's, checked before the default page writes) and the fulltext `query` (the Ferret constraint `differential.revision.search` already runs).
3. **The revision page with parameters** (#6): plain names and values the controller doesn't read draw the same page, kept in the download link.
4. **Diffusion's offset pagers** (#2): tags, branches (sorted only on a single page, as `sortBranches()`) and directories (with `offset` alone) slice a page of 100 and draw `PHUIPagerView` in the box (`phui-object-box-pager`).

Evidence: see RUST_PORT_STATUS.md, "2026-12-22: common tail". New corpora `parity/web-writes/named-queries(-alice).json` (45 GET pages each with their `search_namedquery`, `search_namedqueryconfig` and `search_savedquery` rows, as alice and admin) and `saved-query-parameters(-alice).json` (13 each); `page-compare.py`'s common pages gain the revision page with parameters, and `--viewer-pages refs` (after `seed-wide-refs.sh`) Diffusion's long lists.

Fallback sites: 3,463 at `rust-port` 7d4d9a0e87, 3,456 with `wip/common-tail` (common 261 → 249: saved queries 99 → 87 web, query strings 112 → 112, pagers 34 → 34 web and 12 Conduit; pager edges 33 → 34). The broad guards removed ("a named saved query", "named saved queries" on the seven results pages, "saved search queries" for pins on fourteen default and saved pages, "bucketed saved queries", "saved queries with dates" and "fulltext search queries" on created dates and text, "more than a page of branches/tags") are replaced by narrow ones (unusual pins, dates `strtotime()` reads, a bucket without responsible users, huge or unusual offsets, pager links with other parameters).

## Ported by `wip/conduit-queries`

From `rust-port` faf9f5ce9b (merged with 3c2ece3bca). The Conduit side of the common families, for every `*.search` method Rust answers (`differential.revision.search`, `differential.diff.search`, `differential.changeset.search`, `diffusion.repository.search`, `diffusion.commit.search`, `internal.commit.search`, `project.search`, `user.search`, `file.search`, `portal.search` and the seven `harbormaster.*.search`):

1. **Saved and builtin queries** (`queryKey`, `phab_conduit::search::SavedQuery`): `buildConduitResponse()`'s three cases. A builtin key is the engine's `buildSavedQueryFromBuiltin()` for the viewer (Differential's `active`, `authored` and buckets, Diffusion's `active`/`authored`/`audited`, projects' `active`/`joined`/`watching`, people's `active`/`approval`, builds' `initiated`/`waiting`/`active`/`completed`, plans' `active`, files' `authored`...); another key loads its `search_savedquery` row (any engine's key is accepted, as `PhabricatorSavedQueryQuery` doesn't filter by engine; a key nobody saved is PHP's `Query key "…" does not correspond to a valid query.`). Saved parameters, by field key, merge under the request's constraints (the request wins; empty values, as the web form saves them, don't constrain), with `viewer()` evaluated in user fields and Differential's `open()` and `closed()` statuses (with `differential.close-on-accept`); a saved `order` which is a builtin order applies, any other is the first builtin order; a saved limit is the page size. `query.queryKey` echoes the key. Projects' and repositories' saved `status` (a field Conduit doesn't set) is applied.
2. **Orders** (`phab_conduit::search::Orders`): scalar orders by key or alias, order vectors checked as `setOrderVector()` does (PHP's errors: empty vectors, values which aren't strings, duplicates, unknown keys, a last column which isn't unique, a unique column which isn't last), then matched, once the Ferret columns are dropped without fulltext constraint (`getQueryableOrderVector()`), against the builtin orders' vectors. The relevance order without fulltext query is thus the rest of its vector, with cursors too. Without an order, the first builtin order: `harbormaster.buildplan.search` is by name, as PHP (Rust answered newest first).
3. **Cursors** (`phab_conduit::pager`): the cursor of the ID queries is read as `qsprintf()`'s `%Ld` does: a value which isn't numeric (`is_numeric()`, so `2abc` and `3x` too, which Rust read as 2 and 3) is PHP's error `Expected a numeric scalar or null for %Ld conversion. Query: <alias>.id IN (%Ld)` with each query's condition; a numeric one is `intval()`ed (` 3`, `1e1`), and one which names no row is `Cursor "…" does not identify a valid object`. A cursor naming a revision or a top-level project the viewer can't see is PHP's policy exception (`getOpaquePolicyExplanation()`, moved to `phab_conduit::edit::opaque_policy_explanation()`). `edge.search`'s invalid cursors are PHP's `Expected edge cursor in the form "0123_6789", got "…".`

What stays PHP's, and why: saved creation and modification dates (the form saves `strtotime()` texts), saved queries of another engine (they are read through that engine's fields), saved limits of 65,535 and more without a request limit (PHP pages through everything), saved `mfa` of people and the saved constraints Rust doesn't run from requests either (Diffusion's `responsible`/`auditors`, so the `active` and `audited` builtins); order vectors which are no builtin order's vector (`["-name"]`, `["status", "id"]`: each query's paging map and SQL would be needed); the relevance order with a fulltext query (Ferret ranking); `internal.commit.search` with a saved key (the engine has no field Rust reads); cursors on objects hidden by a parent project, a space or other queries' policies.

Evidence: `parity/search-queries.json` (582 read scenarios: every builtin key, unknown and empty keys, orders and vectors valid and invalid, odd cursors, `edge.search` cursors) as admin and alice on fab60: 558 ok, 24 PHP's (the sites above), 0 different; the other read corpora unchanged (1554 ok, 0 different). New write corpora `parity/writes/search-queries.json` and `search-queries-alice.json` (38 each: `search_savedquery` rows of every engine, compared result for result with `write-parity.py`'s new `"result": true`): 0 different, 4 PHP's (dates, a huge limit, another engine, `internal.commit.search`).

Checks: `parity-all.sh` on two fresh copies, writes 1194 / 9 / 0 (1203: 1126 / 1 / 0 before plus the new corpora), web-writes 2003 / 49 / 0 (as before); page-compare alice 850 / 10 / 4, admin 906 / 22 / 4 (as before).

Fallback sites: 3,466 at `rust-port` 3c2ece3bca, 3,478 with `wip/conduit-queries` (Conduit 1,033 → 1,045; saved queries 1 → 3, order 11 → 13, pagers 12 → 15). The count grows because the broad guards were replaced by narrow ones: "saved or builtin queries" in every engine, "saved revision queries", "order vectors" on each method, "an invalid edge cursor" and the cursor checks are now the cases listed above (saved dates, another engine, huge saved limits, unusual saved statuses and orders, vectors not ported, the relevance order of fulltext queries, hidden cursors, fractions and huge edge cursors).

## Ported by `wip/workflows`

From `rust-port` 3c2ece3bca. The "Ajax / workflow" family (104 web sites, medium): JX.Workflow always posts (`__wflow__`, `__ajax__`, `__metablock__`, the CSRF token in a header; a dialog's form adds `__form__` and `__dialog__`), so query-string `?__ajax__` guards on GET pages and workflow requests to plain form pages (Harbormaster, Herald, Diffusion, spaces, dashboards and menus) are only reached by hand. Probed as alice on a copy, the workflows the pages really open: mute, flag, subscribers, project members and watch, logout, file attach and inline `refdelete` were already Rust's; four were PHP's, now Rust's:

1. **The upload dialog** (`files/upload.rs`, "Upload File" of remarkup areas): `PHUIFormFileControl` (`Control::FileUpload`, the `phui-file-upload` behavior) in the dialog, and its post without a file (or with files which don't exist): "You must choose a file to upload.". The dialog's page outside a workflow and hidden files stay PHP's.
2. **The time zone dialog** (`settings/menus.rs`): the form in a workflow (current setting, PHP's zones of the offset, "Change Timezone") and its posts.
3. **The commit close details** (`revision_pages.rs`): "Commit Close Explanation" as a workflow dialog.
4. **The custom policy dialog** (`policy_edit.rs`) opened from a policy control (`select:custom`): the rule editor of the default rule, PHP's JSON.

Workflow refusals: the workflow requests of transaction, policy, edit engine, flag and subscriber dialogs about objects which don't exist now get PHP's 404 page (status 404, `error_pages::workflow_result()`); policy exceptions in a workflow (PHP's dialog) and objects the viewer can't see stay PHP's (narrow guards: "the refusals of a transaction dialog"...). `AphrontAjaxResponse` bodies of `diffusion::ajax_response()` (quotes, empty inline answers, dashboard moves) now use `json_encode()`'s escapes (`\/`, `\uXXXX`).

The highest-traffic workflow request is the inline comment editor's (`inline_edit.rs`, "not ported" family): `new`, `reply` (and the operations PHP doesn't know) and `edit` now draw `PHUIDiffInlineCommentEditView` in its row scaffold (Diffusion's renderer, shared), with the suggestion table of comments with a context (new files and other one-hunk changesets from the first lines), the context computed as PHP does without writing PHP's cache (as `save` already did); `delete`, `cancel`, `done` and `draft` run on those comments too.

Left to PHP, and why: Quicksand (the persistent chat column isn't installed); auth, sessions and tokens (by rule); `?__ajax__` on GET pages and workflow requests to form pages (no page sends them); document errors in Ajax (file data missing on copies, PHP's errors); policy exception dialogs; the editor of a comment whose context PHP's cache holds (Rust doesn't read PHP's serialized contexts).

Evidence: `parity/ajax/workflow-dialogs.json` (28 GET and dialog scenarios, the same as alice and admin), `parity/web-writes/workflow-dialogs-alice.json` (7), `differential-inline-new-alice.json` (28, 25 Rust's and the same, 3 PHP's); `ajax-compare.py` now compares Rust's 404 pages too (brand and CSRF masked). See RUST_PORT_STATUS.md, "2026-12-22: workflows".

Fallback sites: 3,466 at `rust-port` 3c2ece3bca, 3,477 with `wip/workflows`: the broad guards replaced by narrow ones (Ajax / workflow 104 → 104: "the time zone form in a workflow", "the upload dialog" ×2, "a transaction dialog" of the close details removed; "the upload dialog's page" ×2, a second refusal guard, "posts which aren't workflow requests" added; not ported 363 → 368: "inline comment operations not ported" and "inline comments whose context PHP caches" removed, the editor's own narrow guards added).

## What real data hits (`wip/real-data`)

From `rust-port` a0654344f4. `scripts/fallback-sweep.py` walks every object of a parity copy Rust draws in the Phabricator style (revisions with each `?id=`, `?vs=` first against last and `/new/`, their inline and path lists, diffs, every changeset, commits by their three spellings, users' profiles and lists, projects' six pages, files, Herald rules and the last 60 transcripts, repositories' six pages, buildables, transaction details and comment histories, feed stories, and the main lists), asks Rust directly from the copy's nginx container (GET only) as alice, admin, emilio and valentin (or `anonymous`, an `A/` session, on a public copy after `seed-public-install.sh`), and ranks the `X-Phab-Fallback` reasons by pages. `--cold-caches` empties the line maps, inline contexts and markup PHP caches first (never on `phabricator-phabdb-1`). Copies from `cebu-20261216.sql`; 2,918 URLs, 11,672 requests (four viewers).

Before (a0654344f4, fab60, caches warmed by PHP's earlier visits):

| Reason | Pages | Requests | Examples |
|---|---|---|---|
| inline comments PHP can't read the context of | 12 | 48 | `/differential/changeset/?ref=91284` … `91295` |
| view policies Rust can't describe | 12 | 12 | `/project/profile/3/`, `/project/members/4/` (admin) |
| Mercurial repositories | 10 | 40 | `/R1:53c316589a07…` |
| projects with a description | 6 | 24 | `/project/manage/1/` |
| a commit Git can't read | 4 | 16 | `/R2:9f1c2e3d4b5a…` (seeded) |
| join policies Rust can't describe | 3 | 3 | `/project/members/3/` (admin) |
| unpublished commits | 2 | 8 | `/R2:b1c2d3e4f5a6…` (seeded) |
| a page without its Phabricator style | 2 | 5 | `/people/logs/`, `/transactions/editengine/` |
| commits Diffusion hasn't imported | 1 | 4 | `/diffusion/2/history/` |
| line maps PHP must cache | 1 | 4 | `/D9124?id=9138` |
| a removed comment | 1 | 2 | `/transactions/history/PHID-XACT-DREV-…` |
| the settings of every user | 1 | 1 | `/settings/` |

55 URLs (167 requests) fell back. With cold caches (`--cold-caches`, as after a cache flush or for the pages nobody opened in PHP), 342 URLs (1,315 requests), of which "line maps PHP must cache" 288 pages (1,152 requests: every revision, `?id=` and changeset page with a ghost inline comment). As a logged-out visitor (fab61, public): Rust drew 454 of the 2,916 URLs; "logged out" 2,330 (changesets 914, feed stories 553, diffs 165, the people lists 184, …), "a logged-out visitor's query string" 121.

Ported, most pages first:

1. **Line maps** (`revision_view/adjust.rs`, `DifferentialLineAdjustmentMap::loadMaps()`): when a pair isn't cached, Rust loads the revision's changesets, builds every pair as `buildMaps()` does (the same file, `newFromHunks()`; files with one hunk from line 1 on both sides, re-diffed with `PHAB_DIFF_COMMAND` as `generateChangesetFromFileContent()` does, `phab_diff::realign`), and writes the `diffadjust.v1(u,v)` rows as `PhabricatorKeyValueDatabaseCache::setKeys()` does (`json_encode()`'s lists and objects, `maybeDeflateData()`). The 329 rows Rust wrote on a cold copy are byte for byte those PHP writes. Numeric old file names (PHP's array keys) stay PHP's.
2. **Comments on the new side of a deleted file** (`changeset_inlines.rs`): PHP's standalone changeset page fails (`TypeError` in `last()`, `DifferentialDiffInlineCommentQuery.php` line 107); Rust draws the same unhandled-exception page (no CSRF check: it is a GET). The Ajax answers stay PHP's.
3. **Project policies** (`project_profile.rs`, `project_manage_page.rs`): a view or join policy that is a project the viewer sees (the BMO security groups) shows its name and icon (`newFromPolicyAndHandle()`), with " (Project)" on the members page's "Joinable By"; the Manage page shows the description (remarkup, PHP's property section).
4. **Logged-out visitors** (`revision_view/mod.rs`, `revision.rs`): revisions with `?id=` and `?vs=`, and `/D<id>/new/`; the "Log In to Comment" link's `next` is `getRequestURI()` (`rawurlencode()`d pairs, without `__path__`).

After (fab64, fresh, warm):

| Reason | Pages | Requests | Examples |
|---|---|---|---|
| project timelines with other transactions than the creation | 15 | 33 | `/project/manage/1/`, `/project/view/2/` |
| Mercurial repositories | 10 | 40 | `/R1:53c316589a07…` |
| a commit Git can't read | 4 | 16 | `/R2:9f1c2e3d4b5a…` |
| unpublished commits | 2 | 8 | `/R2:b1c2d3e4f5a6…` |
| a page without its Phabricator style | 2 | 5 | `/people/logs/`, `/transactions/editengine/` |
| commits Diffusion hasn't imported | 1 | 4 | `/diffusion/2/history/` |
| a removed comment | 1 | 2 | `/transactions/history/PHID-XACT-DREV-…` |
| the settings of every user | 1 | 1 | `/settings/` |

36 URLs (109 requests) fall back; per viewer alice 25, admin 36, emilio and valentin 24 of 2,918. Cold caches: the line maps are gone (342 → 54 URLs once ported). Logged out: Rust draws 636 of 2,916 ("logged out" 2,263; the query strings 0; "handles Rust can't render" 8: D9112 and D9125, whose reviewer is a project the visitor can't see, "Restricted Project").

The project timelines took over the pages the policy and description guards stopped first (manage pages 1-5, their views for admin: policy, icon and color transactions at creation). What stays PHP's, and why: Mercurial commits (PHP fails too: the copy has no working copy), the seeded commits (unpublished, or unknown to Git), `/people/logs/` and `/transactions/editengine/` (Rust has only their modern pages), a removed comment's history, `/settings/` (every user's settings), `/diffusion/2/history/` (commits Diffusion hasn't imported); for logged-out visitors, the pages PHP draws only after a policy check Rust doesn't do for them (changesets, diffs, feed stories, people lists, transcripts, project subpages) and the restricted-project handles.

Evidence: `page-compare.py --viewer-pages realdata` (306 pages: the 12 changesets, the six project pages, the 288 line-map pages; with `PAGE_COMPARE_RUST_FIRST=1` after `fallback-sweep.py --cold-caches` Rust builds the maps first) and `--viewer-pages realdata-anonymous` (182 pages on a public copy: 177 same, D9115's 5 differ as its pages do for users: its comment's emoji is "?" in the dump while PHP draws its markup cache).

Checks: `parity-all.sh` on two fresh copies, writes 1194 / 9 / 0, web-writes 2003 / 49 / 0 (as before); page-compare on a fresh copy alice 850 / 10 / 4, admin 908 / 20 / 4 (906 / 22 / 4 before), common 63 / 16 / 0, `--imported` 855 / 22 / 4, `realdata` 302 / 0 / 4, `realdata-anonymous` 177 / 0 / 5 (D9115's).

## Logged-out visitors and project timelines (`wip/logged-out-3`)

From `rust-port` 1450c756b8, the same sweep as a logged-out visitor (fab60, public after `seed-public-install.sh`) and warm as alice, admin, emilio and valentin (fab61, fresh).

Visitor, before: Rust drew 636 of 2,916 URLs; "logged out" 2,263 (changesets 914, feed stories 553, people's revisions and commits 184, diffs 165, revision inline and path lists 134, project members, subprojects and manage pages 114, `/file/info/` 113, Herald transcripts 60, lists 19, Diffusion manage 3, comment histories 2, buildables 2), "handles Rust can't render" 8 (D9112, D9125), the project timelines 2, the seeded commits 7.

Ported:

1. **PHP's login page for its users-only controllers** (`shouldAllowPublic()` false, checked one by one): the `UsersOnly` extractor sends a visitor to the login page before anything loads (feed stories, people's revisions, commits and activity logs, Herald transcripts and their list, project members, revision affected paths, `/mail/`, Diffusion identities, `/diffusion/<id>/manage/`).
2. **Standalone changesets** (page only; the Ajax answers write view state and stay PHP's), **diffs**, **revision inline lists**, **project Manage and subproject pages**, **`/file/info/<phid>/`** (now an absolute `Location`, as PHP; files attached to visible objects are visible to a visitor, `hasAutomaticCapability()`), and the login page for a diff the visitor can't see.
3. **The user directory**: "Browse User Directory" (`people.browse`, default `users`) read from the application's policies; a visitor without it gets the login page.
4. **Restricted reviewers**: a project reviewer the viewer can't see is "Restricted Project" with PHP's hovercard (D9112, D9125).
5. **Project timelines**: creation, icon and color transactions, policies (global ones, projects the viewer sees, at creation and changed) and member and watcher edges, grouped as `groupDisplayTransactions()` does (`project_manage_page.rs`).

Visitor, after (fab60): Rust draws 2,829 of 2,918 URLs; 89 go to PHP:

| Reason | Pages | Why it stays PHP's |
|---|---|---|
| logged out: changesets and diffs PHP answers 404 or 500 | 65 | PHP's error pages for visitors (Rust draws them for users only) |
| logged out: lists | 13 | the application lists of Differential, Herald, Files, Harbormaster, dashboards, applications, Conduit, flags, `/transactions/editengine/` for visitors (search engines with saved queries) |
| logged out: comment histories, buildables | 4 | the history dialog's page and Harbormaster buildables for visitors |
| a commit Git can't read, unpublished commits, commits Diffusion hasn't imported | 7 | the seeded commits (as for users) |

Warm, after (fab61): 21 URLs (76 requests) fall back, 36 (109) before; per viewer alice 19, admin 21, emilio and valentin 18. The project timelines (15) are gone; what stays: Mercurial commits (10), the seeded commits (7), `/people/logs/` and `/transactions/editengine/` (2), a removed comment (1), `/settings/` (1).

Evidence: `page-compare.py --viewer-pages realdata-anonymous` adds the 104 visitor pages of this branch (`VISITOR_PAGES`); project pages compared as admin and as a visitor (`/project/manage/1-5/`, `/project/view/1-5/`, `/project/profile/1-5/`, `/tag/secure-revision/`: same).

Checks: `parity-all.sh` on two fresh copies, writes 1194 / 9 / 0, web-writes 2035 / 52 / 0 (as before); page-compare on a fresh copy alice 851 / 9 / 4, admin 911 / 17 / 4, common 63 / 16 / 0, `realdata` 302 / 0 / 4, `anonymous` 55 / 6 / 0, `realdata-anonymous` 281 / 0 / 5 (D9115's).

## The sweep's tail and the widened census (`wip/sweep-tail`)

From `rust-port` 01cb4112a4. The 36 URLs `wip/real-data` left (warm and `--cold-caches` alike on fresh copies fab80 and fab81: 36 URLs, 109 requests; alice 25, admin 36, emilio and valentin 24), then the URLs real users reach which the sweep didn't ask.

Ported from the first sweep:

1. **`/people/logs/`** (`people_logs.rs`): `PhabricatorPeopleLogSearchEngine` in the Phabricator style for administrators (the form, the table, addresses linking to `?ip=`); search parameters, saved queries and more than 500 entries stay PHP's.
2. **`/transactions/editengine/`** (`edit_engines/mod.rs`): the builtin "All Edit Engines" list in the Phabricator style.
3. **`/settings/`** for administrators (`settings/phabricator.rs`): the list with "Personal Account Settings" and "Create Global Defaults"; installs with global default settings stay PHP's.
4. **A removed comment** (`transactions.rs`, `revision_view/timeline.rs`): the comment was emptied (`isDeleted` 1), which PHP draws as "This comment has been deleted."; a removed version (`isDeleted` 2) is PHP's `Aphront400Response`, which Rust draws too.
5. **`/diffusion/2/history/`** (`diffusion/history_page.rs`): commits Git lists which Diffusion hasn't imported, as `DiffusionCommitGraphView` draws them ("Discovering…", disabled, "No Audit", no date header).

Widened census (`fallback-sweep.py`, every run now): the comparisons of each file's first and last changesets (`?ref=<last>/<first>`), raw files (`?view=old|new`), the history and browse pages of each branch and of each path at HEAD, the working copy's commits (`/R<id>:<hash>`, `?diff=1`) and their changes (`change/` and `browse/` at `<path>;<hash>`), the latest transcript of each object under its four views, users' activity (`/people/logs/<id>/`, `/people/manage/<uid>/`) and the lists profiles link (the review queue, `/feed/?userPHIDs=`, `/project/?member=`, `/calendar/?invited=`): 5,697 URLs, 22,788 requests. Before (first-step build): 2,100 of the 2,779 new URLs fell back:

| Reason | Pages | Requests | Examples |
|---|---|---|---|
| raw files, which PHP may store | 1715 | 6720 | `/differential/changeset/?view=new&ref=1` |
| the standalone page of comparisons | 200 | 800 | `/differential/changeset/?ref=91140/91133` |
| search parameters Rust doesn't read | 92 | 368 | the review queue, `responsiblePHIDs%5B0%5D=…` |
| a page without its Phabricator style | 42 | 79 | `/people/logs/58/`, `/diffusion/2/change/master/README;…` |
| a transcript of an adapter not ported | 32 | 128 | `/herald/transcript/178/xactions/` (projects) |
| browsing a symbolic commit | 6 | 24 | `/diffusion/2/browse/master/README;…` |
| a commit not imported yet, or unknown | 5 | 20 | `/R2:81bcc2f65c2b…` |
| a query string the pages don't read | 5 | 20 | `/diffusion/2/commit/…/?diff=1` |
| files (the document engines) | 3 | 12 | `/diffusion/2/browse/master/README` |

Ported from the widened census:

1. **The standalone page of comparisons** (`changeset_view.rs`): the ephemeral comparison changeset (`newComparisonChangeset()`, no ID on either side), built, parsed and highlighted as for its Ajax answer, with both sides' comments and lint, on the page of the left side's diff; 200 / 200 same as alice and admin. Other parameters stay PHP's.
2. **Indexed list parameters** of the revision list (`revision_queries.rs`, `statuses[0]=open()`: the review queue link of every profile), saved as PHP saves them (a repeated index keeps its place); indexes that skip (PHP's array, a JSON object) and lists given both ways stay PHP's. `parity/web-writes/saved-query-parameters-alice.json` has the four cases.
3. **`/people/logs/<id>/`** in the Phabricator style (`PhabricatorPeopleLogViewController`).
4. **Commits still parsing** (`diffusion/commit_page.rs`): a commit Git knows which the repository hasn't imported, "Commit Still Parsing" (`getCommitExists()`), and PHP's 404 for one Git doesn't know.

After (fresh fab80 warm, fresh fab81 `--cold-caches`, the same both ways):

| Reason | Pages | Requests | Examples |
|---|---|---|---|
| raw files, which PHP may store | 1715 | 6720 | `/differential/changeset/?view=new&ref=1` |
| a transcript of an adapter not ported | 32 | 128 | `/herald/transcript/178/xactions/` |
| project timelines with other transactions than the creation | 15 | 33 | `/project/manage/1/` |
| Mercurial repositories | 10 | 40 | `/R1:53c316589a07…` |
| a page without its Phabricator style | 6 | 24 | `/diffusion/2/change/master/README;…` |
| browsing a symbolic commit | 6 | 24 | `/diffusion/2/browse/master/README;…` |
| a query string the pages don't read | 5 | 20 | `/diffusion/2/commit/…/?diff=1` |
| a commit Git can't read | 4 | 16 | `/R2:9f1c2e3d4b5a…` (seeded) |
| files (the document engines) | 3 | 12 | `/diffusion/2/browse/master/README` |
| unpublished commits | 2 | 8 | `/R2:b1c2d3e4f5a6…` (seeded) |

The first sweep's URLs: 36 → 31 (97 requests; alice, emilio and valentin 22, admin 31), the five ported, the rest out of scope. The widened census: 2,100 → 1,767 URLs, 52 once the raw files are set aside.

What stays PHP's, and why: raw files (`?view=old|new`: PHP stores the file, a write, then redirects to it) and `?diff=1` (the same for the raw diff); Herald's transactions view of project transcripts and project timelines (the project timelines are `wip/logged-out-3`'s); Mercurial commits (PHP fails too); the seeded commits (unpublished, or unknown to Git: PHP's "no longer exists" page is not ported); files in Diffusion (the document engines) and therefore files at a commit (`browse/<path>;<hash>`); `/diffusion/<id>/change/` in the Phabricator style (a changeset list of its own, `rendering-ref` loaded by Ajax).

Evidence: `page-compare.py --viewer-pages realdata`, which now adds the ported URLs (the administrators' lists, two log entries, the histories, commits still parsing, 40 comparisons and two `-1` ones): 355 / 0 / 4 of 359 as admin on a fresh copy (D9115's 4).

Checks: `parity-all.sh` on two fresh copies, writes 1194 / 9 / 0, web-writes 2037 / 54 / 0 (2091); page-compare on a fresh copy alice 853 / 7 / 4, admin 912 / 16 / 4, common 64 / 15 / 0, `realdata` 355 / 0 / 4.

## Raw files and raw diffs (`wip/raw-files`)

From `rust-port` 5cf1077952. The biggest family of the widened census: the raw files of changesets (`/differential/changeset/?view=old|new&ref=<id>`, 1,715 URLs, 6,720 requests) and the raw diffs of commits (`?diff=1`, 5 URLs, 20 requests).

What PHP writes, on a `GET`, for any viewer who sees the object (`AphrontWriteGuard::beginScopedUnguardedWrites()`):

- **A changeset's side** (`DifferentialChangesetViewController::buildRawFileResponse()`): when the changeset's metadata names no stored file the viewer can see (`raw:new:phid`, `raw:old:phid`, `PhabricatorFileQuery` with the viewer, deleted files included), the side rebuilt from the hunks (`makeNewFile()`, `makeOldFile()`) as a file (`PhabricatorFile::newFromFileData()`: the changeset's path as its name, `text/plain`, a TTL of 24 hours, view policy "no one", no author, not an explicit upload; a `file_storageblob` row, or the storage of a file with the same content hash, `newFileFromContentHash()`), queued for indexing (`worker_activetask`, `worker_taskdata`), attached to the diff (`file_attachment`, `attachToObject()`), then the changeset saved (`save()`: its serialized columns encoded again, `dateModified`, a PHID for a changeset without one) with the file's PHID in its metadata. A binary side goes to `/file/info/<phid>/`; `?ref=<id>/<vs>` takes the old side from the other changeset's new side.
- **A commit's raw diff** (`DiffusionCommitController::buildRawDiffResponse()`): `diffusion.rawdiffquery` (Rust's since `wip/conduit-diffusion`: the diff stored as a temporary file, 48 hours, "no one", the MIME type `file` detects, attached to the repository), then the file loaded with the viewer.
- Both redirect to the file's best URI (`getRedirectResponse()`: `/file/data/<secret>/<phid>/<name>` on the CDN or base URI, absolute).

Ported (`raw_file.rs`, `diffusion/mod.rs` `Context::raw_diff()`, `diffusion/commit.rs`): both, as PHP writes them, for users and for logged-out visitors of a public install (PHP writes the same with the anonymous viewer), in either style: `/differential/changeset/?view=`, and `?diff=` on `/diffusion/<x>/commit/<hash>/`, `/R<id>:<hash>` and `/r<CALLSIGN><hash>`. The redirect is `raw_diff.rs`'s (`AphrontRedirectResponse`'s headers), shared with "Download Raw Diff" (`/D<id>?download=true`). Files attached to diffs are now visible to whoever sees the diff in every file query Rust runs (`file.search`, `/file/`, `/F<id>`, `visible_objects()` through `DifferentialDiffQuery`), which the raw files make common: the sweep's own raw files had sent `/file/query/all/` to PHP ("files attached to other objects", 1 URL on the first run after the port).

Left to PHP, before anything is written: viewers who can't see Files (PHP never finds its own file and stores another on every visit; a commit's raw diff fails), stored files attached to objects Rust doesn't check, metadata which isn't a dictionary, columns which aren't JSON, unknown views (PHP's 400) and `view=0`, read-only installs, what `newFromFileData()` and `diffusion.rawdiffquery` leave to PHP (other storage engines, encryption, files too large for MySQL, outputs stored in chunks, a missing `PHAB_MIME_COMMAND`), raw diffs through a URI which isn't the commit's canonical one, Mercurial repositories, and the 404 of a visitor (PHP's, as elsewhere).

Evidence: `parity/web-writes/raw-files.json` (admin, 29 scenarios: both sides stored, the empty side of an added file, a content hash's storage reused, a stored file attached, deleted, not attached, gone or for the other side, a changeset without a PHID, serialized columns encoded again, comparisons, 404s, a binary side, a name beyond ASCII, commits' raw diffs through each URI, "Download Raw Diff", the file list with raw files) and `raw-files-alice.json` (alice, 6): 33 same and 2 left to PHP by design (an unknown view, a Mercurial commit); every row PHP writes (`file`, `file_storageblob`, `file_attachment`, the worker task, `differential_changeset`) the same, and the same `Location` once the new file's secret key and PHID are set aside. `parity/web-writes-public/raw-files-anonymous.json` on a copy made public with `seed-public-install.sh`: 5 same, 1 left to PHP (a visitor's 404).

Census (`fallback-sweep.py`, default viewers, fresh copies: fab60 before, fab64 after):

| | URLs | Requests |
|---|---|---|
| raw files, before | 1,715 | 6,720 |
| `?diff=1`, before | 5 | 20 |
| raw files and `?diff=1`, after | 0 | 0 (6,740 redirects, 148 404s of diffs the viewer can't see) |
| every reason, before | 1,783 | 6,992 |
| every reason, after (fab64, the final build) | 63 | 252 |

What is left (63 URLs, the same for the four viewers) is the tail `wip/sweep-tail` listed: Herald's transactions view of project transcripts, Mercurial commits, Diffusion files and files at a commit, `/{repo}/change/` in the Phabricator style, the seeded commits.

Checks: `parity-all.sh` on two fresh copies (fab62, fab63), writes 1194 / 9 / 0 (1203, as before), web-writes 2070 / 56 / 0 (2126: 2037 / 54 / 0 before, plus the 35 raw file scenarios); page-compare on a fresh copy (fab64) alice 854 / 6 / 4, admin 915 / 13 / 4, common 64 / 15 / 0, `realdata` 355 / 0 / 4 (D9115's 4); the file pages a stored raw file reaches are Rust's now.

## Diffusion's files and changes (`wip/diffusion-files`)

From `rust-port` 5cf1077952. `fallback-sweep.py` now asks every file at the tip of each branch (`browse/<branch>/<file>`, paths and branches encoded as `generateURI()` writes them). Before, on a fresh copy (`--only '^/diffusion/|^/R[0-9]'`, four viewers): 80 URLs, 35 fall back (320 requests, 152):

| Reason | Pages | Requests | Examples |
|---|---|---|---|
| files (the document engines) | 7 | 40 | `/diffusion/2/browse/feature/dir/a.txt` |
| a page without its Phabricator style | 6 | 24 | `/diffusion/2/change/master/README;d61f24fe3e14…` |
| browsing a symbolic commit | 6 | 24 | `/diffusion/2/browse/master/README;d61f24fe3e14…` |
| Mercurial repositories | 5 | 20 | `/R1:53c316589a07…` |
| a query string the pages don't read | 5 | 20 | `/diffusion/2/commit/…/?diff=1` (`wip/raw-files`') |
| a commit Git can't read | 4 | 16 | `/R2:9f1c2e3d4b5a…` (seeded) |
| unpublished commits | 2 | 8 | `/R2:b1c2d3e4f5a6…` (seeded) |

Ported:

1. **Files** (`diffusion/file_page.rs`, `DiffusionBrowseController::browseFile()`), at a branch tip and at a commit (`<path>;<commit>`, which was "browsing a symbolic commit"): the file stored as `diffusion.filecontentquery` stores it (a temporary file attached to the repository, decided before the write, so a `421` stores nothing), the document engines shared with `/F<id>` (`files/engines.rs`: source with Pygments, blame placeholders, symbols and `$<lines>`, text, image, hexdump, void, and now the PDF engine's link, JSON as `PhutilJSON` formats it and Remarkup PHP has cached), `?as=`, `?highlight=`, `?blame=off`, the `follow` and `renamed` notices, the too-large box, the open revisions, `?view=raw` (stored, then redirected to). Also for logged-out visitors of public repositories.
2. **`change/`** in the Phabricator style (`diffusion/change_page.rs`): the effective commit's header and `DifferentialChangesetListView` of the one ephemeral changeset (`ListSource::Change`), whose content `diff/` loads. Also for visitors.

After, on a fresh copy: 80 URLs, 17 fall back (320 requests, 68; per viewer 63 Rust / 17 PHP, 42 / 38 before):

| Reason | Pages | Requests | Examples |
|---|---|---|---|
| Mercurial repositories | 5 | 20 | `/R1:53c316589a07…` |
| a query string the pages don't read | 5 | 20 | `?diff=1` (`wip/raw-files`') |
| a commit Git can't read | 4 | 16 | seeded |
| unpublished commits | 2 | 8 | seeded |
| a Git failure PHP rethrows | 1 | 4 | `/diffusion/2/browse/master/dir/a.txt;20fb56cd8ff0…` (the file its commit deleted) |

With `seed-diffusion-files.sh` (R2's branch `files`: 33 files of every kind, two commits): 190 URLs, 20 fall back; the files and changes add only `change/master/latin1.txt;…` (a diff which isn't UTF-8).

What stays PHP's, and why: Mercurial (the controller fails too); `before` (the history's "previous commit" redirect), `lint`, the `encode` setting and text which isn't UTF-8 (PHP converts it); coverage; viewers with an external editor ("Open File"); JSON PHP explains with a message or whose numbers are floats, Remarkup PHP hasn't cached views of; chunked or very large files and MIME types without `PHAB_MIME_COMMAND` (`file_future`); diffs which aren't UTF-8 on `change/`; paths without a change (PHP's 404); query strings on `change/`; visitors' pages whose login link Rust can't encode (`;` and `$` in the path). The Diffusion `document/` Ajax answers (switching engines in "View Options") are unchanged.

Evidence: `page-compare.py --viewer-pages diffusion-files` (120 pages, after `seed-diffusion-files.sh`): alice 116 / 4 / 0, admin 116 / 4 / 0, a logged-out visitor of a public copy 91 / 29 / 0; `parity/web-writes/diffusion-files-alice.json`: the rows each page writes and its page, same on both sides (eight scenarios), and the same scenarios as a visitor.

Checks: `parity-all.sh` on two fresh copies, writes 1194 / 9 / 0, web-writes 2045 / 54 / 0 (2099); page-compare on a fresh copy alice 854 / 6 / 4, admin 915 / 13 / 4, common 64 / 15 / 0, `realdata` 355 / 0 / 4, `refs` 9 / 0 / 0, `anonymous` 56 / 5 / 0, `realdata-anonymous` 281 / 0 / 5 (D9115's).

## Visitors' error pages and lists, project transcripts (`wip/logged-out-4`)

From `rust-port` ce4c8a9e7c. The visitor's fallbacks `wip/logged-out-3` left (PHP's error pages, the application lists, comment histories and buildables) and the users' tail of `wip/sweep-tail` and `wip/raw-files`. Sweeps on fresh copies of `cebu-20261216.sql`, widened census (5,691 URLs as a visitor, 5,697 as users): as a logged-out visitor on a copy made public (`seed-public-install.sh`; fab60 before, fab62 after), and warm as alice, admin, emilio and valentin (fab61 before, fab63 after).

Visitor, before: 449 URLs fell back; "logged out" 434: the review queue links of profiles (`/differential/?responsiblePHIDs[0]=…`, 92), `/project/?member=` (92), `/people/manage/<id>/` (92), raw files (64, PHP's 404), standalone changesets (47: 35 404s, 12 `TypeError` pages), diffs (18, 404s), lists (13), comparisons (6, `TypeError` pages), `/diffusion/2/change/` (6), comment histories (2, PHP's login page), buildables (2, 404s); and the seeded commits and Diffusion files (15, as for users).

What PHP draws for a visitor, checked on the public copy: the same 404 page as for users (`Aphront404Response`, its "Log In" link without `next`: the page has no controller), the same `TypeError` page (under Differential's crumbs, its "Log In" link with the path), the lists with the builtin queries PHP gives visitors (a builtin of logged-in viewers is looked up as a saved query: a 404), the login page for the history of a comment on a revision the visitor can't see.

Ported:

1. **The visitor's 404 and unhandled exceptions** (`error_pages.rs`, `ShownToVisitors`): drawn as for users, in the logged-out chrome, on the pages whose answer was checked against PHP's: standalone changesets, raw files and comparisons (`changeset_view.rs`), diffs (`diff_page.rs`), buildables (`/B<id>`: one whose object the visitor can't see, `willFilterPage()`), and the builtin queries of logged-in viewers (`search_page.rs` `check_hidden_builtin()`, on the revision, file, Herald, dashboard, project, commit and feed engines). Every other 404 of a visitor stays PHP's.
2. **The application lists** (`PublicViewer`, Phabricator style): Herald, Files (no drag-and-drop upload for visitors), Harbormaster's buildables and plans, dashboards ("Create Dashboard" is the `nocreate/` workflow), applications, Conduit, flags (none for a visitor), `/transactions/editengine/`.
3. **Comment histories** (`transactions.rs`): the login page for a comment on a revision the visitor can't see; the history of one they see stays PHP's.
4. **For users, the transactions of project transcripts** (`herald/transcript.rs`, `revision_view/timeline.rs` `load_project_titles()`): `/herald/transcript/<id>/xactions/` of `PhabricatorProjectHeraldAdapter`, the creation (`core:create`, `project:name` from nothing) titled "<author> created this project.", after the author's link `PhabricatorProjectTransaction::getTitle()` throws away; other project transactions stay PHP's.

After:

| | URLs | Requests |
|---|---|---|
| visitor, before (fab60) | 449 | 449 |
| visitor, after (fab62) | 297 | 297 |
| users, before (fab61) | 63 | 252 |
| users, after (fab63) | 32 | 128 |

What stays PHP's, and why: for visitors, the review queue links of profiles, `/project/?member=` (queries built from parameters, which PHP saves) and `/people/manage/<id>/` (276 URLs of the widened census, not in this branch's list); `/diffusion/2/change/` and Diffusion files (`wip/diffusion-files`'s); the pages of buildables and comment histories a visitor sees. For users and visitors: Mercurial commits (PHP fails too), the seeded commits (PHP's "This commit no longer exists in the repository" is a notice on the full commit page, unpublished or empty, not a plain page: not ported), the transactions of the Herald rule transcript (`HeraldRuleAdapter`, 1 URL), and what `wip/diffusion-files` ports.

Evidence: `page-compare.py --viewer-pages realdata-anonymous` adds the 163 visitor URLs of this branch (`VISITOR_PAGES`: the 152 of the sweep and the 11 builtin queries of logged-in viewers), 152 / 152 and 11 / 11 same on the public copy; `--viewer-pages realdata` adds the 31 project transcripts, 31 / 31 same as admin.

## Visitors' review queues, projects and Manage pages (`wip/logged-out-5`)

From `rust-port` 5b33bfe7a7. The visitor's families `wip/logged-out-4` left: the review queue links of profiles, `/project/?member=` and `/people/manage/<id>/`, then the seeded commits for every viewer. Sweeps on fresh copies of `cebu-20261216.sql`: as a logged-out visitor on a copy made public (`seed-public-install.sh`; fab60 before, fab62 after), and warm as alice, admin, emilio and valentin (fab61 before, fab63 after).

Visitor, before: 294 URLs fell back; "logged out" 276 (`/differential/?responsiblePHIDs[0]=…&statuses[0]=open()&order=newest&bucket=action` 92, `/project/?member=…` 92, `/people/manage/<id>/` 92); the seeded commits (6), Diffusion's "a login link Rust can't encode" (11) and "a Git failure PHP rethrows" (1), which are `wip/diffusion-files-2`'s.

What PHP draws for a visitor, checked on the public copy: the Manage page (`shouldAllowPublic()`, no "Browse User Directory" check), its actions disabled, "Flag For Later" disabled by the flags' listener, the navigation without "Edit Queries..."; the two queries saved (`processSearchRequest()` saves a query built from a GET's parameters for any viewer) and run with the anonymous viewer, without "Save Query".

Ported:

1. **`/people/manage/<id>/`** (`people_lists.rs`, `people_profile.rs`): `PublicViewer`, Phabricator style only.
2. **Queries built from the parameters** (`revision_list.rs`, `revision_queries.rs`, `project_search.rs`): the save Rust already made for users (`save_from_get`), for visitors: the same `search_savedquery` row as PHP's (the key a hash of the parameters; read-only installs refused before writing), checked with `parity/web-writes-public/search-queries-anonymous.json` (7 same; `viewer()` on both engines left to PHP before writing). Functions of tokenizers but the statuses' `open()`/`closed()` stay PHP's for visitors.

After:

| | URLs | Requests |
|---|---|---|
| visitor, before (fab60) | 294 | 294 |
| visitor, after (fab62) | 18 | 18 |
| users, before (fab61) | 18 | 72 |
| users, after (fab63) | 18 | 72 |

What stays PHP's, and why: for users and visitors, the seeded commits (6 URLs: `/R2:9f1c2e3d…`, `/R2:a0b1c2d3…`, `/R2:b1c2d3e4…` and their `/diffusion/2/commit/…/` spellings). PHP's notice ("This commit no longer exists in the repository. It may have been part of a branch which was deleted.", `loadCommitState()` once `diffusion.existsquery` says no) isn't a self-contained part of the commit page Rust draws: these commits are also empty ("Empty Commit" instead of the changes, the file tree disabled so the page has no formation, no "Branches" and "Tags"), have no author date ("Authored on" with nothing), and two of the three are by authors who aren't users ("nobody"), one unpublished (its "Unpublished" tag and hold reasons panel); each is a separate branch of the page. Mercurial commits (10, PHP's by rule), the Herald rule transcript's transactions (1) and Diffusion's paths at a commit (12, `wip/diffusion-files-2`'s) as before.

Evidence: `page-compare.py --viewer-pages realdata-anonymous` adds the 276 visitor URLs (`VISITOR_PAGES`, `SAMPLE_USER_PAGES`), 276 / 276 same on the public copy; `--viewer-pages realdata` 30 of them as admin.

## Diffusion's file pages, their Ajax and encodings (`wip/diffusion-files-2`)

From `rust-port` 3cabd53de4. `fallback-sweep.py --file-ajax` also posts, for each file at a branch tip, the requests its page makes: the blame (`blame/`) and the document of every engine "View Options" offers (`document/?as=<engine>&filePHID=…`). Before, on a copy seeded with `seed-diffusion-files.sh` (`--only '^/diffusion/|^/R[0-9]'`, four viewers): 414 URLs, 194 fall back (1656 requests, 776):

| Reason | Pages | Requests | Examples |
|---|---|---|---|
| a document engine Rust doesn't run | 140 | 560 | `/diffusion/2/document/files/README;acbc8b7a5b05…?as=source&filePHID=…` |
| a form post (the blame) | 41 | 164 | `/diffusion/2/blame/files/src/main.c;acbc8b7a5b05…` |
| Mercurial repositories | 5 | 20 | `/R1:53c316589a07…` |
| a commit Git can't read | 4 | 16 | seeded |
| unpublished commits | 2 | 8 | seeded |
| a diff which isn't UTF-8 | 1 | 4 | `/diffusion/2/change/files/latin1.txt` |
| a Git failure PHP rethrows | 1 | 4 | `/diffusion/2/browse/master/dir/a.txt;20fb56cd8ff0…` |

Ported:

1. **`blame/`** in the Phabricator style (`diffusion/blame_answer.rs`): PHP's Ajax answer, byte for byte: per line the "Skip Past This Commit" link, the author (profile picture, tooltip), the commit and the revision links, the epochs; `git blame` read with a cap and written to PHP's immutable cache as PHP writes it. Also for visitors.
2. **`document/`** of Diffusion and **`/file/document/`**: every engine of the shared renderer (`files::render_response()`), and PHP's errors for an unknown engine or a file which doesn't exist. Also for visitors.
3. **`?before=<commit>`**: the redirect to the file's previous commit (renames, `follow=first`/`created`).
4. **`?encode=`** for ISO-8859-1 and Windows-1252 (mbstring's tables, PHP's message), on pages and documents; on `change/`, a hunk which isn't UTF-8 makes the change binary, or is converted from the repository's encoding.
5. **JSON**: floats as `json_encode()` writes them, PHP's message for an empty list.

After, on a fresh copy with the same seed (its new branch `json` adds 236 URLs): 650 URLs, 77 fall back (2600 requests, 308; per viewer 573 Rust / 77 PHP). On the 410 URLs both runs asked, 193 → 48:

| Reason | Pages | Requests | Examples |
|---|---|---|---|
| JSON documents PHP formats with a message | 59 | 236 | `?as=json` of files which aren't JSON (`PhutilJSONParser`'s message) |
| text which is not UTF-8 | 6 | 24 | `latin1.txt` without `encode` (PHP guesses with `mb_detect_encoding()`) |
| Mercurial repositories | 5 | 20 | `/R1:53c316589a07…` |
| a commit Git can't read | 4 | 16 | seeded |
| unpublished commits | 2 | 8 | seeded |
| a Git failure PHP rethrows | 1 | 4 | the file its commit deleted (PHP's 500) |

What stays PHP's, and why: invalid JSON (the message quotes `PhutilJSONParser`, a port of jsonlint); text which isn't UTF-8 without `encode` (`mb_detect_encoding()`'s scoring among JIS, EUC-JP, SJIS and ISO-8859-1) and encodings other than ISO-8859-1 and Windows-1252; `before` with a line (PHP maps it through the raw diff) or through commits Diffusion hasn't imported; blames with SVN-style numeric identifiers, larger than 64 MiB, or whose authors' pictures PHP would compose; read-only installs (the blame cache write); `lint` and coverage (no copy has lint messages or coverage, so nothing to compare against); Remarkup whose marks PHP numbers when it fills its cache; files PHP's controller fails on (a deleted file at its deleting commit: PHP's 500); Mercurial.

Evidence: `page-compare.py --viewer-pages diffusion-files` (132 pages: encodings, the `json` branch, `before`): alice 127 / 5 / 0, admin 127 / 5 / 0, a logged-out visitor of a public copy 102 / 30 / 0 (91 / 29 / 0 of 120 before), and the visitor's blame and documents of six files compared by hand (same, or left to PHP for the reasons above); the 41 blame URLs of the sweep compared byte for byte with the cache rows they write (same, with PHP's TTL and format), the 183 document URLs and 51 variants (`blame=off`, `highlight=`, encodings, unknown engines, missing files) same or left to PHP; `parity/ajax/diffusion-services.json` 8 / 4 / 0, `file-documents.json` 6 / 0 / 0, `file-notebooks.json` 7 / 0 / 0.

Checks: `parity-all.sh` on two fresh copies (fab83, fab84), writes 1194 / 9 / 0 (1203), web-writes 2078 / 56 / 0 (2134); page-compare on a fresh copy alice 854 / 6 / 4, admin 915 / 13 / 4, common 64 / 15 / 0, `realdata` 355 / 0 / 4, on a public copy `anonymous` 56 / 5 / 0, `realdata-anonymous` 281 / 0 / 5 (D9115's).

## Differential's tail: what reviewers do on revision pages (`wip/differential-tail`)

From `rust-port` 4befa005f6. The GET sweep had no Differential URL left (18 URLs / 72 requests, Mercurial, Git and Herald's), so the census widened to what a reviewer's browser sends from a revision page:

- `fallback-sweep.py --ajax`: for every revision with diffs and each default viewer who sees it (`/D<id>` without "You Shall Not Pass" or 404), the changeset loads of each diff (2up and 1up), `?vs=` comparisons (by path, `<id>/-1` otherwise), Show Context with the ranges the first answers carry, Show Older (`viewData` in the page's order, `getSortKey()`), hovercards, `?after=` of timelines past 100 transactions, the raw, history and quote dialogs of the last 300 comments, `/differential/preview/`, then the view options (`highlight`, `encoding`, `renderer`, `hidden`, `engine`, `discard`) and the comment preview, one at a time (they save view state and drafts).
- `fallback-sweep.py --write-corpus USER[:author]`: a `web-write-parity.py` corpus of what the JavaScript posts (`DiffInline.js`, `behavior-comment-actions.js`) on the real revisions: inline comments created on either side, in both renderers, replies, hide and show, done, a draft's edit, save, cancel, delete, undelete, the preview's delete confirmation and its confirmed delete, comments, comments publishing drafts, previews (with the page's `viewData`), with an inline draft and with an accept, reviewers, subscribers and tags added, and the actions of the author and of reviewers.
- The GET sweep also asks each revision's raw diffs (`?download=true`, every diff), every comparison its history offers and each diff's changeset list.

Before (old binary; the Ajax sweep's first run also asked revisions the viewer can't see, 302 requests of artefacts set aside here): Ajax 432 requests fall back: `engine=source` (238, "view state changes Rust doesn't render"), changesets with comments whose context PHP fails to read (148, PHP's `TypeError`), Show Older with view data in the wrong order (40, the sweep's), previews on drafts (6). Writes on real data, alice's corpus: 430 same, 17 left to PHP ("previews of inline comments"). GET, widened: 187 URLs / 680 requests, of which the raw diffs of revisions without a Git or Mercurial repository (148 / 567, "raw diffs as unified diffs"), the revision pages after the sweep's own downloads (12 / 32, "referenced files"), the changeset list of diffs without a revision (9, PHP fails on its crumbs).

Ported:

1. **Previews with draft inline comments** (`web_edit.rs`, `inline_edit.rs::preview_content`, `changeset_inlines.rs::render_preview_detail`, `apps/differential/src/edit.rs`, `edit/inlines.rs`): the editor's captured transactions sorted as `sortTransactions()` sorts them (the comment after the others, the inline comments last), "added inline comments" in the timeline, and `previewContent`, the drafts' `PHUIDiffInlineCommentPreviewListView` (`inline-comment-preview`; each draft's `PHUIDiffInlineCommentDetailView` in preview mode: "View" jump, done state, "Unsubmitted", the delete button), its metadata numbered after the editor's markup passes and before the events, as PHP numbers it. Drafts with suggestions or document engines stay PHP's.
2. **The preview's delete confirmation** (`inline_edit.rs::confirm_deletion`): `refdelete` without `__form__` answers "Really delete comment?" before the comment loads, as PHP does.
3. **PHP's exception dialog in changeset Ajax answers** (`changeset_view.rs`): the `TypeError` PHP throws on the context of comments on some deleted files, answered as PHP answers it when no view state is to be saved.
4. **Download Raw Diff without a Git or Mercurial repository** (`raw_diff.rs`, `phab_diff::git_patch::to_unified_diff`): `toUnifiedDiff()` (`Index:`, the `=` rule, `---`/`+++` with the new path on both lines for moves, changes without hunks left out), stored and redirected to as the Git path is. Empty raw diffs stay PHP's.
5. **"Referenced Files" on the revision page** (`revision_view/mod.rs`): the raw diffs those downloads attach (24 hours, `attach` mode, so whoever sees the revision sees them) made every page of the revision PHP's until the file expired. The panel now lists them (`PHUICurtainObjectRefView`: `F<id>: <name>`, the file icon, the attachment's date), newest first, eight at most, then "View All N Files". Other attachment modes, other files and files gone or deleted stay PHP's.

Evidence: `parity/web-writes/previews-alice.json` (+9: one and two drafts on D3, a done one, a reply, mentions, with an accept, the author's own, real data on D9131 and D9155), `differential-inline-editor-alice.json` (+4: the confirmation with and without an ID, on real data, confirmed), `raw-files.json` (+12: unified raw diffs of real revisions, older diffs, deleted files; revision pages with one, two and ten raw diffs referenced, and another mode, left to PHP), `parity/ajax/inline-changesets.json` (+5, PHP's `TypeError`); every unified raw diff of the dump (148: 146 same, 2 empty ones left to PHP); the write census on half of the real revisions (alice, 749 scenarios): 749 same.

After:

| | before | after |
|---|---|---|
| Ajax, requests (fab67, 12,186 asked) | 432 | 272: `engine=source` 238, view state changes PHP fails on 28, previews on drafts 6 (the 40 of the sweep's view data are Rust's in the page's order) |
| writes on real data, alice | 430 same / 17 PHP | 749 same / 0 PHP |
| GET widened, URLs / requests (6,117 URLs, fab67) | 187 / 680 | 30 / 88: the 18 URLs of before (Mercurial, Git, Herald), PHP's failing changeset lists 9, empty raw diffs 3 |

Checks: `parity-all.sh` on two fresh copies, writes 1194 / 9 / 0 (1203), web-writes 2102 / 57 / 0 (2159; the new "another mode" scenario is the one more left to PHP); page-compare on fresh copies alice 855 / 5 / 4, admin 916 / 12 / 4, common 64 / 15 / 0, `realdata` 416 / 0 / 4, anonymous 61 / 0 / 0, `realdata-anonymous` 720 / 0 / 5 (every DIFFERENT D9115's); no page was added to `realdata`: what this branch ports is Ajax answers and writes, checked by the corpora above.

What stays PHP's, and why: `engine=source` and the other document engines the viewer picks (238 requests; the engines are `files/engines.rs`, `wip/diffusion-files-2`'s); the view state changes of the changesets PHP fails on (28, D9124: PHP saves the view state then throws, an order Rust would have to copy write for write); previews on draft revisions (6: the draft's notices in the preview); Show Older without the page's view data; the changeset lists of diffs without a revision (PHP fails); empty raw diffs; files referenced in other modes.

## Herald's actions and fields not ported (`wip/herald-tail`)

From `rust-port` a5d4f3b0a9. Real rules first: the dump (`cebu-20261216.sql`) holds 27 `herald_rule` rows, all of the revision adapter (`differential`; 22 global, 5 personal, no object rule; Mozilla's two real ones, H1 and H2, and the parity seeds), no diff (`differential.diff`), commit (`PhabricatorRepositoryCommit`) or project rule, and no webhook. Every field, condition and action they use was Rust's already (title, summary, test plan, author and its projects, reviewers, repository and its projects, status, subscribers, content source, acting user, new object, "always", other rules, tags, the diff's affected paths and content; reviewers, blocking reviewers, subscribers, tags, mail, "must encrypt", "do nothing"): 27 / 27 before and after, so the real data never hit this family. What the adapters offer and Rust didn't run, from PHP's own lists (`getFields()`, `getActions()` per rule type):

| Adapter | PHP offers | Rust before | Rust after | Missing after |
|---|---|---|---|---|
| revisions, fields | 23 | 20 | 23 | |
| revisions, actions (global, personal, object) | 20 | 14 | 19 | `comment` ("Add comment") |
| diffs (`differential.diff`, actions "Block diff" and "Do nothing") | its fields and actions | any enabled rule → PHP | same | the adapter (`diff_editor.rs`: "Herald rules on diffs") |
| commits (`diffusion.commit.*` fields, auditors, builds, webhooks, flags) | its fields and actions | any enabled rule → PHP | same | the adapter (import, publish, audits) |

Ported, on revision edits (`apps/differential/src/edit/{herald_actions,herald_fields}.rs`, `apps/herald/src/builds.rs`):

1. **"Call webhooks"** (`webhook`): the effect logged with its raw target (`do.call-webhook`), and the publish task's `webhookMap` (hook → rules), which Rust's publish worker hands to PHP; targets which aren't lists of PHIDs stay PHP's.
2. **"Mark with flag" / "Remove flag"** (`flag`, `unflag`, personal rules): PHP's `do.flagged`, `do.flag`, `do.ignore-unflag` (PHP compares the stored color, a string, strictly), `do.unflag`, the `flag` row written or deleted for the rule's author. Several flag effects of one author in one run, and colors which aren't integers, stay PHP's.
3. **"Request AI review"** (Mozilla's `reviewhelper.request`): PHP's eligibility (`reviewhelper.allow-private-revisions`, `reviewhelper.repository-phids`), forbidden on drafts like mail, the `ReviewHelperAutoRequestWorker` task.
4. **"Run build plans"** (`harbormaster.build`): forbidden without a diff update (`differential.unchanged`) and on landing (`differential.landed`); empty, invalid and unloadable targets as `loadStandardTargets()` logs them; then, after the transcript, `applyBuildPlans()`: the buildable of the active diff (the newest non-manual one, or a new one, preparing), the build (pending, the plan's auto key), the `HarbormasterBuildWorker` task and the buildable's nudge. Disabled plans are skipped as PHP skips them. Only plans whose steps do nothing when a build starts (HTTP requests, "wait for previous builds", arc unit and lint); several plans in one rule stay PHP's.
5. **Fields** "Projects added", "Projects removed" (the applied tag edges) and "Comments" (the comment and inline comments of the edit); the test console's dry run leaves rules reading them to PHP (it doesn't load transactions).
6. Pages: the rule pages and transcripts name webhooks and build plans in PHP's handle lists (they fell back on "a handle of an object not ported"); the effects of the new actions in transcripts.

Sites: 3,559 → 3,599 over the branch's crates (the other +25 are `bins/`, which the baseline count left out); Herald's and the revision editor's new ones are narrow guards (unusual targets and colors, several plans, plans whose steps act, the dry run's missing transactions). The generic "a Herald action not ported" sites stay, for `comment` and the other adapters.

What stays PHP's, and why: "Add comment" (a second editor run inside the first, with its own transactions and mail); diff and commit rules (their adapters and editors aren't Rust's); the rule editor with the new actions (`rule_edit.rs` offers what it offered); plans whose steps act when a build starts (Drydock leases, Buildkite, CircleCI, Lando...: the worker's work, not the edit's); webhook deliveries (the publish worker's `webhookMap`).

Evidence: `parity/writes/herald-tail.json`, 31 scenarios (rules inserted per scenario, every effect and forbidding above, alice's personal rules), 31 same, none left to PHP, task rows and order compared; page-compare after `seed-herald-tail.py` (rules H201–H208, transcripts 9001–9006 of D50's edits): the 16 pages of `HERALD_TAIL_PAGES`, same as admin and alice.

## Harbormaster's tail (`wip/harbormaster-tail`)

From `rust-port` 63b56166af. Real data first: the dump's Harbormaster rows are the development seeds, not Mozilla's CI: 1 plan ("Try Build", view All Users, edit Administrators, no behavior set), 2 HTTP request steps (`ci.example.test`, step 2 depending on step 1), buildables B1 and B2 (diffs of D52 and D53, failed), 2 builds of generation 0, 4 targets, 2 archived logs, 2 URI artifacts, 4 build messages, 4 lint and 12 unit messages; plan transactions only of its creation, 12 step transactions, **no** build or buildable transaction. So the census came from the code and the sweep: `fallback-sweep.py` gained `harbormaster()` (lists, plans and their behavior dialogs, step creation forms, steps, builds and their commands and generations, buildables, unit results, logs and their renderings).

What production hits that the dump hides, ranked: (1) a build page once its build has any transaction (every restart, by a user or by CI's `harbormaster.sendmessage`, writes one through the build worker), and a buildable page once a user restarted, paused or resumed its builds from it; (2) plan pages once a plan was disabled, had a behavior, view or edit policy changed; (3) step pages of steps other than HTTP requests ("Abort Older Builds", "Wait for Previous", arc lint and unit); (4) build pages with a target of a step deleted since; (5) plans an administrator restricted, and their steps.

| | Before | After |
|---|---|---|
| Harbormaster sites (`fallback-sites.py`) | 195 | 197 |
| other / not ported / visibility | 75 / 22 / 23 | 71 / 27 / 22 |
| sweep, alice + admin + emilio (seeded copy, 116 URLs) | 21 of 264 requests (88 URLs, unseeded) | 34 of 348 requests: log renderings and behavior dialogs asked as pages, a saved query, the create form for non-creators |
| `HARBORMASTER_TAIL_PAGES` after `seed-harbormaster-tail.py` | build and buildable pages and plan 2 left to PHP | as admin, plan 2's behavior dialog asked as a page; none as alice |

Ported (`phab-web/src/harbormaster/phabricator.rs`, `timeline_ajax.rs`, `apps/harbormaster/src/web.rs`):

1. **Build timelines**: the build worker's `message/restart`, `abort`, `pause`, `resume`, by the message's author (those by the application, for a message without one, stay PHP's), and their "Show Older Changes".
2. **Buildable timelines**: `harbormaster:buildable:command` (restart, resume, pause, abort), and their older events (logged-in viewers, like the page).
3. **Plan titles**: `harbormaster:status`, `behavior` (PHP's behavior and option names, unknown values raw), view and edit policies (global and custom ones; those set at creation hidden or "created this object with...").
4. **Steps of other implementations**: their page (no setting: they have none), older events.
5. **Targets of deleted steps** (or steps the viewer can't see): PHP's form error "This build step has since been deleted on the build plan.  Some information may be omitted." and no description.
6. **Plans the viewer can't see**, and their steps (`HarbormasterBuildStepQuery` raises the plan's exception from `willFilterPage()`): "Restricted Build Plan" with the plan's view policy, on the plan, edit, behavior, disable, run, step add and creation, step view, edit and delete pages. Headers of plans for administrators or no one.
7. The 404 of a build's generation outside its runs requires `harbormaster-css` like PHP's.

Sites: 195 → 197: the broad "a Harbormaster timeline with transactions", "build steps of other implementations", "targets of deleted steps" and the header's policy guard went; narrow guards came (a build, buildable or plan transaction or command not ported, an unusual behavior value, a showolder object which doesn't load).

What stays PHP's, and why: comments in Harbormaster timelines (Rust doesn't write them); build plan policies, tags and subscribers over Conduit (`harbormaster.buildplan.edit` view/edit types: writes, PHP's editor); the plan creation form for viewers who can't create plans (a capability exception); behavior dialogs and log renderings asked as pages rather than workflows; log views with a line range (nginx doesn't route them); HTTP request steps never run in Rust (the worker hands builds which act to PHP).

Evidence: `HARBORMASTER_TAIL_PAGES` (`page-compare.py --viewer-pages harbormaster-tail`, after `seed-harbormaster-tail.py`, which writes through PHP: behaviors, status, policies, a new admin-only plan, steps of two other implementations, step 2 deleted, B1's builds restarted from the buildable, build 2's commands, build 1's 111-transaction timeline): 33 pages, same as alice, same as admin but plan 2's behavior dialog asked as a page (PHP's); `parity/ajax/harbormaster-show-older.json` (7 requests: 5 same, 2 left to PHP: an unknown build, a cursor outside the timeline).

## Dashboards, panels and menus (`wip/dashboards-tail`)

From `rust-port` fbcb50f1d8. The dump has no dashboard, panel or portal (only the 20 global items of the home menu), so the census ran twice on fresh copies of it: as it is, and after `seed-wide-dashboards.php`, which makes what real users make. That means query panels for every builtin query of fifteen engines, without a limit and with limit 3 (W1-W74). It adds alice's saved revision and commit queries as panels without a limit and with limit 2 (W75-W80), a text panel and a tab panel (W81, W82), one dashboard per engine plus alice's "My Reviews", a personal home dashboard set as her default, links in the home and project menus, and a favorites form item.

`fallback-sweep.py --dashboards` asks, as alice, admin, emilio and valentin:

- the home page, `/home/`, `/favorites/`;
- the dashboard, panel and portal lists and their create forms;
- every menu's configuration and new-item forms, and every menu item's view, edit and builtin pages;
- every dashboard, panel (`/W`, edit, render) and portal;
- the asynchronous panel posts each dashboard's PHP page makes (`dashboard-async-panel`, read from the page's `data-javelin-init-data`).

Before (`rust-port` fbcb50f1d8):

| | URLs / requests | left to PHP |
|---|---|---|
| real data (fab65, 4 viewers) | 192 / 768 | 56 / 197: menu configuration pages without their Phabricator style 44 / 155, home menu items other than dashboards (labels, applications) 10 / 40, the edit forms of Diviner and Pholio items 2 / 2 |
| seeded | 608 / 2344 | 1398 requests: every page of alice's (her favorites form item, 506), query panel results 651, configuration pages 154, panels with a limit 36, menu items 49, others 2 |

Ported:

1. **Query panels' results** (`dashboards/phui_panels.rs`). `PhabricatorDashboardQueryPanelType::renderPanelContent()` for every engine whose list Rust already draws:
   - revisions (`revision_list.rs::QueryPanel`): builtin, bucketed and saved queries, with empty groups hidden in panel context, "No revisions found.", and a single group reduced to its list;
   - commits (`diffusion/commit_list.rs`): the "active", "authored", "audited" and "all" buckets, falling back to every commit of the page;
   - projects, people, repositories and flags;
   - the feed (all, and the viewer's projects);
   - Harbormaster's buildables, builds and plans.

   The panel's limit replaces the page size (`setPageSize()`). When there are more results, "View All Results" goes inside the object list, or into the empty list PHP appends after content-based results (revisions, commits, feed). A viewer who can't use the query's application gets a fallback ("query panels of applications the viewer can't use"); PHP shows no results there.
2. **Menu configuration in the Phabricator style** (`profile_menu/phabricator.rs`). `buildMenuEditModeContent()` and `buildItemConfigureContent()` for the home, favorites, portal and project menus:
   - "Edit Menu" highlighted, PHP's crumbs ("Configure Menu", then "Personal" or "Global" when both modes are open);
   - the reorder behavior with its list ID, grippable items with their keys as strings, the "Make Default", "Current Default", "Disable" and "Delete" actions;
   - the curtain listing the item types and the guide.
3. **Menu items without page content** (links, labels, applications, forms): `/home/menu/view/<id>/` and the other menus' item pages show the item's "Empty / There is nothing here.", and archived or invalid dashboards show theirs. The home menu shows only its upload target, as PHP does.
4. **Form items of every engine's builtin form** (`favorites.rs::BUILTIN_FORMS`, generated from PHP's 34 edit engines). This covers favorites and other menus: name, application icon, create URI (none for settings), and "(Restricted/Invalid Form)" hidden when the application isn't usable. A builtin form saved unchanged (same name, enabled, visible to users, as `differential.revision`'s on the dump) counts as builtin. Renamed, disabled or restricted ones stay PHP's.

Evidence:

- `parity/ajax/dashboard-query-panels.json`: 164 posts, two per panel, in edit mode on its dashboard and with its name as header. As admin and as alice: 124 same, 40 left to PHP, 0 DIFFERENT.
- `page-compare.py --viewer-pages dashboards` (new list, after `seed-wide-dashboards.php`): menus, configuration, item pages, 16 dashboards, 82 panels and their render pages. As admin 156 same / 0 / 42 PHP's, as alice 152 / 0 / 46.

After:

| | before | after |
|---|---|---|
| real data, requests left to PHP (768, fresh fab68) | 197 (56 URLs) | 6 (3 URLs): the builtin home item 4 (`/home/menu/view/3/`), the edit forms of Diviner and Pholio items 2 |
| seeded, requests left to PHP (2344) | 1398 | 247: Herald rule and webhook, notification, identity and portal panels 216, saved commit queries 24, the Diviner and Pholio item forms 2, the builtin home item 4, a form token 1 |

Sites in `fallback-sites.py`: 227 → 231. The new query panels answer with explicit fallbacks (unknown queries, unusual limits, applications the viewer can't use), where the old code had one site for all of them.

Checks: `parity-all.sh` on two fresh copies (fab66, fab67; a first run on other copies lost its output to a full `/tmp` and was redone): writes 1194 / 9 / 0 (1203), web-writes 2102 / 57 / 0 (2159), verdicts == scenarios. page-compare on a fresh fab68: alice 855 / 5 / 4, admin 917 / 11 / 4 (one more page Rust's), common 64 / 15 / 0, `realdata` 416 / 0 / 4; on fab69 after `seed-public-install.sh`: anonymous 61 / 0 / 0, `realdata-anonymous` 720 / 0 / 5; every DIFFERENT is D9115's. Workspace tests with MySQL 2188 passed / 0 failed (2188 announced), nginx routing ok, fmt and clippy clean.

What stays PHP's, and why:

- Herald rule and webhook panels: Herald's item builders are `herald/`'s, which `wip/herald-tail` is changing.
- Notification, repository identity and portal panels, and saved queries of engines other than Differential: their lists aren't drawn by Rust in a form a panel can reuse yet.
- Panels with limits above 65535 or which aren't integers.
- Logged-out viewers' query panels, kept as PHP's until a public install is checked panel by panel.
- The builtin home page item (`/home/menu/view/3/`) and "Manage Portal".
- The edit forms of application items of applications Rust doesn't port (Diviner, Pholio).
- Renamed or restricted builtin forms.
- Dashboard and panel edit transactions, which no census request hit on the dump or the seeded copy, so nothing was ported without evidence.

## Dashboards, panels and menus, second pass (`wip/dashboards-tail-2`)

From `rust-port` 989fc4875a. The dump still has no dashboard, panel or portal; what real users reach is the home menu's 20 global items (and `portal.search`, 414 calls in the call log, already Rust's). The census is `fallback-sweep.py --dashboards` as before, on a fresh copy of the dump and after `seed-wide-dashboards.php` (which now also seeds three panels edited after their creation, W83-W85).

Before (`rust-port` 989fc4875a, fresh fab65):

| | URLs / requests | left to PHP |
|---|---|---|
| real data (4 viewers) | 192 / 768 | 6 requests (3 URLs): the builtin home item `/home/menu/view/3/` 4 ("menu items other than dashboards"), the edit forms of the Diviner and Pholio application items 2 ("applications not ported") |
| seeded | 608 / 2344 | 247: "the results of query panels" 216 (Herald rules W31-W36, notifications W63-W66, identities W67-W68, webhooks W69-W72, portals W73-W74, each as `/W`, its render page and its asynchronous post), "the results of saved queries" 24 (alice's saved commit queries W79, W80), the two item forms 2, the builtin home item 4, "tokens of forms" 1 (alice's favorites form item) |

Ported:

1. **Query panels of five more engines** (`dashboards/phui_panels.rs`), builtin queries, with and without a limit, for logged-in viewers who can use the query's application: Herald rules (`herald::panel_results()`, the rules `HeraldRuleListView` lists, paged in memory as the rule list), webhooks (`herald::webhook_items()`, the list page's loop with the panel's page size), notifications (`notification_search::panel_results()`: the builder's notifications in the `phabricator-notification-list` box, whose CSS the box requires when it renders, without the result view's "Mark All Read", which panels drop; the comments' remarkup numbered first, as on the page), repository identities (`diffusion::identity_search::panel_results()`) and portals (`phabricator::portal_panel_results()`, `visible_page_of()` with the panel's size). "View All Results" as for the other engines.
2. **Saved commit queries in panels** (`diffusion/commit_list.rs`): the saved query loaded by key and engine (`SavedQuery::load_any`), run as its page runs it (`saved_filters()`), one list; unknown keys and what the page leaves to PHP stay PHP's.
3. **The builtin home page item** (`PhabricatorHomeProfileMenuItem::newPageContent()`): `/home/menu/view/<id>/` of the home menu's builtin item draws `PHUIHomeView` (`home_page::home_view()`, shared with `/`) and the upload target.
4. **Item forms' tokens**: an application item whose class PHP doesn't have (Mozilla's install lacks Diviner and Pholio) shows PHP's "Unknown Object (Application)" token; a form item whose key names no result of `PhabricatorEditEngineDatasource` (results are keyed by the form's ID once stored, so `differential.revision/default` names none after the builtin form was saved) shows "Unknown Object (????)". Keys naming a visible form stay PHP's.
5. **Panel timelines with edits** of query, text and tab panel properties (`query.application`, `search.query`, `search.limit`, `text.text`, `tabs.tabs`): these transaction types have no title of their own, so PHP shows `getTitle()`'s default, "edited this Panel." (developer mode, where PHP names the type, stays PHP's as for every timeline).

After (fresh copies of the same dump, same requests):

| | before | after |
|---|---|---|
| real data, requests left to PHP (768, fresh fab69) | 6 (3 URLs) | 0 |
| seeded, requests left to PHP (2344, fab65) | 247 | 0 |

Evidence:

- `parity/ajax/dashboard-query-panels.json` (164 posts, after the seed): as admin and as alice 164 same, 0 left to PHP, 0 DIFFERENT (124 same before).
- `page-compare.py --viewer-pages dashboards` (now with `/home/menu/view/3/`, the Diviner and Pholio item forms, alice's favorites form item and W83-W85): on the seeded census copy as admin 200 same / 2 PHP's / 0 (the 302s of project configuration, as before) and as alice 196 / 6 / 0; in the full check on a fresh copy after `seed-herald-tail.py` and the seed, admin 199 / 9 / 0 and alice 193 / 15 / 0 (was 156 / 42 / 0 and 148 / 50 / 0): what remains is the redirects, and the home page, the builtin home item and the feed panels W19-W22, whose feeds hold stories the Herald seed adds that Rust's feed builder doesn't render ("feed stories Rust can't render", the feed's).
- The dashboard and menu write corpora (17 files, 359 scenarios) on a fresh copy: 358 same, 1 left to PHP (a form key without its separator, PHP's warning), 0 DIFFERENT.

Checks (release build of 09cae8cadc): full `parity-all.sh` on two fresh copies (fab66, fab67): writes 1454 / 28 / 0 (1482), web-writes 2340 / 73 / 0 (2413), verdicts == scenarios. page-compare on a fresh fab68: alice 861 / 5 / 4, admin 923 / 11 / 4, common 64 / 15 / 0, `realdata` 457 / 33 / 4 (three home menu pages added); on a fresh public fab69: anonymous 61 / 0 / 0, `realdata-anonymous` 772 / 15 / 5; every DIFFERENT is D9115's. Workspace tests with MySQL 2213 passed / 0 failed (2213 announced), nginx routing ok, fmt and clippy clean.

Sites in `fallback-sites.py`: 232 → 233 (other 84 → 86: "logged out" for the new engines' visitors, the overheating guard moved into `visible_page_of()`; not ported 28 → 27: "applications not ported" of the item form's tokens). The engines' own narrow guards ("rule authors Rust can't render", "query panels of unknown queries") count in Herald and Diffusion.

What stays PHP's, and why:

- Dashboards with tags (the list's `PHUIHandleTagListView` of projects, the page's "Tags" curtain, `core:edge` titles): no dashboard on the dump, and no tag list of project handles drawn by Rust yet.
- Query panels of engines whose lists Rust doesn't draw as an object list a panel can reuse (files, dashboards, panels, transcripts, activity logs...), saved queries of engines other than Differential and commits, logged-out visitors' panels of most engines, overheated queries (PHP's partial results and "Query Overheated" warning).
- "Manage Portal", menus without items, the item forms' tokens of real forms, the edit forms of renamed or restricted builtin forms.
- The rest of the 233 sites: malformed stored properties (tabs, texts, limits, keys), the modern style's own forms and dialogs, workflow and Quicksand variants, read-only installs and invalid CSRF tokens, which neither the dump nor what users make reach.

## Search, subscriptions and policies: what pages ask (`wip/search-tail`)

From `rust-port` 63b56166af. The sites of this family are guards; what decides is what pages make browsers ask. `fallback-sweep.py --search` enumerates, for alice, admin, emilio and valentin on a fresh copy, the policy dialogs (`/policy/explain/<phid>/<capability>/`, as pages and as workflow requests) of every revision, project, file, Herald rule, repository, commit, diff and application, `/search/handle/`, hovercards as `JX.HovercardList` asks them (one card per request, `cards` as JSON, with the reviewer list's diff or the comment's revision as context), the subscriber lists and typeahead prefixes, then counts how many rendered pages reference each request (policy, subscriber and handle links, `hovercardSpec`, `/typeahead/class/`). `--search-corpus USER` writes the same requests as an `ajax-compare.py` corpus. The dump has 3 policy rows, no saved or named query, no flag, no space, no calendar invitee and only user subscribers: the "saved queries" and "flags" guards are never reached by real data.

Before (11,101 requests, 1,830 pages per viewer): 5,042 fall back; by page references: a datasource not ported 7,085 (`PhabricatorEmojiDatasource` 6,420, every remarkup field), hovercards with a context object 1,886 (reviewers in the context of the diff, mentions in the context of the revision), hovercards of other objects 879 (applications 815, commits 48, Herald rules 8, repositories 4), the policies of an object not ported 564 (files 452, Herald rules 108, repositories 4), view policies Rust can't describe 10, hidden objects 3, handles 2.

Ported:

1. **Hovercards with a context** (`hovercard.rs`): `loadHandleViewCapabilities()`: a user card in the context of a revision, or of a diff attached to one, says "This user can not see this object." when the viewer sees the context and the user doesn't (`visible_revisions` with the user as viewer). Contexts other than revisions and diffs, and diffs without a revision, stay PHP's.
2. **Plain hovercards** (`PHUIHovercardView` of the handle alone): applications, repositories, files, diffs, Herald rules, and hidden or unknown objects ("Restricted …", "Unknown Object (…)"). Visible commits (`DiffusionHovercardEngineExtension`) and installs with spaces stay PHP's.
3. **Policy explanations of files, Herald rules and repositories** (`system/policy.rs`, nginx `PHID-(FILE|HRUL|REPO)`): the special rules of each (files: viewable by the most open policy, editable by no one; Herald: the "Can Manage Global Rules" permission or the rule's owner), the object section, custom rules; a user policy names the user by full name as PHP does. Objects the viewer can't see (PHP explains its own refusal) and Herald's object rules stay PHP's.
4. **Subscriber lists with projects and unknown users** (`subscriptions.rs`): project subscribers with their images ("Restricted Project" without link when hidden), "Unknown Object (User)", handles grouped by type as `PhabricatorHandleQuery` groups them. Other subscriber types stay PHP's.
5. **Remarkup's emoji autocomplete** (`datasource.rs`, `catalog/emoji.json` copied from `resources/emoji/manifest.json`): `PhabricatorEmojiDatasource`, short names which are decimal integers sent as integers, as PHP's array keys make them.

After (fab66, fresh, same 11,101 requests): 1,698 fall back; by page references 733: datasources of search forms 665 (`PhabricatorProjectLogicalDatasource` 200, `DifferentialResponsibleDatasource` 120, `DiffusionRepositoryFunctionDatasource` 120, `DifferentialReviewerFunctionDatasource` 80...), commit hovercards 48, view policies Rust can't describe 10, `RIDT` hovercards 4, files the viewer can't see 4 (build logs), handles 2.

| Viewer | Rust before | PHP before | Rust after | PHP after |
|---|---|---|---|---|
| alice | 1,522 | 1,263 | 2,359 | 426 |
| admin | 1,557 | 1,247 | 2,392 | 412 |
| emilio | 1,490 | 1,266 | 2,326 | 430 |
| valentin | 1,490 | 1,266 | 2,326 | 430 |

What stays PHP's, and why: the search forms' function datasources (typed functions and their own sources); `/search/handle/` of other types and the policies of diffs and commits (enumerated from the database, no page links them); commit hovercards (`DiffusionHovercardEngineExtension`); policies of objects the viewer can't see (PHP's explained refusal); the "saved queries" and "flags" guards (no real data reaches them); subscribers other than users and projects.

Evidence: `parity/web-writes/search-tail.json` (admin) and `search-tail-alice.json`, 59 scenarios each (cards with contexts, plain and hidden cards, policy dialogs and pages of files, Herald rules and repositories with project, user and custom policies, subscriber lists with projects, archived and unknown ones, emoji prefixes): alice 55 same / 4 PHP, admin 54 / 5, 0 DIFFERENT; `ajax-compare.py` on the census corpus as alice (1,376 requests): 674 same / 702 PHP before, 1,147 / 229 after, 0 DIFFERENT; every emoji prefix of two letters and every last word's three (851): 851 same.

## Search, flags, subscriptions and policies: the actions (`wip/search-tail-2`)

From `rust-port` 989fc4875a. `fallback-sweep.py --search-actions` collects, from the Rust pages of every revision, project, file, Herald rule, commit, repository, build plan and buildable, their edit forms and the search pages (2,029 pages per viewer), the action links they draw (policy explanations and custom policy dialogs, "Subscribe", "Unsubscribe", "Mute Notifications", the subscriber lists, "Flag For Later", saved query edits and orders), then asks each as a browser does: the subscribe forms as one workflow post, the mute and flag dialogs and then their posts (`__form__`, `__dialog__`), flag deletions as workflow posts, policy dialogs as workflow requests. The census writes (posts are asked in order, once each), so each viewer's pages see what the viewers before them wrote: only the first viewer's numbers compare from one run to the next.

Before, on a fresh copy (fab71), 9,363 requests, 5,305 fall back; by page references: Rust 7,428, nginx sends to PHP 1,700 (subscribing to and muting files 452 each, Herald rules 108 each), flags of objects whose handles aren't ported 1,120 (files 904, Herald rules 216), policies of other objects 144 (the custom policy dialog of a project's edit form 143, a build plan 1), the search order page 4, the custom policy dialog of dashboards' type 4, policies of build logs the viewer can't see 4, a handle Rust can't render 2. Alice (first viewer): 2,371 requests, 1,038 Rust, 1,333 PHP.

Ported:

1. **Subscribe and unsubscribe on files and Herald rules** (`object_subscriptions.rs`, `web_edit.rs`, nginx `PHID-(DREV|FILE|HRUL)`): `core:subscribers` through `PhabricatorFileEditor` (`apps/files/src/editor.rs`) and `HeraldRuleEditor` (`apps/herald/src/editor.rs`): `getPHIDList()` (a subscriber who subscribes again keeps their place: no effect), the subscriber and unsubscriber edges and their inverses (`PhabricatorSubscriptionsEditor`, `phab_db::editor::save_subscription_edges`), Herald on rules (`HeraldRuleAdapter`), the publish task with the subscribers as the edit leaves them; PHP's "Automatically Subscribed" dialog for a file's author and a personal rule's.
2. **Muting Herald rules** (`mute.rs`): the dialog and the `core:edge` transaction (`edge:type` 68, hidden), the "muted by" edge and its inverse; the mute dialog of files, and PHP's 400 for files and rules which don't exist.
3. **Flag dialogs of files, Herald rules, commits and build plans** (`flags.rs`): their handles (type names, URIs) through the pages' loaders, the application checked; saved as `PhabricatorFlagEditController` saves them (`flag::edit::save_dialog`). Notes are read as `getStr()` reads them: CRLF and CR become LF (a bug: a browser's note with line breaks was saved with CRLF).
4. **The custom policy dialog of existing projects** (`policy_edit.rs`, `object/PHID-PROJ-…`, from the project edit forms' policy controls): PHP's 404 for projects which don't exist; projects the viewer can't see go to PHP.

After, on a fresh copy (fab72), alice: 2,371 requests, 1,912 Rust, 459 PHP: muting files 154 (`PhabricatorFileEditor` has no `core:edge`: PHP throws, a 500 or an exception dialog, so the post stays PHP's), nginx sends to PHP 134 (commits, build plans and buildables: subscriptions, mutes, policy explanations), policies of other objects 101 (users', commits' and the build plan's custom policy dialogs), edits without effect 65 (the census asking a subscription again: PHP's editor goes on and writes nothing). The later viewers (1,558, 1,460, 1,460 requests) see fewer links: alice's subscriptions put a `core:subscribers` transaction in every file's and rule's timeline, which those pages leave to PHP ("a file transaction not ported", "a Herald rule transaction not ported"), as they did when PHP wrote them.

What stays PHP's, and why: muting files (PHP fails); subscriptions to commits and build plans (commit pages are mostly PHP's, one plan); object Herald rules, deleted files, objects the viewer can't see and objects which don't exist (PHP's exception or "Bad Object" dialog); the custom policy dialogs of users, commits, build plans and types other than revisions and projects; the timelines of files and rules with subscription transactions; saved query edits, orders and deletions (the dump has no saved or named query; only the order page of Differential's search is linked, a `GET` of a form not ported); `/search/handle/` (no page links it); flag deletions (already Rust's).

Evidence: `parity/web-writes/search-tail-2-alice.json` (47 scenarios: subscribe, unsubscribe, mute and unmute F54 and Herald rules as workflow and page posts, automatic subscriptions, a build log, a file and a rule which don't exist, a subscriber subscribing again, invalid CSRF tokens, flags of a file, rules, a commit, a build plan and a build log, a note with CRLF, project custom policy dialogs and their saves) and `search-tail-2.json` (admin, 9); page-compare's list `search-tail-2` (13 pages: mute and flag dialogs as pages, F54, H1, H19). Results in RUST_PORT_STATUS.md.

## Feed and notifications (`wip/feed-tail`)

From `rust-port` 92ec081458, on fresh copies of the dump (`cebu-20261216.sql`). The dump holds 553 stories, all `PhabricatorApplicationTransactionFeedStory`: 500 about revisions, 44 about projects, 5 about commits (`audit:commit`), 4 about applications (`application.policy`). Their transactions: `differential:inline` 176, `core:comment` 148, `differential:update` 86, request review 67, `core:create` 59, edges 58, view and edit policies 50 each, accept 44, status 44, plan changes 34, reject 17, Bugzilla custom fields 4, `harbormaster:buildable` 2, subscribers 2, abandon 1; projects' creation 38. Notifications: 1,059 rows, all about revisions and all read, for 88 users.

`fallback-sweep.py --feed [--unread N]` asks, as alice, admin, emilio and valentin:

- the feed and notification lists (`/`, `/feed/`, its builtin queries, `/notification/` and its queries), every pager cursor (each 100th story), every user's and project's feed and profile, and every story page (`/feed/<key>/`);
- the notification menu (`/notification/panel/`), after marking the N newest notifications of each viewer unread (`--unread`), since the dump has none unread;
- `feed.query` and `feed.query_id` in every view (`data`, `text`, `html`, `html-summary`), their pagers, and `feed.query` filtered on every user and project, with an API token of each viewer;
- `feed.for_email.query` and `feed.for_email.query_id` page by page;
- "Mark All Read" (`/notification/clear/`).

Before (`rust-port` 92ec081458, `--unread 15`):

| Reason | URLs | Requests |
|---|---|---|
| rendered feed stories (`feed.query`/`feed.query_id` `text` and `html` views, and `feed.query` per user and project) | 81 | 324 |
| tokens of projects the viewer can't see (`/feed/?projectPHIDs=`) | 3 | 9 |
| a cursor the viewer can't load (a cursor on story 54, about D52, which emilio and valentin can't see) | 2 | 4 |
| comments which may render links or embeds (the notification menu) | 1 | 2 |
| total: 926 URLs, 3,704 requests | 87 | 339 |

Ported:

1. **`feed.query` and `feed.query_id` as text** (`apps/feed/src/text.rs`; `renderText()`): the primary transaction's `getTitleForFeed()` in the text target, for stories about revisions, commits, projects and applications, through the titles the feed pages use (`phab_app_differential::title`); handles by `getLinkName()` (users by user name, other objects by full name, restricted and unknown objects as PHP names them), values quoted, policies by `getFullName()` (global policies, "Members of Project: …", "Only User: …", "Custom Policy"). Buildables and applications, whose handles `phab-web` renders, come through a trait the server registers (`FeedTitleNames`). Stories are filtered by `story::load_visible()` with the caller as viewer, like the feed pages.
2. **The notification menu's comments** (`notification_panel.rs`): PHP renders the comments of every loaded story first; Rust now renders them as `/notification/` does (`remarkup::render_phui` with the viewer, marks numbered across the menu), instead of leaving every comment with a link or a mention to PHP.
3. **`feed.for_email.*` over commit stories** (`email/other.rs`): commit stories are filtered with revisions' by `story::load_visible()` (they count against `storyLimit` and move the cursor, without an event), instead of sending the first page to PHP.
4. **`FeedPublisherWorker` on stories about commits and applications** (`push.rs`): loaded through `story::load_visible()` as the omnipotent viewer; applications this fork removed don't load (a permanent failure, as PHP's `loadFeedStory()`).

Evidence:

- `parity/writes/feed-text.json` (as admin) and `feed-text-alice.json` (as alice): 19 calls each over the real stories (pages of 100 by ID and by key, the application and failed-build stories, filters on users, a project and revisions): 17 same, 2 left to PHP (the `html` views), 0 DIFFERENT for each.
- `parity/web-writes/notification-panel-alice.json`: alice's menu with every notification read, every one unread, and a comment mentioning her and linking a revision: 3 same.
- `parity/workers/FeedPublisherWorker.json` (`worker-parity.py`): the 9 commit and application stories with and without a hook, and a story about a removed application: 19 same.
- Scratch comparisons on the copy: `feed.query`/`feed.query_id` text for every page and user filter as the four viewers, 0 differences; the menu of all 88 users with notifications, each with 200 unread, 88 / 88 same.
- `page-compare.py` `realdata` gained the feed-tail pages (application, commit and build stories, the feeds of the users with most notifications, project profiles, unread notifications).

After (same copy and requests, plus the 12 `feed.for_email` pages):

| Reason | URLs | Requests |
|---|---|---|
| no lando.url (`feed.for_email` on the copy, whose configuration has no `lando.url`) | 12 | 48 |
| feed stories rendered as HTML (`html` and `html-summary` views) | 4 | 16 |
| tokens of projects the viewer can't see | 3 | 9 |
| a cursor the viewer can't load | 2 | 4 |
| total: 938 URLs, 3,752 requests | 21 | 77 |

Without the `feed.for_email` pages, which the copy's configuration sends to PHP: 339 requests left to PHP → 29.

Checks (release build of 43a05f52fa): `parity-all.sh` on two fresh copies (fab71, fab72): writes 1259 / 13 / 0 (1272: the 38 scenarios of `feed-text` and `feed-text-alice`, 34 same and 4 left to PHP), web-writes 2105 / 57 / 0 (2162: the 3 of `notification-panel-alice`), verdicts == scenarios. page-compare on a fresh fab73: alice 855 / 5 / 4, admin 917 / 11 / 4, common 64 / 15 / 0, after `seed-herald-tail.py` realdata 447 / 0 / 4 (15 more pages, all same); on fab74 after `seed-public-install.sh`: anonymous 61 / 0 / 0, realdata-anonymous 720 / 0 / 5; every DIFFERENT is D9115's. Workspace tests with MySQL 2195 passed / 0 failed of 2195 announced, nginx routing ok, fmt and clippy clean.

Sites in `fallback-sites.py` for the area: 154 → 165. The text view and the worker's new paths each keep their own refusals (an object policy, a handle `phab-web` doesn't render, a call without a user, comments on commits), where the old code had one site for all of them.

What stays PHP's, and why:

- The `html` and `html-summary` views of `feed.query` and `feed.query_id`: they render the pages' story views without a web viewer (dates without a time zone, no hovercards), which Rust has no code for; bots ask for text or data.
- Text titles naming an object policy (`obj.*`), handles neither the feed nor `phab-web` renders, and calls without a user (`feed.query` from a public install's anonymous Conduit): PHP's.
- Project feed filters naming projects the viewer can't see: the token layer is `wip/search-tail`'s.
- A cursor on a story the viewer can't see: PHP's pager error, rare outside the census's synthetic cursors.
- `feed.for_email` without `lando.url`: install configuration (production has it).
- Story types this fork never writes (the legacy `PhabricatorFeedStory*` classes) and comments on commits in the worker.

## Feed and notifications 2 (`wip/feed-tail-2`)

From `rust-port` c9d7051941, on fresh copies of the dump. The dump alone leaves little to the feed: `fallback-sweep.py --feed --unread 15` asks 938 URLs (3,752 requests) and 21 fall back (77 requests: `feed.for_email` without `lando.url` 12, the `html` views 4, project tokens the viewer can't see 3, a cursor the viewer can't load 2), and `--dashboards` 3 of 192 (applications not ported, `/home/menu/view/3/`). What reaches PHP comes from what users write afterwards, so the census was run again after each kind of writes:

| After | Census | Before (URLs / requests) | After (URLs / requests) |
|---|---|---|---|
| `seed-herald-tail.py` (D50 retitled, projects added by Herald, a comment) | `--dashboards` | 5 / 14: feed stories Rust can't render 2 / 8 (`/`, `/home/`), `/home/menu/view/3/` 1 / 4, applications 2 / 2 | 2 / 2 (applications; `/home/menu/view/3/` is `wip/dashboards-tail-2`'s Home item after the merge) |
| the same, plus `seed-harbormaster-tail.py` and `seed-wide-dashboards.php` | `--dashboards` | 65 / 243: query panels 54 / 216, saved queries 8 / 24, applications 2, form tokens 1 | 53 / 195 on this branch alone (its notification panels, replaced at the merge by `wip/dashboards-tail-2`'s, which also ported the Herald, identity and portal panels) |
| `--search-actions` (alice subscribes to every file and Herald rule) | `/F*`, `/H*` | 149 / 592 ("a file transaction not ported", "a Herald rule transaction not ported") | 0 / 0 |
| `--projects` (descriptions edited from a browser, renames, members, policies) | `--feed` | 443 / 1,733: feed stories Rust can't load 379 / 1,477 (`/`, `/feed/`, story pages, project feeds and profiles), feed visibility not ported 50 / 191 (`feed.query`), the dump's 14 | 19 / 73 (the dump's) |
| `--differential` (every revision action, by four users) | `--feed` | 202 / 773: feed stories Rust can't render 161 / 611 (reviewer changes), notification titles 3 / 9, the dump's 38 / 153 | 40 / 153: `feed.for_email` without `lando.url` 31 / 124 (more pages), the `html` views 4 / 16, project tokens 3 / 9, a cursor 2 / 4 |

Ported:

1. **Revision stories' titles** (`feed_builder::REVISION_TITLES`): retitles (`differential.revision.title`, from nothing too), reviewer changes (`differential.revision.reviewers`: the lists are an inline `PHUIHandleListView`, a `<span class="">` around the links, rendered as `pht()` formats the title), project and other edges (`core:edge`, `renderHandleList()`), view and edit policies, after the links `DifferentialTransaction::getTitleForFeed()` renders and throws away (hovercard metadata in PHP's order). PHP reads the edge type as the first metadata value (`head()`): Rust reads it only when the first key is `edge:type`, and leaves other orders to PHP.
2. **Project descriptions** (`core:customfield` of `std:project:internal:description`): `shouldHide()` as other transactions (the remarkup field keeps `shouldHideInApplicationTransactions()`'s default), "%s edited Description on %s." (`PhabricatorStandardCustomFieldRemarkup`), in pages, the notification menu and `feed.query`'s text; fields from `projects.custom-field-definitions` stay PHP's.
3. **Subscribers in file and Herald rule timelines** (`herald::rule_page::subscribers_title`, `PieceTimeline`): `core:subscribers` as `SubscriptionListStringBuilder` writes it (every subscriber up to four, "added a subscriber", "removed subscribers", "edited subscribers, added: …; removed: …."), handles loaded with the viewer; the hidden edges (mentions, mutes) hidden as PHP hides them. More than four subscribers ("and N others", a dialog link) stay PHP's.
4. **Story tags** (bug): PHP loads the projects of each round of raw rows with a query of its own; Rust merged the rounds into one query, whose plan ordered edges of the same second differently (`bmo-core-security, Frontend Reviewers, secure-revision` for PHP's `…, secure-revision, Frontend Reviewers`). Now one query per round.

Evidence: `parity/web-writes/feed-tail-2-alice.json` (52 scenarios: `/feed/`, `/` and the notification menu with a story changed to each new title, secret projects among edges, edge metadata out of order, project descriptions on `/feed/`, a story page and a project profile, `/home/menu/view/3/`, H3 and F1 with subscribers added, removed, both, five, and a mute), `parity/writes/feed-tail-2-text-alice.json` (10 `feed.query` calls, `text` and `data`, results compared); page-compare of the 149 file and rule pages, of the 163 pages the `--differential` writes sent to PHP, and of the dashboards and home pages after the seeds, as alice and admin: all same.

Checks (release build of 586d78cc0e; later commits change only tests, scripts and docs): `parity-all.sh` on two fresh copies (fab65, fab66): writes 1560 / 41 / 0 (1601), web-writes 2445 / 91 / 0 (2536), verdicts == scenarios. A first run had one DIFFERENT in `herald-actions` ("Herald tags D50 while the edit tags it too", the publish task's data, a path this branch does not touch) while page-compare ran on another copy; that corpus was 48 / 48 same three times on a fresh copy, and the whole second run is clean. page-compare on a fresh fab67: alice 861 / 5 / 4, admin 923 / 11 / 4, common 64 / 15 / 0, then `seed-herald-tail.py` and realdata 474 / 32 / 4 (8 pages more, all same); on fab68 after `seed-public-install.sh`: anonymous 61 / 0 / 0, realdata-anonymous 783 / 15 / 5; every DIFFERENT is D9115's. Workspace tests with MySQL 2222 passed / 0 failed (2222 announced), nginx routing ok, fmt and clippy clean.

What stays PHP's, and why:

- The `html` views, `feed.for_email` without `lando.url`, project tokens the viewer can't see, cursors on hidden stories: as after `wip/feed-tail`.
- Edge metadata whose first key isn't `edge:type` (PHP reads another value as the type) and titles with more than four subscribers (a dialog link Rust doesn't write).
- Project custom fields other than the description (none on Mozilla's install), Harbormaster story titles (`wip/harbormaster-tail-2`'s area).
- `/feed/transactions/` (no page links it; it merges every application's transactions, whose titles Rust has for few types): not ported. This fork has no `/notification/individual/` (Aphlict was removed).

## Feed and notifications 3 (`wip/feed-tail-3`)

From `rust-port` b8ec64e489 (then 61fbe8d5cc, `wip/differential-tail-4` merged), on fresh copies of the dump. The dump's feed holds stories about revisions, commits, projects and applications only, and every census write (`--people`, `--files`, `--search-actions`, `--projects`, `--differential`, `--harbormaster`, `--herald`) adds more of the same: after all of them `--feed` asks 3,099 URLs (12,396 requests) and 53 fall back (201: `feed.for_email` without `lando.url` 42, the `html` views 4, cursors on hidden stories 4, project tokens the viewer can't see 3); `--dashboards` 0 of 192. Profile edits write no user transactions. Two everyday actions do write stories Rust couldn't load, through PHP's forms:

- an administrator renaming, empowering or defrocking a user (`/people/rename/`, `/people/empower/`): a USER story, which every feed shows; `/`, `/home/`, `/feed/`, `/feed/query/all/`, the story pages, the profiles' feeds and `feed.query` went to PHP for everyone ("feed stories Rust can't load", "feed story about objects other than revisions, commits, projects and applications"; 22 URLs per viewer with one rename);
- a user editing a file from its form (name, alternate text, visibility, subscribers): a FILE story, and notifications for the file's subscribers; once the file is hidden, those notifications are ones PHP discards.

Ported:

1. **User stories** (`title::user_feed_title`, `feed::user_feed_visibility`, shared with the publisher): "renamed %s from %s to %s.", "empowered %s as an administrator.", "defrocked %s."; approvals, disabling and test notifications hidden as `PhabricatorUserTransaction` hides them; the People icon. Renames whose old value isn't a string stay PHP's; test notifications (`notify`, shown in notifications only) too.
2. **File stories** (`title::file_feed_title`): names (the quotes are `pht()`'s format text, left raw by PHP: `Part::Literal`), alternate texts (set, changed, removed, with `phutil_nonempty_string()`), deletion, visibility, subscribers, comments; file handles (`F<id>: <name>`, "Restricted File"); the Files icon. Files shown only through what they are attached to, and thumbnails (whose visibility is their original's), stay PHP's.
3. **In every reader**: `/`, `/home/`, `/feed/` and its queries, story pages, profiles' and project feeds, the notification menu (`/notification/panel/`), `/notification/` and its queries, `feed.query`'s `data` and `text` views.
4. **Notification lists' rounds** (bug): `PhabricatorNotificationQuery::willFilterPage()` returns a list, so `PhabricatorPolicyAwareQuery::execute()` stores a later round's results at the positions of the earlier ones: with a hidden story in the first round, PHP shows fewer notifications than it found. The pager keeps that behaviour for notifications (`RESULTS_BY_POSITION`) and the menu replays PHP's rounds; a round past 100 rows goes to PHP.
5. **Home page** (bug found by the comparison): the empty "No revisions found." list initializes its tooltips when PHP renders it, before the feed panel (the behaviours' order in the page).

Census after, on a fresh copy with `--files`, a rename, a promotion and two file edits made through PHP: `--feed --unread 15` asks 942 URLs (3,768 requests) and 19 fall back (73: `feed.for_email` without `lando.url` 10 and stories about users 2 there, the `html` views 4, project tokens 3); the rename and file stories send nothing else to PHP. Sites (`fallback-sites.py`, "Feed and notifications"): 166 → 174, the new guards being the cases above that stay PHP's (attachments, thumbnails, phantom user and file notifications, test notifications, an overheated notification query).

Evidence: `parity/web-writes/feed-tail-3-alice.json` (45 scenarios: 41 same, 4 left to PHP) and `feed-tail-3.json` (admin, 34: 31 same, 3 left to PHP): `/feed/`, `/`, story pages and `?userPHIDs=` after each user and file story, a file alice can't see, a file shown through an attachment, a thumbnail, the menu and `/notification/` with file and user notifications read and unread, a phantom one, a hidden revision among the newest notifications; `parity/writes/feed-tail-3-text-alice.json` (34 `feed.query` calls, `text` and `data`: 29 same, 5 left to PHP); page-compare `feed-tail-3` (13 pages after `seed-feed-tail-3.py`), as alice and admin: all same.

Checks (release build of 50f48ee4f5, `rust-port` 84c3b6bd0f merged: `wip/harbormaster-tail-3`): `parity-all.sh` on two fresh copies (fab65, fab66): writes 1748 / 58 / 0 (1806), web-writes 2738 / 127 / 0 (2865), verdicts == scenarios once `merge-checks`, whose run stopped on a failed request to the copy after 5 of 8 scenarios, was rerun on a fresh copy (8 / 0 / 0). page-compare on a fresh fab67: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, then `seed-herald-tail.py` and realdata 485 / 31 / 4, then `seed-feed-tail-3.py` and `feed-tail-3` 13 / 0 / 0 as alice and as admin; on a fresh copy after `seed-public-install.sh`: anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5; every DIFFERENT is D9115's. Workspace tests with MySQL 2247 passed / 0 failed (2247 announced), nginx routing 486 ok / 0 other, fmt and clippy clean.

What stays PHP's, and why:

- `feed.for_email` (a pending decision; its user stories too), the `html` views, project tokens the viewer can't see, cursors on hidden stories: as before.
- Files visible only through their attachments and thumbnails (PHP's file query loads the objects and originals; no such story on the install), renames with a non-string value, test notifications (`notify`, sent from `/people/manage/` by administrators), phantom notifications (PHP deletes them when it reads).
- `FeedPublisherHTTPWorker`: queued only with `feed.http-hooks`, which Mozilla's install leaves empty; not ported. This fork has no notification aggregation worker (Aphlict was removed).

## Feed and notifications 4 (`wip/feed-tail-4`)

From `fabrique-20270101.1` (865f4efd7a). Census on fresh copies of `cebu-20261216.sql`, release builds (the tag's, then the branch's, on the same copies): `fallback-sweep.py --feed --unread 15` as alice, admin, emilio and valentin on a private copy, `--feed` as `anonymous` and `nobody` on a copy made public by `seed-public-install.sh`. The sweep now also asks the advanced searches of `/feed/` and `/notification/`, `/feed/transactions/`, `?viewerProjects=self`, `?unread=1`, `/notification/panel/` as a page, the email settings panels, a user's and a project's stories together, visitors' Conduit calls, and checks nginx's routes (what nginx sends to PHP is counted as "(nginx sends it to PHP)").

The dump's feed holds few kinds of stories; everyday actions made through PHP write more, which sent every feed (`/`, `/feed/`, story pages, profiles, project feeds, `feed.query`'s text) and the notifications to PHP for everyone: a comment, an acceptance, a concern or an auditor on a commit, a project's icon, color or watcher, a revision's author, repository, AI change, uplift request or auditors field. `seed-feed-tail-4.py` makes one of each through PHP's Conduit methods and the project watch form; the "seeded" census runs after it.

| Census (requests left to PHP) | before (tag) | after (branch) |
|---|---|---|
| `--feed`, users, fresh copy | 84 of 3,796 (22 of 949 URLs) | 76 of 3,796 (19 URLs) |
| `--feed`, users, after `seed-feed-tail-4.py` | 186 of 3,852 (55 of 963 URLs) | 76 of 3,852 (19 URLs) |
| `--feed`, visitors | 10 of 1,898 (5 of 949 URLs) | 4 of 1,898 (2 URLs) |

| Reason (`--feed`) | before users / seeded / visitors | after users / seeded / visitors |
|---|---|---|
| feed stories Rust can't render (commit comments, acceptances, concerns and auditors; project icons, colors and watchers; revision authors, repositories, AI changes, the uplift request and auditors fields) | 0 / 90 / 0 | 0 / 0 / 0 |
| feed titles Rust can't render as text (`feed.query` `text`, project icons) | 0 / 12 / 0 | 0 / 0 / 0 |
| notification titles Rust doesn't render (`/notification/` and its queries) | 0 / 3 / 0 | 0 / 0 / 0 |
| unread notifications about objects other than revisions, users and files (the menu) | 0 / 1 / 0 | 0 / 0 / 0 |
| the notification panel as a page (`GET /notification/panel/`) | 4 / 4 / 0 | 0 / 0 / 0 |
| a cursor the viewer can't load (`?after=` a story about a revision they can't see) | 4 / 0 / 4 | 0 / 0 / 0 |
| a page without its Phabricator style (visitors' `?viewerProjects=self`: an error page) | 0 / 0 / 2 | 0 / 0 / 0 |
| no `lando.url` (`feed.for_email`, the user's open decision) | 48 / 48 / 0 | 48 / 48 / 0 |
| feed stories rendered as HTML (`feed.query`'s `html` and `html-summary` views) | 16 / 16 / 0 | 16 / 16 / 0 |
| (nginx sends it to PHP) `/feed/transactions/` and its `all` query | 8 / 8 / 4 | 8 / 8 / 4 |
| a search query (`/notification/?unread=1`) | 4 / 4 / 0 | 4 / 4 / 0 |

(The seeded census of the tag has no cursor line: with the seed's stories first in the feed, the pages of the cursor fell back for their stories before their cursor.)

Ported:

1. **Commit stories beyond `audit:commit`** (`feed_builder::TitlePlan`, `title::audit_feed_title`): `PhabricatorAuditTransaction::getTitleForFeed()` renders the author's and the commit's links first; its own titles (inline comments, the `audit:action` accept, concern, resign and close) reuse them, the others (comments, `diffusion.commit.*` actions, subscribers, projects, edges) go to the modular or core title, which renders them again: both discarded, as in PHP. The auditors' untranslated `pht()` formats ("%s added %s auditor(s) for %s: %s.", removed, edited) with an inline handle list; maps that aren't maps and unchanged lists stay PHP's.
2. **Project icons and colors** (`title::project_feed_title_with_icons`, `shade_name`): the icon's label from `projects.icons` (the configuration's names), the color by `getShadeName()`; `project_manage.rs` now uses the shared `shade_name`. **Watchers** (`PhabricatorObjectHasWatcherEdgeType`, edge 47): "added a watcher for", "added watchers for", removed, and the untranslated edit format with its counts.
3. **Revision author and repository changes**: "changed the author of %s from %s to %s." and the repository titles, whose handles PHP renders without hovercards (`renderHandle()`); the author's values must be user PHIDs, the repository's repository PHIDs or null (a diff PHID stays PHP's). Repository handles (`R<id> <name>`, closed state) load with the Harbormaster handles. **AI changes** (`mozilla.ai-change.request` with an object value, `approve`) and the **uplift request** and **auditors** custom fields (which can't be disabled: "updated the uplift request field for", "updated").
4. **In every reader**: `/`, `/home/`, `/feed/` and its queries, story pages, profiles' and projects' feeds, the menu, `/notification/` and its queries, `feed.query`'s `text` view (project icons by label there too).
5. **The notification menu opened as a page** (`GET /notification/panel/` without `__ajax__`): PHP answers the same JSON, numbered from the first metadata block; errors before rendering (the application, policies) stay PHP's (they take the page's forms there), Quicksand too.
6. **Unread notifications about commits and projects** in the menu: `prunePhantomNotifications()` marks read the ones whose handles aren't complete; Rust checks the commits and projects the viewer loads (`story::visible_commits`, `visible_projects`) and leaves phantoms to PHP (it writes).
7. **A cursor whose story the viewer can't load** (`?after=`, `?before=` on `/feed/` and its queries): PHP's cursor query runs as the viewer and raises the invalid cursor error, as for a cursor naming no story (`feed_builder::cursor_is_visible`).
8. **Visitors' `?viewerProjects=self`**: `withMemberPHIDs(array(null))` matches no project (Rust failed on the empty PHID), so every story shows, as "Advanced Search"; visitors' feed queries no longer draw "Save Query" (`$user->isLoggedIn()`), which numbered one metadata ID too many on their `?userPHIDs=`, `?projectPHIDs=` pages too.

What stays PHP's, and why:

- `feed.for_email` (the user's open decision), the `html` views (`feed.query` renders PHP's `PHUIFeedStoryView` in Conduit's context; used by no known client).
- `/feed/transactions/` (not routed: the titles of every application's transactions, `getTitle()`, not the feed's).
- `/notification/?unread=1` (PHP saves a query from the request, then shows it: notifications have no saved query page in Rust).
- Phantom notifications (PHP marks them read), commit stories of other actions PHP doesn't know, auditors' values which aren't maps, revision authors which aren't users, repositories which aren't repositories, AI change requests without an object, other custom fields.

Evidence: `parity/web-writes/feed-tail-4-alice.json` (46 scenarios built from the rows PHP wrote for the seed: `/feed/` and the story page after each of 18 stories, then `/`, `/feed/`, `all`, `?projectPHIDs=`, a profile, a project, `/notification/`, `unread`, the menu as a page and as an Ajax request after all of them, with alice's unread notifications and her cached count: 46 same); `parity/writes/feed-tail-4-text-alice.json` (37 `feed.query` calls, `text` and `data`: 37 same); page-compare `feed-tail-4` (14 pages after `seed-feed-tail-4.py`, as alice and admin) and `feed-tail-4-anonymous` (7 pages, public copy).

## Projects' tail: what users do on projects (`wip/projects-tail`)

From `rust-port` 5c8997635b. The 125 project sites are guards; what decides is what the real projects make users reach. The dump holds 38 projects (Mozilla's review groups, `secure-revision` and four BMO security groups): no subproject, milestone, space, subtype, custom field, workboard or project picture, icons `project` and `group`, colors `blue` and `red`, three projects visible only to `secure-revision`'s members, timelines with their creation, policies, icons, colors, members and descriptions only. So the "subprojects and milestones", "subtypes", "spaces" and "custom fields" guards are never reached by real data, and Mozilla's install doesn't use workboards (the fork removed them).

Census, alice, admin, emilio and valentin on a fresh copy:

- **Pages** (`fallback-sweep.py --only '/(project|tag)/'`: each project's view, profile, members, subprojects and Manage pages, its tag, the lists): 322 URLs, 0 fall back, before and after.
- **What users do beyond the pages** (`fallback-sweep.py --projects`, new): for every project the edit, picture, subproject and milestone forms, the menu configuration, every dialog (members, join, leave, watch, unwatch, mail, archive, lock, subproject warning, removals of the first member and watcher) as pages and as workflow requests, then each viewer's writes one at a time in an order which leaves memberships as they were (join and leave, watch and unwatch, mail twice, archive twice, the edit form posted unchanged, then its description edited from a browser and restored), and the Conduit calls of arc, moz-phab, Lando and BMO's group sync (`project.search` by slugs, PHIDs, members, watchers, names, queries, builtin keys, with attachments; `project.query`; `project.edit` with members, descriptions and policies, and BMO's group creation). Before: 5,410 requests, 291 fall back: description changes 143 (every browser post: textareas send CRLF lines), the picture form 143, the advanced search 4, `project.edit` of a project the viewer can't see 1; with BMO's calls (alice and admin), `project.edit`'s policies 12 ("transactions not ported"). After: 5,452 requests, 156 fall back: the picture form 143, `project.edit` of projects the viewer can't see 7, policies which would exclude the actor 4, BMO's creation of a group with its policies 2.
- **After a round of writes**: once those writes are made, the project pages fell back again for timelines Rust didn't draw: 572 of 1,288 requests (Manage pages with renames, hashtags, descriptions: "a project transaction not ported" 429; profiles' feed stories 143). After the timeline port: 143, the profiles' feed stories alone ("feed stories Rust can't render/load", `wip/feed-tail`'s area).

Ported:

1. **Descriptions from browsers** (`project_edit.rs`): the form's fields read as `getStr()` reads them (CRLF and CR become LF), and an emptied description (null: the transaction's new value, the `project_customfieldstorage` row deleted, `save_description()`).
2. **The advanced search** (`/project/query/advanced/`, Phabricator style): the form alone, of the empty query PHP saves (the same `search_savedquery` row, a GET write) or of a saved query (`?query=`); builtin and named queries' forms stay PHP's.
3. **Policy exceptions of root projects the viewer can't edit** on the edit form, the member and watcher dialogs and the picture form (as the archive dialog was).
4. **`project.edit`'s `view`, `edit` and `join`** on existing root projects, validated as `validatePolicyTransaction()` validates them (see `edit.rs`), what BMO sends when a security group's policies change.
5. **Project timelines in the Phabricator style** (`project_manage_page.rs`): renames, hashtags (with `PhabricatorUSEnglishTranslation`'s forms), descriptions (with "Show Details"), the status, the membership lock and the default picture chosen again.
6. **A fix**: a project's new view policy didn't scramble the secrets of its attached files (`scrambleFileSecrets()`) on the web form; such edits now go to PHP, on the form and in Conduit.

What stays PHP's, and why: the picture form (it lists `resources/builtin/projects/v3/` in `find`'s order, which depends on the PHP container's file system, and creates the builtin files and the icon-and-color picture with GD), pictures set (file handles), the creation of projects with policies (BMO, rarely), policies which would exclude the actor (PHP's validation error), `project.edit` on projects the viewer can't see (PHP's exception), subprojects, milestones, spaces, subtypes and custom fields (no real data), the forms of builtin and named advanced searches, the profiles' feed stories (`wip/feed-tail`). Sites: 125 → 128, 3,628 → 3,631 in all (new guards: files to scramble, policies Rust leaves to PHP, the advanced searches of builtin and named queries, unusual hashtag lists in timelines).

Evidence: `parity/writes/projects-tail.json` (admin, 17 scenarios: 8 same, 9 left to PHP) and `projects-tail-alice.json` (6: 4 same, 2 left to PHP); `parity/web-writes/projects-tail-alice.json` (20: 19 same, 1 left to PHP: CRLF, emptied, unchanged and lone-CR descriptions, the advanced search with its saved row, the policy exceptions of an administrators-only and a group-only project on every form and dialog, as pages and workflow requests, a view policy with a private file); `seed-projects-tail.py` and page-compare's `projects-tail` list (Manage pages with every ported title, the policy exceptions, the advanced search).

Checks (release build of the branch): full `parity-all.sh` on two fresh copies (fab65, fab67): writes 1237 / 20 / 0 (1257), web-writes 2230 / 67 / 0 (2297), verdicts == scenarios; page-compare alice 861 / 5 / 4, admin 923 / 11 / 4, common 64 / 15 / 0, `realdata` 432 / 0 / 4, `projects-tail` admin 12 / 1 / 0 and alice 13 / 0 / 0, anonymous 61 / 0 / 0, `realdata-anonymous` 720 / 0 / 5 (every DIFFERENT is D9115's).

## Transactions, edit engines and Conduit core (`wip/transactions-tail`)

From `rust-port` 37fda6c83a, on fresh copies of the dump (`cebu-20261216.sql`). `fallback-sweep.py --transactions` asks, as alice, admin, mak and sthompson (and as a logged-out visitor after `seed-public-install.sh`, `--viewers anonymous`):

- every transaction link of the pages PHP draws for the census's 1,155 pages (revisions, Herald rules, Harbormaster, dashboards, projects, repositories and their manage and history pages): change details (`detail`, `old`, `new`), raw comments, comment histories, edits, removals and quotes, as pages and as the workflow requests the timelines send; the "Show Older" links with their view data;
- the edit engine pages, three levels deep from `/transactions/editengine/` (engines, form lists and their queries, forms, defaults, locks, orders);
- the Conduit core: `conduit.ping`, `conduit.getcapabilities`, `conduit.query` and `user.whoami` in every encoding (JSON, form, GET, no parameters, the console's and `output=human`, a bad token), an unknown method, `transaction.search` (JSON and form), the search variants, and the error paths of seven `*.edit` methods (no transactions, a map, an empty list, items without type or value, unknown types, unknown objects and integer identifiers).

Before (`rust-port` 37fda6c83a):

| Reason | Requests |
|---|---|
| a page without its Phabricator style (the form lists of engines and their queries) | 80 |
| (not routed) edit engine forms' `view`, `edit/nocreate` and `defaults` pages | 72 |
| `*.edit` calls with unusual transaction lists (none, a map) and unusual transactions (no type) | 72 |
| a saved search query (form lists' advanced search and saved queries) | 48 |
| policy exceptions Rust doesn't explain (forms a non-administrator can't edit) | 48 |
| human-readable output (Conduit's console and `output=human`) | 36 |
| `*.edit` errors on revisions the viewer can't see, identifiers other than IDs and PHIDs, plans the viewer can't edit, unknown types, commits and repositories | 87 |
| edit engines with other create policies (sort pages) | 24 |
| an emptied comment's raw, edit and remove dialogs ("a removed comment") | 10 |
| others (unknown methods, a form limit, `phid.lookup` names, empty lists) | 26 |
| total: 978 URLs, 2,466 requests | 503 |

As a logged-out visitor: 500 of 502 requests left to PHP, among them 139 references each to raw comment pages, raw comment dialogs and quotes, Herald rule details (6) and an application policy's rules (2), all "logged out".

Ported:

1. **Emptied and removed comments** (`transactions.rs`, `comment_edit.rs`): an emptied comment (`isDeleted` 1, which a removal by hand leaves) shows its raw, edit and remove dialogs and pages with an empty text, as PHP; its quote is PHP's 404 (`isEmptyComment()`, PHP's `trim()` characters); a removed comment (`isDeleted` 2) is PHP's plain `400 Bad Request` (`Aphront400Response`) on every dialog, page and post, the history's included.
2. **Malformed transaction lists of every `*.edit` method** (`phab-conduit/src/edit.rs`, `transactions_error()`): `getRawConduitTransactions()`'s exceptions (`ERR-CONDUIT-CORE`, its messages with the item's key) for transactions which are missing or not a list, items which aren't dictionaries or lack `type` or `value`, before the object is loaded, as PHP; Differential checks them before the creation path.
3. **Logged-out visitors' transaction dialogs** (`transactions.rs`): raw comments, change details, comment histories and custom policy rules (the controllers which `shouldAllowPublic()`) for visitors of a public install, as pages and as the dialogs their timelines open, filtered as for users (the transaction query's policies); quote, edit and remove pages (users only in PHP) give visitors PHP's login page. The modern style stays PHP's for them.
4. **Harbormaster's "Show Older"** (`rust-web.conf`): builds', buildables', plans' and steps' older timeline pages were ported by `wip/harbormaster-tail` but not routed.

Evidence:

- `parity/writes/conduit-edit-errors.json` (as admin): 130 malformed calls over 13 `*.edit` methods: 130 same.
- `parity/web-writes/transactions-tail-alice.json`: 22 scenarios (emptied and removed comments: dialogs, pages, posts, the quote, an emptied comment's history): 22 same.
- `parity/web-writes-public/transactions-tail-anonymous.json`: 16 visitor scenarios (raw pages and dialogs with and without an anonymous session, a comment on a revision visitors can't see, an edited comment's history, a summary edit's details, Herald rule details, an application policy's rules, the login page of quote, edit and remove): 16 same.
- `parity/ajax/harbormaster-show-older.json` as alice after `seed-harbormaster-tail.py`: 5 same, 2 left to PHP (unchanged).

After (same requests on a fresh copy; the census adds one request, a comment history):

| Reason | Requests |
|---|---|
| a page without its Phabricator style | 80 |
| (not routed) edit engine forms' pages | 72 |
| a saved search query | 48 |
| policy exceptions Rust doesn't explain | 48 |
| human-readable output | 36 |
| `*.edit` errors on objects (revisions the viewer can't see, other identifiers, plans the viewer can't edit, unknown types, commits and repositories) | 75 |
| edit engines with other create policies | 24 |
| others | 26 |
| total: 978 URLs, 2,467 requests | 409 |

As a logged-out visitor: 214 of 502 left to PHP (the quotes, which the timelines post: PHP's login dialog; the edit engine pages).

Checks: see RUST_PORT_STATUS.md (2026-12-24, transactions tail).

Sites in `fallback-sites.py`: Transactions and edit engines 99 → 97, Conduit core 58 → 58.

What stays PHP's, and why:

- The edit engine form lists and their queries in the Phabricator style, the form pages (`view`, the form preview) and the defaults, lock and order pages of non-administrators: administrators' configuration pages, a few views a month; the policy exceptions of non-administrators name an object policy Rust doesn't explain.
- Conduit's console output and `output=human`, and calls authenticated by a web session cookie: the console is a developer tool whose session path (CSRF of the web session) is security-sensitive; PHP keeps it.
- `*.edit` errors about the object (revisions the viewer can't see, monograms such as `R1`, plans the viewer can't edit, unknown objects of Diffusion): each method's own refusal path, which arc, moz-phab and Lando don't take.
- Quote posts from visitors (PHP's login dialog) and edits and removals of emptied comments (posts): PHP's.
- `conduit.connect`, `conduit.getcertificate`, MFA, passwords, OAuth and one-time tokens: PHP's by rule.

## Files' tail: what real use writes and asks (`wip/files-tail`)

From `rust-port` 5c8997635b. `fallback-sweep.py --files` does on a fresh copy what real use does to Files: moz-phab's uploads (`file.allocate`, then `file.upload` or `file.querychunks` and 4 MiB `file.uploadchunk`s, 9 MiB, 5 MiB and image payloads), arc's `file.upload`, drag and drop (small files and a chunked 9 MiB drop), raw diffs and raw changeset files stored by browsing, then, for alice, admin, emilio and valentin, every file's page, info and transforms, the curtain lists of attached objects, the upload pages, thumbnails, the links pages hold, download posts, documents and lightboxes as Ajax, and Conduit's `file.info`, `file.download` and `file.search` of every file. The dump stores all its 113 files in MySQL (`blob`): 111 PNGs (profile images), two Harbormaster logs (F42, F43, attached to build logs); no `storage.*` setting in `config_entry`. Production's storage engine can't be told from the dump (the local configuration only sets the MySQL engine's size and `security.alternate-file-domain` from `PHABRICATOR_CDN_URI`); Rust leaves S3, local disk and encrypted storage to PHP whatever it is.

Before (old binary): 1,769 URLs, 8,185 requests, 1,707 fall back. By reason (requests): thumbnails not made yet 1,416 (PHP makes them with GD); a file the viewer can't see 72 (Conduit and document Ajax of others' files); temporary and partial files 70; files visible through their objects 25 (curtain lists of diffs); download posts 24 and the download dialog 24; Conduit on files attached to build logs 12; JSON and Remarkup engines 36; incomplete chunked files 6 and `(not JSON)` 6, both from a real bug: axum's 2 MiB `DefaultBodyLimit` answered 413 (which nginx doesn't replay) to moz-phab's `file.upload` of a few MiB and to every 4 MiB `file.uploadchunk`; view policies Rust can't describe 6; the upload dialog's page 8; empty raw diffs 2.

Ported:

1. **Request bodies up to 32 MiB** reach the handlers (`DefaultBodyLimit::max(MAX_BODY_BYTES)`, as `RequestBodyLimitLayer`, PHP's `post_max_size` and MySQL's packet size).
2. **The download dialog** (`/file/download/` and non-viewable `/file/data/` for logged-in viewers on the main domain): as a page in the Phabricator style and to workflow requests; its form posts to the absolute CDN URI, so, as `phabricator_form()`, without a CSRF token (now the rule of every Rust form). **Its post** downloads (no CSRF check: nothing is written). **The main domain's redirect** to `security.alternate-file-domain`.
3. **File pages**: temporary files (the "Temporary" tag, "Expires" with the time left), user and custom view policies in the header, chunked files in MySQL (the "Chunks" tab), files attached to diffs, repositories and build logs; documents of chunked files.
4. **Conduit**: `file.info` and `file.download` of a file the viewer can't see answer PHP's policy exception.
5. **Handles and visibility**: file handles (build logs, curtain lists) through the same query as file pages; a file its policy shows is kept whatever it is attached to (only hidden files' attachments are checked), so files attached to users no longer send lists to PHP; repository handles closed when not tracked, as `getStatus()`.

After (fab70, fresh, release build of the branch): 2,214 URLs, 10,025 requests (more, because the pages now drawn link more documents), 2,079 fall back. On the 7,617 viewer-requests both runs made, those falling back for another reason than thumbnails went from 235 to 50 (files attached to build logs in Conduit 12, the upload dialog's page 8, JSON and Remarkup engines 12, files the viewer can't see 16, empty raw diffs 2); thumbnails not made yet stay 1,332. The new requests falling back are documents of files the viewer can't see (405: the census asks every viewer for every file's documents; no page links them for a viewer who can't see the file, PHP answers its policy exception dialog), thumbnails (84) and JSON or Remarkup engines over text files (208).

| Viewer | Rust before | PHP before | Rust after | PHP after |
|---|---|---|---|---|
| alice | 1,880 | 464 | 2,340 | 479 |
| admin | 1,834 | 469 | 2,266 | 512 |
| emilio | 1,382 | 387 | 1,670 | 544 |
| valentin | 1,382 | 387 | 1,670 | 544 |

What stays PHP's, and why: thumbnails not made yet (GD's bytes), partial uploads' pages, ranges of chunked files, PDFs shown inline (their CSP), storage engines other than MySQL and encryption (production may use S3: never reached from Rust), Conduit on files attached to build logs, the documents' policy exception for hidden files, JSON PHP formats with a message and Remarkup or JSON engines Rust doesn't run, the upload dialog outside a workflow, empty raw diffs, the dialog in the modern style or to Quicksand, thumbnails of hidden files in Conduit and policies Rust can't explain.

Evidence: `parity/web-writes/files-tail.json` (23 scenarios, admin: 22 same / 1 PHP) and `files-tail-alice.json` (8 same), `parity/writes/files.json` (4 new policy-exception scenarios, same), tests in `phab-web/tests/files.rs`, `apps/files/tests/{upload,search}.rs`, `phui/page.rs`.

## Files' tail, second pass (`wip/files-tail-2`)

From `rust-port` 256c205819. `fallback-sweep.py --files` as `wip/files-tail` left it (real uploads, drops and raw diffs, then every file's pages, data, transforms, documents and Conduit reads as alice, admin, emilio and valentin), then, from this branch on, the list too (its builtin queries, the advanced search, links' parameters, three search form posts per viewer), every file's edit and delete forms and the detach dialogs of attachments. The other modes (default and `--system` on one copy, `--search-actions`, `--remarkup` and `--transactions` on another), tallied with `fallback-tally.py --area Files`, add "edits without effect" (subscriptions posted to files and Herald rules: PHP still saves the object), "muting files, which PHP fails", policy explanations of hidden objects and the empty raw diffs again; those stay PHP's.

| Reason (requests left to PHP) | before (fab70, `rust-port`) | after (fresh fab70, release build of 9c7a3ba643) |
|---|---|---|
| a transform not made yet (thumbnails: GD) | 1,416 | 1,416 |
| a file the viewer can't see (documents of hidden files) | 421 | 0 |
| JSON Rust didn't format, Remarkup Rust didn't render (engines on file pages) | 148 | 0 |
| JSON documents PHP formats with a message (text which isn't JSON: JsonLint's message) | 72 | 144 |
| files attached to other objects (`file.info`, `file.download`, `file.search` of F42 and F43, build logs' files) | 12 | 0 |
| the upload dialog's page | 8 | 0 |
| empty raw diffs (PHP answers 500) | 2 | 2 |
| total on the requests both runs make | 2,079 of 10,025 | 1,562 of 10,025 |
| new requests: detach dialogs of files visible through their repositories | - | 28 |
| new requests: the list with `?name=` or `?createdStart=` (ngrams, PHP's date parser) | - | 8 |
| total | 2,079 | 1,598 of 11,689 |

The JSON files which went to PHP as "JSON Rust didn't format" are the text files the census asks the JSON engine of; Rust now reaches the parse and leaves PHP's message to it, hence 72 → 144 under that reason. Search form posts (12) and the advanced search (4) are all Rust's. Fallback sites of the area: 218 → 225 (the new handlers' own refusals).

| Viewer | Rust before | PHP before | Rust after | PHP after |
|---|---|---|---|---|
| alice | 2,340 | 479 | 2,796 | 439 |
| admin | 2,266 | 512 | 2,781 | 413 |
| emilio | 1,670 | 544 | 2,257 | 373 |
| valentin | 1,670 | 544 | 2,257 | 373 |

Ported:

1. **Policy exceptions of Ajax requests** (`error_pages.rs`): a rejected Ajax request outside a workflow gets PHP's Ajax error (`PhabricatorAjaxRequestExceptionHandler`, ahead of the policy handler): `{"code": "PhabricatorPolicyException", "info": "[<title>] (<capability>) <rejection> // <details>"}`, the message `rejectObject()` builds. Documents of hidden files (`files/document.rs`) are now that error to the file page's Ajax and the 403 page otherwise; Diffusion's workflow dialog over them stays PHP's.
2. **Build logs' files in Conduit** (`apps/files/src/search.rs`, `apps/harbormaster`): `file.info`, `file.download` and `file.search` check files attached to build logs through `HarbormasterBuildLogQuery`, which Harbormaster registers (`set_object_checker`).
3. **The JSON and Remarkup engines on file pages** (`files/page.rs`): the engines' first view when selected, as the documents already drew them.
4. **The upload dialog as a page** (`files/upload.rs`): outside a workflow, the dialog in `newPage()` under Files' crumb, and its post without files.
5. **The search form's posts and the advanced search** (`files/search.rs`): every field read as `buildSavedQueryFromRequest()` reads it, the query saved, then the redirect to `/file/query/<key>/#R`; `/file/query/advanced/` saves the empty query or shows the form of the unnamed query `?query=` names.

What stays PHP's, and why: thumbnails not made yet (GD's bytes), JSON PHP rejects with JsonLint's message (an L port for files nobody opens as JSON), the `name` constraint (ngrams) and dates PHP parses in searches, detach dialogs of files seen through repositories, the advanced search of builtin and named queries, the saved queries' editor, invalid CSRF tokens of search posts (PHP's exception page with the list's chrome), subscriptions without effect and mutes (PHP's writes and its failure), empty raw diffs (PHP's 500), storage engines other than MySQL and profile pictures (`wip/people-tail-2`).

Evidence: `parity/web-writes/files-tail-2.json` (30 scenarios, admin: 28 same / 2 PHP) and `files-tail-2-alice.json` (23: 20 same / 3 PHP), `parity/writes/files-tail-2.json` and `files-tail-2-alice.json` (8 + 8 same); tests in `phab-web/tests/styles.rs` (`file_documents_dialogs_and_engines_render_in_the_phabricator_style`, `file_search_posts_and_the_advanced_search_render_in_the_phabricator_style`, the Ajax errors of projects), `apps/harbormaster/tests/harbormaster.rs` (`files_of_build_logs_follow_their_logs`).

## People and settings' tail (`wip/people-tail`)

From `rust-port` 0f98da75e7. Authentication stays PHP's by rule (MFA, passwords, OAuth, one-time links, sessions, `conduit.connect`, SSH keys, API tokens, registration, login, logout); the rest of "People, settings and auth" is profiles, people lists and searches, typeaheads, `user.*` Conduit calls and the pure preference panels.

Census (`fallback-sweep.py --people`, new: every user's profile pages, the people lists and their searches, every settings panel as a page, a workflow request and a post of its own form scraped from the page, the people datasources, `user.search`/`user.query`/`user.whoami` as arc, moz-phab, Lando and BMO call them, and preference saves one at a time; routes nginx doesn't send to Rust counted as PHP's), alice, admin, emilio and valentin on a fresh copy. Before: 9,144 requests, 753 fall back (291 of 2,454 URLs): nginx sends it to PHP 284 (the Owner/AnyOwner/NoOwner datasources, Maniphest's, unused on Mozilla's install; typeahead browse dialogs; `/settings/builtin/global/`, invitations and the authentication panels), the profile picture form 368, settings panels' workflow requests 56, the profile edit form 8 and the advanced search, people search posts 8, `?query=` and dates 8, the `availability` attachment 4, the relevance order 4, the people logs' advanced search 1. After: 9,152 requests, 721 fall back (277 URLs): nginx 284, the picture form 368, settings workflow requests 56, people search posts without `__form__` 4 (PHP shows the form), dates 4, the relevance order 4, the logs' advanced search 1.

Ported:

1. **The profile edit form** (`/people/editprofile/<id>/`) in the Phabricator style, byte for byte, with the public-profiles warning; its posts read their fields as `getStr()` (CRLF and CR become LF: every browser post of a blurb was a DIFFERENT, an existing bug).
2. **People search form posts** (`/people/`, `/people/query/<key>/`, the advanced search): saved as PHP saves them and redirected to `/people/query/<key>/#R`; CSRF as `isFormPost()` (PHP's exception page); the fulltext `query`; the advanced search's form in the Phabricator style.
3. **`user.search`'s `availability` attachment**, from the users' caches; stale or unreadable caches are rebuilt and written as `PhabricatorUserQuery` writes them (not on read-only installs), users with calendar invitations go to PHP.
4. **Settings forms' invalid CSRF tokens** in the Phabricator style: PHP's exception page.

What stays PHP's, and why: authentication (by rule), the picture form (PHP's image library, files' work), typeahead browse dialogs and the Owner datasources (shared typeahead code, no real use), settings panels as workflow requests (no page sends them), global default settings (admins only, rarely), dates in people searches and the relevance order (shared code), the logs' advanced search.

Evidence: `parity/writes/people-tail.json` (admin, 10 scenarios: 8 same, 2 left to PHP), `parity/web-writes/people-tail-alice.json` (25: 20 same, 5 left to PHP: preference saves of four panels, values PHP refuses, the profile form unchanged and with CRLF, people search posts from every form, bad CSRF tokens); page-compare's `people-tail` list (9 / 0 / 0 as alice and admin, 5 / 4 / 0 as a visitor).

Checks (release build of the branch): full `parity-all.sh` on two fresh copies (fab66, fab67): writes 1279 / 26 / 0 (1305), web-writes 2253 / 72 / 0 (2325), verdicts == scenarios; page-compare alice 861 / 5 / 4, common 64 / 15 / 0, `realdata` 447 / 0 / 4, admin 917 / 17 / 4 (after the Herald seed: 6 feed pages with its stories), anonymous 61 / 0 / 0, `realdata-anonymous` 720 / 0 / 5 (every DIFFERENT is D9115's).

## Diffusion's tail: repositories, commits and Conduit (`wip/diffusion-tail`)

From `rust-port` 38239ffb1c, on fresh copies of the dump (`cebu-20261216.sql`). `fallback-sweep.py --diffusion` asks, as alice and admin:

- the Diffusion pages of `pages()` and every spelling of each repository (ID, callsign, short name), its pages (browse, history, branches, tags, compare, clone, lint, refs, change, pathtree, manage panels and history, edit pages, URIs, the picture), its commits (pages, branches, tags, edit), identities and external links, then two rounds of the links PHP's pages draw (3,000 at most per round);
- their Ajax as PHP's scripts send it: `lastmodified` with the paths of the page's behavior and the CSRF token in `X-Phabricator-Csrf` (as `JX.Workflow` sends it), blame and document requests, the file engines of 40 file tips, the hovercards of repositories and commits, nine Diffusion typeaheads with eight prefixes;
- Diffusion's Conduit in JSON and form encoding, ranked by real clients: `diffusion.repository.search` as moz-phab's `uplift` (`projects` by hashtag with callsigns or short names, limit 1), arc (`uris` constraint and attachment) and Lando (PHIDs, projects attachment) call it, `repository.query` with arc's `remoteURIs`, `diffusion.querycommits` as bugbug calls it (a form `limit`, abbreviated names), `diffusion.commit.search`, `audit.query`, `diffusion.internal.commit.search`, and every read method of each repository.

Before (`rust-port` 38239ffb1c), 1,365 URLs:

| Reason | Requests |
|---|---|
| Mercurial repositories | 243 |
| (not routed) Diffusion typeaheads | 144 |
| the history of a symbolic commit (`history/<branch>/;<hash>`) | 104 |
| a working copy this host doesn't have (R3) | 97 |
| repository URI constraints (`uris`) | 80 |
| repository project constraints (`projects`) | 48 |
| browsing a symbolic commit | 44 |
| the branches of a commit | 42 |
| the tags of a commit | 42 |
| a request with an invalid CSRF token (`lastmodified`, the header's token) | 30 |
| JSON documents PHP formats with a message | 30 |
| the uris and metrics attachments | 28 |
| a saved search query | 20 |
| (not routed) `/diffusion/edit/` forms | 18 |
| an unusual limit (a form `limit`) | 16 |
| hovercards of commits | 16 |
| a query string (`compare/?commit=`) | 14 |
| others (Git failures, binaries this host lacks, repository forms, unpublished commits, census artifacts) | 106 |
| total: 2,641 requests (alice 556, admin 566) | 1,122 |

Ported:

1. **`diffusion.repository.search`'s `projects` constraint** (`repository_search.rs`): PHIDs and hashtags, resolved as `PhabricatorProjectPHIDResolver` resolves them (lowercased, only projects the viewer sees), one constraint per project (all must match); a project the viewer can't see, an unknown hashtag or another PHID give no result, as `PhabricatorEmptyQueryException` does. moz-phab's `uplift` train lookup is Rust's.
2. **The `uris` constraint and `repository.query`'s `remoteURIs`** (`remote_uri.rs`, `legacy_query.rs`): each URI normalized as Git, Subversion and Mercurial with `ArcanistRepositoryURINormalizer`'s rules (the install's domain as `<base-uri>`), matched on `repository_uriindex`. arc's remote lookups are Rust's.
3. **The `uris` and `metrics` attachments**: each repository's URIs (`builtinProtocol IS NULL`, as Mozilla's PHP; the ID and dates as Lisk's strings, the display and effective URIs without password or default port, the normalized URI of its VCS), the commit count and the most recent commit with its `commit.search` fields; attachments in the request's order.
4. **A form-encoded `limit`** of `diffusion.querycommits` and `repository.query` (bugbug's `"10"`), echoed as PHP's `min()`/`max()` return it.
5. **`lastmodified` with the header's CSRF token** (`diffusion/mod.rs`): `validateCSRF()` reads `X-Phabricator-Csrf` when the body has no `__csrf__`; real browsers' requests no longer go to PHP.
6. **Pages at a symbolic commit** (`history_page.rs`, `browse_page.rs`, `refs_page.rs`, `dialogs.rs`, `compare.rs`): the history (the symbolic commit's tag in the header), directories ("Back to HEAD"), the branches which contain a commit (`git branch --contains`: refs without a type, which the publisher holds), the tags of a commit ("Tags for" the commit), and comparisons with the `?commit=` PHP's links write (its controller ignores it).
7. **Typeaheads of repositories and symbols** (`datasource.rs`, `rust-web.conf`): `DiffusionRepositoryDatasource` and `DiffusionSymbolDatasource`, which the header's search already ran, routed on their own.

Evidence:

- `parity/writes/diffusion-search.json` (as admin): 38 scenarios (projects by hashtag, case, PHID, several, a project only members see, unknown, a user, moz-phab's lookup, cursors, attachments; uris of each form; `repository.query`; form limits): 37 same, 1 left to PHP (a function). `parity/writes/diffusion-search-alice.json`: 5 scenarios, 4 same, 1 left to PHP (the cursor of a query on a project alice can't see).
- page-compare, Phabricator style, as alice on the census's URLs: the 74 histories and directories at a symbolic commit, 64 same (byte for byte) and 10 tags' directories PHP's; the 49 branches, tags and comparisons, 40 same and 9 PHP's (the tags of commits which have none). 22 of them joined the `diffusion-files` list.
- `parity/ajax/diffusion-typeaheads.json`: 32 same as alice, 32 same as admin.
- `lastmodified` with the header's token: `crates/phab-web/tests/diffusion.rs` (valid token answered, invalid ones and a missing one PHP's).

After (same requests on a fresh copy; the census adds one call, `repository.query` with `remoteURIs`):

| Reason | Requests |
|---|---|
| Mercurial repositories | 243 |
| (not routed) Diffusion typeaheads (auditors, commits, refs, identities, repository functions) | 112 |
| a working copy this host doesn't have (R3) | 97 |
| JSON documents PHP formats with a message | 30 |
| a saved search query | 20 |
| (not routed) `/diffusion/edit/` forms | 18 |
| a repository without tags (the tags of a commit which has none) | 18 |
| hovercards of commits | 16 |
| a Git failure PHP rethrows | 14 |
| browsing a tag | 12 |
| others (Git failures, binaries this host lacks, repository forms, unpublished commits, census artifacts) | 100 |
| total: 2,645 requests (alice 335, admin 345) | 680 |

Checks: see RUST_PORT_STATUS.md (2026-12-24, Diffusion tail).

Sites in `fallback-sites.py`: Diffusion 468 → 473 (the symbolic commit and project and URI constraint reasons went; the narrower reasons which replace them, URIs `PhutilURI` may read differently, Subversion URIs, project functions and subprojects, the cursors of empty queries, are more sites).

What stays PHP's, and why:

- Mercurial repositories (R1): no `hg` in the Rust image, by rule.
- R3's Conduit calls: the copy has no working copy for it; PHP fails the same way.
- The repository forms (`/diffusion/edit/`), the picture form and identity edits: repository writes, by rule.
- The other Diffusion typeaheads (auditors and their functions, commits, refs, identity assignees, tagged repositories): forms of audits, Herald and saved searches, a few uses a month; each would need its own source.
- Commit hovercards: the extension's card (the message cut at 512 glyphs, author and committer handles, the audit status) is its own port; 16 requests in the census.
- A tag's directory (its properties and message in remarkup) and the tags of a commit which has none (PHP's status message): 30 requests, rare.
- Saved search queries of `/diffusion/query/<key>/`, JSON documents PHP formats with a message, Git failures PHP rethrows, binaries this host lacks: as before.

## Diffusion's tail, second pass (`wip/diffusion-tail-2`)

From `rust-port` db0b997da1, on fresh copies of the dump (`cebu-20261216.sql`), with the same census as `wip/diffusion-tail` (`fallback-sweep.py --diffusion --viewers alice,admin`), plus `fallback-sweep.py --search --only 'CMIT|REPO|IDNT|diffusion|Diffusion|/source/'` for the Diffusion objects of the search, hovercard, handle and policy endpoints. Real use first: Lando calls `diffusion.repository.search` (PHIDs, projects attachment) and `diffusion.looksoon`, moz-phab `diffusion.repository.search` (callsigns, short names, project hashtags): all already Rust's; neither calls `diffusion.commit.search`. What pages and bots ask that fell back: commit hovercards (every commit link of a revision, a feed or a history), commit policy dialogs, the auditor and identity typeaheads of audit and identity forms, and commit pages with a reviewer, identities, raw names or reverts.

Before (`--diffusion`, 2,645 requests): 680 fall back (alice 335, admin 345); the reasons as at the end of `wip/diffusion-tail`, with hovercards of commits 16, (not routed) datasources 96, a repository without tags 18, a history without commits 8. `--search` (254 requests): 160 fall back: datasources not ported 80, policies of commits 32, hovercards of commits 26, `/search/handle/` of commits and repositories 22.

Ported:

1. **Commit hovercards** (`diffusion/hovercard.rs`, `DiffusionHovercardEngineExtension`): commits of repositories the viewer sees, Mercurial ones too (the card reads only the database): the name (with an unreachable commit's rewrite hint), the message cut at 512 glyphs with `<br />`, Repository, Author and Committer (users, or identities without a user), Commit Date and Audit Status. Hidden commits keep the plain "Restricted" card. Spaces, commits without data, unknown audit states and authors of other types stay PHP's.
2. **Commit pages** (`commit_page.rs`): the "Reviewer" of the `reviewerPHID` detail (a user), authors and committers who are identities without a user or raw names (`DiffusionView::renderName()`, its tooltip's metadata allocated before the curtain's behaviors, as PHP), "Reverts" and "Reverted By" of commits the viewer sees. History graphs show identity authors (raw names stay PHP's: their tooltip's place in the metadata depends on the graph).
3. **Commit policy explanations** (`system/policy.rs`): `/policy/explain/PHID-CMIT-…/{view,edit}/`, dialog and page: the repository's view policy, "All Users" to edit, and the special rule "Commits inherit the policies of the repository they belong to."; commits the viewer can't see (PHP's exception) and Spaces stay PHP's.
4. **Typeaheads** (`datasource.rs`, `rust-web.conf`): `DiffusionAuditorDatasource` and `DiffusionAuditorFunctionDatasource` (people and projects), `DiffusionIdentityAssigneeDatasource` (people and `unassigned()`).
5. **Tags pages without tags** ("No Tags", "This commit has no tags."/"This repository has no tags.") and **histories without commits** (a path a tag doesn't have: the empty list).

Evidence:

- `parity/ajax/commit-hovercards.json`: 9 same as alice, 9 same as admin. `parity/ajax/diffusion-typeaheads.json` (62 scenarios, 30 new): 59 same and 3 PHP's (`members(` of the new datasources: functions with arguments) as alice and as admin.
- `parity/web-writes/diffusion-tail-2-alice.json` (34 scenarios, setup in SQL undone afterwards: hovercards with a committer, statuses, long messages, a disabled identity user, a hidden repository; commit pages with the import's rows inserted: reviewers, identities, raw names, reverts both ways, a hidden revert, a revision; commit policy dialogs and pages; tags and histories): 27 same, 7 left to PHP (unknown audit status, no data, project reviewer, hidden revert, revert of a revision, and the policies of commits alice can't see: a repository for admins, one visible to a project she isn't in).
- page-compare as alice and admin on R2 imported (`bin/repository discover/refs`, the task queue): commits with a reviewer and reverts, identity authors, raw names, merges, histories and comparisons, same; the census's 13 tags pages and empty histories, same as alice and as admin.

After (same requests on a fresh copy): `--diffusion` 590 of 2,645 fall back (alice 290, admin 300): Mercurial 243, R3's missing working copy 97, (not routed) datasources 64 (commits, refs, repository functions, tagged repositories), JSON documents with a message 30, saved queries 20, (not routed) `/diffusion/edit/` 18, a Git failure PHP rethrows 14, browsing a tag 12, repository forms 12, a Git command which fails 12, commits of other repositories (commit edit) 10, others 58. `--search`: 62 of 254: `DiffusionRepositoryFunctionDatasource` 40, `/search/handle/` of commits and repositories 22.

Sites in `fallback-sites.py`: Diffusion 474 → 483 (two reasons gone, the narrower reasons of commit pages and cards added).

What stays PHP's, and why:

- Mercurial repositories, SSH and HTTP Git serving, cluster repositories: by rule.
- A tag's directory (its message in Diffusion's remarkup): 12 requests, one test tag.
- Commit, ref, repository function and tagged repository typeaheads: Herald and saved search forms, each its own source.
- `/search/handle/` of commits and repositories (`wip/search-tail`'s area), Conduit form nits (`getlintmessages` with `files` `[]`, `lastmodifiedquery` with `paths` `{}` in a form, `getrecentcommitsbypath` with an empty callsign), `internal.commit.search`'s refs (read from the working copy): census artifacts or a handful of calls.
- Raw-name authors in history graphs, reviewers which aren't users, reverts of hidden commits or revisions, commit cards on installs with Spaces: rare, and each changes what PHP draws.

## System, other applications and workers (`wip/system-tail`)

From `rust-port` ec81c2dcd0. Mozilla's fork only has the applications Phabricator's core needs plus Differential, Diffusion, Herald, Harbormaster, Dashboards, Calendar, Almanac, Spaces and Files (no Maniphest, Phriction, Phame, Paste, Conpherence...). The dump has no space, no calendar event or import, no Almanac device, no bulk job, no invite, no `feed.http-hooks`; 3 `config_entry` rows, 4 application policy transactions (Differential's), 24,561 Conduit calls (every method Rust-routed). Its worker queue and archive hold only `PhabricatorSearchWorker` tasks of files (4, the uploads' `saveAndIndex()`), which `phab-worker` declined.

`fallback-sweep.py --system` asks, on a fresh copy, what users and bots ask of these applications: the applications' lists, pages, policy dialogs and edit panels, Conduit's method pages, lists and call log (with its pager), help articles, keyboard shortcuts and their dialog, the typeahead help of every datasource, the daemons' console, logs and tasks, mail lists and details, spaces, read-only reasons, `/object/` names, robots.txt and the favicon (main and file domain), the header's search box (jumps: every monogram, user, project and commit form, `u`/`p`/`r` prefixes, PHIDs; fulltext words from revision titles) as `GET` URIs and as posts, the services' choosers as `JX.Workflow` posts and Conduit's core calls; as alice, admin, emilio and valentin, then, on a public install (`seed-public-install.sh`), as a visitor with an anonymous session and as one without any cookie (a crawler).

Before (old binary), users: 2,377 URLs, 9,505 requests, 752 fall back (28 of them a harness error, workflow posts without `__ajax__`, fixed: 724). By reason (requests): fulltext searches from `GET /search/?query=` 197 (PHP's page; nothing links it), Conduit method pages with documentation pages (`*.search`, `*.edit`) 184, typeahead help of datasources not ported 136, searches which might be jumps 64 (commit hashes, `r VCT`, `F1`, `H1`, `B1`, `W1`, `T1`, `P1`, PHIDs), `/object/` names of other types 44, the empty call log 46 (emilio and valentin, who never called Conduit), daemon statuses PHP updates 5, application configuration panels 8, application policy edits 4, mail to projects or lists 6 and naming objects not linked 2, the file domain's robots.txt and favicon 8, the fulltext form and `/search/` 8, keyboard shortcuts without keys 4, queries PHP's compiler rejects or Rust can't compile 8. Visitors: 2,343 URLs, 4,688 requests, 1,050 fall back: "logged out" 1,014 (every system page but the mail pages and lists Rust already answered), the mail pager's login page 36.

Ported:

1. **Visitors of public installs** get Rust's answer wherever PHP's controller is public or needs no login: robots.txt and the favicon (setting PHP's anonymous session cookie on a first visit), read-only explanations, `/object/` names, application pages, Conduit method pages (PHP's "Login Required" error instead of the call form for methods which need a session), help articles, keyboard shortcuts and their dialog, typeahead help, spaces, the services' choosers (encoding, highlighting and document engine: the dialogs as JSON and pages, their posts with the anonymous session's CSRF token), the header's search box (`GET` jumps, posts: jumps and the saved fulltext query) and the fulltext results; the pages PHP shows only to users (daemons, tasks and logs, the call log, application policy panels, space forms) answer PHP's login page. The modern style stays for users.
2. **Jumps to files, Herald rules, buildables and panels** (`F1`, case-sensitive, `H3`, `B1`, `W1`, with PHP's zero padding), from `/object/` and the search box, through each application's own visibility, else a fulltext search or PHP's 404; monograms of types Mozilla doesn't have (`T1`, `P1`) are fulltext searches; `u <name>` and `p <slug>` jump from `GET` URIs too. 404s of `/object/` and `/readonly/` are drawn for visitors too.
3. **The empty call log**: the table's "No data available." (PHP's `ConduitLog` engine has no new-user view).
4. **`PhabricatorSearchWorker` for files** in `phab-worker`: the name's term ngrams in `file_filename_ngrams` and the `ngrams` index version (`PhabricatorNgramsIndexEngineExtension`, the only extension files have), under PHP's lock; thumbnails whose original is gone don't load (PHP's query rejects them). Names with capitals beyond ASCII and thumbnails of thumbnails stay PHP's.
5. **Bug fixed** in revisions' indexing: Rust indexed the newest thousand comments, newest first; PHP's `-id` order is the first thousand, oldest first. Every forced reindex of a revision with two comments or more rewrote its corpus differently from PHP (`worker-parity.py --search 3`: 6 DIFFERENT before, none after).

After (release build of the branch): users on a fresh copy (fab66) 2,382 URLs, 9,523 requests, 564 fall back (724 before, harness error aside): Conduit method pages with documentation pages 184, fulltext searches from `GET` 163, typeahead help not ported 136, searches which might be jumps 28 (commit hashes, PHIDs), daemon statuses PHP updates 5, configuration panels and policy edits 12, mail 8, the file domain's robots.txt and favicon without a session on a private install 8, the fulltext form, `/search/`, compiler errors and keyboard shortcuts without keys 20; then visitors on the same copy made public: 2,384 URLs, 4,770 requests (the pages drawn now link more), 452 fall back: fulltext searches from `GET` 96, Conduit method pages with documentation pages 92, the login page's next URI with a pager's query string (call log and mail pagers) 88, application policy dialogs 70 (`/policy/explain/` of applications, `wip/search-tail`'s area), typeahead help not ported 68, searches which might be jumps 14, bulk job lists 6, `/S1` 2, configuration panels and policy edits 6, fulltext forms and compiler errors 8, keyboard shortcuts without keys 2.

| Viewer | Rust before | PHP before | Rust after | PHP after |
|---|---|---|---|---|
| alice | 2,201 | 174 | 2,241 | 138 |
| admin | 2,196 | 178 | 2,236 | 142 |
| emilio | 2,178 | 200 | 2,241 | 142 |
| valentin | 2,178 | 200 | 2,241 | 142 |
| visitor (anonymous session) | 1,819 | 525 | 2,159 | 226 |
| visitor without cookie | 1,819 | 525 | 2,159 | 226 |

What stays PHP's, and why: Conduit method pages with documentation pages (every search and edit engine's field tables: large, and only developers open them), the typeahead help of 34 datasources (rarely opened, each its own document), fulltext searches from `GET /search/?query=` (PHP saves the query from the request: nothing links it), `/search/` and the advanced form, commit-name jumps (Diffusion's), daemon statuses PHP downgrades and saves, application configuration panels and policy edits, mail to projects or lists, spaces, events and bulk jobs (none in the dump), the login page's next URI with a pager, logged-out visitors of private installs, and the worker classes nothing queues on Mozilla's install (`PhabricatorAuthInviteWorker`, `PhabricatorCalendarImportReloadWorker`, `PhabricatorRebuildIndexesWorker`, the bulk job workers, `FeedPublisherHTTPWorker` without `feed.http-hooks`).

Evidence: `parity/web-writes/system-tail-alice.json` (35 scenarios, same), `parity/web-writes-public/system-tail-anonymous.json` (31 same), `worker-parity.py --search 5` (73 scenarios: 72 same, 1 left to PHP: a name with capitals beyond ASCII), page-compare lists `system-tail` (alice, admin, emilio) and `system-tail-anonymous`, tests in `phab-worker/tests/search.rs` (`indexes_files`), `phab-web/tests/{system,styles}.rs`, `apps/search/src/files.rs`, `datasource.rs`.

Sites (`fallback-sites.py`): System and other apps 180 at the branch's base, 179 after (the empty call log); Workers 37, unchanged (the file indexing's refusals count under Search). Most of this family's sites guard data the install doesn't have (spaces, calendar, bulk jobs, mail routing) or administration pages PHP writes from.

## Shared rendering and remarkup (`wip/shared-tail`)

From `rust-port` 11f5061a57 (merged with a5e1acf310). "Shared" is what `fallback-sites.py` doesn't give to an application: the chrome, error pages, Ajax and workflow plumbing, and remarkup.

Census, before (old binary, a fresh copy, cold caches): `fallback-sweep.py` (default: 6,201 URLs, 24,804 requests, 112 fall back) gives two shared reasons only, "a page without its Phabricator style" (9 Harbormaster log pages: Harbormaster's) and "an edit action" (1); `--ajax`, `--feed`, `--dashboards`, `--projects` none; `--search` "handles of other objects" (118 `/search/handle/` URLs no page references) and "handles Rust can't render" (2); `--transactions` the edit engines' "a page without its Phabricator style" (80 references) and "policy exceptions Rust doesn't explain" (48, the generic `ErrorPage::Denied`); `--people` "a workflow request" (56, settings panels). The real shared traffic is remarkup: a new census, `fallback-sweep.py --remarkup` (every summary, test plan, comment and inline comment of the data, 437 texts, posted to both preview endpoints as alice, admin, emilio and valentin and to `remarkup.process` as alice and admin, plus one probe per construct; the texts are read with `TO_BASE64` and never written out), gave 5,244 requests, 714 falling back (338 of 1,748 URLs): `remarkup.process` "remarkup Phabricator's rules render" 606 (304 URLs: the Review Helper's front matter, icons, navigation sequences, mentions, revisions; 151 real texts), "remarkup Rust can't render like PHP" 80 (probes: builds, files, file embeds, handles, Herald rules, images, project tags, repositories, self links), "code blocks PHP highlights" 20, "references the pages don't resolve" 8. Constructs in the real texts (`/tmp` tally, counts only): monospace 218, `---` 127, URLs 113, Markdown links 85, indented code 81, bold 74, revisions 69, lists 42, commit-like hashes 32, icons 28, notes 22, `bug N` 18, quotes 17, mentions 15, project tags 13, fenced code 12, navigation 10.

After: 5,244 requests, 52 fall back (18 URLs): "remarkup Rust can't render like PHP" 44 (probes only: builds, handles, external images, links to users), "references the pages don't resolve" 8 (one comment naming a build). `--transactions` unchanged (409 requests fall back, all of other areas).

Ported:

1. **`remarkup.process`** renders through the pages' Phabricator-style path (`phab_web::remarkup::render_conduit`): one engine per call with the request's viewer, no cache (as PHP), the metadata numbered across contents from one response (`Resources::new(0)`, PHP's static response); custom highlighters (`syntax-highlighter.engine`) go to PHP. The old trusted-engine shortcut is gone.
2. **Icons**: a spin without a color is `fa-bug  ph-spin` (PHP's `implode`), a DIFFERENT in previews and pages.
3. **Project tags** (`#project`, root projects, archived ones included) as `PHUITagView` shade tags with the project's icon and color, their hovercard metadata in PHP's order (icon first); hashtags only when PHP's normalization is the lowercase (others go to PHP).
4. **Links to revisions** (`https://…/D12`, `[[ /D12 ]]`) as PHP's tags with the `fa-cog` icon; links to users (`remarkup-handle`) stay PHP's.
5. **Herald rules, repositories, commits and files** (`H1`, `rVCT`, `R2`, `rVCT152e0f…`, `F1`) as PHP's object references; unreachable commits (PHP names their rewrite) go to PHP.
6. **Image embeds** (`{F1}` and its options) as PHP's pages render them: `lightboxable` links whose metadata (PHID, URIs, alternative text, monogram) is numbered with the object marks, `phui-lightbox-css`; `size=full`'s `height`/`width` order. Image links (`layout=link`), files which aren't images, files Rust doesn't find visible (an attachment may show them to PHP) and external images (`{img}`, PHP's proxy) go to PHP.

Pages: revisions whose comments embed files still go to PHP for their curtain ("referenced files", Differential's), so image embeds mostly help previews and `remarkup.process`.

What stays PHP's, and why: builds and handles (`{PHID-…}`, other applications' handles), links to users, external images, unreachable commits, hashtags PHP rewrites, custom highlighters; the shared non-remarkup reasons (generic policy exceptions, workflow requests of settings panels, `/search/handle/` of other objects) belong to the pages that would send them and no real page does.

Evidence: `parity/writes/remarkup-process.json` (admin, 59 scenarios: 51 same, 8 left to PHP), `remarkup-process-alice.json` (15: 12 same, 3 left to PHP), `parity/ajax/remarkup-previews.json` (80 as admin and as alice: 68 same, 12 left to PHP), page-compare's `shared-tail` list after `seed-shared-tail.py` (D53 and its diff page with every ported construct, D52 with what stays PHP's).

Checks (release build of the branch merged with `rust-port` a5e1acf310): full `parity-all.sh` on two fresh copies (fab73, fab74): writes 1517 / 39 / 0 (1556), web-writes 2305 / 73 / 0 (2378), verdicts == scenarios; page-compare on a fresh fab70 alice 861 / 5 / 4, admin 923 / 11 / 4, common 64 / 15 / 0, `realdata` (after `seed-herald-tail.py`) 448 / 0 / 4, `shared-tail` (after `seed-shared-tail.py`) 2 / 1 / 0 as alice and as admin; on a fresh public fab71 anonymous 61 / 0 / 0, `realdata-anonymous` 739 / 0 / 5, `shared-tail` as a visitor 3 / 0 / 0 (every DIFFERENT is D9115's).

## Differential's tail 2: what clients and reviewers still sent to PHP (`wip/differential-tail-2`)

From `rust-port` a5e1acf310, on fresh copies of the dump (`cebu-20261216.sql`). `fallback-sweep.py --differential` asks, as alice, admin and two real reviewers (emilio, valentin):

- Differential's pages (every revision, its edit and update forms, `?large=true`, `?whitespace=`, the history form's `?vs=on&id=` for the last two diffs, comparisons, `closedetails`, every diff and its changesets, the changesets with each view option, the lists with parameters and by user, project and repository);
- the clients' reads, in JSON and form encoding, as moz-phab and Lando send them: `differential.revision.search` by IDs, PHIDs, authors, reviewers and responsible users, `differential.diff.search` (newest first), `querydiffs`, `query`, `getcommitpaths`, `getcommitmessage` (and its edit mode), `edge.search` of the stack (a form `limit` of 10000), `transaction.search`, `changeset.search`, `getrevision`, `getalldiffs`, `getrevisioncomments`, `getdiff`, `getrawdiff`;
- the clients' writes on every real revision (`--no-writes` skips them): reviewers' comments, accepts, rejects, blocking reviewers, projects, subscribers; the author's comments, `bugzilla.bug-id`, title and summary, request review, plan changes, abandon and reclaim; by ID, PHID (Lando) and monogram; `createcomment`, `setdiffproperty` (`local:commits`), `createrawdiff`, `creatediff` with moz-phab's typed values, then `update`.

`--ajax` (`wip/differential-tail`'s) and `--differential --viewers anonymous --no-writes` on a public copy complete it.

Before (`rust-port` a5e1acf310), 8,393 URLs, 33,361 requests:

| Reason | Requests |
|---|---|
| view state changes on a GET of changeset options (census artefact: no page links them) | 714 |
| query parameters on a GET of a changeset (census artefact) | 476 |
| the history form's `?vs=on&id=` ("unusual diff IDs") | 385 |
| `edge.search` with a form-encoded `limit` ("an unusual limit") | 268 |
| `getcommitpaths`, `getcommitmessage` on revisions the viewer can't see | 200 |
| `revision.edit` by PHID (Lando), and on revisions the viewer can't see | 158 |
| `?reviewers=<username>` (saved query tokens Rust doesn't evaluate) | 120 |
| `changeset.search` of diffs with a source control path (seeded data) | 44 |
| others (diffs without a revision, `createcomment` policy exceptions, empty raw diffs, `?order=created`, `?limit=10`, a reviewer PHP refuses) | 29 |
| total (alice 571, admin 558, emilio 571, valentin 567) | 2,394 |

Ajax (`--ajax`, 12,429 requests): 272, of which `engine=source` 238, D9124's view states PHP fails on 28, previews on drafts 6. Visitors (4,818 requests): 722, of which the forms PHP asks visitors to log in for (134, by design), the visitors' changeset lists and other search pages (169), "Download Raw Diff" (136), the census's view options (250), `?reviewers=` (30).

Ported:

1. **`differential.revision.edit` by PHID** (`apps/differential/src/edit.rs`): `newObjectFromIdentifier()`'s three forms (ID, PHID through the revision query, monogram); an unknown PHID is PHP's `No object exists with PHID "…".`
2. **Policy exceptions of hidden revisions** (`search.rs::view_exception`): `revision.edit`, `getcommitmessage`, `getcommitpaths`, `query`, `getrevision`, `createcomment` and `updaterevision` on a revision the viewer can't see answer PHP's `[You Shall Not Pass: Restricted Differential Revision]` with its opaque explanation and the two special rules; policies whose explanation Rust can't write stay PHP's.
3. **Form-encoded limits of `edge.search` and `transaction.search`**: `newPager()`'s `min(1000, $limit)` then `max(1, …)` with PHP 8.4's comparisons: the cursor echoes the string as given when it is above 1 and at most 1000 (`min()` returns its last argument on equality), the clamped integer otherwise.
4. **The history form's `vs=on`** (`revision.rs`, `revision_view/mod.rs`): `getInt()` reads it as 0, so the page shows the chosen diff without comparison; byte for byte with PHP in the Phabricator style.
5. **Document engines the viewer picks** (`changeset_view.rs`, `changeset_ajax.rs`): `engine=source` (or any engine but Jupyter) is saved in the view state as PHP saves it and the changeset renders as builtin, its state carrying `requestDocumentEngineKey`; Jupyter stays PHP's.
6. **"Download Raw Diff" for visitors** of a public install (`revision.rs`): the same file and attachment PHP stores with the anonymous viewer.

Evidence: `parity/writes/differential-tail-2-alice.json` (25 scenarios: PHID edits, hidden revisions by PHID, ID and integer, a repository's policy hiding one, unknown PHIDs and types, the legacy methods on hidden revisions, string limits "10000", "50", "1", "0", "1000", "007"): 25 same; `differential-tail-2.json` (admin, 10: real revisions by PHID, D51 hidden by PHID, ID and monogram, the legacy methods): 10 same; `parity/web-writes/changeset-engines-alice.json` (15: source in both renderers, on real data, stored, with hide, context, comparisons, highlight): 13 same, 2 Jupyter left to PHP; `parity/web-writes-public/raw-files-anonymous.json` (+7 visitor downloads): 6 same, a comparison left to PHP; page-compare's `realdata` and `realdata-anonymous` lists gained 11 `vs=on` pages of real revisions.

After (fresh copy, same requests):

| Reason | Requests |
|---|---|
| view state changes on a GET of changeset options (census artefact) | 714 |
| changesets in an encoding the viewer forced, and their comparisons (artefact: the Ajax sweep's view states on the same copy) | 690 |
| query parameters on a GET of a changeset (census artefact) | 476 |
| `?reviewers=<username>` | 120 |
| `changeset.search` of diffs with a source control path (seeded data) | 44 |
| others (diffs without a revision 9, empty raw diffs 7, `?order=created` 4, `?limit=10` 4, a reviewer PHP refuses 1, two deadlocks between the census's own concurrent writes 2) | 27 |
| total (alice 545, admin 552, emilio 486, valentin 486) | 2,071 (1,379 without the Ajax sweep's view states and deadlocks) |

Ajax: 272 → 38 (D9124's view states PHP fails on 32, previews on drafts 6). Visitors: the 136 downloads are Rust's.

Sites in `fallback-sites.py`: Differential 896 → 894.

What stays PHP's, and why:

- `?reviewers=<username>`: PHP saves the raw usernames in the query and evaluates them later; links built by hand, a few a month.
- View options and parameters on a GET of `/differential/changeset/` (`whitespace`, `large`, `encoding`…): no page or script sends them so; the posts the scripts send are Rust's.
- A forced encoding (`encoding=` saved in the view state): the transcoding is its own port; only viewers who chose one hit it.
- The Jupyter engine, D9124's view states (PHP saves then throws), previews on draft revisions, changeset lists of diffs without a revision (PHP fails), empty raw diffs, `?order=created` and `?limit=`.
- Visitors: the edit forms (PHP's login page), the search pages with saved queries (shared search code).

## Harbormaster's tail 2: what CI bots send (`wip/harbormaster-tail-2`)

From `rust-port` 539ea83612, on fresh copies of the dump. Mozilla's Harbormaster traffic is its CI bots' (libmozdata's `PhabricatorAPI`, the code review bot, Treeherder's links): `harbormaster.queryautotargets` of the `arcanist.lint` and `arcanist.unit` targets of every new diff, `harbormaster.sendmessage` with lint and unit results (`work`, `pass`, `fail`, coverage), `harbormaster.createartifact` (URI artifacts, `ui.external`), and the reads `buildable.search` (by object, container, PHID), `build.search`, `target.search`, `artifact.search`; then the build, buildable and revision pages showing their results. `fallback-sweep.py --harbormaster` asks all of it (`ask_harbormaster()`: the pages of `harbormaster()`, the buildables' and revisions' pages, the bots' reads in JSON and form encoding, then the bots' writes on every diff, as its author and as the bot, then everything again), as alice, admin and emilio.

Before (`rust-port` 539ea83612, 40 diffs, writes and one pass of reads):

| Reason | Requests |
|---|---|
| `queryautotargets` whose autoplan, steps, buildable or build don't exist yet (every new diff: "autotargets which must be created") | 120 |
| log views with a line range, plan and step edit lists (nginx doesn't route them) | 25 |
| log renderings and behavior dialogs asked as pages | 13 |
| `createartifact` with a key the build already has ("artifact keys already used") | 6 |
| the plan creation form for viewers who can't create plans, its edit action, a saved query name (census artefact) | 8 |
| total (alice 15, admin 26, emilio 11; writes 126 of 164) | 172 of 1,544 |

A second finding came from the worker: every build of a revision in a repository (all of Mozilla's) went to PHP, because the build variables `repository.*` were not ported.

Ported:

1. **`queryautotargets` creates what it returns** (`apps/harbormaster/src/autotargets.rs`, `engine/autobuild.rs`): `HarbormasterTargetEngine::buildTargets()` when something is missing: the `arcanist` autoplan with the application's default policies, its missing steps (lint, unit), the diff's automatic buildable, its CAN_EDIT check (the revision's most open policy, or the diff's author), then `applyPlan()`'s build with its worker run in process as PHP's `setRunAllTasksInProcess(true)` does (`Sim::run_in_process()`): `continueBuild()`, the new targets' `HarbormasterTargetWorker` run where they are queued (Arcanist targets wait for their results), the buildable updated, each task row written then archived as a success. Rust plans the whole run before writing anything, and writes it in one transaction.
2. **Build variables of revisions in a repository** (`engine/sim.rs`, `differential/src/repository.rs`): `repository.callsign`, `.phid`, `.vcs`, `.uri` (the public clone URI: the remote URI, or `file://` for a local path), `.staging.uri` and `.staging.ref` for Git: builds started, restarted and run by the worker on Mozilla's revisions are Rust's.
3. **Duplicate artifact keys**: the unique key's error as PHP shows it (`#1062: Duplicate entry '…' for key 'key_artifact'`), from MySQL's own message.
4. **Build pages of Arcanist targets**: their empty configuration renders PHP's empty property list.

After (fresh copy, the same 40 diffs, then every page and read again on the 42 new buildables: 7,938 requests):

| Reason | Requests |
|---|---|
| log views with a line range, plan and step edit lists (not routed) | 53 |
| log renderings and behavior dialogs asked as pages | 26 |
| the plan creation form for non-creators, its edit action, the saved query name | 16 |
| `queryautotargets` racing another for the new autoplan (MySQL's duplicate key: Rust's transaction rolls back and PHP answers; census artefact of concurrent writes) | 6 |
| the autoplan's page | 3 |
| total (alice 32, admin 42, emilio 24; writes 6 of 254) | 104 of 7,938 |

Every bot write and read but those six is Rust's. Sites in `fallback-sites.py`: Harbormaster 197 → 200 (the broad "autotargets which must be created" replaced by narrow guards).

What stays PHP's, and why:

- `queryautotargets` adding a step to an autoplan whose build exists (PHP adds targets to a running build), of a diff without revision by another author (the diff's view policy decides who edits its buildable), by monogram or of other objects, and runs which would edit the revision (a build which changes the buildable's status publishes to the revision: its tasks would run in process; Rust's first run on a new diff doesn't).
- Repositories whose remote URI `PhutilURI` may rewrite (no round trip).
- The autoplan's page (its policies are computed, its name is the autoplan's: a page few visit), log views with a line range, log renderings and dialogs asked as pages.

Evidence: `parity/writes/harbormaster-tail-2.json` (admin, 14: duplicate artifact keys on a target, a sibling target, a later generation, markup; `queryautotargets` of a Git diff, of both keys on a failed buildable, with the autoplan there, without its unit step, with its build there, on a passed buildable which becomes building; a diff without revision of another author, a monogram and a run editing the revision left to PHP; an unknown key): 11 same, 3 left to PHP; `harbormaster-tail-2-alice.json` (3: alice initiating a build of admin's diff, her diff without revision, B2's diff with the autoplan): 3 same; `worker-parity.py --harbormaster` gained the start and restart of builds 1 and 2 with the revision in R1 (hg), R2 and R3 (git): 49 same; page-compare's `harbormaster-tail-2` list after `seed-harbormaster-tail-2.py` (PHP creates the autotargets of D1 and D9104 and sends their lint, unit and coverage results; the bot's results and URI artifacts on builds 1 and 2): 29 same as admin and as alice.

## Harbormaster's tail 3: build logs, and what the worker leaves (`wip/harbormaster-tail-3`)

From `rust-port` 8ef8b5adae (merged with 34b07900cb, `wip/logged-out-6`), on fresh copies of the dump. The dump's worker queue and archive still hold no Harbormaster task (only four `PhabricatorSearchWorker` tasks of files): which worker tasks real traffic queues comes from the code. Every diff Herald builds queues `HarbormasterBuildWorker` (Rust's), then one `HarbormasterTargetWorker` per target: Arcanist autotargets are Rust's; a "Make HTTP Request" step (Mozilla's way of starting its CI) is left to PHP, because `phab-worker` registers `TargetWorker::default()`, without an HTTP client; the bots' `harbormaster.sendmessage` then queues `HarbormasterBuildWorker` again (Rust's), and closed logs `HarbormasterLogWorker` (Rust's).

`fallback-sweep.py --harbormaster` (alice, admin, emilio; the pages, the bots' reads in JSON and form encoding, their writes on 40 diffs, everything again):

| Reason (requests left to PHP) | before (fab70, `rust-port`) | after (fab71, after `seed-harbormaster-tail-3.py`) |
|---|---|---|
| log views with a line range (nginx didn't route them: every line number of a log links there) | 24 | 0 |
| step edit, add and delete pages without an ID (not routed: PHP's 404), plan edit pages (the sweep's reading of nginx's quoted regex; they are routed) | 29 | 29 |
| log renderings, a live log's download and behavior dialogs asked as pages | 26 | 46 (logs 3 and 4 added) |
| `queryautotargets` racing another for the new autoplan (census artefact) | 3 | 3 |
| the plan creation form for non-creators, its `form/default/` edit action, a saved query name, the autoplan's page | 19 | 19 |
| total | 101 of 7,925 | 97 of 7,997 |

The sweep only sends GETs: what a log page's own script asks (`/harbormaster/log/render/N/` as Ajax posts) was checked with a corpus. Before this branch, a log's first fragment went to PHP as soon as the log had more lines than the view's head and tail (8 and 16: a "Show More" row), and a live log's always ("Follow Log").

Ported:

1. **Log pages with a line range** (`/harbormaster/log/view/N/$A[-B]`, `log.rs`, `phabricator.rs`): `setHighlightedLineRange()`, the behavior's `initialURI` the range's fragment (`getRenderURI()`), the rest of the page as without a range; nginx routes `\$N` and `\$N-M`; other segments are the route's 404. Visitors as on the page without a range (`wip/logged-out-6`: only the 404); the modern style's page with a range 421.
2. **Log fragments with "Show More" and "Follow Log" rows** (`log_render.rs`): `renderExpandRow()` and `renderLiveRow()` in PHP's markup, the links' metadata in `javelin_metadata` in PHP's order (each link's before its icon's, the table's last), and the icons' CSS package in `javelin_resources` (`Resources::ajax_answer()`).

Sites in `fallback-sites.py`: Harbormaster 201 → 203 (at 34b07900cb; 3,760 → 3,762 in all): "log fragments with expand or follow rows" went; "log views with a line range in the modern style", and the Ajax answer's own guards ("a Celerity map Rust can't read", "resources Rust can't find") came.

What stays PHP's, and why:

- **HTTP steps in the worker** (`HarbormasterTargetWorker` of "Make HTTP Request"): the engine plans them (`engine/http.rs`, `engine/target.rs`), but sending the request needs a client which answers as cURL does for `HTTPSFuture`: the `http.head` log lists the answer's headers with their names as the server wrote them, in order (`parseRawHTTPResponse()`), which `reqwest` (lower-cased header names) can't give; gzip bodies are decoded (`Accept-Encoding: gzip`), 100 Continue blocks dropped, cURL's error numbers logged for failures (DNS, TLS, timeouts: each must map to cURL's), and PHP's CA bundle and any `http_proxy` cURL honours decide which requests succeed. A request sent can't be taken back, so a guess is worse than PHP; a raw HTTP/1.1 client with these rules is the way to port it.
- A live log's "Follow Log" poll past the log's end (PHP draws only the row again: a read Rust refuses), the standalone fragment page and behavior dialogs asked as pages (Rust's own interface; census artefacts), a live log's download dialog asked as a page, step pages without an ID (PHP's 404), the plan creation form for non-creators and its `form/default/` spelling (administrators' quick-create menu), `queryautotargets` losing the race for the new autoplan (once per install: Rust's transaction rolls back and PHP answers).

Evidence: `parity/ajax/harbormaster-tail-3.json` (13 requests after `seed-harbormaster-tail-3.py`, which writes log 3, closed and finalized by the log worker, and log 4, live, through PHP's `HarbormasterBuildLog`): 12 same, 1 left to PHP (the poll past the end), as alice and as admin; page-compare's `harbormaster-tail-3` list (13 pages: line ranges of the dump's logs and of the new ones, a range wider than the log, line 0, an unknown log, build 1 and B1): 13 / 0 / 0 as alice and as admin, and 13 / 0 / 0 (404s) for visitors of a public copy.

## Herald's tail, second pass (`wip/herald-tail-2`)

From `rust-port` 5c29cd389d. Real rules first, from the census `fallback-sweep.py --herald` now prints before it asks the pages (`rule_census()`: rules by adapter and type, the verdict of each enabled rule, the fields, conditions and actions they use and whether Rust has them): the dump still has 27 enabled rules, all of the revision adapter (22 global, 5 personal; H1 and H2 are Mozilla's, the rest parity seeds), no object, diff, commit or project rule, no webhook; 27 / 27 "Rust evaluates it", before and after. Transcripts: 723 (552 revisions, 163 projects, 5 commits, 3 rules).

`--herald` asks, as alice, admin, emilio and valentin: Herald's lists, every rule page, edit form and disable/enable dialog, the creation steps of each adapter and rule type, every transcript in each of its views, the test console's two steps for revisions, `R<id>:<hash>` commits, `#slug` projects and `H` rules, and admin's posts of each global rule's form unchanged.

| Reason (requests left to PHP) | before (fab70) | after (fresh fab72) |
|---|---|---|
| objects other than revisions (test console: projects 304, rules 40, commits 16) | 360 | 360 |
| a page without its Phabricator style (GET disable dialogs 48; creation forms of object rules and of adapters not ported 28) | 76 | 28 |
| a Herald rule of an adapter not ported (rule forms of other adapters) | 44 | 44 |
| transaction titles Rust can't render (transcripts' transaction views; revision timeline titles, Differential's) | 44 | 44 |
| a Herald condition not ported (`/herald/edit/2/`, GET and POST: H2's "Another Herald rule") | 2 | 0 |
| an object Herald rule, a transcript of an adapter not ported, policy exceptions Rust doesn't explain, an action the adapter doesn't have | 12 | 12 |
| total | 538 | 488 |

(The "before" copy had 243 more transcripts, written by the test console posts of the default sweep run first: 17046 requests against 13158; the reasons and URLs are otherwise the same.)

Ported:

1. **Diff rules** (`HeraldDifferentialDiffAdapter`, `apps/differential/src/diff_herald.rs`), in `differential.creatediff`, `differential.createrawdiff` and the web diff form (through `createrawdiff`), which went to PHP as soon as one diff rule was enabled: global rules repeating every time, as `DifferentialDiffEditor::validateTransaction()` runs them: author and its projects, repository (the PHID the request gives, before the lookup, read with the omnipotent viewer as `loadRepository()` does) and its projects, affected paths, content (the changesets' masked lines, the last changeset of a path), added and removed content, comment content (an empty list), acting user, content source (`conduit`), "always", other rules; actions "Block diff with message" and "Do nothing". The first block effect is PHP's validation error ("Creation of this diff was rejected by Herald rule H… Rule: … Reason: …", "(None.)" without message), before any write; no transcript, as PHP saves none. Left to PHP: personal and object rules, other repetition policies, diffs which aren't UTF-8, Subversion repositories, URI base paths, non-string block messages, a raw diff blocked while it asks for a view policy, and broken regexps (`check_supported()`).
2. **The rule editor's missing fields and actions** (`phab-web/src/herald/rule_edit.rs`, `rule_form.rs`): "Another Herald rule" (H2 is now editable in Rust), "Project tags added", "Project tags removed", "Comment content"; "Call webhooks", "Run build plans" and "Request AI review" for global rules (PHP's `supportsRuleType()`), webhook and build plan tokens drawn from their handles as `getWireTokens()` does (disabled webhooks without color, unknown objects named "Unknown Object (…)"); objects the viewer can't see stay PHP's.
3. **The disable and enable dialogs as pages** in the Phabricator style (`herald/forms.rs`), under Herald's crumb.

What stays PHP's, and why: the test console for projects, commits and rules (their adapters aren't Rust's; projects' rules don't exist on the dump), the forms and pages of rules of other adapters (no such rule on the dump, editors not ported), "Add comment" (a second editor run with its own mail), object rules, the transaction views of transcripts (Differential's timeline titles), the creation forms of object rules (PHP's target step).

Evidence: `parity/writes/herald-diffs.json` (34 scenarios, rules H301–H326 inserted per scenario: every field, block messages, several rules, rule dependencies, repetition, personal rules, broken regexps, raw diffs with policies) and `herald-diffs-alice.json` (3): 32 same, 5 left to PHP, 0 DIFFERENT; `parity/web-writes/herald-rule-forms.json` (12: creating and editing rules with the new fields and actions, H2): 11 same, 1 left to PHP (the comment action), 0 DIFFERENT; page-compare: H2's form, rules with webhooks, plans, the new fields and unknown objects, the disable and enable dialogs as admin and alice, all same; `HERALD_TAIL_2_PAGES` in `realdata`.

## Projects' tail 2: what search forms, cards and visitors still sent to PHP (`wip/projects-tail-2`)

From `rust-port` f4cab270f3, on fresh copies of the dump (38 projects: Mozilla's reviewer groups, `secure-revision`, four BMO security groups of which three only `secure-revision`'s members see; no subproject, milestone, space or custom field). `wip/projects-tail` had left the project pages and writes clean; this pass looked at what else real use asks about projects: the typeaheads of search forms, hovercards and policy explanations of security groups, `project.edit` from BMO's sync on a group the bot can't see, member writes, and logged-out visitors of the public install.

`fallback-sweep.py --projects` gained the member writes (a user who is no viewer's added and removed, as a form and as a dialog; the viewer's own watch removed; the membership locked and unlocked) and more Conduit calls (`project.search` by IDs, orders, vector orders, cursors, `all` and `watching`, depths, parents and ancestors, slugs with members and watchers; `project.query` by status, with a limit and offset).

Before (alice, admin, emilio and valentin; `--search` as alice, admin and emilio):

| Census | Requests | Fall back | Project reasons |
|---|---|---|---|
| project pages (`--only '/(project\|tag)/'`) | 1,288 | 0 (143 once the writes below are made: profiles' feed stories, `wip/feed-tail-2`'s) | none |
| `--projects` | 6,706 | 158 | the picture form 143, `project.edit` of projects the viewer can't see 7, policies which exclude the actor 4, `project.query`'s offset 2, policies of new projects 2; the member, watcher and lock writes all Rust's |
| `--search` | 8,345 | 1,223 | 288: the datasources of search forms 240 (`PhabricatorProjectLogicalDatasource` 60, `DifferentialReviewerFunctionDatasource` 60, `DifferentialResponsibleDatasource` 60, `PhabricatorProjectOrUserFunctionDatasource` 45, `DiffusionAuditorFunctionDatasource` 15), policy explanations of projects the viewer can't see 36, hovercards of the security groups (their view policy is a project) 6, handles of projects the viewer can't see 6 |
| visitors (`anonymous`, public copy): `--projects` | 923 | 845 | every form and dialog: "logged out" |

Ported:

1. **The typeaheads of search forms** (`datasource.rs`): `PhabricatorProjectLogicalDatasource`, the "Tags" field of every search form (`null()`, the projects, `any()` and `not()` of each, `viewerprojects()` for users, `only()`, `projects(<user>)`), `PhabricatorProjectOrUserFunctionDatasource` and `PhabricatorProjectUserFunctionDatasource`, the revision searches' "Reviewers" (`DifferentialReviewerFunctionDatasource`, with `none()`) and "Responsible Users" (`DifferentialResponsibleDatasource`, with `exact(<user>)`), Diffusion's auditors (`DiffusionAuditorFunctionDatasource`), as composites of the sources Rust had, each child's `didLoadResults()` and PHP's phases and order. `viewer()` is no longer offered to logged-out visitors (PHP's `getPHID()` check). A typed function (`any(sec`) stays PHP's.
2. **Hovercards of projects whose view policy is a project** the viewer sees (the BMO security groups for `secure-revision`'s members), or "Public": the policy's icon and name as the profile's header has them.
3. **Policy explanations of projects the viewer can't see**: the policy exception `PhabricatorObjectQuery::executeOne()` raises, whatever the capability, in the policy controller's chrome.
4. **`project.edit` of projects the viewer can't see**: PHP's exception message (`[You Shall Not Pass: Restricted Project] (Can View) …`), by ID or PHID, before any transaction.
5. **Visitors of a public install**: the project forms and dialogs PHP shows only to users get PHP's login page (`UsersOnly`): edit, join, leave, watch, unwatch, add members, silence, archive, the subproject warning and the picture form. The lock dialog is public in PHP and rejects visitors for its capability (a login page without the `next_uri` cookie): it stays PHP's.

After (fresh copy, release build of the branch):

| Census | Requests | Fall back | Project reasons |
|---|---|---|---|
| project pages | 1,288 | 0 (143 after the writes: the feed stories) | none |
| `--projects` | 6,698 | 151 | the picture form 143, policies which exclude the actor 4, `project.query`'s offset 2, policies of new projects 2 |
| `--search` | 8,345 | 941 | handles of projects the viewer can't see 6 |
| visitors: `--projects` | 923 | 465 | the dialogs' workflow posts 346 (Rust serves visitors only `GET`s), the menu configuration 76 (profile menus), the lock dialog 38, removal dialogs with a query string 4 ("a next URI Rust can't write"), the advanced search 1 |

Sites in `fallback-sites.py`: 3,676 → 3,675 (Projects 128 → 128: the guards of hidden projects narrowed to subprojects, milestones and spaces; the policy explanations' "the policies of a project the viewer can't see" gone).

What stays PHP's, and why: the picture form (builtin images in `find`'s order and GD, as before); policies which would exclude the actor and new projects with policies (PHP's validation and BMO's rare group creation); `project.query` with an offset (cursor pagers with offsets, which no client sends); typed functions in typeaheads (`any(`, `projects(`: the function parser); handles of projects the viewer can't see (`/search/handle/`, a debugging dialog, whose Javelin metadata order needs the restricted link rendered before the dialog); the lock dialog for visitors; visitors' Ajax posts (hovercards, typeaheads: Rust serves visitors only `GET`s); the profiles' feed stories after writes (`wip/feed-tail-2`).

Evidence: `parity/ajax/projects-tail-2.json` (159 requests: the six datasources with 24 prefixes, the hovercards and policy dialogs of the three hidden projects; same as alice and as admin), `parity/writes/projects-tail-2-alice.json` (7: `project.edit` of hidden projects by PHID, ID and hashtag, with view policies of a user, administrators and no one: 7 same), page-compare's `projects-tail-2` list (policy explanations of the hidden projects and their pages: 13 same as alice and as admin) and `projects-tail-2-anonymous` (the visitors' login pages, after `seed-public-install.sh`: 21 same, 5 left to PHP: the lock dialog and the removal dialogs with a query string).

Checks (release build of the branch): full `parity-all.sh` on two fresh copies (fab72, fab73): writes 1573 / 42 / 0 (1615), web-writes 2401 / 83 / 0 (2484), verdicts == scenarios; page-compare on a fresh copy alice 861 / 5 / 4, admin 923 / 11 / 4, common 64 / 15 / 0, `realdata` 468 / 33 / 4, `projects-tail` admin 12 / 1 / 0 and alice 13 / 0 / 0, `projects-tail-2` 13 / 0 / 0 (both); on a fresh public copy anonymous 61 / 0 / 0, `realdata-anonymous` 783 / 15 / 5, `projects-tail-2-anonymous` 21 / 5 / 0 (every DIFFERENT is D9115's).

## People and settings' tail, second pass (`wip/people-tail-2`)

From `rust-port` 1e9ad0cbd9. Authentication stays PHP's by rule (MFA, passwords, OAuth, one-time links, sessions, `conduit.connect`, SSH key upload and generation, API token creation and revealing, email addresses, registration, login, logout, recovery).

Census: `fallback-sweep.py --people` as alice, admin, emilio and valentin on a fresh copy, which now draws PHP's own picture form once first (so the builtin images exist, as on any install where someone opened it). The default sweep shows no People reason (`fallback-tally.py --area People`).

| Reason (requests left to PHP) | before | after |
|---|---|---|
| the profile picture form | 368 | 0 |
| nginx sends it to PHP (Owner/AnyOwner/NoOwner datasources 144, browse dialogs 48, `/settings/builtin/global/`, `/settings/query/*`, `/people/invite/`, the panels nginx doesn't route: vcspassword, search, password, notifications, external, conpherence; ssh before) | 284 | 276 |
| a workflow request (settings panels; the ssh panel's now reach Rust) | 56 | 60 |
| people search posts which aren't form posts, `createdStart` dates, the relevance order, the logs' advanced search | 13 | 13 |
| total (URLs) | 721 (274) | 349 (178) |

A second census with seeded roles (a disabled, an unapproved user, a bot, a mailing list) found "users who can't be reached" on the profiles of disabled and unapproved users (the shared handle loader, `hovercard::load_handles` and `page_handles.rs`, 124 call sites: Shared code, not taken) and administrators' settings of bots and mailing lists.

Ported:

1. **The profile picture form** (`GET /people/picture/<id>/`, `people_picture.rs`) in the Phabricator style, byte for byte: the current picture, the builtin images, the default picture and the upload form, for the viewer who may edit the user (themself, administrators for bots and lists; PHP's policy exception otherwise). Left to PHP: an install where the builtin images were never written (`loadBuiltin()` writes them), external accounts with pictures, files whose visibility Rust can't tell (custom policies, transforms of files the viewer may not plainly see), workflow requests and `__` parameters. Choosing a picture other than the default and uploading stay PHP's (its image library).
2. **"SSH Public Keys"** (`/settings/user/<name>/page/ssh/`, nginx now routes it): the list, its actions menu ("Generate Keypair" disabled as on PHP's host without `ssh-keygen`; Rust falls back if its own host has the binary) in the Phabricator style. Uploading, generating, revoking keys stay PHP's.
3. **Administrators' settings of bots**: the SSH keys and Conduit API tokens panels in the Phabricator style, the menu as `isManagementPanel()` lists it and the username crumb; other panels of bots and mailing lists, and posts, stay PHP's. Refusals for non-administrators now name PHP's policy ("Administrators").
4. **Panel keys Rust doesn't know** go to PHP (Rust drew the first panel; PHP draws `search` and answers 404 for others).

What stays PHP's, and why: authentication (by rule); the picture choices and uploads (PHP's image library); the Owner datasources and browse dialogs (shared typeahead code, unused on Mozilla's install); settings panels as workflow requests (no page sends them); global default settings; preference panels of bots and lists for administrators (rare); dates and the relevance order in people searches (shared code); "users who can't be reached" (Shared).

Evidence: `parity/web-writes/people-tail-2-alice.json` (17 scenarios: 11 same, 6 left to PHP, among them the form before PHP wrote the builtin images) and `people-tail-2.json` (admin, 12: 6 same, 6 left to PHP), 0 DIFFERENT; full `parity-all.sh` on two fresh copies: writes 1598 / 47 / 0, web-writes 2428 / 97 / 0; page-compare's `people-tail` list 13 / 0 / 0 as alice and admin, 5 / 8 / 0 as a visitor of a public install.

## Differential's tail 3: what moz-phab, previews and table of contents still sent to PHP (`wip/differential-tail-3`)

From `rust-port` 76f4edf1aa, on fresh copies of the dump (`cebu-20261216.sql`). `fallback-sweep.py --differential` (alice, admin, emilio, valentin) gained the calls `moz-phab submit` and `moz-phab reorg` make that the sweep didn't: a new revision (a diff, then `differential.revision.edit` with the title, summary, test plan, bug, `reviewers.set` with a `blocking()` reviewer, `update` and `parents.add`), and on existing revisions `reviewers.set`, `testPlan`, `projects.remove`, the reorganisation (`children.set` twice, `children.remove`, `parents.add`, an empty `children.set`), resign, `reviewers.remove`, abandon with `children.set`, reclaim with request review, accept, close, reopen, commandeer and back. `--ajax` and the visitors' sweep (`--viewers anonymous --no-writes` on a public copy) as before; the authors' web writes (`--write-corpus mayankleoboy1:author`, `emilio:author`) were already clean (145 and 87 same, 0 left to PHP).

Before (`rust-port` 76f4edf1aa), 31,944 page requests and the writes:

| Reason | Requests |
|---|---|
| view state changes on a GET of changeset options (census artefact: no page links them) | 714 |
| query parameters on a GET of a changeset (census artefact) | 476 |
| `?reviewers=<username>` (saved query tokens Rust doesn't evaluate) | 120 |
| Bugzilla bug IDs of users without a BMO account (the new revisions of dump users, who have no BMO account; production users have one) | 54 |
| "transactions not ported": moz-phab's reorganisation (`children.set` twice, `children.remove` then `children.set`) | 29 |
| `changeset.search` of diffs with a source control path (seeded data) | 44 |
| reviewers PHP refuses (the creations' `blocking()` reviewers with a bug BMO refuses) | 16 |
| others (diffs without a revision 9, empty raw diffs 7, `?order=created` 4, `?limit=10` 4, abandon with a reorganisation 1, a deadlock between the census's own writes 1) | 26 |
| total | 1,479 |

Ajax (12,429 requests): 38 (D9124's inline contexts PHP fails on 32, previews of comments on drafts 6). Visitors (4,818): 586 (the forms PHP asks visitors to log in for 302, the census's view options 250, `?reviewers=` 30, others 4).

What real data doesn't show: the dump has no changeset moved or copied to another directory (change types: 107 added, 801 changed, 4 deleted, one moved away, one moved here, in the same directory), while moz-phab sends renames and copies (`git diff -M -C`): every revision of Mozilla's with a file moved to another directory, a copy or a file moved to two places went to PHP ("moved and copied files"). And the revision page drew revisions with a merge conflict status (moz-extensions' `DifferentialMergeConflictStatusField`, which the worker stores on every revision updated in a checked repository) without the status row: the census's seeded revisions showed it (no dump revision has a status yet).

Ported:

1. **moz-phab's repeated stack transactions** (`apps/differential/src/edit.rs`, `edit/stack.rs`): later `parents` or `children` transactions of the first's edge type merge into it as `combineTransactions()` and `mergePHIDOrEdgeTransactions()` do (per operation, an empty list replaced by the next, otherwise the next's new PHIDs appended; old edges kept by the set, then the set, the adds, the removals); merged with the texts' dependencies, values which aren't PHIDs and two edge types stay PHP's.
2. **Creation refusals with stacks and blocking reviewers** (`edit/refusals.rs`): parents and children named by revision PHIDs add no validation error (a cycle is the edge editor's exception, after validation) and `blocking(PHID-USER-…)` reviewers are users, so a creation whose bug BMO refuses gets PHP's validation errors from Rust.
3. **Previews of comments on drafts** (`web_edit.rs`): the draft's author (the only viewer who sees it, which the revision query checks first) gets PHP's preview.
4. **Mentions of users who can't see the revision** (`phab-remarkup/src/rules/mention.rs`, `phab-web/src/remarkup.rs`): `didMarkupText()` exiles them (`phui-tag-exiled`, the red crossed eye, its metadata before the hovercard's), checked with each user's own policy filter, in revision timelines and previews; the editor's markups and the comment history (no context object) keep the plain tag. Rust drew none before: a secure revision's comment mentioning a non-member was drawn without PHP's warning.
5. **Files moved and copied in the table of contents** (`revision_view/contents.rs`): `newTreeVector()`, the old and new path vectors paired along `PhutilEditDistanceMatrix`'s edit string (deletions moved after the replacements which follow them), components with a missing side (`diff-path-component-old`, `-new`), the old path row; copy sources, multicopies and moves to other directories, on the revision page without a comparison and on the diff page. Comparisons stay PHP's.
6. **Merge conflict statuses** (`revision_view/mod.rs`): a revision page with a status to show (`merge_conflict::property_view()`, PHP's conditions) goes to PHP instead of being drawn without it.

Evidence: `parity/writes/differential-tail-3-alice.json` (27, 23 same and 4 left to PHP: creations refused for bugs 1003 to 1005 with blocking reviewers, parents, hidden parents and children, unknown reviewers, the valid bug; merges of `children.set`, `children.remove`, `parents.set`, adds, cycles, hidden children, with a comment and an abandon; the dependencies, monograms and two edge types PHP keeps); `parity/web-writes/draft-previews-alice.json` (9: previews on D54, a draft, with "Request Review", empty, with an inline draft, mentioning bob who can't see it, twice, an unknown name; on the secure D51) and `draft-previews.json` (admin, 2): 11 same; `seed-differential-tail-3.py` and page-compare's `differential-tail-3` list (D9301 to D9303 with files moved to other directories, deeper, shallower, renamed, copied with changes, moved to two places, a second diff; diff 9305 without a revision; their changesets and edit form).

After (fresh copy, release build of the branch):

| Reason | Requests |
|---|---|
| view state changes on a GET of changeset options (census artefact) | 714 |
| query parameters on a GET of a changeset (census artefact) | 476 |
| `?reviewers=<username>` | 120 |
| `changeset.search` of diffs with a source control path (seeded data) | 44 |
| others (diffs without a revision 9, empty raw diffs 7, `?order=created` 4, `?limit=10` 4, a deadlock between the census's own writes 1) | 25 |
| total (alice 369, admin 373, emilio 318, valentin 318, a write as carol 1) | 1,379 |

The creations whose bug BMO refuses (54 and their 16 blocking reviewers), moz-phab's reorganisations (29) and the abandon with a reorganisation (1) are Rust's. Ajax: 38 → 32 (D9124's inline contexts PHP fails on). Visitors: 586, unchanged (by design or census artefacts).

Sites in `fallback-sites.py`: Differential 900 → 903 ("comments on drafts" gone; new: "merge conflict statuses", which replaces a page drawn wrong, "unusual moves and copies", "edge lists PHP refuses" and "transactions not ported" for the merges PHP keeps).

What stays PHP's, and why:

- `?reviewers=<username>`, `?order=created`, `?limit=`: hand-made list URLs (saved raw tokens, PHP's invalid token rendering).
- The census's view options on a GET of `/differential/changeset/`: no page sends them so.
- Bug IDs of users without a BMO account: what BMO answers for them isn't Rust's to guess; production users have accounts.
- `changeset.search` of diffs with a source control path, changesets of diffs without a revision, empty raw diffs: seeded or PHP failing.
- D9124's inline contexts (PHP saves then throws).
- Comparisons of diffs with moves (`?vs=`): the versus matching of moved changesets.
- The merge conflict status row (`renderPropertyViewValue()`: viewer-safe values, staleness, hints): its own port.
- Visitors: the edit forms (PHP's login page) and the search pages with saved queries.

Checks (release build of the branch): full `parity-all.sh` on two fresh copies (fab72, fab73): writes 1636 / 53 / 0 (1689: differential-tail-3-alice 23 / 4 / 0), web-writes 2468 / 91 / 0 (2559: draft-previews-alice 9 / 0 / 0, draft-previews 2 / 0 / 0), verdicts == scenarios; page-compare on a fresh fab74: alice 861 / 5 / 4, admin 925 / 9 / 4, common 64 / 15 / 0, after `seed-herald-tail.py` realdata 484 / 32 / 4 (one duplicate page fewer), timelines 3 / 0 / 0, after `seed-differential-tail-3.py` differential-tail-3 alice and admin: every revision, diff and changeset page same, comparisons left to PHP; on a fresh public fab74: anonymous 61 / 0 / 0, realdata-anonymous 783 / 15 / 5; every DIFFERENT is D9115's. Workspace tests with MySQL 2229 passed / 0 failed of 2229 announced, nginx routing ok, fmt and clippy clean.

## Shared rendering, second pass: users who can't be reached (`wip/shared-tail-2`)

From `rust-port` 76f4edf1aa. `wip/people-tail-2` found the top real-use fallback left in its area in shared code: "users who can't be reached", the shared handle loader (`hovercard::load_handles`, behind `PageHandles`, curtains, feeds, timelines, lists, hovercards) sending to PHP every page naming a disabled, unapproved or unverified user. The dump has none (92 users, none disabled, unapproved or unverified, no calendar invitee), so the census seeds them: `seed-shared-tail-2.py` (new) disables bob through PHP's `user.disable` (a blocking reviewer of most revisions, D3's author, a member of Build Reviewers), unapproves carol (D4, D5 and D50's author) and unverifies dave (D6 and D7's author), and mentions all three in a comment on D5.

Census, fresh copy, release builds of `rust-port` and of the branch (alice, admin, emilio and valentin). Unseeded, real data reaches Shared code little: `fallback-tally.py` over the default, `--ajax`, `--feed`, `--search`, `--transactions`, `--dashboards`, `--projects` and `--differential` sweeps (13,440 requests falling back) gives 624 with a Shared reason: `/search/handle/` of commits, files, diffs and Herald rules 472 (118 URLs no page links to), "a page without its Phabricator style" 93 (Harbormaster logs and the edit engine's configuration pages), "policy exceptions Rust doesn't explain" 48 (the edit engine's configuration pages, administrators'), "handles Rust can't render" 3, "an edit action" 4, "objects of other names" 4. Seeded (the same copy, after `seed-shared-tail-2.py`):

| Census | Requests | Fall back (before) | "users who can't be reached" (before) | Fall back (after) |
|---|---|---|---|---|
| default | 64,980 → 72,412 (Rust's pages link more pages) | 5,015 | 3,537 (954 URLs: every revision bob reviews, their diffs and comparisons, D3 to D7, D50, profiles, lists, feeds) | 1,489 (none of them) |
| `--feed` | 10,512 | 1,083 | 896 (272 URLs) | 177 |
| `--people` | 9,152 | 1,037 | 311 (81 URLs) | 725 |
| `--search` | 27,368 → 32,099 | 10,861 | 483 (66 URLs: hovercards of revisions bob reviews, policy dialogs) | 9,635 |

"mentions of users PHP marks" 22 → 0, "tokens of users Rust can't describe" 32 → 0 (D4 and D5's edit forms, searches). The census's own "(no answer)" (curl timeouts, 0 to 3,017 per run of `--search`, on both builds) is left out. What the pages naming them hit next is other areas' (D1 and D7: "reviews by someone else", Differential's; bob's manage page: "a user with transactions", People's).

Ported:

1. **Handles of disabled users and users who can't be reached** (`hovercard::Availability`): `PhabricatorPeopleUserPHIDType::loadHandles()`'s `AVAILABILITY_DISABLED`, then `AVAILABILITY_NOEMAIL` for `!isResponsive()` (not approved, or the address isn't verified), rendered as `renderLinkWithAttributes()`: `handle-availability-<value>` after the status class, the `perfect-circle` bullet and a space before the name (`Handle::classes()`, `content()`, `plain_link()`); the revision page's hovercard links with a context and the commit graph's authors use them. Users who are away (`AVAILABILITY_NONE`/`PARTIAL`, from calendar events) stay PHP's.
2. **Tokens** of the revision page's comment actions, commits' and files' subscriber actions: a disabled user's (and an archived project's) is `TYPE_DISABLED` without a color; the revision edit forms' and search forms' tokens of unapproved or unverified users are plain tokens (`newFromHandle()` colors only partial and no availability), a disabled blocking reviewer the red function token (`renderFunctionTokens()` overrides the type).
3. **Mentions** of users who can't be reached: the violet dot (`PhabricatorMentionRemarkupRule`), beside the disabled users' grey one; users who are away stay PHP's.
4. **Manual user links which ignored the user's state**: dashboards' and panels' authors (drawn as closed, which a user's handle never is), personal menu items' owners (disabled ones went to PHP), Diffusion identities (unapproved or unverified users drawn without their availability: a DIFFERENT once seeded), Conduit call logs' callers, and the picture item of a disabled user's profile menu (`phui-list-item-disabled`).

Exiled mentions: a seeded D5 showed PHP exiling a mentioned user who can't see the revision, which Rust didn't (older than the branch: bob's handle sent the page to PHP before). `wip/differential-tail-3`, merged in, ports it for revisions' timelines and previews (`mark_exiled_users()`); the branch first sent such texts to PHP, then dropped that for differential-tail-3's port. Texts whose context object isn't a revision are already PHP's when they mention someone and the object isn't seen by every user: text panels ("mentions in a panel not everyone sees", and mentions of disabled users), and the timelines of people, projects, commits, files, Herald rules and Harbormaster objects refuse comments.

What stays PHP's, and why: users who are away (no calendar data in the dump; their hovercards name the event, under its policy; tokens and mentions would need the availability colors); `/search/handle/` of commits, files, diffs and Herald rules (a debugging page no page links to); the edit engine's configuration pages and their policy exceptions (administrators', Transactions'); comments mentioning inactive users (Differential's editor); the settings' sessions panel's own link (`settings/`, not this branch's: an unverified viewer's sessions).

Evidence: `parity/web-writes/shared-tail-2-alice.json` and `shared-tail-2.json` (admin): the pages naming the three users (profiles, revisions, lists, the feed, Build Reviewers' members and profile, the people and commit lists, edit forms with their tokens, a search by bob, identities), their hovercards, a preview mentioning them and a comment on D2, each with `sql` making them unreachable; `parity/ajax/shared-tail-2.json` (hovercards after the seed); page-compare's `shared-tail-2` list after `seed-shared-tail-2.py`; unit tests (`hovercard.rs`, `phab-remarkup`'s mentions).

Checks (release build of the branch): full `parity-all.sh` on two fresh copies (fab66, fab67): writes 1613 / 49 / 0 (1662), web-writes 2503 / 97 / 0 (2600: shared-tail-2-alice 22 / 3 / 0, shared-tail-2 24 / 3 / 0), verdicts == scenarios; page-compare on a fresh fab68: alice 861 / 5 / 4, admin 925 / 9 / 4, common 64 / 15 / 0, after `seed-herald-tail.py` realdata 484 / 33 / 4, people-tail 9 / 0 / 0 (both), after `seed-shared-tail.py` shared-tail 2 / 1 / 0 (both), after `seed-shared-tail-2.py` shared-tail-2 alice 29 / 3 / 0 and admin 28 / 4 / 0, then realdata 475 / 42 / 4, alice 841 / 25 / 4, admin 907 / 27 / 4, timelines 3 / 0 / 0 (both), dashboards 199 / 9 / 0, diffusion-files 24 / 130 / 0, `ajax-compare.py` of `shared-tail-2.json` and `hovercards.json` 17 / 1 / 0 (both); on a fresh public fab69: anonymous 61 / 0 / 0, realdata-anonymous 783 / 15 / 5; every DIFFERENT is D9115's. Workspace tests with MySQL 2227 passed / 0 failed of 2227 announced, nginx routing ok, fmt and clippy clean.

Checks after the independent review and the merge of `rust-port` (differential-tail-3), release build: full `parity-all.sh` on two fresh copies (fab77, fab78): writes 1652 / 53 / 0 (1705), web-writes 2589 / 110 / 0 (2699: shared-tail-2-alice 27 / 1 / 0 and shared-tail-2 29 / 1 / 0 with the previews of comments on D1 mentioning users who can and can't see it), verdicts == scenarios; page-compare on a fresh fab79: alice 861 / 5 / 4, admin 925 / 9 / 4, common 65 / 14 / 0, after `seed-herald-tail.py` realdata 483 / 33 / 4, people-tail 13 / 0 / 0 (both), after `seed-shared-tail.py` shared-tail 2 / 1 / 0 (both), after `seed-shared-tail-2.py` shared-tail-2 30 / 2 / 0 (both; D5's exiled bob now Rust's), then realdata 475 / 41 / 4, alice 848 / 18 / 4, admin 913 / 21 / 4, timelines 3 / 0 / 0 (both), dashboards 199 / 9 / 0, diffusion-files 24 / 130 / 0, `ajax-compare.py` of `shared-tail-2.json` and `hovercards.json` 17 / 1 / 0 (both), after `seed-differential-tail-3.py` differential-tail-3 17 / 1 / 0 (both); on a fresh public fab79: anonymous 61 / 0 / 0, realdata-anonymous 783 / 15 / 5; every DIFFERENT is D9115's. Workspace tests with MySQL 2235 passed / 0 failed of 2235 announced, nginx routing ok, fmt and clippy clean.

## Transactions, edit engines and Conduit core, second pass (`wip/transactions-tail-2`)

From `rust-port` 3d16671038, on fresh copies of the dump (`cebu-20261216.sql`). Census: `fallback-sweep.py --transactions` as alice, admin, mak and sthompson (978 URLs, 2,467 requests), and `fallback-sweep.py --system` as alice, admin and mak (the Conduit console's method pages among 2,282 pages).

| Reason (requests left to PHP) | before | after |
|---|---|---|
| a page without its Phabricator style (the form lists of the five engines and their builtin queries) | 80 | 0 |
| policy exceptions Rust doesn't explain (forms and sort pages non-administrators can't edit) | 48 | 0 |
| edit engines with other create policies (sort pages of calendar events, files, projects) | 24 | 0 |
| `*.edit` errors: plans the viewer can't edit 12, transactions not ported 11, unknown commits 8 and repositories 8, list values 6 (2 left: `differential.revision.edit`'s) | 45 | 2 |
| (not routed) edit engine pages nginx sends to PHP (`view`, `edit/nocreate`, `defaults`, the form of forms) | 72 | 72 |
| a saved search query (the form lists' advanced search and query editor) | 48 | 48 |
| human-readable output (Conduit's console output, `output=human`) | 36 | 36 |
| identifiers other than IDs and PHIDs (`diffusion.repository.edit` on `R1`) | 16 | 16 |
| others (unknown methods, `phid.lookup` names, empty lists, an engine not ported) | 18 | 18 |
| total (`--transactions`) | 387 | 192 |
| the Conduit console: a method with documentation pages (`--system`, 46 methods) | 138 | 0 |
| total (`--system`, every area) | 422 | 284 |

Ported:

1. **The form lists of the edit engines** (`/transactions/editengine/<engine>/[query/<key>/]`, `edit_engines/mod.rs` on `search_page.rs`) in the Phabricator style, byte for byte: PHP's `PhabricatorEditEngineConfigurationSearchEngine` page with the forms' states and icons, the "Form Order" navigation (`setNavigationItems()`, now in `search_page::Saved`) and the "Create Form" crumb (the `nocreate` dialog, disabled, for viewers who can't edit), for users and logged-out visitors of a public install.
2. **PHP's policy exceptions of forms and engines** (`edit_engines/forms.rs`): the dialogs of a saved form a viewer sees but can't edit (`defaultcreate`, `defaultedit`, `disable`, `edit`, `lock`, `reorder`) and the sort pages raise `rejectObject()`'s page ("You Shall Not Pass: <form name>", the application's edit policy); each engine's create policy on the sort pages (calendar events: users; projects: `project.create`; files: no one, "Unknown Object (????)").
3. **The documentation pages of the Conduit console** (`/conduit/method/<name>/`, `system/conduit_console.rs`): PHP's `getDocumentationPages()` rendered by `generate-catalogs.php conduitdocs` into `catalog/conduitdocs.json` for a user, an administrator and a visitor, with their resources and metadata (renumbered into the page's), the configuration and Spaces they depend on, and their indented navigation links (`setIndented()`, now `ListItem::indented`).
4. **`*.edit` errors of build plans, commits and repositories**: unknown types and values the list, string and boolean types refuse (`phab_conduit::edit::list_value()`) after the object loads and before the editor's policy check, as `getConduitTransactions()` raises them; unknown commits and repositories (`newObjectFromIdentifier()`'s "No object exists with ID/PHID"); plans the viewer sees but can't edit, autoplans included, the editor's policy exception (global edit policies, the codex's active special rules).

What stays PHP's, and why:

- The pages nginx sends to PHP: the form preview (`view/<key>/`, every field of the engine), the field defaults form (`defaults/<key>/`), `edit/nocreate/` and the form of forms: administrators' configuration pages, rarely opened.
- The form lists' advanced search and query editor (PHP saves a query on a GET), saved queries, configured forms of forms.
- Conduit's console output, `output=human` and web-session calls (security-sensitive, as before); documentation pages of installs other than the catalog's, of viewers with saved queries of the method's engine, and the edit methods' pages for visitors (PHP fails rendering them).
- `*.edit` on monograms (`R1`), on objects the viewer can't see, plans whose edit policy PHP explains with other objects, `diffusion.commit.edit` with an empty list, `differential.revision.edit` list values (revision code, another branch).
- `conduit.connect`, `conduit.getcertificate`, tokens, MFA, passwords, OAuth: PHP's by rule.

Evidence: `parity/writes/transactions-tail-2.json` (32 calls as admin) and `-alice.json` (35 as alice): all same; `parity/web-writes/transactions-tail-2-alice.json` (32 dialogs, posts and pages of forms alice can't edit): all same; page-compare's `transactions-tail-2` list (21 edit engine pages and the 46 method pages): all same as alice and admin. Full checks in RUST_PORT_STATUS.md (2026-12-25, transactions tail 2).

Sites in `fallback-sites.py`: Transactions and edit engines 97 → 99 (the documentation pages' and form lists' install checks), Conduit core 58 → 58.

## System, other applications and workers, second pass (`wip/system-tail-2`)

From `rust-port` db0b997da1 (`wip/system-tail` merged). Census on fresh copies with `fallback-sweep.py --system` (alice, admin, emilio, valentin; then, after `seed-public-install.sh`, a visitor with an anonymous session and one without any cookie), and the default sweep (24,804 requests, 112 fall back, none with a System or Workers reason).

Before (release build of `rust-port`), users: 2,382 URLs, 9,523 requests, 564 fall back: Conduit method pages with documentation pages 184 (`wip/transactions-tail-2`'s area: left alone), fulltext searches from `GET /search/?query=` 163, typeahead help of datasources not ported 136, searches which might be jumps 28 (commit hashes, PHIDs: Diffusion's), application configuration panels 8 and policy edits 4, the file domain's robots.txt and favicon on a private install 8, mail to projects or lists 6 and naming objects not linked 2, daemon statuses PHP updates 5, compiler errors 8, keyboard shortcuts without keys 4, the fulltext form 4, `/search/` 4. Visitors: 4,768 requests, 452 fall back: fulltext searches 96, method documentation 92, the login page's next URI with a pager's query string 88, "logged out" 78 (applications' policy dialogs 70, bulk job lists 6, `/S1` 2), typeahead help 68, jumps 14, panels and policy edits 6, forms and compiler errors 8, keyboard shortcuts 2.

Ported:

1. **Typeahead help of every datasource** (`/typeahead/help/<class>/`) from a catalog PHP generates (`rust/scripts/generate-typeahead-catalog.php` → `catalog/typeahead.json`, 73 datasources: functions, application, components); composite datasources list their components' functions, filtered by the components' application view policies (`getUsableDatasources()`). The page renders PHP's one-off remarkup from PHP's markup cache, as before: on a fresh copy the sweep asks Rust before PHP ever drew the page, so these count as "one-off markup PHP hasn't cached" (132 / 66) until PHP's first visit, after which every one is Rust's (page-compare's `system-tail-2`, which has PHP draw them once first). The test and custom-field datasources stay PHP's.
2. **`/search/`** as the default (`all`) fulltext query's results, and **the advanced search form** (`/search/query/advanced/` without a key), which saves the empty query exactly as PHP does (read-only installs, builtin and named queries go to PHP). Fixed: logged-out visitors got "Save Query" on a saved query's results.
3. **Keyboard shortcuts without keys**: PHP's 400.
4. **Bulk job lists for logged-out visitors** of public installs (the empty "All Jobs"; "Authored" refused as PHP).
5. **Application pages with policy edits** (Differential's in the dump): the timeline of `application.policy` transactions, with PHP's policy names (global policies, users with their real names and projects the viewer sees, custom policies' dialog links); and **Files' storage engines panel** from the configuration. Search's panel stays PHP's.
6. **Applications' policy dialogs for logged-out visitors** (`/policy/explain/PHID-APPS-…/<capability>/` as pages; custom policies, other objects and workflow requests stay PHP's).

Workers: nothing to port. `phab-worker` has every worker class Mozilla's install queues; the dump's queue holds only `PhabricatorSearchWorker` tasks of files (already Rust's). The missing classes (`FeedPublisherHTTPWorker`, the bulk job workers, calendar imports, invites, `PhabricatorRebuildIndexesWorker`) have no data.

After (release build of the branch, fresh copies fab65 and fab67): users 9,523 requests, 544 fall back (of which 132 are the typeahead help's cold cache above: 412 on a warm install); visitors 4,768 requests, 368 fall back (302 warm).

| Viewer | PHP before | PHP after (cold) |
|---|---|---|
| alice | 138 | 133 |
| admin | 142 | 137 |
| emilio | 142 | 137 |
| valentin | 142 | 137 |
| visitor (anonymous session) | 226 | 184 |
| visitor without cookie | 226 | 184 |

What stays PHP's, and why: Conduit method pages with documentation pages (`wip/transactions-tail-2`); fulltext searches from `GET /search/?query=` (PHP saves a query from the request; nothing links it); commit-name jumps (Diffusion's); daemon statuses PHP downgrades and saves (the console's own write, rewriting the row); Search's configuration panel; mail to projects or lists; the file domain's robots.txt and favicon on private installs; the login page's next URI with a pager's query string; `/S1` and the authored bulk jobs for visitors; the test datasource (PHP fails); `/status/` (the health check) and `/res/` (Celerity) by design.

Sites (`fallback-sites.py`): System and other apps 179 at the branch's base, 194 after: the new rendering's guards (application timelines: transactions not ported, policies Rust can't render; the storage panel's configuration; the advanced form's builtin and named queries, read-only installs); Workers 37, unchanged.

Checks (release build of the branch): full `parity-all.sh` on two fresh copies: writes 1652 / 53 / 0, web-writes 2589 / 110 / 0, verdicts == scenarios; page-compare on a fresh copy: alice 864 / 2 / 4, admin 928 / 6 / 4, common 65 / 14 / 0, after `seed-herald-tail.py` realdata 484 / 32 / 4, system-tail 7 / 32 / 0, system-tail-2 84 / 5 / 0 (admin and alice); public copy: anonymous 61 / 0 / 0, realdata-anonymous 785 / 13 / 5, system-tail-2-anonymous 92 / 7 / 0; every DIFFERENT is D9115's. Workspace tests 2237 / 2237.

## Search, flags, subscriptions and policies, third pass (`wip/search-tail-3`)

From `rust-port` 615064fa89 with `wip/system-tail-2` (its saved query store and fulltext results), then `rust-port` 17878ea6d9 merged (`wip/system-tail-2`, `wip/diffusion-tail-2`). Census on fresh copies with `fallback-sweep.py` (default, `--system`, `--search`, `--search-actions`; alice, admin, emilio, valentin), then, after `seed-public-install.sh`, a visitor with an anonymous session and one without any cookie. "Before" is the release build of `rust-port` 615064fa89 (before `wip/system-tail-2`), "after" the branch.

| Sweep | Requests | PHP before | PHP after |
|---|---|---|---|
| default, users | 24,788 | 108 | 108 (none in this area) |
| `--system`, users | 20,499 / 20,551 | 380 | 233 (132 of them the typeahead help's cold cache) |
| `--search`, users | 21,887 / 21,941 | 10,074 | 9,712 |
| `--search-actions`, users | 74,079 | 21,110 | 21,218 of 74,403 (unchanged: muting files PHP fails, file policies, policy dialogs of users and commits nginx sends to PHP) |
| default, visitors | 12,382 | 514 | 514 |
| `--system`, visitors | 9,542 / 9,520 | 398 | 236 |
| `--search`, visitors | 10,112 / 10,090 | 10,112 (all "logged out") | 5,150 |

Users, `--search` after: the policies of objects the viewer can't see 8,874 (Diffusion's cache files with the no-one policy attached to the test repository: not real traffic), handles of other objects 472, the policies of objects not ported 320 (diffs), handles of hidden objects 34, the admin-only user log type datasource 5. Visitors, `--search` after: the policies of files they can't see 4,570, handles of other objects 236, policies of objects not ported 160, hidden revisions and projects ("logged out") 128, handles of hidden objects 48, revision cards with reviewers which aren't users or projects 8.

Ported:

1. **`GET /search/?query=`** which isn't a jump (163 user requests and 96 visitor requests of `--system`, from the header's search box links and bookmarks): PHP's `buildSavedQueryFromRequest()` query (`query`, then empty `statuses`, `types`, `authorPHIDs`, `ownerPHIDs`, `subscriberPHIDs`, `projectPHIDs`), its key (`digestForIndex(engine class . serialize(parameters))`), inserted unless the key exists, and its results drawn at `/search/` as PHP draws them (form action, "Edit Query" without a key, the nav on `query/<key>`, the pager keeping the request's parameters). Other parameters, queries which might be jumps, control characters (PHP folds CR into LF), the modern style and read-only installs stay PHP's, before anything is written.
2. **Logged-out visitors of public installs**: hovercards, typeahead results, objects' policy dialogs (pages and workflow requests), subscriber lists (pages and dialogs) and handle pages, with the anonymous viewer; private installs stay PHP's.
3. **Search forms' typeaheads**: `PhabricatorPeopleOwnerDatasource` (`none()`, `anyone()`), `DifferentialRevisionStatusFunctionDatasource` (every status, `open()`, `closed()`) and `DiffusionRepositoryFunctionDatasource` (`tagged(...)`); nginx now routes them with the search forms' other sources Rust already answered (logical projects, reviewer and project-or-user functions, responsible users). `DiffusionAuditorDatasource` came with `wip/diffusion-tail-2`.

What stays PHP's, and why: policy dialogs and handles of objects the viewer can't see (PHP's exception pages), of diffs and other objects not ported; custom policies for visitors; searches which might be jumps (commit hashes, PHIDs); fulltext searches with options (types, authors...); the admin-only user log type datasource; muting files (PHP fails); read-only installs.

Checks (release build of the branch): full `parity-all.sh` on two fresh copies (fab65, fab66): writes 1718 / 53 / 1 (1772; the 1 is `herald-actions`' known flaky "Herald tags D50 while the edit tags it too", 48 / 0 / 0 on a fresh fab67), web-writes 2666 / 120 / 0 (2786: search-tail-3-alice 16 / 5 / 0), verdicts == scenarios; page-compare on a fresh fab67: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, after `seed-herald-tail.py` realdata 485 / 31 / 4, search-tail-2 10 / 3 / 0 and search-tail-3 16 / 0 / 0 (alice and admin); on a fresh public fab67 (session `none`): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5, search-tail-3-anonymous 27 / 1 / 0, system-tail-2-anonymous 92 / 7 / 0; every DIFFERENT is D9115's. Public corpora on a fresh public copy: search-tail-3-anonymous 63 / 10 / 0, the others unchanged with 0 DIFFERENT; `ajax/search-tail-3-typeaheads.json` 58 / 0 / 0 as alice, admin and a visitor. Workspace tests with MySQL 2243 passed / 0 failed of 2243 announced, nginx routing ok, fmt and clippy clean.

## Logged-out visitors of public installs, sixth pass (`wip/logged-out-6`)

From `rust-port` 615064fa89 (then `rust-port` 17878ea6d9 merged). Row #4 above. Census on a fresh public copy (`seed-public-install.sh`) with every `fallback-sweep.py` mode as two visitors: one with PHP's anonymous session (`anonymous`, what a browser sends after its first page) and one without any cookie (`nobody`); `--ajax` now asks as visitors too, and every mode runs for `nobody` (no API token, no CSRF token).

Before (release build of the branch's base), the anonymous visitor: 36,830 requests fell back (timeouts left out), of which "logged out" 35,680: Ajax 2,956 (every changeset, hovercard, view option, "Show Older", preview), typeahead and hovercard requests of the search mode 5,009, file pages with an engine (`/file/view/N/<engine>/`, about 12,000) and file document posts (about 12,000), diff changeset lists 165, Harbormaster's pages 81, and "a login link Rust can't encode" 162 (Diffusion's paths with a semicolon).

Ported (Phabricator style, as PHP's anonymous viewer; the modern style stays PHP's):

1. **Changeset Ajax** (`/differential/changeset/`, every renderer, view options, `?vs=`, `?id=`) with PHP's ephemeral view state: nothing read, nothing saved, no render cache write, as `PhabricatorChangesetViewStateEngine` and `saveCache()` do for viewers without a PHID.
2. **Hovercards**, when the visitor may use every application whose cards Rust draws (`wip/search-tail-3`, merged before the checks, opened them to visitors too; this branch keeps the application condition).
3. **Typeaheads** of every datasource Rust runs (the same change as `wip/search-tail-3`'s).
4. **File document Ajax** (`/file/document/<engine>/<phid>/`) and **file pages with an engine** (`/file/view/N/<engine>/`, `$<lines>`); files a visitor can't see go to PHP (its login page).
5. **Diff changeset lists** (`/differential/diff/N/changesets/` and its `all` query), with PHP's 404 for hidden diffs.
6. **"Show Older"** of revisions' timelines (other objects' older events stay PHP's for visitors).
7. **Harbormaster**: plans and steps; builds, logs, lint and unit results only for their 404s (PHP checks the build plan's policy after loading the builds and shows its login page: Rust leaves every page it would draw to PHP).
8. **Login links of paths with a semicolon** (`next=…%3B…`, as `rawurlencode()`).

After (release build of the branch, fresh public copy), the anonymous visitor: 20,211 requests fall back, "logged out" 18,992; "a login link Rust can't encode" 0.

| Mode | Before | After |
|---|---|---|
| pages | 257 | 56 |
| ajax | 2,956 | 411 |
| search (typeaheads, hovercards, policies, handles) | 5,009 | 3,974 |
| diffusion | 414 | 223 |
| differential | 586 | 421 |
| files (engine pages, documents) | 24,535 | 12,125 |
| harbormaster | 81 | 56 |
| file-ajax | 22 | 11 |
| people (typeaheads) | 1,821 | 1,785 |
| projects, herald, dashboards, transactions, feed, system | unchanged | |

The visitor without any cookie gets the same pages; its Ajax posts carry no CSRF token and stay PHP's (2,824 in the ajax mode): a browser always has PHP's anonymous session once it loaded a page.

What stays PHP's, and why: dialogs, edit forms and other pages PHP shows only to users (`shouldAllowPublic()` false: its login page; people 1,785, projects 465, dashboards 185, Herald 135, edit engines, file edit/delete/detach/transforms); policy dialogs, subscriber lists and handles (Search's area, `wip/search-tail-3`); Harbormaster pages Rust would draw (the plan policy check above), the log Ajax and command dialogs; `/file/transforms/N/` (the visitor chrome's IDs differ); Diffusion's `lastmodified` (Rust's dates aren't PHP's `formatShortDateTime`), commit refs fragments and repository edit pages; changeset view state changes and parameters (as for users); "quote" (`/transactions/quote/`, not public in PHP); revisions' comment previews (edit engine drafts).

Checks (release build of the branch, `rust-port` b9acb3e7b2 merged): parity-all writes 1719 / 53 / 0, web-writes 2666 / 120 / 0; page-compare alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, realdata 485 / 31 / 4; as a visitor anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5, logged-out-6-anonymous 227 / 128 / 0, diffusion-files 131 / 23 / 0 (102 / 52 / 0 before); the Ajax corpus 844 / 102 / 1; every DIFFERENT is D9115's. Details in RUST_PORT_STATUS.md.

## Differential's tail 4: what the dump hides from the revision page (`wip/differential-tail-4`)

From `rust-port` 1a1bdad248, then `rust-port` b9acb3e7b2 merged (`wip/search-tail-3`), on fresh copies of the dump (`cebu-20261216.sql`), release builds.

Before (`rust-port` 1a1bdad248): `fallback-sweep.py --differential` (alice, admin, emilio, valentin), 34,545 requests, 1,380 fall back:

| Reason | Requests |
|---|---|
| view state changes on a GET of changeset options (census artefact: no page links them) | 714 |
| query parameters on a GET of a changeset (census artefact) | 476 |
| `?reviewers=<username>` (saved query tokens Rust doesn't evaluate) | 120 |
| `changeset.search` of diffs with a source control path (seeded data) | 44 |
| the changesets of a diff without a revision | 9 |
| empty raw diffs | 7 |
| `?order=created`, `?limit=10` | 8 |
| internal errors: deadlocks between the census's own concurrent writes | 2 |
| total | 1,380 |

`--ajax` (12,429 requests): 32 (D9124's inline contexts PHP fails on). Default sweep (24,788): 108, none of them revision pages (Mercurial, Harbormaster, unreadable Git commits, diffs without a revision, empty raw diffs). Realdata after `seed-herald-tail.py`: nothing of Differential left to PHP.

What real data doesn't show: the dump has no merge conflict status (moz-extensions' worker stores one on every revision updated in a checked repository), no user preferences (the paths panel shown), no flag, no uplift request form, no revision updated in the last 30 days (the "Similar" tab), no revision with more than eight subscribers or a subscriber who can't see it, and no draft inline comment on a comparison. Each sent every such revision page of Mozilla's to PHP: "merge conflict statuses", "other open revisions on the same files", "the paths panel shown", "flagged revisions", "uplift requests", "subscribers other than a few users", "draft inline comments". `seed-differential-tail-4.py` (new) stores them.

Ported (`revision_view/mod.rs` unless noted):

1. **The merge conflict status row** (`DifferentialMergeConflictStatusField`, after "Bugzilla Bug ID"): the verdict (Recomputing, Clean, Conflict, Unknown) with its icon and tooltip, "Last checked" (or "at an unrecorded time"), the hint; the reason redacted when the viewer can't see the checked stack (`merge_conflict::property_view()`, already ported). Its stylesheet lists before PHP's own resources, as the controller requires it first (`celerity.rs`: `require_from_before_own()`), unless the secure revision's warnings rendered earlier.
2. **The "Similar" tab** (`loadOtherRevisions()`, `renderOtherRevisions()`): the open revisions of the repository updated in the last 30 days affecting the diff's paths, `ORDER_MODIFIED`, the first ten the viewer sees page by page, then this revision stripped, as a `DifferentialRevisionListView` without box. Fixed on the way (`revision_list.rs`): such lists showed merge conflicts, which only the search engine's lists set (Diffusion's "Recent Open Revisions" and people profiles too).
3. **Comparisons with the viewer's draft inline comments** (`versus.rs`, `changeset_inlines.rs`): void drafts (`isVoidComment()`, with versioned drafts) dropped as the inline query drops them, so the hidden files are PHP's.
4. **The paths panel shown** (`nav-collapsed` truthy): the formation's flank visible and "History" selected (PHI811, `contents.rs`).
5. **Flags** (`PhabricatorFlagsUIEventListener`): "Remove <Color> Flag" (`/flag/delete/<id>/`, workflow), the eight `PhabricatorFlagColor` names and icons; other colors stay PHP's.
6. **Uplift request forms** (moz-extensions' `DifferentialUpliftRequestCustomField`): the "- **question** answer" remarkup (true "yes", false "no") as a `PHUIRemarkupView`, after "Merge Conflict Status"; empty forms show nothing; values PHP's view would read otherwise stay PHP's.
7. **Subscribers** (`PhabricatorSubscriptionsCurtainExtension`): more than eight (the first seven and "View All N Subscribers"), and subscribers who can't see the revision (`loadHandleViewCapabilities()`, each user's own policy check: the crossed eye and "No View Permission"); project subscribers and more than 100 stay PHP's.

After (release build of the branch, fresh copies): `--differential` 1,378 of 34,545 (the census artefacts 1,190, `?reviewers=` 120, seeded diffs 44, the 16 others; the deadlocks were the census's own); `--ajax` 32; default 108: unchanged, the dump has none of the cases above. On the seeded pages (`differential-tail-4` list, 23 pages as alice and admin), the pages each case sent to PHP are now all Rust's and the same as PHP's, but `/D53` as admin (a single-user view policy, "policies other than global and custom ones").

What stays PHP's, and why: `?reviewers=<username>` (PHP evaluates the token against users and projects; uncertain), `?order=created`, `?limit=`; the census's changeset view options; D9124's contexts (PHP fails); project subscribers (their profile images and sort), flags of unknown colors, uplift forms with unusual values; single-user view policies; large diffs and viewers with an external editor setting, which the dump doesn't exercise either.

Evidence: `seed-differential-tail-4.py` (merge conflict statuses on D1, D9101 to D9104, D9111 and D51; alice's drafts on D9114; recent updates and `/README` paths for the "Similar" tab; alice's `nav-collapsed`; flags of alice and admin; uplift forms on D9103, D9111 and D2; twelve subscribers on D9103, five more on D1, admin on the secure D51) and page-compare's `differential-tail-4` list.

**Checks** (release build of the branch with `rust-port` 34b07900cb merged, `wip/logged-out-6`): full `parity-all.sh` on two fresh copies (fab65, fab66): writes 1719 / 53 / 0 (1772), web-writes 2666 / 120 / 0 (2786), verdicts == scenarios; page-compare on a fresh fab67: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, after `seed-herald-tail.py` realdata 484 / 32 / 4, after `seed-differential-tail-3.py` differential-tail-3 17 / 1 / 0 (alice and admin), after `seed-differential-tail-4.py` differential-tail-4 22 / 1 / 0 (alice and admin; `/D53`'s single-user policy is PHP's); on a fresh public fab67 (session `none`): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5; every DIFFERENT is D9115's. Sites in `fallback-sites.py`: Differential 902 → 899. Workspace tests with MySQL 2244 passed / 0 failed of 2244 announced, nginx routing ok, fmt and clippy clean.

## Herald's tail 3: the test console, other adapters' forms, transcripts (`wip/herald-tail-3`)

From `rust-port` 6e7bbaeb86 (`fabrique-20261226.5`), merged with 84c3b6bd0f (`wip/harbormaster-tail-3`). Real rules first (`fallback-sweep.py --herald`'s census): still 27 enabled rules, all of the revision adapter (22 global, 5 personal), 27 / 27 evaluated by Rust; no rule of another adapter, no webhook. What real Herald traffic still sent to PHP was therefore not rule evaluation, in editors or workers, but Herald's own pages: the test console about anything but a revision, the rule editor's creation forms of the other adapters and their dialogs, and the transaction views of transcripts.

`--herald` on fresh copies of `cebu-20261216.sql` (alice, admin, emilio, valentin; 13,158 requests):

| Reason (requests left to PHP) | before (fab70) | after (fresh fab71) |
|---|---|---|
| objects other than revisions (test console: projects 304, rules 40, commits 16) | 360 | 16 (commits: "names of objects Rust doesn't look up") |
| a Herald rule of an adapter not ported (new rule forms of the other adapters) | 44 | 0 |
| transaction titles Rust can't render (transcripts' transaction views: `differential.revision.void`) | 44 | 0 |
| a page without its Phabricator style (dialogs of rule types an adapter doesn't support) | 28 | 0 |
| an object Herald rule (`/herald/edit/?content_type=commit&rule_type=object`: PHP's exception, no target) | 4 | 4 |
| policy exceptions Rust doesn't explain (a global rule's form for users who can't manage them) | 3 | 0 |
| an action the Herald adapter doesn't have (H21, a parity seed: a self action on a global rule) | 1 | 1 |
| total | 484 | 21 |

A second run on the same copy (17,718 requests: the first run's test console and rule saves wrote 1,040 transcripts) leaves 53: the same 21, and the transaction views of the 8 rule dry runs whose rules have transactions (H1, H2: rule transaction titles in transcripts aren't ported). Before the empty-list fix below, the 88 transaction views of the transcripts of the rules the census saves unchanged fell back too.

Ported:

1. **The test console about objects no adapter tests** (`herald/test_console.rs`, Phabricator style): projects, users, repositories, files, buildables and panels, named as `PhabricatorObjectQuery::withNames()` reads them (`datasource::named_phid()`, the monogram datasource's resolver, with visibility), get PHP's "There are no available Herald events for this object." and a lone cancel button (`AphrontFormSubmitControl` without value draws no submit button: `SubmitCancelText` now follows it), whatever event is posted; no write.
2. **The test console about Herald rules** (`HeraldRuleAdapter`): the event form ("Herald Rules") and the dry run (`phab_app_herald::editor::rule_dry_run()`): with no enabled rule about rules, the transcript PHP writes (`dryRun` 1, the rule's monogram, the newest group of its public transactions without Herald's, no field, no rule, no effect, no saved header) and the redirect to it. Any enabled rule about rules, transactions which aren't public and unusual groups go to PHP before anything is written.
3. **New rule forms of every adapter** (`herald/rule_edit.rs`): commits, projects, outbound mail, calendar events, Herald rules and diffs, global and personal, drawn by `rule_form.rs` from `catalog/herald.json` as revisions' were; their saves (a post with `save`) go to PHP, as do the modern style's forms. PHP's dialogs of bad choices ("Invalid Rule Type", "Invalid Content Type", "Rule/Content Mismatch") as pages in the Phabricator style, and the "Can Manage Global Rules" policy exception (`error_pages::application_rejection()`) for users who can't manage global rules.
4. **Transcripts** (`herald/transcript.rs`, `revision_view/timeline.rs`): the void (`differential.revision.void`, which timelines hide) titled "<author> edited this Differential Revision.", `PhabricatorApplicationTransaction::getTitle()`'s default outside developer mode (in developer mode, PHP's); the transaction view of other adapters' transcripts with an empty list (a rule saved without effect).

What stays PHP's, and why: the test console about commits (Rust's name resolver doesn't read commit names; the commit adapter's dry run would also need its fields), calendar events and mail; dry runs with rules about rules (their fields aren't evaluated by Rust); the saves of rules of other adapters (the editor validates revision fields and actions only); object rules' forms (PHP's target step, and its exception without target); rule transaction titles in transcripts; H21's form (a seed PHP draws with an unknown action).

Sites (`fallback-sites.py`): 3,761 → 3,770, Herald 187 → 195: the new narrow guards (rules about rules, transactions which aren't public, unusual groups, huge groups, saves of other adapters, the modern style's forms and objects, developer mode's void titles).

Evidence: `parity/web-writes/herald-tail-3.json` (19 scenarios: projects with and without event, a hashtag in capitals and with spaces, a missing project, a user, repositories by callsign and ID, a file, a buildable, a name of no object, rules' event forms, three dry runs, another user's personal rule, a missing rule, a rule about rules) as admin: 18 same, 1 left to PHP, 0 DIFFERENT, transcript rows compared; `herald-tail-3-alice.json` (18) as alice: 18 same. page-compare's new `herald-tail-3` list (the 11 transcripts' transaction views, 13 creation forms, 7 mismatch dialogs, an invalid content type and an escaped invalid rule type: 33 pages): every page the same as alice and as admin (the form of global revision rules is PHP's policy exception for alice); added to `realdata`.

## People and settings' tail, third pass (`wip/people-tail-3`)

From `rust-port` f9e18811cf, merged with e7aaa82013 (`wip/feed-tail-3` and its review). Authentication and the admin actions which change accounts (disable, approve, rename, empower, delete, emails, MFA, passwords, sessions, API tokens) stay PHP's: nothing here writes.

Census: `fallback-sweep.py --people` as alice, admin, emilio and valentin on fresh copies of `cebu-20261216.sql` (9,152 requests, 2,462 URLs). The dump has no user transaction, so the census never reached the Manage page's timeline nor feed stories about users; `seed-people-tail-3.py` (new) makes them through PHP's own forms and Conduit (zybo disabled and enabled, pmenzel approved, waqar.ahmed empowered and defrocked, mferreiro renamed and back, RuslanSemchenko's profile fields edited twice), and `seed-shared-tail-2.py` adds users who can't be reached.

| Reason (requests left to PHP) | before | after |
|---|---|---|
| nginx sends it to PHP (AnyOwner and NoOwner datasources 96, browse dialogs of the people datasources 48 → 40, settings lists 20, the panels nginx doesn't route 56) | 228 | 220 |
| a workflow request (settings panels) | 60 | 60 |
| people search posts which aren't form posts, `createdStart`, the relevance order, the logs' advanced search | 13 | 13 |
| total, unseeded (URLs) | 301 (166) | 293 (164) |
| seeded, after `seed-people-tail-3.py` and `seed-shared-tail-2.py` (the "before" counted with the Manage page already ported: "feed stories Rust can't load" on four profiles 16; at `rust-port` the seeded users' Manage pages fell back too, "a user with transactions") | 317 | 293 |

Ported:

1. **The Manage page's timeline** (`/people/manage/<id>/`, `people_profile::manage()`, Phabricator style): the user's transactions (`user_transaction`, `TransactionTable::User`) through the shared `PieceTimeline` of rule pages, titled as `PhabricatorUserTransaction`'s modular types title them: approved/rejected, disabled/enabled, empowered/defrocked, test notifications, renames (old and new usernames escaped in `phui-timeline-value` spans) and the profile's custom fields (real name, title, icon, blurb: "updated this object."). Other transactions ("a user transaction not ported"), values which aren't strings and the fields configured by `user.fields` or `user.custom-field-definitions` ("configured user fields") stay PHP's.
2. **Feed stories about the profile's fields** (`/feed/`, profiles, story pages, the modern listing, `feed.query`'s text): `feed-tail-3` (merged) brought renames, promotions and demotions; this branch adds `core:customfield` stories of the four profile fields ("<author> updated <user>."), other custom fields stay PHP's (`FeedVisibility::Unknown`). Test notifications are hidden from feed as `wip/feed-tail-3` hides them.
3. **The "Browse Users" dialog** (`/typeahead/browse/PhabricatorPeopleDatasource/`, `datasource/browse.rs`, nginx routes it): the dialog user tokenizers open (a revision's author, project members, Herald's user fields, custom policies' users) as PHP's workflow request answers it, the results its search box loads (`format=html`: handles' subtitles, administrators' stars, closed users, `exclude`d users' buttons disabled) and the token a selection sends back (`select`), byte for byte with the metadata block. PHP keeps the other datasources' dialogs, later pages (`offset`) and more than a page of results (its "More Results" link), typeahead functions, `parameters`, non-Ajax requests (the dialog as a page), Quicksand, and what the class endpoint already left to PHP (users who are away, names PHP might lowercase differently).

What stays PHP's, and why: the AnyOwner and NoOwner datasources (no page sends them on Mozilla's install) and the other browse dialogs (functions and composites browse their own way); settings panels as workflow requests (no page sends them), the notifications and conpherence panels (404 on this install), `search` (not in the menu), external accounts, passwords and VCS passwords (authentication, by rule); dates and the relevance order in people searches and the logs' advanced search (shared search code); test notifications and configured custom fields in timelines; every admin action.

Sites (`fallback-sites.py`): 3,785 → 3,798 (People 361 → 363: "a user transaction not ported", "an unusual user transaction" and "configured user fields" replace "a user with transactions"; Search 11 new in `datasource/browse.rs`, all narrow: other datasources, pages past the first, functions, unusual selections and parameters).

Evidence: `parity/ajax/people-browse.json` (new, 14 scenarios: the dialog, results for prefixes, a real name, an administrator, exclusions, nobody, every user, two selections; later pages, a function and the project dialog left to PHP) 11 / 3 / 0 as alice and as admin; page-compare's new `people-tail-3` list (the six Manage pages, six profiles, `/feed/`, `/feed/query/all/`) after `seed-people-tail-3.py`, every page the same as alice and admin; tests `styles.rs` (the Manage page's titles, escaping, a transaction not ported), `feed.rs` `user_stories`, `typeahead.rs` `browse`. Full `parity-all.sh` on two fresh copies: writes 1748 / 58 / 0, web-writes 2774 / 128 / 0.

## Files' tail 3: JsonLint's messages, name searches, files with transforms (`wip/files-tail-3`)

From `rust-port` bac1c1b319 (`fabrique-20261226.6`), merged with e7aaa82013. `fallback-sweep.py --files` on fresh copies of `cebu-20261216.sql` (alice, admin, emilio, valentin; the same 11,689 requests before and after), and the default mode with `--file-ajax` (24,956 requests) tallied with `fallback-tally.py --area Files`:

| Reason (requests left to PHP, `--files`) | before (fab70, `rust-port`) | after (fresh fab72, release build of d6479a6179) |
|---|---|---|
| a transform not made yet (thumbnails: GD) | 1,416 | 1,416 |
| JSON documents PHP formats with a message (JsonLint) | 144 | 0 |
| files visible through their objects (detach dialogs of files seen through repositories) | 28 | 28 |
| saved query parameters not ported (`?name=`, `?createdStart=7 days ago`) | 8 | 4 (dates only) |
| empty raw diffs (PHP answers 500) | 2 | 2 |
| total | 1,598 of 11,689 | 1,450 of 11,689 |

| Viewer | Rust before | PHP before | Rust after | PHP after |
|---|---|---|---|---|
| alice | 2,796 | 439 | 2,871 | 364 |
| admin | 2,781 | 413 | 2,832 | 362 |
| emilio | 2,257 | 373 | 2,268 | 362 |
| valentin | 2,257 | 373 | 2,268 | 362 |

The default mode: 136 → 108 requests left to PHP (the 28 JSON documents Diffusion's file pages ask with `?as=json`). The Files tally over both censuses: 208 → 32 requests (JSON messages 172 → 0, `?name=` 4 → 0; detach dialogs 28 and dates 4 remain). The worker side isn't in the census: `FileDeletionWorker` and `files.ttl` left every file with a thumbnail to PHP, which on a real install is most deleted images.

Ported:

1. **The JSON engine's messages** (`files/jsonlint.rs`, `files/engines.rs`): `PhutilJSONParser`, Arcanist's JsonLint parser (its LALR table taken from PHP by reflection, in PHP's key order, which is the order of the expected tokens in messages) and lexer (its 14 PCRE rules through `pcre2`, `yylloc`, the falsy `done` check on `"0"`, past and upcoming input), the "Invalid string" and trailing comma hints, duplicate keys with `isset()` semantics, the BOM check, `html_entity_decode()` of `\u` escapes, and the engine's own message when `json_decode()` refuses what JsonLint read (NUL keys, lone surrogates, `[]`). On file pages, standalone and Ajax documents and Diffusion. `isProbablyJSON()` now reads what JsonLint reads after `json_decode()` refused it (lone surrogates: the JSON and Jupyter views offered as PHP's). Checked against `tests/oracle/jsonlint.php`: 673 texts (73 written, 600 made up from a seeded generator) run through PHP 8.4's engine logic; Rust gives each message byte for byte, or leaves the text to PHP (2: numbers beyond a float).
2. **File name searches** (`apps/files/src/search.rs`): `withNameNgrams()` as `PhabricatorSearchNgramEngine`: every substring ngram of the trimmed value in `file_filename_ngrams`, each word of `tokenizeNgramString()` with `LIKE`; in `file.search`, the list's query strings and saved queries.
3. **Files with transforms in `FileDeletionWorker` and `files.ttl`** (`bins/phab-worker/src/destruction.rs`): `PhabricatorFile::delete()`: each thumbnail (`withTransforms()`: rows naming files which exist) deleted with the row marking it and its data when unused, without destruction log or extensions; the rows marking the file as a transform; then the file as before. The worker treats a transform whose original doesn't load as missing (`PhabricatorFileQuery::loadPage()`, PHP's "does not exist"); the collector loads rows directly, as PHP's `loadAllWhere()`.

What stays PHP's, and why: thumbnails not made yet (GD's bytes; made once by PHP, then Rust redirects), CDN and alternate-domain data (routing: no session cookie there, by design), `/file/imageproxy/` (outbound fetches) and `/file/compose/` (GD), invalid JSON documents over 64 KiB (the review: JsonLint runs on the request's task; it is linear since), with numbers beyond a float or nested deeper than serde reads, names with more than 16 ngrams (PHP joins 16 chosen at random), relative dates in searches (`strtotime()`), detach dialogs of files seen through repositories, empty raw diffs (PHP's 500), thumbnails of thumbnails, files marked as several files' transforms and builtin transforms, storage engines other than MySQL and local disk (S3 is the user's decision).

Sites (`fallback-sites.py`): 3,785 → 3,790, Files 227 → 232: the new narrow guards (JSON limits and PCRE failures, more than 16 ngrams, the transforms' cases).

Evidence: `parity/web-writes/files-tail-3.json` (50 scenarios: 14 texts through the JSON engine's page, the file page and the Ajax document; `?name=` on the list; a search form post with a name) as admin: 50 same; `parity/writes/files-tail-3.json` (10 `file.search` name constraints): 9 same, 1 left to PHP; `parity/workers/FileDeletionWorker.json` (12): 10 same, 2 left to PHP (S3, a thumbnail's thumbnail); tests in `phab-web` (`json_messages_are_phps` over the oracle, `is_probably_json`), `apps/files/tests/search.rs` (`filters_and_pages`), `phab-worker/tests/file_deletion.rs` (`destroys_transforms_with_the_file`) and `garbage.rs`.

## Projects' tail 3: visitors' workflow clicks and BMO's refused policies (`wip/projects-tail-3`)

From `rust-port` e7aaa82013 (d5cf2a7cf6 merged before the checks), on fresh copies of the dump (38 projects, no subproject, milestone, space, custom field or workboard; Mozilla's fork removed workboards). `wip/projects-tail` and `wip/projects-tail-2` had left the project pages, the users' forms, dialogs and writes, the search forms' typeaheads and project Conduit reads clean; this pass looked at what was left in the census and at what logged-out visitors of the public install do with the project pages' action links.

Before (`fallback-sweep.py`, alice, admin, emilio and valentin on a fresh copy; `anonymous` on a fresh copy after `seed-public-install.sh`):

| Census | Requests | Fall back | Project reasons |
|---|---|---|---|
| project pages (`--only '/(project\|tag)/'`), before and after the writes of `--projects` | 1,288 | 0 | none (the profiles' feed stories are Rust's since `wip/feed-tail-2`) |
| `--projects` | 6,698 | 151 | the picture form 143, `project.edit`'s policies which exclude the actor 4, `project.query`'s offset 2, policies of new projects 2 |
| visitors: project pages | 322 | 0 | none |
| visitors: `--projects` | 923 | 465 | "logged out" 461: the dialogs' workflow posts 346 (join, leave, watch, unwatch, silence, archive, add members, the subproject warning, removals: a visitor's click on a project page's action link), the lock dialog 38 and its workflow 38, the menu configuration 76, the advanced search 1; "a next URI Rust can't write" 4 (the removal dialogs' `?phid=`) |

Ported:

1. **The "Login Required" dialog** (`login/start.rs`, `ajax_login_required()`): `PhabricatorAuthStartController::processAjaxRequest()`, what a logged-out visitor gets for an Ajax request on a page PHP shows only to users (`willBeginExecution()` delegates to the login controller, whatever the method) and for a workflow request whose controller raises a policy exception (`PhabricatorPolicyRequestExceptionHandler` hands it to the login controller): the dialog, its submit URI the request's path, and the page the request came from (`X-Phabricator-Via`, which every `JX.Request` sends) as the `next_uri` cookie, whatever the cookie's age (`$force`). Its "Log In" button posts the dialog back (`isDialogFormPost()`, the token checked): the redirect to the request's URI as Ajax JSON, whose page is the login page. `UsersOnly` now lets visitors' posts reach `require_login()` (the handler never runs for them), so this holds for every route Rust marks as shown only to users, the project forms and dialogs first; their form posts without Ajax stay PHP's (PHP's login page of a post). The lock dialog (`shouldAllowPublic()`, its capability refused to visitors) takes visitors' posts too, and gets the same dialog through `crate::error_pages::render`. Served whether Rust login is on or not: it makes no session and reads none.
2. **Delegated login pages' next URIs with query strings** (`request_uri()`): `getRequestURI()` written as PHP does for paths without characters to escape and query strings of `key=value` pairs without characters to escape (PHP parses and encodes them again with `rawurlencode()`): the removal dialogs' `?phid=PHID-USER-…` for visitors, as their login page's `next_uri` and the Log In redirect.
3. **`project.edit`'s policies which exclude the actor** (`edit.rs`, `check_policies()`): the validation errors of `validatePolicyTransaction()` ("You can not select this view policy, because you would no longer be able to view the object.", then the edit policy's, in `getTransactionTypes()`'s order), which PHP raises before it checks capabilities and writes nothing, when the edit changes only policies (BMO's sync gives a security group to administrators); members keep their view of a project whose new view policy excludes them otherwise. With other transactions (whose own errors PHP would add) it stays PHP's.

After (release build of the branch with d5cf2a7cf6 merged, fresh copies):

| Census | Requests | Fall back | Project reasons |
|---|---|---|---|
| project pages | 1,288 | 0 | none |
| `--projects` | 6,698 | 147 | the picture form 143, `project.query`'s offset 2, policies of new projects 2 |
| visitors: project pages | 322 | 0 | none |
| visitors: `--projects` | 923 | 77 | the menu configuration 76 ("logged out"), the advanced search 1 |

Sites in `fallback-sites.py`: 3,798 → 3,810 at the merge (Projects 128 → 128: "policies which exclude the actor" now only for edits of more than policies; the 12 new sites are the dialog's guards in `login/start.rs`).

What stays PHP's, and why: the picture form (`resources/builtin/projects/v3/` listed in `find`'s order, which depends on PHP's file system, and the builtin files and icon pictures it makes with GD); the creation of projects with policies (BMO's rare group creation: policies of a new object, which extend the defaults, validated against a project that doesn't exist yet); `project.query`'s offset (no client sends it; a policy-filtered offset); the visitors' menu configuration (only crawlers reach it: visitors are shown no "Edit Menu"; the profile menu engine's edit modes for a visitor); policies which exclude the actor in an edit which changes something else; the dialog's edge cases (restricted `code` parameter, visitors without a session cookie, invalid tokens of its post, Quicksand, request URIs Rust doesn't write as PHP does, form posts without Ajax: the login page of a post); subprojects, milestones, spaces, subtypes and custom fields (no real data).

Evidence: `parity/web-writes-public/projects-tail-3-anonymous.json` (38 scenarios on a public copy: every project dialog's workflow click on two projects, with and without the via header, from a page with a query string, a hidden and a missing project, the removal dialogs, the lock dialog, the Log In posts with and without a query string, the dialog posted without `__dialog__`, the login pages of the lock dialog and of a removal dialog with its query string: 33 same, 5 left to PHP: an invalid token, `code`, no session, a post without Ajax, a query string with a space), `parity/writes/projects-tail-3-alice.json` (9: 7 same, 2 left to PHP: an edit with a rename, one with a member), page-compare's `projects-tail-2-anonymous` (21 / 5 / 0 before, 26 / 0 / 0 after: the lock dialog and the removal dialogs with their query strings). The other public web-write corpora and visitors' page-compare lists are as before (no DIFFERENT). Tests: `anonymous.rs` `login_required_dialogs_of_visitors`, `login::start` `request_uris_rust_writes_as_php`, `project` `edit.rs` `refuses_policies_which_exclude_the_actor_like_php`.

Checks (release build of the branch, `rust-port` d5cf2a7cf6 merged): full `parity-all.sh` on two fresh copies (fab65, fab66): writes 1758 / 56 / 0 (1814), web-writes 2774 / 128 / 0 (2902), verdicts == scenarios; page-compare on a fresh fab67 alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, after `seed-herald-tail.py` `realdata` 518 / 31 / 4, `projects-tail-2` 13 / 0 / 0; on a fresh public copy anonymous 61 / 0 / 0, `realdata-anonymous` 786 / 12 / 5, `projects-tail-2-anonymous` 26 / 0 / 0, `logged-out-6-anonymous` 231 / 124 / 0, `search-tail-3-anonymous` 27 / 1 / 0, `system-tail-2-anonymous` 92 / 7 / 0 (every DIFFERENT is D9115's); every `web-writes-public` corpus without DIFFERENT; workspace tests 2254 / 0 (2254 announced), nginx routing 0 non-ok of 488, fmt and clippy clean.

After the review: policies sent unchanged are checked too (`validatePolicyTransaction()` checks every transaction of its type: a user who can't edit a project and sends its own edit policy gets the error); the project corpora on a fresh copy: writes 111 / 9 / 0, web-writes 131 / 1 / 0. `logged-out-6-anonymous` is 231 / 124 / 0 on a fresh public copy with `rust-port` d5cf2a7cf6's binary too, the same pages PHP's: the 237 / 118 / 0 of other runs comes from the copy's state, not this branch.

## Diffusion's tail 3: visitors' pages, login routes, Saved Queries, tags (`wip/diffusion-tail-3`)

From `rust-port` a53e56833a (942b48dea2 merged before the checks), on fresh copies of the dump, with `fallback-sweep.py --diffusion --file-ajax` as alice and admin, and as `anonymous` (an anonymous session) and `nobody` (no cookie) on a fresh public copy (`seed-public-install.sh`). Real use first: Lando and moz-phab only call `diffusion.repository.search` and `diffusion.looksoon` (Rust's since `wip/diffusion-tail`); bots read commit and file pages; logged-out visitors of the public install follow every link of the repository pages Rust already drew for them.

Before (users: 1,367 URLs, 2,645 requests, 544 fall back, alice 267, admin 277): Mercurial 243, R3's missing working copy 97, (not routed) datasources 48 (`DiffusionCommitDatasource`, a class Mozilla's fork doesn't have, `DiffusionTaggedRepositoriesFunctionDatasource`, `DiffusionRefDatasource`, which no PHP form uses: census artifacts), saved search queries 20 (Saved Queries pages, advanced searches), (not routed) a Diffusion page not ported 18, a Git failure PHP rethrows 14, browsing a tag 12, (not routed) repository form pages 12, a Git command which fails 12, commits of other repositories (Mercurial commits' edit form) 10, others 58. Visitors (720 URLs, 1,296 requests, 400 fall back, 200 each): "logged out" 278 (clone, compare, refs, lint, diff, a commit's branches and tags, the last modified columns' posts, and the controllers PHP shows only to users: path trees, URIs, repository, commit and identity edit forms, the picture form), (not routed) datasources 48, (not routed) logged out 16, browsing a tag 12, a Git failure PHP rethrows 14, others 32.

Ported:

1. **Visitors' Diffusion pages** (`diffusion/mod.rs`): clone, compare (the dialog and comparisons), refs, lint and the diff redirects for a logged-out visitor of a public install, whose controllers are public, through the same policy-checked `Context::load()` as users; a commit's branches and tags fragments; the last modified columns' Ajax posts (their CSRF token checked against the anonymous session, as PHP). `/diffusion/lint/` (the anonymous owner token PHP draws for a null PHID: "Unknown Object (????)") and `/diffusion/external/` for visitors too.
2. **PHP's login page on the users-only routes** (`users_only_route()`, `require_login_at()`): path trees, URI view, disable and edit routes (`getEditRoutePattern()`), `edit/activate|delete|update|publish/`, commit and identity edit forms, the picture form and the repository form (`/diffusion/edit/<id>/`, `/diffusion/edit/<id>/page/<key>/`): a visitor's `GET` gets the login page (or the "Login Required" dialog for Ajax) before the repository loads, only on paths PHP's routes match exactly with an identifier `/diffusion/` or `/source/` takes; other paths and private installs stay PHP's.
3. **Saved Queries pages** (`query/edit/`) of repositories, commits (with the "Commits" crumb of the engine's parents) and identities, with each engine's create action; **the commits' advanced search** (`/diffusion/commit/query/advanced/`): the form without results, saving the empty query from the request as PHP's `GET` does; builtin and named queries stay PHP's.
4. **Directories at a tag** (`browse_page.rs`, `buildPropertyView()`): the "Details" box in the main column (rendered before the footer, as PHP), the tag's name and an annotated tag's message in Diffusion's remarkup under "Tag Content"; messages with headers (the Diffusion engine's table of contents) or metadata stay PHP's.
5. **The census** (`fallback-sweep.py`): visitors with a session send their CSRF token with the Ajax posts, as browsers do (they sent none, which made every visitor's last modified post a fallback).

After (release build of the branch, fresh copies): users 1,367 URLs, 2,645 requests, 524 fall back (alice 257, admin 267): Mercurial 243, R3's working copy 97, (not routed) datasources 48, a Diffusion page not ported 18, Git failures PHP rethrows 14, saved search queries 12 (advanced searches of repositories and identities), repository form pages 12, Git commands which fail 12, Mercurial commits' edit form 10, others 58. Visitors 1,296 requests, 145 fall back (anonymous 65, nobody 80): (not routed) datasources 48, the last modified posts of `nobody` 15 (no session, no token: an invalid CSRF token), Git failures 14 and 12, a commit Git can't read 8, (not routed) repository form pages Rust answers but nginx doesn't route 12, the external redirect to commits of repositories visitors can't see 10, saved searches 6, the visitors' commit advanced search 2, others 18.

| Census | Requests | Fall back before | Fall back after |
|---|---|---|---|
| users (alice, admin) | 2,645 | 544 (278 URLs) | 524 (268 URLs) |
| visitors (anonymous, nobody) | 1,296 | 400 (200 URLs) | 145 (80 URLs) |

Sites in `fallback-sites.py`: 3,816 at the merged `rust-port` → 3,822 (Diffusion 484 → 488: "browsing a tag" gone; the advanced search's builtin and named queries, tag messages with headers, the Saved Queries pages' guards added).

What stays PHP's, and why:

- Mercurial (by rule): the commit edit form of Mercurial commits too, though it reads only the database.
- R3's missing working copy, Git failures PHP rethrows with its command line, Git commands which fail, commits Git can't read, unpublished and unimported commits: PHP's error pages quote its own commands and states.
- The advanced searches of repositories and identities and of named or builtin commit queries (each serializes the request's parameters in its own way), the visitors' commit advanced search (an anonymous saved query).
- The commit, ref and tagged repository typeaheads (census artifacts: one class doesn't exist in the fork, one no form uses).
- The repository form's other pages, `/diffusion/edit/` (creation), the synchronization log, lint pages of branches without lint (PHP fails).
- The external redirect to commits of repositories the viewer can't see (PHP's list of hidden matches).

Evidence: `parity/web-writes/diffusion-tail-3-alice.json` (8 scenarios: the advanced commit search saving the empty query, again, an edited saved query, an unknown key's 404, the three Saved Queries pages: 7 same, 1 left to PHP, the builtin query), `parity/web-writes-public/diffusion-tail-3-anonymous.json` (19 on a public copy: last modified posts, clone, compare, refs, a commit's branches and tags, the diff and external redirects, All Lint, six login pages, a hidden repository's clone: 18 same, 1 left to PHP, the post without a token); page-compare lists `diffusion-tail-3` (8 / 0 / 0 as alice and as admin) and `diffusion-tail-3-anonymous` (15 / 0 / 0 on a public copy); the census's tag directories as alice, admin and a visitor, same. Tests: `anonymous.rs` `diffusion_login_routes_of_visitors`, `styles.rs` (`all_lint_renders_in_both_styles` for visitors, `commit_lists_render_in_the_phabricator_style` with the Saved Queries and advanced search pages, the identity lists' Saved Queries, `repository_browse_pages_render_in_both_styles` at tags), `diffusion::route_tests::users_only_routes_as_php_matches_them`; each fails without its change.

Checks (release build of 345756431b, `rust-port` 942b48dea2 merged): `parity-all.sh` on two fresh copies (fab70, fab71): writes 1768 / 57 / 0 (1825), web-writes 2834 / 126 / 0 (2960, with the 8 new scenarios: 7 / 1 / 0), verdicts == scenarios. page-compare on a fresh fab72: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, `diffusion-tail-3` 8 / 0 / 0 as alice and as admin, after `seed-herald-tail.py` realdata 518 / 31 / 4, after `seed-diffusion-files.sh` diffusion-files 150 / 4 / 0 as alice and as admin (149 / 5 / 0 before: a tag's directory); on a fresh public fab70 `logged-out-6-anonymous` 238 / 117 / 0 (231 / 124 / 0 before: the visitors' clone, compare and tag pages); on a public fab73 anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5, `diffusion-tail-3-anonymous` 15 / 0 / 0, after `seed-diffusion-files.sh` diffusion-files as a visitor 135 / 19 / 0 (132 / 22 / 0 before); every DIFFERENT is D9115's. Every `web-writes-public` corpus without DIFFERENT (`diffusion-tail-2-anonymous` 6 / 1 / 0, 7 left to PHP before). Workspace tests with MySQL 2259 passed / 0 failed (2259 announced), nginx routing 488 ok / 0 other (exit 0), fmt and clippy clean.

## Logged-out visitors of public installs, seventh pass (`wip/logged-out-7`)

From `rust-port` 942b48dea2. Row #4 above. Census on fresh public copies of the dump (`seed-public-install.sh`), every `fallback-sweep.py` mode as the anonymous visitor (`--viewers anonymous --no-writes`, in the same order before and after; `--system` rerun on its own before, as its first run failed in `docker exec`).

Before (release build of 942b48dea2, fab65): 5,487 of 31,945 requests fell back. The large items: people 1,771 (1,717 "logged out": the administration dialogs and forms, edit profile, picture, settings panels), search 2,083 (1,855 "the policies of objects the viewer can't see": file policy dialogs, 1,673 of them the workflow requests of files seen through a diff), differential 421 (134 revision edit and update forms, "logged out"), Herald 135 (rule forms, "logged out"), dashboards 185 (project menus 76, home menu items), projects 77 (project menu configuration), Harbormaster 56, transactions 55 (edit engine pages), pages 56 (404s of objects which don't exist), and in page-compare's `logged-out-6-anonymous` 108 `/file/view/<missing id>/<engine>/` 404s.

Ported (Phabricator style, as PHP's anonymous viewer; the modern style stays PHP's):

1. **The login page and the "Login Required" dialog of the controllers PHP shows only to users** (`shouldAllowPublic()` false; checked controller by controller through the class hierarchy): `UsersOnly` on people's administration dialogs and forms (disable, disapprove, approve, empower, rename, delete, welcome, edit profile, picture), Herald's rule forms (new, create, edit), disable dialogs, test console and webhook forms, a project's and the favorites' menu items (configure, new, builtin, edit, hide, default, reorder, view), Harbormaster's plan forms (edit, create, disable, behavior, run), step forms (add, edit, delete) and build and buildable commands, edit engines' form pages (disable, defaults, sort, reorder, lock, subtype, create and edit forms), revision forms (edit, attach, update, create), diff creation, comment previews, subscriptions and mute, notification lists, menu and clear, settings panels, adjust and time zone. `willBeginExecution()` delegates before anything is loaded: a visitor's `GET` gets the login page (Rust login on), an Ajax or workflow request the dialog of `wip/projects-tail-3`, whether the object exists or not; form posts without Ajax and the modern style stay PHP's. The build page's commands (`HarbormasterBuildActionController`, under the public build route) call `require_login()` after the route's ID check.
2. **PHP's 404 of objects which don't exist** (`error_pages::ShownToVisitors`): revisions (`/D<id>`, `/D<id>/new/`), files (`/F<id>`, `/file/view/<id>/[<engine>/]`, `/file/info/<phid>/` in the Phabricator style), Herald rules (`/H<id>`), build plans and steps. Hidden objects keep their policy exception (the login page).
3. **nginx routes only the IDs PHP's routes match** (`[1-9][0-9]*`): `/D0`, `/D01/new/`, `/people/disable/0/`, `/project/view/0/`, `/project/01/item/configure/` and the other revision, people, project and project menu routes with such IDs go to PHP (its own 404), as before for users too.
4. **File policy dialogs** (`/policy/explain/PHID-FILE-…/`): the file pages' visibility (`visible_with_logs()`: policy, author, revisions, diffs, repositories, projects, build logs, thumbnails' originals) instead of revisions only, for users and visitors; a file a visitor can't see by that check is PHP's policy exception (the dialog, or the login page of a `GET`); a user's stays PHP's.

After (release build of the branch, fresh fab67): 1,320 requests fall back.

| Mode | Before | After |
|---|---|---|
| pages (6,191) | 56 | 21 |
| ajax (3,201) | 361 | 294 |
| search | 2,083 of 4,479 | 250 of 5,163 (the copy after the other modes; file dialogs 1,855 → 0, commits and repositories 22 remain) |
| diffusion (648) | 200 | 200 |
| differential (4,818) | 421 | 285 |
| harbormaster (92) | 56 | 23 |
| people (2,211) | 1,771 | 54 (nginx's datasources and panels) |
| projects (923) | 77 | 1 |
| transactions (496) | 55 | 20 |
| feed (798) | 13 | 9 |
| system | 74 of 4,836 | 74 of 4,879 |
| dashboards (192) | 185 | 87 |
| herald (3,060) | 135 | 2 |

Page-compare as a visitor (fresh public copies, same order): `logged-out-6-anonymous` 232 / 123 / 0 → 340 / 15 / 0, `people-tail` 5 / 8 / 0 → 13 / 0 / 0, `transactions-tail-2` 35 / 32 / 0 → 48 / 19 / 0; `anonymous` 61 / 0 / 0, `realdata-anonymous` 786 / 12 / 5, `diffusion-files` 132 / 22 / 0, `projects-tail-2-anonymous` 26 / 0 / 0, `search-tail-3-anonymous` 27 / 1 / 0, `system-tail-2-anonymous` 92 / 7 / 0, `system-tail-anonymous` 37 / 12 / 0 unchanged; every DIFFERENT is D9115's. New list `logged-out-7-anonymous` (29 pages: the 404s and login pages above).

What stays PHP's, and why: changeset Ajax of changesets a visitor can't see and revisions' comment previews (`/differential/preview/`), Differential's view state changes and query parameters (as for users); the home menu's items and editor (`PhabricatorHomeMenuItemController` is public: the profile menu engine's modes for a visitor) and portals; the policy dialogs of commits and repositories a visitor can't see, files attached to other objects; handles of other objects; Diffusion (`wip/diffusion-tail-3`); `/tag/<slug>` of a project which doesn't exist (Rust lowercases the slug where `normalizeProjectSlug()` does more, as for users) and `/p/<user>` of a user who doesn't exist (as for users); visitors without a session cookie and form posts without Ajax (the login page of a post); the modern style.

Evidence: `parity/web-writes-public/logged-out-7-anonymous.json` (57 scenarios on a public copy: the workflow requests of the converted routes, the notification panel, a comment preview, the Log In post, the no-session and non-Ajax posts, the login pages and 404s: 55 same, 2 left to PHP, 0 different). Tests: `anonymous.rs` `login_required_dialogs_of_users_only_pages` and `logged_out_visitors` (file dialogs), `styles.rs` `logged_out_visitors_get_404s_of_missing_objects_and_login_pages`; `test-nginx-routing.sh` checks the IDs PHP doesn't route.

Checks (release build of the branch): `parity-all.sh` on two fresh copies writes 1768 / 57 / 0, web-writes 2827 / 125 / 0, verdicts == scenarios; page-compare alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0 and the visitors' lists above; every `web-writes-public` corpus without DIFFERENT; workspace tests 2259 / 0 (2259 announced), nginx routing 494 ok / 0 non-ok, fmt and clippy clean. Details in RUST_PORT_STATUS.md.

## Differential's tail 5: changesets as browsers load them, visitors' Ajax, the full run's revision pages (`wip/differential-tail-5`)

From `rust-port` 08e1e29251 (`fabrique-20261226.9`), on fresh copies of the dump (`cebu-20261216.sql`), release builds. Census: `fallback-sweep.py --differential` and `--ajax` as the anonymous visitor (public copy, `seed-public-install.sh`) and as alice, admin, emilio and valentin, in the same order before and after.

Before (release build of 08e1e29251):

| Census | Requests | To PHP | Reasons |
|---|---|---|---|
| visitors `--ajax` | 3,201 | 294 | changesets the visitor can't see or which don't exist ("Ajax requests for changesets not found") 170; "logged out" 105 (`/differential/preview/` 67, D9124's changesets 38); Show Older of revisions the visitor can't see ("objects which don't load") 17; hovercards of revisions whose author isn't a user 2 |
| visitors `--differential` | 4,818 | 285 | view state changes 150 and query parameters 100 on `GET`s of changesets (census artefacts), `?reviewers=` 30, repository tokens 2, `/differential/query/advanced/`, `?order=created`, `?limit=10` |
| users `--ajax` | 12,429 | 32 | D9124's view options (the write before PHP's exception) |
| users `--differential` | 34,545 | 2,071 | the census's view state and forced encodings 1,880, `?reviewers=` 120, seeded diffs with a source control path 44, others 27 |

Two things the census didn't show:

- **Every changeset a browser loaded went to PHP.** `DiffChangeset.js` loads changesets with `JX.Workflow`, whose token goes in the `X-Phabricator-Csrf` header only (`behavior-refresh-csrf.js`); Rust read only `__csrf__` and fell back with "invalid CSRF tokens". The census sends `__csrf__` in the body, so it counted them as Rust's. Review Helper's feedback (`JX.Request`) had the same flaw.
- **Full runs sent D1, `D1?id=1` and D53 to PHP** (page-compare's `differential-tail-4` list: 19 / 4 / 0). Seeds run in the tag run's order on a fresh copy, with the reasons checked after each: `seed-wide-dashboards.php` mentions D1 in a text panel ("handles Rust can't render": the panel's handle); `seed-shared-tail.py` mentions it from D53, which neither alice nor admin can see (PHP hides that mention, `shouldHide()` with a policy-filtered handle); `seed-differential-tail-4.py` gives D53 a single user's view policy. D52 is PHP's by design (`seed-shared-tail.py`'s hashtag and link to a user in a comment, remarkup `wip/shared-tail` leaves to PHP).

Ported:

1. **The CSRF token from the header** (`workflow::csrf_token()`, `validateCSRF()`'s order: `__csrf__`, then `X-Phabricator-Csrf`) for changeset loads and view options (`changeset_view.rs`) and Review Helper's feedback (`review_helper.rs`). PHP checks no token on `/differential/changeset/`; Rust still wants a valid one, since the same request may save view state.
2. **PHP's 404 of changesets** (`changeset_view.rs`): both changesets of `ref=<id>/<vs>` loaded first, the first's then the second's 404, Ajax or not (the page in the request's metadata block), for users and visitors; no `ref`, the 404 too.
3. **Visitors' Ajax errors** (`error_pages.rs`): for handlers marked `ShownToVisitors`, a visitor's Ajax post gets the 404 page, and the unhandled exception a page raised (D9124's `TypeError`: its Ajax error, or its dialog in a workflow), as users get them.
4. **Show Older** (`timeline_ajax.rs`): a revision which doesn't exist is the 404, one the viewer can't see the policy exception (`visible_or_rejected()`: "You Shall Not Pass", or a visitor's "Login Required" dialog), as `PhabricatorObjectQuery->executeOne()`.
5. **`/differential/preview/`** is for users only (`UsersOnly`): a visitor gets the "Login Required" dialog.
6. **Timeline mentions** (`revision_view/timeline.rs`, `mod.rs`): mentions by dashboard panels ("W<id> <name>", `/W<id>`, closed when archived), and the mentions PHP hides because their first object added is policy filtered (revisions and panels the viewer can't see).
7. **A single user's view policy** in the revision header (`TYPE_USER`: "username (Real Name)", `fa-user`).
8. **Changeset ranges without rows** render nothing, as `wrapChangeInTable()` (found by the corpus: Rust drew an empty table).

After (release build of the branch, fresh copies, same order): visitors `--ajax` 294 → 2 (the two hovercards); visitors `--differential` 285 → 285 (the census's `GET`s of changeset options, `?reviewers=`, unchanged); users `--ajax` 32 → 32 (D9124's view options); users `--differential` 2,071 → 2,069 (the 2 gone were the census's own concurrent writes). Page-compare's `differential-tail-4` list in the full run's order (fab67, every seed of the tag run): D1, `D1?id=1` and D53 now Rust's and the same as PHP's, as alice and admin.

What stays PHP's, and why: `?reviewers=<username>`, `?order=created`, `?limit=`; the census's `GET`s of changeset options (no page links them); D9124's view options (PHP saves the view state, then fails); hovercards of revisions whose author isn't a user; D52's remarkup (hashtags PHP normalizes, links to users); mentions by objects of other types and by objects which don't exist; single-user policies of users who don't exist; visitors without a session cookie (the preview's "Login Required" dialog).

Evidence: `parity/web-writes-public/differential-tail-5-anonymous.json` (21 scenarios on a public copy: header-only loads, hidden and missing changesets with and without view options, D9124 in and out of workflows, Show Older, previews: 20 same, 1 left to PHP, 0 different), `parity/web-writes/differential-tail-5-alice.json` (16 scenarios: missing changesets, Show Older of D51 and of a missing revision, header-only loads of changesets, comparisons and ranges, view options saved: 16 same). Tests: `changeset_pages.rs` (`ranges_without_rows_render_nothing`, missing changesets, header tokens), `review_helper.rs` (header token), `styles.rs` (`the_revision_page_shows_mentions_by_panels_and_hides_filtered_ones`, `the_revision_page_renders_single_user_policies`, visitors' changeset 404s, D9124, Show Older and preview in `logged_out_visitors_get_phps_404s_and_lists`).

Sites in `fallback-sites.py`: Differential 907 → 904.

**Checks** (release build of the branch, `rust-port` 08e1e29251 unchanged): full `parity-all.sh` on two fresh copies (fab65, fab66): writes 1768 / 57 / 0 (1825), web-writes 2850 / 126 / 0 (2976; the 16 new scenarios all same), verdicts == scenarios. Page-compare on a fresh fab67, in the tag run's seed order: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, after `seed-herald-tail.py` realdata 517 / 32 / 4 as alice (the extra one is `/settings/`, alice's redirect, which page-compare counts as PHP's; the tag run's list was admin's, 518 / 31 / 4), differential-tail-3 17 / 1 / 0 and, after every seed of the full run, differential-tail-4 22 / 1 / 0 as alice and admin (19 / 4 / 0 at the tag; `/D52` is PHP's by design); on a fresh public fab68 (session `none`): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5, logged-out-6-anonymous 346 / 9 / 0, logged-out-7-anonymous 29 / 0 / 0; every DIFFERENT is D9115's. Every `web-writes-public` corpus without DIFFERENT (differential-tail-5 20 / 1, diffusion-tail-2 6 / 1, diffusion-tail-3 18 / 1, logged-out-7 55 / 2, projects-tail-3 33 / 5, raw-files 12 / 1, search-queries 7 / 2, search-tail-3 65 / 8, search-tail 21 / 0, system-tail 31 / 0, transactions-tail 16 / 0). Workspace tests with MySQL 2264 passed / 0 failed (2264 announced), nginx routing 499 ok / 0 non-ok, fmt and clippy clean.

## System's tail 3: system pages, search and the common leftovers, third pass (`wip/system-tail-3`)

From `rust-port` 08e1e29251 (`fabrique-20261226.9`, unmoved at the checks). Census on fresh copies with `fallback-sweep.py --system`, `--dashboards` and `--search` (alice and admin on a private copy; a visitor without cookie on a copy made public by `seed-public-install.sh`), after the page lists that have PHP draw the typeahead help once (otherwise its cold cache counts as "one-off markup PHP hasn't cached", 66 / 33, as in `wip/system-tail-2`). "Before" is the release build of `rust-port`, "after" the branch's.

| Sweep | Requests | PHP before | PHP after |
|---|---|---|---|
| `--system`, users | 4,757 | 53 | 53 |
| `--system`, visitor | 2,387 | 41 | 41 |
| `--dashboards`, users | 384 | 0 | 0 |
| `--dashboards`, visitor | 192 | 87 | 55 |
| `--search`, users | 5,589 | 412 | 38 |
| `--search`, visitor | 2,670 | 250 | 63 |

Before, users, `--search`: handles of other objects 236 (files 80, diffs 80, Herald rules 54, commits 16, repositories 6), diff policy dialogs 160 (pages and workflow requests), handles of hidden objects 6, the admin-only user log type datasource 5, D-paritysecure's policy 3, RIDT hovercards 2. Visitor: handles of other objects 118, diff policies 80, hidden handles 24, policies of hidden commits and repositories 22, revision cards with odd reviewers 4, the logged-out repository push policy 2. Visitor, `--dashboards`: "logged out" everywhere: the panel and portal lists and the console, `/dashboard/edit/` and `/dashboard/panel/edit/` (PHP's login page), `/home/menu/view/1-20/` (PHP 200), the menu forms (PHP 404, 500, 302). The page lists also had the full run's "remarkup Rust can't render like PHP" on `/feed/`, `/notification/` and `/p/admin/` (seed-shared-tail.py's D52 comment) and "feed stories Rust can't render" (seed-projects-tail.py's project stories).

Ported:

1. **Remarkup**: hashtags PHP's slug normalization would rewrite (`#build__reviewers`, `#build_reviewers_`) are text unless a project has the slug as written, lowercased (`loadNamedObjects()`: `#Old__Style` is a tag for `old__style`); links to profiles (`https://<install>/@alice`) render as the user's handle tag (`PhabricatorSelfHyperlinkEngineExtension`: shade, blue, the profile icon of `PhabricatorPeopleIconSet`, a mailing list's envelope). Non-ASCII hashtags and unknown icons stay PHP's. This was the full run's remarkup fallback on every feed.
2. **Project feed titles**: statuses ("archived", "activated"), membership locks, hashtags ("changed hashtags for", "added a hashtag to", "removed hashtags from", with PHP's plural forms) and images (set, removed, updated).
3. **Visitors' dashboard lists**: the panel and portal lists (builtin queries; "Authored", which PHP lists only for users, left out and its page PHP's 404), the dashboard console and the home menu's items, in the Phabricator style, with the visitor as viewer; the portals' "Create Portal" crumb is PHP's `/portal/edit/nocreate/` workflow. The dashboard, panel and portal forms and archive dialogs give PHP's login page (`UsersOnly`). A home menu label viewed alone is now selected, as PHP selects it (`/home/menu/view/2/`, `18/`: Rust drew it unselected, for users too).
4. **Handles of files, diffs and Herald rules** (`/search/handle/PHID-FILE|DIFF|HRUL-.../`), as the viewer sees them; nginx routes them.
5. **Diff policy dialogs** (`/policy/explain/PHID-DIFF-.../view/`, pages and workflow requests, users and visitors): a revision's diff has the most open policy, the revision's "Can View" as extended section and "This diff is attached to a revision, and inherits its policies."; a diff without a revision has its own policy and "The author of a diff can see it."; hidden diffs (PHP's policy exception) and diffs in a repository without a revision stay PHP's; nginx routes them.

After: users, `--search` 38: handles of commits 16 and repositories 6 (Diffusion's), the user log type datasource 5, hidden revisions and projects 6, RIDT hovercards 2, D-paritysecure's policy 3. Visitor, `--search` 63: hidden revisions and projects 24, commit and repository handles 11, policies of commits and repositories they can't see 22 (PHP's login page through its exception), revision cards with odd reviewers 4, the logged-out repository policy 2. Visitor, `--dashboards` 55: the home menu's configuration and item forms, which PHP answers with a 404, a 500 or a redirect.

What stays PHP's, and why: `--system` is unchanged: jumps (`r <name>` searches repositories with the Ferret engine, commit hashes, PHIDs), daemon statuses PHP rewrites, compiler errors, mail to projects or lists and mail naming objects Rust doesn't link, the test datasource (PHP fails), Search's application panel, the file domain's robots.txt and favicon on private installs, documentation pages PHP fails for visitors; the home menu's forms for visitors (PHP's 404, 500 and redirects); commit and repository handles (Diffusion's); handles and policies of hidden objects (PHP's exception pages); a file which doesn't exist on the handle page (PHP's unknown handle); the user log type datasource (administrators only); saved queries and their parameters (Saved Queries pages, `?query=`, `?subscribers=`, `?order=relevance`), which save rows.

Checks (release build of the branch): full `parity-all.sh` on two fresh copies: writes 1770 / 55 / 0 (1825), web-writes 2834 / 126 / 0 (2960), verdicts == scenarios; page-compare on a fresh copy: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, after `seed-herald-tail.py` realdata 518 / 31 / 4, system-tail-3 19 / 8 / 0 (admin) and 24 / 3 / 0 (alice); public copy: anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5, system-tail-3-anonymous 54 / 8 / 0; every DIFFERENT is D9115's; the other lists as in `RUST_PORT_STATUS.md`. Workspace tests 2265 / 2265.

## Diffusion's tail 4: handles and policies of commits and repositories, advanced searches, empty Conduit values (`wip/diffusion-tail-4`)

From `rust-port` d5a387504d (`fabrique-20261226.10`). Census on fresh copies of `cebu-20261216.sql`, in this order: on a private copy `fallback-sweep.py --search` then `--diffusion --file-ajax` as alice and admin; on a copy made public by `seed-public-install.sh`, `--search` as `nobody` (no cookie) then `--diffusion --file-ajax` as `anonymous` and `nobody`. "Before" is the release build of the tag, "after" the branch's, each on its own fresh copies. `wip/system-tail-3` left the Diffusion objects of `--search` to this branch: users sent 22 commit and repository handle requests to PHP, the visitor 11, plus 22 policy dialogs of commits and repositories it can't see and 2 of `diffusion.push`.

| Census | Requests | PHP before | PHP after |
|---|---|---|---|
| `--search`, users (alice, admin) | 5,589 | 38 | 16 |
| `--search`, visitor (`nobody`) | 2,670 | 125 | 101 |
| `--diffusion --file-ajax`, users | 2,645 | 524 | 500 |
| `--diffusion --file-ajax`, visitors (`anonymous`, `nobody`) | 1,296 | 145 | 133 |

Before, `--search`: users' handles of commits 16 and repositories 6 ("handles of other objects"); the visitor's handles 11, policies of hidden commits and repositories 22 (pages and workflow requests), `diffusion.push` of R2 2 ("logged out": PHP's 404 page). The visitor's other reasons (a visitor without a session 62, hidden revisions and projects 24, revision cards 4) aren't Diffusion's. `--diffusion` as in `wip/diffusion-tail-3`'s after (users 524: Mercurial 243, R3's working copy 97, the census's datasources 48, pages not ported 18, Git failures 14 and 12, repository form pages 12, saved searches 12, Mercurial commits' edit form 10, a commit Git can't read 8, Conduit calls with empty values 18, ...; visitors 145).

Ported:

1. **Handles of commits and repositories** (`/search/handle/PHID-CMIT|REPO-.../`, `system/search.rs`): the handle `PhabricatorRepositoryCommitPHIDType` and `PhabricatorRepositoryRepositoryPHIDType` load (the commit's name with an unreachable commit's rewrite hint, closed; `R<id> <name>`, closed unless active), the Diffusion icon, a blue tag, for users and visitors. Hidden ones get the handle PHP's handle query loads without the object: "Restricted Diffusion Commit" / "Restricted Repository" (`setPolicyFiltered()`: the lock icon, the disabled tag, a `span` link with a grey lock rendered before the dialog), missing ones "Unknown Object (...)" (the type's icon, a plain `span`), "Done" to `/`. PHP draws these for anyone (its own oracle, unchanged). A viewer who can't use Diffusion and the modern style stay PHP's. nginx routes `CMIT` and `REPO`.
2. **Policy dialogs of hidden commits and repositories for visitors** (`system/policy.rs`): `executeOne()`'s policy exception, before the capability is read: PHP's login page of a `GET`, the "Login Required" dialog of a workflow request. Users' exceptions and installs with Spaces (where the repository query may find nothing: a 404) stay PHP's. Missing commits and repositories and capabilities they don't have (`diffusion.push`: repositories have view and edit only) are PHP's 404 page, which the public controller shows visitors as users (`ShownToVisitors`).
3. **Repository form pages** (`/diffusion/edit/<id>/page/<key>/`): nginx routes every key to Rust; visitors get PHP's login page from Rust (`require_login_at()`), users' Policies, Symbols and Extensions pages 421 and are replayed against PHP with the body.
4. **Advanced searches of repositories and identities** (`/diffusion/query/advanced/`, `/diffusion/identity/query/advanced/`, users): the form alone (no results, "Search" alone) of the empty query PHP builds from a request without parameters and saves (`saveQuery()` on a `GET`; keys `rDRa0Sb8AFen` and `GTc07d.4YXoK`, a repeated search keeps its row), or of a saved query with exactly those parameters; PHP's 404 page of a key no query has (`?query=authored`). Builtin and named queries (titled with their names), other saved queries, other parameters, Spaces and visitors stay PHP's.
5. **Conduit's empty values**: `diffusion.getlintmessages` reads `files` only for a branch with lint (PHP answers `[]` before reading it, `files` empty or missing; with lint, `qsprintf()` refuses an empty list: PHP's); an empty repository identifier (`callsign: ""`) is a short name no repository has (`withIdentifiers()`): `ERR_NOT_FOUND` of `diffusion.getrecentcommitsbypath`.

After: `--search` users 16 (hidden revisions and projects 6, the user log type datasource 5, D-paritysecure's policy 3, RIDT hovercards 2: none Diffusion's); visitor 101 (a visitor without a session 73: the 11 workflow requests of hidden commits and repositories now give it too, PHP making the anonymous session before its login dialog; hidden revisions and projects 24; revision cards 4). With an anonymous session (checked on the branch's copies), the visitor's Diffusion requests of `--search` all stay Rust's. `--diffusion` users 500: Mercurial 243, R3's working copy 97, datasources 48, pages not ported 18 (`/diffusion/edit/`, its forms, `synclog/`, `symbol/`), Git failures PHP rethrows 14, Git commands which fail 12, repository form pages 12 (now routed, still PHP's form), Mercurial commits' edit form 10, a commit Git can't read 8, `internal.commit.search`'s refs 8, others 30; visitors 133: datasources 48, `nobody`'s last modified posts without a token 15, Git failures 14 and 12, commits of hidden repositories (external) 10, a commit Git can't read 8, the visitors' advanced searches 6, others 20.

What stays PHP's, and why:

- Mercurial (by rule) and R3's missing working copy; Git failures PHP rethrows with its command line, Git commands which fail, commits Git can't read, unpublished and unimported commits (PHP's own error pages).
- The census's datasources (`DiffusionCommitDatasource` doesn't exist in the fork, no form uses `DiffusionRefDatasource`, `DiffusionTaggedRepositoriesFunctionDatasource` is a component of the repository function datasource): nobody requests them.
- Repository creation (`/diffusion/edit/`, its forms), the sync log and symbol pages (Mozilla's repositories are observed, not hosted), the repository form's Policies, Symbols and Extensions pages for users (the Rust editor doesn't write their fields).
- Users' policy exceptions of hidden commits and repositories; handles and policies on installs with Spaces; advanced searches of builtin, named and other saved queries and the visitors' (an anonymous saved query); `diffusion.lastmodifiedquery` without paths (PHP's `TypeError` page or `%Ls` exception).

Evidence: page-compare lists `diffusion-tail-4` (40 pages: every repository and commit handle of the dump and missing ones, their policy dialogs and `diffusion.push`, the advanced searches) and `diffusion-tail-4-anonymous` (37 pages on a public copy: the same objects as a visitor, the repository form pages), all same on the branch's copies. Tests: `styles.rs` `handles_of_commits_and_repositories_render_in_the_phabricator_style`, `visitors_get_the_policies_and_handles_of_commits_and_repositories`, `the_repository_advanced_search_renders_in_the_phabricator_style`; `anonymous.rs` `commits_and_repositories_of_visitors`; `diffusion/search.rs` and `identity_search.rs` `the_empty_query_has_phps_key`; `git_queries.rs` (lint messages without lint, the empty callsign); nginx routing checks (handles of commits and repositories, the Policies and Symbols pages); each fails without its change.

## CSRF tokens of header-only requests, the rest of the handlers (`wip/csrf-tail`)

From `rust-port` d5a387504d (`fabrique-20261226.10`), on fresh copies of the dump (`cebu-20261216.sql`), release builds. `wip/differential-tail-5` found that `JX.Workflow` and `JX.Request` send the CSRF token in the `X-Phabricator-Csrf` header only (`behavior-refresh-csrf.js` adds it to every Ajax request; only forms rendered by `phabricator_form()` carry `__csrf__` too), and fixed changesets, view options and Review Helper. About twenty other handlers still read `__csrf__` alone, or had their own copy of the header rule. The census can't show these fallbacks: `fallback-sweep.py` sends the token in the body.

Each handler was checked against the JavaScript which calls it in PHP (`webroot/rsrc/js`):

| Handler | Who sends it in PHP | Token in the body? | Before (header only, straight to Rust) |
|---|---|---|---|
| `/settings/adjust/` | `PHUIXFormationColumnView` (file tree visibility and width), `behavior-detect-timezone`, `behavior-search-typeahead` (scope): `JX.Request` | no | 421 "adjustments which aren't Ajax calls" |
| `/harbormaster/log/render/<id>/` | `behavior-harbormaster-log`: `JX.Request` | no | 421 "invalid CSRF tokens" |
| `/notification/clear/` (`GET`) | the panel's "Mark All Read" is a workflow link (a post, already Rust's); a `GET` with the header is `hasCSRF()` | no | 200: the dialog, where PHP clears |
| `/flag/delete/<id>/` (`GET`) | the curtain's workflow link (a post, already Rust's) | no | 200: Rust's dialog, where PHP deletes |
| `/services/{encoding,highlight,viewas}/`, `/policy/edit/` (project selection, custom policies), `/daemon/bulk/monitor/`, `/file/upload/` (dialog and multipart form), `/spaces/` forms, settings panels | dialogs and forms rendered by `phabricator_form()` | yes (and the header) | 421 "an invalid CSRF token" for a header-only post, which PHP accepts |
| `/search/order/`, `/dashboard/adjust/`, icon sets, login forms, Diffusion's `lastmodified/` | `JX.Request` / forms | varies | already read the header, each with its own copy (`/dashboard/adjust/` without `empty()`, icon sets and saved query orders without `"0"`) |
| `/rust-ui/preview`, `/D<id>/action` | Rust's own `phab.js` | always | not PHP endpoints: left as they are |

Ported:

1. **One reader of the token** (`workflow::csrf_token()`, and `csrf_token_of()` for multipart forms and repository requests): `__csrf__` from the post, else the query (`getStr()`), the header only when that is empty as `empty()` reads it (`""`, `"0"`), exactly `validateCSRF()`. Every handler which checks a token goes through it; the copies are gone. Nothing PHP checks is loosened: `__form__`, `__ajax__`, `__dialog__` and form-post requirements stay where they were.
2. **`/settings/adjust/`**: real browsers' calls are Rust's; the file tree's settings (`nav-collapsed`, `filetree.width`, `PhabricatorInternalSetting`s, stored as posted) are now in Rust's editor, so toggling or resizing the file tree of a revision is Rust's end to end. The search scope (a select whose options are the main menu's scopes) stays PHP's.
3. **`/harbormaster/log/render/`**: the log view's fragments as browsers load them.
4. **`/notification/clear/`** decides as PHP: `hasCSRF()` with the header too; a valid token is PHP's clear (fallback), an invalid one gets the dialog (it went to PHP). **`/flag/delete/`**: a token in the header, as one in the field, leaves the link to PHP.
5. **Show Older** (Transactions' controller, `require_application(DIFFERENTIAL)` before): only the Spaces roadblock of `willBeginExecution()` applies (Transactions can't be uninstalled); a viewer who can't use Differential gets PHP's 404, since `PhabricatorPHIDType::loadObjects()` filters the revision query of an application the viewer can't use (`executeOne()` finds nothing). Before: the application's policy exception.
6. **`?reviewers=<username>`** on revision lists: PHP's reviewers field (`PhabricatorSearchDatasourceField`) keeps the text as given, and no component of `DifferentialReviewerFunctionDatasource` evaluates it (no `evaluateValues()`): PHP saves the query, shows an "Unknown Object (????)" token and finds no revision. Rust does the same; PHIDs of other types (packages) and functions (`none()`, `blocking()`) stay PHP's. A status name in the reviewers field is now an unknown token there, not a status token.

After, the same header-only requests (`/tmp/claude-csrf-tail/probe.sh`, straight to Rust through the copy's proxy): `/settings/adjust/` 200 for the file tree and time zone keys (search scope: "settings Rust doesn't know"); `/harbormaster/log/render/1/` 200; `/services/encoding/` 200; `GET /notification/clear/` with a valid header 421 "clearing from a link", with an invalid one the dialog; without any token every one of them is still refused as before.

What stays PHP's, and why: the search scope setting (options from the main menu's scopes); `GET` clears and flag deletions from a link with a token (PHP writes on a `GET`; Rust doesn't); reviewers' packages and functions; logged-out visitors' Harbormaster logs; login, MFA, OAuth and one-time tokens (unchanged: the login forms only share the token reader).

Evidence: `parity/web-writes/csrf-tail-alice.json` (14 scenarios: header-only settings adjustments, log fragments, chooser posts, Mark All Read and flag links with and without a valid header, `?reviewers=`: 11 same, 3 left to PHP, 0 different), `parity/web-writes-public/csrf-tail-anonymous.json` (5 scenarios on a public copy: header-only chooser posts, a visitor's settings adjustment, a log fragment, `?reviewers=`: 4 same, 1 left to PHP). Tests: `settings_menus.rs` (`adjustments_read_the_token_of_the_header`), `harbormaster.rs` (header-only log posts), `notification_panel.rs` (`hasCSRF()` with the header), `mail_pages.rs` (flag links with a header token), `styles.rs` (Show Older without Differential, `?reviewers=alice` for a visitor), `workflow.rs` and `revision_queries.rs` unit tests; each fails without its fix.

**Checks**: release build of the branch (`c1f85f6328`), `rust-port` d5a387504d unchanged: full `parity-all.sh` on two fresh copies (fab65, fab66): writes 1770 / 55 / 0 (1825), web-writes 2861 / 129 / 0 (2990; the 14 new scenarios 11 / 3 / 0, the others as at the tag), verdicts == scenarios. Page-compare on a fresh fab67: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0 (as at the tag; every DIFFERENT is D9115's). `web-writes-public/csrf-tail-anonymous` on a public copy 4 / 1 / 0. Workspace tests with MySQL 2271 passed / 0 failed (2268 at the tag, 3 new), nginx routing 503 ok / 0 non-ok (no route changed), `cargo +nightly fmt --check` and clippy `--workspace --all-targets -D warnings` clean.

## Differential's tail 6: view options as links, orders and parameters of revision lists, restricted handles (`wip/differential-tail-6`)

From `rust-port` 13c09ae1b0 (`fabrique-20261226.11`), on fresh copies of the dump (`cebu-20261216.sql`), release builds. Census: `fallback-sweep.py --ajax` then `--differential` as the anonymous visitor (public copy, `seed-public-install.sh`) and as alice, admin, emilio and valentin, in the same order before and after.

Before (release build of 13c09ae1b0):

| Census | Requests | To PHP | Reasons |
|---|---|---|---|
| visitors `--ajax` | 3,201 | 2 | hovercards of D9112 and D9125, whose reviewer project (`webrtc-reviewers`) visitors can't see (not authors which aren't users, as the last pass guessed) |
| visitors `--differential` | 4,818 | 255 | view state changes 150 and "query parameters" 100 on `GET`s of the standalone changeset (`?renderer=`, `?highlight=`, `?encoding=`, `?hidden=`, `?whitespace=`, `?large=`), tokens of repositories the visitor can't see 2, the logged-out `/differential/query/advanced/`, `?order=created`, `?limit=10` |
| users `--ajax` | 12,429 | 32 | D9124's view options (8 URLs: PHP saves the view state, then fails reading the context of a comment) |
| users `--differential` | 34,545 | 1,952 | view state changes 714, an encoding the viewer forced 562, query parameters 476, comparisons in a forced encoding 128 (the encodings the census had saved), `differential.changeset.search` on seeded diffs with a source control path 44, changesets of diffs without a revision 9, empty raw diffs 7, `?order=created` 4, `?limit=10` 4, concurrent writes of the census 4 |

`?reviewers=<username>` was already Rust's at the tag (`wip/csrf-tail`).

Ported:

1. **The standalone changeset's view options as links** (`changeset_view.rs`). `DifferentialChangesetViewController` calls `newViewStateFromRequest()` on every request, a `GET` too: `?renderer=`, `?highlight=`, `?encoding=`, `?engine=` and `?hidden=` are saved in the viewer's `differential_viewstate` (nothing for visitors, whose state is ephemeral) and drawn. Rust draws the page first and saves after, as the Ajax answers do; a forced encoding reads the hunks again in it (PHP's cache skipped), the builtin engine renders as builtin. Parameters nobody reads (`whitespace`, `large`, a link's own: plain names and values) draw the same page and save nothing. A post which isn't Ajax, `discard`, repeated or nested parameters and the Jupyter engine stay PHP's, before any write.
2. **Comparisons in a forced encoding** (`ref=<id>/<vs>`, `<id>/-1`, page and Ajax): `process()` forces the encoding on the comparison's synthetic hunks, whose lines `newEphemeralFromRawChanges()` has already split (`getSplitLines()` caches them, checked in PHP on a copy), so nothing changes but the state's `characterEncoding`, whatever the encoding (non-ASCII lines in ISO-8859-1 and in UTF-16 compared byte for byte).
3. **Orders and parameters of revision lists** (`revision_queries.rs`, `revision_list.rs`): `DifferentialRevisionQuery`'s aliases (`created` and `order-created` for `newest`, `order-modified` for `updated`; unknown or empty orders run `newest`, as `getValueForControl()` and the builtin order read them), saved as given and selected as PHP selects them; `relevance` stays PHP's. On `/differential/?...`, PHP builds the saved query from its fields only: parameters no field reads (`limit`, `utm_source`...) are ignored; those a field reads but Rust doesn't (`modifiedStart`, `ids[0]`, ...) stay PHP's.
4. **Restricted handles** (`page_handles`, `revision_edit_page.rs`, `hovercard.rs`): tokens of projects and repositories the viewer can't see are PHP's policy-filtered handles ("Restricted Project", "Restricted Repository", `fa-lock`, the disabled color; `blocking()` of one "Blocking: Restricted Project"); revision hovercards name such reviewer projects the same way. Objects which don't exist stay PHP's.
5. **The visitors' advanced search** (`/differential/query/advanced/` without a query to edit): PHP's empty form, the visitor's query saved as PHP saves it.
6. **`differential.changeset.search` with moz-phab's source control path `/`**: `getAbsoluteRepositoryPath()` trims it (`rtrim('/', '/')`), so the paths are those without one; other bases stay PHP's.
7. **The raw diff of a diff without changesets** (`/D50?download=true`, `D52?id=940`): `DifferentialHunkQuery` throws "You must load hunks via changesets, with withChangesets()!", which Rust draws as PHP's unhandled exception page in Differential's chrome, before anything is stored.
8. **Handles of applications the viewer can't use** (after an independent security review): for a viewer who can't use Projects or Diffusion, PHP's handle query loads nothing (`canViewerUseQueryApplication()`) and names every project or repository "Unknown Object", existing or not. Rust named restricted ones "Restricted ..." and sent missing ones to PHP (an existence oracle), and named visible ones in full. `tokens()` and `hovercard::load_handles()` now leave such requests to PHP (`check_handle_applications()`), as plain hovercards already did.

After (release build of the branch, fresh copies, same order): visitors `--ajax` 2 → 0; visitors `--differential` 255 → 0; users `--ajax` 32 → 32 (D9124's view options); users `--differential` 1,952 → 25 (D9124's view options 12, the changesets of diffs without a revision 9, the census's own concurrent Conduit writes 4).

What stays PHP's, and why: D9124's view options (PHP saves the view state, then fails: Rust would have to write before failing); the changesets of a diff without a revision (PHP's `PhutilAggregateException`, only its author reaches it); raw diffs empty for other reasons; `relevance` and the parameters of fields Rust doesn't read; reviewers' packages and functions on lists (no census request); the Jupyter engine; non-Ajax posts of view options.

Evidence: `parity/web-writes/differential-tail-6-alice.json` (21 scenarios: standalone changesets and comparisons saving their view state, ignored parameters, comparisons in ISO-8859-1 and UTF-16 (one Ajax), revision lists by order alias, unknown order and `?limit=`, raw diffs without changesets: 20 same, 1 left to PHP, 0 different), `parity/web-writes-public/differential-tail-6-anonymous.json` (12 scenarios on a public copy: view options of public changesets and a comparison, the advanced search, a hidden repository's token, `?order=created`, `?limit=10`, the hovercards of D9112 and D9125: 12 same). Page-compare lists `differential-tail-6` (17 pages, alice and admin) and `differential-tail-6-anonymous` (11 pages). Tests: `styles.rs` (`changesets_alone_save_the_view_state_of_their_parameters`, `revision_lists_read_orders_and_ignore_other_parameters_like_php`, the visitors' advanced search in `logged_out_visitors_get_queries_from_parameters_and_manage_pages`, the raw diff in `the_revision_page_compares_diffs`), `hovercard.rs` (`revision_cards_name_restricted_reviewer_projects`), `changeset_search.rs` (`reads_mozphabs_source_control_path_as_no_base`), unit tests of `revision_queries.rs`.

Sites in `fallback-sites.py`: Differential 909 → 906.

**Checks** (release build of the branch, `rust-port` 13c09ae1b0 unchanged): full `parity-all.sh` on two fresh copies (fab65, fab66): writes 1770 / 55 / 0 (1825, as at the tag), web-writes 2881 / 130 / 0 (3011; the 21 new scenarios 20 / 1 / 0, the others as at the tag), verdicts == scenarios. Page-compare on a fresh fab65, in the tag run's seed order: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, realdata 517 / 32 / 4 (alice), differential-tail-3 17 / 1 / 0, differential-tail-4 23 / 0 / 0 and, last, differential-tail-6 17 / 0 / 0, as alice and admin; on a fresh public fab66 (session `none`): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5, logged-out-6-anonymous 346 / 9 / 0, logged-out-7-anonymous 29 / 0 / 0, differential-tail-6-anonymous 11 / 0 / 0; every DIFFERENT is D9115's. Every `web-writes-public` corpus without DIFFERENT (differential-tail-6 12 / 0, differential-tail-5 20 / 1, csrf-tail 4 / 1, the others as at the tag). Workspace tests with MySQL 2283 passed / 0 failed (2277 at the tag), nginx routing 507 ok / 0 non-ok (no new route), fmt and clippy clean.

## Transactions, edit engines and Conduit core, third pass (`wip/transactions-tail-3`)

From `rust-port` 13c09ae1b0 (`fabrique-20261226.11`), on fresh copies of the dump (`cebu-20261216.sql`), release builds. Census: `fallback-sweep.py --transactions` as alice, admin, mak and sthompson on a private copy (978 URLs, 2,467 requests), then as a visitor without a session on a public copy after `seed-public-install.sh` (502 requests); the same seeds in the same order before and after.

| Reason (requests left to PHP, users) | before | after |
|---|---|---|
| (not routed) edit engine pages nginx sent to PHP: form previews (`view/<key>/`), field defaults (`defaults/<key>/`), `edit/nocreate/`, the form of forms (`edit/form/<key>/`) | 72 | 0 |
| a saved search query (the advanced search and saved queries of the engine and form lists) | 48 | 0 |
| human-readable output (Conduit's console output, `output=human`) | 36 | 36 |
| `diffusion.repository.edit` on `R1` (monograms, then unknown types, then repositories the viewer can't edit) | 16 | 0 |
| (not routed) unknown methods and methods of removed applications (`nope.nope`, `maniphest.search`) | 8 | 8 |
| `diffusion.commit.edit` with an empty list | 4 | 0 |
| `phid.lookup` of names no PHID type loads (`T1`) | 4 | 0 |
| the fields of an engine not ported (calendar events: lock, reorder, then also view and defaults once routed) | 2 | 7 |
| list values other than PHIDs (`differential.revision.edit`'s subscribers: Differential's) | 2 | 2 |
| total, users | 192 | 53 |
| total, visitor (pages nginx sent to PHP 14, saved search queries 6 → the calendar event form's preview 1) | 20 | 1 |

Ported:

1. **Form previews** (`/transactions/editengine/<engine>/view/<key>/`, `edit_engines/forms/view.rs`), Phabricator style, for users and logged-out visitors: PHP's `PhabricatorEditEngineConfigurationViewController` byte for byte: the header ("Edit Form: <name>", the form's state and view policy), the curtain (edit, defaults, reorder, locks, create and edit toggles, disable), the "Form Preview" box and the form's timeline. The preview is every field of `getFieldsForConfig()` drawn with `setIsPreview()`: disabled controls (`disabled="disabled"` text, selects, icon sets, tokenizers, remarkup areas without drag and drop or tooltips, policy controls), hidden fields marked "Hidden" (`aphront-form-preview-hidden`), locked ones "Locked", each with the new object's values (the application's default policies, the default icon and color of projects). Logged-out visitors' policy controls (`policy_control.rs`) now list what PHP lists for them: no user policy of their own, no projects, no favorites.
2. **Field defaults** (`defaults/<key>/`, GET): the form with the defaultable fields (`setIsEditDefaults()`: enabled controls, `"disabled": false` in their behaviors), "Save Defaults" to the preview; the post was already Rust's.
3. **`edit/nocreate/`** (PHP's "No Create Permission" dialog), **the form of forms by its key** (`edit/form/default/`: its page and post, other keys 404, `rejectObject()`'s page for viewers who can't edit the application, "Unknown Object (????)").
4. **The advanced search and saved queries** of the engine list (`/transactions/editengine/query/advanced/`, `query/edit/`) and of each engine's form list: the empty queries PHP saves on a GET (`{"order":null}` for the engines, the forms' five parameters), with PHP's keys, as `wip/diffusion-tail-4` did for repositories.
5. **`diffusion.repository.edit`**: repositories named by monogram (`R1`, `rVCT`), loaded as the viewer, with PHP's exception for monograms naming nothing; every type checked against the engine's list (`getConduitTransactions()`'s exception, the Projects application's types when it is installed), then the editor's policy exception for viewers who can't edit (global edit policies).
6. **`diffusion.commit.edit` with an empty list**: saved as an edit without effect (the commit and its publish task), as PHP's editor continues on no effect.
7. **`phid.lookup`**: names no PHID type loads (`canLoadNamedObject()` of the types in this install: tasks, pastes...) name nothing; names Rust doesn't load (rules, files, commits, repositories, hashes...) stay PHP's.

What stays PHP's, and why:

- Conduit's console output, `output=human` and web-session calls: security-sensitive (the session's CSRF path), as before.
- Unknown methods and methods of removed applications: nginx sends them to PHP, whose error lists the methods it has.
- The calendar event engine's forms (its fields aren't in `catalog/editengine.json`); forms with a preamble or default values (previews), `edit/parameters/`, `nodefault`, `nomanage` and `comment`.
- `diffusion.repository.edit` types Rust doesn't write (policies, symbols, space, vcs), edit policies PHP explains with other objects; `differential.revision.edit` list values (Differential's area).
- MFA, passwords, OAuth, one-time tokens, API tokens, `conduit.connect` and `conduit.getcertificate`: PHP's by rule.

Evidence: `parity/writes/transactions-tail-3.json` (8 calls as admin) and `-alice.json` (7 as alice): all same; `parity/web-writes/transactions-tail-3.json` (9 as admin, including the form of forms' post) and `-alice.json` (9): all same; `parity/web-writes-public/transactions-tail-3-anonymous.json` (8 on a public copy): all same; page-compare's `transactions-tail-3` list (28 pages: the advanced searches and saved queries, `nocreate` of each engine, the form of forms, previews and defaults of revision forms 1 and 2 and of the builtin forms of Files, projects and forms) as alice and admin, and `transactions-tail-3-anonymous` as a visitor: all same. Tests: `edit_engine_forms.rs` (`create_refusals_forms_of_forms_and_saved_searches_of_edit_engines`, `form_previews_and_defaults_forms`, `logged_out_visitors_preview_the_forms_they_see`), `phui/form.rs` and `phui/comment.rs` unit tests, `repository_edit.rs` (`names_repositories_by_monogram`), `commit_edit.rs` (`saves_empty_edits`), `phid.rs`; each fails without its fix.

**Checks**: release build of the branch (`b017f0b85d`), `rust-port` 13c09ae1b0 unchanged: full `parity-all.sh` on two fresh copies (fab70, fab71): writes 1785 / 55 / 0 (1840; the 15 new scenarios all same, the others as at the tag), web-writes 2879 / 129 / 0 (3008; the 18 new all same), verdicts == scenarios. Page-compare on a fresh fab72: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, `transactions-tail-2` 67 / 0 / 0 (alice and admin), `transactions-tail-3` 28 / 0 / 0 (alice and admin); on a fresh public fab73 (session `none`): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5, `transactions-tail-2` 48 / 19 / 0, logged-out-6-anonymous 346 / 9 / 0 (345 / 10 / 0 at the tag), `transactions-tail-3-anonymous` 28 / 0 / 0; every DIFFERENT is D9115's. `web-writes-public/transactions-tail-3-anonymous` on a public copy 8 / 0 / 0. Workspace tests with MySQL 2286 passed / 0 failed (2277 at the tag, 9 new), nginx routing 512 ok / 0 non-ok (507 at the tag, 5 new checks), `cargo +nightly fmt --check` and clippy `--workspace --all-targets -D warnings` clean.

## Logged-out visitors of public installs, eighth pass (`wip/logged-out-8`)

From `rust-port` d8686bcb52 (`fabrique-20261226.12`). Row #4 above. Census on fresh public copies of the dump (`cebu-20261216.sql`, `seed-public-install.sh` then a restart of the copy's PHP), every `fallback-sweep.py` mode as a visitor with and without a session cookie (`--viewers anonymous,nobody --no-writes --jobs 6`), in the same order before and after; `--system` rerun on its own before (its first `docker exec` failed, as in the seventh pass).

Before (release build of d8686bcb52, fab70): 52,442 of 139,066 requests fell back, and 8,394 more got no answer (the files mode's `nobody` requests: a sweep flake, each answered when asked again by hand). The large items:

- **visitors without a session cookie** ("a visitor without a session", 10,186): every "Login Required" dialog of a users-only controller (subscriptions 9,218, people 667, projects 346, previews and Show Older 151, search 73), as `ajax_login_required()` left them to PHP;
- **invalid CSRF tokens** (8,608): changeset loads of visitors without a session (2,451), the anonymous subscription posts without a token (6,142, the dialog's Log In post) and Diffusion's last modified columns (15);
- **"logged out"** (32,298): file transforms (2,924 per viewer), Files' users-only dialogs (edit, delete, detach, attach, upload, icons: 190 each per viewer), flag dialogs and removals (FILE ×2,962, users, projects, revisions, rules, commits, repositories, build logs), custom policy dialogs, "Referenced Files" lists, Home's menu forms (55 per viewer);
- **hidden handles** of revisions and projects (`/search/handle/`, 48);
- **transforms not made yet** (666; PHP writes them).

Ported (Phabricator style, as PHP's anonymous viewer; the modern style stays PHP's):

1. **Visitors without a session cookie** get the "Login Required" dialog (`login::start::ajax_login_required()`), with the anonymous session `willBeginExecution()` makes first: `establishSession()` without a user is `A/` and 40 random characters and writes no row (checked in `PhabricatorAuthSessionEngine`); the middleware `viewer::anonymous_session` sets the same cookie before the `next_uri` one, and the dialog's CSRF token is that session's.
2. **The dialog's posts with a token which isn't the session's** (none, a stale one, a visitor without a session) get `isFormPost()`'s `AphrontMalformedRequestException` ("Invalid Request (CSRF)"), in a dialog or as an Ajax error (`error_pages::visitor_invalid_csrf()`); users and page loads stay PHP's.
3. **Changeset loads and last modified columns without the session's token**: PHP's controllers check none, and a visitor's view state is ephemeral; Rust skips the check for visitors only (users' invalid tokens stay PHP's, since their requests may save view state).
4. **`UsersOnly`** on Files' delete, edit, upload, upload dialog, drop upload, icon set, detach and attach controllers, flag edit and delete, and the custom policy dialog (`shouldAllowPublic()` false in PHP): the login page of a `GET` (Rust login on) or the "Login Required" dialog, before anything is loaded.
5. **Public Files pages for visitors**: "Referenced Files" (`/file/ui/curtain/list/`, posted by the curtain's link with or without a session) and a public file's transforms (`/file/transforms/`, with the Files menu PHP draws for visitors: no "Authored", no "Edit Queries").
6. **Hidden handles of revisions and projects** (`/search/handle/`, users and visitors): "Restricted Differential Revision" and "Restricted Project", as `wip/diffusion-tail-4` did for commits and repositories; ones which don't exist ("Unknown Object") and viewers who can't use the application stay PHP's.
7. **Home's menu for visitors**, who have no edit mode (`getViewerEditModes()`: the menu engine's modes now follow `isLoggedIn()`): "Configure Menu" is the 404; the new item forms are the 404 of types Home can't take, otherwise PHP 8's `RuntimeException` ("Undefined variable $custom_phid", raised by `getEditModeCustomPHID()`); the edit form is that exception whether an item has the ID or not (the 404 of `0`); a stored builtin item redirects to its edit form. Builtin items not stored yet (`CAN_EDIT`), posts and the modern style stay PHP's.
8. **nginx** routes only the IDs and kinds PHP's routes match: `/file/(delete|edit)/` and `/flag/delete/` take `[1-9][0-9]*`, `/policy/edit/` the `object`, `type` and `template` kinds.

After (release build of the branch, fresh fab72, same seeds and order): 1,090 requests fall back, none without an answer.

| Mode | Before | After |
|---|---|---|
| pages (12,466) | 42 | 42 (Harbormaster's build lists 26, seeded commits Git can't read, a Git failure) |
| ajax | 2,602 of 6,157 | 0 of 6,402 |
| search | 121 of 10,110 | 0 of 10,064 |
| diffusion (1,296) | 133 | 118 (last modified columns 15 → 0; datasources not ported 48, Git failures) |
| differential (9,636) | 0 | 0 |
| harbormaster (184) | 28 | 28 (the Harbormaster agent's) |
| people (4,422) | 742 | 68 (people datasources nginx sends to PHP) |
| projects (1,846) | 348 | 2 (`/project/query/advanced/`) |
| transactions (573) | 2 | 2 |
| feed (1,596) | 6 | 4 |
| system | 148 of 10,398 | 148 of 10,352 |
| dashboards (384) | 110 | 0 |
| herald (6,120) | 4 | 4 (`/herald/webhook/`) |
| files | 19,614 of 35,952 (and 8,394 without an answer) | 674 of 35,676 (666 transforms not made yet) |
| search-actions | 28,542 of 37,926 | 0 of 37,650 |
| **total** | **52,442 of 139,066** | **1,090 of 138,667** |

The URL lists come from the copy (files, transactions and searches it holds), hence the small differences in totals. The first files run after had 953 requests without an answer (the same sweep flake, `nobody`'s detach, transform, edit and delete requests, each answered by Rust when asked by hand); the files mode rerun alone on the same copy answered all of them (the row above).

What stays PHP's, and why:

- **Transforms not made yet** (`/file/xform/`, 666, as before): PHP makes and stores the thumbnail; a visitor's request writing a file is left to PHP.
- **Harbormaster's build lists and logs** for visitors ("logged out"): the Harbormaster agent's area; this pass only touched visitor plumbing.
- **Datasources not ported** (people's owner and function datasources, which nginx sends to PHP; Diffusion's commit and ref datasources): not ported for users either.
- **Diffusion's Git failures**, commits Git can't read, unpublished commits and hidden repositories' commits: as for users.
- **The system mode's** documentation pages PHP fails to render for visitors, one-off markup PHP hasn't cached, searches which might be jumps (as for users).
- **Small visitor leftovers**: "Referenced Files" of objects a visitor can't see (the policy exception's login page needs Rust login), `/project/query/advanced/`, `/herald/webhook/`, `/S1`, `/daemon/bulk/query/authored/` (a few requests each); builtin items of Home's menu not stored yet (PHP's policy exception), the modern style, and form posts without Ajax (PHP's login page of a post).
- **Authentication, MFA, OAuth, one-time tokens, API tokens, `conduit.connect`/`getcertificate`, `/config/` and Mercurial**: PHP's by rule.

Evidence: `parity/web-writes-public/logged-out-8-anonymous.json` (38 scenarios on a public copy: no-session dialogs of subscriptions, people, projects, previews, policies and notifications; flag, policy and Files dialogs; the CSRF exceptions of the dialog's posts; changeset loads and last modified columns without the session's token; referenced files; Home's menu: 37 same, 1 left to PHP, 0 different), page-compare's `logged-out-8-anonymous` list (38 pages). Tests: `anonymous.rs` `visitors_without_a_session_and_stale_tokens` (and the session table's row count), `login_required_dialogs_of_users_only_pages` (Files, flags, policies); `styles.rs` `visitors_get_phps_answers_on_home_menu_forms`, `file_transforms_render_in_the_phabricator_style`, `referenced_files_render_in_the_phabricator_style`, `handles_of_commits_and_repositories_render_in_the_phabricator_style`, `logged_out_visitors_get_phps_404s_and_lists` (changesets); `diffusion.rs` `visitors_last_modified`; each fails without its fix. `test-nginx-routing.sh` checks the new patterns.

Checks (release build of the branch, `rust-port` d8686bcb52 unchanged): full `parity-all.sh` on two fresh copies (fab70, fab71): writes 1785 / 55 / 0 (1840), web-writes 2899 / 130 / 0 (3029), verdicts == scenarios, as at the tag. Page-compare on a fresh private fab70: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0; on a fresh public fab71 (session `none`): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5, logged-out-6-anonymous 346 / 9 / 0, logged-out-7-anonymous 29 / 0 / 0, transactions-tail-2 48 / 19 / 0, logged-out-8-anonymous 34 / 4 / 0 (the 404 of a missing file's transforms and the handle of a missing revision are PHP's; page-compare counts the two redirects of stored builtin items as PHP's, which the corpus compares as Rust's); every DIFFERENT is D9115's. Every `web-writes-public` corpus without DIFFERENT, on fab71: csrf-tail 4 / 1, differential-tail-5 21 / 0, differential-tail-6 12 / 0, diffusion-tail-2 7 / 0, diffusion-tail-3 19 / 0, logged-out-7 56 / 1, logged-out-8 37 / 1, projects-tail-3 35 / 3, raw-files 12 / 1, search-queries 7 / 2, search-tail-3 66 / 7, search-tail 21 / 0, system-tail 31 / 0, transactions-tail-3 8 / 0, transactions-tail 16 / 0; the scenarios of visitors without a session cookie which their last documented runs left to PHP (differential-tail-5 20 / 1, diffusion-tail-2 6 / 1, diffusion-tail-3 18 / 1, logged-out-7 55 / 2, projects-tail-3 33 / 5, search-tail-3 65 / 8) are now Rust's and the same. Workspace tests with MySQL 2295 passed / 0 failed (2293 at the tag), nginx routing 517 ok / 0 non-ok (512 at the tag), fmt and clippy clean.

## Harbormaster's tail 4: visitors' builds, autoplans, behavior dialogs, the worker's inert steps (`wip/harbormaster-tail-4`)

From `rust-port` d8686bcb52 (`fabrique-20261226.12`), on fresh copies of the dump (`cebu-20261216.sql`), release builds, the same steps in the same order before and after: a private copy, `fallback-sweep.py --harbormaster --viewers alice,admin,emilio` (the pages, the bots' reads in JSON and form encoding, their writes on 40 diffs, everything again), then the default sweep on the same copy; a public copy after `seed-public-install.sh`, `--harbormaster --viewers alice,anonymous`, then the default sweep with `--viewers anonymous`. The dump's worker archive still has no Harbormaster task: what the worker leaves comes from the code (`engine/target.rs`).

| Census (requests left to PHP) | before | after |
|---|---|---|
| `--harbormaster`, users (private copy) | 112 of 7,938 | 93 of 7,900 |
| default sweep, users (same copy, after the writes) | 105 of 27,284 (Harbormaster 28) | 96 of 27,280 (Harbormaster 19) |
| `--harbormaster`, visitor (public copy) | 282 of 900 | 30 of 899 |
| default sweep, visitor (public copy) | 256 of 6,813 (Harbormaster 248) | 13 of 6,812 (Harbormaster 5) |

| Reason, `--harbormaster` | before | after |
|---|---|---|
| logged out (visitors: buildables, builds and their runs, lint and unit lists, unit messages, log downloads, build lists) | 252 | 0 |
| behavior dialogs asked as pages (admin) | 10 | 0 |
| a saved search query (`/harbormaster/build/query/failed/`, no such query) | 6 (+2 on the public copy) | 0 |
| autoplans (the `arcanist` plan's page) | 3 (+2) | 0, then "more than a page of recent builds" once the writes give it more than ten builds (3 + 2), ported last (below) |
| `queryautotargets` racing another for the new autoplan (census artefact, once per install) | 6 | 3 |
| not routed: log renderings asked as pages, step pages without an ID, plan edit pages (the sweep's reading of nginx's quoted regex; they are routed), the plan creation form for non-creators and `form/default/` | 85 | 85 |

Ported:

1. **Logged-out visitors of public installs** (`harbormaster/{phabricator,build,results,log,lists}.rs`): PHP's Harbormaster controllers are public, and so are Rust's pages now: `/B<id>`, builds and their runs, lint and unit lists, unit messages, logs, log downloads (PHP's 404 included) and the build lists, in the logged-out chrome; their navigation has no "Edit Queries..."; a visitor is no diff's author (the edit capability of a diff without revision is the policy's). "My Builds" lists the builds of the visitor's null PHID (`initiatorPHID IN ('')`: none), with the token PHP draws ("Unknown Object (????)").
2. **The plan's policy exception** (`plan::hidden_plans_check`): `HarbormasterBuildQuery::didFilterPage()` loads plans with the parent query, so a build page, the lint and unit lists, a unit message, a log page and its download, the build list's cursor (`?after=` naming such a build) and the build's older events (`/transactions/showolder/`) raise the plan's exception when the viewer can't see the plan: PHP's rejection page (the login page for visitors). The buildable page loads its builds with `execute()`, which doesn't raise: it lists them as "Build", their commands disabled ("No Build Plan Permission"), in PHP and in Rust. Builds of several hidden plans of different policies stay PHP's.
3. **Autoplans' pages** (`/harbormaster/plan/2/`): "arc lint + arc unit", the most open policy to view, no one to edit or run; with more than ten builds, the list's "View All Results" tail button (any plan).
4. **Plan behavior dialogs** (`forms::plan_behavior`): PHP's dialog (instructions, radio buttons with their icons and descriptions) as a workflow answer and as a page in the Phabricator style, and its workflow submit (`isFormPost()`, the redirect's JSON). Radio buttons take labels with icons (`CheckboxLabel`).
5. **Unknown query keys** of Harbormaster's three lists: PHP's 404 when no saved query has the key, for visitors too (other engines keep the fallback; their controllers weren't checked).
6. **Worker**: `HarbormasterTargetWorker` passes the targets of "Abort Older Builds" and of "Wait for Previous Builds" of diffs at once, as their `execute()` returns, and continues the build.

Sites in `fallback-sites.py`: Harbormaster 204 → 205 (3,853 → 3,854 in all): "logged out", "autoplans" and "more than a page of recent builds" went; the behavior dialog's modern style ("a page without its Phabricator style"), the log download's lookups and "builds of several plans the viewer can't see" came.

What stays PHP's, and why:

- **HTTP steps in the worker** ("Make HTTP Request", Mozilla's CI trigger): sending needs a client that answers as cURL does for `HTTPSFuture` (headers as received, in order; gzip; 100 Continue dropped; cURL's error numbers; PHP's CA bundle and proxies). A request can't be taken back, so a guess is worse than PHP's. `willStartBuild()` of "Abort Older Builds" (it aborts other builds when one starts) and "Wait for Previous Builds" of commits (it waits on the repository's previous builds) stay PHP's too.
- Census artefacts: log renderings, standalone fragment pages and step pages without an ID asked as pages, the plan creation form for non-creators and its `form/default/` spelling, `queryautotargets` losing the race for the new autoplan (once per install), the plan edit pages the sweep misreads as not routed. Log downloads of logs without a file write the file (PHP's).
- MFA, passwords, OAuth, one-time tokens, API tokens, `conduit.connect` and `conduit.getcertificate`: PHP's by rule; `/config/` and Mercurial out of scope.

Evidence: page-compare's `harbormaster-tail-4` list (43 pages after `seed-harbormaster-tail-4.py`: the buildables, builds, runs, lint and unit lists, unit messages, logs and downloads of a public autobuild, of one in progress and of a manual build of a users-only plan, the lists and queries, the autoplan with twelve builds, the behavior dialogs, D9150 to D9152) as alice and admin, and `harbormaster-tail-4-anonymous` for visitors of a public copy; `parity/web-writes/harbormaster-tail-4.json` (6: workflow open and submits, a page post, an unknown behavior, a bad token) and `-alice.json` (2, refused); `parity/workers/harbormaster-steps.json` (4 targets: the build finishing, or another target building or waiting): all same. Tests: `styles.rs` (`visitors_see_public_builds`, `autoplans_and_unknown_queries_render_in_the_phabricator_style`, `plan_behavior_dialogs_render_in_the_phabricator_style`), `phab-worker/tests/harbormaster.rs` (`passes_targets_whose_step_returns_at_once`); each fails without its fix.

Checks (branch release build; `rust-port` d8686bcb52 unchanged): full `parity-all.sh` on fresh fab65 and fab66: writes 1785 / 55 / 0 (1840, as at the tag), web-writes 2907 / 130 / 0 (3037; the 8 new scenarios all same, the others as at the tag), verdicts == scenarios. Page-compare on a fresh private copy, seeds in the tag run's order: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, harbormaster-tail 33 / 0 / 0 as alice and as admin (32 / 1 / 0 at the tag: the autoplan's page), harbormaster-tail-2 29 / 0 / 0, harbormaster-tail-4 41 / 2 / 0 as alice and as admin (the 2: downloads of logs without a file, which PHP writes); on a fresh public copy (session `none`): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5, logged-out-6-anonymous 346 / 9 / 0 (345 / 10 / 0 at the tag), harbormaster-tail-3 13 / 0 / 0 (visitor, alice, admin), harbormaster-tail-4-anonymous 43 / 0 / 0; every DIFFERENT is D9115's. Workspace tests with MySQL 2297 passed / 0 failed (2293 at the tag), nginx routing 512 ok / 0 non-ok (no new route), `cargo +nightly fmt --check` and clippy `--workspace --all-targets -D warnings` clean. On a public copy, `seed-public-install.sh` can record PHP's setup issues a second before its config change; Rust then leaves admin's pages to PHP ("setup issues PHP hasn't recorded") until PHP records them again: a seed race, not a regression.

## Dashboards, panels, portals and menus, second pass (`wip/dashboards-tail-2`)

From `rust-port` 285c59e4ec (`fabrique-20261228.1`), on fresh copies of the dump (`cebu-20261216.sql`), release builds (the tag's binary, then the branch's), the same steps in the same order before and after (`fallback-sweep.py`; `--dashboards` now follows the links of the pages, asks the workflow links as dialogs, without writing, and marks the pages and links nginx sends to PHP): a private copy, `--dashboards --viewers alice,admin,emilio,valentin`, the default sweep as alice and admin, then `seed-wide-dashboards.php` and `seed-dashboards-tail-2.php` (a portal with two dashboards, a label and a link) and `--dashboards` again; a public copy after `seed-public-install.sh` and a restart of its PHP, `--dashboards --viewers anonymous,nobody`, the default sweep as a visitor, then the two seeds (their dashboards, panels and portal get the most open policy, "public") and `--dashboards --viewers anonymous,nobody,alice`.

| Census (requests left to PHP) | before | after |
|---|---|---|
| `--dashboards`, users, dump (private copy) | 46 of 3,561 | 13 of 3,561 |
| default sweep, users (same copy) | 54 of 12,398 (none of them dashboards') | 54 of 12,398 |
| `--dashboards`, users, seeded | 50 of 5,916 | 17 of 5,916 |
| `--dashboards`, visitors, dump (public copy) | 16 of 400 | 16 of 400 |
| default sweep, visitor (same copy) | 12 of 6,191 (none of them dashboards') | 12 of 6,191 |
| `--dashboards`, visitors and alice, seeded | 1,697 of 2,905 | 30 of 2,905 |

| Reason, the four `--dashboards` runs (requests) | before | after |
|---|---|---|
| configured quick-create forms (alice's pages on the public copy: her favorites hold a builtin form stored with the policy "users") | 1,071 | 0 |
| logged out (visitors: dashboards, panels, their asynchronous renderings, portals, install dialogs) | 598 | 34 (advanced search, portal item forms and configuration: below) |
| a saved search query (advanced search and "Saved Queries" of dashboards, panels and portals) | 114 | 0, but 27 "the advanced search of a builtin query" (`?query=all` and the other builtin keys) |
| dashboard edit actions (`/dashboard/edit/form/default/`) | 9 | 0 |
| tokens of forms (the favorites' builtin "Create Project" item form) | 2 | 0 |
| forms of edit engines (the builtin "Create Repository" item form: not a configurable engine here) | 2 | 2 |
| menu items other than dashboards (`/portal/view/1/view/manage/`) | 5 | 5 |
| nginx sends it to PHP (visitors' `nocreate/` dialogs) | 8 | 8 |

Ported:

1. **Quick-create forms restricted to users** (`favorites.rs`): on a public install the builtin forms' policy is "public"; a stored builtin form with "users" is still the builtin form for a logged-in user (who sees it). Every page of a user with such a form in their favorites went to PHP.
2. **Visitors' dashboards, panels and portals** (`dashboards/phui_pages.rs`, `dashboards/phui_panels.rs`, `revision.rs`, `profile_menu/view.rs`): PHP's controllers are public, and so are Rust's pages now in the Phabricator style: `/dashboard/view/<id>/`, `/W<id>`, `/dashboard/panel/render/<id>/` (the standalone page and the Ajax answer the dashboards' asynchronous panels post), `/portal/view/<id>/[view/<item>/]`. "Flag For Later" is disabled, the "Manage Portal" item has no view, the usage table reads only global menu items. Query panels of builtin queries only users have show PHP's exception (`Query "active" is unknown to application search engine "DifferentialRevisionSearchEngine"!`); flags are none; people panels of visitors who can't browse the directory say "No accounts found."; Harbormaster, feed, project, revision and commit panels run their queries as for the public pages; saved revision and commit queries without `viewer()` or buckets too.
3. **Portal creation** (`dashboards/edit.rs`, `phab_app_dashboard::edit::create`): `/portal/edit/` and `/portal/edit/form/default/`, the form and its posts with `initializeNewPortal()`'s defaults (the most open view policy, editable by all users), the rows and transactions PHP writes (`core:create`, `name`, the policies, the tags), PHP's errors; the cancel button goes to `/dashboard/` (`getObjectCreateCancelURI()`). `/dashboard/edit/form/default/` is the dashboards' create form with that URI as its action. nginx routes both.
4. **Advanced search and "Saved Queries"** of dashboards, panels and portals (`dashboards/phabricator.rs`): the form of the empty query, saved with PHP's keys (`PuGOVh.zQ4Xd`, `F1UhsYz_C8Pm`, `POYv51FkrkMe`), and the manage page; the portals' manage page has their own "Portals" crumb (`search_page::manage_with`).
5. **Form tokens** (`profile_menu/forms.rs`, `edit_engines::form_result`): `PhabricatorEditEngineDatasource`'s results for the configurable engines' forms (the form's name, the engine's icon, "disabled" once archived), on form items of every menu.
6. **Install dialogs for visitors**: `/dashboard/install/...` is for users (`shouldAllowPublic()` false): PHP's login page (`UsersOnly`).

Sites in `fallback-sites.py`: Dashboards and menus 235 → 238 (3,858 → 3,862 in all): "tokens of forms" went; "the modern portal form", "the advanced search of an install without Projects", "tags which aren't project PHIDs" and "tag changes PHP refuses" (portal creation) came.

What stays PHP's, and why:

- `?query=<builtin>` of an advanced search (the form of a builtin query, which `empty_advanced()` leaves to PHP for every engine), the advanced search and portal configuration pages of visitors (they write a saved query, or are editors' pages), portal item forms for visitors, `nocreate/` dialogs (not routed), the "Manage Portal" page, the "Create Repository" form item (the repository engine isn't configurable here), Ajax answers of missing or hidden panels for visitors (PHP's Ajax exception handler), saved queries with `viewer()` for visitors, the modern portal form.
- MFA, passwords, OAuth, one-time tokens, API tokens, `conduit.connect` and `conduit.getcertificate`: PHP's by rule; `/config/` and Mercurial out of scope.

Evidence: page-compare's `dashboards-tail-2` list (9 pages on the dump: the advanced search and manage pages of the three engines, the portal create forms, the dashboards' builtin form) as alice and admin, and `dashboards-tail-2-anonymous` (195 pages after the two seeds on a public copy: 16 dashboards, 85 panels and their standalone renderings, the portal and its items, the portal lists, two install dialogs); `parity/web-writes/dashboards-tail-2.json` (9: portals created, from both URIs, with tags, with errors, a hashtag and a project policy left to PHP, dashboards from the builtin form) and `parity/web-writes-public/dashboards-tail-2-anonymous.json` (92 asynchronous panel requests of a visitor, run on a public copy after the seeds: 91 same, a missing panel left to PHP). `seed-dashboards-tail-2.php` is run with `docker exec -i <php container> php --`, after `seed-wide-dashboards.php`.

Checks (branch release build 0fe9cafe7d; `rust-port` 285c59e4ec unchanged): full `parity-all.sh` on fresh fab65 and fab66: writes 1785 / 55 / 0 (1840, as at the tag), web-writes 2914 / 132 / 0 (3046: the tag's 3037 as at the tag, and `dashboards-tail-2.json`'s 9: 7 same, 2 left to PHP), verdicts == scenarios. Page-compare on a fresh private copy (one copy alive at a time): alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, dashboards-tail-2 9 / 0 / 0 as alice and as admin, then after `seed-wide-dashboards.php` dashboards 202 / 6 / 0 as alice and 206 / 2 / 0 as admin (as at the tag); on a fresh public copy (session `none`, after `seed-public-install.sh` and a restart of PHP): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5, logged-out-6-anonymous 346 / 9 / 0 (345 / 10 / 0 at the tag), logged-out-8-anonymous 34 / 4 / 0, then after `seed-wide-dashboards.php` and `seed-dashboards-tail-2.php` dashboards-tail-2-anonymous 195 / 0 / 0 (the first pass right after the seeds had `/W1` DIFFERENT by a Javelin metadata counter, `0_16` against `0_18`, which a rerun of the page and of the whole list did not reproduce) and `web-writes-public/dashboards-tail-2-anonymous.json` 91 same / 1 left to PHP / 0; every DIFFERENT is D9115's. Workspace tests with MySQL 2306 passed / 0 failed (2299 at the tag), nginx routing 521 ok / 0 non-ok (517 at the tag, and the 4 new checks), `cargo +nightly fmt --check` and clippy `--workspace --all-targets -D warnings` clean. Two earlier parity runs lost their copies' databases under memory pressure (MySQL's clean shutdown, exit 0, not OOM-killed: the host's earlyoom) and were thrown away.

## Search, flags, subscriptions and policies, fourth pass (`wip/search-tail-4`)

From `rust-port` 285c59e4ec (`fabrique-20261228.1`), on fresh copies of the dump (`cebu-20261216.sql`), release builds, the same steps in the same order before and after: a private copy, `fallback-sweep.py --viewers alice,admin,emilio,valentin` default, `--system`, `--search`, `--search-actions`; a public copy after `seed-public-install.sh`, the same four with `--viewers anonymous,nobody`; then on a third fresh copy the new `--search-forms` mode (the advanced, builtin and Saved Queries pages of 37 engines and their search forms' datasources), for users, then for visitors after `seed-public-install.sh`.

| Census (requests left to PHP) | before | after |
|---|---|---|
| default, users | 92 of 24,788 | 92 of 24,788 (none in this area) |
| `--system`, users | 233 of 20,467 | 217 of 20,375 |
| `--search`, users | 12 of 21,855 | 12 of 21,769 |
| `--search-actions`, users | 12,550 of 73,935 | 428 of 73,593 |
| `--search-forms`, users | 467 of 1,447 | 259 of 1,447 |
| default, visitors | 24 of 12,382 | 24 of 12,382 |
| `--system`, visitors | 148 of 9,306 | 140 of 9,352 |
| `--search`, visitors | 0 of 9,870 | 0 of 9,912 |
| `--search-actions`, visitors | 240 of 31,374 | 0 of 31,626 |
| `--search-forms`, visitors | 234 of 688 | 160 of 688 |

| Reason | before | after |
|---|---|---|
| muting files, which PHP fails (users, `--search-actions`) | 11,366 | 0 |
| nginx sends it to PHP (policy dialogs of users, build plans and buildables; subscriptions and mutes of commits and build plans), users / visitors | 500 / 240 | 0 / 0 |
| policies of other objects (custom policy dialog of users, commits, build plans) | 405 | 37 (commits 32, build plans 5) |
| muting and subscriptions of commits and build plans, users (now routed: 421 from Rust) | (in nginx's) | 80 + 40 |
| a request method not ported (`GET /search/order/`), users / visitors | 8 + 148 / 74 | 0 / 0 |
| a saved search query (`query/edit/` of list engines), users / visitors | 126 / 44 | 66 / 22 |
| searches which might be jumps (`--system`, users) | 56 | 40 (`r <name>`, `PHID-USER-none`) |
| logged out (visitors' Saved Queries pages, `--search-forms`) | 28 | 50 (the pages of the fourteen engines, users-only in Rust as in PHP's `requireLogin`, now answered "logged out" instead of "a saved search query") |
| edits without effect (users) | 266 | 266 |

Ported:

1. **Policy dialogs** (`system/policy.rs`; nginx routes `USER`, `HMCP`, `HMBB` to Rust): users ("public" to view, "admin" or "no-one" to edit with "Only you can edit your information."), build plans (their policies and the two rules on running without edit, inactive when the plan allows it) and buildables (the object's policies, "A buildable inherits policies from the underlying object."), as pages and workflow dialogs, for users and visitors. A build plan the viewer can't see: the login page for visitors, PHP's exception for users (421). Missing objects and applications the viewer can't use: PHP's 404, drawn for visitors too.
2. **The custom policy dialog of an existing user** (`/policy/edit/object/PHID-USER-…/`, `policy_edit.rs`): the dialog of the type `USER`.
3. **Saved Queries pages** (`query/edit/`) of fourteen engines (`search_page::manage_page`): flags, feed, notifications, mail, bulk jobs, Spaces, applications, Conduit methods, dashboards, panels, portals (their own crumb), Herald, files, people (administrators' actions), projects; with each list's crumb actions.
4. **Commit hash jumps** (`system/search.rs`): a bare hash of 7 to 40 hexadecimal characters jumps to the one commit the viewer may see whose identifier starts with it; none or several visible: the query, as before.
5. **PHP's exceptions**: muting a file (`PhabricatorApplicationTransactionStructureException`, page and dialog, nothing written); a load of `/search/order/<engine>/` (PHP's CSRF exception; a valid token on a `GET` 421).
6. **Visitors' "Login Required"** for subscriptions and mutes of commits and build plans (nginx routes them; users' 421).

Sites in `fallback-sites.py`: 3,858 → 3,859; Search area 287 → 287 ("muting files, which PHP fails" went; "the policies of objects the viewer can't see" of build plans came; "orders which aren't posts" in the shared routing area).

What stays PHP's, and why:

- Datasources of Harbormaster (build status, plan, initiator), of search document types and of user log types (not routed: 85 requests); the advanced searches of the other engines and their saved queries (66); the Saved Queries pages of the Conduit log (its application menu) and of webhooks (node IDs differ).
- Users' subscriptions, mutes and custom policy dialogs of commits and build plans (their editors aren't ported); edits without effect (PHP's no-effect dialog); `r <name>` repository jumps (PHP's ferret search of repository names) and `PHID-USER-none`.
- MFA, passwords, OAuth, one-time tokens, API tokens, `conduit.connect` and `conduit.getcertificate`: PHP's by rule; `/config/` and Mercurial out of scope.

Evidence: page-compare's `search-tail-4` (policy dialogs, the user's custom policy dialog, order pages, 17 Saved Queries pages) as alice and admin, and `search-tail-4-anonymous`; `parity/web-writes/search-tail-4-alice.json` (13, all same) and `parity/web-writes-public/search-tail-4-anonymous.json` (5, all same); tests `styles.rs` `users_build_plans_and_buildables_have_policy_dialogs`, `list_pages_have_their_saved_queries_pages`, `commit_hashes_jump_to_the_one_commit_they_name`, `file_mutes_and_order_page_loads_get_php_exceptions`, `web_edit.rs` `users_have_the_custom_policy_dialog_of_their_type`, `saved_queries.rs` `loading_the_order_page_is_phps_csrf_exception`, `anonymous.rs` (the new subscription routes), nginx routing checks.

Checks (branch release build; `rust-port` 285c59e4ec unchanged): full `parity-all.sh` on fresh fab70 and fab71: writes 1785 / 55 / 0 (1840, as at the tag), web-writes 2925 / 125 / 0 (3050; the 13 new scenarios all same, 5 scenarios of older corpora now Rust's), verdicts == scenarios. Page-compare on a fresh private copy, seeds in the tag run's order: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, search-tail-2 10 / 3 / 0 and search-tail-3 16 / 0 / 0 (alice and admin), search-tail-4 29 / 3 / 0 as alice and as admin (the 3: the custom policy dialog of a user as a page, a 500 in both, and the Saved Queries pages of the Conduit log and webhooks, PHP's); on a fresh public copy (session `none`): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5, logged-out-6-anonymous 346 / 9 / 0, logged-out-8-anonymous 34 / 4 / 0, search-tail-3-anonymous 27 / 1 / 0, search-tail-4-anonymous 11 / 0 / 0; every DIFFERENT is D9115's. Every `web-writes-public` corpus on the public copy without DIFFERENT (358 / 15 / 0 in all; search-tail-4-anonymous 5 / 0 / 0). Workspace tests with MySQL 2305 passed / 0 failed (2299 at the tag), nginx routing 524 ok / 0 non-ok, fmt and clippy clean.

## Diffusion's tail 5: ref and tagged typeaheads, externals of hidden commits, builtin and visitors' advanced searches, users-only pages (`wip/diffusion-tail-5`)

From `rust-port` df52d02950 (`fabrique-20261228.2`). Census on fresh copies of `cebu-20261216.sql`, release builds, in this order: on a private copy `fallback-sweep.py --search` then `--diffusion --file-ajax` as alice and admin; on a copy made public by `seed-public-install.sh`, `--search` as `nobody` then `--diffusion --file-ajax` as `anonymous` and `nobody`.

| Census (requests left to PHP) | before | after |
|---|---|---|
| `--search`, users (alice, admin) | 10 of 5,589 | 10 of 5,589 (none Diffusion's) |
| `--search`, visitor (`nobody`) | 0 of 2,670 | 0 of 2,670 |
| `--diffusion --file-ajax`, users | 500 of 2,645 | 446 of 2,645 |
| `--diffusion --file-ajax`, visitors (`anonymous`, `nobody`) | 118 of 1,296 | 44 of 1,296 |

| Reason (`--diffusion --file-ajax`) | before users / visitors | after users / visitors |
|---|---|---|
| a datasource not ported (not routed: `DiffusionRefDatasource`, `DiffusionTaggedRepositoriesFunctionDatasource`, `DiffusionCommitDatasource`) | 48 / 48 | 0 / 0 |
| commits of other repositories (visitors': `/diffusion/external/`, now PHP's exception; users': commit edit pages) | 10 / 10 | 10 / 0 |
| the advanced search of a builtin query; a saved search query; logged out (advanced commit search) | 4 / 8 | 0 / 0 |
| a Diffusion page not ported, logged out, not routed (creation and its `?vcs=` links, `nocreate/`, the sync log, symbols) | 18 + 2 / 8 | 20 / 0 (users': 12 replayed to PHP, "Diffusion pages Rust doesn't draw", and the sync log's 8 query pages, not routed) |
| a page without its Phabricator style (admin's URI disable dialogs) | 2 / 0 | 0 / 0 |
| identity edit actions, `nocreate/` of users | 3 / 0 | 3 / 0 |
| Mercurial, working copies, Git failures, commits Git can't read, unpublished and unimported commits, lint | as before | as before |

Ported:

1. **`DiffusionRefDatasource`** (`datasource.rs`, `Source::Refs`): the ref cursors whose raw name starts with the query (binary comparison, so case-sensitive, as `refNameRaw LIKE`), newest first, of the repositories the viewer sees (each repository's visibility loaded once); `refTypes` and `repositoryPHIDs` parameters; the `fa-code-fork` icon of `RREF`; names not stored as UTF-8 go to PHP.
2. **`DiffusionTaggedRepositoriesFunctionDatasource`** alone (its `tagged(...)` results, as the repository function datasource already gave them).
3. **Classes PHP doesn't have** (`DiffusionCommitDatasource` and any other unknown class): PHP's empty payload (`{"error":null,"payload":[]}`); `typeahead_help::is_php_datasource()` names PHP's 75 classes, read from the fork. nginx routes the three classes; other unknown classes stay PHP's.
4. **`/diffusion/external/` of a commit of a repository the viewer can't see** (`global.rs`): PHP's unhandled `RuntimeException` page ("Undefined array key <repository ID>", 500), for visitors too, as PHP; commits of several hidden repositories go to PHP.
5. **Advanced searches**: the builtin repository queries' (`?query=active`, `all`: titled with the query's name, the form hidden behind "Edit Query", the builtin selected in the navigation), visitors' advanced repository and commit searches (the empty query saved as PHP saves it, the builtins of logged-out viewers).
6. **The URI disable dialog** as its controller's page in the Phabricator style (non-workflow `GET`).
7. **Users-only pages**: visitors get PHP's login page for `/diffusion/edit/`, `edit/nocreate/`, `edit/form/<key>/`, `synclog/`, `symbol/<name>/` and `identity/edit/form/<key>/` (PHP's `shouldRequireLogin()` before any load); nginx routes them; users' are replayed to PHP.

What stays PHP's, and why:

- Mercurial (by rule), R3's missing working copy, Git failures PHP rethrows with its command line, Git commands which fail, commits Git can't read, unpublished and unimported commits (PHP's own error pages, which name commands and stderr).
- Repository creation, its forms, the sync log (and its queries), symbol pages and identity forms for users; users' `nocreate/` (the application capability exception); the repository form pages whose fields Rust doesn't write; the picture form; identity edit actions.
- Commit edit pages of commits of other repositories; externals of commits of several hidden repositories.

Evidence: `parity/ajax/diffusion-tail-5-typeaheads.json` (26 requests, same as alice, admin and a visitor), page-compare lists `diffusion-tail-5` (the builtin advanced searches, URI disable dialogs: same as alice and admin) and `diffusion-tail-5-anonymous` (14 pages on a public copy, same), `parity/web-writes/diffusion-tail-5-alice.json` (13: 12 same, `nocreate/` left to PHP) and `parity/web-writes-public/diffusion-tail-5-anonymous.json` (15, all same); tests `typeahead.rs` `typeahead`, `diffusion.rs` `diffusion_pages`, `styles.rs` `the_repository_advanced_search_renders_in_the_phabricator_style`, `uri_forms_render_in_the_phabricator_style`, `visitors_get_the_policies_and_handles_of_commits_and_repositories`, `anonymous.rs` `diffusion_login_routes_of_visitors`, each failing on the tag's code.

## People and settings, fourth pass (`wip/people-tail-4`)

From `rust-port` df52d02950 (`fabrique-20261228.2`). Authentication (MFA, passwords, OAuth, one-time tokens, API tokens, `conduit.connect`/`getcertificate`, adding and verifying addresses) and its settings panels stay PHP's by rule; nothing here writes.

Census: `fallback-sweep.py --people` as alice, admin, emilio and valentin on a fresh copy of `cebu-20261216.sql` (9,152 requests, 2,462 URLs), and as visitors of a public install (`seed-public-install.sh`, anonymous and nobody, 4,422 requests).

| Reason (requests left to PHP, users) | before | after |
|---|---|---|
| nginx sends it to PHP: AnyOwner and NoOwner datasources | 96 | 0 |
| nginx sends it to PHP: browse dialogs of UserFunction, Owner, Viewer, AnyOwner, NoOwner | 40 | 0 |
| nginx sends it to PHP: settings panel keys nginx didn't route (vcspassword, search, password, notifications, external, conpherence, an unknown key; page and workflow) | 56 | 0 (now `this settings panel` 16, `a settings edit page outside the menu` 12) |
| nginx sends it to PHP: `/settings/query/...`, `/settings/builtin/global/...`, `/people/invite/` and the rest | 28 | 0 (administrators' `global default settings` 3, `a saved search query` 1, `the invites of an install` 1) |
| a workflow request (settings panels) | 60 | 0 |
| people search posts which aren't form posts, `createdStart`, the relevance order, the logs' advanced search | 13 | 13 |
| total (URLs) | 293 (164) | 46 (37) |

Visitors: 108 → 0 (AnyOwner and NoOwner 48, browse dialogs 20, panels 28, settings list 10, invites 2: the login page or the "Login Required" dialog, as PHP).

Ported:

1. **AnyOwner and NoOwner datasources** (`/typeahead/class/PhabricatorPeople{Any,No}OwnerDatasource/`, `datasource.rs`): the fixed `anyone()` and `none()` tokens, filtered against the query's tokens as PHP's function datasources are, for visitors too.
2. **Browse dialogs of the people datasources with functions** (`datasource/browse.rs`): users and functions, owners, `viewer()`, `anyone()`, `none()`: their titles and placeholders, the "Reference: Advanced Functions" footer of datasources with functions, the functions' attributes ("Function", their descriptions, `members()`'s "Select project members."), selections; a selection outside the page of results gets PHP's 404. More than a page of results: the first hundred and PHP's "More Results" link (`replaceQueryParam()` of `offset`, `format`, `q`, `raw` on a URI without a query string; queries `PhutilURI` would encode go to PHP).
3. **Settings workflow clicks** (`settings/mod.rs`, `settings/phabricator.rs`): a click on a panel of the menu (`__wflow__`, `__ajax__`, `__metablock__`, `__csrf__` and nothing else) gets the edit engine's dialog for edit engine panels (`WIDTH_FULL`, the panel's name, its form with the hidden `editEngine`, "Save Changes") and the page itself for list panels (email, email preferences, MFA, SSH keys, activity, API tokens, sessions, temporary tokens) with the request's metadata block. Other parameters (`__form__`, anything which could be a write), managed users' panels and the modern style stay PHP's.
4. **Unknown panel keys**: PHP's `selectFilter()` falls back to the first panel, an edit engine whose `pageKey` isn't a page: its 404 for unknown keys and the panels Mozilla removed (notifications, conpherence, vcspassword); `search` and `extra` (edit engine pages outside the menu; `extra` is the default page `newPages()` always adds) stay PHP's.
5. **The settings list's queries** (`/settings/query/<key>/`): users' redirect to their own settings; administrators' `all` as `/settings/`, other queries and posts PHP's.
6. **Global default settings** (`/settings/builtin/global/[page/<key>/]`): users get PHP's policy exception ("Unknown Object (VOID)", only administrators edit builtins) when no global defaults are stored; when they are (`builtinKey = 'global'`), PHP's exception names them ("Settings N"), so PHP answers; other builtins 404; administrators' form PHP's.
7. **Invites** (`/people/invite/[query/<key>/]`): PHP's 403 for users who aren't administrators (pages and posts); administrators' list PHP's.

What stays PHP's: authentication panels (password, external accounts) and their workflow clicks, the `search` page, administrators' global defaults, settings searches and invites, people search posts which aren't form posts, `createdStart`, the relevance order, the logs' advanced search, browse pages past the first and typed functions, and the error page of a visitor's `viewer()` selection (Rust answers the 404, outside the results, but PHP draws a visitor's Ajax 404: the corpus counts it as left to PHP), and stored global defaults and `extra` (see the security review's fixes below).

Evidence: `parity/web-writes/people-tail-4-alice.json` (new, 93 scenarios: 87 same, 6 left to PHP) and `parity/web-writes-public/people-tail-4-anonymous.json` (new, 59: 58 same, 1 left to PHP); page-compare's `people-tail-4` (alice) and `people-tail-4-anonymous` (visitors) lists, every page the same; tests `typeahead.rs` (`typeahead`, `browse`, `browse_more_results`), `styles.rs` `settings_workflows_unknown_panels_and_global_defaults_render_in_the_phabricator_style`, `settings.rs` `bots_settings_and_unknown_panels`, `anonymous.rs` (users-only dialogs, visitors' Login Required), each confirmed failing without the change.

## Harbormaster's tail 5: standalone log fragments, steps without an ID, plan creation's exception, PHP's capability keys (`wip/harbormaster-tail-5`)

From `rust-port` 1a0c5f19ae (`fabrique-20261229.1`), on fresh copies of the dump (`cebu-20261216.sql`), release builds (the tag's binary, then the branch's), the same steps in the same order before and after: a private copy, `fallback-sweep.py --harbormaster --viewers alice,admin,emilio` (pages, the bots' reads in JSON and form encoding, their writes on 40 diffs, everything again); a public copy after `seed-public-install.sh`, `--harbormaster --viewers alice,anonymous`.

| Census (requests left to PHP) | before | after |
|---|---|---|
| `--harbormaster`, users (private copy) | 51 of 7,959 | 5 of 7,942 |
| `--harbormaster`, visitor (public copy) | 16 of 899 | 0 of 900 |
| `--harbormaster`, alice on the public copy | 852 of 2,557 | 854 of 2,564 (852 + 2: the favicon and the race, below) |

| Reason, `--harbormaster` | before | after |
|---|---|---|
| a page without its Phabricator style (log fragments asked as pages: `/harbormaster/log/render/1/`, `$2-4`) | 16 (+8 on the public copy) | 0 |
| logged out (visitors' log fragments) | 8 | 0 |
| (not routed) steps without an ID (`/harbormaster/step/{add,edit,delete}/`) | 18 (+12) | 0 |
| (not routed) an edit action (`/harbormaster/plan/edit/form/default/`) | 6 (+4) | 0 |
| viewers who can't create build plans (`/harbormaster/plan/edit/`) | 4 (+2) | 0 |
| internal error: `queryautotargets` racing another for the new autoplan (MySQL's duplicate key; PHP fails the same way, then finds the plan) | 7 (+1) | 5 (+2) |
| a favicon PHP composes (alice on the public copy, after the bots' writes gave her notifications: the favicon with the unread dot, which PHP composes with GD once and caches; checked: once PHP has drawn one page for her, Rust serves `/B1`) | 833 | 852 |

The last pass's figure (93 of 7,900, `wip/harbormaster-tail-4`) counted 85 requests as not routed, among them plan edit pages the sweep then misread; at the tag the same steps give 51.

Ported:

1. **Standalone log fragments** (`harbormaster/log_render.rs`): `/harbormaster/log/render/<id>/[$<lines>]` asked as a page is PHP's "Standalone Log Fragment" (the fragment's table, its metadata first, in a blue box under the crumbs Harbormaster > Build Log N > Fragment), for users and logged-out visitors of public installs (`PublicPostViewer`; the visitors' Ajax posts of the log view's script too). PHP's 404 is shown to visitors.
2. **The plan's policy exception** of a log's build (`plan::hidden_plans_check`, as on the log page): in the page and in the Ajax answer, which before this branch rendered the lines to a user who sees the build but not its plan (PHP raises: `HarbormasterBuildLogQuery` loads the targets, builds and plans with its raising). Visitors: the login page, PHP's.
3. **Steps without an ID** (`step_forms::without_id`, routed): PHP's 404 for users, whatever the method; the login page for visitors (the controllers aren't public).
4. **The creation form of plans** (`forms::create_page`): viewers without "Can Create Build Plans" get the edit engine's policy exception ("Unknown Object (????)", the capability's policy explained); `form/default/` (routed) is the builtin form, posting to itself; other form keys stay PHP's (the engine isn't configurable: PHP's 404).
5. **PHP's capability keys**: `harbormaster.plans` (Rust read `harbormaster.plan.create`) and the misspelled `harbomaster.plan.default.view` (Rust read `harbormaster.plan.default.view`), in the web form, `harbormaster.buildplan.edit`, the autoplan of `queryautotargets` and `shouldAllowPublicPolicySetting()`: configured policies were ignored.
6. **The logged-out chrome's login link** (`viewer.rs`, `phui/page.rs`): paths with `$` are escaped (`%24`) as PHP escapes them; they went to PHP ("a login link Rust can't encode"), which kept visitors' log line ranges PHP's.

What stays PHP's, and why:

- **HTTP steps in the worker** (a request can't be taken back), `willStartBuild()` of "Abort Older Builds", "Wait for Previous Builds" of commits (as in tail 4).
- Census artefacts: the composed favicon (PHP's GD image, once per install and unread state), `queryautotargets` losing the race for the new autoplan (once per install).
- Visitors' fragments of logs whose plan they can't see (PHP's login page), invalid CSRF tokens on fragment posts (PHP checks none: PHP answers), forms of plans other than `default`.
- MFA, passwords, OAuth, one-time tokens, API tokens, `conduit.connect` and `conduit.getcertificate`: PHP's by rule; `/config/` out of scope.

Evidence: page-compare's `harbormaster-tail-5` (15 pages after `seed-harbormaster-tail-4.py` and `seed-harbormaster-tail-5.py`, whose logs' IDs it reads from the copy: the dump's logs, a log of "Admin Build" (administrators only) and of "Open Build", their line ranges and log pages, the steps without an ID, the creation form and `form/default/`) as alice and admin, `harbormaster-tail-5-anonymous` for visitors of a public copy; `parity/web-writes/harbormaster-tail-5.json` (6), `-alice.json` (6) and `parity/web-writes-public/harbormaster-tail-5-anonymous.json` (7). Tests: `styles.rs` (`log_fragments_render_in_the_phabricator_style`, `plan_creation_follows_the_application_settings`, `logged_out_visitors_get_the_login_page`), `apps/harbormaster/tests/plan_edit.rs` (`reads_the_application_settings_under_phps_keys`), `autotargets.rs` (`new_autoplans_take_the_default_view_policy`), `phab-policy` (`build_plans_default_view_allows_public`); each fails without its fix.

Checks: parity-all on fresh fab70/fab71: writes 1785 / 55 / 0 (1840), web-writes 3046 / 131 / 0 (3177), verdicts == scenarios; the public corpus `harbormaster-tail-5-anonymous` 7 / 0 / 0. page-compare on fresh copies: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, realdata 518 / 31 / 4 (after `seed-herald-tail.py`), realdata-anonymous 786 / 12 / 5 (every DIFFERENT is D9115's); harbormaster-tail 33 / 0 / 0, -2 29 / 0 / 0, -4 41 / 2 / 0, -5 15 / 0 / 0, as alice and as admin; on the public copy harbormaster-tail-3 13 / 0 / 0 (visitor, alice, admin), -4-anonymous 43 / 0 / 0, -5-anonymous 15 / 0 / 0 (visitor, alice, admin). nginx routing 560 ok / 0, fmt, clippy clean, workspace tests 2323 passed (the two tests that expected the old fallback updated, then the crates rerun).

## Projects' tail 4: the picture form, new projects' policies, visitors' advanced search (`wip/projects-tail-4`)

From `rust-port` 1a0c5f19ae (`fabrique-20261229.1`), on fresh copies of the dump (38 projects, no subproject, milestone, space, custom field or workboard), with `fallback-sweep.py --projects` as alice, admin, emilio and valentin, and as `anonymous` and `nobody` on a fresh public copy (`seed-public-install.sh`).

Before (release build of the tag):

| Census | Requests | Fall back | Reasons |
|---|---|---|---|
| `--projects`, users | 6,698 | 147 | the project picture form 143 (38 pages), `project.query`'s offset 2, policies of new projects 2 |
| `--projects`, visitors | 1,846 | 2 | "logged out": the advanced search 2 |

Ported:

1. **The project picture form** (`project_picture.rs`, `PhabricatorProjectEditPictureController`'s `GET` in the Phabricator style). PHP lists `resources/builtin/projects/v3/` with `FileFinder`, which runs `find -L . -type f`: the directory's entries in the order the file system reads them (hash order on ext4, which differs from one file system to another), not sorted. Rust reads the same directory of PHP's tree, next to the configuration (`PHAB_CONFIG_DIR/../../resources/...`, the app volume it already mounts for Celerity's map), with `read_dir()`, which gives the same `readdir()` order on the same directory; links are followed and broken ones skipped as `find -L` does; a subdirectory, an unreadable directory or a name which isn't UTF-8 is PHP's. Then the current picture (a file whose visibility Rust can tell, transformable), each builtin image (`loadBuiltin()`'s key), the default picture (the icon's image), the "Use Icon and Color" form posted to `/file/compose/` (`PhabricatorFilesComposeIconBuiltinFile`'s key `compose(icon=…, color=…)`, the color mapped as `getDisplayIconComposeColor()` maps grey and checkered), the icon composer's form and the upload form; the project menu with "Manage" selected, no crumbs, the title alone. Builtin images which don't exist yet are PHP's (`loadBuiltin()` writes them, the icon and color one composed with GD): once PHP drew a form, Rust draws them all. The project query's policy exception comes first (`editable()`), as before for posts.
2. **`project.edit` creating root projects with their policies** (`edit.rs`, `check_new_policies()`): `validatePolicyTransaction()` with the object of `initializeNewProject()`, whose member list is empty (`attachMemberPHIDs(array())`): the edit's members are only a hint to `PhabricatorProjectMembersPolicyRule`, which Rust leaves to PHP, so a view or edit policy the actor doesn't pass excludes them. When the other transactions raise no error of their own (`editor::new_project_is_valid()`), the policy errors are PHP's whole answer; with other errors (a taken or missing name) it stays PHP's. The policy transactions have no old value (`getTransactionOldValue()` returns null for new objects); new objects scramble no file secret.
3. **`project.query`'s `offset`** (`legacy_query.rs`): `setOffset()` with `executeWithCursorPager()`'s limit: `execute()` loads until `offset + limit + 1` projects are visible and skips the first `offset` (hidden projects aren't counted; the overheating limit is PHP's). Offsets which aren't non-negative integers stay PHP's.
4. **Visitors' advanced project search** (`project_search.rs`): `/project/query/advanced/` for logged-out visitors of a public install, the form of the empty query PHP saves for them too (as users get it); builtin and named queries' forms stay PHP's.
5. **The Administrators and No One policies on project pages** (`project_profile.rs`, `project_policy()`): the global policies' names and icons (`getGlobalPolicyName()`, `getIcon()`: `fa-eye`, `fa-ban`): the profile, Manage and members pages and hovercards of the groups BMO creates with these policies, which the census found once Rust created them (5 requests of project 39 as admin).

After (release build of the branch, fresh copies; the census now has PHP draw the picture form of the first project of each icon and color first, as real installs have the builtin images):

| Census | Requests | Fall back before | Fall back after |
|---|---|---|---|
| `--projects`, users | 6,698 | 147 | 0 |
| `--projects`, visitors | 1,846 | 2 | 0 |
| project pages (`--only '/(project\|tag)/'`), users, after the census writes | 1,312 | 5 | 0 |
| project pages, visitors | 644 | 0 | 0 |

What stays PHP's, and why: the picture form's posts other than the default picture (GD thumbnails), uploads, the form before PHP wrote its builtin images, the modern style and workflow requests; new projects whose policies exclude the actor together with other errors (their order among the other types' errors), policies of subprojects and milestones, the members' object policy, custom and unknown policies, policy and member changes on existing projects, `project.query`'s `icons`; spaces, subtypes and custom fields (no data).

Evidence: `parity/writes/projects-tail-4-alice.json` (15: offsets, new groups with policies which exclude alice, with her own, with the members' join policy, a project policy she doesn't pass; 4 left to PHP: a non-numeric offset, a taken name, no name, the members' view policy), `parity/writes/projects-tail-4.json` (3, as admin: BMO's group creation, a group admin can't see, an unknown join policy left to PHP), `parity/writes/projects-tail.json`'s group creation now Rust's, `parity/web-writes/projects-tail-4-alice.json` (10 `GET`s of picture forms, with the builtin images PHP wrote seeded by each scenario: a current builtin picture offered twice, a missing file, a grey project and a group, a project alice can't edit, one which doesn't exist; left to PHP: the grey project's icon and color picture PHP must compose, and on a fresh copy the form before any builtin exists), `parity/web-writes-public/projects-tail-4-anonymous.json` (5: the advanced search with and without a session, a builtin's form left to PHP, a picture form's login page); page-compare lists `projects-tail-4` (8, alice and admin) and `projects-tail-4-anonymous` (3). Tests: `styles.rs` `project_picture_forms_render_in_the_phabricator_style`, `projects_of_administrators_render_in_the_phabricator_style`, `logged_out_visitors_get_the_login_page` (the advanced search), `project_picture` unit tests (directory order, links, subdirectories, compose colors), `apps/project` `creates_projects_with_policies_like_php`, `compose_icon_keys_match_php`, `legacy_query.rs` `filters_by_name_order`.

Checks: full run on fresh fab65, fab66 (cebu, 2026-12-29): writes 1799 / 59 / 0 (1858 = 1840 + 18), web-writes 3042 / 133 / 0 (3175 = 3165 + 10), verdicts == scenarios, 0 DIFFERENT; page lists on fresh copies: alice 865/1/4, admin 929/5/4, common 65/14/0, realdata 518/31/4, realdata-anonymous 786/12/5 (every DIFFERENT D9115's, unchanged), projects-tail 13/0/0, projects-tail-2 13/0/0, projects-tail-4 8/0/0 (alice and admin each), projects-tail-2-anonymous 26/0/0, projects-tail-4-anonymous 2/1/0; workspace tests 2325 passed, 0 failed; `cargo +nightly fmt --check` and clippy `-D warnings` clean; nginx routing 556 ok, 0 non-ok.

## Search and saved queries, fifth pass (`wip/search-tail-5`)

From `rust-port` 2b0bc67e22, on fresh copies of the dump (`cebu-20261216.sql`), release builds, the same steps before and after: a private copy (`fallback-sweep.py --viewers alice,admin,emilio,valentin --search-forms`, then `--search-actions`) and a copy made public by `seed-public-install.sh` (`--viewers anonymous,nobody --search-forms`, then `--system`).

| Census (requests left to PHP) | before | after |
|---|---|---|
| `--search-forms`, users | 237 of 1,447 | 129 of 1,447 |
| `--search-forms`, visitors | 150 of 688 | 58 of 688 |
| `--search-actions`, users | 428 of 9,585 | 162 of 9,585 |
| `--system`, visitors | 140 of 4,766 | 124 of 4,766 |

| Reason | before | after |
|---|---|---|
| edits without effect (subscribing again to files and Herald rules, users) | 266 | 0 |
| a datasource not ported (not routed: build statuses, build plans, document types; users / visitors) | 85 / 40 | 25 / 10 (build initiators, user log types) |
| a saved search query (advanced searches of twelve engines; users / visitors) | 56 / 14 | 20 / 4 (Conduit log, webhooks, people logs, settings / webhooks) |
| a saved feed, flag, notification query (their advanced searches, users) | 12 | 0 |
| logged out (visitors' Saved Queries pages, advanced searches of dashboards, panels, portals, projects, webhook lists) | 54 | 2 (the fulltext engine's Saved Queries) |
| searches which might be jumps (`--system`, visitors: `r <name>`) | 20 | 4 (`PHID-USER-none`) |

Ported:

1. **Subscriptions without effect** (`apps/files/src/editor.rs`, `apps/herald/src/editor.rs`): subscribing again to a file or a Herald rule, or unsubscribing from one the viewer doesn't follow, does what PHP's editor does with `setContinueOnNoEffect(true)`: no transaction, the object saved (`dateModified`), a publish task without transactions, PHP's answer (the workflow's JSON, the plain post's redirect). Mutes without effect stay PHP's.
2. **Advanced searches** (`query/advanced/`, `diffusion::search::empty_advanced`) of applications, Conduit methods, bulk jobs, buildables, builds, build plans, Herald rules, mail, feed, flags, notifications and Spaces: the empty query saved under PHP's key (parameters in the order of the engine's fields), the form alone; `?query=<builtin>` draws the builtin query's form.
3. **Logged-out visitors**: the Saved Queries pages of the engines whose lists Rust draws for them (`search_page::manage_with`: the builtins PHP gives visitors, no "Edit Queries..."; engines with a global named or pinned query stay PHP's), the advanced searches of dashboards, panels, portals and projects, the webhook lists.
4. **Typeaheads**: `HarbormasterBuildStatusDatasource` (PHP's spec map, by name), `HarbormasterBuildPlanDatasource` (PHP's inverted `withDatasourceQuery()`: every plan the viewer sees whatever was typed, disabled ones closed), `PhabricatorSearchDocumentTypeDatasource` (the document types of the applications the viewer can use); nginx routes them.
5. **`r <text>` jumps** (`system/search.rs`): the one repository the viewer sees whose Ferret index matches (its `getURI()`), the repository search otherwise, as `DiffusionDatasourceEngineExtension`; texts PHP's compiler rejects stay PHP's.

Checked, unchanged: a buildable whose revision, diff or commit the viewer can't see is PHP's 404 (users and visitors, on a copy), which Rust already answered; `Lookup::Missing`'s comment says so.

What stays PHP's, and why:

- `HarbormasterBuildInitiatorDatasource` (it needs Herald rules' datasource), `PhabricatorUserLogTypeDatasource`; the advanced searches and Saved Queries pages of the Conduit log (Conduit's application menu), webhooks (Herald's menu), people logs and settings; engines without UI (`differential/diff`, `feed/transactions`, Harbormaster artifacts, logs, steps, targets: Rust's 404s, not routed); the sync log.
- Users' mutes, subscriptions and custom policies of commits and build plans (their editors aren't ported); mutes without effect.
- `PHID-USER-none` and other PHID jumps; `s <symbol>` jumps; the typeahead help pages PHP hasn't cached; Conduit documentation pages PHP fails to render for visitors.
- `almanac.*.search`, `calendar.event.search` (not ported) and `bmoexternalaccount.search` without a list; every other `*.search` method answers in Rust for alice and admin.
- MFA, passwords, OAuth, one-time tokens, API tokens, `conduit.connect` and `conduit.getcertificate`: PHP's by rule; `/config/` out of scope.

Evidence: `parity/web-writes/search-tail-5-alice.json` (5, all same) and `parity/web-writes-public/search-tail-5-anonymous.json` (6, all same), `parity/ajax/search-tail-5-typeaheads.json` (21, same as alice, admin and a visitor), page-compare's `search-tail-5` and `search-tail-5-anonymous`; tests `styles.rs` `advanced_searches_save_phps_empty_queries`, `logged_out_visitors_get_saved_queries_pages_and_advanced_searches`, `list_pages_have_their_saved_queries_pages`, `repository_searches_jump_to_the_one_repository_they_find`, `typeahead.rs` `build_and_document_type_typeaheads`, `web_edit.rs` `files_and_herald_rules_are_subscribed_and_muted_through_their_editors`, each failing on the previous code; nginx routing checks.

Checks: Branch release build (a5e5318889): full `parity-all.sh` on fresh fab70 and fab71: writes 1785 / 55 / 0 (1840), web-writes 3054 / 128 / 0 (3182: the 5 new scenarios all same, 3 older ones now Rust's), verdicts == scenarios. page-compare on the private copy: alice 865 / 1 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, realdata 518 / 31 / 4 (after `seed-herald-tail.py`); search-tail-2 10 / 3 / 0, -3 16 / 0 / 0, -4 29 / 3 / 0, -5 50 / 0 / 0, as alice and as admin; on the public copy (session `none`): realdata-anonymous 786 / 12 / 5, search-tail-3-anonymous 27 / 1 / 0, -4-anonymous 11 / 0 / 0, -5-anonymous 39 / 0 / 0; every DIFFERENT is D9115's. `search-tail-5-anonymous.json` 6 / 0 / 0 and the typeaheads corpus 21 / 0 / 0 on the public copy. Workspace tests with MySQL 2327 passed / 0 failed (three older tests which expected the old fallbacks updated), nginx routing 564 ok / 0 non-ok, fmt and clippy clean.

## Differential's tail 7: D9124's view options, diffs without a revision, the relationship selectors' searches, cached inline contexts, unchanged tokenizers (`wip/differential-tail-7`)

From `rust-port` 4c9319fbfa (`fabrique-20261229.2`), on fresh copies of the dump (`cebu-20261216.sql`), release builds, the same steps before and after: a private copy (`fallback-sweep.py --viewers alice,admin,emilio,valentin --ajax`, then `--differential`) and a copy made public by `seed-public-install.sh` (`--viewers anonymous --ajax`, then `--differential`). The census now also asks the parent and child selectors' searches (`differential_source_queries()`: the first 40 revisions, each selector, `D<id>`, a title word and a PHID, filters `all` and `open`, the revision excluded), which the tag's census didn't: they are counted apart below. emilio's reviewer write corpus (`--write-corpus emilio`, 1,420 scenarios on the real revisions) was run through `web-write-parity.py` on the tag build: 1,372 same, 47 left to PHP (all "list changes without effect": "add a subscriber" on revisions emilio already follows), 1 transient (a saved query of a concurrent request, same when run again).

| Census (requests left to PHP) | before | after |
|---|---|---|
| users `--ajax` | 32 of 12,429 | 0 of 12,429 |
| users `--differential` (without the selectors' searches) | 27 of 34,545 | 2 of 34,545 (the census's concurrent Conduit writes) |
| users, the selectors' searches | 1,920 of 1,920 | 300 of 1,920 |
| visitors `--ajax` | 0 of 3,201 | 0 of 3,201 |
| visitors `--differential` | 0 of 4,818 | 0 of 4,818 |
| emilio's write corpus | 47 of 1,420 | 0 of 47 rerun (30 of them compared: same) |

| Reason | before | after |
|---|---|---|
| fulltext queries (the selectors' searches) | 1,620 | 0 |
| relationships which don't load (searches from a revision the viewer can't see) | 300 | 300 |
| inline comments PHP can't read the context of (D9124's view options, Ajax and page) | 44 | 0 |
| the changesets of a diff without a revision | 9 | 0 |
| list changes without effect (write corpus) | 47 | 0 |
| internal errors (the census's concurrent Conduit writes) | 6 | 2 |

Ported:

1. **D9124's view options** (`changeset_view.rs`): `DifferentialChangesetViewController` saves the view state (`newViewStateFromRequest()`) before it loads the inline comments' context, then fails with a `TypeError` (a comment on the new side of a deleted file). For a user, Rust now saves the same `differential_viewstate` row when that failure is the reason, then answers PHP's error (the page, the Ajax error or the workflow dialog, as before for requests without changes); any other fallback still writes nothing. Visitors' state stays ephemeral.
2. **The changesets of a diff without a revision** (`diff_page.rs`, `error_pages.rs`): PHP's `DifferentialChangesetListController` fails twice (`PhabricatorDataNotAttachedException` while drawing, then while drawing the error), which `PhutilAggregateException` reports on the bare unhandled exception page: Rust draws it byte for byte for `/differential/diff/<id>/changesets/` and `query/all/` (only the diff's author sees such a diff); parameterized requests stay PHP's.
3. **The relationship selectors' searches** (`relationships.rs`, `system/fulltext.rs`): with a query, `PhabricatorSearchRelationshipSourceController` lists the revision the query names (`queryObjectNames()`: `D123` or `d123` as `canLoadNamedObject()` reads it, `(int)` saturating; a revision PHID), which the exclusion doesn't drop, then `PhabricatorSearchDocumentQuery`'s results: the Ferret engine's documents of revisions the filter selects (`created` and `assigned` the viewer's open revisions, `open`), without the excluded one, visible ones only, 100 at most, as handles (`D<id>: <title>`, `/D<id>`). Queries PHP's compiler rejects stay PHP's.
4. **Cached inline contexts** (`changeset_inlines.rs`, `inline_edit.rs`): the editor (`op=edit`) of a comment whose context PHP cached (`cache_general`, `inline(<PHID>).context(v1)`) shows the cached context, as PHP reads it (`newFromCacheData()`: the head, body and tail lines by their offsets); an entry which doesn't unserialize is a miss (PHP's `PhabricatorKeyValueSerializingCacheProxy`), unusual entries (a serialized `false`, which PHP's typed setters reject, lines which aren't lists) stay PHP's.
5. **Tokenizers posted unchanged** (`web_edit.rs`, `revision_edit.rs`): `getValueForTransaction()` of an edge field whose value equals its initial value is an empty edge value, which PHP's editor finds without effect: the "Action Has No Effect" dialog, "Post as Comment" with a comment, the continue posts, as for other lists without effect.

Review fix (independent security review, one low): `document_query()` ran each type's whole Ferret select again for every page PHP's `need - count` pager asks for, so a search whose first results are visible and the next hidden ran hundreds of full selects in one request. Each type's results are now read once per request (`type_lists()`) and paged in memory with PHP's exact logic (per type `LIMIT offset + limit`, the stable sort, the offset), the handles loaded in windows doubling up to the overheat limit: the same results, one select per type (`searches_past_hidden_revisions_run_the_engine_once`: 52 selects before, 1 after).

What stays PHP's, and why:

- The selectors' searches from a revision the viewer can't see (PHP's policy dialog as JSON; only hand-made requests reach it, browsers never draw the selector of a hidden revision); queries PHP's compiler rejects; commit selectors.
- A serialized `false` or other unusual cached contexts (PHP's `TypeError`).
- The changesets list of a diff without a revision with parameters (saved queries, orders).
- The census's concurrent Conduit writes (two requests of the census racing each other).
- MFA, passwords, OAuth, one-time tokens, API tokens, `conduit.connect` and `conduit.getcertificate`: PHP's by rule; `/config/` out of scope; Mercurial.

Evidence: `parity/web-writes/differential-tail-7-alice.json` (31 scenarios: the selectors' searches by word, phrase, function, negation, monogram, lower case monogram, PHID, hidden and missing monograms, leading zero, filters and exclusion; D9124's view options, page and Ajax; alice's diff without a revision; the editor of a draft whose context PHP cached, whose cache differs from the file, whose cache is a serialized `false`; tokenizers posted unchanged, alone, with a comment, continued, with an accept: 29 same, 2 left to PHP, 0 different on the branch build), page-compare's `differential-tail-7` and `differential-tail-7-anonymous`; tests `styles.rs` (`the_authors_pages_render_in_the_phabricator_style`, `logged_out_visitors_get_phps_404s_and_lists`), `relationships.rs` (`the_source_lists_revisions_like_php`), `inline_edit.rs` (`the_editor_shows_phps_cached_context`), `web_edit.rs` (`lists_posted_unchanged_have_no_effect`), unit tests in `relationships.rs` and `web_edit.rs`; each new test fails on the tag's sources.

Checks: Branch release build (bc333e47d4): workspace tests with MySQL 2338 passed / 0 failed (2335 at the tag), `cargo +nightly fmt --check` and clippy `-D warnings` clean, nginx routing 565 ok / 0 non-ok (no new route). Full `parity-all.sh` on fresh fab65 and fab66: writes 1799 / 59 / 0 (1858, as at the tag), web-writes 3091 / 132 / 0 (3223: the 31 new scenarios 29 / 2 / 0, the others as at the tag), verdicts == scenarios. Page-compare on a fresh fab65: alice 866 / 0 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, then `seed-herald-tail.py` and realdata 518 / 31 / 4, differential-tail-3 18 / 0 / 0, differential-tail-4 23 / 0 / 0, differential-tail-6 17 / 0 / 0 and differential-tail-7 4 / 0 / 0, as alice and admin; on a fresh public fab66 (session `none`): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5, differential-tail-6-anonymous 11 / 0 / 0, differential-tail-7-anonymous 2 / 0 / 0. Every DIFFERENT is D9115's.

## Herald's tail 4: rules of every adapter, rule transcripts, webhooks (`wip/herald-tail-4`)

From `rust-port` 4c9319fbfa (`fabrique-20261229.2`). The dump's rules are all revision rules (27 enabled, all evaluated by Rust) and it has no webhook: the dump alone left 21 of 13,158 requests to PHP (`herald-tail-3`'s after). To see what Herald's other adapters cost, `seed-herald-tail-4.py` adds, through PHP's forms, a tagged webhook and rules of every adapter (commits global and personal, projects, outbound mail, calendar events, Herald rules, diffs, a commit object rule); `fallback-sweep.py --herald` now also asks the lists' advanced searches and Saved Queries, the webhooks' forms, dialogs and requests, and posts personal rules unchanged as their authors.

`--herald` on fresh seeded copies of `cebu-20261216.sql` (alice, admin, emilio, valentin; 13,617 requests each run):

| Reason (requests left to PHP) | before (tag, fresh fab71) | after (fresh fab70) |
|---|---|---|
| a Herald rule of an adapter not ported (pages, edit forms, unchanged saves of H29-H37) | 54 | 0 |
| a transcript of an adapter not ported (rule transcripts' views) | 72 | 12 (the rules, fields and profile views of a rule transcript where a rule about rules ran) |
| an object Herald rule (H38's page, form, dialogs) | 20 | 20 |
| names of objects Rust doesn't look up (test console, commits) | 16 | 16 |
| a saved search query (the webhooks' advanced search and Saved Queries) | 8 | 0 |
| tagged webhooks | 4 | 0 |
| the webhook creation form | 4 | 3 ("viewers who can't create webhooks": PHP's policy exception for non-administrators) |
| an action the Herald adapter doesn't have (H21) | 1 | 1 |
| total | 179 | 52 |

Visitors (`--viewers anonymous,nobody`, fresh public copy seeded): 10 of 6,344 requests after (the webhook's page and its three dialogs: "logged out"; H38: object rule); before, on the unseeded public copy, 0 of 6,120.

Ported (Phabricator style):

1. **Rules of every adapter** (`herald/rule_page.rs`, `herald/mod.rs`): their pages, with the other adapters' fields (commits, diffs, projects' exact projects and description, mail subjects, event names, and the content type and rule type fields of rules about rules, named from their value maps as `HeraldTokenizerFieldValue` names them) and actions (auditors, the rule author as auditor, comments, block messages, mail routing).
2. **Their editor** (`herald/rule_edit.rs`, `herald/rule_form.rs`): forms of existing rules and saves (create and edit) of global and personal rules, with the fields and actions their catalog offers which the rule pages describe (`Support`), PHID-list targets as `array_keys` (`willSaveActionValue()`), a repetition policy the adapter lacks replaced by its first (`head_key()`); the existing editor writes them. Tokens of the adapter and rule type datasources.
3. **Bug found by the corpus**: creating a rule about rules (or enabling one again) made PHP's Herald evaluate it on itself (its transcript has the rule's fields); the editor only refused when such a rule was already enabled. Both are now PHP's before anything is written.
4. **Rule transcripts' transaction views** (`herald/transcript.rs`, `rule_page::load_rule_titles()`): titled as on the rule page, without "Show Details", whatever ran (the view shows nothing else).
5. **Webhooks**: tagged webhooks' pages (the "Tags" panel, `revision_view::tag_list()`, shared with revisions), the creation form (`GET`) for viewers who may create webhooks, the advanced search (PHP's empty query saved) and Saved Queries page, with Herald's application menu (`search_page::controller_menu_of()`).
6. **The last security review's notes**: comments of `object_subscriptions.rs` and the Herald editor; `build_plans()` pages through plans; a test that advanced searches of applications the viewer can't use write nothing.

What stays PHP's, and why: object rules (their policy is the trigger object's; PHP's target step); the test console about commits (the resolver and the commit adapter's fields); views of rule transcripts where a rule ran other than `xactions/`; H21's form; visitors' webhook pages and dialogs; the modern style's saves of other adapters; mutes without effect.

Sites (`fallback-sites.py`): 3,892 → 3,894, Herald 196 → 198 (the new guards: rules about rules saved enabled, unknown tags, the modern style's other-adapter forms).

Evidence: `parity/web-writes/herald-tail-4.json` (11: rules of six adapters created, form errors, an edit and its form, disabling, a rule about rules created and one enabled) 9 same, 2 left to PHP, 0 DIFFERENT; `herald-tail-4-alice.json` (4: personal commit, mail and project rules, a global rule refused) 4 same; `web-writes-public/herald-tail-4-anonymous.json` (4) 3 same, 1 left to PHP. page-compare's `herald-tail-4` (53 pages: the rules' pages, forms and dialogs, the webhook's pages and forms, the rule transcripts' transaction views) same as alice (52, the creation form PHP's) and admin (53); `herald-tail-4-anonymous` 52 same, 1 PHP's (the webhook's page).

## Diffusion's tail 8: commit timelines with comments, subscribers and project tags (`wip/diffusion-tail-8`)

From `rust-port` a3975f50e3 (`fabrique-20270102.1`). On the dump alone the seventh pass's after census is where this one starts (users 368 of 2,645, visitors 0 of 1,296), and every request left is PHP's by rule or by host: Mercurial, R3's working copy outside the repositories' directory, R1's `hg` pages and commit edits, the symbol search, the sync log's export, a malformed `lastmodifiedquery`. The dump's commits have no transaction but the import's, where real commits get comments, subscribers and tags, so the census ran on fresh copies seeded with the new `seed-diffusion-tail-8.py` (through PHP's `diffusion.commit.edit`: R2's 101 gets a subscriber, a project and alice's comment; 102 alice's comment, two projects and admin's remarkup comment, then a project and a subscriber removed): `fallback-sweep.py --diffusion --file-ajax` as alice and admin on a private copy (fab67), as `anonymous` and `nobody` on a copy made public by `seed-public-install.sh` (fab66), the tag's release build then the branch's, on the same copies.

| Census (requests left to PHP) | before | after |
|---|---|---|
| `--diffusion --file-ajax`, users (alice, admin), seeded | 376 of 2,645 | 368 of 2,645 |
| `--diffusion --file-ajax`, visitors (`anonymous`, `nobody`), seeded | 8 of 1,296 | 0 of 1,296 |

| Reason (`--diffusion --file-ajax`) | before users / visitors | after users / visitors |
|---|---|---|
| commits with projects (R2's 101 and 102, `/R2:` and `/diffusion/2/commit/`; behind it "commits with other transactions" and "several transactions") | 8 / 8 | 0 / 0 |
| Mercurial repositories | 251 / 0 | 251 / 0 |
| a working copy this host doesn't have (R3) | 97 / 0 | 97 / 0 |
| commits of other repositories (commit edits of R1's hg commits) | 10 / 0 | 10 / 0 |
| a binary this host lacks (R1's manage pages, `hg`) | 4 / 0 | 4 / 0 |
| (not routed) the sync log's export | 2 / 0 | 2 / 0 |
| Diffusion pages Rust doesn't draw (`/diffusion/symbol/main/`) | 2 / 0 | 2 / 0 |
| paths which are not a map (`lastmodifiedquery` with `{}`) | 2 / 0 | 2 / 0 |

Ported:

1. **Commit timelines** (`revision_view/timeline.rs`, `load_commit()`): the audit tables (`audit_transaction`, `audit_transaction_comment`) read by the revision timeline's loader, now parametrized by tables (`load_transactions()`); the import's `audit:commit` ("X committed rXY (authored by Z).", with names for authors and committers who aren't users, strength 300 as PHP's `getActionStrength()`), comments (remarkup, "Quote Comment" quoting `r<callsign><hash>` or `R<id>:<hash>`, edits and removals as on revisions), subscribers added and removed, project tags added and removed (`core:edge` 41), grouped and hidden for the viewer as `PhabricatorApplicationTransactionView` does; `diffusion.commit.state` stands alone as revisions' status does.
2. **The Tags panel** (`object_curtain.rs` `render_with()`: the controller's panels after the action list, as `PHUICurtainView` orders them), projects the viewer can't see as "Restricted Project"; the comment form's "Change Project Tags" tokens (none for logged-out visitors, who get no form).

What stays PHP's, and why:

- Audits: audit actions (accept, concern, resign, verify), auditors, the audit status in the header and the Auditors properties (none on any copy; the commit edit writes them, the page leaves them to PHP: "commit transactions Rust can't show").
- Inline comments on commits, comments mentioning users or objects (their tags name the commit as their context), timelines of more than a page.
- The commit comment form's preview and post (`/diffusion/commit/edit/<id>/comment/`, not routed), by choice: its writes would need a web-writes corpus of their own.
- Everything the seventh pass left (Mercurial by rule, R3's working copy, the symbol search, the sync log's export, malformed queries).

Evidence: page-compare lists `diffusion-tail-8` (alice, admin) and `diffusion-tail-8-anonymous` (public copy), after the seed; `styles.rs` `commit_timelines_render` in the commit page test.

## Diffusion's tail 7: commits Git no longer has, sync logs, creation and form pages (`wip/diffusion-tail-7`)

From `rust-port` 2a0176ba45 (`fabrique-20261231.3`). Census on fresh copies of `cebu-20261216.sql`, release builds (the tag's, then the branch's): `fallback-sweep.py --diffusion --file-ajax` as alice and admin on a private copy, as `anonymous` and `nobody` on a copy made public by `seed-public-install.sh`. The before census matches the sixth pass's after census exactly.

| Census (requests left to PHP) | before | after |
|---|---|---|
| `--diffusion --file-ajax`, users (alice, admin) | 405 of 2,645 (211 of 1,367 URLs) | 368 of 2,645 (187 URLs) |
| `--diffusion --file-ajax`, visitors (`anonymous`, `nobody`) | 16 of 1,296 | 0 of 1,296 |

| Reason (`--diffusion --file-ajax`) | before users / visitors | after users / visitors |
|---|---|---|
| Diffusion pages Rust doesn't draw (admin's creation pages, the sync log and its queries, symbols) | 16 / 0 | 2 / 0 (`/diffusion/symbol/main/`) |
| a commit Git can't read (R2's 101 and 102, `/R2:` and `/diffusion/2/commit/`) | 8 / 8 | 0 / 0 |
| unpublished commits (R2's 103) | 4 / 4 | 0 / 0 |
| commits Diffusion hasn't imported (`?before=` through one) | 4 / 4 | 0 / 0 |
| the pages of the repository form whose fields Rust doesn't write (Policies, Symbols) | 6 / 0 | 0 / 0 (R1's two: "Mercurial repositories") |
| the repository picture form | 3 / 0 | 0 / 0 |
| identity edit actions (`form/default/`) | 2 / 0 | 0 / 0 |
| Mercurial repositories | 247 / 0 | 251 / 0 (+ `?vcs=hg` of the two creation pages, R1's Policies and Symbols) |
| a working copy this host doesn't have (R3, outside the repositories' directory) | 97 / 0 | 97 / 0 |
| commits of other repositories (commit edits of R1's hg commits) | 10 / 0 | 10 / 0 |
| a binary this host lacks (R1's manage pages, `hg`) | 4 / 0 | 4 / 0 |
| (not routed) the sync log's export | 2 / 0 | 2 / 0 |
| paths which are not a map (`lastmodifiedquery` with `{}`) | 2 / 0 | 2 / 0 |

(The after census ran on the build before a2d881ad6f, which only renames R1's two form pages' reason from "the pages of the repository form..." to "Mercurial repositories"; the same requests.)

Ported:

1. **Commits Git doesn't have** (`diffusion/commit_page.rs`): PHP's `loadCommitState()` runs three Git queries (branches, tags, refs) and swallows their `CommandException`; when all three fail Rust asks `diffusion.existsquery` and, when it says no, draws the page PHP draws: the warning "This commit no longer exists in the repository...", no Branches/Tags properties nor the branches behavior, the "Empty Commit" (no path changes) or "Commit No Longer Exists" notice instead of the paths, no changeset formation. A failure of only some queries, an existsquery error or true, a hint in `repository_commithint` for an empty commit stay PHP's.
2. **Unpublished commits** without hold reasons (`holdReasons`/`autocloseReason`): the "Unpublished Commit · Learn More" panel and the orange "Unpublished" tag. Commits without an author date: "Authored on" with an empty date (absent, null, empty or zero; anything else PHP's).
3. **`?before=` through a commit Diffusion hasn't imported** (`file_page.rs`): PHP's `DiffusionRenameHistoryQuery::loadCommitId()` calls `getID()` on null: its unhandled `Error` page, for visitors too.
4. **Sync logs** (`diffusion/sync_log.rs`): `synclog/`, `query/all/`, `query/advanced/` (saves the empty query, as PHP) and `query/edit/`; the empty table only (an install with a sync event falls back).
5. **Repository creation** for users with "Can Create Repositories" (`diffusion/create.rs`): the chooser on `/diffusion/edit/` and `form/default/` (links keep the path), the Git form (`?vcs=git`, posting to its path). Configured forms, Spaces, no Projects, missing builtin images, `?vcs=hg`, other parameters and posts stay PHP's.
6. **The picture form** (`diffusion/picture.rs`): the builtin pictures in PHP's order, deduplicated, "Default Picture", the upload box. A repository with a picture, missing builtins, query strings stay PHP's.
7. **The Policies and Symbols pages** of a Git repository (`repository_form.rs`, `GET` without query): "Visible To"/"Editable By" (`policy_control.rs`) and "Languages" (joined by ", ") / "Uses Symbols From"; symbol sources and posts stay PHP's.
8. **The identity form's `form/default/`**: the creation form, posting to its own path.

What stays PHP's, and why:

- Mercurial (by rule): its commits, manage pages, commit edits, creation (`?vcs=hg`) and form pages.
- R3's working copy outside the repositories' directory (Rust can't see PHP's filesystem there).
- The symbol search (`/diffusion/symbol/<name>/`): PHP's external sources answer from PHP's own function and class tables.
- The sync log's export (not routed), `lastmodifiedquery` with `paths: {}` (malformed).

Evidence: page-compare lists `diffusion-tail-7` (alice, admin) and `diffusion-tail-7-anonymous` (public copy), every page compared by hand on fab65/fab66 first (0 diff lines each).

## Diffusion's tail 6: Git failures PHP lets through, missing working copies, lint, creation (`wip/diffusion-tail-6`)

From `rust-port` a529c83b4a (`fabrique-20261230.1`). Census on fresh copies of `cebu-20261216.sql`, release builds: `fallback-sweep.py --diffusion --file-ajax` as alice and admin on a private copy, as `anonymous` and `nobody` on a copy made public by `seed-public-install.sh`.

| Census (requests left to PHP) | before | after |
|---|---|---|
| `--diffusion --file-ajax`, users (alice, admin) | 446 of 2,645 | 405 of 2,645 |
| `--diffusion --file-ajax`, visitors (`anonymous`, `nobody`) | 44 of 1,296 | 16 of 1,296 |

| Reason (`--diffusion --file-ajax`) | before users / visitors | after users / visitors |
|---|---|---|
| a Git failure PHP rethrows (browse's `cat-file`) | 14 / 14 | 0 / 0 |
| a Git command which fails (raw diff parents, a commit's branches) | 12 / 12 | 0 / 0 |
| `internal.commit.search` (refs read from the working copy) | 8 / 0 | 0 / 0 (R2's: PHP's `CommandException`; R1's 4 now "Mercurial repositories") |
| a branch without lint | 2 / 2 | 0 / 0 |
| repository form pages whose fields Rust doesn't write | 12 / 0 | 6 / 0 (admin's) |
| Diffusion pages Rust doesn't draw (creation) and `nocreate/` | 12 + 1 / 0 | 10 / 0 (admin's creation pages, the sync log, symbols) |
| Mercurial repositories | 243 / 0 | 247 / 0 |
| a working copy this host doesn't have (R3, `/repo/3/`, outside the repositories' directory of this install) | 97 / 0 | 97 / 0 |
| commits Git can't read, unpublished, not imported (commit page) | 16 / 16 | 16 / 16 |
| other reasons (picture form, hg manage, commit edits of other repositories, identity edit actions, `lastmodifiedquery` paths, sync log queries) | as before | as before |

Ported:

1. **PHP's `CommandException`** (`git.rs`: `command_exception()`, `escape_argument()`, `execx_as_php()`): the message PHP builds ("Command failed with error #N!", `COMMAND`, `STDOUT`, `STDERR`), the command quoted as `PhutilCommandString::escapeLinux` does; only for an empty stdout and a one-line stderr about the repository's content (an allowlist: bad object, bad revision, invalid or malformed object name, no such commit, a path which doesn't exist at a commit, or exists in the shared working tree but not at the commit), without URLs, and when `phd.user` is unset (PHP's `sudo` changes the command line); otherwise PHP's. `internal.commit.search` reads at most the page's first ten commits. Conduit: `internal.commit.search` (each commit of the page read with PHP's `log` command; the first failure), `diffusion.browsequery` (`cat-file` failures other than "Not a valid object name"), `diffusion.rawdiffquery` (parents), `diffusion.branchquery` with `contains` (PHP's `%Ls` trailing space). Pages: browse, raw diffs (`?diff=1`) and a commit's branches give PHP's unhandled exception page, with the repository's CSS, for visitors too.
2. **Missing working copies** (`WorkingCopy::missing_on_both_hosts()`): a `localPath` inside `repository.default-local-path`, which exists on Rust's host (the shared volume), spelled plainly (absolute, no `.`, `..` or empty segment), absent, with traversable directories above: PHP's `FilesystemException` ("Filesystem path ... does not exist.") for the queries which assert it, `resolverefs`' `[]`; pages resolving refs fall back. Outside that directory (R3's `/repo/3/` here), PHP's.
3. **Lint** (`global.rs`): `<repository>/lint/` in the Phabricator style without codes at the branch and path: PHP's `RuntimeException` page ("Array to string conversion", `pht()` of an array), for visitors too; with codes, PHP's.
4. **Creation and form pages** (`diffusion/mod.rs`, `repository_form.rs`): users without "Can Create Repositories" get its policy exception on `GET` of `/diffusion/edit/`, `?vcs=`, `form/<key>/` and the actions without an ID; users who can't edit a repository get the edit policy exception on the form pages Rust doesn't draw.

What stays PHP's, and why:

- Mercurial (by rule); working copies outside the repositories' directory (Rust can't see PHP's filesystem there).
- The commit page of commits Git can't read ("no longer exists", with the timeline and the comment form), unpublished and unimported commits.
- Creation forms for users with the capability, the sync log and its queries, symbols, identity forms and actions; editors' Policies, Symbols and other pages Rust doesn't write; the picture form; commit edits of other repositories; lint pages with codes.

Evidence: page-compare lists `diffusion-tail-6` (R2's error pages, R3's clone dialog and page, creation and form pages, lint; same as alice, admin's creation and form pages PHP's) and `diffusion-tail-6-anonymous` (R2's error pages and lint on a public copy; same); Conduit compared against Rust directly (`X-Phab-Skip-Rust` for PHP).

## People and settings, fifth pass (`wip/people-tail-5`)

From `rust-port` a529c83b4a (`fabrique-20261230.1`). Authentication (MFA, passwords, OAuth, one-time tokens, sessions, API tokens, SSH key generation, `conduit.connect`/`getcertificate`) and its settings panels stay PHP's by rule; `/config/` is out of scope.

Census: `fallback-sweep.py --people` as alice, admin, emilio and valentin on fab70, a fresh copy of `cebu-20261216.sql` (9,152 requests, 2,462 URLs), the tag's release build, then the branch's.

| Reason (requests left to PHP) | before | after |
|---|---|---|
| this settings panel (password, external accounts: by rule) | 16 | 16 |
| a settings edit page outside the menu (`search`: page, workflow, save) | 12 | 0 |
| requests which aren't form posts (`POST /people/query/advanced/`) | 4 | 0 |
| saved query parameters not ported (`createdStart`) | 4 | 0 |
| the relevance order (`user.search`) | 4 | 0 |
| global default settings (administrators) | 3 | 0 |
| a saved search query (`/settings/query/advanced/`, `/people/logs/query/advanced/`) | 2 | 0 |
| the invites of an install (administrators) | 1 | 1 |
| total (URLs) | 46 (37) | 17 (17) |

Ported:

1. **The settings `search` page** (`settings/mod.rs`): PHP's `selectFilter()` keeps the first panel selected and the edit engine draws the Search page; the Search Scope setting (`setting.rs`) with PHP's options (`getGlobalSearchScopeItems()`: All Documents, Current Application, enabled global queries but `all`); saves and `/settings/adjust/`; the viewer's own queries are refused as by PHP (421).
2. **Global default settings** for administrators: the template panels' forms, stored values, the cancel button. Saves stay PHP's.
3. **People searches by creation date**: `YYYY-MM-DD` and epochs; relative dates stay PHP's.
4. **Posts to the people's advanced search without `__form__`**: the query saved from the fields, the form shown.
5. **`user.search`'s `relevance` order** on its first page (`apps/people/src/search.rs`); its cursors stay PHP's.
6. **Empty advanced searches** of the settings list and the activity logs (administrators).

Review items of the earlier passes: keyset paging of `build_plans()` (a test where a plan is renamed and another deleted between pages), a cap on the inflation of Diffusion's cache entries (64 MiB, beyond: 421), Herald tests (a hidden transcript transaction shows its PHID only; an unusable Herald's webhook search writes no saved query; refused saves of a global commit rule and of another user's personal mail rule write nothing).

What stays PHP's: the authentication panels, administrators' invites list (it shows invitees' addresses), saves of the global defaults, relevance cursors, relative dates, posts naming a saved query.

Evidence: `parity/writes/people-tail-5.json` (11: 10 same, 1 left to PHP), `parity/web-writes/people-tail-5-alice.json` (17: 11 same, 6 left to PHP), `parity/web-writes/people-tail-5.json` (3: 1 same, 2 left to PHP), page-compare's `people-tail-5` list (17 pages, all the same as alice and admin) and `people-tail-5-anonymous`.

## Dashboards, panels, portals and menus, third pass (`wip/dashboards-tail-3`)

From `rust-port` d8f94aff8c (`fabrique-20261230.2`), on fresh copies of the dump (`cebu-20261216.sql`), release builds (the tag's binary, then the branch's, on the same copies), the same steps before and after: a private copy, `--dashboards --viewers alice,admin,emilio,valentin` on the dump, then `seed-wide-dashboards.php`, `seed-dashboards-tail-2.php` and the new `seed-dashboards-tail-3.php` (tags on two existing dashboards with additions and removals, a dashboard with five tags, one with a members-only project, a tagged portal, the builtin project form saved as "New Project" and the repository form saved as "New Repository" for administrators) and `--dashboards` again; a public copy after `seed-public-install.sh`, a restart of its PHP and the three seeds, `--dashboards --viewers anonymous,nobody,alice`.

| Census (requests left to PHP) | before | after |
|---|---|---|
| `--dashboards`, users, dump (private copy) | 13 of 3,561 | 0 of 3,561 |
| `--dashboards`, users, after the two earlier seeds | 17 of 5,916 | (see the next row) |
| `--dashboards`, users, after the three seeds | 4,391 of 5,984 | 0 of 5,984 |
| `--dashboards`, visitors and alice, public copy, the three seeds | 1,127 of 2,937 | 0 of 2,937 |

| Reason, the seeded runs (requests) | before | after |
|---|---|---|
| configured quick-create forms (every page of a user once a builtin form is saved: the seed's project and repository forms) | 4,347 users, 1,087 public | 0 |
| dashboards with tags (lists, pages, home) | 28 users, 22 public | 0 |
| the advanced search of a builtin query (`?query=all`, `authored`, `open`, `active` of the three engines) | 12 users, 7 public | 0 |
| menu items other than dashboards (`/portal/view/1/view/manage/`) | 4 users, 1 public | 0 |
| forms of edit engines (the builtin "Create Repository" item form, administrators; on the dump) | 1 | 0 |
| logged out (visitors: the portal's "Configure Menu" and item forms) | 10 | 0 |
| nginx sends it to PHP (visitors' `nocreate/` dialogs) | 4 | 0 |

Ported:

1. **Dashboards with tags** (`dashboards/phabricator.rs`, `dashboards/phui_pages.rs`, `revision_view/mod.rs`): the list's slim `PHUIHandleTagListView` (four tags, then the "…" placeholder whose tooltip names every tag, `phabricator-tooltips` initialized before the tags render; the tags render lazily so Javelin metadata follows PHP's order), the curtain's Tags panel (`PhabricatorProjectsCurtainExtension`: edges newest first, reversed, hovercards), a project the viewer can't see as "Restricted Project" (grey, the lock, no link; also on revisions' and webhooks' tags, which went to PHP), the timeline's tag changes (`core:edge` 41: "added a project:", "removed projects:", both edge value forms; a change adding and removing at once stays PHP's).
2. **Advanced search of builtin queries** of dashboards, panels and portals (`?query=<builtin>`): the form of the builtin query, nothing written.
3. **"Manage Portal"** (`PhabricatorDashboardPortalMenuItem::newPageContent()`): the header, the curtain ("Edit Portal", disabled for viewers who can't edit, the Tags and no flag action), the portal's timeline ("created this portal."). Phabricator style for users; the modern style's page stays PHP's.
4. **Saved builtin quick-create forms** (`favorites.rs`, `profile_menu/mod.rs`): a stored `default` form replaces the builtin one, under its name; a disabled form or one whose view policy hides it from the viewer has no entry (application editors see every form, `hasAutomaticCapability`); the create URI names the form's ID (`form/<id>/`; Differential's stays `/differential/diff/create/`). In favorites, the main menu's quick create and form items of every menu ("(Restricted/Invalid Form)" when hidden).
5. **The repository engine's form** (`edit_engines/mod.rs`): the builtin "Create Repository" favorites item's form token (the engine isn't configurable, but `PhabricatorEditEngineConfigurationQuery` still finds its forms).
6. **Portal menus for visitors** (`profile_menu/configure.rs`, `profile_menu/forms.rs`): "Configure Menu" is PHP's 404 (no edit mode), the item forms PHP 8's `RuntimeException` ("Undefined variable $custom_phid") under the Portals and portal crumbs, `edit/0/` and portals no one has their 404, as for Home's menu since `wip/logged-out-8`.
7. **`/dashboard/edit/nocreate/`, `/portal/edit/nocreate/`** (routed): PHP's login page for visitors (`UsersOnly`); users' "No Create Permission" dialog stays PHP's (421).

Sites in `fallback-sites.py` (the tag's sources against the branch's): Dashboards and menus 238 → 240 ("dashboards with tags", "configured quick-create forms", the "forms of edit engines" of the repository item and the "Manage Portal" fallback of the Phabricator style went; "the no-create dialog" (2), "a dashboard transaction not ported" (2: the timeline's mixed and other tag changes), "saved quick-create forms without a name" came).

What stays PHP's, and why: users' `nocreate/` dialogs; a tag change adding and removing at once; tag edges of other types (hashtags, milestones' parents); the modern style's "Manage Portal"; configured create forms of dashboards, panels and portals other than the builtin `default` (the crumbs' dropdown of several create forms); saved forms without a name; MFA, passwords, OAuth, one-time tokens, API tokens, `conduit.connect` and `conduit.getcertificate` by rule; `/config/` out of scope.

Evidence: page-compare's `dashboards-tail-3` (alice and admin, after the three seeds on a private copy) and `dashboards-tail-3-anonymous` (after `seed-public-install.sh`, a restart of PHP and the three seeds on a public copy); tests in `phab-web/tests/styles.rs` (`dashboards_with_tags_render_in_the_phabricator_style`, `manage_portal_and_portal_menus_for_visitors`, `saved_quick_create_forms_follow_their_policies`, the quick-create form tests updated; after the independent review: "Edit Portal" disabled for a viewer who can't edit, a portal hidden from visitors answering its policy exception, a form no one may view listed for an application editor with its name escaped; each checked to fail when its check is removed, except the escaping, which the menu rendering does and no mutation was tried for). No write is ported: no new parity scenario. `seed-dashboards-tail-3.php` is run with `docker exec -i <php container> php --`, after the two earlier seeds; it stops if its dashboards exist.

Checks (branch release build 8974206e79; `rust-port` d8f94aff8c unchanged): full `parity-all.sh` on fresh fab65 and fab66 (118 minutes): writes 1809 / 60 / 0 (1869), web-writes 3117 / 141 / 0 (3258), as at the tag, verdicts == scenarios; on those copies afterwards, anonymous 61 / 0 / 0 (the other lists were stopped when the copies were handed back; they were run on fresh copies before the parity run, below). Page-compare on fresh fab65 (private) and fab66 (public, after `seed-public-install.sh` and a restart of PHP): alice 866 / 0 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, dashboards-tail-2 9 / 0 / 0 as alice and as admin; after `seed-wide-dashboards.php` dashboards 202 / 6 / 0 as alice and 206 / 2 / 0 as admin; after `seed-dashboards-tail-2.php` and `seed-dashboards-tail-3.php` dashboards-tail-3 29 / 6 / 0 as alice and 32 / 3 / 0 as admin (the pages left to PHP: users' `nocreate/` dialogs and the redirects of "Configure Menu" pages); after `seed-herald-tail.py` realdata 506 / 43 / 4: 12 more left to PHP than the usual 518 / 31 / 4, project lists which the existing "configured project forms" fallback (`has_stored_forms()`, any stored project or repository form) leaves to PHP once `seed-dashboards-tail-3.php` has saved its forms, so realdata must be compared before that seed; anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5, then after the three seeds dashboards-tail-2-anonymous 195 / 0 / 0 (a first pass had `/dashboard/view/16/` DIFFERENT by one Javelin metadata index in the main menu, `0_54` against `0_55`, not reproduced by three reruns of the page nor by a rerun of the list: the counter HANDOFF.md notes) and dashboards-tail-3-anonymous 19 / 0 / 0; every DIFFERENT is D9115's. Workspace tests with MySQL (tmpfs, 13319) 2354 passed / 5 failed: four of this branch's tests in `styles.rs` (assertions fixed) and files' `uploads_chunks` (the test server's default 4 MB `max_allowed_packet`); then `-p phab-web -p phab-app-files` 854 passed / 0 failed with a 32 MB packet. nginx routing 568 ok / 0 non-ok (the 3 new checks), `test_page_compare.py` OK, `cargo +nightly fmt --check` and clippy `--workspace --all-targets -D warnings` clean.

## Per area

The tables `fallback-sites.py` printed at the tag, by area. "forwarded" sites pass a callee's reason along.

| Family | Class | Frequency | Size | Web | Conduit |
|---|---|---|---|---|---|
| other | c | rare | M | 747 | 279 |
| malformed input | c | rare | S | 289 | 305 |
| not ported | c | rare | M-L | 338 | 58 |
| forwarded | - | - | - | 152 | 181 |
| visibility / policies | c | rare | M | 176 | 69 |
| install config | n | rare | - | 131 | 40 |
| query strings | c | common | S-M | 106 | 3 |
| Ajax / workflow | c | medium | S | 104 | 0 |
| by rule: auth | a | rare | - | 63 | 24 |
| PHP refuses | c | rare | S-M | 44 | 31 |
| pagers | c | common | S-M | 58 | 14 |
| saved queries | c | common | M | 59 | 1 |
| csrf | c | rare | S | 25 | 2 |
| PHP fails | b | rare | - | 14 | 5 |
| order | c | medium | S | 1 | 11 |

### Differential (832 sites)

| Family | Sites | Most frequent reasons (sites) |
|---|---|---|
| other | 223 | transactions of other objects (4); several actions (4); configured revision forms (3); revisions without an author (3); edges of other objects (3); inline comments being edited (3) |
| malformed input | 212 | IDs which are not integers (10); unusual inline comment attributes (9); unusual revision IDs (8); lists which are not lists (7); values longer than their column (6); unusual diff IDs (5) |
| not ported | 115 | inline comments which don't load (13); hunks Rust can't read (6); transactions not ported (6); search tokens Rust doesn't evaluate (5); inline comments Rust can't load (4); line maps Rust can't read (4) |
| visibility / policies | 76 | edits the actor may not make (19); revisions the viewer can't see (4); transactions with custom policies (4); edits by the omnipotent user (4); policies which exclude the actor (4); policies not ported (3) |
| forwarded | 75 | <reason> (24); <what> (11); <NO_EFFECT> (7); <super::NO_EFFECT> (5); <edit::NO_EFFECT> (4); <EXCLUDED> (3) |
| install config | 40 | writes on a read-only install (14); a Celerity map Rust can't read (5); an unusual reviewhelper.url (2); an unusual reviewhelper.timeout (2); an unusual bugzilla.timeout (2); unusual phabricator.allowed-uris (2) |
| PHP refuses | 31 | reviews PHP refuses (3); diffs PHP refuses (2); tags PHP refuses (2); inline comments PHP refuses (2); creations PHP refuses (2); subscriptions PHP refuses (2) |
| query strings | 18 | query parameters (7); edit forms with parameters (3); a query string (3); fulltext search queries (1); parameters which aren't UTF-8 (1); a search query (1) |
| Ajax / workflow | 11 | a workflow request (4); Ajax requests for changesets not found (2); previews without Ajax (1); a transaction dialog (1); feedback which isn't an Ajax call (1); workflow requests (1) |
| pagers | 9 | more than a page of revisions (3); more than a page of changesets (1); cursors of other transactions (1); more than a page of transactions (1); an unusual limit or offset (1); an unusual cursor (1) |
| saved queries | 8 | unusual saved query parameters (2); saved query tokens Rust doesn't evaluate (1); saved queries with dates (1); saved query parameters only Conduit sets (1); bucketed saved queries (1); saved search queries (1) |
| by rule: auth | 7 | silent, MFA and lock override edits (2); comments signed with MFA (1); a multi-factor prompt (1); markup cached more than once (1); revisions the actor can't see once updated (1); Bugzilla bug IDs of users without a BMO account (1) |
| PHP fails | 4 | revisions the viewer can't edit, a policy exception (2); revisions the viewer can't see, a policy exception (2) |
| order | 2 | order vectors (1); the relevance order (1) |
| csrf | 1 | invalid CSRF tokens (1) |

### Diffusion (404 sites)

| Family | Sites | Most frequent reasons (sites) |
|---|---|---|
| other | 169 | a form without one of its fields (4); a form post (4); an identity in another encoding (3); a commit which vanished (3); a branch with lint messages (3); a Git command which fails (3) |
| malformed input | 76 | an unusual integer parameter (6); unusual posts (4); posts which aren't edit form posts (4); a huge limit (3); paths which are not a list (2); paths which are not strings (2) |
| forwarded | 34 | <reason> (20); <what> (8); <reason.into(> (2); <NO_EFFECT> (1); <code> (1); <error> (1) |
| not ported | 32 | a Diffusion page not ported (9); file storage Rust can't describe (2); commit authors Rust can't show (2); an unknown lint severity (2); a commit not imported yet, or unknown (2); a commit constraint not ported (2) |
| query strings | 22 | a query string the pages don't read (7); edit forms with parameters (6); a search query (3); a query string (3); query parameters (2); parameters which are not strings (1) |
| install config | 19 | writes on a read-only install (7); a Celerity map Rust can't read (2); resources missing from the Celerity map (2); a repository served by a cluster (2); calls proxied to a cluster (2); output stored in chunks (2) |
| visibility / policies | 16 | a repository the viewer can't see (4); repositories in spaces (2); repositories the viewer can't see (1); a policy the viewer can't see (1); a repository in no space the viewer sees (1); policies other than global ones (1) |
| pagers | 13 | an unusual cursor (3); more than a page of commits (3); more than a page of repositories (1); more than a page of branches (1); more than a page of tags (1); an unusual offset (1) |
| PHP refuses | 8 | edits PHP refuses (2); diffs the parser refuses (2); empty names with other validation errors (1); a path PHP refuses (1); a Git command which fails (PHP quotes it in its error) (1); a Git command which fails (PHP raises its error) (1) |
| saved queries | 6 | saved search queries (3); a saved search query (3) |
| Ajax / workflow | 4 | a workflow request (2); Ajax and workflow requests (1); an Ajax request (1) |
| order | 4 | order vectors (2); the relevance order (2) |
| csrf | 1 | a request with an invalid CSRF token (1) |

### People, settings and auth (339 sites)

`wip/people-tail-2`: the profile picture form, the SSH keys panel and administrators' SSH keys and API token panels of bots are Rust's in the Phabricator style; unknown panel keys go to PHP (see its section).

| Family | Sites | Most frequent reasons (sites) |
|---|---|---|
| other | 87 | a disabled user (4); this settings panel (3); an address deleted meanwhile (3); event listeners (2); a route PHP doesn't have (2); an action of a settings panel (2) |
| by rule: auth | 67 | an account which isn't email verified (3); an invite (3); Rust login is off (3); the high security prompt (2); a partial session (2); a provider other than BMO (2) |
| forwarded | 60 | <reason> (58); <what> (2) |
| malformed input | 28 | lists which are not lists (3); mail tags which are not an array (2); a visitor who isn't a full user (2); lists of values other than strings (2); IDs which are not integers (2); unusual profile icons (1) |
| not ported | 26 | a user Rust can't load (3); profile images PHP must cache (2); file storage Rust can't describe (2); accounts of providers Rust doesn't know (2); an unknown or disabled provider (2); profile image cache needs a rebuild (2) |
| install config | 21 | writes on a read-only install (7); auth.email-domains (4); installs without security.hmac-key (2); mail with a phabricator.production-uri (1); saving settings on a read-only install (1); a Celerity map Rust can't read (1) |
| Ajax / workflow | 14 | a workflow request (6); dialogs with remarkup in PHP's markup (1); adjustments which aren't Ajax calls (1); Ajax requests without a workflow (1); the time zone form in a workflow (1); an Ajax or Conduit request (1) |
| PHP refuses | 10 | validation errors PHP raises (3); settings PHP refuses (3); a request on a domain PHP refuses (1); a key PHP's digest refuses (1); an address PHP refuses to remove (1); an address PHP refuses to make primary (1) |
| query strings | 8 | a query string (8) |
| pagers | 7 | more than a page of activity logs (2); an unusual limit or offset (2); more than a page of users (1); offsets which aren't numbers (1); a huge limit or offset (1) |
| csrf | 7 | an invalid CSRF token (4); no session to make a CSRF token for (1); the logged-out CSRF key does not exist yet (1); the CSRF key does not exist yet (1) |
| visibility / policies | 2 | viewers who can't use files or flags (1); revisions of a user the viewer mostly can't see (1) |
| saved queries | 2 | saved search queries (1); saved query parameters not ported (1) |

### Dashboards and menus (233 sites)

| Family | Sites | Most frequent reasons (sites) |
|---|---|---|
| other | 86 | configured quick-create forms (4); icons not in the icon set (4); configured panel forms (4); the results of query panels (3); configured dashboard forms (2); dashboards with tags (2) |
| malformed input | 38 | an unusual tab panel (3); query panels with unusual properties (3); nested dashboard panels (2); an unusual text panel (2); tabs which aren't maps (2); posts which aren't edit form posts (2) |
| not ported | 27 | a dashboard transaction not ported (4); file storage Rust can't describe (3); tokens Rust can't describe (3); search engines Rust doesn't know (2); objects which don't load (2); a panel transaction not ported (2) |
| visibility / policies | 19 | objects the viewer can't see (2); panels the viewer can't see (2); policies Rust doesn't set (2); contexts the viewer can't edit (2); query panels of applications the viewer can't use (1); panels the viewer can't edit (1) |
| Ajax / workflow | 16 | a workflow request (5); the dialog choosing a panel (3); workflow posts with Rust's own input (2); add dialogs without a panel (2); the rename dialog (1); an Ajax request without its parents (1) |
| saved queries | 10 | the results of saved queries (3); named queries saved twice (2); saved search queries (2); a saved search query (2); named queries with numeric names (1) |
| forwarded | 9 | <reason> (8); <what> (1) |
| query strings | 9 | edit forms with parameters (5); a query string (4) |
| install config | 7 | writes on a read-only install (5); a Celerity map Rust can't read (1); resources missing from the Celerity map (1) |
| PHP refuses | 7 | edits PHP refuses (4); tag changes PHP refuses (3) |
| csrf | 3 | invalid CSRF tokens (2); Quicksand requests with an invalid CSRF token (1) |
| pagers | 1 | more than a page of portals (1) |
| pager edges | 1 | lists of more than ten pages (1) |

### Search, flags, subscriptions, policies (264 sites)

| Family | Sites | Most frequent reasons (sites) |
|---|---|---|
| other | 68 | logged out (6); several flags of one object (3); handles of other objects (3); availability from calendar events (2); a saved default query (2); hovercards with a context object (2) |
| visibility / policies | 49 | the space section of policy explanations (4); the policies of objects the viewer can't see (4); a policy value the form doesn't list (3); policies other than custom ones (2); subscriptions to objects of applications the viewer can't use (2); subscriptions to objects the viewer can't see (2) |
| malformed input | 40 | unusual project icons (3); an unusual policy (3); unusual flag colors (2); flags of objects whose handles aren't ported (2); unusual metadata blocks (2); unusual time zones (2) |
| not ported | 24 | profile images PHP must cache (3); names of objects Rust doesn't look up (3); a datasource not ported (3); project searches Rust doesn't run (3); a project image Rust can't find (2); monograms of objects Rust doesn't jump to (2) |
| saved queries | 21 | unusual saved query parameters (8); saved search queries (3); unusual pinned queries (3); a saved search query (1); named queries sharing a key (1); named saved queries (1) |
| query strings | 15 | a search query (8); query parameters (4); parameters which aren't UTF-8 (3) |
| forwarded | 13 | <reason> (12); <what> (1) |
| install config | 11 | writes on a read-only install (7); a Celerity map Rust can't read (2); resources missing from the Celerity map (2) |
| Ajax / workflow | 11 | a workflow request (3); the subscribers dialog (2); posts which aren't workflow requests (2); the dialog of a workflow request (1); a workflow request about an object the viewer can't see (1); refusals of workflow requests (1) |
| pager edges | 3 | an unusual cursor (2); a cursor outside the list (1) |
| PHP fails | 2 | rules PHP fails to read (1); muting files, which PHP fails (1) |
| csrf | 2 | invalid CSRF tokens (2) |
| PHP refuses | 2 | settings PHP refuses (1); a symbol prefix PHP refuses (1) |
| pagers | 2 | more than a page of flags (2) |
| order | 1 | order vectors (1) |

### Harbormaster (191 sites)

| Family | Sites | Most frequent reasons (sites) |
|---|---|---|
| other | 75 | a form post without one of its fields (3); tags or subscribers of new plans (3); a build step setting which is not text (2); a long Harbormaster timeline (2); a comment in a Harbormaster timeline (2); a transaction by an application (2) |
| malformed input | 32 | unusual step dependencies (3); values with carriage returns (3); an unusual step dependency (2); log parameters which aren't integers (2); huge integers (2); unit test details which are not text (1) |
| visibility / policies | 23 | a visible build without its buildable (6); a visible target without its build (3); objects the viewer can't see (3); policies other than global and custom ones (1); buildables without policies (1); viewers who can't use files (1) |
| not ported | 19 | a step implementation Rust doesn't know (2); a build step transaction not ported (2); a step of an unknown implementation (2); a build plan transaction not ported (2); a build step field not ported (2); dependencies PHP shows as unknown (1) |
| forwarded | 17 | <reason> (10); <what> (5); <what.into(> (1); <what.to_owned(> (1) |
| query strings | 7 | edit forms with parameters (3); query parameters (3); a search query (1) |
| Ajax / workflow | 6 | a workflow request (5); Quicksand requests (1) |
| install config | 4 | writes on a read-only install (4) |
| pagers | 3 | more than a page of recent builds (1); an unusual cursor (1); more than a page of build plans (1) |
| PHP fails | 1 | policy exceptions of steps without a name (1) |
| by rule: auth | 1 | silent, MFA or lock override transactions (1) |
| csrf | 1 | invalid CSRF tokens (1) |
| saved queries | 1 | saved search queries (1) |
| order | 1 | order vectors (1) |

Since `wip/harbormaster-tail-4` (205 sites at its end): "logged out" (visitors), "autoplans" and "more than a page of recent builds" are gone; "builds of several plans the viewer can't see" (visibility), the log download's lookups and the behavior dialog's modern style came. What visitors still leave to PHP: log renderings asked as pages and the edit pages (they need logging in in PHP too).

### Shared (rendering, remarkup, routing) (182 sites)

| Family | Sites | Most frequent reasons (sites) |
|---|---|---|
| other | 60 | installs without a base URI (2); logged out (2); queries saved twice (2); an edit action (2); PHP's Conduit API is not configured (2); proxied requests (2) |
| malformed input | 30 | unusual date formats (2); unusual themes (2); malformed Git binary patches (2); unusual query configurations (1); orders which aren't posts (1); an AI change text of an unusual type (1) |
| not ported | 21 | favicons PHP must cache (4); resources Rust can't find (2); remarkup Rust can't render like PHP (2); markup cache entries Rust can't read (2); profile images PHP must cache (2); queries of search engines not ported (1) |
| forwarded | 21 | <reason> (17); <unsupported.0> (2); <reason: &'static str> (1); <what> (1) |
| install config | 12 | a Celerity map Rust can't read (5); writes on a read-only install (2); read-only cluster databases (2); an unusual syntax.filemap (1); phabricator.cookie-prefix (1); resources missing from the Celerity map (1) |
| Ajax / workflow | 10 | Quicksand requests (2); workflow requests without Ajax (2); a workflow request (2); Quicksand requests which aren't form posts (1); workflow requests which aren't form posts (1); workflow form posts without a dialog (1) |
| PHP fails | 10 | policy exceptions of unusual policies (3); PHP's unhandled exceptions (3); policy exceptions of Ajax requests (an Ajax error) (1); unhandled exceptions in developer mode (their stack trace) (1); exceptions without a controller (1); policy exceptions in developer mode (their stack trace) (1) |
| csrf | 5 | invalid CSRF tokens (4); invalid CSRF tokens in developer mode (their stack trace) (1) |
| by rule: auth | 4 | multi-factor authentication is pending (1); a login URI with extra data (1); a registration without an account key (1); markup cached more than once (1) |
| saved queries | 3 | saved query parameters Rust doesn't serialize (1); a saved revision query (1); saved search queries (1) |
| visibility / policies | 3 | viewers who can't use files, flags or subscriptions (1); custom policies which don't exist (1); custom monospaced fonts (1) |
| pagers | 1 | an unusual cursor (1) |
| query strings | 1 | a search query (1) |
| PHP refuses | 1 | an error page for this viewer (1) |

### System and other apps (182 sites)

| Family | Sites | Most frequent reasons (sites) |
|---|---|---|
| other | 64 | mail routing rules (6); daemon statuses PHP updates (3); another site (2); a damaged project graph (2); a configuration value of the wrong type (2); callers PHP marks (2) |
| malformed input | 20 | unusual mail delivery data (6); unusual mail headers (4); unusual bulk job parameters (2); a value with carriage returns (1); keyboard shortcuts which aren't a list (1); keyboard shortcuts which aren't JSON (1) |
| visibility / policies | 19 | a form post without its policies (3); saving application policies (2); spaces with other policies (1); view policy changes scrambling file secrets (1); saved space queries (1); a saved space query (1) |
| not ported | 18 | a bulk job type not ported (2); resources Rust can't find (1); file storage Rust can't describe (1); a mail naming objects Rust doesn't link (1); users which don't exist (1); a mail Rust doesn't read (1) |
| forwarded | 17 | <reason> (11); <format!(> (3); <format!("an integer out of range for {key}"> (1); <format!("the checks of {kind}"> (1); <format!("the checks of the Review Helper options ({key}> (1) |
| pagers | 13 | an unusual cursor (3); a cursor which doesn't exist (2); an unusual search offset (2); more than a page of spaces (1); two cursors (1); more than a page of mail (1) |
| query strings | 9 | a query string (4); a search query (2); forms with query parameters (1); query parameters (1); a search query string (1) |
| install config | 7 | writes on a read-only install (3); a Celerity map Rust can't read (1); a configured pygments.dropdown-choices (1); writing on a read-only install (1); no phabricator.base-uri (1) |
| Ajax / workflow | 6 | a workflow request (4); posts which aren't workflow requests (1); dialogs of the dialog parameter (1) |
| PHP refuses | 4 | names PHP refuses (2); a query PHP's compiler rejects (2) |
| csrf | 3 | an invalid CSRF token (3) |
| saved queries | 1 | saved search queries (1) |
| by rule: auth | 1 | Ajax, workflow and high security requests (1) |

### Files (180 sites)

| Family | Sites | Most frequent reasons (sites) |
|---|---|---|
| other | 51 | an upload without a file (2); files outside MySQL (2); a file deleted meanwhile (2); a file the viewer can't load (1); empty or large uploads (1); MIME types with capitals (1) |
| malformed input | 26 | unusual integers (2); JSON documents nested too deeply for Rust (2); content hashes longer than the column (2); file PHIDs which are not strings (2); uploads which aren't posts (1); posts which aren't plain multipart forms (1) |
| install config | 25 | writes on a read-only install (5); storage engines other than MySQL (3); encrypted file storage (3); a Celerity map Rust can't read (2); chunks without a user (2); chunks of no file (1) |
| not ported | 21 | file storage Rust can't describe (4); files which don't load (3); files Rust can't load (2); a document engine Rust doesn't run (2); image sizes Rust can't format (2); file authors Rust can't render (1) |
| Ajax / workflow | 15 | a workflow request (5); the upload dialog (3); document errors in Ajax (3); a Quicksand request (2); Quicksand requests (1); source documents in Ajax (1) |
| visibility / policies | 14 | a file the viewer can't see (5); files the viewer can't see (2); files visible through their objects (2); a transform of a file the viewer can't see (1); view policies Rust can't describe (1); view policies which exclude the viewer (1) |
| forwarded | 10 | <reason> (5); <unsupported.0> (3); <if mode == MODE_DETACH {> (1); <what> (1) |
| query strings | 9 | query parameters (7); a search query (1); edit forms with parameters (1) |
| csrf | 4 | invalid CSRF tokens (4) |
| PHP refuses | 3 | upload errors (1); edits PHP refuses (1); attachments without effect (1) |
| saved queries | 1 | saved search queries (1) |
| pagers | 1 | offsets which are not integers (1) |

### Herald (169 sites)

| Family | Sites | Most frequent reasons (sites) |
|---|---|---|
| not ported | 53 | a Herald action not ported (8); a Herald field not ported (6); a Herald rule of an adapter not ported (5); a Herald condition not ported (4); a transcript of an adapter not ported (3); rule authors Rust can't render (2) |
| other | 41 | an object Herald rule (8); a transcript without object (4); webhooks called by object rules (2); a form post without one of its fields (2); posts (2); test requests about other objects (1) |
| malformed input | 19 | an unusual webhook transaction (2); values with carriage returns (2); an unusual Herald rule transaction (2); unusual Herald values (2); unusual Herald actions (2); an unusual policy transaction (1) |
| forwarded | 12 | <reason> (9); <what> (3) |
| visibility / policies | 9 | policies other than global and custom ones (2); a transcript of an adapter the viewer can't use (2); test requests about objects with transactions of other policies (1); view policy changes scrambling file secrets (1); Herald rules the viewer can't see (1); transactions the viewer can't see (1) |
| query strings | 8 | query parameters (4); posts and query parameters (2); edit forms with parameters (1); a search query (1) |
| saved queries | 6 | saved search queries (3); a saved search query (3) |
| install config | 6 | writes on a read-only install (6) |
| PHP refuses | 6 | values PHP refuses (2); edits without effect (1); the creation form's errors (1); dry runs PHP refuses (1); edits PHP refuses (1) |
| pagers | 4 | more than a page of webhooks (1); more than a page of rules (1); cursors the viewer can't load (1); an unusual cursor (1) |
| Ajax / workflow | 3 | a workflow request (2); Quicksand, Ajax, printable and aural pages (1) |
| by rule: auth | 1 | silent, MFA or lock override transactions (1) |
| PHP fails | 1 | rule data PHP fails to decode (1) |

### Feed and notifications (165 sites)

| Family | Sites | Most frequent reasons (sites) |
|---|---|---|
| other | 48 | feed story without transactions (3); feed story without an object (2); feed story about objects other than revisions, commits, projects and applications (2); feed stories rendered as HTML (2); feed story with transactions of another object type (2); a notification query from the URI (1) |
| malformed input | 35 | feed story data is not a dictionary (3); feed story with invalid transactions (3); feed.query with unusual filterPHIDs (2); an unusual Bugzilla answer (2); invalid JSON in a column (2); an unusual URI (2) |
| not ported | 26 | feed title names an object whose handle is not ported (5); feed stories Rust can't render (3); handles Rust can't render (3); feed visibility of a transaction is not ported (3); feed stories Rust can't load (2); profile images PHP must cache (1) |
| forwarded | 17 | <reason> (17) |
| install config | 14 | writes on a read-only install (3); a Celerity map Rust can't read (2); resources missing from the Celerity map (2); an unusual bugzilla.timeout (2); an unusual bugzilla.url (2); no bugzilla.url (1) |
| saved queries | 8 | saved query parameters not ported (3); unusual saved query parameters (2); a saved notification query (1); saved queries with a limit (1); functions in saved queries (1) |
| pagers | 4 | a cursor the viewer can't load (1); more than a page of notifications (1); an empty email feed without cursor (1); a cursor matching several stories (1) |
| pager edges | 4 | pager links Rust can't write (1); notifications before a cursor past one round (1); several cursors (1); invalid cursors or overheated queries (1) |
| visibility / policies | 3 | policies Rust can't render (1); capabilities Rust can't name (1); revision tags the viewer can't see (1) |
| query strings | 2 | query parameters (2) |
| PHP fails | 2 | feed story which PHP fails to load (2) |
| Ajax / workflow | 1 | a workflow request (1) |
| by rule: auth | 1 | markup cached more than once (1) |

### Projects (109 sites)

| Family | Sites | Most frequent reasons (sites) |
|---|---|---|
| other | 34 | subprojects and milestones (3); project subtypes (2); the project picture form (2); project timelines with other transactions than the creation (2); edit forms of subprojects and parents (2); editing builtin queries (1) |
| malformed input | 18 | unusual project icons (6); an unusual project transaction (5); unusual project colors (1); a menu which isn't a project's (1); unusual profile icons (1); removing objects which are not users (1) |
| visibility / policies | 15 | projects the viewer can't edit (3); view policies Rust can't describe (2); policies which exclude the viewer (2); a viewer without an active space (1); projects in spaces (1); join policies Rust can't describe (1) |
| forwarded | 14 | <reason> (9); <what> (5) |
| not ported | 10 | a project image Rust can't find (2); profile images PHP must cache (2); handles Rust can't render (1); a project edge not ported (1); a project transaction not ported (1); change details not ported (1) |
| query strings | 5 | query parameters (4); edit forms with parameters (1) |
| install config | 4 | project custom fields (2); writes on a read-only install (2) |
| saved queries | 3 | saved query parameters not ported (1); functions in saved queries (1); saved search queries (1) |
| order | 2 | order vectors (1); the relevance order (1) |
| PHP fails | 1 | policy exceptions of subprojects (1) |
| pagers | 1 | more than a page of projects (1) |
| Ajax / workflow | 1 | workflow posts with Rust's own input (1) |
| PHP refuses | 1 | edits PHP refuses (1) |

### Transactions and edit engines (92 sites)

| Family | Sites | Most frequent reasons (sites) |
|---|---|---|
| other | 28 | a removed comment (2); a form with a subtype (2); the fields of the engine (2); defaults of other fields (2); forms PHP would read otherwise (2); a prose diff which failed (1) |
| not ported | 20 | change details not ported (3); objects which don't load (3); an edit engine not ported (3); file storage Rust can't describe (2); an application not ported (2); a transaction of an object not ported (1) |
| visibility / policies | 10 | a policy transaction without a value (1); a policy value which is not a string (1); an edit engine the viewer can't use (1); forms the viewer can't see (1); transactions the viewer can't see (1); edit engines with other create policies (1) |
| malformed input | 9 | unusual field locks (3); change details of unusual values (1); change details which are not text (1); unusual view data (1); subtypes which aren't valid (1); posts which aren't edit form posts (1) |
| Ajax / workflow | 6 | a transaction dialog (2); the refusals of a transaction dialog (1); posts which aren't workflow requests (1); Quicksand requests (1); the refusals of an edit engine dialog (1) |
| forwarded | 6 | <reason> (5); <reason.into(> (1) |
| pagers | 4 | unusual cursors (2); pages of newer transactions (1); pages of older transactions (1) |
| query strings | 3 | query parameters (1); a search query (1); edit forms with parameters (1) |
| saved queries | 3 | a saved search query (2); saved search queries (1) |
| install config | 2 | a Celerity map Rust can't read (1); writes on a read-only install (1) |
| by rule: auth | 1 | a comment signed with MFA (1) |

### Conduit core (48 sites)

| Family | Sites | Most frequent reasons (sites) |
|---|---|---|
| malformed input | 16 | an unusual limit (2); a huge limit (2); constraints which are not a map (1); constraint lists sent as objects (1); huge integers (1); constraint values which are not PHIDs (1) |
| other | 8 | saved or builtin queries (1); texts with references (1); identifiers other than IDs and PHIDs (1); configured edit forms (1); writes when they are skipped (1); several transactions of one type (1) |
| forwarded | 8 | <reason> (8) |
| pagers | 5 | an unusual cursor (1); a non-numeric cursor (1); a huge cursor (1); a cursor the viewer can't see (1); an unusual offset or limit (1) |
| by rule: auth | 4 | web session cookie (1); signed request (1); certificate authentication (1); Conduit session (1) |
| order | 2 | order vectors (1); an order not ported (1) |
| visibility / policies | 2 | edits by the omnipotent user (1); viewers who can't see the Conduit application (1) |
| PHP refuses | 1 | internal error (1) |
| not ported | 1 | method not ported (1) |
| install config | 1 | cluster request (1) |

### Workers (37 sites)

| Family | Sites | Most frequent reasons (sites) |
|---|---|---|
| forwarded | 26 | <reason> (15); <reason.into(> (2); <Unsupported> (2); <error> (2); <unsupported> (2); <reason.to_owned(> (2) |
| other | 6 | text with uppercase characters beyond ASCII (1); text with U+180E (1); a term corpus which is not UTF-8 (1); a stem which is not UTF-8 (1); a stemmed corpus which is not UTF-8 (1); ranking a query with absent or present fields (1) |
| malformed input | 2 | retention policies which aren't integers (1); mail parameters which aren't JSON (1) |
| PHP refuses | 1 | a fulltext query PHP rejects (1) |
| not ported | 1 | fulltext text Rust can't treat as PHP does (1) |
| visibility / policies | 1 | the retention of a collector with an automatic policy (1) |


## Files' tail 4: the edit form's subscribers, view policy timelines, hidden objects' dialogs, relative dates (`wip/files-tail-4`)

From `rust-port` d8f94aff8c (`fabrique-20261230.2`). `fallback-sweep.py --files` on fresh copies of `cebu-20261216.sql` (alice, admin, emilio, valentin), and visitors (`anonymous`, `nobody`) on a fresh copy after `seed-public-install.sh`:

| Reason (requests left to PHP, `--files`) | before (fab70, `fabrique-20261230.2`) | after (fresh fab72, release build of 9647f64fed) |
|---|---|---|
| a transform not made yet (thumbnails: GD) | 1,416 | 1,416 |
| files visible through their objects (detach dialogs of deleted files on repositories) | 28 | 0 |
| saved query parameters not ported (`?createdStart=7 days ago`) | 4 | 0 |
| total | 1,448 of 11,689 | 1,416 of 11,699 |

| Viewer | Rust before | PHP before | Rust after | PHP after |
|---|---|---|---|---|
| alice | 2,873 | 362 | 2,886 | 354 |
| admin | 2,832 | 362 | 2,845 | 354 |
| emilio | 2,268 | 362 | 2,276 | 354 |
| valentin | 2,268 | 362 | 2,276 | 354 |

The 10 new requests are the edit form posts `files_edits()` adds to `--files` (view policy there and back, a subscriber added and removed, a rename, as alice and admin): all Rust's; before this branch, the policy edit's file page and the subscriber posts were PHP's. Visitors (`anonymous`, `nobody`, fab71 then fresh fab73, 1,848 requests): 674 → 666 (thumbnails 666; "logged out" 6 → 0: the curtain lists of two build logs and a repository visitors can't see; dates 2 → 0).

Ported:

1. **The edit form's subscribers** (`files/edit.rs`, `apps/files/src/editor.rs`): `subscriberPHIDs` against `subscriberPHIDs.initial` as PHP's edge transaction reads them (`getArr()`: the posted array rebuilt as PHP builds it, `[]` taking the next integer key), `+` the posted tokens not in the initial ones, `-` the reverse; `getPHIDList()` gives the new value (old, then the adds, less the removes), a change without effect is dropped. The `core:subscribers` transaction, the edges of `PhabricatorSubscriptionsEditor::save()` (subscribed then unsubscribed, the edge editor numbering them in that order: the shared `save_subscription_edges()` now adds in that order, which Herald's editor uses too) and the publish task with `applyOldRecipientLists()`: removed subscribers in `mailCCPHIDs` and the `removed` stamp (not the actor, nor anyone still in To or Cc). Left to PHP: tokens other than users, users who don't exist, initial tokens which aren't the subscribers any more (an edit since the form was drawn), subscriber changes with the form's errors.
2. **View policy changes in file timelines** (`files/page.rs`): `core:view-policy` titles ("changed the visibility from … to …", `fa-lock`): global policies by name, users as `<a href="/p/…/">user (Real Name)</a>`, visible projects with " (Project)", custom policies as the workflow link to `/transactions/{old,new}/<xact>/`; policies Rust can't name and changes from no policy stay PHP's. The timeline's groups are sorted as `groupDisplayTransactions()` sorts them, by `getActionStrength()` then ID (subscriber changes 75, one's own subscription 25, comments 50, others 100).
3. **Hidden and missing objects in the curtain dialogs** (`files/curtain.rs`): an object the viewer can't see got Rust's 404 where PHP raises `executeOne()`'s policy exception: now the "You Shall Not Pass" dialog of revisions, diffs and projects (their titles, policies and special rules), the login page for logged-out visitors (also for repositories), and a 404 for build logs (`HarbormasterBuildLogQuery::willFilterPage()` drops them without rejecting). Attachments of files which no longer exist (the collector's deleted temporary files, as on the dump's repositories): "Unknown Object (File)" in the list (no link, no lock), and the attachment query's rejection in the detach and attach dialogs ("You Shall Not Pass: Unknown Object (VOID)", the install's most open policy).
4. **Relative dates in file searches** (`revision_queries.rs`, `files/search.rs`): `<n> day(s)/week(s) ago` (any case, the date field's placeholder) as `strtotime()` reads it in the viewer's time zone: calendar days back, the wall clock kept; local times skipped or repeated by a transition stay PHP's, as does any other text. Checked against PHP 8.4 (unit test).

What stays PHP's, and why: thumbnails not made yet (GD's bytes), lightbox comments and files with comments, other transactions in file timelines, the policy exceptions of hidden objects other than revisions, diffs and projects for users (repositories, commits: Rust doesn't explain their policies here), files Rust doesn't show which are visible through their objects, subscriber tokens other than existing users, stale edit forms and subscriber changes with errors, relative dates other than days and weeks ago (and local times a transition makes ambiguous), empty raw diffs (PHP's 500), CDN and alternate-domain data, storage engines other than MySQL and local disk (S3: the user's decision).

Sites (`fallback-sites.py`): 3,921 → 3,929, Files 231 → 239: the narrow guards of the subscribers (other tokens, users who don't exist, stale forms, errors), the timeline's unnamed policies, the hidden objects of other types.

Evidence: `parity/web-writes/files-tail-4.json` (12 scenarios as admin: subscribe, unsubscribe, swap with a rename, resubscribe after an unsubscription, self-subscription, the same form twice, policy changes; 4 left to PHP by design) and `files-tail-4-alice.json` (3); page-compare lists `files-tail-4` (alice, admin, after `seed-files-tail-4.py`) and `files-tail-4-anonymous`; tests `files.rs` (`edits`: subscribers, edges and their numbering, the publish task; `curtain_dialogs`: missing files, hidden revisions, build logs), `styles.rs` (view policy titles, strength order, relative dates), `apps/files` (`plans_the_forms_subscribers_like_get_phid_list`), `revision_queries` (`relative_days_read_as_strtotime_reads_them`).

Review fixes (independent review of 7546b296b3: one low, one note): the edit form's tokens are capped at PHP's `max_input_vars` (1,000 per field; more go to PHP, "more tokens than PHP reads") and read with a hash index and hash sets, where a 2 MB post of `.initial[]` tokens cost quadratic work on a Tokio worker; the hidden objects of the curtain dialogs go through `drop_hidden_by_space()`, so a project or repository in a space the viewer can't see answers 404 as PHP does (not loaded) rather than the policy exception. That helper queried `differential_revision.spacePHID`, a column this fork doesn't have (`DifferentialRevision` isn't a `PhabricatorSpacesInterface`): every caller (handles, relationships) would have failed once a space existed; revisions are no longer checked there, which is PHP's behaviour (they have no space), and the reviewer's wider question of spaces in `/D` pages is moot for the same reason.

## Differential's tail 8: the relationship selectors' sources of revisions which don't load (`wip/differential-tail-8`)

From `rust-port` fcaf4fd3c3 (`fabrique-20261230.3`), on fresh copies of the dump (`cebu-20261216.sql`), release builds, the same steps before (the tag's binary) and after (the branch's, 7a34078668): a private copy (`fallback-sweep.py --viewers alice,admin,emilio,valentin --ajax`, then `--differential`) and a copy made public by `seed-public-install.sh` (`--viewers anonymous --ajax`, then `--differential`).

| Census (requests left to PHP) | before | after |
|---|---|---|
| users `--ajax` | 0 of 12,429 | 0 of 12,429 |
| users `--differential` | 302 of 36,465 | 1 of 36,465 |
| visitors `--ajax` | 0 of 3,201 | 0 of 3,201 |
| visitors `--differential` | 0 of 4,818 | 0 of 4,818 |

| Reason (users `--differential`) | before | after |
|---|---|---|
| relationships which don't load (the parent and child selectors' searches from a revision the viewer can't see, or sees and can't edit: emilio and valentin 132 each, alice 24, admin 12) | 300 | 0 |
| internal errors (MySQL deadlocks between the census's own concurrent `differential.revision.edit` calls on revisions of one stack) | 2 | 1 |

Ported:

1. **Sources which don't load** (`relationships.rs`): `PhabricatorSearchRelationshipSourceController` loads the source with `executeOne()` and `CAN_VIEW` and `CAN_EDIT`, so a revision the viewer can't see or edit raises its policy exception, and one which doesn't exist (or a relationship key which doesn't) answers `Aphront404Response`. In the Phabricator style, Rust now hands these to its error pages, which draw PHP's answer for the request's kind: the selector's post (`__ajax__`, no workflow) gets `PhabricatorAjaxRequestExceptionHandler`'s Ajax error (`{"code":"PhabricatorPolicyException","info":"[You Shall Not Pass: …] (Can View|Can Edit) … // …"}`), a workflow request the exception's dialog, a `GET` the policy page, and a missing revision the 404 page in the request's metadata block. Byte for byte on the corpus below.
2. **Review fix of `rejected_ajax()`** (every route): when the exception carries a custom policy's rules, which `rejectObject()` renders as it raises it, PHP's Ajax error also has the rules' hovercard metadata, the `phui-hovercards` behavior and the policy views' resources; Rust's lacked them (found by the corpus, a revision with a custom edit policy). Those errors are now PHP's.

3. **Review fix** (independent review of 7a34078668, one low): `load()` checked Differential (and `load_commit()` Diffusion) only after loading the revision (commit) and its policies, so a viewer who can't use the application got the policy exception (with the revision's ID for one they see) where PHP's object query loads nothing (`canViewerUseQueryApplication()`) and answers the same 404 for every PHID. Both now answer the 404 before loading anything (`viewers_who_cant_use_differential_get_404s`, which fails before the fix). No corpus restricts those applications, so the census and the parity run are unchanged by it.

What stays PHP's, and why:

- Ajax policy errors with a custom policy's rules (above); the modern style (its error pages aren't PHP's answers to Ajax requests); Quicksand; commit sources; logged-out visitors' posts (no visitor opens the selector: it is drawn for users who can edit the revision); developer mode (stack traces).
- The census's concurrent writes (a deadlock between two of its own requests).
- MFA, passwords, OAuth, one-time tokens, API tokens, `conduit.connect` and `conduit.getcertificate`: PHP's by rule; `/config/` out of scope; Mercurial.

Evidence: `parity/web-writes/differential-tail-8-alice.json` (15 scenarios: the parent and child selectors of revisions alice can't see, by monogram, word, PHID, without a query, filtered, as a workflow and as a page; revisions and relationships which don't exist; D9112 with an edit policy of no one, of bob, of a project, of administrators (workflow) and a custom policy) and `differential-tail-8.json` (3, as admin, D51), page-compare's `differential-tail-8` and `differential-tail-8-anonymous`; tests `relationships.rs` (`the_source_of_revisions_which_dont_load_answers_like_php`, `ajax_policy_errors_with_a_custom_policys_rules_stay_phps`), which fail on the tag's sources. No seed script; no new nginx route (`/search/source/revision.has-(parent|child)/PHID-DREV-…/` was routed already).

Checks: Branch release build (39f44b4b2a, with the review fix): workspace tests with MySQL 2364 passed / 0 failed (on 7a34078668; after the review fix `relationships` 9 / 9 and `styles` 177 / 177), `cargo +nightly fmt --check` and clippy `-D warnings` clean, nginx routing 568 ok / 0 non-ok (no new route), `test_page_compare.py` OK. Full `parity-all.sh` on fresh fab65 and fab66 (the valid run; a first run on 7a34078668 was stopped when the host's memory pressure killed the copies' databases): writes 1809 / 60 / 0 (1869, as at the tag), web-writes 3145 / 146 / 0 (3291: the tag's 3128 / 145 / 0 plus `differential-tail-8-alice` 14 / 1 / 0, the custom edit policy left to PHP by design, and `differential-tail-8` 3 / 0 / 0), verdicts == scenarios. Page-compare on a fresh private copy (7a34078668): alice 866 / 0 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, then `seed-herald-tail.py` and realdata 518 / 31 / 4; on a fresh public copy (session `none`): anonymous 61 / 0 / 0, realdata-anonymous 786 / 12 / 5; every DIFFERENT is D9115's. `differential-tail-8` (39f44b4b2a, fresh copies) alice 4 / 1 / 0, admin 3 / 2 / 0, `differential-tail-8-anonymous` 0 / 2 / 0 (the "PHP serves it" entries are Rust's JSON answers for revisions the viewer can edit, which carry no `X-Phab-Style`, and the visitors' pages, which stay PHP's).

## Search, flags and subscriptions, sixth pass (`wip/search-tail-6`)

From `rust-port` fcaf4fd3c3 (`fabrique-20261230.3`), on fresh copies of the dump (`cebu-20261216.sql`), release builds, the same steps before and after: a private copy (`fallback-sweep.py --viewers alice,admin,emilio,valentin --search`, then `--search-forms`, then `--search-actions`) and a copy made public by `seed-public-install.sh` (`--viewers anonymous,nobody`, the same three modes).

| Census (requests left to PHP) | before | after |
|---|---|---|
| `--search`, users | 12 of 11,101 | 7 of 11,101 |
| `--search`, visitors | 0 of 5,340 | 0 of 5,340 |
| `--search-forms`, users | 119 of 1,447 | 36 of 1,447 |
| `--search-forms`, visitors | 54 of 688 | 12 of 688 |
| `--search-actions`, users | 162 of 9,585 | 61 of 9,585 |
| `--search-actions`, visitors | 44 of 4,250 | 0 of 4,250 |

| Reason | before | after |
|---|---|---|
| muting other objects (Git and Mercurial commits, build plans; users) | 80 | 0 (40 Mercurial ones now "commits of other repositories") |
| subscriptions to other objects (commits, build plans; users) | 40 | 0 (20 Mercurial ones now "commits of other repositories") |
| commits of other repositories (Mercurial, by rule; users) | 0 | 60 |
| policies of other objects (custom policy dialogs of commits and build plans; users) | 37 | 0 |
| policies of other object types (`/policy/edit/type/DSHB/`; users) | 4 | 0 |
| logged out (visitors: `/search/default/`, `/search/order/`, the global search's Saved Queries; the sync log's queries, not routed) | 44 + 2 + 6 | 0 |
| a datasource not ported (build initiators, user log types; users / visitors) | 30 / 10 | 0 / 0 |
| a saved search query (the Conduit log's advanced search and Saved Queries, people logs' and settings' Saved Queries; users) | 10 | 0 |
| (not routed) Rust's (Harbormaster artifacts, logs, steps, targets: PHP's 404; `differential/diff`, `feed/transactions`; users / visitors) | 72 / 36 | 24 / 12 (`differential/diff`, `feed/transactions`) |
| the sync log's queries (users) | 12 | 12 |
| hovercards of other objects, handles Rust can't render (users) | 8 | 8 |

Ported:

1. **Subscriptions and mutes of Git commits and build plans** (`object_subscriptions.rs`): `PhabricatorSubscriptionsEditController` and `PhabricatorSubscriptionsMuteController` (dialog and post) through the objects' editors with a web content source. Commits go through `commit_edit::apply` (`PhabricatorAuditEditor`): `subscribers.add`/`.remove` of the viewer, and a web-only `mute` transaction (the `core:edge` of `PhabricatorMutedByEdgeType`, alone, never from Conduit; the publish task's `mailMutedPHIDs` as the edit leaves them); the author gets PHP's "Automatically Subscribed" dialog. Build plans go through `plan_edit::follow_plan` (`HarbormasterBuildPlanEditor`: the plan saved, the transaction, the edges and their inverses; no feed, no mail). Mutes without effect, Mercurial commits, commits and plans the viewer can't see stay PHP's; objects which don't exist are PHP's 400 / "Bad Object".
2. **Build plan timelines** (`harbormaster/phabricator.rs`): `core:subscribers` titles (the subscribers' hovercard links) and hidden mutes (`shouldHide()`), so a plan someone subscribed to keeps its Rust page.
3. **Custom policy dialogs** (`policy_edit.rs`, `apps/policy/src/create.rs`): objects and types `CMIT` and `HMCP` (with the subscribers rule), the type `DSHB`; `policy.create` takes these types too. Hidden objects and applications the viewer can't use stay PHP's; missing objects are PHP's 404.
4. **Visitors and saved queries** (`saved_queries.rs`): the controllers PHP shows only to users (save, rename, delete, pin, delete builtin, order) give a visitor the login page or the "Login Required" dialog; the global search's Saved Queries page (`/search/query/edit/`, for users too: Rust answered it as a saved query no one has, a 404); the sync log's queries (`/diffusion/synclog/query/<key>/`: the login page, nginx routes them; users' stay PHP's).
5. **Typeaheads** (`datasource.rs`): `PhabricatorUserLogTypeDatasource` (the 20 log types in PHP's class order) and `HarbormasterBuildInitiatorDatasource` (applications, the people functions and Herald rules: `H<id> <name>`, archived rules closed, by name prefix or `H<id>`); nginx routes them.
6. **Saved queries of system lists**: the Conduit call log's advanced search (the empty query saved under PHP's key, the builtin queries' forms) and Saved Queries page, with Conduit's application menu (`controller_menu_of()`); the Saved Queries pages of the activity logs and the settings list for administrators.
7. **Harbormaster's engines without pages** (`/harbormaster/<artifact|log|step|target>/query/<key>/`): PHP's 404 page for users, the login page for visitors (nginx routes them; deeper paths stay PHP's).

What stays PHP's, and why:

- Mercurial commits (by rule); mutes without effect; commits and build plans the viewer can't see.
- The users' sync log (`DiffusionSyncLogSearchEngine`'s list), `differential/diff` queries (Differential, another branch's), `feed/transactions` (a real page Rust doesn't draw); the modern style's subscriber titles on build plans.
- Revision handles in `/policy/explain/` and `RIDT` hovercards.
- MFA, passwords, OAuth, one-time tokens, API tokens, `conduit.connect` and `conduit.getcertificate`: PHP's by rule; `/config/` out of scope.

Shared code touched: `apps/diffusion/src/commit_edit.rs` (the web-only mute; Conduit unchanged), `apps/herald/src/web.rs` (`RuleFilter::name_prefix`), `apps/policy/src/create.rs` (types `CMIT`, `HMCP`, `DSHB`), `phab-web/src/datasource.rs` (two classes, two composites factored), `herald/rule_page.rs` (`hidden_edge`, `value_phids` made crate-visible). Nothing in Differential's crates.

Evidence: `parity/web-writes/search-tail-6-alice.json` (23), `parity/web-writes-public/search-tail-6-anonymous.json` (5), `parity/ajax/search-tail-6-dialogs.json` (11) and `parity/ajax/search-tail-6-typeaheads.json` (26), page-compare's `search-tail-6` and `search-tail-6-anonymous`; tests `harbormaster.rs` (`plan_follows`), `diffusion.rs` (`commit_follows`), `typeahead.rs` (`user_log_type_and_build_initiator_typeaheads`), `styles.rs` (plan subscriber titles, `conduit_log_saved_queries`, Saved Queries pages, Harbormaster's 404s), `fulltext.rs`, `anonymous.rs` (saved-query controllers, sync log queries, `harbormaster_engines_without_pages_of_visitors`), `web_edit.rs`, unit tests of `plan_edit` and `policy::create`; nginx routing checks.

Review fixes (independent review of e7e97a9d83: no high or medium finding). L1: two subscriptions or mutes of a build plan at once both read "not subscribed" before the plan's row lock and wrote two transactions; `follow_plan()` now takes the lock (`save_plan()`'s `SELECT ... FOR UPDATE`) first and reads the subscribers and mutes on the same connection (`phab_db::edges::load_edges_in`, PHP's `beginReadLocking()` and reload). The commit editor (`diffusion.commit.edit`, the web's subscriptions and mutes) locks the commit's row and leaves to PHP, before writing, a commit whose status, subscribers, unsubscribers or mutes changed since it planned ("commits which changed during the edit"). Tests hold the row lock while two posts run (`while_locked()`): one transaction; they failed without the fix (two rows, two successful mutes). L2: the build initiator typeahead's escaping is tested with `T%` and `T_x` rules (without `like_escape()`, every "T" rule matched). Notes as tests: a commit Alice can't see, a viewer who can't use Diffusion, Harbormaster or Herald, posts without a valid CSRF token: PHP's or refused, nothing written.

Checks (release build of 5564cb9d98, with the review fixes): full `parity-all.sh` on fresh fab72 and fab73: writes 1809 / 60 / 0 (1869, as at the tag), web-writes 3150 / 146 / 0 (3296: the tag's 3128 / 145 / 0 and `search-tail-6-alice` 22 / 1 / 0, the one left to PHP its Mercurial commit by rule), verdicts == scenarios; then on fab73 made public `web-writes-public/search-tail-6-anonymous.json` 5 / 0 / 0 and search-tail-6-anonymous 23 / 0 / 0, on fab72 search-tail-6 19 / 0 / 0 as alice and as admin. Page-compare on fresh copies (binary of 1f1092980c): alice 866 / 0 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, after `seed-herald-tail.py` realdata 518 / 31 / 4 (binary of e7e97a9d83), on a public copy realdata-anonymous 786 / 12 / 5; every DIFFERENT is D9115's. Ajax corpora `search-tail-6-dialogs` and `-typeaheads` 36 / 1 / 0 as alice and as admin. Workspace tests with MySQL 2365 passed / 0 failed (the new checks are in existing test functions), nginx routing 572 ok / 0 non-ok, `test_page_compare.py` OK, `cargo +nightly fmt --check` and clippy `--workspace --all-targets -D warnings` clean.

## Projects' tail 5: the creation forms nginx sent to PHP (`wip/projects-tail-5`)

From `fabrique-20261231.1` (2fa3442195), on fresh copies of the dump (38 projects, no subproject, milestone, space, custom field or workboard), with `fallback-sweep.py --projects` as alice, admin, emilio and valentin, and as `anonymous` and `nobody` on a fresh public copy (`seed-public-install.sh`). The census counted every answer Rust gave, but `--projects`, unlike the other censuses, didn't check whether nginx sends the request to Rust at all: the creation form of projects (`/project/edit/`, `/project/edit/form/default/`) and its subproject and milestone variants (`?parent=N`, `?milestone=N`) had no Rust route (Rust answered 404) and no nginx location, so the 312 users' and 156 visitors' requests the census asked of them went to PHP while the census showed 0. `--projects` now marks requests nginx doesn't route as "(nginx sends it to PHP)", and posts the creation form as a browser does (a root project per viewer with a description, an icon, a color and a hashtag; one by the form's key with a member; a subproject).

Before (release build of the tag, the tag's nginx configuration, the census of this branch):

| Census | Requests | Fall back | Reasons |
|---|---|---|---|
| `--projects`, users | 6,710 | 324 | "(nginx sends it to PHP)": the subproject form 152 (38 pages), the milestone form 152 (38), the creation form 8 (2), the creation posts 12 (3) |
| `--projects`, visitors | 1,846 | 156 | "(nginx sends it to PHP)": the subproject form 76, the milestone form 76, the creation form 4 |

Ported:

1. **The creation form** (`project_create_page.rs`, `PhabricatorProjectEditController` without an ID, then `PhabricatorProjectEditEngine::buildResponse()` of `initializeNewProject()`'s object, Phabricator style): the builtin form by both of its URIs (the form posts to the URI it was drawn from), the edit form's fields with a new project's values (no name and no `value` attribute, an empty description, the icon set's default icon and color, the application's default view, edit and join policies, whose custom policy dialog is the type's, `/policy/edit/type/PROJ/`), the "Initial Members" tokenizer the web shows only on creation, "Create New Project" and the cancel button to the list. `project.create` is checked first (`requireApplicationCapability()`), then the installation (custom fields, subtypes, spaces and configured forms stay PHP's, as for the edit form).
2. **The subproject and milestone forms** (`?parent=N`, `?milestone=N`, by ID or PHID): the parent's query requires view and edit (its policy exceptions are the edit form's: "You Shall Not Pass" pages, compared byte for byte), its handle first in the form ("Parent" or "Milestone Of", `AphrontFormHandlesControl` with the hovercard of `renderHandleList()`, `Control::LabeledHandles`), the crumbs of `setProject()` (the parent's profile, "Subprojects"), the cancel button to the parent's subprojects; milestones have no icon, color, members or policies (`willConfigureFields()`).
3. **The creation posts of root projects** (`web::create()`, `editor::apply_with_defaults()`): `buildEditResponse()`'s transactions, `core:create` then each field's in the form's order (name, description, icon, color, hashtags, members, view, edit and join policies), those whose value is the empty form's marked `core.default` (`setIsDefaultTransaction()`: the policies the form posts unchanged, in PHP's metadata order), those without effect dropped, with a web content source, through the editor `project.edit` uses for new projects (its policy checks, hashtags, mention edges of the description, feed and mail task); then `newEditResponse()`: a redirect to `/project/view/<id>/` with the form's submit cookie.

After (release build of the branch, the same copies):

| Census | Requests | Fall back before | Fall back after | Reasons after |
|---|---|---|---|---|
| `--projects`, users | 6,898 (6,710 before) | 324 | 5 | the creation of subprojects 4 (one post per viewer, by design); `project.edit`'s new group with a policy which excludes alice 1 |
| `--projects`, visitors | 1,846 | 156 | 0 | none |

The users' census asks more after because the before run's `project.edit` (Rust's at the tag) created `census-new-group`, whose pages the after run asks too; the same group's creation is then refused for its taken name with alice's excluding policies, an error order Rust leaves to PHP (a second run on one copy; on a fresh copy it is Rust's, as at the tag). Checked again on a fresh copy, one run: 4 of 6,710 users' requests fall back, the four subproject posts.

What stays PHP's, and why: posts creating subprojects and milestones (the `parent` and `milestone` transactions, the hierarchy's policies), forms PHP shows again (no name, a taken name or hashtag, policies which exclude the viewer: the form with its errors), members PHP resolves from usernames, descriptions with attached files, object and custom policies, icons and colors the form doesn't offer, query strings other than one `parent` or `milestone` (PHP prefills fields from `?name=`, `?template=`...), parents which don't exist (PHP's unhandled exception), milestones as parents (PHP's dialogs), subprojects as parents (their ancestors' crumbs), milestone forms of projects which have milestones ("Previous Milestone"), forms other than the builtin `default`, the modern style's `GET`, viewers without `project.create`; the edit engine's `parameters/`, `nomanage/` and `nocreate/` pages (not routed).

Evidence: `parity/web-writes/projects-tail-5-alice.json` (12, 5 same and 7 left to PHP: the defaults, everything with mentions and two members, the form's key, the submit button's field, a join policy of administrators; left to PHP: no name, a taken name, an excluding view policy, the members' view policy, a subproject, a username, an attached file), `parity/web-writes/projects-tail-5.json` (2, as admin: an administrators-only project, members admin and alice); page-compare lists `projects-tail-5` (14, alice and admin: 11 same, 3 PHP's by design) and `projects-tail-5-anonymous` (4: the login pages); nginx location `^/project/edit/(form/default/)?$` and six checks. Tests: `styles.rs` `project_creation_forms_render_in_the_phabricator_style` and `project_creation_forms_leave_the_rest_to_php`, `project_edit.rs` `projects_are_created_from_the_web_form`, `project_create_page` unit test of the query string; each fails without its change.

## Harbormaster's tail 6: workflows and step settings (`wip/harbormaster-tail-6`)

From `fabrique-20261231.1` (2fa3442195), on fresh copies of the dump (`cebu-20261216.sql`), release builds (the tag's binary, then the branch's), the same steps in the same order before and after: a private copy, `fallback-sweep.py --harbormaster --viewers alice,admin,emilio` (pages, the bots' reads and writes, Harbormaster's dialogs posted as workflow requests, what users post from Harbormaster's dialogs and forms, everything again); a public copy after `seed-public-install.sh`, `--harbormaster --viewers alice,anonymous,nobody`. The census script gained the dialogs and the users' posts on this branch; both columns are with it.

| Census (requests left to PHP) | before | after |
|---|---|---|
| `--harbormaster`, users (private copy) | 52 of 10,581 | 12 of 10,865 |
| `--harbormaster`, alice and visitors (public copy) | 24 of 6,277 | 7 of 6,287 |

| Reason, `--harbormaster` (users; public copy in parentheses) | before | after |
|---|---|---|
| a workflow request: log downloads with their file (users, visitors), "Run Plan Manually" submissions, administrators' plan and step edit forms | 25 (+4) | 7 (the edit forms, administrators only) |
| a request method not ported: posts to `/harbormaster/step/add/<id>/` | 12 (+9) | 0 |
| a build step field not ported: step pages after an edit wrote `builtin.wait-for-message` | 10 | 0 |
| requests which aren't form posts: "Run Plan Manually" opened as a workflow | 3 | 0 |
| logged out: visitors' "Download Log" workflow posts | (8) | 0 |
| tags or subscribers of new plans (a new plan with a subscriber) | 1 | 1 |
| internal error: `queryautotargets` racing: the census asks lint and unit of a new diff at once, both create its autobuild and the unique key `(buildablePHID, planAutoKey)` refuses the second (PHP fails the same way: `generateBuildTargetMap()` says so and catches nothing); Rust rolls back, PHP answers the replayed call, which then finds the build | 1 (+3) | 4 (+7) |

Ported:

1. **"When Complete"** (`harbormaster/phabricator.rs`): HTTP steps' `builtin.wait-for-message` setting (`HarbormasterBuildStepCoreCustomField`, offered where `supportsWaitForMessage()`), shown after the settings under its "Next Steps" section header (`appendFieldsToPropertyList()`: the header only before a property it heads, then a new property part, `phui/views.rs::property_part()`); select settings (method, "When Complete") named by their options in properties (`idx()`: nothing for a value which isn't an option) and in titles (`idx($options, $v, $v)`).
2. **The step list's posts** (`harbormaster/step_forms.rs`, routed): the plan's policy exception as a workflow dialog; otherwise the page, in the metadata block of `__metablock__` (`CelerityStaticResourceResponse` reads it from any request); Quicksand and the modern style's posts stay PHP's.
3. **"Run Plan Manually" as a workflow** (`harbormaster/forms.rs`): `isFormPost()` decides (the opening is not one: the dialog, its field "Required"); the submission runs the plan, its resources computed first, and answers the redirect JSON; the autoplan's dialog through the workflow.
4. **"Download Log" as a workflow** (`harbormaster/log.rs`): the dialogs as PHP's JSON; with the file, `newDownloadResponse()`'s `{"redirect": ..., "close": true}`; visitors' posts too (`PublicPostViewer`: PHP checks no CSRF token, nothing is written).

What stays PHP's, and why:

- Administrators' plan and step edit forms asked as workflow requests: no browser sends them (the "Edit" links aren't workflow links); PHP's edit engine answers a full-width dialog.
- New plans with subscribers (`core:subscribers` on creation), live logs without a line map on the log page (PHP's empty log view), the step list's posts in the modern style, visitors' posts without a session, Quicksand.
- `queryautotargets` losing the race for a new diff's autobuild (PHP's own error; the replayed call is answered by PHP, so no client sees it; a real bot asks lint and unit one after the other).
- HTTP steps in the worker; MFA, passwords, OAuth, one-time tokens, API tokens, `conduit.connect` and `conduit.getcertificate`: PHP's by rule; `/config/` out of scope.

Evidence: page-compare's `harbormaster-tail-6` (8 pages after `seed-harbormaster-tail-6.py`: the "Waiting Build" step's page and form, its plan, "Run Plan Manually", the step list, the live log's download dialog and page, build 1) as alice and admin, `harbormaster-tail-6-anonymous` for visitors of a public copy (and alice, admin); `parity/web-writes/harbormaster-tail-6.json` (13), `-alice.json` (7), `parity/web-writes-public/harbormaster-tail-6-anonymous.json` (4). Tests: `styles.rs` (`harbormaster_workflows_and_step_settings_render_in_the_phabricator_style`, `harbormaster_log_downloads_answer_workflows`, `harbormaster_log_download_workflows_follow_the_file_policy`, `harbormaster_step_list_answers_workflows`, `harbormaster_plan_run_answers_workflows`), `harbormaster.rs` (`log_fragments`: the download's workflow redirect); each fails without its change.

Checks: parity-all on fresh fab68/fab69 (release build of 0d971998b8, 126 min): writes 1809 / 60 / 0 (1869, as at the tag), web-writes 3187 / 147 / 0 (3334: the tag's 3167 / 147 / 0 and the new `harbormaster-tail-6` 13 / 0 / 0 and `-alice` 7 / 0 / 0), verdicts == scenarios; the public corpus `harbormaster-tail-6-anonymous` 3 / 1 / 0 (same / left to PHP / DIFFERENT: the post without a session). page-compare on fresh copies (same / PHP serves / DIFFERENT): alice 866 / 0 / 4, admin 929 / 5 / 4, common 65 / 14 / 0, realdata 518 / 31 / 4 (after `seed-herald-tail.py`), realdata-anonymous 786 / 12 / 5 (every DIFFERENT is D9115's); harbormaster-tail-6 14 / 2 / 0 (alice and admin; the two: the live log's page, "logs without a line map"), -anonymous 22 / 2 / 0 (visitor, alice, admin). nginx routing exit 0, 572 ok / 0 other; `test_page_compare.py` OK; `cargo +nightly fmt --check`, clippy `--workspace --all-targets -D warnings` clean; workspace tests with MySQL 2370 passed / 0 failed (before the review fixes; after them `styles` 179 / 179 and `harbormaster` 1 / 1, then, once the tests were split for clippy, `styles`' Harbormaster tests 8 / 8).

## Herald's tail 5: object rules of repositories, the commit test console, rule transcripts, visitors' webhooks (`wip/herald-tail-5`)

From `rust-port` dce416143b (`fabrique-20261231.2`). The census ran on the same fresh copies of `cebu-20261216.sql` twice, first with the tag's release build and then with the branch's: a private copy (fab65, seeded with `seed-herald-tail-4.py`, `fallback-sweep.py --herald --viewers alice,admin,emilio,valentin`) and a public one (fab66, `seed-public-install.sh` then `seed-herald-tail-4.py`, `--viewers anonymous,nobody`). The first run's dry runs added transcripts, so the second asked more pages (18,353 requests against 13,617). That makes the comparison conservative: every new transcript page was served by Rust.

| Reason (requests left to PHP) | before (tag) | after (branch) |
|---|---|---|
| an object Herald rule (H38's page, edit form, disable dialogs, `/herald/edit/?content_type=commit&rule_type=object`) | 20 | 0 |
| names of objects Rust doesn't look up (test console: R1's and R2's commits, object and event steps) | 16 | 12: "Mercurial repositories" (R1, 8) and "dry runs of commits" (R2's event step, 4) |
| a transcript of an adapter not ported (the rules, fields and profile views of transcript 733, where a rule about rules ran) | 12 | 0 |
| viewers who can't create webhooks (`/herald/webhook/edit/`) | 3 | 0 (PHP's policy exception; the posts stay PHP's) |
| an action the Herald adapter doesn't have (H21's form) | 1 | 1 |
| total | 52 of 13,617 | 13 of 18,353 |

Visitors: 10 → 0 of 6,344 requests: the webhook's page (`logged out`) and its test and key dialogs (PHP's login page) went from 8 to 0, and H38 (an object rule) from 2 to 0.

On the fresh copies of the final checks (fab67 seeded with `seed-herald-tail.py` then `seed-herald-tail-4.py`), the users' run left 256 of 13,889 requests to PHP. 243 of them are "Herald tag fields of transactions Rust doesn't load" (the revision event step of the test console, `differential/src/edit.rs`, unchanged since the tag): a rule of `seed-herald-tail.py` causes them, and the census before had not run that seed. The other 13 are the ones above. Visitors on fab68: 0 of 6,344.

Ported (Phabricator style):

1. **Object rules of repositories** (`herald/rule.rs`, `rule_page.rs`, `rule_edit.rs`, `rule_form.rs`, `forms.rs`). These are the rule page with its "Trigger Object" row, the form of an existing rule, and the disable dialog. The form shows "This rule triggers for ...", lists the object's other rules as dependable rules, and uses the commit "object" rule type, now in `catalog/herald.json` (`generate-catalogs.php` no longer skips object rules). The edit policy is the repository's (`editPolicy`), as `HeraldRule::getPolicy()` asks of the trigger object. It decides which actions are disabled and when PHP's policy exception is shown ("Object rules inherit the edit policies of their objects."). Visitors get the page too.
2. **PHP's exception for an object rule form without an object** ("No valid object provided for object rule!"). PHP raises it before checking any token, so Rust draws it for a GET whatever the token.
3. **The test console's commit event** (`herald/test_console.rs`): `R<id>:<full hash>` names of Git commits the viewer can see (`load_visible_by_identifiers`) get the event form with "Commits". A commit that doesn't exist or is hidden gets PHP's name error.
4. **Rule transcripts where a rule about rules ran** (`herald/transcript.rs`): the rules, fields and profile views.
5. **Webhooks**: visitors of a public install get the webhook's page (Herald's menu without the viewer's queries) and PHP's login page for the test and key dialogs. Viewers who can't create webhooks get PHP's policy exception on the creation form ("Unknown Object (????)", with the Webhooks crumb).

What stays PHP's, and why:
- Writes of object rules: every post to their forms and disable dialogs, before anything is read. The Rust editor doesn't save them, and PHP's object step picks the target.
- Object rules of projects and of other objects.
- The object rule form naming an object (`targetPHID`).
- Mercurial commits.
- Dry runs of commits: they write a transcript of the commit adapter.
- H21's form: a seeded global rule with an action only personal rules have.

Evidence:
- `parity/web-writes/herald-tail-5-alice.json`: 7 scenarios, 4 same, 3 left to PHP, 0 DIFFERENT. The 4 same are the commit event form, a commit with another event, and an unknown hash or repository. The 3 left to PHP are the dry run, a short hash and the webhook creation refused.
- `herald-tail-5.json` (admin): 1 scenario, left to PHP (creating an object rule of R2). Two scenarios on H38 (disabling it, saving it unchanged) were removed: H38 exists only after `seed-herald-tail-4.py`, so on parity-all's unseeded copies both sides answered 404. Posts of object rules are left to PHP in `styles.rs` (`object_herald_rules_render_in_the_phabricator_style`).
- page-compare's `herald-tail-5` (13 pages): 13 same as alice and as admin. `herald-tail-5-anonymous`: 13 same.
- `herald-tail-4`: alice 53 / 0 / 0, where the tag had 52 / 1 (the creation form's exception is now Rust's).

## People and settings, sixth pass (`wip/people-tail-6`)

From `fabrique-20261231.2` (dce416143b). Authentication (MFA, passwords, OAuth, one-time tokens, sessions, API tokens, `conduit.connect`/`getcertificate`) and its settings panels stay PHP's by rule; `/config/` is out of scope.

The census of `wip/people-tail-5` was down to its rule-bound fallbacks, so `fallback-sweep.py --people` now asks more of what users reach from people pages: each user's hovercard (as `JX.HovercardList` posts it), the approve dialog's `via/profile/` entry, the creation forms and the invite form, the 20 newest activity log entries, the list's next pages, administrators' panels of bots and mailing lists, more people searches (orders, `usernames[]`, "Has MFA"), posts of values PHP refuses (an unknown time zone, an unsafe monospaced font, an unknown translation) and profile changes (title, a blurb with mentions, the real name), each posted back.

Census: on fresh copies of `cebu-20261216.sql`, the tag's release build then the branch's on the same copies: `--people` as alice, admin, emilio and valentin on a private copy (10,080 requests, 2,708 URLs), `--people --viewers anonymous,nobody` on a public copy (`seed-public-install.sh`, PHP restarted; 4,858 requests). The sweep reads nginx's routes from the worktree, which routes `/people/invite/send/` now: at the tag nginx sent it to PHP (the tag's binary has no such route and answered 404), counted below as "(nginx sends it to PHP)".

| Reason (requests left to PHP, users) | before | after |
|---|---|---|
| this settings panel (password, external accounts: by rule) | 16 | 16 |
| settings PHP refuses (an unsafe monospaced font) | 4 | 0 |
| settings PHP refuses (an unknown time zone or translation) | 8 | 8 |
| orders Rust doesn't run (`order=username`, `relevance`) | 8 | 0 |
| (nginx sends it to PHP): `/people/invite/send/` | 4 | 0 |
| search parameters Rust doesn't read (`usernames[]=alice`) | 4 | 0 |
| the MFA constraint (administrators) | 1 | 0 |
| the invites of an install (administrators' list, then form) | 1 | 2 |
| total | 46 | 26 |

| Reason (requests left to PHP, visitors) | before | after |
|---|---|---|
| logged out (`/people/create/`, `/people/new/{standard,bot,list,bogus}/`) | 10 | 0 |
| (nginx sends it to PHP): `/people/invite/send/` | 2 | 0 |
| total | 12 | 0 |

The hovercards of every user, the approve dialog's entry, the activity log entries, the bots' and lists' panels and the profile changes were already Rust's.

Ported:

1. **`user.search`'s "Has MFA"** (`apps/people/src/search.rs`): administrators' `mfa` constraint (`isEnrolledInMultiFactor`), given or saved (`PhabricatorSearchThreeStateField`, a boolean). Rust refused it with PHP's "not a valid constraint" error, which PHP gives only to other viewers; a saved `mfa` (an administrator's query) is no field, so no condition, of other viewers (it went to PHP).
2. **People searches' orders** (`people_search.rs`): `buildQueryFromSavedQuery()` takes a builtin order or alias (`created` is `newest`, whose option `getValueForControl()` selects), else the first builtin order (`newest`; no option selected); `relevance` runs through `user.search` (its first page; cursors stay PHP's), `newest` without a fulltext query. With custom user fields (`user.custom-field-definitions`), whose integer, boolean and date fields add orders, an order outside the builtin ones stays PHP's (review).
3. **"Has MFA" in people searches**, for administrators: the field's value saved and passed to `user.search`; other users have no such field.
4. **Fields given as arrays** (`usernames[]=alice`, `order[]=…`, aliases such as `isSystemAgent[]`; `mfa[]` for administrators): `getStr()` casts the array with `phutil_string_cast()`, PHP's exception page (500, the People crumb, "Create New User" for administrators) before anything is saved. Keys read as `parse_str()` reads `name` and `name[]` (the last form given wins); other bracketed keys and arrays of keys which aren't fields stay PHP's.
5. **The invite form** (`/people/invite/send/`, routed): PHP's 403 for users (pages and posts), the login page for visitors (the "Login Required" dialog of their workflow clicks); administrators' form, which mails invites, stays PHP's.
6. **Visitors' creation forms**: `/people/create/` and `/people/new/<type>/` (an unknown type too) give the login page, as `willBeginExecution()` does before anything else.
7. **An unsafe monospaced font** (`settings/form.rs`): when it is the one setting of a post PHP refuses, PHP's form again: `PhabricatorMonospacedFontSetting`'s message, every field with its posted value, the font marked "Invalid" (the edit engine marks the refused field only), in both styles; the External Editor panel's refused pattern takes the same path.

What stays PHP's, and why: the authentication panels (by rule); administrators' invites list (it shows invitees' addresses) and form (it mails invites); values a settings select doesn't offer (an unknown time zone, whose message lists PHP's time zones in its tzdata order, or translation: no browser posts them) and posts with several refused values (PHP lists each); arrays of keys which aren't fields and other bracketed keys.

Evidence: `parity/writes/people-tail-6.json` (6: user.search with "Has MFA", two users enrolled, its errors) and `people-tail-6-alice.json` (1: PHP's error for a user), `parity/web-writes/people-tail-6-alice.json` (17: orders, arrays, the invite form's 403, monospaced fonts; 16 same, 1 left to PHP) and `people-tail-6.json` (6: "Has MFA" with two users enrolled, an array; 5 same, 1 left to PHP); page-compare's `people-tail-6` (20 pages: as alice 19 same and 1 PHP's, `mfa[]`, no field of hers; as admin 19 same and 1 PHP's, the invite form) and `people-tail-6-anonymous` (20 login pages, the same); tests `administrators_find_users_with_mfa` (`apps/people/tests/search.rs`), `ordered_and_mfa_people_searches` and `array_people_searches` (`styles.rs`), the monospaced font in `settings_pages_php_draws_differently_go_to_php` (`styles.rs`) and `saves_php_refuses_go_to_php` (`settings.rs`), the invite form in `settings_lists_global_defaults_and_invites_of_users_and_administrators`, visitors' forms in `login_required_dialogs_of_users_only_pages` (`anonymous.rs`); each fails without its change.

## System's tail 4: system pages, applications and the common leftovers, fourth pass (`wip/system-tail-4`)

From `fabrique-20261231.3` (2a0176ba45). Census with `fallback-sweep.py --system` on fresh copies of `cebu-20261216.sql`: alice and admin on a private copy (fab72), a visitor without cookie (`nobody`) on a copy made public by `seed-public-install.sh` (fab73). On both copies PHP first drew every typeahead help page once (`TYPEAHEAD_HELP_PAGES` and `TYPEAHEAD_CATALOG_HELP_PAGES` through the proxy with `X-Phab-Skip-Rust`), otherwise their cold one-off markup cache counts 66 and 33 requests "one-off markup PHP hasn't cached" on both sides. "Before" is the release build of the tag, "after" the branch's, on the same copies, in that order.

| Sweep | Requests | PHP before | PHP after |
|---|---|---|---|
| `--system`, users (alice, admin) | 4,743 / 4,745 | 25 | 10 |
| `--system`, visitor | 2,379 / 2,380 | 29 | 3 |

(One more request after: the search for `PHID-USER-none` is now a fulltext search, whose saved query's results page the census asks too.)

Before, users: a query PHP's compiler rejects 4 (`/search/?query=core%3A` and its saved query's page), a query Rust can't compile 4 (`Ölmühle`), logged out 4 (robots.txt and the favicon of the file domain without a cookie), searches which might be jumps 4 (`PHID-USER-none`, by GET and by the search box's post), mail from Harbormaster 4 (`/mail/detail/79/`, `81/`: "a mail naming objects Rust doesn't link" for alice, "mail to projects or lists" for admin), the test datasource's help 2, Search's application page 2 ("an application configuration panel"), `/daemon/log/` 1 (admin, "a page without its Phabricator style"). Visitor: the documentation pages of the 19 edit methods 19 ("documentation pages PHP fails to render for visitors"), compiler errors 2, `Ölmühle` 2, logged out 2 (`/S1`, `/daemon/bulk/query/authored/`), PHID searches 2, the test datasource 1, Search's page 1.

Ported:

1. **Edit methods' documentation for visitors**: `generate-catalogs.php` rendered the catalog's anonymous variant on the private dev install, where PHP fails every page for visitors; it now renders it with `policy.allow-public` on (a scoped environment), as a public install does: the 19 edit methods (`project.edit`, `differential.revision.edit`, `user.edit`, …) render for visitors as for users. The regenerated `conduitdocs.json` differs only in those 19 `anonymous` entries (false to the users' rendering); generated identically on a private and a public copy.
2. **Search's application page**: `PhabricatorSearchApplicationStorageEnginePanel`, the "Search Engines" box: the services of `cluster.search` (unset or the default, a readable and writable MySQL service; any other value stays PHP's) under PHP's headers (Engine Name, Writable, Readable, its values readable then writable as PHP writes them), the `cluster.search` instructions (a one-off remarkup view) as the table's notice.
3. **`/daemon/log/` in the Phabricator style** (administrators): the navigation with "All Daemons" selected, which draws the crumbs (`setCrumbs()`, `has-crumbs`), `PhabricatorDaemonLogListView`'s table (status icons and tooltips, launch dates), the empty cursor pager; query strings, more than a page and statuses PHP rewrites stay PHP's.
4. **Visitors' 404s**: `/S<id>` of a space which doesn't exist and `/daemon/bulk/query/authored/` (a users-only builtin) are PHP's 404 page, drawn for visitors; existing spaces stay PHP's for them.
5. **Mail from an application**: the sender's handle links to the application (`/harbormaster/`), and only projects expand as mail actors (`PhabricatorMetaMTAMemberQuery`): the application's PHID is its own actor, so administrators get PHP's policy exception and recipients the page.
6. **Compiler errors of fulltext queries**: PHP's message (`PhutilSearchQueryCompilerSyntaxException`) as the results page's "Query Errors" box, without results, pager or "Use Results", at `/search/?query=` (which saves the query as before) and at the saved query's page; the modern style stays PHP's.
7. **Searches for PHIDs no object has**: `PHID-USER-`, `-DREV-`, `-PROJ-`, `-FILE-` and `-HRUL-` names without a row in their table aren't jumps (`PhabricatorObjectQuery::withNames()` loads nothing and no other extension matches): fulltext searches, as PHP does. PHIDs of existing objects (visible or not) and of other types stay PHP's.

After: users 10: `Ölmühle` 4 (Rust doesn't fold uppercase non-ASCII letters as `mb_convert_case()` does), robots.txt and the favicon asked without a cookie at the census's file domain 4 (on the copies it is the platform's host, `phabricator.test`, so Rust reads the viewer, and a logged-out request on a private install is PHP's, which answers it with an anonymous session), the test datasource 2 (its functions have no description: PHP warns). Visitor 3: `Ölmühle` 2, the test datasource 1.

What stays PHP's, and why: case folding beyond ASCII; requests without a session cookie on a private install (the anonymous session PHP mints); the test datasource; existing spaces for visitors; PHIDs of existing objects and other types in the search box; other `cluster.search` services; the daemon list's pages, query strings and stale statuses; MFA, passwords, OAuth, one-time tokens, API tokens, `conduit.connect` and `conduit.getcertificate` by rule; `/config/` out of scope.

## Transactions' tail 4: calendar event forms, list values which aren't lists (`wip/transactions-tail-4`)

From `fabrique-20270101.1` (865f4efd7a). Census with `fallback-sweep.py --transactions` (and `--ajax`) on fresh copies of `cebu-20261216.sql`: alice, admin, mak and sthompson on a private copy (fab72), a visitor without cookie (`nobody`) and with PHP's anonymous session (`anonymous`) on a copy made public by `seed-public-install.sh` (fab73). No other seed. "Before" is the release build of the tag, "after" the branch's, on the same copies, in that order.

| Sweep | Requests | PHP before | PHP after |
|---|---|---|---|
| `--transactions`, users | 2,467 / 2,467 | 53 | 44 |
| `--transactions`, visitors | 1,004 / 1,004 | 2 | 0 |
| `--ajax`, users | 12,429 / 12,429 | 0 | 0 |
| `--ajax`, visitors | 6,402 / 6,402 | 0 | 0 |

| Reason (requests left to PHP) | before | after |
|---|---|---|
| human-readable output (`conduit.ping`, `conduit.getcapabilities` with `output=human` and the console) | 36 | 36 |
| (not routed) unknown methods and methods of removed applications (`nope.nope`, `maniphest.search`) | 8 | 8 |
| the fields of an engine not ported (the calendar event form: `view/`, `defaults/`, `lock/`, `reorder/` of `default`) | 7 | 0 |
| list values other than PHIDs (`differential.revision.edit`'s `subscribers.add` with a string) | 2 | 0 |
| total, users | 53 | 44 |
| the calendar event form's preview (`nobody`, `anonymous`) | 2 | 0 |
| total, visitors | 2 | 0 |

Calendar is a prototype application: its pages exist only with `phabricator.show-prototypes` on, which the development stack and the copies set. On an install without prototypes these 9 requests are 404s whichever side answers.

Ported:

1. **Calendar event forms** (`edit_engines/forms/view.rs`, the `editengine` catalog): `generate-catalogs.php` now writes the fields of `calendar.event` (`PhabricatorCalendarEventEditEngine::buildCustomEditFields()` and the common ones: space, name, all day, start, end, cancelled, host, invitees, description, icon, recurrence, frequency, until, policies, tags, subscribers, comment), so the form previews, the defaults form, the lock and reorder dialogs and their posts work for calendar forms as for the other engines (`parity/web-writes/transactions-tail-4.json`: save, preview, defaults, reorder, lock, as admin; `-alice.json`: her preview and the policy exception of the lock dialog; `parity/ajax/transactions-tail-4.json`: the six workflow dialogs). The preview draws a new event as PHP's `initializeNewCalendarEvent()`: the start at the next hour of the viewer's zone (`PhabricatorTime::getNow() + 3600`, floored to the hour in the viewer's zone), the end an hour later, the viewer as the only invitee ("Unknown Object (????)" with an empty PHID for a logged-out visitor, as PHP's null PHID), "Recurring" hidden, "Repeat Until" an empty, disabled date control. Two form controls are new in `phui/form.rs`: `Control::Date` with a value (no checkbox, not disabled) beside the existing empty one, and `Control::BoolCheckbox` (`PhabricatorBoolEditField` with `setAsCheckbox()`: "All Day Event", its id allocated before the other controls' as PHP's). The field defaults' post (`defaults/<key>/` with values) stays PHP's, as for the other engines.
2. **List values which aren't lists** (`apps/differential/src/edit/lists.rs`): `differential.revision.edit`'s `subscribers.*` and `projects.*` transactions whose value is a string, a number, `null`, a boolean, or a map whose keys aren't 0, 1, … get PHP's exception (`ConduitListParameterType`: "Expected a list, but value is not a list." or "…is an object.", wrapped as "Exception when processing transaction of type …: Error while reading "value": …"), after the revision and every type, as PHP; after an earlier value still to read (`inline`, `inline.done`, an unreadable `ai-change.approve`), whose exception PHP would raise first, PHP answers ("list values which aren't lists after values still to read") (`parity/writes/transactions-tail-4.json` and `-alice.json`, 10 each, all same).

Left to PHP (and why): Conduit's console and human-readable output (by rule: the console posts with the browser's session); unknown methods and methods of removed applications (nginx lists the ported methods; a catch-all for `/api/` would be broader than these 8 requests); calendar forms near a change of the viewer's zone offset (the next hour in the zone would need PHP's DST arithmetic; a new fallback "new events near a change of the zone's offset"), calendar events themselves (their pages, `calendar.event.edit`), the defaults' post; list values of other edit methods (their applications' code).

## Projects' tail 6: subprojects and milestones (`wip/projects-tail-6`)

From 3309880f3f. Census with `fallback-sweep.py --projects` on fresh copies of `cebu-20261216.sql`
(fab70 private: alice, admin, emilio, valentin; fab71 public: `anonymous`, `nobody`), after
`seed-projects-tail-6.py`; a warm-up run and the "before" run with 3309880f3f's binary, then the
"after" run with the branch's, on the same copies (the census creates projects on its first run).
The census now makes a hierarchy of its own through PHP and asks every project's pages.

| Sweep | URLs falling back | Requests falling back |
|---|---|---|
| users, before | 408 of 2,780 | 1,324 of 12,681 |
| users, after | 75 of 2,772 | 239 of 12,649 |
| visitors, before | 62 of 1,650 | 124 of 3,300 |
| visitors, after | 1 of 1,650 | 2 of 3,300 |

| Reason (requests) | before | after |
|---|---|---|
| subprojects and milestones (their pages, menus, picture forms; after: subproject edit posts) | 413 | 14 |
| policy exceptions of subprojects | 270 | 0 |
| members of subprojects (policy controls) | 200 | 0 |
| the crumbs of subprojects | 128 | 0 |
| milestones, whose form has fewer fields (after: the posts) | 112 | 81 |
| milestones as parents (PHP's dialogs) | 56 | 0 |
| silencing milestones and parents | 44 | 44 |
| the advanced search of a builtin query | 16 | 0 |
| milestone forms with a previous milestone | 12 | 0 |
| projects with subprojects / with subprojects or milestones (Conduit edits, pages) | 26 | 13 |
| creation forms PHP shows again (the census's second run) | 8 | 8 |
| watching a subproject whose parent the viewer watches | 8 | 8 |
| projects the viewer can't edit, joins the viewer may not make | 8 | 0 |
| the creation of subprojects and milestones | 4 | 4 |
| members of parents and milestones | 6 | 6 |
| edit forms of archived projects | 12 | 12 |
| builtin images PHP must write (milestones' picture forms, reached now) | 0 | 32 |
| archived projects (an archived subproject's Manage pages, reached now) | 0 | 12 |
| feed stories Rust can't render (a parent's profile) | 0 | 4 |
| policies which exclude the actor | 1 | 1 |
| total, users | 1,324 | 239 |
| policy exceptions of subprojects (visitors) | 100 | 0 |
| subprojects and milestones (visitors) | 18 | 0 |
| logged out (`/project/edit/nocreate/`, nginx) | 4 | 0 |
| projects with subprojects or milestones (visitors) | 2 | 0 |
| feed stories Rust can't render (visitors) | 0 | 2 |
| total, visitors | 124 | 2 |

Ported:

1. **Crumbs of ancestors** (`project_profile::project_crumbs()`, the profile menu engine's
   `ancestors`): Projects, the ancestors root first, the project, each to `/project/profile/<id>/`
   with `getName()`; on every project page, menu page and dialog, and the subproject creation
   form (the parent's crumbs, then "Subprojects").
2. **Profiles of parents, subprojects and milestones**: the "Milestones" (by number, newest
   first) and "Subprojects" (by name, 25, "View All") lists; a milestone's display name, parent's
   members, policies, and color; "Watching Ancestor".
3. **Members and subprojects pages**: a milestone's members are its parent's (the note, no join);
   the subprojects page's lists, curtain and notes (PHP's texts for milestones, subprojects and
   projects which have neither).
4. **Milestone edit form** (GET): the engine without icon, color and policies
   (`willConfigureFields()`).
5. **Policy exceptions of subprojects and milestones** (`projects::view_rejection_by()`): the
   project's own policy when it fails (a milestone's is its parent's), else the parent's view
   policy; spaces and damaged graphs stay PHP's.
6. **Policy controls of members of subprojects**: subprojects and parents listed as root projects,
   the first five by name (PHP's default order, `utf8mb4_unicode_ci`).
7. **Creation forms**: the "Previous Milestone" hint (the parent's milestone of the highest
   number, its handle drawn after the parent's), and PHP's "No Milestones" / "No Subprojects"
   dialogs for milestones as parents (crumbs: Projects; cancel to the parameter's subprojects
   page, ID or PHID as given).
8. **Advanced search of builtin queries** (`?query=<builtin>`, users and visitors), through
   Diffusion's `builtin_advanced()`.
9. **`/project/edit/nocreate/`** for visitors: the login page (`UsersOnly`); nginx sends it to Rust.

Left to PHP (and why): milestone edit posts and subproject/milestone creation posts (the editor's
milestone and parent transactions aren't ported); silencing milestones and parents, and unwatching
a subproject whose parent the viewer watches (PHP's dialogs of inherited states); Conduit edits of
projects with subprojects (member materialization); archived projects' Manage pages; picture forms
whose builtin images PHP must write; feed stories of hierarchy transactions (feed code, another
branch's); MFA, passwords, OAuth, tokens and `conduit.connect` by rule.

Evidence: page-compare's `projects-tail-6` (alice, admin: 82 same, 9 PHP's, 0 DIFFERENT) and
`projects-tail-6-anonymous` (40 same), after `seed-projects-tail-6.py`; tests in `styles.rs`.

## Differential's tail 9: commit relationships, changeset queries, unchanged edit forms (`wip/differential-tail-9`)

From `rust-port` dd4e2aa32d, on fresh copies of the dump (`cebu-20261216.sql`), release builds, the same steps before (dd4e2aa32d's binary) and after (the branch's): a private copy (`fallback-sweep.py --viewers alice,admin,emilio,valentin --ajax`, then `--differential`) and a copy made public by `seed-public-install.sh` (`--viewers anonymous --ajax`, then `--differential`). The census's write phase changes its copy (the `differential.*` writes, the edit form posts), so each side ran on copies created fresh from the dump (fab67 and fab68, destroyed and created again between the two sides).

The `--differential` census is wider than at `wip/differential-tail-8` (36,465 requests for users, 4,818 for visitors), which is why the "before" column isn't 302 and 0: it follows the links and workflow links of every page it asks (two rounds, the pages a viewer can reach from the revisions, diffs and lists: "Edit Query", the changesets' queries, the relationship dialogs, the history's links...), posts the workflow links as `JX.Workflow` does, searches the commit selector of the first 40 revisions (with nothing, a commit's monogram, its PHID and a word of its summary, under each filter) and posts every revision's edit form unchanged as each user sees it.

| Census (requests left to PHP) | before | after |
|---|---|---|
| users `--ajax` | 0 of 12,429 | 0 of 12,429 |
| users `--differential` | 5,959 of 45,243 | 153 of 45,242 |
| visitors `--ajax` | 0 of 3,201 | 0 of 3,201 |
| visitors `--differential` | 337 of 5,591 | 0 of 5,591 |

| Reason (users `--differential`) | before | after |
|---|---|---|
| commit relationships (the "Edit Related Commits" dialog a revision's curtain opens, and its selector's searches) | 4,293 | 0 |
| saved changeset queries (a diff's changesets' `query/advanced/` and `query/edit/`) | 1,178 | 0 |
| a query string (the history's "Base" link, `/D<id>?id=`) | 243 | 0 |
| empty test plans (the edit form of a revision stored without a test plan, posted unchanged) | 176 | 0 |
| edits without effect (the edit form posted unchanged) | 53 | 0 |
| the advanced search of a builtin query ("Edit Query" of `active`, `authored`, `all`) | 12 | 0 |
| Bugzilla bug IDs of users without a BMO account (emilio's and valentin's unchanged forms, which now reach the bug field's check) | 0 | 102 |
| Bugzilla bug IDs BMO doesn't confirm (alice's unchanged forms, which now reach it) | 1 | 50 |
| internal error (MySQL deadlocks between the census's own concurrent `differential.revision.edit` calls) | 3 | 1 |

| Reason (visitors `--differential`) | before | after |
|---|---|---|
| logged out (the relationship dialogs' workflow posts from a revision's curtain; "Edit Query" of `all`) | 151 | 0 |
| saved changeset queries | 136 | 0 |
| a query string (`/D<id>?id=`) | 50 | 0 |

Ported:

1. **"Edit Related Commits"** (`relationships.rs`): the dialog of a revision in the Phabricator style, its page and the curtain's `JX.Workflow` opening (`DiffusionCommitRelationshipSource::getFilters()` drops "Assigned to Me", "Created By Me" selected; related commits the viewer can't see are "Restricted Diffusion Commit"), and its selector (`/search/source/revision.has-commit/<D>/`): the commit the query names (`queryObjectNames()` with the commit type only: a commit PHID, or what `canLoadNamedObject()` accepts, looked up as `DiffusionCommitQuery::withIdentifiers()`, an ambiguous hash naming nothing; not excluded), then the Ferret engine's commit documents the filter selects (newest first without a query), as `PhabricatorHandleObjectSelectorDataView` data. PHP's pattern `(^A|B|C$)` isn't anchored but at its ends: a name it accepts which isn't a whole commit name ("fix abcdef0") goes to PHP. nginx routes `revision.has-commit` (the dialog's form posts were Rust's since `wip/commits-hg`, tested by `relationships-commits-alice.json`, but nginx sent them to PHP); a commit's own dialog (`commit.has-revision`) stays PHP's.
2. **The changesets' queries** (`diff_page.rs`): `query/advanced/` (the empty query `{"diffPHIDs":[],"ids":[],"phids":[],"order":null}` saved as PHP saves it, its form "Order By" without a selection) and `query/edit/` (Saved Queries), through the shared engine pages (`empty_advanced()`, `manage_page()`) under the revision's and the diff's crumbs; `search_page.rs` gives `DifferentialChangesetSearchEngine` the revisions' queries as its application menu (`DifferentialController`'s). Users and visitors. A diff without a revision (PHP fails on its crumbs) stays PHP's.
3. **"Edit Query" of a builtin query** (`revision_list.rs`): `/differential/query/advanced/?query=<builtin>`, the named query's page with the form hidden and no results (`$run_query` false), for the builtins the viewer has (visitors: `all`) and hasn't disabled.
4. **The edit form posted unchanged** (`revision_edit.rs`): the custom fields' transactions alone, which the editor drops, then saves the revision and queues its publish task, as PHP's editor continuing on no effect (`Source::EditForm`); and PHP's error for a required test plan left empty ("You must provide a test plan. Describe the actions you performed to verify the behavior of this change.", after the commit message fields' errors), posted or stored so.
5. **The history's "Base" link** (`revision_view/mod.rs`): `?id=` reads as `getInt()` does, 0: the active diff, the empty value kept in the download link.
6. **Visitors' relationship dialogs and selectors** (`relationships.rs`, `UsersOnly`): PHP's login page for a `GET`, the "Login Required" dialog for a workflow request, as `PhabricatorSearchRelationshipController` doesn't allow public.
7. **"Referenced Files"**: the raw diffs downloaded from `/D<id>/new/` are named `D<id>/new/.<epoch>.diff` (the request's path); `FileTypeIcon` reads the base name's extension, `diff`, as for the others (found by the census's link prototype, which downloaded them).

What stays PHP's, and why:

- Bugzilla bug IDs BMO doesn't confirm or of users without a BMO account (Mozilla's field asks BMO; the census's fake BMO answers these).
- The census's concurrent writes (a deadlock between two of its own requests).
- A commit's "Edit Revisions" dialog and its revision selector; the modern style's commit dialogs; a diff without a revision's changeset queries.
- Viewers with another postprocessor (dark and color-blind themes): every page of theirs goes to PHP (`phui/page.rs`, a cross-cutting change left for another branch).
- MFA, passwords, OAuth, one-time tokens, API tokens, `conduit.connect` and `conduit.getcertificate`: PHP's by rule; `/config/` out of scope; Mercurial (commit names are only read from the database).

Evidence: `parity/web-writes/differential-tail-9-alice.json` (11: the edit form posted unchanged, with the bug ID's spaces, without a test plan; D6's commit selector by filter, exclusion, name, PHID, hash and short hash; the dialog's workflow opening), `parity/web-writes-public/differential-tail-9-anonymous.json` (4: visitors' Login Required dialogs and login page), page-compare's `differential-tail-9` and `differential-tail-9-anonymous`; tests `relationships.rs` (`the_commit_source_lists_commits_like_php`, `the_commit_dialog_is_phps`, `reads_commit_names_like_php`), `revision_edit.rs` (`a_form_posted_unchanged_saves_the_revision_as_php_does`), `styles.rs` (builtin "Edit Query", changeset queries for users and visitors, the test plan's error), `anonymous.rs` (the Login Required dialogs), unit tests of `revision_view` (`raw_diffs_are_named_like_phps`, `diff_parameters_are_plain_ids`). No seed script.

## Cold markup caches: pages PHP renders without a markup cache row (`wip/cold-markup-1`)

From `fabrique-20270101.2` (2149a6ac51), on fresh copies of the dump (`cebu-20261216.sql`), release builds: each side on its own fresh copy, the tag's binary then the branch's, `fallback-sweep.py --viewers alice,admin,emilio,valentin --remarkup --cold-caches` then `--differential --cold-caches` (the markup cache, inline line maps and contexts deleted first, as `cold_caches()` does).

| Census (requests left to PHP) | before | after |
|---|---|---|
| users `--remarkup --cold-caches` | 52 of 5,244 | 52 of 5,244 |
| users `--differential --cold-caches` | 153 of 45,243 | 156 of 45,243 |

| Reason (users `--remarkup --cold-caches`) | before | after |
|---|---|---|
| remarkup Rust can't render like PHP (construct probes: builds, handles, images...) | 44 | 44 |
| references the pages don't resolve | 8 | 8 |

| Reason (users `--differential --cold-caches`) | before | after |
|---|---|---|
| Bugzilla bug IDs of users without a BMO account | 102 | 102 |
| Bugzilla bug IDs BMO doesn't confirm | 50 | 50 |
| internal error (MySQL deadlocks between the census's own concurrent `differential.revision.edit` calls, in the Rust logs) | 1 | 4 |

Neither census asks the typeahead's help, which is the one page the branch ports. Their revision pages, changesets and previews already rendered without a cache row, as PHP does. The page lists measure the change (RUST_PORT_STATUS.md): alice 839 / 0 / 31 → 870 / 0 / 0 on a fresh copy, realdata-anonymous 761 / 12 / 30 → 791 / 12 / 0, and the same again after emptying the caches.

Ported:

1. **The typeahead's help without a cache row** (`system/typeahead_help.rs`, `remarkup::render_phui_view_uncached_too()`): its one-off has `{nav icon=search}`, whose icon PHP's `preprocessText()` renders, numbering its metadata, on the visit that fills `cache_markupcache`. Rust now numbers it at the same point (before the `restore()` views and the chrome) instead of going to PHP ("one-off markup PHP hasn't cached").

Found, nothing to port: the revision pages, changesets and feed stories whose comments hold Review Helper blocks or navigation sequences already render like PHP in both states. Without a row, the early views take new IDs (`number_all_marks()`). With a row, they keep the stored IDs (`cached_early_ids()`). The first-run DIFFERENTs of the tag's page lists (alice 31, realdata-anonymous 30) were page-compare fetching PHP first: PHP's uncached render filled the row that Rust then read. page-compare now compares each side at one cache state at a time (`same_state_verdict()`; see RUST_PORT_STATUS.md).

What stays PHP's, and why:

- Other one-offs with block views and no cache row (`render_phui_views()` and `render_phui_instructions()` callers, dashboards' text panels): several of them number their marks later in the page, or into a `Resources` they throw away, where PHP's new IDs can't be reproduced without checking each caller. The Conduit token handshake stays PHP's by rule.
- MFA, passwords, OAuth, one-time tokens, API tokens, `conduit.connect` and `conduit.getcertificate`: PHP's by rule; `/config/` out of scope; Mercurial.

## Dashboards, panels, portals and menus, fourth pass (`wip/dashboards-tail-4`)

From `rust-port` 2149a6ac51 (`fabrique-20270101.2`), on fresh copies of the dump (`cebu-20261216.sql`), release builds (the tag's binary, then the branch's at 8fcaefd47f, on the same copies), the same steps before and after: a private copy (fab72), `--dashboards --viewers alice,admin,emilio,valentin` on the dump, then `seed-wide-dashboards.php`, `seed-dashboards-tail-2.php`, `seed-dashboards-tail-3.php` and the new `seed-dashboards-tail-4.php` and `--dashboards` again; a public copy (fab73) after `seed-public-install.sh` and a restart of its PHP, the same steps with `--viewers anonymous,nobody,alice`. The census now also posts each user's edit forms (tags replaced, policies given to the user's first team, each undone) and asks the written pages again.

| Census | Before (tag) | After (branch) |
|---|---|---|
| private, dump | 0 of 3,561 (954 URLs) | 0 of 3,561 |
| private, seeded | 106 of 6,260 (51 URLs) | 3 of 6,260 (1 URL) |
| public, dump | 0 of 1,269 (871 URLs) | 0 of 1,269 |
| public, seeded | 73 of 3,107 (51 URLs) | 0 of 3,107 |

Reasons before (private / public, requests):

| Reason | Private | Public | After |
|---|---|---|---|
| policies Rust doesn't set (edit forms setting a team's policy, public view policies) | 32 | 35 | 0 |
| policies of other objects (policy transactions naming projects) | 36 | 23 | 0 |
| a dashboard transaction not ported (mixed tag changes, layout modes from none) | 32 | 14 | 0 |
| policies other than global, custom and user ones (project and administrators' view policies) | 3 | 1 | 0 |
| objects the viewer can't edit (`/portal/edit/2/` for non-members) | 3 | 0 | 3 (kept) |

The first after-run on the public copy asked 57 fewer link requests (PHP's pages read for links timing out while both censuses ran); the rerun alone asked the same 3,107 requests, none falling back.

Kept with PHP: the edit form's policy exception (`/portal/edit/<id>/` for a viewer who can't edit), projects the actor can't see, milestones and policies which would exclude the actor, "public" as an edit policy, view policy changes of objects with files PHP would scramble, nonexistent projects in policy transactions, tags posted both as a list and as text.

Evidence: page-compare's `dashboards-tail-4` (alice 14 / 0 / 0, admin 13 / 1 / 0) and `dashboards-tail-4-anonymous` (8 / 0 / 0) after the four seeds; tests in `phab-web/tests/styles.rs` and `dashboard_edit.rs`, each failing on the tag's code. No new parity corpus: the writes are the existing `core:view-policy`, `core:edit-policy` and `core:edge` transactions, checked by the tests and by the census's PHP replays.

Checks: full `parity-all.sh` (release build of 4bd46bf35e, fresh fab72 and fab73) writes 1873 / 60 / 0, web-writes 3286 / 159 / 0, as at the tag. Review: one low finding (public kept as the view policy also set as the edit policy), fixed in 4bd46bf35e with a test.

## Search, flags and subscriptions, seventh pass (`wip/search-tail-7`)

From `fabrique-20270102.1` (a3975f50e3), on fresh copies of the dump (`cebu-20261216.sql`), release builds, the same steps before and after: a private copy (`fallback-sweep.py --viewers alice,admin,emilio,valentin --search`, then `--search-forms`, then `--search-actions`) and a copy made public by `seed-public-install.sh` (`--viewers anonymous,nobody`, the same three modes).

| Census (requests left to PHP) | before | after |
|---|---|---|
| `--search`, users | 7 of 11,121 | 0 of 11,121 |
| `--search`, visitors | 0 of 5,340 | 0 of 5,340 |
| `--search-forms`, users | 24 of 1,467 | 4 of 1,487 |
| `--search-forms`, visitors | 12 of 688 | 2 of 698 |
| `--search-actions`, users | 61 of 9,604 | 60 of 9,604 |
| `--search-actions`, visitors | 0 of 4,280 | 0 of 4,280 |

The forms' totals grow by the "Object Types" typeahead of the transaction logs' advanced search, which the census now scrapes from Rust's page (20 requests for users, 10 for visitors, all Rust's).

| Reason | before | after |
|---|---|---|
| (not routed) Rust's: `differential/diff` query pages (users / visitors) | 12 / 6 | 0 / 0 |
| (not routed) Rust's: `feed/transactions` query pages (users / visitors) | 12 / 6 | 4 / 2 (the list, `query/all/`: "the transaction logs' lists") |
| hovercards of other objects (`RIDT`; users) | 4 | 0 |
| handles Rust can't render (a policy rule's project which doesn't exist; users, `--search` / `--search-actions`) | 3 / 1 | 0 / 0 |
| commits of other repositories (Mercurial, by rule; users) | 60 | 60 |

Ported:

1. **Diffs' query pages** (`/differential/diff/query/<key>/`, `router.rs`, `harbormaster::engine_without_pages`): `DifferentialDiffSearchEngine` only serves `differential.diff.search`, and PHP has no route for its pages (`Phabricator404Controller`): PHP's 404 page for users, the login page (or "Login Required" dialog) for visitors; other methods and deeper paths (`query/all/export/`) are PHP's.
2. **The transaction logs' advanced search and "Saved Queries" page** (`feed_search::transactions`, `PhabricatorFeedTransactionListController`, public): the empty form (Authors, Object Types, Created After and Before, Order By) with the empty query saved as PHP saves it (`{"authorPHIDs":[],"objectTypes":[],"createdStart":null,"createdEnd":null,"ids":[],"phids":[],"order":null}`, PHP's key), Feed's crumb and the engine's navigation; the Saved Queries page, for users and visitors (`LOGGED_OUT_ENGINES`). The builtin "All Transactions" and saved queries are PHP's: their rows are the newest transactions of every application's table (`PhabricatorFeedTransactionQuery`), each titled by its own class.
3. **`PhabricatorTransactionsObjectTypeDatasource`** (`datasource.rs`): the object type of each of PHP's 39 `PhabricatorApplicationTransactionQuery` classes, in the class map's order, named and drawn by its PHID type (listed by running PHP's class map on the install; installed or not, as PHP lists them), filtered against the typed tokens and sorted as the composite sorts; gated by the Transactions application.
4. **Hovercards of repository identities** (`hovercard.rs`): no extension draws them, so PHP's card is the plain card of the identity's handle (`PhabricatorRepositoryIdentityPHIDType::loadHandles()`: the raw name as title and body, the default avatar `rsrc/image/avatar.png` as the handle's image, which the card draws before the body); every viewer who may use Diffusion sees every identity (`getMostOpenPolicy()`). Identities which don't exist and names stored in another encoding (or which aren't UTF-8) are PHP's.
5. **Custom policy rules naming a project which doesn't exist** (`system/policy.rs`, `RulesView`): `PhabricatorHandleQuery` gives it an empty handle, rendered by `renderHovercardLink()` as a `span` named "Unknown Object (Project)", without the lock of hidden projects. Other objects without a handle still go to PHP. This applies to every place the rules view is drawn (the policy explanation, policy exceptions, a transaction's custom policy dialog).

What stays PHP's, and why:

- The transaction logs' lists (`/feed/transactions/`, `query/all/`, saved queries): any application's transaction titles, which Rust draws for a few applications only.
- Mercurial commits (by rule).
- Identities which don't exist or whose names are in another encoding; other objects without a handle in policy rules.
- MFA, passwords, OAuth, one-time tokens, API tokens, `conduit.connect` and `conduit.getcertificate`: PHP's by rule; `/config/` out of scope.

Shared code touched: `router.rs`, `search_page.rs` (one engine in `LOGGED_OUT_ENGINES`), `datasource.rs` (one class, one application checked per request), `hovercard.rs` (identity handles, the plain card's image), `system/policy.rs` (`RulesView`). Nothing in the edit-engine, transaction, remarkup or feed code.

Evidence: page-compare's `search-tail-7` (6 pages, as alice and as admin) and `search-tail-7-anonymous` (5 pages, on a public copy); `parity/ajax/search-tail-7-ajax.json` (11: 10 same, the identity which doesn't exist left to PHP, as alice, admin and a visitor); tests `styles.rs` (`transaction_log_searches_and_diff_queries`, `custom_policy_rules_name_projects_which_dont_exist`), `hovercard.rs` (`identity_cards_are_php_answers`; `hovercards_are_php_answers` now names a paste for "hovercards of other objects"), `typeahead.rs` (`transaction_object_type_typeaheads`), `anonymous.rs` (`harbormaster_engines_without_pages_of_visitors` with the diffs' pages); nginx routing checks.

## Files' tail 5: thumbnails of thumbnails, the pager of searches from parameters (`wip/files-tail-5`)

From `rust-port` e3689caf2f (`rust-port` 100ab14f2a merged). On the dump alone, `--files` leaves only the thumbnails GD hasn't made. But browsers that load the file list ask PHP for the previews, thumbgrids and profile images of the listed images, and PHP then writes thumbnails of thumbnails: the favicons it composes are transforms of builtins, and their previews are transforms of those. The new `--thumbnails` option of `fallback-sweep.py --files` does the same before the census, through the copy's proxy. Each census ran on fresh copies in the same order: `--files`, then `--files --thumbnails`, then `--file-ajax`. Users were alice, admin, emilio and valentin on a private copy. Visitors were `anonymous` and `nobody` on a copy made public by `seed-public-install.sh`. The tag's release build ran before, the branch's after, each on copies of its own.

| Census (requests left to PHP) | before | after |
|---|---|---|
| `--files`, users | 1,416 of 11,699 | 1,416 of 11,699 |
| `--files --thumbnails`, users | 5,316 of 37,464 | 4,464 of 38,304 |
| `--file-ajax`, users | 281 of 27,644 | 40 of 27,644 |
| `--files`, visitors | 666 of 1,848 | 666 of 1,848 |
| `--files --thumbnails`, visitors | 2,184 of 7,176 | 1,998 of 7,176 |
| `--file-ajax`, visitors | 110 of 13,150 | 0 of 13,150 |

The 840 more requests of the users' `--thumbnails` census after the change are pages Rust now renders: the file list's pages and the transforms of the thumbnails it lists.

| Reason | before users / visitors | after users / visitors |
|---|---|---|
| a transform not made yet (`--files`; GD writes it) | 1,416 / 666 | 1,416 / 666 |
| a transform not made yet (`--thumbnails`) | 4,464 / 1,998 | 4,464 / 1,998 |
| thumbnails of thumbnails (`--thumbnails`: `file.info`, `file.download`, `file.search`, `/F`, `/file/transforms/`, `/file/info/`) | 828 / 186 | 0 / 0 |
| thumbnails of files the viewer can't see (`--thumbnails`: `file.info` of others' drop thumbnails) | 24 / 0 | 0 / 0 |
| thumbnails of thumbnails (`--file-ajax`: file pages and lists) | 241 / 110 | 0 / 0 |
| Mercurial repositories (`--file-ajax`) | 40 / 0 | 40 / 0 |

Still left to PHP:
- thumbnails not made yet (GD's zlib and libpng bytes, no unsafe code);
- chains deeper than four originals;
- remarkup embeds of a thumbnail whose original is a thumbnail;
- pager parameters without `=` or with names other than `[A-Za-z0-9_.-]`;
- S3 and Mercurial;
- the deletion worker and the garbage collection of thumbnails of thumbnails (not ported).

## The tag order's first-visit fallbacks (`wip/tag-order-1`)

From `fabrique-20270102.2` (ea59f12599). In the tag run, `diffusion-tail-7-alice` gave 16 / 6 / 0, `diffusion-tail-8-alice` 0 / 4 / 0 and `-admin` 2 / 2 / 0, against 22 / 0 / 0 and 4 / 0 / 0 on fresh copies. Reproduced in the tag order on a fresh copy with the tag's release build. The reasons below were read from the Rust service itself: nginx doesn't pass `X-Phab-Fallback` on to the client, so page-compare's "(PHP serves it)" never names one.

| Reason | Who | From | Commits |
|---|---|---|---|
| the paths panel shown | alice | `seed-differential-tail-4.py` (alice's `nav-collapsed`) | R2's three seeded commits, both URIs |
| commits with audits | alice, admin | `seed-feed-tail-4.py` (accepts R2's second commit, makes alice its auditor, raises a concern on the third) | R2:a0b1c2d3e4f5, R2:b1c2d3e4f5a6 |

Ported:

1. **The paths panel's settings on commit pages** (`diffusion/commit_page.rs`): `DifferentialFileTreeEngine` reads `nav-collapsed` and `filetree.width` only when it draws the panel (`newView()` returns the content alone when the panel is disabled). A commit without changes (empty, gone, or unpublished) now renders whatever the viewer chose. A commit with changes draws the panel open for a viewer who chose to show it (`isVisible`, the flank and resizer cells without `display: none`), as the revision page does. A logged-out visitor whose global default shows the panel goes to PHP ("a global default showing visitors the paths panel"), as on revision pages.

What stays PHP's, and why:

- Commits with audits (status, auditors, accept, concern and auditor transactions, and the comment form's audit actions): not ported (`wip/diffusion-tail-8`'s leftovers). In the tag order, the fix is where the lists run: `seed-diffusion-tail-8.py` and the `diffusion-tail-8` lists now run before `seed-feed-tail-4.py`. The `diffusion-tail-7` lists already did. The `tag-order-1` lists hold no audited commit.

Found by `ajax-all.sh` (every Ajax corpus after the tag order's seeds), Rust's:

- The build plan typeahead named an autoplan by its stored name ("arcanist"), where PHP names it through `getName()` ("arc lint + arc unit"). The autoplan is the one `seed-harbormaster-tail-2.py`'s `arcanist` targets create. Fixed (`datasource.rs`).
- The project typeaheads gave an archived project its stored color, where `getColor()` gives "disabled" ("Tail6 Archived Sub", from `seed-projects-tail-6.py`, in 13 results of 7 corpora). Fixed (`datasource.rs`).
- The feed's "Tags" query (`viewerProjects`, on `/feed/query/projects/` and in feed panels) read the viewer's direct memberships, where `withMemberPHIDs()` reads the materialized members. So milestones of the viewer's projects ("Tail6 Sprint 1" and "2") and parents through subprojects were missing. Fixed (`feed.rs`, with `load_materialized_member_projects()` in the project crate).

Evidence: page-compare's `tag-order-1` (3 pages, alice and admin, the same early and late in the tag order) and `tag-order-1-anonymous` (3); `diffusion-tail-7` 22 / 0 / 0 and `diffusion-tail-8` 4 / 0 / 0 in the tag order.

## System tail 5: typeahead help, fulltext forms, diff handles and dialogs, settings refusals, invites (`wip/system-tail-5`)

From `rust-port` d6ae9202a4. The census ran on fresh copies (fab67 private, fab68 made public by `seed-public-install.sh`), the typeahead help pages loaded from PHP first (as page-compare does): the tag's release build first, then the branch's on the same copies, in the same order (`--system`, `--transactions`, `--people`; users alice and admin on the private copy, `nobody` on the public one). The branch's census found 294 more requests for users: daemon tasks, pager pages and logs the first census's writes made (saved queries, preference changes and back). 94 of them are PHP's, with reasons the branch doesn't touch ("a handle of an object not ported" 62, "a task about a user" 32, both in `system/daemons.rs`). The table counts the requests both censuses made.

| Census (requests left to PHP) | before | after |
|---|---|---|
| `--system`, users | 10 of 4,745 | 4 of 4,693 |
| `--system`, visitors | 3 of 2,380 | 0 of 2,380 |
| `--people`, users | 14 of 5,040 | 9 of 5,028 |
| `--people`, visitors | 0 of 2,429 | 0 of 2,429 |
| `--transactions`, users | 22 of 1,636 | 22 of 1,636 |
| `--transactions`, visitors | 0 of 502 | 0 of 502 |

The branch's final build (0516b5de3b, after the `/file/xform/` session, the indexers' check, the notification panel's key and the merge of `fabrique-20270102.3`) ran the census again on fresh copies (fab65 private, fab66 public), before any list. It made exactly the before census's requests (4,745, 2,380, 5,040, 2,429, 1,636 and 502) and left 4, 0, 9, 0, 22 and 0 of them to PHP, the same as the "after" column.

| Reason | before users / visitors | after users / visitors |
|---|---|---|
| a query Rust can't compile (search box, `Ölmühle`: Latin uppercase) | 4 / 2 | 0 / 0 |
| a datasource not ported (`/typeahead/help/PhabricatorTypeaheadTestNumbersDatasource/`) | 2 / 1 | 0 / 0 |
| settings PHP refuses (a time zone or translation the select doesn't offer) | 4 / 0 | 0 / 0 |
| the invites of an install (`/people/invite/`; `/people/invite/send/` stays) | 2 / 0 | 1 / 0 |
| logged out (`robots.txt` and `favicon.ico` on the copy's file domain, which is the main host here) | 4 / 0 | 4 / 0 |
| this settings panel (password, external accounts: PHP's by rule) | 8 / 0 | 8 / 0 |
| human-readable output (Conduit `output=human`, the console's calls) | 18 / 0 | 18 / 0 |
| (not routed) method not ported (`nope.nope`, `maniphest.search`) | 4 / 0 | 4 / 0 |

The tag's page lists also counted redirects as PHP's: page-compare counts a page as Rust's only with `X-Phab-Style` or a fallback reason, and Rust's redirects had neither. They now carry `X-Phab-Style: phabricator` (every `GET`/`HEAD` 3xx Rust answers without a fallback), so the lists' "PHP serves it" column drops where Rust answered: `/object/<name>/`, the search box's jumps, a menu's configuration, `/favicon.ico`, `robots.txt`, Diffusion's raw views, thumbnails' `/file/info/` and `/file/xform/`.

Also ported without a census line (page-compare `system-tail-5`): the 404s of typeahead help for classes PHP doesn't know and the custom field proxy, the advanced search of the builtin fulltext queries, visitors' 404 for a saved query key no one has, "Restricted Differential Diff" handles and policy dialogs of diffs without a revision, the policy dialog of a diff in a repository, "Unknown Object" handles of revisions, diffs and projects, visitors' dialogs of custom application policies, the invites' "Saved Queries" page.

Still left to PHP:
- Conduit's human-readable output: the console authenticates with the web session and its CSRF token, which Rust's Conduit leaves to PHP;
- the invite form (it mails invites), the invites' advanced search (PHP saves it) and saved queries;
- settings refused for several fields at once, and numeric texts PHP's `==` matches to another key (`01`);
- the password and external account panels (by rule);
- a diff whose repository doesn't exist (`<bad-ref>` rejection);
- search text in scripts beyond Latin-1 and Latin Extended-A;
- indexing any text with uppercase letters beyond ASCII (`text::index_case()`, in every Ferret document: titles, bodies, comments and the other fields, user names; and in file names): queries lower Latin letters now, but worker-parity has not compared the index's writes for them, so the indexers leave those tasks to PHP before any write;
- the anonymous session a cookieless `/file/xform/` request gets on a private install.

Marking redirects also showed a difference the tag had hidden: PHP's `/file/xform/` redirects set a visitor's anonymous session cookie (`willBeginExecution()`), Rust's didn't (`files-tail-5-anonymous`: 4 DIFFERENT on the first run). Rust now sets the token of the public install's pending anonymous session on them.
