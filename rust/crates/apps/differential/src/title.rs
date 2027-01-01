//! Feed titles of Differential transactions: `getTitleForFeed()` of
//! `DifferentialTransaction`, its modular transaction types, the core types
//! of `PhabricatorApplicationTransaction` and the custom fields Mozilla
//! adds, with the English plurals of `PhabricatorUSEnglishTranslation`.
//!
//! A title is a list of [`Part`]s: text, and handles which the caller
//! resolves under the viewer's policy and renders as links or text. Titles
//! which depend on something not ported come back as [`Unsupported`].

use phab_core::Phid;
use phab_db::edges;
use serde_json::Value;

use crate::storage::Transaction;

/// A piece of a title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    /// Plain text.
    Text(String),
    /// Text of the format itself, which `pht()` leaves as it is when an
    /// argument is HTML (it escapes only the arguments): `"` around a
    /// value, which an escaped [`Part::Text`] would write as `&quot;`.
    Literal(String),
    /// `renderHandleLink()`: an object, user or project.
    Handle(Phid),
    /// `renderHandleList()`: handles separated by commas.
    HandleList(Vec<Phid>),
    /// `renderValue()` of a modular type: a quoted value in text.
    Value(String),
    /// `renderValue()` of `renderOldPolicy()` or `renderNewPolicy()`: a
    /// policy (`public`, `users`, a user, project or custom policy PHID).
    /// A custom policy links to `/transactions/<mode>/<transaction>/`.
    Policy {
        /// The policy identifier.
        policy: String,
        /// The transaction setting it.
        transaction: Phid,
        /// `old` or `new`.
        mode: &'static str,
    },
    /// `renderValue()` of an application's capability label
    /// (`getCapabilityLabel()`): the capability key, which the caller
    /// names.
    Capability(String),
}

/// A title, as `pht()` builds it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Title(pub Vec<Part>);

impl Title {
    /// Every handle the title shows (`getRequiredHandlePHIDs()`).
    pub fn handles(&self) -> Vec<Phid> {
        let mut phids = Vec::new();
        for part in &self.0 {
            match part {
                Part::Handle(phid) => phids.push(phid.clone()),
                Part::HandleList(list) => phids.extend(list.iter().cloned()),
                // `renderPolicy()` names a user or project policy by its
                // handle; a custom policy is "Custom Policy".
                Part::Policy { policy, .. }
                    if policy.starts_with("PHID-") && !policy.starts_with("PHID-PLCY-") =>
                {
                    phids.push(Phid::new(policy.as_str()));
                }
                Part::Text(_)
                | Part::Literal(_)
                | Part::Value(_)
                | Part::Policy { .. }
                | Part::Capability(_) => {}
            }
        }
        phids
    }

    /// The title as text, naming handles with `name`: what PHP renders with
    /// `TARGET_TEXT`.
    pub fn to_text(&self, name: impl Fn(&Phid) -> String) -> String {
        let mut text = String::new();
        for part in &self.0 {
            match part {
                Part::Text(piece) | Part::Literal(piece) => text.push_str(piece),
                Part::Handle(phid) => text.push_str(&name(phid)),
                Part::HandleList(list) => {
                    text.push_str(&list.iter().map(&name).collect::<Vec<_>>().join(", "));
                }
                Part::Value(value) | Part::Capability(value) => {
                    text.push('"');
                    text.push_str(value);
                    text.push('"');
                }
                Part::Policy { policy, .. } => {
                    text.push('"');
                    if policy.starts_with("PHID-PLCY-") {
                        text.push_str("Custom Policy");
                    } else if policy.starts_with("PHID-") {
                        text.push_str(&name(&Phid::new(policy.as_str())));
                    } else {
                        text.push_str(policy);
                    }
                    text.push('"');
                }
            }
        }
        text
    }
}

/// A title PHP renders with code that is not ported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unsupported(pub &'static str);

/// What `%s` stands for in a format.
enum Argument {
    Part(Part),
    /// `phutil_count()` or `PhutilNumber`: rendered as the number.
    Count(usize),
    /// Several parts in one argument: `renderValueList()`.
    Parts(Vec<Part>),
}

/// `pht($format, ...)`: `%s` and positional `%N$s` arguments.
fn pht(format: &str, arguments: &[Argument]) -> Title {
    let mut parts = Vec::new();
    let mut text = String::new();
    let mut next = 0;
    let mut rest = format;
    while let Some(at) = rest.find('%') {
        text.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        let index = if digits > 0 && rest[digits..].starts_with("$s") {
            let index: usize = rest[..digits].parse().expect("digits");
            rest = &rest[digits + 2..];
            index - 1
        } else if let Some(after) = rest.strip_prefix('s') {
            rest = after;
            next += 1;
            next - 1
        } else {
            text.push('%');
            continue;
        };
        match &arguments[index] {
            Argument::Count(count) => text.push_str(&count.to_string()),
            Argument::Part(Part::Text(piece)) => text.push_str(piece),
            Argument::Parts(list) => {
                for part in list {
                    if let Part::Text(piece) = part {
                        text.push_str(piece);
                        continue;
                    }
                    if !text.is_empty() {
                        parts.push(Part::Text(std::mem::take(&mut text)));
                    }
                    parts.push(part.clone());
                }
            }
            Argument::Part(part) => {
                if !text.is_empty() {
                    parts.push(Part::Text(std::mem::take(&mut text)));
                }
                parts.push(part.clone());
            }
        }
    }
    text.push_str(rest);
    if !text.is_empty() {
        parts.push(Part::Text(text));
    }
    Title(parts)
}

/// Picks the singular or plural form for `count`, as the English
/// translation does.
fn plural<'a>(count: usize, singular: &'a str, plural: &'a str) -> &'a str {
    if count == 1 { singular } else { plural }
}

fn handle(phid: &Phid) -> Argument {
    Argument::Part(Part::Handle(phid.clone()))
}

fn handle_list(phids: Vec<Phid>) -> Argument {
    Argument::Part(Part::HandleList(phids))
}

fn text(value: &str) -> Argument {
    Argument::Part(Part::Text(value.to_owned()))
}

/// A PHID value of a transaction, which PHP renders as a handle.
fn phid_value(value: &Value) -> Option<Phid> {
    value
        .as_str()
        .filter(|phid| !phid.is_empty())
        .map(Phid::new)
}

/// The keys of a dictionary value, in order (`array_keys()`).
fn keys(value: &Value) -> Result<Vec<String>, Unsupported> {
    match value {
        Value::Object(entries) => Ok(entries.keys().cloned().collect()),
        Value::Array(items) if items.is_empty() => Ok(Vec::new()),
        Value::Null => Ok(Vec::new()),
        _ => Err(Unsupported("reviewer values are not dictionaries")),
    }
}

/// `PhabricatorEdgeChangeRecord`: the destinations added and removed,
/// from values which are lists of PHIDs or, in older transactions, maps of
/// edge dictionaries.
fn edge_changes(transaction: &Transaction) -> Result<(Vec<Phid>, Vec<Phid>), Unsupported> {
    // `getPHIDsFromTransactionValue()`, with `array_fuse()`.
    let destinations = |value: &Value| -> Result<Vec<String>, Unsupported> {
        if !phab_core::php::is_truthy(value) {
            return Ok(Vec::new());
        }
        let items: Vec<&Value> = match value {
            Value::Object(entries) => entries.values().collect(),
            Value::Array(items) => items.iter().collect(),
            _ => return Err(Unsupported("edge values are not lists")),
        };
        let is_map = items
            .first()
            .is_some_and(|head| head.is_object() || head.is_array());
        let mut phids: Vec<String> = Vec::new();
        for item in items {
            let phid = if is_map { item.get("dst") } else { Some(item) };
            let phid = phid
                .and_then(Value::as_str)
                .ok_or(Unsupported("edge values are not PHIDs"))?;
            if !phids.iter().any(|seen| seen == phid) {
                phids.push(phid.to_owned());
            }
        }
        Ok(phids)
    };
    let old = destinations(&transaction.old_value)?;
    let new = destinations(&transaction.new_value)?;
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
    Ok((added, removed))
}

/// The edge type of a `core:edge` transaction: PHP reads
/// `head($this->getMetadata('edge:type'))`, and Lisk's getter ignores its
/// argument, so this is the first metadata value. Only a first key
/// `edge:type` holding a number (or digits) is read; anything else is
/// `None`, which titles leave to PHP.
fn edge_type(transaction: &Transaction) -> Option<i64> {
    let Value::Object(metadata) = &transaction.metadata else {
        return None;
    };
    let (key, value) = metadata.iter().next()?;
    if key != "edge:type" {
        return None;
    }
    match value {
        Value::Number(number) => number.as_i64(),
        Value::String(text) if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) => {
            text.parse().ok()
        }
        _ => None,
    }
}

fn truthy(value: Option<&Value>) -> bool {
    value.is_some_and(phab_core::php::is_truthy)
}

/// `DifferentialRevisionStatus` keys whose status transaction has a title.
fn status_title(status: &str) -> Option<&'static str> {
    match status {
        "accepted" => Some("%s is now accepted and ready to land."),
        "needs-revision" => Some("%s now requires changes to proceed."),
        "needs-review" => Some("%s now requires review to proceed."),
        _ => None,
    }
}

/// `getTitleForFeed()` of a Differential transaction. `Ok(None)` where
/// PHP's title is `null`.
pub fn feed_title(transaction: &Transaction) -> Result<Option<Title>, Unsupported> {
    let author = handle(&transaction.author_phid);
    let object = handle(&transaction.object_phid);
    let new = &transaction.new_value;
    let old = &transaction.old_value;
    let simple = |format: &str| {
        Ok(Some(pht(
            format,
            &[
                handle(&transaction.author_phid),
                handle(&transaction.object_phid),
            ],
        )))
    };

    match transaction.transaction_type.as_str() {
        // DifferentialTransaction's own types.
        "differential:inline" => simple("%s added inline comments to %s."),
        "differential:action" => legacy_action(transaction),
        "differential:update" => simple("%s updated the diff for %s."),

        // Modular transaction types.
        "differential.revision.abandon" => simple("%s abandoned %s."),
        "differential.revision.accept" => simple("%s accepted %s."),
        "differential.revision.close" => simple("%s closed %s."),
        "differential.revision.commandeer" => simple("%s commandeered %s."),
        "differential.revision.plan" => simple("%s planned changes to %s."),
        "differential.revision.reclaim" => simple("%s reclaimed %s."),
        "differential.revision.reject" => simple("%s requested changes to %s."),
        "differential.revision.reopen" => simple("%s reopened %s."),
        "differential.revision.resign" => simple("%s resigned from %s."),
        "differential.revision.summary" => simple("%s updated the summary of %s."),
        "differential.revision.testplan" => simple("%s updated the test plan for %s."),
        "differential.revision.request" => {
            let source = transaction
                .metadata_value("promotion.source")
                .and_then(Value::as_str);
            if matches!(source, Some("harbormaster" | "viewer" | "author")) {
                simple("%s published %s for review.")
            } else {
                simple("%s requested review of %s.")
            }
        }
        "draft" => {
            if phab_core::php::is_truthy(new) {
                simple("%s held %s as a draft.")
            } else {
                simple("%s set %s to automatically submit once builds complete.")
            }
        }
        "differential.revision.title" => Ok(Some(pht(
            "%s retitled %s from %s to %s.",
            &[
                author,
                object,
                Argument::Part(Part::Value(phab_core::php::string_cast(old).into_owned())),
                Argument::Part(Part::Value(phab_core::php::string_cast(new).into_owned())),
            ],
        ))),
        "differential.revision.author" => Ok(Some(author_title(transaction))),
        "differential.revision.repository" => Ok(Some(repository_title(transaction))),
        "differential.revision.status" => Ok(new
            .as_str()
            .and_then(status_title)
            .map(|format| pht(format, &[object]))),
        "differential.revision.reviewers" => reviewers_title(transaction).map(Some),
        // Mozilla's AI change (Bug 2091563).
        "mozilla.ai-change.request" => Ok(Some(pht(
            "%s requested approval of an %s in %s.",
            &[
                author,
                text(crate::ai_change::kind_name(new.get("kind"))),
                object,
            ],
        ))),
        "mozilla.ai-change.approve" => simple("%s approved the AI change in %s."),
        "harbormaster:buildable" => buildable_title(
            transaction,
            "%s completed remote builds in %s for %s.",
            "%s failed remote builds in %s for %s!",
        ),

        _ => core_title(transaction),
    }
}

/// `getTitleForFeed()` of the `harbormaster:buildable` transactions of
/// revisions and commits, which name the buildable: `passed` and `failed`
/// statuses take these formats.
fn buildable_title(
    transaction: &Transaction,
    passed: &str,
    failed: &str,
) -> Result<Option<Title>, Unsupported> {
    let format = match transaction.new_value.as_str() {
        Some("passed") => passed,
        Some("failed") => failed,
        // PHP falls back to the timeline title, which isn't ported.
        _ => return Err(Unsupported("title of this buildable status is not ported")),
    };
    let buildable = transaction
        .metadata_value("harbormaster:buildablePHID")
        .and_then(phid_value)
        .ok_or(Unsupported("buildable transaction without a buildable"))?;
    Ok(Some(pht(
        format,
        &[
            handle(&transaction.author_phid),
            handle(&buildable),
            handle(&transaction.object_phid),
        ],
    )))
}

/// `PhabricatorAuditTransaction::getTitleForFeed()`: the feed titles of
/// commit transactions, with those of its modular types
/// (`DiffusionCommitTransactionType`) and the core types commits share.
/// `Ok(None)` where PHP's title is `null`.
pub fn audit_feed_title(transaction: &Transaction) -> Result<Option<Title>, Unsupported> {
    let simple = |format: &str| {
        Ok(Some(pht(
            format,
            &[
                handle(&transaction.author_phid),
                handle(&transaction.object_phid),
            ],
        )))
    };
    let new = &transaction.new_value;
    match transaction.transaction_type.as_str() {
        "audit:commit" => commit_title(transaction).map(Some),
        "audit:inline" => simple("%s added inline comments to %s."),
        "audit:action" => match new.as_str() {
            Some("accept") => simple("%s accepted %s."),
            Some("concern") => simple("%s raised a concern with %s."),
            Some("resign") => simple("%s resigned from auditing %s."),
            Some("close") => simple("%s closed the audit of %s."),
            _ => Err(Unsupported("title of this audit action is not ported")),
        },
        "diffusion.commit.accept" => simple("%s accepted %s."),
        "diffusion.commit.concern" => simple("%s raised a concern with %s."),
        "diffusion.commit.resign" => simple("%s resigned from %s."),
        "diffusion.commit.verify" => simple("%s requested verification of %s."),
        "diffusion.commit.auditors" => auditors_title(transaction).map(Some),
        "diffusion.commit.state" => {
            let format = match new.as_str() {
                Some("none") => "%s no longer requires audit.",
                Some("needs-audit") => "%s now requires audit.",
                Some("concern-raised") => "%s now has outstanding concerns.",
                Some("needs-verification") => "%s now requires verification by auditors.",
                Some("audited") => "All concerns with %s have now been addressed.",
                _ => return Err(Unsupported("title of this audit status is not ported")),
            };
            Ok(Some(pht(format, &[handle(&transaction.object_phid)])))
        }
        "harbormaster:buildable" => buildable_title(
            transaction,
            "%s completed building %s for %s.",
            "%s failed to build %s for %s!",
        ),
        "core:create" | "core:comment" | "core:view-policy" | "core:edit-policy"
        | "core:subscribers" | "core:edge" | "core:mfa" => core_title(transaction),
        // Commits have custom fields of their own.
        _ => Err(Unsupported(
            "feed title of this commit transaction type is not ported",
        )),
    }
}

/// `DiffusionCommitAuditorsTransaction::getTitleForFeed()`: the auditors
/// removed and added (`array_diff_key()` of the status maps, in their
/// order). Its formats aren't in `PhabricatorUSEnglishTranslation`, so
/// `pht()` writes them as they are, counts included. Values which aren't
/// maps (PHP's `TypeError`) and edits without a change are PHP's.
fn auditors_title(transaction: &Transaction) -> Result<Title, Unsupported> {
    let map_keys = |value: &Value| match value {
        Value::Object(entries) => Ok(entries.keys().cloned().collect::<Vec<_>>()),
        Value::Array(items) if items.is_empty() => Ok(Vec::new()),
        _ => Err(Unsupported("auditor values are not maps")),
    };
    let old = map_keys(&transaction.old_value)?;
    let new = map_keys(&transaction.new_value)?;
    let only_in = |these: &[String], those: &[String]| -> Vec<Phid> {
        these
            .iter()
            .filter(|phid| !those.contains(phid))
            .map(Phid::new)
            .collect()
    };
    let removed = only_in(&old, &new);
    let added = only_in(&new, &old);
    let (author, object) = (
        handle(&transaction.author_phid),
        handle(&transaction.object_phid),
    );
    Ok(match (removed.is_empty(), added.is_empty()) {
        (false, false) => pht(
            "%s edited %s auditor(s) for %s, removed %s: %s; added %s: %s.",
            &[
                author,
                Argument::Count(removed.len() + added.len()),
                object,
                Argument::Count(removed.len()),
                handle_list(removed),
                Argument::Count(added.len()),
                handle_list(added),
            ],
        ),
        (_, false) => pht(
            "%s added %s auditor(s) for %s: %s.",
            &[
                author,
                Argument::Count(added.len()),
                object,
                handle_list(added),
            ],
        ),
        (false, true) => pht(
            "%s removed %s auditor(s) for %s: %s.",
            &[
                author,
                Argument::Count(removed.len()),
                object,
                handle_list(removed),
            ],
        ),
        (true, true) => return Err(Unsupported("an auditor edit without a change")),
    })
}

/// `getTitleForFeed()` of a `PhabricatorApplicationApplicationTransaction`:
/// `PhabricatorApplicationPolicyChangeTransaction`, the only type
/// applications have. `Ok(None)` where PHP's title is `null`.
pub fn application_feed_title(transaction: &Transaction) -> Result<Option<Title>, Unsupported> {
    if transaction.transaction_type != "application.policy" {
        return Err(Unsupported(
            "feed title of this application transaction type is not ported",
        ));
    }
    let capability = transaction
        .metadata_value("capability.name")
        .and_then(Value::as_str)
        .ok_or(Unsupported("policy change without a capability"))?;
    let policy = |value: &Value, mode: &'static str| {
        value
            .as_str()
            .map(|policy| {
                Argument::Part(Part::Policy {
                    policy: policy.to_owned(),
                    transaction: transaction.phid.clone(),
                    mode,
                })
            })
            .ok_or(Unsupported("policy value is not a string"))
    };
    Ok(Some(pht(
        "%s changed the %s policy for application %s from %s to %s.",
        &[
            handle(&transaction.author_phid),
            Argument::Part(Part::Capability(capability.to_owned())),
            handle(&transaction.object_phid),
            policy(&transaction.old_value, "old")?,
            policy(&transaction.new_value, "new")?,
        ],
    )))
}

/// `getTitleForFeed()` of a `PhabricatorProjectTransaction`: its modular
/// types (`PhabricatorProjectTransactionType`) and the core types projects
/// share. `Ok(None)` where PHP's title is `null`.
pub fn project_feed_title(transaction: &Transaction) -> Result<Option<Title>, Unsupported> {
    let author = handle(&transaction.author_phid);
    let object = handle(&transaction.object_phid);
    match transaction.transaction_type.as_str() {
        "project:name" => Ok(Some(if transaction.old_value.is_null() {
            pht("%s created %s.", &[author, object])
        } else {
            pht(
                "%s renamed %s from %s to %s.",
                &[
                    author,
                    object,
                    Argument::Part(Part::Value(
                        phab_core::php::string_cast(&transaction.old_value).into_owned(),
                    )),
                    Argument::Part(Part::Value(
                        phab_core::php::string_cast(&transaction.new_value).into_owned(),
                    )),
                ],
            )
        })),
        // `PhabricatorProjectStatusTransaction`: `$old == 0`, PHP's loose
        // comparison of the stored status (`"0"`, `0`, `null`...).
        "project:status" => Ok(Some(if loosely_zero(&transaction.old_value)? {
            pht("%s archived %s.", &[author, object])
        } else {
            pht("%s activated %s.", &[author, object])
        })),
        // `PhabricatorProjectLockTransaction`: `if ($new)`.
        "project:locked" => Ok(Some(if truthy(Some(&transaction.new_value)) {
            pht("%s locked %s membership.", &[author, object])
        } else {
            pht("%s unlocked %s membership.", &[author, object])
        })),
        "project:slugs" => slugs_feed_title(transaction, author, object),
        // `PhabricatorProjectImageTransaction`: the files as handles.
        "project:image" => {
            let file = |value: &Value| match value {
                Value::Null => Ok(None),
                Value::String(phid) if phid.is_empty() => Ok(None),
                Value::String(phid) if phid.starts_with("PHID-FILE-") => {
                    Ok(Some(handle(&Phid::new(phid.as_str()))))
                }
                _ => Err(Unsupported("a project image which isn't a file")),
            };
            Ok(Some(
                match (file(&transaction.old_value)?, file(&transaction.new_value)?) {
                    (None, Some(new)) => {
                        pht("%s set the image for %s to %s.", &[author, object, new])
                    }
                    (None, None) => {
                        return Err(Unsupported("a project image set to nothing"));
                    }
                    (Some(_), None) => pht("%s removed the image for %s.", &[author, object]),
                    (Some(old), Some(new)) => pht(
                        "%s updated the image for %s from %s to %s.",
                        &[author, object, old, new],
                    ),
                },
            ))
        }
        // `PhabricatorProjectColorTransaction`: `getShadeName()` of a
        // string; anything else is PHP's.
        "project:color" => {
            let shade = transaction
                .new_value
                .as_str()
                .ok_or(Unsupported("a project color which isn't a string"))?;
            Ok(Some(pht(
                "%s set the color for %s to %s.",
                &[
                    author,
                    object,
                    Argument::Part(Part::Value(shade_name(shade).to_owned())),
                ],
            )))
        }
        "core:create" | "core:view-policy" | "core:edit-policy" | "core:join-policy"
        | "core:subscribers" | "core:edge" | "core:mfa" => core_title(transaction),
        // The description field's `getApplicationTransactionTitleForFeed()`
        // (`PhabricatorStandardCustomFieldRemarkup`).
        "core:customfield"
            if transaction
                .metadata_value("customfield:key")
                .and_then(Value::as_str)
                == Some(crate::feed::PROJECT_DESCRIPTION) =>
        {
            Ok(Some(pht(
                "%s edited %s on %s.",
                &[author, text("Description"), object],
            )))
        }
        // Icons, colors and slugs read configuration.
        _ => Err(Unsupported(
            "feed title of this project transaction type is not ported",
        )),
    }
}

/// `PHUITagView::getShadeName()`: the shade's name, or the key itself.
pub fn shade_name(shade: &str) -> &str {
    match shade {
        "red" => "Red",
        "orange" => "Orange",
        "yellow" => "Yellow",
        "blue" => "Blue",
        "indigo" => "Indigo",
        "violet" => "Violet",
        "green" => "Green",
        "grey" => "Grey",
        "pink" => "Pink",
        "checkered" => "Checkered",
        "disabled" => "Disabled",
        other => other,
    }
}

/// [`project_feed_title()`], with the title of icons
/// (`PhabricatorProjectIconTransaction::getTitleForFeed()`): "%s set the
/// icon for %s to %s.", `label` giving `getIconLabel()` of the new value,
/// which reads `projects.icons` (the caller's configuration). A value which
/// isn't a string is PHP's.
pub fn project_feed_title_with_icons(
    transaction: &Transaction,
    label: impl FnOnce(&str) -> String,
) -> Result<Option<Title>, Unsupported> {
    if transaction.transaction_type != "project:icon" {
        return project_feed_title(transaction);
    }
    let key = transaction
        .new_value
        .as_str()
        .ok_or(Unsupported("a project icon which isn't a string"))?;
    Ok(Some(pht(
        "%s set the icon for %s to %s.",
        &[
            handle(&transaction.author_phid),
            handle(&transaction.object_phid),
            Argument::Part(Part::Value(label(key))),
        ],
    )))
}

/// `$value == 0` in PHP 8, for the values a project's status takes.
fn loosely_zero(value: &Value) -> Result<bool, Unsupported> {
    match value {
        Value::Null => Ok(true),
        Value::Bool(flag) => Ok(!flag),
        Value::Number(number) => Ok(number.as_f64() == Some(0.0)),
        // A numeric string compares as a number; "0" and "100" are what
        // projects store.
        Value::String(text)
            if text.bytes().all(|byte| byte.is_ascii_digit()) && !text.is_empty() =>
        {
            Ok(text.bytes().all(|byte| byte == b'0'))
        }
        _ => Err(Unsupported("an unusual project status")),
    }
}

/// `PhabricatorProjectSlugsTransaction::getTitleForFeed()`: the hashtags
/// added and removed (`array_diff()`, in the list's order), as
/// `PhabricatorUSEnglishTranslation` words them.
fn slugs_feed_title(
    transaction: &Transaction,
    author: Argument,
    object: Argument,
) -> Result<Option<Title>, Unsupported> {
    let strings = |value: &Value| -> Result<Vec<String>, Unsupported> {
        let items: Vec<&Value> = match value {
            Value::Array(items) => items.iter().collect(),
            Value::Object(entries) => entries.values().collect(),
            _ => return Err(Unsupported("hashtags which aren't a list")),
        };
        items
            .into_iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .ok_or(Unsupported("hashtags which aren't strings"))
            })
            .collect()
    };
    let (old, new) = (
        strings(&transaction.old_value)?,
        strings(&transaction.new_value)?,
    );
    let added: Vec<&String> = new.iter().filter(|slug| !old.contains(slug)).collect();
    let removed: Vec<&String> = old.iter().filter(|slug| !new.contains(slug)).collect();
    // `renderValueList(renderHashtags(...))`.
    let list = |slugs: &[&String]| {
        let mut parts = Vec::new();
        for (index, slug) in slugs.iter().enumerate() {
            if index > 0 {
                parts.push(Part::Text(", ".to_owned()));
            }
            parts.push(Part::Value(format!("#{slug}")));
        }
        Argument::Parts(parts)
    };
    Ok(match (added.is_empty(), removed.is_empty()) {
        (false, false) => Some(pht(
            "%s changed hashtags for %s, added %s; removed %s.",
            &[author, object, list(&added), list(&removed)],
        )),
        (false, true) => Some(pht(
            plural(
                added.len(),
                "%s added a hashtag to %s: %s.",
                "%s added hashtags to %s: %s.",
            ),
            &[author, object, list(&added)],
        )),
        (true, false) => Some(pht(
            plural(
                removed.len(),
                "%s removed a hashtag from %s: %s.",
                "%s removed hashtags from %s: %s.",
            ),
            &[author, object, list(&removed)],
        )),
        (true, true) => None,
    })
}

/// `getTitleForFeed()` of a `PhabricatorUserTransaction`: the modular types
/// which show in feed (`PhabricatorUserUsernameTransaction`,
/// `PhabricatorUserEmpowerTransaction`); approvals, disabling and test
/// notifications are hidden from feed (`shouldHideForFeed()`); the
/// profile's custom fields (real name, title, icon, blurb) keep
/// `PhabricatorCustomField`'s "updated" title.
pub fn user_feed_title(transaction: &Transaction) -> Result<Option<Title>, Unsupported> {
    let author = handle(&transaction.author_phid);
    let object = handle(&transaction.object_phid);
    // Usernames: `renderValue()` of anything else is PHP's.
    let value = |value: &Value| {
        value
            .as_str()
            .map(|name| Argument::Part(Part::Value(name.to_owned())))
            .ok_or(Unsupported("a username which isn't a string"))
    };
    match transaction.transaction_type.as_str() {
        "user.rename" => Ok(Some(pht(
            "%s renamed %s from %s to %s.",
            &[
                author,
                object,
                value(&transaction.old_value)?,
                value(&transaction.new_value)?,
            ],
        ))),
        // `if ($new)`: a boolean, as `generateNewValue()` casts it.
        "user.admin" if truthy(Some(&transaction.new_value)) => Ok(Some(pht(
            "%s empowered %s as an administrator.",
            &[author, object],
        ))),
        "user.admin" => Ok(Some(pht("%s defrocked %s.", &[author, object]))),
        "core:customfield"
            if transaction
                .metadata_value("customfield:key")
                .and_then(Value::as_str)
                .is_some_and(|key| crate::feed::USER_PROFILE_FIELDS.contains(&key)) =>
        {
            Ok(Some(pht("%s updated %s.", &[author, object])))
        }
        _ => Err(Unsupported(
            "feed title of this user transaction type is not ported",
        )),
    }
}

/// `getTitleForFeed()` of a `PhabricatorFileTransaction`: its modular types
/// (`PhabricatorFileNameTransaction`, `PhabricatorFileAltTextTransaction`,
/// `PhabricatorFileDeleteTransaction`) and the core types the file edit
/// form and the comment form write.
pub fn file_feed_title(transaction: &Transaction) -> Result<Option<Title>, Unsupported> {
    let author = handle(&transaction.author_phid);
    let object = handle(&transaction.object_phid);
    // `renderValue()` of a string; anything else is PHP's.
    let value = |value: &Value| {
        value
            .as_str()
            .map(|text| Argument::Part(Part::Value(text.to_owned())))
            .ok_or(Unsupported("a file value which isn't a string"))
    };
    // `phutil_nonempty_string()`, which throws on anything but a string
    // or null.
    let nonempty = |value: &Value| match value {
        Value::Null => Ok(false),
        Value::String(text) => Ok(!text.is_empty()),
        _ => Err(Unsupported("a file value which isn't a string")),
    };
    let (old, new) = (&transaction.old_value, &transaction.new_value);
    match transaction.transaction_type.as_str() {
        "file:name" => {
            let quote = || Argument::Part(Part::Literal("\"".to_owned()));
            Ok(Some(pht(
                "%s updated the name of %s from %s%s%s to %s%s%s.",
                &[
                    author,
                    object,
                    quote(),
                    value(old)?,
                    quote(),
                    quote(),
                    value(new)?,
                    quote(),
                ],
            )))
        }
        "file:alt" => Ok(Some(if !nonempty(old)? {
            nonempty(new)?;
            pht(
                "%s set the alternate text for %s to %s.",
                &[
                    author,
                    object,
                    Argument::Part(Part::Value(phab_core::php::string_cast(new).into_owned())),
                ],
            )
        } else if !nonempty(new)? {
            pht(
                "%s removed the alternate text for %s (was %s).",
                &[author, object, value(old)?],
            )
        } else {
            pht(
                "%s changed the alternate text for %s from %s to %s.",
                &[author, object, value(old)?, value(new)?],
            )
        })),
        "file:delete" => Ok(Some(pht("%s deleted %s.", &[author, object]))),
        "core:view-policy" | "core:subscribers" | "core:comment" | "core:mfa" => {
            core_title(transaction)
        }
        _ => Err(Unsupported(
            "feed title of this file transaction type is not ported",
        )),
    }
}

/// `getTitleForFeed()` of the primary transaction of a story about
/// `object`, by the object's transaction class; `Ok(None)` where PHP's
/// title is `null`.
pub fn object_feed_title(
    object: &Phid,
    transaction: &Transaction,
) -> Result<Option<Title>, Unsupported> {
    match object.phid_type() {
        phab_core::PhidType::REVISION => feed_title(transaction),
        phab_core::PhidType::COMMIT => audit_feed_title(transaction),
        phab_core::PhidType::PROJECT => project_feed_title(transaction),
        phab_core::PhidType::APPLICATION => application_feed_title(transaction),
        phab_core::PhidType::USER => user_feed_title(transaction),
        phab_core::PhidType::FILE => file_feed_title(transaction),
        _ => Err(Unsupported(
            "feed titles of this object type are not ported",
        )),
    }
}

/// The `audit:commit` title: who committed the commit, and who wrote it
/// when someone else committed it. Names without a user are text.
fn commit_title(transaction: &Transaction) -> Result<Title, Unsupported> {
    let new = &transaction.new_value;
    if !new.is_object() {
        return Err(Unsupported("commit transaction without commit data"));
    }
    let set = |key: &str| new.get(key).filter(|value| truthy(Some(value)));
    let user = |value: &Value| {
        phid_value(value)
            .map(|phid| handle(&phid))
            .ok_or(Unsupported("commit person is not a PHID"))
    };
    let name =
        |value: Option<&Value>| text(&phab_core::php::string_cast(value.unwrap_or(&Value::Null)));
    // `$author` is the user, else the name, even an empty one.
    let mut author = Some(match set("authorPHID") {
        Some(phid) => user(phid)?,
        None => name(new.get("authorName")),
    });
    let committer = match (set("committerPHID"), set("committerName")) {
        (Some(phid), _) => user(phid)?,
        (None, Some(committer)) => name(Some(committer)),
        (None, None) => author.take().expect("the author is set above"),
    };
    let object = handle(&transaction.object_phid);
    let authored = match &author {
        Some(Argument::Part(Part::Text(name))) => phab_core::php::is_truthy_str(name),
        Some(_) => true,
        None => false,
    };
    Ok(match author {
        Some(author) if authored => pht(
            "%s committed %s (authored by %s).",
            &[committer, object, author],
        ),
        _ => pht("%s committed %s.", &[committer, object]),
    })
}

/// `DifferentialRevisionAuthorTransaction::getTitleForFeed()`:
/// commandeering, foisting, or changing the author.
fn author_title(transaction: &Transaction) -> Title {
    let (old, new) = (&transaction.old_value, &transaction.new_value);
    let (author, object) = (
        handle(&transaction.author_phid),
        handle(&transaction.object_phid),
    );

    let old_phid = phid_value(old);
    let new_phid = phid_value(new);
    let author_phid = Some(transaction.author_phid.clone());
    let old_handle = old_phid.as_ref().map_or(text(""), handle);
    let new_handle = new_phid.as_ref().map_or(text(""), handle);
    if author_phid == new_phid {
        pht("%s commandeered %s from %s.", &[author, object, old_handle])
    } else if author_phid == old_phid {
        pht("%s foisted %s upon %s.", &[author, object, new_handle])
    } else {
        pht(
            "%s changed the author of %s from %s to %s.",
            &[author, object, old_handle, new_handle],
        )
    }
}

/// `DifferentialRevisionRepositoryTransaction::getTitleForFeed()`.
fn repository_title(transaction: &Transaction) -> Title {
    let (old, new) = (&transaction.old_value, &transaction.new_value);
    let (author, object) = (
        handle(&transaction.author_phid),
        handle(&transaction.object_phid),
    );

    let old_phid = phid_value(old);
    let new_phid = phid_value(new);
    match (old_phid, new_phid) {
        (Some(old), Some(new)) => pht(
            "%s changed the repository for %s from %s to %s.",
            &[author, object, handle(&old), handle(&new)],
        ),
        (_, Some(new)) => pht(
            "%s set the repository for %s to %s.",
            &[author, object, handle(&new)],
        ),
        (old, None) => pht(
            "%s removed %s as the repository for %s.",
            &[author, old.as_ref().map_or(text(""), handle), object],
        ),
    }
}

/// The core types of `PhabricatorApplicationTransaction::getTitleForFeed()`.
fn core_title(transaction: &Transaction) -> Result<Option<Title>, Unsupported> {
    let simple = |format: &str| {
        Ok(Some(pht(
            format,
            &[
                handle(&transaction.author_phid),
                handle(&transaction.object_phid),
            ],
        )))
    };
    match transaction.transaction_type.as_str() {
        "core:create" => simple("%s created %s."),
        "core:comment" => simple("%s added a comment to %s."),
        "core:view-policy" => simple("%s changed the visibility for %s."),
        "core:edit-policy" => simple("%s changed the edit policy for %s."),
        "core:join-policy" => simple("%s changed the join policy for %s."),
        "core:interact-policy" => simple("%s changed the interact policy for %s."),
        "core:subscribers" => simple("%s updated subscribers of %s."),
        "core:edge" => edge_title(transaction).map(Some),
        "core:customfield" => custom_field_title(transaction).map(Some),
        "core:mfa" => Ok(None),
        _ => Err(Unsupported(
            "feed title of this transaction type is not ported",
        )),
    }
}

/// `DifferentialTransaction::TYPE_ACTION`, from before modular
/// transactions: old stories still have them. Actions without a feed title
/// get the timeline title of `DifferentialAction::getBasicStoryText()`.
fn legacy_action(transaction: &Transaction) -> Result<Option<Title>, Unsupported> {
    let action = transaction.new_value.as_str().unwrap_or("");
    let feed = match action {
        "accept" => Some("%s accepted %s."),
        "reject" => Some("%s requested changes to %s."),
        "rethink" => Some("%s planned changes to %s."),
        "abandon" => Some("%s abandoned %s."),
        "commit" if truthy(transaction.metadata_value("isCommitClose")) => {
            return Err(Unsupported("closing by commit needs commit handles"));
        }
        "commit" => Some("%s closed %s."),
        "request_review" => Some("%s requested review of %s."),
        "reclaim" => Some("%s reclaimed %s."),
        "resign" => Some("%s resigned from %s."),
        "claim" => Some("%s commandeered %s."),
        "reopen" => Some("%s reopened %s."),
        _ => None,
    };
    if let Some(format) = feed {
        return Ok(Some(pht(
            format,
            &[
                handle(&transaction.author_phid),
                handle(&transaction.object_phid),
            ],
        )));
    }
    let basic = match action {
        "none" => "%s commented on this revision.",
        "update" => "%s updated this revision.",
        "summarize" => "%s summarized this revision.",
        "testplan" => "%s explained the test plan for this revision.",
        "create" => "%s created this revision.",
        "add_reviewers" => "%s added reviewers to this revision.",
        "add_ccs" => "%s added CCs to this revision.",
        "differential:inline" => "%s added an inline comment.",
        _ => "Ghosts happened to this revision.",
    };
    Ok(Some(pht(basic, &[handle(&transaction.author_phid)])))
}

/// The strings of a list change: edited (both added and removed), then
/// added and removed, singular and plural.
struct ChangeStrings {
    edit: &'static str,
    add: (&'static str, &'static str),
    remove: (&'static str, &'static str),
}

/// `%s` (author), count, object, then the added and removed lists: the
/// arguments of the edge and reviewer feed strings.
fn change_title(
    transaction: &Transaction,
    added: Vec<Phid>,
    removed: Vec<Phid>,
    strings: &ChangeStrings,
) -> Option<Title> {
    let author = handle(&transaction.author_phid);
    let object = handle(&transaction.object_phid);
    Some(match (added.is_empty(), removed.is_empty()) {
        (false, false) => pht(
            strings.edit,
            &[
                author,
                Argument::Count(added.len() + removed.len()),
                object,
                Argument::Count(added.len()),
                handle_list(added),
                Argument::Count(removed.len()),
                handle_list(removed),
            ],
        ),
        (false, true) => {
            let format = plural(added.len(), strings.add.0, strings.add.1);
            pht(
                format,
                &[
                    author,
                    Argument::Count(added.len()),
                    object,
                    handle_list(added),
                ],
            )
        }
        (true, false) => {
            let format = plural(removed.len(), strings.remove.0, strings.remove.1);
            pht(
                format,
                &[
                    author,
                    Argument::Count(removed.len()),
                    object,
                    handle_list(removed),
                ],
            )
        }
        (true, true) => return None,
    })
}

/// `DifferentialRevisionHasReviewerEdgeType` and the reviewers
/// transaction share these.
const REVIEWER_STRINGS: ChangeStrings = ChangeStrings {
    edit: "%s edited reviewers for %3$s, added: %5$s; removed: %7$s.",
    add: (
        "%s added a reviewer for %3$s: %4$s.",
        "%s added reviewers for %3$s: %4$s.",
    ),
    remove: (
        "%s removed a reviewer for %3$s: %4$s.",
        "%s removed reviewers for %3$s: %4$s.",
    ),
};

/// These have no English translation, so the "(s)" stays.
const BLOCKING_STRINGS: ChangeStrings = ChangeStrings {
    edit: "%s changed %s blocking reviewer(s) for %s, added %s: %s; removed %s: %s.",
    add: (
        "%s added %s blocking reviewer(s) for %s: %s.",
        "%s added %s blocking reviewer(s) for %s: %s.",
    ),
    remove: (
        "%s removed %s blocking reviewer(s) for %s: %s.",
        "%s removed %s blocking reviewer(s) for %s: %s.",
    ),
};

/// `PhabricatorProjectObjectHasProjectEdgeType`.
const PROJECT_STRINGS: ChangeStrings = ChangeStrings {
    edit: "%s edited projects for %3$s, added: %5$s; removed %7$s.",
    add: (
        "%s added a project to %3$s: %4$s.",
        "%s added projects to %3$s: %4$s.",
    ),
    remove: (
        "%s removed a project from %3$s: %4$s.",
        "%s removed projects from %3$s: %4$s.",
    ),
};

/// `PhabricatorObjectHasWatcherEdgeType`: a project's watchers.
const OBJECT_HAS_WATCHER: i64 = 47;

/// [`OBJECT_HAS_WATCHER`]'s feed strings. The edit string isn't in the
/// English translation and takes no total: `pht()` writes it as it is, with
/// the counts (positions of [`change_title()`]'s arguments).
const WATCHER_STRINGS: ChangeStrings = ChangeStrings {
    edit: "%s edited watcher(s) for %3$s, added %4$s: %5$s; removed %6$s: %7$s.",
    add: (
        "%s added a watcher for %3$s: %4$s.",
        "%s added watchers for %3$s: %4$s.",
    ),
    remove: (
        "%s removed a watcher for %3$s: %4$s.",
        "%s removed watchers for %3$s: %4$s.",
    ),
};

/// `PhabricatorProjectProjectHasMemberEdgeType`.
const MEMBER_STRINGS: ChangeStrings = ChangeStrings {
    edit: "%s edited members for %3$s, added: %5$s; removed %7$s.",
    add: (
        "%s added a member for %3$s: %4$s.",
        "%s added members for %3$s: %4$s.",
    ),
    remove: (
        "%s removed a member for %3$s: %4$s.",
        "%s removed members for %3$s: %4$s.",
    ),
};

/// `DifferentialRevisionReviewersTransaction::renderReviewerEditTitle()`
/// for feed: reviewers added and removed, then those which became blocking
/// or stopped being.
fn reviewers_title(transaction: &Transaction) -> Result<Title, Unsupported> {
    let old_keys = keys(&transaction.old_value)?;
    let new_keys = keys(&transaction.new_value)?;
    let only_in = |these: &[String], those: &[String]| -> Vec<Phid> {
        these
            .iter()
            .filter(|phid| !those.contains(phid))
            .map(Phid::new)
            .collect()
    };
    let changes = change_title(
        transaction,
        only_in(&new_keys, &old_keys),
        only_in(&old_keys, &new_keys),
        &REVIEWER_STRINGS,
    );

    let status = |value: &Value, phid: &str| {
        value
            .get(phid)
            .map(|status| phab_core::php::string_cast(status).into_owned())
    };
    let mut blocks = Vec::new();
    let mut unblocks = Vec::new();
    for phid in &new_keys {
        let Some(old_status) = status(&transaction.old_value, phid)
            .filter(|status| phab_core::php::is_truthy_str(status))
        else {
            continue;
        };
        let was_blocking = old_status == "blocking";
        let now_blocking = status(&transaction.new_value, phid).as_deref() == Some("blocking");
        if now_blocking && !was_blocking {
            blocks.push(Phid::new(phid));
        }
        if !now_blocking && was_blocking {
            unblocks.push(Phid::new(phid));
        }
    }
    let blocking = change_title(transaction, blocks, unblocks, &BLOCKING_STRINGS);

    let mut parts = Vec::new();
    for (index, sentence) in changes.into_iter().chain(blocking).enumerate() {
        if index > 0 {
            parts.push(Part::Text(" ".to_owned()));
        }
        parts.extend(sentence.0);
    }
    Ok(Title(parts))
}

/// The `core:edge` title: the edge type's feed strings.
fn edge_title(transaction: &Transaction) -> Result<Title, Unsupported> {
    let (added, removed) = edge_changes(transaction)?;
    let strings = match edge_type(transaction) {
        Some(edges::OBJECT_HAS_PROJECT) => &PROJECT_STRINGS,
        Some(edges::PROJECT_HAS_MEMBER) => &MEMBER_STRINGS,
        Some(OBJECT_HAS_WATCHER) => &WATCHER_STRINGS,
        Some(REVISION_HAS_REVIEWER) => &REVIEWER_STRINGS,
        _ => return Err(Unsupported("feed title of this edge type is not ported")),
    };
    Ok(
        change_title(transaction, added, removed, strings).unwrap_or_else(|| {
            pht(
                "%s edited edge metadata for %s.",
                &[
                    handle(&transaction.author_phid),
                    handle(&transaction.object_phid),
                ],
            )
        }),
    )
}

/// `DifferentialRevisionHasReviewerEdgeType`: reviewers before the
/// reviewer transaction existed.
const REVISION_HAS_REVIEWER: i64 = 35;

/// The custom fields of revisions whose title is known: the Mozilla ones,
/// which can't be disabled.
fn custom_field_title(transaction: &Transaction) -> Result<Title, Unsupported> {
    let author = handle(&transaction.author_phid);
    let object = handle(&transaction.object_phid);
    match transaction
        .metadata_value("customfield:key")
        .and_then(Value::as_str)
    {
        // DifferentialBugzillaBugIDField and DifferentialAuditorsField
        // keep the default feed title.
        Some("differential:bugzilla-bug-id" | "phabricator:auditors") => {
            Ok(pht("%s updated %s.", &[author, object]))
        }
        Some("differential:uplift-request") => Ok(pht(
            "%s updated the uplift request field for %s.",
            &[author, object],
        )),
        // DifferentialMergeConflictStatusField doesn't appear in
        // transactions, so PHP finds no field.
        Some("differential:merge-conflict-status") | None => {
            Ok(pht("%s edited a custom field on %s.", &[author, object]))
        }
        Some(_) => Err(Unsupported(
            "this custom field depends on differential.fields",
        )),
    }
}

/// `PhabricatorApplicationTransactionFeedStory::getPrimaryTransactionPHID()`:
/// the first transaction not hidden from feed, or the first one.
pub fn primary_transaction(transactions: &[(Transaction, bool)]) -> Option<&Transaction> {
    transactions
        .iter()
        .find(|(_, hidden)| !hidden)
        .or_else(|| transactions.first())
        .map(|(transaction, _)| transaction)
}

/// `customfield:key` values whose visibility is known (see
/// [`custom_field_title()`]).
pub fn is_known_custom_field(key: Option<&str>) -> bool {
    matches!(
        key,
        None | Some(
            "differential:bugzilla-bug-id"
                | "phabricator:auditors"
                | "differential:uplift-request"
                | "differential:merge-conflict-status"
        )
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn formats_take_positional_arguments() {
        let title = pht(
            "%s added a reviewer for %3$s: %4$s.",
            &[text("A"), Argument::Count(1), text("D1"), text("b")],
        );
        assert_eq!(
            title,
            Title(vec![Part::Text("A added a reviewer for D1: b.".to_owned())])
        );
    }

    #[test]
    fn handles_are_collected() {
        let transaction = Transaction {
            phid: Phid::new("PHID-XACT-DREV-1"),
            author_phid: Phid::new("PHID-USER-alice"),
            object_phid: Phid::new("PHID-DREV-1"),
            view_policy: "users".to_owned(),
            edit_policy: "users".to_owned(),
            comment_phid: None,
            transaction_type: "differential.revision.reviewers".to_owned(),
            old_value: json!({}),
            new_value: json!({"PHID-USER-bob": "added", "PHID-PROJ-x": "added"}),
            metadata: json!({}),
        };
        let title = feed_title(&transaction).unwrap().unwrap();
        assert_eq!(
            title.handles(),
            [
                "PHID-USER-alice",
                "PHID-DREV-1",
                "PHID-USER-bob",
                "PHID-PROJ-x"
            ]
            .map(Phid::new)
        );
    }

    fn plain_text(title: &Title) -> String {
        title.to_text(|phid| phid.as_str().to_owned())
    }

    #[test]
    fn user_titles_are_php_s() {
        let user = "PHID-USER-dave";
        let rename = of(
            user,
            "user.rename",
            json!("dave"),
            json!("dave2"),
            json!({}),
        );
        let title = user_feed_title(&rename).unwrap().unwrap();
        assert_eq!(
            plain_text(&title),
            "PHID-USER-alice renamed PHID-USER-dave from \"dave\" to \"dave2\"."
        );
        let promoted = of(user, "user.admin", json!(false), json!(true), json!({}));
        assert_eq!(
            plain_text(&user_feed_title(&promoted).unwrap().unwrap()),
            "PHID-USER-alice empowered PHID-USER-dave as an administrator."
        );
        let demoted = of(user, "user.admin", json!(true), json!(false), json!({}));
        assert_eq!(
            plain_text(&user_feed_title(&demoted).unwrap().unwrap()),
            "PHID-USER-alice defrocked PHID-USER-dave."
        );
        let odd = of(user, "user.rename", json!(1), json!("x"), json!({}));
        assert!(user_feed_title(&odd).is_err());
        assert!(
            user_feed_title(&of(
                user,
                "user.disable",
                json!(false),
                json!(true),
                json!({})
            ))
            .is_err()
        );
        assert_eq!(
            object_feed_title(&Phid::new(user), &rename).unwrap(),
            Some(title)
        );
    }

    #[test]
    fn file_titles_are_php_s() {
        let file = "PHID-FILE-f";
        let titled = |kind: &str, old: Value, new: Value| {
            file_feed_title(&of(file, kind, old, new, json!({})))
                .map(|title| title.map(|t| plain_text(&t)))
        };
        assert_eq!(
            titled("file:name", json!("a.png"), json!("b.png"))
                .unwrap()
                .unwrap(),
            "PHID-USER-alice updated the name of PHID-FILE-f from \"\"a.png\"\" to \"\"b.png\"\"."
        );
        assert_eq!(
            titled("file:alt", Value::Null, json!("A logo"))
                .unwrap()
                .unwrap(),
            "PHID-USER-alice set the alternate text for PHID-FILE-f to \"A logo\"."
        );
        assert_eq!(
            titled("file:alt", json!("A logo"), Value::Null)
                .unwrap()
                .unwrap(),
            "PHID-USER-alice removed the alternate text for PHID-FILE-f (was \"A logo\")."
        );
        assert_eq!(
            titled("file:alt", json!("a"), json!("b")).unwrap().unwrap(),
            "PHID-USER-alice changed the alternate text for PHID-FILE-f from \"a\" to \"b\"."
        );
        assert_eq!(
            titled("file:delete", json!("active"), Value::Null)
                .unwrap()
                .unwrap(),
            "PHID-USER-alice deleted PHID-FILE-f."
        );
        assert_eq!(
            titled("core:view-policy", json!("users"), json!("no-one"))
                .unwrap()
                .unwrap(),
            "PHID-USER-alice changed the visibility for PHID-FILE-f."
        );
        assert!(titled("file:alt", json!(1), json!("b")).is_err());
        assert!(titled("core:edge", json!([]), json!([])).is_err());
    }

    fn of(object: &str, kind: &str, old: Value, new: Value, metadata: Value) -> Transaction {
        Transaction {
            phid: Phid::new("PHID-XACT-X-1"),
            author_phid: Phid::new("PHID-USER-alice"),
            object_phid: Phid::new(object),
            view_policy: "users".to_owned(),
            edit_policy: "users".to_owned(),
            comment_phid: None,
            transaction_type: kind.to_owned(),
            old_value: old,
            new_value: new,
            metadata,
        }
    }

    /// The title as text, naming handles by their PHIDs.
    fn text_of(title: Result<Option<Title>, Unsupported>) -> String {
        title
            .unwrap()
            .unwrap()
            .to_text(|phid| format!("[{}]", phid.as_str()))
    }

    /// `wip/feed-tail-4`: `DiffusionCommitAuditorsTransaction`'s formats,
    /// which the English translation doesn't list.
    #[test]
    fn commit_auditors_keep_their_untranslated_formats() {
        let auditors = |old: Value, new: Value| {
            audit_feed_title(&of(
                "PHID-CMIT-1",
                "diffusion.commit.auditors",
                old,
                new,
                json!({}),
            ))
        };
        assert_eq!(
            text_of(auditors(
                json!([]),
                json!({"PHID-USER-bob": "audit-required"})
            )),
            "[PHID-USER-alice] added 1 auditor(s) for [PHID-CMIT-1]: [PHID-USER-bob]."
        );
        assert_eq!(
            text_of(auditors(
                json!({"PHID-USER-bob": "audit-required", "PHID-USER-carol": "accepted"}),
                json!({})
            )),
            "[PHID-USER-alice] removed 2 auditor(s) for [PHID-CMIT-1]: [PHID-USER-bob], \
             [PHID-USER-carol]."
        );
        assert_eq!(
            text_of(auditors(
                json!({"PHID-USER-bob": "audit-required"}),
                json!({"PHID-USER-dan": "audit-required"})
            )),
            "[PHID-USER-alice] edited 2 auditor(s) for [PHID-CMIT-1], removed 1: \
             [PHID-USER-bob]; added 1: [PHID-USER-dan]."
        );
        assert!(auditors(Value::Null, json!({"PHID-USER-bob": "x"})).is_err());
        assert!(auditors(json!({}), json!({})).is_err());
    }

    #[test]
    fn project_colors_and_icons_name_their_values() {
        let color = of(
            "PHID-PROJ-1",
            "project:color",
            json!("blue"),
            json!("checkered"),
            json!({}),
        );
        assert_eq!(
            text_of(project_feed_title(&color)),
            "[PHID-USER-alice] set the color for [PHID-PROJ-1] to \"Checkered\"."
        );
        let icon = of(
            "PHID-PROJ-1",
            "project:icon",
            json!("project"),
            json!("x"),
            json!({}),
        );
        assert!(project_feed_title(&icon).is_err());
        assert_eq!(
            text_of(project_feed_title_with_icons(&icon, |key| format!(
                "<{key}>"
            ))),
            "[PHID-USER-alice] set the icon for [PHID-PROJ-1] to \"<x>\"."
        );
    }

    #[test]
    fn commits_name_who_committed_them() {
        let commit = |data: Value| {
            text_of(audit_feed_title(&of(
                "PHID-CMIT-1",
                "audit:commit",
                Value::Null,
                data,
                json!({}),
            )))
        };
        assert_eq!(
            commit(json!({"authorPHID": "PHID-USER-bob", "authorName": "bob",
                "committerPHID": "PHID-USER-alice", "committerName": "alice"})),
            "[PHID-USER-alice] committed [PHID-CMIT-1] (authored by [PHID-USER-bob])."
        );
        assert_eq!(
            commit(json!({"authorPHID": "PHID-USER-bob", "authorName": "bob",
                "committerPHID": null, "committerName": "Carol <c@x>"})),
            "Carol <c@x> committed [PHID-CMIT-1] (authored by [PHID-USER-bob])."
        );
        assert_eq!(
            commit(json!({"authorPHID": null, "authorName": "Someone",
                "committerPHID": null, "committerName": null})),
            "Someone committed [PHID-CMIT-1]."
        );
        assert_eq!(
            commit(json!({"authorPHID": null, "authorName": "",
                "committerPHID": null, "committerName": "dave"})),
            "dave committed [PHID-CMIT-1]."
        );
        assert!(
            audit_feed_title(&of(
                "PHID-CMIT-1",
                "audit:commit",
                Value::Null,
                json!("x"),
                json!({})
            ))
            .is_err()
        );
    }

    #[test]
    fn audit_actions_and_states() {
        let title = |kind: &str, new: Value| {
            audit_feed_title(&of("PHID-CMIT-1", kind, Value::Null, new, json!({})))
        };
        assert_eq!(
            text_of(title("diffusion.commit.concern", Value::Bool(true))),
            "[PHID-USER-alice] raised a concern with [PHID-CMIT-1]."
        );
        assert_eq!(
            text_of(title("diffusion.commit.state", json!("needs-audit"))),
            "[PHID-CMIT-1] now requires audit."
        );
        assert_eq!(
            text_of(title("audit:action", json!("close"))),
            "[PHID-USER-alice] closed the audit of [PHID-CMIT-1]."
        );
        assert!(title("diffusion.commit.state", json!("partially-audited")).is_err());
        assert!(title("core:customfield", json!("x")).is_err());
    }

    #[test]
    fn buildables_name_their_buildable() {
        let buildable = |object: &str, status: &str| {
            let transaction = of(
                object,
                "harbormaster:buildable",
                Value::Null,
                json!(status),
                json!({"harbormaster:buildablePHID": "PHID-HMBB-1"}),
            );
            if object.starts_with("PHID-CMIT") {
                audit_feed_title(&transaction)
            } else {
                feed_title(&transaction)
            }
        };
        assert_eq!(
            text_of(buildable("PHID-DREV-1", "failed")),
            "[PHID-USER-alice] failed remote builds in [PHID-HMBB-1] for [PHID-DREV-1]!"
        );
        assert_eq!(
            text_of(buildable("PHID-DREV-1", "passed")),
            "[PHID-USER-alice] completed remote builds in [PHID-HMBB-1] for [PHID-DREV-1]."
        );
        assert_eq!(
            text_of(buildable("PHID-CMIT-1", "failed")),
            "[PHID-USER-alice] failed to build [PHID-HMBB-1] for [PHID-CMIT-1]!"
        );
        assert!(buildable("PHID-DREV-1", "building").is_err());
    }

    #[test]
    fn project_statuses_locks_hashtags_and_images() {
        let project = |kind: &str, old: Value, new: Value| {
            project_feed_title(&of("PHID-PROJ-1", kind, old, new, json!({})))
        };
        let text = |kind: &str, old: Value, new: Value| text_of(project(kind, old, new));
        assert_eq!(
            text("project:status", json!("0"), json!(100)),
            "[PHID-USER-alice] archived [PHID-PROJ-1]."
        );
        assert_eq!(
            text("project:status", json!("100"), json!(0)),
            "[PHID-USER-alice] activated [PHID-PROJ-1]."
        );
        assert!(project("project:status", json!("x"), json!(0)).is_err());
        assert_eq!(
            text("project:locked", json!(0), json!(1)),
            "[PHID-USER-alice] locked [PHID-PROJ-1] membership."
        );
        assert_eq!(
            text("project:locked", json!(1), json!(0)),
            "[PHID-USER-alice] unlocked [PHID-PROJ-1] membership."
        );
        assert_eq!(
            text(
                "project:slugs",
                json!(["builders", "build-team"]),
                json!(["build-team", "bt"])
            ),
            "[PHID-USER-alice] changed hashtags for [PHID-PROJ-1], added \"#bt\"; removed \
             \"#builders\"."
        );
        assert_eq!(
            text("project:slugs", json!([]), json!(["a", "b"])),
            "[PHID-USER-alice] added hashtags to [PHID-PROJ-1]: \"#a\", \"#b\"."
        );
        assert_eq!(
            text("project:slugs", json!(["a"]), json!([])),
            "[PHID-USER-alice] removed a hashtag from [PHID-PROJ-1]: \"#a\"."
        );
        assert_eq!(
            project("project:slugs", json!(["a"]), json!(["a"])),
            Ok(None)
        );
        let title = project("project:slugs", json!([]), json!(["a", "b"]))
            .unwrap()
            .unwrap();
        assert_eq!(
            &title.0[4..],
            &[
                Part::Value("#a".to_owned()),
                Part::Text(", ".to_owned()),
                Part::Value("#b".to_owned()),
                Part::Text(".".to_owned()),
            ]
        );
        assert_eq!(
            text("project:image", Value::Null, json!("PHID-FILE-1")),
            "[PHID-USER-alice] set the image for [PHID-PROJ-1] to [PHID-FILE-1]."
        );
        assert_eq!(
            text("project:image", json!("PHID-FILE-1"), json!("PHID-FILE-2")),
            "[PHID-USER-alice] updated the image for [PHID-PROJ-1] from [PHID-FILE-1] to \
             [PHID-FILE-2]."
        );
        assert_eq!(
            text("project:image", json!("PHID-FILE-1"), Value::Null),
            "[PHID-USER-alice] removed the image for [PHID-PROJ-1]."
        );
    }

    #[test]
    fn projects_and_their_members() {
        let project = |kind: &str, old: Value, new: Value, metadata: Value| {
            project_feed_title(&of("PHID-PROJ-1", kind, old, new, metadata))
        };
        assert_eq!(
            text_of(project(
                "project:name",
                json!("Old"),
                json!("New"),
                json!({})
            )),
            "[PHID-USER-alice] renamed [PHID-PROJ-1] from \"Old\" to \"New\"."
        );
        assert_eq!(
            text_of(project(
                "project:name",
                Value::Null,
                json!("New"),
                json!({})
            )),
            "[PHID-USER-alice] created [PHID-PROJ-1]."
        );
        // Lists of PHIDs, and older maps of edge dictionaries.
        assert_eq!(
            text_of(project(
                "core:edge",
                json!([]),
                json!(["PHID-USER-bob", "PHID-USER-carol"]),
                json!({"edge:type": 13})
            )),
            "[PHID-USER-alice] added members for [PHID-PROJ-1]: [PHID-USER-bob], \
             [PHID-USER-carol]."
        );
        assert_eq!(
            text_of(project(
                "core:edge",
                json!({"PHID-USER-bob": {"dst": "PHID-USER-bob"}}),
                json!([]),
                json!({"edge:type": "13"})
            )),
            "[PHID-USER-alice] removed a member for [PHID-PROJ-1]: [PHID-USER-bob]."
        );
        assert_eq!(
            text_of(project(
                "core:customfield",
                json!("a"),
                json!("b"),
                json!({"customfield:key": "std:project:internal:description"})
            )),
            "[PHID-USER-alice] edited Description on [PHID-PROJ-1]."
        );
        assert!(
            project(
                "core:customfield",
                json!("a"),
                json!("b"),
                json!({"customfield:key": "user:other"})
            )
            .is_err()
        );
        assert!(project("project:icon", json!("a"), json!("b"), json!({})).is_err());
        // `wip/feed-tail-4`: watchers, whose edit string isn't translated.
        assert_eq!(
            text_of(project(
                "core:edge",
                json!([]),
                json!(["PHID-USER-bob"]),
                json!({"edge:type": 47})
            )),
            "[PHID-USER-alice] added a watcher for [PHID-PROJ-1]: [PHID-USER-bob]."
        );
        assert_eq!(
            text_of(project(
                "core:edge",
                json!(["PHID-USER-carol"]),
                json!(["PHID-USER-bob"]),
                json!({"edge:type": 47})
            )),
            "[PHID-USER-alice] edited watcher(s) for [PHID-PROJ-1], added 1: [PHID-USER-bob]; \
             removed 1: [PHID-USER-carol]."
        );
    }

    /// `wip/feed-tail-4`: the auditors field keeps the default title, the
    /// uplift request field has its own.
    #[test]
    fn revision_fields_mozilla_keeps() {
        let field = |key: &str| {
            text_of(feed_title(&of(
                "PHID-DREV-1",
                "core:customfield",
                json!(null),
                json!("x"),
                json!({"customfield:key": key}),
            )))
        };
        assert_eq!(
            field("phabricator:auditors"),
            "[PHID-USER-alice] updated [PHID-DREV-1]."
        );
        assert_eq!(
            field("differential:uplift-request"),
            "[PHID-USER-alice] updated the uplift request field for [PHID-DREV-1]."
        );
    }

    #[test]
    fn application_policy_changes() {
        let transaction = of(
            "PHID-APPS-PhabricatorDifferentialApplication",
            "application.policy",
            json!("users"),
            json!("PHID-PROJ-1"),
            json!({"capability.name": "differential.default.view"}),
        );
        let title = application_feed_title(&transaction).unwrap().unwrap();
        assert_eq!(
            title.handles(),
            [
                "PHID-USER-alice",
                "PHID-APPS-PhabricatorDifferentialApplication",
                "PHID-PROJ-1"
            ]
            .map(Phid::new)
        );
        assert_eq!(
            title.to_text(|phid| format!("[{}]", phid.as_str())),
            "[PHID-USER-alice] changed the \"differential.default.view\" policy for application \
             [PHID-APPS-PhabricatorDifferentialApplication] from \"users\" to \"[PHID-PROJ-1]\"."
        );
        assert!(
            application_feed_title(&of(
                "PHID-APPS-X",
                "core:edit-policy",
                json!("users"),
                json!("admin"),
                json!({})
            ))
            .is_err()
        );
    }

    #[test]
    fn ai_change_titles() {
        let request = |kind: Value| {
            text_of(feed_title(&of(
                "PHID-DREV-1",
                "mozilla.ai-change.request",
                Value::Null,
                json!({"kind": kind, "changeDiffID": 2}),
                json!({}),
            )))
        };
        assert_eq!(
            request(json!("merge-conflict")),
            "[PHID-USER-alice] requested approval of an AI merge conflict resolution in \
             [PHID-DREV-1]."
        );
        assert_eq!(
            request(json!("requested-edit")),
            "[PHID-USER-alice] requested approval of an AI edit in [PHID-DREV-1]."
        );
        assert_eq!(
            request(Value::Null),
            "[PHID-USER-alice] requested approval of an AI change in [PHID-DREV-1]."
        );
        assert_eq!(
            text_of(feed_title(&of(
                "PHID-DREV-1",
                "mozilla.ai-change.approve",
                Value::Null,
                json!(2),
                json!({}),
            ))),
            "[PHID-USER-alice] approved the AI change in [PHID-DREV-1]."
        );
    }
}
