//! The edit form of revisions (`/differential/revision/edit/<id>/`,
//! `DifferentialRevisionEditEngine` through
//! `PhabricatorEditEngine::buildEditResponse()`), written by the Rust
//! editor with the edit form's content source ([`Source::EditForm`]).
//!
//! The form posts PHP's fields, so the replay of a post Rust leaves to PHP
//! is PHP's own form post: `title`, `author`, `summary` and `testPlan`
//! (with their `_metadata`), `reviewers`, `repositoryPHID`, `policy.view`,
//! `policy.edit`, `projectPHIDs`, `subscriberPHIDs` (the tokenizers with
//! their `.initial` values) and the Bugzilla bug ID
//! (`differential:bugzilla-bug-id`). PHP turns every field into a
//! transaction, in the order of its fields (the engine's, then the policy,
//! project, subscription and custom field extensions), and its editor
//! continues on no effect; Rust sends the editor the fields which change,
//! as PHP's would keep them, and always the custom fields, which PHP
//! validates even without effect: the bug ID, and the uplift request,
//! which has no control and which PHP reads as `[]`.
//!
//! The policies change through the editor's `view` and `edit`
//! transactions, custom policies (`PHID-PLCY`, which the custom policy
//! dialog makes: `policy_edit.rs`) included, between the reviewers and the
//! tags as PHP's policy extension orders them.
//!
//! A new author is the editor's `author` transaction, after the title.
//!
//! Left to PHP (`421`, before writing): authors which aren't users, changes
//! to the repository, policies the editor leaves to PHP, a missing field, attached files, workflow
//! (Ajax) requests, invalid CSRF tokens, viewers who can't edit the
//! revision, configured revision forms or `differential.fields` which add
//! or remove fields of the form, revisions with an uplift request (which
//! PHP's form clears), validation errors Rust doesn't draw like PHP (an
//! empty test plan on a new revision), subscriber and tag changes which
//! both add and remove (the reviewers' are one `reviewers.edit`
//! transaction), and every edit the editor leaves to PHP.
//!
//! PHP's form errors (an empty title, a required test plan left empty, texts
//! which read as commit message fields) are drawn on the form, as PHP draws
//! them; a form posted unchanged saves the revision and queues its publish
//! task, as PHP's editor continuing on no effect.
//!
//! Without JavaScript tokenizers, the Rust form lists the tokens as
//! checkboxes and adds names typed in its own `rust.add.*` inputs: a post
//! with such names doesn't write, it shows the form again with their tokens
//! checked, so that the post which writes is a PHP form post.
//!
//! The same form updates a revision with a diff which has none
//! (`/differential/revision/attach/<diffID>/to/<id>/`,
//! `DifferentialRevisionEditController` giving the engine the diff): PHP
//! adds the diff's invisible `update[]` field and the `update.comment`
//! comment, whose transactions come first; an empty comment has no effect
//! but subscribes the actor, as a comment does.
//! Left to PHP there too: diffs already attached (PHP's dialog), posts
//! without `update[]` (PHP shows the form again) or with another diff,
//! comments of whitespace (which the editor leaves to PHP).
//!
//! New revisions from a diff (`/differential/revision/attach/<diffID>/to/`,
//! [`attach_new()`]) are posted with the default create form: the diff,
//! the title and texts, both policies (the form's hidden or locked policy
//! fields keep the new revision's, `core.default`) and the custom fields.
//! Left to PHP there: the form itself, create forms with defaults, a field
//! order or other locks, posts with reviewers, tags, subscribers, a
//! repository or an author, and PHP's validation errors.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Router, routing};
use phab_app_differential::edit::{self, Source};
use phab_app_differential::storage::{self, Revision};
use phab_core::{Config, Phid, php};
use phab_db::edges;
use phab_policy::application;
use serde_json::{Value, json};

use crate::error::PageError;
use crate::harbormaster::{self, Scope};
use crate::login::request::LoginRequest;
use crate::project_edit::{self, PolicyField};
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;
use crate::web_edit::{self, FormAction};
use crate::{actions, diff_page};

/// The edit engine (`ENGINECONST`), for the submit cookie.
const ENGINE_KEY: &str = "differential.revision";
/// Why the editor leaves policies which exclude the actor to PHP.
const EXCLUDED: &str = "policies which exclude the actor";
/// The Bugzilla bug ID's field key, which is its input's name.
const BUG_ID: &str = "differential:bugzilla-bug-id";
/// The uplift request's field key.
const UPLIFT: &str = "differential:uplift-request";

/// The tokenizers of the form: their key, the Conduit edit type of their
/// transactions, their label and whether they take only projects.
pub(crate) const LISTS: [(&str, &str, &str, bool); 3] = [
    ("reviewers", "reviewers", "Reviewers", false),
    ("projectPHIDs", "projects", "Tags", true),
    ("subscriberPHIDs", "subscribers", "Subscribers", false),
];

/// A token of a tokenizer.
pub(crate) struct Token {
    pub(crate) value: String,
    pub(crate) label: String,
}

/// A tokenizer, as checkboxes.
pub(crate) struct TokenField {
    pub(crate) key: &'static str,
    pub(crate) label: &'static str,
    pub(crate) tokens: Vec<Token>,
    pub(crate) initial: Vec<String>,
    /// What was typed in its `rust.add.*` input, kept after an error.
    pub(crate) adding: String,
}

/// What the form of an update with a diff adds.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Update {
    diff_id: i64,
    diff_phid: String,
    /// `update.comment`.
    comment: String,
}

/// A validation error PHP shows on the form of a post
/// (`PhabricatorApplicationTransactionValidationException`): its message
/// above the form and its short text on its field.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FormError {
    /// The rank of its transaction type in `getTransactionTypes()`, the
    /// order PHP validates them in: the summary, the test plan, the title,
    /// the diff.
    order: u8,
    /// The field's key, its control's name.
    pub(crate) field: &'static str,
    pub(crate) message: String,
    /// "Required" or "Invalid".
    pub(crate) short: &'static str,
}

#[derive(Template)]
#[template(path = "revision_edit.html")]
pub(crate) struct EditPage {
    shell: Shell,
    id: i64,
    action: String,
    heading: String,
    error: Option<String>,
    /// PHP's validation errors of a refused post, in its order.
    errors: Vec<String>,
    update: Option<Update>,
    form: Form,
    lists: Vec<TokenField>,
    /// The policy controls, with the values posted.
    policies: Vec<PolicyField>,
    /// The custom policy dialog of the revision.
    custom_policy: String,
}

/// The values of the form's fields, as posted or as the revision has them.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Form {
    pub(crate) title: Option<String>,
    pub(crate) author: Vec<String>,
    pub(crate) summary: Option<String>,
    summary_metadata: Option<String>,
    pub(crate) test_plan: Option<String>,
    test_plan_metadata: Option<String>,
    pub(crate) repository: Vec<String>,
    pub(crate) view_policy: Option<String>,
    pub(crate) edit_policy: Option<String>,
    /// The tokenizers of [`LISTS`]: their values and initial values.
    pub(crate) lists: [(Vec<String>, Vec<String>); 3],
    pub(crate) bug_id: Option<String>,
}

fn internal(error: impl std::error::Error + Send + Sync + 'static) -> PageError {
    PageError::Internal(Box::new(error))
}

/// `getStr()`, which turns line endings into `\n`.
fn text(request: &LoginRequest, key: &str) -> Option<String> {
    request
        .str(key)
        .map(|text| text.replace("\r\n", "\n").replace('\r', "\n"))
}

/// `getStrList()`: the items between whitespace and commas.
pub(crate) fn str_list(text: &str) -> Vec<String> {
    text.split(|character: char| {
        matches!(character, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r' | ',')
    })
    .filter(|item| !item.is_empty())
    .map(str::to_owned)
    .collect()
}

/// `AphrontStringListHTTPParameterType`: `getArr()`, else `getStrList()`;
/// a missing tokenizer is an empty one.
pub(crate) fn list(request: &LoginRequest, key: &str) -> Vec<String> {
    let array = request.array(key);
    if !array.is_empty() {
        return array.into_iter().map(|(_, value)| value).collect();
    }
    request.str(key).map(str_list).unwrap_or_default()
}

impl Form {
    /// The form of the revision: what PHP's form starts with.
    pub(crate) async fn of_revision<S: WebState>(
        state: &S,
        revision: &Revision,
        stored: &Stored,
    ) -> Result<Self, PageError> {
        let database = state.database();
        let details = phab_app_differential::details::load_details(database, &revision.phid)
            .await?
            .ok_or(PageError::NotFound)?;
        let phids = std::slice::from_ref(&revision.phid);
        // getReviewerPHIDsForEdit().
        let reviewers: Vec<String> = revision
            .reviewers
            .iter()
            .map(|reviewer| {
                if reviewer.status == "blocking" {
                    format!("blocking({})", reviewer.phid)
                } else {
                    reviewer.phid.to_string()
                }
            })
            .collect();
        let mut projects: Vec<String> =
            edges::load_destination_phids(database, phids, &[edges::OBJECT_HAS_PROJECT], None)
                .await?
                .iter()
                .map(ToString::to_string)
                .collect();
        projects.reverse();
        let subscribers: Vec<String> =
            edges::load_destination_phids(database, phids, &[edges::OBJECT_HAS_SUBSCRIBER], None)
                .await?
                .iter()
                .map(ToString::to_string)
                .collect();
        Ok(Self {
            title: Some(revision.title.clone()),
            author: revision
                .author_phid
                .iter()
                .map(ToString::to_string)
                .collect(),
            summary: Some(details.summary),
            summary_metadata: Some("{}".to_owned()),
            test_plan: Some(details.test_plan),
            test_plan_metadata: Some("{}".to_owned()),
            repository: revision
                .repository_phid
                .iter()
                .map(ToString::to_string)
                .collect(),
            view_policy: Some(revision.view_policy.clone()),
            edit_policy: Some(revision.edit_policy.clone()),
            lists: [
                (reviewers.clone(), reviewers),
                (projects.clone(), projects),
                (subscribers.clone(), subscribers),
            ],
            bug_id: Some(stored.bug_id.clone().unwrap_or_default()),
        })
    }

    /// The form as posted.
    fn from_request(request: &LoginRequest) -> Self {
        let list_field = |key: &str| {
            let initial = request
                .array(&format!("{key}.initial"))
                .into_iter()
                .map(|(_, value)| value)
                .collect();
            (list(request, key), initial)
        };
        Self {
            title: text(request, "title"),
            author: list(request, "author"),
            summary: text(request, "summary"),
            summary_metadata: request.str("summary_metadata").map(str::to_owned),
            test_plan: text(request, "testPlan"),
            test_plan_metadata: request.str("testPlan_metadata").map(str::to_owned),
            repository: list(request, "repositoryPHID"),
            view_policy: request.str("policy.view").map(str::to_owned),
            edit_policy: request.str("policy.edit").map(str::to_owned),
            lists: LISTS.map(|(key, ..)| list_field(key)),
            bug_id: text(request, BUG_ID),
        }
    }
}

/// The stored custom fields of the revision.
pub(crate) struct Stored {
    pub(crate) bug_id: Option<String>,
    uplift: Option<String>,
}

impl Stored {
    pub(crate) async fn load<S: WebState>(
        state: &S,
        revision: &Revision,
    ) -> Result<Self, PageError> {
        let database = state.database();
        let sql = format!(
            "SELECT fieldIndex, fieldValue FROM {} WHERE objectPHID = ?",
            database.table("differential", "differential_customfieldstorage")
        );
        let rows = phab_db::sqlx::query(&sql)
            .bind(revision.phid.as_str())
            .fetch_all(database.pool())
            .await
            .map_err(phab_db::DbError::from)?;
        let index = |key: &str| phab_core::hash::digest_for_index(key.as_bytes());
        let (bug_index, uplift_index) = (index(BUG_ID), index(UPLIFT));
        let mut stored = Self {
            bug_id: None,
            uplift: None,
        };
        for row in &rows {
            let key = phab_db::rows::text(row, "fieldIndex")?;
            let value = phab_db::rows::text(row, "fieldValue")?;
            if key == bug_index {
                stored.bug_id = Some(value);
            } else if key == uplift_index {
                stored.uplift = Some(value);
            }
        }
        Ok(stored)
    }

    /// Whether the revision has an uplift request, which PHP's form, which
    /// reads none, clears.
    pub(crate) fn has_uplift(&self) -> bool {
        self.uplift
            .as_deref()
            .and_then(|value| serde_json::from_str::<Value>(value).ok())
            .is_some_and(|value| match value {
                Value::Array(list) => !list.is_empty(),
                Value::Object(map) => !map.is_empty(),
                Value::Null => false,
                _ => true,
            })
    }
}

/// The custom fields of the form, in the order PHP builds them
/// (`buildFieldList()`): those `differential.fields` lists first; why the
/// form has other fields than the ported ones otherwise.
pub(crate) fn custom_field_order(config: &Config) -> Result<[&'static str; 2], &'static str> {
    let spec = match config.value("differential.fields") {
        None => return Ok([BUG_ID, UPLIFT]),
        Some(Value::Object(spec)) => spec,
        Some(_) => return Err("an unusual differential.fields"),
    };
    // `isset($spec[$key]['disabled'])`, else `shouldDisableByDefault()`.
    let disabled = |key: &str, default: bool| {
        spec.get(key)
            .and_then(Value::as_object)
            .and_then(|entry| entry.get("disabled"))
            .filter(|value| !value.is_null())
            .map_or(default, php::is_truthy)
    };
    if disabled("differential:test-plan", false) {
        return Err("revision forms without a test plan");
    }
    if !disabled("phabricator:blame-revision", true) || !disabled("phabricator:revert-plan", true) {
        return Err("revision forms with more fields");
    }
    let position = |key: &str| spec.keys().position(|listed| listed == key);
    let mut order = [BUG_ID, UPLIFT];
    order.sort_by_key(|key| position(key).unwrap_or(usize::MAX));
    Ok(order)
}

/// The revision `id`, if the viewer can see and edit it, and its form is
/// the ported one.
pub(crate) async fn editable<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: &str,
) -> Result<Revision, PageError> {
    viewer
        .require_application(state, application::DIFFERENTIAL)
        .await?;
    let id = crate::revision::parse_monogram(&format!("D{id}")).ok_or(PageError::NotFound)?;
    let database = state.database();
    let as_viewer = viewer.user.viewer();
    let revision = storage::load_revisions_by_id(database, &[id])
        .await?
        .pop()
        .ok_or(PageError::NotFound)?;
    let revision = crate::revision::visible_or_rejected(state, viewer, revision, || {
        crate::error_pages::Controller::new(
            &crate::phui::page::DIFFERENTIAL_DIALOG,
            "/differential/",
        )
    })
    .await?;
    let can_edit = storage::can_edit(database, state.config(), &as_viewer, &revision, state.now())
        .await
        .map_err(internal)?;
    if !can_edit {
        return Err(crate::revision::edit_rejection(
            state,
            viewer,
            &revision,
            crate::error_pages::Controller::new(
                &crate::phui::page::DIFFERENTIAL_DIALOG,
                "/differential/",
            ),
        )
        .await);
    }
    if web_edit::has_configured_forms(state).await? {
        return Err(PageError::Fallback("configured revision forms"));
    }
    custom_field_order(state.config()).map_err(PageError::Fallback)?;
    Ok(revision)
}

/// Whether remarkup metadata is the empty one of the form, which files
/// dropped on the text area fill: `{}` decodes to an empty list.
fn is_empty_metadata(metadata: Option<&str>) -> bool {
    match metadata {
        None => true,
        Some(text) => {
            matches!(
                serde_json::from_str::<Value>(text),
                Ok(Value::Object(map)) if map.is_empty()
            ) || matches!(serde_json::from_str::<Value>(text), Ok(Value::Array(list)) if list.is_empty())
        }
    }
}

/// `formatBugID()`: `trim(str_replace('#', '', $id))`.
pub(crate) fn format_bug_id(value: &str) -> String {
    value
        .replace('#', "")
        .trim_matches([' ', '\t', '\n', '\r', '\0', '\x0B'])
        .to_owned()
}

/// The edge transaction of a tokenizer whose value changes the current
/// list, as `PhabricatorPHIDListEditField` makes it from the posted value
/// and initial value; `None` when it has no effect.
pub(crate) fn list_change(
    edit_type: &str,
    (value, initial): &(Vec<String>, Vec<String>),
    current: &[String],
) -> Result<Option<Value>, &'static str> {
    let action = FormAction {
        kind: edit_type.to_owned(),
        value: json!(value),
        initial: json!(initial),
    };
    let transaction = web_edit::list_transaction(edit_type, &action)?;
    // A reviewer edit which adds and removes changes the list; one which
    // does neither has no effect.
    if transaction["type"] == "reviewers.edit" {
        let empty = |key: &str| {
            transaction["value"][key]
                .as_array()
                .is_none_or(Vec::is_empty)
        };
        return Ok((!(empty("+") && empty("-"))).then_some(transaction));
    }
    let items: Vec<&str> = transaction["value"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let is_add = transaction["type"].as_str().is_some_and(|kind| {
        kind.split_once('.')
            .is_some_and(|(_, operation)| operation == "add")
    });
    let changes = if is_add {
        items
            .iter()
            .any(|item| !current.iter().any(|known| known == item))
    } else {
        items.iter().any(|item| {
            current
                .iter()
                .any(|known| actions::token_phid(known) == actions::token_phid(item))
        })
    };
    Ok(changes.then_some(transaction))
}

/// The editor's transactions for `form` on `revision`, in PHP's order, or
/// why PHP must answer: with `update`, the diff and the comment first.
#[allow(clippy::too_many_lines)]
fn transactions(
    config: &Config,
    (current, form): (&Form, &Form),
    stored: &Stored,
    (update, errors): (Option<&Update>, &mut Vec<FormError>),
) -> Result<Vec<Value>, PageError> {
    let fallback = PageError::Fallback;
    let (Some(title), Some(summary), Some(test_plan)) =
        (&form.title, &form.summary, &form.test_plan)
    else {
        return Err(fallback("form posts without every field"));
    };
    if form.repository != current.repository {
        return Err(fallback("changes to the repository"));
    }
    // The author's datasource field has a single value (`head()`); without
    // one, PHP's validation error.
    let author = match form.author.first() {
        _ if form.author == current.author => None,
        Some(author) if author.starts_with("PHID-USER-") => Some(author),
        _ => return Err(fallback("authors PHP refuses")),
    };
    let (Some(view_policy), Some(edit_policy)) = (&form.view_policy, &form.edit_policy) else {
        return Err(fallback("form posts without every field"));
    };
    if !is_empty_metadata(form.summary_metadata.as_deref())
        || !is_empty_metadata(form.test_plan_metadata.as_deref())
    {
        return Err(fallback("texts with attached files"));
    }
    if stored.has_uplift() {
        return Err(fallback("revisions with an uplift request"));
    }
    // What PHP validates even without effect: its errors, whose fields
    // the editor doesn't get.
    let mut valid = [true; 3];
    if title.is_empty() {
        valid[2] = false;
        errors.push(FormError {
            order: 2,
            field: "title",
            message: "Revisions must have a title.".to_owned(),
            short: "Required",
        });
    }
    let required = config
        .value("differential.require-test-plan-field")
        .is_none_or(php::is_truthy);
    let test_plan_required = required && test_plan.is_empty();
    for (index, (field, name, text)) in [
        ("summary", "Summary", summary),
        ("testPlan", "Test Plan", test_plan),
    ]
    .into_iter()
    .enumerate()
    {
        let error = edit::commit_message_fields_error(config, name, text)
            .map_err(|_| fallback("texts with carriage returns"))?;
        if let Some(message) = error {
            valid[index] = false;
            errors.push(FormError {
                order: u8::try_from(index).unwrap_or_default(),
                field,
                message,
                short: "Invalid",
            });
        }
    }
    // `DifferentialRevisionTestPlanTransaction::validateTransactions()`:
    // after the commit message fields' errors, the required field's
    // (`wip/differential-tail-9`; a revision stored without a test plan
    // whose form is posted unchanged gets it too).
    if test_plan_required {
        valid[1] = false;
        errors.push(FormError {
            order: 1,
            field: "testPlan",
            message: "You must provide a test plan. Describe the actions you performed to \
                      verify the behavior of this change."
                .to_owned(),
            short: "Required",
        });
    }

    let mut transactions = Vec::new();
    if let Some(update) = update {
        // The comment field always makes a transaction: an empty one
        // still subscribes the actor, then has no effect.
        transactions.push(json!({"type": "update", "value": update.diff_phid}));
        transactions.push(json!({"type": "comment", "value": update.comment}));
    }
    if valid[2] && Some(title) != current.title.as_ref() {
        transactions.push(json!({"type": "title", "value": title}));
    }
    if let Some(author) = author
        && current.author.first() != Some(author)
    {
        transactions.push(json!({"type": "author", "value": author}));
    }
    if valid[0] && Some(summary) != current.summary.as_ref() {
        transactions.push(json!({"type": "summary", "value": summary}));
    }
    if valid[1] && Some(test_plan) != current.test_plan.as_ref() {
        transactions.push(json!({"type": "testPlan", "value": test_plan}));
    }
    for (index, ((_, edit_type, ..), (posted, (current_list, _)))) in LISTS
        .iter()
        .zip(form.lists.iter().zip(&current.lists))
        .enumerate()
    {
        if let Some(transaction) = list_change(edit_type, posted, current_list).map_err(fallback)? {
            transactions.push(transaction);
        }
        // `PhabricatorPolicyEditEngineExtension` comes after the engine's
        // fields, of which the reviewers are the last.
        if index == 0 {
            for (kind, posted, was) in [
                ("view", view_policy, &current.view_policy),
                ("edit", edit_policy, &current.edit_policy),
            ] {
                if Some(posted) != was.as_ref() {
                    transactions.push(json!({"type": kind, "value": posted}));
                }
            }
        }
    }
    let bug_id = format_bug_id(form.bug_id.as_deref().unwrap_or_default());
    // A form posted unchanged: the custom fields' transactions alone, which
    // have no effect; the editor drops them, then saves and publishes the
    // revision all the same, as PHP's editor does when it continues on no
    // effect (`Source::EditForm`, `wip/differential-tail-9`).
    let order = custom_field_order(config).map_err(fallback)?;
    for key in order {
        transactions.push(if key == BUG_ID {
            json!({"type": "bugzilla.bug-id", "value": bug_id})
        } else {
            json!({"type": "uplift.request", "value": "[]"})
        });
    }
    Ok(transactions)
}

/// Adds the names typed in the `rust.add.*` inputs to the tokenizers.
async fn add_names<S: WebState>(
    state: &S,
    viewer: &WebUser,
    form: &mut Form,
    typed: &[String; 3],
) -> Result<(), PageError> {
    for (index, ((_, _, label, projects_only), (typed, (values, _)))) in LISTS
        .iter()
        .zip(typed.iter().zip(form.lists.iter_mut()))
        .enumerate()
    {
        // Only reviewers block.
        let blocks = index == 0;
        let names = actions::names(typed);
        if *projects_only && let Some(name) = names.iter().find(|name| !name.is_project) {
            return Err(PageError::Invalid(format!(
                "{label} are projects: {} is not a #hashtag.",
                name.name
            )));
        }
        for (phid, is_blocking) in actions::resolve(state, viewer, &names).await? {
            let token = if is_blocking && blocks {
                format!("blocking({phid})")
            } else {
                phid.to_string()
            };
            match values
                .iter_mut()
                .find(|known| actions::token_phid(known) == phid.as_str())
            {
                Some(known) => *known = token,
                None => values.push(token),
            }
        }
    }
    Ok(())
}

async fn page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (revision, uri, update): (&Revision, &Uri, Option<Update>),
    form: Form,
    (error, typed): (Option<String>, [String; 3]),
) -> Result<EditPage, PageError> {
    let phids: Vec<Phid> = form
        .lists
        .iter()
        .flat_map(|(values, _)| values)
        .map(|token| Phid::new(actions::token_phid(token)))
        .collect();
    let scope = Scope::new(state, viewer);
    let handles = harbormaster::load_handles(state, &scope, &phids).await?;
    let lists = LISTS
        .iter()
        .zip(form.lists.iter())
        .zip(typed)
        .map(
            |(((key, _, label, _), (values, initial)), adding)| TokenField {
                key,
                label,
                tokens: values
                    .iter()
                    .map(|value| {
                        let phid = Phid::new(actions::token_phid(value));
                        let name = harbormaster::handle(&handles, &phid).full_name.clone();
                        let label = if value.starts_with("blocking(") {
                            format!("{name} (blocking)")
                        } else {
                            name
                        };
                        Token {
                            value: value.clone(),
                            label,
                        }
                    })
                    .collect(),
                initial: initial.clone(),
                adding,
            },
        )
        .collect();
    // `getObjectEditTitleText()`.
    let (verb, action) = match &update {
        Some(update) => (
            "Update",
            format!(
                "/differential/revision/attach/{}/to/{}/",
                update.diff_id, revision.id
            ),
        ),
        None => (
            "Edit",
            format!("/differential/revision/edit/{}/", revision.id),
        ),
    };
    let heading = format!("{verb} Revision D{}: {}", revision.id, revision.title);
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    let values = vec![
        (
            "policy.view",
            "Visible To",
            form.view_policy.clone().unwrap_or_default(),
        ),
        (
            "policy.edit",
            "Editable By",
            form.edit_policy.clone().unwrap_or_default(),
        ),
    ];
    let policies = project_edit::policy_controls(state, viewer, None, values).await?;
    Ok(EditPage {
        custom_policy: format!("/policy/edit/object/{}/", revision.phid),
        policies,
        shell: Shell::for_user(state.config(), viewer, &heading, current),
        id: revision.id,
        action,
        heading,
        error,
        errors: Vec::new(),
        update,
        form,
        lists,
    })
}

/// The update of a post of the form with a diff, and the posted
/// `update[]` values: the update when they name its diff, else PHP's
/// error (a post without `update[]`, or with a diff which doesn't exist
/// or is attached to a revision). Another diff PHP would take is left to
/// PHP.
async fn posted_update<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (revision, request): (&Revision, &LoginRequest),
    (update, errors): (Option<&Update>, &mut Vec<FormError>),
) -> Result<(Option<Update>, Vec<String>), PageError> {
    let Some(update) = update else {
        return Ok((None, Vec::new()));
    };
    let exists = request.exists("update") || !request.array("update").is_empty();
    let values = if exists {
        list(request, "update")
    } else {
        Vec::new()
    };
    if values == [update.diff_phid.as_str()] {
        let update = Update {
            comment: text(request, "update.comment").unwrap_or_default(),
            ..update.clone()
        };
        return Ok((Some(update), values));
    }
    let posted = match values.as_slice() {
        [] => String::new(),
        [phid] => phid.clone(),
        _ => return Err(PageError::Fallback("updates with several diffs")),
    };
    let context = web_edit::context(state);
    let api = web_edit::request(state, &context, viewer, serde_json::Map::new());
    let error = edit::update_error(&api, revision, &posted)
        .await
        .map_err(web_edit::editor_error)?;
    let reason = if exists {
        "updates with another diff"
    } else {
        "updates without the diff"
    };
    let message = error.ok_or(PageError::Fallback(reason))?;
    errors.push(FormError {
        order: 3,
        field: "update",
        message,
        short: "Invalid",
    });
    Ok((None, values))
}

/// The form of `revision`, or its post; with `update`, the form which
/// updates it with a diff.
#[allow(clippy::too_many_lines)]
async fn respond<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (revision, update): (Revision, Option<Update>),
    request: LoginRequest,
) -> Result<Response, PageError> {
    let uri = request.uri.clone();
    let stored = Stored::load(state, &revision).await?;
    let current = Form::of_revision(state, &revision, &stored).await?;
    if !request.is_post() {
        let page = page(
            state,
            viewer,
            (&revision, &uri, update),
            current,
            (None, Default::default()),
        )
        .await?;
        return Ok(Page(page).into_response());
    }
    web_edit::check_form_post(state, viewer, &request)?;
    if !request.bool("editEngine") {
        // PHP shows the form again, with the revision's values.
        if Style::from_headers(request.headers()) != Style::Phabricator {
            let page = page(
                state,
                viewer,
                (&revision, &uri, update),
                current,
                (None, Default::default()),
            )
            .await?;
            return Ok(crate::style::unwritten(Page(page).into_response()));
        }
        let path = request.uri.path().to_owned();
        let update = update
            .as_ref()
            .map(|update| (update.diff_phid.as_str(), path.as_str()));
        return crate::revision_edit_page::render(
            state,
            viewer,
            request.headers(),
            (&revision, update),
        )
        .await;
    }
    let mut errors = Vec::new();
    let had_update = update.is_some();
    // The update form a refused post shows again in the modern style.
    let shown_update = update.clone().map(|update| Update {
        comment: text(&request, "update.comment").unwrap_or_default(),
        ..update
    });
    let (update, update_values) = posted_update(
        state,
        viewer,
        (&revision, &request),
        (update.as_ref(), &mut errors),
    )
    .await?;
    let mut form = Form::from_request(&request);
    let typed = LISTS.map(|(key, ..)| {
        request
            .str(&format!("rust.add.{key}"))
            .unwrap_or_default()
            .to_owned()
    });
    if typed.iter().any(|typed| !typed.trim().is_empty()) {
        // The Rust form's additions: shown, not written.
        let (error, typed) = match add_names(state, viewer, &mut form, &typed).await {
            Ok(()) => (None, Default::default()),
            Err(PageError::Invalid(message)) => (Some(message), typed),
            Err(error) => return Err(error),
        };
        let page = page(
            state,
            viewer,
            (&revision, &uri, update),
            form,
            (error, typed),
        )
        .await?;
        return Ok(Page(page).into_response());
    }
    let transactions = transactions(
        state.config(),
        (&current, &form),
        &stored,
        (update.as_ref(), &mut errors),
    )?;
    if !errors.is_empty() {
        let submitted = SubmittedErrors {
            errors,
            update: had_update.then(|| SubmittedUpdate {
                values: update_values,
                comment: text(&request, "update.comment").unwrap_or_default(),
            }),
        };
        return form_errors(
            state,
            viewer,
            (&revision, &current, form),
            (&request, transactions),
            (submitted, shown_update),
        )
        .await;
    }
    let applied = web_edit::apply(
        state,
        viewer,
        (revision.id, transactions.clone()),
        Source::EditForm,
        false,
    )
    .await;
    match applied {
        // `validatePolicyTransaction()`'s errors: PHP's form again, in
        // the Phabricator style, nothing written.
        Err(PageError::Fallback(EXCLUDED)) if update.is_none() => {
            let excluded = web_edit::excluded_policies(
                state,
                viewer,
                (revision.id, transactions),
                Source::EditForm,
            )
            .await?;
            if excluded.is_empty() {
                return Err(PageError::Fallback(EXCLUDED));
            }
            if Style::from_headers(request.headers()) != Style::Phabricator {
                let messages = excluded.iter().map(|kind| excluded_message(kind)).collect();
                return modern_refusal(state, viewer, (&revision, &uri, None), form, messages)
                    .await;
            }
            let initial = |key: &str| posted_initial(&request, key);
            let submitted = crate::revision_edit_page::Submitted {
                initial: (initial("author"), initial("repositoryPHID")),
                form,
                excluded,
                errors: Vec::new(),
                update: None,
            };
            let response = crate::revision_edit_page::render_submitted(
                state,
                viewer,
                request.headers(),
                (&revision, None),
                submitted,
            )
            .await?;
            return Ok(crate::style::unwritten(response));
        }
        applied => applied?,
    }
    // `newEditResponse()`.
    let mut request = request;
    request.set_submit_cookie(state.config(), ENGINE_KEY, state.now());
    Ok(request.redirect(state.config(), &format!("/D{}", revision.id)))
}

/// The update fields of a post with errors: the posted `update[]` values
/// and comment.
pub(crate) struct SubmittedUpdate {
    pub(crate) values: Vec<String>,
    pub(crate) comment: String,
}

/// The validation errors of a post, and its update fields.
struct SubmittedErrors {
    errors: Vec<FormError>,
    update: Option<SubmittedUpdate>,
}

/// The posted initial values of the tokenizer `key`
/// (`getInitialValueFromSubmit()`).
fn posted_initial(request: &LoginRequest, key: &str) -> Vec<String> {
    request
        .array(&format!("{key}.initial"))
        .into_iter()
        .map(|(_, value)| value)
        .collect()
}

/// `validatePolicyTransaction()`'s message for the policy transaction
/// `kind` which excludes the viewer.
fn excluded_message(kind: &str) -> String {
    let capability = if kind == "core:view-policy" {
        "view"
    } else {
        "edit"
    };
    web_edit::excluded_policy_message(capability)
}

/// The modern form again with the posted values and PHP's `errors`, in
/// its order; nothing is written.
async fn modern_refusal<S: WebState>(
    state: &S,
    viewer: &WebUser,
    shown: (&Revision, &Uri, Option<Update>),
    form: Form,
    errors: Vec<String>,
) -> Result<Response, PageError> {
    let mut page = page(state, viewer, shown, form, (None, Default::default())).await?;
    page.errors = errors;
    Ok(crate::style::unwritten(Page(page).into_response()))
}

/// A post with validation errors PHP shows on the form, in its order,
/// nothing written: the rest of the edit must be one the editor accepts,
/// without policy changes (whose errors aren't ordered with these). The
/// modern style shows the same errors on its form, with the update form
/// `shown_update`.
async fn form_errors<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (revision, current, form): (&Revision, &Form, Form),
    (request, transactions): (&LoginRequest, Vec<Value>),
    (submitted, shown_update): (SubmittedErrors, Option<Update>),
) -> Result<Response, PageError> {
    let SubmittedErrors { mut errors, update } = submitted;
    errors.sort_by_key(|error| error.order);
    if form.view_policy != current.view_policy || form.edit_policy != current.edit_policy {
        return Err(PageError::Fallback("form errors with policy changes"));
    }
    let excluded =
        web_edit::excluded_policies(state, viewer, (revision.id, transactions), Source::EditForm)
            .await?;
    if !excluded.is_empty() {
        return Err(PageError::Fallback(EXCLUDED));
    }
    if Style::from_headers(request.headers()) != Style::Phabricator {
        let messages = errors.into_iter().map(|error| error.message).collect();
        let shown = (revision, &request.uri, shown_update);
        return modern_refusal(state, viewer, shown, form, messages).await;
    }
    let path = request.uri.path().to_owned();
    let submitted = crate::revision_edit_page::Submitted {
        initial: (
            posted_initial(request, "author"),
            posted_initial(request, "repositoryPHID"),
        ),
        form,
        excluded: Vec::new(),
        errors,
        update,
    };
    let response = crate::revision_edit_page::render_submitted(
        state,
        viewer,
        request.headers(),
        (
            revision,
            submitted.update.is_some().then_some(path.as_str()),
        ),
        submitted,
    )
    .await?;
    Ok(crate::style::unwritten(response))
}

/// `GET|POST /differential/revision/edit/{id}/`.
#[expect(clippy::too_many_arguments, reason = "the request's extractors")]
pub(crate) async fn edit_form<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    style: Style,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    // `?diffID=` and the like belong to other workflows.
    if uri.query().is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("edit forms with parameters"));
    }
    let revision = editable(state, &viewer, &id).await?;
    if style == Style::Phabricator && method == Method::GET {
        return crate::revision_edit_page::render(state, &viewer, &headers, (&revision, None))
            .await;
    }
    let request = LoginRequest::new(method, uri, headers, &body);
    Box::pin(respond(state, &viewer, (revision, None), request)).await
}

/// The diff `id` of the attach route, which PHP loads for the viewer
/// before the revision: an update needs one without a revision.
async fn attachable_diff<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: &str,
) -> Result<Result<Update, i64>, PageError> {
    viewer
        .require_application(state, application::DIFFERENTIAL)
        .await?;
    // `withIDs(array($id))`, which MySQL compares as a number.
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(PageError::Fallback("unusual diff IDs"));
    }
    let id = id
        .parse()
        .map_err(|_| PageError::Fallback("unusual diff IDs"))?;
    let diff = diff_page::load_diff(state, viewer, id).await?;
    if let Some(revision_id) = diff.revision_id.filter(|id| *id != 0) {
        // PHP's "Diff Already Attached" dialog.
        return Ok(Err(revision_id));
    }
    Ok(Ok(Update {
        diff_id: diff.id,
        diff_phid: diff.phid.as_str().to_owned(),
        comment: String::new(),
    }))
}

/// `GET|POST /differential/revision/attach/{diffID}/to/{id}/`: the form
/// which updates revision `id` with the diff.
#[expect(clippy::too_many_arguments, reason = "the request's extractors")]
pub(crate) async fn attach_form<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path((diff_id, id)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    style: Style,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    if uri.query().is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("edit forms with parameters"));
    }
    let update = match attachable_diff(state, &viewer, &diff_id).await? {
        Ok(update) => update,
        Err(revision_id) => {
            return already_attached(state, &viewer, (&uri, style, &headers), revision_id).await;
        }
    };
    // `(?P<id>[0-9]\d*)`; anything else is an edit action of a new
    // revision.
    if crate::revision::parse_monogram(&format!("D{id}")).is_none() {
        return Err(PageError::Fallback("new revisions from a diff"));
    }
    let revision = editable(state, &viewer, &id).await?;
    if style == Style::Phabricator && method == Method::GET {
        return crate::revision_edit_page::render(
            state,
            &viewer,
            &headers,
            (&revision, Some((&update.diff_phid, uri.path()))),
        )
        .await;
    }
    let request = LoginRequest::new(method, uri, headers, &body);
    Box::pin(respond(state, &viewer, (revision, Some(update)), request)).await
}

/// PHP's "Diff Already Attached" dialog, whatever the method: nothing is
/// written. The modern style leaves it to PHP.
async fn already_attached<S: WebState>(
    state: &S,
    viewer: &WebUser,
    (uri, style, headers): (&Uri, Style, &HeaderMap),
    revision_id: i64,
) -> Result<Response, PageError> {
    if style != Style::Phabricator {
        return Err(PageError::Fallback("diffs already attached"));
    }
    let dialog = crate::phui::views::Dialog {
        title: "Diff Already Attached".to_owned(),
        submit_uri: Some(uri.path().to_owned()),
        paragraphs: vec!["This diff is already attached to a revision.".to_owned()],
        cancel_uri: format!("/D{revision_id}"),
        cancel_text: "Continue".to_owned(),
        ..crate::phui::views::Dialog::default()
    };
    crate::revision_edit_page::dialog_page(state, viewer, headers, &dialog).await
}

/// How the default create form of revisions reads the policies: `true`
/// for a policy field it hides or locks (`shouldReadValueFromSubmit()`),
/// which keeps the new revision's policy, in the view then edit order.
/// Forms with defaults, a field order or other locks go to PHP.
async fn create_form_policies<S: WebState>(
    state: &S,
    viewer: &WebUser,
) -> Result<[bool; 2], PageError> {
    let form = crate::edit_engines::default_create_form(state, viewer, ENGINE_KEY)
        .await?
        .ok_or(PageError::Fallback(
            "installs without a revision create form",
        ))?;
    let mut fixed = [false; 2];
    let Value::Object(properties) = &form.properties else {
        // `[]`: a form without properties.
        return Ok(fixed);
    };
    for (key, value) in properties {
        match (key.as_str(), value) {
            ("preamble", _) => {}
            ("locks", Value::Object(locks)) => {
                for (field, lock) in locks {
                    let slot = match field.as_str() {
                        "policy.view" => Some(0),
                        "policy.edit" => Some(1),
                        _ => None,
                    };
                    match (slot, lock.as_str()) {
                        (_, Some("visible")) => {}
                        (Some(slot), Some("hidden" | "locked")) => fixed[slot] = true,
                        _ => return Err(PageError::Fallback("create forms with locked fields")),
                    }
                }
            }
            ("locks" | "defaults" | "order", Value::Array(list)) if list.is_empty() => {}
            _ => return Err(PageError::Fallback("configured revision create forms")),
        }
    }
    Ok(fixed)
}

/// The editor's transactions of a new revision from the diff of
/// `update`, posted with the default create form, in PHP's field order:
/// the diff, the texts, the policies, then the custom fields. Values PHP
/// refuses or which change what the form doesn't send here (reviewers,
/// tags, subscribers, a repository, an author) go to PHP.
fn creation_transactions(
    config: &Config,
    request: &LoginRequest,
    (update, fixed): (&Update, [bool; 2]),
) -> Result<Vec<Value>, PageError> {
    let fallback = PageError::Fallback;
    // The diff's invisible field: the route's diff, or PHP's errors.
    if list(request, "update") != [update.diff_phid.clone()] {
        return Err(fallback("new revisions with another diff"));
    }
    let (Some(title), Some(summary), Some(test_plan)) = (
        text(request, "title"),
        text(request, "summary"),
        text(request, "testPlan"),
    ) else {
        return Err(fallback("form posts without every field"));
    };
    if !is_empty_metadata(request.str("summary_metadata"))
        || !is_empty_metadata(request.str("testPlan_metadata"))
    {
        return Err(fallback("texts with attached files"));
    }
    if LISTS
        .iter()
        .map(|(key, ..)| *key)
        .chain(["repositoryPHID", "author"])
        .any(|key| !list(request, key).is_empty())
    {
        return Err(fallback("new revisions with lists"));
    }
    // PHP's errors on the form.
    if title.is_empty() {
        return Err(fallback("new revisions without a title"));
    }
    let required = config
        .value("differential.require-test-plan-field")
        .is_none_or(php::is_truthy);
    if required && test_plan.is_empty() {
        return Err(fallback("empty test plans"));
    }
    for (name, text) in [("Summary", &summary), ("Test Plan", &test_plan)] {
        let error = edit::commit_message_fields_error(config, name, text)
            .map_err(|_| fallback("texts with carriage returns"))?;
        if error.is_some() {
            return Err(fallback("texts which read as commit message fields"));
        }
    }
    let default = edit::default_policy(config);
    let mut transactions = vec![
        json!({"type": "update", "value": update.diff_phid}),
        json!({"type": "title", "value": title}),
    ];
    // Empty texts have no effect on a new revision.
    if !summary.is_empty() {
        transactions.push(json!({"type": "summary", "value": summary}));
    }
    if !test_plan.is_empty() {
        transactions.push(json!({"type": "testPlan", "value": test_plan}));
    }
    for ((kind, key), fixed) in [("view", "policy.view"), ("edit", "policy.edit")]
        .into_iter()
        .zip(fixed)
    {
        let value = if fixed {
            default.clone()
        } else {
            request
                .str(key)
                .ok_or(fallback("form posts without every field"))?
                .to_owned()
        };
        transactions.push(json!({"type": kind, "value": value}));
    }
    let bug_id = format_bug_id(request.str(BUG_ID).unwrap_or_default());
    for key in custom_field_order(config).map_err(fallback)? {
        transactions.push(if key == BUG_ID {
            json!({"type": "bugzilla.bug-id", "value": bug_id})
        } else {
            json!({"type": "uplift.request", "value": "[]"})
        });
    }
    Ok(transactions)
}

/// `POST /differential/revision/attach/{diffID}/to/`: a new revision
/// from the diff, posted with the default create form
/// (`DifferentialRevisionEditController` giving the engine the diff),
/// written by the Rust editor with the edit form's content source. The
/// form itself (`GET`) is PHP's.
#[expect(clippy::too_many_arguments, reason = "the request's extractors")]
pub(crate) async fn attach_new<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(diff_id): Path<String>,
    method: Method,
    uri: Uri,
    style: Style,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    if uri.query().is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("edit forms with parameters"));
    }
    let update = match attachable_diff(state, &viewer, &diff_id).await? {
        Ok(update) => update,
        Err(revision_id) => {
            return already_attached(state, &viewer, (&uri, style, &headers), revision_id).await;
        }
    };
    if method != Method::POST {
        return Err(PageError::Fallback("the form of new revisions"));
    }
    let request = LoginRequest::new(method, uri, headers, &body);
    web_edit::check_form_post(state, &viewer, &request)?;
    if !request.bool("editEngine") {
        // PHP shows the form again.
        return Err(PageError::Fallback("posts which aren't edit form posts"));
    }
    let fixed = create_form_policies(state, &viewer).await?;
    let transactions = creation_transactions(state.config(), &request, (&update, fixed))?;
    let id = web_edit::create(state, &viewer, transactions, Source::EditForm).await?;
    // `newEditResponse()`.
    let mut request = request;
    request.set_submit_cookie(state.config(), ENGINE_KEY, state.now());
    Ok(request.redirect(state.config(), &format!("/D{id}")))
}

/// PHP's routes of the edit form.
pub(crate) fn routes<S: WebState>() -> Router<Arc<S>> {
    let edit_action = || async { crate::fallback_response("edit actions of revision forms") };
    Router::new()
        .route(
            "/differential/revision/edit/",
            routing::get(crate::revision_edit_page::create_form::<S>),
        )
        .route(
            "/differential/revision/edit/{id}/",
            routing::get(edit_form::<S>).post(edit_form::<S>),
        )
        .route(
            "/differential/revision/attach/{diff}/to/",
            routing::any(attach_new::<S>),
        )
        .route(
            "/differential/revision/attach/{diff}/to/{id}/",
            routing::get(attach_form::<S>).post(attach_form::<S>),
        )
        .route(
            "/differential/revision/attach/{diff}/to/{id}/{action}/",
            routing::any(edit_action),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(fields: Option<Value>) -> Config {
        let mut config = Config::default();
        let mut values = serde_json::Map::new();
        if let Some(fields) = fields {
            values.insert("differential.fields".to_owned(), fields);
        }
        config.push_layer("test", values);
        config
    }

    #[test]
    fn custom_fields_follow_differential_fields() {
        assert_eq!(custom_field_order(&config(None)), Ok([BUG_ID, UPLIFT]));
        assert_eq!(
            custom_field_order(&config(Some(json!({UPLIFT: {}, BUG_ID: {}})))),
            Ok([UPLIFT, BUG_ID])
        );
        assert!(
            custom_field_order(&config(Some(
                json!({"differential:test-plan": {"disabled": true}})
            )))
            .is_err()
        );
        assert!(
            custom_field_order(&config(Some(
                json!({"phabricator:revert-plan": {"disabled": false}})
            )))
            .is_err()
        );
    }

    #[test]
    fn bug_ids_are_formatted_like_php() {
        assert_eq!(format_bug_id(" #1234 \n"), "1234");
        assert_eq!(format_bug_id(""), "");
    }

    #[test]
    fn metadata_must_be_empty() {
        assert!(is_empty_metadata(None));
        assert!(is_empty_metadata(Some("{}")));
        assert!(is_empty_metadata(Some("[]")));
        assert!(!is_empty_metadata(Some(r#"{"attachedFilePHIDs":[]}"#)));
        assert!(!is_empty_metadata(Some("nope")));
    }

    #[test]
    fn lists_change_from_their_initial_value() {
        let lists = |value: &[&str], initial: &[&str]| {
            (
                value.iter().map(ToString::to_string).collect::<Vec<_>>(),
                initial.iter().map(ToString::to_string).collect::<Vec<_>>(),
            )
        };
        let current = vec!["PHID-USER-a".to_owned()];
        assert_eq!(
            list_change(
                "reviewers",
                &lists(&["PHID-USER-a", "PHID-USER-b"], &["PHID-USER-a"]),
                &current
            ),
            Ok(Some(
                json!({"type": "reviewers.add", "value": ["PHID-USER-b"]})
            ))
        );
        assert_eq!(
            list_change("reviewers", &lists(&[], &["PHID-USER-a"]), &current),
            Ok(Some(
                json!({"type": "reviewers.remove", "value": ["PHID-USER-a"]})
            ))
        );
        // Unchanged, or adding what is there already: no effect.
        assert_eq!(
            list_change(
                "reviewers",
                &lists(&["PHID-USER-a"], &["PHID-USER-a"]),
                &current
            ),
            Ok(None)
        );
        assert_eq!(
            list_change("reviewers", &lists(&["PHID-USER-a"], &[]), &current),
            Ok(None)
        );
        assert_eq!(
            list_change(
                "reviewers",
                &lists(&["blocking(PHID-USER-a)"], &["PHID-USER-a"]),
                &current
            ),
            Ok(Some(json!({
                "type": "reviewers.edit",
                "value": {"+": ["blocking(PHID-USER-a)"], "-": ["PHID-USER-a"]},
            })))
        );
    }

    #[test]
    fn lists_read_arrays_or_strings() {
        assert_eq!(str_list("a, b,,c"), ["a", "b", "c"]);
    }
}
