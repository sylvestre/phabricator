# A pull-request-style view for Fabrique: implementation plan

Status: proposal, 2026-12-13. Nothing here is implemented. Paths are relative
to `rust/` unless they start with `/` or name a root file.

## 0. Summary

Mozilla's new leadership dislikes Phabricator's look and feel. Developers know
GitHub's pull request UI. This plan gives Fabrique a review interface in that
idiom (a header with tabs, a conversation timeline, a "Files changed" view
with a file tree, a pending review submitted at once, a checks and landing
box) while keeping Phabricator's data model and Mozilla's workflow: D123
revisions, stacks, blocking reviewers, review groups, Bugzilla bug IDs, Lando,
Herald, secure revisions, uplift requests, and unchanged moz-phab/arc clients.

The new view lives **alongside the Phabricator style for the long term**. It
does not replace it. Each user chooses with a setting, mirrored in a cookie,
and the instance sets the default. Every page in the new view also keeps
working in the Phabricator style, at the same URLs. Data loading, policy,
handlers and writes are shared, and only the presentation layer differs.

Recommendation:
- **Turn the existing "modern" style into the new view** rather than add a
  third style. Long term that leaves two presentations, not three.
- Build it on server-rendered askama templates with small plain-JS modules,
  as the modern style does today, with new design tokens and components.
- Send every write through the Rust editor that the modern page already
  uses.

First slice: the revision page (Conversation and Files changed tabs) plus
the review flow with server-side drafts, about 10 to 12 weeks for one
developer.

## 1. Current state

### 1.1 How styles are selected

- `crates/phab-web/src/style.rs` defines `Style::{Phabricator, Modern}`. The
  `phab_style` cookie picks the style: `modern` selects the modern style,
  and any other value or no cookie selects the Phabricator style. The
  `resolve` middleware stores the style once per request, and handlers take
  it as an extractor. `/rust-ui/style/modern` and `/rust-ui/style/phabricator`
  switch styles (`router.rs:770`).
- The two styles sit on top of a coarser opt-in. The `phab_ui=rust` cookie
  (`/rust-ui/on`, `/rust-ui/off`, `opt_in.rs`) makes nginx send ported routes
  to Rust (`nginx/rust-web.conf`). Without it, every page is PHP's.
- `response.rs` marks every page whose body starts like `templates/layout.html`
  as a `ModernPage`. For a viewer in the Phabricator style, `style::resolve`
  turns such pages into a `421`, so nginx serves PHP's page instead. The
  default style therefore never shows a modern page.
- Handlers branch on the style. 157 `Style::` checks spread over about 50
  modules (for example `revision.rs:1036`, where the Phabricator style calls
  `revision_view::render` and the modern style builds a `RevisionPage`).

### 1.2 What the modern style is

| Piece | Where | Notes |
|---|---|---|
| Layout | `templates/layout.html` (51 lines) | Header with the Fabrique logo, search box, a `<details>` user menu, MOTD, and a footer linking to the old interface and the Phabricator style |
| Templates | `templates/*.html`, about 130 files, askama (`Cargo.toml`) | One per page or fragment; `{% extends "layout.html" %}` |
| CSS | `assets/phab.css` (447 lines) | A few custom properties (`--bg`, `--surface`, `--text`, `--muted`, `--border`, `--accent`, header and warning colours), a `prefers-color-scheme: dark` block, then flat page classes (`.revision-header`, `.queue`, `.diff`, `.hm-*`, `.remarkup-*`) |
| JS | `assets/phab.js` (563 lines, no framework) | Comment preview (`/rust-ui/preview`), typeahead (`/rust-ui/typeahead`), inline comment drafts **kept in `localStorage`** and published with the action form, plus Diffusion helpers (last-modified, commit graph, blame, locate file) |
| Icons | `assets/font-awesome.css`, `fontawesome-webfont.woff2` | Font Awesome 4 |
| Static files | `assets.rs` | Hashed URLs under `/rsrc-rust/` |
| CSP | `response.rs:12` | `script-src 'self'; style-src 'self'`: no inline scripts or styles |

Page by page, the modern style draws every ported route (README, "Web pages"),
generally with less polish than the Phabricator style. The pages that matter
here:

| Page | Module / template | What it shows | Gaps |
|---|---|---|---|
| Revision `/D<id>` | `revision.rs`, `templates/revision.html` | Warnings (secure revisions), AI change box, title and status, Lando link, a `<dl>` of properties (author, dates, repository, reviewers with "Blocking" and ×, subscribers, lint, unit, build status, bug ID, merge conflict status, stack), summary, test plan, a flat timeline, an "Add Action" form (action select, reviewers, subscribers, comment with preview), local commits, and **every changeset rendered inline** | No diff history or diff-vs-diff (`?vs=` gives a 421, `revision.rs:1018`). No uplift request. Inline drafts live in the browser only. No file tree, no split view, no lazy loading, no done state, no suggestions UI |
| Queue `/`, `/differential/` | `queue.rs`, `templates/queue.html` | Mozilla's buckets (`?bucket=`), a table per group, merge conflict tag | No filters, avatars, review state icons or sizes |
| Profile `/p/<user>/` | `templates/profile.html`, `people_profile.rs` | Roles, queue count, projects, activity | |
| Projects | `templates/project*.html` | Profile, members, edit, manage | |
| Feed and notifications | `feed.html`, `notifications.html` | Stories | No inbox model |
| Changeset | `templates/changeset.html`, `diff_html.rs` | One file, unified, syntect highlighting, shields for big files | |

The Phabricator-style revision page (`revision_view/`, about 6,800 lines with
`changeset_ajax.rs` and `changeset_inlines.rs`) is much richer. It has diff
history and comparisons (`versus.rs`), inline comments moved from older
diffs (`adjust.rs`), drafts, done states, suggestions, lint as inlines,
coverage, and lazy-loaded changesets. However, it builds PHP's markup
directly (`phui/`), and it falls back to PHP whenever it can't match PHP byte
for byte (see the long "Left to PHP" list at the top of
`revision_view/mod.rs`). Its *loaders* are worth reusing. Its *rendering* is
not.

Note on trade dress: the current modern palette already copies GitHub's
Primer colours value for value (`#0d1117`, `#161b22`, `#e6edf3`, `#58a6ff`,
`#1f2328`, `#59636e`, `#d1d9e0`; `assets/phab.css:2-28`). This has to change
whatever else is decided (§4).

### 1.3 Decision: evolve the modern style, not a third style

| | Evolve "modern" | Add a third style |
|---|---|---|
| Templates to maintain | 2 sets (PHP markup, new) | 3 sets; the old modern set would rot |
| Users affected | Only opt-in testers use modern today | Same |
| Parity rule | Modern already follows §9.1 of `RUST_PORT_PLAN.md` ("parity is about data, not pixels") | Same |
| Mechanics | `Style::Modern`, `ModernPage`, the cookie and the fallback middleware stay as they are | A new enum arm, a new marker, and changes to every one of the ~50 modules that branch on style |
| Cost | Existing modern tests assert on markup strings (`tests/*.rs` use `phab_style=modern`). They need updating page by page | None up front, ongoing later |

With the old view kept long term, the choice matters more. A third style
would mean three presentations of every page for as long as the old view
lives. Evolving "modern" keeps the long-term set at two: the Phabricator
style (PHP's look, kept for users who want it) and the new view.

**Recommendation: evolve it in place.** The modern style exists precisely to
be Fabrique's own interface, and nobody relies on its current look. The work
goes page by page. New tokens and the new layout restyle every modern page at
once. The high-traffic pages (§3) then get new templates. One short-lived
switch, a `phab_preview=revision` cookie read in `revision.rs`, lets the new
revision page coexist with the old modern one until it reaches feature
parity. Remove the switch afterwards.

The user-facing name can change ("New review interface"). Internally it stays
`Style::Modern`.

## 2. Concept mapping

| Phabricator / Mozilla | GitHub-like presentation | No GitHub equivalent: how to show it |
|---|---|---|
| Revision D123 | Pull request page; the title reads "D123: title" | Keep the `D` monogram everywhere (URLs, BMO, mail and moz-phab link to `/D123`). Never "#123" |
| Diff (each `moz-phab submit`) | "Pushed a new version" timeline event (Diff N, base, author, commit count) | Diffs are not commits. A diff replaces the previous one, much like a force-push. Show each update as "Updated to Diff N" with a "Compare with Diff M" link |
| `/D<id>/new/` (since the viewer's last action, `revision.rs:859`) | "Changes since your last review" button on Files changed | Already computed in Rust. The modern renderer for diff-vs-diff is missing (§6) |
| Diff history + `?vs=` | A "Compare" range picker (`Diff 3 → Diff 5`) above the file tree | Interdiffs between non-adjacent updates are a Phabricator strength: keep them |
| Local commits (`local_commits.rs`) | Commits tab | Show the commits of the shown diff, read-only. Commits are not pushed anywhere |
| Reviewers | "Reviewers" sidebar block with state icons (requested, accepted, changes requested, commented, resigned) | |
| Blocking reviewer (`name!`) | Required reviewer: "Required" badge, and the landing box counts it | Same as GitHub's required reviews, but per reviewer |
| Review group (project as reviewer, e.g. `#build-reviewers`) | Team review request; "Accepted by alice for #group" | Groups can be blocking. Show the group, which member acted, and that one member satisfies it |
| Herald adding reviewers or subscribers | "Code owners" idea: "Added by Herald rule H42" next to the reviewer | Herald does more (subscribers, flags, build plans). Link to the rule and transcript |
| Accept / Request Changes / Comment | "Submit review" popover: comment box + radio (Comment, Accept, Request changes) | Other actions (Resign, Commandeer, Plan Changes, Abandon, Reclaim, Reopen, Request Review, Close; `actions.rs:31`) go in a "More actions" menu, filtered by what the editor allows the viewer |
| Draft inline comments | Pending review: "Review (3 pending)" counter, published together | Phabricator drafts are server-side rows, also visible to PHP and Conduit. The new UI must use them, not `localStorage` (§5.3) |
| Inline thread + replies | Review thread on the line | Ghost comments from older diffs: show "outdated" threads, collapsed, as GitHub does |
| "Done" checkbox | "Resolve conversation" | Done states are drafts until published (`inline.done`). Label them "Resolved (pending)" until the review is submitted |
| Inline suggestions (`hasSuggestion`, `suggestionText` in `inline.state`) | Suggested change block | Phabricator can't commit to the author's repository. Offer "Copy patch" rather than "Commit suggestion" |
| Projects / tags | Labels (project colour and icon) | Milestones and subprojects show as "parent / child" labels |
| Subscribers | "Notifications: Subscribe / Unsubscribe" + subscriber list | Mute (`mute.rs`) goes in the same menu |
| Bugzilla bug ID | Linked "Bug 1234567" chip in the header, next to the title | Prominent. Also used for secure bugs |
| Secure revision | Lock icon + red banner at the top; "Security" label | No equivalent. Never show content in previews, hovercards or notifications to anyone who lacks access |
| Uplift request (`DifferentialUpliftRequestCustomField`) | "Uplift request" card in the Conversation tab, with its questionnaire, plus a label per target train | No equivalent. Missing from the modern page today |
| AI change box (moz-extensions) | Callout card at the top of Conversation (already in `revision.html`) | Keep the approval checkbox in the submit-review popover |
| Harbormaster buildables, lint, unit | "Checks" box: one row per build with status and link; a Checks section in Files changed for lint as inline annotations | |
| Merge conflict status (Mozilla) | A row in the landing box | |
| Lando | Landing box ("merge box"): readiness summary + "Land in Lando" button linking to the stack in Lando | Lando, not Phabricator, decides landability. Show Phabricator's facts (accepted, blocking reviewers left, open parents, builds, conflicts, secure) and label them "as seen by Phabricator" |
| Stack (parent/child edges) | Stack panel in the sidebar and above the tabs: ordered list of revisions with status dots, current one highlighted | GitHub has no native stacks. Lando lands stacks, so link "View stack in Lando" |
| Queue buckets (`queue.rs`) | Pull request list with tabs "Needs your review / Waiting on others / Yours / Drafts" and a filter bar | Keep Mozilla's buckets as the default tabs |
| Saved queries (`/differential/query/`) | Saved filters in a dropdown | |
| Feed / notifications | Inbox: unread, grouped by revision | No "done" state in Phabricator's model: unread/read only |
| Policies (view/edit, custom) | Visibility chip in the header ("Visible to: Security group") | |
| Revision status (Needs Review, Needs Revision, Changes Planned, Accepted, Published, Abandoned, Draft) | State pill (open, draft, accepted, closed) | More states than GitHub. Keep Phabricator's names on the pill, mapped onto a smaller colour set |
| Flags | Bookmark-style "Flag" toggle with colour | |

## 3. Pages and components

### 3.1 Revision page

Header (all tabs): monogram + title (inline edit for editors), state pill,
bug chip, author → "wants to land N files into <repository>", lock icon,
policy chip, and the tabs **Conversation · Commits · Files changed (N)**,
each with a count. The tabs are server-rendered and addressed by a
view-only parameter (`/D123?view=files`), so links and the back button work.
The same URL still opens the revision in the Phabricator style and in PHP
(§5.6).

Sidebar (right, stacks below on narrow screens): Reviewers (state, required,
group, "via Herald"), Subscribers, Labels, Stack, Bug, Repository, Lando,
Flags, Uplift.

**Conversation**: summary and test plan (Remarkup) as the opening card, then
the timeline. Reviews are grouped: an action, its comment and its inline
comments form one "review" card with the code context of each thread.
Updates show as "pushed Diff N". Herald, build and close events are
condensed. The landing box sits at the bottom: checks, reviewer state,
conflicts, secure and uplift notes, the Lando button. Then the comment and
review composer.

**Commits**: the diff history (Diff N, date, base, author, commits from
`local:commits`), radio pairs to compare.

**Files changed**:
- A file tree on the left, collapsible and filterable (`t` to focus), with
  per-file +/− counts, a comment count and a viewed tick.
- A toolbar: compare range (`Diff A → Diff B`, "Since your last review"),
  unified or split view, hide whitespace, expand all or collapse all, and a
  "Review" button with the pending count.
- Files: a sticky header (path, rename/mode, +/−, "Viewed" checkbox, menu:
  view file, Searchfox link from `searchfox.rs`, raw), shields for
  large or generated files (`diff_html.rs:48`), "expand context" rows.
- **Viewed checkbox** = PHP's `DifferentialViewState` "hidden" property per
  viewer and changeset (`differential_viewstate`, read today by
  `changeset_view.rs:491`). It survives across browsers and in PHP, and it
  resets when a newer diff changes the file. Needs a Rust write (§5.3).
- **Split view**: a two-column table renderer from the same
  `phab_diff::view` model. The Phabricator style already renders side by
  side for PHP's markup, so the model supports it.
- **Suggestions**: a "Suggest" button in the inline editor fills the
  suggestion with the selected lines. Rendered as a mini diff
  (`changeset_inlines.rs` already computes `newSuggestionView()`).

### 3.2 Other pages

| Page | Plan |
|---|---|
| Home `/` and queue `/differential/` | Revision list: rows with state icon, title, D-monogram, bug, author avatar, reviewers' state stack, labels, size (+/−), checks dot, updated time. Tabs = Mozilla buckets. Filter bar maps onto the differential search engine (statuses, authors, reviewers, projects, repositories). Saved queries as a dropdown |
| User profile `/p/<user>/` | Card with avatar, name, roles, groups (projects); tabs: Activity, Revisions (`/people/revisions/<id>/`), Commits |
| Project `/project/profile/<id>/`, `/tag/<slug>/` | Label-coloured header, description, members, "Revisions with this tag" list, watch/join buttons |
| Notifications `/notification/` | Inbox grouped by revision, unread first, "Mark all read" |
| Search `/search/` | Jumps work in Rust (`D123`, `r`, `f`). Fulltext goes to PHP (PORT_INVENTORY `/search/`). Until it is ported, the box searches revisions by title through the revision search engine, and "All results" opens PHP |
| Everything else (Diffusion, Herald, Harbormaster, dashboards, admin) | Inherit the new tokens and layout with no new templates. Restyle on demand |

### 3.3 Components

Built once as askama macros or includes (`templates/components/`) with
matching CSS blocks:

Button (primary, default, danger, invisible), state pill, label, avatar +
name, avatar stack, counter, tabs (underline nav), sidebar block, timeline
item, review card, comment card (header, body, reactions not planned),
composer (write/preview tabs, Remarkup help, typeahead), dropdown menu
(`<details>` based, keyboard operable), dialog (`<dialog>`), flash/banner,
blankslate, file tree, diff table (unified and split), inline thread, check
row, landing box, pagination, filter bar, tooltip (CSS + `aria-describedby`),
skeleton row for lazy content.

### 3.4 Design tokens and dark mode

- Three layers of CSS custom properties: base palette (`--color-blue-5`…),
  semantic roles (`--fg-default`, `--fg-muted`, `--bg-canvas`,
  `--bg-subtle`, `--border-default`, `--accent-fg`, `--success-*`,
  `--danger-*`, `--attention-*`, `--diff-add-bg`, `--diff-del-bg`,
  `--diff-add-word`, `--diff-del-word`), and component tokens only where
  needed. Spacing on a 4 px scale, radii, shadows, a type scale (system font
  stack, monospace stack), and z-index levels.
- Themes: light, dark, and possibly high contrast. Respect
  `prefers-color-scheme` by default, with an override (`data-theme` on
  `<html>`, set from a cookie or user setting so that it renders server-side
  without flashing). Keep the syntax highlighting classes (`hl-*`) and give
  them per-theme token values.
- Split `phab.css` into `tokens.css`, `base.css`, `components.css` and
  per-area files. Either concatenate them at build time into one hashed file
  served by `assets.rs`, or serve them as a few hashed files (HTTP/2).

## 4. Look and feel without copying GitHub

**Rule**: same *interaction idiom*, original *visual identity*. No GitHub
or Octocat names, logos, Octicons' brand marks, the exact Primer palette,
GitHub's header layout, or wording that reads as GitHub's ("Pull request",
"Merge pull request"). Use Phabricator/Mozilla words: Revision, Review,
Land, Stack, Diff.

- **Identity**: Fabrique's logo (`assets/fabrique.svg`) and a palette of our
  own. A good starting point is Mozilla's own design tokens: Firefox's Acorn
  design system tokens in mozilla-central (MPL-2.0) or Protocol (mozilla.org,
  MPL-2.0). That gives a Mozilla look rather than a GitHub one. Check both
  licences before copying values.
- **Replace the current Primer-identical colours** in `assets/phab.css`.
- **Primer**: `@primer/css` and `@primer/primitives` are MIT-licensed, so
  code could be reused with the copyright notice kept. **Do not adopt
  them.** The MIT licence covers copyright, not GitHub's trademarks or
  trade dress. Primer's values *are* GitHub's look, so shipping them would
  produce exactly the clone the brief rules out. Primer CSS is also built
  around GitHub's markup and is large, and its CSS-only package is no
  longer GitHub's main path (they moved to Primer React and ViewComponents).
  What to reuse: the *ideas*, published openly. Functional token naming (fg,
  bg, border by role), the documented contrast pairs, and the accessibility
  patterns of their components. Octicons are MIT too, but they are
  recognisably GitHub's. Keep Font Awesome 4, already vendored (font under
  OFL, CSS MIT), or move to a neutral set such as Lucide (ISC).
- **Accessibility, WCAG 2.2 AA**:
  - Token pairs checked for 4.5:1 text and 3:1 UI contrast in every theme,
    including diff add/remove backgrounds with syntax colours.
  - Landmarks (`header`, `nav`, `main`, `aside`).
  - Tabs as links with `aria-current`.
  - A diff table with row headers for line numbers. Screen readers announce
    "added line 42" and "removed line 40".
  - Every interactive element reachable by keyboard with a visible focus
    ring.
  - Dialogs with focus trapping (`<dialog>`), `aria-live` for previews and
    save status, and `prefers-reduced-motion`.
- **Keyboard shortcuts**:
  - Keep Phabricator's review keys where reviewers rely on them (`j`/`k`
    next/previous change, `J`/`K` next/previous file, `n`/`p` next/previous
    inline, `r` reply, `h` collapse file).
  - Add `?` help, `t` file filter, `c` comment on the focused line, `v`
    toggle viewed, `Ctrl+Enter` submit.
  - WCAG 2.1.4: allow turning off single-key shortcuts in settings. Never
    fire them in text fields.
- **Performance on huge diffs**: Mozilla has revisions with thousands of
  files (vendored crates, third_party, generated code). Today the modern
  page renders every changeset in one response (`revision.rs:525-575`), which
  does not scale.
  - The first response holds the header, the tree and the first ~20 files.
    The rest are placeholders filled by an HTML fragment endpoint
    (`/rust-ui/changeset/<id>?vs=…&view=split`) as they near the viewport
    (`IntersectionObserver`), with a concurrency limit.
  - `content-visibility: auto` on file blocks.
  - Generated, vendored and large files collapsed by default (shields
    already exist).
  - Reuse PHP's parse cache as `changeset_ajax.rs` does.
  - Keep `spawn_blocking` and the `diff` timeout.
  - Budgets: Conversation under 300 ms server time for 100 timeline events.
    Files changed first paint under 1 s for 500 files.
  - Measure on the D9112–D9161 Mozilla sample and one synthetic 5,000-file
    diff.

## 5. Architecture

### 5.1 Server-rendered, progressively enhanced

Keep §9.1 of `RUST_PORT_PLAN.md`: axum + askama + plain JS, no framework,
no build step. Every page works without JS (reading, commenting, submitting a
review). JS adds:
- inline editors;
- lazy file loading;
- the file tree;
- the viewed toggles;
- shortcuts;
- the pending-review counter;
- previews and typeaheads.

The JS is HTML-over-fetch: the server returns rendered fragments, so a
template is written once. JSON is used only where no markup is returned
(save draft, toggle viewed). Split `assets/phab.js` into modules (`review.js`,
`diff.js`, `tree.js`, `shortcuts.js`, `diffusion.js`) served as ES modules
with hashed URLs. The CSP (`script-src 'self'`) already rules out inline
handlers, which suits this design.

A client-side SPA was considered and rejected. It would need a JSON API for
everything (Conduit isn't shaped for pages), duplicate policy-sensitive
rendering, add a build toolchain, and make huge diffs slower to first paint.

### 5.2 A style-neutral view model

Split the loading of a revision from its rendering. Today `revision.rs::page`
loads for the modern template, while `revision_view/mod.rs` loads and emits
PHP markup in the same functions. Extract the loaders into a
`revision_model` module used by both styles:
- diffs (`load_diffs`);
- reviewers with authority (`load_reviewers`, `reviewer_authority`);
- handles (`load_handles`);
- timeline events (`revision_view/timeline.rs`, minus markup);
- inline comments, adjusted across diffs (`adjust.rs`);
- the versus selection (`versus.rs`);
- viewer facts (actions available, `isActionAvailable()` from
  `revision_view/comment.rs`).

The new view must **not** inherit the Phabricator style's byte-parity
fallbacks. It only needs the same data, policy and actions. That makes most
of the `421` cases in `revision_view/mod.rs` irrelevant to it.

The rule for both views, since both stay: **one handler per route, one
model, one write path; only the presentation differs.** A handler:
1. loads its model (policy-filtered, the same for both views);
2. picks a presenter from `Style`:
   - `revision_view::render(model)`, PHP's markup, for the Phabricator style;
   - an askama template for the new view.

The `if style == Style::Phabricator` branches spread through about 50
modules today become one `match` per handler. Code like this should never
sit in a template or in a style-specific path:
- policy checks;
- available actions;
- reviewer authority;
- data queries.

### 5.3 Writes

All writes go through the paths the modern page already uses. These keep
CSRF, policy, Herald, mail and feed identical to PHP's:

| Write | Path today | New view |
|---|---|---|
| Submit review (comment + action + reviewers/subscribers) | `POST /D<id>/action` → `actions.rs` → `web_edit.rs` (Rust editor, `phab_app_differential::edit`), else PHP Conduit as the user | Same endpoint. Publishes the viewer's server-side drafts with the edit (`edit::apply_with_drafts()`) |
| Inline drafts (new, edit, reply, delete) | `localStorage` + `inline` transactions on submit (`phab.js:81-267`). The PHP page uses `inline_edit.rs` (Rust for `draft`, `done`, `delete`, `hide`; PHP for `new`, `reply`, `edit`, `save`) | **New endpoints** that write `differential_transaction_comment` drafts exactly as `differential.createinline` (Rust, `PORT_INVENTORY.md:71`) and `inline_edit.rs` do, and answer with the new view's fragment. Drafts then show in PHP, moz-phab and other browsers |
| Done / resolve | `inline_edit.rs` `done` (Rust) | Same row writes. `web_edit.rs` hands "inline comments marked done in a draft" to PHP: port that before relying on it |
| Viewed file | Not written by Rust | New write of `differential_viewstate` (`PhabricatorChangesetViewStateEngine`). Check the row format with a PHP oracle test |
| Subscribe, mute, flag | `web_edit::subscription`, `mute.rs`, `flags.rs` | Same |
| Title, summary, test plan, bug, uplift | `revision_edit.rs` (Rust editor) | Inline edit forms posting to the same handler |
| Stack edits | `relationships.rs` (`parents.set`, `children.set`) | Same. Stack edits of existing revisions through `differential.revision.edit` are still PHP's |

Rule: a write the Rust editor leaves to PHP keeps going to PHP Conduit as the
user (as `actions.rs` does), never silently dropped. `503` on timeouts, as
now.

### 5.4 Choosing the view: setting, cookie, instance default

Both views are permanent options. The choice resolves in this order:

1. **User setting**: "Interface: Classic / New / Instance default", a new
   key in the user's preferences, written by a Rust settings panel. It
   follows the user across browsers.
2. **Cookie**: `phab_style`, which mirrors the setting. nginx can't read
   the database, and `style::resolve` shouldn't load preferences before
   every page. At login, and whenever a Rust page sees a cookie that
   disagrees with the setting, the response re-issues the cookie. The
   setting wins. A logged-out browser just keeps its cookie.
3. **Instance default**: a config key (for example
   `fabrique.default-style`, `phabricator` or `modern`), read by
   `Style::from_headers` when there is no cookie. Today "no cookie" is
   hardcoded to the Phabricator style (`style.rs:47-52`).

The switch link on every page in both views goes to
`/rust-ui/style/<style>?next=<this URL>`. It updates the cookie, and the
setting when the user is logged in, then returns to the same URL. The
Phabricator style draws no switch link today, to stay byte-faithful (README,
"Web pages"). One small addition is needed: an item in the user menu, which
PHP's chrome can't show for PHP-drawn pages, or a settings panel entry
visible in both.

The routing layer (`phab_ui=rust`) is a separate, temporary concern of the
port. As long as it exists, an instance default of "New" only takes effect
for users nginx routes to Rust. When the port makes Rust the default for all
users, the instance default applies to everyone. The two flags should not be
merged.

### 5.5 Keeping two presentations cheap

| Lever | How |
|---|---|
| One model, one handler, one write path | §5.2 and §5.3. A feature is loaded, policed and written once. Each view only renders it |
| Presenter contract | Each page model is a `#[non_exhaustive]` struct (as `RUST_PORT_PLAN.md` §9.1 asks). A missing presenter is a compile error, not a silent gap. A page model has both presenters, or it is explicitly marked "falls back to PHP in this style" |
| No logic in templates | Templates receive ready-made values (labels, URLs, state enums). Mapping a state to a pill colour or icon is a small function per view, not template branching |
| Shared fragments where markup can be shared | Remarkup output, syntax-highlighted lines and Searchfox links are the same HTML in both views. Only the wrappers differ |
| Fallback rule for the Phabricator style | A page in the new view must work in the Phabricator style. The `421` → PHP fallback, the current mechanism, counts as "working" while PHP exists. Once PHP is gone, every page in the new view needs a Phabricator-style presenter, or the instance must accept that some pages draw only in the new view (open question 14) |
| Retire the old modern look | The third presentation disappears as each modern template is rewritten. No page keeps a third look after G7 |
| Tests on content | Per-viewer HTTP tests assert the same facts (actions, reviewers, visible objects) through both presenters from one table of expectations (§7). A new feature adds one row, not two test suites |
| Budget | A feature PR that touches the presentation touches both presenters, or states which view still falls back. Reviewers check this |

### 5.6 Links and URLs

- **Same URL, same meaning in both views.** `/D123`, `/D123?id=N`,
  `/D123?vs=M&id=N`, `/D123/new/`, `/differential/`, `/p/<user>/`, and
  inline anchors (`#inline-<id>`, the anchors PHP emits) are canonical and
  mean the same thing everywhere. Mail, BMO, Lando, moz-phab, bookmarks and
  links pasted in comments work for every user, whatever view the user
  picked.
- **View-only state in parameters both sides tolerate.** The new view's tabs
  and options (`?view=files`, `?layout=split`) must be harmless elsewhere:
  - PHP ignores unknown parameters.
  - The Phabricator-style renderer currently returns `421` on unknown query
    strings (`revision_view/mod.rs`, `diff_parameters()`). Teach it to
    ignore a fixed list of view-only parameters, so that it shows the same
    revision.
  - Don't add path segments PHP 404s on (`/D123/files`), unless both views
    serve them.
- **Persistent choices outside URLs.** Split or unified, whitespace, and
  viewed files are user settings or `differential_viewstate`. PHP already
  keeps the diff renderer in the "Diff Preferences" setting, so both views
  read the same setting.
- **The switch keeps the place.** Switching views returns to the same URL,
  including the fragment, so a reviewer can flip views on the same inline
  comment.
- **Rendered links are neutral.** Hovercards, Remarkup links and
  notifications link the canonical URLs, never view-specific ones.

### 5.7 Rollout

- **Stages**:
  1. port developers;
  2. volunteer reviewers (~20 from different teams);
  3. a banner offering the new view to everyone;
  4. possibly the instance default switched to "New", with "Classic" kept
     as a first-class choice.

  Each stage is gated on the metrics in §7. The Phabricator style is not
  retired by any stage. Retiring it is a separate decision (open question 1).
- Unported pages still go to PHP, so users jump between looks. Before a wider
  rollout, make sure every page in the daily review loop draws in Rust. List
  those pages from the nginx access logs.
- The Phabricator style stays byte-faithful while PHP exists. `ModernPage`
  keeps the two apart. No change to moz-phab, arc, Lando or BMO: URLs and
  Conduit are untouched.

## 6. Phasing

Sizes are for one developer, in weeks.

| # | Milestone | Content | Size | Depends on |
|---|---|---|---|---|
| G0 | Foundations | Tokens, themes, new layout and header, components library, split CSS/JS, `phab_preview` switch; the view choice (user setting, cookie sync, instance default, switch link in both views, §5.4); the presenter contract and shared expectation tables (§5.5, §7); update modern page tests to assert on content (not markup); visual regression harness (§7) | 3–4w | — |
| G1 | Revision page, read | Model extraction (§5.2); header, tabs, sidebar, stack panel; Conversation with grouped reviews; Files changed: file tree, unified + split, lazy loading, shields, Searchfox links; diff history and comparisons in the new renderer (lifts the `?vs=` fallback at `revision.rs:1018`), "since your last review" | 4–5w | G0 |
| G2 | Review flow | Server-side drafts (new endpoints), pending review counter, submit-review popover with all actions the viewer may take, reply, edit, delete, done/resolve, suggestions, viewed checkbox write, AI change approval, inline edit of reviewers/subscribers | 3–4w | G1; Rust ports of draft `done` publishing and of the PHP-only `inline_edit` operations |
| **Slice 1** | **G0 + G1 + G2** | **First release to volunteers** | **10–12w** | |
| G3 | Landing and checks | Checks box (Harbormaster, lint as annotations, unit), merge conflict, landing box with Lando link, uplift request card, secure revision banner audit | 2w | G1 |
| G4 | Lists | Home/queue with buckets, filter bar, saved queries, avatar stacks, sizes | 2w | G0 |
| G5 | People, projects, notifications, search | Profile, project/label pages, inbox, search box behaviour | 2–3w | G0; fulltext search is PHP's |
| G6 | Shortcuts and accessibility | Full shortcut map with help and opt-out, AA audit and fixes, screen reader pass | 1–2w (and continuous) | G2 |
| G7 | Long tail | Restyle remaining modern pages as needed | ongoing | G0 |
| **Total to wide rollout** | | | **~20–26w** | |

**Smallest useful slice:** the revision page with Conversation and Files
changed (latest diff, "since your last review", unified and split, file tree)
and the full review flow with server-side drafts and resolve. The rest of
the review loop (queue, home) is still usable in its current modern form,
restyled by G0's tokens.

**Dependencies on the port's PHP fallbacks** (from `revision.rs`,
`web_edit.rs`, `inline_edit.rs`, `PORT_INVENTORY.md`):
- Login is PHP (W7 waits for the security review). Logged-out viewers and
  multi-factor prompts see PHP.
- Inline `new`/`reply`/`edit`/`save` are PHP in `inline_edit.rs`. The new
  endpoints remove this for the new view.
- Done states in drafts are published by PHP (`web_edit.rs` header).
- Edits the editor leaves to PHP still work through PHP Conduit:
  "Commandeer" with reviews, stack edits of existing revisions, files dropped
  into comments, configured edit forms.
- Fulltext search is PHP's.
- Settings pages are partly PHP's.
- Diffusion's file views are partly PHP's. Reviewers rarely browse them
  (Searchfox).
- Drag-and-drop file attachments in comments are PHP's.

## 7. Testing

| Layer | What |
|---|---|
| Rust unit tests | View models (grouping of reviews, mapping of states to pills, landing-box readiness), fragment renderers, token CSS generation if any |
| Rust HTTP tests (`crates/phab-web/tests/`, `TestDatabase`) | Per viewer kind (author, reviewer, group member, subscriber, outsider, secure-bug outsider): what is shown and which actions are offered. Assert on content and `data-*` hooks, not on full markup. Writes: drafts, resolve, viewed, submit review; compare rows with PHP's (`scripts/web-write-parity.py` scenarios) |
| Both views, one expectation table | Each page has one table of expected facts per viewer (visible objects, reviewers and states, offered actions, links). The same test runs it against the new view (`phab_style=modern`) and the Phabricator style (no cookie; a byte-faithful page or the `421` to PHP both pass). Neither view can drift silently. The Phabricator style keeps its byte comparisons against PHP (`scripts/page-compare.py --style phabricator`) |
| View choice and URLs | Resolution order (setting > cookie > instance default), cookie re-sync at login and on mismatch, the switch link returning to the same URL and fragment, view-only parameters (`?view=`, `?layout=`) accepted by the Phabricator-style renderer and by PHP, canonical URLs (`/D123?id=&vs=`, `/D123/new/`, `#inline-<id>`) opening the same content in both views |
| Writes across views | A draft written in one view shows, and publishes, in the other (and in PHP while it exists); viewed state and diff preferences are shared |
| Policy tests | New fragment and JSON endpoints reject what the revision page rejects (secure revisions, custom policies, spaces); no leaks in hovercards, previews, or 4xx bodies |
| Browser checks | Extend `rust/scripts/browser-check.mjs` (headless **Firefox** over WebDriver BiDi, never Chromium) into a few flows: open D-revision, switch tabs, lazy-load files, write a draft, reload (draft is still there), switch to the Phabricator style on the same URL (draft still there), resolve, mark viewed, submit review, keyboard-only run of the same flow |
| Visual regression | Screenshots from the same Firefox BiDi driver (`browsingContext.captureScreenshot`) for a fixed set of pages × both views × light/dark (new view) × 1280/800 px, on the seeded dev stack; pixel diff with a threshold (e.g. `pixelmatch`), baselines in git. The Phabricator-style shots catch regressions that the byte comparison can't, such as missing resources |
| Accessibility | axe-core run inside the Firefox session on the same pages; manual NVDA/Orca and keyboard passes per milestone |
| Performance | Server timings on the Mozilla sample (D9112–D9161) and a synthetic 5,000-file diff; budgets from §4 in CI as warnings |
| User testing | Port developers first, then ~20 Mozilla volunteer reviewers across teams (frontend, Gecko, build, security). Task-based sessions (review a stack, compare since last review, resolve threads, land via Lando), a feedback link on every page, and opt-out reasons captured. Metrics: opt-out rate, time-to-first-review, review sessions completed without switching back |

## 8. Risks and open questions

### Risks

| Risk | Mitigation |
|---|---|
| Looks like a GitHub clone (trade dress) | Own palette and typography, Mozilla tokens, Phabricator vocabulary, no Primer values; a design review before G0 lands |
| Users expect GitHub *behaviour* that Phabricator doesn't have (commit suggestions, merge button, re-request one reviewer, reactions, draft PRs as a separate state) | Say so in the UI ("Land in Lando", "Copy patch"); keep a short "What's different" help page |
| Two styles drift in data or policy | One view model and one handler for both (§5.2); one expectation table run against both views (§7) |
| Maintaining two presentations forever doubles UI work | Shared models, handlers and writes; presenters only (§5.5); one expectation table; the old modern look retired (no third presentation); review rule that a presentation change covers both views or says which falls back |
| The Phabricator style falls behind on new features (only the new view gets them) | Decide per feature whether the old view gets it (open question 15); while PHP exists the old view can fall back to PHP, after that a missing presenter is a visible gap |
| Users on different views talk past each other ("click the Files changed tab") | Same URLs and anchors in both views (§5.6); help texts name both views' controls |
| Instance default flips surprise users | Announce, keep "Classic" one click away in both views, the setting overrides the default |
| Drafts in `localStorage` (today's modern page) diverge from PHP's server drafts | G2 moves to server drafts; migrate any local drafts on first load |
| Huge diffs | Lazy loading, collapsing, budgets, tests on a 5,000-file diff |
| Style whiplash as users hit unported pages | Cover the daily loop before wide rollout; list routes from access logs |
| Landing box disagrees with Lando | Show only facts Phabricator owns, labelled as such; ask Lando for an API (open question) |
| Tests break on markup changes | Move modern-page tests to content assertions in G0 |
| Concurrent port work changes the same modules | Keep the new templates and the model extraction in their own modules; rebase often |
| Reviewer muscle memory (Phabricator shortcuts) | Keep the existing keys; shortcuts are configurable and can be turned off |

### Open questions for the user and stakeholders

1. **Is the old (Phabricator) view kept indefinitely, or eventually
   retired?** The plan assumes it stays as a first-class choice. Retiring it
   later would need its own criteria, for example its share of active users
   falling under a threshold for N months, and an announcement period.
2. **Evolve "modern" or add a third style?** The plan recommends evolving
   it, which leaves two presentations long term. Is anyone attached to the
   current modern look?
3. **Visual identity:** Mozilla design tokens (Acorn/Protocol) or a fresh
   Fabrique palette? Who signs off on the design (Mozilla brand team)?
4. **Name** shown to users ("New review interface"? "Fabrique"?) and
   whether the Fabrique logo stays.
5. **Tab URLs:** the plan uses view-only query parameters (`?view=files`)
   that both views and PHP tolerate. Are new paths (`/D123/files`) wanted
   instead, served by both views?
6. **View setting:** store it as a new key in user preferences (check that
   PHP tolerates an unknown key) or in a Fabrique-owned table? What should
   the instance default be at each rollout stage?
7. **Shortcuts:** keep Phabricator's keys, adopt GitHub-like keys, or offer
   both?
8. **Suggestions:** is "Copy patch" enough, or should moz-phab learn to
   apply suggestions (`moz-phab patch --suggestions`)?
9. **Lando:** does Lando expose a landability API the landing box could
   show, or do we only link to it?
10. **Viewed files:** reuse PHP's `differential_viewstate` "hidden" flag
   (shared with the classic UI's collapse) or a separate store?
11. **Scope of the first rollout:** which teams volunteer, and what metric
    decides moving to the next stage?
12. **Timing against the port:** start now, while the Phabricator style
    keeps getting byte-parity work, or after a port milestone? Both touch
    `revision.rs` and `revision_view/`.
13. **Security review:** the new fragment and JSON endpoints (drafts,
    viewed state, changeset fragments) need to be added to
    `SECURITY_REVIEW.md` for the security team, as with other new surface.
14. **After PHP is gone:** must every page of the new view also have a
    Phabricator-style presenter in Rust, or may some pages exist in the new
    view only?
15. **Feature parity between views:** do new features (viewed files,
    pending review counter, landing box) also get a Phabricator-style
    presentation, or is the old view frozen at PHP's feature set?
