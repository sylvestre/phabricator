# Port inventory

What PHP serves on Mozilla's install and where each piece stands in the Rust port, to plan the rest of the migration. Generated on 2026-11-23 from the code: the Conduit methods are every `getAPIMethodName()` of `src/` and `moz-extensions/src/`; the web routes are the `getRoutes()` and `getResourceRoutes()` of every installed application, flattened (as `AphrontRoutingMap` does), with the controller each one reaches. Rust's side comes from `rust/nginx/rust-routes.conf`, `rust/nginx/rust-web.conf`, `PHAB_SHADOW_METHODS` in `rust/docker-compose.rust.yml`, the methods the server registers and the `phab-web` router.

Installed applications: every application in `src/applications/` and `moz-extensions/src/` (no `phabricator.uninstalled-applications` in `docker/tools/local.json`, `conf/` or the dev stack's config), minus Almanac and Calendar, which the port drops (their 14 methods and 41 routes are not listed). Passphrase, repository hosting (push and pull logs, commit hooks, serving, the dangerous and enormous changes protections) and Subversion went from PHP with Bug 2077950 (merged into `rust-port` on 2026-12-03): their routes and methods are not listed, and Rust doesn't serve them either. Phame, Ponder, Phriction, Maniphest, Owners/Packages, Paste, Phurl, Badges, Tokens, Countdown, Slowvote, Fund, Nuance and Workboards are not in this tree at all.

## Legend

| Status | Meaning |
|---|---|
| **Rust** | nginx sends it to Rust, which answers it (Conduit: not in `PHAB_SHADOW_METHODS`; web: for users with the `phab_ui=rust` cookie, in the modern style; in the default Phabricator style only the pages the README lists render in Rust, the others go to PHP with 421) |
| **shadowed** | Conduit only: routed to Rust and in `PHAB_SHADOW_METHODS`, so PHP answers and Rust compares |
| **partial** | routed to Rust, which answers some variants (queries, objects, VCS) and hands the rest to PHP with 421 |
| **ported, not routed** | Rust implements it, nginx doesn't send it there yet |
| **not ported** | PHP only; the note says what blocks it or what it is |

## Totals

| | Rust | shadowed | partial | ported, not routed | not ported | total |
|---|---|---|---|---|---|---|
| Conduit methods | 40 | 76 | – | 1 | 3 | 120 |
| Web routes | 63 | – | 212 | 17 | 80 | 372 |

All 3 methods not ported write.

Web routes count each PHP route once; a Diffusion route stands for its three spellings (`/source/<name>/`, `/diffusion/<CALLSIGN>/`, `/diffusion/<id>/`), written `/{repo}`. Routes PHP registers twice (Celerity, `/status/`) count once.

## Conduit methods

### Audit

| Method | PHP status | Port | Note |
|---|---|---|---|
| `audit.query` | frozen | shadowed |  |

### Auth

| Method | PHP status | Port | Note |
|---|---|---|---|
| `auth.logout` | stable | ported, not routed | write (terminates sessions); registered only with `PHAB_RUST_LOGIN=1`. |
| `auth.querypublickeys` | stable | shadowed | read-only; keys of users (whom anyone sees). Left to PHP: pages with keys of other objects (Almanac devices), empty lists. Registered without `PHAB_RUST_LOGIN` (`register_queries()`). |

### Conduit

| Method | PHP status | Port | Note |
|---|---|---|---|
| `conduit.connect` | stable | not ported | legacy certificate handshake: writes a Conduit session. |
| `conduit.getcapabilities` | stable | shadowed |  |
| `conduit.getcertificate` | stable | not ported | legacy `arc install-certificate` token exchange (writes). |
| `conduit.ping` | stable | Rust |  |
| `conduit.query` | stable | shadowed | from the method catalog (`crates/phab-web/catalog/conduit.json`, regenerate it when PHP's methods change), filtered by installed applications the viewer can see. |

### Dashboards

| Method | PHP status | Port | Note |
|---|---|---|---|
| `dashboard.panel.edit` | stable | Rust | write: `name` of existing panels. Left to PHP: creations, policies, the fields of panel types (`text`, query, tabs), edits without effect. |
| `portal.edit` | stable | Rust | write: `name` of existing portals. Left to PHP: creations, policies, projects, edits without effect. |
| `portal.search` | stable | shadowed |  |

### Differential

| Method | PHP status | Port | Note |
|---|---|---|---|
| `differential.changeset.search` | stable | shadowed |  |
| `differential.close` | frozen | Rust | write (frozen; `differential.revision.edit` replaces it): the `close` action through the Rust editor (`legacy_edit.rs`); left to PHP: what the editor leaves to PHP. Scenarios in `parity/writes/legacy.json`. |
| `differential.createcomment` | frozen | Rust | write (frozen; `differential.revision.edit` replaces it): the action and comment through the Rust editor (`legacy_edit.rs`); left to PHP: `attach_inlines` with draft inline comments, revisions the caller can't edit, what the editor leaves to PHP. Scenarios in `parity/writes/legacy.json`. |
| `differential.creatediff` | stable | Rust | with Mozilla's `properties` (Bug 2074873); floats in property values and names the unique key compares as the same go to PHP |
| `differential.createinline` | stable | Rust | write: draft inline comments (Lando, moz-phab), the comment's row as PHP saves it. Left to PHP: values PHP casts or compares loosely, paths several files of the diff have, revisions the caller can't see. Scenarios in `parity/writes/inline.json`. |
| `differential.createrawdiff` | stable | Rust | write; `viewPolicy` too, custom policies (`PHID-PLCY`) checked by the policy filter (object and project policies, and custom policies which don't exist, left to PHP). Scenarios in `parity/writes/revision-policies.json`. |
| `differential.createrevision` | frozen | Rust | write (frozen; `differential.revision.edit` replaces it): the commit message field transactions through the Rust editor (`legacy_edit.rs`); left to PHP: what the editor leaves to PHP. Scenarios in `parity/writes/legacy.json`. |
| `differential.diff.search` | stable | shadowed |  |
| `differential.getalldiffs` | deprecated | shadowed |  |
| `differential.getcommitmessage` | stable | shadowed |  |
| `differential.getcommitpaths` | stable | shadowed |  |
| `differential.getdiff` | deprecated | shadowed |  |
| `differential.getrawdiff` | stable | shadowed |  |
| `differential.getrevision` | deprecated | shadowed |  |
| `differential.getrevisioncomments` | deprecated | shadowed |  |
| `differential.parsecommitmessage` | stable | shadowed |  |
| `differential.query` | frozen | shadowed |  |
| `differential.querydiffs` | frozen | shadowed |  |
| `differential.revision.edit` | stable | Rust | write; ported for the actions `parity/writes/` covers (with Mozilla's `inline.done`, `parity/writes/inline-done.json`, and `ai-change.request` and `ai-change.approve`, `parity/writes/ai-change.json` after `scripts/seed-dev-ai-change.sql`; the calls of `moz-phab submit`: creations with an empty summary, blocking reviewers, the bug ID and parents, updates with "Request Review", which publishes drafts and revisions whose changes were planned before they broadcast, and `--wip` submits ("Plan Changes" after the diff of a new or updated revision, of drafts through the API), `parity/writes/mozphab.json` with the admin's token after `scripts/seed-dev-mozphab.sql`; the bug IDs of users who aren't administrators, which BMO confirms (`check_bug`), `parity/writes/mozphab-users.json` with alice's token and `parity/writes/mozphab-no-bmo.json` with carol's, after `scripts/seed-dev-bmo.sql` and with the `fake-bmo` service up; what BMO doesn't confirm is PHP's validation error); matched PHP on real moz-phab submits (`parity/clients/moz-phab.json`, `scripts/client-parity.py`; the `--wip` ones not run yet), no Lando contract run yet. New revisions' summaries and test plans mention, reference, depend on and revert as existing revisions' do (`parity/writes/mozphab.json`). The `view` and `edit` policies of existing revisions (global, user, project and custom policies which exist, checked as `validatePolicyTransaction()` does; `parity/writes/revision-policies.json`). Left to PHP: files embedded in new revisions' texts, parents with "Depends on" in the texts (PHP merges the two edges), reviewers with "Plan Changes" or "Request Review", stack edits of existing revisions, object policies, policies which exclude the actor, policy changes with subscriber or reviewer changes and new view policies which scramble attached files. |
| `differential.revision.search` | stable | shadowed | with Mozilla's `fields.aiChange` (`DifferentialAIChangeSearchEngineExtension`, Bug 2091563; `parity/ai-change.json`, after `scripts/seed-dev-ai-change.sql`) |
| `differential.setdiffproperty` | stable | Rust | with moz-phab's integral float times in `local:commits`, written as PHP writes them (`parity/writes/mozphab.json`); other floats left to PHP |
| `differential.updaterevision` | frozen | Rust | write (frozen; `differential.revision.edit` replaces it): the update and field transactions through the Rust editor (`legacy_edit.rs`); left to PHP: revisions the caller doesn't own, what the editor leaves to PHP. Scenarios in `parity/writes/legacy.json`. |

### Diffusion

| Method | PHP status | Port | Note |
|---|---|---|---|
| `diffusion.blame` | stable | shadowed |  |
| `diffusion.branchquery` | stable | shadowed |  |
| `diffusion.browsequery` | stable | shadowed |  |
| `diffusion.commit.edit` | stable | Rust | write (EditEngine, `PhabricatorAuditEditor`): on Git commits named by ID or PHID, a `comment` without remarkup effect, one audit action (`accept`, `concern`, `resign`, `verify`), auditors (users and projects), subscribers and projects, with the implicit CC, the audit requests, the audit status and its `diffusion.commit.state` transaction, and the publish task whose mail and feed PHP sends; Herald doesn't run on these edits (only on `audit:commit`). Left to PHP: other identifiers and transactions (inline comments), mentions, object references and files in comments, inline comments with a draft state, auditors with an action, several transactions of a type, no effect, PHP's validation errors, packages, projects with watchers, subprojects, Mercurial. |
| `diffusion.commit.search` | stable | shadowed |  |
| `diffusion.commitparentsquery` | stable | shadowed |  |
| `diffusion.diffquery` | stable | shadowed | read-only for Git (the diff is read inline, not stored); with `ArcanistDiffParser`'s dictionaries. Left to PHP: diffs which are not UTF-8 or the Rust parser leaves to PHP. |
| `diffusion.existsquery` | stable | shadowed |  |
| `diffusion.filecontentquery` | stable | Rust | write: stores the content as a temporary file attached to the repository (Git). Left to PHP: Git failures, timeouts (`tooSlow`), chunked output, the files `file.upload` leaves to PHP, shadow calls (they would write). |
| `diffusion.findsymbols` | stable | shadowed | read-only; `DiffusionSymbolQuery` over `repository_symbol`, which Mozilla doesn't fill (no symbol import). Left to PHP: values which are not strings. |
| `diffusion.getlintmessages` | unstable | shadowed |  |
| `diffusion.getrecentcommitsbypath` | deprecated | shadowed |  |
| `diffusion.historyquery` | stable | shadowed |  |
| `diffusion.internal.ancestors` | stable | shadowed | new: read-only, Git. |
| `diffusion.internal.gitrawdiffquery` | stable | shadowed |  |
| `diffusion.lastmodifiedquery` | stable | shadowed | with `PhabricatorRepositoryGraphCache` (read from `cache_general` or rebuilt, never written). |
| `diffusion.looksoon` | unstable | Rust | write: a `needs-update` status message per visible repository. Left to PHP: identifiers which are not lists of strings, shadow calls. |
| `diffusion.mergedcommitsquery` | stable | shadowed |  |
| `diffusion.querycommits` | frozen | shadowed |  |
| `diffusion.querypaths` | stable | shadowed |  |
| `diffusion.rawdiffquery` | stable | Rust | write: stores the diff as a temporary file attached to the repository (Git). Left to PHP: as `diffusion.filecontentquery`. |
| `diffusion.refsquery` | stable | shadowed |  |
| `diffusion.repository.edit` | stable | Rust | write: `name`, `callsign`, `shortName`, `description` (without mentions, references or files), `status` and `publish` of existing repositories; clears the `needs-update` message. Left to PHP: creations, the other types (policies, projects, refs, limits, symbols, encoding...), cluster repositories, empty names, edits without effect. |
| `diffusion.repository.search` | stable | shadowed |  |
| `diffusion.resolverefs` | stable | shadowed |  |
| `diffusion.searchquery` | stable | shadowed |  |
| `diffusion.tagsquery` | stable | shadowed |  |
| `diffusion.updatecoverage` | unstable | Rust | write: `repository_coverage`, and the branch's row when it has none. Left to PHP: repositories other than Git or the viewer can't see, commits named with a monogram, paths not in `repository_path`, an empty coverage map, values of unusual types, shadow calls. |
| `diffusion.uri.edit` | stable | Rust | write (EditEngine): `uri`, `io`, `display` and `disable` of existing URIs, in Git repositories, with `applyFinalEffects()` (the repository's `remote-uri` from its Observe URI, `repository_uriindex` rebuilt, `needs-update` cleared); the rows of builtin URIs hosting left are unknown URIs, as `PhabricatorRepositoryURIQuery` ignores them since Bug 2077950. Left to PHP: creations, `repository`, unknown URIs, URIs `PhutilURI` may read differently (passwords, queries, unusual characters), cluster repositories, edits without effect, several validation errors. |
| `internal.commit.search` | stable | shadowed |  |

### Feed

| Method | PHP status | Port | Note |
|---|---|---|---|
| `feed.query` | unstable | shadowed | new: read-only, the `data` view (rendered views go to PHP). |

### Files

| Method | PHP status | Port | Note |
|---|---|---|---|
| `file.allocate` | stable | Rust |  |
| `file.download` | stable | Rust |  |
| `file.info` | frozen | shadowed |  |
| `file.querychunks` | stable | Rust |  |
| `file.search` | stable | shadowed |  |
| `file.upload` | stable | Rust |  |
| `file.uploadchunk` | stable | Rust |  |
| `file.uploadhash` | deprecated | Rust |  |

### Flags

| Method | PHP status | Port | Note |
|---|---|---|---|
| `flag.delete` | stable | Rust |  |
| `flag.edit` | stable | Rust |  |
| `flag.query` | stable | shadowed |  |

### Harbormaster

| Method | PHP status | Port | Note |
|---|---|---|---|
| `harbormaster.artifact.search` | stable | shadowed |  |
| `harbormaster.build.edit` | stable | Rust | write: there are no edit types (PHP's MFA extension is disabled, so `mfa` is unknown, as in PHP); edits without transactions save the build and queue the publish task, and unknown builds and types are errors. Left to PHP: creations, builds the viewer can't see, parameters Lisk would encode differently. |
| `harbormaster.build.search` | stable | shadowed |  |
| `harbormaster.buildable.edit` | stable | Rust | write: as `harbormaster.build.edit`, for buildables. |
| `harbormaster.buildable.search` | stable | shadowed |  |
| `harbormaster.buildplan.edit` | stable | Rust | write: `name` and `behavior.*` of existing plans the actor can edit (no mail, feed or Herald). Left to PHP: creations, policies, projects, subscribers, empty names, edits without effect. |
| `harbormaster.buildplan.search` | stable | shadowed |  |
| `harbormaster.createartifact` | stable | Rust | write; no CI client on the dev stack: verified by write parity only. |
| `harbormaster.log.search` | stable | shadowed |  |
| `harbormaster.queryautotargets` | stable | Rust | write (creates the autotargets it returns); no CI client on the dev stack: verified by write parity only. |
| `harbormaster.querybuildables` | stable | shadowed |  |
| `harbormaster.querybuilds` | deprecated | shadowed |  |
| `harbormaster.sendmessage` | stable | Rust | write; no CI client on the dev stack: verified by write parity only. |
| `harbormaster.step.edit` | stable | Rust | write: the text and select custom fields of the step implementations (`custom.*`, `core:customfield` into `details`; HTTP steps have no credential field since Bug 2077950) of steps the actor can edit, and edits without transactions. Left to PHP: creations, unknown implementations, steps the viewer can't see or edit. |
| `harbormaster.step.search` | stable | shadowed |  |
| `harbormaster.target.search` | stable | shadowed |  |

### moz-extensions: conduit

| Method | PHP status | Port | Note |
|---|---|---|---|
| `bmoexternalaccount.search` | stable | shadowed |  |
| `bugzilla.account.search` | stable | shadowed |  |
| `feed.query_id` | unstable | shadowed |  |
| `policy.create` | stable | Rust |  |
| `policy.query` | stable | shadowed |  |

### moz-extensions: differential

| Method | PHP status | Port | Note |
|---|---|---|---|
| `differential.custom.revision.visibility` | unstable | shadowed |  |

### moz-extensions: email

| Method | PHP status | Port | Note |
|---|---|---|---|
| `feed.for_email.query` | unstable | shadowed | bug summaries fetched with the API key in the `X-Bugzilla-API-Key` header (Bug 2096675) |
| `feed.for_email.query_id` | unstable | shadowed | as `feed.for_email.query` |
| `feed.for_email.status` | unstable | shadowed |  |
| `feed.for_email.status_id` | unstable | shadowed |  |

### moz-extensions: reviewhelper

| Method | PHP status | Port | Note |
|---|---|---|---|
| `reviewhelper.request` | unstable | not ported | calls Mozilla's review helper service over HTTP and records the request (write). |

### People

| Method | PHP status | Port | Note |
|---|---|---|---|
| `user.disable` | deprecated | Rust |  |
| `user.edit` | stable | Rust |  |
| `user.enable` | deprecated | Rust |  |
| `user.find` | deprecated | shadowed |  |
| `user.query` | frozen | shadowed |  |
| `user.search` | stable | shadowed |  |
| `user.whoami` | stable | shadowed |  |

### PHID

| Method | PHP status | Port | Note |
|---|---|---|---|
| `phid.info` | deprecated | shadowed |  |
| `phid.lookup` | stable | shadowed |  |
| `phid.query` | stable | shadowed |  |

### Projects

| Method | PHP status | Port | Note |
|---|---|---|---|
| `project.create` | frozen | Rust |  |
| `project.edit` | stable | Rust |  |
| `project.query` | frozen | shadowed |  |
| `project.search` | stable | shadowed |  |

### Remarkup

| Method | PHP status | Port | Note |
|---|---|---|---|
| `remarkup.process` | unstable | shadowed |  |

### Repositories (Diffusion)

| Method | PHP status | Port | Note |
|---|---|---|---|
| `repository.query` | frozen | shadowed |  |

### Edges (infrastructure)

| Method | PHP status | Port | Note |
|---|---|---|---|
| `edge.search` | stable | shadowed |  |

### Transactions

| Method | PHP status | Port | Note |
|---|---|---|---|
| `transaction.search` | stable | shadowed |  |

## Web routes

`{name}` is a variable segment, `[...]` an optional part, `{a|b}` alternatives. `/D1/action` and `/rust-ui/*` are Rust-only routes PHP doesn't have.

### Applications (`PhabricatorApplicationsApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/applications/[query/{queryKey}/]` | `PhabricatorApplicationsListController` | partial | builtin queries (Launcher, All); saved queries go to PHP |
| `/applications/view/{application}/` | `PhabricatorApplicationDetailViewController` | partial | details and policies; the storage panels of Files and Search and applications with policy edits (their timeline) go to PHP |
| `/applications/edit/{application}/` | `PhabricatorApplicationEditController` | not ported | write (form or action) |
| `/applications/{application}/{install\|uninstall}/` | `PhabricatorApplicationUninstallController` | not ported | write (form or action) |
| `/applications/panel/{application}/{panel}/{path...}` | `PhabricatorApplicationPanelController` | not ported | admin: application panels |

### Auth (`PhabricatorAuthApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/auth/` | `PhabricatorAuthListController` | not ported | admin: auth providers |
| `/auth/config/new/` | `PhabricatorAuthNewController` | not ported | write (form or action) |
| `/auth/config/edit/[{id}/]` | `PhabricatorAuthEditController` | not ported | write (form or action) |
| `/auth/config/{enable\|disable}/{id}/` | `PhabricatorAuthDisableController` | not ported | write (form or action) |
| `/auth/config/view/{id}/` | `PhabricatorAuthProviderViewController` | not ported | admin: auth provider |
| `/auth/login/{pkey}/[{extra}/]` | `PhabricatorAuthLoginController` | ported, not routed | W7 web login, off by default (`PHAB_RUST_LOGIN=1`); also links and refreshes BMO accounts of logged-in users; security review pending |
| `/auth/loggedout/` | `PhabricatorAuthStartController` | ported, not routed | W7 web login, off by default (`PHAB_RUST_LOGIN=1`); security review pending |
| `/auth/invite/{code}/` | `PhabricatorAuthInviteController` | not ported | invites (unused with BMO login) |
| `/auth/register/[{akey}/]` | `PhabricatorAuthRegisterController` | ported, not routed | W7, `PHAB_RUST_LOGIN=1`: BMO accounts with an account key, approval mail included; PHP keeps addresses to verify by mail, `auth.email-domains`, invites, event listeners, `phabricator.production-uri`, taken addresses and `/auth/register/` without a key; security review pending |
| `/auth/start/` | `PhabricatorAuthStartController` | ported, not routed | W7 web login, off by default (`PHAB_RUST_LOGIN=1`); security review pending |
| `/auth/validate/` | `PhabricatorAuthValidateController` | ported, not routed | W7 web login, off by default (`PHAB_RUST_LOGIN=1`); security review pending |
| `/auth/finish/` | `PhabricatorAuthFinishController` | ported, not routed | W7 web login, off by default (`PHAB_RUST_LOGIN=1`); TOTP prompt (`auth_challenge`, `auth.factor` rate limit, `jump_to_hisec`); other factor types stay PHP; security review pending |
| `/auth/unlink/{id}/` | `PhabricatorAuthUnlinkController` | not ported | write (form or action) |
| `/auth/{link\|refresh}/{id}/` | `PhabricatorAuthLinkController` | ported, not routed | W7, `PHAB_RUST_LOGIN=1`: BMO only; security review pending |
| `/auth/confirmlink/{akey}/` | `PhabricatorAuthConfirmLinkController` | ported, not routed | W7, `PHAB_RUST_LOGIN=1`: BMO only, with the TOTP prompt of `requireHighSecurityToken()`; security review pending |
| `/auth/session/terminate/{id}/` | `PhabricatorAuthTerminateSessionController` | Rust | deletes one or all of the viewer's other sessions (PHP logs nothing); sessions of external accounts and workflow dialogs 421 |
| `/auth/token/revoke/{id}/` | `PhabricatorAuthRevokeTokenController` | not ported | write (form or action) |
| `/auth/session/downgrade/` | `PhabricatorAuthDowngradeSessionController` | Rust | leaves high security (`hisec-exit` log row); workflow dialogs 421 |
| `/auth/enroll/[{pageKey}/]` | `PhabricatorAuthNeedsMultiFactorController` | not ported | MFA enrollment (writes a factor); Rust pages send the user there |
| `/auth/sshkey/for/{forPHID}/[query/{queryKey}/[{queryAction}/]]` | `PhabricatorAuthSSHKeyListController` | not ported | SSH keys (unused without hosting) |
| `/auth/sshkey/generate/` | `PhabricatorAuthSSHKeyGenerateController` | not ported | write (form or action) |
| `/auth/sshkey/upload/` | `PhabricatorAuthSSHKeyEditController` | not ported | write (form or action) |
| `/auth/sshkey/edit/{id}/` | `PhabricatorAuthSSHKeyEditController` | not ported | write (form or action) |
| `/auth/sshkey/revoke/{id}/` | `PhabricatorAuthSSHKeyRevokeController` | not ported | write (form or action) |
| `/auth/sshkey/view/{id}/` | `PhabricatorAuthSSHKeyViewController` | not ported | SSH key (unused without hosting) |
| `/auth/password/` | `PhabricatorAuthSetPasswordController` | not ported | write (form or action) |
| `/auth/external/` | `PhabricatorAuthSetExternalController` | not ported | write (form or action) |
| `/auth/mfa/[query/{queryKey}/[{queryAction}/]]` | `PhabricatorAuthFactorProviderListController` | not ported | admin: MFA providers |
| `/auth/mfa/edit/[{id}/][{editAction}/]` | `PhabricatorAuthFactorProviderEditController` | not ported | write (form or action) |
| `/auth/mfa/{id}/` | `PhabricatorAuthFactorProviderViewController` | not ported | admin: MFA provider |
| `/auth/mfa/message/{id}/` | `PhabricatorAuthFactorProviderMessageController` | not ported | admin: MFA provider message |
| `/auth/mfa/challenge/status/{id}/` | `PhabricatorAuthChallengeStatusController` | not ported | MFA challenge polling of PHP forms |
| `/auth/message/[query/{queryKey}/[{queryAction}/]]` | `PhabricatorAuthMessageListController` | not ported | admin: auth messages |
| `/auth/message/edit/[{id}/][{editAction}/]` | `PhabricatorAuthMessageEditController` | not ported | write (form or action) |
| `/auth/message/{id}/` | `PhabricatorAuthMessageViewController` | not ported | admin: auth message |
| `/login/` | `PhabricatorAuthStartController` | ported, not routed | W7 web login, off by default (`PHAB_RUST_LOGIN=1`); security review pending |
| `/login/email/` | `PhabricatorEmailLoginController` | not ported | write: sends a login link |
| `/login/once/{type}/{id}/{key}/[{emailID}/]` | `PhabricatorAuthOneTimeLoginController` | not ported | write: one-time login links |
| `/login/refresh/` | `PhabricatorRefreshCSRFController` | not ported | CSRF refresh of PHP pages |
| `/login/mustverify/` | `PhabricatorMustVerifyEmailController` | not ported | roadblock page (sends mail) |
| `/emailverify/{code}/` | `PhabricatorEmailVerificationController` | not ported | write: verifies an address |
| `/logout/` | `PhabricatorLogoutController` | ported, not routed | W7 web login, off by default (`PHAB_RUST_LOGIN=1`); security review pending |

### Celerity (`PhabricatorCelerityApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/res/[{mtime}T/][{postprocessor}X/]{library}/{hash}/{path...}` | `CelerityPhabricatorResourceController` | not ported | Celerity static resources; Rust pages use `/rsrc-rust/`. Keep in PHP until PHP pages are gone |

### Conduit (`PhabricatorConduitApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/conduit/[query/{queryKey}/[{queryAction}/]]` | `PhabricatorConduitListController` | partial | builtin queries (Modern, All), from the method catalog (`scripts/generate-catalogs.php`); saved queries go to PHP |
| `/conduit/method/{method}/` | `PhabricatorConduitConsoleController` | partial | properties, description and parameters; methods with documentation pages (search and edit engines) go to PHP, and the "Call Method" form stays PHP's |
| `/conduit/log/[query/{queryKey}/[{queryAction}/]]` | `PhabricatorConduitLogController` | partial | the builtin queries (My Calls, My Deprecated Calls, All, Deprecated; every user may see the log), method statuses from the catalog; saved queries and more than a page go to PHP |
| `/conduit/log/view/{view}/` | `PhabricatorConduitLogController` | partial | the default query, as PHP (which ignores `{view}`) |
| `/conduit/token/` | `PhabricatorConduitTokenController` | not ported | shows (and on first use creates) the CLI token |
| `/conduit/token/edit/[{id}/]` | `PhabricatorConduitTokenEditController` | Rust | generates and shows the viewer's tokens (and bots' for administrators), behind the TOTP high security prompt; other users' tokens, non-TOTP factors and workflow dialogs 421 |
| `/conduit/token/terminate/[{id}/]` | `PhabricatorConduitTokenTerminateController` | Rust | expires one or all of the viewer's tokens (and bots' for administrators), behind the TOTP high security prompt; other users' tokens, non-TOTP factors and workflow dialogs 421 |
| `/conduit/login/` | `PhabricatorConduitTokenHandshakeController` | not ported | `arc install-certificate` (writes a token) |
| `/api/{method}` | `PhabricatorConduitAPIController` | partial | per method: see "Conduit methods" |

### Config (`PhabricatorConfigApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/config/` | `PhabricatorConfigConsoleController` | Rust | admin: the console menu; the library versions (read from Git) are only in PHP's |
| `/config/edit/{key}/` | `PhabricatorConfigEditController` | partial | admin, read-only: description, examples and the value of each source; saves (POST), unknown options, custom types and entries with a history go to PHP (or `phab-cli config set`) |
| `/config/database/[{ref}/[{database}/[{table}/[col/{column}\|key/{key}/]]]]` | `PhabricatorConfigDatabaseStatusController` | not ported | admin: config UI, to be replaced by a CLI (§9.3) |
| `/config/dbissue/` | `PhabricatorConfigDatabaseIssueController` | not ported | admin: config UI, to be replaced by a CLI (§9.3) |
| `/config/{ignore\|unignore}/{key}/` | `PhabricatorConfigIgnoreController` | not ported | write (form or action) |
| `/config/issue/` | `PhabricatorConfigIssueListController` | not ported | admin: the results of PHP's setup checks, which examine PHP's own environment; stays PHP |
| `/config/issue/panel/` | `PhabricatorConfigIssuePanelController` | not ported | admin: the results of PHP's setup checks; stays PHP |
| `/config/issue/{key}/` | `PhabricatorConfigIssueViewController` | not ported | admin: the results of PHP's setup checks; stays PHP |
| `/config/cache/` | `PhabricatorConfigCacheController` | not ported | admin: config UI, to be replaced by a CLI (§9.3) |
| `/config/cache/purge/` | `PhabricatorConfigPurgeCacheController` | not ported | write (form or action) |
| `/config/module/[{module}/]` | `PhabricatorConfigModuleController` | not ported | admin: config UI, to be replaced by a CLI (§9.3) |
| `/config/cluster/databases/` | `PhabricatorConfigClusterDatabasesController` | not ported | admin: config UI, to be replaced by a CLI (§9.3) |
| `/config/cluster/repositories/` | `PhabricatorConfigClusterRepositoriesController` | not ported | admin: config UI, to be replaced by a CLI (§9.3) |
| `/config/cluster/search/` | `PhabricatorConfigClusterSearchController` | not ported | admin: config UI, to be replaced by a CLI (§9.3) |
| `/config/settings/` | `PhabricatorConfigSettingsListController` | Rust | admin: core settings, read-only |
| `/config/settings/{advanced\|all}/` | `PhabricatorConfigSettingsListController` | Rust | admin: settings lists, read-only |
| `/config/settings/history/` | `PhabricatorConfigSettingsHistoryController` | not ported | admin: config UI, to be replaced by a CLI (§9.3) |

### Daemons (`PhabricatorDaemonsApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/daemon/` | `PhabricatorDaemonConsoleController` | Rust | admin: completed, queued, leased and upcoming tasks, live daemons (their status computed, not saved as PHP does) and triggers |
| `/daemon/task/{id}/` | `PhabricatorWorkerTaskDetailController` | partial | admin: a task and its retries; the tasks of Harbormaster and of the commit parsers, whose data PHP renders, go to PHP |
| `/daemon/log/` | `PhabricatorDaemonLogListController` | partial | admin: every daemon log (PHP's daemons'; Rust's write none); a page with a status PHP downgrades and saves, or more than a page, goes to PHP |
| `/daemon/log/{id}/` | `PhabricatorDaemonLogViewController` | partial | admin: a daemon's details; a status PHP downgrades and saves goes to PHP |
| `/daemon/bulk/[query/{queryKey}/]` | `PhabricatorDaemonBulkJobListController` | partial | builtin queries (Authored, All); saved queries go to PHP. Phabricator style (2026-12-09, `system/search_lists.rs`): the empty lists byte for byte; bulk jobs 421 |
| `/daemon/bulk/monitor/{id}/` | `PhabricatorDaemonBulkJobMonitorController` | partial | the dialogs as pages (confirmation, waiting, progress) and the "Continue" post of finished jobs; starting a job (`PhabricatorWorkerBulkJobEditor`), Ajax requests and other job types 421 |
| `/daemon/bulk/view/{id}/` | `PhabricatorDaemonBulkJobViewController` | partial | author, status and the job type's actions (bulk edits, data exports); the timeline is left out; other job types 421 |

### Dashboard (`PhabricatorDashboardApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/W{id}` | `PhabricatorDashboardPanelViewController` | partial | panel page with its usage and timeline; query panels, panels used by other objects and timelines with text, tab or query changes 421 |
| `/dashboard/[query/{queryKey}/]` | `PhabricatorDashboardListController` | partial | the builtin queries (`authored`, the default, `open`, `all`); saved queries and search parameters 421. Phabricator style (2026-12-09, `dashboards/phabricator.rs` on `search_page.rs`): PHP's page byte for byte, CSRF tokens and the brand aside: the dashboards' image icons, dates, authors and tag lists; dashboards with tags, more than a page, configured dashboard forms and what `search_page.rs` leaves go to PHP |
| `/dashboard/view/{id}/` | `PhabricatorDashboardViewController` | Rust | dashboard with its panels |
| `/dashboard/archive/{id}/` | `PhabricatorDashboardArchiveController` | partial | write: the dialog, and archiving or activating with the Rust dashboard editor and a web content source; workflow posts and invalid CSRF tokens 421 |
| `/dashboard/edit/[{id}/][{editAction}/]` | `PhabricatorDashboardEditController` | partial | write: `/dashboard/edit/{id}/`, the form and its posts which change the name, the icon and the layout mode (`dashboard:name`, `dashboard:icon`, `dashboard:layoutmode` of the Rust dashboard editor with a web content source); policy and tag changes, icons outside the icon set, `?contextPHID=`, new dashboards, other edit actions, validation errors and edits without effect 421 before writing; `rust/parity/web-writes/dashboard-edits.json` |
| `/dashboard/install/{id}/[{workflowKey}/[{modeKey}/]]` | `PhabricatorDashboardInstallController` | not ported | write (form or action): its workflows add profile menu items to the home page, favorites, portals and projects; the Rust routes answer 421 |
| `/dashboard/console/` | `PhabricatorDashboardConsoleController` | Rust | console; read-only, static. Phabricator style (2026-12-09): the launcher of big clickable items, PHP's page byte for byte; query strings 421 |
| `/dashboard/adjust/{remove\|add\|move}/` | `PhabricatorDashboardAdjustController` | partial | write: the add and remove dialogs and their posts, and the Ajax move, as `panels` transactions of the Rust dashboard editor (`dashboards/adjust.rs`); dashboards the viewer can't edit, workflow posts, invalid CSRF tokens, the add dialog's errors, moves without a panel or column and edits without effect 421 before writing; `rust/parity/web-writes/dashboard-edits.json` |
| `/dashboard/panel/install/{engineKey}/[{queryKey}/]` | `PhabricatorDashboardQueryPanelInstallController` | not ported | write (form or action) |
| `/dashboard/panel/[query/{queryKey}/]` | `PhabricatorDashboardPanelListController` | partial | the builtin queries (`authored`, the default, `active`, `all`); saved queries and search parameters 421. Phabricator style (2026-12-09, `dashboards/phabricator.rs`): PHP's page byte for byte, with the panels' types and query classes; more than a page and what `search_page.rs` leaves go to PHP |
| `/dashboard/panel/edit/[{id}/][{editAction}/]` | `PhabricatorDashboardPanelEditController` | partial | write: `/dashboard/panel/edit/{id}/` of text and tab panels, the form and its posts which rename the panel (`dashboard.panel.edit`'s core with a web content source); text, policy changes, `?contextPHID=`, new panels, query panels and validation errors 421 before writing |
| `/dashboard/panel/render/{id}/` | `PhabricatorDashboardPanelRenderController` | not ported | async panel rendering: the Ajax answer is PHP's panel markup with its Javelin metadata, which Rust doesn't reproduce byte for byte; the Rust route answers 421 |
| `/dashboard/panel/archive/{id}/` | `PhabricatorDashboardPanelArchiveController` | partial | write: the dialog, and archiving or activating with the Rust panel editor and a web content source |
| `/dashboard/panel/tabs/{id}/{add\|move\|remove\|rename}/` | `PhabricatorDashboardPanelTabsController` | partial | write: the dialogs and posts of the four operations, PHP's array manipulations of the `config` property ported exactly, as `tabs.tabs` transactions of the Rust panel editor (`dashboards/tabs.rs`); the rename dialog itself (its post is Rust's), contexts other than dashboards and panels, workflow requests, invalid CSRF tokens, the add dialog's errors, configurations with negative keys and edits without effect 421 before writing; `rust/parity/web-writes/dashboard-edits.json` |
| `/portal/[query/{queryKey}/[{queryAction}/]]` | `PhabricatorDashboardPortalListController` | partial | the builtin query (`all`); saved queries and query actions go to PHP. Phabricator style (2026-12-09, `dashboards/phabricator.rs`): PHP's page byte for byte, under the portals' own "Portals" crumb; configured portal forms, more than a page and what `search_page.rs` leaves go to PHP |
| `/portal/edit/[{id}/][{editAction}/]` | `PhabricatorDashboardPortalEditController` | partial | write: `/portal/edit/{id}/`, the form and its posts which rename the portal (`portal.edit`'s core with a web content source); policy and tag changes, new portals and validation errors 421 before writing |
| `/portal/view/{portalID}/` | `PhabricatorDashboardPortalViewController` | Rust | portal with its menu and default dashboard |
| `/portal/view/{portalID}/view/{itemID}/` | `PhabricatorDashboardPortalViewController` | partial | the item's content (dashboards; "There is nothing here." for links and labels, as PHP shows); the "Manage Portal" page, and menus with items of types not ported (motivators, forms other than the default project and repository ones, configured forms) go to PHP |
| `/portal/view/{portalID}/hide/{itemID}/` | `PhabricatorDashboardPortalViewController` | partial | write: the dialogs, and the posts which delete a stored item or disable (enable) a builtin one, written as `PhabricatorProfileMenuEditor` writes them; workflow requests, invalid CSRF tokens and menus with items not ported 421 |
| `/portal/view/{portalID}/default/{itemID}/` | `PhabricatorDashboardPortalViewController` | partial | write: the dialogs, and the posts which pin an item (`adjustDefault()`) on portal and project menus (404 on the others, as PHP); workflow requests, invalid CSRF tokens and menus with items not ported 421 |
| `/portal/view/{portalID}/configure/` | `PhabricatorDashboardPortalViewController` | Rust | redirects editors to the global items, 404 for others |
| `/portal/view/{portalID}/configure/{global\|custom}/` | `PhabricatorDashboardPortalViewController` | partial | the items of the mode with their actions, for editors (404 for others); the engine's items (dividers, labels, links, dashboards, applications, the builtin items); menus with items of other types (motivators, forms other than the default project and repository ones, configured forms) go to PHP |
| `/portal/view/{portalID}/reorder/{global\|custom}/` | `PhabricatorDashboardPortalViewController` | partial | write: the posts which save the order of the items (every item, builtin ones stored as new rows, as PHP does); PHP's drag-and-drop (Ajax) requests, gets, invalid CSRF tokens and menus with items not ported 421 |
| `/portal/view/{portalID}/edit/[{id}/][{editAction}/]` | `PhabricatorDashboardPortalViewController` | partial | write (`profile_menu/forms.rs`): the form of a stored item of the simple types (links, dividers, labels, dashboards, projects, applications, the builtin items' names) and its post, writing `profilepanel.property` transactions with `PhabricatorProfileMenuEditor` (one per field with an effect, the row saved again, the publish task); scenarios in `parity/web-writes/menu-item-forms.json` (admin) and `menu-item-forms-alice.json` (alice). Other item types (forms, motivators), edit actions, configured menu item forms, PHP's validation errors, workflow requests and invalid CSRF tokens 421 |
| `/portal/view/{portalID}/new/{global\|custom}/{itemKey}/[{id}/][{editAction}/]` | `PhabricatorDashboardPortalViewController` | partial | write (`profile_menu/forms.rs`): the form of a new link, divider, label, dashboard, project or application item, global or personal, and its post (`core:create`, then one `profilepanel.property` transaction per field with an effect); scenarios in `parity/web-writes/menu-item-forms.json` (admin) and `menu-item-forms-alice.json` (alice). Forms and motivators, `{id}` and edit actions, configured menu item forms, PHP's validation errors, workflow requests and invalid CSRF tokens 421 |
| `/portal/view/{portalID}/builtin/{itemID}/[{id}/][{editAction}/]` | `PhabricatorDashboardPortalViewController` | partial | write (`profile_menu/forms.rs`): the form of a builtin item not stored yet (its name, or no field), saved as a new row with its builtin order and `core:create`; stored builtins redirect to `edit/`; scenarios in `parity/web-writes/menu-item-forms.json` (admin). Builtin forms (favorites), `{id}` and edit actions, configured menu item forms, workflow requests and invalid CSRF tokens 421 |

### Differential (`PhabricatorDifferentialApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/D{id}` | `DifferentialRevisionViewController` | Rust | revision page; `?id=` shows another of its diffs, `?download=true` its raw diff (Git and Mercurial repositories: the patch stored as a temporary file attached to the revision, as PHP does; unified diffs 421); comparisons (`?vs=`) 421; the "Commits" tab (`DifferentialLocalCommitsView`, `local_commits.rs`: the shown diff's `local:commits` as arc and moz-phab set them, from Git, Mercurial and Jujutsu working copies, with the commits its base revisions, trees and local hashes name linked; values PHP's view fails on 421; the "History" tab isn't ported; Fabrique-only, not in PHP: a "Submitted with" line naming the tool and working copy of the diff from its `creationMethod`, e.g. moz-phab from a Jujutsu working copy); Mozilla's AI change box and its "Approve AI Change" checkbox (Bug 2091563); `/DN/action` (Rust only) posts its forms. Phabricator style (`revision_view/`): PHP's page byte for byte, CSRF tokens and the brand aside, for every viewer (the author, reviewers and members of reviewing projects get the actions PHP offers them, authority, automatic subscriptions, their comments' edit and remove items, the timeline hidden before their latest comment, the form's draft version and drafts): the paths panel, header (custom policies), curtain (edit actions disabled without `CAN_EDIT`), details (the reviewers' warning), diff detail (repository, branch), timeline (with the inline comments `PhabricatorInlineCommentAdjustmentEngine` moves from older diffs, through PHP's cached line maps; code blocks and navigation sequences from PHP's markup cache), revision contents (table of contents, history with Git base commits), the changesets' placeholders (their content comes from `/differential/changeset/`; Diffusion paths and symbol lookups in Git repositories) and the comment form, for the latest diff or an older one (`?id=`), and comparisons of two diffs (`?vs=`, `versus.rs`: the history's "vs" radio, the diff detail's "Left" and "Right" tabs, the files of both diffs with each changeset's reference to the other (`<id>/<vs>`, `<id>/-1`), the files both change the same way hidden behind "Showing Only Differences" unless an inline comment shows on them, the timeline's sides for its inline comments, whose changesets PHP loads from `/differential/changeset/?ref=<id>/<vs>`, its own); the raw diff of a comparison, draft inline comments of the viewer when files would be hidden, other query strings, other repositories (symbols, other open revisions on the same files, base commits Diffusion knows), stacks, drafts and revisions not broadcasting, buildables, local commits, moves and copies, comments PHP hasn't cached with navigation sequences or Review Helper labels (their code blocks are highlighted with Pygments as PHP does), line maps PHP hasn't cached, object references in remarkup, accepting for other reviewers, drafts with actions, reviewers who can't see the revision, viewers with an external editor setting (in a repository) and the chrome's fallbacks go to PHP |
| `/D{id}/new/` | `DifferentialRevisionViewController` | Rust | changes since the viewer's last action, read from the transactions: all changes with PHP's notice when there is no action, or no update since; the comparison with the diff of the last action is PHP's in the modern style (421). Phabricator style (`revision_view/`): the revision page byte for byte, CSRF tokens and the brand aside, with the notice after the contents' anchor, the download link keeping the path and Mozilla's "New Changes" action disabled, and the comparison with the diff of the viewer's last action ("New Changes Shown", as `?vs=`); query strings and what the revision page leaves go to PHP |
| `/differential/[query/{queryKey}/[{queryAction}/]]` | `DifferentialRevisionListController` | partial | `/differential/` (the queue, with Mozilla's "Merge Conflict" marker, Bug 2094527) and the builtin queries `/differential/query/{key}/` (`queue.rs`): the three grouped by required action (with Mozilla's buckets) as the queue, "Authored" and "All Revisions" 100 at a time with their `?after=` pager. Saved queries, viewers with saved or reordered queries, other query parameters, invalid or overheated cursors and query actions go to PHP. Phabricator style (`revision_list.rs`, on `search_page.rs`): PHP's page byte for byte, CSRF tokens and the brand aside; query strings, more than a page of results, pinned queries, the new user view, administrators and the chrome's other fallbacks go to PHP |
| `/differential/diff/{id}/` | `DifferentialDiffViewController` | Rust | a diff without a revision, with the revision page's renderer (diffs of revisions redirect to `/DN?id=`); its "Attach To" form posts to PHP (421). Phabricator style (`diff_page.rs`): PHP's page byte for byte, CSRF tokens and the brand aside: the properties box with the "Attach To" form (`?revisionID=` selects), the table of contents and the changesets' placeholders of the revision page (`ListSource::Diff`: no raw files, formation or inline comments); diffs with buildables (builds, coverage), moves and copies, more than 100 files, other query strings and the chrome's fallbacks go to PHP |
| `/differential/diff/{id}/changesets/[query/{queryKey}/[{queryAction}/]]` | `DifferentialChangesetListController` | partial | the builtin query (All Changesets); saved queries, filters and query actions 421 Phabricator style (`diff_page.rs`, `search_page.rs`, whose engine now takes the diff's URIs and crumbs, a table's results and the controller's application menu): PHP's page byte for byte, CSRF tokens and the brand aside: the builtin query's search page with the table of the changesets (icon, change, path), the revision and diff crumbs and Differential's application menu; diffs without a revision (on which PHP fails) and more than 100 changesets 421. |
| `/differential/diff/create/` | `DifferentialDiffCreateController` | partial | write (`diff_create.rs`): the form, and pasted diffs created as `differential.createrawdiff` (Rust) creates them, with the repository tokenizer and the view policy; an empty diff shows PHP's error; uploaded files (multipart posts), invalid CSRF tokens, workflow requests and what `differential.createrawdiff` leaves to PHP or refuses 421 before writing. Scenarios in `parity/web-writes/differential-diffs.json` Phabricator style (`diff_create.rs`): PHP's page byte for byte: the Lando warning, the multipart form (raw diff, file, repository tokenizer, view policy control of the new diff) and Arcanist's notice; the form's error pages (an empty diff, Rust's repository field) go to PHP before writing, and parameters 421. |
| `/differential/changeset/` | `DifferentialChangesetViewController` | partial | the standalone changeset (a Rust page); the Ajax requests of PHP's revision and diff pages (each changeset, its "show more" context) answered with PHP's JSON, side by side or unified (`DifferentialChangesetOneUpRenderer`), from PHP's parse cache or, without one PHP would use, parsed and highlighted with Pygments as PHP does (`changeset_ajax.rs`, checked against `tests/oracle/changeset.php`), with the inline comments the viewer sees: published ones, the viewer's drafts (also while edited, with their versioned drafts), done states, replies, collapsed comments and ghosts from other diffs, their code blocks and navigation sequences rendered as PHP marks them up when its markup cache misses them, and their suggestions (`newSuggestionView()`: the comment's context against the suggestion, in the unified renderer's simple mode; `changeset_inlines.rs`; `parity/ajax/inline-changesets.json`, `parity/ajax/unified-changesets.json`, `parity/ajax/suggestion-changesets.json`); the build's lint messages as synthetic comments and its merged test coverage (the coverage column, the modified coverage), property changes (file modes, MIME types, sizes) and the engines which can diff JSON documents (`parity/ajax/lint-changesets.json`, `parity/ajax/property-changesets.json`, `parity/ajax/document-changesets.json`); comparisons (`ref=<id>/<vs>`, `<id>/-1`) and their ranges parsed and highlighted with Pygments on every request as PHP does (`changeset_parse.rs`: `newComparisonChangeset()`, `process()`, `diffOriginals()`; `parity/ajax/comparison-changesets.json`), with the inline comments and lint messages of both sides; the standalone page of comparisons, view state changes, raw files (`?view=`), Jupyter notebooks (the Jupyter engine renders them), changesets with file objects, lint messages of diffs without a revision, comments with custom policies, deleted published comments, comments whose context PHP fails to read (PHP's error), suggestions on lines before the first, and line maps PHP hasn't cached 421. Phabricator style (`changeset_view.rs`): the standalone page byte for byte, CSRF tokens and the brand aside (`DifferentialChangesetListView` with the parser, around the Ajax answer's rendering), with its inline comments, lint messages and coverage, without a parse cache and in the unified renderer the viewer picked, with the same fallbacks, and changesets with attributes or unusual paths. Jupyter notebooks (2026-12-08 later): the Jupyter engine's blocks in both renderers of the Ajax answer (`renderDocumentEngineBlocks()`: prose diffs of Markdown paragraphs, intraline diffs of highlighted lines, raw cells, gaps with "Show All N Blocks", revealed rows and ranges; `jupyter.rs`, `phab_diff::blocks`, `parity/ajax/notebook-changesets.json`); notebooks with inline comments, in comparisons, on the standalone page, and ranges in the unified renderer 421 |
| `/differential/revision/edit/[{id}/][{editAction}/]` | `DifferentialRevisionEditController` | partial | the edit form `/differential/revision/edit/N/` (`revision_edit.rs`: title, summary, test plan, reviewers, tags, subscribers, Bugzilla bug ID, view and edit policies, custom ones included, `parity/web-writes/revision-edit-policies.json` (admin) and `-alice.json`; author and repository changes, policies the editor leaves to PHP, workflows and validation errors 421) and POST `/differential/revision/edit/N/comment/` (the comment form, `web_edit.rs`, with Mozilla's "Approve AI Change", `parity/web-writes/ai-change.json`; 421 for workflows, drafts and unported actions); new revisions and other edit actions go to PHP. Phabricator style (`revision_edit_page.rs`, `policy_control.rs`): the edit form byte for byte, CSRF tokens and the brand aside ("Configure Form", the tokenizers, remarkup and policy controls of the edit engine), and the "Diff Required" dialog of `/differential/revision/edit/` (routed, read only) and "Diff Already Attached" of the attach route; viewers who can manage the form, favorite policy projects, Spaces, members of subprojects, tokens of objects the viewer can't see, mailing lists and away users 421 |
| `/differential/revision/attach/{diffID}/to/[{id}/][{editAction}/]` | `DifferentialRevisionEditController` | partial | write: `/attach/{diffID}/to/{id}/`, the edit form with the diff (`revision_edit.rs`): the `update` transaction, the `update.comment` and the edit form's fields, through the Rust editor; diffs already attached (PHP's dialog), posts without the diff or with another one, comments of whitespace, new revisions (`/attach/{diffID}/to/`, whose policy transactions the Rust editor doesn't write on creation), edit actions and what the edit form leaves to PHP 421 Phabricator style (`revision_edit_page.rs`): the update form, PHP's page byte for byte: "Update Revision", the `update[]` handles control, the instructions, the comment, "Save Changes" and the divider before the edit fields. |
| `/differential/revision/closedetails/{phid}/` | `DifferentialRevisionCloseDetailsController` | Rust | why a commit closed the revision, as a page (`revision_pages.rs`); the dialog (Ajax), transactions of other objects and match data Rust doesn't read as PHP (values which aren't strings, numbers or booleans) 421. Phabricator style (`revision_pages.rs`): the "Commit Close Explanation" dialog as a page, PHP's byte for byte, CSRF tokens and the brand aside (the sentences which are text escaped, the revision's link without the closed class); query strings and the chrome's fallbacks go to PHP |
| `/differential/revision/update/{revisionID}/` | `DifferentialDiffCreateController` | partial | write: the same form for a revision the viewer can edit, starting with its repository, redirecting to the diff with `?revisionID=`; revisions the viewer can't see or edit 421 Phabricator style (`diff_create.rs`): PHP's page byte for byte: the create form with the revision's handle ("Updating Revision"), its repository's token and "Continue". |
| `/differential/revision/inlines/{id}/` | `DifferentialRevisionInlinesController` | Rust | the published inline comments the viewer sees, threaded, with their diff, state, author and age (`revision_pages.rs`); authors of types handles aren't ported for and changesets the viewer can't load (PHP fails) 421. Phabricator style: PHP's page byte for byte, CSRF tokens and the brand aside (the reply icons render with the rows, the status icons with the table); authors who aren't users, query strings and the chrome's fallbacks go to PHP |
| `/differential/revision/paths/{id}/` | `DifferentialRevisionAffectedPathsController` | Rust | the affected path index, by path, with the repositories the viewer sees (`revision_pages.rs`). Phabricator style: PHP's page byte for byte, CSRF tokens and the brand aside; query strings and the chrome's fallbacks go to PHP |
| `/differential/comment/inline/edit/{id}/` | `DifferentialInlineCommentEditController` | partial | write (`inline_edit.rs`): the Ajax operations which don't render, as PHP writes them: `hide`, `show`, `done`, `delete`, `undelete`, `refdelete` (confirmed), `cancel` and `draft` (the comment's row, the purge of its versioned drafts, the revision's "has draft" edge). Left to PHP before writing: `new`, `reply`, `edit` and `save` (they answer with PHP's editor and comment HTML: `PHUIDiffInlineCommentEditView` with its remarkup control, behaviors, Javelin metadata and Celerity resources, and `PHUIDiffInlineCommentDetailView` with the comment's remarkup, which Rust doesn't render as PHP does; see `/differential/preview/`), the `refdelete` dialog, replies, bad CSRF tokens, comments or revisions which don't load or the viewer may not edit, unusual attributes or draft properties, and comments whose context PHP would compute and cache. The Rust revision page still posts its inline comments to PHP's Conduit API: it creates them with their text, which needs `new` and `save`. Scenarios in `parity/web-writes/differential-inline-editor.json`. |
| `/differential/preview/` | `PhabricatorMarkupPreviewController` | not ported | Rust pages use `/rust-ui/preview`; PHP's renders with the `default` one-off engine (`preserve-linebreaks`) as JSON (`AphrontAjaxResponse`), which Rust can't reproduce: its remarkup renders object references and mentions its own way (not PHP's `PHUITagView` with hovercard `javelin_metadata`), doesn't run Pygments for code blocks, and is checked against PHP only for libphutil's rules, not the `default` engine's; and the answer lists the Celerity URI of `phabricator-remarkup-css` (`javelin_resources`), whose resource map Rust doesn't read |

### Diffusion (`PhabricatorDiffusionApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/r{repositoryCallsign}\|R{repositoryID}:{commit}` | `DiffusionCommitController` | Rust | commit page (Git). Phabricator style (`diffusion/commit_page.rs`): PHP's page byte for byte, CSRF tokens and the brand aside, for imported, published Git commits without audits: the header with the commit tag, the curtain ("Edit Commit", "Download Raw Diff", "Edit Related Objects...", subscription, mute and flag, the Tags, Referenced Files and Subscribers panels), the description, the details (provenance, parents, branches and tags, references), the timeline of the import's "committed" transaction, the merged changes (`DiffusionCommitGraphView`), the table of contents with the history and browse links, the changesets' placeholders (their content comes from `diff/`), the comment form with the audit actions the viewer may take and the paths panel's formation; abbreviated hashes shorter than 12 characters, query strings (`?diff=`), Bugtraq links, ambiguous, unimported, unreachable or unpublished commits, audits and audit statuses, revisions, reverts, reviewers, projects, comments and other transactions, authors who aren't users, empty commits, more than 100 paths, moves and copies, more than 50 merged commits, the viewer's paths panel and the chrome's fallbacks go to PHP |
| `/{repo}/` | `DiffusionRepositoryController` | Rust | repository home with "Locate File" (Git; Mercurial 421). Phabricator style (`diffusion/home_page.rs`): PHP's page byte for byte, CSRF tokens and the brand aside: the profile header with its search form (and the branch tag of another branch), the action bar (with the branch menu of a branch with content), the description, then the listing of the branch's root (`diffusion/browse_page.rs`) and its README, with the tabs, or why there is nothing to browse ("No Default Branch", "No Such Branch", "Empty Repository"); listings the browse page leaves to PHP, repositories importing, read-only, in spaces, with images, flagged or with other view policies, query strings and the chrome's fallbacks go to PHP |
| `/{repo}/repository/{dblob...}` | `DiffusionRepositoryController` | Rust | Git only; Mercurial and unported views 421. Phabricator style: as `/{repo}/`, for any branch |
| `/{repo}/change/{dblob...}` | `DiffusionChangeController` | Rust | Git; binary and image changes 421 |
| `/{repo}/clone/` | `DiffusionCloneController` | Rust | clone dialog (`uris.rs`, Git), with the ambiguous ref warning; URIs `PhutilURI` may read differently 421. Page compare: `/diffusion/2/clone/` |
| `/{repo}/history/{dblob...}` | `DiffusionHistoryController` | Rust | Git only, with the commit graph; Mercurial and unported views 421. Phabricator style (`diffusion/history_page.rs`, `phui/fuel.rs`): the history of a branch, PHP's page byte for byte, CSRF tokens and the brand aside: `DiffusionCommitGraphView`'s graph rows, one flush list per commit with the day's header, each item with its Fuel menu ("Browse Repository", the buildable's status, the audit status) and its author map (`FuelHandleListView`); paths, symbolic commits, more than a page, commits Diffusion hasn't imported or still importing, commits with revisions, authors who aren't users, query strings and the chrome's fallbacks go to PHP |
| `/{repo}/browse/{dblob...}` | `DiffusionBrowseController` | Rust | Git only, with blame (`?blame=off`); Mercurial and unported views 421. Phabricator style (`diffusion/browse_page.rs`): directories, PHP's page byte for byte, CSRF tokens and the brand aside: the header with the path links, commit and branch tags and the search form, "Compare" and "History", the browse table with its last-modified placeholders (`diffusion-pull-lastmodified`), the recent open revisions touching the path (`DifferentialRevisionListView`, `revision_list.rs`) and the README (remarkup with the `diffusion-readme` ruleset, or text); files (each render uploads the file's content as a new temporary file, whose PHID the document engines' render URIs and embeds carry: no two of PHP's renders are the same, and Rust doesn't write), symbolic commits, deleted, empty or missing paths, more than a page, submodules, branches with lint, READMEs which are highlighted or too large, query strings and the chrome's fallbacks go to PHP |
| `/{repo}/document/{dblob...}` | `DiffusionDocumentController` | partial | the Ajax answer of the `hexdump`, `void` and `image` engines (`document.rs`, the file engines of `files/document.rs`), byte for byte with the Diffusion stylesheet; the standalone page, other engines (`source` with Pygments...), engines chosen by priority, `encode`/`highlight` and PHP's errors 421 |
| `/{repo}/blame/{dblob...}` | `DiffusionBlameController` | Rust | JSON of the browse pages; tooltips are `title`s, no profile pictures |
| `/{repo}/lastmodified/{dblob...}` | `DiffusionLastModifiedController` | Rust | JSON of the browse pages; branches with lint and invalid CSRF tokens 421 |
| `/{repo}/diff/` | `DiffusionDiffController` | partial | the "View Standalone" and "View Raw File" redirects; the Ajax inline diffs (ephemeral changesets PHP highlights with Pygments, uncached) 421. `parity/ajax/diffusion-services.json` |
| `/{repo}/tags/{dblob...}` | `DiffusionTagListController` | Rust | Git only; Mercurial and unported views 421. Phabricator style (`diffusion/refs_page.rs`): PHP's page byte for byte, CSRF tokens and the brand aside, with the author line of the tags of imported commits; the tags of a commit, commits whose authors aren't users, commits with builds, no tags, more than a page, query strings and the chrome's fallbacks go to PHP |
| `/{repo}/branches/{dblob...}` | `DiffusionBranchTableController` | Rust | Git only; Mercurial and unported views 421. Phabricator style (`diffusion/refs_page.rs`): PHP's page byte for byte, CSRF tokens and the brand aside, with the commits' summaries and dates; the branches of a commit, commits with builds, no branches, more than a page, query strings and the chrome's fallbacks go to PHP |
| `/{repo}/refs/{dblob...}` | `DiffusionRefTableController` | Rust | refs table (`ref_table.rs`, Git): the cached and working copy resolutions of the ref. Page compare: `/diffusion/2/refs/master/` |
| `/{repo}/lint/{dblob...}` | `DiffusionLintController` | partial | the lint codes of the branch and path (`global.rs`); the details of a code (`?lint=`), branches without lint or lint commit (PHP fails) 421 |
| `/{repo}/commit/{commit}/` | `DiffusionCommitController` | Rust | commit page (Git). Phabricator style: as `/R{repositoryID}:{commit}` |
| `/{repo}/commit/{commit}/branches/` | `DiffusionCommitBranchesController` | Rust | JSON of the commit pages |
| `/{repo}/commit/{commit}/tags/` | `DiffusionCommitTagsController` | Rust | JSON of the commit pages |
| `/{repo}/compare/` | `DiffusionCompareController` | Rust | Git, with the commit graph and the "Compare Against" dialog, whose post goes to PHP (421) |
| `/{repo}/manage/[{panel}/]` | `DiffusionRepositoryManagePanelsController` | partial | read-only: Basics, Policies, Storage, Limits, Branches, Staging Area, Symbols; URIs, History, cluster repositories and Spaces 421 |
| `/{repo}/uri/view/{id}/` | `DiffusionRepositoryURIViewController` | partial | a URI (`uris.rs`): its display URI, I/O and display, and the curtain (no credential since Bug 2077950; builtin URIs are 404s); URIs with transactions (the timeline) and URIs `PhutilURI` may read differently 421 |
| `/{repo}/uri/disable/{id}/` | `DiffusionRepositoryURIDisableController` | partial | write (`diffusion/edit.rs`): the dialog and the post through the Rust `diffusion.uri.edit` editor with a web content source (`diffusion.uri.disable`, the final effects on the repository); builtin URIs are 404s; scenarios in `parity/web-writes/diffusion-admin.json` (admin's session). Repositories the viewer can't edit (PHP's policy page), Mercurial and cluster repositories, workflow requests, invalid CSRF tokens and what the editors leave to PHP 421 |
| `/{repo}/uri/edit/[{id}/][{editAction}/]` | `DiffusionRepositoryURIEditController` | partial | write (`diffusion/edit.rs`): the form of `DiffusionURIEditEngine` for an existing URI, and its post (`uri`, `io`, `display`, with `editEngine`) through the Rust `diffusion.uri.edit` editor with a web content source, which drops the fields without effect as PHP's form does; builtin URIs are 404s; scenarios in `parity/web-writes/diffusion-admin.json` (admin's session). New URIs, edit actions, posts without a field or `editEngine`, edits without effect, PHP's validation errors, workflow requests, invalid CSRF tokens and what the editor leaves to PHP 421 |
| `/{repo}/edit/activate/` | `DiffusionRepositoryEditActivateController` | partial | write (`diffusion/edit.rs`): the dialog and the post through the Rust `diffusion.repository.edit` editor with a web content source (`repo:activate`); scenarios in `parity/web-writes/diffusion-admin.json` (admin's session). Repositories the viewer can't edit (PHP's policy page), Mercurial and cluster repositories, workflow requests, invalid CSRF tokens and what the editors leave to PHP 421 |
| `/{repo}/edit/delete/` | `DiffusionRepositoryEditDeleteController` | partial | write (`diffusion/edit.rs`): PHP's dialog, which only gives the `bin/remove destroy` command; scenarios in `parity/web-writes/diffusion-admin.json` (admin's session). Repositories the viewer can't edit (PHP's policy page), Mercurial and cluster repositories, workflow requests, invalid CSRF tokens and what the editors leave to PHP 421 |
| `/{repo}/edit/update/` | `DiffusionRepositoryEditUpdateController` | partial | write (`diffusion/edit.rs`): the dialog and the post through the Rust `diffusion.looksoon` (the `needs-update` message); scenarios in `parity/web-writes/diffusion-admin.json` (admin's session). Repositories the viewer can't edit (PHP's policy page), Mercurial and cluster repositories, workflow requests, invalid CSRF tokens and what the editors leave to PHP 421 |
| `/{repo}/edit/publish/` | `DiffusionRepositoryEditPublishingController` | partial | write (`diffusion/edit.rs`): the dialog and the post through the Rust `diffusion.repository.edit` editor with a web content source (`repo:notify`); scenarios in `parity/web-writes/diffusion-admin.json` (admin's session). Repositories the viewer can't edit (PHP's policy page), Mercurial and cluster repositories, workflow requests, invalid CSRF tokens and what the editors leave to PHP 421 |
| `/{repo}/pathtree/{dblob...}` | `DiffusionPathTreeController` | Rust | JSON of "Locate File" (repository pages) |
| `/{repo}[/*]` | `DiffusionRepositoryDefaultController` | not ported | catch-all of repository URIs (redirects), the removed `edit/dangerous/`, `edit/enormous/` and `uri/credential/` pages included; Git clients never send the opt-in cookie |
| `/diffusion/[query/{queryKey}/[{queryAction}/]]` | `DiffusionRepositoryListController` | partial | builtin queries (Active, All); saved queries, filters and query actions 421. Phabricator style (`diffusion/search.rs`, on `search_page.rs`): `active` and `all`, PHP's page byte for byte, CSRF tokens and the brand aside (with the commits and identities after the queries, and the disabled "Create Repository"); viewers who can create repositories, configured repository forms, repositories with projects or images or importing, more than a page, query strings and the chrome's fallbacks go to PHP |
| `/diffusion/edit/[{id}/][{editAction}/]` | `DiffusionRepositoryEditController` | not ported | write (form or action) |
| `/diffusion/synclog/[query/{queryKey}/[{queryAction}/]]` | `DiffusionSyncLogListController` | not ported | cluster sync logs (no cluster) |
| `/diffusion/identity/[query/{queryKey}/[{queryAction}/]]` | `DiffusionIdentityListController` | partial | the builtin query (All Identities, `identity.rs`) with its `?after=` pager; saved queries, viewers with saved queries, filters, names in other encodings and query actions 421. Phabricator style (`diffusion/identity_search.rs`, on `search_page.rs`, 2026-12-08 later): the builtin query, PHP's page byte for byte, CSRF tokens and the brand aside; more than a page, configured identity forms and query strings 421 |
| `/diffusion/identity/edit/[{id}/][{editAction}/]` | `DiffusionIdentityEditController` | partial | write: `/diffusion/identity/edit/{id}/`, the form ("Assigned To") and its posts, through the Rust identity editor (`repository:identity:assign`, the effective user and email address recomputed as `save()` does, `crates/apps/diffusion/src/identity_edit.rs`) with a web content source; new identities, other edit actions, assignees named by username, edits without effect and assignees who are not users 421 before writing; `rust/parity/web-writes/identity-edit.json` |
| `/diffusion/identity/view/{id}/` | `DiffusionIdentityViewController` | partial | the identity, its email address and users (`identity.rs`); identities with transactions (the timeline) or referenced files and names in other encodings 421 |
| `/diffusion/inline/edit/{phid}/` | `DiffusionInlineCommentController` | not ported | write: commit inline comments, the Ajax editor of PHP's commit page (the Rust commit page has none): the operations which answer with the editor's or the comment's markup can't be answered exactly, and the others would need `DiffusionDiffInlineCommentQuery`'s context cache, `PhabricatorAuditInlineComment` rows and the commit's draft engine, for comments only the commit comment form (left to PHP) publishes; Mozilla audits no commits (no audit comment on the dev stack) |
| `/diffusion/services/path/complete/` | `DiffusionPathCompleteController` | Rust | path typeahead of PHP forms (`services.rs`), byte for byte with the Diffusion stylesheet; requests without a repository, text `dirname()` reads differently (no slash, `//`, `..`), repositories the pages leave to PHP and other languages or postprocessors 421. `parity/ajax/diffusion-services.json` |
| `/diffusion/services/path/validate/` | `DiffusionPathValidateController` | Rust | path validation of PHP forms (`services.rs`), byte for byte; as `complete/`, and Git failures PHP rethrows 421. `parity/ajax/diffusion-services.json` |
| `/diffusion/symbol/{name}/` | `DiffusionSymbolController` | not ported | symbol search (no symbol index at Mozilla) |
| `/diffusion/external/` | `DiffusionExternalController` | partial | `?id=` (`global.rs`): the redirect to the browse page of the one commit with that hash, the commits sharing it, or PHP's "Unknown External" notice; `?uri=` (matching repository URIs), other parameters and commits of repositories the viewer can't see (PHP fails) 421 |
| `/diffusion/lint/` | `DiffusionLintController` | partial | the viewer's lint codes by branch (`global.rs`), with the owner filter's default; other owners, the details of a code (`?lint=`) and unknown severities 421 |
| `/diffusion/commit/[query/{queryKey}/[{queryAction}/]]` | `DiffusionCommitListController` | partial | the builtin queries (`commit_list.rs`): Active Audits grouped by required action (`DiffusionCommitRequiredActionResultBucket`), Authored, Audited and All Commits, of every repository the viewer sees, with their auditors, builds, audit status, authors and revisions, and the `?after=` pager. Saved queries, viewers with saved or reordered queries, filters, invalid or overheated cursors, auditors without a ported handle (packages) and query actions 421 |
| `/diffusion/commit/edit/[{id}/][{editAction}/]` | `DiffusionCommitEditController` | partial | write: `/diffusion/commit/edit/{id}/` of Git commits, the form (auditors, tags, subscribers) and its posts, whose `+`/`-` edge values come from the `.initial` inputs, through the Rust `diffusion.commit.edit` editor with a web content source (`crates/phab-web/src/diffusion/commit_edit.rs`); the comment form (`comment/`) and other edit actions, lists which add and remove, edits without effect and what the editor leaves to PHP 421 before writing; `rust/parity/web-writes/commit-edit.json` |
| `/diffusion/picture/{id}/` | `DiffusionRepositoryProfilePictureController` | not ported | write: repository picture |

### Favorites (`PhabricatorFavoritesApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/favorites/` | `PhabricatorFavoritesMenuItemController` | partial | the viewer's favorites menu, read-only; items of other types and configured project or repository forms 421 |
| `/favorites/menu/view/{itemID}/` | `PhabricatorFavoritesMenuItemController` | partial | the menu with the item's content (the builtin home page for the home item, "There is nothing here." for items without a page); the engine's items (dividers, labels, links, dashboards, applications, the builtin items); menus with items of other types (motivators, forms other than the default project and repository ones, configured forms) go to PHP |
| `/favorites/menu/hide/{itemID}/` | `PhabricatorFavoritesMenuItemController` | partial | write: the dialogs, and the posts which delete a stored item or disable (enable) a builtin one, written as `PhabricatorProfileMenuEditor` writes them; workflow requests, invalid CSRF tokens and menus with items not ported 421 |
| `/favorites/menu/default/{itemID}/` | `PhabricatorFavoritesMenuItemController` | partial | write: the dialogs, and the posts which pin an item (`adjustDefault()`) on portal and project menus (404 on the others, as PHP); workflow requests, invalid CSRF tokens and menus with items not ported 421 |
| `/favorites/menu/configure/` | `PhabricatorFavoritesMenuItemController` | Rust | the edit modes: redirects to the personal items, or lists both for viewers who can edit the Favorites application |
| `/favorites/menu/configure/{global\|custom}/` | `PhabricatorFavoritesMenuItemController` | partial | the viewer's personal items, or the global ones for editors of the application (other viewers see the modes page, as in PHP); the engine's items (dividers, labels, links, dashboards, applications, the builtin items); menus with items of other types (motivators, forms other than the default project and repository ones, configured forms) go to PHP |
| `/favorites/menu/reorder/{global\|custom}/` | `PhabricatorFavoritesMenuItemController` | partial | write: the posts which save the order of the items (every item, builtin ones stored as new rows, as PHP does); PHP's drag-and-drop (Ajax) requests, gets, invalid CSRF tokens and menus with items not ported 421 |
| `/favorites/menu/edit/[{id}/][{editAction}/]` | `PhabricatorFavoritesMenuItemController` | partial | write (`profile_menu/forms.rs`): the form of a stored item of the simple types (links, dividers, labels, dashboards, projects, applications, the builtin items' names) and its post, writing `profilepanel.property` transactions with `PhabricatorProfileMenuEditor` (one per field with an effect, the row saved again, the publish task); scenarios in `parity/web-writes/menu-item-forms.json` (admin) and `menu-item-forms-alice.json` (alice). Other item types (forms, motivators), edit actions, configured menu item forms, PHP's validation errors, workflow requests and invalid CSRF tokens 421 |
| `/favorites/menu/new/{global\|custom}/{itemKey}/[{id}/][{editAction}/]` | `PhabricatorFavoritesMenuItemController` | partial | write (`profile_menu/forms.rs`): the form of a new link, divider, label, dashboard, project or application item, global or personal, and its post (`core:create`, then one `profilepanel.property` transaction per field with an effect); scenarios in `parity/web-writes/menu-item-forms.json` (admin) and `menu-item-forms-alice.json` (alice). Forms and motivators, `{id}` and edit actions, configured menu item forms, PHP's validation errors, workflow requests and invalid CSRF tokens 421 |
| `/favorites/menu/builtin/{itemID}/[{id}/][{editAction}/]` | `PhabricatorFavoritesMenuItemController` | partial | write (`profile_menu/forms.rs`): the form of a builtin item not stored yet (its name, or no field), saved as a new row with its builtin order and `core:create`; stored builtins redirect to `edit/`; scenarios in `parity/web-writes/menu-item-forms.json` (admin). Builtin forms (favorites), `{id}` and edit actions, configured menu item forms, workflow requests and invalid CSRF tokens 421 |

### Feed (`PhabricatorFeedApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/feed/{id}/` | `PhabricatorFeedDetailController` | Rust | new: one story; `?text=1` and stories Rust can't render 421. Phabricator style (`feed_search.rs`): the builder's view of the story (`feed_builder.rs`), titled "Story", without an application menu, PHP's page byte for byte, CSRF tokens and the brand aside; query strings, stories the builder doesn't draw and the chrome's fallbacks go to PHP |
| `/feed/[query/{queryKey}/]` | `PhabricatorFeedListController` | partial | `/feed/` (`?userPHIDs=`, paging) and the builtin queries `all` and `projects` (new), with the stories of revisions, commits, projects and application policies; saved queries 421, stories whose titles aren't ported are counted in a notice. Phabricator style (`feed_search.rs`, on `search_page.rs` and `feed_builder.rs`): `/feed/`, `all` and `projects`, with their `?after=` pages, PHP's page byte for byte, CSRF tokens and the brand aside, when every story is one Rust draws: project stories whose primary transaction has a title Rust renders (the creation, renames, policies, members), revision stories whose primary transaction is a new diff, a comment, inline comments, a review action, a status change, the creation, a subscriber change, the Bugzilla bug field or a failed buildable, commit stories of the import ("committed", by users or repository identities) and application policy changes (`feed_builder.rs`), with comments Rust's Remarkup renders like PHP (mentions as PHP's tags; existing objects, code blocks, images, icons and embeds go to PHP) and the projects of revisions and commits as tags (their edges loaded for every object PHP loads, as `PhabricatorEdgeQuery` orders them); other stories (audits, other transactions), `?before=`, other query strings, overheated queries and the chrome's fallbacks go to PHP Edited comments show the version PHP's markup cache kept (`feed:<key>:comment/<id>`, 2026-12-08 later), on every page of the feed builder and in notifications; a cache entry from the second of an edit 421 |
| `/feed/transactions/[query/{queryKey}/[{queryAction}/]]` | `PhabricatorFeedTransactionListController` | not ported | transaction search engine page; read-only, but its one builtin query merges the newest transactions of every application's transaction table (`PhabricatorFeedTransactionQuery`), each with its object's policy and its `getTitle()`, which Rust has for revisions only |

### Files (`PhabricatorFilesApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/F{id}[${lines}]` | `PhabricatorFileViewController` | partial | file page without `$lines`; files with a timeline, files the viewer can't see (PHP's policy page) and storage outside MySQL 421. Phabricator style (`files/page.rs`): PHP's page byte for byte, CSRF tokens and the brand aside, for files which aren't text and text the source engine shows first: the first view of the document engines (image, audio, video, the void engine's message, or the source engine's `PhabricatorSourceCodeView` highlighted with Pygments, `phui/source.rs`) with the "View Options" of every engine which can render the file, in `getEnginesForRef()`'s order, the "File Metadata" tabs (Details, and Attached with the revisions and build logs the viewer sees and their "Detach File" buttons), the empty timeline, the comment form (`phui/comment.rs`), the curtain (`object_curtain.rs`, with "Authored By", "Size" and "Dimensions") and the header with the view policy, the author's edit actions and "Change Subscribers" comment action; authors Rust can't show, text other engines show first (JSON, Jupyter, Remarkup, PDF), PDFs shown first, temporary, partial or chunked files, files attached to objects other than revisions and build logs, files with transactions, other storage, policies other than global ones, MIME types with capitals, query strings and the chrome's fallbacks go to PHP. Jupyter notebooks (2026-12-08 later): the Jupyter engine's loading content, rendered later from `/file/document/jupyter/` |
| `/file/[query/{queryKey}/]` | `PhabricatorFileListController` | partial | builtin queries (Authored, All); saved queries and filters 421. Phabricator style (`files/search.rs`, on `search_page.rs`): `authored` and `all`, PHP's page byte for byte, CSRF tokens and the brand aside, with the global upload target after the files and the pager's next link; the next pages and other query strings, authors the hovercard handles don't load and the chrome's fallbacks go to PHP |
| `/file/view/{id}/[{engineKey}/][${lines}]` | `PhabricatorFileViewController` | partial | `/file/view/{id}/` as `/F{id}`, in both styles; engine keys and lines go to PHP |
| `/file/info/{phid}/` | `PhabricatorFileViewController` | Rust | redirect to `/F{id}` |
| `/file/upload/` | `PhabricatorFileUploadController` | partial | write (`files/upload.rs`): the form, and its `multipart/form-data` post stored as `newFromPHPUpload()` stores it (the MySQL engine, as `file.upload`; `files/multipart.rs` reads the plain bodies browsers send) before the redirect to the file; scenarios in `parity/web-writes/files.json` (admin's session; `web-write-parity.py` posts their `files` as multipart forms). Posts without a file (the form's error), empty files or files over PHP's `upload_max_filesize` (2 MB), bodies which aren't plain multipart forms, images (PHP measures them), MIME types without `PHAB_MIME_COMMAND`, other storage, workflow requests and invalid CSRF tokens 421 |
| `/file/dropupload/` | `PhabricatorFileDropUploadController` | partial | write (`files/upload.rs`): the Ajax answers of drag and drop byte for byte, through the Rust `file.querychunks`, `file.allocate` and `file.uploadchunk` (raw chunks), or the body stored as `newFromXHRUpload()` stores it; scenarios in `parity/web-writes/files.json` (admin's session) and `parity/ajax/file-uploads.json`. Invalid CSRF tokens, what the methods leave to PHP or refuse (PHP's Ajax errors), images and MIME types without `PHAB_MIME_COMMAND` 421 |
| `/file/compose/` | `PhabricatorFileComposeController` | not ported | write (form or action) |
| `/file/thread/{phid}/` | `PhabricatorFileLightboxController` | not ported | lightbox comments of PHP pages: always an Ajax answer with PHP's timeline markup (`PHUITimelineView` of the comments) and its `PhabricatorRemarkupControl` form, which Rust doesn't render; with `comment`, a write (a comment through `PhabricatorFileEditor`); left to PHP |
| `/file/delete/{id}/` | `PhabricatorFileDeleteController` | partial | write (`files/delete.rs`): the dialog as a page, and the post, which Rust's `PhabricatorFileEditor` (`phab_app_files::editor`) writes with a web content source (`file:delete`, the `FileDeletionWorker` and publish tasks); scenarios in `parity/web-writes/files.json` (admin's session). Workflow requests, invalid CSRF tokens, read-only installs, files the viewer can't see or edit (PHP's policy page), files with a saved Herald header and metadata with floats 421 |
| `/file/edit/[{id}/][{editAction}/]` | `PhabricatorFileEditController` | partial | write (`files/edit.rs`): the form of `/file/edit/{id}/` and its post with PHP's fields, the name and the alternate text written by Rust's `PhabricatorFileEditor` (`file:name`, `file:alt`); scenarios in `parity/web-writes/files.json` (admin's session). View policy and subscriber changes, edits without effect, PHP's validation errors, new files and edit actions, workflow requests, invalid CSRF tokens and files the viewer can't edit 421 |
| `/file/imageproxy/` | `PhabricatorFileImageProxyController` | not ported | fetches external images (writes a file) |
| `/file/transforms/{id}/` | `PhabricatorFileTransformListController` | partial | the file's sources and thumbnails (`crates/phab-web/src/files/transforms.rs`); files the viewer can't see 421 (PHP's policy page). Phabricator style (2026-12-09): PHP's page byte for byte, the two tables in blue boxes, the files as `PHUIHandleView`s; transforms of files the viewer can't see 421 |
| `/file/uploaddialog/[{single}]` | `PhabricatorFileUploadDialogController` | partial | the Ajax answer of the dialog's post (`files/upload.rs`; writes nothing; `parity/ajax/file-uploads.json`): the uploaded files' dictionaries; the dialog itself (`PHUIFormFileControl` in a workflow), posts without files, hidden files (PHP's policy exception) and invalid CSRF tokens 421 |
| `/file/iconset/{key}/select/` | `PhabricatorFileIconSetSelectController` | partial | icon picker of PHP's forms (`files/iconset.rs`): the dialog as a page, and the Ajax answer to a chosen icon byte for byte (writes nothing; `parity/ajax/file-iconsets.json`); the Calendar icons, project icons configured with values which aren't strings, the dialog in a workflow, invalid CSRF tokens and other languages or postprocessors 421. Phabricator style (2026-12-08 later): the dialog as a page under the Files crumb, PHP's byte for byte; a selected icon (query string) 421 |
| `/file/document/{engineKey}/{phid}/` | `PhabricatorFileDocumentController` | partial | `files/document.rs`: the Ajax answers of PHP's file page for the `hexdump`, `image` and `void` engines byte for byte, and the standalone page ("Document"), with `source` as plain text and PHP's errors; `source` in Ajax (Pygments, `PhabricatorSourceCodeView`), the `json`, `remarkup`, `jupyter`, `pdf`, `audio` and `video` engines, `encode`/`highlight`, text which isn't UTF-8, Ajax errors, hidden files and other storage 421. The `jupyter` engine's Ajax answer is ported (2026-12-08 later: `jupyter.rs`, `parity/ajax/file-notebooks.json`; raw cells and values PHP casts or warns about 421). Phabricator style (2026-12-09): the standalone page byte for byte (the markup of the `hexdump`, `image` and `void` engines, PHP's errors with their icon); `source` documents (PHP's `PhabricatorSourceCodeView`) 421 |
| `/file/ui/detach/{objectPHID}/{filePHID}/` | `PhabricatorFileDetachController` | ported, not routed | the dialog as a page (`files/curtain.rs`), for objects Rust loads handles of; the post, a `core:file` transaction through the object's own editor (Differential's, for revisions), workflow requests and invalid CSRF tokens 421 |
| `/file/ui/curtain/list/{phid}/` | `PhabricatorFileUICurtainListController` | partial | "Referenced Files" as a page (`files/curtain.rs`), for objects Rust loads handles of; the dialog of PHP's workflow and other objects 421. Phabricator style (2026-12-08 later): the dialog as a page under the Files crumb, PHP's byte for byte; query strings 421 |
| `/file/ui/curtain/attach/{objectPHID}/{filePHID}/` | `PhabricatorFileUICurtainAttachController` | ported, not routed | the dialog and its confirmation as pages (`files/curtain.rs`); the confirmed post (a `core:file` transaction through the object's own editor), workflow requests and invalid CSRF tokens 421 |
| `/file/{data\|download}/[@{instance}/]{key}/{phid}/[{token}/]*` | `PhabricatorFileDataController` | partial | data from MySQL with PHP's headers (type, disposition, cache, ranges, compression); only with the opt-in cookie, so not on an alternate file domain. Download dialogs, wrong keys, partial uploads, the redirect to the file domain, PDFs shown inline, odd ranges and other storage 421 |
| `/file/xform/[@{instance}/]{transform}/{phid}/{key}/` | `PhabricatorFileTransformController` | partial | the redirect to a thumbnail made already (`files/xform.rs`), with the opt-in cookie as file data; thumbnails not made yet (PHP makes them with `gd` and writes the file and its `file_transformedfile` row: Rust can't make the same bytes), `?regenerate=`, unknown files and wrong keys 421 |

### Flags (`PhabricatorFlagsApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/flag/[query/{queryKey}/]` | `PhabricatorFlagListController` | partial | the Flagged query; saved queries, filters and more than a page 421. Phabricator style (`flag_search.rs`, on `search_page.rs`): PHP's page byte for byte, CSRF tokens and the brand aside, with the flags of revisions the viewer can see (head icon, note, date, edit and remove actions); flags of other objects, query strings, more than a page of flags and the chrome's fallbacks go to PHP |
| `/flag/view/{view}/` | `PhabricatorFlagListController` | partial | the default query, as `/flag/` (PHP ignores the view); saved queries, filters and more than a page 421. Phabricator style: as `/flag/` |
| `/flag/edit/{phid}/` | `PhabricatorFlagEditController` | partial | write: the dialog (a Rust page; 404 for objects the viewer can't see), and its posts (`__dialog__`) saved with `flag.edit`'s code; workflow requests, objects whose handles aren't ported, colors which aren't numbers, posts without a note and invalid CSRF tokens 421. `parity/web-writes/flags-alice.json` (alice). Phabricator style (`flags.rs`): the dialog as a page, PHP's byte for byte, CSRF tokens and the brand aside (the intro of a new flag, `AphrontFormRadioButtonControl` of the colors, blue for a new flag, and the note's `AphrontFormTextAreaControl`); posts are unchanged; query strings and the chrome's fallbacks go to PHP |
| `/flag/delete/{id}/` | `PhabricatorFlagDeleteController` | partial | write: a Rust confirmation (PHP has none: it deletes on any request with a CSRF token), and form posts deleting with `flag.delete`'s code; 404 for unknown flags; other users' flags (PHP's 400), workflow requests and invalid CSRF tokens 421. `parity/web-writes/flags-alice.json` (alice) |

### Harbormaster (`PhabricatorHarbormasterApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/B{id}` | `HarbormasterBuildableViewController` | Rust | buildable. Phabricator style (`harbormaster/phabricator.rs`): PHP's page byte for byte, CSRF tokens and the brand aside: the properties (container and buildable handles, origin), the first lint messages (`HarbormasterLintPropertyView`), the unit test summary (`HarbormasterUnitSummaryView`, text and Remarkup details), the builds with their current targets, the empty timeline and the curtain's commands and "Referenced Files"; transactions, referenced files, objects the viewer can't see, other policies, query strings and the chrome's fallbacks go to PHP |
| `/harbormaster/[query/{queryKey}/]` | `HarbormasterBuildableListController` | partial | the default list, and its builtin query `all` (routed 2026-12-06). Phabricator style (`harbormaster/list_pages.rs`, on `search_page.rs`): `/harbormaster/` and `all`, PHP's page byte for byte, CSRF tokens and the brand aside, with the builds and plans the list controller adds to the navigation; objects the viewer can't see, the pager's next pages and other query strings, saved queries and the chrome's fallbacks go to PHP |
| `/harbormaster/step/add/[{id}/]` | `HarbormasterStepAddController` | ported, not routed | the step implementations of this install by group, for the plan's editors (`harbormaster/step_forms.rs`); read-only, it links to the creation forms |
| `/harbormaster/step/new/{plan}/{class}/` | `HarbormasterStepEditController` | not ported | write: creates a step (`TYPE_CREATE`, a new row in the plan's sequence), which the Rust step editor doesn't do; the Rust route answers 421 |
| `/harbormaster/step/view/{id}/` | `HarbormasterStepViewController` | partial | edits in their timeline 421. Phabricator style (`harbormaster/phabricator.rs`): PHP's page byte for byte, CSRF tokens and the brand aside, for HTTP request steps: the step type, creation date, settings and description, the curtain's edit and delete actions and the timeline of the step's transactions (the creation, edits and the settings' custom field titles); other implementations, other transactions, referenced files, developer mode, query strings and the chrome's fallbacks go to PHP |
| `/harbormaster/step/edit/[{id}/]` | `HarbormasterStepEditController` | partial | write: the form (name, settings, description) and its post through the editor of `harbormaster.step.edit` with a web content source (`edit_step_from_web()`: name, description and setting transactions, the settings' always with a null old value, as PHP's); scenarios in `parity/web-writes/harbormaster-edit-forms.json` (admin). Unknown implementations, dependency changes, required settings left empty, edits without effect, steps the viewer can't edit, workflow requests and invalid CSRF tokens 421 |
| `/harbormaster/step/delete/[{id}/]` | `HarbormasterStepDeleteController` | partial | write: the dialog and its post, which deletes the step row (`crates/phab-web/src/harbormaster/forms.rs`); steps the viewer can't edit, posts which aren't dialog posts and workflow requests 421 |
| `/harbormaster/buildable/{id}/{pause\|resume\|restart\|abort}/` | `HarbormasterBuildableActionController` | partial | write: the dialog (each build and whether it takes the command) and its post: the buildable's command transaction (web content source) and the command sent to the builds which take it; buildables the viewer can't edit, plans restartable if failed (PHP fails) and workflow requests 421 |
| `/harbormaster/build/[query/{queryKey}/[{queryAction}/]]` | `HarbormasterBuildListController` | partial | builtin queries; saved queries and filters 421. Phabricator style (`harbormaster/list_pages.rs`): every builtin query, PHP's page byte for byte, CSRF tokens and the brand aside (the statuses' and the viewer's tokens, `HarbormasterBuildView`'s items); initiators other than users, objects the viewer can't see, query strings and the chrome's fallbacks go to PHP |
| `/harbormaster/build/{id}/[{generation}/]` | `HarbormasterBuildViewController` | Rust | build and its older runs. Phabricator style (`harbormaster/phabricator.rs`): PHP's page byte for byte, CSRF tokens and the brand aside: the older run's warning, the properties, the runs, each target's box with its tabs (overview with the external links, dates in the viewer's format, status and the step's description; configuration, variables, artifacts, messages, metadata), the logs' boxes (`ShellLogView`, `?l=`, the empty ones hidden by the controller), the empty timeline and the curtain's commands; transactions, artifacts other than URIs, deleted steps, referenced files, objects the viewer can't see, other policies, other query strings and the chrome's fallbacks go to PHP |
| `/harbormaster/build/{pause\|resume\|restart\|abort}/{id}/[{via}/]` | `HarbormasterBuildActionController` | partial | write: the confirmation dialog and its post (`sendMessage()`); builds the viewer can't edit and commands the build can't take (PHP explains why) 421 |
| `/harbormaster/plan/[query/{queryKey}/[{queryAction}/]]` | `HarbormasterPlanListController` | partial | builtin queries; saved queries and filters 421. Phabricator style (`harbormaster/list_pages.rs`): `active` and `all`, PHP's page byte for byte, CSRF tokens and the brand aside, by name as the query orders them, with the disabled "Create Build Plan" crumb; viewers who may create plans, plans with tags, more than a page, query strings and the chrome's fallbacks go to PHP |
| `/harbormaster/plan/edit/[{id}/][{editAction}/]` | `HarbormasterPlanEditController` | partial | write: the `HarbormasterBuildPlanEditEngine` form of an existing plan and its post, the name, through the editor of `harbormaster.buildplan.edit` with a web content source; scenarios in `parity/web-writes/harbormaster-edit-forms.json` (admin). Creations, edit actions, policy, tag and subscriber changes, names PHP refuses, edits without effect, posts without `editEngine`, workflow requests and invalid CSRF tokens 421 |
| `/harbormaster/plan/disable/{id}/` | `HarbormasterPlanDisableController` | partial | write: the dialog and its post, through the plan editor of `harbormaster.buildplan.edit` with a web content source; plans the viewer can't edit and workflow requests 421 |
| `/harbormaster/plan/behavior/{id}/{behaviorKey}/` | `HarbormasterPlanBehaviorController` | partial | write: the dialog and its post, through the plan editor; plans the viewer can't edit, options PHP refuses, posts without an option, edits without effect and workflow requests 421 |
| `/harbormaster/plan/run/{id}/` | `HarbormasterPlanRunController` | partial | the dialog, "Can Not Run Plan" for autoplans and the post without a buildable (PHP's error); posts naming a buildable (which create one and its builds), plans the viewer can't run and workflow requests 421 |
| `/harbormaster/plan/{id}/` | `HarbormasterPlanViewController` | Rust | build plan. Phabricator style (`harbormaster/phabricator.rs`): PHP's page byte for byte, CSRF tokens and the brand aside: the warning of plans without steps or deadlocking, the steps in their run order with their descriptions and dependencies (rendered by the controller), the behaviors, "Run By Herald Rules" when none does, the recent builds (`HarbormasterBuildView`), the timeline of the plan's creation, and the curtain with the subscription actions and the Tags, Referenced Files and Subscribers panels; autoplans, plans run by rules, with tags, more than a page of builds, other transactions, query strings and the chrome's fallbacks go to PHP |
| `/harbormaster/unit/{id}/` | `HarbormasterUnitMessageListController` | Rust | all the unit results of a buildable. Phabricator style (`harbormaster/phabricator.rs`): PHP's page byte for byte, CSRF tokens and the brand aside: every unit test result of the buildable (`HarbormasterUnitSummaryView`); query strings and the chrome's fallbacks go to PHP |
| `/harbormaster/unit/view/{id}/` | `HarbormasterUnitMessageViewController` | Rust | one unit result, with all its details. Phabricator style (`harbormaster/phabricator.rs`): PHP's page byte for byte, CSRF tokens and the brand aside: a unit test result with its full details and the "View Build" curtain; Remarkup details too long for the summaries (PHP's warning) go to PHP; query strings and the chrome's fallbacks go to PHP |
| `/harbormaster/lint/{id}/` | `HarbormasterLintMessagesController` | Rust | all the lint messages of a buildable. Phabricator style (`harbormaster/phabricator.rs`): PHP's page byte for byte, CSRF tokens and the brand aside: every lint message of the buildable; query strings and the chrome's fallbacks go to PHP |
| `/harbormaster/log/view/{id}/[${lines}]` | `HarbormasterBuildLogViewController` | partial | without `$lines`; the whole log, or its last lines (`?l=`). Phabricator style (`harbormaster/phabricator.rs`): PHP's page byte for byte, CSRF tokens and the brand aside: `HarbormasterBuildLogView`'s box with its "Download Log" button and the `harbormaster-log` behavior which loads the lines from `/harbormaster/log/render/`; logs without a line map, line ranges, query strings and the chrome's fallbacks go to PHP |
| `/harbormaster/log/render/{id}/[${lines}]` | `HarbormasterBuildLogRenderController` | partial | the Ajax fragments of PHP's log view, as PHP's JSON, and the standalone fragment page (in Rust's interface); Ajax fragments with "Show More" or "Follow Log" rows (whose icons make PHP list a CSS package), logs PHP fails on (no line map, bytes no chunk holds), parameters which aren't plain integers, lines which aren't UTF-8 and Quicksand requests 421 |
| `/harbormaster/log/download/{id}/` | `HarbormasterBuildLogDownloadController` | partial | the redirect to the file the log was archived to (PHP writes nothing), and the dialogs of logs without a file; workflow requests and files attached to other objects 421 |

### Help (`PhabricatorHelpApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/help/keyboardshortcut/` | `PhabricatorHelpKeyboardShortcutController` | partial | as a page (`?keys=`); the dialogs PHP pages request go to PHP |
| `/help/documentation/{application}/` | `PhabricatorHelpDocumentationController` | Rust | the help articles of an application (from the catalog) Phabricator style (`system/help.rs`): PHP's page byte for byte, CSRF tokens and the brand aside: the object list of the help menu's items (its divider an empty item). The keyboard shortcuts as a page are PHP's `400` (an Ajax dialog). |

### Herald (`PhabricatorHeraldApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/H{id}` | `HeraldRuleViewController` | Rust | Herald rule. Phabricator style (`herald/rule_page.rs`): PHP's page byte for byte, CSRF tokens and the brand aside: the details, the description with the conditions' values and the actions' targets as handle lists (hovercards, "Restricted Project" with its lock, repositories, "Another Herald rule"; `page_handles.rs`), the curtain's rule actions, subscription, mute and flag actions, "Referenced Files" and "Subscribers" (`object_curtain.rs`) and the timeline of the rule's own transactions (`phui/timeline.rs`); object rules, other adapters, fields and actions not ported, transactions other than the rule's own (subscribers, policies), silent, MFA or lock override transactions, more than a page of them, referenced files, flagged rules, subscribers other than users or more than eight, users who aren't fully available, query strings and the chrome's fallbacks go to PHP |
| `/herald/[query/{queryKey}/]` | `HeraldRuleListController` | partial | builtin queries; saved queries 421. Phabricator style (`herald/search.rs`, on `search_page.rs`): the builtin queries, PHP's page byte for byte, CSRF tokens and the brand aside (with the utilities and webhooks after the queries); more than a page of rules, authors the hovercard handles don't load, query strings and the chrome's fallbacks go to PHP |
| `/herald/new/` | `HeraldNewController` | partial | the content type menu, the rule type menu, and the redirect to the editor for global and personal rules; object rules (their object form) 421. Phabricator style (2026-12-09, `herald/create.rs`): the menus as PHP's launcher of big items (the adapters' application icons, the rule types, disabled items, "Back to Content Types") and the object form ("Choose Object") byte for byte; posts 421 |
| `/herald/create/` | `HeraldNewController` | partial | as `/herald/new/`. Phabricator style (2026-12-09): as `/herald/new/` |
| `/herald/edit/[{id}/]` | `HeraldRuleController` | partial | write: the rule editor (a plain HTML form posting PHP's fields, with the conditions and actions as the JSON PHP's script posts), its dialogs and `saveRule()` with its validation errors, then `HeraldRuleEditor` (`core:create`, `herald:edit`, `herald:name`, the conditions and actions), for global and personal revision rules whose fields and actions the Rust engine implements; object rules, other adapters, other fields and actions, bit conditions, regular expressions Rust can't validate, posts PHP answers with an exception and saves without effect 421 |
| `/herald/disable/{id}/{action}/` | `HeraldDisableController` | partial | the confirmation and its post (`HeraldRuleEditor` in Rust: `herald:disable`, the transcript of `HeraldRuleAdapter` with no rule, the publish task mailing the actor and a personal rule's author), for global and personal rules the viewer may edit; object rules, posts without effect, rules of a newer Herald and installs with rules about Herald rules 421 |
| `/herald/test/` | `HeraldTestConsoleController` | partial | the object form, its errors, the event form, and the dry run on revisions (`D123`): the Rust engine on the revision as the viewer, with the newest transaction's content source and the newest group of non-Herald transactions, writing the dry-run transcript; other objects, and rules, fields or transactions the engine leaves to PHP, 421. Phabricator style (2026-12-08 later): the object form of a GET, PHP's page byte for byte; posts and query strings 421 |
| `/herald/transcript/` | `HeraldTranscriptListController` | Rust | default list. Phabricator style (`herald/search.rs`): PHP's page byte for byte, with its search form, next pages (`?after=`) and pager; a cursor the viewer can't see (PHP's policy exception) and `?before=` 421 |
| `/herald/transcript/[query/{queryKey}/]` | `HeraldTranscriptListController` | partial | builtin queries (Phabricator style: `all`) |
| `/herald/transcript/{id}/[{view}/]` | `HeraldTranscriptController` | partial | transcripts of revisions, every view; transaction titles not ported 421. Phabricator style (`herald/transcript.rs`): every view (the effects' handle lists and the transactions' titles render as PHP builds the page, the field values' with the property list) and garbage-collected transcripts; handles other than users, projects and repositories and titles the revision page leaves to PHP 421 |
| `/herald/webhook/[query/{queryKey}/[{queryAction}/]]` | `HeraldWebhookListController` | partial | the builtin queries `active` (default) and `all`; saved queries and filters 421. Phabricator style (`herald/webhook_search.rs`, on `search_page.rs`, 2026-12-08 later): the builtin queries, PHP's page byte for byte; viewers who can create webhooks, more than a page and query strings 421 |
| `/herald/webhook/view/{id}/[request/{requestID}/]` | `HeraldWebhookViewController` | partial | the webhook, its error backoff and silent mode warnings, the rules calling it and its recent requests (the timeline is left out); webhooks called by object rules 421 |
| `/herald/webhook/edit/[{id}/][{editAction}/]` | `HeraldWebhookEditController` | partial | write: the `HeraldWebhookEditEngine` form of an existing webhook (name, URI, status) and its post through a Rust `HeraldWebhookEditor` with a web content source (`herald/webhook_edit.rs`); scenarios in `parity/web-writes/herald-webhook-forms.json` (any session). Creations, edit actions, policy changes, tags, values PHP refuses (URIs `requireValidRemoteURIForFetch()` refuses included), edits without effect, posts without `editEngine`, workflow requests and invalid CSRF tokens 421 |
| `/herald/webhook/test/{id}/` | `HeraldWebhookTestController` | partial | the dialog and the test request about the webhook itself (the request row and its `HeraldWebhookWorker` task); requests about other objects 421 |
| `/herald/webhook/key/{view\|cycle}/{id}/` | `HeraldWebhookKeyController` | partial | the key, and `cycle`'s confirmation and new key (saved without a transaction) |

### Home (`PhabricatorHomeApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/` | `PhabricatorHomeMenuItemController` | partial | the home menu and the builtin home page (active revisions, repositories, recent activity); menus with stored items (pinned dashboards, personal items) go to PHP. Phabricator style (`home_page.rs`): PHP's page byte for byte, CSRF tokens and the brand aside, with the home menu's stored and builtin items (tooltips, external links) and the builtin home page's three dashboard panels (the `active` revision groups, the active repositories, the 40 newest stories) and the global upload target; a default item other than the builtin home page, more than a page of revisions, repositories with projects, custom images or still importing, stories the feed builder doesn't draw and the chrome's fallbacks go to PHP |
| `/home/` | `PhabricatorHomeMenuItemController` | partial | as `/` (in the Phabricator style, without the `phabricator-home` class) |
| `/home/menu/view/{itemID}/` | `PhabricatorHomeMenuItemController` | partial | the menu with the item's content (the builtin home page for the home item, "There is nothing here." for items without a page); the engine's items (dividers, labels, links, dashboards, applications, the builtin items); menus with items of other types (motivators, forms other than the default project and repository ones, configured forms) go to PHP |
| `/home/menu/hide/{itemID}/` | `PhabricatorHomeMenuItemController` | partial | write: the dialogs, and the posts which delete a stored item or disable (enable) a builtin one, written as `PhabricatorProfileMenuEditor` writes them; workflow requests, invalid CSRF tokens and menus with items not ported 421 |
| `/home/menu/default/{itemID}/` | `PhabricatorHomeMenuItemController` | partial | write: the dialogs, and the posts which pin an item (`adjustDefault()`) on portal and project menus (404 on the others, as PHP); workflow requests, invalid CSRF tokens and menus with items not ported 421 |
| `/home/menu/configure/` | `PhabricatorHomeMenuItemController` | Rust | the edit modes: redirects to the personal items, or lists both for viewers who can edit the Home application |
| `/home/menu/configure/{global\|custom}/` | `PhabricatorHomeMenuItemController` | partial | the viewer's personal items, or the global ones for editors of the application (other viewers see the modes page, as in PHP); the engine's items (dividers, labels, links, dashboards, applications, the builtin items); menus with items of other types (motivators, forms other than the default project and repository ones, configured forms) go to PHP |
| `/home/menu/reorder/{global\|custom}/` | `PhabricatorHomeMenuItemController` | partial | write: the posts which save the order of the items (every item, builtin ones stored as new rows, as PHP does); PHP's drag-and-drop (Ajax) requests, gets, invalid CSRF tokens and menus with items not ported 421 |
| `/home/menu/edit/[{id}/][{editAction}/]` | `PhabricatorHomeMenuItemController` | partial | write (`profile_menu/forms.rs`): the form of a stored item of the simple types (links, dividers, labels, dashboards, projects, applications, the builtin items' names) and its post, writing `profilepanel.property` transactions with `PhabricatorProfileMenuEditor` (one per field with an effect, the row saved again, the publish task); scenarios in `parity/web-writes/menu-item-forms.json` (admin) and `menu-item-forms-alice.json` (alice). Other item types (forms, motivators), edit actions, configured menu item forms, PHP's validation errors, workflow requests and invalid CSRF tokens 421 |
| `/home/menu/new/{global\|custom}/{itemKey}/[{id}/][{editAction}/]` | `PhabricatorHomeMenuItemController` | partial | write (`profile_menu/forms.rs`): the form of a new link, divider, label, dashboard, project or application item, global or personal, and its post (`core:create`, then one `profilepanel.property` transaction per field with an effect); scenarios in `parity/web-writes/menu-item-forms.json` (admin) and `menu-item-forms-alice.json` (alice). Forms and motivators, `{id}` and edit actions, configured menu item forms, PHP's validation errors, workflow requests and invalid CSRF tokens 421 |
| `/home/menu/builtin/{itemID}/[{id}/][{editAction}/]` | `PhabricatorHomeMenuItemController` | partial | write (`profile_menu/forms.rs`): the form of a builtin item not stored yet (its name, or no field), saved as a new row with its builtin order and `core:create`; stored builtins redirect to `edit/`; scenarios in `parity/web-writes/menu-item-forms.json` (admin). Builtin forms (favorites), `{id}` and edit actions, configured menu item forms, workflow requests and invalid CSRF tokens 421 |

### MetaMTA (`PhabricatorMetaMTAApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/mail/[query/{queryKey}/]` | `PhabricatorMetaMTAMailListController` | partial | the builtin queries (Inbox: recipient edges; Outbox: actor), filtered by PHP's mail policy (the `from` parameter and the recipients), subjects of sensitive mail redacted; mail to projects or lists, saved queries and more than a page go to PHP |
| `/mail/detail/{id}/` | `PhabricatorMetaMTAMailViewController` | partial | message, headers, delivery and metadata for the sender and the recipients; mail to projects or lists, encryption reasons and routing rules go to PHP |

### Notifications (`PhabricatorNotificationsApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/notification/[query/{queryKey}/]` | `PhabricatorNotificationListController` | partial | new: `all` and `unread`; saved queries and `?unread=` 421. Phabricator style (`notification_search.rs`, on `search_page.rs` and the panel's rendering): `all` and `unread`, PHP's page byte for byte, CSRF tokens and the brand aside, with the "Mark All Read" button and the comments of the loaded stories rendered first (their mentions' metadata); the notifications the panel doesn't render, more than a page of notifications, query strings and the chrome's fallbacks go to PHP |
| `/notification/panel/` | `PhabricatorNotificationPanelController` | partial | the JSON of the notification menu of PHP's pages, byte for byte (`notification_panel.rs`): the ten newest notifications, with the feed builder's titles (`feed_builder::TitlePlan`: the stories `/feed/` draws, with the metadata of the links `DifferentialTransaction` and `PhabricatorAuditTransaction` render and throw away; `titles.expected` pins the revision ones down), dates in the viewer's zone and time format; phantom notifications PHP would discard (it writes), unread notifications about objects other than revisions, an uncached unread count, other stories and titles, comments which may render links or embeds, authors who are away or can't be reached, hidden tags and what `/search/hovercard/` leaves to PHP 421. `parity/ajax/notifications.json` |
| `/notification/clear/` | `PhabricatorNotificationClearController` | partial | write: the dialog (a Rust page), and form posts marking the notifications up to `chronoKey` read and clearing the unread count cache; workflow requests, links carrying a CSRF token and invalid tokens 421. `parity/web-writes/notifications-alice.json` (alice) Phabricator style (`notification_panel.rs`): PHP's page byte for byte, CSRF tokens and the brand aside: the dialog ("No notifications to mark as read.", or "Really mark all notifications as read?" with `chronoKey`) as a page; parameters other than `chronoKey` 421. |

### People (`PhabricatorPeopleApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/people/[query/{queryKey}/[{queryAction}/]]` | `PhabricatorPeopleListController` | partial | the builtin queries `active` (the default) and `all`, saved queries and the "Advanced Search" form (`query/advanced/`, `crates/phab-web/src/search_form.rs`), through `user.search`; the approval queue, search parameters and form posts (which save a query), queries the viewer named, and saved queries with dates, a fulltext query or IDs 421. Phabricator style (`people_search.rs`, on `search_page.rs`): the builtin queries, PHP's page byte for byte, CSRF tokens and the brand aside; query strings, more than a page of users, profile images PHP hasn't cached, pinned queries, administrators and the chrome's other fallbacks go to PHP |
| `/people/logs/[query/{queryKey}/[{queryAction}/]]` | `PhabricatorPeopleLogsController` | partial | for administrators (others 421: PHP's 403), the builtin query `all` (`crates/phab-web/src/people_logs.rs`); saved queries, search parameters, query actions and lists longer than a page (500) 421 |
| `/people/logs/{id}/` | `PhabricatorPeopleLogViewController` | partial | one entry, for administrators and the users it names (`hasAutomaticCapability()`), with the address as `getRemoteAddressForViewer()` shows it; entries the viewer can't see 421 (PHP's policy page) |
| `/people/invite/[query/{queryKey}/]` | `PhabricatorPeopleInviteListController` | not ported | admin: invites (unused with BMO login) |
| `/people/invite/send/` | `PhabricatorPeopleInviteSendController` | not ported | write (form or action) |
| `/people/approve/{id}/[via/{via}/]` | `PhabricatorPeopleApproveController` | ported, not routed | the dialogs, for administrators (`crates/phab-web/src/people_admin.rs`); the post 421 (approvals send mail) |
| `/people/disapprove/{id}/` | `PhabricatorPeopleDisableController` | partial | the dialogs and the post (`user.disable` as the omnipotent user acting as the viewer, for administrators); `rust/parity/web-writes/people-admin.json` |
| `/people/disable/{id}/` | `PhabricatorPeopleDisableController` | partial | the dialogs and the post (`user.disable`, with "Can Disable Users"; disabling oneself is refused in a dialog); viewers without the capability 421 (PHP's policy page) |
| `/people/empower/{id}/` | `PhabricatorPeopleEmpowerController` | ported, not routed | the dialog and the post (`user.admin`, for administrators; one's own status is a validation error the dialog shows); viewers with MFA factors or a high-security session 421 (PHP prompts or signs the edit) |
| `/people/delete/{id}/` | `PhabricatorPeopleDeleteController` | not ported | write (form or action) |
| `/people/rename/{id}/` | `PhabricatorPeopleRenameController` | ported, not routed | the dialogs and the validation errors of a post; renames which would apply 421 (they send mail), as do posts without effect |
| `/people/welcome/{id}/` | `PhabricatorPeopleWelcomeController` | not ported | write (form or action) |
| `/people/create/` | `PhabricatorPeopleCreateController` | not ported | write (form or action) |
| `/people/new/{type}/` | `PhabricatorPeopleNewController` | not ported | write (form or action) |
| `/people/editprofile/{id}/` | `PhabricatorPeopleProfileEditController` | ported, not routed | the form, for the users who may edit the user; the post 421 (custom field transactions are not ported) and configured user fields 421 |
| `/people/commits/{id}/` | `PhabricatorPeopleProfileCommitsController` | Rust | the last 100 commits of the user, by import, as the commit list shows them |
| `/people/revisions/{id}/` | `PhabricatorPeopleProfileRevisionsController` | Rust | new: recent revisions of a user. Phabricator style (`people_profile.rs`): the profile's header and menu ("Revisions" selected) around `DifferentialRevisionListView` (`revision_list.rs`), PHP's page byte for byte, CSRF tokens and the brand aside; what the profile's frame leaves (bots, mailing lists, away users, custom menus), query strings and the chrome's fallbacks go to PHP |
| `/people/picture/{id}/` | `PhabricatorPeopleProfilePictureController` | not ported | write (form or action) |
| `/people/manage/{id}/` | `PhabricatorPeopleProfileManageController` | partial | details, timeline and the actions, which link to PHP; timelines with custom field changes or comments 421 |
| `/p/{username}/` | `PhabricatorPeopleProfileViewController` | Rust | profile. Phabricator style (`people_profile.rs`, `feed_builder.rs`): PHP's page byte for byte, CSRF tokens and the brand aside, with the people profile menu's builtin items, the details (since, roles, availability, Mozilla's review queue), the recent activity the feed builder draws, the projects and the calendar's three empty days; the header tags of administrators and unverified addresses; users who don't exist, bots, mailing lists, unapproved accounts, blurbs, users who are away or invited to events, custom menu items, stories the feed builder doesn't draw and the chrome's fallbacks go to PHP |

### Policy (`PhabricatorPolicyApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/policy/explain/{phid}/{capability}/` | `PhabricatorPolicyExplainController` | partial | applications' policies; other objects (special rules, extended policies, spaces) and custom policies go to PHP Phabricator style (`system/policy.rs`): PHP's page byte for byte, CSRF tokens and the brand aside: the "Policy Details" dialog as a page, of applications (with the rules of custom policies, `RulesView`) and of revisions (now routed: the repository's view capability as a tag, the special rules, the object section); installs with Spaces 421. |
| `/policy/edit/object/{objectPHID}\|type/{objectType}\|template/{templateType}/[{phid}/]` | `PhabricatorPolicyEditController` | partial | write (`policy_edit.rs`): the custom policy dialog (modern style, the rules as PHP's editor posts them) and its post, a new `PHID-PLCY` row as `policy.create` stores it, answered with PHP's `AphrontAjaxResponse` (for workflow posts too), for revisions (an object the viewer sees, or the type), projects and users, with the rules Mozilla uses (users, projects, all projects, administrators, reviewers, subscribers, project members); scenarios in `parity/web-writes/policy-edit-alice.json` (alice) and `policy-edit.json` (admin). Other objects and types, `select:project` (which saves favorites), unknown rule types (the lunar phase), what PHP refuses (exceptions, rules without effect), the dialog of workflow requests and invalid CSRF tokens 421 Phabricator style: as a page (without `__dialog__`), PHP fails ("Attempting to add more metadata after metadata has been locked"): left to PHP. |

### Project (`PhabricatorProjectApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/project/[query/{queryKey}/]` | `PhabricatorProjectListController` | partial | the builtin queries (`joined`, the default, `watching`, `active`, `all`), saved queries and the "Advanced Search" form (`query/advanced/`, `crates/phab-web/src/search_form.rs`); search parameters and form posts (which save a query), queries the viewer named, saved queries with functions (`viewer()`), a fulltext query, subtypes, ancestors, IDs or spaces, and installs with custom fields or spaces 421. Phabricator style (`project_search.rs`, on `search_page.rs`): the builtin queries, PHP's page byte for byte, CSRF tokens and the brand aside; query strings, more than a page of projects, projects in spaces, configured subtypes or project forms, viewers who can't create projects, pinned queries, administrators and the chrome's other fallbacks go to PHP |
| `/project/filter/{filter}/` | `PhabricatorProjectListController` | Rust | the default query, as `/project/`, in both styles |
| `/project/archive/{id}/` | `PhabricatorProjectArchiveController` | partial | write: the dialog and its post (`project:status`), written by the Rust project editor with a web content source (`crates/phab-web/src/project_members.rs`); projects the viewer can't edit, subprojects, milestones, parents and workflow requests 421. Phabricator style: the dialog (`project_edit_page.rs`) |
| `/project/lock/{id}/` | `PhabricatorProjectLockController` | partial | write: the dialog and its post (`project:locked`), written by the Rust project editor; viewers without `project.can.lock` or who can't edit the project (policy exceptions), subprojects, archived projects and workflow requests 421. Phabricator style: the dialogs |
| `/project/members/{id}/` | `PhabricatorProjectMembersViewController` | Rust | new: read-only; the actions link to their workflows. Phabricator style (`project_profile.rs`): PHP's page byte for byte, CSRF tokens and the brand aside, with the project's profile menu; subprojects, milestones, projects in spaces, menu items with tooltips or not ported, join policies other than "All Users", members whose profile images PHP hasn't cached and the chrome's fallbacks go to PHP |
| `/project/members/{id}/add/` | `PhabricatorProjectMembersAddController` | partial | dialog and post (`memberPHIDs[]`), written by the Rust editor (`crates/phab-web/src/project_members.rs`); projects the viewer can't edit, subprojects, archived projects, workflow requests and edits without effect 421. Phabricator style: the dialog with its tokenizer, the project in the crumbs |
| `/project/{members\|watchers}/{id}/remove/` | `PhabricatorProjectMembersRemoveController` | partial | dialog and post, written by the Rust editor; as adding members, and removing objects which are not users. Phabricator style: the dialog |
| `/project/profile/{id}/` | `PhabricatorProjectProfileController` | Rust | project profile. Phabricator style (`project_profile.rs`, `feed_builder.rs`): PHP's page byte for byte, CSRF tokens and the brand aside, for projects without custom fields, milestones or subprojects (the description renders in the "Details" box, with the remarkup Rust renders like PHP), viewable by all users, whose recent activity holds only stories the feed builder draws like PHP (see `/feed/`); other stories, projects in spaces, subtypes and the chrome's fallbacks go to PHP |
| `/project/view/{id}/` | `PhabricatorProjectViewController` | Rust | project profile. Phabricator style: the menu's default item, the "Manage" page without one (`project_manage_page.rs`) or the profile; other default items 421 |
| `/project/picture/{id}/` | `PhabricatorProjectEditPictureController` | not ported | write (form or action) |
| `/project/edit/[{id}/][{editAction}/]` | `PhabricatorProjectEditController` | partial | `/project/edit/{id}/`: the form, and its posts which change the name, icon, color or hashtags, written by the Rust editor with a web content source; description and policy changes, milestones, subprojects, archived projects, custom fields, spaces and configured forms 421 before writing; new projects go to PHP. Phabricator style (`project_edit_page.rs`): the edit engine's form (icon set, color select, hashtags, the three policy controls); viewers who can manage the form 421 |
| `/project/{projectID}/item/view/{itemID}/` | `PhabricatorProjectMenuItemController` | partial | the project menu with the item's content (dashboards; "There is nothing here." for the builtin items and links); the engine's items (dividers, labels, links, dashboards, applications, the builtin items); menus with items of other types (motivators, forms other than the default project and repository ones, configured forms) go to PHP |
| `/project/{projectID}/item/hide/{itemID}/` | `PhabricatorProjectMenuItemController` | partial | write: the dialogs, and the posts which delete a stored item or disable (enable) a builtin one, written as `PhabricatorProfileMenuEditor` writes them; workflow requests, invalid CSRF tokens and menus with items not ported 421 |
| `/project/{projectID}/item/default/{itemID}/` | `PhabricatorProjectMenuItemController` | partial | write: the dialogs, and the posts which pin an item (`adjustDefault()`) on portal and project menus (404 on the others, as PHP); workflow requests, invalid CSRF tokens and menus with items not ported 421 |
| `/project/{projectID}/item/configure/` | `PhabricatorProjectMenuItemController` | Rust | the edit modes: redirects editors to the global items, 404 for others |
| `/project/{projectID}/item/configure/{global\|custom}/` | `PhabricatorProjectMenuItemController` | partial | the global items with their actions, for editors; the engine's items (dividers, labels, links, dashboards, applications, the builtin items); menus with items of other types (motivators, forms other than the default project and repository ones, configured forms) go to PHP |
| `/project/{projectID}/item/reorder/{global\|custom}/` | `PhabricatorProjectMenuItemController` | partial | write: the posts which save the order of the items (every item, builtin ones stored as new rows, as PHP does); PHP's drag-and-drop (Ajax) requests, gets, invalid CSRF tokens and menus with items not ported 421 |
| `/project/{projectID}/item/edit/[{id}/][{editAction}/]` | `PhabricatorProjectMenuItemController` | partial | write (`profile_menu/forms.rs`): the form of a stored item of the simple types (links, dividers, labels, dashboards, projects, applications, the builtin items' names) and its post, writing `profilepanel.property` transactions with `PhabricatorProfileMenuEditor` (one per field with an effect, the row saved again, the publish task); scenarios in `parity/web-writes/menu-item-forms.json` (admin) and `menu-item-forms-alice.json` (alice). Other item types (forms, motivators), edit actions, configured menu item forms, PHP's validation errors, workflow requests and invalid CSRF tokens 421 |
| `/project/{projectID}/item/new/{global\|custom}/{itemKey}/[{id}/][{editAction}/]` | `PhabricatorProjectMenuItemController` | partial | write (`profile_menu/forms.rs`): the form of a new link, divider, label, dashboard, project or application item, global or personal, and its post (`core:create`, then one `profilepanel.property` transaction per field with an effect); scenarios in `parity/web-writes/menu-item-forms.json` (admin) and `menu-item-forms-alice.json` (alice). Forms and motivators, `{id}` and edit actions, configured menu item forms, PHP's validation errors, workflow requests and invalid CSRF tokens 421 |
| `/project/{projectID}/item/builtin/{itemID}/[{id}/][{editAction}/]` | `PhabricatorProjectMenuItemController` | partial | write (`profile_menu/forms.rs`): the form of a builtin item not stored yet (its name, or no field), saved as a new row with its builtin order and `core:create`; stored builtins redirect to `edit/`; scenarios in `parity/web-writes/menu-item-forms.json` (admin). Builtin forms (favorites), `{id}` and edit actions, configured menu item forms, workflow requests and invalid CSRF tokens 421 |
| `/project/subprojects/{id}/` | `PhabricatorProjectSubprojectsController` | Rust | new: read-only; the actions link to PHP |
| `/project/update/{id}/{action}/` | `PhabricatorProjectUpdateController` | partial | joining and leaving (dialog and post), written by the Rust editor; parents, milestones, subprojects, archived projects, workflow requests and edits without effect 421. Phabricator style: the dialogs |
| `/project/manage/{id}/` | `PhabricatorProjectManageController` | partial | details, timeline and the actions, which link to PHP; timelines with comments, images, parents, milestones, custom policies or fields, and installs with project custom fields 421. Phabricator style (`project_manage_page.rs`): projects whose timeline shows only their creation; descriptions, archived projects and other transactions 421 |
| `/project/{watch\|unwatch}/{id}/` | `PhabricatorProjectWatchController` | partial | dialog and post, written by the Rust editor; subprojects, milestones, parents, archived projects, workflow requests and edits without effect 421. Phabricator style: the dialog |
| `/project/silence/{id}/` | `PhabricatorProjectSilenceController` | partial | dialog and post, written by the Rust editor (the silenced members edge, which needs no capability); subprojects, milestones, parents, archived projects, workflow requests and posts which aren't dialog posts 421. Phabricator style: the dialogs |
| `/project/warning/{id}/` | `PhabricatorProjectSubprojectWarningController` | partial | dialog before the first subproject; its post redirects to PHP's form (`/project/edit/?parent=N`). Phabricator style: the dialog with its remarkup |
| `/tag/{slug}/` | `PhabricatorProjectViewController` | Rust | project profile; other hashtags redirect. Phabricator style: as `/project/view/{id}/` |

### Search (`PhabricatorSearchApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/search/[query/{queryKey}/]` | `PhabricatorSearchController` | partial | the jumps of the search box (`f`, `d`, `r`, `a`, `D123`); fulltext searches go to PHP |
| `/search/hovercard/` | `PhabricatorSearchHovercardController` | partial | the Ajax cards of users and of revisions the viewer can see, byte for byte with their Javelin metadata, behaviors and Celerity resources (`crates/phab-web/src/hovercard.rs`, `celerity.rs`, read from PHP's `resources/celerity/map.php`); other objects, object names, context objects, away or unreachable users, uncached profile images, Spaces, other languages, postprocessors and developer mode 421 |
| `/search/handle/{phid}/` | `PhabricatorSearchHandleController` | partial | the handle's properties for users, projects and revisions the viewer can see (`crates/phab-web/src/system/search.rs`, without PHP's icon and tag views); other objects, hidden ones and the dialog of workflow requests 421. Phabricator style (`system/search.rs`): the dialog as a page, PHP's byte for byte, CSRF tokens and the brand aside: the handle's table with its icon (the user's profile icon, the project's display icon), its tag (the project's color among the shades) and its link; mailing lists, milestones, unusual icons, query strings and the chrome's fallbacks go to PHP |
| `/search/edit/key/{queryKey}/` | `PhabricatorSearchEditController` | partial | write: the form (a Rust page) and its posts saving the query (`search_namedquery`, global for admins who ask), for the engines of Rust's pages (`saved_queries.rs`); other engines, empty names, queries saved twice and invalid CSRF tokens 421. `parity/web-writes/saved-queries-alice.json` (alice), `saved-queries.json` (admin) |
| `/search/edit/id/{id}/` | `PhabricatorSearchEditController` | partial | write: renaming a saved query the viewer may edit (its owner; admins for global ones; 404 otherwise), for the engines of Rust's pages (`saved_queries.rs`); other engines, empty names and invalid CSRF tokens 421 |
| `/search/default/{queryKey}/{engine}/` | `PhabricatorSearchDefaultController` | partial | write: the dialog and its post pinning a saved query (`search_namedqueryconfig`'s `pinned`), builtin queries without a row included (`search_engines.rs`'s lists), for the engines of Rust's pages (`saved_queries.rs`); other engines, workflow requests and invalid CSRF tokens 421. `parity/web-writes/saved-query-order-alice.json` (alice), `saved-query-order.json` (admin) |
| `/search/delete/key/{queryKey}/{engine}/` | `PhabricatorSearchDeleteController` | partial | write: the dialog and its post disabling a builtin query which has no row (a new global row, disabled, with the builtin's name and sequence), for administrators (builtin queries are global), from the engines' builtin lists (`search_engines.rs`, `getBuiltinQueryNames()` of a logged-in viewer, the administrators' approval queue included); `parity/web-writes/saved-query-order-alice.json` (alice), `saved-query-order.json` (admin). Other engines, other viewers (PHP's policy exception), builtin queries with a row (PHP fails on the unique key), Mozilla's revision keys longer than the column (PHP fails), workflow requests and invalid CSRF tokens 421; unknown keys 404 |
| `/search/delete/id/{id}/` | `PhabricatorSearchDeleteController` | partial | write: the dialog and its post (`__dialog__`) deleting a saved query, or disabling (enabling) a builtin query's row, for the engines of Rust's pages (`saved_queries.rs`); other engines, workflow requests and invalid CSRF tokens 421 |
| `/search/order/{engine}/` | `PhabricatorSearchOrderController` | partial | write (`saved_queries.rs`): the order of every query of `loadAllNamedQueries()` (the viewer's and global rows, builtin rows named as their builtin, then the builtin queries without rows), the posted keys first; every row saved again with its sequence, the builtin queries without rows as new global rows, as PHP does for any viewer; PHP's empty `AphrontAjaxResponse`, for its drag and drop's Ajax posts too. `parity/web-writes/saved-query-order-alice.json` (alice), `saved-query-order.json` (admin). Other engines, rows of one key in both scopes, Mozilla's revision keys longer than the column (PHP fails after saving the queries before them) and invalid CSRF tokens 421 |
| `/search/rel/{relationshipKey}/{sourcePHID}/` | `PhabricatorSearchRelationshipController` | partial | the parents and children of revisions (`crates/phab-web/src/relationships.rs`), through the Rust editor (`parents.set`, `children.set`) with a web content source; `parity/web-writes/relationships.json` (alice). Related commits, other objects, workflow requests, hidden or unknown revisions, cycles and edits without effect 421. Phabricator style: the dialog's page, PHP's byte for byte, CSRF tokens and the brand aside (`PhabricatorObjectSelectorDialog`: the search form, the boxes, the resizable dialog drawn as a `div`, the selector's behavior with the related revisions' handles, "Restricted Differential Revision" for those the viewer can't see); query strings, Rust's own posts and the chrome's fallbacks go to PHP |
| `/search/source/{relationshipKey}/{sourcePHID}/` | `PhabricatorSearchRelationshipSourceController` | partial | the object selector's results for revisions without a query, byte for byte (the filters on the Ferret document, newest first); queries (Ferret fulltext and object names), commits and objects which don't load 421 |

### Settings (`PhabricatorSettingsApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/settings/[query/{queryKey}/[{queryAction}/]]` | `PhabricatorSettingsListController` | partial | `/settings/` only (redirect, or the list for admins) |
| `/settings/user/{username}/[page/{pageKey}/]` | `PhabricatorSettingsMainController` | partial | panels: datetime, language, diff, display, editor, email, emaildelivery, emailformat, emailpreferences, multifactor, apitokens, sessions; preference saves are written by Rust; the address actions (`?new`, `?delete`, `?verify`, `?primary`) write `PhabricatorUserEditor`'s rows (`user_email`, `user_log`, the `email.add` rate limit, the destruction log, revoked reset links, identity tasks) and the mail of `PhabricatorUserEmail` (`metamta_mail` and its task), behind the TOTP high security prompt where PHP requires one; non-TOTP factors, `auth.email-domains`, refused or taken addresses, `phabricator.production-uri`, unverified accounts making an address primary, removals other objects refer to, workflow dialogs, MFA enrolment, the other panels and administrators editing bots and mailing lists 421. Phabricator style (`settings/phabricator.rs`): the ported panels, PHP's page byte for byte, CSRF tokens and the brand aside (the side navigation, the edit engine's forms with their "Changes saved." notice and the editor's tables, the mail tags, the lists); authentication factors, stored editor patterns which no longer validate (whether PHP warns depends on its settings cache), viewers who are away, query strings but `?saved=` and `?id=` and the chrome's fallbacks go to PHP |
| `/settings/builtin/global/[page/{pageKey}/]` | `PhabricatorSettingsMainController` | not ported | admin: the global default settings |
| `/settings/panel/{panel}/` | `PhabricatorSettingsMainController` | Rust | redirects to the user's panel |
| `/settings/adjust/` | `PhabricatorSettingsAdjustController` | partial | write: the Ajax calls setting one preference (`settings/menus.rs`), saved by the Rust preferences editor; settings Rust's editor doesn't know (the file tree's, the search scope), values PHP refuses and calls without Ajax or a valid CSRF token 421. `parity/web-writes/settings-menus-alice.json` (alice) |
| `/settings/timezone/{offset}/` | `PhabricatorSettingsTimezoneController` | partial | write: the dialog (a Rust page, with PHP's zones of the browser's offset) and its form, saving the offset to ignore or the time zone with the preferences editor; workflow requests, offsets which aren't numbers and invalid CSRF tokens 421. `parity/web-writes/settings-menus-alice.json` (alice) |
| `/settings/issue/` | `PhabricatorSettingsIssueController` | partial | the JSON of the account setup issues menu of PHP's pages (an unverified primary address), byte for byte; requests which aren't Ajax and the viewers `/search/hovercard/` leaves to PHP 421. `parity/ajax/settings.json` |

### Spaces (`PhabricatorSpacesApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/S{id}` | `PhabricatorSpacesViewController` | partial | space page; spaces with a history (their timeline) go to PHP |
| `/spaces/[query/{queryKey}/]` | `PhabricatorSpacesListController` | partial | builtin queries (Active, All); saved queries go to PHP. Phabricator style (2026-12-09, `system/search_lists.rs`): without spaces the viewer can see, the new user view ("Welcome to Spaces") of the default page and the empty lists, byte for byte; spaces the viewer sees 421 |
| `/spaces/create/` | `PhabricatorSpacesEditController` | partial | write (`system/spaces_edit.rs`): the form, with the application's default policies, and its post creating the space through `PhabricatorSpacesNamespaceEditor`'s transactions (`spaces:name`, the view and edit policies, `spaces:default` for the first space) with a web content source, each policy checked as `validatePolicyTransaction()` does (global, user, project and custom policies); scenarios in `parity/web-writes/spaces-create.json` (admin) and `spaces-create-alice.json` (alice, who may not create spaces). Viewers without "Can Create Spaces", descriptions, names PHP refuses, object policies and policies which don't exist or exclude the viewer 421 |
| `/spaces/edit/[{id}/]` | `PhabricatorSpacesEditController` | partial | write: the form, and renames through `PhabricatorSpacesNamespaceEditor`'s transactions with a web content source (`system/spaces_edit.rs`); spaces with custom policies too (`parity/web-writes/spaces-create.json`); creations (`edit/` without ID) as `/spaces/create/`; description and policy changes, spaces with user or project policies, names PHP refuses, edits without effect and spaces the viewer can't edit 421 |
| `/spaces/{activate\|archive}/{id}/` | `PhabricatorSpacesArchiveController` | partial | write: the dialogs, and the posts archiving and activating spaces through the Rust editor; edits without effect and spaces the viewer can't edit 421 |

### Subscriptions (`PhabricatorSubscriptionsApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/subscriptions/{add\|delete}/{phid}/` | `PhabricatorSubscriptionsEditController` | partial | revisions only (`PHID-DREV-`), written by Rust; other objects stay with PHP |
| `/subscriptions/mute/{phid}/` | `PhabricatorSubscriptionsMuteController` | partial | write: the dialog (modern style) and the post muting or unmuting a revision, a hidden `core:edge` transaction (`PhabricatorMutedByEdgeType`) through the Rust revision editor with a web content source (`mute.rs`, `edit/mute.rs`): the edge and its inverse, no inverse transaction (users get none), Herald, the publish task with the muted users as the edit leaves them; scenarios in `parity/web-writes/mute-alice.json` (alice) and `mute.json` (admin). Other objects, revisions the viewer can't see, workflow requests, invalid CSRF tokens and what the editor leaves to PHP 421 |
| `/subscriptions/list/{phid}/` | `PhabricatorSubscriptionsListController` | partial | revisions, as a page; the dialog (Ajax) and other objects 421. Phabricator style: the dialog's page, for subscribers who are users |
| `/subscriptions/transaction/{add\|rem}/{phid}/` | `PhabricatorSubscriptionsTransactionController` | partial | the subscribers a revision transaction added or removed, as a page (`subscriptions.rs`); the dialog (Ajax), transactions of other objects and values which aren't lists 421. Phabricator style (`subscriptions.rs`): the dialog as a page, PHP's byte for byte, CSRF tokens and the brand aside, with its HTML title (the author's link, which PHP renders as it is in the page's `<title>` too) and the subscribers' list of `SubscriptionListDialogBuilder`; subscribers who aren't users, query strings and the chrome's fallbacks go to PHP |

### Support (`PhabricatorSupportApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/help/keyboardshortcut/` | `PhabricatorHelpKeyboardShortcutController` | partial | as a page (`?keys=`); the dialogs PHP pages request go to PHP |

### System (`PhabricatorSystemApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/status/` | `PhabricatorStatusController` | not ported | load balancer health check; trivial, but keep it on PHP while PHP serves pages |
| `/debug/` | `PhabricatorDebugController` | not ported | debug page (off in production) |
| `/favicon*ico` | `PhabricatorFaviconController` | partial | the redirect to the 64x64 icon PHP composed and stored (`file_transformedfile`, its cache key checked against PHP's); composing it, custom `ui.favicons` and other sites 421 |
| `/robots*txt` | `PhabricatorRobotsPlatformController` | Rust | PHP's rules, bytes and cache headers; hosts PHP's platform site doesn't serve 421 |
| `/services/encoding/` | `PhabricatorSystemSelectEncodingController` | partial | the dialog's post (`AphrontAjaxResponse`, byte for byte); the dialog, invalid CSRF tokens and array values 421 |
| `/services/highlight/` | `PhabricatorSystemSelectHighlightController` | partial | the dialog's post (`AphrontAjaxResponse`, byte for byte); the dialog, invalid CSRF tokens and array values 421 |
| `/services/viewas/` | `PhabricatorSystemSelectViewAsController` | partial | the dialog's post (`AphrontAjaxResponse`, byte for byte); the dialog, invalid CSRF tokens and array values 421 |
| `/readonly/{reason}/` | `PhabricatorSystemReadOnlyController` | partial | the explanation of each reason as a page; Ajax (workflow) requests 421 Phabricator style (`system/readonly.rs`): PHP's page byte for byte, CSRF tokens and the brand aside: the dialog as a page; the paragraphs with HTML arguments keep `pht()`'s unescaped quotes (now in the modern page too); parameters 421. |
| `/object/{name}/` | `PhabricatorSystemObjectController` | partial | the redirect for the names and objects `phid.lookup` reads (`D1`, `@user`, `#tag`, PHIDs of users, revisions, diffs, projects, repositories); other names and query strings 421 |
| `/robots*txt` | `PhabricatorRobotsResourceController` | Rust | the file domain's rules, as PHP sends them |

### Transactions (`PhabricatorTransactionsApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/transactions/edit/{phid}/` | `PhabricatorApplicationTransactionCommentEditController` | partial | the form, for revision comments, as a page; its post (`comment_edit.rs`, `PhabricatorApplicationTransactionCommentEditor`): the new comment version and the transaction pointing to it, for `core:comment` transactions of the viewer. The dialog (Ajax), removed or emptied comments, other objects and transactions, comments signed with MFA, texts with remarkup effects and edits which would subscribe the viewer (support transactions) 421 Phabricator style (`transactions.rs`): PHP's page byte for byte, CSRF tokens and the brand aside: the "Edit Comment" dialog as a page (the full width form of the remarkup control); comments signed with MFA, deleted ones and requests with parameters 421. |
| `/transactions/remove/{phid}/` | `PhabricatorApplicationTransactionCommentRemoveController` | partial | the confirmation, for revision comments, as a page; its post (`comment_edit.rs`) for the viewer's own `core:comment` transactions. The dialog (Ajax), removed comments, other objects, administrators removing others' comments, viewers with MFA factors (PHP prompts) and removals which would subscribe the viewer 421. Scenarios in `parity/web-writes/differential-comment-edits.json` Phabricator style (`transactions.rs`): PHP's page byte for byte: the "Remove Comment" confirmation as a page. |
| `/transactions/history/{phid}/` | `PhabricatorApplicationTransactionCommentHistoryController` | partial | revision comments, as a page; the dialog (Ajax), removed comments and other objects 421 Phabricator style (`transactions.rs`, `revision_view::timeline::comment_history()`): PHP's page byte for byte: the full width, flush dialog of the versions as the revision timeline's events (each version's date and content source, no menu, the engine without a context); histories of inline comments, deleted versions, more than four versions (PHP hides older ones) and remarkup the timeline leaves to PHP 421. |
| `/transactions/quote/{phid}/` | `PhabricatorApplicationTransactionCommentQuoteController` | partial | quote text for PHP comment forms: revision comments; removed comments and other objects 421 |
| `/transactions/raw/{phid}/` | `PhabricatorApplicationTransactionCommentRawController` | partial | revision comments, as a page; the dialog (Ajax), removed comments and other objects 421 Phabricator style (`transactions.rs`): PHP's page byte for byte: the dialog's read only text area as a page; `?anchor=` 421. |
| `/transactions/detail/{phid}/` | `PhabricatorApplicationTransactionDetailController` | partial | summary and test plan edits of revisions, as a page; the dialog (Ajax) and other transactions 421. Phabricator style (`transactions.rs`, `phab_diff::prose`): PHP's page byte for byte, CSRF tokens and the brand aside: the "Change Details" dialog of summary and test plan edits as a page, with its Old, New and Diff tabs, the diff `PhutilProseDifferenceEngine`'s (paragraphs by their hashes with the system `diff`, then sentences, words and characters by edit distance; `PhutilProseDiffTestCase` ported); other transactions, query strings and the chrome's fallbacks go to PHP |
| `/transactions/showolder/{phid}/` | `PhabricatorApplicationTransactionShowOlderController` | not ported | timeline paging of PHP pages: the Ajax answer is PHP's timeline markup (`PHUITimelineView` events with Javelin metadata, `getTitle()` of every transaction type, inline comment summaries, comment menus), which Rust doesn't render; left to PHP |
| `/transactions/{old\|new}/{phid}/` | `PhabricatorApplicationTransactionValueController` | partial | the rules of the custom policy a policy transaction of a revision or an application set (`PhabricatorPolicyRulesView`), as a page; other values and transactions 404 as in PHP. The dialog (Ajax), transactions of other objects, policy values which aren't strings and rules of unknown classes or with unusual values 421 Phabricator style (`transactions.rs`, `system::policy::RulesView`): PHP's page byte for byte: the "Custom Policy" dialog as a page, the rules' icons with their text and their inline handle lists. |
| `/transactions/remarkuppreview/` | `PhabricatorApplicationTransactionRemarkupPreviewController` | not ported | Rust pages use `/rust-ui/preview` |
| `/transactions/editengine/[query/{queryKey}/[{queryAction}/]]` | `PhabricatorEditEngineListController` | partial | the builtin query (All Edit Engines, `edit_engines.rs`): the five configurable engines of the viewer's applications; saved queries, viewers with saved queries, parameters and query actions 421 |
| `/transactions/editengine/{engineKey}/[query/{queryKey}/[{queryAction}/]]` | `PhabricatorEditEngineConfigurationListController` | partial | the builtin queries (All, Create and Edit Forms, `edit_engines.rs`): the saved forms the viewer sees and the builtin form; engines not ported or the viewer can't use (PHP fails), forms with a subtype, saved queries, parameters and query actions 421 |
| `/transactions/editengine/{engineKey}/edit/[{id}/][{editAction}/]` | `PhabricatorEditEngineConfigurationEditController` | partial | write (`edit_engines/forms.rs`): the form of `PhabricatorEditEngineConfigurationEditEngine` for a new form or a saved one of the engines the lists show (revisions, Files, projects, the forms of forms), and its post through the Rust `PhabricatorEditEngineConfigurationEditor` (`core:create`, `editengine.config.name`, `editengine.config.preamble` with its `remarkup.control`, `core:view-policy` for new forms); scenarios in `parity/web-writes/editengine-forms.json` (admin). View policy changes, preambles which may mention objects or embed files, attached files, configured forms of forms, PHP's validation errors, edit actions, workflow requests and invalid CSRF tokens 421 |
| `/transactions/editengine/{engineKey}/sort/{edit\|create}/` | `PhabricatorEditEngineConfigurationSortController` | partial | write: the dialog (the forms in order) and its post saving `formOrder` on every create or edit form, one edit each (`editengine.order.create\|edit`), the builtin form saved; scenarios in `parity/web-writes/editengine-forms.json` (admin). Engines whose create policy isn't the users' or the application's (Files, projects, Calendar), workflow requests and invalid CSRF tokens 421 |
| `/transactions/editengine/{engineKey}/view/{key}/` | `PhabricatorEditEngineConfigurationViewController` | not ported | read-only, but its form preview renders every field of the engine (`getFieldsForConfig()`), not ported; left to PHP |
| `/transactions/editengine/{engineKey}/save/{key}/` | `PhabricatorEditEngineConfigurationSaveController` | partial | write: the dialogs and the post saving the builtin form without transactions; scenarios in `parity/web-writes/editengine-forms.json` (admin). Workflow requests and invalid CSRF tokens 421 |
| `/transactions/editengine/{engineKey}/reorder/{key}/` | `PhabricatorEditEngineConfigurationReorderController` | partial | write: the post saving the field order (`keyOrder`, `editengine.config.order`); scenarios in `parity/web-writes/editengine-forms.json` (admin). The dialog, which lists every field of the engine, workflow requests and invalid CSRF tokens 421 |
| `/transactions/editengine/{engineKey}/defaults/{key}/` | `PhabricatorEditEngineConfigurationDefaultsController` | not ported | write: reads every defaultable field of the engine; the Rust route answers 404 for unknown forms and 421 otherwise |
| `/transactions/editengine/{engineKey}/lock/{key}/` | `PhabricatorEditEngineConfigurationLockController` | partial | write: the post saving the field locks (`locks[<field>]`, `editengine.config.locks`); scenarios in `parity/web-writes/editengine-forms.json` (admin). The dialog, which lists every field of the engine, numeric or nested keys, workflow requests and invalid CSRF tokens 421 |
| `/transactions/editengine/{engineKey}/subtype/{key}/` | `PhabricatorEditEngineConfigurationSubtypeController` | not ported | write: only projects have subtypes among the engines ported; the Rust route answers 404 for the others and 421 for projects |
| `/transactions/editengine/{engineKey}/defaultcreate/{key}/` | `PhabricatorEditEngineConfigurationDefaultCreateController` | partial | write: the dialog and its post (`editengine.config.default.create`), saving the builtin form; scenarios in `parity/web-writes/editengine-forms.json` (admin). Workflow requests and invalid CSRF tokens 421 |
| `/transactions/editengine/{engineKey}/defaultedit/{key}/` | `PhabricatorEditEngineConfigurationIsEditController` | partial | write: the dialog and its post (`editengine.config.isedit`), saving the builtin form; scenarios in `parity/web-writes/editengine-forms.json` (admin). Workflow requests and invalid CSRF tokens 421 |
| `/transactions/editengine/{engineKey}/disable/{key}/` | `PhabricatorEditEngineConfigurationDisableController` | partial | write: the dialog and its post (`editengine.config.disable`), saving the builtin form; scenarios in `parity/web-writes/editengine-forms.json` (admin). Workflow requests and invalid CSRF tokens 421 |

### Typeahead (`PhabricatorTypeaheadApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/typeahead/{browse\|class}/[{class}/]` | `PhabricatorTypeaheadModularDatasourceController` | partial | `class/` of users, projects and (blocking) reviewers, byte for byte; browsing, functions, away users and other datasources 421 |
| `/typeahead/help/{class}/` | `PhabricatorTypeaheadFunctionHelpController` | partial | PHP's remarkup document for the datasources Rust implements (users, projects, reviewers); other classes and `parameters` 421 |

### ReviewHelper (`PhabricatorReviewHelperApplication`)

| Route | Controller | Port | Note |
|---|---|---|---|
| `/reviewhelper/request/{revisionID}/` | `ReviewHelperRequestController` | partial | asks Review Helper to review a revision (`review_helper.rs`): the `/request` call of `ReviewHelperService` to `reviewhelper.url` (eligibility, acting capacity, payload, the service's answers and errors), its answer and the closed revision's warning as Rust dialogs; workflow requests, time zones other than UTC, unusual settings, revisions without diffs and failures Rust can't tell cURL's number of 421, before anything is sent. No row written. `parity/web-writes/review-helper-alice.json` (alice; with `reviewhelper.url` on `http://fake-http.test/ok/`, whose `/__requests__` shows what each side sent) |
| `/reviewhelper/feedback/` | `ReviewHelperFeedbackController` | partial | the Ajax feedback on Review Helper's inline comments, byte for byte: the `/feedback` call and the service's answer (re-encoded as PHP's arrays) or its error; requests without Ajax or a CSRF token (PHP's 400) and comments Rust can't load 421. `parity/ajax/review-helper.json` (with `reviewhelper.url` set) |

## Daemons

What `phd start` launches, and the task classes of `phab-worker` which run without a route. Not counted in the totals above. `AGENTS.md` ("Replacing `phd`") says how to run them next to PHP's.

| PHP | Rust | Port | Note |
|---|---|---|---|
| `PhabricatorTaskmasterDaemon` | `phab-worker` | partial | the classes of `bins/phab-worker/src/handlers`; the others, and the tasks they decline, stay with PHP's taskmasters |
| `PhabricatorRepositoryPullLocalDaemon` | `phab-worker pull-daemon` | partial | Git repositories observed over local paths, HTTP(S) and `git://`; the rest exit 3 |
| `PhabricatorTriggerDaemon` | `phab-worker trigger-daemon` | partial | triggers (metronomic, one-time, never and daily routine clocks; schedule task action), the 25 garbage collectors, Calendar's reminder check; exits 3 on subscription or log triggers, Calendar reminders to send and `daemon.lock-log`. `parity/workers/garbage-collectors.json` (`bin/garbage collect` against `phab-worker garbage collect`) |
| `bin/garbage collect` | `phab-worker garbage collect` | partial | batches with files in other storage engines than MySQL and local disk, or with transforms, and mail with attachments exit 3 |
| `FileDeletionWorker` | `phab-worker` | partial | files in MySQL or local disk storage, without transforms; `parity/workers/FileDeletionWorker.json` |
| `DiffusionUpdateObjectAfterCommitWorker` | `phab-worker` | partial | closing a revision with the Git commit which lands it (`updateRevisionWithCommit()`): the commit's diff with its binary files, the comparison with the revision's diff (`changedPriorToCommitURI`), the `wrong` and `wrongbuilds` warnings, the update, the "has commit" edge and the close, with Herald and the publish tasks. Drafts (their first broadcast), `differential.close-on-accept`, commits Git or the file storage can't give as PHP does (failures, chunks, images, other engines), revisions without diffs, commits with audits, and what the editor leaves to PHP exit 3; `parity/workers/update-after-commit.json` |
| `PhabricatorWorkerBulkJobCreateWorker`, `PhabricatorWorkerBulkJobTaskWorker` | – | not ported | bulk edits: arbitrary edit engine transactions on arbitrary objects |

## Routing what is ported

Every method ported is routed, except `auth.logout`, which waits for the login review. `differential.revision.edit` matched PHP on real moz-phab submits; Lando hasn't been run against it. The Harbormaster methods CI and Lando call are verified by write parity only: the dev stack has no CI client.

Rebuild this file's tables when routes or methods change: the counts come from the code, not from usage. Usage counts (nginx logs, `conduit_methodcalllog`, RUST_PORT_PLAN.md §2) should order what is ported next.
