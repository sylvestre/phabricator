//! `diffusion.repository.edit` (`DiffusionRepositoryEditConduitAPIMethod`):
//! the transactions of `DiffusionRepositoryEditEngine` on an existing
//! repository, applied as `PhabricatorRepositoryEditor` does: the
//! repository row, the transactions, the `needs-update` status message
//! cleared (`applyFinalEffects()`), and the publish task, which indexes the
//! repository (no mail, no feed, no Herald).
//!
//! Ported edit types: `name`, `callsign`, `shortName`, `description`
//! (with the mention edges and file references it adds),
//! `status`, `publish`, `encoding` (the encodings `mb_convert_encoding()`
//! is known to accept), `defaultBranch`, `fetchRefs`, `permanentRefs` and
//! `trackOnly` (rules without functions or regular expressions, which PHP
//! compiles, and which aren't integers, which PHP's arrays key as
//! integers), `stagingAreaURI` (plain `http`, `https` and `git` URIs) and
//! `copyTimeLimit`, once each, and the tags (`projects.add`, `.remove`,
//! `.set`, last; see `plan_object_tags()`). Left to PHP: creating
//! repositories, the other types (policies, symbols...), empty names, repositories
//! the viewer can't see or edit (PHP raises policy exceptions),
//! repositories served by a cluster or without a local path, the
//! validation errors of the new types, and several validation errors at
//! once. Unknown types get `getConduitTransactions()`'s exception, then
//! viewers who can't edit the repository the editor's policy exception
//! (global edit policies; others are left to PHP). An edit without effect is saved all the same, from Conduit or
//! the web forms.

use phab_app_differential::edit::mentions::{self, Mentions, Origin};
use phab_app_differential::edit::plan_object_tags;
use phab_app_differential::repository;
use phab_conduit::edit::{self, Identifier, Planned, Publication, RawTransaction};
use phab_conduit::files::RemarkupChange;
use phab_conduit::{ApiRequest, Application, Method, MethodError, MethodFuture};
use phab_core::{PhidType, php};
use phab_db::editor::{CONDUIT_SOURCE, WEB_SOURCE};
use phab_db::{Database, rows};
use serde_json::{Map, Value, json};

use crate::import::repository::{STATUS_NEEDS_UPDATE, write_status_message};

/// The byte length of the `name` column (`sort255`).
const NAME_LENGTH: usize = 255;
/// `PhabricatorRepository::getStatusMap()`.
const STATUSES: [&str; 2] = ["active", "inactive"];

fn unsupported(what: &'static str) -> MethodError {
    MethodError::Unsupported(what)
}

/// One transaction of the request.
#[derive(Debug, Clone, PartialEq)]
enum Change {
    Name(String),
    Callsign(String),
    Slug(String),
    Description(String),
    Status(String),
    Publish(bool),
    Encoding(String),
    DefaultBranch(String),
    /// `fetch-refs`, `repo:autoclose-only` or `repo:track-only`.
    Refs(RefList, Vec<String>),
    StagingUri(String),
    CopyTimeLimit(String),
    /// `projects.add`, `projects.remove` or `projects.set`, planned apart.
    Tags,
}

/// The ref lists of the Branches page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RefList {
    /// `fetch-refs`: the `fetch-rules` detail, a list.
    Fetch,
    /// `repo:autoclose-only`: the keys of `close-commits-filter`.
    Permanent,
    /// `repo:track-only`: the keys of `branch-filter`.
    TrackOnly,
}

impl RefList {
    fn transaction(self) -> &'static str {
        match self {
            Self::Fetch => "fetch-refs",
            Self::Permanent => "repo:autoclose-only",
            Self::TrackOnly => "repo:track-only",
        }
    }

    fn detail(self) -> &'static str {
        match self {
            Self::Fetch => "fetch-rules",
            Self::Permanent => "close-commits-filter",
            Self::TrackOnly => "branch-filter",
        }
    }
}

/// The transactions of the request, as the edit types build them.
fn changes(request: &ApiRequest<'_>, raw: &[RawTransaction]) -> Result<Vec<Change>, MethodError> {
    edit::check_unique(
        &raw.iter()
            .map(|xaction| xaction.kind.as_str())
            .collect::<Vec<_>>(),
    )?;
    raw.iter()
        .map(|xaction| {
            let kind = xaction.kind.as_str();
            let text = || edit::string(kind, &xaction.value);
            Ok(match kind {
                "name" => Change::Name(text()?),
                "callsign" => Change::Callsign(text()?),
                "shortName" => Change::Slug(text()?),
                "description" => Change::Description(text()?),
                "status" => Change::Status(text()?),
                "publish" => {
                    Change::Publish(edit::boolean(kind, &xaction.value, request.strictly_typed)?)
                }
                "encoding" => Change::Encoding(text()?),
                "defaultBranch" => Change::DefaultBranch(text()?),
                "fetchRefs" => Change::Refs(RefList::Fetch, edit::string_list(&xaction.value)?),
                "permanentRefs" => {
                    Change::Refs(RefList::Permanent, edit::string_list(&xaction.value)?)
                }
                "trackOnly" => Change::Refs(RefList::TrackOnly, edit::string_list(&xaction.value)?),
                "stagingAreaURI" => Change::StagingUri(text()?),
                "copyTimeLimit" => Change::CopyTimeLimit(text()?),
                // Planned apart (`RepositoryEdit::run()`); a placeholder.
                "projects.add" | "projects.remove" | "projects.set" => Change::Tags,
                _ => return Err(unsupported("transactions not ported")),
            })
        })
        .collect()
}

/// The columns of the repository the edit reads and writes.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    id: i64,
    phid: String,
    name: String,
    callsign: Option<String>,
    slug: Option<String>,
    details: Map<String, Value>,
}

/// The `objectIdentifier` when it is the monogram of a repository (`R1`,
/// `rXYZ`), which [`edit::identifier()`] leaves to PHP.
fn monogram<'a>(request: &'a ApiRequest<'_>) -> Option<&'a str> {
    match request.value("objectIdentifier") {
        Some(Value::String(text)) if repository::is_monogram(text) => Some(text),
        _ => None,
    }
}

/// The repository a monogram names: `newObjectFromIdentifier()` loads it
/// by name as the viewer (a repository they can't see names nothing),
/// then by PHID.
async fn monogram_identifier(
    request: &ApiRequest<'_>,
    text: &str,
) -> Result<Identifier, MethodError> {
    let context = request.context;
    let found = repository::load_by_identifiers(&context.database, &[text.to_owned()])
        .await?
        .remove(text);
    let visible = match found {
        Some(found) => repository::visible(
            &context.database,
            &context.config,
            &request.viewer,
            vec![found],
            request.now,
        )
        .await
        .map_err(MethodError::internal)?
        .into_iter()
        .next(),
        None => None,
    };
    match visible {
        Some(found) => Ok(Identifier::Phid(found.phid.as_str().to_owned())),
        None => Err(phab_conduit::pager::core_error(format!(
            "Monogram \"{text}\" does not identify a valid object."
        ))),
    }
}

/// `newObjectFromIdentifier()` with `CAN_VIEW`, then `CAN_EDIT`, which
/// every transaction needs (`applyCapabilityChecks()`).
/// The repository the identifier names, if the viewer sees it
/// (`newObjectFromIdentifier()`).
async fn load(
    request: &ApiRequest<'_>,
    identifier: Identifier,
) -> Result<repository::Repository, MethodError> {
    let context = request.context;
    let database = &context.database;
    let original = identifier;
    let identifier = match &original {
        Identifier::Id(id) => id.to_string(),
        Identifier::Phid(phid) => phid.clone(),
    };
    let found = repository::load_by_identifiers(database, std::slice::from_ref(&identifier))
        .await?
        .remove(&identifier)
        // No repository has the ID or the PHID: PHP's query finds nothing
        // either.
        .ok_or_else(|| edit::missing_object(request, &original))?;
    let visible = repository::visible(
        database,
        &context.config,
        &request.viewer,
        vec![found],
        request.now,
    )
    .await
    .map_err(MethodError::internal)?;
    visible
        .into_iter()
        .next()
        .ok_or_else(|| unsupported("repositories the viewer can't see"))
}

/// The editor's `requireCapabilities()`: `CAN_EDIT` on the repository, or
/// `PhabricatorPolicyException` naming its monogram and explaining its
/// edit policy, for Conduit; web forms check the policy before (left to
/// PHP otherwise). Edit policies PHP explains with other objects (users,
/// projects, custom policies) are left to PHP.
async fn require_edit(
    request: &ApiRequest<'_>,
    found: &repository::Repository,
    source: &'static str,
) -> Result<(), MethodError> {
    let context = request.context;
    if repository::can_edit(
        &context.database,
        &context.config,
        &request.viewer,
        found,
        request.now,
    )
    .await
    .map_err(MethodError::internal)?
    {
        return Ok(());
    }
    let explanation = found
        .subject()
        .policies
        .get(&phab_policy::Capability::EDIT)
        .and_then(|policy| edit::global_policy_explanation(policy))
        .filter(|_| source == CONDUIT_SOURCE)
        .ok_or_else(|| unsupported("repositories the viewer can't edit"))?;
    Err(edit::policy_exception(
        &context.config,
        &found.monogram(),
        (
            "Can Edit",
            "You do not have permission to edit this object.",
        ),
        &[explanation],
    ))
}

/// The edit types of `DiffusionRepositoryEditEngine`, in the order of its
/// fields: the space (the editor's, for every `PhabricatorSpacesInterface`
/// object), the repository's, the policies, then the projects when the
/// Projects application is installed.
fn conduit_types(request: &ApiRequest<'_>) -> Vec<&'static str> {
    let mut types = vec![
        "space",
        "vcs",
        "name",
        "callsign",
        "shortName",
        "description",
        "encoding",
        "status",
        "defaultBranch",
        "fetchRefs",
        "permanentRefs",
        "trackOnly",
        "stagingAreaURI",
        "symbolLanguages",
        "symbolRepositoryPHIDs",
        "publish",
        "copyTimeLimit",
        "view",
        "edit",
    ];
    if phab_policy::ApplicationPolicies::from_config(&request.context.config)
        .is_installed("PhabricatorProjectApplication")
    {
        types.extend(["projects.add", "projects.remove", "projects.set"]);
    }
    types
}

/// The repository row the edit reads and writes, once the viewer may edit
/// it.
async fn load_row(
    request: &ApiRequest<'_>,
    found: &repository::Repository,
) -> Result<Row, MethodError> {
    let database = &request.context.database;
    let sql = format!(
        "SELECT id, phid, name, callsign, repositorySlug, details, localPath, \
         almanacServicePHID FROM {} WHERE id = ?",
        database.table("repository", "repository")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(found.id)
        .fetch_one(database.pool())
        .await?;
    if rows::opt_text(&row, "almanacServicePHID")?.is_some() {
        return Err(unsupported("repositories served by a cluster"));
    }
    // applyFinalEffects() gives a local path to those without one.
    if rows::opt_text(&row, "localPath")?.is_none_or(|path| path.is_empty()) {
        return Err(unsupported("repositories without a local path"));
    }
    let details = match rows::json(&row, "details")? {
        Value::Object(details) => details,
        Value::Array(list) if list.is_empty() => Map::new(),
        _ => return Err(unsupported("repository details which are not a dictionary")),
    };
    Ok(Row {
        id: rows::int(&row, "id")?,
        phid: rows::text(&row, "phid")?,
        name: rows::text(&row, "name")?,
        callsign: rows::opt_text(&row, "callsign")?,
        slug: rows::opt_text(&row, "repositorySlug")?,
        details,
    })
}

/// `PhabricatorRepository::assertValidCallsign()`.
fn callsign_error(callsign: &str) -> Option<String> {
    if callsign.len() > 32 {
        return Some(format!(
            "The callsign \"{callsign}\" is not a valid repository callsign. Callsigns must be \
             no more than 32 bytes long."
        ));
    }
    if !callsign.bytes().all(|byte| byte.is_ascii_uppercase()) {
        return Some(format!(
            "The callsign \"{callsign}\" is not a valid repository callsign. Callsigns may only \
             contain UPPERCASE letters."
        ));
    }
    None
}

/// `PhabricatorRepository::assertValidRepositorySlug()` of a nonempty
/// short name.
fn slug_error(slug: &str) -> Option<String> {
    let invalid = |rule: &str| {
        Some(format!(
            "The name \"{slug}\" is not a valid repository short name. Repository short names \
             {rule}"
        ))
    };
    let bytes = slug.as_bytes();
    if bytes.len() > 64 {
        return invalid("must not be longer than 64 characters.");
    }
    if !bytes
        .iter()
        .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(byte))
    {
        return invalid("may only contain letters, numbers, periods, hyphens and underscores.");
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return invalid("must begin with a letter or number.");
    }
    if !bytes[bytes.len() - 1].is_ascii_alphanumeric() {
        return invalid("must end with a letter or number.");
    }
    if slug.contains("__") || slug.contains("--") || slug.contains("..") {
        return invalid("must not contain multiple consecutive underscores, hyphens, or periods.");
    }
    if bytes.iter().all(u8::is_ascii_uppercase) {
        return invalid("may not contain only uppercase letters.");
    }
    if bytes.iter().all(u8::is_ascii_digit) {
        return invalid("may not contain only numbers.");
    }
    if slug.contains(".git") {
        return invalid(
            "must not end in \".git\". This suffix will be added automatically in appropriate \
             contexts.",
        );
    }
    None
}

/// The repository other than `id` whose `column` is `value`, if any.
async fn taken(
    database: &Database,
    (column, value): (&str, &str),
    id: i64,
) -> Result<bool, MethodError> {
    let sql = format!(
        "SELECT id FROM {} WHERE {column} = ?",
        database.table("repository", "repository")
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(value)
        .fetch_optional(database.pool())
        .await?
        .map(|row| rows::int(&row, "id"))
        .transpose()?;
    Ok(found.is_some_and(|other| other != id))
}

/// The unique names of a repository.
#[derive(Debug, Clone, Copy)]
enum Identity {
    Callsign,
    Slug,
}

/// A validation error of a transaction
/// (`PhabricatorApplicationTransactionValidationError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldError {
    /// The transaction type, which names the field the form marks.
    pub kind: &'static str,
    /// `getShortMessage()`: what the field's label shows.
    pub short: &'static str,
    /// `getMessage()`: what the form's box lists.
    pub message: String,
}

/// The validation error of a new callsign or short name: invalid, or the
/// name of another repository.
async fn identity_error(
    database: &Database,
    id: i64,
    (identity, old, new): (Identity, Option<&String>, Option<&String>),
) -> Result<Option<FieldError>, MethodError> {
    let kind = match identity {
        Identity::Callsign => "repo:callsign",
        Identity::Slug => "repo:slug",
    };
    let Some(new) = new.filter(|new| Some(*new) != old) else {
        return Ok(None);
    };
    let (column, invalid) = match identity {
        Identity::Callsign => ("callsign", callsign_error(new)),
        Identity::Slug => ("repositorySlug", slug_error(new)),
    };
    if let Some(message) = invalid {
        // `newInvalidError()`.
        return Ok(Some(FieldError {
            kind,
            short: "Invalid",
            message,
        }));
    }
    if !taken(database, (column, new), id).await? {
        return Ok(None);
    }
    let message = match identity {
        Identity::Callsign => format!(
            "The selected callsign (\"{new}\") is already in use by another repository. \
             Choose a unique callsign."
        ),
        Identity::Slug => "The selected repository short name is already in use by another \
                           repository. Choose a unique short name."
            .to_owned(),
    };
    Ok(Some(FieldError {
        kind,
        short: "Duplicate",
        message,
    }))
}

/// `isTracked()`.
fn is_tracked(details: &Map<String, Value>) -> bool {
    match details.get("tracking-enabled") {
        Some(Value::String(status)) if status == "active" => true,
        Some(Value::String(status)) if status == "inactive" => false,
        Some(status) => php::is_truthy(status),
        None => false,
    }
}

/// A string or `null`.
fn optional(value: Option<&str>) -> Value {
    value.map_or(Value::Null, |text| json!(text))
}

/// Encodings `mb_convert_encoding()` accepts (checked on PHP's image),
/// matched without case; `phutil_utf8_convert()` doesn't convert UTF-8 to
/// itself whatever the hyphens.
const ENCODINGS: [&str; 8] = [
    "ISO-8859-1",
    "ISO-8859-15",
    "WINDOWS-1252",
    "CP1252",
    "ASCII",
    "SHIFT_JIS",
    "EUC-JP",
    "LATIN1",
];

/// Whether Rust knows that `PhabricatorRepositoryEncodingTransaction`
/// accepts `encoding` (`phutil_utf8_convert('.', $encoding, 'UTF-8')`
/// doesn't throw).
fn encoding_is_known(encoding: &str) -> bool {
    encoding.is_empty()
        || encoding.replace('-', "").eq_ignore_ascii_case("UTF8")
        || ENCODINGS
            .iter()
            .any(|known| known.eq_ignore_ascii_case(encoding))
}

/// Whether `text` is an integer PHP keys an array with (`"12"`, `"-3"`,
/// `"0"`): such rules turn into integers through `array_keys()`.
fn is_integer_key(text: &str) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    !digits.is_empty()
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'))
        && !(text.starts_with('-') && digits == "0")
        && text.parse::<i64>().is_ok()
}

/// The expression of a `regexp(...)` rule
/// (`PhabricatorRepository::extractBranchRegexp()`), if it is one.
pub fn rule_regexp(rule: &str) -> Option<&str> {
    // `/^regexp\((.*)\)\z/`: the dot doesn't match newlines.
    rule.strip_prefix("regexp(")
        .and_then(|rest| rest.strip_suffix(')'))
        .filter(|regexp| !regexp.contains('\n'))
}

/// Whether `preg_match()` compiles `regexp`, for the expressions Rust
/// reads as PHP does: `Some(true)` when it compiles, `None` when Rust
/// can't tell (PHP's warnings: a closing delimiter inside the pattern,
/// unknown modifiers, patterns PCRE refuses).
pub fn php_regexp_compiles(regexp: &str) -> Option<bool> {
    let open = regexp.chars().next()?;
    let close = match open {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        '<' => '>',
        other => other,
    };
    // PHP ends the pattern at the first unescaped closing delimiter;
    // `compile_php()` at the last one. They agree when there is one.
    let body = &regexp[open.len_utf8()..];
    let mut escaped = false;
    let mut closes = 0;
    let mut depth = 0usize;
    for character in body.chars() {
        if escaped {
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else if open != close && character == open {
            depth += 1;
        } else if character == close {
            if depth == 0 {
                closes += 1;
            } else {
                depth -= 1;
            }
        }
    }
    if closes != 1 {
        return None;
    }
    phab_remarkup::preg::compile_php(regexp.as_bytes()).map(|_| true)
}

/// `array_fill_keys($rules, true)` as Lisk stores it: integer rules are
/// integer keys, and keys `0..n` in order make a list.
fn ref_filter(rules: &[String]) -> Value {
    let mut filter = Map::new();
    for rule in rules {
        filter.entry(rule.clone()).or_insert(json!(true));
    }
    let is_list = filter
        .keys()
        .enumerate()
        .all(|(index, key)| *key == index.to_string());
    if filter.is_empty() || is_list {
        Value::Array(filter.values().cloned().collect())
    } else {
        Value::Object(filter)
    }
}

/// The rules of a ref list as `generateOldValue()` reads them: the list of
/// `fetch-rules`, the keys of the filters.
fn old_rules(details: &Map<String, Value>, list: RefList) -> Result<Vec<Value>, MethodError> {
    let unsupported_rules = || unsupported("ref rules PHP stores differently");
    match (list, details.get(list.detail())) {
        (_, None) => Ok(Vec::new()),
        (RefList::Fetch, Some(Value::Array(rules))) => Ok(rules.clone()),
        (_, Some(Value::Array(rules))) if rules.is_empty() => Ok(Vec::new()),
        (RefList::Permanent | RefList::TrackOnly, Some(Value::Object(rules))) => {
            if rules.keys().any(|key| is_integer_key(key)) {
                return Err(unsupported_rules());
            }
            Ok(rules.keys().map(|key| json!(key)).collect())
        }
        _ => Err(unsupported_rules()),
    }
}

/// `validateRefList()` and the fetch rules' validation, for the rules
/// Rust checks: none with a function but `regexp(...)` of an expression
/// PHP compiles ([`php_regexp_compiles()`]).
fn check_rules(list: RefList, rules: &[String]) -> Result<(), MethodError> {
    for rule in rules {
        let valid_regexp =
            list != RefList::Fetch && rule_regexp(rule).and_then(php_regexp_compiles) == Some(true);
        if rule.contains('(') && !valid_regexp {
            return Err(unsupported("ref rules with functions"));
        }
        if list == RefList::Fetch && (rule.is_empty() || rule.contains(':')) {
            return Err(unsupported("the validation errors of fetch rules"));
        }
    }
    Ok(())
}

/// Whether `PhabricatorRepository::assertValidRemoteURI()` accepts `uri`,
/// for the URIs Rust reads as `PhutilURI` does: `http`, `https`, `git` or
/// `ssh`, a plain user, host and port, and a plain path.
fn is_plain_remote_uri(uri: &str) -> bool {
    let Some((protocol, rest)) = uri.split_once("://") else {
        return false;
    };
    if !matches!(protocol, "http" | "https" | "git" | "ssh") {
        return false;
    }
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    // A plain user (`git@`), which `PhutilURI` reads as the user.
    let authority = match authority.split_once('@') {
        Some((user, host)) => {
            if user.is_empty()
                || !user
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
            {
                return false;
            }
            host
        }
        None => authority,
    };
    let (host, port) = authority.split_once(':').unwrap_or((authority, ""));
    !host.is_empty()
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-".contains(&byte))
        && port.bytes().all(|byte| byte.is_ascii_digit())
        && !(port.is_empty() && authority.contains(':'))
        && path
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"/._~-".contains(&byte))
}

/// `PhabricatorRepositoryCopyTimeLimitTransaction`: the validation of the
/// raw value (`^\d+\z` or empty), then `generateNewValue()` (`null` for
/// empty and zero, else `(int)`).
fn copy_time_limit(value: &str) -> Result<Value, MethodError> {
    if value.is_empty() {
        return Ok(Value::Null);
    }
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(unsupported("the validation errors of time limits"));
    }
    if value.len() > 18 {
        return Err(unsupported("time limits beyond PHP's integers"));
    }
    let limit: i64 = value
        .parse()
        .map_err(|_| unsupported("time limits beyond PHP's integers"))?;
    Ok(if limit == 0 {
        Value::Null
    } else {
        json!(limit)
    })
}

/// The transaction of a change to one of the repository's details
/// (publishing, and the fields of the Limits, Branches, Staging Area and
/// Text Encoding pages), applied to `edited`.
fn plan_detail(
    row: &Row,
    edited: &mut Row,
    change: Change,
) -> Result<(&'static str, Value, Value), MethodError> {
    Ok(match change {
        Change::Publish(publish) => {
            let disabled = row
                .details
                .get("herald-disabled")
                .is_some_and(php::is_truthy);
            edited
                .details
                .insert("herald-disabled".to_owned(), json!(i64::from(!publish)));
            (
                "repo:notify",
                json!(i64::from(!disabled)),
                json!(i64::from(publish)),
            )
        }
        Change::Encoding(encoding) => {
            if !encoding_is_known(&encoding) {
                return Err(unsupported("encodings Rust doesn't know"));
            }
            let old = row.details.get("encoding").cloned();
            edited
                .details
                .insert("encoding".to_owned(), json!(encoding));
            ("repo:encoding", old.unwrap_or(Value::Null), json!(encoding))
        }
        Change::DefaultBranch(branch) => {
            let old = row.details.get("default-branch").cloned();
            edited
                .details
                .insert("default-branch".to_owned(), json!(branch));
            (
                "repo:default-branch",
                old.unwrap_or(Value::Null),
                json!(branch),
            )
        }
        Change::Refs(list, rules) => {
            check_rules(list, &rules)?;
            let old = old_rules(&row.details, list)?;
            let stored = match list {
                RefList::Fetch => json!(rules),
                // `array_fill_keys($rules, true)`.
                RefList::Permanent | RefList::TrackOnly => ref_filter(&rules),
            };
            edited.details.insert(list.detail().to_owned(), stored);
            (list.transaction(), Value::Array(old), json!(rules))
        }
        Change::StagingUri(uri) => {
            let old = row.details.get("staging-uri").cloned();
            let unchanged = old.as_ref().and_then(Value::as_str) == Some(uri.as_str());
            if !uri.is_empty() && !unchanged && !is_plain_remote_uri(&uri) {
                return Err(unsupported("staging URIs Rust doesn't check"));
            }
            edited.details.insert("staging-uri".to_owned(), json!(uri));
            ("repo:staging-uri", old.unwrap_or(Value::Null), json!(uri))
        }
        Change::CopyTimeLimit(limit) => {
            let new = copy_time_limit(&limit)?;
            let old = row.details.get("limit.copy").cloned();
            edited.details.insert("limit.copy".to_owned(), new.clone());
            ("limit.copy", old.unwrap_or(Value::Null), new)
        }
        _ => return Err(unsupported("transactions not ported")),
    })
}

/// The values of the transactions, the repository as they leave it, and
/// the validation errors.
async fn plan(
    request: &ApiRequest<'_>,
    row: &Row,
    changes: Vec<Change>,
) -> Result<(Vec<Planned>, Row, Vec<FieldError>), MethodError> {
    let database = &request.context.database;
    let mut edited = row.clone();
    let mut transactions = Vec::new();
    let mut errors = Vec::new();
    for change in changes {
        // A transaction without effect is dropped before it applies
        // (`filterTransactions()`): it leaves the repository as it was.
        let unchanged = edited.clone();
        let (kind, old, new) = match change {
            // Planned apart, without validation errors of their own.
            Change::Tags => continue,
            Change::Name(name) => {
                if name.is_empty() {
                    // A missing field error, which edits drop.
                    return Err(unsupported("empty names on edits"));
                }
                if name.len() > NAME_LENGTH {
                    return Err(unsupported("names longer than their column"));
                }
                edited.name.clone_from(&name);
                ("repo:name", json!(row.name), json!(name))
            }
            Change::Callsign(callsign) => {
                let new = (!callsign.is_empty()).then_some(callsign);
                let check = (Identity::Callsign, row.callsign.as_ref(), new.as_ref());
                errors.extend(identity_error(database, row.id, check).await?);
                edited.callsign.clone_from(&new);
                (
                    "repo:callsign",
                    optional(row.callsign.as_deref()),
                    optional(new.as_deref()),
                )
            }
            Change::Slug(slug) => {
                let new = (!slug.is_empty()).then_some(slug);
                let check = (Identity::Slug, row.slug.as_ref(), new.as_ref());
                errors.extend(identity_error(database, row.id, check).await?);
                edited.slug.clone_from(&new);
                (
                    "repo:slug",
                    optional(row.slug.as_deref()),
                    optional(new.as_deref()),
                )
            }
            Change::Description(description) => {
                // Repositories aren't subscribable: mentioned users have
                // no effect. Referenced revisions and commits get mention
                // edges, embedded files are referenced (`RepositoryEdit::run()`).
                let old = row.details.get("description").cloned();
                edited
                    .details
                    .insert("description".to_owned(), json!(description));
                (
                    "repo:description",
                    old.unwrap_or(Value::Null),
                    json!(description),
                )
            }
            Change::Status(status) => {
                if !STATUSES.contains(&status.as_str()) {
                    errors.push(FieldError {
                        kind: "repo:activate",
                        short: "Invalid",
                        message: format!(
                            "Repository status \"{status}\" is not valid. Valid statuses are: \
                             {}.",
                            STATUSES.join(", ")
                        ),
                    });
                }
                // Both statuses are truthy strings.
                if !status.is_empty() && status != "0" {
                    edited
                        .details
                        .insert("newly-initialized".to_owned(), json!(false));
                }
                edited
                    .details
                    .insert("tracking-enabled".to_owned(), json!(status));
                (
                    "repo:activate",
                    json!(is_tracked(&row.details)),
                    json!(status),
                )
            }
            other => plan_detail(row, &mut edited, other)?,
        };
        let planned = Planned::new(PhidType::REPOSITORY, kind, (old, new));
        if !planned.has_effect() {
            edited = unchanged;
        }
        transactions.push(planned);
    }
    Ok((transactions, edited, errors))
}

/// Applies the transactions of `request` (its `objectIdentifier` and
/// `transactions`, as `diffusion.repository.edit` reads them) on an existing
/// repository, with the content source `source`
/// (`phab_db::editor::CONDUIT_SOURCE` or `WEB_SOURCE`), for the web forms
/// which make the same edits.
///
/// # Errors
///
/// [`MethodError::Unsupported`], before anything is written, for what is
/// left to PHP, and PHP's validation errors.
pub async fn apply(request: &ApiRequest<'_>, source: &'static str) -> Result<Value, MethodError> {
    RepositoryEdit::run(request, source, None).await
}

/// [`apply`] for the edit form of `DiffusionRepositoryEditEngine`, whose
/// remarkup control gives the description's transaction its empty
/// `remarkup.control` metadata (`PhabricatorRemarkupEditField`: the form
/// posts `{}`, which decodes to an empty list).
///
/// # Errors
///
/// As [`apply`].
pub async fn apply_form(
    request: &ApiRequest<'_>,
    source: &'static str,
) -> Result<Value, MethodError> {
    RepositoryEdit::run(request, source, Some(&json!([]))).await
}

/// [`apply_form`] with the description's posted remarkup metadata (its
/// `remarkup.control`), whose `attachedFilePHIDs` the editor attaches when
/// the description embeds them.
///
/// # Errors
///
/// As [`apply`].
pub async fn apply_form_with_metadata(
    request: &ApiRequest<'_>,
    source: &'static str,
    control: &Value,
) -> Result<Value, MethodError> {
    RepositoryEdit::run(request, source, Some(control)).await
}

/// The validation errors [`apply_form()`] would raise for the same
/// request, which the edit form shows (`setValidationException()`): what
/// it leaves to PHP is [`MethodError::Unsupported`], as there. Nothing is
/// written.
///
/// # Errors
///
/// As [`apply`].
pub async fn form_errors(request: &ApiRequest<'_>) -> Result<Vec<FieldError>, MethodError> {
    let raw = edit::raw_transactions(request)?;
    let Some(identifier) = edit::identifier(request)? else {
        return Err(unsupported("creating repositories"));
    };
    let found = load(request, identifier).await?;
    require_edit(request, &found, WEB_SOURCE).await?;
    let row = load_row(request, &found).await?;
    let changes = changes(request, &raw)?;
    let (_, _, errors) = plan(request, &row, changes).await?;
    Ok(errors)
}

/// [`form_errors()`] without the request's `name` transaction: the edit
/// form's other validation errors when its name is empty (which the
/// editor leaves to PHP, and the form explains). Nothing is written.
///
/// # Errors
///
/// As [`apply`].
pub async fn form_errors_without_name(
    request: &ApiRequest<'_>,
) -> Result<Vec<FieldError>, MethodError> {
    let raw: Vec<RawTransaction> = edit::raw_transactions(request)?
        .into_iter()
        .filter(|xaction| xaction.kind != "name")
        .collect();
    let Some(identifier) = edit::identifier(request)? else {
        return Err(unsupported("creating repositories"));
    };
    let found = load(request, identifier).await?;
    require_edit(request, &found, WEB_SOURCE).await?;
    let row = load_row(request, &found).await?;
    let changes = changes(request, &raw)?;
    let (_, _, errors) = plan(request, &row, changes).await?;
    Ok(errors)
}

/// The `core:edge` transaction of the description's mentions, after the
/// edit's own.
fn mention_transaction(mentions: &Mentions) -> Planned {
    let mut planned = Planned::new(
        PhidType::REPOSITORY,
        "core:edge",
        (json!([]), json!(mentions.phids())),
    );
    planned
        .metadata
        .insert("edge:type".to_owned(), json!(mentions::EDGE_TYPE));
    planned
}

/// The files the descriptions embed (`core:file`; the description is
/// modular, but its old value is generated after the expansion: none), the
/// metadata's `attachedFilePHIDs` attached when embedded.
async fn plan_files(
    request: &ApiRequest<'_>,
    repository: &str,
    texts: &[&str],
    control: Option<&Value>,
) -> Result<Option<phab_conduit::files::FileEdit>, MethodError> {
    let changes: Vec<RemarkupChange<'_>> = texts
        .iter()
        .map(|new| RemarkupChange { old: None, new })
        .collect();
    let attached: Vec<String> = control
        .and_then(|control| control.get("attachedFilePHIDs"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    phab_conduit::files::plan(request, Some(repository), &changes, &attached).await
}

/// The web form's remarkup metadata, kept on the description's
/// transaction (`remarkup.control`).
fn keep_control(transactions: &mut [Planned], control: Option<&Value>) {
    let Some(control) = control else {
        return;
    };
    for planned in transactions {
        if planned.kind == "repo:description" {
            planned
                .metadata
                .insert("remarkup.control".to_owned(), control.clone());
        }
    }
}

/// `PhabricatorProjectObjectHasProjectEdgeType` and its inverse.
const TAG_EDGE: (i64, i64) = (41, 42);

/// The tags (`projects.*`), last as the form posts them: the projects
/// they remove and add, `None` without them or without effect.
async fn plan_tags(
    request: &ApiRequest<'_>,
    repository: &str,
    raw: &[RawTransaction],
) -> Result<Option<(Vec<String>, Vec<String>)>, MethodError> {
    match raw
        .iter()
        .position(|xaction| xaction.kind.starts_with("projects."))
    {
        None => Ok(None),
        Some(index) if index + 1 == raw.len() => {
            let xaction = &raw[index];
            let current = current_tags(request, repository).await?;
            plan_object_tags(request, (&xaction.kind, &xaction.value), &current).await
        }
        Some(_) => Err(unsupported("tags before other transactions")),
    }
}

/// The `core:edge` transaction of the tags, in the slim format of edges.
fn tag_transaction((removed, added): &(Vec<String>, Vec<String>)) -> Planned {
    let mut planned = Planned::new(
        PhidType::REPOSITORY,
        "core:edge",
        (json!(removed), json!(added)),
    );
    planned
        .metadata
        .insert("edge:type".to_owned(), json!(TAG_EDGE.0));
    planned
}

/// Saves the repository: Lisk saves every column; only these change.
async fn save_row(
    connection: &mut phab_db::sqlx::MySqlConnection,
    database: &Database,
    edited: &Row,
    now: i64,
) -> Result<(), MethodError> {
    phab_db::sqlx::query(&format!(
        "UPDATE {} SET name = ?, callsign = ?, repositorySlug = ?, details = ?, \
         dateModified = ? WHERE id = ?",
        database.table("repository", "repository")
    ))
    .bind(&edited.name)
    .bind(edited.callsign.as_deref())
    .bind(edited.slug.as_deref())
    .bind(php::json_encode(&php::round_trip(&Value::Object(
        edited.details.clone(),
    ))))
    .bind(now)
    .bind(edited.id)
    .execute(&mut *connection)
    .await?;
    Ok(())
}

/// The edges of the tags, with their inverses.
async fn write_tags(
    connection: &mut phab_db::sqlx::MySqlConnection,
    database: &Database,
    repository: &str,
    tags: Option<&(Vec<String>, Vec<String>)>,
    now: i64,
) -> Result<(), MethodError> {
    if let Some((removed, added)) = tags {
        let types = (repository, TAG_EDGE.0, TAG_EDGE.1);
        phab_db::editor::save_edges(connection, database, types, (removed, added), now).await?;
    }
    Ok(())
}

/// The projects the repository is tagged with.
async fn current_tags(request: &ApiRequest<'_>, phid: &str) -> Result<Vec<String>, MethodError> {
    let edges = phab_db::edges::load_edges(
        &request.context.database,
        &[phab_core::Phid::new(phid)],
        &[TAG_EDGE.0],
        None,
    )
    .await?;
    Ok(edges
        .into_iter()
        .map(|edge| edge.dst.as_str().to_owned())
        .collect())
}

/// `diffusion.repository.edit`.
pub struct RepositoryEdit;

impl RepositoryEdit {
    /// The repository the request names, by ID, PHID or monogram, once
    /// writes are allowed.
    async fn identifier(request: &ApiRequest<'_>) -> Result<Identifier, MethodError> {
        let monogram = monogram(request);
        let identifier = match monogram {
            Some(_) => None,
            None => Some(
                edit::identifier(request)?.ok_or_else(|| unsupported("creating repositories"))?,
            ),
        };
        edit::require_writes(request)?;
        Ok(match (identifier, monogram) {
            (Some(identifier), _) => identifier,
            (None, Some(text)) => monogram_identifier(request, text).await?,
            (None, None) => return Err(unsupported("creating repositories")),
        })
    }

    async fn run(
        request: &ApiRequest<'_>,
        source: &'static str,
        control: Option<&Value>,
    ) -> Result<Value, MethodError> {
        let raw = edit::raw_transactions(request)?;
        let identifier = Self::identifier(request).await?;
        let actor = edit::actor(request)?;
        let found = load(request, identifier).await?;
        // `getConduitTransactions()` checks every type, then each value,
        // before the editor checks the edit policy.
        edit::check_types(&raw, &conduit_types(request))?;
        let changes = changes(request, &raw)?;
        require_edit(request, &found, source).await?;
        let row = load_row(request, &found).await?;
        // The remarkup changes are expanded before transactions without
        // effect are dropped: an unchanged description mentions too.
        let descriptions: Vec<String> = changes
            .iter()
            .filter_map(|change| match change {
                Change::Description(text) => Some(text.clone()),
                _ => None,
            })
            .collect();
        let tag_change = plan_tags(request, &row.phid, &raw).await?;
        let (transactions, edited, errors) = plan(request, &row, changes).await?;
        match errors.as_slice() {
            [] => {}
            [error] => return Err(edit::validation_error(std::slice::from_ref(&error.message))),
            _ => return Err(unsupported("several validation errors")),
        }
        let mut transactions: Vec<Planned> = transactions
            .into_iter()
            .filter(Planned::has_effect)
            .collect();
        transactions.extend(tag_change.as_ref().map(tag_transaction));
        let texts: Vec<&str> = descriptions.iter().map(String::as_str).collect();
        let mentions = Mentions::plan(request, (&row.phid, &actor, source), &texts).await?;
        transactions.extend(mentions.as_ref().map(mention_transaction));
        let files = plan_files(request, &row.phid, &texts, control).await?;
        transactions.extend(
            files
                .as_ref()
                .map(|edit| edit.planned(PhidType::REPOSITORY)),
        );
        keep_control(&mut transactions, control);
        // Conduit's editor and the web forms' continue on no effect
        // (`setContinueOnNoEffect()`): they save the repository, apply the
        // final effects and queue the publish task anyway.

        let database = &request.context.database;
        let mut publication =
            Publication::new(database, actor, row.phid.clone(), transactions).await?;
        publication.content_source = source;
        let now = request.now;
        let mut transaction = database.pool().begin().await?;
        save_row(&mut transaction, database, &edited, now).await?;
        let table = database.table("repository", "repository_transaction");
        publication
            .write_transactions(&mut transaction, &table, now)
            .await?;
        write_tags(
            &mut transaction,
            database,
            &row.phid,
            tag_change.as_ref(),
            now,
        )
        .await?;
        if let Some(mentions) = &mentions {
            mentions
                .write_edges(request, &row.phid, &mut transaction)
                .await?;
        }
        if let Some(files) = &files {
            let by = (row.phid.as_str(), publication.actor.as_str());
            files.write(&mut transaction, database, by, now).await?;
        }
        transaction.commit().await?;
        // applyFinalEffects(), in PHP's transaction too; then the inverse
        // edits of the mentions, the publish task and the sub-editors'.
        write_status_message(
            database,
            row.id,
            (STATUS_NEEDS_UPDATE, None),
            &json!([]),
            now,
        )
        .await?;
        let mut connection = database.pool().acquire().await?;
        if let Some(mentions) = &mentions {
            let origin = Origin {
                object: &row.phid,
                actor: &publication.actor,
                content_source: source,
                group_id: &publication.group_id,
            };
            mentions
                .write_inverse_edits(request, origin, &mut connection)
                .await?;
        }
        publication.schedule(&mut connection, database, now).await?;
        if let Some(mentions) = &mentions {
            mentions.queue_publishing(request, &mut connection).await?;
        }
        Ok(publication.response(row.id))
    }
}

impl Method for RepositoryEdit {
    fn name(&self) -> &'static str {
        "diffusion.repository.edit"
    }

    fn params(&self) -> &'static [&'static str] {
        &["transactions", "objectIdentifier"]
    }

    fn application(&self) -> Option<Application> {
        Some(crate::APPLICATION)
    }

    fn execute<'a>(&'a self, request: &'a ApiRequest<'a>) -> MethodFuture<'a> {
        Box::pin(Self::run(request, CONDUIT_SOURCE, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_callsigns_like_php() {
        assert_eq!(callsign_error("MOZ"), None);
        assert!(callsign_error("Moz").is_some_and(|error| error.contains("UPPERCASE")));
        assert!(callsign_error(&"A".repeat(33)).is_some_and(|error| error.contains("32 bytes")));
    }

    #[test]
    fn checks_short_names_like_php() {
        assert_eq!(slug_error("mozilla-central"), None);
        assert_eq!(slug_error("a.b_c"), None);
        for (slug, rule) in [
            ("a b", "may only contain"),
            ("-a", "must begin"),
            ("a-", "must end"),
            ("a--b", "multiple consecutive"),
            ("ABC", "only uppercase"),
            ("123", "only numbers"),
            ("a.gitx", ".git"),
        ] {
            assert!(
                slug_error(slug).is_some_and(|error| error.contains(rule)),
                "{slug}"
            );
        }
    }

    #[test]
    fn reads_time_limits_like_php() {
        assert_eq!(copy_time_limit("").ok(), Some(Value::Null));
        assert_eq!(copy_time_limit("0").ok(), Some(Value::Null));
        assert_eq!(copy_time_limit("007").ok(), Some(json!(7)));
        assert_eq!(copy_time_limit("900").ok(), Some(json!(900)));
        for value in ["abc", "12abc", " 12", "-5", "1e3", "9999999999999999999"] {
            assert!(copy_time_limit(value).is_err(), "{value}");
        }
    }

    #[test]
    fn knows_integer_keys_and_plain_uris() {
        for key in ["0", "12", "-3"] {
            assert!(is_integer_key(key), "{key}");
        }
        for key in [
            "012",
            "-0",
            "a1",
            "",
            "master",
            "1.5",
            "9223372036854775808",
        ] {
            assert!(!is_integer_key(key), "{key}");
        }
        assert!(is_plain_remote_uri("https://stage.example.com/parity.git"));
        assert!(is_plain_remote_uri("git://host:9418/a"));
        assert!(!is_plain_remote_uri("file:///tmp/x"));
        assert!(is_plain_remote_uri("ssh://host/x"));
        assert!(is_plain_remote_uri(
            "ssh://git@stage.example.com/parity.git"
        ));
        assert!(is_plain_remote_uri("https://user@host/x"));
        assert!(!is_plain_remote_uri("ssh://git@host:/x"));
        assert!(!is_plain_remote_uri("ssh://@host/x"));
        assert!(!is_plain_remote_uri("ssh://a:b@host/x"));
        assert!(!is_plain_remote_uri("ssh://a@b@host/x"));
        assert!(!is_plain_remote_uri("https://host:/x"));
        assert!(!is_plain_remote_uri(" https://host/x"));
        assert!(encoding_is_known("utf-8"));
        assert!(encoding_is_known("iso-8859-1"));
        assert!(!encoding_is_known("nonsense"));
    }

    #[test]
    fn reads_tracking_like_php() {
        let details = |value: Value| {
            let mut map = Map::new();
            map.insert("tracking-enabled".to_owned(), value);
            map
        };
        assert!(is_tracked(&details(json!("active"))));
        assert!(!is_tracked(&details(json!("inactive"))));
        assert!(is_tracked(&details(json!(true))));
        assert!(!is_tracked(&details(json!(false))));
        assert!(!is_tracked(&Map::new()));
    }
}
