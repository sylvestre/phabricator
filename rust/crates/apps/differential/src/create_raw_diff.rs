//! `differential.createrawdiff` (`DifferentialCreateRawDiffConduitAPIMethod`):
//! a diff from the text of a Git diff.
//!
//! Ported: Git diffs ([`phab_diff::arcanist::parse_diff`]),
//! `repositoryPHID` and the global, user and custom (`PHID-PLCY`)
//! `viewPolicy` values, which must let the actor view the diff, and
//! object policies, none of which applies to diffs (PHP's error). Left to
//! PHP: other diff formats and the diffs arcanist's parser rejects,
//! project view policies, custom policies which don't exist, and what
//! [`crate::diff_editor`] leaves to PHP.

use phab_conduit::{ApiRequest, Application, Method, MethodError, MethodFuture};
use phab_core::{Phid, PhidType, php};
use phab_diff::arcanist::{self, ParseError};
use phab_policy::{Capability, ObjectKind, PolicySubject, Viewer};
use serde_json::{Value, json};

use crate::diff_editor::{self, DiffFields, PlannedDiff};

/// How many changesets and hunks PHP accepts.
const RAW_LIMIT: usize = 10_000;

/// A generic PHP exception, which Conduit reports as `ERR-CONDUIT-CORE`.
/// Whether `message` is one of the plain `Exception`s this method raises
/// (an empty diff, an unknown repository, a diff the parser refuses, a
/// diff too large), which callers other than Conduit don't catch.
pub fn is_plain_exception(message: &str) -> bool {
    message == "Can't parse an empty diff!"
        || message.starts_with("No such repository \"")
        || message.starts_with("Diff Parse Exception: ")
        || message.starts_with("The raw diff you have submitted is too large")
}

fn exception(message: String) -> MethodError {
    MethodError::Conduit {
        code: "ERR-CONDUIT-CORE".to_owned(),
        info: Some(message),
    }
}

/// `differential.createrawdiff`.
pub struct CreateRawDiff;

/// The method with the bytes of a diff which isn't UTF-8 (the web form's
/// upload, which PHP parses and stores as bytes), its other parameters
/// in `request`. Bytes PHP reads as ISO-8859-1
/// ([`phab_diff::build::reads_as_latin1()`]) are parsed and hashed as
/// that text, then stored as the bytes, without an encoding; others,
/// and paths which aren't ASCII, are left to PHP.
pub async fn create_from_bytes(request: &ApiRequest<'_>, raw: &[u8]) -> Result<Value, MethodError> {
    if !phab_diff::build::reads_as_latin1(raw) {
        diff_editor::actor_phid(request)?;
        return Err(MethodError::Unsupported(
            "diffs which aren't UTF-8 which PHP may read as Japanese",
        ));
    }
    let text = phab_diff::build::latin1_text(raw);
    create(request, &text, true).await
}

impl CreateRawDiff {
    async fn run(request: &ApiRequest<'_>) -> Result<Value, MethodError> {
        let Some(Value::String(raw_diff)) = request.value("diff") else {
            diff_editor::actor_phid(request)?;
            return Err(MethodError::Unsupported("raw diffs which are not strings"));
        };
        create(request, raw_diff, false).await
    }
}

/// The diff of `raw_diff`, whose characters stand for bytes when `bytes`
/// ([`create_from_bytes()`]).
async fn create(
    request: &ApiRequest<'_>,
    raw_diff: &str,
    bytes: bool,
) -> Result<Value, MethodError> {
    let actor = diff_editor::actor_phid(request)?;
    let repository_phid = match request.value("repositoryPHID") {
        None | Some(Value::Null) => None,
        Some(Value::String(phid)) => Some(phid.clone()),
        Some(_) => {
            return Err(MethodError::Unsupported(
                "repository PHIDs which are not strings",
            ));
        }
    };
    if let Some(phid) = repository_phid
        .as_deref()
        .filter(|phid| php::is_truthy_str(phid))
        && diff_editor::repository(request, phid).await?.is_none()
    {
        return Err(exception(format!("No such repository \"{phid}\"!")));
    }
    if repository_phid.as_ref().is_some_and(|phid| phid.len() > 64) {
        return Err(MethodError::Unsupported("values longer than their column"));
    }
    let changes = match arcanist::parse_diff(raw_diff) {
        Ok(changes) => changes,
        Err(ParseError::Empty) => {
            return Err(exception("Can't parse an empty diff!".to_owned()));
        }
        Err(ParseError::Unsupported(what)) => return Err(MethodError::Unsupported(what)),
        Err(ParseError::Failed(message)) => return Err(exception(message)),
    };
    let (changesets, line_count) = diff_editor::build_changesets(request, &changes).await?;
    if bytes {
        let ascii = |path: &str| path.is_ascii();
        if !changesets.iter().all(|changeset| {
            ascii(&changeset.filename)
                && changeset.old_file.as_deref().is_none_or(ascii)
                && changeset.away_paths.to_string().is_ascii()
        }) {
            return Err(MethodError::Unsupported(
                "diffs which aren't UTF-8 with paths beyond ASCII",
            ));
        }
    }
    let size: usize = changesets
        .iter()
        .map(|changeset| 1 + changeset.hunks.len())
        .sum();
    if size > RAW_LIMIT {
        return Err(exception(
            "The raw diff you have submitted is too large to parse (it affects more than \
             10,000 paths and hunks)."
                .to_owned(),
        ));
    }
    // Herald runs as the creation's validation, before the view policy's.
    let herald = diff_editor::check_herald(
        request,
        &crate::diff_herald::NewDiff {
            author: &actor,
            repository_phid: repository_phid.as_deref(),
            source_control_path: None,
            changesets: &changesets,
            bytes,
        },
    )
    .await;
    // The view policy's validation may add its own error to a block.
    if matches!(herald, Err(MethodError::Conduit { .. }))
        && request.value("viewPolicy").is_some_and(php::is_truthy)
    {
        return Err(MethodError::Unsupported(
            "diffs Herald blocks with a view policy",
        ));
    }
    herald?;
    let view_policy = match view_policy(request.value("viewPolicy"), &request.viewer) {
        Err(MethodError::Unsupported(CUSTOM)) => {
            Some(custom_view_policy(request, request.value("viewPolicy")).await?)
        }
        other => other?,
    };
    let planned = PlannedDiff {
        changesets,
        line_count,
        fields: DiffFields {
            creation_method: Some("web".to_owned()),
            author_phid: actor,
            repository_phid,
            lint_status: diff_editor::STATUS_SKIP,
            unit_status: diff_editor::STATUS_SKIP,
            ..DiffFields::default()
        },
        view_policy,
        properties: Vec::new(),
        bytes,
    };
    let (id, phid) = diff_editor::save(request, &planned).await?;
    let uri = format!(
        "{}/differential/diff/{id}/",
        production_uri(request)?.trim_end_matches('/')
    );
    Ok(json!({"id": id, "phid": phid, "uri": uri}))
}

/// Why [`view_policy()`] leaves a custom policy to [`custom_view_policy()`].
const CUSTOM: &str = "custom view policies";

/// A custom view policy (`PHID-PLCY`), once the policy filter checked that
/// the actor can view the new diff with it: a diff without a PHID, an
/// author or a revision yet, which rules about revisions or subscribers
/// don't apply to. Policies which don't exist are left to PHP.
async fn custom_view_policy(
    request: &ApiRequest<'_>,
    value: Option<&Value>,
) -> Result<String, MethodError> {
    let Some(Value::String(policy)) = value else {
        return Err(MethodError::Unsupported(CUSTOM));
    };
    let database = &request.context.database;
    let sql = format!(
        "SELECT phid FROM {} WHERE phid = ?",
        database.table("policy", "policy")
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(policy)
        .fetch_optional(database.pool())
        .await?;
    if found.is_none() {
        return Err(MethodError::Unsupported(
            "custom policies which don't exist",
        ));
    }
    let subject =
        PolicySubject::new(None, ObjectKind::Other).with_policy(Capability::VIEW, policy.clone());
    let refs = [&subject];
    let facts = phab_policy::loader::load_facts(
        database,
        &request.context.config,
        &request.viewer,
        &refs,
        &phab_policy::loader::NoExtendedObjects,
        request.now,
    )
    .await?;
    let allowed = phab_policy::filter(&request.viewer, &refs, &[Capability::VIEW], &facts)
        .map_err(MethodError::internal)?
        .first()
        .copied()
        .unwrap_or(false);
    if !allowed {
        return Err(exception(EXCLUDED.to_owned()));
    }
    Ok(policy.clone())
}

/// Whether `error` is PHP's validation error of a view policy which
/// excludes the actor, which PHP's web form shows on the form.
pub fn is_excluded_policy(error: &MethodError) -> bool {
    matches!(error, MethodError::Conduit { info: Some(info), .. } if info == EXCLUDED)
}

/// PHP's error when the view policy excludes the actor.
const EXCLUDED: &str = "Validation errors:\n  - You can not select this view policy, because you \
                        would no longer be able to view the object.";

/// The policy of the `TYPE_VIEW_POLICY` transaction PHP adds when
/// `viewPolicy` is truthy, once `validatePolicyTransaction()` checked
/// that `viewer` can view the new diff with it. The diff has no author
/// yet when PHP validates it (`updateDiffFromDict()` sets it later), so
/// the author's automatic capability doesn't apply: the policy alone
/// decides (`PhabricatorPolicyFilter::checkCapability()`).
fn view_policy(value: Option<&Value>, viewer: &Viewer) -> Result<Option<String>, MethodError> {
    let policy = match value {
        None => return Ok(None),
        Some(value) if !php::is_truthy(value) => return Ok(None),
        Some(Value::String(policy)) => policy,
        Some(_) => {
            return Err(MethodError::Unsupported(
                "view policies which are not strings",
            ));
        }
    };
    // No object policy's rule applies to diffs (`canApplyToObject()`), so
    // `checkObjectPolicy()` rejects them all.
    if policy.starts_with("obj.") {
        return Err(exception(EXCLUDED.to_owned()));
    }
    let phid_type = Phid::new(policy.as_str()).phid_type();
    if phid_type == PhidType::PROJECT {
        return Err(MethodError::Unsupported("project view policies"));
    }
    if phid_type == PhidType::POLICY {
        return Err(MethodError::Unsupported(CUSTOM));
    }
    // The viewer is logged in: "public" is "users" or itself, which both
    // let them in. Unknown policies reject.
    let allowed = match policy.as_str() {
        "public" | "users" => true,
        "admin" => viewer.is_admin,
        _ if phid_type == PhidType::USER => viewer
            .phid
            .as_ref()
            .is_some_and(|phid| phid.as_str() == policy),
        _ => false,
    };
    if !allowed {
        return Err(exception(EXCLUDED.to_owned()));
    }
    if policy.len() > 64 {
        return Err(MethodError::Unsupported("values longer than their column"));
    }
    Ok(Some(policy.clone()))
}

/// `PhabricatorEnv::getProductionURI()`'s base.
fn production_uri(request: &ApiRequest<'_>) -> Result<String, MethodError> {
    let config = &request.context.config;
    match config.nonempty_string("phabricator.production-uri") {
        Some(uri) => Ok(uri.to_owned()),
        None => Ok(config.base_uri()?.to_owned()),
    }
}

impl Method for CreateRawDiff {
    fn name(&self) -> &'static str {
        "differential.createrawdiff"
    }

    fn params(&self) -> &'static [&'static str] {
        &["diff", "repositoryPHID", "viewPolicy"]
    }

    fn application(&self) -> Option<Application> {
        Some(crate::search::APPLICATION)
    }

    fn execute<'a>(&'a self, request: &'a ApiRequest<'a>) -> MethodFuture<'a> {
        Box::pin(Self::run(request))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_policies_must_let_the_actor_in() {
        let bob = Viewer::user(Phid::new("PHID-USER-bobbobbobbobbobbobbo"), false);
        let admin = Viewer::user(Phid::new("PHID-USER-adminadminadminadmi"), true);
        let read = |value: Value, viewer: &Viewer| view_policy(Some(&value), viewer);
        let set = |policy: &str| Some(Some(policy.to_owned()));
        assert_eq!(view_policy(None, &bob).ok(), Some(None));
        assert_eq!(read(json!(""), &bob).ok(), Some(None));
        assert_eq!(read(json!("0"), &bob).ok(), Some(None));
        for policy in ["users", "public", "PHID-USER-bobbobbobbobbobbobbo"] {
            assert_eq!(read(json!(policy), &bob).ok(), set(policy));
        }
        assert_eq!(read(json!("admin"), &admin).ok(), set("admin"));
        for policy in [
            "admin",
            "no-one",
            "PHID-USER-someoneelse000000",
            "nonsense",
            "obj.differential.author",
            "obj.subscriptions.subscribers",
        ] {
            assert!(
                matches!(
                    read(json!(policy), &bob),
                    Err(MethodError::Conduit { info: Some(ref info), .. }) if info == EXCLUDED
                ),
                "{policy}"
            );
        }
        for policy in [
            json!("PHID-PLCY-abcdefghijklmnopqrst"),
            json!("PHID-PROJ-abcdefghijklmnopqrst"),
            json!(["users"]),
        ] {
            assert!(matches!(
                read(policy, &bob),
                Err(MethodError::Unsupported(_))
            ));
        }
    }
}
