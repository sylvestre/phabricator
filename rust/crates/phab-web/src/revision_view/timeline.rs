//! The revision's timeline: `buildTransactionTimeline()` with
//! `DifferentialTransactionView` (`PhabricatorApplicationTransactionView`
//! and `PHUITimelineView`/`PHUITimelineEventView`).
//!
//! Transactions are hidden (`shouldHide()`), inline comments grouped with
//! the comment they came with (`groupRelatedTransactions()`), and events
//! grouped for display (`groupDisplayTransactions()`), each group sorted by
//! action strength. PHP builds the events (titles and content) before it
//! renders them: titles render handle links as they are built, some of
//! which they throw away (`DifferentialTransaction::getTitle()` renders the
//! author before handing the title to the modular type), and the comments
//! of every transaction render at once when the first event's content does
//! (`getOrBuildEngine()`). The viewer's comments hide the events before
//! the latest of them, which PHP builds but doesn't render, behind a "Show
//! Older Changes" link; the viewer may edit and remove their comments.
//! Comments show their code blocks as PHP highlighted them (Pygments) and
//! their navigation sequences as PHP rendered them, from its markup cache
//! (`cache_markupcache`): comments with either which PHP hasn't cached go
//! to PHP.
//!
//! A timeline longer than a page (`AphrontCursorPagerView`, 100
//! transactions) shows its newest page, behind the same link ("There are a
//! very large number of changes"), as do the older pages
//! `/transactions/showolder/` answers.
//!
//! Left to PHP: transaction types and titles not
//! ported (custom fields, buildables, edges other than projects, mentions
//! and commits, legacy actions), deleted or removed inline comments,
//! silent, MFA and lock
//! override transactions, inline comments on other diffs (moved forward by
//! `PhabricatorInlineCommentAdjustmentEngine`), and transactions or
//! comments with policies other than public or "All Users".

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use phab_app_differential::storage::Revision;
use phab_core::{Phid, PhidType};
use phab_db::{DbError, rows};
use serde_json::{Value, json};

use super::{DiffRow, Handles};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::page::Chrome;
use crate::phui::views::{Action, Icon, dropdown_metadata};
use crate::phui::{Attrs, Resources, div, javelin_tag, javelin_tag_lazy, phutil_tag};
use crate::remarkup::CachedMarkup;
use crate::state::WebState;
use crate::viewer::WebUser;

/// The most transactions a page shows (`AphrontCursorPagerView`).
const PAGE_SIZE: usize = 100;

/// The metadata mark of a view a block rule renders as it marks text up.
const EARLY_MARK: &str = "\x02early\x02";

/// PHP's markup cache (`PhabricatorMarkupEngine::loadPreprocessorCaches()`)
/// of a comment.
async fn cached_markup<S: WebState>(
    state: &S,
    comment: &str,
) -> Result<Option<CachedMarkup>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT cacheData FROM {} WHERE cacheKey LIKE ?",
        database.table("cache", "cache_markupcache")
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(format!("XCMT:{comment}@%"))
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    let row = match found.as_slice() {
        [] => return Ok(None),
        [row] => row,
        _ => return Err(PageError::Fallback("markup cached more than once")),
    };
    let data: Vec<u8> = phab_db::sqlx::Row::try_get(row, "cacheData")
        .map_err(|error| PageError::from(DbError::from(error)))?;
    CachedMarkup::parse(&data)
        .map(Some)
        .ok_or(PageError::Fallback("markup cache entries Rust can't read"))
}

/// The comments `texts` (of the comments `phids`) as PHP marks them up:
/// with their code blocks as PHP highlighted them and the metadata IDs of
/// their views, from its markup cache, or anew; `context` is the markup
/// engine's context object, the revision (none in a comment's history).
async fn render_comments<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (texts, phids): (&[String], &[String]),
    context: Option<&Revision>,
) -> Result<Vec<String>, PageError> {
    // The comments as PHP cached them: their code blocks, highlighted,
    // and the metadata IDs of their views.
    let mut cached = Vec::with_capacity(phids.len());
    let mut code = crate::remarkup::CachedCode::default();
    for phid in phids {
        let entry = cached_markup(state, phid).await?;
        if let Some(entry) = &entry {
            code.add(&entry.output);
        }
        cached.push(entry);
    }
    // Comments PHP hasn't cached yet are highlighted as PHP marks them up.
    if let Ok(engine) = crate::syntax::engine(state.config()) {
        code.highlight_missing(engine);
    }
    let text_refs: Vec<&str> = texts.iter().map(String::as_str).collect();
    let mut markup: Vec<String> = if text_refs.is_empty() {
        Vec::new()
    } else {
        crate::remarkup::render_phui_marked_in(
            state,
            &viewer.user.viewer(),
            &text_refs,
            (true, Some(&code)),
            context,
        )
        .await?
        .into_iter()
        .map(|output| div("phabricator-remarkup", &output))
        .collect()
    };
    for (output, entry) in markup.iter_mut().zip(&cached) {
        // Navigation sequences render as PHP marks the text up: the
        // cached ones, with their metadata IDs, or anew.
        if let Some(entry) = entry
            && output.contains("remarkup-nav-sequence")
            && !crate::remarkup::replace_nav_sequences(output, &entry.nav_sequences())
        {
            return Err(PageError::Fallback(
                "navigation sequences unlike PHP's cached ones",
            ));
        }
        if output.contains(EARLY_MARK) {
            cached_early_ids(entry.as_ref(), output)?;
        }
    }
    Ok(markup)
}

/// The cached blocks keep the metadata IDs of the views block rules
/// rendered when PHP filled the cache: a cached comment shows those IDs,
/// and PHP numbers no metadata for them. Replaces the `early` marks of
/// `output` with them; without a cache entry, leaves the marks for
/// [`crate::remarkup::number_all_marks()`] (PHP renders the blocks then).
pub(crate) fn cached_early_ids(
    cached: Option<&CachedMarkup>,
    output: &mut String,
) -> Result<(), PageError> {
    let Some(cached) = cached else {
        return Ok(());
    };
    let data = cached.output.as_str();
    let mut ids = Vec::new();
    let mut rest = data;
    while let Some(at) = rest.find("data-meta=\"") {
        rest = &rest[at + "data-meta=\"".len()..];
        let Some(end) = rest.find('"') else { break };
        ids.push(rest[..end].to_owned());
        rest = &rest[end..];
    }
    if ids.len() != output.matches(EARLY_MARK).count() {
        return Err(PageError::Fallback("markup cache entries Rust can't read"));
    }
    for id in ids {
        *output = output.replacen(EARLY_MARK, &id, 1);
    }
    Ok(())
}

/// A transaction, with its comment.
#[derive(Debug, Clone)]
struct Transaction {
    id: i64,
    phid: Phid,
    author: Phid,
    object: Phid,
    kind: String,
    old: Value,
    new: Value,
    metadata: Value,
    source: String,
    date: i64,
    comment_version: i64,
    comment: Option<Comment>,
    /// The commit of a closing by commit (`commitPHID`).
    closing: ClosingCommit,
}

/// What [`resolve_closings()`] found of a closing's commit.
#[derive(Debug, Clone, Default)]
enum ClosingCommit {
    /// Not loaded: not a closing by commit, or not resolved.
    #[default]
    Unresolved,
    /// A commit the viewer can't see.
    Hidden,
    Visible(Closing),
}

/// The commit of a closing (`DifferentialRevisionCloseTransaction`), as
/// `DiffusionCommitQuery` loads it with its identities: their display
/// PHIDs (`getIdentityDisplayPHID()`).
#[derive(Debug, Clone)]
struct Closing {
    commit: Phid,
    author: Option<Phid>,
    committer: Option<Phid>,
}

/// Loads the commits the closings by commit among `transactions` name, as
/// the viewer.
async fn resolve_closings<S: WebState>(
    state: &S,
    viewer: &WebUser,
    transactions: &mut [Transaction],
) -> Result<(), PageError> {
    let commit_of = |transaction: &Transaction| {
        if transaction.kind != "differential.revision.close" {
            return None;
        }
        transaction
            .metadata("commitPHID")
            .filter(|phid| phab_core::php::is_truthy(phid))
            .map(|phid| phid.as_str().map(Phid::new))
    };
    let mut phids = Vec::new();
    for transaction in transactions.iter() {
        match commit_of(transaction) {
            None => {}
            Some(None) => return Err(PageError::Fallback("unusual commits of closings")),
            Some(Some(phid)) => phids.push(phid),
        }
    }
    if phids.is_empty() {
        return Ok(());
    }
    let database = state.database();
    let visible = phab_app_differential::commit::load_visible_by_phids(
        database,
        state.config(),
        &viewer.user.viewer(),
        &phids,
        state.now(),
    )
    .await
    .map_err(super::internal)?;
    let sql = format!(
        "SELECT c.phid, a.phid AS author, a.currentEffectiveUserPHID AS authorUser,            m.phid AS committer, m.currentEffectiveUserPHID AS committerUser          FROM {} c LEFT JOIN {} a ON a.phid = c.authorIdentityPHID            LEFT JOIN {} m ON m.phid = c.committerIdentityPHID WHERE c.phid IN ({})",
        database.table("repository", "repository_commit"),
        database.table("repository", "repository_identity"),
        database.table("repository", "repository_identity"),
        phab_db::placeholders(phids.len())
    );
    let found = phab_db::bind_all(phab_db::sqlx::query(&sql), phids.iter().map(Phid::as_str))
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    let mut identities = HashMap::new();
    for row in &found {
        let display = |identity: &str, user: &str| -> Result<Option<Phid>, PageError> {
            let identity = rows::opt_text(row, identity)?;
            let user = rows::opt_text(row, user)?.filter(|user| !user.is_empty());
            Ok(identity.map(|identity| Phid::new(user.unwrap_or(identity))))
        };
        identities.insert(
            Phid::new(rows::text(row, "phid")?),
            (
                display("author", "authorUser")?,
                display("committer", "committerUser")?,
            ),
        );
    }
    for transaction in transactions.iter_mut() {
        if let Some(Some(commit)) = commit_of(transaction) {
            transaction.closing = if visible.contains_key(&commit) {
                let (author, committer) = identities.get(&commit).cloned().unwrap_or_default();
                ClosingCommit::Visible(Closing {
                    commit,
                    author,
                    committer,
                })
            } else {
                ClosingCommit::Hidden
            };
        }
    }
    Ok(())
}

/// A transaction's comment (`DifferentialTransactionComment`).
#[derive(Debug, Clone)]
struct Comment {
    id: i64,
    content: String,
    changeset: Option<i64>,
    is_new_file: bool,
    line: i64,
    length: i64,
    /// The index of the rendered comment in [`Timeline::markup`].
    markup: usize,
    /// Deleted by its author or removed (`getIsDeleted()`: `isDeleted`
    /// 1 or 2).
    deleted: bool,
    /// Who removed it (`getIsRemoved()`, `isDeleted` 2): the comment
    /// version's author.
    removed_by: Option<Phid>,
}

impl Transaction {
    fn metadata(&self, key: &str) -> Option<&Value> {
        self.metadata.get(key)
    }

    fn flag(&self, key: &str) -> bool {
        self.metadata(key).is_some_and(phab_core::php::is_truthy)
    }

    /// `hasComment()`.
    fn has_comment(&self) -> bool {
        self.comment
            .as_ref()
            .is_some_and(|comment| !comment.content.trim().is_empty())
    }

    /// A comment its author deleted (`getIsDeleted()`).
    fn has_deleted_comment(&self) -> bool {
        self.comment.as_ref().is_some_and(|comment| comment.deleted)
    }

    /// Who removed the comment (`getIsRemoved()`).
    fn removed_by(&self) -> Option<&Phid> {
        self.comment.as_ref()?.removed_by.as_ref()
    }

    /// `isCommentTransaction()`.
    fn is_comment(&self) -> bool {
        self.has_comment() || self.kind == "core:comment"
    }

    /// `getActionStrength()`.
    fn strength(&self) -> i64 {
        match self.kind.as_str() {
            "differential:inline" => 25,
            "core:comment" => 50,
            "core:subscribers" => {
                let (added, removed) = list_changes(&self.old, &self.new);
                if added.len() + removed.len() == 1
                    && added.iter().chain(&removed).next() == Some(&self.author)
                {
                    25
                } else {
                    75
                }
            }
            "differential:update" => 200,
            // `PhabricatorAuditTransaction::getActionStrength()`.
            "audit:commit" => 300,
            "differential.revision.wrong" | "differential.builds.wrong" => 400,
            kind if ACTIONS.contains(&kind) => 300,
            _ => 100,
        }
    }

    /// `getIcon()` and `getColor()`.
    fn icon(&self) -> Result<(&'static str, Option<&'static str>), PageError> {
        Ok(match self.kind.as_str() {
            "core:comment" if self.removed_by().is_some() => ("fa-trash", Some("black")),
            "differential:inline" | "core:comment" => ("fa-comment", None),
            "core:view-policy" | "core:edit-policy" => ("fa-lock", None),
            "core:edge" => ("fa-link", None),
            "core:subscribers" => {
                let (added, removed) = list_changes(&self.old, &self.new);
                let icon = match (added.is_empty(), removed.is_empty()) {
                    (false, true) => "fa-user-plus",
                    (true, false) => "fa-user-times",
                    _ => "fa-user",
                };
                (icon, None)
            }
            "differential:update" => ("fa-refresh", Some("sky")),
            "differential.revision.request" => ("fa-pencil", Some("sky")),
            "differential.revision.accept" => ("fa-check-circle-o", Some("green")),
            "differential.revision.reject" => ("fa-times-circle-o", Some("red")),
            "differential.revision.plan" => ("fa-headphones", Some("red")),
            "differential.revision.abandon" => ("fa-plane", Some("indigo")),
            "differential.revision.resign" => ("fa-flag", Some("orange")),
            "differential.revision.commandeer" => ("fa-flag", Some("sky")),
            "differential.revision.reclaim" | "differential.revision.reopen" => {
                ("fa-bullhorn", Some("sky"))
            }
            "differential.revision.close" => ("fa-check", Some("indigo")),
            "differential.revision.wrong" | "differential.builds.wrong" => {
                ("fa-exclamation", Some("pink"))
            }
            "harbormaster:buildable" => match self.new.as_str() {
                Some("passed") => ("fa-check-circle", Some("green")),
                Some("failed") => ("fa-times-circle", Some("red")),
                _ => return Err(PageError::Fallback("build statuses Rust can't show")),
            },
            // `DiffusionCommitAuditTransaction`s and `DiffusionCommitStateTransaction`.
            "diffusion.commit.accept" => ("fa-check-circle-o", Some("green")),
            "diffusion.commit.concern" => ("fa-times-circle-o", Some("red")),
            "diffusion.commit.resign" => ("fa-flag", Some("orange")),
            "diffusion.commit.verify" => ("fa-refresh", Some("indigo")),
            "diffusion.commit.state" => match self.new.as_str() {
                Some("none") => ("fa-check", Some("bluegrey")),
                Some("needs-audit") => ("fa-exclamation-circle", Some("orange")),
                Some("concern-raised") => ("fa-times-circle", Some("red")),
                Some("needs-verification") => ("fa-refresh", Some("indigo")),
                Some("audited") => ("fa-check-circle", Some("green")),
                _ => return Err(PageError::Fallback("audit states Rust can't show")),
            },
            "differential.revision.status" => match self.new.as_str() {
                Some("needs-review") => ("fa-undo", Some("orange")),
                Some("needs-revision") => ("fa-times", Some("red")),
                Some("accepted") => ("fa-check", Some("green")),
                _ => return Err(PageError::Fallback("status changes Rust can't show")),
            },
            _ => ("fa-pencil", None),
        })
    }
}

/// The review actions (`DifferentialRevisionActionTransaction`).
const ACTIONS: [&str; 10] = [
    "differential.revision.accept",
    "differential.revision.reject",
    "differential.revision.plan",
    "differential.revision.abandon",
    "differential.revision.reclaim",
    "differential.revision.reopen",
    "differential.revision.close",
    "differential.revision.resign",
    "differential.revision.commandeer",
    "differential.revision.request",
];

/// The strings of a list value (`array_diff()` both ways).
fn list_changes(old: &Value, new: &Value) -> (Vec<Phid>, Vec<Phid>) {
    let list = |value: &Value| -> Vec<String> {
        match value {
            Value::Array(items) => items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect(),
            Value::Object(items) => items
                .values()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect(),
            _ => Vec::new(),
        }
    };
    let old = list(old);
    let new = list(new);
    let added = new
        .iter()
        .filter(|phid| !old.contains(phid))
        .map(Phid::new)
        .collect();
    let removed = old
        .iter()
        .filter(|phid| !new.contains(phid))
        .map(Phid::new)
        .collect();
    (added, removed)
}

/// A piece of a title, in the order PHP renders it.
#[derive(Debug, Clone)]
enum Piece {
    Text(String),
    Html(String),
    /// `renderHandleLink()`: a hovercard link.
    Link(Phid),
    /// A hovercard link PHP renders and throws away.
    Discard(Phid),
    /// `renderHandle()`: a link without hovercard.
    Plain(Phid),
    /// `renderHandleList()` of hovercard links, separated by commas.
    Links(Vec<Phid>),
    /// A modular type's `renderHandleList()`: a `PHUIHandleListView`
    /// (inline), which `pht()` renders at once.
    List(Vec<Phid>),
    /// The Bugzilla field's `renderFieldLink()` of a value.
    Bug(String),
    /// `PhabricatorAuditTransaction`'s "committed" title
    /// (`TYPE_COMMIT`): its links render in another order than they show
    /// (the author, the committer, then the commit), and the author
    /// commits when no one else is named.
    Committed {
        author: Actor,
        committer: Option<Actor>,
        commit: Phid,
    },
}

/// A commit's author or committer in its "committed" title: a user's
/// link, or the name Git recorded.
#[derive(Debug, Clone)]
enum Actor {
    Link(Phid),
    Name(String),
}

impl Piece {
    /// The PHIDs of [`Piece::Committed`]'s links.
    fn committed_phids(&self) -> Vec<Phid> {
        let Self::Committed {
            author,
            committer,
            commit,
        } = self
        else {
            return Vec::new();
        };
        let mut phids: Vec<Phid> = [Some(author), committer.as_ref()]
            .into_iter()
            .flatten()
            .filter_map(|actor| match actor {
                Actor::Link(phid) => Some(phid.clone()),
                Actor::Name(_) => None,
            })
            .collect();
        phids.push(commit.clone());
        phids
    }
}

/// `renderPolicyName()` of the global policies.
fn policy_display_name(policy: &Value) -> Option<&'static str> {
    match policy.as_str()? {
        "public" => Some("Public (No Login Required)"),
        "users" => Some("All Users"),
        _ => None,
    }
}

/// `pht()` with the English plural of a count: `one` or `many`.
fn plural<'a>(count: usize, one: &'a str, many: &'a str) -> &'a str {
    if count == 1 { one } else { many }
}

/// A timeline event's title: `getTitle()`, the link to the details of a
/// text's change (`buildChangeDetailsLink()`) and the link to the Herald
/// transcript of the edit (`buildExtraInformationLink()`).
fn title(transaction: &Transaction) -> Result<Vec<Piece>, PageError> {
    let mut pieces = get_title(transaction)?;
    if transaction.kind == "differential:inline" {
        return Ok(pieces);
    }
    if matches!(
        transaction.kind.as_str(),
        "differential.revision.summary" | "differential.revision.testplan"
    ) {
        pieces.push(Piece::Text(" ".to_owned()));
        pieces.push(Piece::Html(format!(
            "<a href=\"/transactions/detail/{}/\" data-sigil=\"workflow\">(Show Details)</a>",
            transaction.phid
        )));
    }
    // `DifferentialTransaction::renderExtraInformationLink()`: how a
    // closing found its revision.
    if transaction
        .metadata("revisionMatchData")
        .is_some_and(phab_core::php::is_truthy)
    {
        pieces.push(Piece::Text(" ".to_owned()));
        pieces.push(Piece::Html(format!(
            "<span class=\"phui-timeline-extra-information\"> \u{b7}  <a href=\"/differential/revision/closedetails/{}/\" data-sigil=\"workflow\">Explain Why</a></span>",
            escape(transaction.phid.as_str())
        )));
    } else if let Some(transcript) = transaction.metadata("herald:transcriptID")
        && phab_core::php::is_truthy(transcript)
    {
        let transcript = phab_core::php::string_cast(transcript);
        pieces.push(Piece::Text(" ".to_owned()));
        pieces.push(Piece::Html(format!(
            "<span class=\"phui-timeline-extra-information\"> \u{b7}  <a href=\"/herald/transcript/{}/\">View Herald Transcript</a></span>",
            escape(&transcript)
        )));
    }
    Ok(pieces)
}

/// `getTitle()`: the pieces.
#[expect(
    clippy::too_many_lines,
    reason = "one arm per transaction type, as getTitle() switches"
)]
fn get_title(transaction: &Transaction) -> Result<Vec<Piece>, PageError> {
    let unsupported = || PageError::Fallback("transaction titles Rust can't render");
    let author = transaction.author.clone();
    let text = |text: &str| Piece::Text(text.to_owned());
    // `DifferentialTransaction::getTitle()` renders the author first.
    let mut pieces = Vec::new();
    match transaction.kind.as_str() {
        "differential:inline" => {
            return Ok(vec![Piece::Link(author), text(" added inline comments.")]);
        }
        "differential:action" => {
            return Err(unsupported());
        }
        _ => pieces.push(Piece::Discard(author.clone())),
    }
    let simple = |pieces: &mut Vec<Piece>, rest: &str| {
        pieces.push(Piece::Link(author.clone()));
        pieces.push(text(rest));
    };
    match transaction.kind.as_str() {
        "core:create" => {
            pieces.push(Piece::Link(author.clone()));
            pieces.push(Piece::Discard(transaction.object.clone()));
            pieces.push(text(" created this revision."));
        }
        "core:comment" => simple(&mut pieces, " added a comment."),
        // `PhabricatorAuditTransaction::getTitle()` of `TYPE_COMMIT`:
        // the author's and the committer's links, or their names.
        "audit:commit" => {
            let actor =
                |phid: &str, name: &str| match transaction.new.get(phid).and_then(Value::as_str) {
                    Some(phid) if phab_core::php::is_truthy_str(phid) => {
                        Some(Actor::Link(Phid::new(phid)))
                    }
                    Some(_) | None => transaction
                        .new
                        .get(name)
                        .and_then(Value::as_str)
                        .filter(|name| phab_core::php::is_truthy_str(name))
                        .map(|name| Actor::Name(name.to_owned())),
                };
            let author = actor("authorPHID", "authorName").unwrap_or(Actor::Name(String::new()));
            pieces.push(Piece::Committed {
                author,
                committer: actor("committerPHID", "committerName"),
                commit: transaction.object.clone(),
            });
        }
        "core:view-policy" | "core:edit-policy" => {
            let name = policy_display_name(&transaction.new).ok_or_else(unsupported)?;
            if !transaction.flag("core.create") {
                return Err(unsupported());
            }
            let what = if transaction.kind == "core:view-policy" {
                "visibility"
            } else {
                "edit policy"
            };
            pieces.push(Piece::Link(author.clone()));
            pieces.push(text(&format!(
                " created this object with {what} \"{name}\"."
            )));
        }
        "core:subscribers" => {
            let (added, removed) = list_changes(&transaction.old, &transaction.new);
            if added.len() > 4 || removed.len() > 4 {
                return Err(unsupported());
            }
            pieces.push(Piece::Link(author.clone()));
            match (added.is_empty(), removed.is_empty()) {
                (false, false) => {
                    pieces.push(text(" edited subscribers, added: "));
                    pieces.push(Piece::Links(added));
                    pieces.push(text("; removed: "));
                    pieces.push(Piece::Links(removed));
                    pieces.push(text("."));
                }
                (false, true) => {
                    pieces.push(text(plural(
                        added.len(),
                        " added a subscriber: ",
                        " added subscribers: ",
                    )));
                    pieces.push(Piece::Links(added));
                    pieces.push(text("."));
                }
                (true, false) => {
                    pieces.push(text(plural(
                        removed.len(),
                        " removed a subscriber: ",
                        " removed subscribers: ",
                    )));
                    pieces.push(Piece::Links(removed));
                    pieces.push(text("."));
                }
                (true, true) => return Err(unsupported()),
            }
        }
        "core:edge" => {
            let edge_type = match transaction.metadata("edge:type") {
                Some(Value::Number(number)) => number.as_i64(),
                Some(Value::String(text)) => text.parse().ok(),
                _ => None,
            };
            // `PhabricatorObjectMentionedByObjectEdgeType`: "mentioned this
            // in", for the objects added. PHP hides it when the first one
            // is policy filtered ([`policy_filtered_mentions()`]); Rust has
            // no handle for other objects it can't name, and the page goes
            // to PHP.
            if edge_type == Some(phab_db::edges::OBJECT_MENTIONED_BY_OBJECT) {
                let (added, removed) = edge_changes(transaction)?;
                if added.is_empty() || !removed.is_empty() {
                    return Err(unsupported());
                }
                pieces.push(Piece::Link(author.clone()));
                pieces.push(text(" mentioned this in "));
                pieces.push(Piece::Links(added));
                pieces.push(text("."));
                return Ok(pieces);
            }
            // The edge type's strings (`getTransactionAddString()`...), as
            // the US English translation words them.
            let (noun, nouns) = match edge_type {
                Some(phab_db::edges::OBJECT_HAS_PROJECT) => ("a project", "projects"),
                Some(phab_db::edges::REVISION_DEPENDS_ON_REVISION) => {
                    ("a parent revision", "parent revisions")
                }
                Some(phab_db::edges::REVISION_DEPENDED_ON_BY_REVISION) => {
                    ("a child revision", "child revisions")
                }
                // "edited commits, added X; removed Y." words it otherwise.
                Some(phab_db::edges::REVISION_HAS_COMMIT) => {
                    let (added, removed) = edge_changes(transaction)?;
                    if !added.is_empty() && !removed.is_empty() {
                        return Err(unsupported());
                    }
                    ("a commit", "commits")
                }
                _ => return Err(unsupported()),
            };
            let (added, removed) = edge_changes(transaction)?;
            pieces.push(Piece::Link(author.clone()));
            if edge_type != Some(phab_db::edges::OBJECT_HAS_PROJECT) {
                match (added.is_empty(), removed.is_empty()) {
                    (false, true) | (true, false) => {
                        let (verb, list) = if removed.is_empty() {
                            ("added", added)
                        } else {
                            ("removed", removed)
                        };
                        let what = if list.len() == 1 { noun } else { nouns };
                        pieces.push(text(&format!(" {verb} {what}: ")));
                        pieces.push(Piece::Links(list));
                        pieces.push(text("."));
                    }
                    (false, false) => {
                        pieces.push(text(&format!(" edited {nouns}, added: ")));
                        pieces.push(Piece::Links(added));
                        pieces.push(text("; removed: "));
                        pieces.push(Piece::Links(removed));
                        pieces.push(text("."));
                    }
                    (true, true) => return Err(unsupported()),
                }
                return Ok(pieces);
            }
            match (added.is_empty(), removed.is_empty()) {
                (false, true) => {
                    pieces.push(text(plural(
                        added.len(),
                        " added a project: ",
                        " added projects: ",
                    )));
                    pieces.push(Piece::Links(added));
                    pieces.push(text("."));
                }
                (true, false) => {
                    pieces.push(text(plural(
                        removed.len(),
                        " removed a project: ",
                        " removed projects: ",
                    )));
                    pieces.push(Piece::Links(removed));
                    pieces.push(text("."));
                }
                _ => return Err(unsupported()),
            }
        }
        "differential:update" => {
            if transaction.flag("isCommitUpdate") {
                pieces.push(text(
                    "This revision was automatically updated to reflect the committed changes.",
                ));
                return Ok(pieces);
            }
            let diff = transaction.new.as_str().ok_or_else(unsupported)?;
            pieces.push(Piece::Link(author.clone()));
            pieces.push(text(" updated this revision to "));
            pieces.push(Piece::Plain(Phid::new(diff)));
            pieces.push(text("."));
        }
        "differential.revision.request" => {
            let source = transaction
                .metadata("promotion.source")
                .and_then(Value::as_str);
            if matches!(source, Some("harbormaster" | "viewer" | "author")) {
                simple(&mut pieces, " published this revision for review.");
            } else {
                simple(&mut pieces, " requested review of this revision.");
            }
        }
        "differential.revision.accept" => {
            if transaction
                .new
                .as_array()
                .is_some_and(|reviewers| !reviewers.is_empty())
                || transaction.new.is_object()
            {
                return Err(unsupported());
            }
            simple(&mut pieces, " accepted this revision.");
        }
        "differential.revision.reject" => {
            simple(&mut pieces, " requested changes to this revision.");
        }
        "differential.revision.plan" => {
            if transaction.flag("draft.demote") {
                return Err(unsupported());
            }
            simple(&mut pieces, " planned changes to this revision.");
        }
        "differential.revision.abandon" => simple(&mut pieces, " abandoned this revision."),
        "differential.revision.resign" => simple(&mut pieces, " resigned from this revision."),
        "differential.revision.commandeer" => {
            simple(&mut pieces, " commandeered this revision.");
        }
        "differential.revision.reclaim" => simple(&mut pieces, " reclaimed this revision."),
        "differential.revision.reopen" => simple(&mut pieces, " reopened this revision."),
        "differential.revision.close" => match &transaction.closing {
            _ if transaction
                .metadata("commitPHID")
                .is_none_or(|phid| !phab_core::php::is_truthy(phid)) =>
            {
                simple(&mut pieces, " closed this revision.");
            }
            ClosingCommit::Unresolved => return Err(unsupported()),
            ClosingCommit::Hidden => simple(&mut pieces, " closed this revision."),
            ClosingCommit::Visible(closing) => {
                pieces.push(text("Closed by commit "));
                pieces.push(Piece::Plain(closing.commit.clone()));
                match (&closing.author, &closing.committer) {
                    (None, _) => pieces.push(text(".")),
                    (Some(author), committer) => {
                        pieces.push(text(" (authored by "));
                        pieces.push(Piece::Plain(author.clone()));
                        if let Some(committer) = committer.as_ref().filter(|c| *c != author) {
                            pieces.push(text(", committed by "));
                            pieces.push(Piece::Plain(committer.clone()));
                        }
                        pieces.push(text(")."));
                    }
                }
            }
        },
        // `DifferentialRevisionVoidTransaction` has no title of its own
        // (timelines hide it): `PhabricatorApplicationTransaction::getTitle()`'s
        // default outside developer mode, which [`load_titles()`] checks.
        "differential.revision.void" => simple(&mut pieces, " edited this Differential Revision."),
        "differential.builds.wrong" => {
            pieces.push(text(
                "This revision was landed with ongoing or failed builds.",
            ));
        }
        "core:inlinestate" => {
            let (done, undone) = inline_state_counts(transaction).ok_or_else(unsupported)?;
            let count = |count: usize, one: &str, many: &str| -> Result<String, PageError> {
                // `PhutilNumber` groups the thousands.
                match count {
                    0 => Ok(String::new()),
                    1 => Ok(one.to_owned()),
                    2..1000 => Ok(format!("{count} {many}")),
                    _ => Err(unsupported()),
                }
            };
            let done_text = count(done, "an inline comment", "inline comments")?;
            let undone_text = count(undone, "an inline comment", "inline comments")?;
            pieces.push(Piece::Link(author.clone()));
            pieces.push(text(&match (done, undone) {
                (0, 0) => return Err(unsupported()),
                (_, 0) => format!(" marked {done_text} as done."),
                (0, _) => format!(" marked {undone_text} as not done."),
                // The translation says "as done" for both when both are
                // plural.
                (2.., 2..) => {
                    format!(" marked {done_text} as done and {undone_text} as done.")
                }
                _ => format!(" marked {done_text} as done and {undone_text} as not done."),
            }));
        }
        "differential.revision.wrong" => {
            let (name, ..) = transaction
                .new
                .as_str()
                .and_then(super::status_tag)
                .ok_or_else(unsupported)?;
            pieces.push(text(
                "This revision was not accepted when it landed; it landed in state ",
            ));
            pieces.push(Piece::Html(value_span(name)));
            pieces.push(text("."));
        }
        "differential.revision.status" => {
            let status = match transaction.new.as_str() {
                Some("accepted") => "This revision is now accepted and ready to land.",
                Some("needs-revision") => "This revision now requires changes to proceed.",
                Some("needs-review") => "This revision now requires review to proceed.",
                _ => return Err(unsupported()),
            };
            pieces.push(text(status));
        }
        "differential.revision.title" => {
            let (Some(old), Some(new)) = (transaction.old.as_str(), transaction.new.as_str())
            else {
                return Err(unsupported());
            };
            pieces.push(Piece::Link(author.clone()));
            pieces.push(text(" retitled this revision from "));
            pieces.push(Piece::Html(value_span(old)));
            pieces.push(text(" to "));
            pieces.push(Piece::Html(value_span(new)));
            pieces.push(text("."));
        }
        "differential.revision.summary" | "differential.revision.testplan" => {
            let what = if transaction.kind == "differential.revision.summary" {
                " edited the summary of this revision."
            } else {
                " edited the test plan for this revision."
            };
            simple(&mut pieces, what);
        }
        "differential.revision.reviewers" => reviewers_title(transaction, &mut pieces)?,
        // The audit actions (`DiffusionCommitAuditTransaction`s).
        "diffusion.commit.accept" => simple(&mut pieces, " accepted this commit."),
        "diffusion.commit.concern" => {
            simple(&mut pieces, " raised a concern with this commit.");
        }
        "diffusion.commit.resign" => simple(&mut pieces, " resigned from this commit."),
        "diffusion.commit.verify" => {
            simple(&mut pieces, " requested verification of this commit.");
        }
        // `DiffusionCommitStateTransaction::getTitle()`: "Partially
        // Audited" has none (PHP's default title), and stays PHP's.
        "diffusion.commit.state" => {
            let status = match transaction.new.as_str() {
                Some("none") => "This commit no longer requires audit.",
                Some("needs-audit") => "This commit now requires audit.",
                Some("concern-raised") => "This commit now has outstanding concerns.",
                Some("needs-verification") => "This commit now requires verification by auditors.",
                Some("audited") => "All concerns with this commit have now been addressed.",
                _ => return Err(PageError::Fallback("audit states Rust can't show")),
            };
            pieces.push(text(status));
        }
        "diffusion.commit.auditors" => auditors_title(transaction, &mut pieces)?,
        "harbormaster:buildable" => {
            // `DifferentialRevisionBuildableTransaction::getTitle()`.
            let buildable = transaction
                .metadata("harbormaster:buildablePHID")
                .and_then(Value::as_str)
                .filter(|phid| !phid.is_empty())
                .ok_or_else(unsupported)?;
            let (verb, end) = match transaction.new.as_str() {
                Some("passed") => (" completed remote builds in ", "."),
                Some("failed") => (" failed remote builds in ", "!"),
                _ => return Err(unsupported()),
            };
            pieces.push(Piece::Link(author.clone()));
            pieces.push(text(verb));
            pieces.push(Piece::Plain(Phid::new(buildable)));
            pieces.push(text(end));
        }
        "core:customfield" => {
            // `DifferentialBugzillaBugIDField::getApplicationTransactionTitle()`,
            // the only custom field Rust shows.
            if transaction
                .metadata("customfield:key")
                .and_then(Value::as_str)
                != Some("differential:bugzilla-bug-id")
            {
                return Err(unsupported());
            }
            let value = |value: &Value| match value {
                Value::Null => Ok(None),
                Value::String(text) => {
                    Ok(phab_core::php::is_truthy_str(text).then(|| text.clone()))
                }
                _ => Err(unsupported()),
            };
            let (old, new) = (value(&transaction.old)?, value(&transaction.new)?);
            pieces.push(Piece::Link(author.clone()));
            match (old, new) {
                (Some(old), None) => {
                    pieces.push(text(" removed Bugzilla Bug ID "));
                    pieces.push(Piece::Bug(old));
                    pieces.push(text("."));
                }
                (None, Some(new)) => {
                    pieces.push(text(" added Bugzilla Bug ID "));
                    pieces.push(Piece::Bug(new));
                    pieces.push(text("."));
                }
                (Some(old), Some(new)) => {
                    pieces.push(text(" changed the Bugzilla Bug ID from "));
                    pieces.push(Piece::Bug(old));
                    pieces.push(text(" to "));
                    pieces.push(Piece::Bug(new));
                    pieces.push(text("."));
                }
                (None, None) => pieces.push(text(" updated the bug number.")),
            }
        }
        _ => return Err(unsupported()),
    }
    Ok(pieces)
}

/// A transaction of a revision as Herald's transcripts list it
/// (`HeraldTranscriptController::buildTransactionsTranscriptPanel()`): its
/// ID, its date and its title (`getTitle()`).
pub(crate) struct TitledTransaction {
    pub(crate) id: i64,
    pub(crate) date: i64,
    pieces: Vec<Piece>,
}

/// A piece of a title other modules build ([`TitledTransaction::new()`]).
pub(crate) enum TitlePiece {
    /// HTML.
    Html(String),
    /// `renderHandleLink()`: a hovercard link.
    Link(Phid),
    /// A hovercard link PHP renders and throws away.
    Discard(Phid),
}

impl TitledTransaction {
    /// A title built elsewhere, like a Herald rule transaction's.
    pub(crate) fn new(id: i64, date: i64, pieces: Vec<TitlePiece>) -> Self {
        let pieces = pieces
            .into_iter()
            .map(|piece| match piece {
                TitlePiece::Html(html) => Piece::Html(html),
                TitlePiece::Link(phid) => Piece::Link(phid),
                TitlePiece::Discard(phid) => Piece::Discard(phid),
            })
            .collect();
        Self { id, date, pieces }
    }

    /// The PHIDs whose handles the title renders.
    pub(crate) fn handle_phids(&self) -> Vec<Phid> {
        let mut phids = Vec::new();
        for piece in &self.pieces {
            match piece {
                Piece::Link(phid) | Piece::Discard(phid) | Piece::Plain(phid) => {
                    phids.push(phid.clone());
                }
                Piece::Links(list) | Piece::List(list) => phids.extend(list.iter().cloned()),
                Piece::Text(_) | Piece::Html(_) | Piece::Bug(_) => {}
                Piece::Committed { .. } => phids.extend(piece.committed_phids()),
            }
        }
        phids
    }

    /// Renders the title, as `getTitle()` renders it: its handle links
    /// number their metadata then, the discarded ones included.
    pub(crate) fn render(
        &self,
        resources: &mut Resources,
        handles: &Handles,
    ) -> Result<String, PageError> {
        render_title(resources, handles, &self.pieces)
    }
}

/// The transactions of `revision` among `phids` (as the viewer, who sees
/// the revision), with their titles and the handles the titles render.
pub(crate) async fn load_titles<S: WebState>(
    state: &S,
    viewer: &WebUser,
    revision: &Phid,
    phids: &[Phid],
) -> Result<(HashMap<Phid, TitledTransaction>, Handles), PageError> {
    let database = state.database();
    let mut found = Vec::new();
    if !phids.is_empty() {
        let sql = format!(
            "SELECT id, phid, authorPHID, viewPolicy, transactionType, oldValue, newValue, \
               metadata, dateCreated FROM {} WHERE objectPHID = ? AND phid IN ({}) ORDER BY id",
            database.table("differential", "differential_transaction"),
            phab_db::placeholders(phids.len())
        );
        found = phab_db::bind_all(
            phab_db::sqlx::query(&sql).bind(revision.as_str()),
            phids.iter().map(Phid::as_str),
        )
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    }
    let mut transactions = Vec::new();
    for row in &found {
        let view_policy = rows::text(row, "viewPolicy")?;
        if !visible_policy(&view_policy, !viewer.is_anonymous()) {
            return Err(PageError::Fallback("transactions with custom policies"));
        }
        let transaction = Transaction {
            id: rows::int(row, "id")?,
            phid: Phid::new(rows::text(row, "phid")?),
            author: Phid::new(rows::text(row, "authorPHID")?),
            object: revision.clone(),
            kind: rows::text(row, "transactionType")?,
            old: rows::json(row, "oldValue")?,
            new: rows::json(row, "newValue")?,
            metadata: rows::json(row, "metadata")?,
            source: String::new(),
            date: rows::int(row, "dateCreated")?,
            comment_version: 0,
            comment: None,
            closing: ClosingCommit::Unresolved,
        };
        transactions.push(transaction);
    }
    resolve_closings(state, viewer, &mut transactions).await?;
    // In developer mode, the default title names the transaction type.
    if state.config().truthy("phabricator.developer-mode")
        && transactions
            .iter()
            .any(|transaction| transaction.kind == "differential.revision.void")
    {
        return Err(PageError::Fallback("transaction titles Rust can't render"));
    }
    let mut titled = HashMap::new();
    let mut handle_phids = Vec::new();
    for transaction in transactions {
        let pieces = get_title(&transaction)?;
        for piece in &pieces {
            match piece {
                Piece::Link(phid) | Piece::Discard(phid) | Piece::Plain(phid) => {
                    handle_phids.push(phid.clone());
                }
                Piece::Links(list) | Piece::List(list) => handle_phids.extend(list.iter().cloned()),
                Piece::Text(_) | Piece::Html(_) | Piece::Bug(_) => {}
                Piece::Committed { .. } => handle_phids.extend(piece.committed_phids()),
            }
        }
        titled.insert(
            transaction.phid.clone(),
            TitledTransaction {
                id: transaction.id,
                date: transaction.date,
                pieces,
            },
        );
    }
    let handles = super::load_handles(state, viewer, &handle_phids).await?;
    Ok((titled, handles))
}

/// The transactions among `phids` of `project`, which the Herald
/// transcripts of `PhabricatorProjectHeraldAdapter` list (as the viewer,
/// who sees the project), with their titles and the handles the titles
/// render: the creation (`core:create`, and `project:name` from nothing),
/// "<author> created this project." (`PhabricatorProjectTransaction`,
/// `PhabricatorProjectNameTransaction` through it). Other transactions, rows with
/// other policies than `public` and `users`, and transactions of another
/// object go to PHP.
pub(crate) async fn load_project_titles<S: WebState>(
    state: &S,
    viewer: &WebUser,
    project: &Phid,
    phids: &[Phid],
) -> Result<(HashMap<Phid, TitledTransaction>, Handles), PageError> {
    let database = state.database();
    let mut found = Vec::new();
    if !phids.is_empty() {
        let sql = format!(
            "SELECT id, phid, objectPHID, authorPHID, viewPolicy, transactionType, oldValue, \
               dateCreated FROM {} WHERE phid IN ({}) ORDER BY id",
            database.table("project", "project_transaction"),
            phab_db::placeholders(phids.len())
        );
        found = phab_db::bind_all(phab_db::sqlx::query(&sql), phids.iter().map(Phid::as_str))
            .fetch_all(database.pool())
            .await
            .map_err(DbError::from)?;
    }
    let mut titled = HashMap::new();
    let mut handle_phids = Vec::new();
    for row in &found {
        if rows::text(row, "objectPHID")? != project.as_str() {
            return Err(PageError::Fallback("transactions of another object"));
        }
        if !visible_policy(&rows::text(row, "viewPolicy")?, !viewer.is_anonymous()) {
            return Err(PageError::Fallback("transactions with custom policies"));
        }
        let created = match rows::text(row, "transactionType")?.as_str() {
            "core:create" => true,
            "project:name" => rows::json(row, "oldValue")?.is_null(),
            _ => false,
        };
        if !created {
            return Err(PageError::Fallback("project transactions Rust can't title"));
        }
        let author = Phid::new(rows::text(row, "authorPHID")?);
        handle_phids.push(author.clone());
        titled.insert(
            Phid::new(rows::text(row, "phid")?),
            TitledTransaction {
                id: rows::int(row, "id")?,
                date: rows::int(row, "dateCreated")?,
                // `PhabricatorProjectTransaction::getTitle()` renders the
                // author's link first, which it throws away for these.
                pieces: vec![
                    Piece::Discard(author.clone()),
                    Piece::Link(author),
                    Piece::Text(" created this project.".to_owned()),
                ],
            },
        );
    }
    let handles = super::load_handles(state, viewer, &handle_phids).await?;
    Ok((titled, handles))
}

/// `renderValue()`.
fn value_span(value: &str) -> String {
    phutil_tag(
        "span",
        &Attrs::new().with("class", "phui-timeline-value"),
        Some(&escape(value)),
    )
}

/// `PhabricatorEdgeChangeRecord` of a `core:edge` transaction.
fn edge_changes(transaction: &Transaction) -> Result<(Vec<Phid>, Vec<Phid>), PageError> {
    let destinations = |value: &Value| -> Result<Vec<String>, PageError> {
        let items: Vec<&Value> = match value {
            Value::Object(entries) => entries.values().collect(),
            Value::Array(items) => items.iter().collect(),
            Value::Null => Vec::new(),
            _ => return Err(PageError::Fallback("edge values Rust can't read")),
        };
        let mut phids = Vec::new();
        for item in items {
            let phid = match item {
                Value::String(phid) => phid.clone(),
                Value::Object(edge) => edge
                    .get("dst")
                    .and_then(Value::as_str)
                    .ok_or(PageError::Fallback("edge values Rust can't read"))?
                    .to_owned(),
                _ => return Err(PageError::Fallback("edge values Rust can't read")),
            };
            if !phids.contains(&phid) {
                phids.push(phid);
            }
        }
        Ok(phids)
    };
    let old = destinations(&transaction.old)?;
    let new = destinations(&transaction.new)?;
    Ok((
        new.iter()
            .filter(|phid| !old.contains(phid))
            .map(Phid::new)
            .collect(),
        old.iter()
            .filter(|phid| !new.contains(phid))
            .map(Phid::new)
            .collect(),
    ))
}

/// `renderReviewerEditTitle()` of the timeline: each sentence renders the
/// author again.
#[expect(
    clippy::too_many_lines,
    reason = "the reviewer and blocking sentences, as PHP builds them"
)]
/// `DiffusionCommitAuditorsTransaction::getTitle()`, as the US English
/// translation words it: the auditors removed and added (the keys of the
/// maps of auditors' statuses), each list a `PHUIHandleListView`.
fn auditors_title(transaction: &Transaction, pieces: &mut Vec<Piece>) -> Result<(), PageError> {
    let keys = |value: &Value| -> Result<Vec<String>, PageError> {
        match value {
            Value::Object(entries) => Ok(entries.keys().cloned().collect()),
            Value::Array(items) if items.is_empty() => Ok(Vec::new()),
            _ => Err(PageError::Fallback("auditor values Rust can't read")),
        }
    };
    let old = keys(&transaction.old)?;
    let new = keys(&transaction.new)?;
    let added: Vec<Phid> = new
        .iter()
        .filter(|phid| !old.contains(phid))
        .map(Phid::new)
        .collect();
    let removed: Vec<Phid> = old
        .iter()
        .filter(|phid| !new.contains(phid))
        .map(Phid::new)
        .collect();
    pieces.push(Piece::Link(transaction.author.clone()));
    match (added.is_empty(), removed.is_empty()) {
        (false, false) => {
            pieces.push(Piece::Text(" edited auditors, removed: ".to_owned()));
            pieces.push(Piece::List(removed));
            pieces.push(Piece::Text("; added: ".to_owned()));
            pieces.push(Piece::List(added));
        }
        (false, true) => {
            pieces.push(Piece::Text(
                plural(added.len(), " added an auditor: ", " added auditors: ").to_owned(),
            ));
            pieces.push(Piece::List(added));
        }
        (true, false) => {
            pieces.push(Piece::Text(
                plural(
                    removed.len(),
                    " removed an auditor: ",
                    " removed auditors: ",
                )
                .to_owned(),
            ));
            pieces.push(Piece::List(removed));
        }
        (true, true) => return Err(PageError::Fallback("auditor changes without effect")),
    }
    pieces.push(Piece::Text(".".to_owned()));
    Ok(())
}

fn reviewers_title(transaction: &Transaction, pieces: &mut Vec<Piece>) -> Result<(), PageError> {
    let keys = |value: &Value| -> Result<Vec<(String, String)>, PageError> {
        match value {
            Value::Object(entries) => Ok(entries
                .iter()
                .map(|(key, status)| {
                    (
                        key.clone(),
                        phab_core::php::string_cast(status).into_owned(),
                    )
                })
                .collect()),
            Value::Array(items) if items.is_empty() => Ok(Vec::new()),
            Value::Null => Ok(Vec::new()),
            _ => Err(PageError::Fallback("reviewer values Rust can't read")),
        }
    };
    let old = keys(&transaction.old)?;
    let new = keys(&transaction.new)?;
    let added: Vec<Phid> = new
        .iter()
        .filter(|(phid, _)| !old.iter().any(|(known, _)| known == phid))
        .map(|(phid, _)| Phid::new(phid))
        .collect();
    let removed: Vec<Phid> = old
        .iter()
        .filter(|(phid, _)| !new.iter().any(|(known, _)| known == phid))
        .map(|(phid, _)| Phid::new(phid))
        .collect();
    let author = transaction.author.clone();
    let mut sentences = 0;
    let mut sentence = |pieces: &mut Vec<Piece>, parts: Vec<Piece>| {
        if sentences > 0 {
            pieces.push(Piece::Text(" ".to_owned()));
        }
        sentences += 1;
        pieces.extend(parts);
    };
    match (added.is_empty(), removed.is_empty()) {
        (false, false) => {
            let count = added.len() + removed.len();
            sentence(
                pieces,
                vec![
                    Piece::Link(author.clone()),
                    Piece::Text(format!(
                        " edited {count} reviewer(s), added {}: ",
                        added.len()
                    )),
                    Piece::List(added),
                    Piece::Text(format!("; removed {}: ", removed.len())),
                    Piece::List(removed),
                    Piece::Text(".".to_owned()),
                ],
            );
        }
        (false, true) => sentence(
            pieces,
            vec![
                Piece::Link(author.clone()),
                Piece::Text(
                    plural(added.len(), " added a reviewer: ", " added reviewers: ").to_owned(),
                ),
                Piece::List(added),
                Piece::Text(".".to_owned()),
            ],
        ),
        (true, false) => sentence(
            pieces,
            vec![
                Piece::Link(author.clone()),
                Piece::Text(
                    plural(
                        removed.len(),
                        " removed a reviewer: ",
                        " removed reviewers: ",
                    )
                    .to_owned(),
                ),
                Piece::List(removed),
                Piece::Text(".".to_owned()),
            ],
        ),
        (true, true) => {}
    }
    let mut blocks = Vec::new();
    let mut unblocks = Vec::new();
    for (phid, status) in &new {
        let Some((_, old_status)) = old.iter().find(|(known, _)| known == phid) else {
            continue;
        };
        if !phab_core::php::is_truthy_str(old_status) {
            continue;
        }
        let was = old_status == "blocking";
        let now = status == "blocking";
        if now && !was {
            blocks.push(Phid::new(phid));
        }
        if !now && was {
            unblocks.push(Phid::new(phid));
        }
    }
    match (blocks.is_empty(), unblocks.is_empty()) {
        (true, true) => {}
        (false, true) => sentence(
            pieces,
            vec![
                Piece::Link(author),
                Piece::Text(format!(" added {} blocking reviewer(s): ", blocks.len())),
                Piece::List(blocks),
                Piece::Text(".".to_owned()),
            ],
        ),
        (true, false) => sentence(
            pieces,
            vec![
                Piece::Link(author),
                Piece::Text(format!(
                    " removed {} blocking reviewer(s): ",
                    unblocks.len()
                )),
                Piece::List(unblocks),
                Piece::Text(".".to_owned()),
            ],
        ),
        (false, false) => {
            return Err(PageError::Fallback("transaction titles Rust can't render"));
        }
    }
    if sentences == 0 {
        return Err(PageError::Fallback("transaction titles Rust can't render"));
    }
    Ok(())
}

/// `getInterestingInlineStateChangeCounts()`: the comments marked done
/// and not done, without those the author marked done on their own
/// comments; `None` for values Rust can't read.
fn inline_state_counts(transaction: &Transaction) -> Option<(usize, usize)> {
    let Value::Object(states) = &transaction.new else {
        return None;
    };
    let details = transaction.metadata("inline.details");
    let (mut done, mut undone) = (0, 0);
    for (phid, state) in states {
        let is_done = state.as_str()? == "done";
        let author = details
            .and_then(|details| details.get(phid))
            .and_then(|inline| inline.get("authorPHID"))
            .and_then(Value::as_str);
        if is_done && author == Some(transaction.author.as_str()) {
            continue;
        }
        if is_done {
            done += 1;
        } else {
            undone += 1;
        }
    }
    Some((done, undone))
}

/// The mentions ("mentioned this in") `shouldHide()` hides: those whose
/// first object added is policy filtered (it exists, and the viewer can't
/// see it), by transaction ID. Rust knows it of revisions and dashboard
/// panels; the mentions by other objects keep their handles' fallback.
async fn policy_filtered_mentions<S: WebState>(
    state: &S,
    viewer: &WebUser,
    loaded: &[Transaction],
) -> Result<HashSet<i64>, PageError> {
    let mut firsts: Vec<(i64, Phid)> = Vec::new();
    for transaction in loaded {
        if transaction.kind != "core:edge" {
            continue;
        }
        let edge_type = match transaction.metadata("edge:type") {
            Some(Value::Number(number)) => number.as_i64(),
            Some(Value::String(text)) => text.parse().ok(),
            _ => None,
        };
        if edge_type != Some(phab_db::edges::OBJECT_MENTIONED_BY_OBJECT) {
            continue;
        }
        // `reset($add)`: the title renders the others, or goes to PHP.
        if let Ok((added, _)) = edge_changes(transaction)
            && let Some(first) = added.into_iter().next()
        {
            firsts.push((transaction.id, first));
        }
    }
    let of_type = |phid_type: PhidType| -> Vec<Phid> {
        let mut phids: Vec<Phid> = firsts
            .iter()
            .filter(|(_, phid)| phid.phid_type() == phid_type)
            .map(|(_, phid)| phid.clone())
            .collect();
        phids.sort();
        phids.dedup();
        phids
    };
    let database = state.database();
    let config = state.config();
    let policy_viewer = viewer.user.viewer();
    let mut hidden: HashSet<Phid> = HashSet::new();
    let revisions = of_type(PhidType::REVISION);
    if !revisions.is_empty() {
        let found = phab_app_differential::storage::load_revisions(database, &revisions).await?;
        let existing: Vec<Phid> = found.iter().map(|revision| revision.phid.clone()).collect();
        let visible: HashSet<Phid> = phab_app_differential::storage::visible_revisions(
            database,
            config,
            &policy_viewer,
            found,
            state.now(),
        )
        .await
        .map_err(super::internal)?
        .into_iter()
        .map(|revision| revision.phid)
        .collect();
        hidden.extend(existing.into_iter().filter(|phid| !visible.contains(phid)));
    }
    let panels = of_type(PhidType::new(*b"DSHP"));
    // A viewer who can't use Dashboards gets every panel policy-filtered
    // (`canViewerUseQueryApplication()` in `loadObjects()`), existing or
    // not: the mention is hidden.
    if !panels.is_empty()
        && !crate::harbormaster::can_use(state, viewer, "PhabricatorDashboardApplication").await?
    {
        hidden.extend(panels.iter().cloned());
    } else if !panels.is_empty() {
        let found = phab_app_dashboard::storage::load_panels(database, &panels).await?;
        let existing: Vec<Phid> = found.iter().map(|panel| panel.phid.clone()).collect();
        let visible: HashSet<Phid> = phab_app_dashboard::storage::visible(
            database,
            config,
            &policy_viewer,
            found,
            state.now(),
        )
        .await
        .map_err(super::internal)?
        .into_iter()
        .map(|panel| panel.phid)
        .collect();
        hidden.extend(existing.into_iter().filter(|phid| !visible.contains(phid)));
    }
    Ok(firsts
        .into_iter()
        .filter(|(_, phid)| hidden.contains(phid))
        .map(|(id, _)| id)
        .collect())
}

/// `shouldHide()`.
fn should_hide(transaction: &Transaction) -> bool {
    if transaction.has_comment() {
        return false;
    }
    match transaction.kind.as_str() {
        "differential.revision.request" => return false,
        "differential.revision.void" => return true,
        _ => {}
    }
    let is_create = transaction.flag("core.create");
    if is_create {
        match transaction.kind.as_str() {
            "core:create"
            | "core:view-policy"
            | "core:edit-policy"
            | "core:join-policy"
            | "core:interact-policy"
            | "core:space" => {}
            _ => {
                let empty = match &transaction.old {
                    Value::Array(items) => items.is_empty(),
                    Value::Object(items) => items.is_empty(),
                    Value::Null => true,
                    Value::String(text) => text.is_empty(),
                    Value::Number(number) => number.as_i64() == Some(0),
                    Value::Bool(_) => false,
                };
                if empty {
                    return true;
                }
            }
        }
        if transaction.flag("core.default") {
            return true;
        }
    }
    match transaction.kind.as_str() {
        "core:view-policy" | "core:edit-policy" if !is_create => transaction.old.is_null(),
        "core:inlinestate" => inline_state_counts(transaction) == Some((0, 0)),
        "core:edge" => {
            let edge_type = match transaction.metadata("edge:type") {
                Some(Value::Number(number)) => number.as_i64(),
                Some(Value::String(text)) => text.parse().ok(),
                _ => None,
            };
            matches!(
                edge_type,
                Some(phab_db::edges::OBJECT_MENTIONS_OBJECT | 67 | 68)
            )
        }
        _ => false,
    }
}

/// An event of the timeline: a transaction with what PHP built for it.
struct Event {
    transaction: usize,
    title: Option<Vec<Piece>>,
    icon: &'static str,
    color: Option<&'static str>,
    /// The inline comments grouped with the transaction.
    inlines: Vec<usize>,
}

/// The timeline of a revision, ready to render.
pub(crate) struct Timeline {
    transactions: Vec<Transaction>,
    /// The groups of events, in order.
    groups: Vec<Vec<Event>>,
    /// When the viewer commented: the first group shown, and the ID of
    /// its first transaction (the pager's next page).
    hidden: Option<(usize, i64)>,
    /// When there are older transactions than the page's
    /// (`getHasMoreResults()`): the cursor of the next page, the oldest
    /// transaction of this one.
    next_page: Option<i64>,
    /// The rendered comments of every transaction, in order, with their
    /// metadata marks.
    markup: Vec<String>,
    /// The paths of the inline comments' changesets, and their diffs, by
    /// ID.
    paths: HashMap<i64, (String, i64)>,
    viewer: Phid,
    revision_id: i64,
    /// The diffs of the left and right sides (`setLeftDiff()`,
    /// `setRightDiff()`): the diff compared with and the diff shown.
    left_id: i64,
    right_id: i64,
    /// The versions of a comment (`...CommentHistoryController`): without
    /// edit actions (`setShowEditActions(false)`) or pager.
    comment_history: bool,
    /// A comment form's preview (`setIsPreview()`): transactions without
    /// IDs, PHIDs or dates.
    preview: bool,
    /// `setShouldTerminate()`: the comment form isn't shown (a viewer
    /// without an edit form, as logged-out visitors may be), so the
    /// timeline ends with "the world's end".
    pub(crate) terminate: bool,
}

/// An inline comment of a summary: its ID, line and length, rendered
/// comment, and the link and note of a comment on another diff.
struct InlineItem {
    id: i64,
    line: i64,
    length: i64,
    content: String,
    elsewhere: Option<(String, String)>,
}

/// The inline comments of a file, for `PhabricatorInlineSummaryView`.
type InlineGroup = (String, Vec<InlineItem>);

/// An event as `buildEvents()` built it: its title and its content (the
/// comment and the inline comments).
type BuiltEvent<'a> = (
    &'a Event,
    Option<String>,
    (Option<String>, Vec<InlineGroup>),
);

/// The status transactions `shouldDisplayGroupWith()` shows alone: a
/// revision's (`DifferentialRevisionStatusTransaction`) and a commit's
/// (`DiffusionCommitStateTransaction`).
fn stands_alone(kind: &str) -> bool {
    matches!(
        kind,
        "differential.revision.status" | "diffusion.commit.state"
    )
}

/// `buildEvents()`: the transactions shown (`filterHiddenTransactions()`),
/// grouped (`groupRelatedTransactions()`, `groupDisplayTransactions()`)
/// and titled; with hiding for a viewer, the first group shown.
fn build_groups(
    loaded: &[Transaction],
    hiding: Option<&Phid>,
    filtered: &HashSet<i64>,
) -> Result<(Vec<Vec<Event>>, Option<usize>), PageError> {
    // `filterHiddenTransactions()`, `groupRelatedTransactions()`.
    let visible: Vec<usize> = (0..loaded.len())
        .filter(|index| {
            let transaction = &loaded[*index];
            !should_hide(transaction) && !filtered.contains(&transaction.id)
        })
        .collect();
    let mut related: Vec<(usize, Vec<usize>)> = Vec::new();
    for index in visible {
        let transaction = &loaded[index];
        if let Some((last, group)) = related.last_mut() {
            let last_transaction = &loaded[*last];
            if last_transaction.author == transaction.author
                && transaction.date - last_transaction.date <= 60
                && matches!(
                    last_transaction.kind.as_str(),
                    "core:comment" | "differential:inline"
                )
                && transaction.kind == "differential:inline"
            {
                group.push(index);
                continue;
            }
        }
        related.push((index, Vec::new()));
    }
    // `groupDisplayTransactions()`.
    let mut display: Vec<Vec<(usize, Vec<usize>)>> = Vec::new();
    for entry in related {
        let transaction = &loaded[entry.0];
        let joins = display.last().is_some_and(|group| {
            !stands_alone(&transaction.kind)
                && group.iter().all(|(other, _)| {
                    let other = &loaded[*other];
                    !stands_alone(&other.kind)
                        && other.author == transaction.author
                        && !other.is_comment()
                        && other.source == transaction.source
                        && (other.date - transaction.date).abs() <= 120
                })
        });
        if joins {
            if let Some(group) = display.last_mut() {
                group.push(entry);
            }
        } else {
            display.push(vec![entry]);
        }
    }
    // `buildEvents()` with hiding: the groups before the viewer's latest
    // comment are hidden, unless that would hide only a few (the two
    // groups at each end are never examined).
    let count = display.len();
    let shown_from = hiding.and_then(|viewer| {
        (2..count.saturating_sub(2)).rev().find(|index| {
            display[*index].iter().any(|(transaction, _)| {
                let transaction = &loaded[*transaction];
                transaction.author == *viewer && transaction.kind == "core:comment"
            })
        })
    });
    let mut groups = Vec::new();
    for mut group in display {
        group.sort_by_key(|(index, _)| {
            let transaction = &loaded[*index];
            (std::cmp::Reverse(transaction.strength()), transaction.id)
        });
        let size = group.len();
        let mut events = Vec::new();
        for (index, inlines) in group {
            let transaction = &loaded[index];
            // `shouldSuppressTitle()`.
            let title = if size > 1 && transaction.kind == "core:comment" {
                None
            } else {
                Some(title(transaction)?)
            };
            let (icon, color) = transaction.icon()?;
            events.push(Event {
                transaction: index,
                title,
                icon,
                color,
                inlines,
            });
        }
        groups.push(events);
    }
    Ok((groups, shown_from))
}

/// The transactions a timeline shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Page {
    /// The revision page's: every transaction, the groups before the
    /// viewer's latest comment hidden.
    Revision,
    /// `/transactions/showolder/`'s (`AphrontCursorPagerView`): the
    /// transactions before this ID (all of them without one), without
    /// hiding.
    Older(Option<i64>),
    /// `/transactions/showolder/` before a cursor: the transactions just
    /// newer than this ID, without hiding.
    Newer(i64),
}

/// Loads the transactions, their comments and inline comments.
pub(super) async fn load<S: WebState>(
    state: &S,
    viewer: &WebUser,
    revision: &Revision,
    sides: (&DiffRow, &DiffRow),
    comparison: &super::versus::Comparison,
) -> Result<Timeline, PageError> {
    load_page(state, viewer, revision, (sides, comparison), Page::Revision).await
}

/// The transaction and comment tables of an object's timeline, and the
/// column of the inline comments' changeset (a commit's path).
#[derive(Clone, Copy)]
struct Tables {
    transactions: (&'static str, &'static str),
    comments: (&'static str, &'static str),
    inline_column: &'static str,
}

/// A revision's (`DifferentialTransaction`).
const REVISION_TABLES: Tables = Tables {
    transactions: ("differential", "differential_transaction"),
    comments: ("differential", "differential_transaction_comment"),
    inline_column: "changesetID",
};

/// A commit's (`PhabricatorAuditTransaction`).
const COMMIT_TABLES: Tables = Tables {
    transactions: ("audit", "audit_transaction"),
    comments: ("audit", "audit_transaction_comment"),
    inline_column: "pathID",
};

/// Whether a transaction's or comment's view policy is one Rust checks
/// itself: "public", or "users" for a signed-in viewer (a logged-out
/// visitor of a public install doesn't pass it, and PHP hides the row).
/// Anything else is PHP's.
fn visible_policy(policy: &str, signed_in: bool) -> bool {
    policy == "public" || (policy == "users" && signed_in)
}

/// The transactions of a page of `object`'s timeline, with their comments,
/// and the cursor of the next page; and the comments' texts and PHIDs to
/// mark up.
#[expect(
    clippy::too_many_lines,
    reason = "the query, the pager and the comments, in PHP's order"
)]
async fn load_transactions<S: WebState>(
    state: &S,
    (object, signed_in): (&Phid, bool),
    tables: Tables,
    page: Page,
) -> Result<(Vec<Transaction>, Option<i64>, Vec<String>, Vec<String>), PageError> {
    let database = state.database();
    let (before, order) = match page {
        Page::Older(Some(_)) => (" AND id < ?", "DESC"),
        Page::Newer(_) => (" AND id > ?", "ASC"),
        Page::Older(None) | Page::Revision => ("", "DESC"),
    };
    let sql = format!(
        "SELECT id, phid, authorPHID, viewPolicy, editPolicy, commentPHID, commentVersion, \
           transactionType, oldValue, newValue, contentSource, metadata, dateCreated \
         FROM {} WHERE objectPHID = ?{before} ORDER BY id {order} LIMIT {}",
        database.table(tables.transactions.0, tables.transactions.1),
        PAGE_SIZE + 1
    );
    let mut query = phab_db::sqlx::query(&sql).bind(object.as_str());
    if let Page::Older(Some(after)) | Page::Newer(after) = page {
        // The pager loads the transaction of its cursor, as the viewer
        // (`newInternalCursorFromExternalCursor()`): PHP fails or raises
        // the policy exception of its object when it doesn't load; the
        // pages' cursors are transactions of the object.
        let cursor = format!(
            "SELECT viewPolicy FROM {} WHERE id = ? AND objectPHID = ?",
            database.table(tables.transactions.0, tables.transactions.1)
        );
        let found = phab_db::sqlx::query(&cursor)
            .bind(after)
            .bind(object.as_str())
            .fetch_optional(database.pool())
            .await
            .map_err(DbError::from)?;
        match found {
            Some(row) if visible_policy(&rows::text(&row, "viewPolicy")?, signed_in) => {}
            _ => return Err(PageError::Fallback("a cursor outside the timeline")),
        }
        query = query.bind(after);
    }
    // `executeWithCursorPager()`: the newest page, one more to tell
    // whether there are older ones, whose cursor is the page's oldest
    // transaction; then in order (`array_reverse()`).
    let mut found = query
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    let next_page = if found.len() > PAGE_SIZE {
        // The row past the page only says whether there are older ones;
        // PHP's policy-aware pager skips rows the viewer can't see, so one
        // Rust doesn't know the viewer sees leaves the pager to PHP.
        if !visible_policy(&rows::text(&found[PAGE_SIZE], "viewPolicy")?, signed_in) {
            return Err(PageError::Fallback("transactions with custom policies"));
        }
        found.truncate(PAGE_SIZE);
        // Before a cursor (loaded oldest first), the cursor of the "Show
        // Older Changes" link is the page's oldest transaction too.
        if matches!(page, Page::Newer(_)) {
            found.first()
        } else {
            found.last()
        }
        .map(|row| rows::int(row, "id"))
        .transpose()?
    } else {
        None
    };
    if !matches!(page, Page::Newer(_)) {
        found.reverse();
    }
    let mut transactions = Vec::new();
    let mut comment_phids = Vec::new();
    for row in &found {
        let view_policy = rows::text(row, "viewPolicy")?;
        if !visible_policy(&view_policy, signed_in) {
            return Err(PageError::Fallback("transactions with custom policies"));
        }
        // Only the author edits a comment: `hasAutomaticCapability()`, and
        // the edit policy is the author or no one. Removing a comment makes
        // its remover the edit policy, which a removed comment's event
        // doesn't use (checked once the comments are loaded).
        let author = rows::text(row, "authorPHID")?;
        let edit_policy = rows::text(row, "editPolicy")?;
        let foreign_edit_policy = edit_policy != author && edit_policy != "no-one";
        let source = rows::json(row, "contentSource")?;
        let source = match source.get("source").and_then(Value::as_str) {
            Some("conduit") => "Conduit",
            Some("web") => "Web",
            Some("herald") => "Herald",
            Some("daemon") => "Daemon",
            Some("email") => "Email",
            Some("console") => "Console",
            _ => return Err(PageError::Fallback("unusual content sources")),
        };
        let comment = rows::opt_text(row, "commentPHID")?;
        if let Some(comment) = &comment {
            comment_phids.push(comment.clone());
        }
        transactions.push((
            Transaction {
                id: rows::int(row, "id")?,
                phid: Phid::new(rows::text(row, "phid")?),
                author: Phid::new(author),
                object: object.clone(),
                kind: rows::text(row, "transactionType")?,
                old: rows::json(row, "oldValue")?,
                new: rows::json(row, "newValue")?,
                metadata: rows::json(row, "metadata")?,
                source: source.to_owned(),
                date: rows::int(row, "dateCreated")?,
                comment_version: rows::int(row, "commentVersion")?,
                comment: None,
                closing: ClosingCommit::Unresolved,
            },
            (comment, foreign_edit_policy),
        ));
    }
    // The comments, by PHID.
    let mut comments = HashMap::new();
    if !comment_phids.is_empty() {
        let sql = format!(
            "SELECT id, phid, authorPHID, viewPolicy, content, isDeleted, {} AS changesetID, \
               isNewFile, lineNumber, lineLength FROM {} WHERE phid IN ({})",
            tables.inline_column,
            database.table(tables.comments.0, tables.comments.1),
            phab_db::placeholders(comment_phids.len())
        );
        let found = phab_db::bind_all(
            phab_db::sqlx::query(&sql),
            comment_phids.iter().map(String::as_str),
        )
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
        for row in &found {
            // Deleted (1) and removed (2) inline comments, which only a
            // hand-made request makes, render otherwise.
            let inline = rows::opt_int(row, "changesetID")?.is_some();
            let (deleted, removed_by) = match rows::int(row, "isDeleted")? {
                0 => (false, None),
                1 if !inline => (true, None),
                2 if !inline => (true, Some(Phid::new(rows::text(row, "authorPHID")?))),
                1 => return Err(PageError::Fallback("deleted inline comments")),
                _ => return Err(PageError::Fallback("removed comments")),
            };
            let view_policy = rows::text(row, "viewPolicy")?;
            if !visible_policy(&view_policy, signed_in) {
                return Err(PageError::Fallback("comments with custom policies"));
            }
            comments.insert(
                rows::text(row, "phid")?,
                Comment {
                    id: rows::int(row, "id")?,
                    content: rows::text(row, "content")?,
                    changeset: rows::opt_int(row, "changesetID")?,
                    is_new_file: rows::int(row, "isNewFile")? != 0,
                    line: rows::int(row, "lineNumber")?,
                    length: rows::int(row, "lineLength")?,
                    markup: 0,
                    deleted,
                    removed_by,
                },
            );
        }
    }
    let mut texts = Vec::new();
    let mut text_phids = Vec::new();
    let mut loaded = Vec::new();
    for (mut transaction, (comment, foreign_edit_policy)) in transactions {
        if let Some(phid) = comment {
            let mut comment = comments
                .get(&phid)
                .cloned()
                .ok_or(PageError::Fallback("comments Rust can't load"))?;
            if !comment.content.trim().is_empty() {
                comment.markup = texts.len();
                texts.push(comment.content.clone());
                text_phids.push(phid.clone());
            }
            transaction.comment = Some(comment);
        }
        if foreign_edit_policy && transaction.removed_by().is_none() {
            return Err(PageError::Fallback("transactions with custom policies"));
        }
        if transaction.flag("core.silent")
            || transaction.flag("core.mfa")
            || transaction.flag("core.lock-override")
        {
            return Err(PageError::Fallback("silent, MFA and lock override edits"));
        }
        if transaction.kind == "core:comment"
            && !transaction.has_comment()
            && !transaction.has_deleted_comment()
        {
            return Err(PageError::Fallback("removed comments"));
        }
        loaded.push(transaction);
    }
    Ok((loaded, next_page, texts, text_phids))
}

/// [`load()`] of a page of the timeline.
#[expect(
    clippy::too_many_lines,
    reason = "the query, the hiding and the grouping, in PHP's order"
)]
pub(super) async fn load_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    revision: &Revision,
    ((left, right), comparison): ((&DiffRow, &DiffRow), &super::versus::Comparison),
    page: Page,
) -> Result<Timeline, PageError> {
    let (mut loaded, next_page, texts, text_phids) = load_transactions(
        state,
        (&revision.phid, !viewer.is_anonymous()),
        REVISION_TABLES,
        page,
    )
    .await?;
    let database = state.database();
    resolve_closings(state, viewer, &mut loaded).await?;
    let markup = render_comments(state, viewer, (&texts, &text_phids), Some(revision)).await?;

    // The changesets of the inline comments: those of the sides (the
    // view data's), and the others' (`DifferentialRevisionTimelineEngine`).
    let (old, new) = comparison.sides();
    let all: Vec<&phab_diff::Changeset> = old.iter().chain(&new).copied().collect();
    let mut paths: HashMap<i64, (String, i64)> = all
        .iter()
        .map(|changeset| {
            (
                changeset.id,
                (changeset.filename.clone(), changeset.diff_id),
            )
        })
        .collect();
    let others: Vec<i64> = loaded
        .iter()
        .filter(|transaction| transaction.kind == "differential:inline")
        .filter_map(|transaction| transaction.comment.as_ref()?.changeset)
        .filter(|changeset| !paths.contains_key(changeset))
        .collect();
    if !others.is_empty() {
        let sql = format!(
            "SELECT id, diffID, filename, changeType FROM {} WHERE id IN ({})",
            database.table("differential", "differential_changeset"),
            phab_db::placeholders(others.len())
        );
        let found = phab_db::bind_all(phab_db::sqlx::query(&sql), others.iter().copied())
            .fetch_all(database.pool())
            .await
            .map_err(DbError::from)?;
        for row in &found {
            if rows::int(row, "changeType")? == phab_diff::ChangeType::MoveHere.value() {
                return Err(PageError::Fallback("inline comments on moved files"));
            }
            paths.insert(
                rows::int(row, "id")?,
                (rows::text(row, "filename")?, rows::int(row, "diffID")?),
            );
        }
        let preferences = phab_app_settings::preferences::load(database, &viewer.user.phid)
            .await
            .map_err(super::internal)?;
        let global = phab_app_settings::preferences::load_global(database)
            .await
            .map_err(super::internal)?;
        if crate::hovercard::setting(&preferences, global.as_ref(), "diff-ghosts")
            .is_some_and(|value| value.as_str() != Some("default"))
        {
            return Err(PageError::Fallback("inline comments without ghosts"));
        }
    }
    // `PhabricatorInlineCommentAdjustmentEngine`: an inline comment on a
    // file of another diff moves to the sides' first file with that name,
    // and when that file shows on the comment's side, its lines follow the
    // changes between them.
    let mut ghosts: Vec<(usize, i64, i64)> = Vec::new();
    for (index, transaction) in loaded.iter_mut().enumerate() {
        if transaction.kind != "differential:inline" {
            continue;
        }
        let Some(comment) = transaction.comment.as_mut() else {
            return Err(PageError::Fallback("inline comments without changesets"));
        };
        let source = comment
            .changeset
            .ok_or(PageError::Fallback("inline comments without changesets"))?;
        let (filename, _) = paths
            .get(&source)
            .cloned()
            .ok_or(PageError::Fallback("inline comments Rust can't load"))?;
        if all.iter().any(|changeset| changeset.id == source) {
            continue;
        }
        if let Some(destination) = all.iter().find(|changeset| changeset.filename == filename) {
            comment.changeset = Some(destination.id);
            let side = if comment.is_new_file { &new } else { &old };
            if side.iter().any(|changeset| changeset.id == destination.id) {
                ghosts.push((index, source, destination.id));
            }
        }
    }
    if !ghosts.is_empty() {
        let mut pairs = Vec::new();
        let mut plans = Vec::new();
        for (index, source, destination) in &ghosts {
            let is_new = loaded[*index]
                .comment
                .as_ref()
                .is_some_and(|comment| comment.is_new_file);
            let mut steps = Vec::new();
            if is_new {
                steps.push((*source, *source, true));
            }
            steps.push((*source, *destination, false));
            if is_new {
                steps.push((*destination, *destination, false));
            }
            for (u, v, _) in &steps {
                if !pairs.contains(&(*u, *v)) {
                    pairs.push((*u, *v));
                }
            }
            plans.push((*index, steps));
        }
        let maps = super::adjust::load_maps(state, &pairs).await?;
        for (index, steps) in plans {
            let mut chain: Option<super::adjust::LineMap> = None;
            let mut complete = true;
            for (u, v, inverse) in steps {
                // A map PHP doesn't build leaves the lines as they are.
                let Some(Some(map)) = maps.get(&(u, v)) else {
                    complete = false;
                    break;
                };
                let map = if inverse { map.inverse() } else { map.clone() };
                match &mut chain {
                    Some(chain) => chain.chain(map),
                    None => chain = Some(map),
                }
            }
            let (true, Some(chain)) = (complete, chain) else {
                continue;
            };
            let Some(comment) = loaded[index].comment.as_mut() else {
                continue;
            };
            let head = comment.line;
            let tail = head + comment.length;
            let (_, head_offset, head_line) = chain.map_line(head, false);
            let (_, _, tail_line) = chain.map_line(tail, true);
            if let Some(offset) = head_offset {
                comment.line = head_line + offset;
            } else {
                comment.line = head_line;
                comment.length = tail_line - head_line;
            }
        }
    }

    let hiding = (page == Page::Revision).then_some(&viewer.user.phid);
    let filtered = policy_filtered_mentions(state, viewer, &loaded).await?;
    let (groups, shown_from) = build_groups(&loaded, hiding, &filtered)?;
    // The pager's next page starts at the first transaction shown.
    let hidden = shown_from.map(|index| {
        let first: &Event = &groups[index][0];
        (index, loaded[first.transaction].id)
    });
    Ok(Timeline {
        transactions: loaded,
        groups,
        hidden,
        next_page,
        markup,
        paths,
        viewer: viewer.user.phid.clone(),
        revision_id: revision.id,
        left_id: left.id,
        right_id: right.id,
        comment_history: false,
        terminate: false,
        preview: false,
    })
}

/// The transaction types of a commit's timeline Rust shows: the import's
/// "committed", comments, subscribers, edges (projects, mentions), the
/// audit actions, the audit state and the auditors.
const COMMIT_TIMELINE_TYPES: [&str; 10] = [
    "audit:commit",
    "core:comment",
    "core:subscribers",
    "core:edge",
    "diffusion.commit.accept",
    "diffusion.commit.concern",
    "diffusion.commit.resign",
    "diffusion.commit.verify",
    "diffusion.commit.state",
    "diffusion.commit.auditors",
];

/// The timeline of a commit page (`DiffusionCommitController::buildComments()`:
/// `PhabricatorAuditTransactionView`), with the viewer's hiding.
///
/// Left to PHP: transaction types other than [`COMMIT_TIMELINE_TYPES`]
/// (buildables, legacy audit actions...), inline comments, timelines longer
/// than a page, and comments whose markup names objects in tags the
/// engine's context object (the commit) changes: mentions.
pub(crate) async fn load_commit<S: WebState>(
    state: &S,
    viewer: &WebUser,
    commit: &Phid,
) -> Result<Timeline, PageError> {
    let (loaded, next_page, texts, text_phids) = load_transactions(
        state,
        (commit, !viewer.is_anonymous()),
        COMMIT_TABLES,
        Page::Revision,
    )
    .await?;
    if next_page.is_some() {
        return Err(PageError::Fallback("long commit timelines"));
    }
    for transaction in &loaded {
        if !COMMIT_TIMELINE_TYPES.contains(&transaction.kind.as_str()) {
            return Err(PageError::Fallback("commit transactions Rust can't show"));
        }
        if transaction
            .comment
            .as_ref()
            .is_some_and(|comment| comment.changeset.is_some())
        {
            return Err(PageError::Fallback("inline comments on commits"));
        }
    }
    let markup = render_comments(state, viewer, (&texts, &text_phids), None).await?;
    if markup.iter().any(|output| has_context_tag(output)) {
        return Err(PageError::Fallback("mentions in commit comments"));
    }
    let filtered = policy_filtered_mentions(state, viewer, &loaded).await?;
    let (groups, shown_from) = build_groups(&loaded, Some(&viewer.user.phid), &filtered)?;
    let hidden = shown_from.map(|index| {
        let first: &Event = &groups[index][0];
        (index, loaded[first.transaction].id)
    });
    Ok(Timeline {
        transactions: loaded,
        groups,
        hidden,
        next_page,
        markup,
        paths: HashMap::new(),
        viewer: viewer.user.phid.clone(),
        revision_id: 0,
        left_id: 0,
        right_id: 0,
        comment_history: false,
        terminate: false,
        preview: false,
    })
}

/// Whether a marked output has a tag whose hovercard names the markup
/// engine's context object (`\x02<n>:PHID-...\x02`: a mention's
/// `PHUITagView`), which a markup without context renders otherwise.
fn has_context_tag(output: &str) -> bool {
    output.split('\x02').skip(1).step_by(2).any(|mark| {
        mark.split_once(':').is_some_and(|(number, target)| {
            number.parse::<u64>().is_ok() && target.starts_with("PHID-")
        })
    })
}

impl Timeline {
    /// The handles the timeline renders.
    pub(crate) fn handles(&self) -> Vec<Phid> {
        let mut phids = Vec::new();
        for group in &self.groups {
            for event in group {
                let transaction = &self.transactions[event.transaction];
                phids.push(transaction.author.clone());
                phids.extend(transaction.removed_by().cloned());
                for piece in event.title.iter().flatten() {
                    match piece {
                        Piece::Link(phid) | Piece::Discard(phid) | Piece::Plain(phid) => {
                            phids.push(phid.clone());
                        }
                        Piece::Links(list) | Piece::List(list) => {
                            phids.extend(list.iter().cloned());
                        }
                        Piece::Text(_) | Piece::Html(_) | Piece::Bug(_) => {}
                        Piece::Committed { .. } => phids.extend(piece.committed_phids()),
                    }
                }
            }
        }
        phids
    }

    /// The content of a transaction (`renderTransactionContent()`): the
    /// comment in its span, with the transaction's PHID.
    fn comment_span(
        resources: &mut Resources,
        (markup, handles): (&[String], &Handles),
        (transaction, preview): (&Transaction, bool),
    ) -> Result<Option<String>, PageError> {
        let Some(comment) = transaction.comment.as_ref() else {
            return Ok(None);
        };
        // A preview's transaction has no PHID.
        let phid = (!preview).then(|| transaction.phid.as_str());
        if let Some(remover) = &comment.removed_by {
            let link = handles.plain(resources, remover)?;
            return Ok(Some(javelin_tag(
                resources,
                "span",
                Attrs::new()
                    .with("class", "comment-deleted")
                    .with("sigil", "transaction-comment")
                    .with("meta", json!({ "phid": phid })),
                Some(&format!("This comment was removed by {link}.")),
            )));
        }
        if comment.deleted {
            return Ok(Some(javelin_tag(
                resources,
                "span",
                Attrs::new()
                    .with("class", "comment-deleted")
                    .with("sigil", "transaction-comment")
                    .with("meta", json!({ "phid": phid })),
                Some("This comment has been deleted."),
            )));
        }
        if !transaction.has_comment() {
            return Ok(None);
        }
        Ok(Some(javelin_tag(
            resources,
            "span",
            Attrs::new()
                .with("class", "transaction-comment")
                .with("sigil", "transaction-comment")
                .with("meta", json!({ "phid": phid })),
            Some(&markup[comment.markup]),
        )))
    }

    /// `DifferentialTransactionView::renderTransactionContent()`: the
    /// comment, then the inline comments of the group, by file and line,
    /// whose summary renders with the event.
    fn content(
        &self,
        resources: &mut Resources,
        (markup, handles): (&[String], &Handles),
        event: &Event,
    ) -> Result<(Option<String>, Vec<InlineGroup>), PageError> {
        let transaction = &self.transactions[event.transaction];
        let mut inlines: Vec<usize> = Vec::new();
        let comment = if transaction.kind == "differential:inline" {
            inlines.push(event.transaction);
            None
        } else {
            Self::comment_span(resources, (markup, handles), (transaction, self.preview))?
        };
        // A preview draws its inline comments apart, below the events.
        if self.preview {
            return Ok((comment, Vec::new()));
        }
        inlines.extend(event.inlines.iter().copied());
        // `sortAndGroupInlines()`: by changeset, in the order of their file
        // names (the query's newest first among equal names), then by line,
        // length and ID.
        let mut groups: Vec<(i64, Vec<(String, usize)>)> = Vec::new();
        for index in inlines {
            let inline = &self.transactions[index];
            let comment = inline
                .comment
                .as_ref()
                .ok_or(PageError::Fallback("inline comments Rust can't load"))?;
            let changeset = comment
                .changeset
                .ok_or(PageError::Fallback("inline comments Rust can't load"))?;
            let sort = format!(
                "~{:010}{:010}{:010}",
                comment.line, comment.length, comment.id
            );
            match groups.iter_mut().find(|(known, _)| *known == changeset) {
                Some((_, items)) => items.push((sort, index)),
                None => groups.push((changeset, vec![(sort, index)])),
            }
        }
        let path = |changeset: i64| -> Result<(String, i64), PageError> {
            self.paths
                .get(&changeset)
                .cloned()
                .ok_or(PageError::Fallback("inline comments Rust can't load"))
        };
        let mut keyed = Vec::new();
        for (changeset, items) in groups {
            let (filename, diff) = path(changeset)?;
            keyed.push((filename, std::cmp::Reverse(changeset), diff, items));
        }
        keyed.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
        let mut rendered = Vec::new();
        for (filename, _, diff, mut items) in keyed {
            items.sort_by(|a, b| a.0.cmp(&b.0));
            let mut list = Vec::new();
            for (_, index) in items {
                let inline = &self.transactions[index];
                let Some(comment) = inline.comment.as_ref() else {
                    continue;
                };
                let content =
                    Self::comment_span(resources, (markup, handles), (inline, self.preview))?
                        .unwrap_or_default();
                // An inline comment on a diff its side doesn't show links
                // there.
                let visible = if comment.is_new_file {
                    self.right_id
                } else {
                    self.left_id
                };
                let elsewhere = (diff != visible).then(|| {
                    (
                        format!("/D{}?id={diff}#inline-{}", self.revision_id, comment.id),
                        format!("(On Diff #{diff})"),
                    )
                });
                list.push(InlineItem {
                    id: comment.id,
                    line: comment.line,
                    length: comment.length,
                    content,
                    elsewhere,
                });
            }
            // `addCommentGroup()`: the changesets of a file name (of both
            // diffs of a comparison) share their group.
            match rendered
                .iter_mut()
                .find(|(known, _): &&mut (String, Vec<InlineItem>)| *known == filename)
            {
                Some((_, items)) => items.extend(list),
                None => rendered.push((filename, list)),
            }
        }
        Ok((comment, rendered))
    }

    /// `buildEvents()`: titles, then content, event by event; the
    /// comments render with the first content.
    fn build_events(
        &self,
        resources: &mut Resources,
        handles: &Handles,
    ) -> Result<Vec<Vec<BuiltEvent<'_>>>, PageError> {
        let mut built = Vec::new();
        let mut engine_ready = false;
        let mut markup = self.markup.clone();
        for group in &self.groups {
            let mut events = Vec::new();
            for event in group {
                let title = match &event.title {
                    Some(pieces) => Some(render_title(resources, handles, pieces)?),
                    None => None,
                };
                if !engine_ready {
                    engine_ready = true;
                    // The history's view has no object (`setObject()`):
                    // its engine marks up without a context.
                    let context = (!self.comment_history)
                        .then(|| &self.transactions[event.transaction].object);
                    crate::remarkup::number_all_marks(resources, &mut markup, context);
                    // `didMarkupText()` of each comment requires the
                    // remarkup's style as the engine is built, which an
                    // Ajax answer lists in that order (a page has it
                    // already).
                    if self.preview && self.transactions.iter().any(Transaction::has_comment) {
                        resources.require("phabricator-remarkup-css");
                    }
                }
                let content = self.content(resources, (&markup, handles), event)?;
                events.push((event, title, content));
            }
            built.push(events);
        }
        Ok(built)
    }

    /// `PhabricatorApplicationTransactionResponse::reduceProxyResponse()`
    /// of a preview: each event rendered, without the timeline around them.
    pub(crate) fn render_preview(
        &self,
        resources: &mut Resources,
        handles: &Handles,
    ) -> Result<Vec<String>, PageError> {
        let built = self.build_events(resources, handles)?;
        Ok(built
            .iter()
            .map(|events| self.render_event(resources, handles, None, "", "", events))
            .collect())
    }

    /// The editor marks the comments up three times as it expands the
    /// transactions (`extractPHIDsFromMentions()` and
    /// `expandRemarkupBlockTransactions()`'s engines, without a context
    /// object): their views take metadata, which the answer keeps, before
    /// anything of the preview renders.
    fn editor_markup(&self, resources: &mut Resources) {
        for _ in 0..3 {
            // Without a context object, no mention is exiled.
            let mut discarded: Vec<String> = self
                .markup
                .iter()
                .map(|output| crate::remarkup::without_exile(output))
                .collect();
            crate::remarkup::number_all_marks(resources, &mut discarded, None);
        }
    }

    /// `PHUITimelineView::buildEvents()`'s "Show Older Changes" block, when
    /// the viewer's comment hides older events (the pager's next page
    /// starting at the first event shown) or the page doesn't hold the
    /// oldest transactions (`getHasMoreResults()`), with the quote target.
    fn older_block(
        &self,
        resources: &mut Resources,
        quote_target: &str,
        quote_ref: &str,
    ) -> Option<String> {
        let (help, after) = match (self.hidden, self.next_page) {
            (Some((_, after)), _) => (
                "Changes from before your most recent comment are hidden.",
                after,
            ),
            (None, Some(after)) => (
                "There are a very large number of changes, so older changes are hidden.",
                after,
            ),
            (None, None) => return None,
        };
        let object = self
            .transactions
            .first()
            .map_or("", |first| first.object.as_str());
        let link = javelin_tag(
            resources,
            "a",
            Attrs::new()
                .with(
                    "href",
                    format!(
                        "/transactions/showolder/{object}/?after={after}&quoteTargetID={}\
                         &quoteRef={}",
                        String::from_utf8_lossy(&phab_remarkup::uri::rawurlencode(
                            quote_target.as_bytes()
                        )),
                        String::from_utf8_lossy(&phab_remarkup::uri::rawurlencode(
                            quote_ref.as_bytes()
                        ))
                    ),
                )
                .with("mustcapture", true)
                .with("sigil", "show-older-link"),
            Some("Show Older Changes"),
        );
        Some(javelin_tag(
            resources,
            "div",
            Attrs::new()
                .with("sigil", "show-older-block")
                .with("class", "phui-timeline-older-transactions-are-hidden"),
            Some(&format!("{help} {link}")),
        ))
    }

    /// `PHUITimelineView::buildEvents()` of a page without hiding or
    /// spacers around it (`/transactions/showolder/`): the events, with
    /// spacers between them, or a spacer alone.
    pub(super) fn render_older(
        &self,
        resources: &mut Resources,
        handles: &Handles,
        chrome: &Chrome,
        (quote_target, quote_ref): (&str, &str),
    ) -> Result<String, PageError> {
        let built = self.build_events(resources, handles)?;
        resources.require("phui-timeline-view-css");
        let spacer = div("phui-timeline-event-view phui-timeline-spacer", "");
        let rendered: Vec<String> = built
            .iter()
            .map(|events| {
                self.render_event(
                    resources,
                    handles,
                    Some(chrome),
                    quote_target,
                    quote_ref,
                    events,
                )
            })
            .collect();
        // The block of a page which doesn't hold the oldest transactions,
        // then a spacer when events follow.
        let mut html = self
            .older_block(resources, quote_target, quote_ref)
            .unwrap_or_default();
        if rendered.is_empty() {
            if html.is_empty() {
                return Ok(spacer);
            }
            return Ok(html);
        }
        if !html.is_empty() {
            html.push_str(&spacer);
        }
        html.push_str(&rendered.join(&spacer));
        Ok(html)
    }

    /// `PhabricatorApplicationTransactionView::render()`.
    pub(crate) fn render(
        &self,
        resources: &mut Resources,
        handles: &Handles,
        chrome: &Chrome,
        quote_target: &str,
        quote_ref: &str,
        view_data: &Value,
    ) -> Result<String, PageError> {
        let built = self.build_events(resources, handles)?;

        // `PHUITimelineView::render()`: the pager's behavior, for the
        // revision's timeline.
        let timeline_id = if self.comment_history {
            None
        } else {
            resources.init_behavior("phabricator-transaction-list");
            let timeline_id = resources.unique_id();
            resources.init_behavior_with(
                "phabricator-show-older-transactions",
                json!({ "timelineID": timeline_id, "viewData": view_data }),
            );
            Some(timeline_id)
        };
        resources.require("phui-timeline-view-css");
        let spacer = div("phui-timeline-event-view phui-timeline-spacer", "");
        let mut rendered = Vec::new();
        let shown_from = self.hidden.map_or(0, |(index, _)| index);
        for events in built.into_iter().skip(shown_from) {
            rendered.push(self.render_event(
                resources,
                handles,
                Some(chrome),
                quote_target,
                quote_ref,
                &events,
            ));
        }
        let mut body = phutil_tag(
            "h3",
            &Attrs::new().with("class", "aural-only"),
            Some("Event Timeline"),
        );
        body.push_str(&spacer);
        if let Some(block) = self.older_block(resources, quote_target, quote_ref) {
            body.push_str(&block);
            body.push_str(&spacer);
        }
        // Without events, a single spacer.
        if !rendered.is_empty() {
            body.push_str(&rendered.join(&spacer));
            body.push_str(&spacer);
        }
        if self.terminate {
            body.push_str(&div("phui-timeline-event-view the-worlds-end", ""));
        }
        Ok(phutil_tag(
            "div",
            &Attrs::new()
                .with("class", "phui-timeline-view")
                .with("id", timeline_id),
            Some(&body),
        ))
    }

    /// `PHUITimelineEventView::render()` of a group.
    #[expect(clippy::too_many_lines, reason = "PHP renders an event in one method")]
    fn render_event(
        &self,
        resources: &mut Resources,
        handles: &Handles,
        chrome: Option<&Chrome>,
        quote_target: &str,
        quote_ref: &str,
        events: &[BuiltEvent<'_>],
    ) -> String {
        let first = &self.transactions[events[0].0.transaction];
        let anchor = first.id.to_string();
        // The menu: each event's items.
        let mut items = Vec::new();
        let mut edited = false;
        for (event, _, _) in events {
            let transaction = &self.transactions[event.transaction];
            // A preview has no edit actions.
            if transaction.kind != "core:comment" || self.comment_history || self.preview {
                continue;
            }
            // A removed comment has no actions, and isn't edited.
            if transaction.removed_by().is_some() {
                continue;
            }
            // The author's comments are editable and removable (the
            // revision lets everyone who sees it interact), and
            // administrators may remove any, deleted ones too.
            let has_comment = transaction.has_comment() || transaction.has_deleted_comment();
            let is_own = transaction.author == self.viewer && has_comment;
            let is_removable = is_own || (chrome.is_some_and(Chrome::is_admin) && has_comment);
            let is_edited = transaction.comment_version > 1;
            edited |= is_edited;
            let phid = transaction.phid.as_str();
            if is_own {
                items.push(Action {
                    icon: Some("fa-pencil".to_owned()),
                    sigils: vec!["transaction-edit"],
                    metadata: Some(json!({ "anchor": anchor })),
                    ..Action::link("Edit Comment", format!("/transactions/edit/{phid}/"))
                });
            }
            if transaction.has_comment() {
                items.push(Action {
                    icon: Some("fa-quote-left".to_owned()),
                    sigils: vec!["transaction-quote"],
                    metadata: Some(json!({
                        "targetID": quote_target,
                        "uri": format!("/transactions/quote/{phid}/"),
                        "ref": format!("{quote_ref}#{anchor}"),
                    })),
                    ..Action::link("Quote Comment", "#")
                });
            }
            items.push(Action {
                icon: Some("fa-code".to_owned()),
                sigils: vec!["transaction-raw"],
                metadata: Some(json!({ "anchor": anchor })),
                ..Action::link("View Raw Remarkup", format!("/transactions/raw/{phid}/"))
            });
            if is_edited {
                items.push(Action {
                    icon: Some("fa-list".to_owned()),
                    workflow: true,
                    ..Action::link(
                        "View Edit History",
                        format!("/transactions/history/{phid}/"),
                    )
                });
            }
            if is_removable {
                items.push(Action::divider());
                items.push(Action {
                    icon: Some("fa-trash-o".to_owned()),
                    sigils: vec!["transaction-remove"],
                    metadata: Some(json!({ "anchor": anchor })),
                    color: Some("action-item-red"),
                    ..Action::link("Remove Comment", format!("/transactions/remove/{phid}/"))
                });
            }
        }
        let has_menu = !items.is_empty();
        let menu = has_menu.then(|| {
            resources.init_behavior("phui-dropdown-menu");
            let meta = dropdown_metadata(resources, &items);
            javelin_tag_lazy(
                resources,
                "a",
                Attrs::new()
                    .with("href", "#")
                    .with("class", "phui-timeline-menu")
                    .with("sigil", "phui-dropdown-menu")
                    .with("aria-haspopup", "true")
                    .with("aria-expanded", "false")
                    .with("meta", meta),
                |resources| {
                    let aural = phutil_tag(
                        "span",
                        &Attrs::new().with("class", "aural-only"),
                        Some("Comment Actions"),
                    );
                    Some(format!(
                        "{aural}{}",
                        Icon::new("fa-caret-down").render(resources)
                    ))
                },
            )
        });

        // `renderExtra()`.
        let date = events
            .iter()
            .map(|(event, _, _)| self.transactions[event.transaction].date)
            .min()
            .unwrap_or_default();
        let mut extra = Vec::new();
        if edited {
            extra.push("Edited".to_owned());
        }
        match chrome.filter(|_| !self.preview) {
            Some(chrome) => {
                let dual = chrome.dual_datetime(resources, date);
                resources.init_behavior("phabricator-watch-anchor");
                resources.init_behavior("phabricator-tooltips");
                extra.push(javelin_tag(
                    resources,
                    "a",
                    Attrs::new()
                        .with("href", format!("#{anchor}"))
                        .with("sigil", "has-tooltip")
                        .with("meta", json!({ "tip": format!("Via {}", first.source) })),
                    Some(&dual),
                ));
            }
            // A preview says so, without date or anchor.
            None => extra.push("PREVIEW".to_owned()),
        }
        let delimiter = javelin_tag(
            resources,
            "span",
            Attrs::new().with("aural", false),
            Some(" \u{b7} "),
        );
        let mut extra = Some(javelin_tag(
            resources,
            "span",
            Attrs::new().with("class", "phui-timeline-extra"),
            Some(&extra.join(&delimiter)),
        ));

        // The titles, then the children.
        let mut titles = String::new();
        let mut children = String::new();
        let mut children_views = Vec::new();
        for (event, title, (comment, inlines)) in events {
            if let Some(title) = title {
                if extra.is_some() && !self.preview {
                    titles.push_str(&crate::phui::layout::anchor(resources, &anchor, false));
                }
                let mut fill = vec!["phui-timeline-icon-fill".to_owned()];
                if let Some(color) = event.color {
                    fill.push("fill-has-color".to_owned());
                    fill.push(format!("phui-timeline-icon-fill-{color}"));
                }
                let icon = Icon::new(event.icon)
                    .class("phui-timeline-icon")
                    .render(resources);
                let icon = phutil_tag(
                    "span",
                    &Attrs::new().with("class", fill.join(" ")),
                    Some(&icon),
                );
                let mut classes = vec!["phui-timeline-title", "phui-timeline-title-with-icon"];
                if has_menu {
                    classes.push("phui-timeline-title-with-menu");
                }
                titles.push_str(&phutil_tag(
                    "div",
                    &Attrs::new().with("class", classes.join(" ")),
                    Some(&format!(
                        "{icon}{title}{}",
                        extra.take().unwrap_or_default()
                    )),
                ));
            }
            if comment.is_some() || !inlines.is_empty() {
                children_views.push((comment, inlines));
            }
        }
        // The children are views, which render with the event's content.
        for (comment, inlines) in children_views {
            children.push_str(comment.as_deref().unwrap_or_default());
            if !inlines.is_empty() {
                children.push_str(&inline_summary(resources, inlines));
            }
        }
        // The author's picture (`getImageURI()` of the handle): users',
        // and the avatar of repository identities.
        let picture = match handles.users.get(&first.author) {
            Some(user) => Some((user.image.clone(), format!("/p/{}/", user.user_name))),
            None => handles.actor_images.get(&first.author).cloned(),
        };
        let wedge = phutil_tag(
            "div",
            &Attrs::new().with("class", "phui-timeline-wedge").with(
                "style",
                if picture.is_some() {
                    ""
                } else {
                    "display: none;"
                },
            ),
            Some(""),
        );
        let image = match picture {
            Some((image, href)) => javelin_tag(
                resources,
                "a",
                Attrs::new()
                    .with("style", format!("background-image: url({image})"))
                    .with("class", "phui-timeline-image")
                    .with("href", href)
                    .with("aural", false),
                Some(""),
            ),
            None => String::new(),
        };
        let (class, content) = if children.is_empty() {
            ("phui-timeline-minor-event", titles)
        } else {
            (
                "phui-timeline-major-event",
                div(
                    "phui-timeline-inner-content",
                    &format!(
                        "{titles}{}{}",
                        menu.unwrap_or_default(),
                        div("phui-timeline-core-content", &children)
                    ),
                ),
            )
        };
        let content = div("phui-timeline-group", &content);
        let content = div("phui-timeline-content", &format!("{image}{wedge}{content}"));
        let mut outer = vec!["phui-timeline-shell".to_owned()];
        if let Some(color) = events.iter().find_map(|(event, _, _)| event.color) {
            outer.push(format!("phui-timeline-{color}"));
        }
        let mut attrs = Attrs::new().with("class", outer.join(" "));
        attrs = if self.preview {
            attrs.with("sigil", "anchor-container")
        } else {
            attrs.with("sigil", "transaction anchor-container").with(
                "meta",
                json!({ "phid": first.phid.as_str(), "anchor": anchor }),
            )
        };
        javelin_tag(
            resources,
            "div",
            attrs,
            Some(&div(&format!("phui-timeline-event-view {class}"), &content)),
        )
    }
}

/// The versions of a comment, as `...CommentHistoryController` shows
/// them: a timeline of the transaction cloned once per version, each with
/// the version's comment, date and content source.
pub(crate) struct CommentHistory {
    timeline: Timeline,
    handles: Handles,
}

impl CommentHistory {
    /// `PhabricatorApplicationTransactionView::render()`, without edit
    /// actions.
    pub(crate) fn render(
        &self,
        resources: &mut Resources,
        chrome: &Chrome,
    ) -> Result<String, PageError> {
        self.timeline
            .render(resources, &self.handles, chrome, "", "", &Value::Null)
    }
}

/// Loads the versions of the comment of `transaction`, a comment of
/// `revision` (`PhabricatorApplicationTransactionTemplatedCommentQuery`,
/// by version). Comments of other transactions, deleted or removed
/// versions, versions with policies other than public or "All Users",
/// silent, MFA and lock override transactions, and more versions than
/// `buildEvents()` shows without hiding (four) go to PHP.
#[expect(
    clippy::too_many_lines,
    reason = "the transaction, then its versions, as the controller loads them"
)]
pub(crate) async fn comment_history<S: WebState>(
    state: &S,
    viewer: &WebUser,
    revision: &Revision,
    transaction: &Phid,
) -> Result<CommentHistory, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id, phid, authorPHID, viewPolicy, transactionType, oldValue, newValue, \
           metadata FROM {} WHERE phid = ? AND objectPHID = ?",
        database.table("differential", "differential_transaction")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(transaction.as_str())
        .bind(revision.phid.as_str())
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?
        .ok_or(PageError::NotFound)?;
    // Only "public" and "users" are rendered here; for a logged-out
    // visitor, "users" (a transaction or any version of its comment the
    // visitor can't see, which PHP's query filters out) goes to PHP.
    let shown = |policy: &str| policy == "public" || (policy == "users" && !viewer.is_anonymous());
    if !shown(rows::text(&row, "viewPolicy")?.as_str()) {
        return Err(PageError::Fallback("transactions with custom policies"));
    }
    let template = Transaction {
        id: rows::int(&row, "id")?,
        phid: Phid::new(rows::text(&row, "phid")?),
        author: Phid::new(rows::text(&row, "authorPHID")?),
        object: revision.phid.clone(),
        kind: rows::text(&row, "transactionType")?,
        old: rows::json(&row, "oldValue")?,
        new: rows::json(&row, "newValue")?,
        metadata: rows::json(&row, "metadata")?,
        source: String::new(),
        date: 0,
        comment_version: 0,
        comment: None,
        closing: ClosingCommit::Unresolved,
    };
    if template.kind != "core:comment" {
        return Err(PageError::Fallback(
            "the history of another transaction's comment",
        ));
    }
    if template.flag("core.silent")
        || template.flag("core.mfa")
        || template.flag("core.lock-override")
    {
        return Err(PageError::Fallback("silent, MFA and lock override edits"));
    }
    let sql = format!(
        "SELECT id, phid, viewPolicy, content, isDeleted, commentVersion, contentSource, \
           dateCreated FROM {} WHERE transactionPHID = ? ORDER BY commentVersion, id",
        database.table("differential", "differential_transaction_comment")
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(transaction.as_str())
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    if found.is_empty() {
        return Err(PageError::NotFound);
    }
    if found.len() > 4 {
        return Err(PageError::Fallback("comments with more than four versions"));
    }
    let mut transactions = Vec::new();
    let mut texts = Vec::new();
    let mut text_phids = Vec::new();
    for row in &found {
        // Emptied versions (`isDeleted` 1) read "This comment has been
        // deleted."; a removed comment's history is refused before.
        let deleted = match rows::int(row, "isDeleted")? {
            0 => false,
            1 => true,
            _ => return Err(PageError::Fallback("removed comments")),
        };
        if !shown(rows::text(row, "viewPolicy")?.as_str()) {
            return Err(PageError::Fallback("comments with custom policies"));
        }
        let source = rows::json(row, "contentSource")?;
        let source = source
            .get("source")
            .and_then(Value::as_str)
            .and_then(crate::phui::timeline::source_name)
            .ok_or(PageError::Fallback("unusual content sources"))?;
        let content = rows::text(row, "content")?;
        let mut comment = Comment {
            id: rows::int(row, "id")?,
            content: content.clone(),
            changeset: None,
            is_new_file: false,
            line: 0,
            length: 0,
            markup: 0,
            deleted,
            removed_by: None,
        };
        if !deleted && !content.trim().is_empty() {
            comment.markup = texts.len();
            texts.push(content);
            text_phids.push(rows::text(row, "phid")?);
        }
        transactions.push(Transaction {
            source: source.to_owned(),
            date: rows::int(row, "dateCreated")?,
            comment_version: rows::int(row, "commentVersion")?,
            comment: Some(comment),
            closing: ClosingCommit::Unresolved,
            ..template.clone()
        });
    }
    let markup = render_comments(state, viewer, (&texts, &text_phids), None).await?;
    // Comments never group: each version is its own event.
    let mut groups = Vec::new();
    for (index, transaction) in transactions.iter().enumerate() {
        let (icon, color) = transaction.icon()?;
        groups.push(vec![Event {
            transaction: index,
            title: Some(title(transaction)?),
            icon,
            color,
            inlines: Vec::new(),
        }]);
    }
    let timeline = Timeline {
        transactions,
        groups,
        hidden: None,
        next_page: None,
        markup,
        paths: HashMap::new(),
        viewer: viewer.user.phid.clone(),
        revision_id: revision.id,
        left_id: 0,
        right_id: 0,
        comment_history: true,
        terminate: false,
        preview: false,
    };
    let handles = super::load_handles(state, viewer, &timeline.handles()).await?;
    Ok(CommentHistory { timeline, handles })
}

/// A comment form's preview: the transactions the edit would save, as
/// `PhabricatorApplicationTransactionResponse` draws them.
pub(crate) struct Preview {
    timeline: Timeline,
    handles: Handles,
    /// The PHIDs of the draft inline comments the edit publishes, in the
    /// order of their transactions.
    inline_comments: Vec<String>,
}

impl Preview {
    /// What the editor marks up as it expands the transactions, before
    /// anything renders.
    pub(crate) fn editor_markup(&self, resources: &mut Resources) {
        self.timeline.editor_markup(resources);
    }

    /// The rendered events, in order (`buildEvents()` without hiding),
    /// after [`Preview::editor_markup()`].
    pub(crate) fn render(&self, resources: &mut Resources) -> Result<Vec<String>, PageError> {
        self.timeline.render_preview(resources, &self.handles)
    }

    /// The PHIDs of the draft inline comments the edit publishes.
    pub(crate) fn inline_comments(&self) -> &[String] {
        &self.inline_comments
    }
}

/// The timeline of the transactions a comment form's preview would save
/// on `revision`, by the viewer from the web: without IDs, PHIDs or dates,
/// in one group of display unless hidden. Transactions Rust can't draw are
/// left to PHP.
pub(crate) async fn preview<S: WebState>(
    state: &S,
    viewer: &WebUser,
    revision: &Revision,
    rows: &[phab_app_differential::edit::PreviewTransaction],
) -> Result<Preview, PageError> {
    let decode = |text: &str| -> Result<Value, PageError> {
        serde_json::from_str(text).map_err(|_| PageError::Fallback("unusual transaction values"))
    };
    let mut transactions = Vec::new();
    let mut texts = Vec::new();
    let mut text_phids = Vec::new();
    for row in rows {
        let comment = match &row.comment {
            Some((phid, content)) => {
                if content.trim().is_empty() {
                    return Err(PageError::Fallback("previews of empty comments"));
                }
                texts.push(content.clone());
                // Never cached: the preview's comment isn't saved.
                text_phids.push(phid.clone());
                Some(Comment {
                    id: 0,
                    content: content.clone(),
                    changeset: None,
                    is_new_file: false,
                    line: 0,
                    length: 0,
                    markup: texts.len() - 1,
                    deleted: false,
                    removed_by: None,
                })
            }
            None => None,
        };
        transactions.push(Transaction {
            id: 0,
            phid: Phid::new(row.phid.as_str()),
            author: viewer.user.phid.clone(),
            object: revision.phid.clone(),
            kind: row.kind.clone(),
            old: decode(&row.old)?,
            new: decode(&row.new)?,
            metadata: decode(&row.metadata)?,
            source: "Web".to_owned(),
            date: 0,
            comment_version: i64::from(comment.is_some()),
            comment,
            closing: ClosingCommit::Unresolved,
        });
    }
    let inline_comments = rows
        .iter()
        .filter(|row| row.kind == "differential:inline")
        .filter_map(|row| row.comment.as_ref().map(|(phid, _)| phid.clone()))
        .collect();
    let markup = render_comments(state, viewer, (&texts, &text_phids), Some(revision)).await?;
    let (groups, _) = build_groups(&transactions, None, &HashSet::new())?;
    let timeline = Timeline {
        transactions,
        groups,
        hidden: None,
        next_page: None,
        markup,
        paths: HashMap::new(),
        viewer: viewer.user.phid.clone(),
        revision_id: revision.id,
        left_id: 0,
        right_id: 0,
        comment_history: false,
        terminate: false,
        preview: true,
    };
    let handles = super::load_handles(state, viewer, &timeline.handles()).await?;
    Ok(Preview {
        timeline,
        handles,
        inline_comments,
    })
}

/// Renders a title's pieces: links render (and discarded ones number
/// their metadata) in order.
fn render_title(
    resources: &mut Resources,
    handles: &Handles,
    pieces: &[Piece],
) -> Result<String, PageError> {
    let mut html = String::new();
    for piece in pieces {
        match piece {
            // `pht()` leaves its format as it is: only its arguments are
            // escaped.
            Piece::Text(text) => html.push_str(text),
            Piece::Html(raw) => html.push_str(raw),
            Piece::Link(phid) => html.push_str(&handles.hovercard(resources, phid, None)?),
            Piece::Discard(phid) => {
                if phid.as_str().is_empty() {
                    return Err(PageError::Fallback("handles Rust can't render"));
                }
                handles.hovercard(resources, phid, None)?;
            }
            Piece::Plain(phid) => html.push_str(&handles.plain(resources, phid)?),
            Piece::Links(list) => {
                let links = list
                    .iter()
                    .map(|phid| handles.hovercard(resources, phid, None))
                    .collect::<Result<Vec<_>, _>>()?;
                html.push_str(&links.join(", "));
            }
            Piece::Bug(value) => {
                let bugzilla = handles
                    .bugzilla
                    .as_deref()
                    .ok_or(PageError::Fallback("Bugzilla links without bugzilla.url"))?;
                let bug = crate::search_form::int_cast(value);
                html.push_str(&phutil_tag(
                    "a",
                    &Attrs::new().with("href", super::bugzilla_uri(bugzilla, &bug.to_string())),
                    Some(&escape(value)),
                ));
            }
            Piece::List(list) => {
                let links = list
                    .iter()
                    .map(|phid| handles.hovercard(resources, phid, None))
                    .collect::<Result<Vec<_>, _>>()?;
                html.push_str(&phutil_tag(
                    "span",
                    &Attrs::new().with("class", ""),
                    Some(&links.join(", ")),
                ));
            }
            Piece::Committed {
                author,
                committer,
                commit,
            } => {
                let actor = |resources: &mut Resources, actor: &Actor| match actor {
                    Actor::Link(phid) => handles.hovercard(resources, phid, None),
                    Actor::Name(name) => Ok(escape(name)),
                };
                let mut author = Some(actor(resources, author)?);
                let committer = match committer {
                    Some(committer) => actor(resources, committer)?,
                    None => author.take().unwrap_or_default(),
                };
                let commit = handles.hovercard(resources, commit, None)?;
                match author {
                    Some(author) => {
                        let _ = write!(
                            html,
                            "{committer} committed {commit} (authored by {author})."
                        );
                    }
                    None => {
                        let _ = write!(html, "{committer} committed {commit}.");
                    }
                }
            }
        }
    }
    Ok(html)
}

/// `PhabricatorInlineSummaryView` of the groups (file, then comments: ID,
/// line, length and rendered content).
fn inline_summary(resources: &mut Resources, groups: &[InlineGroup]) -> String {
    resources.require("inline-comment-summary-css");
    let mut rows = Vec::new();
    for (path, items) in groups {
        let icon = Icon::new("fa-file-code-o darkbluetext mmr").render(resources);
        rows.push(phutil_tag(
            "tr",
            &Attrs::new(),
            Some(&phutil_tag(
                "th",
                &Attrs::new()
                    .with("colspan", "3")
                    .with("class", "inline-comment-summary-table-header"),
                Some(&format!("{icon}{}", escape(path))),
            )),
        ));
        let has_where = items.iter().any(|item| item.elsewhere.is_some());
        for item in items {
            let (line, length) = (item.line, item.length);
            let lines = if length == 0 {
                line.to_string()
            } else {
                format!("{line}\u{2013}{}", line + length)
            };
            let (href, target, tail) = match &item.elsewhere {
                Some((href, _)) => (href.clone(), Some("_blank"), " \u{2197}"),
                None => (format!("#inline-{}", item.id), None, ""),
            };
            let icon = Icon::new("fa-share darkbluetext mmr").render(resources);
            let number = phutil_tag(
                "a",
                &Attrs::new()
                    .with("href", href)
                    .with("target", target)
                    .with("class", "num"),
                Some(&format!("{icon}{lines}{tail}")),
            );
            let mut cells = phutil_tag(
                "td",
                &Attrs::new().with("class", "inline-line-number inline-table-dolumn"),
                Some(&number),
            );
            if has_where {
                cells.push_str(&phutil_tag(
                    "td",
                    &Attrs::new().with("class", "inline-which-diff inline-table-dolumn"),
                    Some(&escape(
                        item.elsewhere
                            .as_ref()
                            .map(|(_, note)| note.as_str())
                            .unwrap_or_default(),
                    )),
                ));
            }
            cells.push_str(&phutil_tag(
                "td",
                &Attrs::new()
                    .with("class", "inline-summary-content inline-table-dolumn")
                    .with("colspan", (!has_where).then_some("2")),
                Some(&div("phabricator-remarkup", &item.content)),
            ));
            rows.push(phutil_tag("tr", &Attrs::new(), Some(&cells)));
        }
    }
    phutil_tag(
        "table",
        &Attrs::new().with("class", "phabricator-inline-summary-table"),
        Some(&rows.join("\n")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transaction(kind: &str, old: Value, new: Value, metadata: Value) -> Transaction {
        Transaction {
            id: 1,
            phid: Phid::new("PHID-XACT-DREV-1"),
            author: Phid::new("PHID-USER-1"),
            object: Phid::new("PHID-DREV-1"),
            kind: kind.to_owned(),
            old,
            new,
            metadata,
            source: "Web".to_owned(),
            date: 0,
            comment_version: 0,
            comment: None,
            closing: ClosingCommit::Unresolved,
        }
    }

    #[test]
    fn creation_values_are_hidden() {
        let create = json!({ "core.create": true });
        assert!(should_hide(&transaction(
            "differential.revision.title",
            json!(""),
            json!("x"),
            create.clone()
        )));
        assert!(!should_hide(&transaction(
            "core:view-policy",
            json!(null),
            json!("public"),
            create.clone()
        )));
        assert!(!should_hide(&transaction(
            "differential.revision.request",
            json!(null),
            json!(null),
            create
        )));
        assert!(should_hide(&transaction(
            "differential.revision.void",
            json!(null),
            json!(null),
            json!({})
        )));
    }

    #[test]
    fn titles_discard_the_author_first() {
        let pieces = title(&transaction(
            "differential.revision.reject",
            json!(null),
            json!(null),
            json!({}),
        ))
        .unwrap();
        assert!(matches!(pieces[0], Piece::Discard(_)));
        assert!(matches!(pieces[1], Piece::Link(_)));
        let pieces = title(&transaction(
            "differential:inline",
            json!(null),
            json!(null),
            json!({}),
        ))
        .unwrap();
        assert!(matches!(pieces[0], Piece::Link(_)));
    }

    #[test]
    fn subscriber_strength_is_weaker_for_oneself() {
        let mut own = transaction(
            "core:subscribers",
            json!([]),
            json!(["PHID-USER-1"]),
            json!({}),
        );
        assert_eq!(own.strength(), 25);
        own.new = json!(["PHID-USER-2"]);
        assert_eq!(own.strength(), 75);
    }
}
