# Jujutsu (jj): what Fabrique can do for its users (2026-11-29)

The server never runs jj. jj matters through its clients: moz-phab 2.26
(`mozphab/jujutsu.py`) submits from colocated jj repositories, and Lando lands
what they submitted. This note says what those clients send, how PHP stores and
shows it, what the Rust port did about it, and what it could do beyond PHP.

## 1. What moz-phab sends from a jj working copy

Recorded by running moz-phab 2.26 with jj 0.42 against a fake Conduit server
that logs every call (new revision, unchanged resubmit, `jj squash`,
`jj describe`, a stack of two, `--wip`). The calls are the Git ones, with
these differences:

| Call | Git | jj |
|---|---|---|
| `differential.creatediff` `creationMethod` | `moz-phab-git` | `moz-phab-jj` (then `-cinnabar`, `-uplift`, `-lando` when they apply) |
| `differential.creatediff` `sourceControlBaseRevision` | `%p`: Git's abbreviation, usually 7 characters | `commit_id().short()`: 12 characters |
| `local:commits` `parents` | the same 7-character abbreviation | the same 12 characters |
| `local:commits` key and `commit`, and the changes' `commitHash` | the commit after moz-phab amended it with the `Differential Revision:` line | for a new revision, the commit **before** moz-phab's `jj describe` added that line: `refresh_commit_stack()` is a TODO in `jujutsu.py`, so moz-phab keeps the old commit ID |
| `local:commits` `time` | a float (`1795176000.0`) | the same |

The same in both: `sourceControlSystem` is the repository's VCS (`git`), never
`jj`; `branch` is `HEAD`; no `bookmark`; `sourceMachine` is the Phabricator
URL; `local:commits` has `author`, `authorEmail`, `summary`, `message`,
`commit`, `parents`, `tree` (no `rev`, which is Mercurial's). The
`differential.revision.edit` calls are identical (title, summary, test plan,
reviewers, bug ID, `update`, `parents.add` for stacks, `plan-changes` for
`--wip`). Nothing carries the jj change ID: moz-phab only prints it
(`Commit.name`), although jj 0.42 writes it into the Git commit object
(`change-id` header), which the server never sees.

`moz-phab patch` reads back what Git users get: `differential.revision.search`,
`differential.diff.search` with the `commits` attachment (the author of the
first commit, for `jj metaedit --author`), the `base` ref (`--apply-to base`,
resolved with `jj log -r`, so 12 characters work) and
`differential.getrawdiff`, applied with `git apply`, then `jj describe` and
`jj new`. It doesn't call `differential.querydiffs` or
`differential.getcommitmessage`. Lando reads the same commits attachment
(`select_diff_author()`) and the raw diff: nothing jj-specific.

What the stale commit ID causes, on both stacks: the next `moz-phab submit`
compares the change's current commit with the diff's `commits[0].identifier`,
finds them different, and uploads a new, identical diff
(`parity/clients/moz-phab-jj.json` has a scenario for it).

Client-side problems found on the way (moz-phab, not the server):

- A change without a description in the stack (`@-` described, its parent
  not) makes moz-phab crash with `IndexError`; the template's `separate()`
  also drops an empty author name, which shifts every field after it.
- `jj describe -m` replaces the whole message, `Differential Revision:` line
  included, so the next submit creates a second revision (scenario in the
  contract file).
- moz-phab refuses conflicted changes and changes with several parents
  itself: the server never sees them.

## 2. How PHP stores and shows it

- `creationMethod` is stored as sent and only read by the merge-conflict
  check's hints (`isMercurialTooling()`: `moz-phab-jj-cinnabar` counts as
  Mercurial tooling because of `cinnabar`). Nothing shows it.
- The base revision is stored as sent. The revision page's "History" tab
  shows its first 7 characters for Git diffs (`renderBaseRevision()`), linked
  when `DiffusionCommitQuery::withIdentifiers()` finds the commit (12
  characters find it as 7 do). The merge-conflict check passes it to Git,
  which takes abbreviations.
- `local:commits` is stored as JSON and shown in the revision page's
  "Commits" tab (`DifferentialLocalCommitsView`: 12 characters of the commit,
  tree and parents, author, summary with the whole message behind "Show
  More", date), and returned by the `commits` attachment of
  `differential.diff.search`.
- A `sourceControlSystem` other than `git`, `hg` or `svn` would be stored,
  but nothing understands it (no base label, no repository guess).

## 3. Parity gaps found and fixed in Rust

Conduit already took jj submits as it takes Git ones: `differential.creatediff`
accepts any `creationMethod` and a short base, `setdiffproperty` takes the
float time, and `differential.diff.search` returns the commits attachment as
PHP does. It refuses a `sourceControlSystem` other than `git` (421), which
moz-phab never sends.

The gap was on the page: the Rust revision page had no "Commits" tab, so jj
(and Git) users didn't see their local commits. `crates/phab-web/src/local_commits.rs`
ports `DifferentialLocalCommitsView` with the controller's commit links (the
commits the revision's base revisions and the trees and local hashes name,
`commit::load_visible_matching()`), as a "Commits" section; values PHP's view
fails on (lists where it expects strings, a tree missing from one commit
when another has one, dates that aren't numbers) go to PHP (421). The
"History" tab is still not ported.

## 4. Beyond PHP, ranked

Both stacks share the database, so anything PHP would misread is off-limits;
what is listed as safe only adds what PHP ignores or shows on Rust pages.

| # | Idea | Value for jj users | Touches | Risk with PHP running | Status |
|---|---|---|---|---|---|
| 1 | moz-phab: refresh the commit IDs after `jj describe` (`refresh_commit_stack()`) | High: right hashes in `local:commits`, no identical diff on every resubmit | moz-phab only | None | Proposal for moz-phab |
| 2 | moz-phab: send the change ID, as a new key of `local:commits` entries (say `jjChangeId`) | Prerequisite of 3–5; reviewers can `jj log -r <change>` | moz-phab; stored by `setdiffproperty` as is | None: PHP's view and the commits attachment only read the keys they know | Needs a decision on the key, and a moz-phab patch |
| 3 | Show the change ID in the Rust "Commits" section and on diff pages | Medium | Rust UI | None | Waits for 2 |
| 4 | Find a revision by change ID when the `Differential Revision:` line is gone (`jj describe -m`, `jj split`) | Medium: no duplicate revisions | A new Fabrique-only Conduit method or constraint, plus moz-phab | None if new (PHP clients never call it), but nginx must route it to Rust only | Needs a decision; waits for 2 |
| 5 | Interdiffs across rebases matched by change ID or patch ID | Low for now: interdiffs (`?vs=`) are PHP's (421) | Rust UI | None | Later |
| 6 | Say which tool and working copy submitted a diff ("Submitted with moz-phab, from a Jujutsu working copy") | Low: reviewers know why hashes don't match the author's repository | Rust UI, reads `creationMethod` | None | **Done**, Fabrique-only (`describe_creation_method()`) |
| 7 | Stacks from jj's change graph | Low: moz-phab already sends `parents.add` in stack order | moz-phab | None | Not needed |
| 8 | Show conflicted changes | None: moz-phab refuses them | — | — | Not needed |
| 9 | A "jj" raw diff format for `moz-phab patch` | None: `git apply` takes the raw diff | — | — | Not needed |
| 10 | Accept `sourceControlSystem: jj` | None today; harmful if a client sent it: PHP would guess no repository and show no base | — | High | Keep the 421 |
| 11 | Lando: nothing jj-specific (author from the commits attachment, raw diff) | — | — | — | Not needed |

Decisions for the user: the key name of idea 2 (and whether to propose it to
moz-phab upstream), and whether a Fabrique-only Conduit method (idea 4) is
acceptable while PHP serves the rest of Conduit.

## 5. Running the jj contract scenarios

Client scenarios, with real moz-phab and jj on both sides
(`parity/clients/moz-phab-jj.json`):

```sh
rust/scripts/client-parity.py --jj --workdir <git working copy with .arcconfig> \
  --methods differential.creatediff,differential.setdiffproperty,differential.revision.edit \
  <admin API token> rust/parity/clients/moz-phab-jj.json
```

`--workdir` is the same Git working copy as for `moz-phab.json` (its first
commit is the base, its `.arcconfig` names the stack's R2). Nothing to prepare
for jj: with `--jj`, each side resets the copy with Git, removes `.jj` and the
`refs/jj/` references, runs `jj git init --colocate`, and makes the first
commit immutable (`revset-aliases."immutable_heads()"`), so `moz-phab submit`
without revisions submits the changes after it. jj gets fixed dates and
identity (`JJ_TIMESTAMP`, `JJ_OP_TIMESTAMP`, `JJ_USER`, `JJ_EMAIL`,
`JJ_OP_HOSTNAME`, `JJ_OP_USERNAME`), its own `JJ_CONFIG`, and a
`JJ_RANDOMNESS_SEED` per command (jj 0.42 supports it): one seed for all
commands would give every `jj new` the same change ID (divergent changes),
and the same seeds on both sides give both the same change IDs and commits.
At the end, the copy is back on its branch at its first commit, without
`.jj`. `jj` (0.42, `~/.cargo/bin`) and `moz-phab` must be on the `PATH`.
The stack of two new changes without test plans is expected to be refused
(`"fails": true`), as in `moz-phab.json`: moz-phab only takes `--test-plan`
for one commit.

Write scenarios with the same call shapes (`parity/writes/mozphab-jj.json`),
after `scripts/seed-dev-mozphab.sql`:

```sh
rust/scripts/write-parity.py <admin API token> rust/parity/writes/mozphab-jj.json
```

Both files were checked against a fake Conduit server (the client scenarios
twice, giving the same writes), not against the stack.
