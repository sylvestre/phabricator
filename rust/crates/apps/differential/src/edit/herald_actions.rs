//! The actions of Herald rules which edit the revision
//! (`PhabricatorSubscriptionsHeraldAction`,
//! `DifferentialReviewersHeraldAction`, `PhabricatorProjectHeraldAction`),
//! and those which mail (`PhabricatorMetaMTAEmailHeraldAction`): each logs
//! what it did
//! (`logEffect()`, kept in the transcript) and queues a transaction, which
//! PHP's Herald editor applies after the edit's, as the Herald
//! application (`applyHeraldRules()`).

use phab_conduit::{ApiRequest, MethodError};
use phab_core::{Phid, php};
use phab_db::phpser::{Key, Value as Php};
use phab_db::{edges, rows};
use serde_json::json;

use phab_app_herald::builds;
use phab_app_herald::engine::{Applied, Effect, Rule};

use super::herald_fields::Input;
use super::{Facts, Plan, Subscription};
use crate::storage::Revision;

/// `PhabricatorHeraldApplication`'s PHID, the author of its transactions.
const HERALD_PHID: &str = "PHID-APPS-PhabricatorHeraldApplication";

/// `PhabricatorHeraldContentSource`.
const HERALD_SOURCE: &str = r#"{"source":"herald","params":[]}"#;

/// A transaction an action queues.
enum Entry {
    /// Subscriptions: `combineTransactions()` merges them into the first.
    Subscribers,
    /// Reviewers, with the status each gets, `added` or `blocking`: these
    /// are not merged.
    Reviewers(Vec<(String, String)>),
    /// Tags: edge transactions of one type merge into the first.
    Projects,
}

/// What the actions queued, in order, and the merged subscriptions' `+`
/// and `-` (a later transaction's PHIDs first).
#[derive(Default)]
pub(super) struct Queue {
    entries: Vec<Entry>,
    add: Vec<String>,
    remove: Vec<String>,
    tag: Vec<String>,
    untag: Vec<String>,
    /// `addEmailPHID()`: who gets mail, and who gets it however they
    /// configured their mail.
    email: Vec<String>,
    forced_email: Vec<String>,
    /// `queueWebhook()`: each webhook and the rules calling it, in order.
    webhooks: Vec<(String, Vec<String>)>,
    /// What the effects wrote at once, in order (flags, Review Helper's
    /// task).
    writes: Vec<Write>,
    /// `queueHarbormasterBuildRequest()`: each plan and the rule asking.
    builds: Vec<(builds::Plan, String)>,
}

/// A write an effect makes as it applies, before the transcript.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Write {
    /// A new flag of the rule's author with its color, for the rule.
    Flag {
        owner: String,
        color: Php,
        rule: String,
    },
    /// The flag with this ID removed.
    Unflag(i64),
    /// `ReviewHelperAutoRequestWorker::queueRequest()`.
    ReviewRequest,
}

impl Queue {
    /// Queues a mergeable transaction, the first of its kind.
    fn merged(&mut self, entry: Entry, kind: fn(&Entry) -> bool) {
        if !self.entries.iter().any(kind) {
            self.entries.push(entry);
        }
    }
}

/// `$merged = array_merge($later, $earlier)` of PHIDs.
fn merge(into: &mut Vec<String>, later: &[String]) {
    let mut merged = later.to_vec();
    merged.extend(into.iter().filter(|phid| !later.contains(phid)).cloned());
    *into = merged;
}

/// `mergeTransactions()` of two edge transactions: the later one's PHIDs
/// come after the earlier one's.
fn merge_edges(into: &mut Vec<String>, later: &[String]) {
    for phid in later {
        if !into.contains(phid) {
            into.push(phid.clone());
        }
    }
}

/// A transaction of the Herald editor.
enum Planned {
    Subscription(Subscription),
    Reviewers(super::reviewers::Planned),
    Tags(super::tags::Planned),
    /// `updateReviewStatus()` in the Herald editor's final effects: the
    /// transaction and the status before.
    Status(String, String),
}

/// The Herald editor's transactions, in the order it applies them, and
/// what they leave of the reviewers.
#[derive(Default)]
pub(super) struct Edits {
    transactions: Vec<Planned>,
    /// The reviewers before and after the transactions, to write.
    reviewers: Option<super::reviewers::Planned>,
    /// The publish task's `heraldEmailPHIDs` and `heraldForcedEmailPHIDs`.
    pub(super) email: Vec<String>,
    pub(super) forced_email: Vec<String>,
    /// The publish task's `webhookMap`.
    webhooks: Vec<(String, Vec<String>)>,
    /// What the effects write as they apply.
    writes: Vec<Write>,
    /// The builds to start once the rules applied.
    builds: Vec<(builds::Plan, String)>,
}

impl Edits {
    /// Their PHIDs, in order.
    pub(super) fn phids(&self) -> Vec<String> {
        self.transactions
            .iter()
            .map(|planned| match planned {
                Planned::Subscription(edit) => edit.phid.clone(),
                Planned::Reviewers(edit) => edit.phid.clone(),
                Planned::Tags(edit) => edit.phid.clone(),
                Planned::Status(phid, _) => phid.clone(),
            })
            .collect()
    }
}

fn keyed(phids: &[String]) -> Php {
    Php::Array(
        phids
            .iter()
            .map(|phid| (Key::from(phid.as_str()), Php::str(phid)))
            .collect(),
    )
}

fn list(phids: &[String]) -> Php {
    Php::list(phids.iter().map(|phid| Php::str(phid)))
}

/// `supportsRuleType()` of the ported actions: the self actions are
/// personal, the tags global, the others anything but personal.
fn supports_rule_type(action: &str, rule_type: &str) -> bool {
    match action {
        "nothing" => true,
        "projects.add" | "projects.remove" => rule_type == "global",
        "flag"
        | "unflag"
        | "subscribers.self.add"
        | "subscribers.self.remove"
        | "differential.reviewers.self.add"
        | "differential.reviewers.self.blocking"
        | "email.self" => rule_type == "personal",
        _ => rule_type != "personal",
    }
}

/// Applies one effect of a rule which matched (`applyStandardEffect()`):
/// logs it and queues what it does, as the edit described by `input`
/// leaves the revision. Adding subscribers when the edit unsubscribes
/// anyone is left to PHP: the unsubscribers it makes come in edge order.
pub(super) async fn apply(
    request: &ApiRequest<'_>,
    subject: (&Revision, &Facts),
    (rule, effect): (&Rule, &Effect),
    input: &Input<'_>,
    (queue, must_encrypt): (&mut Queue, &mut Vec<String>),
) -> Result<Applied, MethodError> {
    let action = effect.action.as_str();
    if !supports_rule_type(action, &rule.rule_type) {
        return Ok(Applied {
            effect: effect.clone(),
            applied: false,
            reasons: vec![(
                "do.standard.wrong-rule-type".to_owned(),
                Php::str(&rule.rule_type),
            )],
            standard: true,
        });
    }
    // The self actions act on the rule's author.
    let author = Php::list([Php::str(&rule.author_phid)]);
    let target = if action.contains(".self") {
        &author
    } else {
        &effect.target
    };
    let reasons = match action {
        "email.must-encrypt" => {
            must_encrypt.push(effect.rule_phid.clone());
            vec![(
                "do.must-encrypt".to_owned(),
                Php::list([Php::str(&effect.rule_phid)]),
            )]
        }
        "nothing" => vec![("do.nothing".to_owned(), Php::Null)],
        "email.other" | "email.self" => {
            email(request, subject, (target, action == "email.self"), queue).await?
        }
        "projects.add" | "projects.remove" => {
            tag(request, subject, (target, action == "projects.add"), queue).await?
        }
        "differential.reviewers.add"
        | "differential.reviewers.blocking"
        | "differential.reviewers.self.add"
        | "differential.reviewers.self.blocking" => {
            let blocking = matches!(
                action,
                "differential.reviewers.blocking" | "differential.reviewers.self.blocking"
            );
            review(request, subject, (target, blocking), queue).await?
        }
        "subscribers.add"
        | "subscribers.remove"
        | "subscribers.self.add"
        | "subscribers.self.remove" => {
            let is_add = matches!(action, "subscribers.add" | "subscribers.self.add");
            if is_add && input.removes_subscribers {
                return Err(MethodError::Unsupported(
                    "Herald subscriptions of edits which unsubscribe",
                ));
            }
            subscribe(request, subject, (target, is_add), queue).await?
        }
        "webhook" => webhook(&effect.target, &rule.phid, queue)?,
        "flag" | "unflag" => {
            flag(
                request,
                subject.0,
                (rule, &effect.target),
                action == "flag",
                queue,
            )
            .await?
        }
        "reviewhelper.request" => review_request(request, subject.0, queue)?,
        "harbormaster.build" => build(request, (rule, &effect.target), queue).await?,
        _ => {
            return Err(MethodError::Unsupported(
                "Herald effects which edit the revision",
            ));
        }
    };
    Ok(Applied {
        effect: effect.clone(),
        applied: true,
        reasons,
        standard: false,
    })
}

/// `hasValidAuthor()` and `canAuthorViewObject()` of a personal rule: its
/// author is an activated user (`isUserActivated()`), and can see the
/// revision.
pub(super) async fn check_author(
    request: &ApiRequest<'_>,
    subject: (&Revision, &Facts),
    rule: &mut Rule,
) -> Result<(), MethodError> {
    let context = request.context;
    let database = &context.database;
    let sql = format!(
        "SELECT isAdmin, isDisabled, isApproved, isEmailVerified FROM {} WHERE phid = ?",
        database.table("user", "user")
    );
    let Some(row) = phab_db::sqlx::query(&sql)
        .bind(&rule.author_phid)
        .fetch_optional(database.pool())
        .await?
    else {
        rule.author_valid = false;
        return Ok(());
    };
    let verification = context
        .config
        .value("auth.require-email-verification")
        .is_some_and(php::is_truthy);
    rule.author_valid = !rows::flag(&row, "isDisabled")?
        && rows::flag(&row, "isApproved")?
        && (!verification || rows::flag(&row, "isEmailVerified")?);
    if rule.author_valid {
        let admin = rows::flag(&row, "isAdmin")?;
        rule.author_can_view = can_view(request, subject, &rule.author_phid, admin).await?;
    }
    Ok(())
}

/// `PhabricatorPolicyFilter::hasCapability()` of `user` on the revision as
/// the edit leaves it (`facts`).
async fn can_view(
    request: &ApiRequest<'_>,
    (revision, facts): (&Revision, &Facts),
    user: &str,
    admin: bool,
) -> Result<bool, MethodError> {
    let viewer = phab_policy::Viewer::user(Phid::new(user), admin);
    let reviewers: Vec<String> = facts
        .reviewers
        .iter()
        .map(|reviewer| reviewer.reviewer.clone())
        .collect();
    let context = request.context;
    crate::storage::visible_after_edit(
        &context.database,
        &context.config,
        &viewer,
        (revision, &facts.subscribers, &reviewers),
        request.now,
    )
    .await
    .map_err(MethodError::internal)
}

/// `loadStandardTargets()` for users and projects: the targets which can
/// be acted on, and the log of those which can't.
async fn standard_targets(
    request: &ApiRequest<'_>,
    subject: (&Revision, &Facts),
    (phids, projects_only): (Vec<String>, bool),
    log: &mut Vec<(String, Php)>,
) -> Result<Vec<String>, MethodError> {
    if phids.is_empty() {
        log.push(("do.standard.empty".to_owned(), Php::Null));
        return Ok(Vec::new());
    }
    // array_fuse().
    let mut unique: Vec<String> = Vec::new();
    for phid in phids {
        if !unique.contains(&phid) {
            unique.push(phid);
        }
    }
    let (valid, invalid): (Vec<String>, Vec<String>) = unique.into_iter().partition(|phid| {
        phid.starts_with("PHID-PROJ-") || (!projects_only && phid.starts_with("PHID-USER-"))
    });
    if !invalid.is_empty() {
        log.push(("do.standard.invalid".to_owned(), list(&invalid)));
    }
    if valid.is_empty() {
        return Ok(Vec::new());
    }
    let database = &request.context.database;
    // PhabricatorObjectQuery: each type's objects in the order of its
    // query (users newest first, projects by name), the types in the order
    // they come in the targets.
    let mut types: Vec<bool> = Vec::new();
    for phid in &valid {
        let is_user = phid.starts_with("PHID-USER-");
        if !types.contains(&is_user) {
            types.push(is_user);
        }
    }
    let mut loaded: Vec<(String, bool)> = Vec::new();
    for is_user in types {
        let group: Vec<&String> = valid
            .iter()
            .filter(|phid| phid.starts_with("PHID-USER-") == is_user)
            .collect();
        let sql = if is_user {
            format!(
                "SELECT phid, isAdmin AS admin FROM {} WHERE phid IN ({}) ORDER BY id DESC",
                database.table("user", "user"),
                phab_db::placeholders(group.len())
            )
        } else {
            format!(
                "SELECT phid, 0 AS admin FROM {} WHERE phid IN ({}) ORDER BY name",
                database.table("project", "project"),
                phab_db::placeholders(group.len())
            )
        };
        let found = phab_db::bind_all(
            phab_db::sqlx::query(&sql),
            group.iter().map(|phid| phid.as_str()),
        )
        .fetch_all(database.pool())
        .await?;
        for row in &found {
            loaded.push((rows::text(row, "phid")?, rows::flag(row, "admin")?));
        }
    }
    let unloadable: Vec<String> = valid
        .into_iter()
        .filter(|phid| !loaded.iter().any(|(found, _)| found == phid))
        .collect();
    if !unloadable.is_empty() {
        log.push(("do.standard.unloadable".to_owned(), list(&unloadable)));
    }
    if loaded.is_empty() {
        return Ok(Vec::new());
    }
    // Users who can't see the revision are no targets.
    let mut targets = Vec::new();
    let mut no_permission = Vec::new();
    for (phid, admin) in loaded {
        if phid.starts_with("PHID-USER-") && !can_view(request, subject, &phid, admin).await? {
            no_permission.push(phid);
            continue;
        }
        targets.push(phid);
    }
    if !no_permission.is_empty() {
        log.push(("do.standard.permission".to_owned(), list(&no_permission)));
    }
    Ok(targets)
}

/// `applySubscribe()`: `subscribers.add` or `subscribers.remove` of
/// `targets`, against the revision as the edit leaves it. Returns the log.
pub(super) async fn subscribe(
    request: &ApiRequest<'_>,
    (revision, facts): (&Revision, &Facts),
    (targets, is_add): (&Php, bool),
    queue: &mut Queue,
) -> Result<Vec<(String, Php)>, MethodError> {
    let mut log = Vec::new();
    let phids = target_phids(targets);
    let mut phids = standard_targets(request, (revision, facts), (phids, false), &mut log).await?;
    if phids.is_empty() {
        return Ok(log);
    }
    if is_add {
        // PHP logs every unsubscriber of the object, as it fills the list
        // of all of them with the targets found in it.
        let unsubscribed = unsubscribers(request, revision, facts).await?;
        phids.retain(|phid| !unsubscribed.contains(phid));
        if !unsubscribed.is_empty() {
            log.push(("do.previously-unsubscribed".to_owned(), list(&unsubscribed)));
        }
        if phids.is_empty() {
            return Ok(log);
        }
    }
    let automatic: Vec<String> = phids
        .iter()
        .filter(|phid| {
            revision
                .author_phid
                .as_ref()
                .is_some_and(|author| author.as_str() == phid.as_str())
                || facts
                    .reviewers
                    .iter()
                    .any(|reviewer| reviewer.reviewer == **phid && reviewer.status != "resigned")
        })
        .cloned()
        .collect();
    phids.retain(|phid| !automatic.contains(phid));
    if !automatic.is_empty() {
        log.push(("do.autosubscribed".to_owned(), list(&automatic)));
    }
    if phids.is_empty() {
        return Ok(log);
    }
    let (already, remaining): (Vec<String>, Vec<String>) = phids
        .into_iter()
        .partition(|phid| facts.subscribers.contains(phid) == is_add);
    if !already.is_empty() {
        log.push(("do.standard.no-effect".to_owned(), keyed(&already)));
    }
    if remaining.is_empty() {
        return Ok(log);
    }
    queue.merged(Entry::Subscribers, |entry| {
        matches!(entry, Entry::Subscribers)
    });
    merge(
        if is_add {
            &mut queue.add
        } else {
            &mut queue.remove
        },
        &remaining,
    );
    let code = if is_add {
        "do.subscribed"
    } else {
        "do.unsubscribed"
    };
    log.push((code.to_owned(), keyed(&remaining)));
    Ok(log)
}

/// `applyReviewers()`: `differential.reviewers.add` or `.blocking` of
/// `targets`. Returns the log.
pub(super) async fn review(
    request: &ApiRequest<'_>,
    (revision, facts): (&Revision, &Facts),
    (targets, is_blocking): (&Php, bool),
    queue: &mut Queue,
) -> Result<Vec<(String, Php)>, MethodError> {
    let mut log = Vec::new();
    let mut phids = target_phids(targets);
    // Authors don't review their revisions.
    let author = revision.author_phid.as_ref().map(Phid::as_str);
    let authors: Vec<String> = phids
        .iter()
        .filter(|phid| Some(phid.as_str()) == author)
        .cloned()
        .collect();
    if !authors.is_empty() {
        phids.retain(|phid| Some(phid.as_str()) != author);
        log.push(("do.authors".to_owned(), list(&authors)));
        if phids.is_empty() {
            return Ok(log);
        }
    }
    let status = if is_blocking { "blocking" } else { "added" };
    // Reviewers whose status is stronger are no effect; an equal one is
    // queued again.
    let current: Vec<String> = phids
        .iter()
        .filter(|phid| {
            facts
                .reviewers
                .iter()
                .find(|reviewer| reviewer.reviewer == **phid)
                .is_some_and(|reviewer| strength(&reviewer.status) > strength(status))
        })
        .cloned()
        .collect();
    let mut no_effect = Vec::new();
    phids.retain(|phid| {
        let skip = current.contains(phid);
        if skip {
            no_effect.push(phid.clone());
        }
        !skip
    });
    if !no_effect.is_empty() {
        log.push(("do.standard.no-effect".to_owned(), list(&no_effect)));
        if phids.is_empty() {
            return Ok(log);
        }
    }
    let targets = standard_targets(request, (revision, facts), (phids, false), &mut log).await?;
    if targets.is_empty() {
        return Ok(log);
    }
    queue.entries.push(Entry::Reviewers(
        targets
            .iter()
            .map(|phid| (phid.clone(), status.to_owned()))
            .collect(),
    ));
    let code = if is_blocking {
        "do.add-blocking-reviewers"
    } else {
        "do.add-reviewers"
    };
    log.push((code.to_owned(), keyed(&targets)));
    Ok(log)
}

/// `applyProjects()`: `projects.add` or `projects.remove` of `targets`.
/// Returns the log.
pub(super) async fn tag(
    request: &ApiRequest<'_>,
    (revision, facts): (&Revision, &Facts),
    (targets, is_add): (&Php, bool),
    queue: &mut Queue,
) -> Result<Vec<(String, Php)>, MethodError> {
    let mut log = Vec::new();
    let phids = target_phids(targets);
    let phids = standard_targets(request, (revision, facts), (phids, true), &mut log).await?;
    if phids.is_empty() {
        return Ok(log);
    }
    let (already, remaining): (Vec<String>, Vec<String>) = phids
        .into_iter()
        .partition(|phid| facts.projects.contains(phid) == is_add);
    if !already.is_empty() {
        log.push(("do.standard.no-effect".to_owned(), keyed(&already)));
    }
    if remaining.is_empty() {
        return Ok(log);
    }
    if is_add {
        super::tags::check_added(request, &remaining).await?;
    }
    queue.merged(Entry::Projects, |entry| matches!(entry, Entry::Projects));
    merge_edges(
        if is_add {
            &mut queue.tag
        } else {
            &mut queue.untag
        },
        &remaining,
    );
    let code = if is_add {
        "do.add-projects"
    } else {
        "do.remove-projects"
    };
    log.push((code.to_owned(), keyed(&remaining)));
    Ok(log)
}

/// `applyEmail()`: `email.other`, or `email.self`, which forces real mail
/// whatever the recipient's preferences (`force`). Returns the log.
pub(super) async fn email(
    request: &ApiRequest<'_>,
    (revision, facts): (&Revision, &Facts),
    (targets, force): (&Php, bool),
    queue: &mut Queue,
) -> Result<Vec<(String, Php)>, MethodError> {
    let mut log = Vec::new();
    let phids = target_phids(targets);
    let phids = standard_targets(request, (revision, facts), (phids, false), &mut log).await?;
    if phids.is_empty() {
        return Ok(log);
    }
    for phid in &phids {
        if !queue.email.contains(phid) {
            queue.email.push(phid.clone());
        }
        if force && !queue.forced_email.contains(phid) {
            queue.forced_email.push(phid.clone());
        }
    }
    let code = if force { "do.force" } else { "do.send" };
    log.push((code.to_owned(), keyed(&phids)));
    Ok(log)
}

/// `HeraldCallWebhookAction`: each webhook of the target is called for
/// the rule (`queueWebhook()`, the publish task's `webhookMap`), and the
/// target is logged as it is. A target which isn't a list of PHIDs is left
/// to PHP, whose `foreach` would warn.
fn webhook(target: &Php, rule: &str, queue: &mut Queue) -> Result<Vec<(String, Php)>, MethodError> {
    let Php::Array(entries) = target else {
        return Err(MethodError::Unsupported("unusual Herald webhook targets"));
    };
    for (_, value) in entries {
        let Some(phid) = value
            .as_bytes()
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
        else {
            return Err(MethodError::Unsupported("unusual Herald webhook targets"));
        };
        // A numeric string would be an integer key.
        if phid.is_empty() || phid.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(MethodError::Unsupported("unusual Herald webhook targets"));
        }
        match queue.webhooks.iter_mut().find(|(hook, _)| hook == phid) {
            Some((_, rules)) => rules.push(rule.to_owned()),
            None => queue
                .webhooks
                .push((phid.to_owned(), vec![rule.to_owned()])),
        }
    }
    Ok(vec![("do.call-webhook".to_owned(), target.clone())])
}

/// The publish task's `webhookMap`: `[]` when no rule called a webhook.
pub(super) fn webhook_map(edits: &Edits) -> serde_json::Value {
    if edits.webhooks.is_empty() {
        return json!([]);
    }
    serde_json::Value::Object(
        edits
            .webhooks
            .iter()
            .map(|(hook, rules)| (hook.clone(), json!(rules)))
            .collect(),
    )
}

/// `PhabricatorFlagAddFlagHeraldAction` and
/// `PhabricatorFlagRemoveFlagHeraldAction`: the rule author's flag on the
/// revision (`loadUserFlag()`), added with the target's color, or removed
/// when it has exactly that color (a strict comparison of the color read,
/// a string, with the target). Colors PHP's insert would reject, and a
/// second flag effect of one author, are left to PHP.
async fn flag(
    request: &ApiRequest<'_>,
    revision: &Revision,
    (rule, target): (&Rule, &Php),
    add: bool,
    queue: &mut Queue,
) -> Result<Vec<(String, Php)>, MethodError> {
    let owner = &rule.author_phid;
    if queue.writes.iter().any(|write| match write {
        Write::Flag { owner: other, .. } => other == owner,
        Write::Unflag(_) => true,
        Write::ReviewRequest => false,
    }) {
        return Err(MethodError::Unsupported("several Herald flag effects"));
    }
    let database = &request.context.database;
    let sql = format!(
        "SELECT id, color FROM {} WHERE ownerPHID = ? AND type = 'DREV' AND objectPHID = ?",
        database.table("flag", "flag")
    );
    let existing = phab_db::sqlx::query(&sql)
        .bind(owner)
        .bind(revision.phid.as_str())
        .fetch_optional(database.pool())
        .await?;
    let existing = match &existing {
        Some(row) => Some((rows::int(row, "id")?, rows::int(row, "color")?.to_string())),
        None => None,
    };
    if add {
        if let Some((_, color)) = existing {
            return Ok(vec![("do.flagged".to_owned(), Php::str(&color))]);
        }
        let valid = match target {
            Php::Int(color) => (0..=u32::MAX.into()).contains(color),
            Php::Str(bytes) => {
                !bytes.is_empty() && bytes.len() < 10 && bytes.iter().all(u8::is_ascii_digit)
            }
            _ => false,
        };
        if !valid {
            return Err(MethodError::Unsupported("unusual Herald flag colors"));
        }
        queue.writes.push(Write::Flag {
            owner: owner.clone(),
            color: target.clone(),
            rule: rule.phid.clone(),
        });
        return Ok(vec![("do.flag".to_owned(), target.clone())]);
    }
    let Some((id, color)) = existing else {
        return Ok(vec![("do.ignore-unflag".to_owned(), Php::Null)]);
    };
    if target.as_bytes() != Some(color.as_bytes()) || !matches!(target, Php::Str(_)) {
        return Ok(vec![("do.ignore-unflag".to_owned(), Php::str(&color))]);
    }
    queue.writes.push(Write::Unflag(id));
    Ok(vec![("do.unflag".to_owned(), Php::str(&color))])
}

/// `ReviewHelperRequestReviewHeraldAction`: Review Helper's task, for a
/// revision `isEligibleForReview()` (without the exception for new
/// private revisions), as the edit leaves it.
fn review_request(
    request: &ApiRequest<'_>,
    revision: &Revision,
    queue: &mut Queue,
) -> Result<Vec<(String, Php)>, MethodError> {
    let config = &request.context.config;
    let private = !matches!(revision.view_policy.as_str(), "public" | "users");
    let mut eligible = !private || config.truthy("reviewhelper.allow-private-revisions");
    if eligible
        && let Some(allowed) = config.value("reviewhelper.repository-phids")
        && php::is_truthy(allowed)
    {
        let repository = revision.repository_phid.as_ref().map(Phid::as_str);
        let listed =
            |item: &serde_json::Value| repository.is_some_and(|phid| item.as_str() == Some(phid));
        eligible = match allowed {
            serde_json::Value::Array(items) => items.iter().any(listed),
            serde_json::Value::Object(items) => items.values().any(listed),
            _ => {
                return Err(MethodError::Unsupported(
                    "an unusual reviewhelper.repository-phids",
                ));
            }
        };
    }
    if !eligible {
        return Ok(vec![("do.reviewhelper.ineligible".to_owned(), Php::Null)]);
    }
    queue.writes.push(Write::ReviewRequest);
    Ok(vec![("do.reviewhelper.request".to_owned(), Php::Null)])
}

/// `HarbormasterRunBuildPlansHeraldAction`: `loadStandardTargets()` of
/// build plans, each asked for by the rule (`queueHarbormasterBuildRequest()`);
/// the plans' PHIDs are logged, keyed by PHID. Plans whose steps do more
/// than wait when a build starts, several plans (whose order is the object
/// query's) and targets which aren't lists of PHIDs are left to PHP.
async fn build(
    request: &ApiRequest<'_>,
    (rule, target): (&Rule, &Php),
    queue: &mut Queue,
) -> Result<Vec<(String, Php)>, MethodError> {
    let Php::Array(entries) = target else {
        return Err(MethodError::Unsupported(
            "unusual Herald build plan targets",
        ));
    };
    let mut log = Vec::new();
    // array_fuse().
    let mut phids: Vec<String> = Vec::new();
    for (_, value) in entries {
        let Some(phid) = value
            .as_bytes()
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
        else {
            return Err(MethodError::Unsupported(
                "unusual Herald build plan targets",
            ));
        };
        if phid.is_empty() || phid.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(MethodError::Unsupported(
                "unusual Herald build plan targets",
            ));
        }
        if !phids.iter().any(|known| known == phid) {
            phids.push(phid.to_owned());
        }
    }
    if phids.is_empty() {
        log.push(("do.standard.empty".to_owned(), Php::Null));
        return Ok(log);
    }
    let (valid, invalid): (Vec<String>, Vec<String>) = phids
        .into_iter()
        .partition(|phid| phid.starts_with("PHID-HMCP-"));
    if !invalid.is_empty() {
        log.push(("do.standard.invalid".to_owned(), list(&invalid)));
    }
    if valid.is_empty() {
        return Ok(log);
    }
    let plans = builds::load_plans(&request.context.database, &valid).await?;
    let unloadable: Vec<String> = valid
        .iter()
        .filter(|phid| !plans.iter().any(|plan| plan.phid == **phid))
        .cloned()
        .collect();
    if !unloadable.is_empty() {
        log.push(("do.standard.unloadable".to_owned(), list(&unloadable)));
    }
    if plans.is_empty() {
        return Ok(log);
    }
    if plans.len() > 1 {
        return Err(MethodError::Unsupported("several Herald build plans"));
    }
    for plan in &plans {
        if !plan.disabled && !plan.inert {
            return Err(MethodError::Unsupported(
                "build plans whose steps act when builds start",
            ));
        }
        queue.builds.push((plan.clone(), rule.phid.clone()));
    }
    let phids: Vec<String> = plans.iter().map(|plan| plan.phid.clone()).collect();
    log.push(("do.build".to_owned(), keyed(&phids)));
    Ok(log)
}

/// `DifferentialReviewerStatus::getStatusStrength()`.
fn strength(status: &str) -> i64 {
    match status {
        "added" => 1,
        "commented" => 2,
        "blocking" => 3,
        "accepted-older" | "rejected-older" => 4,
        "accepted" | "rejected" | "resigned" => 5,
        _ => 0,
    }
}

/// The PHIDs of an action's target.
fn target_phids(targets: &Php) -> Vec<String> {
    match targets {
        Php::Array(entries) => entries
            .iter()
            .filter_map(|(_, value)| value.as_bytes())
            .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
            .collect(),
        _ => Vec::new(),
    }
}

/// The unsubscribers of the revision after the edit: subscribing removes
/// the edge, unsubscribing adds it.
async fn unsubscribers(
    request: &ApiRequest<'_>,
    revision: &Revision,
    facts: &Facts,
) -> Result<Vec<String>, MethodError> {
    let database = &request.context.database;
    let mut found =
        super::destinations(database, &revision.phid, edges::OBJECT_HAS_UNSUBSCRIBER).await?;
    found.retain(|phid| !facts.subscribers.contains(phid));
    Ok(found)
}

/// The Herald editor's transactions of the queue, those with an effect,
/// applied to the revision and its facts as PHP's Herald editor applies
/// them, ending with the review status the new reviewers call for.
pub(super) fn edits(
    queue: Queue,
    (revision, facts): (&mut Revision, &mut Facts),
    (subscribed, tagged): (&[String], &[String]),
    sticky_accept: bool,
) -> Edits {
    // populateTransaction() reads every old value before applying any.
    let before = super::reviewers::current(&facts.reviewers);
    let mut after = before.clone();
    let mut transactions = Vec::new();
    let mut subscription = subscription(&queue, facts, subscribed);
    let mut tags = tags(&queue, facts, tagged);
    for entry in queue.entries {
        match entry {
            Entry::Subscribers => {
                transactions.extend(subscription.take().map(Planned::Subscription));
            }
            Entry::Projects => transactions.extend(tags.take().map(Planned::Tags)),
            Entry::Reviewers(tokens) => {
                let Some(new) = super::reviewers::herald_value(&before, tokens) else {
                    continue;
                };
                super::reviewers::apply_changes(&mut after, &before, &new);
                transactions.push(Planned::Reviewers(super::reviewers::Planned {
                    phid: super::transaction_phid(),
                    old: before.clone(),
                    new,
                    inserted: Vec::new(),
                }));
            }
        }
    }
    let reviewers = (after != before)
        .then(|| super::reviewers::apply(revision, &mut facts.reviewers, before, after));
    // The Herald editor's applyFinalEffects() updates the review status the
    // new reviewers call for.
    if reviewers.is_some()
        && let Some(status) = super::new_review_status(revision, sticky_accept)
        && status != revision.status
    {
        let old = std::mem::replace(&mut revision.status, status);
        transactions.push(Planned::Status(super::transaction_phid(), old));
    }
    Edits {
        transactions,
        reviewers,
        email: queue.email,
        forced_email: queue.forced_email,
        webhooks: queue.webhooks,
        writes: queue.writes,
        builds: queue.builds,
    }
}

/// A list of edges as the edge query reads it (newest first) after Herald:
/// the edit's new edges (`main`, numbered in order) and Herald's (`added`)
/// are all as old, so edges of the same number come by PHID, descending,
/// as MySQL reads the `(src, type, dateCreated, seq)` index backwards.
fn newest_first(
    old: &[String],
    main: &[String],
    added: &[String],
    removed: &[String],
) -> Vec<String> {
    let mut fresh: Vec<(usize, &String)> = main
        .iter()
        .filter(|phid| !removed.contains(phid))
        .enumerate()
        .chain(added.iter().enumerate())
        .collect();
    fresh.sort_by(|(left_seq, left), (right_seq, right)| {
        right_seq.cmp(left_seq).then_with(|| right.cmp(left))
    });
    let mut after: Vec<String> = fresh.into_iter().map(|(_, phid)| phid.clone()).collect();
    after.extend(
        old.iter()
            .filter(|phid| !removed.contains(phid) && !main.contains(phid))
            .cloned(),
    );
    after
}

/// The tags' `core:edge` transaction of the queue, if it has an effect, in
/// the slim format of edges. Updates the projects of `facts`.
fn tags(queue: &Queue, facts: &mut Facts, tagged: &[String]) -> Option<super::tags::Planned> {
    let old = facts.projects.clone();
    let mut new = old.clone();
    for phid in &queue.tag {
        if !new.contains(phid) {
            new.push(phid.clone());
        }
    }
    new.retain(|phid| !queue.untag.contains(phid));
    let added = super::lists::minus(&new, &old);
    let removed = super::lists::minus(&old, &new);
    if added.is_empty() && removed.is_empty() {
        return None;
    }
    facts.projects = newest_first(&old, tagged, &added, &removed);
    Some(super::tags::Planned {
        phid: super::transaction_phid(),
        removed,
        added,
    })
}

/// The `core:subscribers` transaction of the queue, if it has an effect:
/// the subscribers before, then `getPHIDList()`. Updates the subscribers
/// of `facts` ([`newest_first()`]).
fn subscription(queue: &Queue, facts: &mut Facts, subscribed: &[String]) -> Option<Subscription> {
    let old = facts.subscribers.clone();
    let mut new = old.clone();
    for phid in &queue.add {
        if !new.contains(phid) {
            new.push(phid.clone());
        }
    }
    new.retain(|phid| !queue.remove.contains(phid));
    if new == old {
        return None;
    }
    let added = super::lists::minus(&new, &old);
    let removed = super::lists::minus(&old, &new);
    facts.subscribers = newest_first(&old, subscribed, &added, &removed);
    Some(Subscription {
        phid: super::transaction_phid(),
        old,
        new,
        first: false,
        added: queue.add.clone(),
    })
}

/// Writes the Herald editor's transactions, which name the transcript, and
/// their effects.
pub(super) async fn write(
    request: &ApiRequest<'_>,
    plan: &Plan,
    transcript_id: u64,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    let database = &request.context.database;
    let edits = &plan.herald;
    let metadata = php::json_encode(&json!({
        "herald:transcriptID": transcript_id,
        "core.groupID": plan.group_id,
    }));
    for planned in &edits.transactions {
        let (phid, kind, old, new) = match planned {
            Planned::Subscription(edit) => (
                &edit.phid,
                "core:subscribers",
                php::json_encode(&json!(edit.old)),
                php::json_encode(&json!(edit.new)),
            ),
            Planned::Reviewers(edit) => (
                &edit.phid,
                "differential.revision.reviewers",
                super::reviewers::encode(&edit.old),
                super::reviewers::encode(&edit.new),
            ),
            Planned::Tags(edit) => (
                &edit.phid,
                "core:edge",
                php::json_encode(&json!(edit.removed)),
                php::json_encode(&json!(edit.added)),
            ),
            Planned::Status(phid, old) => (
                phid,
                "differential.revision.status",
                php::json_encode(&json!(old)),
                php::json_encode(&json!(plan.revision.status)),
            ),
        };
        // Edge transactions name their type first; populateTransaction()
        // gives the status no metadata.
        let metadata = if matches!(planned, Planned::Status(..)) {
            "[]".to_owned()
        } else if matches!(planned, Planned::Tags(_)) {
            php::json_encode(&json!({
                "edge:type": edges::OBJECT_HAS_PROJECT,
                "herald:transcriptID": transcript_id,
                "core.groupID": plan.group_id,
            }))
        } else {
            metadata.clone()
        };
        phab_db::sqlx::query(&format!(
            "INSERT INTO {} (phid, authorPHID, objectPHID, viewPolicy, editPolicy, commentPHID, \
             commentVersion, transactionType, oldValue, newValue, contentSource, metadata, \
             dateCreated, dateModified) VALUES (?, ?, ?, 'public', 'no-one', NULL, 0, ?, ?, ?, \
             ?, ?, ?, ?)",
            database.table("differential", "differential_transaction")
        ))
        .bind(phid)
        .bind(HERALD_PHID)
        .bind(plan.revision.phid.as_str())
        .bind(kind)
        .bind(&old)
        .bind(&new)
        .bind(HERALD_SOURCE)
        .bind(&metadata)
        .bind(request.now)
        .bind(request.now)
        .execute(&mut *connection)
        .await?;
    }
    for planned in &edits.transactions {
        match planned {
            Planned::Subscription(edit) => {
                super::write_subscription_edges(request, plan, edit, connection).await?;
            }
            Planned::Tags(edit) => {
                super::tags::write_edges(request, plan, edit, connection).await?;
            }
            Planned::Reviewers(_) | Planned::Status(..) => {}
        }
    }
    if let Some(edit) = &edits.reviewers {
        let revision = plan.revision.phid.as_str();
        super::reviewers::write(connection, database, revision, edit, request.now).await?;
    }
    Ok(())
}

/// What the effects wrote as they applied (flags, Review Helper's task),
/// then `applyBuildPlans()` of the builds they asked for, on the active
/// diff contained by the revision, before the nudge of its buildables.
pub(super) async fn write_effects(
    request: &ApiRequest<'_>,
    plan: &Plan,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    let database = &request.context.database;
    let revision = plan.revision.phid.as_str();
    for write in &plan.herald.writes {
        match write {
            Write::Flag { owner, color, rule } => {
                let color: i64 = match color {
                    Php::Int(color) => *color,
                    other => php_color(other)?,
                };
                let inserted = phab_db::sqlx::query(&format!(
                    "INSERT INTO {} (ownerPHID, type, objectPHID, reasonPHID, color, note, \
                     dateCreated, dateModified) VALUES (?, 'DREV', ?, ?, ?, '', ?, ?)",
                    database.table("flag", "flag")
                ))
                .bind(owner)
                .bind(revision)
                .bind(rule)
                .bind(color)
                .bind(request.now)
                .bind(request.now)
                .execute(&mut *connection)
                .await;
                // `PhabricatorFlagAddFlagHeraldAction` catches the duplicate
                // key of a flag another edit added meanwhile: the edit goes
                // on (InnoDB undoes the statement only, not the transaction).
                match inserted {
                    Err(phab_db::sqlx::Error::Database(error)) if error.is_unique_violation() => {}
                    other => {
                        other?;
                    }
                }
            }
            Write::Unflag(id) => {
                phab_db::sqlx::query(&format!(
                    "DELETE FROM {} WHERE id = ?",
                    database.table("flag", "flag")
                ))
                .bind(id)
                .execute(&mut *connection)
                .await?;
            }
            Write::ReviewRequest => {
                let data = php::json_encode(&json!({ "revisionPHID": revision }));
                let task = phab_db::worker::Task {
                    class: "ReviewHelperAutoRequestWorker",
                    data: &data,
                    priority: phab_db::worker::PRIORITY_DEFAULT,
                    object_phid: Some(revision),
                };
                phab_db::worker::schedule_task(connection, database, task, request.now).await?;
            }
        }
    }
    let installed =
        phab_policy::application::ApplicationPolicies::from_config(&request.context.config)
            .is_installed("PhabricatorHarbormasterApplication");
    if installed && let Some(diff) = &plan.revision.active_diff_phid {
        builds::apply_build_plans(
            connection,
            database,
            (diff.as_str(), revision),
            &plan.herald.builds,
            request.now,
        )
        .await?;
    }
    Ok(())
}

/// A color the action's target gives as a string of digits.
fn php_color(color: &Php) -> Result<i64, MethodError> {
    color
        .as_bytes()
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .and_then(|text| text.parse().ok())
        .ok_or(MethodError::Unsupported("unusual Herald flag colors"))
}
