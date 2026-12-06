//! PHP's refusals of a Conduit edit: the
//! `PhabricatorApplicationTransactionValidationException` which
//! `applyTransactions()` raises once every transaction type validated the
//! edit, and the policy exception a diff the actor can't see raises on the
//! way, both answered as `ERR-CONDUIT-CORE` before anything is written.
//!
//! PHP validates every transaction type of the editor, in the order of
//! `getTransactionTypes()` (see [`Kind`]), each with
//! the edit's transactions of that type, possibly none: a new revision
//! without a title, a test plan or a diff is refused even if the edit
//! doesn't name them. The errors of missing fields are dropped on existing
//! revisions (`setContinueOnMissingFields()`).
//!
//! A refusal is answered when every transaction of the call is one whose
//! validation Rust knows entirely: comments and texts without remarkup
//! effects (which would add transactions), the review and author actions,
//! "Close", "Commandeer" and "Reopen" as the defaults, a title, a summary
//! or a test plan, a diff, reviewers added or set as users' PHIDs, and
//! Mozilla's Bugzilla bug ID (which BMO is asked about, as PHP does).
//! Then the errors are PHP's, all of them, in its order. Otherwise, or
//! when the edit is valid, the editor plans it as usual, and leaves the
//! refusals it finds to PHP. The check only runs once the editor left an
//! edit to PHP: valid edits don't validate twice.
//!
//! The same `validateAction()` tells the comment form which actions the
//! viewer may take ([`available_actions()`]): it drops the others.

use phab_conduit::{ApiRequest, MethodError, edit};
use phab_core::{Phid, PhidType};
use serde_json::Value;

use super::{Facts, TextField};
use crate::storage::Revision;

/// A transaction type whose validation is ported, in the order of
/// `getTransactionTypes()`: `newModularTransactionTypes()` lists the
/// descendants of `DifferentialRevisionTransactionType` depth first, each
/// class's children by name (`PhutilSymbolLoader::selectDescendantsOf()`):
/// the actions, the reviews among them last, then the other types. The
/// custom fields (`core:customfield`) come before them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    /// Mozilla's `bugzilla.bug-id` custom field.
    BugId,
    Abandon,
    Close,
    Commandeer,
    PlanChanges,
    Reclaim,
    Reopen,
    RequestReview,
    Accept,
    Reject,
    Resign,
    Reviewers,
    Summary,
    TestPlan,
    Title,
    Update,
    /// `core:comment`, which comes before the modular types and validates
    /// nothing.
    Comment,
}

/// A transaction of the call whose validation is ported.
#[derive(Debug, Clone, PartialEq)]
enum Explained {
    Comment,
    /// A review or author action, or "Close", as the defaults (`true`).
    Action(Kind),
    Title(String),
    Text(TextField, String),
    /// The diff's PHID.
    Update(String),
    /// The reviewers a `reviewers.add` or `reviewers.set` names.
    Reviewers(Vec<String>),
    /// The Bugzilla bug ID set.
    BugId(String),
}

impl Explained {
    fn kind(&self) -> Kind {
        match self {
            Self::BugId(_) => Kind::BugId,
            Self::Comment => Kind::Comment,
            Self::Action(kind) => *kind,
            Self::Title(_) => Kind::Title,
            Self::Text(TextField::Summary, _) => Kind::Summary,
            Self::Text(TextField::TestPlan, _) => Kind::TestPlan,
            Self::Update(_) => Kind::Update,
            Self::Reviewers(_) => Kind::Reviewers,
        }
    }
}

/// The action of an edit type taking `true`.
fn action(kind: &str) -> Option<Kind> {
    Some(match kind {
        "accept" => Kind::Accept,
        "reject" => Kind::Reject,
        "resign" => Kind::Resign,
        "plan-changes" => Kind::PlanChanges,
        "abandon" => Kind::Abandon,
        "request-review" => Kind::RequestReview,
        "reclaim" => Kind::Reclaim,
        "close" => Kind::Close,
        "commandeer" => Kind::Commandeer,
        "reopen" => Kind::Reopen,
        _ => return None,
    })
}

/// The transactions of the call, when every one is explained, at most one
/// of each type, and their remarkup has no effect.
fn explained(request: &ApiRequest<'_>) -> Option<Vec<Explained>> {
    let Some(Value::Array(transactions)) = request.value("transactions") else {
        return None;
    };
    let mut explained: Vec<Explained> = Vec::new();
    for transaction in transactions {
        let kind = transaction.get("type").and_then(Value::as_str)?;
        let value = transaction.get("value")?;
        let item = match (kind, value) {
            ("comment", Value::String(text)) if super::is_inert(request, text) => {
                Explained::Comment
            }
            (kind, Value::Bool(true)) if action(kind).is_some() => Explained::Action(action(kind)?),
            ("title", Value::String(title)) => Explained::Title(title.clone()),
            ("summary" | "testPlan", Value::String(text)) if super::is_inert(request, text) => {
                let field = if kind == "summary" {
                    TextField::Summary
                } else {
                    TextField::TestPlan
                };
                Explained::Text(field, text.clone())
            }
            ("update", value) => Explained::Update(super::update::parse(value).ok()?),
            ("bugzilla.bug-id", Value::String(bug)) => Explained::BugId(bug.clone()),
            ("reviewers.add" | "reviewers.set", Value::Array(items)) => {
                let phids = items
                    .iter()
                    .map(|item| {
                        item.as_str()
                            .filter(|phid| Phid::new(*phid).phid_type() == PhidType::USER)
                            .map(str::to_owned)
                    })
                    .collect::<Option<Vec<String>>>()?;
                Explained::Reviewers(phids)
            }
            _ => return None,
        };
        if explained.iter().any(|known| known.kind() == item.kind()) {
            return None;
        }
        explained.push(item);
    }
    Some(explained)
}

/// The revision as PHP's validation sees it: its facts, the reviewers the
/// actor has authority over, and whether the actor is its author.
struct Target<'a> {
    revision: &'a Revision,
    facts: &'a Facts,
    authority: &'a [String],
    actor: &'a str,
}

impl Target<'_> {
    fn is_author(&self) -> bool {
        self.revision
            .author_phid
            .as_ref()
            .is_some_and(|author| author.as_str() == self.actor)
    }

    fn is_draft(&self) -> bool {
        self.revision.status == "draft"
    }

    /// `getViewerReviewerStatus()`.
    fn actor_status(&self) -> Option<&str> {
        self.revision
            .reviewers
            .iter()
            .find(|reviewer| reviewer.phid.as_str() == self.actor)
            .map(|reviewer| reviewer.status.as_str())
    }

    /// `isViewerReviewerStatusFully()`: the actor reviews, and every review
    /// they have authority over has `status`, not voided and current (or a
    /// sticky accept).
    fn is_fully(&self, status: &str, sticky: bool) -> bool {
        if self.actor_status().is_none() {
            return false;
        }
        let active = self.revision.active_diff_phid.as_ref();
        self.revision
            .reviewers
            .iter()
            .filter(|reviewer| {
                self.authority
                    .iter()
                    .any(|phid| phid == reviewer.phid.as_str())
            })
            .all(|reviewer| {
                reviewer.status == status
                    && reviewer.voided_phid.is_none()
                    && if status == "accepted" {
                        reviewer.is_accepted(active, sticky)
                    } else {
                        active.is_none_or(|diff| {
                            reviewer
                                .last_action_diff_phid
                                .as_ref()
                                .is_none_or(|action| action == diff)
                        })
                    }
            })
    }
}

/// `validateAction()` of the action `kind` on an existing revision: the
/// message of its exception, if any. `secure` says whether the actor is a
/// member of #secure-revision.
fn action_error(
    request: &ApiRequest<'_>,
    kind: Kind,
    target: &Target<'_>,
    secure: bool,
) -> Option<&'static str> {
    match kind {
        Kind::Accept | Kind::Reject | Kind::Resign => review_error(request, kind, target),
        _ => author_error(request, kind, target, secure),
    }
}

/// [`action_error()`] of the reviews (`DifferentialRevisionReviewTransaction`).
fn review_error(request: &ApiRequest<'_>, kind: Kind, target: &Target<'_>) -> Option<&'static str> {
    let config = &request.context.config;
    let closed = target.revision.is_closed();
    let draft = target.is_draft() || !target.facts.should_broadcast;
    let author = target.is_author();
    match kind {
        Kind::Accept if closed => Some(
            "You can not accept this revision because it has already been closed. Only open \
             revisions can be accepted.",
        ),
        Kind::Accept if draft => Some("You can not accept a draft revision."),
        Kind::Accept if author && !config.truthy("differential.allow-self-accept") => Some(
            "You can not accept this revision because you are the revision author. You can only \
             accept revisions you do not own. You can change this behavior by adjusting the \
             \"differential.allow-self-accept\" setting in Config.",
        ),
        Kind::Accept if target.is_fully("accepted", super::sticky_accept(request)) => {
            Some("You can not accept this revision because you have already accepted it.")
        }
        Kind::Reject if closed => Some(
            "You can not request changes to this revision because it has already been closed. \
             You can only request changes to open revisions.",
        ),
        Kind::Reject if author => Some(
            "You can not request changes to this revision because you are the revision author. \
             You can only request changes to revisions you do not own.",
        ),
        Kind::Reject if draft => Some("You can not request changes to a draft revision."),
        Kind::Reject if target.is_fully("rejected", false) => Some(
            "You can not request changes to this revision because you have already requested \
             changes.",
        ),
        Kind::Resign if closed => Some(
            "You can not resign from this revision because it has already been closed. You can \
             only resign from open revisions.",
        ),
        Kind::Resign if target.actor_status() == Some("resigned") => {
            Some("You can not resign from this revision because you have already resigned.")
        }
        Kind::Resign if target.authority.is_empty() => Some(
            "You can not resign from this revision because you are not a reviewer, and do not \
             have authority over any reviewer.",
        ),
        _ => None,
    }
}

/// [`action_error()`] of the author's actions and "Close".
fn author_error(
    request: &ApiRequest<'_>,
    kind: Kind,
    target: &Target<'_>,
    secure: bool,
) -> Option<&'static str> {
    let config = &request.context.config;
    let closed = target.revision.is_closed();
    let author = target.is_author();
    let status = target.revision.status.as_str();
    match kind {
        // A draft may be planned through the API (PHI346).
        Kind::PlanChanges if status == "changes-planned" => Some(
            "You can not request review of this revision because this revision is already \
             under review and the action would have no effect.",
        ),
        Kind::PlanChanges if closed => Some(
            "You can not plan changes to this this revision because it has already been closed.",
        ),
        Kind::PlanChanges if !author => Some(
            "You can not plan changes to this revision because you do not own it. Only the \
             author of a revision can plan changes to it.",
        ),
        Kind::Abandon if closed => Some(
            "You can not abandon this revision because it has already been closed. Only open \
             revisions can be abandoned.",
        ),
        Kind::Abandon if !author && !config.truthy("differential.always-allow-abandon") => Some(
            "You can not abandon this revision because you are not the author. You can only \
             abandon revisions you own. You can change this behavior by adjusting the \
             \"differential.always-allow-abandon\" setting in Config.",
        ),
        Kind::RequestReview if status == "needs-review" => Some(
            "You can not request review of this revision because this revision is already \
             under review and the action would have no effect.",
        ),
        Kind::RequestReview if closed => Some(
            "You can not request review of this revision because it has already been closed. \
             You can only request review of open revisions.",
        ),
        Kind::RequestReview if !author && !secure => Some(
            "You can not request review of this revision because you are not the author of the \
             revision or in the proper permissions group.",
        ),
        // getActorSourceType(): others may only request review of drafts.
        Kind::RequestReview if !author && !target.is_draft() => Some(
            "You can not request review of this revision because you are not the author of the \
             revision and it is not currently a draft.",
        ),
        Kind::Reclaim if status != "abandoned" => Some(
            "You can not reclaim this revision because it has not been abandoned. Only abandoned \
             revisions can be reclaimed.",
        ),
        Kind::Reclaim if !author => Some(
            "You can not reclaim this revision because you are not the revision author. You can \
             only reclaim revisions you own.",
        ),
        Kind::Close if closed => Some(
            "You can not close this revision because it has already been closed. Only open \
             revisions can be closed.",
        ),
        Kind::Close if status != "accepted" => Some(
            "You can not close this revision because it has not been accepted. Revisions must \
             be accepted before they can be closed.",
        ),
        Kind::Close if !author && !config.truthy("differential.always-allow-close") => Some(
            "You can not close this revision because you are not the author. You can only close \
             revisions you own. You can change this behavior by adjusting the \
             \"differential.always-allow-close\" setting in Config.",
        ),
        // Abandoned revisions may be commandeered (PHI985).
        Kind::Commandeer if closed && status != "abandoned" => Some(
            "You can not commandeer this revision because it has already been closed. You can \
             only commandeer open or abandoned revisions.",
        ),
        Kind::Commandeer if author => {
            Some("You can not commandeer this revision because you are already the author.")
        }
        Kind::Reopen if status != "published" => Some(
            "You can not reopen this revision because it is not closed. Only closed revisions \
             can be reopened.",
        ),
        Kind::Reopen if !config.truthy("differential.allow-reopen") => Some(
            "You can not reopen this revision because configuration prevents any revision from \
             being reopened. You can change this behavior by adjusting the \
             \"differential.allow-reopen\" setting in Config.",
        ),
        _ => None,
    }
}

/// An error and whether it is a missing field's (`newRequiredError()`).
type Error = (String, bool);

/// `DifferentialRevisionReviewersTransaction::validateTransactions()` of
/// users added as reviewers: unknown users, and the author, unless
/// `differential.allow-self-accept`.
async fn reviewer_errors(
    request: &ApiRequest<'_>,
    revision: &Revision,
    phids: &[String],
) -> Result<Vec<Error>, MethodError> {
    let old: Vec<&str> = revision
        .reviewers
        .iter()
        .map(|reviewer| reviewer.phid.as_str())
        .collect();
    let mut added: Vec<&String> = Vec::new();
    for phid in phids {
        if !old.contains(&phid.as_str()) && !added.contains(&phid) {
            added.push(phid);
        }
    }
    let wanted: Vec<Phid> = added.iter().map(|phid| Phid::new(phid.as_str())).collect();
    let users = phab_auth::user::load_users_by_phid(&request.context.database, &wanted).await?;
    let self_accept = request
        .context
        .config
        .truthy("differential.allow-self-accept");
    let mut errors = Vec::new();
    for phid in added {
        if !users.iter().any(|user| user.phid.as_str() == phid) {
            errors.push((format!("Reviewer \"{phid}\" is not a valid object."), false));
        } else if revision.author_phid.as_ref().map(Phid::as_str) == Some(phid) && !self_accept {
            errors.push((
                "The author of a revision can not be a reviewer.".to_owned(),
                false,
            ));
        }
    }
    Ok(errors)
}

/// `DifferentialRevisionUpdateTransaction::validateTransactions()` of the
/// diff `phid`, whose query raises the policy exception of a diff the
/// actor can't see.
async fn update_error(
    request: &ApiRequest<'_>,
    revision: &Revision,
    phid: &str,
) -> Result<Option<String>, MethodError> {
    if !crate::diff_search::execute_one_by_phid(request, phid).await? {
        return Ok(Some(format!("Specified diff (\"{phid}\") does not exist.")));
    }
    let database = &request.context.database;
    let sql = format!(
        "SELECT revisionID FROM {} WHERE phid = ?",
        database.table("differential", "differential_diff")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(phid)
        .fetch_one(database.pool())
        .await?;
    let attached = phab_db::rows::opt_int(&row, "revisionID")?.unwrap_or(0);
    if attached == 0 {
        return Ok(None);
    }
    if attached != revision.id {
        return Ok(Some(format!(
            "You can not update this revision with the specified diff (\"{phid}\") because the \
             diff is already attached to another revision."
        )));
    }
    let active = revision.active_diff_phid.as_ref().map(Phid::as_str);
    Ok((active != Some(phid)).then(|| {
        format!(
            "You can not update this revision with the specified diff (\"{phid}\") because this \
             diff is already attached to the revision as an older version of the change."
        )
    }))
}

/// `validateMessageCorpus()` of a summary or a test plan: the fields PHP
/// reads in it as a commit message's.
fn corpus_error(
    request: &ApiRequest<'_>,
    field: TextField,
    text: &str,
) -> Result<Option<String>, MethodError> {
    let keys = crate::commit_message::parse::named_field_keys(&request.context.config, text)?;
    if keys.is_empty() {
        return Ok(None);
    }
    let name = match field {
        TextField::Summary => "Summary",
        TextField::TestPlan => "Test Plan",
    };
    Ok(Some(format!(
        "The value you have entered in \"{name}\" can not be parsed unambiguously when rendered \
         in a commit message. Edit the message so that keywords like \"Summary:\" and \"Test \
         Plan:\" do not appear at the beginning of lines. Parsed keys: {}.",
        keys.join(", ")
    )))
}

/// The errors of one transaction's type, `None` when one isn't known.
/// `secure` says whether the actor is a member of #secure-revision.
async fn transaction_errors(
    request: &ApiRequest<'_>,
    transaction: &Explained,
    (target, secure): (Option<&Target<'_>>, bool),
    (revision, actor): (&Revision, &str),
) -> Result<Option<Vec<Error>>, MethodError> {
    let one = |error: Option<String>| {
        Ok(Some(
            error.map(|error| (error, false)).into_iter().collect(),
        ))
    };
    match transaction {
        Explained::Title(title) if title.len() > super::TITLE_LENGTH => one(Some(
            "Revision title is too long: the maximum length of a revision title is 255 bytes."
                .to_owned(),
        )),
        Explained::Comment | Explained::Title(_) => one(None),
        Explained::Action(kind) => match target {
            Some(target) => one(action_error(request, *kind, target, secure).map(str::to_owned)),
            // Actions of new revisions: only moz-phab's "Plan Changes",
            // which the author may take on the draft.
            None if *kind == Kind::PlanChanges => one(None),
            None => Ok(None),
        },
        Explained::Reviewers(phids) => Ok(Some(reviewer_errors(request, revision, phids).await?)),
        Explained::Text(field, text) => one(corpus_error(request, *field, text)?),
        Explained::Update(phid) => one(update_error(request, revision, phid).await?),
        Explained::BugId(bug) => Ok(super::bugzilla::validate(request, bug, actor)
            .await?
            .map(|found| found.into_iter().map(|error| (error, false)).collect())),
    }
}

/// `isEmptyTextTransaction()` of a field which is empty before the edit.
fn is_empty(new: Option<&String>) -> bool {
    new.is_none_or(String::is_empty)
}

/// The errors of PHP's validation of `transactions`, in its order, or
/// `None` when one isn't known exactly.
async fn errors(
    request: &ApiRequest<'_>,
    transactions: &[Explained],
    (target, is_new): (Option<&Target<'_>>, bool),
    (revision, actor): (&Revision, &str),
) -> Result<Option<Vec<Error>>, MethodError> {
    let mut sorted: Vec<&Explained> = transactions.iter().collect();
    sorted.sort_by_key(|transaction| transaction.kind());
    let title = transactions
        .iter()
        .find_map(|transaction| match transaction {
            Explained::Title(title) => Some(title),
            _ => None,
        });
    let test_plan = transactions
        .iter()
        .find_map(|transaction| match transaction {
            Explained::Text(TextField::TestPlan, text) => Some(text),
            _ => None,
        });
    let mut errors: Vec<Error> = Vec::new();
    let mut test_plan_checked = false;
    let mut title_checked = false;
    // The types without a transaction which validate all the same, at their
    // place: a new revision's test plan and title.
    let ambient = |kind: Kind, errors: &mut Vec<Error>, checked: (&mut bool, &mut bool)| {
        let required = request
            .context
            .config
            .value("differential.require-test-plan-field")
            .is_none_or(phab_core::php::is_truthy);
        if kind >= Kind::TestPlan && !*checked.0 {
            *checked.0 = true;
            if is_new && required && is_empty(test_plan) {
                errors.push((
                    "You must provide a test plan. Describe the actions you performed to verify \
                     the behavior of this change."
                        .to_owned(),
                    true,
                ));
            }
        }
        if kind >= Kind::Title && !*checked.1 {
            *checked.1 = true;
            if is_new && is_empty(title) {
                errors.push(("Revisions must have a title.".to_owned(), true));
            }
        }
    };
    let secure = match target {
        Some(target) if transactions.contains(&Explained::Action(Kind::RequestReview)) => {
            is_secure_member(request, target.actor).await?
        }
        _ => false,
    };
    for transaction in sorted {
        ambient(
            transaction.kind(),
            &mut errors,
            (&mut test_plan_checked, &mut title_checked),
        );
        let found =
            transaction_errors(request, transaction, (target, secure), (revision, actor)).await?;
        let Some(found) = found else {
            return Ok(None);
        };
        errors.extend(found);
    }
    ambient(
        Kind::Update,
        &mut errors,
        (&mut test_plan_checked, &mut title_checked),
    );
    let updates = transactions
        .iter()
        .any(|transaction| matches!(transaction, Explained::Update(_)));
    if !updates && revision.active_diff_phid.is_none() {
        errors.push((
            "You must specify an initial diff when creating a revision.".to_owned(),
            false,
        ));
    }
    Ok(Some(errors))
}

/// `PhabricatorProjectQuery::withMemberPHIDs()` and
/// `withNames(array('secure-revision'))->executeOne()`: whether the actor
/// is a member of #secure-revision.
async fn is_secure_member(request: &ApiRequest<'_>, actor: &str) -> Result<bool, MethodError> {
    let database = &request.context.database;
    let sql = format!(
        "SELECT p.id FROM {} p JOIN {} e ON e.src = p.phid AND e.type = ? AND e.dst = ? \
         WHERE p.name = ?",
        database.table("project", "project"),
        database.table("project", "edge"),
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(phab_db::edges::PROJECT_MATERIALIZED_MEMBER)
        .bind(actor)
        .bind("secure-revision")
        .fetch_all(database.pool())
        .await?;
    match found.len() {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(MethodError::Unsupported("several secure projects")),
    }
}

/// The revision the edit applies to, its facts and the reviewers the
/// actor has authority over; `None` when the editor can't load it (it
/// leaves that to PHP as it would) or authority over its reviewers isn't
/// ported (packages).
async fn load(
    request: &ApiRequest<'_>,
    is_new: bool,
    actor: &str,
) -> Result<Option<(Revision, Facts, Vec<String>)>, MethodError> {
    let (revision, facts) = if is_new {
        let (mut revision, facts) = super::new_revision(request, actor);
        // The new revision's ID is 0 until saved, which no diff names.
        revision.id = -1;
        (revision, facts)
    } else {
        let Ok(revision) = super::load_revision(request).await else {
            return Ok(None);
        };
        let facts = Facts::load(&request.context.database, &revision).await?;
        (revision, facts)
    };
    let reviewer_kinds = [PhidType::USER, PhidType::PROJECT];
    if revision
        .reviewers
        .iter()
        .any(|reviewer| !reviewer_kinds.contains(&reviewer.phid.phid_type()))
    {
        return Ok(None);
    }
    let authority = super::reviewer_authority(&request.context.database, &facts, actor).await?;
    Ok(Some((revision, facts, authority)))
}

/// `isActionAvailable()` of the revision actions `kinds` (`accept`,
/// `reopen`, ...) on the revision of the request's `objectIdentifier`, for
/// its viewer: whether `validateAction()` passes. The comment form drops
/// the others (they have no comment action). `None` when Rust can't tell:
/// actions it doesn't know, revisions the editor can't load.
pub async fn available_actions(
    request: &ApiRequest<'_>,
    kinds: &[&str],
) -> Result<Option<Vec<bool>>, MethodError> {
    let Some(actor) = request.viewer.phid.as_ref().map(Phid::as_str) else {
        return Ok(None);
    };
    let Some(kinds) = kinds
        .iter()
        .map(|kind| action(kind))
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(None);
    };
    let Some((revision, facts, authority)) = load(request, false, actor).await? else {
        return Ok(None);
    };
    let target = Target {
        revision: &revision,
        facts: &facts,
        authority: &authority,
        actor,
    };
    let secure = kinds.contains(&Kind::RequestReview) && is_secure_member(request, actor).await?;
    // Planning changes to a draft is refused from the web (the comment
    // form's validation has no editor, so it fails for drafts too).
    if target.is_draft() && kinds.contains(&Kind::PlanChanges) {
        return Ok(None);
    }
    Ok(Some(
        kinds
            .iter()
            .map(|kind| action_error(request, *kind, &target, secure).is_none())
            .collect(),
    ))
}

/// PHP's refusal of the Conduit edit of the request, when Rust knows all
/// of its errors: `Err` with the answer. `Ok` when the edit is valid or
/// its validation isn't ported, which the editor then plans.
pub(super) async fn check(request: &ApiRequest<'_>, is_new: bool) -> Result<(), MethodError> {
    let Some(actor) = request
        .viewer
        .phid
        .as_ref()
        .map(|phid| phid.as_str().to_owned())
    else {
        return Ok(());
    };
    let Some(transactions) = explained(request) else {
        return Ok(());
    };
    if transactions.is_empty() {
        return Ok(());
    }
    let Some((revision, facts, authority)) = load(request, is_new, &actor).await? else {
        return Ok(());
    };
    let target = Target {
        revision: &revision,
        facts: &facts,
        authority: &authority,
        actor: &actor,
    };
    let target = (!is_new).then_some(&target);
    let Some(errors) = errors(
        request,
        &transactions,
        (target, is_new),
        (&revision, &actor),
    )
    .await?
    else {
        return Ok(());
    };
    // Existing revisions continue on missing fields.
    let errors: Vec<String> = errors
        .into_iter()
        .filter(|(_, missing)| is_new || !missing)
        .map(|(error, _)| error)
        .collect();
    if errors.is_empty() {
        return Ok(());
    }
    Err(edit::validation_error(&errors))
}
