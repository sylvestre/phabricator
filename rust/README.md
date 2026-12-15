# Rust port

A Rust service that takes over Phabricator one component at a time. It runs
next to the PHP application, against the same MySQL databases, and nginx
decides per route which stack answers.

## How a request flows

1. nginx sends the routes listed in `rust/nginx/*.conf` to the `phab-rust`
   service and everything else to PHP (`nginx/site.conf` includes
   `/app/nginx/rust/*.conf`).
2. If the Rust service can't answer exactly like PHP (a parameter, an
   authentication mechanism or an object type that is not ported yet), it
   replies `421 Misdirected Request` with an `X-Phab-Fallback` header saying
   why, and nginx replays the request against PHP.
3. To give a route back to PHP, remove it from `rust/nginx/*.conf` and reload
   nginx. nginx also needs a reload when a file is added there.

## Web pages

Users opt in: `/rust-ui/on?next=/` sets the `phab_ui=rust` cookie and
`/rust-ui/off` clears it, and `rust/nginx/rust-web.conf` sends the ported
pages to Rust only when the cookie is set. Viewers Rust can't serve yet
(logged out, multi-factor prompt pending, account not activated) get a
`421` and see the PHP page.

The pages come in two styles (`crates/phab-web/src/style.rs`), chosen with
the `phab_style` cookie:

- **Phabricator** (the default, no cookie): the page as PHP draws it, with
  PHP's markup, classes, CSS and JavaScript (`core.pkg.css`, Javelin) and
  its chrome: main menu, crumbs, navigation. A page without such a
  rendering yet answers `421`, so users in this style see PHP's page: the
  default always looks like Phabricator.
- **Modern** (`phab_style=modern`): the Rust interface's own look
  (`templates/*.html`, `phab.css`), for every ported page. Each page links
  back to the old interface and to the Phabricator style.

In both styles, the pages Rust draws show Fabrique's logo and name
(`assets/fabrique.svg`, served under `/rsrc-rust/`) in the main menu or
header, where PHP's pages show Phabricator's: users can tell which side drew
a page. In the Phabricator style it takes the markup PHP gives a custom logo,
so the menu keeps its layout.

To switch, open `/rust-ui/style/modern?next=/` or
`/rust-ui/style/phabricator?next=/` (both go back to `next`, a local
path). The Phabricator style draws no switch link, so that its pages stay
PHP's: users go to `/rust-ui/style/modern` by hand.

Pages with a Phabricator-style rendering so far (`crates/phab-web/src/phui/`
holds PHP's views and the page chrome, `search_page.rs` the search pages
of the applications, and one module per page):

| Route | Page |
|---|---|
| `/differential/`, `/differential/query/<key>/` | The revision list and its builtin queries (`active`, `action-with-needs-changes`, `action-not-accepted`, `authored`, `all`; `revision_list.rs`) |
| `/people/`, `/people/query/<key>/` | The people list and its builtin queries (`active`, `all`, and administrators' `approval` with "Has MFA" and the approval actions; `people_search.rs`) |
| `/project/`, `/project/query/<key>/`, `/project/filter/<filter>/` | The project list and its builtin queries (`joined`, `watching`, `active`, `all`; `project_search.rs`), with Spaces too: the "Spaces" field, and the space of each project in a space other than the default one |
| `/project/profile/<id>/` | A project's profile, with its description, when its recent activity holds only stories Rust draws like PHP (`project_profile.rs`, `feed_builder.rs`) |
| `/`, `/home/` | The home page: the home menu and the builtin home page's panels, the active revisions, repositories and recent activity (`home_page.rs`) |
| `/p/<user>/` | A user's profile, with their recent activity and the header tags of administrators (`people_profile.rs`) |
| `/feed/`, `/feed/query/<key>/` | The feed and its builtin queries (`all`, `projects`), with their next pages (`?after=`), when every story is one Rust draws like PHP: project stories (creations, renames, policies, members), revision stories with their comments (failed buildables included), the import's commit stories (by users or repository identities) and application policy changes (`feed_search.rs`, `feed_builder.rs`) |
| `/project/members/<id>/` | A project's members and watchers, with its profile menu (`project_profile.rs`) |
| `/D<id>`, `/D<id>?id=<diff>`, `/D<id>?vs=<diff>[&id=<diff>]`, `/D<id>/new/` | A revision, its latest or an older diff, or two diffs compared (the history's radios, the diff detail's tabs, the files of both diffs and those hidden as unchanged, `revision_view/versus.rs`; the changesets of a comparison are Rust's Ajax answers, with their inline comments); its changes since the viewer's last action ("New Changes Shown", or all of them with the notice saying why: "No Actions", "No Recent Updates"), for every viewer (the author's and reviewers' actions included): the paths panel, header, curtain, details, timeline (with inline comments moved from older diffs, and code blocks and navigation sequences as PHP's markup cache holds them), revision contents and comment form, in Git repositories too; the changesets load later from `/differential/changeset/` (`revision_view/`) |
| `/settings/user/<user>/`, `/settings/user/<user>/page/<panel>/` | The viewer's own settings: the forms of Date and Time, Language, Diff and Display Preferences, External Editor, Email Delivery and Format, Email Preferences, and the lists of email addresses, authentication factors (when there are none), Conduit API tokens and sessions (`settings/phabricator.rs`) |
| `/notification/`, `/notification/query/<key>/` | The viewer's notifications and their builtin queries (`all`, `unread`), with the feed builder's titles (`notification_search.rs`, `notification_panel.rs`) |
| `/notification/clear/` | "Mark All Read"'s dialog, as a page (`notification_panel.rs`) |
| `/help/documentation/<application>/` | An application's help articles (`system/help.rs`) |
| `/readonly/<reason>/` | Why the install is read-only, as the dialog's page (`system/readonly.rs`) |
| `/differential/diff/<id>/` | A diff without a revision: the properties box with the "Attach To" form, the table of contents and the changesets' placeholders (`diff_page.rs`, with the revision page's `revision_view/contents.rs`) |
| `/differential/revision/paths/<id>/`, `/differential/revision/inlines/<id>/`, `/differential/revision/closedetails/<xact>/` | A revision's affected path index, its inline comments and why a commit closed it (`revision_pages.rs`) |
| `/flag/`, `/flag/query/all/`, `/flag/view/<view>/` | The viewer's flags, of revisions (`flag_search.rs`) |
| `/file/`, `/file/query/<key>/` | The file list and its builtin queries (`authored`, `all`; `files/search.rs`) |
| `/herald/`, `/herald/query/<key>/` | Herald's rule list and its builtin queries (`authored`, `active`, `all`; `herald/search.rs`) |
| `/diffusion/`, `/diffusion/query/<key>/` | The repository list and its builtin queries (`active`, `all`), with the builtin form's crumb for viewers who can create repositories (`diffusion/search.rs`), with Spaces too |
| `/search/query/<key>/` | The results of fulltext searches: the builtin queries (`all`, `open`) and saved queries of the fulltext engine, ranked as PHP's Ferret engine ranks them, filtered by the viewer's handles, with the "Searched For" tags, the matches in bold and the offset pager (`system/fulltext.rs`, `phab_app_search::{compiler, fulltext}`) |
| `/H<id>` | A Herald rule of revisions: its details, its conditions and actions with PHP's handle lists, its curtain and its timeline (`herald/rule_page.rs`, `page_handles.rs`, `object_curtain.rs`, `phui/timeline.rs`) |
| `/source/<x>/`, `/diffusion/<x>/`, `/source/<x>/repository/<branch>/` | A Git repository's home: the listing of the branch's root, its README and the branch menu, or why there is nothing to browse ("No Default Branch", "No Such Branch", "Empty Repository"; `diffusion/home_page.rs`) |
| `/source/<x>/history/<branch>/` | The history of a Git branch: the commit graph and the commits with their Fuel menus and authors (`diffusion/history_page.rs`, `phui/fuel.rs`) |
| `/source/<x>/browse/<branch>/[<path>/]` | A directory of a Git repository: the browse table, the recent open revisions touching it and its README (`diffusion/browse_page.rs`) |
| `/R<id>:<hash>`, `/r<CALLSIGN><hash>`, `/diffusion/<x>/commit/<hash>/` | An imported Git commit without audits: its curtain, description, details, timeline, merged changes, table of contents, changesets (which load later, from `diff/`) and the comment form with the audit actions (`diffusion/commit_page.rs`, with the revision page's table of contents, changeset list and formation) |
| `/source/<x>/branches/`, `/source/<x>/tags/` | A Git repository's branches and tags, with the authors of the tags' imported commits (`diffusion/refs_page.rs`, `diffusion/phabricator.rs`) |
| `/differential/revision/edit/<id>/` | A revision's edit form: "Configure Form", the edit engine's text, tokenizer, remarkup and policy controls (`revision_edit_page.rs`, `policy_control.rs`, `phui/form.rs`); the create form's "Diff Required" dialog (`/differential/revision/edit/`) and the attach route's "Diff Already Attached" |
| `/differential/diff/create/`, `/differential/revision/update/<id>/`, `/differential/revision/attach/<diff>/to/<id>/`, `/differential/diff/<id>/changesets/` | The authors' pages: the form creating a diff or updating a revision with one (`diff_create.rs`), the edit form updating a revision with a diff ("Update Revision", `revision_edit_page.rs`) and a diff's changesets, the search page of `DifferentialChangesetSearchEngine` (`diff_page.rs`) |
| `/differential/changeset/?ref=<id>` | A changeset alone, the parser's rendering in the changeset list, as the Ajax answer renders it: with its inline comments, lint messages and coverage, from PHP's parse cache or parsed as PHP does, side by side or in the unified renderer the viewer picked (`changeset_view.rs`, `changeset_ajax.rs`, `revision_view/contents.rs`) |
| `/differential/changeset/?ref=<id>/<vs>` (Ajax) | The changesets of a comparison of two diffs (and of a file against its own old version, `vs` of `-1`), with their "show more" ranges: parsed and highlighted with Pygments on every request as PHP does (`changeset_parse.rs`, `phab_remarkup::syntax`) |
| `/differential/changeset/?ref=<id>[/<vs>]` (Ajax, with inline comments) | The inline comments of a changeset or of both sides of a comparison: published ones, the viewer's drafts, done states, replies, collapsed comments and ghosts from other diffs (`PhabricatorInlineCommentAdjustmentEngine`), their suggestions as diffs (`newSuggestionView()`), and the build's lint messages as synthetic comments, side by side or in the unified renderer; the build's test coverage, the property changes (file modes, MIME types, sizes) and the engines which can diff JSON documents; changesets without a parse cache PHP would use are parsed as PHP does (`changeset_inlines.rs`, `changeset_ajax.rs`); notebooks as the Jupyter engine's blocks, without inline comments (`jupyter.rs`, `phab_diff::blocks`) |
| `/differential/revision/edit/<id>/comment/` (Ajax, `__preview__`) | The comment form's preview as the viewer types: the versioned draft saved, and the transactions the post would save drawn as timeline events, "PREVIEW" for their date (`web_edit.rs`, `revision_view/timeline.rs`'s `preview()`, from the editor run in a rolled-back database transaction, `edit::preview()`) |
| `/transactions/remarkuppreview/`, `/differential/preview/` (Ajax) | The remarkup controls' previews of PHP's pages, from PHP's markup cache or rendered as PHP renders what it hasn't cached (`preview.rs`) |
| `/transactions/showolder/<revision PHID>/` (Ajax) | The older events of a revision's timeline, with the page's view data (`timeline_ajax.rs`, `revision_view/timeline.rs`) |
| `/file/thread/<PHID>/` (Ajax) | The lightbox's comment panel of files without comments, with the viewer's draft (`files/lightbox.rs`) |
| `/diffusion/inline/edit/<PHID>/` (Ajax) | The inline comment editor of PHP's commit pages: the editor of a new or edited draft, the saved comment, and the operations which answer nothing (`diffusion/inline_edit.rs`) |
| `/diffusion/edit/<id>/[page/basics/]` | The Basics page of the repository edit form: name, callsign, short name and description, saved by the Rust editor (`diffusion/repository_form.rs`) |
| `/dashboard/install/<id>/<workflow>/[<mode>/]` (posts) | Installing a dashboard on the home menu, the favorites, a project or a portal: the new menu item, as PHP saves it (`dashboards/install.rs`); the dialogs are PHP's |
| `/transactions/editengine/projects.project/subtype/<key>/` | The subtype of a project form: the dialog and its post (`edit_engines/forms.rs`) |
| `/conduit/token/`, `/conduit/login/` | The pages of `arc install-certificate`: a new certificate token or `cli-` API token saved on every request, as PHP does, once high security lets the viewer through (`system/conduit_tokens.rs`) |
| `/people/{approve,rename,welcome,delete,editprofile,picture}/<id>/` | The administrators' user actions and their mail (`people_admin.rs`, through the user editor and `phab-auth/src/mail.rs`): approving, renaming, a welcome mail with its one-time login link, the deletion dialog; the profile form's posts (real name, title, icon, blurb) and choosing the default profile picture |
| `/auth/token/revoke/<id\|all>/`, `/auth/unlink/<id>/` | Revoking the viewer's temporary tokens and unlinking or deleting their external accounts, check for check with PHP (`settings/auth_actions.rs`) |
| `/login/refresh/` (Ajax) | A fresh CSRF token for PHP's pages (`system/status.rs`; `/status/` is there too, not routed) |
| `/herald/transcript/`, `/herald/transcript/query/all/` | Herald's transcripts, with the search form and the pager's next pages (`herald/search.rs`) |
| `/herald/transcript/<id>/[fields/\|xactions/\|profile/]` | A transcript of a revision in every view: the rules with their conditions and the actions' effects, the field values, the transactions with their titles, and the profile; the transcripts whose details were garbage collected (`herald/transcript.rs`) |
| `/project/edit/<id>/` | A project's edit form: the edit engine's name, description, icon set, color, hashtags and policy controls (`project_edit_page.rs`, `phui/form.rs`) |
| `/project/{watch,unwatch,silence,archive,lock,warning}/<id>/`, `/project/update/<id>/{join,leave}/`, `/project/members/<id>/add/`, `/project/{members,watchers}/<id>/remove/` | The dialogs of the project controllers, as pages (`project_edit_page.rs`, `phui/views.rs`'s `Dialog`) |
| `/project/manage/<id>/`, `/project/view/<id>/`, `/tag/<slug>/` | A project's "Manage" page, which the project's view shows without a default menu item, for projects whose timeline shows their creation only (`project_manage_page.rs`) |
| `/subscriptions/list/<phid>/`, `/subscriptions/transaction/{add,rem}/<xact>/` | A revision's subscribers dialog, and the subscribers a transaction added or removed, as pages (`subscriptions.rs`) |
| `/search/handle/<phid>/` | The handle dialog of a user, a project or a revision, as a page (`system/search.rs`) |
| `/search/rel/revision.has-{parent,child}/<phid>/` | The stack dialogs, as pages: PHP's object selector with the related revisions' handles (`relationships.rs`) |
| `/flag/edit/<phid>/` | The flag dialog of an object, as a page (`flags.rs`, `phui/form.rs`'s radio buttons and text area) |
| `/transactions/detail/<phid>/` | The change details of a revision's summary or test plan edit: the old and new texts and their prose diff (`transactions.rs`, `phab_diff::prose`) |
| `/policy/explain/PHID-{APPS,DREV}-…/<capability>/` | The policy details of an application or a revision, as a page: the repository a revision's viewers must see, its special rules and the object policy, with a custom policy's rules (`system/policy.rs`) |
| `/transactions/{edit,remove,raw,history}/<phid>/`, `/transactions/{old,new}/<phid>/` | The dialogs of a revision comment, as pages: editing and removing it, its raw text and its versions (the revision timeline's events, `revision_view::timeline::comment_history()`), and the custom policy a policy transaction set (`transactions.rs`, `system::policy::RulesView`) |
| `/B<id>` | A buildable: its properties, lint messages, unit test results and builds, without transactions (`harbormaster/phabricator.rs`) |
| `/harbormaster/lint/<id>/`, `/harbormaster/unit/<id>/`, `/harbormaster/unit/view/<id>/` | A buildable's lint messages and unit test results, and one result (`harbormaster/phabricator.rs`) |
| `/harbormaster/build/<id>/[<run>/]` | A build and its runs: the targets with their tabs and logs, without transactions (`harbormaster/phabricator.rs`) |
| `/harbormaster/plan/<id>/`, `/harbormaster/step/view/<id>/`, `/harbormaster/log/view/<id>/` | A build plan (its steps, behaviors, recent builds and creation) an HTTP request build step with its timeline, and a build log's page, whose lines load later (`harbormaster/phabricator.rs`) |
| `/harbormaster/`, `/harbormaster/query/<key>/`, `/harbormaster/build/[query/<key>/]`, `/harbormaster/plan/[query/<key>/]` | Harbormaster's lists of buildables, builds and build plans and their builtin queries (`harbormaster/list_pages.rs`) |
| `/feed/<key>/` | A story alone (`feed_search.rs`, `feed_builder.rs`) |
| `/people/revisions/<id>/` | A user's recent revisions, with the profile's header and menu (`people_profile.rs`, `revision_list.rs`) |
| `/F<id>`, `/file/view/<id>/` | A file: the document engine's first view (image, audio, video, none, or text in the source engine, highlighted with Pygments, `phui/source.rs`) with its "View Options", the "File Metadata" tabs, the curtain, the timeline and the comment form (`files/page.rs`, `phui/comment.rs`, which the revision page's form uses too); notebooks render later, from the Jupyter engine's answer (`/file/document/jupyter/<phid>/`, `jupyter.rs`) |
| `/diffusion/identity/`, `/diffusion/identity/query/all/` | Diffusion's identities (`diffusion/identity_search.rs`) |
| `/herald/webhook/`, `/herald/webhook/query/<key>/` | Herald's webhooks (`active`, `all`; `herald/webhook_search.rs`), with the builtin form's crumb for viewers who can create them |
| `/herald/test/` | Herald's test console, its first form (`herald/test_console.rs`) |
| `/file/iconset/<key>/select/`, `/file/ui/curtain/list/<phid>/` | The icon picker and "Referenced Files", as pages (`files/iconset.rs`, `files/curtain.rs`) |
| `/dashboard/`, `/dashboard/query/<key>/`, `/dashboard/panel/[query/<key>/]`, `/portal/[query/<key>/]`, `/dashboard/console/` | The lists of dashboards, panels and portals and their builtin queries, and the dashboard console (`dashboards/phabricator.rs`) |
| `/herald/new/`, `/herald/create/` | Herald's rule creation menus (content types, rule types) and the object form of object rules (`herald/create.rs`) |
| `/file/transforms/<id>/`, `/file/document/<engine>/<phid>/` | A file's transforms, and the standalone page of the `hexdump`, `image` and `void` document engines and of their errors (`files/transforms.rs`, `files/document.rs`) |
| `/spaces/[query/<key>/]`, `/daemon/bulk/[query/<key>/]` | The lists of spaces and bulk jobs while the viewer sees none: the new user view of spaces, empty lists (`system/search_lists.rs`) |
| `/W<id>`, `/dashboard/view/<id>/`, `/dashboard/panel/render/<id>/` | A panel, a dashboard (in arrange mode for its editors, with "Manage Panel" menus) and a panel alone or as the Ajax answer of an asynchronous panel: the panel rendering engine (`dashboards/phui_panels.rs`: text panels with revisions' object tags and the code and navigation sequences PHP cached, tab panels and their navbars, query panels' placeholders and the results of the active revisions, the people and the repositories), the "Used By" tables, curtains and timelines (`dashboards/phui_pages.rs`) |
| `/portal/view/<id>/[view/<item>/]`, `/home/menu/view/<item>/`, `/project/<id>/item/view/<item>/`, `/favorites/[menu/view/<item>/]` | The pages of profile menus' dashboard items, and "No Content" for items the viewer can't see (`profile_menu/phabricator.rs`) |
| `/diffusion/commit/`, `/diffusion/commit/query/<key>/` | Diffusion's commit lists, with the audit buckets of "Active Audits" (`diffusion/commit_list.rs`) |
| `/source/<x>/clone/`, `/source/<x>/compare/` | "Clone Repository" with the URIs to clone from, "Compare Against" as pages (`diffusion/dialogs.rs`), and the comparisons of two refs: the commit graph or "Up To Date" (`diffusion/history_page.rs`) |
| `/applications/[query/<key>/]`, `/conduit/[query/<key>/]` | The lists of applications (the launcher by group) and of Conduit methods (`system/phabricator_lists.rs`) |
| `/diffusion/lint/` | The viewer's lint codes, with the owner filter (`diffusion/global.rs`) |
| `/source/<x>/manage/<panel>/` | A repository's management panels which are property lists: Policies, Storage, Limits, Branches, Staging Area and Symbols (`diffusion/manage.rs`), with Spaces too ("Visible To" names the repository's space) |
| `/typeahead/help/<class>/` | A typeahead's function help, the `PHUIRemarkupView` of PHP's markup cache in a `PHUIDocumentView` (`system/typeahead_help.rs`, `remarkup::render_phui_views()`) |
| `/people/commits/<id>/`, `/people/manage/<id>/` | A user's recent commits (`DiffusionCommitGraphView`, `diffusion::commit_list::UserCommitGraph`) and "Manage" page (the curtain, "Details", the empty timeline), with the profile's header and menu (`people_profile.rs`) |
| `/project/subprojects/<id>/` | A project's subprojects and milestones, while it has none (`project_manage_page.rs`) |
| `/diffusion/identity/view/<id>/` | A Diffusion identity: its assignments, curtain and empty timeline (`diffusion/identity.rs`) |
| `/source/<x>/refs/<ref>/` | How a ref resolves, from the caches and the working copy (`diffusion/ref_table.rs`) |

Error pages: on the routes Rust serves, PHP's 404 page (`Aphront404Response`),
the 403 of the pages for administrators (`Aphront403Response`) and the policy
exceptions ("You Shall Not Pass", `PhabricatorPolicyRequestExceptionHandler`:
the capability, the policy's explanation and the object's special rules, in
the dialog of the controller's application) render in Rust
(`error_pages.rs`). Handlers answer `PageError::NotFound`,
`PageError::Forbidden` or `PageError::Rejected` (built by
`error_pages::view_rejection()`, `edit_rejection()` and
`application_rejection()`), and the `error_pages::render` middleware draws
the page with the viewer's chrome, from the service state the server puts in
the requests' extensions; custom policies come with their rules, as
`rejectObject()` lists them for viewers who see the object. With Spaces, a
project or repository in a space the viewer can't see gets the rejection
alone, titled with its unknown handle (`view_rejection_in_space()`); an
application the viewer can't see gets "Restricted Application"
(`application_view_rejection()`, `WebUser::require_application_or_reject()`);
a revision hidden by its repository is rejected with its own policy, a diff
with its repository's, as PHP's queries reject them. Ajax, Quicksand and
form requests and developer mode go to PHP. In the modern style the same
errors show the Rust 404 and "Access Denied" (403) pages.

One-off remarkup (`PHUIRemarkupView`: revisions' summaries and test plans,
project descriptions, repository and build step descriptions, unit test
details, the typeahead's help; and dashboards' text panels) shows the code
blocks and the navigation sequences PHP's markup cache holds under the
one-off's key (`remarkup(<digest>, <digest>)@…`, or `<digest>:oneoff@…`):
text with navigation sequences PHP hasn't cached yet goes to PHP.

They are PHP's page byte for byte, CSRF tokens and the brand aside, for every
viewer the chrome draws (`phui/page.rs`): administrators (the open setup
issues their menu counts are the ones PHP's checks last wrote to the
general cache, `phabricator.setup.issue-keys`, which PHP reads back on
every request while it has open issues; a configuration change newer than
that write, or no write, goes to PHP, until PHP's next request runs the
checks again), unverified addresses, read-only mode (`cluster.read-only`),
custom logos, favicons, monospaced fonts and footers, and notification
counts PHP hasn't cached (counted as PHP counts them). Favicons and profile
images PHP hasn't cached yet, and read-only installs with cluster databases
go to PHP. Every other page is modern-only: in the Phabricator style it is
PHP's.

Pages ported so far (modern style):

| Route | Page |
|---|---|
| `/`, `/differential/`, `/differential/query/<key>/` | Review queue, with Mozilla's buckets (`?bucket=`), and the builtin revision queries |
| `/D<id>` | Revision: header, reviewers, bug, stack, secure revision warnings, Mozilla's AI change box, build status, Lint and Unit fields, unit test results, lint/unit/draft warnings, summary, test plan, timeline, the local commits of the diff shown, active diff with its inline comments |
| `/differential/revision/{inlines,paths}/<id>/`, `/differential/revision/closedetails/<phid>/` | A revision's inline comments, its affected path index, and why a commit closed it |
| `/p/<user>/` | Profile, with the user's recent activity |
| `/tag/<slug>/`, `/project/view/<id>/`, `/project/profile/<id>/` | Project |
| `/feed/` | Feed |
| `/B<id>` | Buildable: properties, lint messages, unit test results, builds and their targets, timeline |
| `/harbormaster/build/<id>/`, `/harbormaster/build/<id>/<run>/` | Build: runs, targets with their artifacts, messages and logs, timeline |
| `/harbormaster/plan/<id>/` | Build plan: steps, behaviors, Herald rules, recent builds, timeline |
| `/harbormaster/`, `/harbormaster/plan/` | The default lists of buildables and of active plans |
| `/harbormaster/lint/<id>/`, `/harbormaster/unit/<id>/`, `/harbormaster/unit/view/<id>/` | All the lint messages and unit test results of a buildable, and one test result |
| `/portal/view/<id>/`, `/project/<id>/item/`, `/home/menu/`, `/favorites/menu/` | Profile menus: an item's page (`view/<item>/`), the edit modes (`configure/`) and the items of a mode (`configure/{global,custom}/`) |
| `/settings/user/<user>/page/<panel>/` | Own settings: Date and Time, Language, Diff and Display Preferences, Email Delivery, Format and Preferences (saved in Rust, as PHP's editor writes them), and the lists of email addresses, MFA factors, Conduit API tokens and sessions |
| `/subscriptions/mute/<phid>/` | Muting and unmuting a revision (`mute.rs`, through the revision editor) |
| `/policy/edit/{object,type,template}/<...>/` | The custom policy dialog (`policy_edit.rs`): the rules as JSON, as PHP's rule editor posts them; saving answers the new `PHID-PLCY` as PHP's dialog does, and the revision form, `differential.createrawdiff` and the space forms take such policies |
| `/spaces/create/` | Creating a space, the default one first (`system/spaces_edit.rs`) |
| `/search/order/<engine>/`, `/search/delete/key/<key>/<engine>/` | The order of saved and builtin queries, and disabling a builtin query, from the engines' one list of builtin queries (`search_engines.rs`) |

Stories, transactions and parts of a page that aren't ported are left out
with a link to the old interface.

A few things on the Rust pages are Fabrique-only: PHP doesn't show them,
and they only read what PHP writes. The revision page says which tool and
working copy submitted the diff shown ("Submitted with moz-phab, from a
Jujutsu working copy", from the diff's `creationMethod`); see
[`RUST_PORT_JJ.md`](../RUST_PORT_JJ.md).

Pages share the session cookie with PHP, and their CSRF tokens are the ones
PHP makes and accepts (`phab_auth::csrf`), so forms and Conduit calls posted
to PHP from a Rust page work. Changes to objects still go through PHP: the
revision page's form posts to `/D<id>/action`, which sends the
comment and the action to PHP's `differential.revision.edit` as the user
(`phab_web::php`, `PHAB_PHP_URL`).

PHP keeps owning the schema: `bin/storage upgrade` is the only migration
tool. The tables and columns the Rust code uses are listed in
`crates/phab-db/src/schema.rs` and checked against
`resources/sql/quickstart.sql`.

## Checking parity with PHP

A method is moved in three steps:

1. **Shadow.** List it in `rust/nginx/rust-routes.conf` and in the service's
   `PHAB_SHADOW_METHODS`. The service forwards each call to PHP
   (`PHAB_PHP_URL`, with `X-Phab-Skip-Rust` so nginx sends it to PHP),
   returns PHP's answer, computes its own without writing anything and logs
   the differences. `GET /status` counts matching, differing and skipped
   calls per method.
2. **Replay.** `phab-replay <php-url> <rust-url> rust/parity/*.json` sends
   the calls of the scenario files to both stacks and reports differences;
   it exits with 1 if any.
3. **Serve.** Once shadow traffic shows no differences, remove the method
   from `PHAB_SHADOW_METHODS`: the Rust answer goes to clients.

`rust/scripts/test-nginx-routing.sh` checks the nginx side with stand-ins.
[`TESTING.md`](TESTING.md) describes the whole testing strategy and what
each ported component needs before it serves traffic.

## Layout

| Crate | Role |
|---|---|
| `crates/phab-core` | PHIDs, `PhabricatorHash` digests, configuration stack |
| `crates/phab-db` | MySQL access, edges, PHP `serialize()` codec, schema contract, test databases |
| `crates/phab-policy` | Port of `PhabricatorPolicyFilter` (security boundary) |
| `crates/phab-auth` | Conduit API tokens, session cookies and CSRF tokens |
| `crates/phab-conduit` | Conduit request decoding, dispatch and response envelope |
| `crates/phab-parity` | Compares PHP and Rust answers |
| `crates/phab-remarkup` | Remarkup engine, checked against PHP's corpus and a PHP oracle |
| `crates/phab-web` | Web viewer, page shell, static files and the opt-in switch |
| `crates/phab-diff` | Differential diffs, changesets and hunks: storage, line alignment, intraline changes |
| `crates/apps/conduit` | `conduit.ping` |
| `crates/apps/people` | `user.whoami`, `bugzilla.account.search`, `bmoexternalaccount.search` |
| `crates/apps/differential` | Revisions, their details, transactions and comments, feed titles, review queue buckets |
| `crates/apps/feed` | `feed.query`, `feed.query_id`, `feed.for_email.*`, and the feed stories and notifications with their titles and handles |
| `crates/apps/project` | Projects: loading by PHID or hashtag, and their policy |
| `bins/phab-server` | The axum HTTP service |
| `bins/phab-replay` | Replays scenario files against both stacks |
| `bins/phab-worker` | The task classes ported (`src/handlers/`), next to PHP's taskmasters: publish, feed, mail, search, Harbormaster, Git import, and closing a revision with the commit which lands it (`update_after_commit.rs`: the commit's diff from `crates/apps/diffusion/src/extraction.rs`, the editor's close from `crates/apps/differential/src/edit/close_by_commit.rs`); the pull and trigger daemons |

## Development

```sh
cd rust
cargo test                       # unit tests; database tests are skipped
eval "$(scripts/test-mysql.sh)"  # starts MySQL 5.7 in Docker
cargo test                       # now also runs the database tests
cargo +nightly fmt               # rustfmt.toml needs nightly rustfmt
cargo clippy --all-targets --all-features -- -D warnings
```

Run the whole stack with the Rust service:

```sh
docker compose -f docker-compose.yml -f rust/docker-compose.rust.yml up
```

`scripts/seed-dev-stack.sh` resets the development database to the demo
(`docker/phabricator/demo.sql.gz`, which has the `admin` user) and adds users,
projects and revisions in every review state, printing a `phsid` cookie per
user. With the cookie set, open `http://phabricator.test/rust-ui/on`
through the proxy on `localhost:1090`.

The `fake-bmo` service answers at `http://bmo.test`, the stack's
`bugzilla.url`, the bug checks of revisions' Bugzilla bug IDs with fixed
answers (`docker/fake-bmo/server.py` lists them), and
`scripts/seed-dev-bmo.sql` gives alice and bob BMO accounts, so their bug
IDs pass as they would against BMO.

To use the stack from other machines, `rust/docker-compose.tailscale.yml`
puts it on a tailnet (its header says how to log the node in), and
`./bin/auth recover <user> --force-full-session`, run in the PHP container,
prints a one-time login link: BMO login isn't set up on the stack.
`rust/scripts/browser-check.mjs` checks the revision page's scripts in
headless Firefox.

The service reads the same configuration as PHP: `PHAB_CONFIG_DIR`
(default `/app/phabricator/conf/local`) for `local.json`, then the
`config_entry` table. `PHAB_LISTEN` sets the address (default
`0.0.0.0:8080`), `SENTRY_DSN` enables error reporting, `RUST_LOG` the log
level, `PHAB_DIFF_COMMAND` the `diff` used to realign changesets (the
image uses `busybox diff`, like PHP's), `PHAB_PYGMENTS_COMMAND` the
`pygmentize` that highlights code as PHP's `PhutilPygmentsSyntaxHighlighter`
does (`phab_remarkup::syntax`; the image installs PHP's version, 2.19.2) and `PHAB_PHP_URL` where PHP answers,
for shadow mode and the forms of the Rust pages. `PHAB_SEARCHFOX_TREES`
maps repositories, by short name or callsign, to Searchfox trees
(`mozilla-central=mozilla-central`): their files link to Searchfox, which
Mozilla uses instead of Diffusion. `PHAB_CELERITY_MAP` is PHP's map of
static resources, which the Ajax answers of PHP's pages list (default:
`resources/celerity/map.php` of the tree `PHAB_CONFIG_DIR` is in). `GET
/status` reports the database state and the ported methods.
