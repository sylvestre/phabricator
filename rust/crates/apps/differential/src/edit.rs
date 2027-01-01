//! `differential.revision.edit` (`DifferentialRevisionEditEngine` through
//! `PhabricatorEditEngine::buildConduitResponse()`): the transaction
//! editor.
//!
//! An edit is planned first: every read, check and Herald evaluation, and
//! the state the publish worker gets. Anything not ported is
//! [`MethodError::Unsupported`] at that point, before anything is written.
//! Then one MySQL transaction writes the rows PHP's editor would, and
//! queues PHP's `PhabricatorApplicationTransactionPublishWorker`, so mail,
//! feed stories and search indexing still come from PHP.
//!
//! Ported, on an existing revision the actor can see: a `comment`, whose
//! remarkup may mention users and reference revisions, commits
//! ([`commits`]) or files; one review or author action as the defaults, a
//! new `title`, `summary` or `testPlan`, or a reviewer edit
//! ([`reviewers`]); or a comment and one of those. With the review status
//! change they cause, when Herald's rules are ones
//! [`phab_app_herald::engine`] evaluates. A comment subscribes its author
//! when nothing else does (`applyImplicitCC()`), and so does the edit
//! form's empty comment, which then has no effect. A new diff ([`update`]),
//! alone or with a comment, a new title, summary, test plan, subscribers
//! or tags. Inline comments ([`inlines`]): the `inline` transactions, and
//! the actor's drafts the comment form publishes ([`apply_with_drafts()`]),
//! with any of these, and the "Done" states marked in a draft which the
//! first comment, inline comment or update publishes ([`inline_state`]),
//! merged with Mozilla's `inline.done` states of published inline comments.
//! "Close Revision" (`close`, which `differential.close` applies too).
//! "Commandeer Revision", which swaps the old author in as a reviewer and
//! the actor out (`newSwapReviewersTransaction()`), alone or with a new
//! title or texts, and "Reopen Revision" where `differential.allow-reopen`
//! allows it. The
//! stored custom fields ([`custom_fields`]): Mozilla's Bugzilla bug ID and
//! uplift request, and the auditors. Mozilla's AI change request and
//! approval (`ai-change.request`, `ai-change.approve`, [`ai_change`]),
//! without a diff update. "Request Review" with new texts, custom fields
//! and a new diff (moz-phab's update of a revision which isn't under
//! review): both void reviews, each from the reviewers before the edit.
//! The author's request publishes a draft (`promotion.source`), which
//! broadcasts for the first time, as does a request of changes planned on
//! a revision which never broadcast. "Plan Changes" with a new diff,
//! after it (moz-phab's `--wip` update), and of drafts through the API
//! (PHI346).
//! Transactions without effect are
//! dropped, as the Conduit editor continues on no effect, so arc's
//! `differential.updaterevision` (the diff and every field of the message)
//! is ported when the fields with an effect are.
//!
//! The daemons' edits, by the omnipotent viewer acting as an application
//! or a user: the `harbormaster:buildable` transaction Harbormaster
//! publishes ([`publish_buildable()`]), and the close of a revision by the
//! commit which lands it ([`close_by_commit`], [`PlannedClose`]).
//!
//! Without `objectIdentifier`, a new revision (`core:create`): a diff, a
//! title, a summary and a test plan, reviewers, subscribers, tags, the
//! stored custom fields, then its parents (moz-phab's stacks) and "Plan
//! Changes" (moz-phab's `--wip`), whose texts have no remarkup effect (mentions, references, files and
//! dependencies of new revisions are left to PHP). New revisions are
//! drafts which don't broadcast, and this fork doesn't promote drafts in
//! the editor (moz-phab requests review): Herald's mail actions are
//! forbidden on drafts (`setForbiddenAction()`), and their rules don't
//! match. Mozilla's extensions add no editor effect on creation: their
//! event listeners only render pages, and the Bugzilla bug ID and uplift
//! fields only act on their own transactions.

mod ai_change;
mod bugzilla;
mod close_by_commit;
pub mod commit_revisions;
mod commits;
mod custom_fields;
pub mod cycles;
mod dependencies;
mod files;
mod herald_actions;
mod herald_fields;
pub(crate) use herald_fields::author_projects_of as herald_author_projects;
mod inline_state;
mod inlines;
mod lists;
pub mod mentions;
mod merge_checks;
mod monograms;
pub mod mute;
mod policies;
pub use policies::is_unknown_object_policy;
mod refusals;
mod reverts;
mod reviewers;
mod stack;
mod subscribers;
mod tags;
mod update;

pub use close_by_commit::{CommitClose, CommitUpdate, PlannedClose};

/// The tags a `projects.add`, `projects.remove` or `projects.set`
/// transaction (`kind`, with its list of project PHIDs `value`) removes
/// from and adds to an object tagged `current`, for the editors of other
/// applications: `None` without effect. Projects the actor can't see,
/// subprojects, milestones and projects with watchers are left to PHP, as
/// on revisions.
///
/// # Errors
///
/// [`MethodError::Unsupported`] for what is left to PHP, and database
/// errors.
pub async fn plan_object_tags(
    request: &ApiRequest<'_>,
    (kind, value): (&str, &Value),
    current: &[String],
) -> Result<Option<(Vec<String>, Vec<String>)>, MethodError> {
    let wanted = lists::parse(kind, value, &["PHID-PROJ-"])?;
    let new = lists::new_list(current, &wanted);
    let (added, removed) = (lists::minus(&new, current), lists::minus(current, &new));
    if added.is_empty() && removed.is_empty() {
        return Ok(None);
    }
    if !added.is_empty() {
        let refs: Vec<&str> = added.iter().map(String::as_str).collect();
        if !lists::all_valid(request, &refs).await? {
            return Err(MethodError::Unsupported("tags PHP refuses"));
        }
        tags::check_added(request, &added).await?;
    }
    Ok(Some((removed, added)))
}
pub use inlines::{decode_attributes, encode_attributes};
use phab_app_herald::engine::{self, Adapter, Applied, Evaluation, Rule, Subject};
use phab_conduit::{ApiRequest, Context, Method, MethodError, MethodFuture};
use phab_core::{Phid, PhidType, php, random};
use phab_db::{Database, edges, rows, worker};
pub use refusals::available_actions;
use serde_json::{Map, Value, json};

use crate::search::{self, Constraints, Order, Revisions};
use crate::storage::Revision;

/// The content source of a Conduit call (`PhabricatorConduitContentSource`).
const CONDUIT_SOURCE: &str = r#"{"source":"conduit","params":[]}"#;

/// The content source of a web request (`PhabricatorWebContentSource`).
const WEB_SOURCE: &str = r#"{"source":"web","params":[]}"#;

/// The content source of the daemons (`PhabricatorDaemonContentSource`).
const DAEMON_SOURCE: &str = r#"{"source":"daemon","params":[]}"#;

/// Where an edit comes from (`PhabricatorContentSource`): its transactions
/// and comments say so, Herald's "Content source" field and the `via` mail
/// stamp read it.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Source {
    /// `differential.revision.edit` (`PhabricatorConduitContentSource`).
    #[default]
    Conduit,
    /// A form of the web interface (`PhabricatorWebContentSource`).
    Web {
        /// The `remarkup.control` metadata the comment form gives its
        /// comment (`buildCommentResponse()`): the decoded
        /// `comment_metadata`, `null` without one.
        remarkup_control: Value,
        /// Whether the editor continues on no effect: the comment form's
        /// "continue" posts (`isContinueRequest()`), which its no-effect
        /// dialogs make.
        continues: bool,
    },
    /// A task of the daemons (`PhabricatorDaemonContentSource`), whose
    /// omnipotent actor acts as an application or a user.
    Daemon,
    /// PHP's edit form (`PhabricatorEditEngine::buildEditResponse()`): a
    /// web content source, an editor which continues on no effect
    /// (`setContinueOnNoEffect(true)`), and remarkup fields whose
    /// transactions carry the form's empty `remarkup.control` metadata
    /// (`PhabricatorRemarkupEditField::getMetadata()`).
    EditForm,
}

impl Source {
    /// The serialized content source of the rows.
    fn serialized(&self) -> &'static str {
        match self {
            Self::Conduit => CONDUIT_SOURCE,
            Self::Web { .. } | Self::EditForm => WEB_SOURCE,
            Self::Daemon => DAEMON_SOURCE,
        }
    }

    /// `getSourceTypeConstant()`.
    fn constant(&self) -> &'static str {
        match self {
            Self::Conduit => "conduit",
            Self::Web { .. } | Self::EditForm => "web",
            Self::Daemon => "daemon",
        }
    }

    /// Whether an edit of nothing with an effect is still saved, Herald
    /// run and published, as PHP's editor does when it continues on no
    /// effect (`setContinueOnNoEffect(true)`): Conduit's, the edit
    /// form's, the comment form's continue posts, and the daemons' (a
    /// commit closing a revision which has the commit already;
    /// Harbormaster publishes no status the revision has).
    fn saves_without_effect(&self) -> bool {
        matches!(
            self,
            Self::Conduit
                | Self::EditForm
                | Self::Daemon
                | Self::Web {
                    continues: true,
                    ..
                }
        )
    }

    /// Whether the editor drops what has no effect
    /// (`setContinueOnNoEffect(true)`) rather than raising an error: every
    /// one but the comment form's, unless it continues.
    fn continues_on_no_effect(&self) -> bool {
        !matches!(
            self,
            Self::Web {
                continues: false,
                ..
            }
        )
    }

    /// The files the comment form's metadata lists as dropped on the text
    /// area (`attachedFilePHIDs`), which the editor attaches when the
    /// texts reference them.
    fn attached_files(&self) -> Vec<String> {
        match self {
            Self::Web {
                remarkup_control, ..
            } => remarkup_control
                .get("attachedFilePHIDs")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The metadata the comment transaction starts with.
    fn comment_metadata(&self) -> Value {
        match self {
            Self::Conduit | Self::Daemon | Self::EditForm => json!({}),
            Self::Web {
                remarkup_control, ..
            } => json!({"remarkup.control": remarkup_control}),
        }
    }
}

/// `PhabricatorProjectObjectHasWatcherEdgeType`.
const PROJECT_HAS_WATCHER: i64 = 47;

/// `PhabricatorProjectProjectHasObjectEdgeType`.
const PROJECT_HAS_OBJECT: i64 = 42;

/// A transaction without effect, which the editor drops as it continues on
/// no effect (`setContinueOnNoEffect()`); an edit of nothing else is left
/// to PHP, which still saves and publishes the revision.
pub const NO_EFFECT: &str = "edits without effect";

/// The comment form's edit of an empty comment alone, which PHP's editor
/// refuses as without effect (`PhabricatorApplicationTransactionNoEffectException`):
/// the form explains it in its "Empty Comment" dialog.
pub const EMPTY_COMMENT: &str = "empty comments";

/// The comment form's edit of an empty comment alone which subscribes its
/// author (`applyImplicitCC()`, as for any comment): the comment has no
/// effect, the subscription has, and the form asks whether to apply it.
pub const EMPTY_COMMENT_SUBSCRIBES: &str = "empty comments which subscribe their author";

/// `getNoEffectDescription()` of the transactions the comment form may
/// find without effect.
const NO_EFFECT_REVIEWERS: &str =
    "Transaction (of type \"differential.revision.reviewers\") has no effect.";
const NO_EFFECT_SUBSCRIBERS: &str =
    "All users are already subscribed to this Differential Revision.";
const NO_EFFECT_EDGES: &str = "Edges already exist; transaction has no effect.";
/// `getNoEffectDescription()` of an empty comment.
pub const NO_EFFECT_COMMENT: &str = "You can not post an empty comment.";

/// `getNoEffectDescription()` of the transaction of a Conduit list edit
/// (`reviewers.add`, ...) the comment form makes.
pub fn list_no_effect_description(kind: &str) -> Option<&'static str> {
    match kind.split_once('.')?.0 {
        "reviewers" => Some(NO_EFFECT_REVIEWERS),
        "subscribers" => Some(NO_EFFECT_SUBSCRIBERS),
        "projects" => Some(NO_EFFECT_EDGES),
        _ => None,
    }
}

/// What `PhabricatorApplicationTransactionNoEffectException` says of an
/// edit of the comment form, which explains it in a dialog
/// (`PhabricatorApplicationTransactionNoEffectResponse`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoEffect {
    /// `getNoEffectDescription()` of the transactions without effect, in
    /// the editor's order.
    pub descriptions: Vec<&'static str>,
    /// Whether another transaction than the comment has an effect.
    pub any_effect: bool,
    /// Whether the edit has a comment with text.
    pub has_comment: bool,
}

/// `DifferentialHeraldStateReasons::REASON_DRAFT`.
const DRAFT_REASON: &str = "differential.draft";

/// The Herald adapter of revisions (`HeraldDifferentialRevisionAdapter`),
/// for the fields and actions Rust implements.
struct RevisionAdapter;

impl Adapter for RevisionAdapter {
    fn has_field(&self, key: &str) -> bool {
        herald_fields::FIELDS.contains(&key)
    }

    fn has_action(&self, action: &str) -> bool {
        matches!(
            action,
            "email.must-encrypt"
                | "email.other"
                | "nothing"
                | "projects.add"
                | "projects.remove"
                | "subscribers.add"
                | "subscribers.remove"
                | "differential.reviewers.add"
                | "differential.reviewers.blocking"
                | "subscribers.self.add"
                | "subscribers.self.remove"
                | "differential.reviewers.self.add"
                | "differential.reviewers.self.blocking"
                | "email.self"
                | "webhook"
                | "flag"
                | "unflag"
                | "reviewhelper.request"
                | "harbormaster.build"
        )
    }
}

/// `DifferentialHeraldStateReasons::REASON_UNCHANGED` and `REASON_LANDED`.
const UNCHANGED_REASON: &str = "differential.unchanged";
const LANDED_REASON: &str = "differential.landed";

/// The actions `buildHeraldAdapter()` forbids (`setForbiddenAction()`),
/// with why: drafts forbid the mailable state, which the email actions
/// and Review Helper's require, and edits which don't update the diff (or
/// update it with a commit's) the buildable state, which running build
/// plans requires.
fn forbidden_actions(
    should_broadcast: bool,
    diff_update: Option<bool>,
) -> Vec<(&'static str, &'static str)> {
    let mut forbidden = Vec::new();
    if !should_broadcast {
        for action in ["email.other", "email.self", "reviewhelper.request"] {
            forbidden.push((action, DRAFT_REASON));
        }
    }
    match diff_update {
        Some(true) => forbidden.push(("harbormaster.build", LANDED_REASON)),
        None => forbidden.push(("harbormaster.build", UNCHANGED_REASON)),
        Some(false) => {}
    }
    forbidden
}

/// `isEmptyComment()`.
fn is_empty_comment(text: &str) -> bool {
    text.trim_matches([' ', '\t', '\n', '\r', '\0', '\x0B'])
        .is_empty()
}

/// A review action: "Accept" or "Request Changes"
/// (`DifferentialRevisionReviewTransaction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Review {
    Accept,
    Reject,
    Resign,
}

impl Review {
    /// The reviewer status it sets.
    fn status(self) -> &'static str {
        match self {
            Self::Accept => "accepted",
            Self::Reject => "rejected",
            Self::Resign => "resigned",
        }
    }

    /// The transaction type.
    fn transaction_type(self) -> &'static str {
        match self {
            Self::Accept => "differential.revision.accept",
            Self::Reject => "differential.revision.reject",
            Self::Resign => "differential.revision.resign",
        }
    }
}

/// An action of the revision group which sets the revision's status:
/// the author's "Plan Changes", "Abandon", "Request Review" and
/// "Reclaim", and "Reopen".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AuthorAction {
    PlanChanges,
    Abandon,
    RequestReview,
    Reclaim,
    Reopen,
}

impl AuthorAction {
    /// The status it sets: "Reclaim" sets "needs-review" on revisions
    /// which broadcast, which are the only ones ported.
    fn status(self) -> &'static str {
        match self {
            Self::PlanChanges => "changes-planned",
            Self::Abandon => "abandoned",
            Self::RequestReview | Self::Reclaim | Self::Reopen => "needs-review",
        }
    }

    /// The transaction type.
    fn transaction_type(self) -> &'static str {
        match self {
            Self::PlanChanges => "differential.revision.plan",
            Self::Abandon => "differential.revision.abandon",
            Self::RequestReview => "differential.revision.request",
            Self::Reclaim => "differential.revision.reclaim",
            Self::Reopen => "differential.revision.reopen",
        }
    }
}

/// A remarkup field of revisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextField {
    Summary,
    TestPlan,
}

impl TextField {
    /// The column.
    fn column(self) -> &'static str {
        match self {
            Self::Summary => "summary",
            Self::TestPlan => "testPlan",
        }
    }

    /// The transaction type.
    fn transaction_type(self) -> &'static str {
        match self {
            Self::Summary => "differential.revision.summary",
            Self::TestPlan => "differential.revision.testplan",
        }
    }
}

/// What the `transactions` parameter asks for.
/// The actions of a request, whose order PHP keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Review(Review),
    Author(AuthorAction),
    Title,
    Text(TextField),
    Reviewers,
    Subscribers,
    Projects,
    Stack,
    Update,
    Close,
    Buildable,
    Custom(custom_fields::Field),
    /// Mozilla's `ai-change.request` or `ai-change.approve`.
    AiChange,
    /// `differential.revision.wrong`: a commit closed a revision which
    /// wasn't accepted.
    Wrong,
    /// `differential.builds.wrong`: a commit closed a revision with
    /// concerning builds.
    WrongBuilds,
    /// The "has commit" edge of a commit closing the revision.
    CommitEdge,
    /// The viewer's "muted by" edge (`PhabricatorSubscriptionsMuteController`).
    Mute,
    /// A new view or edit policy.
    Policy(policies::Kind),
    /// "Commandeer Revision".
    Commandeer,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Wanted {
    /// The actions, in the request's order: `sortTransactions()` only moves
    /// the comment last.
    order: Vec<Action>,
    /// A comment's text.
    comment: Option<String>,
    /// The reviews, for the reviewers the actor has authority over, once
    /// each.
    reviews: Vec<Review>,
    /// The actions of the revision group setting its status, once each.
    author_actions: Vec<AuthorAction>,
    /// "Close Revision".
    close: bool,
    /// "Commandeer Revision", or the author transaction.
    commandeer: bool,
    /// The author transaction's new author ("Foist Upon", the edit form's
    /// author), which commandeering's code plans: `commandeer` is set too.
    new_author: Option<String>,
    /// The buildable whose status Harbormaster publishes, and the status.
    buildable: Option<(String, Option<String>)>,
    /// The stored custom fields set.
    custom_fields: Vec<custom_fields::Wanted>,
    /// An `ai-change.request` or `ai-change.approve`, or a request then
    /// an approval, next to each other.
    ai_change: Vec<ai_change::Wanted>,
    /// A new title.
    title: Option<String>,
    /// The new summary or test plan, or both for a new revision.
    texts: Vec<(TextField, String)>,
    /// The diff to attach (`update`).
    update: Option<String>,
    /// Reviewers added, removed or set.
    reviewers: Option<reviewers::Wanted>,
    /// Subscribers added, removed or set.
    subscribers: Option<lists::Wanted>,
    /// Tags added, removed or set.
    projects: Option<lists::Wanted>,
    /// Parent or child revisions added, removed or set, with the edge type.
    stack: Option<(i64, lists::Wanted)>,
    /// Later Conduit transactions of the same edge type, which
    /// `combineTransactions()` merges into the first (moz-phab's
    /// `reorganise` sends `children.set` twice, or `children.remove` then
    /// `children.set`).
    stack_more: Vec<lists::Wanted>,
    /// The edge editor's exception for a parent or child which isn't a
    /// PHID (`checkEdgeList()`).
    stack_refused: Option<MethodError>,
    /// The `inline` transactions.
    inlines: Vec<inlines::Wanted>,
    /// How many inline comments come before the comment, for the order of
    /// their texts.
    comment_position: usize,
    /// The comment form's empty comment, which it only sends when nothing
    /// else is published.
    empty_comment: bool,
    /// The edit form's empty comment field (`update.comment`): a comment
    /// transaction without effect, which PHP drops, but only after it
    /// implied the actor's subscription (`applyImplicitCC()`).
    form_comment: bool,
    /// The texts of the inline comments the edit publishes, once planned.
    inline_texts: Vec<String>,
    /// The `inline.done` transactions.
    inline_done: Vec<inline_state::Done>,
    /// What PHP reads and refuses of the values of the transactions once
    /// the revision is loaded, in their order.
    value_checks: Vec<ValueCheck>,
    /// How many actions come before the first comment, inline comment,
    /// diff update (that one included) or `inline.done`, which the inline
    /// state follows.
    state_trigger: Option<usize>,
    /// Whether that first one is an `inline.done`.
    state_explicit_first: bool,
    /// Whether transactions without effect are dropped
    /// (`setContinueOnNoEffect()`), once planned.
    continues: bool,
    /// The list edits dropped as without effect, with their description.
    dropped: Vec<(Action, &'static str)>,
    /// Whether the edit comes from a web form, where drafts can't plan
    /// changes.
    from_web: bool,
    /// The status of a revision a commit closes which wasn't accepted
    /// (`differential.revision.wrong`).
    wrong: Option<String>,
    /// The concerning builds of a revision a commit closes
    /// (`differential.builds.wrong`).
    wrong_builds: Option<Value>,
    /// Whether the actor mutes the revision or unmutes it.
    mute: Option<bool>,
    /// The new view and edit policies.
    policies: Vec<(policies::Kind, String)>,
    /// Whether policies which take the capability away from the actor are
    /// planned all the same and marked, to say what PHP's validation error
    /// lists, without writing.
    reports_excluded: bool,
    /// Whether the Conduit call has no transaction: the editor, which
    /// continues on no effect, saves the revision all the same, once the
    /// actor passes `CAN_EDIT` (`applyCapabilityChecks()`).
    nothing: bool,
    /// The explicit `core:file` transaction of the curtain's attach and
    /// detach dialogs: a file and its mode. It needs no capability.
    file_change: Option<(String, String)>,
    /// The old and new texts of a comment edited or removed
    /// (`PhabricatorApplicationTransactionCommentEditor`), whose support
    /// transactions alone are applied (`getExpandedSupportTransactions()`):
    /// the implicit CC of the comment and the subscription of the users it
    /// mentions anew.
    support_comment: Option<(String, String)>,
}

/// A value of the `transactions` parameter which PHP reads or refuses in
/// `getConduitTransactions()`, once the revision is loaded: the first
/// exception, in the order of the transactions, is the answer.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ValueCheck {
    /// An `inline` transaction's reads and exception.
    Inline(inlines::Check),
    /// An `inline.done` transaction's comment, which must be published.
    Done(inline_state::Done),
    /// An exception before any read: of an `inline.done` value
    /// (`of_inline`), or of an AI change approval, raised whatever the
    /// source.
    Refused { error: MethodError, of_inline: bool },
}

/// [`lists::refuse_non_list()`], raised at once: unless an earlier
/// transaction's value is still to be read (`value_checks`), whose exception
/// PHP, reading the values in order, might raise first; then PHP answers.
fn refuse_non_list(
    wanted: &Wanted,
    kind: &str,
    value: &Value,
    typing: Option<bool>,
) -> Result<(), MethodError> {
    match lists::refuse_non_list(kind, value, typing) {
        Err(_) if !wanted.value_checks.is_empty() => Err(MethodError::Unsupported(
            "list values which aren't lists after values still to read",
        )),
        result => result,
    }
}

/// Raises the first exception of `checks` on `revision`. Those of the
/// inline comments are left to PHP unless the edit `explains` its refusals
/// (a Conduit call of the actor's own).
async fn check_values(
    request: &ApiRequest<'_>,
    revision: &Revision,
    checks: &[ValueCheck],
    explains: bool,
) -> Result<(), MethodError> {
    for check in checks {
        let (result, of_inline) = match check {
            ValueCheck::Inline(check) => (inlines::check(request, revision, check).await, true),
            ValueCheck::Done(done) => (
                inline_state::check_done(request, revision, done).await,
                true,
            ),
            ValueCheck::Refused { error, of_inline } => (Err(error.clone()), *of_inline),
        };
        match result {
            Ok(()) | Err(MethodError::Unsupported(_)) => result?,
            Err(_) if of_inline && !explains => {
                return Err(MethodError::Unsupported("inline comments PHP refuses"));
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// The ported transactions of the `transactions` parameter: a comment, a
/// review, or both. `is_new` when they create a revision; `drafts` when
/// the edit publishes the actor's draft inline comments, which make an
/// empty comment unnecessary.
fn wanted(
    request: &ApiRequest<'_>,
    (is_new, drafts): (bool, bool),
    source: &Source,
) -> Result<Wanted, MethodError> {
    let Some(Value::Array(transactions)) = request.value("transactions") else {
        return Err(MethodError::Unsupported("unusual transaction lists"));
    };
    if is_new && drafts {
        return Err(MethodError::Unsupported("creations not ported"));
    }
    let mut wanted = Wanted::default();
    // How Conduit's parameter types read the values (`strict` for JSON
    // parameters); the forms' values are left alone.
    let typing = matches!(source, Source::Conduit).then_some(request.strictly_typed);
    for transaction in transactions {
        match (
            transaction.get("type").and_then(Value::as_str),
            transaction.get("value"),
        ) {
            (Some("comment"), Some(Value::String(text)))
                if wanted.comment.is_none() && !wanted.empty_comment && !wanted.form_comment =>
            {
                if drafts && text.is_empty() {
                    wanted.empty_comment = true;
                    continue;
                }
                if *source == Source::EditForm && !is_new && text.is_empty() {
                    wanted.form_comment = true;
                    continue;
                }
                // The forms' comment of whitespace is saved as any comment
                // is.
                let from_form = matches!(source, Source::EditForm | Source::Web { .. });
                if (is_new || !from_form) && is_empty_comment(text) {
                    return Err(MethodError::Unsupported("empty comments"));
                }
                wanted.comment = Some(text.clone());
                wanted.comment_position = wanted.inlines.len();
                wanted.state_trigger.get_or_insert(wanted.order.len());
            }
            (Some(kind @ ("inline" | "inline.done")), Some(value)) if !drafts => {
                wanted_inline(&mut wanted, kind, value)?;
            }
            (Some(kind), Some(Value::Bool(true))) if wanted_action(&mut wanted, kind) => {}
            (Some("title"), Some(Value::String(title))) if wanted.title.is_none() => {
                wanted.title = Some(title.clone());
                wanted.order.push(Action::Title);
            }
            (Some(kind @ ("summary" | "testPlan")), Some(Value::String(text))) => {
                let field = if kind == "summary" {
                    TextField::Summary
                } else {
                    TextField::TestPlan
                };
                // One of each; an existing revision gets one with effect.
                if wanted.texts.iter().any(|(known, _)| *known == field) {
                    return Err(MethodError::Unsupported("transactions not ported"));
                }
                wanted.texts.push((field, text.clone()));
                wanted.order.push(Action::Text(field));
            }
            // `differential.revision.author`: a user's PHID, once, without
            // commandeering; other values are left to PHP.
            (Some("author"), Some(Value::String(phid)))
                if !wanted.commandeer && lists::is_phid_of(phid, &["PHID-USER-"]) =>
            {
                wanted.commandeer = true;
                wanted.new_author = Some(phid.clone());
                wanted.order.push(Action::Commandeer);
            }
            (Some("update"), Some(value)) if wanted.update.is_none() => {
                wanted.update = Some(update::parse(value)?);
                wanted.order.push(Action::Update);
                wanted.state_trigger.get_or_insert(wanted.order.len());
            }
            (Some(kind), Some(value)) => wanted_field(&mut wanted, (kind, value), typing)?,
            _ => return Err(MethodError::Unsupported("transactions not ported")),
        }
    }
    if wanted == Wanted::default() {
        if is_new || drafts || *source != Source::Conduit {
            return Err(MethodError::Unsupported("empty transaction lists"));
        }
        wanted.nothing = true;
    }
    // The edge editor refuses a value which isn't a PHID after the
    // validation (which a new revision needs), before the capability checks:
    // Rust answers it when the edge is the only transaction.
    if let Some(error) = wanted.stack_refused.take() {
        if is_new
            || wanted.order != [Action::Stack]
            || *source != Source::Conduit
            || !wanted.stack_more.is_empty()
        {
            return Err(MethodError::Unsupported("edge lists PHP refuses"));
        }
        return Err(error);
    }
    wanted.from_web = matches!(source, Source::Web { .. } | Source::EditForm);
    // The comment form's inline state follows its actions.
    if drafts {
        wanted.state_trigger = Some(wanted.order.len());
    }
    if is_new {
        check_creation(&wanted)?;
    }
    check_combination(&wanted)?;
    Ok(wanted)
}

/// A review, an author action, "Close" or "Commandeer" as the defaults
/// (`true`), once each: whether `kind` is one. Reviewing as a list of
/// reviewers is left to PHP.
fn wanted_action(wanted: &mut Wanted, kind: &str) -> bool {
    let review = match kind {
        "accept" => Some(Review::Accept),
        "reject" => Some(Review::Reject),
        "resign" => Some(Review::Resign),
        _ => None,
    };
    let author = match kind {
        "plan-changes" => Some(AuthorAction::PlanChanges),
        "abandon" => Some(AuthorAction::Abandon),
        "request-review" => Some(AuthorAction::RequestReview),
        "reclaim" => Some(AuthorAction::Reclaim),
        "reopen" => Some(AuthorAction::Reopen),
        _ => None,
    };
    let action = match (review, author, kind) {
        (Some(review), ..) if !wanted.reviews.contains(&review) => {
            wanted.reviews.push(review);
            Action::Review(review)
        }
        (_, Some(author), _) if !wanted.author_actions.contains(&author) => {
            wanted.author_actions.push(author);
            Action::Author(author)
        }
        (.., "close") if !wanted.close => {
            wanted.close = true;
            Action::Close
        }
        (.., "commandeer") if !wanted.commandeer => {
            wanted.commandeer = true;
            Action::Commandeer
        }
        _ => return false,
    };
    wanted.order.push(action);
    true
}

/// An `inline` or an `inline.done` transaction, either of which may
/// expand the inline state.
fn wanted_inline(wanted: &mut Wanted, kind: &str, value: &Value) -> Result<(), MethodError> {
    if kind == "inline" {
        let (check, parsed) = inlines::parse(value)?;
        wanted.value_checks.push(ValueCheck::Inline(check));
        wanted.inlines.extend(parsed);
        wanted.state_trigger.get_or_insert(wanted.order.len());
        return Ok(());
    }
    match inline_state::parse_done(value) {
        Ok(done) => {
            wanted.value_checks.push(ValueCheck::Done(done.clone()));
            wanted.inline_done.push(done);
        }
        Err(error) => wanted.value_checks.push(ValueCheck::Refused {
            error,
            of_inline: true,
        }),
    }
    if wanted.state_trigger.is_none() {
        wanted.state_trigger = Some(wanted.order.len());
        wanted.state_explicit_first = true;
    }
    Ok(())
}

/// The transactions of a new revision: a diff and a title, which PHP
/// requires, lists or texts, then its parents (moz-phab's stacks), then
/// "Plan Changes" (moz-phab's `--wip`), each written at its place.
/// Comments, other actions and other stack edits of new revisions are left
/// to PHP.
fn check_creation(wanted: &Wanted) -> Result<(), MethodError> {
    if wanted.update.is_none() || wanted.title.is_none() {
        // "You must specify an initial diff", "Revisions must have a title".
        return Err(MethodError::Unsupported("creations PHP refuses"));
    }
    let ported = |action: &Action| {
        matches!(
            action,
            Action::Update
                | Action::Title
                | Action::Text(_)
                | Action::Reviewers
                | Action::Subscribers
                | Action::Projects
                | Action::Policy(_)
                | Action::Custom(_)
        )
    };
    let parents = matches!(wanted.stack, Some((edges::REVISION_DEPENDS_ON_REVISION, _)));
    let order = match wanted.order.split_last() {
        Some((Action::Author(AuthorAction::PlanChanges), before)) => before,
        _ => &wanted.order[..],
    };
    let order = match order.split_last() {
        Some((Action::Stack, before)) if parents => before,
        _ => order,
    };
    // Inline comments "can not be added while creating a revision", nor
    // marked as done.
    if wanted.comment.is_some()
        || !wanted.stack_more.is_empty()
        || !wanted.inlines.is_empty()
        || !wanted.inline_done.is_empty()
        || !order.iter().all(ported)
    {
        return Err(MethodError::Unsupported("creations not ported"));
    }
    Ok(())
}

/// Several actions, but those whose combination isn't ported: stack edits
/// (written with the links) but the parents of a new revision, which
/// [`check_creation()`] puts last, and "Request Review" with more than
/// other actions, texts, custom fields and a new diff.
/// Several reviews and actions of the revision group, closing,
/// commandeering, reviewer edits and a new diff are validated against the
/// revision before the edit and applied in order
/// ([`plan_review_actions()`]).
fn check_combination(wanted: &Wanted) -> Result<(), MethodError> {
    if wanted.order.len() < 2 {
        return Ok(());
    }
    let has = |action| wanted.order.contains(&action);
    let authors = &wanted.author_actions;
    let requests_review = authors.contains(&AuthorAction::RequestReview);
    let with_request = |action: &Action| {
        matches!(
            action,
            Action::Author(_)
                | Action::Review(_)
                | Action::Title
                | Action::Text(_)
                | Action::Update
                | Action::Custom(_)
                | Action::Close
                | Action::Stack
        )
    };
    if requests_review && !wanted.order.iter().all(with_request) {
        return Err(MethodError::Unsupported("several actions"));
    }
    // Commandeering swaps the author and the actor among the reviewers,
    // with reviews, other revision actions, reviewer edits, a new title or
    // new texts, subscribers, tags, custom fields or muting: the swap's
    // values, like a reviewer edit's, are computed from the reviewers
    // before any action applies ([`plan_review_actions()`]), and a new
    // diff's void at its place.
    let with_commandeer = |action: &Action| {
        matches!(
            action,
            Action::Commandeer
                | Action::Update
                | Action::Stack
                | Action::Review(_)
                | Action::Author(_)
                | Action::Close
                | Action::Reviewers
                | Action::Title
                | Action::Text(_)
                | Action::Subscribers
                | Action::Projects
                | Action::Custom(_)
                | Action::Mute
        )
    };
    if has(Action::Commandeer) && !wanted.order.iter().all(with_commandeer) {
        return Err(MethodError::Unsupported("several actions"));
    }
    // `DifferentialAIChangeEditorExtension` refuses a request with a diff
    // update, which would lapse an approval too; closing and a buildable's
    // status set properties too.
    if has(Action::AiChange)
        && (has(Action::Update) || has(Action::Close) || has(Action::Buildable))
    {
        return Err(MethodError::Unsupported("several actions"));
    }
    // Closing is validated against the revision before the edit with the
    // other revision actions and sets the status in order, and a new diff
    // and "Request Review" each void reviews at their place, from the
    // reviewers before the edit (`adjustTransactionValues()`), with
    // reviews and reviewer edits ([`plan_review_actions()`]). A stack
    // edit's edge transaction applies at its place, its edges and the
    // linked revisions' inverse edits with the other links.
    Ok(())
}

/// A custom field, once each, an AI change transaction, or a list
/// transaction. `typing` is how Conduit's parameter types read the value.
fn wanted_field(
    wanted: &mut Wanted,
    (kind, value): (&str, &Value),
    typing: Option<bool>,
) -> Result<(), MethodError> {
    if let Some(policy) = policies::Kind::of_conduit_key(kind) {
        if wanted.order.contains(&Action::Policy(policy)) {
            return Err(MethodError::Unsupported("transactions not ported"));
        }
        wanted.policies.push((policy, policies::parse(value)?));
        wanted.order.push(Action::Policy(policy));
        return Ok(());
    }
    if matches!(kind, "ai-change.request" | "ai-change.approve") {
        // A request directly followed by an approval is Rust's; other
        // repeats are left to PHP.
        let follows_request = kind == "ai-change.approve"
            && matches!(wanted.ai_change.as_slice(), [ai_change::Wanted::Request(_)])
            && wanted.order.last() == Some(&Action::AiChange);
        if !wanted.ai_change.is_empty() && !follows_request {
            return Err(MethodError::Unsupported("transactions not ported"));
        }
        let parsed = ai_change::parse(kind, value, typing)?;
        if let ai_change::Wanted::Unreadable(error) = &parsed {
            wanted.value_checks.push(ValueCheck::Refused {
                error: error.clone(),
                of_inline: false,
            });
        }
        wanted.ai_change.push(parsed);
        if !follows_request {
            wanted.order.push(Action::AiChange);
        }
        return Ok(());
    }
    let Some(field) = custom_fields::Field::of_conduit_key(kind) else {
        return wanted_list(wanted, (kind, value), typing);
    };
    if wanted.order.contains(&Action::Custom(field)) {
        return Err(MethodError::Unsupported("transactions not ported"));
    }
    wanted
        .custom_fields
        .push(custom_fields::parse(field, value)?);
    wanted.order.push(Action::Custom(field));
    Ok(())
}

/// A list transaction (`reviewers.add`, `parents.set`, ...): one of each
/// list is ported.
fn wanted_list(
    wanted: &mut Wanted,
    (kind, value): (&str, &Value),
    typing: Option<bool>,
) -> Result<(), MethodError> {
    let unsupported = || MethodError::Unsupported("transactions not ported");
    let Some((list, operation @ ("add" | "remove" | "set" | "edit"))) = kind.split_once('.') else {
        return Err(unsupported());
    };
    // `.edit` is no Conduit type: only the web's reviewers say it.
    if operation == "edit" && (list != "reviewers" || typing.is_some()) {
        return Err(unsupported());
    }
    match list {
        // The web forms' one transaction which adds and removes.
        "reviewers" if wanted.reviewers.is_none() && operation == "edit" => {
            wanted.reviewers = Some(reviewers::parse_edit(value)?);
            wanted.order.push(Action::Reviewers);
        }
        "reviewers" if wanted.reviewers.is_none() => {
            wanted.reviewers = Some(reviewers::parse(kind, value)?);
            wanted.order.push(Action::Reviewers);
        }
        "subscribers" if wanted.subscribers.is_none() => {
            let types = &["PHID-USER-", "PHID-PROJ-"];
            refuse_non_list(wanted, kind, value, typing)?;
            wanted.subscribers = Some(lists::parse(kind, value, types)?);
            wanted.order.push(Action::Subscribers);
        }
        "projects" if wanted.projects.is_none() => {
            refuse_non_list(wanted, kind, value, typing)?;
            wanted.projects = Some(lists::parse(kind, value, &["PHID-PROJ-"])?);
            wanted.order.push(Action::Projects);
        }
        // A later transaction of the edge type of the first, which PHP
        // merges into it; a value the edge editor would refuse is left to
        // PHP (`checkEdgeList()` reads the merged lists).
        "parents" | "children"
            if typing.is_some()
                && wanted.stack_refused.is_none()
                && matches!(&wanted.stack, Some((edge_type, _)) if *edge_type == stack_edge_type(list)) =>
        {
            match stack::parse(kind, value, stack_edge_type(list), typing)? {
                stack::Parsed::List(list) => wanted.stack_more.push(list),
                stack::Parsed::NotPhids(_) => {
                    return Err(MethodError::Unsupported("edge lists PHP refuses"));
                }
            }
        }
        // The relationship dialog's commits: not a Conduit transaction
        // (`typing` is only known for Conduit calls).
        "parents" | "children" | "commits"
            if wanted.stack.is_none() && (list != "commits" || typing.is_none()) =>
        {
            let edge_type = stack_edge_type(list);
            let list = match stack::parse(kind, value, edge_type, typing)? {
                stack::Parsed::List(list) => list,
                stack::Parsed::NotPhids(error) => {
                    wanted.stack_refused = Some(error);
                    lists::Wanted {
                        operation: lists::Operation::of(kind),
                        phids: Vec::new(),
                    }
                }
            };
            wanted.stack = Some((edge_type, list));
            wanted.order.push(Action::Stack);
        }
        _ => return Err(unsupported()),
    }
    Ok(())
}

/// The edge type of the stack list `list`: `parents`, `children` or
/// the relationship dialog's `commits`.
fn stack_edge_type(list: &str) -> i64 {
    match list {
        "parents" => edges::REVISION_DEPENDS_ON_REVISION,
        "children" => edges::REVISION_DEPENDED_ON_BY_REVISION,
        _ => edges::REVISION_HAS_COMMIT,
    }
}

/// Whether the call creates a revision: it names none.
fn is_creation(request: &ApiRequest<'_>) -> Result<bool, MethodError> {
    match request.value("objectIdentifier") {
        None | Some(Value::Null) => Ok(true),
        // `if ($identifier)`: other falsy values create too.
        Some(value) if !php::is_truthy(value) => Err(MethodError::Unsupported(
            "creations and unusual identifiers",
        )),
        Some(_) => Ok(false),
    }
}

/// The policy `initializeNewRevision()` gives new revisions, both their
/// view and their edit policy: Differential's default view policy.
pub fn default_policy(config: &phab_core::Config) -> String {
    phab_policy::ApplicationPolicies::from_config(config)
        .custom_policy(
            phab_policy::application::DIFFERENTIAL,
            phab_policy::Capability("differential.default.view"),
            phab_policy::POLICY_USER,
        )
        .to_owned()
}

/// `initializeNewRevision()`: a draft of the actor, which doesn't
/// broadcast, with the application's default view policy for both
/// policies. Its ID is known once saved.
fn new_revision(request: &ApiRequest<'_>, actor: &str) -> (Revision, Facts) {
    let policy = default_policy(&request.context.config);
    let revision = Revision {
        id: 0,
        phid: Phid::generate(PhidType::REVISION, None),
        title: String::new(),
        status: "draft".to_owned(),
        author_phid: Some(Phid::new(actor)),
        view_policy: policy.clone(),
        edit_policy: policy,
        repository_phid: None,
        active_diff_phid: None,
        date_modified: request.now,
        reviewers: Vec::new(),
    };
    let facts = Facts {
        mentioned: json!([]),
        should_broadcast: false,
        reviewers: Vec::new(),
        projects: Vec::new(),
        subscribers: Vec::new(),
        muted: Vec::new(),
        old_recipients: (Vec::new(), Vec::new()),
        first_broadcast: false,
        properties: Some(Map::new()),
        inserted_reviewers: Vec::new(),
    };
    (revision, facts)
}

/// `PhabricatorPolicyFilter::hasCapability()` of `CAN_EDIT`; nothing is
/// required to edit a new revision (`applyCapabilityChecks()`).
async fn can_edit(request: &ApiRequest<'_>, revision: &Revision) -> Result<bool, MethodError> {
    if revision.id == 0 {
        return Ok(true);
    }
    let context = request.context;
    crate::storage::can_edit(
        &context.database,
        &context.config,
        &request.viewer,
        revision,
        request.now,
    )
    .await
    .map_err(MethodError::internal)
}

/// `newObjectFromIdentifier()`: the revision, which the viewer must see,
/// by ID, by PHID (moz-phab's `abandon` and `reorganise`, Lando and the
/// bots name revisions by PHID) or by monogram.
async fn load_revision(request: &ApiRequest<'_>) -> Result<Revision, MethodError> {
    let unusual = MethodError::Unsupported("creations and unusual identifiers");
    let constraints = match request.value("objectIdentifier") {
        Some(Value::Number(number)) => number.as_i64().map(|id| Constraints {
            ids: Some(vec![id]),
            ..Constraints::default()
        }),
        Some(Value::String(text)) => match monogram_id(text) {
            Some(id) => Some(Constraints {
                ids: Some(vec![id]),
                ..Constraints::default()
            }),
            None if !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()) => {
                text.parse().ok().map(|id| Constraints {
                    ids: Some(vec![id]),
                    ..Constraints::default()
                })
            }
            // `phid_get_type()` finds a type: loaded by PHID with the
            // revision query, whatever the type.
            None if phab_conduit::edit::has_phid_type(text) => Some(Constraints {
                phids: Some(vec![text.clone()]),
                ..Constraints::default()
            }),
            None => None,
        },
        _ => None,
    }
    .ok_or(unusual)?;
    let query = Revisions {
        request,
        constraints,
        order: Order::Updated,
        memory: std::sync::Mutex::default(),
    };
    phab_conduit::pager::execute(&query, None, phab_conduit::pager::Direction::Forward, 1)
        .await?
        .into_iter()
        .next()
        // Hidden revisions raise a policy exception; unknown ones an error.
        .ok_or(MethodError::Unsupported("revisions the viewer can't see"))
}

/// The ID of a revision's monogram (`/^D[1-9]\d*$/i`, the names
/// `DifferentialRevisionPHIDType` loads).
fn monogram_id(text: &str) -> Option<i64> {
    let digits = text.strip_prefix(['D', 'd'])?;
    let valid = digits.bytes().next().is_some_and(|first| first != b'0')
        && digits.bytes().all(|byte| byte.is_ascii_digit());
    valid.then(|| digits.parse().ok()).flatten()
}

/// The exception of `newObjectFromIdentifier()` for an existing revision
/// [`load_revision()`] didn't find, when PHP's is known: a monogram
/// (`D<id>`, or a name no PHID type loads) which doesn't name a revision
/// the viewer can see, an ID or a PHID no revision has, and the policy
/// exception of a hidden revision loaded by ID or PHID.
async fn missing_revision(request: &ApiRequest<'_>) -> Result<MethodError, MethodError> {
    let unsupported = MethodError::Unsupported("revisions the viewer can't see");
    let (text, id) = match request.value("objectIdentifier") {
        // A PHID no revision the viewer sees has: a hidden revision raises
        // a policy exception, left to PHP; any other PHID names nothing.
        Some(Value::String(text)) if phab_conduit::edit::has_phid_type(text) => {
            let database = &request.context.database;
            let sql = format!(
                "SELECT id FROM {} WHERE phid = ?",
                database.table("differential", "differential_revision")
            );
            let found = phab_db::sqlx::query(&sql)
                .bind(text)
                .fetch_optional(database.pool())
                .await?;
            return Ok(if let Some(row) = found {
                let id = phab_db::rows::int(&row, "id")?;
                hidden_revision(request, id).await?
            } else {
                phab_conduit::pager::core_error(format!("No object exists with PHID \"{text}\"."))
            });
        }
        Some(Value::Number(number)) => (number.to_string(), number.as_i64()),
        Some(Value::String(text)) if text.bytes().all(|byte| byte.is_ascii_digit()) => {
            (text.clone(), text.parse().ok())
        }
        // `D` and digits which aren't a monogram (`D0`, `D01`) name nothing
        // either (in lowercase, long ones are commit hashes).
        Some(Value::String(text))
            if monogram_id(text).is_some()
                || text
                    .strip_prefix('D')
                    .is_some_and(|digits| digits.bytes().all(|byte| byte.is_ascii_digit()))
                || phab_conduit::edit::names_no_object(text) =>
        {
            return Ok(phab_conduit::pager::core_error(format!(
                "Monogram \"{text}\" does not identify a valid object."
            )));
        }
        _ => return Ok(unsupported),
    };
    let Some(id) = id else {
        return Ok(unsupported);
    };
    let database = &request.context.database;
    let sql = format!(
        "SELECT 1 FROM {} WHERE id = ?",
        database.table("differential", "differential_revision")
    );
    let exists = phab_db::sqlx::query(&sql)
        .bind(id)
        .fetch_optional(database.pool())
        .await?
        .is_some();
    Ok(if exists {
        hidden_revision(request, id).await?
    } else {
        phab_conduit::pager::core_error(format!("No object exists with ID \"{text}\"."))
    })
}

/// The policy exception `newObjectFromQuery()` raises for a revision the
/// viewer can't see (`requireCapabilities()` of `CAN_VIEW`), as
/// `executeOne()` raises it.
async fn hidden_revision(request: &ApiRequest<'_>, id: i64) -> Result<MethodError, MethodError> {
    crate::search::view_exception(request, id).await
}

/// The revision's facts the edit reads beyond [`Revision`].
struct Facts {
    /// The `mention` mail stamp: the users the text newly mentions.
    mentioned: Value,
    should_broadcast: bool,
    reviewers: Vec<search::ReviewerRow>,
    projects: Vec<String>,
    subscribers: Vec<String>,
    muted: Vec<String>,
    /// `buildOldRecipientLists()`: the mail recipients before the edit.
    old_recipients: (Vec<Value>, Vec<Value>),
    /// Whether the edit broadcasts the revision for the first time: the
    /// author's "Request Review" of a draft (`isFirstBroadcast()`).
    first_broadcast: bool,
    /// The `properties`, as PHP decodes them; `None` when they are not a
    /// dictionary, which edits setting a property leave to PHP.
    properties: Option<Map<String, Value>>,
    /// The reviewers whose rows the edit inserted, so far: a review then
    /// finds their options empty.
    inserted_reviewers: Vec<String>,
}

async fn destinations(
    database: &Database,
    phid: &Phid,
    edge_type: i64,
) -> Result<Vec<String>, MethodError> {
    Ok(
        edges::load_edges(database, std::slice::from_ref(phid), &[edge_type], None)
            .await?
            .into_iter()
            .map(|edge| edge.dst.as_str().to_owned())
            .collect(),
    )
}

impl Facts {
    async fn load(database: &Database, revision: &Revision) -> Result<Self, MethodError> {
        let sql = format!(
            "SELECT properties FROM {} WHERE id = ?",
            database.table("differential", "differential_revision")
        );
        let row = phab_db::sqlx::query(&sql)
            .bind(revision.id)
            .fetch_one(database.pool())
            .await?;
        let properties = match php::round_trip(&rows::json(&row, "properties")?) {
            Value::Object(properties) => Some(properties),
            Value::Array(list) if list.is_empty() => Some(Map::new()),
            _ => None,
        };
        // getShouldBroadcast(): the "draft.broadcast" property, true when
        // missing.
        let should_broadcast = properties
            .as_ref()
            .and_then(|properties| properties.get("draft.broadcast"))
            .is_none_or(php::is_truthy);
        let reviewers = search::load_reviewers(database, std::slice::from_ref(revision))
            .await?
            .remove(&revision.phid)
            .unwrap_or_default();
        let mut facts = Self {
            mentioned: json!([]),
            should_broadcast,
            reviewers,
            projects: destinations(database, &revision.phid, edges::OBJECT_HAS_PROJECT).await?,
            subscribers: destinations(database, &revision.phid, edges::OBJECT_HAS_SUBSCRIBER)
                .await?,
            muted: destinations(database, &revision.phid, edges::MUTED_BY).await?,
            old_recipients: (Vec::new(), Vec::new()),
            first_broadcast: false,
            properties,
            inserted_reviewers: Vec::new(),
        };
        facts.old_recipients = mail_recipients(revision, &facts);
        Ok(facts)
    }
}

/// Edits PHP's editor makes which Rust leaves to it: mail to project
/// watchers.
async fn check_side_effects(
    request: &ApiRequest<'_>,
    _revision: &Revision,
    facts: &Facts,
) -> Result<(), MethodError> {
    check_projects(&request.context.database, &facts.projects).await
}

/// The automatic buildables of `diff` still preparing builds, newest first:
/// the ones `applyHeraldRules()` nudges.
async fn preparing_buildables(
    database: &Database,
    connection: Option<&mut phab_db::sqlx::MySqlConnection>,
    diff: &str,
) -> Result<Vec<String>, MethodError> {
    let sql = format!(
        "SELECT phid FROM {} WHERE buildablePHID = ? AND isManualBuildable = 0 AND \
         buildableStatus = 'preparing' ORDER BY id DESC",
        database.table("harbormaster", "harbormaster_buildable")
    );
    let query = phab_db::sqlx::query(&sql).bind(diff);
    let found = match connection {
        Some(connection) => query.fetch_all(connection).await?,
        None => query.fetch_all(database.pool()).await?,
    };
    Ok(found
        .iter()
        .map(|row| rows::text(row, "phid"))
        .collect::<Result<_, _>>()?)
}

/// `applyHeraldRules()`'s nudge: every automatic buildable of the active
/// diff (once updated) still preparing builds is sent a `build` message
/// from the actor, and its `HarbormasterBuildWorker` task is queued. No
/// Herald rule queues builds here (`applyBuildPlans()` has none to apply).
async fn write_buildable_nudges(
    request: &ApiRequest<'_>,
    plan: &Plan,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    let Some(diff) = &plan.revision.active_diff_phid else {
        return Ok(());
    };
    let database = &request.context.database;
    let buildables = preparing_buildables(database, Some(&mut *connection), diff.as_str()).await?;
    for buildable in &buildables {
        update::send_buildable_message(request, plan, connection, buildable, "build").await?;
    }
    Ok(())
}

/// Projects whose watchers would get mail, which is left to PHP.
async fn check_projects(database: &Database, projects: &[String]) -> Result<(), MethodError> {
    let projects: Vec<Phid> = projects.iter().cloned().map(Phid::new).collect();
    if !edges::load_edges(database, &projects, &[PROJECT_HAS_WATCHER], None)
        .await?
        .is_empty()
    {
        return Err(MethodError::Unsupported("projects with watchers"));
    }
    let sql = format!(
        "SELECT 1 FROM {} WHERE phid IN ({}) AND parentProjectPHID IS NOT NULL LIMIT 1",
        database.table("project", "project"),
        phab_db::placeholders(projects.len().max(1))
    );
    if !projects.is_empty()
        && phab_db::bind_all(
            phab_db::sqlx::query(&sql),
            projects.iter().map(Phid::as_str),
        )
        .fetch_optional(database.pool())
        .await?
        .is_some()
    {
        return Err(MethodError::Unsupported(
            "subprojects, whose ancestors' watchers get mail",
        ));
    }
    Ok(())
}

/// The `core:subscribers` transaction of an edit: `applyImplicitCC()`'s
/// and `buildSubscribeTransaction()`'s, which `combineTransactions()`
/// merges.
struct Subscription {
    phid: String,
    /// The subscribers before and after, in PHP's order.
    old: Vec<String>,
    new: Vec<String>,
    /// Whether it comes first: an implicit CC is unshifted, a subscription
    /// of mentions alone is appended.
    first: bool,
    /// The `+` of its new value: the mentioned users, then the actor of an
    /// implicit CC, which an explicit edit merges into.
    added: Vec<String>,
}

/// `extractPHIDsFromMentions()` of a comment: the mentioned users, as the
/// people query returns them (newest first), with whether each is a bot,
/// an administrator, and an active account. Other editors' mentions use it
/// too (commit comments).
///
/// # Errors
///
/// Database errors.
pub async fn mentioned_users(
    request: &ApiRequest<'_>,
    text: &str,
) -> Result<Vec<(String, bool, bool, bool)>, MethodError> {
    let database = &request.context.database;
    let engine =
        phab_remarkup::phabricator::engine(crate::markup::engine_config(&request.context.config));
    let usernames: Vec<String> = engine
        .prepare(text.as_bytes(), phab_remarkup::Mode::Html)
        .mentioned_usernames()
        .into_iter()
        .filter_map(|name| String::from_utf8(name).ok())
        .collect();
    if usernames.is_empty() {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT phid, isSystemAgent, isAdmin, isDisabled, isApproved FROM {} \
         WHERE userName IN ({}) ORDER BY id DESC",
        database.table("user", "user"),
        phab_db::placeholders(usernames.len())
    );
    phab_db::bind_all(
        phab_db::sqlx::query(&sql),
        usernames.iter().map(String::as_str),
    )
    .fetch_all(database.pool())
    .await?
    .iter()
    .map(|row| {
        Ok((
            rows::text(row, "phid")?,
            rows::flag(row, "isSystemAgent")?,
            rows::flag(row, "isAdmin")?,
            !rows::flag(row, "isDisabled")? && rows::flag(row, "isApproved")?,
        ))
    })
    .collect::<Result<_, phab_db::DbError>>()
    .map_err(Into::into)
}

/// The subscription a comment makes: its author (`applyImplicitCC()`) and
/// the users it mentions who can see the revision and aren't subscribed
/// (`buildSubscribeTransaction()`). Updates the subscribers of `facts` and
/// sets its `mention` stamp.
async fn plan_subscription(
    request: &ApiRequest<'_>,
    revision: &Revision,
    facts: &mut Facts,
    (wanted, old_texts): (&Wanted, &[(TextField, String)]),
    actor: &str,
) -> Result<Option<Subscription>, MethodError> {
    let context = request.context;
    let database = &context.database;
    // shouldImplyCC(): only comments, inline ones too, subscribe their
    // author.
    let commented = wanted.comment.is_some()
        || wanted.form_comment
        || !wanted.inline_texts.is_empty()
        || wanted.support_comment.is_some();
    let implicit = commented && implies_subscription(database, revision, facts, actor).await?;
    // Only new mentions count: text a field had mentioned no one anew.
    let mut mentioned: Vec<(String, bool, bool, bool)> = Vec::new();
    let support = wanted.support_comment.as_ref();
    for text in new_texts(wanted)
        .into_iter()
        .chain(support.map(|(_, new)| new.as_str()))
    {
        for user in mentioned_users(request, text).await? {
            if !mentioned.iter().any(|known| known.0 == user.0) {
                mentioned.push(user);
            }
        }
    }
    for old in old_texts
        .iter()
        .map(|(_, old)| old)
        .chain(support.map(|(old, _)| old))
    {
        let before = mentioned_users(request, old).await?;
        mentioned.retain(|user| !before.iter().any(|known| known.0 == user.0));
    }
    // The support edit's own expansion finds no remarkup: no mention stamp.
    facts.mentioned = if mentioned.is_empty() || support.is_some() {
        json!([])
    } else {
        // array_diff() keeps the PHID keys.
        Value::Object(
            mentioned
                .iter()
                .map(|(phid, ..)| (phid.clone(), json!(phid)))
                .collect(),
        )
    };
    let mut added: Vec<String> = Vec::new();
    for (phid, bot, admin, active) in &mentioned {
        let automatic = revision
            .author_phid
            .as_ref()
            .is_some_and(|author| author.as_str() == phid)
            || facts
                .reviewers
                .iter()
                .any(|reviewer| reviewer.reviewer == *phid && reviewer.status != "resigned");
        if *bot
            || facts.subscribers.contains(phid)
            || automatic
            || added.contains(phid)
            || (implicit && phid == actor)
        {
            continue;
        }
        if !active {
            return Err(MethodError::Unsupported("mentions of inactive users"));
        }
        let viewer = phab_policy::Viewer::user(Phid::new(phid.clone()), *admin);
        let visible = crate::storage::visible_revisions(
            database,
            &context.config,
            &viewer,
            vec![revision.clone()],
            request.now,
        )
        .await
        .map_err(MethodError::internal)?;
        if !visible.is_empty() {
            added.push(phid.clone());
        }
    }
    // mergePHIDOrEdgeTransactions(): array_merge() puts the mentions
    // before the implicit CC they merge into.
    if implicit {
        added.push(actor.to_owned());
    }
    if added.is_empty() {
        return Ok(None);
    }
    // getLegacyRequiredCapabilities(): subscribing others needs CAN_EDIT,
    // or else CAN_INTERACT, which revisions don't have: PHP throws.
    if added.iter().any(|phid| phid != actor) && !can_edit(request, revision).await? {
        return Err(MethodError::Unsupported("subscriptions PHP refuses"));
    }
    let old = facts.subscribers.clone();
    // The new edges are the newest, the last numbered first.
    let mut after: Vec<String> = added.iter().rev().cloned().collect();
    after.extend(old.iter().cloned());
    facts.subscribers = after;
    let mut new = old.clone();
    new.extend(added.iter().cloned());
    Ok(Some(Subscription {
        phid: transaction_phid(),
        old,
        new,
        first: implicit,
        added,
    }))
}

/// The edges to other revisions an edit adds, mentions
/// (`expandRemarkupBlockTransactions()`) or dependencies: their `core:edge`
/// transaction, and the inverse edit of each other revision
/// (`applyInverseEdgeTransactions()`), a sub-editor which runs no Herald.
struct Link {
    edge_type: i64,
    /// The edge transaction.
    phid: String,
    /// The revisions the edges are removed from, which the viewer may not
    /// see, and those they are added to, in the order of the edit.
    removed: Vec<String>,
    added: Vec<String>,
    /// The other revisions the viewer can see, edges added or removed, in
    /// the order of `DifferentialRevisionQuery`.
    targets: Vec<Target>,
    /// The message of the `PhabricatorEdgeCycleException` the edge editor
    /// raises once it wrote the edges, in the transaction: the edit is
    /// refused, nothing written.
    cycle: Option<String>,
}

/// An object an edge goes to, or went to, and its inverse transaction.
struct Target {
    object: Linked,
    inverse_phid: String,
    added: bool,
}

/// The objects edges go to: revisions, with their facts, and commits.
enum Linked {
    Revision {
        revision: Box<Revision>,
        facts: Facts,
    },
    Commit(commits::Linked),
}

impl Target {
    fn phid(&self) -> &str {
        match &self.object {
            Linked::Revision { revision, .. } => revision.phid.as_str(),
            Linked::Commit(commit) => &commit.phid,
        }
    }
}

/// The revisions with these IDs the viewer can see, but `revision`.
async fn other_revisions(
    request: &ApiRequest<'_>,
    source: &Phid,
    ids: Vec<i64>,
) -> Result<Vec<Revision>, MethodError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let constraints = Constraints {
        ids: Some(ids),
        ..Constraints::default()
    };
    visible_revisions(request, source, constraints).await
}

/// The revisions matching `constraints` the viewer can see, but
/// `revision`, in the order of `DifferentialRevisionQuery`.
async fn visible_revisions(
    request: &ApiRequest<'_>,
    source: &Phid,
    constraints: Constraints,
) -> Result<Vec<Revision>, MethodError> {
    let query = Revisions {
        request,
        constraints,
        order: Order::Updated,
        memory: std::sync::Mutex::default(),
    };
    Ok(phab_conduit::pager::execute(
        &query,
        None,
        phab_conduit::pager::Direction::Forward,
        usize::MAX,
    )
    .await?
    .into_iter()
    .filter(|found| found.phid != *source)
    .collect())
}

/// The edges of `edge_type` from `revision` to `targets`, but those which
/// exist already (no effect). Targets whose inverse edit would do more than
/// PHP's ported editor does are left to PHP.
async fn plan_link(
    request: &ApiRequest<'_>,
    source: &Phid,
    edge_type: i64,
    targets: Vec<Revision>,
) -> Result<Option<Link>, MethodError> {
    let database = &request.context.database;
    let old = destinations(database, source, edge_type).await?;
    let mut planned = Vec::new();
    for target in targets {
        if old.iter().any(|phid| phid == target.phid.as_str()) {
            continue;
        }
        planned.push(plan_target(request, target, true).await?);
    }
    Ok(new_link(edge_type, planned))
}

/// The link adding edges to `targets`, if any.
fn new_link(edge_type: i64, targets: Vec<Target>) -> Option<Link> {
    if targets.is_empty() {
        return None;
    }
    Some(Link {
        edge_type,
        phid: transaction_phid(),
        removed: Vec::new(),
        added: targets
            .iter()
            .map(|target| target.phid().to_owned())
            .collect(),
        targets,
        cycle: None,
    })
}

/// The inverse edit of `target`, an edge to which is `added` or removed.
async fn plan_target(
    request: &ApiRequest<'_>,
    target: Revision,
    added: bool,
) -> Result<Target, MethodError> {
    let facts = Facts::load(&request.context.database, &target).await?;
    check_side_effects(request, &target, &facts).await?;
    // Inverse edge editors don't run Herald (T13114): a linked revision's
    // buildables preparing builds aren't nudged.
    if new_review_status(&target, sticky_accept(request))
        .is_some_and(|status| status != target.status)
    {
        return Err(MethodError::Unsupported(
            "linked revisions with a stale status",
        ));
    }
    Ok(Target {
        object: Linked::Revision {
            revision: Box::new(target),
            facts,
        },
        inverse_phid: transaction_phid(),
        added,
    })
}

/// The revisions `texts` reference, as `D123` or by URI, but the
/// `unmentionable` ones (dependencies and reverts), and the commits they
/// reference, revisions first.
async fn plan_object_mention(
    request: &ApiRequest<'_>,
    source: &Phid,
    texts: &[&str],
    unmentionable: &[String],
) -> Result<Option<Link>, MethodError> {
    let engine =
        phab_remarkup::phabricator::engine(crate::markup::engine_config(&request.context.config));
    let references: Vec<(&'static str, Vec<u8>)> = texts
        .iter()
        .flat_map(|text| {
            engine
                .prepare(text.as_bytes(), phab_remarkup::Mode::Html)
                .object_references()
        })
        .collect();
    if references.is_empty() {
        return Ok(None);
    }
    let mut ids: Vec<i64> = Vec::new();
    let mut hashes: Vec<String> = Vec::new();
    for (prefix, id) in references {
        let Ok(id) = String::from_utf8(id) else {
            continue;
        };
        match (prefix, id.parse()) {
            ("D", Ok(id)) if !ids.contains(&id) => ids.push(id),
            ("", _) if !hashes.contains(&id) => hashes.push(id),
            // Projects, Herald rules, Spaces, repositories and files are not
            // mentionable (`PhabricatorMentionableInterface`); files attach
            // (`files::plan()`).
            ("D", Ok(_)) | ("" | "#" | "H" | "S" | "r" | "R" | "F", _) => {}
            _ => return Err(MethodError::Unsupported("references to other objects")),
        }
    }
    // Objects don't mention themselves.
    let mut found = other_revisions(request, source, ids).await?;
    found.retain(|found| !unmentionable.iter().any(|phid| phid == found.phid.as_str()));
    let mut commits = commits::load(request, &hashes).await?;
    commits.retain(|commit| !unmentionable.contains(&commit.phid));
    if commits.is_empty() {
        return plan_link(request, source, edges::OBJECT_MENTIONS_OBJECT, found).await;
    }
    if found.is_empty() {
        return commit_link(request, source, edges::OBJECT_MENTIONS_OBJECT, commits).await;
    }
    // Both: the remarkup rules report their objects in the engine's order,
    // Differential's revisions before Diffusion's commits.
    let revisions = plan_link(request, source, edges::OBJECT_MENTIONS_OBJECT, found).await?;
    let commits = commit_link(request, source, edges::OBJECT_MENTIONS_OBJECT, commits).await?;
    let targets = revisions
        .into_iter()
        .chain(commits)
        .flat_map(|link| link.targets)
        .collect();
    Ok(new_link(edges::OBJECT_MENTIONS_OBJECT, targets))
}

/// The edges of `edge_type` from `revision` to `commits`, but those which
/// exist already.
async fn commit_link(
    request: &ApiRequest<'_>,
    source: &Phid,
    edge_type: i64,
    commits: Vec<commits::Linked>,
) -> Result<Option<Link>, MethodError> {
    let old = destinations(&request.context.database, source, edge_type).await?;
    let targets = commits
        .into_iter()
        .filter(|commit| !old.contains(&commit.phid))
        .map(|commit| commit_target(commit, true))
        .collect();
    Ok(new_link(edge_type, targets))
}

/// The inverse edit of a commit an edge is `added` to, or removed from.
fn commit_target(commit: commits::Linked, added: bool) -> Target {
    Target {
        object: Linked::Commit(commit),
        inverse_phid: Phid::generate(PhidType::TRANSACTION, Some(PhidType::COMMIT)).into_string(),
        added,
    }
}

/// `applyImplicitCC()`: whether commenting subscribes the actor, who is
/// neither the author, a reviewer, a subscriber, someone who unsubscribed,
/// nor a bot.
async fn implies_subscription(
    database: &Database,
    revision: &Revision,
    facts: &Facts,
    actor: &str,
) -> Result<bool, MethodError> {
    let automatic = revision
        .author_phid
        .as_ref()
        .is_some_and(|author| author.as_str() == actor)
        || facts
            .reviewers
            .iter()
            .any(|reviewer| reviewer.reviewer == actor && reviewer.status != "resigned");
    if automatic
        || !actor.starts_with("PHID-USER-")
        || facts.subscribers.iter().any(|phid| phid == actor)
    {
        return Ok(false);
    }
    if destinations(database, &revision.phid, edges::OBJECT_HAS_UNSUBSCRIBER)
        .await?
        .iter()
        .any(|phid| phid == actor)
    {
        return Ok(false);
    }
    let sql = format!(
        "SELECT isSystemAgent FROM {} WHERE phid = ?",
        database.table("user", "user")
    );
    let bot = phab_db::sqlx::query(&sql)
        .bind(actor)
        .fetch_optional(database.pool())
        .await?
        .map(|row| rows::flag(&row, "isSystemAgent"))
        .transpose()?;
    Ok(bot == Some(false))
}

/// `updateReviewStatus()`: the status the reviewers call for, if any.
fn new_review_status(revision: &Revision, sticky_accept: bool) -> Option<String> {
    let was_accepted = revision.status == "accepted";
    let was_revision = revision.status == "needs-revision";
    if !was_accepted && !was_revision && revision.status != "needs-review" {
        return None;
    }
    let active = revision.active_diff_phid.as_ref();
    let current = |reviewer: &crate::storage::Reviewer| {
        active.is_none_or(|diff| {
            reviewer
                .last_action_diff_phid
                .as_ref()
                .is_none_or(|action| action == diff)
        })
    };
    let (mut accepting, mut rejecting, mut rejecting_older, mut blocking) =
        (false, false, false, false);
    for reviewer in &revision.reviewers {
        match reviewer.status.as_str() {
            "rejected" => {
                if reviewer.voided_phid.is_none() && current(reviewer) {
                    rejecting = true;
                } else {
                    rejecting_older = true;
                }
            }
            "rejected-older" => rejecting_older = true,
            "blocking" => blocking = true,
            "accepted"
                if reviewer.phid.phid_type() == PhidType::USER
                    && reviewer.voided_phid.is_none()
                    && (current(reviewer) || sticky_accept) =>
            {
                accepting = true;
            }
            _ => {}
        }
    }
    let status = if accepting && !rejecting && !rejecting_older && !blocking {
        "accepted"
    } else if rejecting {
        "needs-revision"
    } else if was_accepted || was_revision {
        "needs-review"
    } else {
        return None;
    };
    Some(status.to_owned())
}

/// An author action, its transaction, and whether it is "Request Review"
/// of a draft, whose transaction says the author published it
/// (`promotion.source`).
type PlannedAuthor = (AuthorAction, String, bool);

/// A review, its transaction and the reviewer rows it writes.
type PlannedReview = (Review, String, Vec<ReviewerUpdate>);

/// The reviewers a void affects: their row IDs and PHIDs.
type Voided = Vec<(i64, String)>;

/// The void transaction: its PHID, the reviewers it voids and the statuses
/// it must void.
type PlannedVoid = (String, Voided, Vec<&'static str>);

/// A reviewer row a review writes (`applyReviewerEffect()`).
struct ReviewerUpdate {
    reviewer: String,
    /// Whether the status changes, which records the actor.
    status_changed: bool,
    /// The `options` with `sticky` unset.
    options: String,
    /// Whether the reviewer has no row (the edit removed it before), which
    /// the review inserts.
    insert: bool,
}

/// The planned actions of the edit.
struct Actions {
    /// Their order, the request's.
    order: Vec<Action>,
    /// The reviews, their transactions and their reviewers.
    reviews: Vec<PlannedReview>,
    /// The author's actions and their transactions.
    authored: Vec<PlannedAuthor>,
    /// The `differential.revision.title` transaction, with the old title.
    title: Option<(String, String)>,
    /// The summary and test plan transactions: the field, its PHID, the
    /// old and the new text.
    texts: Vec<(TextField, String, String, String)>,
    /// The `differential:update` transaction and its void.
    update: Option<update::Planned>,
    /// The `differential.revision.reviewers` transaction.
    reviewer_edit: Option<reviewers::Planned>,
    /// The `core:subscribers` transaction of `subscribers.*`.
    subscriber_edit: Option<Subscription>,
    /// The `core:edge` transaction of `projects.*`.
    tag_edit: Option<tags::Planned>,
    /// The `differential.revision.void` transaction of "Request Review":
    /// its PHID, the reviewers it voids and the statuses it must void.
    void: Option<PlannedVoid>,
    /// The `differential.revision.close` transaction.
    close: Option<String>,
    /// The `harbormaster:buildable` transaction.
    buildable: Option<BuildableStatus>,
    /// The `core:inlinestate` transaction, and how many actions precede it.
    inline_state: Option<(usize, inline_state::Planned)>,
    /// The `core:customfield` transactions with an effect.
    custom_fields: Vec<custom_fields::Planned>,
    /// The `mozilla.ai-change.request` and `.approve` transactions.
    ai_change: Vec<ai_change::Planned>,
    /// The `differential.revision.wrong` transaction and the status.
    wrong: Option<(String, String)>,
    /// The `differential.builds.wrong` transaction and the builds.
    wrong_builds: Option<(String, Value)>,
    /// The "has commit" edge transaction of a commit closing the revision.
    commit_edge: Option<String>,
    /// The metadata of a commit's close (`isCommitClose`,
    /// `revisionMatchData`, `commitPHID`).
    commit_close: Option<Value>,
    /// The "muted by" edge of the actor, added or removed.
    mute: Option<Link>,
    /// The `core:view-policy` and `core:edit-policy` transactions.
    policies: Vec<policies::Planned>,
    /// "Commandeer Revision" and the reviewers it swaps.
    commandeer: Option<Commandeer>,
}

/// "Commandeer Revision" (`DifferentialRevisionCommandeerTransaction`):
/// its transaction, the author before, and the transaction
/// `expandTransaction()` adds after it (`newSwapReviewersTransaction()`:
/// the old author becomes a reviewer, the actor stops being one), when it
/// has an effect.
struct Commandeer {
    phid: String,
    old_author: String,
    /// The author transaction's new author; `None` for commandeering, whose
    /// new author is the actor.
    new_author: Option<String>,
    swap: Option<reviewers::Planned>,
}

/// The `harbormaster:buildable` transaction
/// (`DifferentialRevisionBuildableTransaction`).
struct BuildableStatus {
    phid: String,
    buildable_phid: String,
    /// The revision's status of the buildable before, and after.
    old: Option<String>,
    new: Option<String>,
}

impl Actions {
    /// The transactions of the actions, in the order PHP applies them: an
    /// author action's void follows it, and the stack's edge transaction
    /// (`stack`) is at its place.
    fn phids(&self, stack: Option<&String>) -> Vec<String> {
        let mut phids = Vec::new();
        for (index, action) in self.order.iter().enumerate() {
            if let Some((_, state)) = self.inline_state.as_ref().filter(|(at, _)| *at == index) {
                phids.push(&state.phid);
            }
            match action {
                Action::Review(review) => phids.extend(
                    self.reviews
                        .iter()
                        .filter(|(known, ..)| known == review)
                        .map(|(_, phid, _)| phid),
                ),
                Action::Author(action) => phids.extend(self.author_phids(*action)),
                Action::Title => phids.extend(self.title.iter().map(|(phid, _)| phid)),
                Action::Text(field) => phids.extend(
                    self.texts
                        .iter()
                        .filter(|(known, ..)| *known == *field)
                        .map(|(_, phid, ..)| phid),
                ),
                Action::Update => {
                    if let Some(update) = &self.update {
                        phids.push(&update.phid);
                        phids.extend(update.void.iter().map(|(phid, _, _)| phid));
                    }
                }
                Action::Reviewers => phids.extend(self.reviewer_edit.iter().map(|edit| &edit.phid)),
                Action::Subscribers => {
                    phids.extend(self.subscriber_edit.iter().map(|edit| &edit.phid));
                }
                Action::Projects => phids.extend(self.tag_edit.iter().map(|edit| &edit.phid)),
                Action::Close => phids.extend(self.close.iter()),
                Action::Buildable => phids.extend(self.buildable.iter().map(|edit| &edit.phid)),
                Action::Custom(field) => phids.extend(
                    self.custom_fields
                        .iter()
                        .filter(|edit| edit.field() == *field)
                        .map(|edit| &edit.phid),
                ),
                Action::AiChange => phids.extend(self.ai_change.iter().map(|edit| &edit.phid)),
                Action::Wrong => phids.extend(self.wrong.iter().map(|(phid, _)| phid)),
                Action::WrongBuilds => {
                    phids.extend(self.wrong_builds.iter().map(|(phid, _)| phid));
                }
                Action::CommitEdge => phids.extend(self.commit_edge.iter()),
                Action::Mute => phids.extend(self.mute.iter().map(|link| &link.phid)),
                Action::Policy(kind) => phids.extend(
                    self.policies
                        .iter()
                        .filter(|edit| edit.kind == *kind)
                        .map(|edit| &edit.phid),
                ),
                Action::Commandeer => {
                    if let Some(commandeer) = &self.commandeer {
                        phids.push(&commandeer.phid);
                        phids.extend(commandeer.swap.iter().map(|swap| &swap.phid));
                    }
                }
                Action::Stack => phids.extend(stack),
            }
        }
        let state = self.inline_state.as_ref();
        if let Some((_, state)) = state.filter(|(at, _)| *at >= self.order.len()) {
            phids.push(&state.phid);
        }
        phids.into_iter().cloned().collect()
    }

    /// An author's action, and the void of "Request Review".
    fn author_phids(&self, action: AuthorAction) -> impl Iterator<Item = &String> {
        let planned = self
            .authored
            .iter()
            .filter(move |(known, ..)| *known == action);
        let void = self
            .void
            .iter()
            .filter(move |_| action == AuthorAction::RequestReview);
        planned
            .map(|(_, phid, _)| phid)
            .chain(void.map(|(phid, _, _)| phid))
    }

    /// The stack's link, one of the actions, then those the remarkup
    /// adds (`plan_links()` plans the stack's first).
    fn split_links<'a, T>(&self, links: &'a [T]) -> (&'a [T], &'a [T]) {
        let stack = usize::from(self.order.contains(&Action::Stack)).min(links.len());
        links.split_at(stack)
    }
}

/// A merge conflict check an edit queues.
enum MergeCheck {
    /// `queueChecks()`: the revision and those stacked above it.
    Stack(String),
    /// `queueCheck()` of the revision's new diff, then
    /// `queueDescendantChecks()`.
    Diff(String, String),
}

/// The planned edit.
struct Plan {
    /// Where the edit comes from.
    source: Source,
    /// The `editPolicy` of the transactions (`populateTransaction()`): the
    /// actor's PHID, `no-one` for the omnipotent actor.
    edit_policy: String,
    /// The revision's `properties` once the edit set some, encoded.
    properties: Option<String>,
    /// The revision as the edit leaves it; a new one has no ID until
    /// it is saved.
    revision: Revision,
    /// The `core:create` transaction of a new revision.
    create: Option<String>,
    actor: String,
    /// The `core:subscribers` transaction `applyImplicitCC()` adds: its
    /// PHID and the subscribers before.
    subscription: Option<Subscription>,
    actions: Actions,
    /// The comment: its text, transaction and comment PHIDs.
    comment: Option<(String, String, String)>,
    /// The inline comments, after the comment.
    inlines: inlines::Inlines,
    /// The `differential.revision.status` transaction `updateReviewStatus()`
    /// adds, with the old status.
    status: Option<(String, String)>,
    /// The revisions the edit links to, dependencies then mentions, and
    /// the publish tasks of their targets.
    links: Vec<(Link, Vec<String>)>,
    /// The "has commit" edge of a commit closing the revision, and the
    /// publish task of the commit's inverse edit.
    commit_link: Option<(Link, Vec<String>)>,
    /// The implicit `core:file` transaction of the files the texts
    /// reference.
    file_edit: Option<files::Planned>,
    /// The merge conflict checks: the linked revisions' sub-editors', then
    /// the edit's.
    merge_checks: Vec<MergeCheck>,
    /// The Herald editor's transactions.
    herald: herald_actions::Edits,
    /// The IDs of the rules to mark as applied to the revision.
    herald_remembered: Vec<String>,
    /// Every transaction, in the order PHP applies them.
    applied_phids: Vec<String>,
    group_id: String,
    rules: Vec<Rule>,
    transcript: engine::TranscriptRow,
    herald_header: String,
    /// The publish task's data, whose monogram stamp a new revision gets
    /// once saved.
    worker_data: Value,
    /// The list edits dropped as without effect, with their description.
    dropped: Vec<(Action, &'static str)>,
    /// A preview's transactions: those the write would save on the
    /// revision, kept instead of saved.
    capture: Option<std::sync::Mutex<Vec<PreviewTransaction>>>,
}

/// `HeraldEngine::loadAndApplyRules()` and the effects, without writing.
async fn run_herald(
    request: &ApiRequest<'_>,
    revision: &Revision,
    facts: &Facts,
    (input, applied_phids): (&herald_fields::Input<'_>, &[String]),
) -> Result<HeraldOutcome, MethodError> {
    let database = &request.context.database;
    let unsupported = |error: engine::HeraldError| match error {
        engine::HeraldError::Unsupported(what) => MethodError::Unsupported(what),
        other => MethodError::internal(other),
    };
    let rules = engine::load_rules(database, "differential")
        .await
        .map_err(unsupported)?;
    engine::check_supported(&rules, &RevisionAdapter).map_err(unsupported)?;
    let mut rules = rules;
    // needAppliedToPHIDs(): where the rules applied before.
    if !rules.is_empty() {
        let sql = format!(
            "SELECT ruleID FROM {} WHERE phid = ? AND ruleID IN ({})",
            database.table("herald", "herald_ruleapplied"),
            phab_db::placeholders(rules.len())
        );
        let query = phab_db::sqlx::query(&sql).bind(revision.phid.as_str());
        let applied: Vec<String> =
            phab_db::bind_all(query, rules.iter().map(|rule| rule.id.as_str()))
                .fetch_all(database.pool())
                .await?
                .iter()
                .map(|row| rows::int(row, "ruleID").map(|id| id.to_string()))
                .collect::<Result<_, _>>()?;
        for rule in &mut rules {
            rule.applied_before = applied.contains(&rule.id);
        }
    }
    for rule in rules.iter_mut().filter(|rule| rule.rule_type == "personal") {
        herald_actions::check_author(request, (revision, facts), rule).await?;
    }
    let subject = Subject {
        phid: revision.phid.as_str().to_owned(),
        content_type: "differential".to_owned(),
        name: revision.title.clone(),
        applied_transaction_phids: Some(applied_phids.to_vec()),
    };
    let used = engine::fields_used(&rules);
    let values = herald_fields::values(database, revision, facts, input, &used).await?;
    // The rules with forbidden actions don't match.
    let forbidden = forbidden_actions(facts.should_broadcast, input.diff_update);
    let evaluation = engine::evaluate_forbidding(&rules, &subject, &values, &forbidden);
    if let Some(what) = evaluation.unsupported {
        return Err(MethodError::Unsupported(what));
    }
    let mut applied = Vec::new();
    let mut must_encrypt = Vec::new();
    let mut queue = herald_actions::Queue::default();
    for effect in &evaluation.effects {
        let subject = (revision, facts);
        let state = (&mut queue, &mut must_encrypt);
        let Some(rule) = rules.iter().find(|rule| rule.phid == effect.rule_phid) else {
            return Err(MethodError::internal("an effect without its rule"));
        };
        let reasons = herald_actions::apply(request, subject, (rule, effect), input, state).await?;
        applied.push(reasons);
    }
    Ok(HeraldOutcome {
        rules,
        evaluation,
        applied,
        must_encrypt,
        queue,
    })
}

/// What `HeraldTestConsoleController` reads of a revision's transactions,
/// newest first: the content source of the newest
/// (`newContentSource()`), and `loadAppliedTransactions()`, those of the
/// newest group which Herald didn't apply.
async fn test_console_transactions(
    database: &Database,
    revision: &Revision,
) -> Result<(Option<String>, Vec<String>), MethodError> {
    let sql = format!(
        "SELECT phid, viewPolicy, contentSource, metadata FROM {} WHERE objectPHID = ? ORDER BY \
         id DESC",
        database.table("differential", "differential_transaction")
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(revision.phid.as_str())
        .fetch_all(database.pool())
        .await?;
    let mut source = None;
    let mut applied: Vec<String> = Vec::new();
    let mut group: Option<Option<String>> = None;
    for (index, row) in found.iter().enumerate() {
        if rows::text(row, "viewPolicy")? != "public" {
            return Err(MethodError::Unsupported(
                "revisions with transactions which aren't public",
            ));
        }
        if index == 0 {
            let content_source = rows::json(row, "contentSource")?;
            let kind = content_source
                .get("source")
                .and_then(Value::as_str)
                .ok_or(MethodError::Unsupported("unusual content sources"))?;
            source = Some(kind.to_owned());
        }
        let metadata = rows::json(row, "metadata")?;
        if metadata
            .get("herald:transcriptID")
            .is_some_and(|value| !value.is_null())
        {
            continue;
        }
        let group_id = match metadata.get("core.groupID") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => Some(text.clone()),
            Some(_) => return Err(MethodError::Unsupported("unusual transaction groups")),
        };
        let phid = rows::text(row, "phid")?;
        match &group {
            None => {
                group = Some(group_id.clone());
                applied.push(phid);
                if group_id.is_none() {
                    break;
                }
            }
            Some(recent) if *recent == group_id => applied.push(phid),
            Some(_) => break,
        }
        if applied.len() > 1000 {
            return Err(MethodError::Unsupported("huge transaction groups"));
        }
    }
    Ok((source, applied))
}

/// `HeraldTestConsoleController` on revision `id` (which the viewer must
/// see): a dry run of the revision rules (`setDryRun(true)`) as the
/// viewer, with the content source of the newest transaction (the
/// request's, web, without any), and the transcript, whose ID it returns.
/// No action applies and no rule is marked as applied.
///
/// # Errors
///
/// [`MethodError::Unsupported`], before anything is written, for rules,
/// fields and transactions the editor leaves to PHP.
pub async fn herald_dry_run(request: &ApiRequest<'_>, id: i64) -> Result<i64, MethodError> {
    let mut params = Map::new();
    params.insert("objectIdentifier".to_owned(), json!(id));
    let lookup = ApiRequest {
        context: request.context,
        user: request.user.clone(),
        viewer: request.viewer.clone(),
        params,
        strictly_typed: true,
        now: request.now,
        writes: request.writes,
    };
    let revision = load_revision(&lookup).await?;
    let actor = phab_conduit::edit::actor(request)?;
    phab_conduit::edit::require_writes(request)?;
    let database = &request.context.database;
    let facts = Facts::load(database, &revision).await?;
    let (source, applied_phids) = test_console_transactions(database, &revision).await?;
    let source = source.unwrap_or_else(|| "web".to_owned());
    let input = herald_fields::Input {
        actor: &actor,
        is_new: false,
        source: &source,
        texts: Vec::new(),
        removes_subscribers: false,
        subscribed: Vec::new(),
        tagged: Vec::new(),
        untagged: Vec::new(),
        comments: None,
        diff_update: None,
        diff: None,
    };
    let unsupported = |error: engine::HeraldError| match error {
        engine::HeraldError::Unsupported(what) => MethodError::Unsupported(what),
        other => MethodError::internal(other),
    };
    let mut rules = engine::load_rules(database, "differential")
        .await
        .map_err(unsupported)?;
    engine::check_supported(&rules, &RevisionAdapter).map_err(unsupported)?;
    // The fields of the applied transactions read the newest group, which
    // Rust doesn't load.
    if engine::fields_used(&rules)
        .iter()
        .any(|field| matches!(field.as_str(), "projects.added" | "projects.removed"))
    {
        return Err(MethodError::Unsupported(
            "Herald tag fields of transactions Rust doesn't load",
        ));
    }
    // Both repetition checks (`already-applied`, `last-match`) skip dry
    // runs: the rules are evaluated as if they never applied, so where
    // they applied before (`needAppliedToPHIDs()`) is not read.
    for rule in rules.iter_mut().filter(|rule| rule.rule_type == "personal") {
        herald_actions::check_author(request, (&revision, &facts), rule).await?;
    }
    let subject = Subject {
        phid: revision.phid.as_str().to_owned(),
        content_type: "differential".to_owned(),
        name: revision.title.clone(),
        applied_transaction_phids: Some(applied_phids),
    };
    let used = engine::fields_used(&rules);
    let values = herald_fields::values(database, &revision, &facts, &input, &used).await?;
    let evaluation = engine::evaluate(&rules, &subject, &values);
    if let Some(what) = evaluation.unsupported {
        return Err(MethodError::Unsupported(what));
    }
    let transcript = evaluation.dry_run_transcript(&subject);
    let inserted = phab_db::sqlx::query(&format!(
        "INSERT INTO {} (phid, time, host, duration, objectPHID, dryRun, objectTranscript, \
         ruleTranscripts, conditionTranscripts, applyTranscripts, garbageCollected) VALUES \
         (?, ?, ?, ?, ?, 1, ?, ?, ?, ?, 0)",
        database.table("herald", "herald_transcript")
    ))
    .bind(Phid::generate(PhidType::HERALD_TRANSCRIPT, None).as_str())
    .bind(request.now)
    .bind(&request.context.hostname)
    .bind(transcript.duration)
    .bind(&transcript.object_phid)
    .bind(&transcript.object_transcript)
    .bind(&transcript.rule_transcripts)
    .bind(&transcript.condition_transcripts)
    .bind(&transcript.apply_transcripts)
    .execute(database.pool())
    .await?;
    i64::try_from(inserted.last_insert_id()).map_err(MethodError::internal)
}

/// What Herald's evaluation and actions produce.
struct HeraldOutcome {
    rules: Vec<Rule>,
    evaluation: Evaluation,
    applied: Vec<Applied>,
    must_encrypt: Vec<String>,
    queue: herald_actions::Queue,
}

/// `getHeraldRuleMonograms()` of a header like "<1>, <2>".
fn rule_monograms(header: &str) -> Value {
    Value::Array(
        header
            .split([',', ' '])
            .filter(|part| !part.is_empty())
            .map(|part| part.trim_matches(['<', '>']))
            .filter(|item| !item.is_empty() && item.bytes().all(|byte| byte.is_ascii_digit()))
            .map(|item| json!(format!("H{item}")))
            .collect(),
    )
}

/// `getMailTo()` and `getMailCC()`: the author and the reviewers who
/// haven't resigned, and the subscribers; no one for drafts.
fn mail_recipients(revision: &Revision, facts: &Facts) -> (Vec<Value>, Vec<Value>) {
    if !facts.should_broadcast {
        return (Vec::new(), Vec::new());
    }
    let mut to = vec![json!(revision.author_phid.as_ref().map(Phid::as_str))];
    to.extend(
        facts
            .reviewers
            .iter()
            .filter(|reviewer| reviewer.status != "resigned")
            .map(|reviewer| json!(reviewer.reviewer)),
    );
    let cc = facts.subscribers.iter().map(|phid| json!(phid)).collect();
    (to, cc)
}

/// `applyOldRecipientLists()`: who the edit took off the recipient lists
/// still gets its mail, unless they took themselves off. Returns them.
fn add_old_recipients(
    (to, cc): (&mut Vec<Value>, &mut Vec<Value>),
    (old_to, old_cc): &(Vec<Value>, Vec<Value>),
    actor: &str,
) -> Vec<Value> {
    let known: Vec<Value> = to.iter().chain(cc.iter()).cloned().collect();
    let mut removed = Vec::new();
    for (list, old) in [(to, old_to), (cc, old_cc)] {
        for phid in old {
            if phid.as_str() == Some(actor) || known.contains(phid) {
                continue;
            }
            list.push(phid.clone());
            removed.push(phid.clone());
        }
    }
    removed
}

/// The `state` of the publish task (`getWorkerState()`); `is_new` for a
/// revision the edit creates.
fn worker_state(
    revision: &Revision,
    facts: &Facts,
    (actor, is_new, via): (&str, bool, &str),
    must_encrypt: &[String],
    herald_header: &str,
) -> Value {
    let active: Vec<&search::ReviewerRow> = facts
        .reviewers
        .iter()
        .filter(|reviewer| reviewer.status != "resigned")
        .collect();
    let reviewers: Vec<&str> = active
        .iter()
        .map(|reviewer| reviewer.reviewer.as_str())
        .collect();
    let blocking: Vec<&str> = active
        .iter()
        .filter(|reviewer| reviewer.status == "blocking")
        .map(|reviewer| reviewer.reviewer.as_str())
        .collect();
    let resigned: Vec<&str> = facts
        .reviewers
        .iter()
        .filter(|reviewer| reviewer.status == "resigned")
        .map(|reviewer| reviewer.reviewer.as_str())
        .collect();
    let author = revision.author_phid.as_ref().map(Phid::as_str);
    let (mut to, mut cc) = mail_recipients(revision, facts);
    // Feed notifications read the lists again, without the old recipients.
    let mut notify: Vec<Value> = Vec::new();
    for phid in to.iter().chain(&cc) {
        if !notify.contains(phid) {
            notify.push(phid.clone());
        }
    }
    let removed = add_old_recipients((&mut to, &mut cc), &facts.old_recipients, actor);
    let mut related = vec![json!(revision.phid.as_str()), json!(actor)];
    related.extend(facts.projects.iter().map(|phid| json!(phid)));
    let stamp =
        |kind: &str, key: &str, value: Value| json!({"type": kind, "key": key, "value": value});
    let stamps = vec![
        stamp("phid", "author", json!(author)),
        stamp("phid", "reviewer", json!(reviewers)),
        stamp("phid", "blocking-reviewer", json!(blocking)),
        stamp("phid", "resigned-reviewer", json!(resigned)),
        stamp(
            "phid",
            "revision-repository",
            json!(revision.repository_phid.as_ref().map(Phid::as_str)),
        ),
        stamp("phid", "revision-status", json!(revision.status)),
        stamp("string", "application", json!("Differential")),
        stamp("string", "monogram", json!(format!("D{}", revision.id))),
        stamp("string", "phid", json!(revision.phid.as_str())),
        stamp("string", "object-type", json!("DREV")),
        stamp("phid", "actor", json!(actor)),
        stamp("string", "via", json!(via)),
        stamp("bool", "silent", Value::Null),
        stamp("bool", "encrypted", json!(must_encrypt)),
        stamp("bool", "new", json!(is_new)),
        stamp("phid", "mention", facts.mentioned.clone()),
        stamp("string", "herald", rule_monograms(herald_header)),
        stamp("phid", "removed", json!(removed)),
        stamp("phid", "tag", json!(facts.projects)),
        stamp("phid", "subscriber", json!(facts.subscribers)),
    ];
    json!({
        "parentMessageID": null,
        "isNewObject": is_new,
        "heraldEmailPHIDs": [],
        "heraldForcedEmailPHIDs": [],
        "heraldHeader": herald_header,
        "mailToPHIDs": to,
        "mailCCPHIDs": cc,
        "feedNotifyPHIDs": notify,
        "feedRelatedPHIDs": related,
        "feedShouldPublish": true,
        "mailShouldSend": true,
        "mustEncrypt": must_encrypt,
        "mailStamps": stamps,
        "mailUnexpandablePHIDs": resigned,
        "mailMutedPHIDs": facts.muted,
        "webhookMap": [],
        "silent": null,
        "sendHistory": false,
        "excludeMailRecipientPHIDs": [],
        "custom": {
            "changedPriorToCommitURI": null,
            "firstBroadcast": facts.first_broadcast,
            "isDraftDemotion": null,
        },
        "custom.encoding": [],
    })
}

/// `loadXHeraldRulesHeader()`.
async fn saved_header(database: &Database, phid: &Phid) -> Result<Option<String>, MethodError> {
    let sql = format!(
        "SELECT header FROM {} WHERE phid = ?",
        database.table("herald", "herald_savedheader")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(phid.as_str())
        .fetch_optional(database.pool())
        .await?
        .map(|row| rows::text(&row, "header"))
        .transpose()?)
}

/// Sets the `monogram` stamp of the publish task's data of a revision
/// saved with `id`.
fn set_monogram(data: &mut Value, id: i64) {
    let stamps = data["state"]["mailStamps"].as_array_mut();
    for stamp in stamps.into_iter().flatten() {
        if stamp["key"] == "monogram" {
            stamp["value"] = json!(format!("D{id}"));
        }
    }
}

/// `differential.sticky-accept`, true by default.
fn sticky_accept(request: &ApiRequest<'_>) -> bool {
    request
        .context
        .config
        .value("differential.sticky-accept")
        .is_none_or(php::is_truthy)
}

/// `loadReviewerAuthority()`: the reviewers the actor acts as, themselves
/// and the projects they belong to.
async fn reviewer_authority(
    database: &Database,
    facts: &Facts,
    actor: &str,
) -> Result<Vec<String>, MethodError> {
    let mut authority: Vec<String> = Vec::new();
    for reviewer in &facts.reviewers {
        let phid = Phid::new(reviewer.reviewer.clone());
        let member = phid.phid_type() == PhidType::PROJECT
            && !edges::load_edges(
                database,
                std::slice::from_ref(&phid),
                &[edges::PROJECT_MATERIALIZED_MEMBER],
                Some(&[Phid::new(actor)]),
            )
            .await?
            .is_empty();
        if reviewer.reviewer == actor || member {
            authority.push(reviewer.reviewer.clone());
        }
    }
    Ok(authority)
}

/// `DifferentialRevisionAcceptTransaction`, `...RejectTransaction` and
/// `...ResignTransaction`: the reviewers a review acts as, once PHP's
/// validation passes, both on the revision before the edit
/// (`adjustTransactionValues()` and `getActionOptions()` read the
/// reviewers it was loaded with); refusals are left to PHP, which explains
/// them.
async fn review_authority(
    request: &ApiRequest<'_>,
    review: Review,
    (revision, facts): (&Revision, &Facts),
    actor: &str,
) -> Result<Vec<String>, MethodError> {
    let database = &request.context.database;
    let is_author = revision
        .author_phid
        .as_ref()
        .is_some_and(|author| author.as_str() == actor);
    let resigned = facts
        .reviewers
        .iter()
        .any(|reviewer| reviewer.reviewer == actor && reviewer.status == "resigned");
    let draft = revision.status == "draft" || !facts.should_broadcast;
    let self_accept = request
        .context
        .config
        .truthy("differential.allow-self-accept");
    let refused = match review {
        Review::Accept => draft || (is_author && !self_accept),
        Review::Reject => draft || is_author,
        Review::Resign => resigned,
    };
    if revision.is_closed() || refused {
        return Err(MethodError::Unsupported("reviews PHP refuses"));
    }
    let mut authority = reviewer_authority(database, facts, actor).await?;
    // Resigning needs a review or authority over one.
    if review == Review::Resign && authority.is_empty() {
        return Err(MethodError::Unsupported("reviews PHP refuses"));
    }
    // Resigning only affects the actor.
    if review == Review::Resign {
        authority.retain(|phid| phid == actor);
    }
    // getViewerReviewerStatus(): someone who isn't a reviewer becomes one
    // (applyReviewerEffect() always affects the actor).
    let is_reviewer = facts.reviewers.iter().any(|row| row.reviewer == actor);
    let active = revision.active_diff_phid.clone();
    let sticky = sticky_accept(request);
    let done = |reviewer: &crate::storage::Reviewer| match review {
        Review::Accept => reviewer.is_accepted(active.as_ref(), sticky),
        Review::Resign => false,
        // isRejected(): rejected, not voided, on the active diff.
        Review::Reject => {
            reviewer.status == "rejected"
                && reviewer.voided_phid.is_none()
                && active.as_ref().is_none_or(|diff| {
                    reviewer
                        .last_action_diff_phid
                        .as_ref()
                        .is_none_or(|action| action == diff)
                })
        }
    };
    let authorized = |reviewer: &&crate::storage::Reviewer| {
        authority.iter().any(|phid| phid == reviewer.phid.as_str())
    };
    // isViewerReviewerStatusFully(): the review would change nothing; never
    // for someone who isn't a reviewer.
    if is_reviewer
        && review != Review::Resign
        && revision.reviewers.iter().filter(authorized).all(done)
    {
        return Err(MethodError::Unsupported("reviews PHP refuses"));
    }
    // Accepting as the defaults leaves out the reviewers who accepted
    // already (getActionOptions()); requesting changes has no options.
    let mut authority: Vec<String> = facts
        .reviewers
        .iter()
        .map(|row| row.reviewer.clone())
        .filter(|phid| {
            revision
                .reviewers
                .iter()
                .find(|reviewer| reviewer.phid.as_str() == phid)
                .is_some_and(|reviewer| {
                    authorized(&reviewer) && (review != Review::Accept || !done(reviewer))
                })
        })
        .collect();
    if !is_reviewer {
        // Accepting lists the actor first among its options, the others
        // add them after the reviewers they have authority over.
        if review == Review::Accept {
            authority.insert(0, actor.to_owned());
        } else {
            authority.push(actor.to_owned());
        }
    }
    Ok(authority)
}

/// The rows `applyReviewerEffect()` writes for `authority`, and the
/// reviewers of `revision` and `facts` once written; `active` is the
/// revision's active diff once the internal effects apply.
async fn reviewer_updates(
    database: &Database,
    review: Review,
    revision: &mut Revision,
    facts: &mut Facts,
    (authority, active): (&[String], Option<&Phid>),
) -> Result<Vec<ReviewerUpdate>, MethodError> {
    let active = active.cloned();
    let sql = format!(
        "SELECT reviewerPHID, options FROM {} WHERE revisionPHID = ? AND reviewerPHID IN ({})",
        database.table("differential", "differential_reviewer"),
        phab_db::placeholders(authority.len())
    );
    let found = phab_db::bind_all(
        phab_db::sqlx::query(&sql).bind(revision.phid.as_str()),
        authority.iter().map(String::as_str),
    )
    .fetch_all(database.pool())
    .await?;
    let mut updates = Vec::new();
    for phid in authority {
        // A reviewer the edit removed before the review gets a new row, and
        // one whose row it inserted has no options yet.
        let insert = !facts.reviewers.iter().any(|row| row.reviewer == *phid);
        if insert {
            revision
                .reviewers
                .push(crate::storage::Reviewer::new(Phid::new(phid.clone()), ""));
            facts
                .reviewers
                .push(search::ReviewerRow::new(phid.clone(), String::new()));
            facts.inserted_reviewers.push(phid.clone());
        }
        let stored = if facts.inserted_reviewers.contains(phid) {
            json!([])
        } else {
            let row = found
                .iter()
                .find(|row| rows::text(row, "reviewerPHID").is_ok_and(|text| text == *phid))
                .ok_or_else(|| MethodError::internal("reviewer row vanished"))?;
            rows::json(row, "options")?
        };
        // setOption('sticky', null) on the stored options.
        let options = match stored {
            Value::Object(mut options) => {
                options.insert("sticky".to_owned(), Value::Null);
                Value::Object(options)
            }
            Value::Array(list) if list.is_empty() => json!({"sticky": null}),
            _ => return Err(MethodError::Unsupported("unusual reviewer options")),
        };
        let reviewer = revision
            .reviewers
            .iter_mut()
            .find(|reviewer| reviewer.phid.as_str() == phid)
            .ok_or_else(|| MethodError::internal("reviewer vanished"))?;
        let status_changed = reviewer.status != review.status();
        review.status().clone_into(&mut reviewer.status);
        if active.is_some() {
            reviewer.last_action_diff_phid.clone_from(&active);
        }
        reviewer.voided_phid = None;
        if let Some(row) = facts.reviewers.iter_mut().find(|row| row.reviewer == *phid) {
            review.status().clone_into(&mut row.status);
        }
        updates.push(ReviewerUpdate {
            reviewer: phid.clone(),
            status_changed,
            options: php::json_encode(&options),
            insert,
        });
    }
    Ok(updates)
}

/// PHP's validation of the author's actions
/// (`DifferentialRevisionPlanChangesTransaction`, `...AbandonTransaction`,
/// `...RequestReviewTransaction`, `...ReclaimTransaction`) and "Reopen",
/// on the revision before the edit, which broadcasts or not.
/// The author plans changes to a draft, new or not, through the API
/// (PHI346, moz-phab's `--wip`), not from the web; the author's "Request
/// Review" publishes a draft, or a revision whose changes were planned
/// before it ever broadcast. Harbormaster's promotions and demotions of
/// drafts are left to PHP.
async fn check_author_action(
    request: &ApiRequest<'_>,
    action: AuthorAction,
    (revision, should_broadcast): (&Revision, bool),
    (actor, from_web): (&str, bool),
) -> Result<(), MethodError> {
    let is_author = revision
        .author_phid
        .as_ref()
        .is_some_and(|author| author.as_str() == actor);
    let status = revision.status.as_str();
    let ported = match action {
        AuthorAction::PlanChanges => {
            is_author
                && !revision.is_closed()
                && status != "changes-planned"
                && (status != "draft" || !from_web)
        }
        AuthorAction::Abandon => {
            let allowed = is_author
                || request
                    .context
                    .config
                    .value("differential.always-allow-abandon")
                    .is_some_and(php::is_truthy);
            allowed && !revision.is_closed()
        }
        // Members of #secure-revision may request review of drafts. The
        // author's request broadcasts a revision which never did, whatever
        // its status (a draft, changes planned on one, or an accepted one):
        // its first broadcast.
        AuthorAction::RequestReview => {
            is_author && !revision.is_closed() && status != "needs-review"
        }
        AuthorAction::Reclaim => is_author && should_broadcast && status == "abandoned",
        // Reopening a revision a commit closed, where configuration allows
        // it.
        AuthorAction::Reopen => {
            status == "published" && request.context.config.truthy("differential.allow-reopen")
        }
    };
    if !ported {
        return Err(MethodError::Unsupported("author actions not ported"));
    }
    // Actions of the revision group need CAN_EDIT, which the author always
    // has.
    if action == AuthorAction::Reopen && !can_edit(request, revision).await? {
        return Err(MethodError::Unsupported("edits the actor may not make"));
    }
    Ok(())
}

/// `validateAction()` of "Close", against the revision before the edit
/// (PHP's refusals are left to PHP, which explains them), and its
/// capability.
async fn check_close(
    request: &ApiRequest<'_>,
    revision: &Revision,
    actor: &str,
) -> Result<(), MethodError> {
    let is_author = revision
        .author_phid
        .as_ref()
        .is_some_and(|author| author.as_str() == actor);
    let allowed = is_author
        || request
            .context
            .config
            .value("differential.always-allow-close")
            .is_some_and(php::is_truthy);
    if revision.is_closed() || revision.status != "accepted" || !allowed {
        return Err(MethodError::Unsupported("closes PHP refuses"));
    }
    if !can_edit(request, revision).await? {
        return Err(MethodError::Unsupported("edits the actor may not make"));
    }
    Ok(())
}

/// "Close" of a commit closing the revision, whatever its state
/// (`getIsCloseByCommit()`): the properties it sets.
async fn plan_close_by_commit(
    request: &ApiRequest<'_>,
    revision: &mut Revision,
    facts: &mut Facts,
) -> Result<Vec<(String, Value)>, MethodError> {
    if !can_edit(request, revision).await? {
        return Err(MethodError::Unsupported("edits the actor may not make"));
    }
    broadcast(facts);
    let was_accepted = revision.status == "accepted";
    "published".clone_into(&mut revision.status);
    Ok(vec![
        ("wasAcceptedBeforeClose".to_owned(), json!(was_accepted)),
        ("draft.broadcast".to_owned(), json!(true)),
    ])
}

/// Properties an edit sets, in order.
type PropertyEdits = Vec<(String, Value)>;

/// The revision's `properties` as the edit leaves them, encoded, if it
/// sets any: those of the new diff, then `edits` in order (a key keeps its
/// place). The `early` ones are set before the new diff's line counts.
fn final_properties(
    facts: &Facts,
    update: Option<&update::Planned>,
    (early, edits): (PropertyEdits, PropertyEdits),
) -> Result<Option<String>, MethodError> {
    let unusual = || MethodError::Unsupported("unusual revision properties");
    let mut map = match (update, &facts.properties) {
        (Some(update), _) if early.is_empty() => update.properties.clone(),
        // The properties set before the update come before its line
        // counts.
        (Some(update), Some(properties)) => {
            let mut map = properties.clone();
            map.extend(early);
            for key in ["lines.added", "lines.removed"] {
                let value = update.properties.get(key).ok_or_else(unusual)?;
                map.insert(key.to_owned(), value.clone());
            }
            map
        }
        (None, _) if early.is_empty() && edits.is_empty() => return Ok(None),
        (None, Some(properties)) => {
            let mut map = properties.clone();
            map.extend(early);
            map
        }
        (_, None) => return Err(unusual()),
    };
    for (key, value) in edits {
        map.insert(key, value);
    }
    crate::diff_editor::encode(&Value::Object(map)).map(Some)
}

/// The `differential.revision.void` transaction "Request Review" and new
/// diffs add (`expandTransaction()`): the reviewers whose accepts and
/// rejections it voids, and the statuses it must void (`force`, else
/// sticky accepts stay). Voids `revision`'s reviewers.
async fn plan_void(
    request: &ApiRequest<'_>,
    revision: &mut Revision,
    force: Vec<&'static str>,
    actor: &str,
) -> Result<Option<(Voided, Vec<&'static str>)>, MethodError> {
    let database = &request.context.database;
    let sql = format!(
        "SELECT id, reviewerPHID, reviewerStatus, options FROM {} WHERE revisionPHID = ? AND \
         voidedPHID IS NULL AND reviewerStatus IN ('accepted', 'rejected') ORDER BY id",
        database.table("differential", "differential_reviewer")
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(revision.phid.as_str())
        .fetch_all(database.pool())
        .await?;
    let default = sticky_accept(request);
    let mut voided = Vec::new();
    for row in &found {
        let status = rows::text(row, "reviewerStatus")?;
        // getOption('sticky'), coalesced with the configuration.
        let sticky = match rows::json(row, "options")? {
            Value::Object(options) => match options.get("sticky") {
                None | Some(Value::Null) => default,
                Some(value) => php::is_truthy(value),
            },
            _ => default,
        };
        if status == "accepted" && !force.contains(&"accepted") && sticky {
            continue;
        }
        voided.push((rows::int(row, "id")?, rows::text(row, "reviewerPHID")?));
    }
    if voided.is_empty() {
        return Ok(None);
    }
    for reviewer in &mut revision.reviewers {
        if voided
            .iter()
            .any(|(_, phid)| phid == reviewer.phid.as_str())
        {
            reviewer.voided_phid = Some(Phid::new(actor));
        }
    }
    Ok(Some((voided, force)))
}

/// The byte length of the `title` column (`text255`).
const TITLE_LENGTH: usize = 255;

/// `DifferentialRevisionTitleTransaction`: the new title, which needs
/// `CAN_EDIT` (PHP raises a policy exception otherwise). Returns the old
/// title. An unchanged title has no effect, yet PHP still saves and
/// publishes the revision; that is left to it, as are the empty and
/// overlong titles PHP refuses. They are refused first: PHP validates a
/// transaction whether it has an effect or not, so a new revision's empty
/// title, the same as its empty initial one, is refused too. An existing
/// revision's empty title is a missing field error, which Conduit's
/// editor drops (`setContinueOnMissingFields()`): the title is written.
async fn plan_title(
    request: &ApiRequest<'_>,
    (revision, from_web): (&mut Revision, bool),
    title: String,
) -> Result<String, MethodError> {
    let dropped_error = title.is_empty() && revision.id != 0 && !from_web;
    if (title.is_empty() && !dropped_error) || title.len() > TITLE_LENGTH {
        return Err(MethodError::Unsupported("titles PHP refuses"));
    }
    if title == revision.title {
        return Err(MethodError::Unsupported(NO_EFFECT));
    }
    if !can_edit(request, revision).await? {
        return Err(MethodError::Unsupported("edits the actor may not make"));
    }
    Ok(std::mem::replace(&mut revision.title, title))
}

/// The new remarkup texts of an edit: the fields', then the comment and
/// the inline comments, in the order of their transactions.
fn new_texts(wanted: &Wanted) -> Vec<&str> {
    let (before, after) = wanted.inline_texts.split_at(wanted.comment_position);
    wanted
        .texts
        .iter()
        .map(|(_, text)| text.as_str())
        .chain(before.iter().map(String::as_str))
        .chain(wanted.comment.as_deref())
        .chain(after.iter().map(String::as_str))
        .collect()
}

/// A new summary or test plan, which needs `CAN_EDIT`: the old text, empty
/// for a new revision. An unchanged text is left to PHP, as an unchanged
/// title is, and so are texts PHP can't render unambiguously in a commit
/// message (`validateMessageCorpus()`).
async fn plan_text(
    request: &ApiRequest<'_>,
    revision: &Revision,
    field: TextField,
    new: &str,
) -> Result<String, MethodError> {
    let context = request.context;
    let database = &context.database;
    if crate::commit_message::parse::names_fields(&context.config, new)? {
        return Err(MethodError::Unsupported(
            "texts which read as commit message fields",
        ));
    }
    let old = if revision.id == 0 {
        String::new()
    } else {
        let sql = format!(
            "SELECT {} AS text FROM {} WHERE id = ?",
            field.column(),
            database.table("differential", "differential_revision")
        );
        rows::text(
            &phab_db::sqlx::query(&sql)
                .bind(revision.id)
                .fetch_one(database.pool())
                .await?,
            "text",
        )?
    };
    if old == new {
        return Err(MethodError::Unsupported(NO_EFFECT));
    }
    if !can_edit(request, revision).await? {
        return Err(MethodError::Unsupported("edits the actor may not make"));
    }
    Ok(old)
}

/// The texts of a new revision: a missing test plan, which PHP requires by
/// default (`differential.require-test-plan-field`), is left to PHP. Their
/// mentions, references, files, dependencies and reverts are planned as an
/// existing revision's.
fn check_new_texts(request: &ApiRequest<'_>, wanted: &Wanted) -> Result<(), MethodError> {
    let config = &request.context.config;
    let required = config
        .value("differential.require-test-plan-field")
        .is_none_or(php::is_truthy);
    let has_plan = wanted
        .texts
        .iter()
        .any(|(field, text)| *field == TextField::TestPlan && !text.is_empty());
    if required && !has_plan {
        return Err(MethodError::Unsupported("creations PHP refuses"));
    }
    Ok(())
}

/// Whether remarkup has no effect on an edit: no mentions, references,
/// files, dependencies or reverts.
fn is_inert(request: &ApiRequest<'_>, text: &str) -> bool {
    is_inert_text(&request.context.config, text)
}

/// Whether `text` has no remarkup effect on a revision: it mentions no
/// user or object, attaches no file, and names no dependency or revert.
pub fn is_inert_text(config: &phab_core::Config, text: &str) -> bool {
    let engine = phab_remarkup::phabricator::engine(crate::markup::engine_config(config));
    let prepared = engine.prepare(text.as_bytes(), phab_remarkup::Mode::Html);
    prepared.mentioned_usernames().is_empty()
        && prepared.object_references().is_empty()
        && prepared.file_attach_intent_ids().is_empty()
        && dependencies::depends_on(text).is_empty()
        && monograms::REVERTS.parse(text).is_empty()
}

/// Drops a transaction without effect (`filterTransactions()`): its
/// capability is checked first all the same (`applyCapabilityChecks()`).
async fn drop_no_effect<T>(
    (request, continues): (&ApiRequest<'_>, bool),
    revision: &Revision,
    planned: Result<T, MethodError>,
) -> Result<Option<T>, MethodError> {
    match planned {
        Ok(planned) => Ok(Some(planned)),
        Err(MethodError::Unsupported(NO_EFFECT)) if continues => {
            if !can_edit(request, revision).await? {
                return Err(MethodError::Unsupported("edits the actor may not make"));
            }
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// A new transaction PHID of revisions.
fn transaction_phid() -> String {
    Phid::generate(PhidType::TRANSACTION, Some(PhidType::REVISION)).into_string()
}

/// What Herald and the publish task need of the planned edit.
struct Publication {
    must_encrypt: Vec<String>,
    /// The Herald editor's transactions.
    herald: herald_actions::Edits,
    /// The IDs of the rules to mark as applied to the revision.
    herald_remembered: Vec<String>,
    rules: Vec<Rule>,
    transcript: engine::TranscriptRow,
    herald_header: String,
    worker_data: Value,
}

/// What Herald's fields read of the edit: the actor, whether it creates
/// the revision, the summary or test plan set, and whether the edit
/// unsubscribes anyone.
fn herald_input<'a>(
    (actor, is_new, source): (&'a str, bool, &Source),
    actions: &'a Actions,
    subscription: Option<&Subscription>,
) -> herald_fields::Input<'a> {
    let removes = |edit: &Subscription| !lists::minus(&edit.old, &edit.new).is_empty();
    let subscribed = subscription
        .into_iter()
        .chain(actions.subscriber_edit.as_ref())
        .flat_map(|edit| lists::minus(&edit.new, &edit.old))
        .collect();
    herald_fields::Input {
        subscribed,
        tagged: actions
            .tag_edit
            .as_ref()
            .map(|edit| edit.added.clone())
            .unwrap_or_default(),
        untagged: actions
            .tag_edit
            .as_ref()
            .map(|edit| edit.removed.clone())
            .unwrap_or_default(),
        comments: Some(Vec::new()),
        diff_update: actions
            .update
            .as_ref()
            .map(|update| update.commit_phid.is_some()),
        actor,
        is_new,
        source: source.constant(),
        texts: actions
            .texts
            .iter()
            .map(|(field, _, _, new)| (*field, new.as_str()))
            .collect(),
        removes_subscribers: subscription.is_some_and(removes)
            || actions.subscriber_edit.as_ref().is_some_and(removes),
        diff: None,
    }
}

/// Runs Herald on the edited revision, plans what its actions queue, and
/// builds the publish task, which lists the Herald editor's transaction
/// too and sees its effect.
async fn publication(
    request: &ApiRequest<'_>,
    revision: &mut Revision,
    facts: &mut Facts,
    input: &herald_fields::Input<'_>,
    applied_phids: &[String],
) -> Result<Publication, MethodError> {
    let database = &request.context.database;
    let outcome = run_herald(request, revision, facts, (input, applied_phids)).await?;
    let subject = Subject {
        phid: revision.phid.as_str().to_owned(),
        content_type: "differential".to_owned(),
        name: revision.title.clone(),
        applied_transaction_phids: Some(applied_phids.to_vec()),
    };
    let transcript = outcome.evaluation.transcript(&subject, &outcome.applied);
    let herald_header = engine::combine_headers(
        saved_header(database, &revision.phid).await?.as_deref(),
        &engine::rules_header(&outcome.applied),
    );
    let herald = herald_actions::edits(
        outcome.queue,
        (revision, facts),
        (&input.subscribed, &input.tagged),
        sticky_accept(request),
    );
    let mut published: Vec<String> = applied_phids.to_vec();
    published.extend(herald.phids());
    let mut state = worker_state(
        revision,
        facts,
        (input.actor, input.is_new, input.source),
        &outcome.must_encrypt,
        &herald_header,
    );
    state["heraldEmailPHIDs"] = json!(herald.email);
    state["heraldForcedEmailPHIDs"] = json!(herald.forced_email);
    state["webhookMap"] = herald_actions::webhook_map(&herald);
    let worker_data = json!({
        "objectPHID": revision.phid.as_str(),
        "actorPHID": input.actor,
        "xactionPHIDs": published,
        "state": state,
    });
    // Rules repeating the first time or on change which acted, and those on
    // change which matched again.
    let remembers = |rule_id: &String| {
        outcome.rules.iter().any(|rule| {
            rule.id == *rule_id && matches!(rule.repetition_policy.as_str(), "first" | "change")
        })
    };
    let mut herald_remembered: Vec<String> = outcome
        .applied
        .iter()
        .map(|applied| applied.effect.rule_id.clone())
        .filter(|rule_id| remembers(rule_id))
        .collect();
    herald_remembered.extend(outcome.evaluation.skipped.iter().cloned());
    Ok(Publication {
        must_encrypt: outcome.must_encrypt,
        herald,
        herald_remembered,
        rules: outcome.rules,
        transcript,
        herald_header,
        worker_data,
    })
}

/// The publish task of a linked revision, with the Herald outcome
/// `mustEncrypt` its parent editor propagates.
async fn link_task(
    database: &Database,
    target: &Target,
    (actor, via): (&str, &str),
    must_encrypt: &[String],
) -> Result<String, MethodError> {
    // Sub-editors run no Herald: they load the saved header, null when the
    // object has none.
    let saved = saved_header(database, &Phid::new(target.phid())).await?;
    let header = saved.as_deref().unwrap_or_default();
    let mut state = match &target.object {
        Linked::Revision { revision, facts } => {
            worker_state(revision, facts, (actor, false, via), must_encrypt, header)
        }
        Linked::Commit(commit) => commits::worker_state(commit, (actor, via), must_encrypt, header),
    };
    state["heraldHeader"] = json!(saved);
    Ok(php::json_encode(&json!({
        "objectPHID": target.phid(),
        "actorPHID": actor,
        "xactionPHIDs": [target.inverse_phid],
        "state": state,
    })))
}

/// The links with the publish tasks of their targets.
async fn link_tasks(
    database: &Database,
    links: Vec<Link>,
    (actor, via): (&str, &str),
    must_encrypt: &[String],
) -> Result<Vec<(Link, Vec<String>)>, MethodError> {
    let mut tasks = Vec::new();
    for link in links {
        let mut data = Vec::new();
        for target in &link.targets {
            data.push(link_task(database, target, (actor, via), must_encrypt).await?);
        }
        tasks.push((link, data));
    }
    Ok(tasks)
}

/// `setShouldBroadcast(true)` of "Request Review" and "Close": a draft's
/// first broadcast (`didApplyTransactions()` compares with the revision
/// before the edit), which Herald sees too.
fn broadcast(facts: &mut Facts) {
    facts.first_broadcast |= !facts.should_broadcast;
    facts.should_broadcast = true;
}

/// The effects of an author action, once validated, with the void
/// "Request Review" adds; `old_status` is the status before the edit,
/// which its expansion and metadata read.
async fn plan_author(
    request: &ApiRequest<'_>,
    action: AuthorAction,
    (revision, facts): (&mut Revision, &mut Facts),
    (actor, old_status): (&str, &str),
) -> Result<(PlannedAuthor, Option<PlannedVoid>), MethodError> {
    action.status().clone_into(&mut revision.status);
    if action == AuthorAction::RequestReview {
        broadcast(facts);
    }
    let void = if action == AuthorAction::RequestReview {
        // "Changes Planned" then "Request Review" keeps sticky accepts.
        let force = if old_status == "changes-planned" {
            Vec::new()
        } else {
            vec!["accepted"]
        };
        plan_void(request, revision, force, actor)
            .await?
            .map(|(reviewers, force)| (transaction_phid(), reviewers, force))
    } else {
        None
    };
    // getRevisionActionMetadata().
    let promotes = action == AuthorAction::RequestReview && old_status == "draft";
    Ok(((action, transaction_phid(), promotes), void))
}

/// The planned title and text field edits.
type FieldEdits = (
    Option<(String, String)>,
    Vec<(TextField, String, String, String)>,
);

/// The new title and the new summary and test plan, with their
/// transactions.
async fn plan_fields(
    request: &ApiRequest<'_>,
    wanted: &Wanted,
    revision: &mut Revision,
    old_texts: &[(TextField, String)],
) -> Result<FieldEdits, MethodError> {
    let texts = wanted
        .texts
        .iter()
        .map(|(field, new)| {
            let old = old_texts
                .iter()
                .find(|(known, _)| known == field)
                .map(|(_, old)| old.clone())
                .unwrap_or_default();
            (*field, transaction_phid(), old, new.clone())
        })
        .collect();
    let title = match wanted.title.clone() {
        Some(title) => {
            let planned = plan_title(request, (revision, wanted.from_web), title).await;
            drop_no_effect((request, wanted.continues), revision, planned)
                .await?
                .map(|old| (transaction_phid(), old))
        }
        None => None,
    };
    Ok((title, texts))
}

/// The `update` transaction: its effects on the revision, with the void
/// of the reviews of an existing revision (`expandTransaction()`:
/// rejections, and accepts which aren't sticky). Its effect on the status
/// and its void were applied at its place among the actions
/// ([`plan_review_actions()`]), so the status they left is kept.
async fn plan_update(
    request: &ApiRequest<'_>,
    wanted: &Wanted,
    (revision, facts): (&mut Revision, &Facts),
    void: Option<PlannedVoid>,
    commit: Option<&close_by_commit::Commit>,
) -> Result<Option<update::Planned>, MethodError> {
    let Some(diff) = &wanted.update else {
        return Ok(None);
    };
    if let Some(commit) = commit {
        return close_by_commit::plan_update(request, diff, (revision, facts), commit).await;
    }
    let is_new = revision.id == 0;
    let status = revision.status.clone();
    let mut planned = update::plan(request, diff, revision, facts, (is_new, None)).await?;
    revision.status = status;
    planned.void = void;
    Ok(Some(planned))
}

/// The acting user, or what the omnipotent viewer acts as, and the
/// `editPolicy` of the transactions.
fn actor_phid(
    request: &ApiRequest<'_>,
    acting_as: Option<String>,
) -> Result<(String, String), MethodError> {
    if request.viewer.is_omnipotent {
        let phid = acting_as.ok_or(MethodError::Unsupported("edits by the omnipotent user"))?;
        return Ok((phid, phab_policy::POLICY_NOONE.to_owned()));
    }
    let phid = request.viewer.phid.as_ref();
    let phid = phid.ok_or(MethodError::Unsupported("edits by the omnipotent user"))?;
    Ok((phid.as_str().to_owned(), phid.as_str().to_owned()))
}

/// `updateReviewStatus()`, once the reviewers changed: the status
/// transaction and the old status.
fn plan_status(request: &ApiRequest<'_>, revision: &mut Revision) -> Option<(String, String)> {
    let status = new_review_status(revision, sticky_accept(request))?;
    if status == revision.status {
        return None;
    }
    let old = std::mem::replace(&mut revision.status, status);
    Some((transaction_phid(), old))
}

/// The revisions the edit links to: the parents or children it edits,
/// the dependencies its summary or test plan declares, then the revisions
/// it mentions.
async fn plan_links(
    request: &ApiRequest<'_>,
    wanted: &Wanted,
    revision: &Revision,
) -> Result<Vec<Link>, MethodError> {
    // expandCustomRemarkupBlockTransactions(): the dependencies, then the
    // reverts, neither of which the texts then mention, in the fields'
    // texts joined (several only in a new revision, whose dropped texts are
    // empty).
    let corpus = wanted
        .texts
        .iter()
        .map(|(_, text)| text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    let named = dependencies::named(request, revision, &corpus).await?;
    let mut unmentionable: Vec<String> = named
        .iter()
        .map(|found| found.phid.as_str().to_owned())
        .collect();
    // Parents or children the revision has already have no effect: the
    // editor drops them as it continues on no effect. combineTransactions()
    // merges the dependencies into the parents (both edges of type 5).
    let stack = match &wanted.stack {
        Some((edge_type, edit)) => {
            let parents = *edge_type == edges::REVISION_DEPENDS_ON_REVISION;
            let merged: &[String] = if parents { &unmentionable } else { &[] };
            let planned = stack::plan(
                request,
                revision,
                *edge_type,
                (edit, &wanted.stack_more, merged),
            )
            .await;
            drop_no_effect((request, wanted.continues), revision, planned).await?
        }
        None => None,
    };
    let dependency = if let Some((edges::REVISION_DEPENDS_ON_REVISION, _)) = &wanted.stack {
        None
    } else {
        let children = stack
            .as_ref()
            .filter(|link| link.edge_type != edges::REVISION_HAS_COMMIT);
        dependencies::plan(request, revision, named, children).await?
    };
    let (revert, reverted) = reverts::plan(request, revision, &corpus).await?;
    unmentionable.extend(reverted);
    let mention =
        plan_object_mention(request, &revision.phid, &new_texts(wanted), &unmentionable).await?;
    Ok(stack
        .into_iter()
        .chain(dependency)
        .chain(revert)
        .chain(mention)
        .collect())
}

/// The planned reviewer, subscriber and tag edits.
type ListEdits = (
    Option<reviewers::Planned>,
    Option<Subscription>,
    Option<tags::Planned>,
);

/// The reviewers, the subscribers and the tags added, removed or set.
async fn plan_lists(
    request: &ApiRequest<'_>,
    (wanted, reviewer_edit): (&mut Wanted, Option<Result<ReviewerEdit, MethodError>>),
    subscription: &mut Option<Subscription>,
    (revision, facts): (&mut Revision, &mut Facts),
    actor: &str,
) -> Result<ListEdits, MethodError> {
    let planned = plan_reviewer_edit(reviewer_edit, revision, facts);
    let reviewer_edit = drop_no_effect((request, wanted.continues), revision, planned)
        .await?
        .flatten();
    if wanted.reviewers.is_some() && reviewer_edit.is_none() {
        wanted
            .dropped
            .push((Action::Reviewers, NO_EFFECT_REVIEWERS));
    }
    let mut subscriber_edit = match &wanted.subscribers {
        Some(edit) => {
            let had_implied = subscription.is_some();
            let implied = subscription.take();
            let planned = subscribers::plan(request, edit, implied, revision, facts, actor).await;
            if had_implied && matches!(planned, Err(MethodError::Unsupported(NO_EFFECT))) {
                return Err(MethodError::Unsupported("several actions"));
            }
            let planned = drop_no_effect((request, wanted.continues), revision, planned).await?;
            if planned.is_none() {
                wanted
                    .dropped
                    .push((Action::Subscribers, NO_EFFECT_SUBSCRIBERS));
            }
            planned
        }
        None => None,
    };
    // An implicit CC merged with an explicit edit stays first.
    if subscriber_edit.as_ref().is_some_and(|edit| edit.first) {
        *subscription = subscriber_edit.take();
    }
    let tag_edit = match &wanted.projects {
        Some(edit) => {
            let planned = tags::plan(request, edit, revision, facts).await;
            drop_no_effect((request, wanted.continues), revision, planned).await?
        }
        None => None,
    };
    if wanted.projects.is_some() && tag_edit.is_none() {
        wanted.dropped.push((Action::Projects, NO_EFFECT_EDGES));
    }
    Ok((reviewer_edit, subscriber_edit, tag_edit))
}

/// The reviewers added, removed or set, with their transaction, applied
/// to the rows unless [`plan_review_actions()`] applied it in order.
fn plan_reviewer_edit(
    edit: Option<Result<ReviewerEdit, MethodError>>,
    revision: &mut Revision,
    facts: &mut Facts,
) -> Result<Option<reviewers::Planned>, MethodError> {
    // The subscription was planned with the reviewers before, as PHP's
    // isAutomaticallySubscribed() sees them.
    match edit.transpose()? {
        None => Ok(None),
        Some(ReviewerEdit::Applied(planned)) => Ok(Some(planned)),
        Some(ReviewerEdit::Values(old, new)) => {
            let planned = reviewers::apply(revision, &mut facts.reviewers, old, new);
            facts
                .inserted_reviewers
                .extend(planned.inserted.iter().cloned());
            Ok(Some(planned))
        }
    }
}

/// `queueMergeConflictChecks()` of the editor and of the linked
/// revisions' sub-editors: abandoning a revision, or re-wiring its stack,
/// rechecks it, when its repository is checked.
async fn plan_merge_checks(
    request: &ApiRequest<'_>,
    revision: &Revision,
    actions: &Actions,
    links: &[Link],
) -> Result<Vec<MergeCheck>, MethodError> {
    let mut checks = Vec::new();
    let rewiring = links
        .iter()
        .filter(|link| merge_checks::rewires_stack(link.edge_type));
    for link in rewiring.clone() {
        for target in &link.targets {
            if let Linked::Revision { revision, .. } = &target.object
                && merge_checks::enabled(request, revision).await?
            {
                checks.push(MergeCheck::Stack(revision.phid.as_str().to_owned()));
            }
        }
    }
    let phid = revision.phid.as_str().to_owned();
    // A new diff is checked instead of the stack.
    if let Some(update) = &actions.update {
        if merge_checks::enabled(request, revision).await? {
            checks.push(MergeCheck::Diff(phid, update.diff.phid.clone()));
        }
        return Ok(checks);
    }
    // Whether the revision lands at all changed.
    let abandons = actions.close.is_some()
        || actions
            .authored
            .iter()
            .any(|(action, ..)| matches!(action, AuthorAction::Abandon | AuthorAction::Reopen));
    if (abandons || rewiring.count() > 0) && merge_checks::enabled(request, revision).await? {
        checks.push(MergeCheck::Stack(phid));
    }
    Ok(checks)
}

/// Every transaction of the edit, in the order PHP applies them: the
/// `core:create` of a new revision, the subscription (`array_unshift()`),
/// the actions (the stack's edge, then an author action after it), the
/// links and files (`expandSupportTransactions()`), the comment then the
/// inline comments (`sortTransactions()`), then the status
/// (`applyFinalEffects()`). A subscription of mentions alone comes after
/// the actions instead.
fn applied_order(
    (create, subscription, actions): (Option<&String>, Option<&Subscription>, &Actions),
    (links, file_edit): (&[Link], Option<&files::Planned>),
    (comment, inlines, status): (Option<&String>, Vec<String>, Option<&String>),
) -> Vec<String> {
    let (first, late) = match subscription {
        Some(subscription) if subscription.first => (Some(subscription.phid.clone()), None),
        Some(subscription) => (None, Some(subscription.phid.clone())),
        None => (None, None),
    };
    let (stack, remarkup) = actions.split_links(links);
    let applied: Vec<String> = create
        .cloned()
        .into_iter()
        .chain(first)
        .chain(actions.phids(stack.first().map(|link| &link.phid)))
        .chain(late)
        .chain(remarkup.iter().map(|link| link.phid.clone()))
        .chain(file_edit.map(|edit| edit.phid.clone()))
        .chain(comment.cloned())
        .chain(inlines)
        .chain(status.cloned())
        .collect();
    applied
}

/// The revisions and files the edit's remarkup links to.
async fn plan_remarkup(
    request: &ApiRequest<'_>,
    finder: Option<FileFinder>,
    (wanted, revision, is_new): (&Wanted, &Revision, bool),
    source: &Source,
) -> Result<(Vec<Link>, Option<files::Planned>), MethodError> {
    let attached = &source.attached_files();
    let links = plan_links(request, wanted, revision).await?;
    let object = (revision.phid.as_str(), is_new);
    let file_edit = match &wanted.file_change {
        Some((file, mode)) => {
            files::plan_explicit(request, revision.phid.as_str(), (file, mode)).await?
        }
        None => files::plan(request, finder, object, &new_texts(wanted), attached).await?,
    };
    Ok((links, file_edit))
}

/// The revision the edit applies to, new or existing, its facts, and the
/// old texts of the fields the edit sets. Unchanged texts are dropped
/// from `wanted`, when their remarkup would have no effect either (PHP
/// expands the remarkup of every text before it drops those without
/// effect).
async fn load_target(
    request: &ApiRequest<'_>,
    wanted: &mut Wanted,
    (is_new, explains): (bool, bool),
    actor: &str,
) -> Result<(Revision, Facts, Vec<(TextField, String)>), MethodError> {
    let (revision, facts) = if is_new {
        check_new_texts(request, wanted)?;
        new_revision(request, actor)
    } else {
        let revision = load_revision(request).await?;
        // PHP reads the values once it loaded the revision, before
        // anything else.
        check_values(request, &revision, &wanted.value_checks, explains).await?;
        // Without transactions, the actor needs CAN_EDIT.
        if wanted.nothing && !can_edit(request, &revision).await? {
            return Err(MethodError::Unsupported("edits the actor may not make"));
        }
        let facts = Facts::load(&request.context.database, &revision).await?;
        (revision, facts)
    };
    check_side_effects(request, &revision, &facts).await?;
    let mut old_texts = Vec::new();
    let mut unchanged = Vec::new();
    for (field, new) in &wanted.texts {
        let planned = plan_text(request, &revision, *field, new).await;
        match drop_no_effect((request, wanted.continues), &revision, planned).await? {
            Some(old) => old_texts.push((*field, old)),
            None if is_inert(request, new) => unchanged.push(*field),
            None => {
                return Err(MethodError::Unsupported(
                    "unchanged texts with remarkup effects",
                ));
            }
        }
    }
    wanted.texts.retain(|(field, _)| !unchanged.contains(field));
    wanted
        .order
        .retain(|action| !matches!(action, Action::Text(field) if unchanged.contains(field)));
    Ok((revision, facts, old_texts))
}

/// The comment's text, transaction and comment PHIDs.
fn new_comment(text: String) -> (String, String, String) {
    let comment_phid = Phid::generate(PhidType::TRANSACTION_COMMENT, None).into_string();
    (text, transaction_phid(), comment_phid)
}

/// The planned reviews, author actions with the void of "Request Review",
/// commandeering, closing, the reviewer edit and the void of a new diff.
type ReviewActions = (
    Vec<PlannedReview>,
    (Vec<PlannedAuthor>, Option<PlannedVoid>),
    Option<Commandeer>,
    Option<ActorClose>,
    Option<Result<ReviewerEdit, MethodError>>,
    Option<PlannedVoid>,
);

/// "Close Revision" of the actor: its transaction and the properties it
/// sets.
type ActorClose = (String, PropertyEdits);

/// PHP's validation of "Commandeer Revision", against the revision before
/// the edit (refusals are left to PHP, which explains them): the author
/// it takes the revision from.
async fn check_commandeer(
    request: &ApiRequest<'_>,
    revision: &Revision,
    (actor, new_author): (&str, Option<&str>),
) -> Result<String, MethodError> {
    let old_author = revision
        .author_phid
        .as_ref()
        .map(|author| author.as_str().to_owned())
        .ok_or(MethodError::Unsupported("revisions without an author"))?;
    if let Some(new_author) = new_author {
        // The author transaction's `validateTransactions()`: the same
        // author has no effect, and the new one must be a user.
        if new_author == old_author {
            return Err(MethodError::Unsupported("author changes without effect"));
        }
        if !lists::all_valid(request, &[new_author]).await? {
            return Err(MethodError::Unsupported("authors PHP refuses"));
        }
    } else {
        // Abandoned revisions may be commandeered (PHI985).
        let closed = revision.is_closed() && revision.status != "abandoned";
        if closed || old_author == actor {
            return Err(MethodError::Unsupported("commandeering PHP refuses"));
        }
    }
    if !can_edit(request, revision).await? {
        return Err(MethodError::Unsupported("edits the actor may not make"));
    }
    Ok(old_author)
}

/// "Commandeer Revision" at its place in the edit: the author becomes the
/// actor, and the reviewers transaction `expandTransaction()` adds
/// (`newSwapReviewersTransaction()`) has the old and new values computed
/// from the reviewers the revision was loaded with (`before`), whatever
/// the reviews before it wrote; it applies to the rows as they are then
/// ([`reviewers::apply`]).
fn plan_commandeer(
    (revision, facts): (&mut Revision, &mut Facts),
    before: &reviewers::Map,
    (actor, old_author, new_author): (&str, String, Option<String>),
) -> Commandeer {
    let author = new_author.as_deref().unwrap_or(actor);
    let swap = reviewers::swapped(before, author, &old_author).map(|new| {
        let planned = reviewers::apply(revision, &mut facts.reviewers, before.clone(), new);
        facts
            .inserted_reviewers
            .extend(planned.inserted.iter().cloned());
        planned
    });
    revision.author_phid = Some(Phid::new(author));
    Commandeer {
        phid: transaction_phid(),
        old_author,
        new_author,
        swap,
    }
}

/// The reviewer edit of the request: its values, validated against the
/// revision before the edit, then applied to the rows at its place among
/// the reviews and commandeering, or once they are planned without them
/// ([`plan_lists()`]).
enum ReviewerEdit {
    /// The edit applied at its place.
    Applied(reviewers::Planned),
    /// The values, to apply later.
    Values(reviewers::Map, reviewers::Map),
}

/// The reviews and the author's actions, with their transactions,
/// commandeering and the reviewer edit. PHP validates each against the
/// revision before the edit, and computes the reviewers each review acts
/// as then (`adjustTransactionValues()`), and the old and new values of
/// the reviewer transactions, before it applies them in order: each review
/// writes its reviewers' rows as the previous ones left them, and the
/// reviewer transactions change the rows whose status their values change.
/// The actor's "Close" (not a commit's, `by_commit`) is one of them, and so
/// is a new diff's update: its internal effect on the status at its place
/// (`applyInternalEffects()`), and its void (`expandTransaction()`), whose
/// reviewers are those before the edit and which voids the rows which
/// aren't voided at its place, a review before it included. Every review
/// acts on the new diff, the active one once the internal effects apply.
#[expect(
    clippy::too_many_lines,
    reason = "the actions in PHP's order, each with its effect, in one loop"
)]
async fn plan_review_actions(
    request: &ApiRequest<'_>,
    wanted: &Wanted,
    (revision, facts): (&mut Revision, &mut Facts),
    (actor, by_commit): (&str, bool),
) -> Result<ReviewActions, MethodError> {
    let before = reviewers::current(&facts.reviewers);
    let mut authorities = Vec::new();
    for review in &wanted.reviews {
        let authority = review_authority(request, *review, (revision, facts), actor).await?;
        authorities.push((*review, authority));
    }
    for action in &wanted.author_actions {
        let before = (&*revision, facts.should_broadcast);
        check_author_action(request, *action, before, (actor, wanted.from_web)).await?;
    }
    let closes = wanted.close && !by_commit;
    if closes {
        check_close(request, revision, actor).await?;
    }
    let mut old_author = if wanted.commandeer {
        Some(check_commandeer(request, revision, (actor, wanted.new_author.as_deref())).await?)
    } else {
        None
    };
    let mut reviewer_edit = match &wanted.reviewers {
        Some(edit) => Some(
            reviewers::values(request, edit, revision, &before)
                .await
                .map(|(old, new)| ReviewerEdit::Values(old, new)),
        ),
        None => None,
    };
    // A commit's update leaves the status and the reviews alone
    // (`isCommitUpdate`, `getIsCloseByCommit()`).
    let update = wanted.update.as_ref().filter(|_| !by_commit);
    let is_new = revision.id == 0;
    // Without reviews, commandeering or a new diff's void, the reviewer edit
    // applies with the other lists.
    let ordered = !wanted.reviews.is_empty() || wanted.commandeer || (update.is_some() && !is_new);
    let review_diff = update
        .map(|phid| Phid::new(phid.as_str()))
        .or_else(|| revision.active_diff_phid.clone());
    let mut close = None;
    let mut commandeer = None;
    let old_status = revision.status.clone();
    let (mut reviews, mut authors, mut void) = (Vec::new(), Vec::new(), None);
    let mut update_void = None;
    for action in &wanted.order {
        match action {
            Action::Review(review) => {
                let Some((_, authority)) = authorities.iter().find(|(known, _)| known == review)
                else {
                    continue;
                };
                let database = &request.context.database;
                let on = (authority.as_slice(), review_diff.as_ref());
                let updates = reviewer_updates(database, *review, revision, facts, on).await?;
                reviews.push((*review, transaction_phid(), updates));
            }
            Action::Update if update.is_some() => {
                // shouldRequestReviewAfterUpdate(), on the status the actions
                // before left; drafts stay drafts.
                if matches!(
                    revision.status.as_str(),
                    "needs-revision" | "changes-planned" | "abandoned"
                ) {
                    let status = if facts.should_broadcast {
                        "needs-review"
                    } else {
                        "draft"
                    };
                    status.clone_into(&mut revision.status);
                }
                if !is_new {
                    update_void = plan_void(request, revision, Vec::new(), actor)
                        .await?
                        .map(|(reviewers, force)| (transaction_phid(), reviewers, force));
                }
            }
            Action::Author(action) => {
                let by = (actor, old_status.as_str());
                let (planned, voids) = plan_author(request, *action, (revision, facts), by).await?;
                authors.push(planned);
                void = void.or(voids);
            }
            // applyInternalEffects(): whether the revision was accepted is
            // read as the actions before left it.
            Action::Close if closes => {
                let was_accepted = revision.status == "accepted";
                "published".clone_into(&mut revision.status);
                broadcast(facts);
                let properties = vec![
                    ("wasAcceptedBeforeClose".to_owned(), json!(was_accepted)),
                    ("draft.broadcast".to_owned(), json!(true)),
                ];
                close = Some((transaction_phid(), properties));
            }
            Action::Commandeer => {
                if let Some(old_author) = old_author.take() {
                    commandeer = Some(plan_commandeer(
                        (revision, facts),
                        &before,
                        (actor, old_author, wanted.new_author.clone()),
                    ));
                }
            }
            Action::Reviewers if ordered => {
                // A refused edit stays for plan_lists() to report.
                if let Some(Ok(ReviewerEdit::Values(old, new))) = &reviewer_edit {
                    let (old, new) = (old.clone(), new.clone());
                    let planned = reviewers::apply(revision, &mut facts.reviewers, old, new);
                    facts
                        .inserted_reviewers
                        .extend(planned.inserted.iter().cloned());
                    reviewer_edit = Some(Ok(ReviewerEdit::Applied(planned)));
                }
            }
            _ => {}
        }
    }
    Ok((
        reviews,
        (authors, void),
        commandeer,
        close,
        reviewer_edit,
        update_void,
    ))
}

/// The inline state, closing, buildable status and AI change
/// transactions, and the properties they set.
type StateEdits = (
    Option<(usize, inline_state::Planned)>,
    Option<String>,
    Option<BuildableStatus>,
    Vec<ai_change::Planned>,
    Vec<(String, Value)>,
);

/// The transactions which set states: the inline state the first comment,
/// inline comment, update or `inline.done` expands (`expandTransaction()`)
/// with the `inline.done` states, closing and a buildable's status.
async fn plan_states(
    request: &ApiRequest<'_>,
    wanted: &mut Wanted,
    (revision, facts): (&mut Revision, &mut Facts),
    (actor, is_new): (&str, bool),
    (source, commit): (&Source, Option<&close_by_commit::Commit>),
    close: Option<ActorClose>,
) -> Result<StateEdits, MethodError> {
    // An inline state requires CAN_EDIT (`getLegacyRequiredCapabilities()`),
    // even without effect.
    if !wanted.inline_done.is_empty() && !can_edit(request, revision).await? {
        return Err(MethodError::Unsupported("edits the actor may not make"));
    }
    let states = inline_state::Wanted {
        explicit: &wanted.inline_done,
        explicit_first: wanted.state_explicit_first,
    };
    let inline_state = match wanted.state_trigger {
        Some(at) if !is_new => inline_state::plan(request, revision, actor, &states)
            .await?
            .map(|state| (at, state)),
        _ => None,
    };
    // So does the pending states' transaction.
    if inline_state.is_some() && !can_edit(request, revision).await? {
        return Err(MethodError::Unsupported("edits the actor may not make"));
    }
    let mut properties = Vec::new();
    // "Request Review" broadcasts the revision (`setShouldBroadcast()`),
    // before or after closing (`applyInternalEffects()` in order), which
    // sets properties too; no other action with it sets one.
    let position = |action| wanted.order.iter().position(|known| *known == action);
    let request_review = position(Action::Author(AuthorAction::RequestReview));
    let requests_first = match (request_review, position(Action::Close)) {
        (Some(request), Some(close)) => request < close,
        _ => true,
    };
    if request_review.is_some() && requests_first {
        properties.push(("draft.broadcast".to_owned(), json!(true)));
    }
    let close = match (commit, close) {
        // Closing a closed revision has no effect.
        (Some(commit), _) if commit.was_closed => None,
        (Some(_), _) if wanted.close => {
            properties.extend(plan_close_by_commit(request, revision, facts).await?);
            Some(transaction_phid())
        }
        (_, Some((phid, edits))) => {
            properties.extend(edits);
            Some(phid)
        }
        _ => None,
    };
    if request_review.is_some() && !requests_first {
        properties.push(("draft.broadcast".to_owned(), json!(true)));
    }
    let buildable = match wanted.buildable.take() {
        Some((buildable_phid, new)) => {
            let (old, edit) = plan_buildable(facts, &buildable_phid, new.as_deref())?;
            properties.push(edit);
            Some(BuildableStatus {
                phid: transaction_phid(),
                buildable_phid,
                old,
                new,
            })
        }
        None => None,
    };
    // PHP's refusal is explained for a Conduit call or a comment form
    // whose only other transaction is a comment: no other transaction type
    // can add its errors to the validation exception.
    let explains = matches!(source, Source::Conduit | Source::Web { .. })
        && wanted.order == [Action::AiChange]
        && wanted.ai_change.len() == 1
        && wanted.inlines.is_empty()
        && wanted.inline_done.is_empty()
        && wanted
            .comment
            .as_deref()
            .is_none_or(|comment| !comment.trim().is_empty());
    // Each is validated against the revision before the edit; a request's
    // property is then the one the approval writes on
    // (`applyInternalEffects()` in order).
    let mut ai_change = Vec::new();
    let mut requested: Option<Value> = None;
    for edit in &wanted.ai_change {
        let (planned, (key, mut data)) =
            ai_change::plan(request, (revision, facts), edit, (actor, explains)).await?;
        match (&requested, edit) {
            (Some(request_data), ai_change::Wanted::Approve(_)) => {
                data = ai_change::approved(request_data, &data);
            }
            (_, ai_change::Wanted::Request(_)) => requested = Some(data.clone()),
            _ => {}
        }
        properties.push((key, data));
        ai_change.push(planned);
    }
    Ok((inline_state, close, buildable, ai_change, properties))
}

/// The custom fields with an effect.
async fn plan_custom_fields(
    request: &ApiRequest<'_>,
    wanted: &Wanted,
    revision: &Revision,
    actor: &str,
) -> Result<Vec<custom_fields::Planned>, MethodError> {
    let mut planned = Vec::new();
    for field in &wanted.custom_fields {
        match custom_fields::plan(request, revision, field, (actor, wanted.from_web)).await? {
            Some(edit) => planned.push(edit),
            None if !wanted.continues => return Err(MethodError::Unsupported(NO_EFFECT)),
            None => {}
        }
    }
    Ok(planned)
}

/// How an edit is made.
struct Editor {
    /// Where it comes from.
    source: Source,
    /// Whether it publishes the actor's draft inline comments (the comment
    /// form).
    drafts: bool,
    /// What the omnipotent actor acts as (`setActingAsPHID()`).
    acting_as: Option<String>,
    /// The commit closing the revision (`setIsCloseByCommit()`).
    commit: Option<close_by_commit::Commit>,
    /// Whether a web edit drops what has no effect, to say what PHP's
    /// no-effect dialog lists, without writing; the web forms' editor
    /// otherwise raises an error for what has no effect.
    reports_no_effect: bool,
    /// Whether policies which exclude the actor are planned and marked
    /// ([`excluded_policies()`]) rather than left to PHP.
    reports_excluded: bool,
}

impl Editor {
    /// An edit of the `transactions` of a call.
    fn of_request(source: Source, drafts: bool) -> Self {
        Self {
            source,
            drafts,
            acting_as: None,
            commit: None,
            reports_no_effect: false,
            reports_excluded: false,
        }
    }
}

async fn plan(
    request: &ApiRequest<'_>,
    finder: Option<FileFinder>,
    editor: Editor,
) -> Result<Plan, MethodError> {
    let explains = editor.source == Source::Conduit && editor.acting_as.is_none();
    // `getRawConduitTransactions()` comes first, before the identifier.
    if explains
        && let Some(error) = phab_conduit::edit::transactions_error(request.value("transactions"))
    {
        return Err(error);
    }
    let is_new = is_creation(request)?;
    // `getConduitTransactions()` checks every type, once the revision is
    // loaded, before it reads any value.
    if explains
        && let Some(error) = invalid_type(request)
        && (is_new || load_revision(request).await.is_ok())
    {
        return Err(error);
    }
    let drafts = editor.drafts;
    let planned = match wanted(request, (is_new, editor.drafts), &editor.source) {
        Ok(mut wanted) => {
            wanted.reports_excluded = editor.reports_excluded;
            plan_wanted(request, finder, editor, (wanted, is_new)).await
        }
        Err(error) => Err(error),
    };
    if explains
        && !is_new
        && matches!(
            planned,
            Err(MethodError::Unsupported("policies which exclude the actor"))
        )
        && only_policies(request)
    {
        return Err(excluded_policies_error(request, finder, drafts).await);
    }
    // `newObjectFromIdentifier()` comes before the transactions are read.
    if planned.is_err() && explains && !is_new {
        match load_revision(request).await {
            Err(MethodError::Unsupported(
                "revisions the viewer can't see" | "creations and unusual identifiers",
            )) => {
                return Err(missing_revision(request).await?);
            }
            Err(error) => return Err(error),
            Ok(_) => {}
        }
    }
    match planned {
        // What the editor leaves to PHP may be an edit PHP refuses, whose
        // answer Rust gives when it knows all of its errors; valid edits
        // never get there, so they don't validate twice (nor ask BMO
        // twice).
        Err(MethodError::Unsupported(reason)) if explains => {
            refusals::check(request, is_new).await?;
            Err(MethodError::Unsupported(reason))
        }
        planned => planned,
    }
}

/// Whether the call's transactions are only policy changes and comments
/// without remarkup effects, whose validation is only the policies'.
fn only_policies(request: &ApiRequest<'_>) -> bool {
    let Some(Value::Array(transactions)) = request.value("transactions") else {
        return false;
    };
    transactions.iter().all(|transaction| {
        match (
            transaction.get("type").and_then(Value::as_str),
            transaction.get("value"),
        ) {
            (Some("view" | "edit"), Some(Value::String(_))) => true,
            (Some("comment"), Some(Value::String(text))) => is_inert(request, text),
            _ => false,
        }
    })
}

/// PHP's validation errors for the policies of an edit which take their
/// capability away from the actor (`validatePolicyTransaction()`), the
/// view policy's first; an edit planned without error otherwise is left
/// to PHP, as before.
async fn excluded_policies_error(
    request: &ApiRequest<'_>,
    finder: Option<FileFinder>,
    drafts: bool,
) -> MethodError {
    let unsupported = MethodError::Unsupported("policies which exclude the actor");
    let mut editor = Editor::of_request(Source::Conduit, drafts);
    editor.reports_excluded = true;
    let wanted = match wanted(request, (false, drafts), &Source::Conduit) {
        Ok(mut wanted) => {
            wanted.reports_excluded = true;
            wanted
        }
        Err(error) => return error,
    };
    let plan = match plan_wanted(request, finder, editor, (wanted, false)).await {
        Ok(plan) => plan,
        Err(error) => return error,
    };
    let mut excluded: Vec<policies::Kind> = plan
        .actions
        .policies
        .iter()
        .filter(|edit| edit.excludes)
        .map(|edit| edit.kind)
        .collect();
    if excluded.is_empty() {
        return unsupported;
    }
    excluded.sort_by_key(|kind| *kind != policies::Kind::View);
    let errors: Vec<String> = excluded
        .into_iter()
        .map(|kind| {
            let capability = match kind {
                policies::Kind::View => "view",
                policies::Kind::Edit => "edit",
            };
            format!(
                "You can not select this {capability} policy, because you would no longer be \
                 able to {capability} the object."
            )
        })
        .collect();
    phab_conduit::edit::validation_error(&errors)
}

/// The edit types of the revision edit engine, in the order of its fields
/// (`getConduitTransactions()` lists them in its exception).
const EDIT_TYPES: &[&str] = &[
    "update",
    "inline",
    "inline.done",
    "ai-change.request",
    "title",
    "author",
    "summary",
    "testPlan",
    "reviewers.add",
    "reviewers.remove",
    "reviewers.set",
    "repositoryPHID",
    "parents.add",
    "parents.remove",
    "parents.set",
    "children.add",
    "children.remove",
    "children.set",
    "plan-changes",
    "request-review",
    "close",
    "reopen",
    "ai-change.approve",
    "abandon",
    "accept",
    "reclaim",
    "reject",
    "commandeer",
    "resign",
    "draft",
    "view",
    "edit",
    "projects.add",
    "projects.remove",
    "projects.set",
    "subscribers.add",
    "subscribers.remove",
    "subscribers.set",
    "phabricator:auditors",
    "bugzilla.bug-id",
    "uplift.request",
    "comment",
];

/// PHP's exception for a transaction of a type the engine doesn't have,
/// when every transaction is well formed (PHP's other exceptions come
/// first, and are left as they were).
fn invalid_type(request: &ApiRequest<'_>) -> Option<MethodError> {
    let raw = phab_conduit::edit::raw_transactions(request).ok()?;
    phab_conduit::edit::check_types(&raw, EDIT_TYPES).err()
}

/// Plans the `wanted` transactions.
#[expect(
    clippy::too_many_lines,
    reason = "the editor's steps in PHP's order, from validation to publication"
)]
async fn plan_wanted(
    request: &ApiRequest<'_>,
    finder: Option<FileFinder>,
    editor: Editor,
    (mut wanted, is_new): (Wanted, bool),
) -> Result<Plan, MethodError> {
    let explains = editor.source == Source::Conduit && editor.acting_as.is_none();
    let (source, drafts, commit) = (editor.source, editor.drafts, editor.commit);
    let (actor, edit_policy) = actor_phid(request, editor.acting_as)?;
    wanted.continues = source.continues_on_no_effect() || editor.reports_no_effect;
    let (mut revision, mut facts, old_texts) =
        load_target(request, &mut wanted, (is_new, explains), &actor).await?;
    for edit in &wanted.ai_change {
        ai_change::check_readable(Some(edit), is_new)?;
    }
    let by = (drafts, source.saves_without_effect(), actor.as_str());
    let inlines = plan_inlines(request, &mut wanted, (&revision, &facts), by).await?;
    let mut subscription = plan_subscription(
        request,
        &revision,
        &mut facts,
        (&wanted, &old_texts),
        &actor,
    )
    .await?;
    if wanted.support_comment.is_some() && subscription.is_none() {
        return Err(MethodError::Unsupported(NO_SUPPORT));
    }
    let by = (actor.as_str(), commit.is_some());
    let (reviews, (author_actions, void), commandeer, close, reviewer_edit, update_void) =
        plan_review_actions(request, &wanted, (&mut revision, &mut facts), by).await?;
    let (inline_state, close, buildable, ai_change, property_edits) = plan_states(
        request,
        &mut wanted,
        (&mut revision, &mut facts),
        (&actor, is_new),
        (&source, commit.as_ref()),
        close,
    )
    .await?;
    let (title, texts) = plan_fields(request, &wanted, &mut revision, &old_texts).await?;
    let (reviewer_edit, subscriber_edit, tag_edit) = plan_lists(
        request,
        (&mut wanted, reviewer_edit),
        &mut subscription,
        (&mut revision, &mut facts),
        &actor,
    )
    .await?;
    let custom = plan_custom_fields(request, &wanted, &revision, &actor).await?;
    let (links, file_edit) =
        plan_remarkup(request, finder, (&wanted, &revision, is_new), &source).await?;
    let commit_link = close_by_commit::plan_link(request, &revision, commit.as_ref()).await?;
    let mute = mute::plan(&wanted, &mut facts, &actor)?;
    let policy_edits = policies::plan(request, &wanted, (&mut revision, &facts)).await?;
    // The update's internal effects come after every check of the edit.
    let update = plan_update(
        request,
        &wanted,
        (&mut revision, &facts),
        update_void,
        commit.as_ref(),
    )
    .await?;
    let early = close_by_commit::early_properties(&wanted);
    let wrong_builds = close_by_commit::plan_warnings(&wanted);
    let properties = final_properties(&facts, update.as_ref(), (early, property_edits))?;
    let status = plan_status(request, &mut revision);
    let actions = Actions {
        order: wanted.order,
        reviews,
        authored: author_actions,
        void,
        title,
        texts,
        update,
        reviewer_edit,
        subscriber_edit,
        tag_edit,
        close,
        buildable,
        inline_state,
        custom_fields: custom,
        ai_change,
        wrong: wrong_builds.0,
        wrong_builds: wrong_builds.1,
        commit_edge: commit_link.as_ref().map(|link| link.phid.clone()),
        commit_close: commit.as_ref().map(close_by_commit::Commit::close_metadata),
        mute,
        policies: policy_edits,
        commandeer,
    };
    let diff = close_by_commit::herald_diff(commit.as_ref(), actions.update.is_some());
    let parts = Parts {
        dropped: std::mem::take(&mut wanted.dropped),
        source,
        actor,
        edit_policy,
        properties,
        is_new,
        subscription,
        actions,
        links,
        commit_link,
        file_edit,
        comment: wanted.comment.map(new_comment),
        inlines,
        status,
    };
    Box::pin(finish_plan(request, parts, (revision, facts), diff)).await
}

/// The planned edit, before its order, Herald and the publish tasks.
struct Parts {
    dropped: Vec<(Action, &'static str)>,
    source: Source,
    actor: String,
    edit_policy: String,
    properties: Option<String>,
    is_new: bool,
    subscription: Option<Subscription>,
    actions: Actions,
    links: Vec<Link>,
    commit_link: Option<Link>,
    file_edit: Option<files::Planned>,
    comment: Option<(String, String, String)>,
    inlines: inlines::Inlines,
    status: Option<(String, String)>,
}

/// The order of the transactions, Herald (which reads `diff`, the changesets
/// of a new diff not saved yet) and the publish tasks of the planned edit.
async fn finish_plan(
    request: &ApiRequest<'_>,
    parts: Parts,
    (mut revision, mut facts): (Revision, Facts),
    diff: Option<&[(String, phab_diff::Changeset)]>,
) -> Result<Plan, MethodError> {
    let database = &request.context.database;
    let (actor, source, is_new) = (parts.actor, parts.source, parts.is_new);
    let (actions, links, comment) = (parts.actions, parts.links, parts.comment);
    // The engine's `core:create` comes first.
    let create = is_new.then(transaction_phid);
    let applied_phids = applied_order(
        (create.as_ref(), parts.subscription.as_ref(), &actions),
        (&links, parts.file_edit.as_ref()),
        (
            comment.as_ref().map(|(_, phid, _)| phid),
            parts.inlines.phids(),
            parts.status.as_ref().map(|(phid, _)| phid),
        ),
    );
    // An edit of nothing with an effect, which the editor saves and
    // publishes all the same when it continues on no effect.
    if applied_phids.is_empty() && !source.saves_without_effect() {
        return Err(MethodError::Unsupported(NO_EFFECT));
    }
    let merge_checks = plan_merge_checks(request, &revision, &actions, &links).await?;
    let mut input = herald_input(
        (&actor, is_new, &source),
        &actions,
        parts.subscription.as_ref(),
    );
    input.diff = diff;
    // The comment comes before the inline comments (`applied_order()`).
    input.comments = Some(
        comment
            .iter()
            .map(|(text, _, _)| text.clone())
            .chain(parts.inlines.texts())
            .collect(),
    );
    let published = publication(request, &mut revision, &mut facts, &input, &applied_phids).await?;
    let via = (actor.as_str(), source.constant());
    let must_encrypt = &published.must_encrypt;
    let tasks = link_tasks(database, links, via, must_encrypt).await?;
    let commit_link = parts.commit_link.into_iter().collect();
    let commit_link = link_tasks(database, commit_link, via, must_encrypt)
        .await?
        .pop();
    Ok(Plan {
        source,
        actor,
        edit_policy: parts.edit_policy,
        properties: parts.properties,
        create,
        group_id: random::random_characters(32),
        subscription: parts.subscription,
        actions,
        links: tasks,
        commit_link,
        file_edit: parts.file_edit,
        merge_checks,
        comment,
        inlines: parts.inlines,
        status: parts.status,
        applied_phids,
        rules: published.rules,
        transcript: published.transcript,
        herald_header: published.herald_header,
        worker_data: published.worker_data,
        herald: published.herald,
        herald_remembered: published.herald_remembered,
        revision,
        dropped: parts.dropped,
        capture: None,
    })
}

/// The inline comments the edit publishes, on the revision before the
/// edit (an update doesn't move them): those of its `inline` transactions,
/// or the actor's drafts. Their texts join the edit's. `continues` when
/// the comment form's editor continues on no effect.
async fn plan_inlines(
    request: &ApiRequest<'_>,
    wanted: &mut Wanted,
    (revision, facts): (&Revision, &Facts),
    (drafts, continues, actor): (bool, bool, &str),
) -> Result<inlines::Inlines, MethodError> {
    let planned = if drafts {
        let planned = inlines::drafts(request, revision, actor).await?;
        // newAutomaticCommentTransactions() come before the comment.
        wanted.comment_position = planned.planned.len();
        planned
    } else {
        inlines::plan(request, revision, &wanted.inlines, actor).await?
    };
    if wanted.empty_comment && planned.planned.is_empty() {
        if inline_state::has_pending(request, revision, actor).await? {
            // Inline comments with pending states make an inline state
            // transaction (`newInlineStateTransaction()`), and the form
            // posts no comment then: the states are the edit, which
            // subscribes no one. They always change (a pending state is
            // never the new one).
        } else if continues {
            // PHP's editor drops the comment without effect, but only after
            // it implied the actor's subscription (`applyImplicitCC()`), as
            // for the edit form's empty comment; with nothing else, the
            // revision is saved and published all the same.
            wanted.form_comment = true;
        } else {
            // PHP's editor finds the comment without effect: alone, the form
            // explains it in a dialog. Even an empty comment subscribes its
            // author (`isCommentTransaction()`): PHP then asks whether to
            // apply that alone.
            if implies_subscription(&request.context.database, revision, facts, actor).await? {
                return Err(MethodError::Unsupported(EMPTY_COMMENT_SUBSCRIBES));
            }
            return Err(MethodError::Unsupported(EMPTY_COMMENT));
        }
    }
    // getLegacyRequiredCapabilities(): CAN_EDIT, or a policy exception.
    if !planned.planned.is_empty() && !can_edit(request, revision).await? {
        return Err(MethodError::Unsupported("edits the actor may not make"));
    }
    wanted.inline_texts = planned.texts();
    Ok(planned)
}

/// Inserts a transaction without a comment on the edited revision.
async fn insert_transaction(
    request: &ApiRequest<'_>,
    plan: &Plan,
    connection: &mut phab_db::sqlx::MySqlConnection,
    row: (&str, &str, &str, &str, &str),
) -> Result<(), MethodError> {
    let object = plan.revision.phid.as_str();
    insert_transaction_on(request, plan, object, connection, row).await
}

/// Inserts a transaction without a comment on `object`.
async fn insert_transaction_on(
    request: &ApiRequest<'_>,
    plan: &Plan,
    object: &str,
    connection: &mut phab_db::sqlx::MySqlConnection,
    (phid, kind, old, new, metadata): (&str, &str, &str, &str, &str),
) -> Result<(), MethodError> {
    if let Some(capture) = &plan.capture
        && object == plan.revision.phid.as_str()
    {
        capture
            .lock()
            .map_err(MethodError::internal)?
            .push(PreviewTransaction {
                phid: phid.to_owned(),
                kind: kind.to_owned(),
                old: old.to_owned(),
                new: new.to_owned(),
                metadata: metadata.to_owned(),
                comment: None,
            });
        return Ok(());
    }
    let database = &request.context.database;
    let table = match Phid::new(object).phid_type() {
        PhidType::COMMIT => database.table("audit", "audit_transaction"),
        _ => database.table("differential", "differential_transaction"),
    };
    phab_db::sqlx::query(&format!(
        "INSERT INTO {table} (phid, authorPHID, objectPHID, viewPolicy, editPolicy, \
         commentPHID, commentVersion, transactionType, oldValue, newValue, contentSource, \
         metadata, dateCreated, dateModified) VALUES (?, ?, ?, 'public', ?, NULL, 0, ?, ?, ?, \
         ?, ?, ?, ?)"
    ))
    .bind(phid)
    .bind(&plan.actor)
    .bind(object)
    .bind(&plan.edit_policy)
    .bind(kind)
    .bind(old)
    .bind(new)
    .bind(plan.source.serialized())
    .bind(metadata)
    .bind(request.now)
    .bind(request.now)
    .execute(&mut *connection)
    .await?;
    Ok(())
}

/// The metadata of a transaction of the edit's group: `entries`, then
/// `core.create` for a new revision (`setIsCreateTransaction()`).
fn group_metadata(plan: &Plan, entries: Value) -> String {
    let mut metadata = match entries {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    if plan.create.is_some() {
        metadata.insert("core.create".to_owned(), json!(true));
    }
    metadata.insert("core.groupID".to_owned(), json!(plan.group_id));
    php::json_encode(&Value::Object(metadata))
}

/// `$object->save()` of a new revision (`initializeNewRevision()` and the
/// edit's internal effects). Returns its ID.
async fn insert_revision(
    request: &ApiRequest<'_>,
    plan: &Plan,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<i64, MethodError> {
    let database = &request.context.database;
    let revision = &plan.revision;
    let update = plan
        .actions
        .update
        .as_ref()
        .ok_or_else(|| MethodError::internal("a new revision without a diff"))?;
    let text = |field| {
        plan.actions
            .texts
            .iter()
            .find(|(known, ..)| *known == field)
            .map(|(_, _, _, new)| new.as_str())
            .unwrap_or_default()
    };
    let id = phab_db::sqlx::query(&format!(
        "INSERT INTO {} (title, phid, status, summary, testPlan, authorPHID, \
         lastReviewerPHID, lineCount, dateCreated, dateModified, attached, mailKey, branchName, \
         viewPolicy, editPolicy, repositoryPHID, properties, activeDiffPHID) VALUES (?, ?, ?, \
         ?, ?, ?, NULL, ?, ?, ?, '[]', ?, NULL, ?, ?, ?, ?, ?)",
        database.table("differential", "differential_revision")
    ))
    .bind(&revision.title)
    .bind(revision.phid.as_str())
    .bind(&revision.status)
    .bind(text(TextField::Summary))
    .bind(text(TextField::TestPlan))
    .bind(&plan.actor)
    .bind(update.diff.line_count)
    .bind(request.now)
    .bind(request.now)
    .bind(random::random_characters(40))
    .bind(&revision.view_policy)
    .bind(&revision.edit_policy)
    .bind(&update.diff.repository_phid)
    .bind(&plan.properties)
    .bind(&update.diff.phid)
    .execute(&mut *connection)
    .await?
    .last_insert_id();
    i64::try_from(id).map_err(MethodError::internal)
}

/// Writes the planned edit in one transaction. A new revision gets its ID.
/// The edge editor's cycle exception, once everything else applied:
/// Conduit answers it; the forms' error pages are PHP's.
fn refuse_cycles(plan: &Plan) -> Result<(), MethodError> {
    match plan.links.iter().find_map(|(link, _)| link.cycle.clone()) {
        Some(cycle) if plan.source == Source::Conduit => {
            Err(phab_conduit::pager::core_error(cycle))
        }
        Some(_) => Err(MethodError::Unsupported("dependency cycles")),
        None => Ok(()),
    }
}

async fn write(request: &ApiRequest<'_>, plan: &mut Plan) -> Result<(), MethodError> {
    refuse_cycles(plan)?;
    let database = &request.context.database;
    let now = request.now;
    let mut transaction = database.pool().begin().await?;
    let connection = &mut *transaction;
    if plan.create.is_some() {
        let id = insert_revision(request, plan, connection).await?;
        plan.revision.id = id;
        set_monogram(&mut plan.worker_data, id);
    } else {
        phab_db::sqlx::query(&format!(
            "UPDATE {} SET status = ?, title = ?, authorPHID = ?, viewPolicy = ?, editPolicy = ?, \
             properties = COALESCE(?, properties), dateModified = ? WHERE id = ?",
            database.table("differential", "differential_revision")
        ))
        .bind(&plan.revision.status)
        .bind(&plan.revision.title)
        .bind(plan.revision.author_phid.as_ref().map(Phid::as_str))
        .bind(&plan.revision.view_policy)
        .bind(&plan.revision.edit_policy)
        .bind(&plan.properties)
        .bind(now)
        .bind(plan.revision.id)
        .execute(&mut *connection)
        .await?;
        if let Some(update) = &plan.actions.update {
            update::write_revision(request, plan, update, connection).await?;
        }
    }
    let plan = &*plan;
    let revision = &plan.revision;
    write_transactions(request, plan, connection).await?;
    let mut links: Vec<&Link> = plan.links.iter().map(|(link, _)| link).collect();
    links.extend(plan.commit_link.iter().map(|(link, _)| link));
    links.extend(plan.actions.mute.iter());
    for link in links {
        write_edges(request, plan, link, connection).await?;
    }
    if let Some(update) = &plan.actions.update {
        update::write_final(request, plan, update, connection).await?;
    }
    if let Some((phid, old)) = &plan.status {
        // populateTransaction() sets no group.
        let (old, new) = (
            php::json_encode(&json!(old)),
            php::json_encode(&json!(revision.status)),
        );
        let row = (
            phid.as_str(),
            "differential.revision.status",
            &*old,
            &*new,
            "[]",
        );
        insert_transaction(request, plan, connection, row).await?;
    }
    // didCommitTransactions(), in the order of the transactions: the
    // inverse edits of the edges (the stack's at its place, the remarkup's
    // after the actions) and the new diff's view states.
    let order = &plan.actions.order;
    let position = |action| order.iter().position(|known| *known == action);
    let stack_first = matches!(
        (position(Action::Stack), position(Action::Update)),
        (Some(stack), Some(update)) if stack < update
    );
    let (stack, rest) = plan.actions.split_links(&plan.links);
    let stack: Vec<&Link> = stack.iter().map(|(link, _)| link).collect();
    let mut after: Vec<&Link> = if stack_first {
        for link in &stack {
            write_inverse_edits(request, plan, link, connection).await?;
        }
        Vec::new()
    } else {
        stack
    };
    if let Some(update) = &plan.actions.update {
        update::write_buildable_messages(request, plan, update, connection).await?;
        update::write_view_states(request, plan, update, connection).await?;
    }
    after.extend(rest.iter().map(|(link, _)| link));
    after.extend(plan.commit_link.iter().map(|(link, _)| link));
    after.extend(plan.actions.mute.iter());
    for link in after {
        write_inverse_edits(request, plan, link, connection).await?;
    }
    herald_actions::write_effects(request, plan, connection).await?;
    write_buildable_nudges(request, plan, connection).await?;
    for check in &plan.merge_checks {
        match check {
            MergeCheck::Stack(phid) => {
                merge_checks::queue(request, connection, std::slice::from_ref(phid)).await?;
            }
            MergeCheck::Diff(phid, diff) => {
                merge_checks::queue_diff(request, connection, phid, diff).await?;
            }
        }
    }
    let transcript_id = write_herald(request, plan, connection).await?;
    herald_actions::write(request, plan, transcript_id, connection).await?;
    queue_publishing(request, plan, connection).await?;
    transaction.commit().await?;
    Ok(())
}

/// The transactions of the edit with their effects, up to the comments, in
/// the order PHP saves them.
async fn write_transactions(
    request: &ApiRequest<'_>,
    plan: &Plan,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    let metadata = group_metadata(plan, json!({}));
    if let Some(phid) = &plan.create {
        let row = (phid.as_str(), "core:create", "null", "null", &*metadata);
        insert_transaction(request, plan, connection, row).await?;
    }
    // In the order PHP saves them (`applied_order()`): an implicit CC
    // first, the actions with the stack's edge, then a subscription of
    // mentions alone and the remarkup's edges. The edge transactions are
    // saved with the others, before the comment; the edges and the inverse
    // edits come with the external effects.
    let subscription = plan.subscription.as_ref();
    if let Some(subscription) = subscription.filter(|subscription| subscription.first) {
        write_subscription(request, plan, subscription, &metadata, connection).await?;
    }
    write_actions(request, plan, &metadata, connection).await?;
    let (_, remarkup) = plan.actions.split_links(&plan.links);
    if let Some(subscription) = subscription.filter(|subscription| !subscription.first) {
        write_subscription(request, plan, subscription, &metadata, connection).await?;
    }
    for (link, _) in remarkup {
        write_link_transaction(request, plan, link, connection).await?;
    }
    if let Some(edit) = &plan.file_edit {
        files::write(request, plan, edit, connection).await?;
    }
    write_comments(request, plan, &metadata, connection).await?;
    Ok(())
}

/// An author's action, followed by the void of "Request Review"
/// (`expandTransaction()`).
async fn write_author(
    request: &ApiRequest<'_>,
    plan: &Plan,
    (action, metadata): (AuthorAction, &str),
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    let actions = plan.actions.authored.iter();
    for author in actions.filter(|(known, ..)| *known == action) {
        write_author_action(request, plan, author, metadata, connection).await?;
    }
    if let Some((phid, reviewers, force)) = &plan.actions.void
        && action == AuthorAction::RequestReview
    {
        write_void(request, plan, (phid, reviewers, force), connection).await?;
    }
    Ok(())
}

/// The transactions of the actions and field edits, with their effects.
async fn write_actions(
    request: &ApiRequest<'_>,
    plan: &Plan,
    metadata: &str,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    let state = plan.actions.inline_state.as_ref();
    for (index, action) in plan.actions.order.iter().enumerate() {
        if let Some((_, state)) = state.filter(|(at, _)| *at == index) {
            inline_state::write(request, plan, state, connection).await?;
        }
        if let Action::Author(action) = action {
            write_author(request, plan, (*action, metadata), connection).await?;
            continue;
        }
        // The stack's edge transaction; its edges and the inverse edits
        // come with the links' external effects.
        if *action == Action::Stack {
            let (stack, _) = plan.actions.split_links(&plan.links);
            for (link, _) in stack {
                write_link_transaction(request, plan, link, connection).await?;
            }
            continue;
        }
        write_action(request, plan, *action, metadata, connection).await?;
    }
    if let Some((_, state)) = state.filter(|(at, _)| *at >= plan.actions.order.len()) {
        inline_state::write(request, plan, state, connection).await?;
    }
    Ok(())
}

/// The summary or test plan, and its transaction.
async fn write_text(
    request: &ApiRequest<'_>,
    plan: &Plan,
    (field, phid, old, new): &(TextField, String, String, String),
    metadata: &str,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    phab_db::sqlx::query(&format!(
        "UPDATE {} SET {} = ? WHERE id = ?",
        request
            .context
            .database
            .table("differential", "differential_revision"),
        field.column()
    ))
    .bind(new)
    .bind(plan.revision.id)
    .execute(&mut *connection)
    .await?;
    let (old, new) = (php::json_encode(&json!(old)), php::json_encode(&json!(new)));
    let row = (
        phid.as_str(),
        field.transaction_type(),
        &*old,
        &*new,
        metadata,
    );
    insert_transaction(request, plan, connection, row).await
}

/// The metadata of the `update` transaction: the edit form's diff is the
/// value its `update` field starts with, a default transaction
/// (`setIsDefaultTransaction()`).
fn update_metadata(plan: &Plan, metadata: &str) -> String {
    let commit = plan
        .actions
        .update
        .as_ref()
        .and_then(|update| update.commit_phid.as_ref());
    if let Some(commit) = commit {
        group_metadata(
            plan,
            json!({"isCommitUpdate": true, "commitPHIDs": [commit]}),
        )
    } else if plan.source == Source::EditForm {
        group_metadata(plan, json!({"core.default": true}))
    } else {
        metadata.to_owned()
    }
}

/// The transaction of one action, and its effect.
async fn write_action(
    request: &ApiRequest<'_>,
    plan: &Plan,
    action: Action,
    metadata: &str,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    let database = &request.context.database;
    let revision = &plan.revision;
    let actions = &plan.actions;
    match action {
        Action::Update => {
            if let Some(update) = &actions.update {
                let metadata = update_metadata(plan, metadata);
                update::write_transaction(request, plan, update, &metadata, connection).await?;
            }
        }
        Action::Review(kind) => {
            for (review, phid, updates) in
                actions.reviews.iter().filter(|(known, ..)| *known == kind)
            {
                let row = (
                    phid.as_str(),
                    review.transaction_type(),
                    "false",
                    "true",
                    metadata,
                );
                insert_transaction(request, plan, connection, row).await?;
                write_reviewers(request, plan, *review, updates, connection).await?;
            }
        }
        Action::Custom(_) | Action::Buildable | Action::Close | Action::AiChange => {
            write_metadata_action(request, plan, action, connection).await?;
        }
        Action::Wrong | Action::WrongBuilds | Action::CommitEdge => {
            close_by_commit::write_action(request, plan, action, connection).await?;
        }
        Action::Mute => mute::write(request, plan, connection).await?,
        Action::Commandeer => write_commandeer(request, plan, metadata, connection).await?,
        Action::Policy(kind) => policies::write(request, plan, kind, connection).await?,
        Action::Title => {
            if let Some((phid, old)) = &actions.title {
                let (old, new) = (
                    php::json_encode(&json!(old)),
                    php::json_encode(&json!(revision.title)),
                );
                let row = (
                    phid.as_str(),
                    "differential.revision.title",
                    &*old,
                    &*new,
                    metadata,
                );
                insert_transaction(request, plan, connection, row).await?;
            }
        }
        Action::Text(field) => {
            // The edit form's remarkup control posts `{}`, which decodes to
            // an empty list.
            let form_metadata = matches!(plan.source, Source::EditForm)
                .then(|| group_metadata(plan, json!({"remarkup.control": []})));
            let metadata = form_metadata.as_deref().unwrap_or(metadata);
            for text in actions.texts.iter().filter(|(known, ..)| *known == field) {
                write_text(request, plan, text, metadata, connection).await?;
            }
        }
        Action::Reviewers => {
            if let Some(edit) = &actions.reviewer_edit {
                let (old, new) = (reviewers::encode(&edit.old), reviewers::encode(&edit.new));
                let row = (
                    edit.phid.as_str(),
                    "differential.revision.reviewers",
                    &*old,
                    &*new,
                    metadata,
                );
                insert_transaction(request, plan, connection, row).await?;
                reviewers::write(
                    connection,
                    database,
                    revision.phid.as_str(),
                    edit,
                    request.now,
                )
                .await?;
            }
        }
        Action::Subscribers => {
            if let Some(edit) = &actions.subscriber_edit {
                write_subscription(request, plan, edit, metadata, connection).await?;
            }
        }
        Action::Projects => {
            if let Some(edit) = &actions.tag_edit {
                tags::write(request, plan, edit, connection).await?;
            }
        }
        // Written with their void, and with the links.
        Action::Author(_) | Action::Stack => {}
    }
    Ok(())
}

/// The commandeering transaction, then the reviewers it swaps.
async fn write_commandeer(
    request: &ApiRequest<'_>,
    plan: &Plan,
    metadata: &str,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    let Some(commandeer) = &plan.actions.commandeer else {
        return Ok(());
    };
    let (kind, new_author) = match &commandeer.new_author {
        Some(author) => ("differential.revision.author", author),
        None => ("differential.revision.commandeer", &plan.actor),
    };
    let (old, new) = (
        php::json_encode(&json!(commandeer.old_author)),
        php::json_encode(&json!(new_author)),
    );
    let row = (commandeer.phid.as_str(), kind, &*old, &*new, metadata);
    insert_transaction(request, plan, connection, row).await?;
    if let Some(swap) = &commandeer.swap {
        let (old, new) = (reviewers::encode(&swap.old), reviewers::encode(&swap.new));
        let row = (
            swap.phid.as_str(),
            "differential.revision.reviewers",
            &*old,
            &*new,
            metadata,
        );
        insert_transaction(request, plan, connection, row).await?;
        let database = &request.context.database;
        let revision = plan.revision.phid.as_str();
        reviewers::write(connection, database, revision, swap, request.now).await?;
    }
    Ok(())
}

/// The transaction of an author action.
async fn write_author_action(
    request: &ApiRequest<'_>,
    plan: &Plan,
    (action, phid, promotes): &PlannedAuthor,
    metadata: &str,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    let promotion = promotes.then(|| group_metadata(plan, json!({"promotion.source": "author"})));
    let row = (
        phid.as_str(),
        action.transaction_type(),
        "false",
        "true",
        promotion.as_deref().unwrap_or(metadata),
    );
    insert_transaction(request, plan, connection, row).await
}

/// The transaction of an action with its own metadata: closing, a
/// buildable's status, a custom field, an AI change.
async fn write_metadata_action(
    request: &ApiRequest<'_>,
    plan: &Plan,
    action: Action,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    let actions = &plan.actions;
    match action {
        Action::Custom(field) => {
            let edits = actions.custom_fields.iter();
            for edit in edits.filter(|edit| edit.field() == field) {
                custom_fields::write(request, plan, edit, connection).await?;
            }
        }
        Action::Buildable => {
            if let Some(edit) = &actions.buildable {
                let entries = json!({"harbormaster:buildablePHID": edit.buildable_phid});
                let metadata = group_metadata(plan, entries);
                let (old, new) = (
                    php::json_encode(&json!(edit.old)),
                    php::json_encode(&json!(edit.new)),
                );
                let row = (
                    edit.phid.as_str(),
                    "harbormaster:buildable",
                    &*old,
                    &*new,
                    &*metadata,
                );
                insert_transaction(request, plan, connection, row).await?;
            }
        }
        Action::AiChange => {
            for edit in &actions.ai_change {
                let metadata = group_metadata(plan, json!({}));
                ai_change::write(request, plan, edit, &metadata, connection).await?;
            }
        }
        Action::Close => {
            if let Some(close) = &actions.close {
                let entries = actions.commit_close.clone().unwrap_or_else(|| json!({}));
                let metadata = group_metadata(plan, entries);
                let kind = "differential.revision.close";
                let row = (close.as_str(), kind, "false", "true", &*metadata);
                insert_transaction(request, plan, connection, row).await?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// The metadata of an edge transaction of the edit's group.
fn edge_metadata(plan: &Plan, edge_type: i64) -> String {
    group_metadata(plan, json!({"edge:type": edge_type}))
}

/// The transaction of a link's edge, in the slim format of edges: the
/// removed and the added PHIDs (`getModernNewEdgeTransactionData()`).
async fn write_link_transaction(
    request: &ApiRequest<'_>,
    plan: &Plan,
    link: &Link,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    let (old, new) = (
        php::json_encode(&json!(link.removed)),
        php::json_encode(&json!(link.added)),
    );
    let metadata = edge_metadata(plan, link.edge_type);
    let row = (link.phid.as_str(), "core:edge", &*old, &*new, &*metadata);
    insert_transaction(request, plan, connection, row).await
}

/// A link's edges, the new ones numbered in the order of their targets.
async fn write_edges(
    request: &ApiRequest<'_>,
    plan: &Plan,
    link: &Link,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    let database = &request.context.database;
    let revision = plan.revision.phid.as_str();
    for removed in &link.removed {
        delete_edge(database, connection, (revision, link.edge_type, removed)).await?;
    }
    for (seq, added) in (0..).zip(&link.added) {
        let edge = (revision, link.edge_type, added.as_str());
        insert_edge(database, connection, edge, seq, request.now).await?;
    }
    Ok(())
}

/// The inverse edit of each other object a link links
/// (`applyInverseEdgeTransactions()`, once the edit is committed): its
/// transaction and the revision's `dateModified`.
async fn write_inverse_edits(
    request: &ApiRequest<'_>,
    plan: &Plan,
    link: &Link,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    let database = &request.context.database;
    let revision = plan.revision.phid.as_str();
    let source = php::json_encode(&json!([revision]));
    // The sub-editors' transactions edit existing objects.
    let inverse = php::json_encode(&json!({
        "edge:type": inverse_edge_type(link.edge_type)?,
        "core.groupID": plan.group_id,
    }));
    for target in &link.targets {
        let phid = target.phid();
        let (old, new) = if target.added {
            ("[]", &*source)
        } else {
            (&*source, "[]")
        };
        let row = (
            target.inverse_phid.as_str(),
            "core:edge",
            old,
            new,
            &*inverse,
        );
        insert_transaction_on(request, plan, phid, connection, row).await?;
        // The audit editor saves commits as they are.
        let Linked::Revision { revision, .. } = &target.object else {
            continue;
        };
        phab_db::sqlx::query(&format!(
            "UPDATE {} SET dateModified = ? WHERE id = ?",
            database.table("differential", "differential_revision")
        ))
        .bind(request.now)
        .bind(revision.id)
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}

/// `PhabricatorUnsubscribedFromObjectEdgeType`.
const UNSUBSCRIBED_FROM_OBJECT: i64 = 24;

/// The inverse of an edge type the editor writes.
fn inverse_edge_type(edge_type: i64) -> Result<i64, MethodError> {
    match edge_type {
        edges::OBJECT_HAS_SUBSCRIBER => Ok(edges::SUBSCRIBED_TO_OBJECT),
        edges::OBJECT_HAS_UNSUBSCRIBER => Ok(UNSUBSCRIBED_FROM_OBJECT),
        edges::OBJECT_HAS_PROJECT => Ok(PROJECT_HAS_OBJECT),
        edges::OBJECT_MENTIONS_OBJECT => Ok(edges::OBJECT_MENTIONED_BY_OBJECT),
        edges::REVISION_DEPENDS_ON_REVISION => Ok(edges::REVISION_DEPENDED_ON_BY_REVISION),
        edges::REVISION_DEPENDED_ON_BY_REVISION => Ok(edges::REVISION_DEPENDS_ON_REVISION),
        reverts::REVERTS => Ok(reverts::REVERTED_BY),
        reverts::REVERTED_BY => Ok(reverts::REVERTS),
        edges::REVISION_HAS_COMMIT => Ok(edges::COMMIT_HAS_REVISION),
        edges::COMMIT_HAS_REVISION => Ok(edges::REVISION_HAS_COMMIT),
        edges::MUTED_BY => Ok(edges::MUTED),
        edges::MUTED => Ok(edges::MUTED_BY),
        _ => Err(MethodError::internal("an edge type without inverse")),
    }
}

/// `PhabricatorEdgeEditor::addEdge()`: the edge, numbered `seq` among its
/// source's new edges, and its inverse, in its destination's database.
async fn insert_edge(
    database: &Database,
    connection: &mut phab_db::sqlx::MySqlConnection,
    (src, edge_type, dst): (&str, i64, &str),
    seq: i64,
    now: i64,
) -> Result<(), MethodError> {
    let inverse = inverse_edge_type(edge_type)?;
    for (src, edge_type, dst, seq) in [(src, edge_type, dst, seq), (dst, inverse, src, 0)] {
        phab_db::sqlx::query(&format!(
            "INSERT INTO {} (src, type, dst, dateCreated, seq, dataID) VALUES (?, ?, ?, ?, ?, \
             NULL) ON DUPLICATE KEY UPDATE dataID = VALUES(dataID)",
            database.table(lists::edge_database(src)?, "edge")
        ))
        .bind(src)
        .bind(edge_type)
        .bind(dst)
        .bind(now)
        .bind(seq)
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}

/// `PhabricatorEdgeEditor::removeEdge()`: the edge and its inverse.
async fn delete_edge(
    database: &Database,
    connection: &mut phab_db::sqlx::MySqlConnection,
    (src, edge_type, dst): (&str, i64, &str),
) -> Result<(), MethodError> {
    let inverse = inverse_edge_type(edge_type)?;
    for (src, edge_type, dst) in [(src, edge_type, dst), (dst, inverse, src)] {
        phab_db::sqlx::query(&format!(
            "DELETE FROM {} WHERE src = ? AND type = ? AND dst = ?",
            database.table(lists::edge_database(src)?, "edge")
        ))
        .bind(src)
        .bind(edge_type)
        .bind(dst)
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}

/// The void transaction and its effect on the reviewers.
async fn write_void(
    request: &ApiRequest<'_>,
    plan: &Plan,
    (phid, reviewers, force): (&str, &[(i64, String)], &[&str]),
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    let database = &request.context.database;
    let metadata = group_metadata(plan, json!({"void.force": force}));
    // mpull() keeps the rows' IDs as keys.
    let new = php::json_encode(&Value::Object(
        reviewers
            .iter()
            .map(|(id, phid)| (id.to_string(), json!(phid)))
            .collect(),
    ));
    let row = (
        phid,
        "differential.revision.void",
        "false",
        &*new,
        &*metadata,
    );
    insert_transaction(request, plan, connection, row).await?;
    phab_db::bind_all(
        phab_db::sqlx::query(&format!(
            "UPDATE {} SET voidedPHID = ? WHERE revisionPHID = ? AND voidedPHID IS NULL AND \
             reviewerPHID IN ({})",
            database.table("differential", "differential_reviewer"),
            phab_db::placeholders(reviewers.len())
        ))
        .bind(&plan.actor)
        .bind(plan.revision.phid.as_str()),
        reviewers.iter().map(|(_, phid)| phid.as_str()),
    )
    .execute(&mut *connection)
    .await?;
    Ok(())
}

/// The publish tasks: the revision's, then the sub-editors'.
async fn queue_publishing(
    request: &ApiRequest<'_>,
    plan: &Plan,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    let database = &request.context.database;
    let publish = |data, object_phid| worker::Task {
        class: "PhabricatorApplicationTransactionPublishWorker",
        data,
        priority: worker::PRIORITY_ALERTS,
        object_phid: Some(object_phid),
    };
    let revision = plan.revision.phid.as_str();
    let data = php::json_encode(&plan.worker_data);
    worker::schedule_task(connection, database, publish(&data, revision), request.now).await?;
    for (link, data) in plan.links.iter().chain(&plan.commit_link) {
        for (target, data) in link.targets.iter().zip(data) {
            let target = target.phid();
            worker::schedule_task(connection, database, publish(data, target), request.now).await?;
        }
    }
    Ok(())
}

/// The comment, then the inline comments (with the group's `metadata`),
/// and `markReviewerComments()`.
async fn write_comments(
    request: &ApiRequest<'_>,
    plan: &Plan,
    metadata: &str,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    if let Some((text, phid, comment_phid)) = &plan.comment {
        let metadata = group_metadata(plan, plan.source.comment_metadata());
        write_comment(
            request,
            plan,
            (text, phid, comment_phid),
            &metadata,
            connection,
        )
        .await?;
    }
    if !plan.inlines.planned.is_empty() {
        inlines::write(request, plan, metadata, connection).await?;
    }
    if plan.comment.is_some() || !plan.inlines.planned.is_empty() {
        mark_reviewer_comments(request, plan, connection).await?;
    }
    Ok(())
}

/// The comment and its transaction.
async fn write_comment(
    request: &ApiRequest<'_>,
    plan: &Plan,
    (text, phid, comment_phid): (&str, &str, &str),
    metadata: &str,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    if let Some(capture) = &plan.capture {
        capture
            .lock()
            .map_err(MethodError::internal)?
            .push(PreviewTransaction {
                phid: phid.to_owned(),
                kind: "core:comment".to_owned(),
                old: "null".to_owned(),
                new: "null".to_owned(),
                metadata: metadata.to_owned(),
                comment: Some((comment_phid.to_owned(), text.to_owned())),
            });
        return Ok(());
    }
    let database = &request.context.database;
    let now = request.now;
    let revision = &plan.revision;
    phab_db::sqlx::query(&format!(
        "INSERT INTO {} (phid, authorPHID, objectPHID, viewPolicy, editPolicy, commentPHID, \
         commentVersion, transactionType, oldValue, newValue, contentSource, metadata, \
         dateCreated, dateModified) VALUES (?, ?, ?, 'public', ?, ?, 1, 'core:comment', 'null', \
         'null', ?, ?, ?, ?)",
        database.table("differential", "differential_transaction")
    ))
    .bind(phid)
    .bind(&plan.actor)
    .bind(revision.phid.as_str())
    .bind(&plan.edit_policy)
    .bind(comment_phid)
    .bind(plan.source.serialized())
    .bind(metadata)
    .bind(now)
    .bind(now)
    .execute(&mut *connection)
    .await?;
    phab_db::sqlx::query(&format!(
        "INSERT INTO {} (phid, transactionPHID, authorPHID, viewPolicy, editPolicy, \
         commentVersion, content, contentSource, isDeleted, dateCreated, dateModified, \
         revisionPHID, changesetID, isNewFile, lineNumber, lineLength, fixedState, hasReplies, \
         replyToCommentPHID, attributes) VALUES (?, ?, ?, 'public', ?, 1, ?, ?, 0, ?, ?, NULL, \
         NULL, 0, 0, 0, NULL, 0, NULL, '[]')",
        database.table("differential", "differential_transaction_comment")
    ))
    .bind(comment_phid)
    .bind(phid)
    .bind(&plan.actor)
    .bind(&plan.actor)
    .bind(text)
    .bind(plan.source.serialized())
    .bind(now)
    .bind(now)
    .execute(&mut *connection)
    .await?;
    Ok(())
}

/// `markReviewerComments()`: the actor commented on the active diff.
async fn mark_reviewer_comments(
    request: &ApiRequest<'_>,
    plan: &Plan,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    let database = &request.context.database;
    let revision = &plan.revision;
    if let Some(diff) = &revision.active_diff_phid {
        phab_db::sqlx::query(&format!(
            "UPDATE {} SET lastCommentDiffPHID = ? WHERE revisionPHID = ? AND reviewerPHID = ?",
            database.table("differential", "differential_reviewer")
        ))
        .bind(diff.as_str())
        .bind(revision.phid.as_str())
        .bind(&plan.actor)
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}

/// The reviewer rows a review writes (`applyReviewerEffect()`).
async fn write_reviewers(
    request: &ApiRequest<'_>,
    plan: &Plan,
    review: Review,
    updates: &[ReviewerUpdate],
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    let database = &request.context.database;
    let revision = &plan.revision;
    for update in updates {
        if update.insert {
            phab_db::sqlx::query(&format!(
                "INSERT INTO {} (revisionPHID, reviewerPHID, reviewerStatus, dateCreated, \
                 dateModified, lastActionDiffPHID, lastCommentDiffPHID, lastActorPHID, \
                 voidedPHID, options) VALUES (?, ?, ?, ?, ?, ?, NULL, ?, NULL, ?)",
                database.table("differential", "differential_reviewer")
            ))
            .bind(revision.phid.as_str())
            .bind(&update.reviewer)
            .bind(review.status())
            .bind(request.now)
            .bind(request.now)
            .bind(revision.active_diff_phid.as_ref().map(Phid::as_str))
            .bind(&plan.actor)
            .bind(&update.options)
            .execute(&mut *connection)
            .await?;
            continue;
        }
        phab_db::sqlx::query(&format!(
            "UPDATE {} SET reviewerStatus = ?, dateModified = ?, \
             lastActionDiffPHID = COALESCE(?, lastActionDiffPHID), \
             lastActorPHID = IF(?, ?, lastActorPHID), voidedPHID = NULL, options = ? \
             WHERE revisionPHID = ? AND reviewerPHID = ?",
            database.table("differential", "differential_reviewer")
        ))
        .bind(review.status())
        .bind(request.now)
        .bind(revision.active_diff_phid.as_ref().map(Phid::as_str))
        .bind(update.status_changed)
        .bind(&plan.actor)
        .bind(&update.options)
        .bind(revision.phid.as_str())
        .bind(&update.reviewer)
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}

/// A `core:subscribers` transaction and its edges
/// (`PhabricatorSubscriptionsEditor::save()`): who it subscribes loses
/// their "unsubscribed" edge, who it unsubscribes gets one.
async fn write_subscription(
    request: &ApiRequest<'_>,
    plan: &Plan,
    subscription: &Subscription,
    metadata: &str,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    let (old, new) = (&subscription.old, &subscription.new);
    let (old_value, new_value) = (php::json_encode(&json!(old)), php::json_encode(&json!(new)));
    let row = (
        subscription.phid.as_str(),
        "core:subscribers",
        &*old_value,
        &*new_value,
        metadata,
    );
    insert_transaction(request, plan, connection, row).await?;
    write_subscription_edges(request, plan, subscription, connection).await
}

/// The subscription's edges: `PhabricatorEdgeEditor` numbers the new edges
/// of each source.
async fn write_subscription_edges(
    request: &ApiRequest<'_>,
    plan: &Plan,
    subscription: &Subscription,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    let database = &request.context.database;
    let revision = plan.revision.phid.as_str();
    let (old, new) = (&subscription.old, &subscription.new);
    let changes = lists::minus(new, old)
        .into_iter()
        .map(|phid| {
            (
                phid,
                edges::OBJECT_HAS_UNSUBSCRIBER,
                edges::OBJECT_HAS_SUBSCRIBER,
            )
        })
        .chain(lists::minus(old, new).into_iter().map(|phid| {
            (
                phid,
                edges::OBJECT_HAS_SUBSCRIBER,
                edges::OBJECT_HAS_UNSUBSCRIBER,
            )
        }));
    for (seq, (phid, gone, added)) in (0_i64..).zip(changes) {
        delete_edge(database, connection, (revision, gone, &phid)).await?;
        insert_edge(
            database,
            connection,
            (revision, added, &phid),
            seq,
            request.now,
        )
        .await?;
    }
    Ok(())
}

/// The transcript, the rules' applied state and the saved header.
/// The transcript, the rules' bookkeeping and the saved header. Returns the
/// transcript's ID, which the Herald editor's transactions name.
async fn write_herald(
    request: &ApiRequest<'_>,
    plan: &Plan,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<u64, MethodError> {
    let database = &request.context.database;
    let revision = &plan.revision;
    let transcript = &plan.transcript;
    let transcript_id = phab_db::sqlx::query(&format!(
        "INSERT INTO {} (phid, time, host, duration, objectPHID, dryRun, objectTranscript, \
         ruleTranscripts, conditionTranscripts, applyTranscripts, garbageCollected) VALUES \
         (?, ?, ?, ?, ?, 0, ?, ?, ?, ?, 0)",
        database.table("herald", "herald_transcript")
    ))
    .bind(Phid::generate(PhidType::HERALD_TRANSCRIPT, None).as_str())
    .bind(request.now)
    .bind(&request.context.hostname)
    .bind(transcript.duration)
    .bind(&transcript.object_phid)
    .bind(&transcript.object_transcript)
    .bind(&transcript.rule_transcripts)
    .bind(&transcript.condition_transcripts)
    .bind(&transcript.apply_transcripts)
    .execute(&mut *connection)
    .await?
    .last_insert_id();
    // applyEffects(): rules repeating on every edit or on change forget
    // where they applied; those repeating the first time or on change
    // remember where they applied now.
    let forget: Vec<&str> = plan
        .rules
        .iter()
        .filter(|rule| rule.repetition_policy != "first")
        .map(|rule| rule.id.as_str())
        .collect();
    if !forget.is_empty() {
        phab_db::bind_all(
            phab_db::sqlx::query(&format!(
                "DELETE FROM {} WHERE phid = ? AND ruleID IN ({})",
                database.table("herald", "herald_ruleapplied"),
                phab_db::placeholders(forget.len())
            ))
            .bind(revision.phid.as_str()),
            forget.iter().copied(),
        )
        .execute(&mut *connection)
        .await?;
    }
    for rule_id in &plan.herald_remembered {
        phab_db::sqlx::query(&format!(
            "INSERT IGNORE INTO {} (phid, ruleID) VALUES (?, ?)",
            database.table("herald", "herald_ruleapplied")
        ))
        .bind(revision.phid.as_str())
        .bind(rule_id)
        .execute(&mut *connection)
        .await?;
    }
    phab_db::sqlx::query(&format!(
        "INSERT INTO {} (phid, header) VALUES (?, ?) ON DUPLICATE KEY UPDATE header = \
         VALUES(header)",
        database.table("herald", "herald_savedheader")
    ))
    .bind(revision.phid.as_str())
    .bind(&plan.herald_header)
    .execute(&mut *connection)
    .await?;
    Ok(transcript_id)
}

/// Why a buildable's status isn't published: the revision has it already.
const BUILDABLE_UNCHANGED: &str = "buildable statuses the revision has";

/// `getBuildableStatus()` of the buildable `phid` in the revision's
/// `buildables` property, and the property once `setBuildableStatus()`
/// sets it to `new`.
fn plan_buildable(
    facts: &Facts,
    phid: &str,
    new: Option<&str>,
) -> Result<(Option<String>, (String, Value)), MethodError> {
    let unusual = || MethodError::Unsupported("unusual revision properties");
    let properties = facts.properties.as_ref().ok_or_else(unusual)?;
    // A value which isn't an array starts over; an empty one is PHP's
    // empty array.
    let as_map = |value: Option<&Value>| match value {
        Some(Value::Object(map)) => Ok(map.clone()),
        Some(Value::Array(list)) if !list.is_empty() => Err(unusual()),
        _ => Ok(Map::new()),
    };
    let mut buildables = as_map(properties.get("buildables"))?;
    let mut buildable = as_map(buildables.get(phid))?;
    let old = match buildable.get("status") {
        None | Some(Value::Null) => None,
        Some(Value::String(status)) => Some(status.clone()),
        Some(_) => return Err(unusual()),
    };
    if old.as_deref() == new {
        return Err(MethodError::Unsupported(BUILDABLE_UNCHANGED));
    }
    buildable.insert("status".to_owned(), json!(new));
    buildables.insert(phid.to_owned(), Value::Object(buildable));
    Ok((old, ("buildables".to_owned(), Value::Object(buildables))))
}

/// `PhabricatorHarbormasterApplication`'s PHID, which Harbormaster's
/// daemons act as.
const HARBORMASTER_APP: &str = "PHID-APPS-PhabricatorHarbormasterApplication";

/// A request of the daemons' omnipotent viewer on revision `id`.
fn daemon_request(context: &Context, id: i64, now: i64) -> ApiRequest<'_> {
    let mut params = Map::new();
    params.insert("objectIdentifier".to_owned(), json!(id));
    ApiRequest {
        context,
        user: None,
        viewer: phab_policy::Viewer::omnipotent(),
        params,
        strictly_typed: true,
        now,
        writes: phab_auth::Writes::Allowed,
    }
}

/// Plans an edit of the daemons acting as `acting_as` on revision `id`,
/// and writes it when `write_it`.
async fn daemon_edit(
    context: &Context,
    (id, acting_as): (i64, &str),
    wanted: Wanted,
    (now, write_it): (i64, bool),
) -> Result<(), MethodError> {
    let request = daemon_request(context, id, now);
    let editor = Editor {
        source: Source::Daemon,
        drafts: false,
        acting_as: Some(acting_as.to_owned()),
        commit: None,
        reports_no_effect: false,
        reports_excluded: false,
    };
    let mut plan = plan_wanted(&request, None, editor, (wanted, false)).await?;
    if write_it {
        write(&request, &mut plan).await?;
    }
    Ok(())
}

/// `DifferentialBuildableEngine::publishBuildable()`, once Harbormaster
/// decided to publish the buildable `buildable_phid` (automatic, done
/// building) of a diff of revision `revision_id`: when the revision's
/// status of the buildable isn't `status` already, the
/// `harbormaster:buildable` transaction setting it, applied as the
/// Harbormaster application by the omnipotent viewer, with the daemons'
/// content source, at `now`. Only plans it unless `write_it`. What isn't
/// ported is [`MethodError::Unsupported`], before anything is written.
pub async fn publish_buildable(
    context: &Context,
    revision_id: i64,
    (buildable_phid, status): (&str, Option<&str>),
    (now, write_it): (i64, bool),
) -> Result<(), MethodError> {
    let wanted = Wanted {
        order: vec![Action::Buildable],
        buildable: Some((buildable_phid.to_owned(), status.map(str::to_owned))),
        ..Wanted::default()
    };
    match daemon_edit(
        context,
        (revision_id, HARBORMASTER_APP),
        wanted,
        (now, write_it),
    )
    .await
    {
        Err(MethodError::Unsupported(BUILDABLE_UNCHANGED)) => Ok(()),
        result => result,
    }
}

pub use files::{FileFinder, FilesFuture};

/// Plans and writes the edit the `objectIdentifier` and `transactions` of
/// `request` ask for, as made from `source`: `differential.revision.edit`
/// for [`Source::Conduit`], the forms of the web interface (the comment
/// form, the subscribe action) for [`Source::Web`], once they made their
/// transactions Conduit ones. Without `files`, references to files are
/// left to PHP. [`MethodError::Unsupported`] comes before anything is
/// written. Returns the method's result.
pub async fn apply(
    request: &ApiRequest<'_>,
    files: Option<FileFinder>,
    source: Source,
) -> Result<Value, MethodError> {
    let mut plan = plan(request, files, Editor::of_request(source, false)).await?;
    write(request, &mut plan).await?;
    Ok(result(&plan))
}

/// The edit of `PhabricatorFileUICurtainAttachController` (`mode`
/// `attach`) and `PhabricatorFileDetachController` (`detach`): a lone
/// `core:file` transaction of `file` on the revision of the request's
/// `objectIdentifier`, made from a web form whose editor continues on no
/// effect. The callers checked that the actor sees the revision and the
/// file; the transaction needs no capability (`TYPE_FILE`).
pub async fn apply_file_change(
    request: &ApiRequest<'_>,
    (file, mode): (&str, &str),
) -> Result<Value, MethodError> {
    let editor = Editor::of_request(Source::EditForm, false);
    let wanted = Wanted {
        file_change: Some((file.to_owned(), mode.to_owned())),
        from_web: true,
        ..Wanted::default()
    };
    let mut plan = plan_wanted(request, None, editor, (wanted, false)).await?;
    write(request, &mut plan).await?;
    Ok(result(&plan))
}

/// What [`plan_comment_support()`] reports when a comment edit has no
/// support transaction.
const NO_SUPPORT: &str = "comment edits without support transactions";

/// The support transactions of a comment edit, planned
/// ([`plan_comment_support()`]) and not written yet.
pub struct CommentSupport(Plan);

/// The edit `PhabricatorApplicationTransactionCommentEditor::applyEdit()`
/// makes after saving a new version of a comment of the revision of the
/// request's `objectIdentifier`, from `old` to `new`: the revision
/// editor's support transactions (`getExpandedSupportTransactions()`),
/// the actor's implicit CC and the subscription of the users the new text
/// mentions and the old one didn't, applied by a web editor which
/// continues on no effect. `None` when there is none, as PHP then applies
/// nothing. Texts with other remarkup effects (references, files) are
/// [`MethodError::Unsupported`]. Nothing is written.
///
/// # Errors
///
/// What isn't ported, before anything is written.
pub async fn plan_comment_support(
    request: &ApiRequest<'_>,
    (old, new): (&str, &str),
) -> Result<Option<CommentSupport>, MethodError> {
    if !mentions_only_users(&request.context.config, new) {
        return Err(MethodError::Unsupported("comments with remarkup effects"));
    }
    let editor = Editor::of_request(Source::EditForm, false);
    let wanted = Wanted {
        support_comment: Some((old.to_owned(), new.to_owned())),
        from_web: true,
        ..Wanted::default()
    };
    match plan_wanted(request, None, editor, (wanted, false)).await {
        Ok(plan) => Ok(Some(CommentSupport(plan))),
        Err(MethodError::Unsupported(NO_SUPPORT)) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Writes the support transactions [`plan_comment_support()`] planned.
///
/// # Errors
///
/// Database errors.
pub async fn write_comment_support(
    request: &ApiRequest<'_>,
    support: CommentSupport,
) -> Result<(), MethodError> {
    let mut plan = support.0;
    write(request, &mut plan).await
}

/// Whether the only remarkup effect of `text` is mentioning users: no
/// object reference, file, dependency or revert.
pub fn mentions_only_users(config: &phab_core::Config, text: &str) -> bool {
    let engine = phab_remarkup::phabricator::engine(crate::markup::engine_config(config));
    let prepared = engine.prepare(text.as_bytes(), phab_remarkup::Mode::Html);
    prepared.object_references().is_empty()
        && prepared.file_attach_intent_ids().is_empty()
        && dependencies::depends_on(text).is_empty()
        && monograms::REVERTS.parse(text).is_empty()
}

/// [`apply()`] for the comment form, which also publishes the actor's
/// draft inline comments (`newAutomaticCommentTransactions()`): an empty
/// comment is only kept when there is none.
pub async fn apply_with_drafts(
    request: &ApiRequest<'_>,
    files: Option<FileFinder>,
    source: Source,
) -> Result<Value, MethodError> {
    let mut plan = plan(request, files, Editor::of_request(source, true)).await?;
    write(request, &mut plan).await?;
    Ok(result(&plan))
}

/// A transaction of a comment form's preview, as the edit would save it
/// on the revision: its PHID, type, old and new values and metadata
/// (encoded), and for the comment, its PHID and text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewTransaction {
    /// The transaction's PHID, which PHP's preview doesn't have.
    pub phid: String,
    /// `transactionType`.
    pub kind: String,
    /// `oldValue`, encoded.
    pub old: String,
    /// `newValue`, encoded.
    pub new: String,
    /// `metadata`, encoded.
    pub metadata: String,
    /// The comment's PHID and text.
    pub comment: Option<(String, String)>,
}

/// The transactions PHP's comment form previews
/// (`applyTransactions()` with `setIsPreview()`): those
/// [`apply_with_drafts()`] would save on the revision before the status
/// one, in order, without the effects which come after (the status, the
/// edges' inverse edits, Herald, publishing). The edit runs in a database
/// transaction which is rolled back, its transactions and comment kept
/// instead of saved: nothing is written. A preview continues on no effect
/// (`filterTransactions()`) and an empty comment alone previews nothing.
/// The viewer's draft inline comments are kept as their transactions
/// (the caller draws them apart, as `PHUIDiffInlineCommentPreviewListView`
/// does); previews of new diffs, new revisions and file references are
/// left to PHP.
pub async fn preview(
    request: &ApiRequest<'_>,
    files: Option<FileFinder>,
    source: Source,
) -> Result<Vec<PreviewTransaction>, MethodError> {
    let mut plan = match plan(request, files, Editor::of_request(source, true)).await {
        Ok(plan) => plan,
        Err(MethodError::Unsupported(EMPTY_COMMENT)) => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    if plan.create.is_some() || plan.actions.update.is_some() || plan.file_edit.is_some() {
        return Err(MethodError::Unsupported(
            "previews of new diffs, revisions and file references",
        ));
    }
    plan.capture = Some(std::sync::Mutex::new(Vec::new()));
    let mut transaction = request.context.database.pool().begin().await?;
    write_transactions(request, &plan, &mut transaction).await?;
    transaction.rollback().await?;
    let captured = plan.capture.take().unwrap_or_default();
    let mut captured = captured.into_inner().map_err(MethodError::internal)?;
    // `sortTransactions()` of the Differential editor: the bare comment
    // after the others, then the inline comments.
    let rank = |transaction: &PreviewTransaction| match transaction.kind.as_str() {
        "core:comment" => 1,
        "differential:inline" => 2,
        _ => 0,
    };
    captured.sort_by_key(rank);
    Ok(captured)
}

/// What PHP's comment form finds without effect in the edit
/// [`apply_with_drafts()`] leaves to PHP as such ([`EMPTY_COMMENT`] aside):
/// the list edits without effect, in the form's order, whether another
/// transaction has an effect, and whether the comment has text. Nothing is
/// written. `None` when nothing is without effect; edits with other
/// transactions than the review and revision actions, the lists and the
/// comment are left to PHP.
pub async fn comment_no_effect(
    request: &ApiRequest<'_>,
    files: Option<FileFinder>,
    source: Source,
) -> Result<Option<NoEffect>, MethodError> {
    let mut editor = Editor::of_request(source, true);
    editor.reports_no_effect = true;
    let plan = plan(request, files, editor).await?;
    let explained = |action: &Action| {
        matches!(
            action,
            Action::Review(_)
                | Action::Author(_)
                | Action::Close
                | Action::Commandeer
                | Action::Reviewers
                | Action::Subscribers
                | Action::Projects
        )
    };
    if plan.dropped.is_empty() || !plan.actions.order.iter().all(explained) {
        return Ok(None);
    }
    let mut dropped = plan.dropped.clone();
    let position = |action: &Action| plan.actions.order.iter().position(|known| known == action);
    dropped.sort_by_key(|(action, _)| position(action));
    let comment = plan.comment.as_ref().map(|(_, phid, _)| phid);
    let status = plan.status.as_ref().map(|(phid, _)| phid);
    let any_effect = plan
        .applied_phids
        .iter()
        .any(|phid| Some(phid) != comment && Some(phid) != status);
    Ok(Some(NoEffect {
        descriptions: dropped.into_iter().map(|(_, text)| text).collect(),
        any_effect,
        has_comment: comment.is_some(),
    }))
}

/// The policies of a web form's edit which would take their capability
/// away from the actor (`validatePolicyTransaction()`'s errors), as
/// transaction types in the editor's order (the view policy's first), when
/// they are the only reason [`apply()`] leaves the edit to PHP: every other
/// check of the edit passes. Nothing is written. An empty list when no
/// policy excludes the actor.
pub async fn excluded_policies(
    request: &ApiRequest<'_>,
    files: Option<FileFinder>,
    source: Source,
) -> Result<Vec<&'static str>, MethodError> {
    let mut editor = Editor::of_request(source, false);
    editor.reports_excluded = true;
    let plan = plan(request, files, editor).await?;
    let mut excluded: Vec<policies::Kind> = plan
        .actions
        .policies
        .iter()
        .filter(|edit| edit.excludes)
        .map(|edit| edit.kind)
        .collect();
    excluded.sort_by_key(|kind| *kind != policies::Kind::View);
    Ok(excluded
        .into_iter()
        .map(policies::Kind::transaction_type)
        .collect())
}

/// The method's result: the revision and every transaction.
fn result(plan: &Plan) -> Value {
    json!({
        "object": {"id": plan.revision.id, "phid": plan.revision.phid.as_str()},
        "transactions": plan
            .applied_phids
            .iter()
            .map(|phid| json!({"phid": phid}))
            .collect::<Vec<_>>(),
    })
}

/// PHP's error for a summary or test plan (the field labeled `name`) which
/// reads as fields of a commit message (`validateMessageCorpus()`), even
/// unchanged; `None` when it doesn't.
pub fn commit_message_fields_error(
    config: &phab_core::Config,
    name: &str,
    text: &str,
) -> Result<Option<String>, MethodError> {
    refusals::corpus_message(config, name, text)
}

/// `DifferentialRevisionUpdateTransaction::validateTransactions()` of an
/// update of `revision` with the diff `phid` (empty when the form posted
/// none): PHP's error, `None` when the update is valid. A diff the actor
/// can't see and no revision has is PHP's policy exception (an error).
pub async fn update_error(
    request: &ApiRequest<'_>,
    revision: &Revision,
    phid: &str,
) -> Result<Option<String>, MethodError> {
    if phid.is_empty() {
        return Ok(Some("Specified diff (\"\") does not exist.".to_owned()));
    }
    refusals::update_error(request, revision, phid).await
}

/// Whether `text` reads as fields of a commit message, which PHP refuses
/// in a summary or a test plan (`validateMessageCorpus()`), even unchanged.
pub fn names_commit_message_fields(
    config: &phab_core::Config,
    text: &str,
) -> Result<bool, MethodError> {
    crate::commit_message::parse::names_fields(config, text)
}

/// `differential.revision.edit`. Without a [`FileFinder`], references to
/// files are left to PHP.
#[derive(Default)]
pub struct RevisionEdit {
    files: Option<FileFinder>,
}

impl RevisionEdit {
    /// The method, which finds referenced files with `files`.
    pub fn with_files(files: FileFinder) -> Self {
        Self { files: Some(files) }
    }
}

impl Method for RevisionEdit {
    fn name(&self) -> &'static str {
        "differential.revision.edit"
    }

    fn params(&self) -> &'static [&'static str] {
        &["transactions", "objectIdentifier"]
    }

    fn application(&self) -> Option<phab_conduit::Application> {
        Some(search::APPLICATION)
    }

    fn execute<'a>(&'a self, request: &'a ApiRequest<'a>) -> MethodFuture<'a> {
        Box::pin(async move { apply(request, self.files, Source::Conduit).await })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_monograms_like_php() {
        assert_eq!(rule_monograms("<1>, <2>"), json!(["H1", "H2"]));
        assert_eq!(rule_monograms("none"), json!([]));
    }
}
